//! Git worktree safety checks + classifier (Spike 3).
//!
//! Read-only by construction, with exactly one exception: we shell
//! out to the real `git` CLI (per the research: plumbing from the
//! canonical implementation beats a library for safety-critical
//! checks) and run read commands — `worktree list`, `status`,
//! `ls-files`, `merge-base --is-ancestor`, `rev-list`, `log`,
//! `remote`, `stash list`. Never `fetch` (it mutates refs; remote
//! state is whatever the last fetch left, and the report says so),
//! never `worktree prune`, `branch -D`, `clean`, `reset`,
//! `checkout`. The sole mutating command is `worktree remove`
//! without `--force` (v0.2 Phase 4, `remove_worktree` below),
//! crate-private and reachable only from the worktree executor
//! after its double re-proof. `--no-optional-locks` also stops
//! `git status` from refreshing the index file, so even
//! `.git/index` is untouched by reads.
//!
//! Hardening (Phase 4 review H2): every invocation is
//! `--no-pager`, signature display is off (`log.showSignature=
//! false`, so no gpg program runs), `core.hooksPath` points at a
//! nonexistent directory, fsmonitor is off, stdin is closed, and
//! inherited `GIT_CONFIG_*` / `GIT_TRACE*` / `GIT_SSH*` /
//! `GIT_ATTR_SOURCE` / `GIT_EXEC_PATH` / `GIT_PAGER` /
//! `GIT_EXTERNAL_DIFF` / `GIT_ASKPASS` (plus repository-location
//! variables) are cleared, so caller environment cannot inject
//! config, pagers, diff drivers or ssh/askpass programs. Before
//! `git status` — the one read that can invoke clean-filter
//! drivers — configured filter drivers are preflighted and any
//! non-allowlisted driver (only standard `git-lfs` invocations
//! are allowed) refuses the status read: dirty state stays
//! unknown, never safe. Tradeoff: a filter driver configured
//! anywhere in scope (even unused by this repo) downgrades the
//! worktree to Check-first rather than risk executing it; the
//! alternative (`GIT_ATTR_SOURCE` empty) is rejected by git and
//! would also hide legitimate LFS attributes. Residual race,
//! stated plainly: config/attributes could change between the
//! preflight and the status read in the same inspection — the
//! window is one command round trip and the preflight re-runs
//! on every re-proof, but it is narrowed, not closed.
//!
//! Classifier (MVP §3.3, conservative):
//! - `REMOVE` only when *all* are proven: not the main worktree, not bare,
//!   not locked, clean (no staged/unstaged/untracked), HEAD merged into
//!   the default branch, zero commits absent from remote-tracking branches
//!   (fully pushed), no ignored files other than regenerable build /
//!   dependency directories, and every check succeeded.
//!   Merged-but-unpushed is not enough (the merge may exist only in a
//!   local default branch that itself was never pushed) and
//!   pushed-but-unmerged is not enough (the work may be an open PR) —
//!   both are `NEEDS-DECISION`.
//! - `KEEP-ACTIVE`: main worktree, locked, dirty, or commits that are
//!   neither merged nor pushed (incl. detached HEAD with unique commits,
//!   which removal could orphan).
//! - `NEEDS-DECISION`: everything else — ignored files present, no
//!   remote (pushed state unknowable), prunable/stale entry, or any
//!   check that failed. Unknown is never `REMOVE`.

use crate::agent_activity::is_sensitive_name;
use crate::category::Category;
use crate::item::Verdict;
use crate::report::CategoryTotal;
use crate::scan::{scan, ScanOptions};
use serde::Serialize;
use std::collections::HashSet;
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug)]
pub enum GitError {
    /// `git` binary not found on PATH.
    NotInstalled,
    /// Path is not inside a git repository.
    NotARepo(PathBuf),
    /// A discovery-level git command failed.
    CommandFailed {
        args: String,
        stderr: String,
    },
    Io(std::io::Error),
}

impl fmt::Display for GitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GitError::NotInstalled => {
                write!(f, "git is not installed or not on PATH (Tidyard needs the real git CLI for worktree checks)")
            }
            GitError::NotARepo(p) => write!(f, "not a git repository: {}", p.display()),
            GitError::CommandFailed { args, stderr } => {
                write!(f, "git {args} failed: {}", stderr.trim())
            }
            GitError::Io(e) => write!(f, "io error: {e}"),
        }
    }
}

impl std::error::Error for GitError {}

/// One proof item behind a verdict (shared `Evidence` type).
pub type Check = crate::item::Evidence;

#[derive(Debug, Clone, Default, Serialize)]
pub struct DirtyState {
    pub staged: u64,
    pub unstaged: u64,
    pub untracked: u64,
}

impl DirtyState {
    pub fn is_clean(&self) -> bool {
        self.staged == 0 && self.unstaged == 0 && self.untracked == 0
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct IgnoredSummary {
    /// Regenerable ignored directories (node_modules, target, …)
    /// that hold ignored files — examples only, capped. Every
    /// ignored *file* inside them was classified individually
    /// (Phase 4 review H1): a sensitive file or nested repo
    /// anywhere inside counts as `other`, never laundered by the
    /// regenerable ancestor.
    pub build_dirs: Vec<String>,
    /// Ignored entries that are not proven regenerable build
    /// output. Removal would destroy them; they block REMOVE.
    /// Count is per ls-files entry (per file; an unexpanded
    /// directory entry — a nested repo — counts once).
    pub other_count: u64,
    /// First examples of `other` entries (names only, contents never read).
    pub other_examples: Vec<String>,
    /// Ignored entries whose *name* looks sensitive (.env*, *.pem, …),
    /// including sensitive names inside regenerable dirs.
    pub sensitive_files: Vec<String>,
    /// Total ignored entries classified (streaming count).
    pub total_entries: u64,
    /// Ignored entries proven regenerable (inside a regenerable
    /// dir, no sensitive/.git component anywhere in the path).
    pub regenerable_entries: u64,
    /// The listing hit the performance cap (entry/byte/entry-size)
    /// and was cut short: the remainder is unproven, so this
    /// blocks REMOVE exactly like an `other` entry. Unknown is
    /// never safe.
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorktreeSize {
    pub files: u64,
    pub apparent_bytes: u64,
    pub allocated_bytes: u64,
    pub categories: Vec<CategoryTotal>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorktreeInfo {
    pub path: PathBuf,
    pub is_main: bool,
    pub bare: bool,
    pub branch: Option<String>,
    pub detached: bool,
    pub locked: bool,
    pub lock_reason: Option<String>,
    pub prunable: bool,
    pub prunable_reason: Option<String>,
    pub head_sha: Option<String>,
    pub head_subject: Option<String>,
    pub head_time_unix: Option<i64>,
    /// Days since HEAD commit (last-commit age, not last-use).
    pub age_days: Option<i64>,
    pub dirty: Option<DirtyState>,
    pub ignored: Option<IgnoredSummary>,
    /// Non-allowlisted filter driver refused the status read
    /// (Phase 4 review H2): dirty state is unknown because
    /// `git status` could have executed the driver. Names the
    /// driver/key only, never the configured command.
    pub filter_refusal: Option<String>,
    /// Submodule (gitlink, index mode 160000) entries: count and
    /// capped examples. Any submodule blocks REMOVE.
    pub submodule_count: u64,
    pub submodule_examples: Vec<String>,
    /// The submodule listing failed or hit its cap: unknown,
    /// blocks REMOVE.
    pub submodules_unknown: bool,
    /// A `.gitmodules` file exists in the worktree root.
    pub has_gitmodules: bool,
    /// HEAD is an ancestor of the default branch ref. None = unknown.
    pub merged_into_default: Option<bool>,
    pub upstream: Option<String>,
    pub ahead_of_upstream: Option<u64>,
    pub behind_upstream: Option<u64>,
    /// Commits in HEAD not on any remote-tracking branch.
    /// None = no remote / unknown (never treated as pushed).
    pub unpushed_commits: Option<u64>,
    /// Newest file mtime inside the worktree (unix seconds), from the
    /// size scan. Agent-activity signal (Phase C evidence; Phase 7
    /// D7): recent mtimes suggest something may be working here.
    /// Evidence only by default; downgrades REMOVE to Check first
    /// only when `recent_activity_blocks_remove` is on. See
    /// docs/v0.2/phase-7-design.md.
    pub newest_file_mtime_unix: Option<i64>,
    pub size: Option<WorktreeSize>,
    pub verdict: Verdict,
    pub reasons: Vec<String>,
    pub checks: Vec<Check>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct VerdictTotals {
    pub remove_count: u64,
    /// Allocated bytes of REMOVE worktrees — the reclaimable estimate.
    pub remove_bytes: u64,
    pub needs_decision_count: u64,
    pub needs_decision_bytes: u64,
    pub keep_active_count: u64,
    pub keep_active_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorktreesReport {
    /// Path the user asked about.
    pub requested_path: PathBuf,
    /// Main worktree path (or the bare repo dir).
    pub repo_path: PathBuf,
    pub default_branch: Option<String>,
    /// Ref ancestry was checked against, e.g. refs/remotes/origin/main.
    pub default_ref: Option<String>,
    /// How the default branch was detected.
    pub default_branch_source: String,
    pub remotes: Vec<String>,
    /// Repo-wide stash entries (shared across worktrees).
    pub stash_count: Option<u64>,
    pub worktrees: Vec<WorktreeInfo>,
    pub totals: VerdictTotals,
    pub caveats: Vec<String>,
    pub elapsed_ms: u64,
}

// ---------------------------------------------------------------------------
// git invocation (read-only commands only)
// ---------------------------------------------------------------------------

pub(crate) struct GitOutput {
    pub success: bool,
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// Environment variables always removed from git invocations,
/// whether or not they are set (so the removal is explicit and
/// testable). Pattern families (`GIT_CONFIG_*`, `GIT_TRACE*`,
/// `GIT_SSH*`) are expanded from the inherited environment by
/// [`env_vars_to_clear`] on top of this base list.
const GIT_ENV_CLEAR_BASE: &[&str] = &[
    // Repository location: `-C dir` alone decides which repo is
    // inspected (a leaked GIT_DIR could make the owner proof
    // describe a different repo than the item's).
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
    "GIT_CEILING_DIRECTORIES",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
    // Config injection / attribute source / exec path: caller
    // environment must not inject filter drivers, pagers, hooks
    // or a different git subcommand directory.
    "GIT_CONFIG",
    "GIT_CONFIG_COUNT",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_SYSTEM",
    "GIT_CONFIG_NOSYSTEM",
    "GIT_ATTR_SOURCE",
    "GIT_EXEC_PATH",
    // Programs git might execute on our behalf.
    "GIT_PAGER",
    "GIT_EXTERNAL_DIFF",
    "GIT_ASKPASS",
    "GIT_SSH",
    "GIT_SSH_COMMAND",
    "GIT_SSH_VARIANT",
    "GIT_TRACE",
];

/// Which inherited environment variable names to clear: the base
/// list plus every `GIT_CONFIG_*`, `GIT_TRACE*` and `GIT_SSH*`
/// name actually present. Pure for tests.
fn env_vars_to_clear<I: IntoIterator<Item = String>>(inherited: I) -> Vec<String> {
    let mut out: Vec<String> = GIT_ENV_CLEAR_BASE.iter().map(|s| s.to_string()).collect();
    for name in inherited {
        if (name.starts_with("GIT_CONFIG_")
            || name.starts_with("GIT_TRACE")
            || name.starts_with("GIT_SSH"))
            && !out.contains(&name)
        {
            out.push(name);
        }
    }
    out
}

/// A hooks directory that does not exist, so no hook can run.
/// Absolute and implausible on purpose; if a user has somehow
/// created it, hooks there would be their own deliberate setup —
/// Tidyard's commands run no hook-triggering operation anyway,
/// this is defence in depth.
fn no_hooks_path() -> &'static str {
    if cfg!(windows) {
        r"C:\__tidyard_no_hooks__"
    } else {
        "/__tidyard_no_hooks__"
    }
}

/// Build one hardened git invocation (Phase 4 review H2).
/// `--no-pager` (no pager program), `log.showSignature=false`
/// (no gpg program), `core.hooksPath` at a nonexistent directory
/// (no hooks), fsmonitor disabled (never starts/talks to a
/// fsmonitor daemon, which would write under `.git/`), stdin
/// closed and terminal prompts off, and the inherited
/// environment cleared per [`env_vars_to_clear`].
fn git_command(dir: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("--no-pager")
        .arg("--no-optional-locks")
        .arg("-c")
        .arg("core.fsmonitor=false")
        .arg("-c")
        .arg(format!("core.hooksPath={}", no_hooks_path()))
        .arg("-c")
        .arg("log.showSignature=false")
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(Stdio::null())
        .env("GIT_TERMINAL_PROMPT", "0");
    let inherited: Vec<String> = std::env::vars_os()
        .map(|(k, _)| k.to_string_lossy().into_owned())
        .collect();
    for var in env_vars_to_clear(inherited) {
        cmd.env_remove(var);
    }
    cmd
}

fn run_git(dir: &Path, args: &[&str]) -> Result<GitOutput, GitError> {
    let output = git_command(dir, args).output().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            GitError::NotInstalled
        } else {
            GitError::Io(e)
        }
    })?;
    Ok(GitOutput {
        success: output.status.success(),
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

/// Run git and return stdout on success; None on any failure (check unknown).
fn git_ok(dir: &Path, args: &[&str]) -> Option<String> {
    match run_git(dir, args) {
        Ok(out) if out.success => Some(out.stdout),
        _ => None,
    }
}

/// Outcome of a streamed NUL-separated git listing.
struct StreamedListing {
    /// Entries handed to the callback.
    entries: u64,
    /// A cap (entries / total bytes / single-entry bytes) cut
    /// the listing short and the child was killed: the remainder
    /// is unproven.
    truncated: bool,
}

/// Stream a `-z` git listing entry by entry without loading it
/// whole (Phase 4 review H1: a `node_modules` ignored listing
/// can hold hundreds of thousands of paths; memory stays bounded
/// by one entry plus the caller's capped examples). Caps are
/// fail-closed: exceeding any of them kills the child and
/// reports `truncated`, which callers treat as unknown, never
/// as "nothing found". `None` = spawn/read failure or git
/// exited nonzero (check unknown).
fn stream_git_z(
    dir: &Path,
    args: &[&str],
    entry_cap: u64,
    byte_cap: u64,
    entry_byte_cap: usize,
    on_entry: &mut dyn FnMut(&str),
) -> Option<StreamedListing> {
    let mut child = git_command(dir, args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    // Drain stderr on a thread (discarded, bounded memory) so a
    // chatty failure cannot deadlock on a full pipe.
    let stderr_thread = child.stderr.take().map(|mut err| {
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                match err.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        })
    });
    let mut stdout = child.stdout.take()?;
    let mut listing = StreamedListing {
        entries: 0,
        truncated: false,
    };
    let mut total_bytes: u64 = 0;
    let mut current: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 64 * 1024];
    let mut read_failed = false;
    'read: loop {
        let n = match stdout.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => {
                read_failed = true;
                break;
            }
        };
        total_bytes = total_bytes.saturating_add(n as u64);
        if total_bytes > byte_cap {
            listing.truncated = true;
            break;
        }
        for &byte in &chunk[..n] {
            if byte == 0 {
                if !current.is_empty() {
                    listing.entries += 1;
                    if listing.entries > entry_cap {
                        listing.truncated = true;
                        break 'read;
                    }
                    on_entry(&String::from_utf8_lossy(&current));
                    current.clear();
                }
            } else {
                current.push(byte);
                if current.len() > entry_byte_cap {
                    listing.truncated = true;
                    break 'read;
                }
            }
        }
    }
    if listing.truncated || read_failed {
        let _ = child.kill();
    }
    let status = child.wait().ok()?;
    if let Some(thread) = stderr_thread {
        let _ = thread.join();
    }
    if read_failed || (!listing.truncated && !status.success()) {
        return None;
    }
    // A final entry without its NUL terminator means the output
    // was cut off mid-entry: unproven, not a complete listing.
    if !listing.truncated && !current.is_empty() {
        return None;
    }
    Some(listing)
}

// ---------------------------------------------------------------------------
// filter-driver preflight (Phase 4 review H2)
// ---------------------------------------------------------------------------

/// One configured filter-driver command: (driver name, key —
/// clean/smudge/process, command value). The value is only ever
/// compared against the allowlist, never reported or executed.
type FilterEntry = (String, String, String);

/// Is this filter command a standard git-lfs invocation for its
/// key? Only driver `lfs` with the canonical `git-lfs clean --
/// %f` / `smudge -- %f` / `filter-process` shapes is allowed;
/// an `lfs` driver redefined to anything else is refused like
/// any other driver.
fn filter_command_allowlisted(driver: &str, key: &str, command: &str) -> bool {
    if driver != "lfs" {
        return false;
    }
    let command = command.trim();
    // First token is the program, possibly a quoted path with
    // spaces ("C:\Program Files\Git LFS\git-lfs.exe" clean -- %f).
    let (program, rest) = if let Some(stripped) = command.strip_prefix('"') {
        match stripped.split_once('"') {
            Some((program, rest)) => (program, rest.trim()),
            None => return false,
        }
    } else {
        match command.split_once(char::is_whitespace) {
            Some((program, rest)) => (program, rest.trim()),
            None => (command, ""),
        }
    };
    let base = program
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(program)
        .to_ascii_lowercase();
    if base != "git-lfs" && base != "git-lfs.exe" {
        return false;
    }
    let args: Vec<&str> = rest.split_whitespace().collect();
    match key {
        "clean" => args == ["clean", "--", "%f"] || args == ["clean", "%f"],
        "smudge" => args == ["smudge", "--", "%f"] || args == ["smudge", "%f"],
        "process" => args == ["filter-process"] || args == ["filter-process", "--skip"],
        _ => false,
    }
}

/// Refusal text when any configured filter entry is not
/// allowlisted. Names driver/key only — command values (which
/// could embed anything) are never echoed into reports/audit.
fn filter_refusal_for(entries: &[FilterEntry]) -> Option<String> {
    entries
        .iter()
        .find(|(driver, key, command)| !filter_command_allowlisted(driver, key, command))
        .map(|(driver, key, _)| {
            format!(
                "filter driver '{driver}' ({key}) is configured and is not the \
                 allowlisted git-lfs driver; git status could execute it, so \
                 Tidyard refuses to run status here"
            )
        })
}

/// Parse `git config -z --get-regexp` output (`key\nvalue\0`
/// entries) into filter entries.
fn parse_filter_config_z(stdout: &str) -> Vec<FilterEntry> {
    let mut entries = Vec::new();
    for entry in stdout.split('\0').filter(|e| !e.is_empty()) {
        let Some((key, value)) = entry.split_once('\n') else {
            continue;
        };
        let Some(rest) = key.strip_prefix("filter.") else {
            continue;
        };
        for suffix in [".clean", ".smudge", ".process"] {
            if let Some(driver) = rest.strip_suffix(suffix) {
                entries.push((
                    driver.to_string(),
                    suffix[1..].to_string(),
                    value.to_string(),
                ));
            }
        }
    }
    entries
}

/// Parse filter entries out of a raw git config file. Defence in
/// depth alongside `git config` itself: the repo's own config
/// files are read directly, so a local driver definition is
/// seen even if some wrapper/filter rewrites config before git
/// reads it. Only `[filter "name"]` / `[filter.name]` sections
/// and clean/smudge/process keys are extracted; anything
/// unparseable is ignored here (the `git config` read is the
/// authoritative one for includes and other scopes).
fn parse_filter_config_file(text: &str) -> Vec<FilterEntry> {
    let mut entries = Vec::new();
    let mut driver: Option<String> = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(section) = line.strip_prefix('[') {
            driver = None;
            let section = section.trim_end_matches(']').trim();
            // [filter "name"] — subsection is case-sensitive.
            if let Some(rest) = section
                .strip_prefix("filter")
                .or_else(|| section.strip_prefix("Filter"))
                .or_else(|| section.strip_prefix("FILTER"))
            {
                let rest = rest.trim();
                if let Some(name) = rest.strip_prefix('"').and_then(|r| r.strip_suffix('"')) {
                    driver = Some(name.to_string());
                } else if let Some(name) = rest.strip_prefix('.') {
                    // Deprecated [filter.name] form (lowercased by git).
                    driver = Some(name.trim().to_ascii_lowercase());
                }
            }
            continue;
        }
        let Some(current) = &driver else { continue };
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        if matches!(key.as_str(), "clean" | "smudge" | "process") {
            entries.push((
                current.clone(),
                key,
                value.trim().trim_matches('"').to_string(),
            ));
        }
    }
    entries
}

/// Local config files for the worktree at `dir`, located by
/// reading `.git` (directory, or `gitdir:` file for linked
/// worktrees, plus its `commondir` file) directly — no git
/// invocation, so the raw read happens before anything else
/// touches the repo. Common-dir `config` + per-worktree
/// `config.worktree`.
fn local_config_files(dir: &Path) -> Vec<PathBuf> {
    // `dir` may be a subdirectory of the worktree (owner
    // re-proof); walk up to the `.git` entry like git would.
    let mut root = None;
    for ancestor in dir.ancestors() {
        if ancestor.join(".git").exists() {
            root = Some(ancestor.to_path_buf());
            break;
        }
    }
    let Some(root) = root else {
        return Vec::new();
    };
    let dot_git = root.join(".git");
    let git_dir = if dot_git.is_dir() {
        dot_git
    } else if let Ok(text) = std::fs::read_to_string(&dot_git) {
        let Some(target) = text.trim().strip_prefix("gitdir:") else {
            return Vec::new();
        };
        let target = PathBuf::from(target.trim());
        if target.is_absolute() {
            target
        } else {
            root.join(target)
        }
    } else {
        return Vec::new();
    };
    let common_dir = std::fs::read_to_string(git_dir.join("commondir"))
        .ok()
        .map(|text| {
            let target = PathBuf::from(text.trim());
            if target.is_absolute() {
                target
            } else {
                git_dir.join(target)
            }
        })
        .unwrap_or_else(|| git_dir.clone());
    vec![common_dir.join("config"), git_dir.join("config.worktree")]
}

/// Preflight before `git status`: refuse (dirty state unknown)
/// when a non-allowlisted filter driver is configured in any
/// scope. Reads config two ways — the repo's raw local config
/// files first (local definitions, defence in depth), then
/// `git config --get-regexp` (all scopes + includes; reading
/// config executes nothing). Any read failure is a refusal:
/// unknown is never safe.
fn filter_preflight(dir: &Path) -> Option<String> {
    let mut entries: Vec<FilterEntry> = Vec::new();
    for file in local_config_files(dir) {
        match std::fs::read(&file) {
            Ok(bytes) => {
                if bytes.len() > 1024 * 1024 {
                    return Some(
                        "git config file is implausibly large; refusing to run \
                         git status unproven"
                            .to_string(),
                    );
                }
                entries.extend(parse_filter_config_file(&String::from_utf8_lossy(&bytes)));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Some(format!(
                    "could not read {} ({e}); refusing to run git status unproven",
                    file.display()
                ));
            }
        }
    }
    if let Some(refusal) = filter_refusal_for(&entries) {
        return Some(refusal);
    }
    match run_git(
        dir,
        &[
            "config",
            "-z",
            "--get-regexp",
            r"^filter\..*\.(clean|smudge|process)$",
        ],
    ) {
        Ok(out) if out.success => entries.extend(parse_filter_config_z(&out.stdout)),
        // Exit 1 = no matches: no filter drivers configured.
        Ok(out) if out.code == Some(1) => {}
        Ok(out) => {
            return Some(format!(
                "could not read git filter configuration (git config exited {:?}); \
                 refusing to run git status unproven",
                out.code
            ));
        }
        Err(e) => {
            return Some(format!(
                "could not read git filter configuration ({e}); \
                 refusing to run git status unproven"
            ));
        }
    }
    filter_refusal_for(&entries)
}

// ---------------------------------------------------------------------------
// worktree list parsing
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Clone)]
struct RawWorktree {
    path: PathBuf,
    head: Option<String>,
    branch: Option<String>,
    detached: bool,
    bare: bool,
    locked: bool,
    lock_reason: Option<String>,
    prunable: bool,
    prunable_reason: Option<String>,
}

fn parse_worktree_list(porcelain: &str) -> Vec<RawWorktree> {
    let mut out = Vec::new();
    let mut cur: Option<RawWorktree> = None;
    for line in porcelain.lines() {
        if line.is_empty() {
            if let Some(w) = cur.take() {
                out.push(w);
            }
            continue;
        }
        let (key, rest) = match line.split_once(' ') {
            Some((k, r)) => (k, Some(r)),
            None => (line, None),
        };
        match key {
            "worktree" => {
                if let Some(w) = cur.take() {
                    out.push(w);
                }
                cur = Some(RawWorktree {
                    path: PathBuf::from(rest.unwrap_or("")),
                    ..Default::default()
                });
            }
            "HEAD" => {
                if let Some(w) = &mut cur {
                    w.head = rest.map(str::to_string);
                }
            }
            "branch" => {
                if let Some(w) = &mut cur {
                    let r = rest.unwrap_or("");
                    w.branch = Some(r.strip_prefix("refs/heads/").unwrap_or(r).to_string());
                }
            }
            "detached" => {
                if let Some(w) = &mut cur {
                    w.detached = true;
                }
            }
            "bare" => {
                if let Some(w) = &mut cur {
                    w.bare = true;
                }
            }
            "locked" => {
                if let Some(w) = &mut cur {
                    w.locked = true;
                    w.lock_reason = rest.map(str::to_string);
                }
            }
            "prunable" => {
                if let Some(w) = &mut cur {
                    w.prunable = true;
                    w.prunable_reason = rest.map(str::to_string);
                }
            }
            _ => {}
        }
    }
    if let Some(w) = cur.take() {
        out.push(w);
    }
    out
}

// ---------------------------------------------------------------------------
// individual checks
// ---------------------------------------------------------------------------

fn parse_status_porcelain_z(stdout: &str) -> DirtyState {
    let mut dirty = DirtyState::default();
    let mut entries = stdout.split('\0').filter(|e| !e.is_empty());
    while let Some(entry) = entries.next() {
        let bytes = entry.as_bytes();
        if bytes.len() < 3 {
            continue;
        }
        let (x, y) = (bytes[0] as char, bytes[1] as char);
        if x == '?' && y == '?' {
            dirty.untracked += 1;
        } else {
            if x != ' ' && x != '!' {
                dirty.staged += 1;
            }
            if y != ' ' {
                dirty.unstaged += 1;
            }
        }
        // Rename/copy entries carry the original path as the next field.
        if x == 'R' || x == 'C' || y == 'R' || y == 'C' {
            let _ = entries.next();
        }
    }
    dirty
}

/// One path component whose name looks sensitive (.env*, keys,
/// credentials, sensitive homes) — the unified list in
/// `agent_activity` (Phase 7 review H2), checked for *every*
/// component of an ignored path, not just the basename:
/// `node_modules/.env` and `dist/id_rsa` are sensitive
/// wherever they sit (Phase 4 review H1).
fn is_sensitive_component(component: &str) -> bool {
    is_sensitive_name(component)
}

/// Only *regenerable* categories are exempt from blocking
/// worktree removal — the same set the executor may quarantine
/// as build output. Agent state, package/tool homes, local-CI
/// cache and `.git` are known categories too, but they are NOT
/// regenerable build output.
fn is_regenerable_dir_name(lower_name: &str) -> bool {
    matches!(
        Category::from_dir_name(lower_name),
        Some(
            Category::NodeModules
                | Category::RustTarget
                | Category::PythonVenv
                | Category::PythonCache
                | Category::NextBuild
                | Category::BuildOutput
        )
    )
}

/// An ancestor that stops a regenerable dir beneath it from
/// being exempt (`.ssh/node_modules/…`, `.claude/target/…`):
/// the regenerable leaf does not launder what contains it.
fn is_blocking_ancestor(lower_name: &str) -> bool {
    matches!(
        lower_name,
        ".ssh"
            | ".gnupg"
            | ".aws"
            | ".kube"
            | ".git"
            | ".cargo"
            | ".cache"
            | ".pnpm-store"
            | "pnpm-store"
            | ".npm"
            | ".yarn"
            | ".rustup"
            | "cursor"
    ) || Category::from_dir_name(lower_name) == Some(Category::AgentState)
}

/// Performance caps for the streamed ignored listing (H1).
/// Generous for real `node_modules`/`target` trees, finite so a
/// pathological tree cannot make proof unbounded. Hitting a cap
/// truncates the listing and blocks REMOVE (unproven remainder).
const IGNORED_ENTRY_CAP: u64 = 1_000_000;
const IGNORED_BYTE_CAP: u64 = 128 * 1024 * 1024;
const IGNORED_ENTRY_BYTE_CAP: usize = 64 * 1024;
/// Caps for the streamed index (submodule) listing.
const INDEX_ENTRY_CAP: u64 = 2_000_000;
const INDEX_BYTE_CAP: u64 = 256 * 1024 * 1024;

/// Incremental per-file ignored classifier (H1). The listing is
/// `ls-files --others --ignored --exclude-standard -z` *without*
/// `--directory`: collapsed directory entries hid exactly the
/// files that matter (`node_modules/.env`, a nested repo inside
/// `dist/`). Each entry is judged on its own path:
///
/// - any sensitive component, `.git`, `.gitmodules`, or agent
///   state anywhere in the path ⇒ `other` (blocks), even inside
///   a regenerable dir;
/// - an unexpanded directory entry (trailing `/` — git emits
///   these for nested repositories even without `--directory`)
///   ⇒ `other`: its contents were not proven;
/// - otherwise, a file under a regenerable ancestor whose own
///   ancestors are all non-blocking ⇒ regenerable;
/// - everything else ⇒ `other`.
#[derive(Default)]
struct IgnoredClassifier {
    summary: IgnoredSummary,
    seen_build_dirs: HashSet<String>,
}

impl IgnoredClassifier {
    fn classify(&mut self, entry: &str) {
        self.summary.total_entries += 1;
        let is_dir_entry = entry.ends_with('/');
        let components: Vec<&str> = entry.split('/').filter(|c| !c.is_empty()).collect();
        let lower: Vec<String> = components.iter().map(|c| c.to_ascii_lowercase()).collect();
        let sensitive = lower.iter().any(|c| is_sensitive_component(c));
        if sensitive && self.summary.sensitive_files.len() < 20 {
            self.summary.sensitive_files.push(entry.to_string());
        }
        let nested_marker = lower.iter().any(|c| c == ".git" || c == ".gitmodules");
        let agent_state = lower
            .iter()
            .any(|c| Category::from_dir_name(c) == Some(Category::AgentState));
        // First regenerable *ancestor* (not the basename: an
        // ignored file merely named `dist` is not build output),
        // with only non-blocking ancestors above it.
        let regenerable_at = (0..lower.len().saturating_sub(1)).find(|&i| {
            is_regenerable_dir_name(&lower[i])
                && !lower[..i].iter().any(|c| is_blocking_ancestor(c))
        });
        if !is_dir_entry && !sensitive && !nested_marker && !agent_state {
            if let Some(i) = regenerable_at {
                self.summary.regenerable_entries += 1;
                // Examples capped at 50; once full, stop tracking
                // distinct dirs so the dedup set stays bounded.
                if self.summary.build_dirs.len() < 50 {
                    let build_dir = format!("{}/", components[..=i].join("/"));
                    if self.seen_build_dirs.insert(build_dir.clone()) {
                        self.summary.build_dirs.push(build_dir);
                    }
                }
                return;
            }
        }
        self.summary.other_count += 1;
        if self.summary.other_examples.len() < 20 {
            self.summary.other_examples.push(entry.to_string());
        }
    }
}

#[cfg(test)]
fn summarize_ignored(stdout_z: &str) -> IgnoredSummary {
    let mut classifier = IgnoredClassifier::default();
    for entry in stdout_z.split('\0').filter(|e| !e.is_empty()) {
        classifier.classify(entry);
    }
    classifier.summary
}

/// Streamed ignored listing for one worktree (H1): per-file
/// classification, bounded memory, fail-closed caps. `None` =
/// listing failed (unknown, never "no ignored files").
fn ignored_summary(dir: &Path) -> Option<IgnoredSummary> {
    let mut classifier = IgnoredClassifier::default();
    let listing = stream_git_z(
        dir,
        &[
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "-z",
        ],
        IGNORED_ENTRY_CAP,
        IGNORED_BYTE_CAP,
        IGNORED_ENTRY_BYTE_CAP,
        &mut |entry| classifier.classify(entry),
    )?;
    classifier.summary.truncated = listing.truncated;
    Some(classifier.summary)
}

/// Submodule (gitlink) entries in the index: mode `160000` in
/// `ls-files --stage -z`, streamed with fail-closed caps.
/// Returns (count, capped examples); `None` = listing failed or
/// truncated (unknown, blocks REMOVE). `.gitmodules` presence
/// is checked separately by the caller — a gitlink without
/// `.gitmodules` is still a submodule.
fn submodule_entries(dir: &Path) -> Option<(u64, Vec<String>)> {
    let mut count: u64 = 0;
    let mut examples: Vec<String> = Vec::new();
    let listing = stream_git_z(
        dir,
        &["ls-files", "--stage", "-z"],
        INDEX_ENTRY_CAP,
        INDEX_BYTE_CAP,
        IGNORED_ENTRY_BYTE_CAP,
        &mut |entry| {
            // "<mode> <sha> <stage>\t<path>"
            if let Some((meta, path)) = entry.split_once('\t') {
                if meta.split_whitespace().next() == Some("160000") {
                    count += 1;
                    if examples.len() < 20 {
                        examples.push(path.to_string());
                    }
                }
            }
        },
    )?;
    if listing.truncated {
        return None;
    }
    Some((count, examples))
}

fn ref_exists(dir: &Path, refname: &str) -> bool {
    matches!(
        run_git(dir, &["show-ref", "--verify", "--quiet", refname]),
        Ok(out) if out.success
    )
}

/// Detect the default branch. Returns (branch name, ref to test ancestry
/// against, how it was detected).
fn detect_default_branch(
    dir: &Path,
    main_branch: Option<&str>,
) -> (Option<String>, Option<String>, String) {
    // 1. origin HEAD symref (what a clone sets up).
    if let Some(target) = git_ok(dir, &["symbolic-ref", "refs/remotes/origin/HEAD"]) {
        let target = target.trim();
        if let Some(branch) = target.strip_prefix("refs/remotes/origin/") {
            if ref_exists(dir, target) {
                return (
                    Some(branch.to_string()),
                    Some(target.to_string()),
                    "origin HEAD".to_string(),
                );
            }
        }
    }
    // 2. Conventional local branch names.
    for candidate in ["main", "master"] {
        let refname = format!("refs/heads/{candidate}");
        if ref_exists(dir, &refname) {
            return (
                Some(candidate.to_string()),
                Some(refname),
                format!("local branch '{candidate}' exists"),
            );
        }
    }
    // 3. Whatever the main worktree has checked out.
    if let Some(branch) = main_branch {
        let refname = format!("refs/heads/{branch}");
        if ref_exists(dir, &refname) {
            return (
                Some(branch.to_string()),
                Some(refname),
                "main worktree branch".to_string(),
            );
        }
    }
    (None, None, "could not detect a default branch".to_string())
}

// ---------------------------------------------------------------------------
// classifier
// ---------------------------------------------------------------------------

struct Signals {
    is_main: bool,
    bare: bool,
    locked: bool,
    prunable: bool,
    detached: bool,
    dirty: Option<DirtyState>,
    ignored_other: Option<u64>,
    ignored_sensitive: bool,
    /// Ignored listing hit its performance cap: remainder unproven.
    ignored_truncated: bool,
    /// Submodule/gitlink count; `None` = could not be listed.
    submodules: Option<u64>,
    has_gitmodules: bool,
    merged: Option<bool>,
    unpushed: Option<u64>,
    size_known: bool,
}

fn classify(s: &Signals) -> (Verdict, Vec<String>) {
    let mut keep: Vec<String> = Vec::new();
    let mut needs: Vec<String> = Vec::new();

    if s.is_main {
        keep.push("main worktree — never a removal candidate".into());
    }
    if s.bare {
        keep.push("bare repository directory".into());
    }
    if s.locked {
        keep.push("worktree is locked".into());
    }
    match &s.dirty {
        Some(d) if !d.is_clean() => keep.push(format!(
            "dirty: {} staged, {} unstaged, {} untracked — removal would lose work",
            d.staged, d.unstaged, d.untracked
        )),
        Some(_) => {}
        None => needs.push("working-tree status could not be read".into()),
    }

    // Commit-safety: merged and pushed are separate proofs; both required.
    match (s.merged, s.unpushed) {
        (Some(true), Some(0)) => {}
        (Some(false), Some(n @ 1..)) => keep.push(format!(
            "{n} commit(s) neither merged into the default branch nor pushed{}",
            if s.detached {
                " — detached HEAD, removal could orphan them"
            } else {
                ""
            }
        )),
        (Some(true), Some(n)) => needs.push(format!(
            "merged into the default branch locally, but {n} commit(s) are not on any remote-tracking branch (merge may be unpushed)"
        )),
        (Some(false), Some(0)) => needs.push(
            "fully pushed but not merged into the default branch (open PR / unfinished work?)"
                .into(),
        ),
        (Some(false), None) => needs.push(
            "not merged into the default branch, and pushed state is unknown (no remote)".into(),
        ),
        (Some(true), None) => needs.push(
            "merged into the default branch, but there is no remote to prove it is backed up"
                .into(),
        ),
        (None, _) => needs.push("merged state could not be determined".into()),
    }
    match s.ignored_other {
        Some(0) => {}
        Some(n) => needs.push(format!(
            "{n} ignored file(s)/dir(s) would be destroyed by removal{}",
            if s.ignored_sensitive {
                " (including sensitive-looking names like .env)"
            } else {
                ""
            }
        )),
        None => needs.push("ignored files could not be listed".into()),
    }
    if s.ignored_truncated {
        needs.push(
            "ignored-file listing hit Tidyard's safety cap and was cut short; \
             the remainder is unproven"
                .into(),
        );
    }
    match s.submodules {
        Some(0) => {}
        Some(n) => needs.push(format!(
            "{n} submodule(s) (gitlink entries) — nested checkouts Tidyard \
             does not remove"
        )),
        None => needs.push("submodule entries could not be listed".into()),
    }
    if s.has_gitmodules {
        needs.push(".gitmodules present — nested checkouts Tidyard does not remove".into());
    }
    if s.prunable {
        needs.push("stale worktree entry (directory missing, git marks it prunable)".into());
    }
    if !s.size_known && !s.bare {
        needs.push("size on disk could not be measured".into());
    }

    if !keep.is_empty() {
        keep.extend(needs);
        (Verdict::KeepActive, keep)
    } else if !needs.is_empty() {
        (Verdict::NeedsDecision, needs)
    } else {
        (
            Verdict::Remove,
            vec![
                "clean, merged into the default branch, fully pushed, no ignored files of value"
                    .into(),
            ],
        )
    }
}

// ---------------------------------------------------------------------------
// report builder
// ---------------------------------------------------------------------------

/// Build the worktrees report for the repo containing `path`
/// (any path inside any worktree, or the bare repo dir).
pub fn worktrees_report(path: &Path) -> Result<WorktreesReport, GitError> {
    let started = Instant::now();

    // Filter preflight before the first git invocation in this
    // repo (H2): the raw local-config read must see the config
    // as it stands, and a refusal downgrades every worktree's
    // status read in the report.
    let early_filter_refusal = filter_preflight(path);

    // git present?
    run_git(path, &["--version"])?;
    // Inside a repo? (--git-common-dir works for linked worktrees and bare.)
    let common = match run_git(path, &["rev-parse", "--git-common-dir"]) {
        Ok(out) if out.success => out.stdout.trim().to_string(),
        Ok(_) => return Err(GitError::NotARepo(path.to_path_buf())),
        Err(e) => return Err(e),
    };
    let _ = common; // discovery only; worktree list is the source of truth

    let list_out = run_git(path, &["worktree", "list", "--porcelain"])?;
    if !list_out.success {
        return Err(GitError::CommandFailed {
            args: "worktree list --porcelain".into(),
            stderr: list_out.stderr,
        });
    }
    let raw = parse_worktree_list(&list_out.stdout);
    if raw.is_empty() {
        return Err(GitError::NotARepo(path.to_path_buf()));
    }
    let repo_path = raw[0].path.clone();
    let main_branch = raw[0].branch.clone();

    let remotes: Vec<String> = git_ok(path, &["remote"])
        .map(|s| s.lines().map(str::to_string).collect())
        .unwrap_or_default();
    let has_remote = !remotes.is_empty();

    let (default_branch, default_ref, default_source) =
        detect_default_branch(path, main_branch.as_deref());

    let stash_count = git_ok(path, &["stash", "list", "--format=%gd"])
        .map(|s| s.lines().filter(|l| !l.is_empty()).count() as u64);

    let now_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    let mut worktrees = Vec::new();
    for (idx, w) in raw.iter().enumerate() {
        worktrees.push(inspect_worktree(
            w,
            idx == 0,
            default_ref.as_deref(),
            has_remote,
            now_unix,
            true,
            early_filter_refusal.clone(),
        ));
    }

    let mut totals = VerdictTotals::default();
    for w in &worktrees {
        let bytes = w.size.as_ref().map(|s| s.allocated_bytes).unwrap_or(0);
        match w.verdict {
            Verdict::Remove => {
                totals.remove_count += 1;
                totals.remove_bytes += bytes;
            }
            Verdict::NeedsDecision => {
                totals.needs_decision_count += 1;
                totals.needs_decision_bytes += bytes;
            }
            Verdict::KeepActive => {
                totals.keep_active_count += 1;
                totals.keep_active_bytes += bytes;
            }
        }
    }

    Ok(WorktreesReport {
        requested_path: path.to_path_buf(),
        repo_path,
        default_branch,
        default_ref,
        default_branch_source: default_source,
        remotes,
        stash_count,
        worktrees,
        totals,
        caveats: vec![
            "No fetch was performed: pushed/merged state reflects local remote-tracking refs as of the last fetch.".into(),
            "Squash-merged or rebase-merged branches look unmerged to ancestry checks (known false-KEEP; never a false REMOVE).".into(),
            "A REMOVE verdict proves git state only, not that no agent is using the worktree. Recent file/session activity is shown as evidence and downgrades REMOVE to Check first only when recent_activity_blocks_remove is on (default off); absence of activity never proves inactivity.".into(),
            "Main worktree size includes the shared .git directory; linked worktrees do not.".into(),
            "Age is last-commit age, not last-use.".into(),
        ],
        elapsed_ms: started.elapsed().as_millis() as u64,
    })
}

/// Fresh verdict of the git worktree owning `item_path` (v0.2 Phase 2
/// executor re-proof). Recomputes that one worktree's dirty / ignored /
/// merged / pushed proofs at call time (read-only git, never fetches,
/// no size scan). `Ok(None)` means git says the path is not in a repo;
/// callers that independently saw a `.git` ancestor must treat `None`
/// as unknown, not as "no owner". Bare repos and any other ambiguity
/// are `Err` (unknown is never safe).
#[derive(Debug, Clone, Serialize)]
pub struct OwnerWorktreeState {
    pub path: PathBuf,
    pub is_main: bool,
    /// Fresh dirty state (`None` = unknown). The executor's
    /// main-worktree rule (Phase 2 review P2-8) needs this
    /// separately from the worktree-removal verdict: a main
    /// worktree is never a removal candidate, but its regenerable
    /// build dirs may still be cleaned when it is clean.
    pub dirty: Option<DirtyState>,
    pub verdict: Verdict,
    pub reasons: Vec<String>,
    pub checks: Vec<Check>,
    pub ignored: Option<IgnoredSummary>,
    /// Fresh newest-file mtime anywhere in the owning
    /// worktree (Phase 7 review H1): D7 recent activity in
    /// the project must reach the executor re-proof for a
    /// build dir inside it, not only discovery classification.
    /// `None` = bare/missing/no files seen.
    pub newest_file_mtime_unix: Option<i64>,
}

fn same_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    let canon = |p: &Path| {
        std::fs::canonicalize(p)
            .map(|c| {
                // Strip the Windows verbatim prefix canonicalize adds,
                // so it can compare equal to git's plain paths.
                let text = c.to_string_lossy().into_owned();
                PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text).to_string())
            })
            .unwrap_or_else(|_| p.to_path_buf())
    };
    canon(a) == canon(b)
}

/// Fresh full state of one worktree for the v0.2 Phase 4 executor
/// re-proof: the inspected worktree (with size scan, so newest-file
/// mtime evidence is fresh), the main worktree path, and every
/// registered worktree path (overlap guards). Read-only.
#[derive(Debug, Clone)]
pub(crate) struct WorktreeReproof {
    pub info: WorktreeInfo,
    pub main_path: PathBuf,
    pub registered_paths: Vec<PathBuf>,
}

/// Re-prove the worktree at `path` (its top level, not a subdir —
/// the executor canonicalises and compares identity itself).
/// `Ok(None)` = git says the path is not in a repo.
pub(crate) fn reprove_worktree(path: &Path) -> Result<Option<WorktreeReproof>, GitError> {
    match inspect_owner(path, true)? {
        Some((info, raw)) => Ok(Some(WorktreeReproof {
            main_path: raw[0].path.clone(),
            registered_paths: raw.iter().map(|w| w.path.clone()).collect(),
            info,
        })),
        None => Ok(None),
    }
}

/// Sha the local branch ref points at, or `None` when it does not
/// exist / cannot be read (unknown is never "branch kept").
pub(crate) fn branch_ref_sha(dir: &Path, branch: &str) -> Option<String> {
    let refname = format!("refs/heads/{branch}^{{commit}}");
    git_ok(dir, &["rev-parse", "--verify", "--quiet", &refname])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Index entries whose local modifications `git status` hides:
/// assume-unchanged (lowercase `ls-files -v` tag) and
/// skip-worktree (`S`). A modified file behind either bit looks
/// clean, and `git worktree remove` would delete the modification
/// silently — the Phase 4 executor refuses such copies.
/// `None` = could not list (unknown is never safe).
pub(crate) fn hidden_index_entries(dir: &Path) -> Option<Vec<String>> {
    let out = git_ok(dir, &["ls-files", "-v", "-z"])?;
    let mut hidden = Vec::new();
    for entry in out.split('\0').filter(|e| e.len() > 2) {
        let tag = entry.as_bytes()[0] as char;
        if tag.is_ascii_lowercase() || tag == 'S' {
            hidden.push(entry[2..].to_string());
        }
    }
    Some(hidden)
}

/// Every path git currently registers as a worktree of the repo
/// containing `dir`. Read-only.
pub(crate) fn registered_worktree_paths(dir: &Path) -> Result<Vec<PathBuf>, GitError> {
    let list_out = run_git(dir, &["worktree", "list", "--porcelain"])?;
    if !list_out.success {
        return Err(GitError::CommandFailed {
            args: "worktree list --porcelain".into(),
            stderr: list_out.stderr,
        });
    }
    Ok(parse_worktree_list(&list_out.stdout)
        .into_iter()
        .map(|w| w.path)
        .collect())
}

/// THE one mutating git command in Tidyard (v0.2 Phase 4):
/// `git worktree remove <registered-path>`, run from the main
/// worktree through the same hardened invocation as every read
/// (repo-location env cleared, fsmonitor off). **Never `--force`**:
/// no force path exists anywhere; git itself refusing a dirty /
/// untracked / locked tree is the backstop for the residual race.
/// The branch is kept by git semantics; the caller verifies the
/// branch ref afterwards. Reachable only from the worktree
/// executor after its double re-proof.
pub(crate) fn remove_worktree(
    main_path: &Path,
    registered_path: &Path,
) -> Result<GitOutput, GitError> {
    let registered = registered_path.to_string_lossy().into_owned();
    run_git(main_path, &["worktree", "remove", &registered])
}

pub fn owner_worktree_state(item_path: &Path) -> Result<Option<OwnerWorktreeState>, GitError> {
    // Measure (size scan) so newest-file mtime is fresh (H1):
    // without it the executor could not re-prove D7 owner
    // activity. The scan is the same parallel walk discovery
    // already runs over the worktree.
    match inspect_owner(item_path, true)? {
        Some((info, _raw)) => Ok(Some(OwnerWorktreeState {
            path: info.path,
            is_main: info.is_main,
            dirty: info.dirty.clone(),
            verdict: info.verdict,
            reasons: info.reasons,
            checks: info.checks,
            ignored: info.ignored,
            newest_file_mtime_unix: info.newest_file_mtime_unix,
        })),
        None => Ok(None),
    }
}

/// Inspect the worktree owning `item_path`; shared by the Phase 2
/// owner re-proof (no size scan) and the Phase 4 removal re-proof
/// (size scan for fresh bytes + newest-file mtime).
fn inspect_owner(
    item_path: &Path,
    measure_size: bool,
) -> Result<Option<(WorktreeInfo, Vec<RawWorktree>)>, GitError> {
    // Filter preflight before the first git invocation in this
    // repo (H2), as in worktrees_report.
    let early_filter_refusal = filter_preflight(item_path);
    // In a repo at all? (--git-common-dir works for linked worktrees
    // and bare repos; failure here is "not a repo" or unreadable git
    // state — the caller distinguishes via its own .git-ancestor check.)
    let common = run_git(item_path, &["rev-parse", "--git-common-dir"])?;
    if !common.success {
        return Ok(None);
    }
    let top = run_git(item_path, &["rev-parse", "--show-toplevel"])?;
    if !top.success {
        // The bare repo directory itself is a registered worktree
        // entry (first, `bare`): return it so callers can label it
        // excluded, never a removal candidate. Anything else
        // inside a git dir has no provable owning worktree:
        // unknown, never "no owner".
        if let Ok(list_out) = run_git(item_path, &["worktree", "list", "--porcelain"]) {
            if list_out.success {
                let raw = parse_worktree_list(&list_out.stdout);
                if let Some(first) = raw.first() {
                    if first.bare && same_path(&first.path, item_path) {
                        let now_unix = SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .map(|d| d.as_secs() as i64)
                            .unwrap_or(0);
                        let info = inspect_worktree(
                            first,
                            true,
                            None,
                            false,
                            now_unix,
                            false,
                            early_filter_refusal.clone(),
                        );
                        return Ok(Some((info, raw)));
                    }
                }
            }
        }
        return Err(GitError::CommandFailed {
            args: "rev-parse --show-toplevel".into(),
            stderr: format!(
                "path is inside a git directory or bare repository: {}",
                top.stderr.trim()
            ),
        });
    }
    let toplevel = PathBuf::from(top.stdout.trim());
    let list_out = run_git(&toplevel, &["worktree", "list", "--porcelain"])?;
    if !list_out.success {
        return Err(GitError::CommandFailed {
            args: "worktree list --porcelain".into(),
            stderr: list_out.stderr,
        });
    }
    let raw = parse_worktree_list(&list_out.stdout);
    let Some((idx, w)) = raw
        .iter()
        .enumerate()
        .find(|(_, w)| same_path(&w.path, &toplevel))
    else {
        return Err(GitError::CommandFailed {
            args: "worktree list --porcelain".into(),
            stderr: format!(
                "owning worktree {} not found in worktree list",
                toplevel.display()
            ),
        });
    };
    let main_branch = raw[0].branch.clone();
    let remotes: Vec<String> = git_ok(&toplevel, &["remote"])
        .map(|s| s.lines().map(str::to_string).collect())
        .unwrap_or_default();
    let (_branch, default_ref, _source) = detect_default_branch(&toplevel, main_branch.as_deref());
    let now_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let info = inspect_worktree(
        w,
        idx == 0,
        default_ref.as_deref(),
        !remotes.is_empty(),
        now_unix,
        measure_size,
        early_filter_refusal,
    );
    Ok(Some((info, raw)))
}

fn inspect_worktree(
    w: &RawWorktree,
    is_main: bool,
    default_ref: Option<&str>,
    has_remote: bool,
    now_unix: i64,
    measure_size: bool,
    early_filter_refusal: Option<String>,
) -> WorktreeInfo {
    let dir = &w.path;
    let exists = dir.is_dir();
    let mut checks: Vec<Check> = Vec::new();

    // HEAD info.
    let (head_subject, head_time) = if exists && !w.bare {
        match git_ok(dir, &["log", "-1", "--format=%ct%x00%s", "HEAD"]) {
            Some(out) => {
                let mut parts = out.trim_end().splitn(2, '\0');
                let time = parts.next().and_then(|t| t.trim().parse::<i64>().ok());
                let subject = parts.next().map(str::to_string);
                (subject, time)
            }
            None => (None, None),
        }
    } else {
        (None, None)
    };
    let age_days = head_time.map(|t| ((now_unix - t).max(0)) / 86_400);

    // Filter-driver preflight (H2) before status: status is the
    // one read that can execute clean-filter drivers. A
    // non-allowlisted driver refuses the read; dirty stays
    // unknown (never safe), the driver never runs.
    let filter_refusal = if exists && !w.bare {
        // Early refusal (before any git ran in this repo) wins;
        // otherwise preflight this worktree's own config scope
        // (its config.worktree may define a driver the early
        // read, from another worktree, could not see).
        early_filter_refusal.or_else(|| filter_preflight(dir))
    } else {
        None
    };
    match &filter_refusal {
        Some(why) => checks.push(Check::fail("filter-drivers", why.clone())),
        None if exists && !w.bare => checks.push(Check::pass(
            "filter-drivers",
            "no non-allowlisted filter driver configured",
        )),
        None => {}
    }

    // Dirty state.
    let dirty = if exists && !w.bare && filter_refusal.is_none() {
        git_ok(
            dir,
            &["status", "--porcelain=v1", "-z", "--untracked-files=normal"],
        )
        .map(|out| parse_status_porcelain_z(&out))
    } else {
        None
    };
    match &dirty {
        Some(d) if d.is_clean() => {
            checks.push(Check::pass("clean", "no staged/unstaged/untracked changes"))
        }
        Some(d) => checks.push(Check::fail(
            "clean",
            format!(
                "{} staged, {} unstaged, {} untracked",
                d.staged, d.unstaged, d.untracked
            ),
        )),
        None => checks.push(Check::unknown(
            "clean",
            if filter_refusal.is_some() {
                "status not run: non-allowlisted filter driver configured"
            } else {
                "status unavailable (bare/missing/unreadable)"
            },
        )),
    }

    // Ignored files (names only; contents never read), per-file
    // streaming classification without --directory (H1).
    let ignored = if exists && !w.bare {
        ignored_summary(dir)
    } else {
        None
    };
    match &ignored {
        Some(i) if i.other_count == 0 && !i.truncated => checks.push(Check::pass(
            "ignored-files",
            if i.build_dirs.is_empty() {
                "no ignored files".to_string()
            } else {
                format!(
                    "only regenerable ignored dirs: {} ({} file(s) classified)",
                    i.build_dirs.join(", "),
                    i.regenerable_entries
                )
            },
        )),
        Some(i) => checks.push(Check::fail(
            "ignored-files",
            format!(
                "{} ignored entr(ies) would be lost, e.g. {}{}",
                i.other_count,
                i.other_examples.join(", "),
                if i.truncated {
                    " (listing hit the safety cap; remainder unproven)"
                } else {
                    ""
                }
            ),
        )),
        None => checks.push(Check::unknown(
            "ignored-files",
            "could not list ignored files",
        )),
    }

    // Submodules: gitlink (mode 160000) index entries plus a
    // .gitmodules file (L1). Either blocks REMOVE.
    let has_gitmodules = exists && !w.bare && dir.join(".gitmodules").exists();
    let (submodule_count, submodule_examples, submodules_unknown) = if exists && !w.bare {
        match submodule_entries(dir) {
            Some((count, examples)) => (count, examples, false),
            None => (0, Vec::new(), true),
        }
    } else {
        (0, Vec::new(), false)
    };
    if submodule_count > 0 || has_gitmodules {
        checks.push(Check::fail(
            "submodules",
            format!(
                "{} gitlink entr(ies){}: {}",
                submodule_count,
                if has_gitmodules {
                    ", .gitmodules present"
                } else {
                    ""
                },
                submodule_examples.join(", ")
            ),
        ));
    } else if submodules_unknown {
        checks.push(Check::unknown(
            "submodules",
            "could not list index entries for gitlinks",
        ));
    } else if exists && !w.bare {
        checks.push(Check::pass("submodules", "no submodule entries"));
    }

    // Merged into default branch?
    let merged = match (exists, default_ref, &w.head) {
        (true, Some(dref), Some(_)) => {
            match run_git(dir, &["merge-base", "--is-ancestor", "HEAD", dref]) {
                Ok(out) if out.code == Some(0) => Some(true),
                Ok(out) if out.code == Some(1) => Some(false),
                _ => None,
            }
        }
        _ => None,
    };
    match merged {
        Some(true) => checks.push(Check::pass(
            "merged",
            format!(
                "HEAD is an ancestor of {}",
                default_ref.unwrap_or("default branch")
            ),
        )),
        Some(false) => checks.push(Check::fail(
            "merged",
            format!(
                "HEAD is not merged into {}",
                default_ref.unwrap_or("default branch")
            ),
        )),
        None => checks.push(Check::unknown(
            "merged",
            "no default branch / no HEAD / check failed",
        )),
    }

    // Upstream + ahead/behind.
    let upstream = if exists && !w.bare && w.branch.is_some() {
        git_ok(
            dir,
            &[
                "rev-parse",
                "--abbrev-ref",
                "--symbolic-full-name",
                "@{upstream}",
            ],
        )
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    } else {
        None
    };
    let (ahead, behind) = if upstream.is_some() {
        match git_ok(
            dir,
            &["rev-list", "--left-right", "--count", "HEAD...@{upstream}"],
        ) {
            Some(out) => {
                let mut it = out.split_whitespace();
                (
                    it.next().and_then(|v| v.parse().ok()),
                    it.next().and_then(|v| v.parse().ok()),
                )
            }
            None => (None, None),
        }
    } else {
        (None, None)
    };

    // Commits not on any remote-tracking branch.
    let unpushed = if exists && has_remote && w.head.is_some() {
        git_ok(dir, &["rev-list", "--count", "HEAD", "--not", "--remotes"])
            .and_then(|out| out.trim().parse::<u64>().ok())
    } else {
        None
    };
    match unpushed {
        Some(0) => checks.push(Check::pass(
            "pushed",
            "every commit is on a remote-tracking branch",
        )),
        Some(n) => checks.push(Check::fail(
            "pushed",
            format!("{n} commit(s) not on any remote-tracking branch"),
        )),
        None => checks.push(Check::unknown(
            "pushed",
            if has_remote {
                "check failed"
            } else {
                "no remote configured"
            },
        )),
    }

    // Size via Spike 1 scanner (also yields newest file mtime).
    // Owner re-proof (Phase 2 executor) skips the size scan: size is
    // accounting, not a safety proof for the owning worktree, and
    // re-scanning a whole worktree per cleaned item would be wasteful.
    let scan_report = if exists && !w.bare && measure_size {
        scan(
            dir,
            &ScanOptions {
                top_n: 5,
                threads: 0,
                stay_on_device: false,
                include_top_files: false,
            },
        )
        .ok()
    } else {
        None
    };
    let newest_file_mtime_unix = scan_report
        .as_ref()
        .and_then(|r| r.totals.newest_file_mtime_unix);
    let size = scan_report.map(|r| WorktreeSize {
        files: r.totals.files,
        apparent_bytes: r.totals.apparent_bytes,
        allocated_bytes: r.totals.allocated_bytes,
        categories: r.categories,
    });

    // Recent-activity signal (Phase C evidence; Phase 7 D7):
    // git verdict is decided by git proof alone here. The
    // classifier downgrades REMOVE to Check first only when
    // `recent_activity_blocks_remove` is explicitly on
    // (default off = evidence only); see
    // docs/v0.2/phase-7-design.md.
    const RECENT_ACTIVITY_SECS: i64 = 60 * 60;
    match newest_file_mtime_unix {
        Some(mtime) if now_unix - mtime < RECENT_ACTIVITY_SECS => {
            let mins = ((now_unix - mtime).max(0)) / 60;
            checks.push(Check::fail(
                "recent-activity",
                format!("newest file modified {mins}m ago — possible active agent"),
            ));
        }
        Some(mtime) => {
            let hours = ((now_unix - mtime).max(0)) / 3600;
            // M3: neutral/unknown, never a pass.
            checks.push(Check::unknown(
                "recent-activity",
                format!(
                    "newest file seen modified {hours}h ago; no recent change was \
                     seen, but that does not prove nobody is working here"
                ),
            ));
        }
        None => checks.push(Check::unknown(
            "recent-activity",
            "no file mtimes available (bare/missing/empty)",
        )),
    }

    let signals = Signals {
        is_main,
        bare: w.bare,
        locked: w.locked,
        prunable: w.prunable,
        detached: w.detached,
        dirty: dirty.clone(),
        ignored_other: ignored.as_ref().map(|i| i.other_count),
        ignored_sensitive: ignored
            .as_ref()
            .map(|i| !i.sensitive_files.is_empty())
            .unwrap_or(false),
        ignored_truncated: ignored.as_ref().map(|i| i.truncated).unwrap_or(false),
        submodules: if submodules_unknown {
            None
        } else {
            Some(submodule_count)
        },
        has_gitmodules,
        merged,
        unpushed,
        // When size was deliberately not measured (owner re-proof),
        // it must not downgrade the verdict: it is not a proof input.
        size_known: size.is_some() || !measure_size,
    };
    let (verdict, mut reasons) = classify(&signals);
    if let Some(why) = &filter_refusal {
        reasons.push(why.clone());
    }
    if let Some(mtime) = newest_file_mtime_unix {
        if now_unix - mtime < RECENT_ACTIVITY_SECS {
            let mins = ((now_unix - mtime).max(0)) / 60;
            reasons.push(format!(
                "recent activity: newest file modified {mins}m ago — possible \
                 active agent"
            ));
        }
    }

    WorktreeInfo {
        path: w.path.clone(),
        is_main,
        bare: w.bare,
        branch: w.branch.clone(),
        detached: w.detached,
        locked: w.locked,
        lock_reason: w.lock_reason.clone(),
        prunable: w.prunable,
        prunable_reason: w.prunable_reason.clone(),
        head_sha: w.head.clone(),
        head_subject,
        head_time_unix: head_time,
        age_days,
        dirty,
        ignored,
        filter_refusal,
        submodule_count,
        submodule_examples,
        submodules_unknown,
        has_gitmodules,
        merged_into_default: merged,
        upstream,
        ahead_of_upstream: ahead,
        behind_upstream: behind,
        unpushed_commits: unpushed,
        newest_file_mtime_unix,
        size,
        verdict,
        reasons,
        checks,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_command_is_hardened() {
        // Phase 4 review H2: no pager, no signature display (no
        // gpg), hooks at a nonexistent dir, fsmonitor off, and
        // the dangerous inherited environment cleared.
        let cmd = git_command(Path::new("/yard/repo"), &["status"]);
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args.first().map(String::as_str), Some("--no-pager"));
        for setting in [
            "core.fsmonitor=false",
            "log.showSignature=false",
            &format!("core.hooksPath={}", no_hooks_path()),
        ] {
            assert!(
                args.windows(2).any(|w| w[0] == "-c" && w[1] == setting),
                "{setting} must be set: {args:?}"
            );
        }
        for var in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_CONFIG_COUNT",
            "GIT_CONFIG_GLOBAL",
            "GIT_CONFIG_SYSTEM",
            "GIT_ATTR_SOURCE",
            "GIT_EXEC_PATH",
            "GIT_PAGER",
            "GIT_EXTERNAL_DIFF",
            "GIT_ASKPASS",
            "GIT_SSH",
            "GIT_SSH_COMMAND",
            "GIT_TRACE",
        ] {
            assert!(
                cmd.get_envs().any(|(k, v)| k == var && v.is_none()),
                "{var} must be removed from the git environment"
            );
        }
    }

    #[test]
    fn env_clear_expands_pattern_families() {
        let cleared = env_vars_to_clear([
            "GIT_CONFIG_COUNT".to_string(),
            "GIT_CONFIG_KEY_0".to_string(),
            "GIT_CONFIG_VALUE_12".to_string(),
            "GIT_TRACE_PACKET".to_string(),
            "GIT_TRACE2_EVENT".to_string(),
            "GIT_SSH_ASKPASS".to_string(),
            "GIT_AUTHOR_NAME".to_string(),
            "PATH".to_string(),
        ]);
        for var in [
            "GIT_CONFIG_KEY_0",
            "GIT_CONFIG_VALUE_12",
            "GIT_TRACE_PACKET",
            "GIT_TRACE2_EVENT",
            "GIT_SSH_ASKPASS",
        ] {
            assert!(cleared.iter().any(|v| v == var), "{var} cleared");
        }
        assert!(!cleared.iter().any(|v| v == "GIT_AUTHOR_NAME"));
        assert!(!cleared.iter().any(|v| v == "PATH"));
    }

    #[test]
    fn filter_allowlist_only_standard_git_lfs() {
        // Standard LFS shapes, incl. a quoted Windows path.
        assert!(filter_command_allowlisted(
            "lfs",
            "clean",
            "git-lfs clean -- %f"
        ));
        assert!(filter_command_allowlisted(
            "lfs",
            "smudge",
            "git-lfs smudge -- %f"
        ));
        assert!(filter_command_allowlisted(
            "lfs",
            "process",
            "git-lfs filter-process"
        ));
        assert!(filter_command_allowlisted(
            "lfs",
            "clean",
            r#""C:\Program Files\Git LFS\git-lfs.exe" clean -- %f"#
        ));
        // Anything else refuses: other drivers, lfs redefined,
        // shell wrappers, extra arguments.
        for (driver, key, command) in [
            ("evil", "clean", "touch /tmp/pwned; cat"),
            ("lfs", "clean", "touch /tmp/pwned; cat"),
            ("lfs", "clean", "sh -c 'git-lfs clean -- %f'"),
            ("lfs", "clean", "git-lfs clean -- %f; touch /tmp/pwned"),
            ("crypt", "smudge", "git-crypt smudge"),
            ("lfs", "process", "git-lfs filter-process --evil"),
        ] {
            assert!(
                !filter_command_allowlisted(driver, key, command),
                "{driver}/{key}: {command}"
            );
        }
        // Refusal names driver/key, never the command value.
        let refusal = filter_refusal_for(&[(
            "evil".to_string(),
            "clean".to_string(),
            "secret-command".to_string(),
        )])
        .unwrap();
        assert!(refusal.contains("evil"));
        assert!(!refusal.contains("secret-command"));
        assert!(filter_refusal_for(&[(
            "lfs".to_string(),
            "clean".to_string(),
            "git-lfs clean -- %f".to_string(),
        )])
        .is_none());
    }

    #[test]
    fn filter_config_parsing_both_forms() {
        let z = "filter.lfs.clean\ngit-lfs clean -- %f\0filter.evil.process\nrun-me\0";
        let entries = parse_filter_config_z(z);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[1].0, "evil");

        let file = "[core]\n\tbare = false\n[filter \"evil\"]\n\tclean = run-me\n\
                    [filter.lfs]\n\tsmudge = git-lfs smudge -- %f\n\trequired = true\n";
        let entries = parse_filter_config_file(file);
        assert_eq!(entries.len(), 2, "{entries:?}");
        assert!(filter_refusal_for(&entries).is_some());
    }

    #[test]
    fn parse_porcelain_list() {
        let text = "worktree /home/dev/repo\nHEAD abc123\nbranch refs/heads/main\n\nworktree /home/dev/repo-wt\nHEAD def456\ndetached\nlocked agent running\n\nworktree /home/dev/gone\nHEAD 999aaa\nbranch refs/heads/old\nprunable gitdir file points to non-existent location\n";
        let list = parse_worktree_list(text);
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].branch.as_deref(), Some("main"));
        assert!(list[1].detached && list[1].locked);
        assert_eq!(list[1].lock_reason.as_deref(), Some("agent running"));
        assert!(list[2].prunable);
    }

    #[test]
    fn parse_status_counts_and_renames() {
        // staged modify, unstaged modify, untracked, staged rename (2 fields)
        let out = "M  a.rs\0 M b.rs\0?? c.txt\0R  new.rs\0old.rs\0";
        let d = parse_status_porcelain_z(out);
        assert_eq!((d.staged, d.unstaged, d.untracked), (2, 1, 1));
    }

    #[test]
    fn ignored_summary_splits_build_dirs_and_sensitive() {
        // Per-file entries (no --directory collapse, H1).
        let out =
            "node_modules/pkg/index.js\0target/debug/app\0.env\0local.db\0notes/scratch.txt\0";
        let s = summarize_ignored(out);
        assert_eq!(s.build_dirs, vec!["node_modules/", "target/"]);
        assert_eq!(s.other_count, 3);
        assert_eq!(s.total_entries, 5);
        assert_eq!(s.regenerable_entries, 2);
        assert_eq!(s.sensitive_files, vec![".env".to_string()]);
    }

    #[test]
    fn ignored_sensitive_or_nested_repo_inside_regenerable_blocks() {
        // H1: the collapsed-directory listing hid all of these.
        let out = concat!(
            "node_modules/pkg/index.js\0",
            "node_modules/.env\0",
            "node_modules/id_rsa\0",
            "dist/app.js\0",
            "dist/nested/\0",
            "node_modules/nested/.git/config\0",
            "target/.claude/settings.json\0",
        );
        let s = summarize_ignored(out);
        assert_eq!(s.regenerable_entries, 2, "{s:?}");
        assert_eq!(s.other_count, 5, "other: {:?}", s.other_examples);
        assert!(s.sensitive_files.contains(&"node_modules/.env".to_string()));
        assert!(s
            .sensitive_files
            .contains(&"node_modules/id_rsa".to_string()));
        assert!(s.other_examples.contains(&"dist/nested/".to_string()));
    }

    #[test]
    fn ignored_exemption_only_regenerable_categories() {
        // Round 2 M4: known-but-not-regenerable categories must
        // block REMOVE, not be exempted as "build dirs".
        let out = concat!(
            "node_modules/a.js\0target/a\0.venv/a\0__pycache__/a.pyc\0.next/a\0dist/a.js\0",
            "pkg/node_modules/a.js\0",
            ".claude/a\0.github-copilot/a\0github.copilot-chat/a\0",
            ".cargo/a\0.cache/a\0.pnpm-store/a\0.npm/a\0.yarn/a\0.rustup/a\0",
            ".git/config\0.act/a\0",
            ".ssh/node_modules/a.js\0.claude/target/a\0",
            "dist\0",
        );
        let s = summarize_ignored(out);
        assert_eq!(s.build_dirs.len(), 7, "build_dirs: {:?}", s.build_dirs);
        assert_eq!(s.regenerable_entries, 7);
        // 13 non-regenerable + a bare file named `dist`.
        assert_eq!(s.other_count, 14, "other: {:?}", s.other_examples);
    }

    fn base_signals() -> Signals {
        Signals {
            is_main: false,
            bare: false,
            locked: false,
            prunable: false,
            detached: false,
            dirty: Some(DirtyState::default()),
            ignored_other: Some(0),
            ignored_sensitive: false,
            ignored_truncated: false,
            submodules: Some(0),
            has_gitmodules: false,
            merged: Some(true),
            unpushed: Some(0),
            size_known: true,
        }
    }

    #[test]
    fn classifier_matrix() {
        assert_eq!(classify(&base_signals()).0, Verdict::Remove);

        let mut s = base_signals();
        s.is_main = true;
        assert_eq!(classify(&s).0, Verdict::KeepActive);

        let mut s = base_signals();
        s.dirty = Some(DirtyState {
            staged: 0,
            unstaged: 1,
            untracked: 0,
        });
        assert_eq!(classify(&s).0, Verdict::KeepActive);

        // Unmerged + unpushed: keep.
        let mut s = base_signals();
        s.merged = Some(false);
        s.unpushed = Some(2);
        assert_eq!(classify(&s).0, Verdict::KeepActive);

        // Merged but unpushed: needs decision.
        let mut s = base_signals();
        s.unpushed = Some(1);
        assert_eq!(classify(&s).0, Verdict::NeedsDecision);

        // Pushed but unmerged: needs decision.
        let mut s = base_signals();
        s.merged = Some(false);
        assert_eq!(classify(&s).0, Verdict::NeedsDecision);

        // No remote: unknown pushed state, never remove.
        let mut s = base_signals();
        s.unpushed = None;
        assert_eq!(classify(&s).0, Verdict::NeedsDecision);

        // Ignored .env blocks remove.
        let mut s = base_signals();
        s.ignored_other = Some(1);
        s.ignored_sensitive = true;
        assert_eq!(classify(&s).0, Verdict::NeedsDecision);

        // Unknown dirty state blocks remove.
        let mut s = base_signals();
        s.dirty = None;
        assert_eq!(classify(&s).0, Verdict::NeedsDecision);

        // Detached unique commits: keep (orphan risk).
        let mut s = base_signals();
        s.detached = true;
        s.merged = Some(false);
        s.unpushed = Some(1);
        assert_eq!(classify(&s).0, Verdict::KeepActive);

        // Truncated ignored listing / submodules / .gitmodules /
        // unknown submodule listing all block REMOVE.
        let mut s = base_signals();
        s.ignored_truncated = true;
        assert_eq!(classify(&s).0, Verdict::NeedsDecision);
        let mut s = base_signals();
        s.submodules = Some(1);
        assert_eq!(classify(&s).0, Verdict::NeedsDecision);
        let mut s = base_signals();
        s.submodules = None;
        assert_eq!(classify(&s).0, Verdict::NeedsDecision);
        let mut s = base_signals();
        s.has_gitmodules = true;
        assert_eq!(classify(&s).0, Verdict::NeedsDecision);
    }
}
