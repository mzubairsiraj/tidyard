//! Worktree removal executor (v0.2 Phase 4).
//!
//! Design: `docs/v0.2/phase-4-design.md`. The only mutating git
//! command in Tidyard runs here, exactly one shape:
//! `git worktree remove <registered-path>` from the main worktree,
//! **never `--force`** (no force path exists in code, config or
//! CLI; no `worktree prune`, no branch deletion). The branch is
//! kept and verified after removal. The extra copy itself has no
//! undo and ignored regenerable folders inside it (`node_modules`,
//! `target`, …) are deleted for good — that is stated in the
//! consent wording — while the tracked work is proven clean,
//! merged and fully pushed before anything runs.
//!
//! Every action is re-proved fresh (git verdict, ignored-file
//! guard, main/bare/locked/prunable, process check, recent-
//! activity evidence) and then re-proved **again** immediately
//! before the removal command, with identical identity required.
//! Unknown anything ⇒ skip-and-report; the batch continues.
//! Consent is the distinct [`WorktreeApproval`] type — a
//! filesystem `BatchApproval` or `DockerApproval` cannot
//! authorise worktree removal, and vice versa.
//!
//! Residual race, documented rather than claimed away (Phase 4
//! review M2): the final re-proof narrows the window before
//! `git worktree remove` to one command round trip, and git
//! itself (never `--force`) refuses a tree that turned dirty,
//! untracked or locked in that window. What neither closes is
//! an ignored file of value created inside a regenerable dir in
//! that same final instant — it would be deleted with the copy.
//! An intent audit row is written before the removal command
//! runs, so even a crash mid-removal leaves a record of exactly
//! what was about to happen; a removal whose branch cannot be
//! verified kept, or whose folder remains on disk, is reported
//! `failed`, never `removed`.
//!
//! Platform note (L3): on Windows and macOS the process check
//! is unavailable today (no supported other-process cwd API on
//! Windows; macOS has no `/proc` for the Unix reader), so
//! removal previews as Check-first there and nothing is removed
//! on an unproven process check. Identity still canonicalises
//! (macOS `/var` → `/private/var`, case-insensitive volumes),
//! so alias paths cannot smuggle a different worktree in.
//!
//! Reachable only through `Executor::execute_worktrees` (store
//! lock + audit) and the read-only [`preview_worktree_clean`].

use crate::agent_activity::{is_recent, matched_session_for, minutes_ago, probe_locked_file};
use crate::category::Category;
use crate::config::{env_no_clean, Config, OsKind};
use crate::executor::{canonical_plain, canonical_plain_allow_missing, ExecutorOptions, StoreLock};
use crate::git::{
    branch_ref_sha, hidden_index_entries, registered_worktree_paths, remove_worktree,
    reprove_worktree, WorktreeInfo,
};
use crate::history::HistoryStore;
use crate::item::{Evidence, Verdict};
use crate::plan::PlanAction;
use crate::process::{process_cwds, ProcessSnapshot};
use serde::Serialize;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Plain consent wording carried by every worktree clean report
/// and shown by the CLI before `--yes` is accepted as informed.
pub const WORKTREE_CONSENT_NOTE: &str = "Removing an extra project copy deletes that copy \
    for good — there is no undo and no quarantine for it. The work itself is saved online \
    and the branch stays, so the copy can be made again from the branch. Build folders \
    inside the copy (like node_modules or target) are deleted for good and will need to \
    be rebuilt or downloaded again.";

/// Explicit consent for a worktree-removal batch. Distinct from
/// the filesystem `BatchApproval` and `DockerApproval` by
/// construction: private fields, one constructor whose name states
/// the consequence, no `Default`, no conversion either way.
#[derive(Debug, Clone)]
pub struct WorktreeApproval {
    item_ids: HashSet<String>,
}

impl WorktreeApproval {
    /// Approve these worktree item ids for removal of the extra
    /// copy (branch kept; regenerable ignored folders inside are
    /// deleted for good). The only way to construct the type.
    pub fn approve_worktree_removal<I: IntoIterator<Item = String>>(
        item_ids: I,
    ) -> WorktreeApproval {
        WorktreeApproval {
            item_ids: item_ids.into_iter().collect(),
        }
    }

    pub fn contains(&self, item_id: &str) -> bool {
        self.item_ids.contains(item_id)
    }
}

/// One worktree action's outcome. `status` is one of `removed`,
/// `would-remove` (dry-run), `skipped`, `excluded`, `not-approved`,
/// `failed`.
#[derive(Debug, Clone, Serialize)]
pub struct WorktreeCleanOutcome {
    pub item_id: String,
    pub category: Category,
    pub category_label: String,
    /// Canonical path all checks ran on (the action's path when it
    /// could not be canonicalised, e.g. it vanished).
    pub path: String,
    /// Path git has registered for this worktree, when proven.
    /// The removal command uses this, never the raw action string.
    pub registered_path: Option<String>,
    /// Main worktree path of the owning repo, when proven.
    pub main_path: Option<String>,
    /// Branch checked out in the copy; kept by removal.
    pub branch: Option<String>,
    pub head_sha: Option<String>,
    /// Verified after removal: branch ref still exists at the
    /// same sha. `None` when removal did not run.
    pub branch_kept: Option<bool>,
    pub status: String,
    /// Plain-language reason a non-technical person understands.
    pub plain_reason: String,
    pub reasons: Vec<String>,
    pub evidence: Vec<Evidence>,
    pub plan_verdict: Verdict,
    /// Verdict recomputed at action time (git verdict downgraded
    /// by the process check, like the classifier); `None` when
    /// re-proof could not run.
    pub fresh_verdict: Option<Verdict>,
    /// Estimated bytes the copy occupies. Always an estimate.
    pub est_bytes: u64,
    pub est_is_estimate: bool,
    /// Ignored regenerable dirs that removal deletes for good.
    pub regenerable_ignored_dirs: Vec<String>,
    /// Newest file mtime in the copy (recent-activity evidence).
    pub newest_file_mtime_unix: Option<i64>,
    /// Exact command that ran, or would have run in dry-run.
    pub command: Option<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct WorktreeCleanTotals {
    pub actions: u64,
    pub removed: u64,
    pub would_remove: u64,
    pub skipped: u64,
    pub excluded: u64,
    pub not_approved: u64,
    pub failed: u64,
    /// Estimated bytes of removed (or would-remove, dry-run)
    /// copies. Estimate only.
    pub est_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorktreeCleanReport {
    pub dry_run: bool,
    pub batch_id: Option<String>,
    pub outcomes: Vec<WorktreeCleanOutcome>,
    pub totals: WorktreeCleanTotals,
    pub notes: Vec<String>,
}

/// Dry-run preview: full re-proof (read-only git), no store
/// access, no lock, no audit, nothing removed. This is
/// `tidyard clean --worktrees` without `--yes`.
pub fn preview_worktree_clean(actions: &[PlanAction], config: &Config) -> WorktreeCleanReport {
    let options = ExecutorOptions::from_config(config);
    // Preview knows the would-be store root too, so the overlap
    // exclusion shows in dry-run, not only at execution. The root
    // may not exist yet (dry-run creates nothing); canonicalise
    // the nearest existing ancestor and append the missing
    // suffix (M1), so a symlinked ancestor cannot hide an
    // overlap from the guard. Execution re-checks against the
    // real canonical root.
    let store_root = crate::quarantine::default_quarantine_root(config)
        .ok()
        .map(|root| canonical_plain_allow_missing(&root));
    preview_with_options(actions, &options, store_root)
}

/// Test-seam preview with injected clock/process snapshot.
#[cfg(feature = "test-seams")]
pub fn preview_worktree_clean_with_options(
    actions: &[PlanAction],
    options: &ExecutorOptions,
) -> WorktreeCleanReport {
    preview_with_options(actions, options, None)
}

fn preview_with_options(
    actions: &[PlanAction],
    options: &ExecutorOptions,
    store_root: Option<PathBuf>,
) -> WorktreeCleanReport {
    run_worktree_actions(
        actions,
        None,
        WorktreeRunContext {
            reclaim_enabled: options.reclaim_enabled(),
            now_unix: options.now_unix(),
            batch_id: None,
            audit: None,
            lock: None,
            store_root,
            process_snapshot: options.process_snapshot_override(),
            pre_remove_hook: None,
            recent_activity_blocks_remove: options.recent_activity_blocks_remove(),
            agent_home: options.agent_home(),
            agent_state_enabled: options.agent_state_enabled(),
            lock_probe: options.lock_probe(),
        },
    )
}

pub(crate) struct WorktreeRunContext<'a> {
    /// Config kill-switch flag; env `TIDYARD_NO_CLEAN` is
    /// rechecked before every action on top of this.
    pub reclaim_enabled: bool,
    pub now_unix: i64,
    pub batch_id: Option<String>,
    /// Audit store when executing through the open `Executor`
    /// (including its dry-run); `None` for standalone preview.
    pub audit: Option<&'a mut HistoryStore>,
    /// Store lock to revalidate before every action and again
    /// immediately before each removal. `None` for preview.
    pub lock: Option<Arc<StoreLock>>,
    /// Quarantine store root: a candidate overlapping it in either
    /// direction is excluded (removal must never delete the audit
    /// log / cleaned-items store). `None` for preview.
    pub store_root: Option<PathBuf>,
    /// Injected process snapshot (test seam); `None` = fresh
    /// snapshot per proof.
    pub process_snapshot: Option<Result<ProcessSnapshot, String>>,
    /// Test seam: run between first re-proof and final
    /// re-proof/removal, simulating a last-moment write.
    pub pre_remove_hook: Option<fn(&Path)>,
    /// D7 flag (default off): recent activity downgrades the
    /// copy to Check first at re-proof.
    pub recent_activity_blocks_remove: bool,
    /// Home for matched session-file activity (names/mtimes only).
    pub agent_home: Option<PathBuf>,
    /// `categories.agent_state` toggle (M1): off = session
    /// folders are not looked at in re-proof either.
    pub agent_state_enabled: bool,
    /// Test seam: positive-only lock probe override.
    pub lock_probe: Option<fn(&Path) -> Option<PathBuf>>,
}

fn base_outcome(action: &PlanAction) -> WorktreeCleanOutcome {
    WorktreeCleanOutcome {
        item_id: action.item_id.clone(),
        category: action.category,
        category_label: action.category_label.clone(),
        path: action.path_or_ref.clone(),
        registered_path: None,
        main_path: None,
        branch: None,
        head_sha: None,
        branch_kept: None,
        status: "skipped".to_string(),
        plain_reason: String::new(),
        reasons: Vec::new(),
        evidence: Vec::new(),
        plan_verdict: action.verdict,
        fresh_verdict: None,
        est_bytes: action.est_bytes,
        est_is_estimate: true,
        regenerable_ignored_dirs: Vec::new(),
        newest_file_mtime_unix: None,
        command: None,
        warnings: Vec::new(),
    }
}

fn finish_report(
    dry_run: bool,
    batch_id: Option<String>,
    outcomes: Vec<WorktreeCleanOutcome>,
    mut notes: Vec<String>,
) -> WorktreeCleanReport {
    let mut totals = WorktreeCleanTotals {
        actions: outcomes.len() as u64,
        ..WorktreeCleanTotals::default()
    };
    for outcome in &outcomes {
        match outcome.status.as_str() {
            "removed" => {
                totals.removed += 1;
                totals.est_bytes = totals.est_bytes.saturating_add(outcome.est_bytes);
            }
            "would-remove" => {
                totals.would_remove += 1;
                totals.est_bytes = totals.est_bytes.saturating_add(outcome.est_bytes);
            }
            "excluded" => totals.excluded += 1,
            "not-approved" => totals.not_approved += 1,
            "failed" => totals.failed += 1,
            _ => totals.skipped += 1,
        }
    }
    notes.push(WORKTREE_CONSENT_NOTE.to_string());
    notes.push(
        "Tidyard never fetches: merged/pushed proof reflects your last fetch. \
         The branch is kept; Tidyard never deletes branches."
            .to_string(),
    );
    // M4 dry-run disclosure (Windows lock probe).
    #[cfg(windows)]
    if dry_run {
        notes.push(
            "dry run: nothing was removed; to check whether an app is using a file, \
             Tidyard momentarily opened a small sample of files in eligible copies \
             (Windows lock check, contents never read)"
                .to_string(),
        );
    }
    notes.push(
        "Tidyard re-checks every copy immediately before removing it, and git \
         itself refuses a copy that changed or locked in the final instant. \
         No check can be perfectly atomic, though: a file created inside a \
         build folder in that final instant would be deleted with the copy."
            .to_string(),
    );
    WorktreeCleanReport {
        dry_run,
        batch_id,
        outcomes,
        totals,
        notes,
    }
}

/// Write one outcome's audit row. Returns the error text on
/// failure so callers can warn and stop further mutation:
/// irreversible actions do not proceed unlogged.
fn audit_outcome_row(
    store: &mut HistoryStore,
    now_unix: i64,
    batch_id: Option<&str>,
    dry_run: bool,
    outcome: &WorktreeCleanOutcome,
) -> Result<(), String> {
    let result = match outcome.status.as_str() {
        "removed" => "ok",
        "would-remove" => "dry-run",
        // Intent row written before the removal command runs
        // (M3), so a crash mid-removal still leaves a record.
        "removing" => "intent",
        "failed" => "failed",
        "excluded" => "refused",
        _ => "skipped",
    };
    let detail = serde_json::json!({
        "phase": if outcome.status == "removing" { "intent" } else { "outcome" },
        "status": outcome.status,
        "batch_id": batch_id,
        "dry_run": dry_run,
        "path": outcome.path,
        "registered_path": outcome.registered_path,
        "main_path": outcome.main_path,
        "branch": outcome.branch,
        "head_sha": outcome.head_sha,
        "branch_kept": outcome.branch_kept,
        "command": outcome.command,
        "plain_reason": outcome.plain_reason,
        "reasons": outcome.reasons,
        "evidence": outcome.evidence,
        "plan_verdict": outcome.plan_verdict.label(),
        "fresh_verdict": outcome.fresh_verdict.map(|v| v.label()),
        "est_bytes": outcome.est_bytes,
        "est_is_estimate": true,
        "regenerable_ignored_dirs": outcome.regenerable_ignored_dirs,
        "newest_file_mtime_unix": outcome.newest_file_mtime_unix,
        "warnings": outcome.warnings,
    });
    store
        .record_audit(
            now_unix,
            "worktree-clean",
            &outcome.item_id,
            outcome
                .fresh_verdict
                .map(|v| v.label())
                .or(Some(outcome.plan_verdict.label())),
            // Bytes are an estimate, never recorded as freed.
            None,
            result,
            Some(&detail.to_string()),
        )
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Whole-batch abort before any mutation (store lock lost / audit
/// log unwritable): approved actions fail plainly, the rest are
/// not-approved. Nothing was removed; no git contact. Aborted
/// outcomes are audit-logged when a store is available.
pub(crate) fn aborted_worktree_report(
    actions: &[PlanAction],
    approval: Option<&WorktreeApproval>,
    why: &str,
    batch_id: Option<String>,
    now_unix: i64,
    audit: Option<&mut HistoryStore>,
) -> WorktreeCleanReport {
    let mut outcomes: Vec<WorktreeCleanOutcome> = actions
        .iter()
        .map(|action| {
            let approved = approval
                .map(|a| a.contains(&action.item_id))
                .unwrap_or(false);
            let mut outcome = base_outcome(action);
            outcome.status = if approved { "failed" } else { "not-approved" }.to_string();
            outcome.plain_reason =
                "Tidyard could not prove it was safe to start, so nothing was removed".to_string();
            outcome
                .reasons
                .push(format!("batch aborted before any mutation: {why}"));
            outcome
        })
        .collect();
    if let Some(store) = audit {
        for outcome in &mut outcomes {
            if let Err(e) = audit_outcome_row(store, now_unix, batch_id.as_deref(), false, outcome)
            {
                outcome
                    .warnings
                    .push(format!("audit log write failed: {e}"));
            }
        }
    }
    finish_report(
        false,
        batch_id,
        outcomes,
        vec![format!("batch aborted before any mutation: {why}")],
    )
}

// ------------------------------------------------------------ validation

/// Validate an action's identity/shape before any git contact.
/// Refusals are `excluded`: never offered, however approved.
fn validate_action(action: &PlanAction) -> Result<PathBuf, (String, String)> {
    let excluded = |plain: &str, reason: String| Err((plain.to_string(), reason));
    if action.action_kind != "git_worktree_remove" {
        return excluded(
            "This is not an extra project copy, so worktree cleaning leaves it alone",
            format!(
                "action_kind {:?} is not git_worktree_remove; filesystem/Docker \
                 actions are never executed by the worktree executor",
                action.action_kind
            ),
        );
    }
    if action.category != Category::Worktree {
        return excluded(
            "This is not an extra project copy, so worktree cleaning leaves it alone",
            format!("category {:?} is not Worktree", action.category),
        );
    }
    let path = PathBuf::from(&action.path_or_ref);
    if !path.is_absolute() {
        return excluded(
            "Tidyard could not prove what this extra copy is, so it is left alone",
            format!("path_or_ref {:?} is not absolute", action.path_or_ref),
        );
    }
    if action.item_id != format!("worktree:{}", action.path_or_ref) {
        return excluded(
            "Tidyard could not prove what this extra copy is, so it is left alone",
            format!(
                "item id {:?} does not name its path {:?}",
                action.item_id, action.path_or_ref
            ),
        );
    }
    if action.verdict != Verdict::Remove {
        return excluded(
            "This extra copy needs a human decision first, so Tidyard leaves it alone",
            format!(
                "plan verdict is {}; only Safe (REMOVE) worktrees are removed — \
                 Check-first / In-use copies are never offered",
                action.verdict.label()
            ),
        );
    }
    Ok(path)
}

// ------------------------------------------------------------------ proof

/// A fully proven removal candidate at one instant.
struct Proof {
    canonical: PathBuf,
    registered: PathBuf,
    main_path: PathBuf,
    branch: String,
    head_sha: String,
    est_bytes: u64,
    regenerable_ignored_dirs: Vec<String>,
    newest_file_mtime_unix: Option<i64>,
    evidence: Vec<Evidence>,
    reasons: Vec<String>,
    warnings: Vec<String>,
}

enum ProveResult {
    Eligible(Box<Proof>),
    /// Outcome fields already filled (status/plain/reasons/…).
    Done(Box<WorktreeCleanOutcome>),
}

struct Runner<'a> {
    dry_run: bool,
    reclaim_enabled: bool,
    now_unix: i64,
    batch_id: Option<String>,
    audit: Option<&'a mut HistoryStore>,
    lock: Option<Arc<StoreLock>>,
    store_root: Option<PathBuf>,
    process_snapshot: Option<Result<ProcessSnapshot, String>>,
    pre_remove_hook: Option<fn(&Path)>,
    recent_activity_blocks_remove: bool,
    agent_home: Option<PathBuf>,
    agent_state_enabled: bool,
    lock_probe: Option<fn(&Path) -> Option<PathBuf>>,
    audit_broken: bool,
    notes: Vec<String>,
}

impl Runner<'_> {
    fn reclaim_allowed(&self) -> bool {
        self.reclaim_enabled && !env_no_clean()
    }

    fn audit_outcome(&mut self, outcome: &mut WorktreeCleanOutcome) {
        let Some(store) = self.audit.as_deref_mut() else {
            return;
        };
        if let Err(e) = audit_outcome_row(
            store,
            self.now_unix,
            self.batch_id.as_deref(),
            self.dry_run,
            outcome,
        ) {
            outcome
                .warnings
                .push(format!("audit log write failed: {e}"));
            self.audit_broken = true;
        }
    }

    /// Guards checked before every action and again immediately
    /// before each removal: store lock still ours, kill switch,
    /// audit trail. Returns (status, plain, reason) when blocked.
    fn blocked(&self) -> Option<(&'static str, String, String)> {
        if let Some(lock) = &self.lock {
            if let Err(e) = lock.validate() {
                return Some((
                    "skipped",
                    "Tidyard lost its safety lock, so it stopped removing copies".to_string(),
                    format!("store lock revalidation failed before this action: {e}"),
                ));
            }
        }
        if !self.reclaim_allowed() {
            return Some((
                "skipped",
                "Cleaning is turned off (kill switch), so nothing was removed".to_string(),
                "kill switch: reclaim_enabled = false or TIDYARD_NO_CLEAN is set".to_string(),
            ));
        }
        if self.audit_broken && !self.dry_run {
            return Some((
                "skipped",
                "Tidyard could not write its history log, so it stopped removing copies"
                    .to_string(),
                "audit log write failed earlier in the batch; refusing further \
                 irreversible actions without an audit trail"
                    .to_string(),
            ));
        }
        if !self.dry_run && self.audit.is_none() {
            return Some((
                "skipped",
                "Tidyard could not write its history log, so it stopped removing copies"
                    .to_string(),
                "no audit store is open; refusing irreversible actions without \
                 an intent audit row"
                    .to_string(),
            ));
        }
        None
    }
}

fn apply_block(outcome: &mut WorktreeCleanOutcome, block: (&str, String, String)) {
    outcome.status = block.0.to_string();
    outcome.plain_reason = block.1;
    outcome.reasons.push(block.2);
}

/// Does `path` equal or sit inside `ancestor`? Both canonical.
fn inside_or_equal(path: &Path, ancestor: &Path) -> bool {
    path == ancestor || path.starts_with(ancestor)
}

/// Plain skip reason for a git verdict that weakened, from the
/// fresh fields (most specific first).
fn plain_for_weakened(info: &WorktreeInfo) -> &'static str {
    if info.filter_refusal.is_some() {
        "This copy's project settings could run extra programs when Tidyard \
         checks it — Tidyard refuses to check it that way, so it is left alone"
    } else if info.submodule_count > 0 || info.has_gitmodules {
        "This extra copy contains nested projects (submodules) — Tidyard leaves it alone"
    } else if info.locked {
        "This extra copy is locked — Tidyard never unlocks or forces it"
    } else if info.prunable {
        "This extra copy is already gone from disk but git still lists it — \
         Tidyard does not prune git's list for you"
    } else if info.dirty.as_ref().map(|d| !d.is_clean()).unwrap_or(false) {
        "This extra copy has unsaved changes — removing it would lose work"
    } else if info.unpushed_commits.map(|n| n > 0).unwrap_or(false)
        && info.merged_into_default == Some(true)
    {
        "This work is merged here but not saved online yet — left alone"
    } else if info.unpushed_commits.map(|n| n > 0).unwrap_or(false) {
        "This extra copy has work that is not saved online — left alone"
    } else if info.merged_into_default == Some(false) {
        "This work is saved online but not merged yet (open pull request?) — left alone"
    } else {
        "Tidyard could not prove this extra copy is safe to remove — left alone"
    }
}

/// One full re-proof of a candidate at this instant.
fn prove(runner: &Runner<'_>, action: &PlanAction, canonical: &Path) -> ProveResult {
    let mut outcome = base_outcome(action);
    outcome.path = canonical.display().to_string();
    let done = |outcome: WorktreeCleanOutcome| ProveResult::Done(Box::new(outcome));

    let reproof = match reprove_worktree(canonical) {
        Ok(Some(reproof)) => reproof,
        Ok(None) => {
            outcome.status = "excluded".to_string();
            outcome.plain_reason =
                "This is not an extra project copy Tidyard can prove — left alone".to_string();
            outcome
                .reasons
                .push("git says the path is not inside a repository".to_string());
            return done(outcome);
        }
        Err(e) => {
            outcome.status = "skipped".to_string();
            outcome.plain_reason =
                "Tidyard could not check this extra copy just now — left alone".to_string();
            outcome.reasons.push(format!("git re-proof failed: {e}"));
            return done(outcome);
        }
    };
    let info = &reproof.info;
    outcome.registered_path = Some(info.path.display().to_string());
    outcome.main_path = Some(reproof.main_path.display().to_string());
    outcome.branch = info.branch.clone();
    outcome.head_sha = info.head_sha.clone();
    outcome.evidence = info.checks.clone();
    outcome.reasons = info.reasons.clone();
    outcome.newest_file_mtime_unix = info.newest_file_mtime_unix;
    if let Some(size) = &info.size {
        outcome.est_bytes = size.allocated_bytes;
    }
    if let Some(ignored) = &info.ignored {
        outcome.regenerable_ignored_dirs = ignored.build_dirs.clone();
    }
    outcome.command = Some(format!(
        "git -C \"{}\" worktree remove \"{}\"",
        reproof.main_path.display(),
        info.path.display()
    ));

    // Identity: git's registered worktree must be the canonical
    // path the action named. An alias to a different worktree is
    // refused; an alias to this very worktree removes by git's
    // registered path.
    let registered_canonical = canonical_plain(&info.path).unwrap_or_else(|_| info.path.clone());
    if registered_canonical != canonical {
        outcome.status = "excluded".to_string();
        outcome.plain_reason =
            "Tidyard could not prove this is the extra copy named — left alone".to_string();
        outcome.reasons.push(format!(
            "canonical action path {} != canonical registered worktree {}",
            canonical.display(),
            registered_canonical.display()
        ));
        outcome.evidence.push(Evidence::fail(
            "identity",
            "action path and registered worktree differ after canonicalisation",
        ));
        return done(outcome);
    }
    outcome.evidence.push(Evidence::pass(
        "identity",
        format!(
            "canonical path {} is git's registered worktree {}",
            canonical.display(),
            info.path.display()
        ),
    ));

    // Absolute exclusions: never offered, however approved.
    let excluded = |outcome: &mut WorktreeCleanOutcome, plain: &str, reason: String| {
        outcome.status = "excluded".to_string();
        outcome.plain_reason = plain.to_string();
        outcome.reasons.push(reason);
        outcome.fresh_verdict = Some(info.verdict);
    };
    if info.bare {
        excluded(
            &mut outcome,
            "This is the project's history store — Tidyard never removes it",
            "bare repository directory is never a removal candidate".to_string(),
        );
        return done(outcome);
    }
    if info.is_main {
        excluded(
            &mut outcome,
            "This is your main project copy — Tidyard never removes it",
            "main worktree is never a removal candidate".to_string(),
        );
        return done(outcome);
    }
    if info.detached || info.branch.is_none() {
        excluded(
            &mut outcome,
            "This extra copy is not on a branch Tidyard can keep — left alone",
            "detached HEAD / no branch: the branch-stays promise cannot be made".to_string(),
        );
        return done(outcome);
    }
    // Ignored-file guard, absolute (git remove deletes ignored
    // files silently; only proven-regenerable files may go —
    // per-file classification, H1, including sensitive/.git
    // anywhere inside a regenerable dir, and a listing cut
    // short by the safety cap).
    if let Some(ignored) = &info.ignored {
        if ignored.other_count > 0 || ignored.truncated {
            let sensitive = if ignored.sensitive_files.is_empty() {
                String::new()
            } else {
                format!(" (including {})", ignored.sensitive_files.join(", "))
            };
            excluded(
                &mut outcome,
                &format!(
                    "This extra copy holds files that exist only here{sensitive} — \
                     Tidyard never removes a copy like that"
                ),
                format!(
                    "{} ignored entr(ies) of value would be destroyed: {}{}",
                    ignored.other_count,
                    ignored.other_examples.join(", "),
                    if ignored.truncated {
                        " (ignored listing hit the safety cap; remainder unproven)"
                    } else {
                        ""
                    }
                ),
            );
            return done(outcome);
        }
    }
    // Overlap guards: removal must not take the main copy, another
    // registered copy, or Tidyard's own store with it.
    let main_canonical =
        canonical_plain(&reproof.main_path).unwrap_or_else(|_| reproof.main_path.clone());
    if inside_or_equal(&main_canonical, canonical) && main_canonical != canonical {
        excluded(
            &mut outcome,
            "Your main project copy sits inside this one — Tidyard leaves both alone",
            format!(
                "main worktree {} is inside candidate {}",
                main_canonical.display(),
                canonical.display()
            ),
        );
        return done(outcome);
    }
    for other in &reproof.registered_paths {
        let other_canonical = canonical_plain(other).unwrap_or_else(|_| other.clone());
        if other_canonical != canonical && inside_or_equal(&other_canonical, canonical) {
            excluded(
                &mut outcome,
                "Another extra copy sits inside this one — Tidyard leaves both alone",
                format!(
                    "registered worktree {} is inside candidate {}",
                    other_canonical.display(),
                    canonical.display()
                ),
            );
            return done(outcome);
        }
    }
    if let Some(store_root) = &runner.store_root {
        if inside_or_equal(store_root, canonical) || inside_or_equal(canonical, store_root) {
            excluded(
                &mut outcome,
                "This copy overlaps Tidyard's own cleaned-items store — left alone",
                format!(
                    "candidate {} overlaps quarantine store {}",
                    canonical.display(),
                    store_root.display()
                ),
            );
            return done(outcome);
        }
    }

    // Temporary / unprovable states: skipped, batch continues.
    let skipped =
        |outcome: &mut WorktreeCleanOutcome, plain: &str, reason: String, fresh: Verdict| {
            outcome.status = "skipped".to_string();
            outcome.plain_reason = plain.to_string();
            outcome.reasons.push(reason);
            outcome.fresh_verdict = Some(fresh);
        };
    // Submodules (L1): .gitmodules on disk (rechecked here, not
    // only in the inspection) or gitlink (mode 160000) index
    // entries — either means nested checkouts whose ignored
    // files cannot be proven regenerable from the superproject.
    if canonical.join(".gitmodules").exists()
        || info.has_gitmodules
        || info.submodule_count > 0
        || info.submodules_unknown
    {
        skipped(
            &mut outcome,
            "This extra copy contains nested projects (submodules) — Tidyard leaves it alone",
            format!(
                "submodules: {} gitlink entr(ies) [{}], .gitmodules {}, \
                 listing {}",
                info.submodule_count,
                info.submodule_examples.join(", "),
                if info.has_gitmodules || canonical.join(".gitmodules").exists() {
                    "present"
                } else {
                    "absent"
                },
                if info.submodules_unknown {
                    "unknown"
                } else {
                    "complete"
                }
            ),
            Verdict::NeedsDecision,
        );
        return done(outcome);
    }
    if info.verdict != Verdict::Remove {
        let plain = plain_for_weakened(info);
        skipped(
            &mut outcome,
            plain,
            format!("re-proof verdict is {}", info.verdict.label()),
            info.verdict,
        );
        return done(outcome);
    }

    // Hidden-modification guard: assume-unchanged / skip-worktree
    // files look clean to status but may hold local changes that
    // removal would silently delete.
    match hidden_index_entries(canonical) {
        Some(hidden) if hidden.is_empty() => {
            outcome.evidence.push(Evidence::pass(
                "hidden-index",
                "no assume-unchanged / skip-worktree entries",
            ));
        }
        Some(hidden) => {
            outcome.evidence.push(Evidence::fail(
                "hidden-index",
                format!("hidden index entries: {}", hidden.join(", ")),
            ));
            skipped(
                &mut outcome,
                "This extra copy has files git is told to ignore changes to —                  Tidyard cannot prove they are unchanged, so it leaves the copy alone",
                format!(
                    "assume-unchanged/skip-worktree entries: {}",
                    hidden.join(", ")
                ),
                Verdict::NeedsDecision,
            );
            return done(outcome);
        }
        None => {
            skipped(
                &mut outcome,
                "Tidyard could not check this extra copy just now — left alone",
                "could not list index entries (ls-files -v)".to_string(),
                Verdict::NeedsDecision,
            );
            return done(outcome);
        }
    }

    // Branch proof: ref exists and points at the proven HEAD.
    let branch = info.branch.clone().expect("branch checked above");
    let head_sha = match &info.head_sha {
        Some(sha) => sha.clone(),
        None => {
            skipped(
                &mut outcome,
                "Tidyard could not prove what work this copy holds — left alone",
                "no HEAD sha in re-proof".to_string(),
                Verdict::NeedsDecision,
            );
            return done(outcome);
        }
    };
    match branch_ref_sha(&reproof.main_path, &branch) {
        Some(sha) if sha == head_sha => {
            outcome.evidence.push(Evidence::pass(
                "branch-kept",
                format!("refs/heads/{branch} exists at {head_sha} and stays"),
            ));
        }
        other => {
            skipped(
                &mut outcome,
                "The branch for this copy moved or vanished — left alone",
                format!("refs/heads/{branch} is {other:?}, proven HEAD is {head_sha}"),
                Verdict::NeedsDecision,
            );
            return done(outcome);
        }
    }

    // Process check, fresh: cwd inside ⇒ in use; partial/unknown
    // ⇒ unproven. Both skip (unknown is never safe).
    let snapshot = runner.process_snapshot.clone().unwrap_or_else(process_cwds);
    match snapshot {
        Ok(snapshot) => {
            if let Some((pid, cwd)) = snapshot.entries.iter().find(|(_, cwd)| {
                let cwd_canonical = canonical_plain(cwd).unwrap_or_else(|_| cwd.clone());
                inside_or_equal(&cwd_canonical, canonical) || inside_or_equal(cwd, &info.path)
            }) {
                outcome.evidence.push(Evidence::fail(
                    "process",
                    format!("pid {pid} cwd {}", cwd.display()),
                ));
                skipped(
                    &mut outcome,
                    "An app or AI agent is working in this copy right now — left alone",
                    format!("process {pid} cwd {} is inside the worktree", cwd.display()),
                    Verdict::KeepActive,
                );
                return done(outcome);
            }
            if !snapshot.is_complete() {
                outcome.evidence.push(Evidence::unknown(
                    "process",
                    format!(
                        "partial process snapshot: {} process(es) could not be inspected",
                        snapshot.unreadable
                    ),
                ));
                skipped(
                    &mut outcome,
                    "Tidyard could not prove nothing is working in this copy — left alone",
                    "partial process snapshot (unknown is never safe)".to_string(),
                    Verdict::NeedsDecision,
                );
                return done(outcome);
            }
            outcome
                .evidence
                .push(Evidence::pass("process", "no process cwd inside the copy"));
        }
        Err(why) => {
            outcome
                .evidence
                .push(Evidence::unknown("process", why.clone()));
            skipped(
                &mut outcome,
                "Tidyard could not prove nothing is working in this copy — left alone",
                format!("process check unavailable: {why}"),
                Verdict::NeedsDecision,
            );
            return done(outcome);
        }
    }

    // Recent activity (Phase 7): newest file in the copy plus a
    // matched agent session for this project (names/mtimes
    // only). Evidence + warning by default; with D7 on, it
    // downgrades the copy to Check first and removal is skipped.
    // M1: agent_state off = do not look at session folders.
    let session = if runner.agent_state_enabled {
        runner.agent_home.as_ref()
    } else {
        None
    }
    .and_then(|home| matched_session_for(home, OsKind::current(), &[canonical]));
    if let Some((_, label, mtime)) = session {
        if is_recent(mtime, runner.now_unix) {
            outcome.evidence.push(Evidence::fail(
                "agent-session",
                format!(
                    "{label} session files for this project changed {}m ago \
                     (names/times only; contents never read)",
                    minutes_ago(mtime, runner.now_unix)
                ),
            ));
        } else {
            // M3: neutral/unknown, never a pass.
            outcome.evidence.push(Evidence::unknown(
                "agent-session",
                format!(
                    "{label} session files for this project last changed {}h ago \
                     (names/times only; contents never read); no recent session \
                     activity was seen, but that does not prove nobody is working here",
                    ((runner.now_unix - mtime).max(0)) / 3600
                ),
            ));
        }
    }
    let recent_file_mins = info
        .newest_file_mtime_unix
        .filter(|mtime| is_recent(*mtime, runner.now_unix))
        .map(|mtime| minutes_ago(mtime, runner.now_unix));
    let recent_session = session.filter(|(_, _, mtime)| is_recent(*mtime, runner.now_unix));
    if runner.recent_activity_blocks_remove
        && (recent_file_mins.is_some() || recent_session.is_some())
    {
        let plain = match (recent_session, recent_file_mins) {
            (Some((_, label, mtime)), _) => format!(
                "{label} was active in this project {} minute(s) ago, so this \
                 copy is Check first — left alone",
                minutes_ago(mtime, runner.now_unix)
            ),
            (None, Some(mins)) => format!(
                "Files in this copy changed {mins} minute(s) ago — someone may \
                 be working here, so this copy is Check first — left alone"
            ),
            (None, None) => unreachable!("guarded by the branch condition"),
        };
        skipped(
            &mut outcome,
            &plain,
            "D7: recent_activity_blocks_remove is on and recent activity \
             downgrades Safe to clean to Check first"
                .to_string(),
            Verdict::NeedsDecision,
        );
        return done(outcome);
    }
    // Windows positive-only lock probe (Phase 7, M4): only
    // after every other proof (incl. D7) passed — probing a
    // copy that will be left alone anyway opens files for no
    // decision. A proven
    // locked file inside the copy means an app is using it now.
    // No positive = no signal, never a pass.
    let locked = match runner.lock_probe {
        Some(probe) => probe(canonical),
        None => probe_locked_file(canonical),
    };
    if let Some(locked) = locked {
        let rel = locked
            .strip_prefix(canonical)
            .unwrap_or(&locked)
            .display()
            .to_string();
        outcome.evidence.push(Evidence::fail(
            "file-lock",
            format!("{rel} is open in another app right now"),
        ));
        skipped(
            &mut outcome,
            "An app is using a file in this copy right now — left alone",
            format!(
                "file-lock positive: {rel} is open in another app (positive-only \
                 probe; absence would prove nothing)"
            ),
            Verdict::KeepActive,
        );
        return done(outcome);
    }

    let mut warnings = Vec::new();
    if let Some(mins) = recent_file_mins {
        warnings.push(format!(
            "files in this copy changed {mins} minute(s) ago — something may have \
             been working here recently"
        ));
    }
    if let Some((_, label, mtime)) = recent_session {
        warnings.push(format!(
            "{label} was active in this project {} minute(s) ago (session file \
             times only)",
            minutes_ago(mtime, runner.now_unix)
        ));
    }

    ProveResult::Eligible(Box::new(Proof {
        canonical: canonical.to_path_buf(),
        registered: info.path.clone(),
        main_path: reproof.main_path.clone(),
        branch,
        head_sha,
        est_bytes: outcome.est_bytes,
        regenerable_ignored_dirs: outcome.regenerable_ignored_dirs.clone(),
        newest_file_mtime_unix: info.newest_file_mtime_unix,
        evidence: outcome.evidence.clone(),
        reasons: outcome.reasons.clone(),
        warnings,
    }))
}

fn plain_for_removal(branch: &str, regenerable: &[String], removed: bool) -> String {
    let verb = if removed {
        "Removed the extra copy"
    } else {
        "Would remove the extra copy"
    };
    let build = if regenerable.is_empty() {
        "there is no undo for the copy itself".to_string()
    } else {
        format!(
            "build folders inside ({}) are deleted for good and must be rebuilt",
            regenerable.join(", ")
        )
    };
    format!("{verb} — the work is saved online and branch '{branch}' stays; {build}")
}

fn outcome_from_proof(
    action: &PlanAction,
    proof: &Proof,
    status: &str,
    plain_reason: String,
) -> WorktreeCleanOutcome {
    let mut outcome = base_outcome(action);
    outcome.path = proof.canonical.display().to_string();
    outcome.registered_path = Some(proof.registered.display().to_string());
    outcome.main_path = Some(proof.main_path.display().to_string());
    outcome.branch = Some(proof.branch.clone());
    outcome.head_sha = Some(proof.head_sha.clone());
    outcome.status = status.to_string();
    outcome.plain_reason = plain_reason;
    outcome.reasons = proof.reasons.clone();
    outcome.evidence = proof.evidence.clone();
    outcome.fresh_verdict = Some(Verdict::Remove);
    outcome.est_bytes = proof.est_bytes;
    outcome.regenerable_ignored_dirs = proof.regenerable_ignored_dirs.clone();
    outcome.newest_file_mtime_unix = proof.newest_file_mtime_unix;
    outcome.command = Some(format!(
        "git -C \"{}\" worktree remove \"{}\"",
        proof.main_path.display(),
        proof.registered.display()
    ));
    outcome.warnings = proof.warnings.clone();
    outcome
}

/// Git refusing the removal itself (the residual-race backstop)
/// is a skip, not a failure: dirty/untracked/locked trees, and
/// trees containing submodules (L1 — git's wording includes
/// "contains submodules and cannot be removed" / "working trees
/// containing submodules cannot be moved or removed").
fn remove_refusal_is_skip(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("modified or untracked")
        || lower.contains("contains modified")
        || lower.contains("is locked")
        || lower.contains("locked working tree")
        || lower.contains("contains submodules")
        || lower.contains("containing submodules")
}

/// Post-removal verification downgrade (M3): `git worktree
/// remove` reporting success is not enough to claim `removed`.
/// Still registered, folder still on disk, or branch not
/// verified kept at the proven sha ⇒ `failed` with a plain
/// reason (not counted as removed, bytes not claimed). `None`
/// = fully verified removal.
fn removal_downgrade(
    still_registered: bool,
    dir_remains: bool,
    branch_kept: bool,
) -> Option<String> {
    if still_registered {
        Some("Git said the copy was removed but still lists it — check it yourself".to_string())
    } else if dir_remains && !branch_kept {
        Some(
            "Git stopped listing this copy, but its folder is still on disk and \
             its branch could not be verified — check both yourself"
                .to_string(),
        )
    } else if dir_remains {
        Some(
            "Git stopped listing this copy and the branch stays, but its folder \
             is still on disk (files may be locked by an app) — the space is \
             not freed yet"
                .to_string(),
        )
    } else if !branch_kept {
        Some(
            "The extra copy was removed, but its branch could not be verified \
             afterwards — check the branch yourself"
                .to_string(),
        )
    } else {
        None
    }
}

/// Execute one validated, approved, canonical candidate:
/// proof → (hook seam) → proof again → intent audit row →
/// remove → verify.
fn run_one(runner: &mut Runner<'_>, action: &PlanAction, canonical: &Path) -> WorktreeCleanOutcome {
    if let Some(block) = runner.blocked() {
        let mut outcome = base_outcome(action);
        outcome.path = canonical.display().to_string();
        apply_block(&mut outcome, block);
        return outcome;
    }
    let proof = match prove(runner, action, canonical) {
        ProveResult::Done(outcome) => return *outcome,
        ProveResult::Eligible(proof) => proof,
    };
    if runner.dry_run {
        return outcome_from_proof(
            action,
            &proof,
            "would-remove",
            plain_for_removal(&proof.branch, &proof.regenerable_ignored_dirs, false),
        );
    }

    // Final re-proof immediately before the removal command.
    if let Some(hook) = runner.pre_remove_hook {
        hook(canonical);
    }
    if let Some(block) = runner.blocked() {
        let mut outcome = outcome_from_proof(
            action,
            &proof,
            "skipped",
            "Tidyard stopped before removing this copy — left alone".to_string(),
        );
        apply_block(&mut outcome, block);
        return outcome;
    }
    let proof2 = match prove(runner, action, canonical) {
        ProveResult::Done(outcome) => return *outcome,
        ProveResult::Eligible(proof2) => proof2,
    };
    if proof2.branch != proof.branch
        || proof2.head_sha != proof.head_sha
        || proof2.registered != proof.registered
        || proof2.main_path != proof.main_path
    {
        let mut outcome = outcome_from_proof(
            action,
            &proof2,
            "skipped",
            "This extra copy changed while Tidyard was checking it — left alone".to_string(),
        );
        outcome.reasons.push(format!(
            "identity changed between re-proofs: branch {}->{}, head {}->{}, \
             registered {}->{}",
            proof.branch,
            proof2.branch,
            proof.head_sha,
            proof2.head_sha,
            proof.registered.display(),
            proof2.registered.display()
        ));
        outcome.fresh_verdict = Some(Verdict::NeedsDecision);
        return outcome;
    }
    // Lock / kill switch / audit rechecked at the last moment.
    if let Some(block) = runner.blocked() {
        let mut outcome = outcome_from_proof(
            action,
            &proof2,
            "skipped",
            "Tidyard stopped before removing this copy — left alone".to_string(),
        );
        apply_block(&mut outcome, block);
        return outcome;
    }

    let mut outcome = outcome_from_proof(
        action,
        &proof2,
        "removed",
        plain_for_removal(&proof2.branch, &proof2.regenerable_ignored_dirs, true),
    );
    // Intent audit row before the removal command runs (M3): a
    // crash or kill mid-removal still leaves a record of exactly
    // what was about to happen. If the intent row cannot be
    // written, the removal does not run — irreversible actions
    // do not proceed unlogged.
    {
        let mut intent = outcome.clone();
        intent.status = "removing".to_string();
        intent.plain_reason = format!(
            "About to remove the extra copy — the work is saved online and \
             branch '{}' stays",
            proof2.branch
        );
        intent
            .reasons
            .push("intent row written before git worktree remove".to_string());
        runner.audit_outcome(&mut intent);
        if runner.audit_broken {
            outcome.status = "skipped".to_string();
            outcome.plain_reason =
                "Tidyard could not write its history log, so it did not remove this copy"
                    .to_string();
            outcome
                .reasons
                .push("intent audit row failed; removal not attempted".to_string());
            outcome.warnings.extend(intent.warnings);
            return outcome;
        }
    }
    match remove_worktree(&proof2.main_path, &proof2.registered) {
        Ok(out) if out.success => {
            // Verify before claiming: deregistered, directory
            // gone, branch ref still at the same sha. Anything
            // less downgrades `removed` to `failed` (M3).
            let still_registered = registered_worktree_paths(&proof2.main_path)
                .map(|paths| {
                    paths.iter().any(|p| {
                        canonical_plain(p).unwrap_or_else(|_| p.clone()) == proof2.canonical
                            || p == &proof2.registered
                    })
                })
                .unwrap_or(true);
            let dir_remains = proof2.registered.exists() || proof2.canonical.exists();
            let branch_sha = branch_ref_sha(&proof2.main_path, &proof2.branch);
            outcome.branch_kept = Some(branch_sha.as_deref() == Some(proof2.head_sha.as_str()));
            if !still_registered {
                outcome.reasons.push(
                    "git worktree remove succeeded (no force); copy deregistered".to_string(),
                );
            }
            if let Some(plain) = removal_downgrade(
                still_registered,
                dir_remains,
                outcome.branch_kept == Some(true),
            ) {
                outcome.status = "failed".to_string();
                outcome.plain_reason = plain;
                outcome.reasons.push(format!(
                    "post-removal verification failed: still_registered={still_registered}, \
                     dir_remains={dir_remains}, branch_kept={:?}",
                    outcome.branch_kept
                ));
            }
            if dir_remains && !still_registered {
                outcome.warnings.push(
                    "the folder itself is still on disk (files may be locked by an \
                     app) — git no longer lists it as a copy, but the space is not \
                     freed yet"
                        .to_string(),
                );
            }
            if outcome.branch_kept != Some(true) {
                outcome.warnings.push(format!(
                    "branch '{}' could not be verified afterwards (now {:?}, \
                     was {}) — check the branch yourself",
                    proof2.branch, branch_sha, proof2.head_sha
                ));
            } else {
                outcome.reasons.push(format!(
                    "branch '{}' verified kept at {}",
                    proof2.branch, proof2.head_sha
                ));
            }
        }
        Ok(out) => {
            let stderr = out.stderr.trim().to_string();
            if remove_refusal_is_skip(&stderr) {
                outcome.status = "skipped".to_string();
                outcome.plain_reason =
                    "Git refused to remove this copy because it changed, is locked, \
                     or contains nested projects — left alone"
                        .to_string();
            } else {
                outcome.status = "failed".to_string();
                outcome.plain_reason =
                    "Git could not remove this copy — it was left as it was".to_string();
            }
            outcome
                .reasons
                .push(format!("git worktree remove failed: {stderr}"));
            outcome.branch_kept = Some(
                branch_ref_sha(&proof2.main_path, &proof2.branch).as_deref()
                    == Some(proof2.head_sha.as_str()),
            );
        }
        Err(e) => {
            outcome.status = "failed".to_string();
            outcome.plain_reason =
                "Tidyard could not run git to remove this copy — left alone".to_string();
            outcome.reasons.push(format!("git worktree remove: {e}"));
        }
    }
    outcome
}

pub(crate) fn run_worktree_actions(
    actions: &[PlanAction],
    approval: Option<&WorktreeApproval>,
    ctx: WorktreeRunContext<'_>,
) -> WorktreeCleanReport {
    let dry_run = approval.is_none();
    let mut runner = Runner {
        dry_run,
        reclaim_enabled: ctx.reclaim_enabled,
        now_unix: ctx.now_unix,
        batch_id: ctx.batch_id.clone(),
        audit: ctx.audit,
        lock: ctx.lock,
        // Canonical plain form (M1) whatever the caller handed
        // in: the overlap guard compares against the canonical
        // candidate, so a raw/symlinked store root must not slip
        // past it.
        store_root: ctx
            .store_root
            .map(|root| canonical_plain_allow_missing(&root)),
        process_snapshot: ctx.process_snapshot,
        pre_remove_hook: ctx.pre_remove_hook,
        recent_activity_blocks_remove: ctx.recent_activity_blocks_remove,
        agent_home: ctx.agent_home,
        agent_state_enabled: ctx.agent_state_enabled,
        lock_probe: ctx.lock_probe,
        audit_broken: false,
        notes: Vec::new(),
    };

    let mut outcomes: Vec<WorktreeCleanOutcome> = Vec::with_capacity(actions.len());
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut seen_canonical: HashSet<PathBuf> = HashSet::new();

    for action in actions {
        let mut outcome = if !seen_ids.insert(action.item_id.clone()) {
            let mut outcome = base_outcome(action);
            outcome.status = "skipped".to_string();
            outcome.plain_reason =
                "Already covered by the same copy earlier in this list".to_string();
            outcome
                .reasons
                .push("duplicate action for the same item id".to_string());
            outcome
        } else {
            match validate_action(action) {
                Err((plain, reason)) => {
                    let mut outcome = base_outcome(action);
                    outcome.status = "excluded".to_string();
                    outcome.plain_reason = plain;
                    outcome.reasons.push(reason);
                    outcome
                }
                Ok(raw_path) => match canonical_plain(&raw_path) {
                    Err(e) => {
                        let mut outcome = base_outcome(action);
                        outcome.status = "skipped".to_string();
                        outcome.plain_reason =
                            "This extra copy is already gone or was moved — nothing to remove"
                                .to_string();
                        outcome.reasons.push(format!(
                            "cannot canonicalise {}: {e}; if git still lists it, \
                             Tidyard does not prune git's list",
                            raw_path.display()
                        ));
                        outcome
                    }
                    Ok(canonical) => {
                        if !seen_canonical.insert(canonical.clone()) {
                            let mut outcome = base_outcome(action);
                            outcome.path = canonical.display().to_string();
                            outcome.status = "skipped".to_string();
                            outcome.plain_reason =
                                "Already covered by the same copy earlier in this list".to_string();
                            outcome
                                .reasons
                                .push("duplicate canonical worktree path".to_string());
                            outcome
                        } else if let Some(approval) = approval {
                            if !approval.contains(&action.item_id) {
                                let mut outcome = base_outcome(action);
                                outcome.path = canonical.display().to_string();
                                outcome.status = "not-approved".to_string();
                                outcome.plain_reason =
                                    "Not approved for removal — left alone".to_string();
                                outcome.reasons.push(
                                    "item id is not in the worktree-removal approval set"
                                        .to_string(),
                                );
                                outcome
                            } else {
                                run_one(&mut runner, action, &canonical)
                            }
                        } else {
                            run_one(&mut runner, action, &canonical)
                        }
                    }
                },
            }
        };
        runner.audit_outcome(&mut outcome);
        outcomes.push(outcome);
    }

    finish_report(dry_run, ctx.batch_id, outcomes, runner.notes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remove_refusal_patterns_are_skips() {
        for stderr in [
            "fatal: '/yard/wt' contains modified or untracked files, use --force to delete it",
            "fatal: '/yard/wt' is locked, use 'remove -f -f' to override",
            "fatal: cannot remove a locked working tree",
            // L1 submodule wordings.
            "fatal: '/yard/wt' contains submodules and cannot be removed",
            "fatal: working trees containing submodules cannot be moved or removed",
        ] {
            assert!(remove_refusal_is_skip(stderr), "{stderr}");
        }
        assert!(!remove_refusal_is_skip(
            "fatal: '/yard/wt' is not a working tree"
        ));
    }

    #[test]
    fn removal_downgrade_matrix() {
        // Fully verified: claim removed.
        assert!(removal_downgrade(false, false, true).is_none());
        // Every unverified leg downgrades to failed (M3).
        for (registered, remains, kept) in [
            (true, false, true),
            (true, true, false),
            (false, true, true),
            (false, false, false),
            (false, true, false),
        ] {
            let plain = removal_downgrade(registered, remains, kept).expect("downgrade");
            assert!(!plain.is_empty());
        }
        assert!(removal_downgrade(false, true, true)
            .unwrap()
            .contains("still on disk"));
        assert!(removal_downgrade(false, false, false)
            .unwrap()
            .contains("branch could not be verified"));
    }
}
