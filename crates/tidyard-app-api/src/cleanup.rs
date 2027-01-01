//! Phase 5 cleanup commands: review approval execution, Cleaned
//! items (quarantine list / put back / delete now) and plain audit
//! history. Design: `docs/v0.2/phase-5-design.md`.
//!
//! Orchestration only — every safety decision stays in
//! `tidyard-core`. The frontend sends ticked item ids grouped by
//! kind; this module re-discovers everything, revalidates every id
//! against the fresh plan/items, previews each group (re-proof,
//! dry-run), re-discovers again, and only then constructs the
//! distinct approval types (`BatchApproval`, `WorktreeApproval`,
//! `DockerApproval`) from ticked ∩ previewed ∩ still-present ids.
//! An id in the wrong group or no longer offered is reported
//! plainly as not cleaned; it is never executed under another
//! group's approval. Execution itself is only through `Executor`.

use crate::{now_unix, AppContext};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use tidyard_core::{
    build_plan, check_first_offered, default_quarantine_root, discover, docker_report_at,
    items_from_docker, preview_clean_approved, preview_docker_clean, preview_worktree_clean,
    AuditRow, BatchApproval, CleanReport, CleanupReport, Config, DiscoveryOptions, DiscoveryReport,
    DockerApproval, DockerCleanReport, DockerEndpoint, Executor, ExecutorError, ExecutorOptions,
    ManifestProblem, OnConflict, PlanAction, QuarantinedItem, RestoreOptions, Verdict,
    WorktreeApproval, WorktreeCleanReport,
};

// ------------------------------------------------------------------ DTOs

/// Ticked ids from the review screen, grouped by kind. Grouping is
/// presentation only; every id is revalidated here.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct CleanupRequest {
    /// Safe filesystem items ticked as a batch (pre-ticked in UI).
    #[serde(default)]
    pub filesystem_ids: Vec<String>,
    /// Check-first filesystem items ticked one by one (D5; only
    /// offered when the config flag is on, never pre-ticked).
    #[serde(default)]
    pub check_first_ids: Vec<String>,
    /// Safe Docker items ticked in the irreversible group (D4;
    /// unticked by default in UI).
    #[serde(default)]
    pub docker_ids: Vec<String>,
    /// Safe extra project copies ticked in the no-undo group.
    #[serde(default)]
    pub worktree_ids: Vec<String>,
    /// Separate explicit D4 confirm: "these cannot be put back".
    /// Required when `docker_ids` is non-empty; refused before any
    /// mutation otherwise.
    #[serde(default)]
    pub docker_irreversible_confirmed: bool,
    /// Separate explicit confirm for extra project copies: the
    /// copy is removed for good (branch stays, no undo for the
    /// copy). Required when `worktree_ids` is non-empty; refused
    /// before any mutation otherwise. Copies are unticked by
    /// default in the UI, like Docker.
    #[serde(default)]
    pub worktree_irreversible_confirmed: bool,
}

/// A ticked thing that was not cleaned, with the plain reason
/// (stale scan, no longer offered, Docker unreachable, stopped…).
#[derive(Debug, Clone, Serialize)]
pub struct NotCleaned {
    /// filesystem | check-first | docker | worktree
    pub group: String,
    pub item_id: String,
    /// skipped | excluded | covered | missing | stopped
    pub status: String,
    pub plain_reason: String,
}

/// Plain summary computed from all group outcomes. Reversible and
/// irreversible bytes are never summed into one promise; measured
/// Docker bytes stay separate from estimates.
#[derive(Debug, Clone, Default, Serialize)]
pub struct CleanupSummary {
    pub cleaned_count: u64,
    pub skipped_count: u64,
    pub failed_count: u64,
    pub covered_count: u64,
    /// Allocated bytes moved to Cleaned items (freed for good at
    /// expiry/delete-now; 0 freed right now).
    pub reversible_bytes: u64,
    /// Estimated bytes deleted/removed for good (Docker + copies).
    pub irreversible_est_bytes: u64,
    /// Daemon-measured Docker build-cache reclaim, when known.
    pub docker_measured_bytes: Option<u64>,
    pub retention_days: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct CleanupResponse {
    pub filesystem: Option<CleanReport>,
    pub worktrees: Option<WorktreeCleanReport>,
    pub docker: Option<DockerCleanReport>,
    /// Ticked things not cleaned (preview skips, stale/missing ids,
    /// unreachable Docker, stopped groups), plain reasons preserved.
    pub not_cleaned: Vec<NotCleaned>,
    pub notes: Vec<String>,
    pub cancelled: bool,
    pub summary: CleanupSummary,
}

#[derive(Debug, Clone, Serialize)]
pub struct CleanedItemsResponse {
    pub items: Vec<QuarantinedItem>,
    pub problems: Vec<ManifestProblem>,
    pub quarantine_root: String,
    pub retention_days: u64,
    /// Server clock for put-back countdowns.
    pub now_unix: i64,
    pub startup_cleanup: CleanupReport,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RestoreResponse {
    /// restored | conflict | failed
    pub status: String,
    pub plain_message: String,
    pub uid: String,
    pub restored_to: Option<String>,
    /// Where the item originally came from.
    pub original_path: Option<String>,
    /// True when restored beside a new occupant (keep-both), so
    /// `restored_to` is not the original place.
    pub kept_both: bool,
    pub apparent_bytes: u64,
    pub warnings: Vec<String>,
    /// Technical error text (technical-details mode only).
    pub technical_message: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DeleteNowResponse {
    /// deleted | failed
    pub status: String,
    pub plain_message: String,
    pub uid: String,
    pub original_path: Option<String>,
    pub apparent_bytes: u64,
    pub allocated_bytes: u64,
    pub may_free_zero_bytes: bool,
    /// Payload did not match its manifest; byte counts are the
    /// inventoried payload, never the recorded sizes.
    pub payload_damaged: bool,
    /// Payload was already gone; nothing was deleted, 0 freed.
    pub payload_missing: bool,
    pub warnings: Vec<String>,
    pub technical_message: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AuditHistoryEntry {
    pub row: AuditRow,
    pub plain_title: String,
    pub plain_reason: String,
    /// Human-recognisable target (Docker display label when the
    /// audit detail carries one, else the recorded target).
    pub plain_target: String,
    /// Internal bookkeeping rows (audit preflight) hidden from the
    /// plain history, shown in technical mode / export.
    pub technical_only: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct AuditHistoryResponse {
    pub entries: Vec<AuditHistoryEntry>,
    /// Total audit rows in the store, so a capped view discloses
    /// the cap instead of looking complete.
    pub total: u64,
    /// Limit that was applied (0 = every row, for export).
    pub limit: usize,
    pub has_more: bool,
}

// -------------------------------------------------------------- helpers

fn open_executor(ctx: &AppContext, config: &Config) -> Result<(Executor, Vec<String>), String> {
    let root = default_quarantine_root(config).map_err(|e| e.to_string())?;
    let store = ctx.open_history()?;
    let executor = Executor::open(root, store, config, ExecutorOptions::from_config(config))
        .map_err(|e| e.to_string())?;
    let mut notes = Vec::new();
    if let Some(reason) = executor.broke_stale_lock() {
        notes.push(format!(
            "Tidyard recovered its cleaned-items store lock ({reason})."
        ));
    }
    if let Some(warning) = executor.audit_warning() {
        notes.push(warning.to_string());
    }
    let cleanup = executor.startup_cleanup();
    if !cleanup.cleaned.is_empty() || !cleanup.recovered.is_empty() || !cleanup.finalized.is_empty()
    {
        notes.push(format!(
            "Startup recovery: {} incomplete item(s) cleaned up, {} completed move(s) \
             recovered, {} interrupted operation(s) finalised.",
            cleanup.cleaned.len(),
            cleanup.recovered.len(),
            cleanup.finalized.len()
        ));
    }
    for aside in &cleanup.recovery_aside_paths {
        notes.push(format!(
            "A partial restore copy was preserved at {}.",
            aside.display()
        ));
    }
    if let Some(reason) = &cleanup.skipped_reason {
        notes.push(format!("Startup cleanup skipped: {reason}"));
    }
    for problem in &cleanup.problems {
        notes.push(format!(
            "Cleaned-items store problem: {} — {}",
            problem.path.display(),
            problem.message
        ));
    }
    Ok((executor, notes))
}

fn discover_fs(ctx: &AppContext, config: &Config) -> DiscoveryReport {
    discover(&DiscoveryOptions {
        home: ctx.home.clone(),
        os: ctx.os,
        config: config.clone(),
        include_docker: false,
        docker_top_n: 50,
        process_snapshot: None,
    })
}

fn dedup(ids: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    ids.iter()
        .filter(|id| seen.insert((*id).clone()))
        .cloned()
        .collect()
}

/// Filesystem candidate actions for ticked ids: Safe plan actions
/// plus constructed Check-first actions for items core offers.
/// Returns (actions, candidate ids).
fn filesystem_actions(
    report: &DiscoveryReport,
    config: &Config,
    safe_ids: &HashSet<String>,
    check_ids: &HashSet<String>,
) -> (Vec<PlanAction>, HashSet<String>) {
    let plan = build_plan(&report.items, now_unix());
    let mut actions: Vec<PlanAction> = plan
        .actions
        .into_iter()
        .filter(|a| a.action_kind == "quarantine_move" && safe_ids.contains(&a.item_id))
        .collect();
    let mut order = actions.len();
    for item in &report.items {
        if check_ids.contains(&item.id)
            && item.verdict == Verdict::NeedsDecision
            && check_first_offered(item, config)
        {
            order += 1;
            actions.push(PlanAction {
                order,
                item_id: item.id.clone(),
                category: item.category,
                category_label: item.category_label.clone(),
                path_or_ref: item.path_or_ref.clone(),
                project: item.project.clone(),
                agent: item.agent.clone(),
                verdict: item.verdict,
                reasons: item.reasons.clone(),
                est_bytes: item.reclaimable_bytes.unwrap_or(item.allocated_bytes),
                est_is_estimate: true,
                action_kind: "quarantine_move".to_string(),
                command: format!(
                    "tidyard quarantine move {:?}  (Check first, ticked one by one; \
                     manifest + restore window, never rm -rf)",
                    item.path_or_ref
                ),
            });
        }
    }
    let candidates = actions.iter().map(|a| a.item_id.clone()).collect();
    (actions, candidates)
}

fn worktree_actions(
    report: &DiscoveryReport,
    ids: &HashSet<String>,
) -> (Vec<PlanAction>, HashSet<String>) {
    let plan = build_plan(&report.items, now_unix());
    let actions: Vec<PlanAction> = plan
        .actions
        .into_iter()
        .filter(|a| a.action_kind == "git_worktree_remove" && ids.contains(&a.item_id))
        .collect();
    let candidates = actions.iter().map(|a| a.item_id.clone()).collect();
    (actions, candidates)
}

fn docker_actions(
    endpoint: &DockerEndpoint,
    ids: &HashSet<String>,
) -> Result<(Vec<PlanAction>, HashSet<String>), String> {
    // Full untruncated accounting, like `tidyard clean --docker`:
    // approval must bind to the complete Safe list, not the scan's
    // top-50 display truncation.
    let report = docker_report_at(endpoint, usize::MAX).map_err(|e| e.to_string())?;
    let items = items_from_docker(&report);
    let plan = build_plan(&items, now_unix());
    let actions: Vec<PlanAction> = plan
        .actions
        .into_iter()
        .filter(|a| a.action_kind == "docker_api" && ids.contains(&a.item_id))
        .collect();
    let candidates = actions.iter().map(|a| a.item_id.clone()).collect();
    Ok((actions, candidates))
}

/// Preview outcomes that bind approval: would-* now, or Safe but
/// for the kill switch (so execution reports that refusal per
/// item, the CLI pattern). Everything else is a preview skip whose
/// plain reason is preserved in the response.
fn preview_binding(
    outcomes: &[(String, String, String, Vec<String>)],
    would_status: &str,
) -> (HashSet<String>, Vec<(String, String, String)>) {
    let mut approved = HashSet::new();
    let mut skipped = Vec::new();
    for (item_id, status, plain_reason, reasons) in outcomes {
        if status == would_status
            || (status == "skipped" && reasons.iter().any(|r| r.contains("kill switch")))
        {
            approved.insert(item_id.clone());
        } else {
            skipped.push((item_id.clone(), status.clone(), plain_reason.clone()));
        }
    }
    (approved, skipped)
}

fn missing_plain(group: &str) -> &'static str {
    match group {
        "docker" => "This is no longer in Docker's Safe to delete list, so it was left alone",
        "worktree" => "This copy is no longer proven Safe to remove, so it was left alone",
        "check-first" => "This is no longer offered as Check first, so it was left alone",
        _ => "This is no longer in the Safe to clean list, so it was left alone",
    }
}

// -------------------------------------------------------------- execute

/// Execute a ticked review batch. See module docs for the
/// re-preview binding. `progress` receives stage names
/// ("checking-again", "cleaning-files", "removing-copies",
/// "deleting-docker", "done"); `cancelled` is honoured between
/// groups (a running group finishes its per-item skip logic).
pub fn execute_cleanup(
    ctx: &AppContext,
    request: &CleanupRequest,
    progress: &dyn Fn(&str),
    cancelled: &AtomicBool,
) -> Result<CleanupResponse, String> {
    let (config, _path) = ctx.load_config()?;
    let safe_ids = dedup(&request.filesystem_ids);
    let check_ids = dedup(&request.check_first_ids);
    let docker_ids = dedup(&request.docker_ids);
    let worktree_ids = dedup(&request.worktree_ids);
    if safe_ids.is_empty()
        && check_ids.is_empty()
        && docker_ids.is_empty()
        && worktree_ids.is_empty()
    {
        return Err("Nothing is ticked, so nothing was cleaned.".to_string());
    }
    // Consent gates, refused before any discovery or mutation.
    if !docker_ids.is_empty() && !request.docker_irreversible_confirmed {
        return Err(
            "Docker cleaning cannot be put back, so it needs its own separate confirm. \
             Nothing was cleaned."
                .to_string(),
        );
    }
    if !worktree_ids.is_empty() && !request.worktree_irreversible_confirmed {
        return Err(
            "Removing extra project copies deletes each copy for good (the branch stays, \
             but there is no undo for the copy), so it needs its own separate confirm. \
             Nothing was cleaned."
                .to_string(),
        );
    }
    if !check_ids.is_empty() && !config.allow_check_first_quarantine {
        return Err(
            "Check-first cleaning is turned off in Settings, so nothing was cleaned. \
             Safe items can still be cleaned on their own."
                .to_string(),
        );
    }
    let safe_set: HashSet<String> = safe_ids.iter().cloned().collect();
    let check_set: HashSet<String> = check_ids.iter().cloned().collect();
    let docker_set: HashSet<String> = docker_ids.iter().cloned().collect();
    let worktree_set: HashSet<String> = worktree_ids.iter().cloned().collect();

    let mut not_cleaned: Vec<NotCleaned> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    fn note_missing(
        not_cleaned: &mut Vec<NotCleaned>,
        group: &str,
        ticked: &[String],
        candidates: &HashSet<String>,
    ) {
        for id in ticked {
            if !candidates.contains(id) {
                not_cleaned.push(NotCleaned {
                    group: group.to_string(),
                    item_id: id.clone(),
                    status: "missing".to_string(),
                    plain_reason: missing_plain(group).to_string(),
                });
            }
        }
    }

    progress("checking-again");
    // ---- discover + preview (re-proof, dry-run) -------------------
    let report1 = discover_fs(ctx, &config);
    let (fs_actions1, fs_candidates1) =
        filesystem_actions(&report1, &config, &safe_set, &check_set);
    note_missing(&mut not_cleaned, "filesystem", &safe_ids, &fs_candidates1);
    note_missing(&mut not_cleaned, "check-first", &check_ids, &fs_candidates1);
    let fs_approval_preview = BatchApproval::approve_batch_and_individually(
        safe_ids
            .iter()
            .filter(|id| fs_candidates1.contains(*id))
            .cloned(),
        check_ids
            .iter()
            .filter(|id| fs_candidates1.contains(*id))
            .cloned(),
    );
    let fs_preview = preview_clean_approved(&fs_actions1, &config, &fs_approval_preview, None);
    let (fs_previewed, fs_preview_skipped) = preview_binding(
        &fs_preview
            .outcomes
            .iter()
            .map(|o| {
                (
                    o.item_id.clone(),
                    o.status.clone(),
                    o.plain_reason.clone(),
                    o.reasons.clone(),
                )
            })
            .collect::<Vec<_>>(),
        "would-quarantine",
    );
    for (item_id, status, plain_reason) in fs_preview_skipped {
        let group = if check_set.contains(&item_id) {
            "check-first"
        } else {
            "filesystem"
        };
        not_cleaned.push(NotCleaned {
            group: group.to_string(),
            item_id,
            status,
            plain_reason,
        });
    }

    let (wt_actions1, wt_candidates1) = worktree_actions(&report1, &worktree_set);
    note_missing(&mut not_cleaned, "worktree", &worktree_ids, &wt_candidates1);
    let wt_preview = preview_worktree_clean(&wt_actions1, &config);
    let (wt_previewed, wt_preview_skipped) = preview_binding(
        &wt_preview
            .outcomes
            .iter()
            .map(|o| {
                (
                    o.item_id.clone(),
                    o.status.clone(),
                    o.plain_reason.clone(),
                    o.reasons.clone(),
                )
            })
            .collect::<Vec<_>>(),
        "would-remove",
    );
    for (item_id, status, plain_reason) in wt_preview_skipped {
        not_cleaned.push(NotCleaned {
            group: "worktree".to_string(),
            item_id,
            status,
            plain_reason,
        });
    }

    // Docker: unreachable daemon skips only this group, plainly.
    let mut docker_endpoint: Option<DockerEndpoint> = None;
    let mut docker_previewed: HashSet<String> = HashSet::new();
    if !docker_ids.is_empty() {
        let endpoint = match &ctx.docker_endpoint {
            Some(endpoint) => Ok(endpoint.clone()),
            None => DockerEndpoint::from_env().map_err(|e| e.to_string()),
        };
        match endpoint.and_then(|endpoint| {
            docker_actions(&endpoint, &docker_set).map(|pair| (endpoint, pair))
        }) {
            Ok((endpoint, (actions1, candidates1))) => {
                note_missing(&mut not_cleaned, "docker", &docker_ids, &candidates1);
                let preview = preview_docker_clean(&actions1, &config, &endpoint);
                let (previewed, preview_skipped) = preview_binding(
                    &preview
                        .outcomes
                        .iter()
                        .map(|o| {
                            (
                                o.item_id.clone(),
                                o.status.clone(),
                                o.plain_reason.clone(),
                                o.reasons.clone(),
                            )
                        })
                        .collect::<Vec<_>>(),
                    "would-delete",
                );
                docker_previewed = previewed;
                for (item_id, status, plain_reason) in preview_skipped {
                    not_cleaned.push(NotCleaned {
                        group: "docker".to_string(),
                        item_id,
                        status,
                        plain_reason,
                    });
                }
                docker_endpoint = Some(endpoint);
            }
            Err(e) => {
                notes.push(format!("Docker could not be checked: {e}"));
                for id in &docker_ids {
                    not_cleaned.push(NotCleaned {
                        group: "docker".to_string(),
                        item_id: id.clone(),
                        status: "skipped".to_string(),
                        plain_reason: "Docker could not be reached, so this was left alone"
                            .to_string(),
                    });
                }
            }
        }
    }

    // ---- re-discover; approval binds to previewed ∩ present -------
    let report2 = discover_fs(ctx, &config);
    let (fs_actions2, fs_candidates2) =
        filesystem_actions(&report2, &config, &safe_set, &check_set);
    let fs_approved: HashSet<String> = fs_previewed
        .intersection(&fs_candidates2)
        .cloned()
        .collect();
    for id in fs_previewed.difference(&fs_candidates2) {
        let group = if check_set.contains(id) {
            "check-first"
        } else {
            "filesystem"
        };
        not_cleaned.push(NotCleaned {
            group: group.to_string(),
            item_id: id.clone(),
            status: "missing".to_string(),
            plain_reason: missing_plain(group).to_string(),
        });
    }
    let fs_actions2: Vec<PlanAction> = fs_actions2
        .into_iter()
        .filter(|a| fs_approved.contains(&a.item_id))
        .collect();

    let (wt_actions2, wt_candidates2) = worktree_actions(&report2, &worktree_set);
    let wt_approved: HashSet<String> = wt_previewed
        .intersection(&wt_candidates2)
        .cloned()
        .collect();
    for id in wt_previewed.difference(&wt_candidates2) {
        not_cleaned.push(NotCleaned {
            group: "worktree".to_string(),
            item_id: id.clone(),
            status: "missing".to_string(),
            plain_reason: missing_plain("worktree").to_string(),
        });
    }
    let wt_actions2: Vec<PlanAction> = wt_actions2
        .into_iter()
        .filter(|a| wt_approved.contains(&a.item_id))
        .collect();

    let mut docker_actions2: Vec<PlanAction> = Vec::new();
    let mut docker_approved: HashSet<String> = HashSet::new();
    if let Some(endpoint) = &docker_endpoint {
        match docker_actions(endpoint, &docker_set) {
            Ok((actions2, candidates2)) => {
                docker_approved = docker_previewed
                    .intersection(&candidates2)
                    .cloned()
                    .collect();
                for id in docker_previewed.difference(&candidates2) {
                    not_cleaned.push(NotCleaned {
                        group: "docker".to_string(),
                        item_id: id.clone(),
                        status: "missing".to_string(),
                        plain_reason: missing_plain("docker").to_string(),
                    });
                }
                docker_actions2 = actions2
                    .into_iter()
                    .filter(|a| docker_approved.contains(&a.item_id))
                    .collect();
            }
            Err(e) => {
                notes.push(format!("Docker could not be checked again: {e}"));
                for id in &docker_previewed {
                    not_cleaned.push(NotCleaned {
                        group: "docker".to_string(),
                        item_id: id.clone(),
                        status: "skipped".to_string(),
                        plain_reason: "Docker could not be reached, so this was left alone"
                            .to_string(),
                    });
                }
            }
        }
    }

    // ---- execute: reversible first, irreversible last -------------
    let mut filesystem = None;
    let mut worktrees = None;
    let mut docker = None;
    let mut was_cancelled = false;
    let any_approved =
        !fs_actions2.is_empty() || !wt_actions2.is_empty() || !docker_actions2.is_empty();
    if any_approved {
        let (mut executor, open_notes) = open_executor(ctx, &config)?;
        notes.extend(open_notes);

        if !fs_actions2.is_empty() {
            if cancelled.load(Ordering::Relaxed) {
                was_cancelled = true;
                for action in &fs_actions2 {
                    not_cleaned.push(stopped("filesystem", &action.item_id));
                }
            } else {
                progress("cleaning-files");
                let approval = BatchApproval::approve_batch_and_individually(
                    fs_approved
                        .iter()
                        .filter(|id| safe_set.contains(*id))
                        .cloned(),
                    fs_approved
                        .iter()
                        .filter(|id| check_set.contains(*id))
                        .cloned(),
                );
                filesystem = Some(executor.execute_scoped(&fs_actions2, Some(&approval), None));
            }
        }
        if !wt_actions2.is_empty() {
            if cancelled.load(Ordering::Relaxed) {
                was_cancelled = true;
                for action in &wt_actions2 {
                    not_cleaned.push(stopped("worktree", &action.item_id));
                }
            } else {
                progress("removing-copies");
                let approval =
                    WorktreeApproval::approve_worktree_removal(wt_approved.iter().cloned());
                worktrees = Some(executor.execute_worktrees(&wt_actions2, Some(&approval)));
            }
        }
        if !docker_actions2.is_empty() {
            if cancelled.load(Ordering::Relaxed) {
                was_cancelled = true;
                for action in &docker_actions2 {
                    not_cleaned.push(stopped("docker", &action.item_id));
                }
            } else if let Some(endpoint) = &docker_endpoint {
                progress("deleting-docker");
                // Distinct irreversible consent type, constructed
                // only here and only after the D4 confirm gate above.
                let approval =
                    DockerApproval::approve_irreversible(docker_approved.iter().cloned());
                docker = Some(executor.execute_docker(&docker_actions2, Some(&approval), endpoint));
            }
        }
    } else if cancelled.load(Ordering::Relaxed) {
        was_cancelled = true;
    }

    progress("done");
    let summary = summarise(
        filesystem.as_ref(),
        worktrees.as_ref(),
        docker.as_ref(),
        &not_cleaned,
        config.quarantine_retention_days,
    );
    Ok(CleanupResponse {
        filesystem,
        worktrees,
        docker,
        not_cleaned,
        notes,
        cancelled: was_cancelled,
        summary,
    })
}

fn stopped(group: &str, item_id: &str) -> NotCleaned {
    NotCleaned {
        group: group.to_string(),
        item_id: item_id.to_string(),
        status: "stopped".to_string(),
        plain_reason: "Stopped before this part started, so it was left alone".to_string(),
    }
}

fn summarise(
    filesystem: Option<&CleanReport>,
    worktrees: Option<&WorktreeCleanReport>,
    docker: Option<&DockerCleanReport>,
    not_cleaned: &[NotCleaned],
    retention_days: u64,
) -> CleanupSummary {
    let mut summary = CleanupSummary {
        retention_days,
        ..CleanupSummary::default()
    };
    if let Some(report) = filesystem {
        summary.cleaned_count += report.totals.quarantined;
        summary.skipped_count += report.totals.skipped + report.totals.excluded;
        summary.failed_count += report.totals.failed;
        summary.covered_count += report
            .outcomes
            .iter()
            .filter(|o| o.status == "covered")
            .count() as u64;
        summary.reversible_bytes = report.totals.allocated_bytes;
    }
    if let Some(report) = worktrees {
        summary.cleaned_count += report.totals.removed;
        summary.skipped_count +=
            report.totals.skipped + report.totals.excluded + report.totals.not_approved;
        summary.failed_count += report.totals.failed;
        summary.irreversible_est_bytes += report.totals.est_bytes;
    }
    if let Some(report) = docker {
        summary.cleaned_count += report.totals.deleted + report.totals.already_gone;
        summary.skipped_count +=
            report.totals.skipped + report.totals.excluded + report.totals.not_approved;
        summary.failed_count += report.totals.failed;
        summary.irreversible_est_bytes += report.totals.est_bytes;
        summary.docker_measured_bytes = report.totals.measured_space_reclaimed_bytes;
    }
    for entry in not_cleaned {
        if entry.status == "covered" {
            summary.covered_count += 1;
        } else {
            summary.skipped_count += 1;
        }
    }
    summary
}

// -------------------------------------------------------- cleaned items

/// Cleaned items waiting in quarantine (read-only; available even
/// when the kill switch is off).
pub fn list_cleaned_items(ctx: &AppContext) -> Result<CleanedItemsResponse, String> {
    let (config, _path) = ctx.load_config()?;
    let (executor, notes) = open_executor(ctx, &config)?;
    let outcome = executor.list_quarantine().map_err(|e| e.to_string())?;
    Ok(CleanedItemsResponse {
        items: outcome.items,
        problems: outcome.problems,
        quarantine_root: executor.root().display().to_string(),
        retention_days: config.quarantine_retention_days,
        now_unix: now_unix(),
        startup_cleanup: executor.startup_cleanup().clone(),
        notes,
    })
}

/// Put one cleaned item back. Never overwrites: a conflict is a
/// structured response so the UI can offer keep-both explicitly.
pub fn restore_cleaned_item(
    ctx: &AppContext,
    uid: &str,
    keep_both: bool,
    create_parent: bool,
) -> Result<RestoreResponse, String> {
    let (config, _path) = ctx.load_config()?;
    let (mut executor, _notes) = open_executor(ctx, &config)?;
    let options = RestoreOptions {
        on_conflict: if keep_both {
            OnConflict::RenameKeepBoth
        } else {
            OnConflict::Refuse
        },
        create_parent,
    };
    match executor.restore(uid, options) {
        Ok(restored) => {
            let plain_message = if restored.kept_both {
                format!(
                    "Put back beside the new one at {} — kept both. The new one at {} \
                     was not overwritten, and apps looking at the original place will \
                     still see the new one, not this copy.",
                    restored.restored_to.display(),
                    restored.original_path.display()
                )
            } else {
                format!(
                    "Put back where it came from: {}.",
                    restored.restored_to.display()
                )
            };
            Ok(RestoreResponse {
                status: "restored".to_string(),
                plain_message,
                uid: restored.uid,
                restored_to: Some(restored.restored_to.display().to_string()),
                original_path: Some(restored.original_path.display().to_string()),
                kept_both: restored.kept_both,
                apparent_bytes: restored.apparent_bytes,
                warnings: restored.warnings,
                technical_message: None,
            })
        }
        Err(e) => {
            let (status, plain) = match &e {
                ExecutorError::Quarantine(q) if q.kind() == "conflict" => (
                    "conflict",
                    "Something new is already where this came from, so Tidyard did not \
                     overwrite it. You can put this back beside the new one instead.",
                ),
                ExecutorError::Quarantine(q) if q.kind() == "disabled" => (
                    "failed",
                    "Cleaning and putting back are turned off in Settings, so nothing \
                     was moved.",
                ),
                ExecutorError::Quarantine(q) if q.kind() == "not-found" => (
                    "failed",
                    "This cleaned item is no longer there — it may have expired or \
                     already been put back.",
                ),
                ExecutorError::Quarantine(q) if q.kind() == "locked" => (
                    "failed",
                    "An app is using this right now, so it was not put back.",
                ),
                _ => ("failed", "This could not be put back just now."),
            };
            Ok(RestoreResponse {
                status: status.to_string(),
                plain_message: plain.to_string(),
                uid: uid.to_string(),
                restored_to: None,
                original_path: None,
                kept_both: false,
                apparent_bytes: 0,
                warnings: Vec::new(),
                technical_message: Some(e.to_string()),
            })
        }
    }
}

/// Delete one cleaned item for good, now (irreversible). The
/// separate explicit confirm is enforced here, not only in the
/// UI: without it nothing is touched.
pub fn delete_cleaned_item_now(
    ctx: &AppContext,
    uid: &str,
    irreversible_confirmed: bool,
) -> Result<DeleteNowResponse, String> {
    if !irreversible_confirmed {
        return Err(
            "Deleting a cleaned item now is for good — it cannot be put back — so it \
             needs its own separate confirm. Nothing was deleted."
                .to_string(),
        );
    }
    let (config, _path) = ctx.load_config()?;
    let (mut executor, _notes) = open_executor(ctx, &config)?;
    match executor.purge(uid) {
        Ok(purged) => {
            let plain_message = if purged.payload_missing {
                "Its files were already gone, so nothing was deleted and no space was \
                 freed — only Tidyard's record was removed."
                    .to_string()
            } else if purged.may_free_zero_bytes {
                "Deleted for good — this cannot be put back. It may have freed 0 bytes: \
                 its files were still linked from elsewhere, so the space may not have \
                 come back."
                    .to_string()
            } else if purged.payload_damaged {
                "The damaged cleaned item was deleted for good — it could not have been \
                 put back safely. The space it actually held has come back."
                    .to_string()
            } else {
                "Deleted for good. This cannot be put back, and its space has come back."
                    .to_string()
            };
            Ok(DeleteNowResponse {
                status: "deleted".to_string(),
                plain_message,
                uid: purged.uid,
                original_path: Some(purged.original_path.display().to_string()),
                apparent_bytes: purged.apparent_bytes,
                allocated_bytes: purged.allocated_bytes,
                may_free_zero_bytes: purged.may_free_zero_bytes,
                payload_damaged: purged.payload_damaged,
                payload_missing: purged.payload_missing,
                warnings: purged.warnings,
                technical_message: None,
            })
        }
        Err(e) => {
            let plain = match &e {
                ExecutorError::Quarantine(q) if q.kind() == "disabled" => {
                    "Cleaning is turned off in Settings, so nothing was deleted."
                }
                ExecutorError::Quarantine(q) if q.kind() == "not-found" => {
                    "This cleaned item is no longer there — it may have expired or \
                     already been put back."
                }
                ExecutorError::Quarantine(q) if q.kind() == "locked" => {
                    "An app is using this right now, so it was not deleted."
                }
                _ => "This could not be deleted just now.",
            };
            Ok(DeleteNowResponse {
                status: "failed".to_string(),
                plain_message: plain.to_string(),
                uid: uid.to_string(),
                original_path: None,
                apparent_bytes: 0,
                allocated_bytes: 0,
                may_free_zero_bytes: false,
                payload_damaged: false,
                payload_missing: false,
                warnings: Vec::new(),
                technical_message: Some(e.to_string()),
            })
        }
    }
}

// -------------------------------------------------------------- history

/// Plain audit history, newest first. Internal bookkeeping rows
/// are marked `technical_only`, never dropped from the response.
/// `limit` caps the rows returned (the UI discloses the cap and
/// offers load-more); `limit == 0` returns every row, which is
/// what export uses so an export is never silently truncated.
pub fn get_audit_history(ctx: &AppContext, limit: usize) -> Result<AuditHistoryResponse, String> {
    let store = ctx.open_history()?;
    let total = store.audit_count().map_err(|e| e.to_string())?;
    let effective = if limit == 0 {
        usize::try_from(total).unwrap_or(usize::MAX)
    } else {
        limit
    };
    let rows = store.list_audit(effective).map_err(|e| e.to_string())?;
    let has_more = (rows.len() as u64) < total;
    Ok(AuditHistoryResponse {
        entries: rows.into_iter().map(plain_audit_entry).collect(),
        total,
        limit,
        has_more,
    })
}

fn plain_audit_entry(row: AuditRow) -> AuditHistoryEntry {
    let plain = tidyard_core::plain_audit(&row);
    AuditHistoryEntry {
        plain_title: plain.title,
        plain_reason: plain.reason,
        plain_target: plain.target,
        technical_only: plain.technical_only,
        row,
    }
}
