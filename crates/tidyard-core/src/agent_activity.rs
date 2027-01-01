//! Agent-active signals (v0.2 Phase 7).
//!
//! Design: `docs/v0.2/phase-7-design.md`,
//! `docs/agent-active-detection.md` signals 2–4.
//!
//! Everything here is **positive-only**: a signal can warn and,
//! where the D7 flag (`recent_activity_blocks_remove`, default
//! off) or an execution-time lock positive says so, downgrade or
//! skip. Absence of a signal proves nothing, never upgrades a
//! verdict, and never turns an Unknown process check into a pass.
//! There is no completeness proof for "no agent is working here"
//! (see the design note §1 for what one would require).
//!
//! **Privacy:** session-file activity uses directory listings and
//! `stat` metadata (names, mtimes, types) only. File contents —
//! transcripts, history, `workspace.json`, databases — are never
//! opened or read, in any code path, including project matching.
//! Symlinks are never followed. Walks are bounded (depth + entry
//! caps); hitting a cap only ever loses a warning.

use crate::category::Category;
use crate::config::OsKind;
use crate::item::{Evidence, Item};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// D7 recent-activity window: strictly less than 60 minutes.
pub const RECENT_ACTIVITY_WINDOW_SECS: i64 = 60 * 60;

/// Is `mtime_unix` recent at `now_unix` (< 60m old)? A future
/// mtime (clock skew) counts as recent — conservative, matching
/// the Phase C worktree evidence.
pub fn is_recent(mtime_unix: i64, now_unix: i64) -> bool {
    now_unix - mtime_unix < RECENT_ACTIVITY_WINDOW_SECS
}

/// Whole minutes since `mtime_unix`, floored at 0 (future mtimes
/// read as "0 minutes ago", never negative).
pub fn minutes_ago(mtime_unix: i64, now_unix: i64) -> i64 {
    (now_unix - mtime_unix).max(0) / 60
}

/// Agent-state directory names (D6 + probe/session skip list,
/// unified here so executor, git ignored-file proof and the
/// lock probe can never drift apart — Phase 7 review H2).
/// Matched on normalised (lowercase, trailing dot/space
/// trimmed) components, so `Cursor` and `.cursor` both count.
pub(crate) const AGENT_DIR_NAMES: &[&str] = &[
    ".claude",
    ".codex",
    ".cursor",
    "cursor",
    ".copilot",
    "github-copilot",
    ".github-copilot",
    "github.copilot-chat",
    ".aider",
    ".continue",
    ".windsurf",
    ".gemini",
    ".codeium",
];

/// Sensitive ancestor directories: anything inside an
/// SSH/GnuPG/AWS/Kubernetes config home is excluded outright.
pub(crate) const SENSITIVE_ANCESTOR_NAMES: &[&str] = &[".ssh", ".gnupg", ".aws", ".kube"];

/// Normalise one path component for name matching: lowercase,
/// trailing dots/spaces trimmed (Windows treats `name.` /
/// `name ` as `name`).
pub(crate) fn normalize_component(name: &str) -> String {
    name.to_ascii_lowercase()
        .trim_end_matches(['.', ' '])
        .to_string()
}

/// Sensitive file/dir names (names only; contents are never
/// read). The single unified list (Phase 7 review H2) shared
/// by the executor's forbidden-contents guard, the git
/// ignored-file proof and the lock probe: `.env*`, `*.env`,
/// keys/certs, credential/secret names, token files and the
/// sensitive homes. Widening it only ever excludes/skips —
/// the safe direction.
pub(crate) fn is_sensitive_name(name: &str) -> bool {
    let base = normalize_component(name);
    base == ".env"
        || base.starts_with(".env.")
        || base.ends_with(".env")
        || base == ".envrc"
        || base.ends_with(".pem")
        || base.ends_with(".key")
        || base.ends_with(".p12")
        || base.ends_with(".pfx")
        || base.ends_with(".ppk")
        || base.ends_with(".kdbx")
        || base.ends_with(".tfstate")
        || base.contains(".tfstate.")
        || base.ends_with(".keystore")
        || base.contains("credential")
        || base.contains("secret")
        || base.starts_with("id_rsa")
        || base.starts_with("id_ed25519")
        || base.starts_with("id_ecdsa")
        || base.starts_with("id_dsa")
        || base == ".npmrc"
        || base == ".netrc"
        || SENSITIVE_ANCESTOR_NAMES.contains(&base.as_str())
}

/// Aider in-project history files (names only; contents never
/// read). Their mtime in a project/worktree folder is a
/// matched Aider signal for that project — and the lock probe
/// must never open them (session data, H2).
pub(crate) const AIDER_HISTORY_FILES: &[&str] = &[".aider.chat.history.md", ".aider.input.history"];

/// Session/transcript file names the lock probe never opens,
/// wherever they sit (H2): session logs, history files and
/// editor workspace state. Names only.
pub(crate) fn is_session_file_name(name: &str) -> bool {
    let base = normalize_component(name);
    AIDER_HISTORY_FILES.contains(&base.as_str())
        || base.ends_with(".jsonl")
        || base == "workspace.json"
        || base.contains("transcript")
        || base.contains("session-state")
}

/// Directory names the lock probe never descends into:
/// agent-state/session dirs, sensitive homes and `.git`.
pub(crate) fn probe_skips_dir(name: &str) -> bool {
    let base = normalize_component(name);
    base == ".git"
        || AGENT_DIR_NAMES.contains(&base.as_str())
        || SENSITIVE_ANCESTOR_NAMES.contains(&base.as_str())
}

/// File names the lock probe never opens: the unified
/// sensitive list plus session files (H2).
pub(crate) fn probe_skips_file(name: &str) -> bool {
    is_sensitive_name(name) || is_session_file_name(name)
}

/// Global entry budget for one session-activity collection /
/// match (Phase 7 review L2): per-root caps alone still let
/// many encoded project dirs or many candidates multiply the
/// walk without bound. Hitting the budget only loses a
/// warning, never creates one.
pub(crate) const AGENT_ACTIVITY_ENTRY_BUDGET: usize = 60_000;

/// Ancestor levels considered when matching a candidate to a
/// project (candidate itself + parents). Bounded, and never
/// reaching home or the filesystem root (M2): a session run
/// in `~` must not match every project under it.
pub(crate) const MAX_PROJECT_ANCESTORS: usize = 16;

/// Candidate + ancestors that may name its project: at most
/// [`MAX_PROJECT_ANCESTORS`] levels, stopping before `home`
/// and before the filesystem root.
fn project_ancestors<'a>(candidate: &'a Path, home: &Path) -> Vec<&'a Path> {
    let mut out = Vec::new();
    let mut dir: Option<&Path> = Some(candidate);
    while let Some(current) = dir {
        if out.len() >= MAX_PROJECT_ANCESTORS {
            break;
        }
        if current == home || current.parent().is_none() {
            break; // stop at home / root: never match those
        }
        out.push(current);
        dir = current.parent();
    }
    out
}

/// Is `root` a real directory (not a symlink)? Session walks
/// and the lock probe never follow a symlinked root (L1): a
/// swapped-in link must not redirect metadata walks — or, on
/// Windows, exclusive opens — outside the proven tree.
fn is_real_dir(root: &Path) -> bool {
    std::fs::symlink_metadata(root)
        .map(|md| !md.file_type().is_symlink() && md.is_dir())
        .unwrap_or(false)
}

/// One agent's session-file activity signal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSessionActivity {
    /// Agent key: "claude" | "codex" | "cursor" | "copilot" | "aider".
    pub agent: &'static str,
    /// Plain label: "Claude", "Codex", …
    pub label: &'static str,
    /// Newest session-file mtime seen (unix seconds).
    pub newest_mtime_unix: i64,
    /// Encoded project directory name (Claude/Cursor
    /// `projects/<encoded>/…`) when this signal can be matched
    /// to a project path by name. `None` = global signal: the
    /// agent was active somewhere, project unknown and unknowable
    /// without reading contents.
    pub project_encoded: Option<String>,
}

fn agent_label(agent: &str) -> &'static str {
    match agent {
        "claude" => "Claude",
        "codex" => "Codex",
        "cursor" => "Cursor",
        "copilot" => "Copilot",
        "aider" => "Aider",
        _ => "AI agent",
    }
}

fn mtime_unix(path: &Path) -> Option<i64> {
    std::fs::symlink_metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
}

/// Newest **file** mtime under `root`, bounded. Names/metadata
/// only: files are never opened, symlinks never followed (a
/// symlinked file/dir contributes nothing). `None` when the root
/// is missing/unreadable or holds no files within the caps —
/// absence of signal, never proof of inactivity.
fn newest_file_mtime_under(
    root: &Path,
    max_depth: usize,
    max_entries: usize,
    budget: &mut usize,
) -> Option<i64> {
    // L1: never follow a symlinked root.
    if !is_real_dir(root) {
        return None;
    }
    let mut newest: Option<i64> = None;
    let mut seen = 0usize;
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries {
            seen += 1;
            // Per-root cap AND the caller's global budget (L2).
            if seen > max_entries || *budget == 0 {
                return newest;
            }
            *budget -= 1;
            let Ok(entry) = entry else { continue };
            let path = entry.path();
            let Ok(md) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            let file_type = md.file_type();
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                if depth < max_depth {
                    stack.push((path, depth + 1));
                }
            } else if file_type.is_file() {
                if let Some(mtime) = md
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs() as i64)
                {
                    if newest.is_none_or(|cur| mtime > cur) {
                        newest = Some(mtime);
                    }
                }
            }
        }
    }
    newest
}

/// Claude/Cursor project-path encoding: every non-alphanumeric
/// character becomes `-` (e.g. `/home/dev/my.proj` →
/// `-home-dev-my-proj`, `C:\dev\proj` → `C--dev-proj`). Lossy by
/// construction; matching compares encodings, never decodes, and
/// a collision can only produce a false warning/downgrade.
pub fn encode_project_path(path: &Path) -> String {
    path.to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

fn encoded_matches(encoded: &str, candidate: &Path, os: OsKind) -> bool {
    let want = encode_project_path(candidate);
    if os == OsKind::Windows {
        encoded.eq_ignore_ascii_case(&want)
    } else {
        encoded == want
    }
}

/// Per-agent encoded-project signals (`projects/<encoded>/…`).
fn collect_encoded(
    home: &Path,
    agent: &'static str,
    parts: &[&str],
    budget: &mut usize,
) -> Vec<AgentSessionActivity> {
    let mut root = home.to_path_buf();
    for part in parts {
        root.push(part);
    }
    let mut out = Vec::new();
    // L1: a symlinked session root is not followed.
    if !is_real_dir(&root) {
        return out;
    }
    let Ok(entries) = std::fs::read_dir(&root) else {
        return out;
    };
    for entry in entries.flatten() {
        if *budget == 0 {
            break; // L2 global cap: lose warnings, never invent
        }
        *budget -= 1;
        let path = entry.path();
        let Ok(md) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if md.file_type().is_symlink() || !md.is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if let Some(mtime) = newest_file_mtime_under(&path, 6, 5_000, budget) {
            out.push(AgentSessionActivity {
                agent,
                label: agent_label(agent),
                newest_mtime_unix: mtime,
                project_encoded: Some(name),
            });
        }
    }
    out
}

/// Global (unmatchable) session roots for one agent: paths whose
/// file names do not encode the project. Newest mtime across all
/// of them is the agent's global signal.
fn global_roots(home: &Path, os: OsKind, agent: &str) -> Vec<(PathBuf, usize)> {
    let h = |parts: &[&str]| {
        let mut p = home.to_path_buf();
        for part in parts {
            p.push(part);
        }
        p
    };
    match agent {
        // Dated session tree + archive + history file mtime. The
        // project lives inside the files; never read.
        "codex" => vec![
            (h(&[".codex", "sessions"]), 5),
            (h(&[".codex", "archived_sessions"]), 3),
        ],
        "copilot" => {
            let mut roots = vec![
                (h(&[".copilot", "session-state"]), 5),
                (h(&[".github-copilot"]), 5),
            ];
            roots.push(match os {
                OsKind::Linux => (
                    h(&[
                        ".config",
                        "Code",
                        "User",
                        "globalStorage",
                        "github.copilot-chat",
                    ]),
                    5,
                ),
                OsKind::MacOs => (
                    h(&[
                        "Library",
                        "Application Support",
                        "Code",
                        "User",
                        "globalStorage",
                        "github.copilot-chat",
                    ]),
                    5,
                ),
                OsKind::Windows => (
                    h(&[
                        "AppData",
                        "Roaming",
                        "Code",
                        "User",
                        "globalStorage",
                        "github.copilot-chat",
                    ]),
                    5,
                ),
            });
            roots
        }
        // Editor workspace storage: directory names are hashes;
        // resolving one would mean reading workspace.json.
        "cursor" => vec![match os {
            OsKind::Linux => (h(&[".config", "Cursor", "User", "workspaceStorage"]), 4),
            OsKind::MacOs => (
                h(&[
                    "Library",
                    "Application Support",
                    "Cursor",
                    "User",
                    "workspaceStorage",
                ]),
                4,
            ),
            OsKind::Windows => (
                h(&["AppData", "Roaming", "Cursor", "User", "workspaceStorage"]),
                4,
            ),
        }],
        "aider" => vec![(h(&[".aider"]), 4)],
        _ => Vec::new(),
    }
}

/// Collect every session-file activity signal under `home`.
/// Matched (encoded-project) signals for Claude/Cursor; one
/// global signal per agent for Codex/Copilot/Cursor-editor/Aider
/// home locations. Aider in-project history is matched per item
/// (see `aider_project_mtime`), not collected here. Missing
/// locations are silently absent — layouts are best-effort per
/// agent/version and a changed layout only loses the warning.
pub fn collect_agent_activity(home: &Path, os: OsKind) -> Vec<AgentSessionActivity> {
    let mut out = Vec::new();
    // One global budget across every agent/root (L2).
    let mut budget = AGENT_ACTIVITY_ENTRY_BUDGET;
    out.extend(collect_encoded(
        home,
        "claude",
        &[".claude", "projects"],
        &mut budget,
    ));
    out.extend(collect_encoded(
        home,
        "cursor",
        &[".cursor", "projects"],
        &mut budget,
    ));
    for agent in ["codex", "copilot", "cursor", "aider"] {
        let mut newest: Option<i64> = None;
        for (root, depth) in global_roots(home, os, agent) {
            if let Some(mtime) = newest_file_mtime_under(&root, depth, 20_000, &mut budget) {
                if newest.is_none_or(|cur| mtime > cur) {
                    newest = Some(mtime);
                }
            }
        }
        if agent == "codex" {
            // History file: mtime only, contents never read.
            if let Some(mtime) = mtime_unix(&home.join(".codex").join("history.jsonl")) {
                if newest.is_none_or(|cur| mtime > cur) {
                    newest = Some(mtime);
                }
            }
        }
        if let Some(mtime) = newest {
            out.push(AgentSessionActivity {
                agent,
                label: agent_label(agent),
                newest_mtime_unix: mtime,
                project_encoded: None,
            });
        }
    }
    out
}

fn aider_project_mtime(candidate: &Path, home: &Path) -> Option<i64> {
    // The candidate itself plus bounded ancestors (a build
    // dir's project root is its parent; a worktree is itself),
    // stopping before home/root (M2): a history file in `~`
    // is not this project's signal.
    for current in project_ancestors(candidate, home) {
        let mut newest: Option<i64> = None;
        for name in AIDER_HISTORY_FILES {
            let path = current.join(name);
            let Ok(md) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if md.file_type().is_symlink() || !md.is_file() {
                continue;
            }
            if let Some(mtime) = md
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
            {
                if newest.is_none_or(|cur| mtime > cur) {
                    newest = Some(mtime);
                }
            }
        }
        if newest.is_some() {
            return newest;
        }
    }
    None
}

/// Newest matched session signal for any of `candidates` (item
/// path, owning worktree path, …): Claude/Cursor encoded-project
/// dirs matching a candidate or its ancestors, plus Aider
/// in-project history. Global signals never match here. Direct
/// encoded-dir lookups only (no full collection), so executor
/// re-proof stays cheap per item.
/// Returns `(agent, label, newest_mtime_unix)`.
pub fn matched_session_for(
    home: &Path,
    os: OsKind,
    candidates: &[&Path],
) -> Option<(&'static str, &'static str, i64)> {
    let _ = os; // encoding is name-based; case handled by the FS
                // One global budget across agents/candidates/ancestors (L2).
    let mut budget = AGENT_ACTIVITY_ENTRY_BUDGET;
    let mut best: Option<(&'static str, &'static str, i64)> = None;
    let mut consider = |agent: &'static str, label: &'static str, mtime: i64| {
        if best.is_none_or(|(_, _, cur)| mtime > cur) {
            best = Some((agent, label, mtime));
        }
    };
    for (agent, parts) in [
        ("claude", [".claude", "projects"]),
        ("cursor", [".cursor", "projects"]),
    ] {
        let mut root = home.to_path_buf();
        for part in parts {
            root.push(part);
        }
        // L1: a symlinked session root is not followed.
        if !is_real_dir(&root) {
            continue;
        }
        for candidate in candidates {
            // Bounded ancestors, stopping before home/root (M2).
            for current in project_ancestors(candidate, home) {
                let encoded_dir = root.join(encode_project_path(current));
                // Never follow a symlinked session dir.
                if is_real_dir(&encoded_dir) {
                    if let Some(mtime) =
                        newest_file_mtime_under(&encoded_dir, 6, 5_000, &mut budget)
                    {
                        consider(agent, agent_label(agent), mtime);
                    }
                }
            }
        }
    }
    for candidate in candidates {
        if let Some(mtime) = aider_project_mtime(candidate, home) {
            consider("aider", "Aider", mtime);
        }
    }
    best
}

fn matched_from_signals(
    signals: &[AgentSessionActivity],
    home: &Path,
    os: OsKind,
    candidates: &[&Path],
) -> Option<(&'static str, &'static str, i64)> {
    let mut best: Option<(&'static str, &'static str, i64)> = None;
    let mut consider = |agent: &'static str, label: &'static str, mtime: i64| {
        if best.is_none_or(|(_, _, cur)| mtime > cur) {
            best = Some((agent, label, mtime));
        }
    };
    for signal in signals {
        let Some(encoded) = &signal.project_encoded else {
            continue; // global: never matched to a project
        };
        // Bounded ancestors, stopping before home/root (M2).
        let hit = candidates.iter().any(|candidate| {
            project_ancestors(candidate, home)
                .into_iter()
                .any(|current| encoded_matches(encoded, current, os))
        });
        if hit {
            consider(signal.agent, signal.label, signal.newest_mtime_unix);
        }
    }
    for candidate in candidates {
        if let Some(mtime) = aider_project_mtime(candidate, home) {
            consider("aider", "Aider", mtime);
        }
    }
    best
}

/// Attach session-activity signals to discovery items (before
/// classification): matched signals set the item's
/// `agent_session_*` fields (the classifier turns them into
/// evidence/reasons and, only with D7 on, a downgrade); global
/// signals become evidence on that agent's agent-state item.
/// Returns plain discovery notes for recent global activity —
/// surfaced, never matched, never a downgrade.
pub fn attach_agent_activity(
    items: &mut [Item],
    home: &Path,
    os: OsKind,
    now_unix: i64,
) -> Vec<String> {
    let signals = collect_agent_activity(home, os);
    let mut notes = Vec::new();
    for signal in signals.iter().filter(|s| s.project_encoded.is_none()) {
        if is_recent(signal.newest_mtime_unix, now_unix) {
            notes.push(format!(
                "{} was active {} minute(s) ago somewhere on this computer — its \
                 session files do not name the project, and Tidyard never reads \
                 them, so this cannot be matched to a project and changes no verdict",
                signal.label,
                minutes_ago(signal.newest_mtime_unix, now_unix)
            ));
        }
        for item in items.iter_mut() {
            if item.category == Category::AgentState
                && item.agent.as_deref() == Some(signal.agent)
                && !item
                    .evidence
                    .iter()
                    .any(|e| e.name == "agent-session-global")
            {
                item.evidence.push(Evidence::unknown(
                    "agent-session-global",
                    format!(
                        "{} session files changed {} minute(s) ago somewhere on \
                         this computer (names/times only, contents never read); \
                         not matched to a project, so evidence only",
                        signal.label,
                        minutes_ago(signal.newest_mtime_unix, now_unix)
                    ),
                ));
            }
        }
    }
    for item in items.iter_mut() {
        let Some(path) = item.fs_path().map(|p| p.to_path_buf()) else {
            continue;
        };
        if item.category == Category::AgentState {
            continue; // session history itself is never "matched activity"
        }
        if let Some((agent, _label, mtime)) =
            matched_from_signals(&signals, home, os, &[path.as_path()])
        {
            if item.agent_session_mtime_unix.is_none_or(|cur| mtime > cur) {
                item.agent_session_agent = Some(agent.to_string());
                item.agent_session_mtime_unix = Some(mtime);
            }
        }
    }
    notes
}

// ------------------------------------------------- Windows lock probe

/// Outcome of probing one file for an incompatible open handle.
/// Only `Locked` is a signal; everything else proves nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockProbe {
    /// Another process has the file open incompatibly right now.
    Locked,
    /// Opened exclusively just now (that file, that instant).
    NotLocked,
    /// Could not tell (missing, denied, placeholder, non-Windows).
    Unknown,
}

/// Bounded positive-only lock probe with an injected per-file
/// probe (the Windows implementation is
/// `winapi::file_open_elsewhere`; tests inject fakes). Walks at
/// most 4096 entries, probes at most 256 files, newest first
/// among those seen. Returns the first locked file found, or
/// `None` — which proves **nothing** (sampled, momentary,
/// positive-only).
pub fn probe_locked_file_with(root: &Path, probe: &dyn Fn(&Path) -> LockProbe) -> Option<PathBuf> {
    // L1: never probe through a symlinked root — the proven
    // tree is the real directory, not wherever a link points.
    if !is_real_dir(root) {
        return None;
    }
    let mut files: Vec<(i64, PathBuf)> = Vec::new();
    let mut seen = 0usize;
    let mut stack: Vec<PathBuf> = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > 4096 {
                break;
            }
            let path = entry.path();
            let Ok(md) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            let file_type = md.file_type();
            if file_type.is_symlink() {
                continue;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if file_type.is_dir() {
                if !probe_skips_dir(&name) {
                    stack.push(path);
                }
            } else if file_type.is_file() && !probe_skips_file(&name) {
                let mtime = md
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0);
                files.push((mtime, path));
            }
        }
        if seen > 4096 {
            break;
        }
    }
    files.sort_by_key(|(mtime, _)| std::cmp::Reverse(*mtime));
    files
        .into_iter()
        .take(256)
        .find(|(_, path)| probe(path) == LockProbe::Locked)
        .map(|(_, path)| path)
}

/// Windows positive-only lock probe (execution re-proof only).
/// On non-Windows there is no probe and this always returns
/// `None` (no signal — the Unix process-cwd check is the
/// stronger signal there anyway).
pub fn probe_locked_file(root: &Path) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        probe_locked_file_with(root, &crate::winapi::file_open_elsewhere)
    }
    #[cfg(not(windows))]
    {
        let _ = root;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const NOW: i64 = 1_800_000_000;

    fn write_at(path: &Path, mtime_unix: i64) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, b"session contents that must never be read").unwrap();
        set_mtime(path, mtime_unix);
    }

    fn set_mtime(path: &Path, mtime_unix: i64) {
        // No filetime dependency: shell out is not portable in
        // tests, so use the same trick other fixture tests use —
        // rewrite via std and accept "now" for recent, and use
        // utimensat through libc on Unix for old timestamps.
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let c_path = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
            let times = [
                libc::timespec {
                    tv_sec: mtime_unix,
                    tv_nsec: 0,
                },
                libc::timespec {
                    tv_sec: mtime_unix,
                    tv_nsec: 0,
                },
            ];
            let rc = unsafe { libc::utimensat(libc::AT_FDCWD, c_path.as_ptr(), times.as_ptr(), 0) };
            assert_eq!(rc, 0, "utimensat {}", path.display());
        }
        #[cfg(not(unix))]
        {
            let _ = (path, mtime_unix);
        }
    }

    #[test]
    fn recent_window_boundary_and_future() {
        assert!(is_recent(NOW - 3599, NOW));
        assert!(!is_recent(NOW - 3600, NOW), "exactly 60m is not recent");
        assert!(!is_recent(NOW - 7200, NOW));
        assert!(is_recent(NOW + 600, NOW), "future mtime counts recent");
        assert_eq!(minutes_ago(NOW + 600, NOW), 0);
        assert_eq!(minutes_ago(NOW - 600, NOW), 10);
    }

    #[test]
    fn encode_project_path_lossy() {
        assert_eq!(
            encode_project_path(Path::new("/home/dev/my.proj")),
            "-home-dev-my-proj"
        );
        assert_eq!(
            encode_project_path(Path::new("/home/dev/a_b")),
            "-home-dev-a-b"
        );
    }

    #[test]
    fn fixture_layouts_matched_and_global() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let project = home.join("projects").join("my.proj");
        fs::create_dir_all(&project).unwrap();
        // Claude: encoded project dir, nested session file.
        let encoded = encode_project_path(&project);
        write_at(
            &home
                .join(".claude/projects")
                .join(&encoded)
                .join("session-1.jsonl"),
            NOW - 600,
        );
        write_at(
            &home
                .join(".claude/projects")
                .join(&encoded)
                .join("subagents/agent.jsonl"),
            NOW - 7200,
        );
        // Claude: a different project, older.
        write_at(
            &home.join(".claude/projects/-elsewhere/s.jsonl"),
            NOW - 86_400,
        );
        // Cursor: encoded project dir.
        write_at(
            &home
                .join(".cursor/projects")
                .join(&encoded)
                .join("agent-transcripts/t.jsonl"),
            NOW - 1200,
        );
        // Codex: dated sessions, global only.
        write_at(
            &home.join(".codex/sessions/2027/01/01/rollout-abc.jsonl"),
            NOW - 300,
        );
        // Copilot: session-state + globalStorage, global only.
        write_at(
            &home.join(".copilot/session-state/uuid/events.jsonl"),
            NOW - 900,
        );
        // Aider: in-project history.
        write_at(&project.join(".aider.chat.history.md"), NOW - 1800);

        let signals = collect_agent_activity(home, OsKind::Linux);
        let claude_matched: Vec<_> = signals
            .iter()
            .filter(|s| s.agent == "claude" && s.project_encoded.as_deref() == Some(&encoded))
            .collect();
        assert_eq!(claude_matched.len(), 1);
        assert_eq!(claude_matched[0].newest_mtime_unix, NOW - 600);
        assert!(signals.iter().any(|s| s.agent == "codex"
            && s.project_encoded.is_none()
            && s.newest_mtime_unix == NOW - 300));
        assert!(signals.iter().any(|s| s.agent == "copilot"
            && s.project_encoded.is_none()
            && s.newest_mtime_unix == NOW - 900));

        // Matched for the project and for a build dir inside it;
        // newest matched wins (Claude 10m over Aider 30m/Cursor 20m).
        let build = project.join("node_modules");
        let matched = matched_session_for(home, OsKind::Linux, &[build.as_path()]).unwrap();
        assert_eq!(matched.0, "claude");
        assert_eq!(matched.2, NOW - 600);
        // An unrelated project matches nothing — global Codex
        // activity must not leak into a project match.
        let other = home.join("projects/other");
        fs::create_dir_all(&other).unwrap();
        assert!(matched_session_for(home, OsKind::Linux, &[other.as_path()]).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn privacy_unreadable_contents_still_signal_and_never_leak() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let project = home.join("proj");
        fs::create_dir_all(&project).unwrap();
        let encoded = encode_project_path(&project);
        let session = home.join(".claude/projects").join(&encoded).join("s.jsonl");
        write_at(&session, NOW - 60);
        // Contents unreadable: any attempt to open/read would
        // fail (and as non-root, error). Metadata still works.
        fs::set_permissions(&session, fs::Permissions::from_mode(0o000)).unwrap();
        // A FIFO named like a session file: opening it for reading
        // would block forever, so completing at all proves
        // contents are never opened.
        let fifo = home.join(".codex/sessions/2027/01/01/rollout-fifo.jsonl");
        fs::create_dir_all(fifo.parent().unwrap()).unwrap();
        use std::os::unix::ffi::OsStrExt as _;
        let c_path = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        let rc = unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) };
        assert_eq!(rc, 0);

        let mut item = Item::new(
            format!("fs:{}", project.display()),
            Category::Worktree,
            project.display().to_string(),
        );
        let notes =
            attach_agent_activity(std::slice::from_mut(&mut item), home, OsKind::Linux, NOW);
        assert_eq!(item.agent_session_agent.as_deref(), Some("claude"));
        assert_eq!(item.agent_session_mtime_unix, Some(NOW - 60));
        for text in notes.iter().chain(item.reasons.iter()) {
            assert!(
                !text.contains("session contents"),
                "content leaked into output: {text}"
            );
        }
        fs::set_permissions(&session, fs::Permissions::from_mode(0o644)).unwrap();
    }

    #[test]
    fn attach_global_note_and_agent_state_evidence_only() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        write_at(&home.join(".codex/sessions/2027/01/01/r.jsonl"), NOW - 300);
        let mut codex_state = Item::new(
            format!("fs:{}", home.join(".codex").display()),
            Category::AgentState,
            home.join(".codex").display().to_string(),
        );
        codex_state.agent = Some("codex".into());
        let mut build = Item::new(
            "fs:/yard/proj/node_modules".into(),
            Category::NodeModules,
            "/yard/proj/node_modules".into(),
        );
        let notes = attach_agent_activity(
            &mut [codex_state.clone(), build.clone()],
            home,
            OsKind::Linux,
            NOW,
        );
        assert_eq!(notes.len(), 1);
        assert!(notes[0].contains("Codex was active 5 minute(s) ago"));
        assert!(notes[0].contains("changes no verdict"));
        // Global activity never attaches to a project item.
        let mut items = vec![codex_state, build.clone()];
        attach_agent_activity(&mut items, home, OsKind::Linux, NOW);
        assert!(items[1].agent_session_mtime_unix.is_none());
        assert!(items[0]
            .evidence
            .iter()
            .any(|e| e.name == "agent-session-global" && e.status == "unknown"));
        let _ = &mut build;
    }

    #[test]
    fn lock_probe_positive_only_and_skips_sensitive() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write_at(&root.join("src/main.rs"), NOW - 60);
        write_at(&root.join(".env"), NOW - 30);
        write_at(&root.join(".claude/projects/x/s.jsonl"), NOW - 10);
        // Probe that reports Locked for everything it is shown:
        // sensitive/session files must never even be probed.
        let probed = std::cell::RefCell::new(Vec::new());
        let found = probe_locked_file_with(root, &|path| {
            probed.borrow_mut().push(path.to_path_buf());
            LockProbe::Locked
        });
        assert_eq!(found, Some(root.join("src/main.rs")));
        assert_eq!(probed.borrow().len(), 1, "newest non-sensitive first");
        // No positive => None, whatever the other outcomes are.
        assert!(probe_locked_file_with(root, &|_| LockProbe::NotLocked).is_none());
        assert!(probe_locked_file_with(root, &|_| LockProbe::Unknown).is_none());
        // Non-Windows production probe: no signal, ever.
        #[cfg(not(windows))]
        assert!(probe_locked_file(root).is_none());
    }

    #[test]
    fn probe_skips_unified_sensitive_and_session_names() {
        // H2: every name the executor/git treat as sensitive,
        // plus session/aider files and agent dirs, is skipped.
        for name in [
            ".env",
            ".env.local",
            "prod.env",
            ".envrc",
            "key.pem",
            "key.p12",
            "vault.kdbx",
            "state.tfstate",
            "credentials.toml",
            "my-secret.txt",
            "id_ed25519",
            ".npmrc",
            ".netrc",
            ".aider.chat.history.md",
            ".aider.input.history",
            "session.jsonl",
            "workspace.json",
            "agent-transcript.txt",
        ] {
            assert!(probe_skips_file(name), "{name} must be skipped");
        }
        for dir in [
            ".git", ".claude", "Cursor", ".gemini", ".codeium", ".ssh", ".aws",
        ] {
            assert!(probe_skips_dir(dir), "{dir} must be skipped");
        }
        assert!(!probe_skips_file("main.rs"));
        assert!(!probe_skips_dir("src"));
        // And in a real walk: only the plain file is probed.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write_at(&root.join("src/main.rs"), NOW - 600);
        write_at(&root.join(".aider.chat.history.md"), NOW - 10);
        write_at(&root.join(".gemini/session.jsonl"), NOW - 10);
        write_at(&root.join("Cursor/User/workspace.json"), NOW - 10);
        write_at(&root.join("prod.env"), NOW - 10);
        let probed = std::cell::RefCell::new(Vec::new());
        let found = probe_locked_file_with(root, &|path| {
            probed.borrow_mut().push(path.to_path_buf());
            LockProbe::Locked
        });
        assert_eq!(found, Some(root.join("src/main.rs")));
        assert_eq!(probed.borrow().len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_roots_are_never_followed() {
        // L1: probe root and session root symlinks.
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        write_at(&real.join("main.rs"), NOW - 10);
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(probe_locked_file_with(&link, &|_| LockProbe::Locked).is_none());
        let mut budget = 100;
        assert!(newest_file_mtime_under(&link, 6, 100, &mut budget).is_none());
        // Session root (.claude/projects) as a symlink.
        let home = dir.path().join("home");
        let elsewhere = dir.path().join("elsewhere");
        write_at(&elsewhere.join("-proj/s.jsonl"), NOW - 10);
        fs::create_dir_all(home.join(".claude")).unwrap();
        std::os::unix::fs::symlink(&elsewhere, home.join(".claude/projects")).unwrap();
        assert!(collect_agent_activity(&home, OsKind::Linux)
            .iter()
            .all(|s| s.agent != "claude"));
    }

    #[test]
    fn ancestor_matching_stops_at_home_and_is_bounded() {
        // M2: a session run in home must not match a project
        // under home; aider history in home likewise.
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let project = home.join("projects/proj");
        fs::create_dir_all(&project).unwrap();
        let home_encoded = encode_project_path(home);
        write_at(
            &home
                .join(".claude/projects")
                .join(&home_encoded)
                .join("s.jsonl"),
            NOW - 60,
        );
        write_at(&home.join(".aider.chat.history.md"), NOW - 60);
        assert!(
            matched_session_for(home, OsKind::Linux, &[project.as_path()]).is_none(),
            "home session must not match projects under home"
        );
        // Bounded: ancestors never exceed the cap, never home/root.
        let deep = home.join("a/b/c/d/e/f/g/h/i/j/k/l/m/n/o/p/q/r/s/t");
        let ancestors = project_ancestors(&deep, home);
        assert_eq!(ancestors.len(), MAX_PROJECT_ANCESTORS);
        assert!(!ancestors.contains(&home));
        assert_eq!(project_ancestors(home, home).len(), 0);
    }

    #[test]
    fn global_entry_budget_bounds_session_walks() {
        // L2: the shared budget is honoured across walks.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for i in 0..20 {
            write_at(&root.join(format!("f{i}.jsonl")), NOW - i);
        }
        let mut budget = 5usize;
        let _ = newest_file_mtime_under(root, 6, 20_000, &mut budget);
        assert_eq!(budget, 0, "walk stops at the global budget");
        let mut budget = 0usize;
        assert!(newest_file_mtime_under(root, 6, 20_000, &mut budget).is_none());
    }
}
