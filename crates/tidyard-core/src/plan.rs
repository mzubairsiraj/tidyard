//! Dry-run reclaim planner (Phase 3).
//!
//! Turns classified [`Item`]s into an ordered list of actions that
//! *would* run — exact command / Engine API call, estimated bytes,
//! verdict and reasons per action. **Nothing here executes:** the
//! command strings document intent; the executor re-checks fresh
//! proof immediately before any real action (v0.2 Phases 2–4).
//!
//! Ordering: safest first, largest first within a safety group —
//! age-policy caches, regenerable build dirs, Docker build cache,
//! dangling/unused Docker objects, and worktrees last (most
//! consequential). A REMOVE worktree action covers its constituent
//! directories, so covered items are excluded from actions (counted in
//! `covered_items`) to keep estimated bytes honest — never double-counted.

use crate::category::Category;
use crate::item::{Item, Verdict};
use serde::Serialize;
use std::path::Path;

#[derive(Debug, Clone, Serialize)]
pub struct PlanAction {
    /// 1-based execution order (safest/largest first).
    pub order: usize,
    pub item_id: String,
    pub category: Category,
    pub category_label: String,
    pub path_or_ref: String,
    pub project: Option<String>,
    pub agent: Option<String>,
    pub verdict: Verdict,
    pub reasons: Vec<String>,
    /// Estimated bytes freed. Always an estimate.
    pub est_bytes: u64,
    pub est_is_estimate: bool,
    /// quarantine_move | git_worktree_remove | docker_api
    pub action_kind: String,
    /// Exact command / API call that WOULD run in v0.2. Display only.
    pub command: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlanCategoryTotal {
    pub category: Category,
    pub label: String,
    pub actions: u64,
    pub est_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlanVerdictTotal {
    pub verdict: Verdict,
    /// All items with this verdict (containers included).
    pub items: u64,
    /// Allocated bytes, leaf items only (no double-counting).
    pub allocated_bytes: u64,
    /// Estimated reclaimable bytes (plan actions; REMOVE only).
    pub est_bytes: u64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct PlanTotals {
    pub actions: u64,
    /// Sum of action estimates. Estimate, not a promise.
    pub est_bytes: u64,
    /// REMOVE items excluded because an ancestor action covers them.
    pub covered_items: u64,
    pub covered_est_bytes: u64,
    pub by_category: Vec<PlanCategoryTotal>,
    pub by_verdict: Vec<PlanVerdictTotal>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Plan {
    /// Always true: a plan is a dry run and deletes nothing.
    pub dry_run: bool,
    pub generated_at_unix: i64,
    pub actions: Vec<PlanAction>,
    pub totals: PlanTotals,
    pub caveats: Vec<String>,
}

/// Safety group rank: lower runs earlier (safer / more regenerable).
fn safety_rank(category: Category) -> u8 {
    match category {
        Category::PackageCache | Category::LocalCiCache => 0,
        Category::NodeModules
        | Category::RustTarget
        | Category::PythonVenv
        | Category::PythonCache
        | Category::NextBuild
        | Category::BuildOutput => 1,
        Category::DockerBuildCache => 2,
        Category::DockerImage | Category::DockerContainer | Category::DockerVolume => 3,
        Category::Worktree => 4,
        _ => 5,
    }
}

fn quote(path: &str) -> String {
    format!("\"{}\"", path.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The exact future action for a REMOVE item, as display text only.
fn action_for(item: &Item) -> (String, String) {
    match item.category {
        Category::Worktree => (
            "git_worktree_remove".into(),
            format!(
                "git worktree remove {}  (never forced; branch kept; re-check clean+merged+pushed+no ignored files of value first; build folders inside are deleted for good)",
                quote(&item.path_or_ref)
            ),
        ),
        Category::DockerImage => {
            let id = item.id.strip_prefix("docker:image:").unwrap_or(&item.id);
            (
                "docker_api".into(),
                format!("DELETE /images/{id}?noprune=1  (Engine API; no force; re-check dangling + containers=0 first)"),
            )
        }
        Category::DockerContainer => {
            let id = item.id.strip_prefix("docker:container:").unwrap_or(&item.id);
            (
                "docker_api".into(),
                format!("DELETE /containers/{id}  (Engine API; no force, no volumes flag; stopped containers only)"),
            )
        }
        Category::DockerVolume => {
            let name = item
                .path_or_ref
                .strip_prefix("docker:volume:")
                .unwrap_or(&item.path_or_ref);
            (
                "docker_api".into(),
                format!(
                    "DELETE /volumes/{name}  (Engine API; no force; only volumes Docker labels anonymous with a lowercase 64-hex name and no references — named/unlabelled volumes are never planned)"
                ),
            )
        }
        Category::DockerBuildCache => {
            let id = item
                .id
                .strip_prefix("docker:build-cache:")
                .unwrap_or(&item.id);
            (
                "docker_api".into(),
                format!(
                    "POST /build/prune?filters={{\"id\":[\"{id}\"]}}  (Engine API; no all — this one unused+unshared cache record only, re-check in_use/shared first)"
                ),
            )
        }
        _ => (
            "quarantine_move".into(),
            format!(
                "tidyard quarantine move {}  (v0.2: move to quarantine with manifest + restore window, never rm -rf)",
                quote(&item.path_or_ref)
            ),
        ),
    }
}

/// Build the dry-run plan from classified items.
/// Only REMOVE items become actions; NEEDS-DECISION / KEEP-ACTIVE items
/// appear in verdict totals so the user sees what was *not* planned.
pub fn build_plan(items: &[Item], generated_at_unix: i64) -> Plan {
    // Ancestor coverage: a REMOVE filesystem/worktree action covers any
    // REMOVE item strictly inside its path.
    let remove_fs: Vec<&Item> = items
        .iter()
        .filter(|i| i.verdict == Verdict::Remove && i.fs_path().is_some())
        .collect();
    let covered = |item: &Item| -> bool {
        let Some(path) = item.fs_path() else {
            return false;
        };
        remove_fs.iter().any(|other| {
            other.id != item.id
                && path.starts_with(Path::new(&other.path_or_ref))
                && path != Path::new(&other.path_or_ref)
        })
    };

    let mut chosen: Vec<&Item> = Vec::new();
    let mut covered_items = 0u64;
    let mut covered_est_bytes = 0u64;
    for item in items.iter().filter(|i| i.verdict == Verdict::Remove) {
        if covered(item) {
            covered_items += 1;
            covered_est_bytes += item.reclaimable_bytes.unwrap_or(item.allocated_bytes);
        } else {
            chosen.push(item);
        }
    }
    chosen.sort_by(|a, b| {
        safety_rank(a.category)
            .cmp(&safety_rank(b.category))
            .then_with(|| {
                b.reclaimable_bytes
                    .unwrap_or(b.allocated_bytes)
                    .cmp(&a.reclaimable_bytes.unwrap_or(a.allocated_bytes))
            })
            .then_with(|| a.path_or_ref.cmp(&b.path_or_ref))
    });

    let actions: Vec<PlanAction> = chosen
        .iter()
        .enumerate()
        .map(|(idx, item)| {
            let (action_kind, command) = action_for(item);
            PlanAction {
                order: idx + 1,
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
                action_kind,
                command,
            }
        })
        .collect();

    let mut by_category: Vec<PlanCategoryTotal> = Vec::new();
    for action in &actions {
        match by_category
            .iter_mut()
            .find(|t| t.category == action.category)
        {
            Some(t) => {
                t.actions += 1;
                t.est_bytes += action.est_bytes;
            }
            None => by_category.push(PlanCategoryTotal {
                category: action.category,
                label: action.category_label.clone(),
                actions: 1,
                est_bytes: action.est_bytes,
            }),
        }
    }
    by_category.sort_by_key(|t| std::cmp::Reverse(t.est_bytes));

    let est_total: u64 = actions.iter().map(|a| a.est_bytes).sum();
    let by_verdict = [Verdict::Remove, Verdict::NeedsDecision, Verdict::KeepActive]
        .iter()
        .map(|verdict| PlanVerdictTotal {
            verdict: *verdict,
            items: items.iter().filter(|i| i.verdict == *verdict).count() as u64,
            allocated_bytes: items
                .iter()
                .filter(|i| i.verdict == *verdict && i.counts_toward_totals)
                .map(|i| i.allocated_bytes)
                .sum(),
            est_bytes: if *verdict == Verdict::Remove {
                est_total
            } else {
                0
            },
        })
        .collect();

    Plan {
        dry_run: true,
        generated_at_unix,
        totals: PlanTotals {
            actions: actions.len() as u64,
            est_bytes: est_total,
            covered_items,
            covered_est_bytes,
            by_category,
            by_verdict,
        },
        actions,
        caveats: vec![
            "dry-run only: nothing was deleted; v0.2 execution re-checks every proof immediately before acting".into(),
            "estimated bytes are estimates: hardlinks, shared Docker layers and VM virtual-disk high-water marks mean actual freed space can differ".into(),
            "named Docker volumes, agent state and NEEDS-DECISION items are never planned".into(),
            "filesystem actions are quarantine moves with a restore window, never rm -rf".into(),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remove_item(category: Category, path: &str, bytes: u64) -> Item {
        let mut item = Item::new(format!("fs:{path}"), category, path.into());
        item.allocated_bytes = bytes;
        item.reclaimable_bytes = Some(bytes);
        item.verdict = Verdict::Remove;
        item.reasons.push("proven".into());
        item
    }

    #[test]
    fn ordering_coverage_and_totals() {
        let mut wt = remove_item(Category::Worktree, "/y/proj-wt", 10_000);
        wt.id = "worktree:/y/proj-wt".into();
        wt.counts_toward_totals = false;
        let nm_inside = remove_item(Category::NodeModules, "/y/proj-wt/node_modules", 8_000);
        let cache = remove_item(Category::PackageCache, "/home/dev/.cache/uv", 5_000);
        let target = remove_item(Category::RustTarget, "/y/other/target", 7_000);
        let mut needs = Item::new(
            "fs:/home/dev/.claude".into(),
            Category::AgentState,
            "/home/dev/.claude".into(),
        );
        needs.allocated_bytes = 3_000;
        needs.verdict = Verdict::NeedsDecision;

        let plan = build_plan(&[wt, nm_inside, cache, target, needs], 1_800_000_000);
        assert!(plan.dry_run);
        // node_modules covered by worktree action: 3 actions, no double count.
        assert_eq!(plan.totals.actions, 3);
        assert_eq!(plan.totals.covered_items, 1);
        assert_eq!(plan.totals.covered_est_bytes, 8_000);
        assert_eq!(plan.totals.est_bytes, 5_000 + 7_000 + 10_000);
        // Safest first: cache, build dir, worktree last.
        let order: Vec<Category> = plan.actions.iter().map(|a| a.category).collect();
        assert_eq!(
            order,
            vec![
                Category::PackageCache,
                Category::RustTarget,
                Category::Worktree
            ]
        );
        assert_eq!(plan.actions[0].order, 1);
        assert!(plan.actions[0].command.contains("quarantine move"));
        assert!(plan.actions[2].command.starts_with("git worktree remove"));
        assert!(!plan.actions[2].command.contains("--force"));
        // Verdict totals: NEEDS counted, zero planned bytes.
        let needs_total = plan
            .totals
            .by_verdict
            .iter()
            .find(|t| t.verdict == Verdict::NeedsDecision)
            .unwrap();
        assert_eq!(needs_total.items, 1);
        assert_eq!(needs_total.est_bytes, 0);
        // JSON shape.
        let json = serde_json::to_value(&plan).unwrap();
        assert_eq!(json["dry_run"], true);
        assert_eq!(json["actions"].as_array().unwrap().len(), 3);
        assert!(json["totals"]["by_category"].is_array());
    }

    #[test]
    fn docker_actions_are_api_calls() {
        let mut img = Item::new(
            "docker:image:sha256:abc".into(),
            Category::DockerImage,
            "docker:image:<dangling>".into(),
        );
        img.verdict = Verdict::Remove;
        img.allocated_bytes = 600;
        img.reclaimable_bytes = Some(600);
        let plan = build_plan(&[img], 0);
        assert_eq!(plan.actions.len(), 1);
        assert_eq!(plan.actions[0].action_kind, "docker_api");
        assert!(plan.actions[0]
            .command
            .contains("DELETE /images/sha256:abc"));
        assert_eq!(plan.actions[0].est_bytes, 600);
    }

    #[test]
    fn empty_plan_is_honest() {
        let plan = build_plan(&[], 0);
        assert_eq!(plan.totals.actions, 0);
        assert_eq!(plan.totals.est_bytes, 0);
        assert!(!plan.caveats.is_empty());
    }
}
