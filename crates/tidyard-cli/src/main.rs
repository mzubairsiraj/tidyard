//! Tidyard CLI — thin shell over `tidyard-core`. No logic lives here
//! beyond argument parsing and output formatting.

use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::process::ExitCode;
use tidyard_core::{
    apply_process_check, build_plan, build_report, classify_items, config_path, config_to_toml,
    discover, docker_report, doctor, home_dir, humanize, items_from_scan, load_config, over_budget,
    scan, worktrees_report, CheckStatus, ClassifyContext, DiscoveryOptions, DiscoveryReport,
    DockerReport, GroupBy, HistoryReport, HistoryStore, Item, OsKind, Plan, ScanOptions,
    ScanSnapshot, WorktreesReport,
};

#[derive(Parser)]
#[command(
    name = "tidyard",
    version,
    about = "Tidy your dev yard — safe storage management for agentic coding",
    long_about = "Tidyard accounts for dev-machine storage (Docker, local CI, \
                  worktrees, caches) and, in later versions, reclaims only \
                  what it can prove safe. Scanning is always read-only.",
    after_long_help = "Examples:\n  tidyard scan ~/projects\n  tidyard scan --discover --json\n  tidyard plan ~/projects\n  tidyard report --by project\n  tidyard docker\n  tidyard worktrees ~/projects/repo\n  tidyard doctor\n\nExit codes: 0 ok · 1 error · 2 reclaimable estimate over configured budget (plan/report)."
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
        /// Do not record this scan in the history DB
        #[arg(long)]
        no_history: bool,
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
        /// Do not record this scan/plan in the history DB
        #[arg(long)]
        no_history: bool,
        /// Emit the plan as JSON
        #[arg(long)]
        json: bool,
        /// How many actions to list in human output
        #[arg(long, default_value_t = 50)]
        top: usize,
    },
    /// Report from history: latest scan totals (by category/project/
    /// agent) + diff vs the previous scan. Exit code 2 when the
    /// reclaimable estimate exceeds the configured budget
    /// (reclaimable_budget_bytes; unset = never).
    Report {
        /// Group latest totals by category, project or agent
        #[arg(long, value_parser = ["category", "project", "agent"], default_value = "category")]
        by: String,
        /// List recorded scans instead of the latest report
        #[arg(long)]
        history: bool,
        /// Config file (default: OS config dir; see `tidyard config path`)
        #[arg(long)]
        config: Option<PathBuf>,
        /// Emit the report as JSON
        #[arg(long)]
        json: bool,
        /// How many diff entries to list in human output
        #[arg(long, default_value_t = 10)]
        top: usize,
    },
    /// Show effective config or its file path
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Read-only environment diagnostics: git, Docker reachability,
    /// config validity, history data dir, configured roots.
    Doctor {
        /// Config file (default: OS config dir)
        #[arg(long)]
        config: Option<PathBuf>,
        /// Emit checks as JSON
        #[arg(long)]
        json: bool,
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
    Path {
        /// Emit as JSON
        #[arg(long)]
        json: bool,
    },
}

fn main() -> ExitCode {
    // Piping into `head` must not panic on EPIPE (println! panics by
    // default in Rust): restore the default SIGPIPE disposition.
    #[cfg(unix)]
    unsafe {
        extern "C" {
            fn signal(signum: i32, handler: usize) -> usize;
        }
        signal(13, 0); // SIGPIPE, SIG_DFL
    }
    // Exit code 2 is reserved for "reclaimable over budget" (plan/report),
    // so clap usage errors exit 1 instead of clap's default 2.
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) => {
            let _ = e.print();
            return if e.use_stderr() {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            };
        }
    };
    match cli.command {
        Command::Scan {
            path,
            discover: discover_flag,
            config: config_file,
            no_docker,
            no_history,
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
                let started = now_unix();
                let history_enabled = config.history_enabled;
                let retention = config.history_retention;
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
                record_history(
                    !no_history && history_enabled,
                    report.roots_scanned.clone(),
                    &report.items,
                    None,
                    started,
                    retention,
                );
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
                include_top_files: true,
            };
            let started = now_unix();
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
                    let history_enabled = loaded
                        .as_ref()
                        .map(|(c, _)| c.history_enabled)
                        .unwrap_or(true);
                    let retention = loaded
                        .as_ref()
                        .map(|(c, _)| c.history_retention)
                        .unwrap_or(100);
                    record_history(
                        !no_history && history_enabled,
                        vec![report.root.display().to_string()],
                        &items,
                        None,
                        started,
                        retention,
                    );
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
            no_history,
            json,
            top,
        } => {
            let started = now_unix();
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
            let history_enabled = config.history_enabled;
            let retention = config.history_retention;
            let budget = config.reclaimable_budget_bytes;
            let report = discover(&DiscoveryOptions {
                home,
                os: OsKind::current(),
                config,
                include_docker: !no_docker,
                docker_top_n: 50,
            });
            let plan = build_plan(&report.items, now_unix());
            record_history(
                !no_history && history_enabled,
                report.roots_scanned.clone(),
                &report.items,
                Some(&plan),
                started,
                retention,
            );
            if json {
                let value = serde_json::json!({
                    "plan": plan,
                    "roots_scanned": report.roots_scanned,
                    "errors": report.errors,
                    "notes": report.notes,
                    "budget_bytes": budget,
                    "over_budget": over_budget(plan.totals.est_bytes, budget),
                });
                println!(
                    "{}",
                    serde_json::to_string_pretty(&value).unwrap_or_default()
                );
            } else {
                print_plan(&plan, &report, top);
                if over_budget(plan.totals.est_bytes, budget) {
                    println!(
                        "  OVER BUDGET: reclaimable estimate {} exceeds budget {} (exit 2)",
                        humanize(plan.totals.est_bytes),
                        humanize(budget.unwrap_or(0))
                    );
                }
            }
            if over_budget(plan.totals.est_bytes, budget) {
                ExitCode::from(2)
            } else {
                ExitCode::SUCCESS
            }
        }
        Command::Report {
            by,
            history,
            config: config_file,
            json,
            top,
        } => {
            let (config, _path) = match load_config(config_file.as_deref()) {
                Ok(pair) => pair,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::FAILURE;
                }
            };
            let mut store = match HistoryStore::open_default() {
                Ok(store) => store,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::FAILURE;
                }
            };
            if history {
                return print_history_list(&mut store, json);
            }
            let group_by = GroupBy::parse(&by).unwrap_or(GroupBy::Category);
            match build_report(&store, group_by, config.reclaimable_budget_bytes) {
                Ok(report) => {
                    if json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&report).unwrap_or_default()
                        );
                    } else {
                        print_report(&report, top);
                    }
                    if report.over_budget {
                        ExitCode::from(2)
                    } else {
                        ExitCode::SUCCESS
                    }
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        Command::Config { action } => match action {
            ConfigAction::Path { json } => match config_path() {
                Ok(p) => {
                    if json {
                        println!(
                            "{}",
                            serde_json::json!({"config_path": p.display().to_string(), "exists": p.exists()})
                        );
                    } else {
                        println!("{}", p.display());
                    }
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
        Command::Doctor { config, json } => {
            let report = doctor(config.as_deref());
            if json {
                match serde_json::to_string_pretty(&report) {
                    Ok(text) => println!("{text}"),
                    Err(e) => {
                        eprintln!("error: could not serialize report: {e}");
                        return ExitCode::FAILURE;
                    }
                }
            } else {
                println!("Tidyard doctor — read-only diagnostics");
                for c in &report.checks {
                    let mark = match c.status {
                        CheckStatus::Ok => "✓",
                        CheckStatus::Warn => "!",
                        CheckStatus::Fail => "✗",
                    };
                    println!("  {mark} {:<18} {}", c.name, c.detail);
                }
                println!(
                    "  {}",
                    if report.healthy {
                        "healthy (warnings allowed)"
                    } else {
                        "problems found — see ✗ above"
                    }
                );
            }
            if report.healthy {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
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

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Persist a snapshot; history failure degrades to a warning — the
/// scan/plan result stands (read-only promise to user data is kept;
/// the DB is Tidyard's own file).
fn record_history(
    enabled: bool,
    roots: Vec<String>,
    items: &[Item],
    plan: Option<&Plan>,
    started_at_unix: i64,
    retention: usize,
) {
    if !enabled {
        return;
    }
    let snapshot = ScanSnapshot::new(roots, items.to_vec(), started_at_unix, now_unix());
    match HistoryStore::open_default()
        .and_then(|mut store| store.record_scan_retaining(&snapshot, plan, retention))
    {
        Ok(_) => {}
        Err(e) => eprintln!("warning: history not recorded: {e}"),
    }
}

/// UTC date-time from unix seconds (no chrono dependency).
fn fmt_unix(unix: i64) -> String {
    let days = unix.div_euclid(86_400);
    let secs = unix.rem_euclid(86_400);
    // Civil-from-days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02} UTC",
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}

fn signed_humanize(delta: i64) -> String {
    if delta > 0 {
        format!("+{}", humanize(delta as u64))
    } else if delta < 0 {
        format!("-{}", humanize(delta.unsigned_abs()))
    } else {
        "0 B".to_string()
    }
}

fn print_history_list(store: &mut HistoryStore, json: bool) -> ExitCode {
    match store.list_scans(50) {
        Ok(scans) => {
            if json {
                let value = serde_json::json!({
                    "db_path": store.path().display().to_string(),
                    "scans": scans,
                });
                println!(
                    "{}",
                    serde_json::to_string_pretty(&value).unwrap_or_default()
                );
            } else if scans.is_empty() {
                println!(
                    "Tidyard history — no scans recorded yet ({})",
                    store.path().display()
                );
                println!("  Run `tidyard scan --discover` or `tidyard plan` first.");
            } else {
                println!(
                    "Tidyard history — {} ({})",
                    scans.len(),
                    store.path().display()
                );
                for scan in &scans {
                    println!(
                        "  #{} {} · {} items · allocated {} · reclaimable est. {} · roots: {}",
                        scan.id,
                        fmt_unix(scan.finished_at_unix),
                        scan.totals.items,
                        humanize(scan.totals.allocated_bytes),
                        humanize(scan.totals.reclaimable_bytes),
                        scan.roots.join(", ")
                    );
                }
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn print_report(report: &HistoryReport, top: usize) {
    let Some(latest) = &report.latest else {
        println!("Tidyard report — no history yet");
        if let Some(message) = &report.message {
            println!("  {message}");
        }
        println!("  history DB: {}", report.db_path);
        return;
    };
    println!(
        "Tidyard report — scan #{} at {} ({} scans recorded)",
        latest.id,
        fmt_unix(latest.finished_at_unix),
        report.scan_count
    );
    println!(
        "  {} items · apparent {} · allocated {} · reclaimable estimate {} (REMOVE items only)",
        latest.totals.items,
        humanize(latest.totals.apparent_bytes),
        humanize(latest.totals.allocated_bytes),
        humanize(latest.totals.reclaimable_bytes)
    );
    if !report.groups.is_empty() {
        println!("\nBy {} (allocated):", report.group_by);
        for g in &report.groups {
            println!(
                "  {:>10}  {:>10} apparent  {:>10} reclaimable est.  {:>4} items  {}",
                humanize(g.allocated_bytes),
                humanize(g.apparent_bytes),
                humanize(g.reclaimable_bytes),
                g.items,
                g.name
            );
        }
    }
    match (&report.previous, &report.diff) {
        (Some(prev), Some(diff)) => {
            println!(
                "\nSince scan #{} ({}): allocated {} · apparent {} · reclaimable est. {} · items {:+}",
                prev.id,
                fmt_unix(prev.finished_at_unix),
                signed_humanize(diff.delta_allocated_bytes),
                signed_humanize(diff.delta_apparent_bytes),
                signed_humanize(diff.delta_reclaimable_bytes),
                diff.delta_items
            );
            let changed: Vec<_> = diff
                .by_category
                .iter()
                .filter(|c| c.delta_allocated_bytes != 0)
                .take(top)
                .collect();
            if !changed.is_empty() {
                println!("  Category changes:");
                for c in changed {
                    println!(
                        "    {:>11}  {} ({} -> {})",
                        signed_humanize(c.delta_allocated_bytes),
                        c.label,
                        humanize(c.prev_allocated_bytes),
                        humanize(c.allocated_bytes)
                    );
                }
            }
            if !diff.top_movers.is_empty() {
                println!("  Top movers:");
                for m in diff.top_movers.iter().take(top) {
                    println!(
                        "    {:>11}  {} ({})",
                        signed_humanize(m.delta_allocated_bytes),
                        m.path_or_ref,
                        m.category_label
                    );
                }
            }
            if diff.new_count > 0 {
                println!(
                    "  New items: {} ({})",
                    diff.new_count,
                    humanize(diff.new_bytes)
                );
                for n in diff.new_items.iter().take(top) {
                    println!(
                        "    {:>10}  {} ({})",
                        humanize(n.allocated_bytes),
                        n.path_or_ref,
                        n.category_label
                    );
                }
            }
            if diff.gone_count > 0 {
                println!(
                    "  Gone items: {} ({})",
                    diff.gone_count,
                    humanize(diff.gone_bytes)
                );
                for g in diff.gone_items.iter().take(top) {
                    println!(
                        "    {:>10}  {} ({})",
                        humanize(g.prev_allocated_bytes),
                        g.path_or_ref,
                        g.category_label
                    );
                }
            }
        }
        _ => println!("\nNo previous scan to diff against yet — run another scan later."),
    }
    if report.over_budget {
        println!(
            "  OVER BUDGET: reclaimable estimate {} exceeds budget {} (exit 2)",
            humanize(latest.totals.reclaimable_bytes),
            humanize(report.budget_bytes.unwrap_or(0))
        );
    }
    println!("  history DB: {}", report.db_path);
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
