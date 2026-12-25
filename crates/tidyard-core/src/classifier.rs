//! Safety classifier for all categories (Phase 3).
//!
//! Worktree and Docker verdicts arrive already proven by their adapters
//! (Spikes 2–3) and are never weakened here — this module only adds
//! guards (process check, named-volume rule). Filesystem categories get
//! their first real verdicts:
//!
//! - **Regenerable build/dependency dirs** (`node_modules`, `target`,
//!   `.venv`, `.next`, `dist`/`build`, Python caches): REMOVE only when
//!   the owning worktree is itself REMOVE (proven clean+merged+pushed),
//!   or when the dir is older than `min_age_days` with no process inside
//!   and no known owner contradicting that. A KEEP-ACTIVE owner forces
//!   KEEP-ACTIVE (an agent may be mid-build); a NEEDS-DECISION owner
//!   forces NEEDS-DECISION.
//! - **Package caches / local-CI (act) cache**: age policy — older than
//!   `min_age_days` + no process inside ⇒ REMOVE candidate (estimate);
//!   recent ⇒ KEEP-ACTIVE; unknown age ⇒ NEEDS-DECISION. Size never
//!   overrides safety; it only orders the plan.
//! - **Agent state / transcripts**: NEEDS-DECISION always in v0.1,
//!   regardless of age — history has value a size number can't judge.
//!   Old + large is flagged in the reasons, never auto-removed.
//! - **`.git`**: KEEP-ACTIVE (repository metadata; removal happens via
//!   the worktree action, never by deleting `.git`).
//! - **Other / project residuals**: NEEDS-DECISION.
//!
//! Universal guards: a process with cwd inside an item ⇒ KEEP-ACTIVE;
//! an unavailable process check ⇒ never REMOVE; unknown age/owner/check
//! ⇒ never REMOVE. Reclaimable bytes are set only on REMOVE items and
//! are always labelled estimates. See `docs/safety-model.md`.

use crate::category::Category;
use crate::item::{Evidence, Item, Verdict};
use std::path::{Path, PathBuf};

/// Agent-state size at/above which old state is explicitly flagged.
pub const AGENT_STATE_FLAG_BYTES: u64 = 100 * 1024 * 1024;

#[derive(Debug, Clone, Copy)]
pub struct ClassifyContext {
    pub min_age_days: u64,
    /// Injectable "now" (unix seconds) for deterministic tests.
    pub now_unix: i64,
}

impl ClassifyContext {
    pub fn now(min_age_days: u64) -> ClassifyContext {
        let now_unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        ClassifyContext {
            min_age_days,
            now_unix,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProcessSignal {
    Pass,
    Fail,
    Unknown,
    NotApplicable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AgeSignal {
    Old(i64),
    Recent(i64),
    Unknown,
}

/// Pure decision inputs — the property test randomizes these.
#[derive(Debug, Clone, Copy)]
struct Signals {
    category: Category,
    process: ProcessSignal,
    owner: Option<Verdict>,
    age: AgeSignal,
    existing: Verdict,
    named_volume: bool,
}

fn is_regenerable(category: Category) -> bool {
    matches!(
        category,
        Category::NodeModules
            | Category::RustTarget
            | Category::PythonVenv
            | Category::PythonCache
            | Category::NextBuild
            | Category::BuildOutput
    )
}

fn is_age_policy_cache(category: Category) -> bool {
    matches!(category, Category::PackageCache | Category::LocalCiCache)
}

/// The whole safety policy as one pure function. REMOVE must be earned:
/// every path to it requires positive proof, never absence of evidence.
fn decide(s: &Signals) -> Verdict {
    // Universal guards first.
    if s.process == ProcessSignal::Fail {
        return Verdict::KeepActive;
    }
    match s.category {
        // Adapter-proven verdicts: preserved, only guarded.
        Category::Worktree => {
            if s.existing == Verdict::Remove && s.process == ProcessSignal::Unknown {
                Verdict::NeedsDecision
            } else {
                s.existing
            }
        }
        Category::DockerImage
        | Category::DockerContainer
        | Category::DockerVolume
        | Category::DockerBuildCache => {
            if s.category == Category::DockerVolume
                && s.named_volume
                && s.existing == Verdict::Remove
            {
                // Named volumes are never auto-remove candidates, even if
                // an adapter bug ever labelled one REMOVE.
                Verdict::NeedsDecision
            } else {
                s.existing
            }
        }
        Category::Git => Verdict::KeepActive,
        Category::AgentState | Category::Other => Verdict::NeedsDecision,
        c if is_regenerable(c) => match s.owner {
            Some(Verdict::KeepActive) => Verdict::KeepActive,
            Some(Verdict::NeedsDecision) => Verdict::NeedsDecision,
            Some(Verdict::Remove) => {
                if s.process == ProcessSignal::Pass {
                    Verdict::Remove
                } else {
                    Verdict::NeedsDecision
                }
            }
            None => match s.age {
                AgeSignal::Old(_) if s.process == ProcessSignal::Pass => Verdict::Remove,
                AgeSignal::Recent(_) => Verdict::KeepActive,
                _ => Verdict::NeedsDecision,
            },
        },
        c if is_age_policy_cache(c) => match s.age {
            AgeSignal::Old(_) if s.process == ProcessSignal::Pass => Verdict::Remove,
            AgeSignal::Recent(_) => Verdict::KeepActive,
            _ => Verdict::NeedsDecision,
        },
        _ => Verdict::NeedsDecision,
    }
}

fn process_signal(item: &Item) -> ProcessSignal {
    if item.fs_path().is_none() {
        return ProcessSignal::NotApplicable;
    }
    match item.evidence.iter().find(|e| e.name == "process") {
        Some(e) if e.status == "pass" => ProcessSignal::Pass,
        Some(e) if e.status == "fail" => ProcessSignal::Fail,
        // "unknown", or no process evidence at all: never assume safe.
        _ => ProcessSignal::Unknown,
    }
}

fn age_signal(item: &Item, ctx: &ClassifyContext) -> AgeSignal {
    match item.last_used_at_unix {
        Some(used) => {
            let age_days = (ctx.now_unix - used).div_euclid(86_400);
            if age_days >= 0 && (age_days as u64) >= ctx.min_age_days {
                AgeSignal::Old(age_days)
            } else {
                AgeSignal::Recent(age_days)
            }
        }
        None => AgeSignal::Unknown,
    }
}

/// Docker anonymous volumes have 64-hex-char names; anything else is a
/// named volume (never auto-remove).
fn is_named_volume(item: &Item) -> bool {
    if item.category != Category::DockerVolume {
        return false;
    }
    let name = item
        .path_or_ref
        .strip_prefix("docker:volume:")
        .unwrap_or(&item.path_or_ref);
    !(name.len() == 64 && name.chars().all(|c| c.is_ascii_hexdigit()))
}

/// Classify every item in place. Owner = longest enclosing worktree path.
/// Idempotent-ish: stale Phase-2 placeholder reasons/evidence are replaced.
pub fn classify_items(items: &mut [Item], ctx: &ClassifyContext) {
    let owners: Vec<(PathBuf, Verdict)> = items
        .iter()
        .filter(|i| i.category == Category::Worktree)
        .map(|i| (PathBuf::from(&i.path_or_ref), i.verdict))
        .collect();

    for item in items.iter_mut() {
        let owner = if is_regenerable(item.category) {
            item.fs_path().and_then(|path| {
                owners
                    .iter()
                    .filter(|(wt, _)| path.starts_with(wt) && path != wt.as_path())
                    .max_by_key(|(wt, _)| wt.components().count())
                    .map(|(_, verdict)| *verdict)
            })
        } else {
            None
        };
        let signals = Signals {
            category: item.category,
            process: process_signal(item),
            owner,
            age: age_signal(item, ctx),
            existing: item.verdict,
            named_volume: is_named_volume(item),
        };
        let verdict = decide(&signals);

        // Drop stale placeholder text from earlier phases.
        item.reasons
            .retain(|r| !r.contains("classification is Phase 3") && !r.contains("await Phase 3"));
        item.evidence
            .retain(|e| e.name != "safety" && e.name != "age" && e.name != "classifier");

        explain(item, &signals, ctx);
        item.verdict = verdict;
        if verdict == Verdict::Remove {
            // Preserve adapter estimates (Docker unique bytes); filesystem
            // and worktree estimates are allocated bytes.
            if item.reclaimable_bytes.is_none() {
                item.reclaimable_bytes = Some(item.allocated_bytes);
            }
            item.reclaimable_is_estimate = true;
        } else {
            item.reclaimable_bytes = None;
        }
    }
}

/// Attach human reasons + structured evidence for the verdict just made.
fn explain(item: &mut Item, s: &Signals, ctx: &ClassifyContext) {
    let verdict = decide(s);
    let age_detail = match s.age {
        AgeSignal::Old(days) => format!(
            "last used {days}d ago (>= min_age_days {})",
            ctx.min_age_days
        ),
        AgeSignal::Recent(days) => {
            format!(
                "last used {days}d ago (< min_age_days {})",
                ctx.min_age_days
            )
        }
        AgeSignal::Unknown => "last-used time unknown".to_string(),
    };
    match s.age {
        AgeSignal::Old(_) => item.evidence.push(Evidence::pass("age", age_detail)),
        AgeSignal::Recent(_) => item.evidence.push(Evidence::fail("age", age_detail)),
        AgeSignal::Unknown => item.evidence.push(Evidence::unknown("age", age_detail)),
    }
    if let Some(owner) = s.owner {
        let status = match owner {
            Verdict::Remove => "pass",
            Verdict::KeepActive => "fail",
            Verdict::NeedsDecision => "unknown",
        };
        item.evidence.push(Evidence {
            name: "owner-worktree".into(),
            status: status.into(),
            detail: format!("owning worktree verdict {}", owner.label()),
        });
    }
    if s.process == ProcessSignal::Unknown && item.fs_path().is_some() {
        // process.rs already records the unknown evidence when it ran;
        // add it when classification runs without a process snapshot.
        if !item.evidence.iter().any(|e| e.name == "process") {
            item.evidence.push(Evidence::unknown(
                "process",
                "process check not run — unknown is never safe",
            ));
        }
    }

    let reason: Option<String> = match item.category {
        Category::Worktree
        | Category::DockerImage
        | Category::DockerContainer
        | Category::DockerBuildCache => {
            if verdict != s.existing {
                Some(
                    "downgraded by classifier guard (unknown check is never safe)".to_string(),
                )
            } else {
                None // adapter reason already present
            }
        }
        Category::DockerVolume => {
            if s.named_volume {
                Some("named Docker volume — never an auto-remove candidate".to_string())
            } else if verdict != s.existing {
                Some("downgraded by classifier guard".to_string())
            } else {
                None
            }
        }
        Category::Git => Some(
            "repository metadata — removed only via its worktree, never directly".to_string(),
        ),
        Category::AgentState => {
            let mut text =
                "agent state/transcripts — human decision in v0.1, never auto-removed"
                    .to_string();
            if let AgeSignal::Old(days) = s.age {
                if item.allocated_bytes >= AGENT_STATE_FLAG_BYTES {
                    text.push_str(&format!(
                        "; flagged: {days}d old and large — review for manual archive/delete"
                    ));
                }
            }
            Some(text)
        }
        Category::Other => {
            Some("project files outside known regenerable directories".to_string())
        }
        c if is_regenerable(c) => Some(match (verdict, s.owner, s.age, s.process) {
            (Verdict::Remove, Some(Verdict::Remove), _, _) => {
                "regenerable directory inside a worktree proven clean+merged+pushed".to_string()
            }
            (Verdict::Remove, None, AgeSignal::Old(days), _) => format!(
                "regenerable directory, {days}d old, no process inside, no active owner"
            ),
            (Verdict::KeepActive, Some(Verdict::KeepActive), _, _) => {
                "owning worktree is KEEP-ACTIVE — build output inherits that caution".to_string()
            }
            (Verdict::KeepActive, _, _, ProcessSignal::Fail) => {
                "process running inside this item".to_string()
            }
            (Verdict::KeepActive, None, AgeSignal::Recent(days), _) => {
                format!("regenerable but only {days}d old (< min_age_days {})", ctx.min_age_days)
            }
            (Verdict::NeedsDecision, Some(Verdict::NeedsDecision), _, _) => {
                "owning worktree needs a decision first".to_string()
            }
            _ => "regenerable directory, but safety not proven (unknown owner/age/process)"
                .to_string(),
        }),
        c if is_age_policy_cache(c) => Some(match (verdict, s.age) {
            (Verdict::Remove, AgeSignal::Old(days)) => format!(
                "cache {days}d old (>= min_age_days {}), no process inside — reclaimable is an estimate",
                ctx.min_age_days
            ),
            (Verdict::KeepActive, AgeSignal::Recent(days)) => {
                format!("cache used {days}d ago (< min_age_days {})", ctx.min_age_days)
            }
            (Verdict::KeepActive, _) => "process running inside this item".to_string(),
            _ => "cache age/process unknown — not proven safe".to_string(),
        }),
        _ => Some("not proven safe".to_string()),
    };
    if let Some(reason) = reason {
        if !item.reasons.contains(&reason) {
            item.reasons.push(reason);
        }
    }
    item.evidence.push(Evidence {
        name: "classifier".into(),
        status: match verdict {
            Verdict::Remove => "pass",
            Verdict::KeepActive => "fail",
            Verdict::NeedsDecision => "unknown",
        }
        .into(),
        detail: format!("verdict {}", verdict.label()),
    });
}

/// Convenience for callers holding a path list: is `path` inside any
/// REMOVE worktree in `items`? (Planner dedup uses the same idea.)
pub fn covered_by_remove_worktree(items: &[Item], path: &Path) -> bool {
    items.iter().any(|i| {
        i.category == Category::Worktree
            && i.verdict == Verdict::Remove
            && path.starts_with(Path::new(&i.path_or_ref))
            && path != Path::new(&i.path_or_ref)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;
    const DAY: i64 = 86_400;

    fn ctx() -> ClassifyContext {
        ClassifyContext {
            min_age_days: 30,
            now_unix: NOW,
        }
    }

    fn fs_item(category: Category, path: &str, age_days: Option<i64>, process: &str) -> Item {
        let mut item = Item::new(format!("fs:{path}"), category, path.into());
        item.allocated_bytes = 1_000;
        item.apparent_bytes = 900;
        item.last_used_at_unix = age_days.map(|d| NOW - d * DAY);
        item.evidence.push(match process {
            "pass" => Evidence::pass("process", "none"),
            "fail" => Evidence::fail("process", "pid 1"),
            _ => Evidence::unknown("process", "unavailable"),
        });
        item
    }

    #[test]
    fn build_dir_rules() {
        // Old + no owner + no process => REMOVE with estimate.
        let mut items = vec![fs_item(
            Category::NodeModules,
            "/y/a/node_modules",
            Some(90),
            "pass",
        )];
        classify_items(&mut items, &ctx());
        assert_eq!(items[0].verdict, Verdict::Remove);
        assert_eq!(items[0].reclaimable_bytes, Some(1_000));
        assert!(items[0].reclaimable_is_estimate);

        // Recent => KEEP. Unknown age => NEEDS. Process inside => KEEP.
        // Unknown process => NEEDS even when old.
        for (age, process, want) in [
            (Some(2), "pass", Verdict::KeepActive),
            (None, "pass", Verdict::NeedsDecision),
            (Some(90), "fail", Verdict::KeepActive),
            (Some(90), "unknown", Verdict::NeedsDecision),
        ] {
            let mut items = vec![fs_item(Category::RustTarget, "/y/a/target", age, process)];
            classify_items(&mut items, &ctx());
            assert_eq!(items[0].verdict, want, "age={age:?} process={process}");
            assert_eq!(items[0].reclaimable_bytes, None);
        }
    }

    #[test]
    fn owner_worktree_verdict_governs_build_dirs() {
        for (owner_verdict, want) in [
            (Verdict::Remove, Verdict::Remove),
            (Verdict::KeepActive, Verdict::KeepActive),
            (Verdict::NeedsDecision, Verdict::NeedsDecision),
        ] {
            let mut wt = Item::new(
                "worktree:/y/proj".into(),
                Category::Worktree,
                "/y/proj".into(),
            );
            wt.verdict = owner_verdict;
            wt.counts_toward_totals = false;
            wt.evidence.push(Evidence::pass("process", "none"));
            // Recent build dir: age alone would KEEP; owner proof decides.
            let nm = fs_item(
                Category::NodeModules,
                "/y/proj/node_modules",
                Some(1),
                "pass",
            );
            let mut items = vec![wt, nm];
            classify_items(&mut items, &ctx());
            assert_eq!(items[1].verdict, want, "owner={owner_verdict:?}");
            assert_eq!(items[0].verdict, owner_verdict, "worktree verdict weakened");
        }
    }

    #[test]
    fn cache_agent_other_git_rules() {
        let cases = [
            (Category::PackageCache, Some(90), "pass", Verdict::Remove),
            (Category::PackageCache, Some(1), "pass", Verdict::KeepActive),
            (Category::PackageCache, None, "pass", Verdict::NeedsDecision),
            (Category::LocalCiCache, Some(90), "pass", Verdict::Remove),
            (Category::LocalCiCache, None, "pass", Verdict::NeedsDecision),
            // Agent state: never REMOVE, however old.
            (
                Category::AgentState,
                Some(900),
                "pass",
                Verdict::NeedsDecision,
            ),
            (Category::AgentState, Some(900), "fail", Verdict::KeepActive),
            (Category::Other, Some(900), "pass", Verdict::NeedsDecision),
            (Category::Git, Some(900), "pass", Verdict::KeepActive),
        ];
        for (category, age, process, want) in cases {
            let mut items = vec![fs_item(category, "/y/x", age, process)];
            classify_items(&mut items, &ctx());
            assert_eq!(items[0].verdict, want, "{category:?} age={age:?}");
            if want != Verdict::Remove {
                assert_eq!(items[0].reclaimable_bytes, None);
            }
            assert!(!items[0].reasons.is_empty());
            assert!(items[0].evidence.iter().any(|e| e.name == "classifier"));
        }
    }

    #[test]
    fn named_volume_guard_and_docker_preservation() {
        let mut named = Item::new(
            "docker:volume:db-data".into(),
            Category::DockerVolume,
            "docker:volume:db-data".into(),
        );
        named.verdict = Verdict::Remove; // hypothetical adapter bug
        named.reclaimable_bytes = Some(5_000);
        named.allocated_bytes = 5_000;
        let anon_name = "a".repeat(64);
        let mut anon = Item::new(
            format!("docker:volume:{anon_name}"),
            Category::DockerVolume,
            format!("docker:volume:{anon_name}"),
        );
        anon.verdict = Verdict::Remove;
        anon.reclaimable_bytes = Some(700);
        anon.allocated_bytes = 700;
        let mut items = vec![named, anon];
        classify_items(&mut items, &ctx());
        assert_eq!(items[0].verdict, Verdict::NeedsDecision);
        assert_eq!(items[0].reclaimable_bytes, None);
        assert_eq!(items[1].verdict, Verdict::Remove);
        assert_eq!(items[1].reclaimable_bytes, Some(700));
    }

    /// Property: REMOVE is impossible whenever any KEEP/unknown signal is
    /// present. Deterministic pseudo-random signal combinations (LCG),
    /// no extra dependency.
    #[test]
    fn property_remove_requires_full_proof() {
        let categories = [
            Category::NodeModules,
            Category::RustTarget,
            Category::Git,
            Category::PythonVenv,
            Category::PythonCache,
            Category::NextBuild,
            Category::BuildOutput,
            Category::AgentState,
            Category::LocalCiCache,
            Category::PackageCache,
            Category::Worktree,
            Category::DockerImage,
            Category::DockerContainer,
            Category::DockerVolume,
            Category::DockerBuildCache,
            Category::Other,
        ];
        let processes = [
            ProcessSignal::Pass,
            ProcessSignal::Fail,
            ProcessSignal::Unknown,
            ProcessSignal::NotApplicable,
        ];
        let owners = [
            None,
            Some(Verdict::Remove),
            Some(Verdict::NeedsDecision),
            Some(Verdict::KeepActive),
        ];
        let ages = [AgeSignal::Old(90), AgeSignal::Recent(1), AgeSignal::Unknown];
        let existing = [Verdict::Remove, Verdict::NeedsDecision, Verdict::KeepActive];

        let mut state: u64 = 0x2545_F491_4F6C_DD1D;
        let mut next = move || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) as usize
        };

        let mut remove_seen = 0u32;
        for _ in 0..50_000 {
            let s = Signals {
                category: categories[next() % categories.len()],
                process: processes[next() % processes.len()],
                owner: owners[next() % owners.len()],
                age: ages[next() % ages.len()],
                existing: existing[next() % existing.len()],
                named_volume: next() % 2 == 0,
            };
            let verdict = decide(&s);
            if verdict != Verdict::Remove {
                continue;
            }
            remove_seen += 1;
            // Every REMOVE must satisfy all of these proof conditions.
            assert_ne!(s.process, ProcessSignal::Fail, "{s:?}");
            // Unknown process check blocks filesystem/worktree REMOVE;
            // Docker items have no process check (NotApplicable in
            // construction), so Unknown there is an impossible signal.
            if !matches!(
                s.category,
                Category::DockerImage
                    | Category::DockerContainer
                    | Category::DockerVolume
                    | Category::DockerBuildCache
            ) {
                assert_ne!(s.process, ProcessSignal::Unknown, "{s:?}");
            }
            assert!(
                !matches!(
                    s.category,
                    Category::AgentState | Category::Other | Category::Git
                ),
                "{s:?}"
            );
            if s.category == Category::DockerVolume {
                assert!(!s.named_volume, "{s:?}");
            }
            if is_regenerable(s.category) {
                assert_eq!(s.process, ProcessSignal::Pass, "{s:?}");
                match s.owner {
                    Some(owner) => assert_eq!(owner, Verdict::Remove, "{s:?}"),
                    None => assert!(matches!(s.age, AgeSignal::Old(_)), "{s:?}"),
                }
            }
            if is_age_policy_cache(s.category) {
                assert_eq!(s.process, ProcessSignal::Pass, "{s:?}");
                assert!(matches!(s.age, AgeSignal::Old(_)), "{s:?}");
            }
            if matches!(
                s.category,
                Category::Worktree
                    | Category::DockerImage
                    | Category::DockerContainer
                    | Category::DockerVolume
                    | Category::DockerBuildCache
            ) {
                // Adapter verdicts are never upgraded to REMOVE.
                assert_eq!(s.existing, Verdict::Remove, "{s:?}");
            }
        }
        assert!(remove_seen > 0, "property test never produced REMOVE");
    }
}
