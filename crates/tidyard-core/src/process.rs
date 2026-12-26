//! Running-process check (Phase 2): is something actively using an item?
//!
//! If a running process's current working directory is inside an item's
//! path, the item is `KEEP-ACTIVE` — an agent may be mid-session there.
//! Unix implementation reads `/proc/<pid>/cwd` symlinks (no new
//! dependency, permission errors tolerated: other users' processes simply
//! don't resolve).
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

use crate::item::{Evidence, Item, Verdict};
use std::path::PathBuf;

/// Snapshot of `(pid, cwd)` for processes we could inspect.
pub fn process_cwds() -> Result<Vec<(u32, PathBuf)>, String> {
    #[cfg(unix)]
    {
        let mut out = Vec::new();
        let entries = std::fs::read_dir("/proc").map_err(|e| format!("cannot read /proc: {e}"))?;
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(pid) = name.to_str().and_then(|n| n.parse::<u32>().ok()) else {
                continue;
            };
            if let Ok(cwd) = std::fs::read_link(entry.path().join("cwd")) {
                // Deleted cwd shows as "/path (deleted)"; strip the suffix
                // so prefix matching still works conservatively.
                let text = cwd.to_string_lossy();
                let cleaned = text.strip_suffix(" (deleted)").unwrap_or(&text);
                out.push((pid, PathBuf::from(cleaned)));
            }
        }
        Ok(out)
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
/// - check unavailable + verdict `REMOVE` ⇒ downgrade to `NEEDS-DECISION`
///   (unknown is never safe). Other verdicts unchanged.
/// - Docker-ref items are skipped (no filesystem path to be inside).
pub fn apply_process_check(items: &mut [Item]) {
    apply_with_snapshot(items, process_cwds());
}

pub fn apply_with_snapshot(items: &mut [Item], snapshot: Result<Vec<(u32, PathBuf)>, String>) {
    match snapshot {
        Ok(cwds) => {
            for item in items.iter_mut() {
                let Some(path) = item.fs_path().map(|p| p.to_path_buf()) else {
                    continue;
                };
                if let Some((pid, cwd)) = cwds
                    .iter()
                    .find(|(_, cwd)| cwd == &path || cwd.starts_with(&path))
                {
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
    let mut counts: Vec<(String, usize)> = Vec::new();
    for (_, name) in crate::winapi::process_names() {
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
        apply_with_snapshot(&mut items, Ok(vec![(42, PathBuf::from("/yard/proj/src"))]));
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

    #[cfg(unix)]
    #[test]
    fn own_cwd_is_seen() {
        let cwd = std::env::current_dir().unwrap();
        let cwds = process_cwds().expect("/proc readable");
        assert!(
            cwds.iter().any(|(_, p)| p == &cwd),
            "own cwd {cwd:?} not in snapshot"
        );
        let mut items = vec![item(&cwd.display().to_string(), Verdict::Remove)];
        apply_process_check(&mut items);
        assert_eq!(items[0].verdict, Verdict::KeepActive);
    }
}
