//! Discovery (Phase 2): find the dev yard and account for it as Items.
//!
//! Sources, all read-only:
//! - **Configured roots** (project folders): scanned once; outermost known
//!   heavy dirs (`node_modules`, `target`, `.git`, …) become leaf items,
//!   the remainder becomes per-project `other` items, so category totals
//!   sum exactly to the scan totals without double-counting. Git repos
//!   found under roots also contribute worktree items (containers — their
//!   bytes are already counted via the leaf items).
//! - **Known locations** per OS: agent state folders, package caches,
//!   Playwright browsers, `act` cache. Existence-checked; missing ones are
//!   skipped silently. Contents are only ever *measured* — transcript or
//!   `.env` contents are never read.
//! - **Docker** (optional): Spike 2 report mapped to items; an unreachable
//!   daemon is recorded as an error note, not a failure.
//!
//! Overlapping sources are deduplicated by canonical path so a cache
//! inside a scanned root is never counted twice.

use crate::agent_activity::attach_agent_activity;
use crate::category::Category;
use crate::classifier::{classify_items, ClassifyContext};
use crate::config::{Config, OsKind};
use crate::docker::docker_report;
use crate::git::worktrees_report;
use crate::item::{
    category_totals, items_from_docker, items_from_worktrees, Evidence, Item, ItemCategoryTotal,
    Verdict,
};
use crate::process::{apply_with_snapshot, process_cwds, ProcessSnapshot};
use crate::scan::{scan, ScanOptions};
use serde::Serialize;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Instant, UNIX_EPOCH};

#[derive(Debug, Clone)]
pub struct DiscoveryOptions {
    /// Home directory to resolve known locations against (injectable).
    pub home: PathBuf,
    pub os: OsKind,
    pub config: Config,
    /// Also query Docker (unreachable daemon ⇒ error note, not failure).
    pub include_docker: bool,
    pub docker_top_n: usize,
    /// Process snapshot override; `None` = fresh snapshot. Honoured
    /// only under the `test-seams` feature (P2-6) — production
    /// callers cannot inject a fake complete snapshot. A partial
    /// snapshot downgrades REMOVE to Check-first (P2-5).
    pub process_snapshot: Option<Result<ProcessSnapshot, String>>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct DiscoveryTotals {
    pub items: u64,
    pub apparent_bytes: u64,
    pub allocated_bytes: u64,
    /// Sum of reclaimable estimates (REMOVE items only). Estimate.
    pub reclaimable_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiscoveryReport {
    pub items: Vec<Item>,
    pub category_totals: Vec<ItemCategoryTotal>,
    pub totals: DiscoveryTotals,
    pub roots_scanned: Vec<String>,
    /// Non-fatal problems (missing root, Docker unreachable, …).
    pub errors: Vec<String>,
    pub notes: Vec<String>,
    pub elapsed_ms: u64,
}

/// A known location candidate for this OS (may not exist).
#[derive(Debug, Clone)]
pub struct KnownLocation {
    pub path: PathBuf,
    pub category: Category,
    pub agent: Option<&'static str>,
    pub label: &'static str,
    /// Config toggle group: "agent_state" | "package_caches" | "local_ci".
    pub group: &'static str,
}

fn loc(
    path: PathBuf,
    category: Category,
    agent: Option<&'static str>,
    label: &'static str,
    group: &'static str,
) -> KnownLocation {
    KnownLocation {
        path,
        category,
        agent,
        label,
        group,
    }
}

/// Known agent/cache/act locations for `os` under `home`.
/// Windows/macOS layouts are best-effort documented paths (Phase 7
/// validates Windows); Linux paths are implemented and tested.
pub fn known_locations(home: &Path, os: OsKind) -> Vec<KnownLocation> {
    let h = |parts: &[&str]| {
        let mut p = home.to_path_buf();
        for part in parts {
            p.push(part);
        }
        p
    };
    let mut out = vec![
        loc(
            h(&[".claude"]),
            Category::AgentState,
            Some("claude"),
            "Claude state",
            "agent_state",
        ),
        loc(
            h(&[".codex"]),
            Category::AgentState,
            Some("codex"),
            "Codex state",
            "agent_state",
        ),
        loc(
            h(&[".cursor"]),
            Category::AgentState,
            Some("cursor"),
            "Cursor state",
            "agent_state",
        ),
        loc(
            h(&[".aider"]),
            Category::AgentState,
            Some("aider"),
            "Aider state",
            "agent_state",
        ),
        loc(
            h(&[".continue"]),
            Category::AgentState,
            Some("continue"),
            "Continue state",
            "agent_state",
        ),
        loc(
            h(&[".windsurf"]),
            Category::AgentState,
            Some("windsurf"),
            "Windsurf state",
            "agent_state",
        ),
        loc(
            h(&[".gemini"]),
            Category::AgentState,
            Some("gemini"),
            "Gemini state",
            "agent_state",
        ),
        loc(
            h(&[".codeium"]),
            Category::AgentState,
            Some("codeium"),
            "Codeium state",
            "agent_state",
        ),
        loc(
            h(&[".github-copilot"]),
            Category::AgentState,
            Some("copilot"),
            "Copilot state",
            "agent_state",
        ),
        loc(
            h(&[".npm"]),
            Category::PackageCache,
            None,
            "npm cache",
            "package_caches",
        ),
        loc(
            h(&[".pnpm-store"]),
            Category::PackageCache,
            None,
            "pnpm store",
            "package_caches",
        ),
        loc(
            h(&[".cargo", "registry"]),
            Category::PackageCache,
            None,
            "cargo registry",
            "package_caches",
        ),
        loc(
            h(&[".act"]),
            Category::LocalCiCache,
            None,
            "act cache",
            "local_ci",
        ),
    ];
    match os {
        OsKind::Linux => out.extend([
            loc(
                h(&[".config", "Cursor"]),
                Category::AgentState,
                Some("cursor"),
                "Cursor config",
                "agent_state",
            ),
            loc(
                h(&[
                    ".config",
                    "Code",
                    "User",
                    "globalStorage",
                    "github.copilot-chat",
                ]),
                Category::AgentState,
                Some("copilot"),
                "Copilot Chat state",
                "agent_state",
            ),
            loc(
                h(&[".config", "github-copilot"]),
                Category::AgentState,
                Some("copilot"),
                "Copilot state",
                "agent_state",
            ),
            loc(
                h(&[".local", "share", "pnpm", "store"]),
                Category::PackageCache,
                None,
                "pnpm store",
                "package_caches",
            ),
            loc(
                h(&[".cache", "uv"]),
                Category::PackageCache,
                None,
                "uv cache",
                "package_caches",
            ),
            loc(
                h(&[".cache", "ms-playwright"]),
                Category::PackageCache,
                None,
                "Playwright browsers",
                "package_caches",
            ),
            loc(
                h(&[".cache", "yarn"]),
                Category::PackageCache,
                None,
                "yarn cache",
                "package_caches",
            ),
            loc(
                h(&[".cache", "act"]),
                Category::LocalCiCache,
                None,
                "act cache",
                "local_ci",
            ),
        ]),
        OsKind::MacOs => out.extend([
            loc(
                h(&["Library", "Application Support", "Cursor"]),
                Category::AgentState,
                Some("cursor"),
                "Cursor config",
                "agent_state",
            ),
            loc(
                h(&[
                    "Library",
                    "Application Support",
                    "Code",
                    "User",
                    "globalStorage",
                    "github.copilot-chat",
                ]),
                Category::AgentState,
                Some("copilot"),
                "Copilot Chat state",
                "agent_state",
            ),
            loc(
                h(&["Library", "pnpm", "store"]),
                Category::PackageCache,
                None,
                "pnpm store",
                "package_caches",
            ),
            loc(
                h(&[".cache", "uv"]),
                Category::PackageCache,
                None,
                "uv cache",
                "package_caches",
            ),
            loc(
                h(&["Library", "Caches", "ms-playwright"]),
                Category::PackageCache,
                None,
                "Playwright browsers",
                "package_caches",
            ),
            loc(
                h(&[".cache", "act"]),
                Category::LocalCiCache,
                None,
                "act cache",
                "local_ci",
            ),
        ]),
        OsKind::Windows => out.extend([
            // %USERPROFILE%\.claude etc. covered above; %APPDATA%/%LOCALAPPDATA%
            // approximated from the profile path until Phase 7.
            loc(
                h(&["AppData", "Roaming", "Cursor"]),
                Category::AgentState,
                Some("cursor"),
                "Cursor config",
                "agent_state",
            ),
            loc(
                h(&[
                    "AppData",
                    "Roaming",
                    "Code",
                    "User",
                    "globalStorage",
                    "github.copilot-chat",
                ]),
                Category::AgentState,
                Some("copilot"),
                "Copilot Chat state",
                "agent_state",
            ),
            loc(
                h(&["AppData", "Local", "npm-cache"]),
                Category::PackageCache,
                None,
                "npm cache",
                "package_caches",
            ),
            loc(
                h(&["AppData", "Local", "pnpm", "store"]),
                Category::PackageCache,
                None,
                "pnpm store",
                "package_caches",
            ),
            loc(
                h(&["AppData", "Local", "uv", "cache"]),
                Category::PackageCache,
                None,
                "uv cache",
                "package_caches",
            ),
            loc(
                h(&["AppData", "Local", "ms-playwright"]),
                Category::PackageCache,
                None,
                "Playwright browsers",
                "package_caches",
            ),
            loc(
                h(&["AppData", "Local", "act"]),
                Category::LocalCiCache,
                None,
                "act cache",
                "local_ci",
            ),
            loc(
                h(&[".cache", "act"]),
                Category::LocalCiCache,
                None,
                "act cache",
                "local_ci",
            ),
        ]),
    }
    out
}

fn expand_home(path: &Path, home: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if text == "~" {
        home.to_path_buf()
    } else if let Some(rest) = text.strip_prefix("~/").or_else(|| text.strip_prefix("~\\")) {
        home.join(rest)
    } else {
        path.to_path_buf()
    }
}

fn dir_mtime_unix(path: &Path) -> Option<i64> {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
}

fn agent_hint_for_dir(name: &str) -> Option<&'static str> {
    match name {
        ".claude" => Some("claude"),
        ".codex" => Some("codex"),
        ".cursor" => Some("cursor"),
        ".copilot" | ".github-copilot" | "github-copilot" | "github.copilot-chat" => {
            Some("copilot")
        }
        ".aider" => Some("aider"),
        ".continue" => Some("continue"),
        ".windsurf" => Some("windsurf"),
        ".gemini" => Some("gemini"),
        ".codeium" => Some("codeium"),
        _ => None,
    }
}

/// Run discovery. Read-only; never fails as a whole — per-source problems
/// land in `errors`.
pub fn discover(options: &DiscoveryOptions) -> DiscoveryReport {
    let started = Instant::now();
    let config = &options.config;
    let mut items: Vec<Item> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let mut roots_scanned: Vec<String> = Vec::new();
    let mut scanned: Vec<PathBuf> = Vec::new(); // canonical, for overlap dedup
    if options.os == OsKind::Windows {
        // In-app vhdx caveat (Phase 7): shown on Dashboard scan notes.
        notes.push(
            "WSL2/Docker Desktop store data in a virtual disk (vhdx) that does not shrink when files are deleted inside it — reclaiming there frees space inside the VM, not immediately on the host drive. Compaction is a separate, guided step: see Settings, Docker / Linux disk file (or tidyard vhdx)."
                .to_string(),
        );
    }
    let mut seen_worktree_ids: HashSet<String> = HashSet::new();

    let scan_options = ScanOptions {
        top_n: 10_000,
        threads: 0,
        stay_on_device: config.stay_on_device,
        include_top_files: false,
    };

    let overlaps = |scanned: &[PathBuf], path: &Path| {
        scanned
            .iter()
            .any(|s| path.starts_with(s) || s.starts_with(path))
    };

    // ---- configured project roots -------------------------------------
    if config.categories.projects {
        for root in &config.roots {
            let root = expand_home(root, &options.home);
            let canonical = match root.canonicalize() {
                Ok(c) if c.is_dir() => c,
                _ => {
                    errors.push(format!(
                        "configured root missing/not a directory: {}",
                        root.display()
                    ));
                    continue;
                }
            };
            if overlaps(&scanned, &canonical) {
                notes.push(format!("skipped overlapping root {}", canonical.display()));
                continue;
            }
            let report = match scan(&canonical, &scan_options) {
                Ok(r) => r,
                Err(e) => {
                    errors.push(format!("scan {}: {e}", canonical.display()));
                    continue;
                }
            };
            scanned.push(canonical.clone());
            roots_scanned.push(canonical.display().to_string());
            let root_name = canonical
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("root")
                .to_string();

            // Outermost categorized dirs become leaf items.
            let mut leaves: Vec<(PathBuf, Category, u64, u64, Option<i64>)> = Vec::new();
            for dir in &report.top_dirs {
                let Some(name) = dir.path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                let Some(cat) = Category::from_dir_name(name) else {
                    continue;
                };
                if leaves.iter().any(|(p, ..)| dir.path.starts_with(p)) {
                    continue; // nested inside an outer categorized dir
                }
                leaves.push((
                    dir.path.clone(),
                    cat,
                    dir.apparent_bytes,
                    dir.allocated_bytes,
                    dir.newest_file_mtime_unix,
                ));
            }
            // Root itself is a known heavy dir: one item for the whole root.
            let root_cat = canonical
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(Category::from_dir_name);
            if let Some(cat) = root_cat {
                leaves.clear();
                leaves.push((
                    canonical.clone(),
                    cat,
                    report.totals.apparent_bytes,
                    report.totals.allocated_bytes,
                    report.totals.newest_file_mtime_unix,
                ));
            }

            let mut leaf_apparent = 0u64;
            let mut leaf_allocated = 0u64;
            for (path, cat, apparent, allocated, newest) in &leaves {
                leaf_apparent += apparent;
                leaf_allocated += allocated;
                let rel = path.strip_prefix(&canonical).unwrap_or(path);
                let project = rel
                    .components()
                    .next()
                    .and_then(|c| c.as_os_str().to_str())
                    .filter(|_| rel.components().count() > 1)
                    .map(str::to_string)
                    .unwrap_or_else(|| root_name.clone());
                let mut item = Item::new(
                    format!("fs:{}", path.display()),
                    *cat,
                    path.display().to_string(),
                );
                item.project = Some(project);
                item.agent = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .and_then(agent_hint_for_dir)
                    .map(str::to_string);
                item.apparent_bytes = *apparent;
                item.allocated_bytes = *allocated;
                item.last_used_at_unix = dir_mtime_unix(path);
                item.newest_file_mtime_unix = *newest;
                item.reasons.push(
                    "category accounting only — safety classification is Phase 3".to_string(),
                );
                item.evidence.push(Evidence::unknown(
                    "safety",
                    "not classified yet (category label only)",
                ));
                items.push(item);
            }

            // Residual "other": per immediate child where possible, so
            // project hints stay meaningful; totals still sum exactly.
            let mut accounted_apparent = leaf_apparent;
            let mut accounted_allocated = leaf_allocated;
            for dir in report
                .top_dirs
                .iter()
                .filter(|d| d.path.parent() == Some(canonical.as_path()))
            {
                let child_leaves: Vec<_> = leaves
                    .iter()
                    .filter(|(p, ..)| p.starts_with(&dir.path))
                    .collect();
                let sub_apparent: u64 = child_leaves.iter().map(|l| l.2).sum();
                let sub_allocated: u64 = child_leaves.iter().map(|l| l.3).sum();
                let residual_apparent = dir.apparent_bytes.saturating_sub(sub_apparent);
                let residual_allocated = dir.allocated_bytes.saturating_sub(sub_allocated);
                if residual_apparent == 0 && residual_allocated == 0 {
                    continue;
                }
                accounted_apparent += residual_apparent;
                accounted_allocated += residual_allocated;
                let name = dir
                    .path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("other")
                    .to_string();
                // A child that is itself a leaf was fully accounted above.
                if leaves.iter().any(|(p, ..)| p == &dir.path) {
                    continue;
                }
                let mut item = Item::new(
                    format!("fs:{}#other", dir.path.display()),
                    Category::Other,
                    dir.path.display().to_string(),
                );
                item.project = Some(name);
                item.apparent_bytes = residual_apparent;
                item.allocated_bytes = residual_allocated;
                item.last_used_at_unix = dir_mtime_unix(&dir.path);
                item.newest_file_mtime_unix = dir.newest_file_mtime_unix;
                item.reasons
                    .push("project files outside known heavy directories".to_string());
                items.push(item);
            }
            // Root-level remainder (files directly in root, rounding).
            let rest_apparent = report
                .totals
                .apparent_bytes
                .saturating_sub(accounted_apparent);
            let rest_allocated = report
                .totals
                .allocated_bytes
                .saturating_sub(accounted_allocated);
            if rest_apparent > 0 || rest_allocated > 0 {
                let mut item = Item::new(
                    format!("fs:{}#other", canonical.display()),
                    Category::Other,
                    canonical.display().to_string(),
                );
                item.project = Some(root_name.clone());
                item.apparent_bytes = rest_apparent;
                item.allocated_bytes = rest_allocated;
                item.reasons
                    .push("files outside known heavy directories".to_string());
                items.push(item);
            }

            // Git repos under this root → worktree container items.
            let mut repos: Vec<PathBuf> = leaves
                .iter()
                .filter(|(_, cat, ..)| *cat == Category::Git)
                .filter_map(|(p, ..)| p.parent().map(|x| x.to_path_buf()))
                .collect();
            if canonical.join(".git").exists() && !repos.contains(&canonical) {
                repos.push(canonical.clone());
            }
            for repo in repos {
                match worktrees_report(&repo) {
                    Ok(wt) => {
                        for item in items_from_worktrees(&wt) {
                            if seen_worktree_ids.insert(item.id.clone()) {
                                items.push(item);
                            }
                        }
                    }
                    Err(e) => errors.push(format!("worktrees {}: {e}", repo.display())),
                }
            }
        }
    }

    // ---- known locations ----------------------------------------------
    for known in known_locations(&options.home, options.os) {
        let enabled = match known.group {
            "agent_state" => config.categories.agent_state,
            "package_caches" => config.categories.package_caches,
            "local_ci" => config.categories.local_ci,
            _ => true,
        };
        if !enabled || !known.path.is_dir() {
            continue;
        }
        let canonical = match known.path.canonicalize() {
            Ok(c) => c,
            Err(_) => continue,
        };
        if overlaps(&scanned, &canonical) {
            notes.push(format!(
                "skipped known location already covered by a root: {}",
                canonical.display()
            ));
            continue;
        }
        match scan(&canonical, &scan_options) {
            Ok(report) => {
                scanned.push(canonical.clone());
                roots_scanned.push(canonical.display().to_string());
                let mut item = Item::new(
                    format!("fs:{}", canonical.display()),
                    known.category,
                    canonical.display().to_string(),
                );
                item.agent = known.agent.map(str::to_string);
                item.apparent_bytes = report.totals.apparent_bytes;
                item.allocated_bytes = report.totals.allocated_bytes;
                item.last_used_at_unix = dir_mtime_unix(&canonical);
                item.newest_file_mtime_unix = report.totals.newest_file_mtime_unix;
                item.reasons.push(format!(
                    "{} — contents measured only, never read; classification is Phase 3",
                    known.label
                ));
                item.evidence.push(Evidence::unknown(
                    "safety",
                    "not classified yet (known location only)",
                ));
                items.push(item);
            }
            Err(e) => errors.push(format!("scan {}: {e}", canonical.display())),
        }
    }

    // ---- Docker ---------------------------------------------------------
    if options.include_docker && config.categories.docker {
        match docker_report(options.docker_top_n) {
            Ok(report) => {
                notes.push(format!(
                    "docker: {} (top {} items per type mapped; type totals in `tidyard docker`)",
                    report.endpoint, options.docker_top_n
                ));
                items.extend(items_from_docker(&report));
            }
            Err(e) => errors.push(format!("docker: {e}")),
        }
    }

    // ---- process check, classification, totals --------------------------
    #[cfg(feature = "test-seams")]
    let snapshot = options
        .process_snapshot
        .clone()
        .unwrap_or_else(process_cwds);
    #[cfg(not(feature = "test-seams"))]
    let snapshot = {
        let _ = &options.process_snapshot;
        process_cwds()
    };
    apply_with_snapshot(&mut items, snapshot);
    // Phase 7 session-file activity (names/mtimes only). The
    // agent_state toggle governs it too: turning agent state
    // off means Tidyard does not look at session folders at all.
    if config.categories.agent_state {
        let now_unix = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        notes.extend(attach_agent_activity(
            &mut items,
            &options.home,
            options.os,
            now_unix,
        ));
    }
    classify_items(&mut items, &ClassifyContext::from_config(config));
    items.sort_by_key(|i| std::cmp::Reverse(i.allocated_bytes));

    let totals = DiscoveryTotals {
        items: items.iter().filter(|i| i.counts_toward_totals).count() as u64,
        apparent_bytes: items
            .iter()
            .filter(|i| i.counts_toward_totals)
            .map(|i| i.apparent_bytes)
            .sum(),
        allocated_bytes: items
            .iter()
            .filter(|i| i.counts_toward_totals)
            .map(|i| i.allocated_bytes)
            .sum(),
        reclaimable_bytes: items
            .iter()
            .filter(|i| i.counts_toward_totals && i.verdict == Verdict::Remove)
            .map(|i| i.reclaimable_bytes.unwrap_or(0))
            .sum(),
    };

    DiscoveryReport {
        category_totals: category_totals(&items),
        items,
        totals,
        roots_scanned,
        errors,
        notes,
        elapsed_ms: started.elapsed().as_millis() as u64,
    }
}
