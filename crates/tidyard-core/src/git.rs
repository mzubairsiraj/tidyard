//! Git worktree safety checks + classifier (Spike 3).
//!
//! Read-only by construction: we shell out to the real `git` CLI (per the
//! research: plumbing from the canonical implementation beats a library for
//! safety-critical checks) and only ever run read commands — `worktree
//! list`, `status`, `ls-files`, `merge-base --is-ancestor`, `rev-list`,
//! `log`, `remote`, `stash list`. Never `fetch` (it mutates refs; remote
//! state is whatever the last fetch left, and the report says so), never
//! `worktree remove/prune`, `branch -D`, `clean`, `reset`, `checkout`.
//! `--no-optional-locks` also stops `git status` from refreshing the index
//! file, so even `.git/index` is untouched.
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

use crate::category::Category;
use crate::item::Verdict;
use crate::report::CategoryTotal;
use crate::scan::{scan, ScanOptions};
use serde::Serialize;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command;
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
    /// Collapsed ignored directories that are known build/dependency dirs
    /// (node_modules, target, …) — regenerable, do not block REMOVE.
    pub build_dirs: Vec<String>,
    /// Ignored files/dirs that are not known build output. Removal would
    /// destroy them; they block REMOVE. Count is of ls-files entries
    /// (a collapsed directory counts once).
    pub other_count: u64,
    /// First examples of `other` entries (names only, contents never read).
    pub other_examples: Vec<String>,
    /// Ignored entries whose *name* looks sensitive (.env*, *.pem, …).
    pub sensitive_files: Vec<String>,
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
    /// HEAD is an ancestor of the default branch ref. None = unknown.
    pub merged_into_default: Option<bool>,
    pub upstream: Option<String>,
    pub ahead_of_upstream: Option<u64>,
    pub behind_upstream: Option<u64>,
    /// Commits in HEAD not on any remote-tracking branch.
    /// None = no remote / unknown (never treated as pushed).
    pub unpushed_commits: Option<u64>,
    /// Newest file mtime inside the worktree (unix seconds), from the
    /// size scan. Agent-activity evidence only (Phase C): recent
    /// mtimes suggest something may be working here, but this never
    /// changes the verdict — that would be a safety-rule change
    /// needing explicit approval. See docs/agent-active-detection.md.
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

struct GitOutput {
    success: bool,
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn run_git(dir: &Path, args: &[&str]) -> Result<GitOutput, GitError> {
    let output = Command::new("git")
        .arg("--no-optional-locks")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|e| {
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

fn is_sensitive_name(path: &str) -> bool {
    let base = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    base == ".env"
        || base.starts_with(".env.")
        || base.ends_with(".pem")
        || base.ends_with(".key")
        || base.ends_with(".p12")
        || base.ends_with(".pfx")
        || base.contains("credentials")
        || base.starts_with("id_rsa")
        || base.starts_with("id_ed25519")
        || base == ".npmrc"
        || base == ".netrc"
}

fn summarize_ignored(stdout_z: &str) -> IgnoredSummary {
    let mut summary = IgnoredSummary::default();
    for entry in stdout_z.split('\0').filter(|e| !e.is_empty()) {
        if is_sensitive_name(entry) && summary.sensitive_files.len() < 20 {
            summary.sensitive_files.push(entry.to_string());
        }
        if let Some(dir) = entry.strip_suffix('/') {
            let name = dir.rsplit('/').next().unwrap_or(dir);
            if Category::from_dir_name(name).is_some() {
                if summary.build_dirs.len() < 50 {
                    summary.build_dirs.push(entry.to_string());
                }
                continue;
            }
        }
        summary.other_count += 1;
        if summary.other_examples.len() < 20 {
            summary.other_examples.push(entry.to_string());
        }
    }
    summary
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
            "A REMOVE verdict proves git state only, not that no agent is using the worktree. Recent file activity is shown as evidence; process/agent-session detection is designed in docs/agent-active-detection.md, not yet a verdict input.".into(),
            "Main worktree size includes the shared .git directory; linked worktrees do not.".into(),
            "Age is last-commit age, not last-use.".into(),
        ],
        elapsed_ms: started.elapsed().as_millis() as u64,
    })
}

fn inspect_worktree(
    w: &RawWorktree,
    is_main: bool,
    default_ref: Option<&str>,
    has_remote: bool,
    now_unix: i64,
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

    // Dirty state.
    let dirty = if exists && !w.bare {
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
            "status unavailable (bare/missing/unreadable)",
        )),
    }

    // Ignored files (names only; contents never read).
    let ignored = if exists && !w.bare {
        git_ok(
            dir,
            &[
                "ls-files",
                "--others",
                "--ignored",
                "--exclude-standard",
                "-z",
                "--directory",
            ],
        )
        .map(|out| summarize_ignored(&out))
    } else {
        None
    };
    match &ignored {
        Some(i) if i.other_count == 0 => checks.push(Check::pass(
            "ignored-files",
            if i.build_dirs.is_empty() {
                "no ignored files".to_string()
            } else {
                format!("only regenerable ignored dirs: {}", i.build_dirs.join(", "))
            },
        )),
        Some(i) => checks.push(Check::fail(
            "ignored-files",
            format!(
                "{} ignored entr(ies) would be lost, e.g. {}",
                i.other_count,
                i.other_examples.join(", ")
            ),
        )),
        None => checks.push(Check::unknown(
            "ignored-files",
            "could not list ignored files",
        )),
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
    let scan_report = if exists && !w.bare {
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

    // Recent-activity evidence (Phase C, evidence only — verdict is
    // decided by git proof alone until Muhammad approves a rule
    // change; see docs/agent-active-detection.md).
    const RECENT_ACTIVITY_SECS: i64 = 60 * 60;
    match newest_file_mtime_unix {
        Some(mtime) if now_unix - mtime < RECENT_ACTIVITY_SECS => {
            let mins = ((now_unix - mtime).max(0)) / 60;
            checks.push(Check::unknown(
                "recent-activity",
                format!(
                    "newest file modified {mins}m ago — possible active agent; \
                     evidence only, verdict unchanged"
                ),
            ));
        }
        Some(mtime) => {
            let hours = ((now_unix - mtime).max(0)) / 3600;
            checks.push(Check::pass(
                "recent-activity",
                format!("no file modified in the last 60m (newest {hours}h ago)"),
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
        merged,
        unpushed,
        size_known: size.is_some(),
    };
    let (verdict, mut reasons) = classify(&signals);
    if let Some(mtime) = newest_file_mtime_unix {
        if now_unix - mtime < RECENT_ACTIVITY_SECS {
            let mins = ((now_unix - mtime).max(0)) / 60;
            reasons.push(format!(
                "recent activity: newest file modified {mins}m ago — possible \
                 active agent (evidence only; verdict unchanged)"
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
        let out = "node_modules/\0target/\0.env\0local.db\0notes/scratch.txt\0";
        let s = summarize_ignored(out);
        assert_eq!(s.build_dirs.len(), 2);
        assert_eq!(s.other_count, 3);
        assert_eq!(s.sensitive_files, vec![".env".to_string()]);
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
    }
}
