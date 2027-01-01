//! Running-process check (Phase 2): is something actively using an item?
//!
//! If a running process's current working directory is inside an item's
//! path, the item is `KEEP-ACTIVE` — an agent may be mid-session there.
//! Unix implementation reads `/proc/<pid>/cwd` symlinks (no new
//! dependency). A snapshot that could not inspect every process is
//! *partial*: callers must downgrade a would-be pass to Unknown
//! (Phase 2 review P2-5) — "no cwd found inside the item" may just
//! mean the process using it was unreadable. Only a process that
//! provably exited mid-scan (or a kernel thread with no cwd) is
//! ignored without making the snapshot partial.
//!
//! Windows decision (Phase 7 prep): there is NO supported Win32 API
//! for another process's current directory. The known technique —
//! `OpenProcess` + `NtQueryInformationProcess` + reading the PEB's
//! `ProcessParameters.CurrentDirectory` out of the target's memory —
//! is undocumented, bitness-dependent (32-bit processes need a
//! different layout), and fails for elevated/other-user processes.
//! A partial snapshot would be false-safe: "no cwd found inside the
//! item" could just mean the agent process was unreadable. So Windows
//! stays `Unknown` — `REMOVE` downgrades to `NEEDS-DECISION`, never
//! false-safe — but the evidence now names agent/dev-like processes
//! that ARE running (Toolhelp snapshot, names only) so the human
//! deciding sees the signal. Revisit only with a completeness proof
//! (e.g. every non-system process readable) validated on real
//! Windows; that is a safety-rule change needing explicit approval.
//!
//! macOS (Phase 4 review L3): the Unix reader is `/proc`-based
//! and macOS has no `/proc`, so the snapshot is `Unknown` there
//! too — same conservative downgrade as Windows, including
//! worktree removal previewing as Check-first. A libproc-based
//! reader is future work and needs the same completeness proof
//! before it can ever pass.

use crate::item::{Evidence, Item, Verdict};
use std::path::PathBuf;

/// One process-cwd snapshot. `unreadable > 0` means the snapshot is
/// partial and can prove a failure (a cwd inside an item) but never
/// a pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcessSnapshot {
    pub entries: Vec<(u32, PathBuf)>,
    pub unreadable: usize,
}

impl ProcessSnapshot {
    pub fn complete(entries: Vec<(u32, PathBuf)>) -> ProcessSnapshot {
        ProcessSnapshot {
            entries,
            unreadable: 0,
        }
    }
    pub fn partial(entries: Vec<(u32, PathBuf)>, unreadable: usize) -> ProcessSnapshot {
        ProcessSnapshot {
            entries,
            unreadable,
        }
    }
    pub fn is_complete(&self) -> bool {
        self.unreadable == 0
    }
}

/// Snapshot of `(pid, cwd)` for processes we could inspect, plus a
/// count of processes we could not inspect (partial snapshot).
pub fn process_cwds() -> Result<ProcessSnapshot, String> {
    // Debug-build-only test seam (never in release): CLI acceptance
    // tests run on hosts whose system processes are unreadable, which
    // correctly makes every real snapshot partial. The seam lets a
    // test pin a complete/partial/unknown snapshot deterministically.
    #[cfg(debug_assertions)]
    if let Ok(value) = std::env::var("TIDYARD_TEST_PROCESS_SNAPSHOT") {
        return match value.as_str() {
            "complete" => Ok(ProcessSnapshot::complete(Vec::new())),
            "partial" => Ok(ProcessSnapshot::partial(Vec::new(), 1)),
            "unknown" => Err("process check unavailable (test seam)".to_string()),
            _ => Err(format!("invalid TIDYARD_TEST_PROCESS_SNAPSHOT {value:?}")),
        };
    }
    #[cfg(unix)]
    {
        let mut out = Vec::new();
        let mut unreadable = 0usize;
        let entries = std::fs::read_dir("/proc").map_err(|e| format!("cannot read /proc: {e}"))?;
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => {
                    unreadable += 1;
                    continue;
                }
            };
            let name = entry.file_name();
            let Some(pid) = name.to_str().and_then(|n| n.parse::<u32>().ok()) else {
                continue;
            };
            match std::fs::read_link(entry.path().join("cwd")) {
                Ok(cwd) => {
                    // Deleted cwd shows as "/path (deleted)"; strip the
                    // suffix so prefix matching still works conservatively.
                    let text = cwd.to_string_lossy();
                    let cleaned = text.strip_suffix(" (deleted)").unwrap_or(&text);
                    out.push((pid, PathBuf::from(cleaned)));
                }
                Err(e) => {
                    // A process that exited mid-scan, or a kernel
                    // thread (no userspace cwd/exe), does not make
                    // the snapshot partial. Anything still present
                    // with an exe we cannot inspect does.
                    let still_there = entry.path().exists();
                    let has_exe = std::fs::read_link(entry.path().join("exe"))
                        .map(|p| !p.as_os_str().is_empty())
                        .unwrap_or(false);
                    if e.kind() == std::io::ErrorKind::NotFound && (!still_there || !has_exe) {
                        continue;
                    }
                    unreadable += 1;
                }
            }
        }
        Ok(ProcessSnapshot {
            entries: out,
            unreadable,
        })
    }
    #[cfg(windows)]
    {
        Err(windows_unknown_reason())
    }
    #[cfg(not(any(unix, windows)))]
    {
        Err("process cwd check not implemented on this OS yet".to_string())
    }
}

/// Apply the process check to filesystem items in place.
/// - cwd inside item ⇒ `KEEP-ACTIVE` + reason/evidence.
/// - partial snapshot (some processes unreadable) or check
///   unavailable + verdict `REMOVE` ⇒ downgrade to
///   `NEEDS-DECISION` (unknown is never safe).
/// - Docker-ref items are skipped (no filesystem path to be inside).
pub fn apply_process_check(items: &mut [Item]) {
    apply_with_snapshot(items, process_cwds());
}

pub fn apply_with_snapshot(items: &mut [Item], snapshot: Result<ProcessSnapshot, String>) {
    match snapshot {
        Ok(snapshot) => {
            for item in items.iter_mut() {
                let Some(path) = item.fs_path().map(|p| p.to_path_buf()) else {
                    continue;
                };
                // Item paths may carry the Windows verbatim prefix
                // (canonicalize); compare against the plain form too.
                let plain = {
                    let text = path.to_string_lossy().into_owned();
                    PathBuf::from(
                        text.strip_prefix(r"\\?\UNC\")
                            .map(|rest| format!(r"\\{rest}"))
                            .or_else(|| text.strip_prefix(r"\\?\").map(str::to_string))
                            .unwrap_or(text),
                    )
                };
                if let Some((pid, cwd)) = snapshot.entries.iter().find(|(_, cwd)| {
                    cwd == &path
                        || cwd.starts_with(&path)
                        || cwd == &plain
                        || cwd.starts_with(&plain)
                }) {
                    item.verdict = Verdict::KeepActive;
                    item.reclaimable_bytes = None;
                    item.reasons.push(format!(
                        "process {pid} is running with cwd inside this item ({})",
                        cwd.display()
                    ));
                    item.evidence.push(Evidence::fail(
                        "process",
                        format!("pid {pid} cwd {}", cwd.display()),
                    ));
                } else if !snapshot.is_complete() {
                    item.evidence.push(Evidence::unknown(
                        "process",
                        format!(
                            "partial process snapshot: {} process(es) could not be \
                             inspected, so no-process-inside cannot be proven",
                            snapshot.unreadable
                        ),
                    ));
                    if item.verdict == Verdict::Remove {
                        item.verdict = Verdict::NeedsDecision;
                        item.reclaimable_bytes = None;
                        item.reasons.push(
                            "partial process snapshot — downgraded from REMOVE \
                             (unknown is never safe)"
                                .to_string(),
                        );
                    }
                } else {
                    item.evidence
                        .push(Evidence::pass("process", "no process cwd inside item"));
                }
            }
        }
        Err(why) => {
            for item in items.iter_mut() {
                if item.fs_path().is_none() {
                    continue;
                }
                item.evidence
                    .push(Evidence::unknown("process", why.clone()));
                if item.verdict == Verdict::Remove {
                    item.verdict = Verdict::NeedsDecision;
                    item.reclaimable_bytes = None;
                    item.reasons.push(
                        "process check unavailable — downgraded from REMOVE (unknown is never safe)"
                            .to_string(),
                    );
                }
            }
        }
    }
}

/// Agent/dev-like executable names worth surfacing in evidence.
/// Lowercase, with extension, as Toolhelp reports them.
#[cfg(windows)]
const AGENT_LIKE: &[&str] = &[
    "node.exe",
    "code.exe",
    "cursor.exe",
    "claude.exe",
    "codex.exe",
    "aider.exe",
    "git.exe",
    "cargo.exe",
    "rustc.exe",
    "docker.exe",
    "com.docker.backend.exe",
    "wsl.exe",
    "python.exe",
    "deno.exe",
    "bun.exe",
];

#[cfg(windows)]
fn windows_unknown_reason() -> String {
    let Some(names) = crate::winapi::process_names() else {
        // Snapshot failure is Unknown, never "no processes running".
        return "Windows has no supported API for another process's cwd; \
                process check is Unknown (never false-safe); the process \
                snapshot itself also failed, so running agent/dev-like \
                processes could not be listed"
            .to_string();
    };
    let mut counts: Vec<(String, usize)> = Vec::new();
    for (_, name) in names {
        let lower = name.to_ascii_lowercase();
        if AGENT_LIKE.contains(&lower.as_str()) {
            match counts.iter_mut().find(|(n, _)| *n == lower) {
                Some((_, c)) => *c += 1,
                None => counts.push((lower, 1)),
            }
        }
    }
    counts.sort();
    let base = "Windows has no supported API for another process's cwd;                 process check is Unknown (never false-safe)";
    if counts.is_empty() {
        format!("{base}; no agent/dev-like processes detected running")
    } else {
        let list: Vec<String> = counts
            .iter()
            .map(|(n, c)| {
                if *c > 1 {
                    format!("{n} x{c}")
                } else {
                    n.clone()
                }
            })
            .collect();
        format!(
            "{base}; agent/dev-like processes running: {}",
            list.join(", ")
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::category::Category;

    fn item(path: &str, verdict: Verdict) -> Item {
        let mut i = Item::new(format!("fs:{path}"), Category::NodeModules, path.into());
        i.verdict = verdict;
        i.reclaimable_bytes = Some(10);
        i
    }

    #[test]
    fn cwd_inside_item_forces_keep() {
        let mut items = vec![item("/yard/proj", Verdict::Remove)];
        apply_with_snapshot(
            &mut items,
            Ok(ProcessSnapshot::complete(vec![(
                42,
                PathBuf::from("/yard/proj/src"),
            )])),
        );
        assert_eq!(items[0].verdict, Verdict::KeepActive);
        assert_eq!(items[0].reclaimable_bytes, None);
    }

    #[test]
    fn unknown_check_downgrades_remove_only() {
        let mut items = vec![
            item("/yard/a", Verdict::Remove),
            item("/yard/b", Verdict::NeedsDecision),
        ];
        apply_with_snapshot(&mut items, Err("no /proc".into()));
        assert_eq!(items[0].verdict, Verdict::NeedsDecision);
        assert_eq!(items[1].verdict, Verdict::NeedsDecision);
    }

    #[test]
    fn partial_snapshot_downgrades_remove() {
        let mut items = vec![item("/yard/a", Verdict::Remove)];
        apply_with_snapshot(&mut items, Ok(ProcessSnapshot::partial(Vec::new(), 3)));
        assert_eq!(items[0].verdict, Verdict::NeedsDecision);
        assert_eq!(items[0].reclaimable_bytes, None);
        // A proven cwd-inside still wins over partial.
        let mut items = vec![item("/yard/a", Verdict::Remove)];
        apply_with_snapshot(
            &mut items,
            Ok(ProcessSnapshot::partial(
                vec![(7, PathBuf::from("/yard/a/x"))],
                3,
            )),
        );
        assert_eq!(items[0].verdict, Verdict::KeepActive);
    }

    #[cfg(unix)]
    #[test]
    fn own_cwd_is_seen() {
        let cwd = std::env::current_dir().unwrap();
        let snapshot = process_cwds().expect("/proc readable");
        assert!(
            snapshot.entries.iter().any(|(_, p)| p == &cwd),
            "own cwd {cwd:?} not in snapshot"
        );
        let mut items = vec![item(&cwd.display().to_string(), Verdict::Remove)];
        apply_process_check(&mut items);
        assert_eq!(items[0].verdict, Verdict::KeepActive);
    }
}
