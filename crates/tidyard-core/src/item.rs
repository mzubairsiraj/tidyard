//! Unified item model (Phase 2).
//!
//! The three spikes each produced their own report shape. Everything the
//! product reasons about from here on — classifier (Phase 3), planner,
//! history (Phase 4), GUI (Phase 6) — speaks in [`Item`]s: one row per
//! accountable thing (a `node_modules`, a worktree, a Docker volume, an
//! agent state folder, …) with honest byte accounting, a safety verdict,
//! human-readable reasons, and structured evidence behind the verdict.
//!
//! Mapping functions convert the existing spike reports into items without
//! re-deciding anything: Docker and worktree verdicts carry over exactly.
//! Filesystem category items get `NEEDS-DECISION` — a category label is not
//! a safety proof; the Phase 3 classifier owns that judgement.

use crate::category::Category;
use crate::docker::DockerReport;
use crate::git::WorktreesReport;
use crate::report::ScanReport;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Safety verdict shared by every adapter. Labels only in v0.1 — nothing
/// deletes. Unknown is never `Remove`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Verdict {
    /// Candidate for a future reclaim plan (proof re-checked then).
    #[serde(rename = "REMOVE")]
    Remove,
    /// A human must decide; unknown or policy-sensitive.
    #[serde(rename = "NEEDS-DECISION")]
    NeedsDecision,
    /// In use / too risky to touch.
    #[serde(rename = "KEEP-ACTIVE")]
    KeepActive,
}

impl Verdict {
    pub fn from_label(label: &str) -> Option<Verdict> {
        match label {
            "REMOVE" => Some(Verdict::Remove),
            "NEEDS-DECISION" => Some(Verdict::NeedsDecision),
            "KEEP-ACTIVE" => Some(Verdict::KeepActive),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Verdict::Remove => "REMOVE",
            Verdict::NeedsDecision => "NEEDS-DECISION",
            Verdict::KeepActive => "KEEP-ACTIVE",
        }
    }
}

/// One proof item behind a verdict (GUI proof panel renders these).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Evidence {
    pub name: String,
    /// "pass" | "fail" | "unknown"
    pub status: String,
    pub detail: String,
}

impl Evidence {
    pub fn pass(name: &str, detail: impl Into<String>) -> Evidence {
        Evidence {
            name: name.into(),
            status: "pass".into(),
            detail: detail.into(),
        }
    }
    pub fn fail(name: &str, detail: impl Into<String>) -> Evidence {
        Evidence {
            name: name.into(),
            status: "fail".into(),
            detail: detail.into(),
        }
    }
    pub fn unknown(name: &str, detail: impl Into<String>) -> Evidence {
        Evidence {
            name: name.into(),
            status: "unknown".into(),
            detail: detail.into(),
        }
    }
}

/// One accountable thing in the dev yard.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Item {
    /// Stable-ish identifier: `fs:<path>`, `docker:image:<id>`,
    /// `worktree:<path>`, … Unique within one report.
    pub id: String,
    pub category: Category,
    pub category_label: String,
    /// Filesystem path, or a reference like `docker:volume:<name>`.
    pub path_or_ref: String,
    /// Owning project hint (directory name), when detectable.
    pub project: Option<String>,
    /// Owning agent hint ("claude", "codex", …), when detectable.
    pub agent: Option<String>,
    pub apparent_bytes: u64,
    pub allocated_bytes: u64,
    /// Estimated bytes a reclaim would free. `None` = not estimated /
    /// not a reclaim candidate. Always an estimate when present
    /// (`reclaimable_is_estimate` is therefore always true today; the
    /// field exists so the GUI can never present it as exact).
    pub reclaimable_bytes: Option<u64>,
    pub reclaimable_is_estimate: bool,
    pub verdict: Verdict,
    pub reasons: Vec<String>,
    pub evidence: Vec<Evidence>,
    /// Last-use hint (dir mtime / last commit), unix seconds.
    pub last_used_at_unix: Option<i64>,
    /// Newest file modification time inside this item, unix
    /// seconds (Phase 7 signal 2). `None` = unknown / no files /
    /// not a filesystem item. Evidence for recent activity; a
    /// verdict input only when D7
    /// (`recent_activity_blocks_remove`) is on, and then only to
    /// downgrade REMOVE to Check first. Not persisted as a
    /// history column (reasons/evidence are); history-loaded
    /// items carry `None` here.
    #[serde(default)]
    pub newest_file_mtime_unix: Option<i64>,
    /// Agent whose session files matched this item's project
    /// (Phase 7 signal 3, e.g. "claude"), when a matched signal
    /// exists. Names/mtimes only — contents never read.
    /// Newest file mtime in the owning worktree/project
    /// (Phase 7 review H1), set by the classifier from the
    /// owner item so D7 owner activity survives into
    /// `check_first_offered` — a build dir whose own files are
    /// old is still recent when its project changed. `None` =
    /// no owner / unknown.
    #[serde(default)]
    pub owner_newest_file_mtime_unix: Option<i64>,
    #[serde(default)]
    pub agent_session_agent: Option<String>,
    /// Newest matched session-file mtime for this item's
    /// project, unix seconds. Same D7 rule as
    /// `newest_file_mtime_unix`.
    #[serde(default)]
    pub agent_session_mtime_unix: Option<i64>,
    /// False for container items (a worktree whose constituent dirs are
    /// already counted as leaf items) so totals never double-count.
    pub counts_toward_totals: bool,
}

impl Item {
    pub fn new(id: String, category: Category, path_or_ref: String) -> Item {
        Item {
            id,
            category,
            category_label: category.label().to_string(),
            path_or_ref,
            project: None,
            agent: None,
            apparent_bytes: 0,
            allocated_bytes: 0,
            reclaimable_bytes: None,
            reclaimable_is_estimate: true,
            verdict: Verdict::NeedsDecision,
            reasons: Vec::new(),
            evidence: Vec::new(),
            last_used_at_unix: None,
            newest_file_mtime_unix: None,
            owner_newest_file_mtime_unix: None,
            agent_session_agent: None,
            agent_session_mtime_unix: None,
            counts_toward_totals: true,
        }
    }

    /// Filesystem path, if this item is one (Docker refs are not).
    pub fn fs_path(&self) -> Option<&Path> {
        if self.id.starts_with("docker:") {
            None
        } else {
            Some(Path::new(&self.path_or_ref))
        }
    }
}

/// Category totals over a set of items (leaf items only).
#[derive(Debug, Clone, Serialize)]
pub struct ItemCategoryTotal {
    pub category: Category,
    pub label: String,
    pub items: u64,
    pub apparent_bytes: u64,
    pub allocated_bytes: u64,
    /// Sum of reclaimable estimates of REMOVE items in this category.
    pub reclaimable_bytes: u64,
}

pub fn category_totals(items: &[Item]) -> Vec<ItemCategoryTotal> {
    let mut totals: Vec<ItemCategoryTotal> = Vec::new();
    for item in items.iter().filter(|i| i.counts_toward_totals) {
        let entry = match totals.iter_mut().find(|t| t.category == item.category) {
            Some(e) => e,
            None => {
                totals.push(ItemCategoryTotal {
                    category: item.category,
                    label: item.category_label.clone(),
                    items: 0,
                    apparent_bytes: 0,
                    allocated_bytes: 0,
                    reclaimable_bytes: 0,
                });
                totals.last_mut().unwrap()
            }
        };
        entry.items += 1;
        entry.apparent_bytes += item.apparent_bytes;
        entry.allocated_bytes += item.allocated_bytes;
        if item.verdict == Verdict::Remove {
            entry.reclaimable_bytes += item.reclaimable_bytes.unwrap_or(0);
        }
    }
    totals.sort_by_key(|t| std::cmp::Reverse(t.allocated_bytes));
    totals
}

/// Map a filesystem scan into one item per non-empty category.
/// Verdict is NEEDS-DECISION: category ≠ safety proof (Phase 3).
pub fn items_from_scan(report: &ScanReport, project: Option<&str>) -> Vec<Item> {
    report
        .categories
        .iter()
        .map(|c| {
            let mut item = Item::new(
                format!("fs:{}#{}", report.root.display(), c.label),
                c.category,
                report.root.display().to_string(),
            );
            item.project = project.map(str::to_string);
            item.apparent_bytes = c.apparent_bytes;
            item.allocated_bytes = c.allocated_bytes;
            // Per-category newest (L3), never the whole-root
            // total: another category's fresh file must not
            // make this category look recently active.
            item.newest_file_mtime_unix = c.newest_file_mtime_unix;
            item.reasons
                .push("category accounting only — safety classification is Phase 3".to_string());
            item.evidence.push(Evidence::unknown(
                "safety",
                "not classified yet (category label only)",
            ));
            item
        })
        .collect()
}

/// Map a Docker report into items, verdicts carried over unchanged.
/// Note: the report's top-N truncation means this maps the largest items,
/// not necessarily every object; type totals remain the full accounting.
pub fn items_from_docker(report: &DockerReport) -> Vec<Item> {
    let mut items = Vec::new();
    for img in &report.top_images {
        let name = if img.dangling {
            "<dangling>".to_string()
        } else {
            img.display_label()
        };
        let mut item = Item::new(
            format!("docker:image:{}", img.id),
            Category::DockerImage,
            format!("docker:image:{name}"),
        );
        item.apparent_bytes = img.size_bytes;
        item.allocated_bytes = img.unique_bytes;
        if img.verdict == Verdict::Remove {
            item.reclaimable_bytes = Some(img.unique_bytes);
        }
        item.verdict = img.verdict;
        item.reasons.push(img.reason.clone());
        item.evidence.push(Evidence::pass(
            "docker",
            format!(
                "unique {} of {} total (shared layers excluded); containers={:?};                  tags={:?}; repo_digests={:?}",
                img.unique_bytes, img.size_bytes, img.containers, img.tags, img.repo_digests
            ),
        ));
        items.push(item);
    }
    for c in &report.top_containers {
        let mut item = Item::new(
            format!("docker:container:{}", c.id),
            Category::DockerContainer,
            format!("docker:container:{}", c.names.join(", ")),
        );
        item.apparent_bytes = c.size_rootfs_bytes.unwrap_or(c.size_rw_bytes);
        item.allocated_bytes = c.size_rw_bytes;
        if c.verdict == Verdict::Remove {
            item.reclaimable_bytes = Some(c.size_rw_bytes);
        }
        item.verdict = c.verdict;
        item.reasons.push(c.reason.clone());
        item.evidence.push(Evidence::pass(
            "docker",
            format!("state: {}; display_label: {}", c.state, c.display_label()),
        ));
        items.push(item);
    }
    for v in &report.top_volumes {
        let mut item = Item::new(
            format!("docker:volume:{}", v.name),
            Category::DockerVolume,
            format!("docker:volume:{}", v.name),
        );
        item.apparent_bytes = v.size_bytes.unwrap_or(0);
        item.allocated_bytes = v.size_bytes.unwrap_or(0);
        if v.verdict == Verdict::Remove {
            item.reclaimable_bytes = v.size_bytes;
        }
        item.verdict = v.verdict;
        item.reasons.push(v.reason.clone());
        item.evidence.push(if v.anonymous {
            Evidence::pass(
                "docker-volume-anonymous",
                "com.docker.volume.anonymous label present and lowercase 64-hex name",
            )
        } else {
            Evidence::fail(
                "docker-volume-anonymous",
                format!(
                    "not proven anonymous (anonymous_label={}, labels={:?})",
                    v.anonymous_label,
                    v.labels.keys().collect::<Vec<_>>()
                ),
            )
        });
        item.evidence.push(match (v.size_bytes, v.ref_count) {
            (Some(_), Some(refs)) => Evidence::pass("docker", format!("ref_count {refs}")),
            _ => Evidence::unknown(
                "docker",
                format!(
                    "volume size/ref_count unknown (size={:?}, ref_count={:?})",
                    v.size_bytes, v.ref_count
                ),
            ),
        });
        items.push(item);
    }
    for cache in &report.top_build_cache {
        let mut item = Item::new(
            format!("docker:build-cache:{}", cache.id),
            Category::DockerBuildCache,
            format!("docker:build-cache:{}", cache.id),
        );
        item.apparent_bytes = cache.size_bytes;
        item.allocated_bytes = cache.size_bytes;
        if cache.verdict == Verdict::Remove {
            item.reclaimable_bytes = Some(cache.size_bytes);
        }
        item.verdict = cache.verdict;
        item.reasons.push(cache.reason.clone());
        item.evidence.push(Evidence::pass(
            "docker",
            format!(
                "in_use={:?} shared={:?} type={} description={:?} last_used={}",
                cache.in_use,
                cache.shared,
                cache.cache_type,
                cache.description,
                cache.last_used_at.as_deref().unwrap_or("unknown")
            ),
        ));
        items.push(item);
    }
    items
}

/// Map a worktrees report into items, verdicts/evidence carried over.
/// Worktree items are containers (`counts_toward_totals = false`): their
/// constituent directories are counted as leaf items by discovery, so
/// adding the worktree total again would double-count.
pub fn items_from_worktrees(report: &WorktreesReport) -> Vec<Item> {
    report
        .worktrees
        .iter()
        .map(|w| {
            let mut item = Item::new(
                format!("worktree:{}", w.path.display()),
                Category::Worktree,
                w.path.display().to_string(),
            );
            item.project = report
                .repo_path
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_string);
            if let Some(size) = &w.size {
                item.apparent_bytes = size.apparent_bytes;
                item.allocated_bytes = size.allocated_bytes;
                if w.verdict == Verdict::Remove {
                    item.reclaimable_bytes = Some(size.allocated_bytes);
                }
            }
            item.verdict = w.verdict;
            item.reasons = w.reasons.clone();
            item.evidence = w
                .checks
                .iter()
                .map(|c| Evidence {
                    name: c.name.clone(),
                    status: c.status.clone(),
                    detail: c.detail.clone(),
                })
                .collect();
            // The classifier's owner gate for build dirs needs to
            // know main vs linked separately from the removal
            // verdict (main is never REMOVE, but a clean main
            // worktree's build dirs may still be cleaned — P2-8).
            item.evidence.push(Evidence::pass(
                "worktree-kind",
                if w.is_main { "main" } else { "linked" },
            ));
            item.last_used_at_unix = w.head_time_unix;
            item.newest_file_mtime_unix = w.newest_file_mtime_unix;
            item.counts_toward_totals = false;
            item
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::{CategoryTotal, Totals};

    #[test]
    fn scan_items_are_needs_decision() {
        let report = ScanReport {
            root: "/yard/proj".into(),
            totals: Totals::default(),
            categories: vec![CategoryTotal {
                category: Category::NodeModules,
                label: "node_modules".into(),
                files: 3,
                apparent_bytes: 100,
                allocated_bytes: 120,
                newest_file_mtime_unix: Some(42),
            }],
            top_dirs: vec![],
            top_files: vec![],
            elapsed_ms: 1,
        };
        let items = items_from_scan(&report, Some("proj"));
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].verdict, Verdict::NeedsDecision);
        assert_eq!(items[0].reclaimable_bytes, None);
        assert_eq!(items[0].project.as_deref(), Some("proj"));
    }

    #[test]
    fn category_totals_skip_containers() {
        let mut leaf = Item::new("fs:/a".into(), Category::NodeModules, "/a".into());
        leaf.allocated_bytes = 100;
        leaf.verdict = Verdict::Remove;
        leaf.reclaimable_bytes = Some(90);
        let mut container = Item::new("worktree:/a".into(), Category::Worktree, "/a".into());
        container.allocated_bytes = 500;
        container.counts_toward_totals = false;
        let totals = category_totals(&[leaf, container]);
        assert_eq!(totals.len(), 1);
        assert_eq!(totals[0].allocated_bytes, 100);
        assert_eq!(totals[0].reclaimable_bytes, 90);
    }
}
