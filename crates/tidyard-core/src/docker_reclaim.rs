//! Docker reclaim executor (v0.2 Phase 3) — irreversible.
//!
//! Design: `docs/v0.2/phase-3-design.md`. The only mutating Docker
//! requests in Tidyard are built here, exactly four shapes:
//! `POST /build/prune?filters={"id":["<one record>"]}` (no `all`;
//! one approved record per call, so the daemon cannot take
//! unapproved dangling records that appeared after approval),
//! `DELETE /images/{id}?noprune=1`,
//! `DELETE /containers/{id}` (no `force`, no `v`), and
//! `DELETE /volumes/{name}` for volumes proven anonymous at
//! re-proof (Docker's `com.docker.volume.anonymous` label **and**
//! a lowercase 64-hex name). Named/unlabelled volumes have no
//! code path: a non-lowercase-hex volume action is refused by
//! shape before any daemon contact, and a lowercase-hex volume
//! without the label is skipped at re-proof, however it was
//! approved. Every action is re-proved against a fresh
//! `GET /system/df` immediately before it runs; unknown/in-use ⇒
//! skip-and-report, the batch continues. Consent is the distinct
//! [`DockerApproval`] type — a filesystem `BatchApproval` cannot
//! authorise Docker deletion, and vice versa.
//!
//! Reachable only through `Executor::execute_docker` (store lock +
//! audit) and the read-only [`preview_docker_clean`].

use crate::category::Category;
use crate::config::{env_no_clean, Config};
use crate::docker::{
    clean_label, error_message, http_request, is_anonymous_volume_name, system_df_report,
    DockerEndpoint, DockerError, DockerReport,
};
use crate::executor::{plain_category_name, StoreLock};
use crate::history::HistoryStore;
use crate::item::{Evidence, Verdict};
use crate::plan::PlanAction;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Plain-words vhdx caveat carried by every Docker clean report.
pub const VHDX_CAVEAT: &str = "Docker keeps its own disk file. Cleaning inside Docker frees \
    space in there, but your Windows disk may not get the space back until that file is \
    compacted (a separate step Tidyard does not do for you yet).";

/// Explicit irreversible consent for a Docker batch. Distinct from
/// the filesystem `BatchApproval` by construction: private fields,
/// one constructor whose name states the consequence, no `Default`,
/// no conversion either way.
#[derive(Debug, Clone)]
pub struct DockerApproval {
    item_ids: HashSet<String>,
}

impl DockerApproval {
    /// Approve these Docker item ids for deletion that **cannot be
    /// put back**. This is the only way to construct the type.
    pub fn approve_irreversible<I: IntoIterator<Item = String>>(item_ids: I) -> DockerApproval {
        DockerApproval {
            item_ids: item_ids.into_iter().collect(),
        }
    }

    pub fn contains(&self, item_id: &str) -> bool {
        self.item_ids.contains(item_id)
    }
}

/// One Docker action's outcome. `status` is one of `deleted`,
/// `would-delete` (dry-run), `skipped`, `excluded`, `not-approved`,
/// `already-gone`, `failed`.
#[derive(Debug, Clone, Serialize)]
pub struct DockerCleanOutcome {
    pub item_id: String,
    pub category: Category,
    pub category_label: String,
    /// Docker reference acted on (image/container/cache id, volume
    /// name), when the action's identity validated.
    pub reference: Option<String>,
    /// Human label a person can recognise (container name + image,
    /// image tag/digest, volume name, cache description). Shown in
    /// CLI output and recorded in the audit detail; `reference`
    /// remains the exact Docker id/name.
    pub display_label: String,
    pub status: String,
    /// Plain-language reason a non-technical person understands.
    pub plain_reason: String,
    pub reasons: Vec<String>,
    pub evidence: Vec<Evidence>,
    pub plan_verdict: Verdict,
    /// Verdict recomputed from the fresh df at action time; `None`
    /// when re-proof could not run or the object was already gone.
    pub fresh_verdict: Option<Verdict>,
    /// Estimated bytes this item would free. Always an estimate.
    pub est_bytes: u64,
    pub est_is_estimate: bool,
    /// Exact request that ran, or would have run in dry-run.
    /// Measured `SpaceReclaimed` deliberately does not live here:
    /// it belongs to the prune group (report total + group audit
    /// row only), never repeated per record.
    pub request: Option<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct DockerCleanTotals {
    pub actions: u64,
    pub deleted: u64,
    pub would_delete: u64,
    pub skipped: u64,
    pub excluded: u64,
    pub not_approved: u64,
    pub already_gone: u64,
    pub failed: u64,
    /// Estimated bytes of deleted (or would-delete, dry-run) items.
    /// Estimate only; never summed with the measured figure.
    pub est_bytes: u64,
    /// Measured `SpaceReclaimed` summed over the per-record
    /// build-cache prune calls. `None` = nothing measured, or a
    /// prune call failed/was unreadable so the total is unknown
    /// (never a partial sum dressed as the total).
    pub measured_space_reclaimed_bytes: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DockerCleanReport {
    pub dry_run: bool,
    /// Always true: Docker cleaning cannot be put back.
    pub irreversible: bool,
    pub batch_id: Option<String>,
    pub endpoint: String,
    pub outcomes: Vec<DockerCleanOutcome>,
    pub totals: DockerCleanTotals,
    pub notes: Vec<String>,
}

/// Dry-run preview: full re-proof against the daemon (read-only
/// GETs), no store access, no lock, no audit, nothing deleted.
/// This is `tidyard clean --docker` without `--yes --irreversible`.
pub fn preview_docker_clean(
    actions: &[PlanAction],
    config: &Config,
    endpoint: &DockerEndpoint,
) -> DockerCleanReport {
    run_docker_actions(
        actions,
        None,
        endpoint,
        RunContext {
            reclaim_enabled: config.reclaim_enabled,
            now_unix: system_now(),
            batch_id: None,
            audit: None,
            lock: None,
        },
    )
}

pub(crate) struct RunContext<'a> {
    /// Config kill-switch flag; env `TIDYARD_NO_CLEAN` is rechecked
    /// before every action on top of this.
    pub reclaim_enabled: bool,
    pub now_unix: i64,
    pub batch_id: Option<String>,
    /// Audit store when executing through the open `Executor`
    /// (including its dry-run); `None` for standalone preview.
    pub audit: Option<&'a mut HistoryStore>,
    /// Store lock to revalidate before every Docker action (and
    /// again immediately before each mutating call). `None` for
    /// standalone preview, which mutates nothing.
    pub lock: Option<Arc<StoreLock>>,
}

fn system_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Write one outcome's audit row. Returns the error text on
/// failure so callers can warn and stop further mutation:
/// irreversible actions do not proceed unlogged. Per-item rows
/// never carry measured bytes — the prune group row does.
fn audit_outcome_row(
    store: &mut HistoryStore,
    now_unix: i64,
    batch_id: Option<&str>,
    dry_run: bool,
    endpoint: &DockerEndpoint,
    outcome: &DockerCleanOutcome,
) -> Result<(), String> {
    let result = match outcome.status.as_str() {
        "deleted" | "already-gone" => "ok",
        "would-delete" => "dry-run",
        "failed" => "failed",
        "excluded" => "refused",
        _ => "skipped",
    };
    let detail = serde_json::json!({
        "status": outcome.status,
        "batch_id": batch_id,
        "dry_run": dry_run,
        "irreversible": true,
        "endpoint": endpoint.label(),
        "reference": outcome.reference,
        "display_label": outcome.display_label,
        "request": outcome.request,
        "plain_reason": outcome.plain_reason,
        "reasons": outcome.reasons,
        "evidence": outcome.evidence,
        "plan_verdict": outcome.plan_verdict.label(),
        "fresh_verdict": outcome.fresh_verdict.map(|v| v.label()),
        "est_bytes": outcome.est_bytes,
        "est_is_estimate": true,
    });
    store
        .record_audit(
            now_unix,
            "docker-clean",
            &outcome.item_id,
            outcome
                .fresh_verdict
                .map(|v| v.label())
                .or(Some(outcome.plan_verdict.label())),
            // Per-item bytes are estimates, never recorded as freed;
            // the measured prune total gets its own group row.
            None,
            result,
            Some(&detail.to_string()),
        )
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Whole-batch abort before any mutation (store lock lost / audit
/// log unwritable): approved actions fail plainly, the rest are
/// not-approved. Nothing was deleted; no daemon contact. The
/// aborted outcomes are audit-logged when a store is available
/// (a lock-lost abort can still be recorded; an audit-unwritable
/// abort warns on each outcome instead of pretending).
#[allow(clippy::too_many_arguments)]
pub(crate) fn aborted_docker_report(
    actions: &[PlanAction],
    approval: Option<&DockerApproval>,
    endpoint: &DockerEndpoint,
    why: &str,
    batch_id: Option<String>,
    now_unix: i64,
    audit: Option<&mut HistoryStore>,
) -> DockerCleanReport {
    let mut outcomes: Vec<DockerCleanOutcome> = actions
        .iter()
        .map(|action| {
            let approved = approval
                .map(|a| a.contains(&action.item_id))
                .unwrap_or(false);
            let mut outcome = base_outcome(action, None);
            outcome.status = if approved { "failed" } else { "not-approved" }.to_string();
            outcome.plain_reason =
                "Tidyard could not prove it was safe to start, so nothing was deleted".to_string();
            outcome
                .reasons
                .push(format!("batch aborted before any mutation: {why}"));
            outcome
        })
        .collect();
    if let Some(store) = audit {
        for outcome in &mut outcomes {
            if let Err(e) = audit_outcome_row(
                store,
                now_unix,
                batch_id.as_deref(),
                false,
                endpoint,
                outcome,
            ) {
                outcome
                    .warnings
                    .push(format!("audit log write failed: {e}"));
            }
        }
    }
    finish_report(
        false,
        batch_id,
        endpoint,
        outcomes,
        vec![format!("batch aborted before any mutation: {why}")],
        None,
    )
}

/// Display label from the plan action alone (before re-proof):
/// the `path_or_ref` suffix is the container name / image tag /
/// volume name / cache id the scan saw. Re-proof overwrites it
/// with the daemon's current label.
fn plan_display_label(action: &PlanAction) -> String {
    let suffix = action
        .path_or_ref
        .split_once(':')
        .and_then(|(_, rest)| rest.split_once(':').map(|(_, tail)| tail))
        .unwrap_or(&action.path_or_ref);
    if suffix.is_empty() || suffix == "<dangling>" {
        match action.category {
            Category::DockerImage => "unnamed image".to_string(),
            _ => action.item_id.clone(),
        }
    } else {
        clean_label(suffix)
    }
}

fn base_outcome(action: &PlanAction, reference: Option<String>) -> DockerCleanOutcome {
    DockerCleanOutcome {
        item_id: action.item_id.clone(),
        category: action.category,
        category_label: action.category_label.clone(),
        reference,
        display_label: plan_display_label(action),
        status: "skipped".to_string(),
        plain_reason: String::new(),
        reasons: Vec::new(),
        evidence: Vec::new(),
        plan_verdict: action.verdict,
        fresh_verdict: None,
        est_bytes: action.est_bytes,
        est_is_estimate: true,
        request: None,
        warnings: Vec::new(),
    }
}

fn finish_report(
    dry_run: bool,
    batch_id: Option<String>,
    endpoint: &DockerEndpoint,
    outcomes: Vec<DockerCleanOutcome>,
    mut notes: Vec<String>,
    measured_space_reclaimed_bytes: Option<u64>,
) -> DockerCleanReport {
    let mut totals = DockerCleanTotals {
        actions: outcomes.len() as u64,
        measured_space_reclaimed_bytes,
        ..DockerCleanTotals::default()
    };
    for outcome in &outcomes {
        match outcome.status.as_str() {
            "deleted" => {
                totals.deleted += 1;
                totals.est_bytes = totals.est_bytes.saturating_add(outcome.est_bytes);
            }
            "would-delete" => {
                totals.would_delete += 1;
                totals.est_bytes = totals.est_bytes.saturating_add(outcome.est_bytes);
            }
            "excluded" => totals.excluded += 1,
            "not-approved" => totals.not_approved += 1,
            "already-gone" => totals.already_gone += 1,
            "failed" => totals.failed += 1,
            _ => totals.skipped += 1,
        }
    }
    notes.push(VHDX_CAVEAT.to_string());
    notes.push(
        "Docker cleaning cannot be put back: there is no quarantine or undo for these items."
            .to_string(),
    );
    DockerCleanReport {
        dry_run,
        irreversible: true,
        batch_id,
        endpoint: endpoint.label(),
        outcomes,
        totals,
        notes,
    }
}

// ------------------------------------------------------------ validation

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DockerKind {
    BuildCache,
    Image,
    Container,
    Volume,
}

/// Validate an action's identity/shape before any daemon contact.
/// On success returns the kind and the exact Docker reference.
/// Refusals here are `excluded`: never offered, however approved.
fn validate_action(action: &PlanAction) -> Result<(DockerKind, String), (String, String)> {
    // (plain_reason, technical reason)
    let excluded = |plain: &str, reason: String| Err((plain.to_string(), reason));
    if action.action_kind != "docker_api" {
        return excluded(
            "This is not a Docker item, so Docker cleaning leaves it alone",
            format!(
                "action_kind {:?} is not docker_api; filesystem/worktree actions \
                 are never executed by the Docker executor",
                action.action_kind
            ),
        );
    }
    let (kind, prefix) = match action.category {
        Category::DockerBuildCache => (DockerKind::BuildCache, "docker:build-cache:"),
        Category::DockerImage => (DockerKind::Image, "docker:image:"),
        Category::DockerContainer => (DockerKind::Container, "docker:container:"),
        Category::DockerVolume => (DockerKind::Volume, "docker:volume:"),
        other => {
            return excluded(
                "This is not a Docker item, so Docker cleaning leaves it alone",
                format!("category {other:?} is not a Docker category"),
            )
        }
    };
    let Some(reference) = action.item_id.strip_prefix(prefix) else {
        return excluded(
            "Tidyard could not prove what this Docker item is, so it is left alone",
            format!(
                "item id {:?} does not start with {prefix:?} for its category",
                action.item_id
            ),
        );
    };
    if !action.path_or_ref.starts_with(prefix) {
        return excluded(
            "Tidyard could not prove what this Docker item is, so it is left alone",
            format!(
                "path_or_ref {:?} does not match the item id kind {prefix:?}",
                action.path_or_ref
            ),
        );
    }
    match kind {
        DockerKind::Image => {
            let hex = reference.strip_prefix("sha256:").unwrap_or("");
            if hex.len() != 64 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
                return excluded(
                    "Tidyard could not prove what this Docker image is, so it is left alone",
                    format!("image id {reference:?} is not sha256:<64 hex>"),
                );
            }
        }
        DockerKind::Container => {
            if reference.len() != 64 || !reference.chars().all(|c| c.is_ascii_hexdigit()) {
                return excluded(
                    "Tidyard could not prove what this Docker container is, so it is left alone",
                    format!("container id {reference:?} is not 64 hex"),
                );
            }
        }
        DockerKind::Volume => {
            // The named-volume rule, enforced by shape before any
            // daemon contact: only Docker's lowercase 64-hex
            // anonymous name shape can ever reach re-proof, where
            // the com.docker.volume.anonymous label must also be
            // present. There is no approval, flag or config that
            // widens this.
            if !is_anonymous_volume_name(reference) {
                return excluded(
                    "Saved app data with a name is never deleted by Tidyard",
                    format!(
                        "volume {reference:?} is not a lowercase 64-hex anonymous \
                         name shape; named volumes are never deleted, in any mode"
                    ),
                );
            }
            if action.path_or_ref != action.item_id {
                return excluded(
                    "Tidyard could not prove what this Docker volume is, so it is left alone",
                    "volume path_or_ref does not equal its item id".to_string(),
                );
            }
        }
        DockerKind::BuildCache => {
            let ok = !reference.is_empty()
                && reference.len() <= 128
                && reference
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'));
            if !ok {
                return excluded(
                    "Tidyard could not prove what this Docker build leftover is, so it is left alone",
                    format!("build-cache id {reference:?} has an unexpected shape"),
                );
            }
        }
    }
    if action.verdict != Verdict::Remove {
        return excluded(
            "This Docker item needs a human decision first, so Tidyard leaves it alone",
            format!(
                "plan verdict is {}; only Safe (REMOVE) Docker items are cleaned — \
                 Check-first items (tagged images, shared cache, named volumes) \
                 are never offered",
                action.verdict.label()
            ),
        );
    }
    Ok((kind, reference.to_string()))
}

/// Percent-encode a query value (RFC 3986 unreserved set passes).
fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// One approved build-cache record per prune call, scoped by the
/// Engine API `id` filter (equality on that record). Multiple id
/// values in one filter are not safe to rely on — the daemon
/// converts filters to BuildKit selectors, which are ANDed and
/// historically reject multiple values for one field — so each
/// record gets its own call. No `all`: Shared/internal records
/// stay, and a dangling record that appears after approval is
/// never in scope.
fn cache_prune_path(reference: &str) -> String {
    let filters = serde_json::json!({ "id": [reference] }).to_string();
    format!("/build/prune?filters={}", percent_encode(&filters))
}

fn request_for(kind: DockerKind, reference: &str) -> String {
    match kind {
        DockerKind::BuildCache => format!("POST {}", cache_prune_path(reference)),
        // noprune=1: never also delete untagged parent images the
        // user did not approve. No force, ever.
        DockerKind::Image => format!("DELETE /images/{reference}?noprune=1"),
        // No force, no v (volumes), no link: volumes untouched.
        DockerKind::Container => format!("DELETE /containers/{reference}"),
        DockerKind::Volume => format!("DELETE /volumes/{reference}"),
    }
}

// ------------------------------------------------------------------ run

struct Runner<'a> {
    endpoint: &'a DockerEndpoint,
    dry_run: bool,
    reclaim_enabled: bool,
    now_unix: i64,
    batch_id: Option<String>,
    audit: Option<&'a mut HistoryStore>,
    lock: Option<Arc<StoreLock>>,
    /// Measured SpaceReclaimed summed over successful per-record
    /// prune calls; `measured_complete` goes false when any prune
    /// call fails/is unreadable, and the report total is then
    /// unknown (`None`), never a partial sum.
    measured_known_bytes: u64,
    measured_complete: bool,
    prune_calls: u64,
    /// Set once the daemon proves unreachable/wedged: remaining
    /// daemon actions skip without further requests.
    daemon_down: Option<String>,
    /// Set when an audit write fails: no further mutation without
    /// an audit trail.
    audit_broken: bool,
    notes: Vec<String>,
}

impl Runner<'_> {
    fn reclaim_allowed(&self) -> bool {
        self.reclaim_enabled && !env_no_clean()
    }

    /// Audit one outcome (when executing through the executor).
    /// A failed write warns on the outcome and stops further
    /// mutation: irreversible actions do not proceed unlogged.
    fn audit_outcome(&mut self, outcome: &mut DockerCleanOutcome) {
        let Some(store) = self.audit.as_deref_mut() else {
            return;
        };
        if let Err(e) = audit_outcome_row(
            store,
            self.now_unix,
            self.batch_id.as_deref(),
            self.dry_run,
            self.endpoint,
            outcome,
        ) {
            outcome
                .warnings
                .push(format!("audit log write failed: {e}"));
            self.audit_broken = true;
        }
    }

    fn fresh_df(&mut self) -> Result<DockerReport, DockerError> {
        match system_df_report(self.endpoint) {
            Ok(report) => Ok(report),
            Err(e) => {
                if matches!(e, DockerError::Unreachable { .. } | DockerError::Io { .. }) {
                    self.daemon_down = Some(e.to_string());
                }
                Err(e)
            }
        }
    }
}

pub(crate) fn run_docker_actions(
    actions: &[PlanAction],
    approval: Option<&DockerApproval>,
    endpoint: &DockerEndpoint,
    ctx: RunContext<'_>,
) -> DockerCleanReport {
    let dry_run = approval.is_none();
    let mut runner = Runner {
        endpoint,
        dry_run,
        reclaim_enabled: ctx.reclaim_enabled,
        now_unix: ctx.now_unix,
        batch_id: ctx.batch_id.clone(),
        audit: ctx.audit,
        lock: ctx.lock,
        measured_known_bytes: 0,
        measured_complete: true,
        prune_calls: 0,
        daemon_down: None,
        audit_broken: false,
        notes: Vec::new(),
    };

    // Pass 1: validate / consent / kill-switch per action, in plan
    // order. Eligible build-cache actions are grouped for one
    // re-proof, then pruned one record per id-filtered call; other
    // eligible actions run individually in pass 2, in
    // the same order, each re-proved immediately before it acts.
    enum Slot {
        Done(Box<DockerCleanOutcome>),
        Single(usize), // index into `singles`
        Cache(usize),  // index into `cache_group`
    }
    let mut slots: Vec<Slot> = Vec::with_capacity(actions.len());
    let mut singles: Vec<(DockerKind, String, DockerCleanOutcome)> = Vec::new();
    let mut cache_group: Vec<(String, DockerCleanOutcome)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for action in actions {
        if !seen.insert(action.item_id.clone()) {
            let mut outcome = base_outcome(action, None);
            outcome.status = "skipped".to_string();
            outcome.plain_reason =
                "Already covered by the same item earlier in this list".to_string();
            outcome
                .reasons
                .push("duplicate action for the same item id".to_string());
            runner.audit_outcome(&mut outcome);
            slots.push(Slot::Done(Box::new(outcome)));
            continue;
        }
        let (kind, reference) = match validate_action(action) {
            Ok(pair) => pair,
            Err((plain, reason)) => {
                let mut outcome = base_outcome(action, None);
                outcome.status = "excluded".to_string();
                outcome.plain_reason = plain;
                outcome.reasons.push(reason);
                runner.audit_outcome(&mut outcome);
                slots.push(Slot::Done(Box::new(outcome)));
                continue;
            }
        };
        let mut outcome = base_outcome(action, Some(reference.clone()));
        outcome.request = Some(request_for(kind, &reference));
        if let Some(approval) = approval {
            if !approval.contains(&action.item_id) {
                outcome.status = "not-approved".to_string();
                outcome.plain_reason =
                    "Not approved for deletion that cannot be put back — left alone".to_string();
                outcome
                    .reasons
                    .push("item id is not in the irreversible Docker approval set".to_string());
                runner.audit_outcome(&mut outcome);
                slots.push(Slot::Done(Box::new(outcome)));
                continue;
            }
        }
        if !runner.reclaim_allowed() {
            outcome.status = "skipped".to_string();
            outcome.plain_reason =
                "Cleaning is turned off (kill switch), so nothing was deleted".to_string();
            outcome.reasons.push(
                "kill switch: reclaim_enabled = false or TIDYARD_NO_CLEAN is set".to_string(),
            );
            runner.audit_outcome(&mut outcome);
            slots.push(Slot::Done(Box::new(outcome)));
            continue;
        }
        if kind == DockerKind::BuildCache {
            slots.push(Slot::Cache(cache_group.len()));
            cache_group.push((reference, outcome));
        } else {
            slots.push(Slot::Single(singles.len()));
            singles.push((kind, reference, outcome));
        }
    }

    // Pass 2: execute in plan order. The cache group runs at the
    // position of its first member (plan order puts cache first).
    let mut single_outcomes: Vec<Option<DockerCleanOutcome>> =
        singles.iter().map(|_| None).collect();
    let mut cache_outcomes: Vec<Option<DockerCleanOutcome>> =
        cache_group.iter().map(|_| None).collect();
    let mut cache_done = false;
    for slot in &slots {
        match slot {
            Slot::Done(_) => {}
            Slot::Single(idx) => {
                let (kind, reference, mut outcome) = singles[*idx].clone();
                run_single(&mut runner, kind, &reference, &mut outcome);
                runner.audit_outcome(&mut outcome);
                single_outcomes[*idx] = Some(outcome);
            }
            Slot::Cache(_) => {
                if !cache_done {
                    cache_done = true;
                    let group: Vec<(String, DockerCleanOutcome)> = cache_group.clone();
                    let outcomes = run_cache_group(&mut runner, group);
                    for (idx, mut outcome) in outcomes.into_iter().enumerate() {
                        runner.audit_outcome(&mut outcome);
                        cache_outcomes[idx] = Some(outcome);
                    }
                }
            }
        }
    }

    let outcomes: Vec<DockerCleanOutcome> = slots
        .into_iter()
        .map(|slot| match slot {
            Slot::Done(outcome) => *outcome,
            Slot::Single(idx) => single_outcomes[idx].take().expect("single outcome filled"),
            Slot::Cache(idx) => cache_outcomes[idx].take().expect("cache outcome filled"),
        })
        .collect();
    if let Some(down) = &runner.daemon_down {
        runner.notes.push(format!(
            "Docker became unreachable, so the rest of the Docker list was skipped: {down}"
        ));
    }
    let measured = if runner.prune_calls > 0 && runner.measured_complete {
        Some(runner.measured_known_bytes)
    } else {
        None
    };
    finish_report(
        dry_run,
        ctx.batch_id,
        endpoint,
        outcomes,
        runner.notes,
        measured,
    )
}

/// Guards shared by every mutating step, checked at action time
/// (not just batch start) and again immediately before each
/// mutating call: store lock still ours, kill switch, audit
/// trail, daemon state. Returns the skip outcome fields when
/// blocked.
fn blocked(runner: &Runner<'_>) -> Option<(&'static str, String, String)> {
    if let Some(lock) = &runner.lock {
        if let Err(e) = lock.validate() {
            return Some((
                "skipped",
                "Tidyard lost its safety lock, so it stopped deleting".to_string(),
                format!("store lock revalidation failed before this action: {e}"),
            ));
        }
    }
    if !runner.reclaim_allowed() {
        return Some((
            "skipped",
            "Cleaning is turned off (kill switch), so nothing was deleted".to_string(),
            "kill switch turned on before this action ran".to_string(),
        ));
    }
    if runner.audit_broken && !runner.dry_run {
        return Some((
            "skipped",
            "Tidyard could not write its history log, so it stopped deleting".to_string(),
            "audit log write failed earlier in the batch; refusing further \
             irreversible actions without an audit trail"
                .to_string(),
        ));
    }
    if let Some(down) = &runner.daemon_down {
        return Some((
            "skipped",
            "Docker is not reachable, so this was left alone".to_string(),
            format!("daemon unreachable: {down}"),
        ));
    }
    None
}

fn apply_block(outcome: &mut DockerCleanOutcome, block: (&str, String, String)) {
    outcome.status = block.0.to_string();
    outcome.plain_reason = block.1;
    outcome.reasons.push(block.2);
}

/// Re-proof + delete for one image/container/volume.
fn run_single(
    runner: &mut Runner<'_>,
    kind: DockerKind,
    reference: &str,
    outcome: &mut DockerCleanOutcome,
) {
    if let Some(block) = blocked(runner) {
        apply_block(outcome, block);
        return;
    }
    let report = match runner.fresh_df() {
        Ok(report) => report,
        Err(e) => {
            outcome.status = "skipped".to_string();
            outcome.plain_reason = if runner.daemon_down.is_some() {
                "Docker is not reachable, so this was left alone".to_string()
            } else {
                "Docker could not be checked just now, so this was left alone".to_string()
            };
            outcome
                .reasons
                .push(format!("re-proof GET /system/df failed: {e}"));
            return;
        }
    };

    // Fresh verdict + evidence from the daemon's current state,
    // labelled by the same rules as the v0.1 scan.
    let (fresh_verdict, fresh_reason, est_bytes, evidence, plain_skip, display_label) = match kind {
        DockerKind::Image => match report.top_images.iter().find(|i| i.id == reference) {
            None => return already_gone(outcome, "image"),
            Some(img) => {
                let plain = if matches!(img.containers, Some(n) if n > 0) {
                    "An app container is using this image right now — left alone"
                } else if !img.repo_digests.is_empty()
                    && img
                        .tags
                        .iter()
                        .all(|t| t.is_empty() || t == "<none>:<none>" || t == "<none>")
                {
                    "This image is still named by its digest — Tidyard only deletes unnamed leftovers"
                } else if !img.dangling {
                    "This image has a name — Tidyard only deletes unnamed leftovers"
                } else if img.containers.is_none() {
                    "Docker did not say whether an app container uses this image — left alone"
                } else {
                    "Tidyard could not prove this image is safe to delete — left alone"
                };
                (
                    img.verdict,
                    img.reason.clone(),
                    img.unique_bytes,
                    vec![Evidence::pass(
                        "docker-reproof",
                        format!(
                            "dangling={} containers={:?} tags={:?} repo_digests={:?} \
                             unique_bytes={} shared_bytes={}",
                            img.dangling,
                            img.containers,
                            img.tags,
                            img.repo_digests,
                            img.unique_bytes,
                            img.shared_bytes
                        ),
                    )],
                    plain,
                    img.display_label(),
                )
            }
        },
        DockerKind::Container => match report.top_containers.iter().find(|c| c.id == reference) {
            None => return already_gone(outcome, "container"),
            Some(c) => {
                let plain = if c.verdict == Verdict::KeepActive {
                    "This container is running or busy — left alone"
                } else {
                    "Tidyard could not prove this container is safe to delete — left alone"
                };
                (
                    c.verdict,
                    c.reason.clone(),
                    c.size_rw_bytes,
                    vec![Evidence::pass(
                        "docker-reproof",
                        format!(
                            "names={:?} image={} state={} size_rw_bytes={}",
                            c.names, c.image, c.state, c.size_rw_bytes
                        ),
                    )],
                    plain,
                    c.display_label(),
                )
            }
        },
        DockerKind::Volume => match report.top_volumes.iter().find(|v| v.name == reference) {
            None => return already_gone(outcome, "volume"),
            Some(v) => {
                let plain = if matches!(v.ref_count, Some(n) if n > 0) {
                    "An app container is using this saved data — left alone"
                } else if !v.anonymous {
                    "Docker does not mark this saved data as unnamed (older Docker                      volumes may have no mark), so Tidyard leaves it alone"
                } else if v.ref_count.is_none() {
                    "Docker did not say whether an app container uses this saved data — left alone"
                } else {
                    "Tidyard could not prove this saved data is safe to delete — left alone"
                };
                (
                    v.verdict,
                    v.reason.clone(),
                    v.size_bytes.unwrap_or(0),
                    vec![Evidence::pass(
                        "docker-reproof",
                        format!(
                            "anonymous={} anonymous_label={} labels={:?} ref_count={:?} \
                             size_bytes={:?}",
                            v.anonymous,
                            v.anonymous_label,
                            v.labels.keys().collect::<Vec<_>>(),
                            v.ref_count,
                            v.size_bytes
                        ),
                    )],
                    plain,
                    v.display_label(),
                )
            }
        },
        DockerKind::BuildCache => unreachable!("cache runs as a group"),
    };
    outcome.fresh_verdict = Some(fresh_verdict);
    outcome.est_bytes = est_bytes;
    outcome.evidence = evidence;
    outcome.display_label = display_label;
    if fresh_verdict != Verdict::Remove {
        outcome.status = "skipped".to_string();
        outcome.plain_reason = plain_skip.to_string();
        outcome.reasons.push(format!(
            "re-proof verdict is {}: {fresh_reason}",
            fresh_verdict.label()
        ));
        return;
    }
    outcome.reasons.push(format!("re-proof: {fresh_reason}"));

    if runner.dry_run {
        outcome.status = "would-delete".to_string();
        outcome.plain_reason = format!(
            "Would delete for good (cannot be put back): {}",
            plain_category_name(outcome.category)
        );
        return;
    }
    // Lock / kill switch / audit / daemon rechecked at the last moment.
    if let Some(block) = blocked(runner) {
        apply_block(outcome, block);
        return;
    }
    let path = outcome
        .request
        .as_deref()
        .expect("request built in pass 1")
        .strip_prefix("DELETE ")
        .expect("single actions are DELETEs")
        .to_string();
    match http_request(runner.endpoint, "DELETE", &path) {
        Ok((status, body)) => match status {
            200 | 204 => {
                if kind == DockerKind::Image && !image_delete_confirmed(&body, reference) {
                    outcome.status = "failed".to_string();
                    outcome.plain_reason =
                        "Docker answered but did not confirm this image was deleted".to_string();
                    outcome.reasons.push(format!(
                        "DELETE returned {status} without a Deleted entry for {reference}: {}",
                        body.chars().take(300).collect::<String>()
                    ));
                } else {
                    outcome.status = "deleted".to_string();
                    outcome.plain_reason = format!(
                        "Deleted for good (cannot be put back): {}",
                        plain_category_name(outcome.category)
                    );
                    outcome
                        .reasons
                        .push(format!("daemon confirmed deletion (HTTP {status})"));
                }
            }
            404 => already_gone(outcome, "object"),
            409 => {
                outcome.status = "skipped".to_string();
                outcome.plain_reason =
                    "Docker says this is in use right now — left alone".to_string();
                outcome.reasons.push(format!(
                    "daemon refused with 409 conflict: {}",
                    error_message(&body)
                ));
            }
            _ => {
                outcome.status = "failed".to_string();
                outcome.plain_reason =
                    "Docker could not delete this — it was left as it was".to_string();
                outcome.reasons.push(format!(
                    "DELETE answered HTTP {status}: {}",
                    error_message(&body)
                ));
            }
        },
        Err(e) => {
            if matches!(e, DockerError::Unreachable { .. }) {
                runner.daemon_down = Some(e.to_string());
                outcome.status = "skipped".to_string();
                outcome.plain_reason =
                    "Docker is not reachable, so this was left alone".to_string();
            } else {
                if matches!(e, DockerError::Io { .. }) {
                    runner.daemon_down = Some(e.to_string());
                }
                outcome.status = "failed".to_string();
                outcome.plain_reason =
                    "Tidyard lost contact with Docker while deleting this".to_string();
                outcome.warnings.push(
                    "Docker may or may not have deleted it; run `tidyard docker` to check"
                        .to_string(),
                );
            }
            outcome.reasons.push(format!("DELETE failed: {e}"));
        }
    }
}

fn already_gone(outcome: &mut DockerCleanOutcome, what: &str) {
    outcome.status = "already-gone".to_string();
    outcome.plain_reason = "Already gone — nothing to delete".to_string();
    outcome
        .reasons
        .push(format!("{what} no longer exists on the daemon"));
}

/// Image delete answers `[{"Deleted":"sha256:…"},…]`; require the
/// exact id so a 200 that only untagged something is not claimed.
fn image_delete_confirmed(body: &str, reference: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v.as_array().cloned())
        .map(|entries| {
            entries.iter().any(|entry| {
                entry
                    .get("Deleted")
                    .and_then(|d| d.as_str())
                    .map(|d| d == reference)
                    .unwrap_or(false)
            })
        })
        .unwrap_or(false)
}

/// Plain reason for a cache record that would be / was deleted.
/// Cache-mount records get an explicit clause: they are saved
/// build cache folders, not anonymous layers.
fn cache_plain(record: &crate::docker::BuildCacheItem, deleted: bool) -> String {
    let verb = if deleted {
        "Deleted for good (cannot be put back)"
    } else {
        "Would delete for good (cannot be put back)"
    };
    if record.is_cache_mount() {
        format!(
            "{verb}: old build leftovers (Docker), including a saved build \
             cache folder — the next build may need to download or rebuild \
             what it held"
        )
    } else {
        format!("{verb}: old build leftovers (Docker)")
    }
}

/// Order candidates children-before-parents (using fresh `Parents`)
/// so a parent is not kept merely because an approved child still
/// referenced it when its own prune call ran.
fn cache_candidate_order(
    candidates: &[usize],
    group: &[(String, DockerCleanOutcome)],
    fresh: &HashMap<&str, &crate::docker::BuildCacheItem>,
) -> Vec<usize> {
    let mut remaining: Vec<usize> = candidates.to_vec();
    let mut ordered = Vec::with_capacity(candidates.len());
    while !remaining.is_empty() {
        // A candidate that is a parent of another remaining
        // candidate goes later; everything else can go now.
        let next = remaining
            .iter()
            .position(|idx| {
                let id = group[*idx].0.as_str();
                !remaining.iter().any(|other| {
                    other != idx
                        && fresh
                            .get(group[*other].0.as_str())
                            .map(|r| r.parents.iter().any(|p| p == id))
                            .unwrap_or(false)
                })
            })
            .unwrap_or(0); // cycle (should not happen): plan order
        ordered.push(remaining.remove(next));
    }
    ordered
}

/// Re-proof the approved cache group against one fresh df, then
/// prune **one record per call**, scoped by the Engine API `id`
/// filter to exactly that approved record (no `all`). A dangling
/// record that appeared after approval, or an approved subset
/// (`--only`), therefore cannot widen the deletion scope. If the
/// daemon nevertheless reports extra deletions, they are noted
/// by id and counted only in the measured group total.
fn run_cache_group(
    runner: &mut Runner<'_>,
    group: Vec<(String, DockerCleanOutcome)>,
) -> Vec<DockerCleanOutcome> {
    let mut outcomes: Vec<DockerCleanOutcome> =
        group.iter().map(|(_, outcome)| outcome.clone()).collect();
    if let Some(block) = blocked(runner) {
        for outcome in &mut outcomes {
            apply_block(outcome, block.clone());
        }
        return outcomes;
    }
    let report = match runner.fresh_df() {
        Ok(report) => report,
        Err(e) => {
            for outcome in &mut outcomes {
                outcome.status = "skipped".to_string();
                outcome.plain_reason = if runner.daemon_down.is_some() {
                    "Docker is not reachable, so build leftovers were left alone".to_string()
                } else {
                    "Docker could not be checked just now, so build leftovers were left alone"
                        .to_string()
                };
                outcome
                    .reasons
                    .push(format!("re-proof GET /system/df failed: {e}"));
            }
            return outcomes;
        }
    };

    let fresh: HashMap<&str, &crate::docker::BuildCacheItem> = report
        .top_build_cache
        .iter()
        .map(|c| (c.id.as_str(), c))
        .collect();

    let mut candidates: Vec<usize> = Vec::new();
    for (idx, (id, _)) in group.iter().enumerate() {
        let outcome = &mut outcomes[idx];
        match fresh.get(id.as_str()) {
            None => already_gone(outcome, "build-cache record"),
            Some(record) => {
                outcome.fresh_verdict = Some(record.verdict);
                outcome.est_bytes = record.size_bytes;
                outcome.display_label = record.display_label();
                outcome.evidence = vec![Evidence::pass(
                    "docker-reproof",
                    format!(
                        "in_use={:?} shared={:?} type={} description={:?} \
                         parents={:?} size_bytes={}",
                        record.in_use,
                        record.shared,
                        record.cache_type,
                        record.description,
                        record.parents,
                        record.size_bytes
                    ),
                )];
                match (record.in_use, record.shared) {
                    (Some(true), _) => {
                        outcome.status = "skipped".to_string();
                        outcome.plain_reason =
                            "A build is using these leftovers right now — left alone".to_string();
                        outcome.reasons.push(format!("re-proof: {}", record.reason));
                    }
                    (_, Some(true)) => {
                        outcome.status = "skipped".to_string();
                        outcome.plain_reason =
                            "These build leftovers are shared with images you still have, so \
                             deleting them would free nothing — left alone"
                                .to_string();
                        outcome.reasons.push(format!("re-proof: {}", record.reason));
                    }
                    (Some(false), Some(false)) => {
                        outcome.reasons.push(format!("re-proof: {}", record.reason));
                        candidates.push(idx);
                    }
                    _ => {
                        outcome.status = "skipped".to_string();
                        outcome.plain_reason =
                            "Docker did not say whether these build leftovers are in use \
                             or shared — left alone"
                                .to_string();
                        outcome.reasons.push(format!("re-proof: {}", record.reason));
                    }
                }
            }
        }
    }
    if candidates.is_empty() {
        return outcomes;
    }
    if runner.dry_run {
        for idx in candidates {
            let record = fresh[group[idx].0.as_str()];
            outcomes[idx].status = "would-delete".to_string();
            outcomes[idx].plain_reason = cache_plain(record, false);
        }
        return outcomes;
    }

    let candidate_ids: HashSet<String> =
        candidates.iter().map(|idx| group[*idx].0.clone()).collect();
    let ordered = cache_candidate_order(&candidates, &group, &fresh);
    let mut processed: HashSet<usize> = HashSet::new();
    let mut deleted_ids: Vec<String> = Vec::new();
    let mut extra_ids: Vec<String> = Vec::new();
    let mut requests: Vec<String> = Vec::new();
    let mut group_failed = false;

    for idx in ordered {
        let id = group[idx].0.clone();
        let record = fresh[id.as_str()];
        if deleted_ids.contains(&id) {
            // An earlier record's prune already deleted this
            // approved record; the daemon listed it then.
            let outcome = &mut outcomes[idx];
            outcome.status = "deleted".to_string();
            outcome.plain_reason = cache_plain(record, true);
            outcome.reasons.push(
                "daemon listed this record in CachesDeleted during an earlier \
                 approved record's prune"
                    .to_string(),
            );
            processed.insert(idx);
            continue;
        }
        // Lock / kill switch / audit / daemon rechecked before
        // every single prune call.
        if let Some(block) = blocked(runner) {
            apply_block(&mut outcomes[idx], block);
            processed.insert(idx);
            continue;
        }
        let path = cache_prune_path(&id);
        requests.push(format!("POST {path}"));
        runner.prune_calls += 1;
        match http_request(runner.endpoint, "POST", &path) {
            Ok((200, body)) => {
                let parsed = serde_json::from_str::<serde_json::Value>(&body).ok();
                let deleted: Option<Vec<String>> = parsed.as_ref().and_then(|v| {
                    v.get("CachesDeleted")?.as_array().map(|entries| {
                        entries
                            .iter()
                            .filter_map(|e| e.as_str().map(str::to_string))
                            .collect()
                    })
                });
                let measured: Option<u64> = parsed
                    .as_ref()
                    .and_then(|v| v.get("SpaceReclaimed")?.as_u64());
                match deleted {
                    Some(deleted_list) => {
                        match measured {
                            Some(bytes) => {
                                runner.measured_known_bytes =
                                    runner.measured_known_bytes.saturating_add(bytes);
                            }
                            None => {
                                runner.measured_complete = false;
                                outcomes[idx].warnings.push(
                                    "Docker did not report measured space reclaimed".to_string(),
                                );
                            }
                        }
                        for deleted_id in &deleted_list {
                            if !deleted_ids.contains(deleted_id) {
                                deleted_ids.push(deleted_id.clone());
                            }
                            if !candidate_ids.contains(deleted_id)
                                && !extra_ids.contains(deleted_id)
                            {
                                extra_ids.push(deleted_id.clone());
                            }
                        }
                        // Approved-but-skipped records the daemon
                        // deleted anyway: report the truth.
                        for (other_idx, (other_id, _)) in group.iter().enumerate() {
                            if other_idx == idx
                                || !deleted_list.contains(other_id)
                                || (candidate_ids.contains(other_id)
                                    && !processed.contains(&other_idx))
                            {
                                continue;
                            }
                            let other = &mut outcomes[other_idx];
                            if other.status == "skipped" || other.status == "already-gone" {
                                other.status = "deleted".to_string();
                                other.plain_reason =
                                    "Deleted for good (cannot be put back): old build \
                                     leftovers (Docker)"
                                        .to_string();
                                other.warnings.push(
                                    "Docker deleted this record during another approved \
                                     record's prune, although re-proof had skipped it"
                                        .to_string(),
                                );
                                other
                                    .reasons
                                    .push("daemon listed this record in CachesDeleted".to_string());
                            }
                        }
                        let outcome = &mut outcomes[idx];
                        if deleted_list.contains(&id) {
                            outcome.status = "deleted".to_string();
                            outcome.plain_reason = cache_plain(record, true);
                            outcome
                                .reasons
                                .push("daemon listed this record in CachesDeleted".to_string());
                        } else {
                            outcome.status = "skipped".to_string();
                            outcome.plain_reason =
                                "Docker kept these build leftovers (it still needs them) — \
                                 left alone"
                                    .to_string();
                            outcome.reasons.push(
                                "record was unused+unshared at re-proof but absent from \
                                 CachesDeleted (internal/frontend or still-referenced \
                                 records are kept by the default prune)"
                                    .to_string(),
                            );
                        }
                    }
                    None => {
                        group_failed = true;
                        runner.measured_complete = false;
                        let outcome = &mut outcomes[idx];
                        outcome.status = "failed".to_string();
                        outcome.plain_reason =
                            "Docker answered the build-leftover clean in a way Tidyard \
                             could not read"
                                .to_string();
                        outcome.reasons.push(format!(
                            "POST {path} returned 200 without a CachesDeleted list: {}",
                            body.chars().take(300).collect::<String>()
                        ));
                        outcome.warnings.push(
                            "this build leftover may have been deleted; run \
                             `tidyard docker` to check"
                                .to_string(),
                        );
                    }
                }
            }
            Ok((status, body)) => {
                group_failed = true;
                runner.measured_complete = false;
                let outcome = &mut outcomes[idx];
                outcome.status = "failed".to_string();
                outcome.plain_reason =
                    "Docker could not clean these build leftovers — they were left as they were"
                        .to_string();
                outcome.reasons.push(format!(
                    "POST {path} answered HTTP {status}: {}",
                    error_message(&body)
                ));
            }
            Err(e) => {
                let unreachable = matches!(e, DockerError::Unreachable { .. });
                if unreachable || matches!(e, DockerError::Io { .. }) {
                    runner.daemon_down = Some(e.to_string());
                }
                if !unreachable {
                    // The call may have reached the daemon; the
                    // measured total is unknown.
                    group_failed = true;
                    runner.measured_complete = false;
                }
                let outcome = &mut outcomes[idx];
                if unreachable {
                    outcome.status = "skipped".to_string();
                    outcome.plain_reason =
                        "Docker is not reachable, so build leftovers were left alone".to_string();
                } else {
                    outcome.status = "failed".to_string();
                    outcome.plain_reason =
                        "Tidyard lost contact with Docker while cleaning build leftovers"
                            .to_string();
                    outcome.warnings.push(
                        "this build leftover may have been deleted; run `tidyard docker` \
                         to check"
                            .to_string(),
                    );
                }
                outcome.reasons.push(format!("POST {path} failed: {e}"));
            }
        }
        processed.insert(idx);
    }

    if !extra_ids.is_empty() {
        runner.notes.push(format!(
            "Docker also deleted {} build-cache record(s) outside the approved \
             set ({}); they are counted in the measured space only, not as \
             approved deletions",
            extra_ids.len(),
            extra_ids.join(", ")
        ));
    }
    if runner.prune_calls > 0 {
        audit_prune_group(
            runner,
            &requests,
            &candidate_ids,
            &deleted_ids,
            &extra_ids,
            group_failed,
        );
    }
    outcomes
}

/// Group audit row carrying the measured `SpaceReclaimed` total —
/// the only row that does, so per-record rows never double-count
/// or repeat it.
fn audit_prune_group(
    runner: &mut Runner<'_>,
    requests: &[String],
    candidate_ids: &HashSet<String>,
    deleted_ids: &[String],
    extra_ids: &[String],
    group_failed: bool,
) {
    let measured = if runner.measured_complete {
        Some(runner.measured_known_bytes)
    } else {
        None
    };
    let Some(store) = runner.audit.as_deref_mut() else {
        return;
    };
    let mut candidates: Vec<&String> = candidate_ids.iter().collect();
    candidates.sort();
    let detail = serde_json::json!({
        "status": "prune-group",
        "batch_id": runner.batch_id,
        "dry_run": false,
        "irreversible": true,
        "endpoint": runner.endpoint.label(),
        "requests": requests,
        "candidate_ids": candidates,
        "caches_deleted": deleted_ids,
        "extra_deleted_ids": extra_ids,
        "measured_space_reclaimed_bytes": measured,
        "measured_known_bytes": runner.measured_known_bytes,
        "measured_complete": runner.measured_complete,
    });
    if let Err(e) = store.record_audit(
        runner.now_unix,
        "docker-clean",
        "docker:build-cache:prune",
        Some(Verdict::Remove.label()),
        measured.map(|m| m.min(i64::MAX as u64) as i64),
        if group_failed { "failed" } else { "ok" },
        Some(&detail.to_string()),
    ) {
        runner.notes.push(format!(
            "build-cache prune ran but its measured-space audit row failed: {e}"
        ));
        runner.audit_broken = true;
    }
}
