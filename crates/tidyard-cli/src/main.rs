//! Tidyard CLI — thin shell over `tidyard-core`. No logic lives here
//! beyond argument parsing and output formatting.

use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::process::ExitCode;
use tidyard_core::{
    apply_process_check, build_plan, classify_items, config_path, config_to_toml, discover,
    docker_report, home_dir, humanize, items_from_scan, load_config, scan, worktrees_report,
    ClassifyContext, DiscoveryOptions, DiscoveryReport, DockerReport, Item, OsKind, Plan,
    ScanOptions, WorktreesReport,
};

#[derive(Parser)]
#[command(
    name = "tidyard",
    version,
    about = "Tidy your dev yard — safe storage management for agentic coding",
    long_about = "Tidyard accounts for dev-machine storage (Docker, local CI, \
                  worktrees, caches) and, in later versions, reclaims only \
                  what it can prove safe. Scanning is always read-only."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Scan (read-only) and report where the space went.
    /// With a path: scan that directory. With --discover (or no path and
    /// roots configured): unified discovery over configured roots, known
    /// agent/cache locations and Docker, as one item list.
    Scan {
        /// Directory to scan (omit for discovery / current directory)
        path: Option<PathBuf>,
        /// Discover configured roots + known locations + Docker as items
        #[arg(long)]
        discover: bool,
        /// Config file (default: OS config dir; see `tidyard config path`)
        #[arg(long)]
        config: Option<PathBuf>,
        /// Skip Docker during discovery
        #[arg(long)]
        no_docker: bool,
        /// Emit the full report as JSON
        #[arg(long)]
        json: bool,
        /// How many top directories/files/items to list
        #[arg(long, default_value_t = 20)]
        top: usize,
        /// Walker threads (0 = automatic)
        #[arg(long, default_value_t = 0)]
        threads: usize,
    },
    /// Dry-run reclaim plan (read-only): classified items, ordered
    /// actions that WOULD run in v0.2, estimated bytes. Deletes nothing.
    Plan {
        /// Roots to discover (override config roots; omit to use config)
        roots: Vec<PathBuf>,
        /// Discover configured roots + known locations + Docker (default)
        #[arg(long)]
        discover: bool,
        /// Config file (default: OS config dir; see `tidyard config path`)
        #[arg(long)]
        config: Option<PathBuf>,
        /// Skip Docker during discovery
        #[arg(long)]
        no_docker: bool,
        /// Emit the plan as JSON
        #[arg(long)]
        json: bool,
        /// How many actions to list in human output
        #[arg(long, default_value_t = 50)]
        top: usize,
    },
    /// Show effective config or its file path
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Report Docker disk usage (read-only): images, containers,
    /// volumes and build cache, with reclaimable estimates and
    /// safety labels. Honours DOCKER_HOST.
    Docker {
        /// Emit the full report as JSON
        #[arg(long)]
        json: bool,
        /// How many top items per type to list
        #[arg(long, default_value_t = 20)]
        top: usize,
    },
    /// Classify a repo's git worktrees (read-only): REMOVE only when
    /// clean + merged + fully pushed + no ignored files of value.
    /// Never fetches; remote state is as of the last fetch.
    Worktrees {
        /// Any path inside the repo (defaults to current directory)
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Emit the full report as JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum ConfigAction {
    /// Print the effective config as TOML (defaults filled in)
    Show {
        /// Config file (default: OS config dir)
        #[arg(long)]
        config: Option<PathBuf>,
        /// Emit as JSON instead of TOML
        #[arg(long)]
        json: bool,
    },
    /// Print the config file path
    Path,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Command::Scan {
            path,
            discover: discover_flag,
            config: config_file,
            no_docker,
            json,
            top,
            threads,
        } => {
            // Discovery when asked, or when no path and roots are configured.
            let want_discovery = discover_flag || path.is_none();
            let loaded = if want_discovery || config_file.is_some() {
                match load_config(config_file.as_deref()) {
                    Ok(pair) => Some(pair),
                    Err(e) => {
                        eprintln!("error: {e}");
                        return ExitCode::FAILURE;
                    }
                }
            } else {
                None
            };
            let do_discovery = discover_flag
                || (path.is_none()
                    && loaded
                        .as_ref()
                        .map(|(c, _)| !c.roots.is_empty())
                        .unwrap_or(false));
            if do_discovery {
                if path.is_some() {
                    eprintln!("error: --discover uses configured roots; do not pass a path");
                    return ExitCode::FAILURE;
                }
                let (config, _path) = loaded.unwrap();
                let Some(home) = home_dir() else {
                    eprintln!("error: could not determine home directory (HOME/USERPROFILE unset)");
                    return ExitCode::FAILURE;
                };
                let report = discover(&DiscoveryOptions {
                    home,
                    os: OsKind::current(),
                    config,
                    include_docker: !no_docker,
                    docker_top_n: top,
                });
                if json {
                    match serde_json::to_string_pretty(&report) {
                        Ok(text) => println!("{text}"),
                        Err(e) => {
                            eprintln!("error: could not serialize report: {e}");
                            return ExitCode::FAILURE;
                        }
                    }
                } else {
                    print_discovery(&report, top);
                }
                return ExitCode::SUCCESS;
            }
            let path = path.unwrap_or_else(|| PathBuf::from("."));
            let stay_on_device = loaded
                .as_ref()
                .map(|(c, _)| c.stay_on_device)
                .unwrap_or(false);
            let options = ScanOptions {
                top_n: top,
                threads,
                stay_on_device,
            };
            match scan(&path, &options) {
                Ok(report) => {
                    let project = report
                        .root
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(str::to_string);
                    let mut items = items_from_scan(&report, project.as_deref());
                    apply_process_check(&mut items);
                    let min_age_days = loaded.as_ref().map(|(c, _)| c.min_age_days).unwrap_or(30);
                    classify_items(&mut items, &ClassifyContext::now(min_age_days));
                    if json {
                        // Spike-1 report shape + unified items.
                        let mut value = match serde_json::to_value(&report) {
                            Ok(v) => v,
                            Err(e) => {
                                eprintln!("error: could not serialize report: {e}");
                                return ExitCode::FAILURE;
                            }
                        };
                        value["items"] =
                            serde_json::to_value(&items).unwrap_or(serde_json::Value::Null);
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&value).unwrap_or_default()
                        );
                    } else {
                        print_human(&report, &items);
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        Command::Plan {
            roots,
            discover: _discover,
            config: config_file,
            no_docker,
            json,
            top,
        } => {
            let (mut config, _path) = match load_config(config_file.as_deref()) {
                Ok(pair) => pair,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::FAILURE;
                }
            };
            if !roots.is_empty() {
                config.roots = roots;
            }
            let Some(home) = home_dir() else {
                eprintln!("error: could not determine home directory (HOME/USERPROFILE unset)");
                return ExitCode::FAILURE;
            };
            let report = discover(&DiscoveryOptions {
                home,
                os: OsKind::current(),
                config,
                include_docker: !no_docker,
                docker_top_n: 50,
            });
            let now_unix = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            let plan = build_plan(&report.items, now_unix);
            if json {
                let value = serde_json::json!({
                    "plan": plan,
                    "roots_scanned": report.roots_scanned,
                    "errors": report.errors,
                    "notes": report.notes,
                });
                println!(
                    "{}",
                    serde_json::to_string_pretty(&value).unwrap_or_default()
                );
            } else {
                print_plan(&plan, &report, top);
            }
            ExitCode::SUCCESS
        }
        Command::Config { action } => match action {
            ConfigAction::Path => match config_path() {
                Ok(p) => {
                    println!("{}", p.display());
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            },
            ConfigAction::Show { config, json } => match load_config(config.as_deref()) {
                Ok((cfg, path)) => {
                    if json {
                        match serde_json::to_string_pretty(&cfg) {
                            Ok(text) => println!("{text}"),
                            Err(e) => {
                                eprintln!("error: could not serialize config: {e}");
                                return ExitCode::FAILURE;
                            }
                        }
                    } else {
                        println!("# effective config (file: {})", path.display());
                        match config_to_toml(&cfg) {
                            Ok(text) => print!("{text}"),
                            Err(e) => {
                                eprintln!("error: {e}");
                                return ExitCode::FAILURE;
                            }
                        }
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            },
        },
        Command::Worktrees { path, json } => match worktrees_report(&path) {
            Ok(report) => {
                if json {
                    match serde_json::to_string_pretty(&report) {
                        Ok(text) => println!("{text}"),
                        Err(e) => {
                            eprintln!("error: could not serialize report: {e}");
                            return ExitCode::FAILURE;
                        }
                    }
                } else {
                    print_worktrees(&report);
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Command::Docker { json, top } => match docker_report(top) {
            Ok(report) => {
                if json {
                    match serde_json::to_string_pretty(&report) {
                        Ok(text) => println!("{text}"),
                        Err(e) => {
                            eprintln!("error: could not serialize report: {e}");
                            return ExitCode::FAILURE;
                        }
                    }
                } else {
                    print_docker(&report);
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
    }
}

fn print_human(report: &tidyard_core::ScanReport, items: &[Item]) {
    let t = &report.totals;
    println!("Tidyard scan — {}", report.root.display());
    println!(
        "  {} files, {} dirs, {} symlinks, {} errors, in {} ms",
        t.files, t.dirs, t.symlinks, t.errors, report.elapsed_ms
    );
    println!(
        "  apparent {} · allocated {}",
        humanize(t.apparent_bytes),
        humanize(t.allocated_bytes)
    );

    if !report.categories.is_empty() {
        println!("\nBy category (allocated):");
        for c in &report.categories {
            let verdict = items
                .iter()
                .find(|i| i.category == c.category)
                .map(|i| i.verdict.label())
                .unwrap_or("NEEDS-DECISION");
            println!(
                "  {:>10}  {:>10} apparent  {:>8} files  [{:<14}] {}",
                humanize(c.allocated_bytes),
                humanize(c.apparent_bytes),
                c.files,
                verdict,
                c.label
            );
        }
    }

    if !report.top_dirs.is_empty() {
        println!("\nLargest directories (subtree allocated):");
        for d in &report.top_dirs {
            println!(
                "  {:>10}  {:>8} files  {}",
                humanize(d.allocated_bytes),
                d.files,
                d.path.display()
            );
        }
    }

    if !report.top_files.is_empty() {
        println!("\nLargest files (allocated):");
        for f in &report.top_files {
            println!(
                "  {:>10}  {}",
                humanize(f.allocated_bytes),
                f.path.display()
            );
        }
    }
}

fn print_docker(report: &DockerReport) {
    let daemon = &report.daemon;
    println!("Tidyard docker — {}", report.endpoint);
    println!(
        "  daemon {} (API {}, {}/{}) · {} ms · read-only, nothing deleted",
        daemon.version.as_deref().unwrap_or("?"),
        daemon.api_version.as_deref().unwrap_or("?"),
        daemon.os.as_deref().unwrap_or("?"),
        daemon.arch.as_deref().unwrap_or("?"),
        report.elapsed_ms
    );

    println!(
        "\n{:<14} {:>6} {:>7} {:>12} {:>14}",
        "TYPE", "TOTAL", "ACTIVE", "SIZE", "RECLAIMABLE*"
    );
    for (label, t) in [
        ("Images", &report.images),
        ("Containers", &report.containers),
        ("Volumes", &report.volumes),
        ("Build cache", &report.build_cache),
    ] {
        println!(
            "{:<14} {:>6} {:>7} {:>12} {:>14}",
            label,
            t.total,
            t.active,
            humanize(t.size_bytes),
            humanize(t.reclaimable_bytes)
        );
    }

    if !report.top_images.is_empty() {
        println!("\nLargest images (unique bytes):");
        for i in &report.top_images {
            let name = if i.dangling {
                "<dangling>".to_string()
            } else {
                i.tags.join(", ")
            };
            println!(
                "  {:>10} unique · {:>10} total  [{:<14}] {} — {}",
                humanize(i.unique_bytes),
                humanize(i.size_bytes),
                i.verdict.label(),
                name,
                i.reason
            );
        }
    }
    if !report.top_containers.is_empty() {
        println!("\nLargest containers (writable layer):");
        for c in &report.top_containers {
            println!(
                "  {:>10}  [{:<14}] {} ({}, {}) — {}",
                humanize(c.size_rw_bytes),
                c.verdict.label(),
                c.names.join(", "),
                c.image,
                c.state,
                c.reason
            );
        }
    }
    if !report.top_volumes.is_empty() {
        println!("\nLargest volumes:");
        for v in &report.top_volumes {
            let size = v.size_bytes.map(humanize).unwrap_or_else(|| "?".into());
            println!(
                "  {:>10}  [{:<14}] {} — {}",
                size,
                v.verdict.label(),
                v.name,
                v.reason
            );
        }
    }
    if !report.top_build_cache.is_empty() {
        println!("\nLargest build cache:");
        for c in &report.top_build_cache {
            println!(
                "  {:>10}  [{:<14}] {} ({}) — {}",
                humanize(c.size_bytes),
                c.verdict.label(),
                c.id,
                c.cache_type,
                c.reason
            );
        }
    }

    println!(
        "\n* Reclaimable is Docker's estimate; shared layers mean actual freed bytes can differ."
    );
    for caveat in &report.caveats {
        println!("  note: {caveat}");
    }
}

fn print_worktrees(report: &WorktreesReport) {
    println!("Tidyard worktrees — {}", report.repo_path.display());
    println!(
        "  default branch: {} ({}) · remotes: {} · stash entries: {} (repo-wide) · {} ms · read-only, no fetch",
        report.default_branch.as_deref().unwrap_or("unknown"),
        report.default_branch_source,
        if report.remotes.is_empty() {
            "none".to_string()
        } else {
            report.remotes.join(", ")
        },
        report
            .stash_count
            .map(|n| n.to_string())
            .unwrap_or_else(|| "?".into()),
        report.elapsed_ms
    );

    for w in &report.worktrees {
        let name = match (&w.branch, w.detached) {
            (Some(b), _) => b.clone(),
            (None, true) => format!(
                "detached@{}",
                w.head_sha
                    .as_deref()
                    .unwrap_or("?")
                    .chars()
                    .take(8)
                    .collect::<String>()
            ),
            (None, false) => "(no branch)".to_string(),
        };
        let size = w
            .size
            .as_ref()
            .map(|s| humanize(s.allocated_bytes))
            .unwrap_or_else(|| "?".into());
        let age = w
            .age_days
            .map(|d| format!("{d}d"))
            .unwrap_or_else(|| "?".into());
        println!(
            "\n  [{:<14}] {:<28} {:>10}  age {:>5}  {}{}",
            w.verdict.label(),
            name,
            size,
            age,
            w.path.display(),
            if w.is_main { "  (main)" } else { "" }
        );
        if let Some(size) = &w.size {
            let cats: Vec<String> = size
                .categories
                .iter()
                .filter(|c| c.allocated_bytes > 0)
                .take(4)
                .map(|c| format!("{} {}", c.label, humanize(c.allocated_bytes)))
                .collect();
            if !cats.is_empty() {
                println!("      {}", cats.join(" · "));
            }
        }
        for reason in &w.reasons {
            println!("      - {reason}");
        }
    }

    let t = &report.totals;
    println!(
        "\n  REMOVE {} ({}) · NEEDS-DECISION {} ({}) · KEEP-ACTIVE {} ({})",
        t.remove_count,
        humanize(t.remove_bytes),
        t.needs_decision_count,
        humanize(t.needs_decision_bytes),
        t.keep_active_count,
        humanize(t.keep_active_bytes)
    );
    println!("  Reclaimable estimate = allocated bytes of REMOVE worktrees only.");
    for caveat in &report.caveats {
        println!("  note: {caveat}");
    }
}

fn print_discovery(report: &DiscoveryReport, top: usize) {
    let t = &report.totals;
    println!(
        "Tidyard discovery — {} items · {} ms · read-only",
        t.items, report.elapsed_ms
    );
    println!(
        "  apparent {} · allocated {} · reclaimable estimate {} (REMOVE items only)",
        humanize(t.apparent_bytes),
        humanize(t.allocated_bytes),
        humanize(t.reclaimable_bytes)
    );
    if !report.category_totals.is_empty() {
        println!("\nBy category (allocated):");
        for c in &report.category_totals {
            println!(
                "  {:>10}  {:>10} apparent  {:>4} items  {}",
                humanize(c.allocated_bytes),
                humanize(c.apparent_bytes),
                c.items,
                c.label
            );
        }
    }
    let shown: Vec<_> = report.items.iter().take(top).collect();
    if !shown.is_empty() {
        println!("\nLargest items:");
        for i in shown {
            let owner = match (&i.project, &i.agent) {
                (Some(p), _) => format!(" [{p}]"),
                (None, Some(a)) => format!(" [{a}]"),
                _ => String::new(),
            };
            println!(
                "  {:>10}  [{:<14}] {}{} — {}",
                humanize(i.allocated_bytes),
                i.verdict.label(),
                i.category_label,
                owner,
                i.path_or_ref
            );
        }
        if report.items.len() > top {
            println!(
                "  … {} more items (raise --top or use --json)",
                report.items.len() - top
            );
        }
    }
    for note in &report.notes {
        println!("  note: {note}");
    }
    for error in &report.errors {
        println!("  error: {error}");
    }
    println!("  Verdicts classified per docs/safety-model.md; run `tidyard plan` for the dry-run reclaim plan.");
}

fn print_plan(plan: &Plan, report: &DiscoveryReport, top: usize) {
    println!("Tidyard plan — DRY RUN, nothing deleted");
    println!(
        "  {} actions · estimated reclaim {} (estimate) · {} items covered by ancestor actions",
        plan.totals.actions,
        humanize(plan.totals.est_bytes),
        plan.totals.covered_items
    );
    for total in &plan.totals.by_verdict {
        println!(
            "  [{:<14}] {} items · {} allocated · {} planned",
            total.verdict.label(),
            total.items,
            humanize(total.allocated_bytes),
            humanize(total.est_bytes)
        );
    }
    if !plan.totals.by_category.is_empty() {
        println!("\nPlanned by category (estimated):");
        for c in &plan.totals.by_category {
            println!(
                "  {:>10}  {:>4} actions  {}",
                humanize(c.est_bytes),
                c.actions,
                c.label
            );
        }
    }
    if !plan.actions.is_empty() {
        println!("\nActions that WOULD run in v0.2 (safest/largest first):");
        for action in plan.actions.iter().take(top) {
            println!(
                "  {:>3}. {:>10}  [{:<14}] {} — {}",
                action.order,
                humanize(action.est_bytes),
                action.verdict.label(),
                action.category_label,
                action.path_or_ref
            );
            for reason in &action.reasons {
                println!("       - {reason}");
            }
            println!("       would run: {}", action.command);
        }
        if plan.actions.len() > top {
            println!(
                "  … {} more actions (raise --top or use --json)",
                plan.actions.len() - top
            );
        }
    } else {
        println!("\nNo REMOVE items: nothing is proven safe to reclaim yet.");
    }
    for note in &report.notes {
        println!("  note: {note}");
    }
    for error in &report.errors {
        println!("  error: {error}");
    }
    for caveat in &plan.caveats {
        println!("  note: {caveat}");
    }
}
