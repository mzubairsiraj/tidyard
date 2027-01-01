//! Safety classifier for all categories (Phase 3).
//!
//! Worktree and Docker verdicts arrive already proven by their adapters
//! (Spikes 2–3) and are never weakened here — this module only adds
//! guards (process check, named-volume rule). Filesystem categories get
//! their first real verdicts:
//!
//! - **Regenerable build/dependency dirs** (`node_modules`, `target`,
//!   `.venv`, `.next`, `dist`/`build`, Python caches): REMOVE only when
//!   the owning linked worktree is itself REMOVE (proven
//!   clean+merged+pushed), or when the dir is older than `min_age_days`
//!   with no process inside and no known owner contradicting that.
//!   **Main-worktree rule (Phase 2 review P2-8, decided):** the main
//!   worktree itself is never a removal candidate, but its build dirs
//!   are eligible on the age+process proof when the owner is proven
//!   clean with no ignored files of value (in particular no ignored
//!   sensitive files); a dirty main owner forces KEEP-ACTIVE and an
//!   ignored/unknown main owner forces NEEDS-DECISION. Merged/pushed
//!   state is irrelevant for main-owner build dirs — only the
//!   regenerable dir moves, never the worktree. A KEEP-ACTIVE linked
//!   owner forces KEEP-ACTIVE (an agent may be mid-build); a
//!   NEEDS-DECISION linked owner forces NEEDS-DECISION.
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
//!
//! Phase 7 / decision D7: recent activity (newest file inside the
//! item, or a matched agent session for its project, changed
//! < 60 minutes ago) is **evidence only by default**. Only when
//! `recent_activity_blocks_remove` is explicitly on does it
//! downgrade a would-be REMOVE to NEEDS-DECISION (Check first) —
//! never an upgrade, never KEEP-ACTIVE, and absence of recent
//! activity never proves inactivity. See
//! `docs/v0.2/phase-7-design.md`.

use crate::agent_activity::{is_recent, minutes_ago};
use crate::category::Category;
use crate::config::Config;
use crate::item::{Evidence, Item, Verdict};
use std::path::{Path, PathBuf};

/// Agent-state size at/above which old state is explicitly flagged.
pub const AGENT_STATE_FLAG_BYTES: u64 = 100 * 1024 * 1024;

#[derive(Debug, Clone, Copy)]
pub struct ClassifyContext {
    pub min_age_days: u64,
    /// Injectable "now" (unix seconds) for deterministic tests.
    pub now_unix: i64,
    /// D7 (default off): recent activity (< 60m newest file or
    /// matched agent session) downgrades REMOVE to Check first.
    /// Off = evidence only, verdicts unchanged from Phase C.
    pub recent_activity_blocks_remove: bool,
}

impl ClassifyContext {
    pub fn now(min_age_days: u64) -> ClassifyContext {
        ClassifyContext {
            min_age_days,
            now_unix: now_unix(),
            recent_activity_blocks_remove: false,
        }
    }

    /// Context bound to the user's config (age + D7 flag), so a
    /// caller cannot widen or narrow either past config.
    pub fn from_config(config: &Config) -> ClassifyContext {
        ClassifyContext {
            min_age_days: config.min_age_days,
            now_unix: now_unix(),
            recent_activity_blocks_remove: config.recent_activity_blocks_remove,
        }
    }
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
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

/// How the owning worktree gates a regenerable build dir.
/// Derived from the worktree item's verdict + checks (see
/// `owner_gate`); the worktree's own removal verdict is a different
/// question from whether its build output may be cleaned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OwnerGate {
    /// Linked worktree proven REMOVE (clean+merged+pushed): build
    /// dirs may go on process proof alone (age does not gate).
    RemoveWorktree,
    /// Main worktree proven clean with no ignored files of value:
    /// build dirs are eligible on the age+process proof (P2-8).
    MainClean,
    /// Owner dirty / KEEP-ACTIVE: build dirs inherit KEEP-ACTIVE.
    Keep,
    /// Owner ignored-files / unknown / NEEDS-DECISION: build dirs
    /// inherit NEEDS-DECISION.
    Needs,
}

/// Pure decision inputs — the property test randomizes these.
#[derive(Debug, Clone, Copy)]
struct Signals {
    category: Category,
    process: ProcessSignal,
    owner: Option<OwnerGate>,
    age: AgeSignal,
    existing: Verdict,
    volume_not_proven_anonymous: bool,
    /// Proven recent activity (< 60m newest file inside the item
    /// or its owning worktree, or matched agent session). Only a
    /// verdict input when D7 is on, and then only as a downgrade.
    recent_activity: bool,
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
/// `recent_blocks` is the D7 flag: when on, proven recent
/// activity downgrades a would-be REMOVE (filesystem/worktree
/// only — Docker has no such signal) to NEEDS-DECISION.
fn decide(s: &Signals, recent_blocks: bool) -> Verdict {
    let verdict = decide_base(s);
    if recent_blocks
        && s.recent_activity
        && verdict == Verdict::Remove
        && !matches!(
            s.category,
            Category::DockerImage
                | Category::DockerContainer
                | Category::DockerVolume
                | Category::DockerBuildCache
        )
    {
        return Verdict::NeedsDecision;
    }
    verdict
}

fn decide_base(s: &Signals) -> Verdict {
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
                && s.volume_not_proven_anonymous
                && s.existing == Verdict::Remove
            {
                // Volumes not proven anonymous (label + lowercase
                // 64-hex name) are never auto-remove candidates,
                // even if an adapter bug labelled one REMOVE.
                Verdict::NeedsDecision
            } else {
                s.existing
            }
        }
        Category::Git => Verdict::KeepActive,
        Category::AgentState | Category::Other => Verdict::NeedsDecision,
        c if is_regenerable(c) => match s.owner {
            Some(OwnerGate::Keep) => Verdict::KeepActive,
            Some(OwnerGate::Needs) => Verdict::NeedsDecision,
            Some(OwnerGate::RemoveWorktree) => {
                if s.process == ProcessSignal::Pass {
                    Verdict::Remove
                } else {
                    Verdict::NeedsDecision
                }
            }
            // No owner, or a proven-clean main owner (P2-8): the
            // age+process proof decides.
            Some(OwnerGate::MainClean) | None => match s.age {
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

/// A Docker volume is proven anonymous only by the adapter's
/// `docker-volume-anonymous` evidence (the
/// `com.docker.volume.anonymous` label) **and** a lowercase 64-hex
/// name. Shape alone — a hand-named hex volume, a pre-23 anonymous
/// volume with no label, an uppercase name — is treated as named
/// saved data (never auto-remove).
fn is_volume_not_proven_anonymous(item: &Item) -> bool {
    if item.category != Category::DockerVolume {
        return false;
    }
    let name = item
        .path_or_ref
        .strip_prefix("docker:volume:")
        .unwrap_or(&item.path_or_ref);
    let lowercase_hex_name = name.len() == 64
        && name
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c));
    let label_proven = item
        .evidence
        .iter()
        .any(|e| e.name == "docker-volume-anonymous" && e.status == "pass");
    !(lowercase_hex_name && label_proven)
}

/// Derive the build-dir owner gate from a worktree item's verdict
/// and checks. Main vs linked comes from the `worktree-kind`
/// evidence; clean/ignored state from the `clean` / `ignored-files`
/// checks. Anything unproven is `Needs` (unknown is never safe).
fn owner_gate(worktree: &Item) -> OwnerGate {
    let check = |name: &str| {
        worktree
            .evidence
            .iter()
            .find(|e| e.name == name)
            .map(|e| e.status.as_str())
    };
    let is_main = worktree
        .evidence
        .iter()
        .any(|e| e.name == "worktree-kind" && e.detail == "main");
    if is_main {
        return match (check("clean"), check("ignored-files")) {
            (Some("fail"), _) => OwnerGate::Keep,
            (Some("pass"), Some("pass")) => OwnerGate::MainClean,
            _ => OwnerGate::Needs,
        };
    }
    match worktree.verdict {
        Verdict::Remove => OwnerGate::RemoveWorktree,
        Verdict::KeepActive => OwnerGate::Keep,
        Verdict::NeedsDecision => OwnerGate::Needs,
    }
}

/// Recent-activity facts for one item at `now_unix`: newest
/// file inside it (or its owning worktree) and matched agent
/// session, each as minutes ago when recent (< 60m).
#[derive(Debug, Clone, Copy, Default)]
struct RecentFacts {
    file_mins: Option<i64>,
    session_mins: Option<i64>,
    session_label: Option<&'static str>,
}

impl RecentFacts {
    fn any(&self) -> bool {
        self.file_mins.is_some() || self.session_mins.is_some()
    }
}

fn session_label(agent: Option<&str>) -> &'static str {
    match agent {
        Some("claude") => "Claude",
        Some("codex") => "Codex",
        Some("cursor") => "Cursor",
        Some("copilot") => "Copilot",
        Some("aider") => "Aider",
        _ => "AI agent",
    }
}

fn recent_facts(item: &Item, owner_newest: Option<i64>, now_unix: i64) -> RecentFacts {
    let file_mtime = [item.newest_file_mtime_unix, owner_newest]
        .into_iter()
        .flatten()
        .max();
    RecentFacts {
        file_mins: file_mtime
            .filter(|mtime| is_recent(*mtime, now_unix))
            .map(|mtime| minutes_ago(mtime, now_unix)),
        session_mins: item
            .agent_session_mtime_unix
            .filter(|mtime| is_recent(*mtime, now_unix))
            .map(|mtime| minutes_ago(mtime, now_unix)),
        session_label: item
            .agent_session_mtime_unix
            .map(|_| session_label(item.agent_session_agent.as_deref())),
    }
}

/// Classify every item in place. Owner = longest enclosing worktree path.
/// Idempotent-ish: stale Phase-2 placeholder reasons/evidence are replaced.
pub fn classify_items(items: &mut [Item], ctx: &ClassifyContext) {
    // Owners carry their newest-file mtime and matched-session
    // mtime so a build dir inherits its project's recent
    // activity (an agent active in the worktree is active for
    // its build output too).
    struct OwnerEntry {
        path: PathBuf,
        gate: OwnerGate,
        newest_file_mtime_unix: Option<i64>,
        session_mtime_unix: Option<i64>,
        session_agent: Option<String>,
    }
    let owners: Vec<OwnerEntry> = items
        .iter()
        .filter(|i| i.category == Category::Worktree)
        .map(|i| OwnerEntry {
            path: PathBuf::from(&i.path_or_ref),
            gate: owner_gate(i),
            newest_file_mtime_unix: i.newest_file_mtime_unix,
            session_mtime_unix: i.agent_session_mtime_unix,
            session_agent: i.agent_session_agent.clone(),
        })
        .collect();

    for item in items.iter_mut() {
        let owner_entry = if is_regenerable(item.category) {
            item.fs_path().and_then(|path| {
                owners
                    .iter()
                    .filter(|o| path.starts_with(&o.path) && path != o.path.as_path())
                    .max_by_key(|o| o.path.components().count())
            })
        } else {
            None
        };
        let owner = owner_entry.map(|o| o.gate);
        let owner_newest = owner_entry.and_then(|o| o.newest_file_mtime_unix);
        // Carry owner activity on the item itself (H1) so
        // check_first_offered / D5 offering sees it, not only
        // this classification pass.
        item.owner_newest_file_mtime_unix = owner_newest;
        // Inherit the owning worktree's matched session when it
        // is newer than the item's own (discovery usually
        // attaches it to both; executor pseudo-owners carry it).
        if let Some(mtime) = owner_entry.and_then(|o| o.session_mtime_unix) {
            if item.agent_session_mtime_unix.is_none_or(|cur| mtime > cur) {
                item.agent_session_mtime_unix = Some(mtime);
                item.agent_session_agent = owner_entry.and_then(|o| o.session_agent.clone());
            }
        }
        let recent = recent_facts(item, owner_newest, ctx.now_unix);
        let signals = Signals {
            category: item.category,
            process: process_signal(item),
            owner,
            age: age_signal(item, ctx),
            existing: item.verdict,
            volume_not_proven_anonymous: is_volume_not_proven_anonymous(item),
            recent_activity: recent.any(),
        };
        let verdict = decide(&signals, ctx.recent_activity_blocks_remove);
        let d7_downgraded = ctx.recent_activity_blocks_remove
            && recent.any()
            && decide(&signals, false) == Verdict::Remove
            && verdict == Verdict::NeedsDecision;

        // Drop stale placeholder text from earlier phases, and
        // stale recent-activity text (recomputed fresh below so
        // re-classification never duplicates or contradicts).
        item.reasons.retain(|r| {
            !r.contains("classification is Phase 3")
                && !r.contains("await Phase 3")
                && !r.contains("recent activity: newest file")
                && !r.contains("was active in this project")
                && !r.contains("recent_activity_blocks_remove")
        });
        item.evidence.retain(|e| {
            e.name != "safety"
                && e.name != "age"
                && e.name != "classifier"
                && e.name != "recent-activity"
                && e.name != "agent-session"
        });

        explain(item, &signals, ctx, verdict, &recent, d7_downgraded);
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
fn explain(
    item: &mut Item,
    s: &Signals,
    ctx: &ClassifyContext,
    verdict: Verdict,
    recent: &RecentFacts,
    d7_downgraded: bool,
) {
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
        let (status, detail) = match owner {
            OwnerGate::RemoveWorktree => (
                "pass",
                "owning linked worktree proven clean+merged+pushed (REMOVE)",
            ),
            OwnerGate::MainClean => (
                "pass",
                "owning main worktree proven clean, no ignored files of value;                  build dirs eligible on age+process proof",
            ),
            OwnerGate::Keep => ("fail", "owning worktree is dirty / KEEP-ACTIVE"),
            OwnerGate::Needs => (
                "unknown",
                "owning worktree has ignored files or unproven state",
            ),
        };
        item.evidence.push(Evidence {
            name: "owner-worktree".into(),
            status: status.into(),
            detail: detail.into(),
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
            if s.volume_not_proven_anonymous {
                Some(
                    "Docker volume not proven anonymous (needs the                      com.docker.volume.anonymous label and a lowercase 64-hex                      name) — never an auto-remove candidate"
                        .to_string(),
                )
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
            (Verdict::Remove, Some(OwnerGate::RemoveWorktree), _, _) => {
                "regenerable directory inside a worktree proven clean+merged+pushed".to_string()
            }
            (Verdict::Remove, Some(OwnerGate::MainClean), AgeSignal::Old(days), _) => format!(
                "regenerable directory in a clean main worktree, {days}d old, no process inside"
            ),
            (Verdict::Remove, None, AgeSignal::Old(days), _) => format!(
                "regenerable directory, {days}d old, no process inside, no active owner"
            ),
            (Verdict::KeepActive, Some(OwnerGate::Keep), _, _) => {
                "owning worktree is dirty / KEEP-ACTIVE — build output inherits that caution"
                    .to_string()
            }
            (Verdict::KeepActive, _, _, ProcessSignal::Fail) => {
                "process running inside this item".to_string()
            }
            (Verdict::KeepActive, _, AgeSignal::Recent(days), _) => {
                format!("regenerable but only {days}d old (< min_age_days {})", ctx.min_age_days)
            }
            (Verdict::NeedsDecision, Some(OwnerGate::Needs), _, _) => {
                "owning worktree has ignored files or unproven state — decision needed first"
                    .to_string()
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

    // Phase 7 recent-activity evidence + plain reasons. Shown
    // whether D7 is on or off; the wording states which, so
    // evidence-only never reads as a verdict input and a D7
    // downgrade never reads as unexplained.
    let d7_suffix = if d7_downgraded {
        "; downgraded from Safe to clean to Check first because \
         recent_activity_blocks_remove is on"
    } else if ctx.recent_activity_blocks_remove {
        "; recent_activity_blocks_remove is on"
    } else {
        " (evidence only; recent_activity_blocks_remove is off, verdict unchanged)"
    };
    match item.newest_file_mtime_unix {
        Some(mtime) if is_recent(mtime, ctx.now_unix) => {
            let mins = minutes_ago(mtime, ctx.now_unix);
            item.evidence.push(Evidence::fail(
                "recent-activity",
                format!("newest file modified {mins}m ago — possible active agent{d7_suffix}"),
            ));
        }
        Some(mtime) => {
            let hours = ((ctx.now_unix - mtime).max(0)) / 3600;
            // M3: neutral/unknown, never a pass — seeing no
            // recent change does not prove inactivity.
            item.evidence.push(Evidence::unknown(
                "recent-activity",
                format!(
                    "newest file seen modified {hours}h ago; no recent change was \
                     seen, but that does not prove nobody is working here"
                ),
            ));
        }
        None if item.category == Category::Worktree => {
            item.evidence.push(Evidence::unknown(
                "recent-activity",
                "no file mtimes available (bare/missing/empty)",
            ));
        }
        None => {}
    }
    if let Some(mins) = recent.file_mins {
        // Owner-inherited file activity has no item-level mtime;
        // the reason still names the project-level fact.
        if item
            .newest_file_mtime_unix
            .is_none_or(|mtime| !is_recent(mtime, ctx.now_unix))
        {
            item.evidence.push(Evidence::fail(
                "recent-activity",
                format!(
                    "newest file in the owning project modified {mins}m ago — \
                     possible active agent{d7_suffix}"
                ),
            ));
        }
        let reason = format!(
            "recent activity: newest file modified {mins}m ago — possible \
             active agent{d7_suffix}"
        );
        if !item.reasons.contains(&reason) {
            item.reasons.push(reason);
        }
    }
    if let Some(mtime) = item.agent_session_mtime_unix {
        let label = recent.session_label.unwrap_or("AI agent");
        if is_recent(mtime, ctx.now_unix) {
            let mins = minutes_ago(mtime, ctx.now_unix);
            item.evidence.push(Evidence::fail(
                "agent-session",
                format!(
                    "{label} session files for this project changed {mins}m ago \
                     (names/times only; contents never read){d7_suffix}"
                ),
            ));
            let reason = format!(
                "{label} was active in this project {mins} minute(s) ago \
                 (session file times only; contents never read){d7_suffix}"
            );
            if !item.reasons.contains(&reason) {
                item.reasons.push(reason);
            }
        } else {
            let hours = ((ctx.now_unix - mtime).max(0)) / 3600;
            item.evidence.push(Evidence::unknown(
                "agent-session",
                format!(
                    "{label} session files for this project last changed {hours}h \
                     ago (names/times only; contents never read); no recent session \
                     activity was seen, but that does not prove nobody is working here"
                ),
            ));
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
            recent_activity_blocks_remove: false,
        }
    }

    fn ctx_d7() -> ClassifyContext {
        ClassifyContext {
            recent_activity_blocks_remove: true,
            ..ctx()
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
    fn main_worktree_build_dirs_age_and_clean_gate() {
        // P2-8: main worktree verdict is KEEP-ACTIVE (never a removal
        // candidate), but its build dirs follow clean+ignored+age.
        let main_wt = |clean: &str, ignored: &str| {
            let mut wt = Item::new(
                "worktree:/y/proj".into(),
                Category::Worktree,
                "/y/proj".into(),
            );
            wt.verdict = Verdict::KeepActive;
            wt.counts_toward_totals = false;
            wt.evidence.push(Evidence::pass("process", "none"));
            wt.evidence.push(Evidence::pass("worktree-kind", "main"));
            wt.evidence.push(Evidence {
                name: "clean".into(),
                status: clean.into(),
                detail: String::new(),
            });
            wt.evidence.push(Evidence {
                name: "ignored-files".into(),
                status: ignored.into(),
                detail: String::new(),
            });
            wt
        };
        for (clean, ignored, age, want) in [
            ("pass", "pass", Some(90), Verdict::Remove),
            ("pass", "pass", Some(1), Verdict::KeepActive),
            ("pass", "pass", None, Verdict::NeedsDecision),
            ("fail", "pass", Some(90), Verdict::KeepActive),
            ("pass", "fail", Some(90), Verdict::NeedsDecision),
            ("unknown", "pass", Some(90), Verdict::NeedsDecision),
            ("pass", "unknown", Some(90), Verdict::NeedsDecision),
        ] {
            let nm = fs_item(Category::NodeModules, "/y/proj/node_modules", age, "pass");
            let mut items = vec![main_wt(clean, ignored), nm];
            classify_items(&mut items, &ctx());
            assert_eq!(
                items[1].verdict, want,
                "clean={clean} ignored={ignored} age={age:?}"
            );
            assert_eq!(items[0].verdict, Verdict::KeepActive, "main never REMOVE");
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
        anon.evidence.push(Evidence::pass(
            "docker-volume-anonymous",
            "com.docker.volume.anonymous label present and lowercase 64-hex name",
        ));
        // Same lowercase-hex shape without the label (hand-named or
        // pre-23): adapter bug claiming REMOVE is still downgraded.
        let mut unlabelled = Item::new(
            format!("docker:volume:{}", "b".repeat(64)),
            Category::DockerVolume,
            format!("docker:volume:{}", "b".repeat(64)),
        );
        unlabelled.verdict = Verdict::Remove;
        unlabelled.reclaimable_bytes = Some(900);
        unlabelled.allocated_bytes = 900;
        let mut items = vec![named, anon, unlabelled];
        classify_items(&mut items, &ctx());
        assert_eq!(items[0].verdict, Verdict::NeedsDecision);
        assert_eq!(items[0].reclaimable_bytes, None);
        assert_eq!(items[1].verdict, Verdict::Remove);
        assert_eq!(items[1].reclaimable_bytes, Some(700));
        assert_eq!(items[2].verdict, Verdict::NeedsDecision);
        assert_eq!(items[2].reclaimable_bytes, None);
    }

    #[test]
    fn d7_recent_activity_evidence_only_by_default_downgrades_when_on() {
        // Build dir proven REMOVE by age+process, but a file
        // inside changed 10m ago and Claude was active in the
        // project 5m ago.
        let recent_item = || {
            let mut item = fs_item(Category::NodeModules, "/y/a/node_modules", Some(90), "pass");
            item.newest_file_mtime_unix = Some(NOW - 600);
            item.agent_session_agent = Some("claude".into());
            item.agent_session_mtime_unix = Some(NOW - 300);
            item
        };
        // D7 off (default): evidence only, verdict unchanged.
        let mut items = vec![recent_item()];
        classify_items(&mut items, &ctx());
        assert_eq!(items[0].verdict, Verdict::Remove);
        assert!(items[0]
            .reasons
            .iter()
            .any(|r| r.contains("Claude was active in this project 5 minute(s) ago")));
        assert!(items[0].reasons.iter().any(|r| r.contains("evidence only")));
        assert!(items[0]
            .evidence
            .iter()
            .any(|e| e.name == "agent-session" && e.status == "fail"));
        // D7 on: downgrade to Check first, reclaimable cleared.
        let mut items = vec![recent_item()];
        classify_items(&mut items, &ctx_d7());
        assert_eq!(items[0].verdict, Verdict::NeedsDecision);
        assert_eq!(items[0].reclaimable_bytes, None);
        assert!(items[0]
            .reasons
            .iter()
            .any(|r| r.contains("downgraded from Safe to clean to Check first")));
        // Exactly 60m old is not recent; future mtime is.
        for (mtime, want) in [
            (NOW - 3600, Verdict::Remove),
            (NOW - 3599, Verdict::NeedsDecision),
            (NOW + 600, Verdict::NeedsDecision),
        ] {
            let mut item = fs_item(Category::PackageCache, "/y/.npm", Some(90), "pass");
            item.newest_file_mtime_unix = Some(mtime);
            let mut items = vec![item];
            classify_items(&mut items, &ctx_d7());
            assert_eq!(items[0].verdict, want, "mtime={mtime}");
        }
        // Worktree REMOVE downgrades under D7; Docker does not
        // (no filesystem recent signal exists for it).
        let mut wt = Item::new(
            "worktree:/y/proj".into(),
            Category::Worktree,
            "/y/proj".into(),
        );
        wt.verdict = Verdict::Remove;
        wt.counts_toward_totals = false;
        wt.evidence.push(Evidence::pass("process", "none"));
        wt.newest_file_mtime_unix = Some(NOW - 60);
        let mut items = vec![wt];
        classify_items(&mut items, &ctx_d7());
        assert_eq!(items[0].verdict, Verdict::NeedsDecision);
        // Owner-inherited: build dir itself quiet, owning
        // worktree recently active => build dir downgrades too.
        let mut wt = Item::new(
            "worktree:/y/proj".into(),
            Category::Worktree,
            "/y/proj".into(),
        );
        wt.verdict = Verdict::Remove;
        wt.counts_toward_totals = false;
        wt.evidence.push(Evidence::pass("process", "none"));
        wt.agent_session_agent = Some("cursor".into());
        wt.agent_session_mtime_unix = Some(NOW - 120);
        let nm = fs_item(
            Category::NodeModules,
            "/y/proj/node_modules",
            Some(1),
            "pass",
        );
        let mut items = vec![wt, nm];
        classify_items(&mut items, &ctx_d7());
        assert_eq!(items[1].verdict, Verdict::NeedsDecision);
        assert!(items[1]
            .reasons
            .iter()
            .any(|r| r.contains("Cursor was active in this project")));
        // Re-classification does not duplicate recent reasons.
        let recent_reasons = |item: &Item| {
            item.reasons
                .iter()
                .filter(|r| r.contains("recent_activity_blocks_remove"))
                .count()
        };
        let before = recent_reasons(&items[1]);
        classify_items(&mut items, &ctx_d7());
        assert_eq!(recent_reasons(&items[1]), before);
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
            Some(OwnerGate::RemoveWorktree),
            Some(OwnerGate::MainClean),
            Some(OwnerGate::Needs),
            Some(OwnerGate::Keep),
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
                volume_not_proven_anonymous: next() % 2 == 0,
                recent_activity: next() % 2 == 0,
            };
            let recent_blocks = next() % 2 == 0;
            // D7 property: flag on + proven recent activity =>
            // never REMOVE outside Docker (which has no such
            // signal); flag off => verdict identical to base.
            if recent_blocks
                && s.recent_activity
                && !matches!(
                    s.category,
                    Category::DockerImage
                        | Category::DockerContainer
                        | Category::DockerVolume
                        | Category::DockerBuildCache
                )
            {
                assert_ne!(decide(&s, true), Verdict::Remove, "{s:?}");
            }
            assert_eq!(decide(&s, false), decide_base(&s), "{s:?}");
            let verdict = decide(&s, recent_blocks);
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
                assert!(!s.volume_not_proven_anonymous, "{s:?}");
            }
            if is_regenerable(s.category) {
                assert_eq!(s.process, ProcessSignal::Pass, "{s:?}");
                match s.owner {
                    Some(OwnerGate::RemoveWorktree) => {}
                    Some(OwnerGate::MainClean) | None => {
                        assert!(matches!(s.age, AgeSignal::Old(_)), "{s:?}")
                    }
                    Some(other) => panic!("REMOVE under owner gate {other:?}: {s:?}"),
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

    #[test]
    fn owner_newest_carried_on_item_and_old_activity_is_neutral() {
        // H1: owner newest-file lands on the build-dir item.
        let mut wt = Item::new(
            "worktree:/y/proj".into(),
            Category::Worktree,
            "/y/proj".into(),
        );
        wt.verdict = Verdict::Remove;
        wt.counts_toward_totals = false;
        wt.evidence.push(Evidence::pass("process", "none"));
        wt.newest_file_mtime_unix = Some(NOW - 120);
        let nm = fs_item(
            Category::NodeModules,
            "/y/proj/node_modules",
            Some(90),
            "pass",
        );
        let mut items = vec![wt, nm];
        classify_items(&mut items, &ctx_d7());
        assert_eq!(items[1].owner_newest_file_mtime_unix, Some(NOW - 120));
        assert_eq!(items[1].verdict, Verdict::NeedsDecision);
        // M3: old newest/session evidence is unknown/neutral,
        // never a pass, and says so.
        let mut old = fs_item(Category::PackageCache, "/y/.npm", Some(90), "pass");
        old.newest_file_mtime_unix = Some(NOW - 7200);
        old.agent_session_agent = Some("claude".into());
        old.agent_session_mtime_unix = Some(NOW - 7200);
        let mut items = vec![old];
        classify_items(&mut items, &ctx());
        for name in ["recent-activity", "agent-session"] {
            let ev = items[0].evidence.iter().find(|e| e.name == name).unwrap();
            assert_eq!(ev.status, "unknown", "{name}: {}", ev.detail);
            assert!(
                ev.detail.contains("does not prove nobody is working here"),
                "{name}: {}",
                ev.detail
            );
        }
    }
}
