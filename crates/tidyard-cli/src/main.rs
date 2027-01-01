//! Tidyard CLI — thin shell over `tidyard-core`. No logic lives here
//! beyond argument parsing and output formatting.

use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::process::ExitCode;
use tidyard_core::{
    apply_autostart_plan, apply_process_check, attach_agent_activity, auto_clean_candidates,
    autostart_status, build_autostart_plan, build_notification, build_plan, build_report,
    check_for_updates, classify_items, config_path, config_to_toml, data_dir, decide_auto_clean,
    default_quarantine_root, discover, disk_space, docker_report, docker_report_at, doctor,
    evaluate_budgets, home_dir, humanize, items_from_docker, items_from_scan, load_config,
    over_budget, parse_time_of_day, parse_weekday, plain_audit, plain_category_name,
    prepare_vhdx_script, preview_clean_scoped, preview_docker_clean, preview_worktree_clean, scan,
    vhdx_compact_plan, vhdx_report, worktrees_report, write_config, AutoCleanSummary,
    BatchApproval, CheckStatus, ClassifyContext, CleanReport, Config, CurlTransport,
    DiscoveryOptions, DiscoveryReport, DockerApproval, DockerCleanReport, DockerEndpoint,
    DockerReport, Executor, ExecutorOptions, GroupBy, HistoryReport, HistoryStore, Item,
    LogNotifier, Notifier, NotifyOutcome, OnConflict, OsKind, OsNotifier, Plan, PlanAction,
    PrepareVhdxOptions, RealCommandRunner, RestoreOptions, ScanOptions, ScanSnapshot,
    ScheduleBackend, ScheduleCadence, ScheduleManager, ScheduleSpec, Verdict, VhdxReport,
    WorktreeApproval, WorktreeCleanReport, WorktreesReport, CURRENT_VERSION, RELEASES_API_URL,
};

#[derive(Parser)]
#[command(
    name = "tidyard",
    version,
    about = "Tidy your dev yard — safe storage management for agentic coding",
    long_about = "Tidyard accounts for dev-machine storage (Docker, local CI, \
                  worktrees, caches) and reclaims only what it can prove \
                  safe, into a reversible quarantine. Scanning is always \
                  read-only; cleaning is dry-run unless you pass --yes.",
    after_long_help = "Examples:\n  tidyard scan ~/projects\n  tidyard scan --discover --json\n  tidyard plan ~/projects\n  tidyard check                     (budgets + low-disk check; cleans nothing)\n  tidyard check --scheduled         (what the OS scheduler runs)\n  tidyard schedule install          (dry-run: show the registration)\n  tidyard schedule install --yes    (register the scheduled check)\n  tidyard schedule status\n  tidyard clean ~/projects          (dry-run: shows what would be cleaned)\n  tidyard clean ~/projects --yes    (clean Safe items into quarantine)\n  tidyard clean --docker            (dry-run: Docker items that cannot be put back)\n  tidyard clean --docker --yes --irreversible  (delete them for good)\n  tidyard clean ~/projects --worktrees          (dry-run: extra project copies)\n  tidyard clean ~/projects --worktrees --yes --irreversible  (remove Safe copies; branch stays)\n  tidyard quarantine list\n  tidyard quarantine restore <uid>\n  tidyard report --by project\n  tidyard docker\n  tidyard vhdx                      (Docker/Linux disk files, guided compaction)\n  tidyard vhdx compact              (dry-run: exact steps + script, writes nothing)\n  tidyard update-check              (ask GitHub for the latest release; downloads nothing)\n  tidyard autostart status          (does Tidyard start when you sign in?)\n  tidyard worktrees ~/projects/repo\n  tidyard doctor\n\nExit codes: 0 ok · 1 error or partial failure · 2 alert: reclaimable estimate over the configured threshold and/or free space below the configured floor (plan/report/check)."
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
    /// Clean Safe-to-clean filesystem items into quarantine
    /// (reversible: put them back with `tidyard quarantine restore`).
    /// DRY-RUN by default: without --yes nothing is moved. With
    /// --yes, only Safe items are approved, and each one is checked
    /// again immediately before it is cleaned. Check-first items,
    /// AI agent history, and the shared pnpm store are never cleaned
    /// by this command. When roots are given, only items inside
    /// those roots are in scope — known cache locations elsewhere
    /// are labelled out of scope and left alone. Approval binds to
    /// the ids previewed Safe in the same run: --yes previews,
    /// re-discovers, and approves only ids that were Safe in the
    /// preview and are still Safe after re-discovery (run the
    /// dry-run first, or pass --only <id>, to bind approval to a
    /// list you have seen).
    ///
    /// With --worktrees: remove Safe extra project copies (git
    /// worktrees) instead. A copy is Safe only when it is clean,
    /// merged, fully pushed, and holds no files that exist only
    /// there. Removing it deletes that copy for good — there is
    /// no undo and no quarantine for it — but the work itself is
    /// saved online and the branch stays, so the copy can be made
    /// again from the branch. Build folders inside the copy (like
    /// node_modules or target) are deleted for good and will need
    /// to be rebuilt. Dry-run by default; removing copies needs
    /// BOTH --yes and --irreversible (the copy has no undo), and
    /// each Safe copy is checked again immediately before it is
    /// removed. Your main copy, locked copies, and copies holding
    /// files like .env are never removed.
    ///
    /// With --docker: clean Safe Docker items instead (old build
    /// leftovers, unnamed images, stopped containers, unnamed
    /// saved data). Docker cleaning CANNOT be put back — there is
    /// no quarantine for it. It is a dry-run unless you pass BOTH
    /// --yes and --irreversible. Named Docker volumes (saved app
    /// data with a name) are never deleted, in any mode. Each item
    /// is checked again with Docker immediately before it is
    /// deleted; anything in use is skipped.
    Clean {
        /// Roots to discover (override config roots; omit to use config).
        /// Not used with --docker (Docker has no folder scope).
        /// With --worktrees these are the folders to look for
        /// projects in; a Safe extra copy of a project found there
        /// may sit beside the project, outside the root.
        roots: Vec<PathBuf>,
        /// Actually clean the Safe items (default is a dry-run).
        /// With --docker or --worktrees, --yes alone is refused:
        /// --irreversible is also required.
        #[arg(long)]
        yes: bool,
        /// Clean Docker items instead of filesystem items.
        /// Dry-run by default; see --irreversible.
        #[arg(long)]
        docker: bool,
        /// Remove Safe extra project copies (git worktrees)
        /// instead of filesystem items. Dry-run by default;
        /// --yes together with --irreversible removes them for
        /// good (branch stays, build folders inside must be
        /// rebuilt — see the long help).
        #[arg(long)]
        worktrees: bool,
        /// I understand this cannot be put back: deleted Docker
        /// items are gone for good with no undo, and a removed
        /// extra project copy is gone for good too (its branch
        /// stays, build folders inside must be rebuilt). Required
        /// together with --yes to actually delete Docker items or
        /// remove extra copies; on its own it still only dry-runs.
        #[arg(long)]
        irreversible: bool,
        /// Only clean this item id (repeatable; ids from `tidyard plan --json`)
        #[arg(long = "only")]
        only: Vec<String>,
        /// Config file (default: OS config dir; see `tidyard config path`)
        #[arg(long)]
        config: Option<PathBuf>,
        /// Emit the clean report as JSON
        #[arg(long)]
        json: bool,
        /// How many items to list per group in human output
        #[arg(long, default_value_t = 50)]
        top: usize,
    },
    /// Cleaned items waiting in quarantine: list them, put one back,
    /// delete one for good now, or permanently delete the ones
    /// whose put-back window expired.
    Quarantine {
        #[command(subcommand)]
        action: QuarantineAction,
    },
    /// Check budgets and free space: scan + dry-run plan + history,
    /// then judge the reclaimable threshold and the free-space
    /// floor. Exit 2 when either alerts, 1 on error/partial
    /// failure, 0 otherwise. A manual check cleans nothing and
    /// sends no notification unless --notify is passed.
    ///
    /// With --scheduled (what the OS scheduler runs): first deletes
    /// for good any cleaned items whose put-back window expired
    /// (audit-logged), then checks, then — only if automatic
    /// cleaning was explicitly turned on in config
    /// (auto_clean_enabled, off by default) — moves Safe-to-clean
    /// files into Cleaned items where they can be put back. Docker
    /// things, extra project copies and Check-first items are never
    /// auto-cleaned. A plain notification follows an alert, an
    /// automatic-cleaning run, expired items deleted for good, or
    /// a housekeeping problem; it only opens review and never
    /// cleans anything itself. Note the expiry deletion happens
    /// even when automatic cleaning is off (unless cleaning is
    /// turned off entirely).
    Check {
        /// Roots to discover (override config roots; omit to use config)
        roots: Vec<PathBuf>,
        /// Run as the scheduled check: expiry housekeeping,
        /// notification delivery, and automatic cleaning only if
        /// explicitly enabled in config (default off)
        #[arg(long)]
        scheduled: bool,
        /// Config file (default: OS config dir; see `tidyard config path`)
        #[arg(long)]
        config: Option<PathBuf>,
        /// Skip Docker during discovery
        #[arg(long)]
        no_docker: bool,
        /// Do not record this check in the history DB
        #[arg(long)]
        no_history: bool,
        /// Send the notification on a manual check too (scheduled
        /// checks notify by default when they alert)
        #[arg(long, conflicts_with = "no_notify")]
        notify: bool,
        /// Never send a notification for this run (the decision is
        /// still reported)
        #[arg(long)]
        no_notify: bool,
        /// Write the notification to this log file instead of the
        /// desktop (headless machines and testing)
        #[arg(long)]
        notification_log: Option<PathBuf>,
        /// Emit the check report as JSON
        #[arg(long)]
        json: bool,
        /// How many plan actions to list in human output
        #[arg(long, default_value_t = 20)]
        top: usize,
    },
    /// Register, remove or inspect the scheduled check with the OS
    /// scheduler (Windows Task Scheduler, macOS launchd, Linux
    /// systemd user timer or cron). Install/uninstall are DRY-RUN
    /// by default: they show the exact commands and files and
    /// change nothing until you pass --yes.
    Schedule {
        #[command(subcommand)]
        action: ScheduleAction,
    },
    /// Plain history of everything Tidyard cleaned, skipped, put
    /// back or deleted for good (the audit log). Read-only.
    History {
        /// Config file (default: OS config dir)
        #[arg(long)]
        config: Option<PathBuf>,
        /// Emit as JSON (every audit row, including technical ones;
        /// --top does not cap JSON export)
        #[arg(long)]
        json: bool,
        /// How many entries to list in human output (the cap is
        /// disclosed in the output)
        #[arg(long, default_value_t = 50)]
        top: usize,
    },
    /// Docker/Linux disk files (vhdx) on Windows: why cleaning
    /// inside Docker does not shrink the file, where the files are,
    /// how big they are, and the guided compaction steps.
    /// Read-only: Tidyard never compacts these files itself and
    /// never asks for administrator rights. `tidyard vhdx compact`
    /// shows the exact steps (dry-run); preparing the script you
    /// run yourself as administrator needs both --yes and
    /// --admin-understood.
    Vhdx {
        /// Look here instead of the usual Windows locations
        /// (repeatable; for a Docker data folder moved to another
        /// drive)
        #[arg(long = "root")]
        roots: Vec<PathBuf>,
        /// Emit the report as JSON
        #[arg(long)]
        json: bool,
        #[command(subcommand)]
        action: Option<VhdxAction>,
    },
    /// Check whether a newer Tidyard release is published.
    /// This is the only Tidyard command that talks to the
    /// network, and only when you run it: one unauthenticated
    /// request to the GitHub Releases API. Tidyard never checks
    /// in the background, never downloads anything, and never
    /// installs updates by itself — it tells you the latest
    /// version and where to get it. Exit 0 when GitHub answered
    /// (including "no release published yet"), 1 when the check
    /// itself failed.
    UpdateCheck {
        /// Emit the result as JSON
        #[arg(long)]
        json: bool,
        /// Query this releases API URL instead of GitHub's
        /// (https only; http allowed on this computer for
        /// testing)
        #[arg(long = "api-url", hide = true)]
        api_url: Option<String>,
    },
    /// Start Tidyard when you sign in (opt-in, off by default,
    /// per-user — never administrator). Status is read-only;
    /// on/off are DRY-RUN by default and show exactly what would
    /// be registered until you pass --yes. Applying also records
    /// start_at_login in config so Settings and the registration
    /// agree. Autostart only opens the window; scheduled checks
    /// stay with `tidyard schedule`.
    Autostart {
        #[command(subcommand)]
        action: AutostartAction,
    },
}

#[derive(Subcommand)]
enum AutostartAction {
    /// Show whether Tidyard starts when you sign in: what config
    /// says and what is actually registered (read-only).
    Status {
        /// Config file (default: OS config dir)
        #[arg(long)]
        config: Option<PathBuf>,
        /// Emit as JSON
        #[arg(long)]
        json: bool,
    },
    /// Register Tidyard to start when you sign in. Dry-run by
    /// default; --yes actually registers it.
    On {
        /// Actually register it (default is a dry-run that changes nothing)
        #[arg(long)]
        yes: bool,
        /// Path to the Tidyard app program to start
        /// (default: tidyard-app next to this program)
        #[arg(long)]
        exe: Option<PathBuf>,
        /// Config file (default: OS config dir)
        #[arg(long)]
        config: Option<PathBuf>,
        /// Emit as JSON
        #[arg(long)]
        json: bool,
    },
    /// Remove the start-at-sign-in registration. Dry-run by
    /// default; --yes actually removes it.
    Off {
        /// Actually remove it (default is a dry-run that changes nothing)
        #[arg(long)]
        yes: bool,
        /// Config file (default: OS config dir)
        #[arg(long)]
        config: Option<PathBuf>,
        /// Emit as JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum VhdxAction {
    /// Guided compaction: DRY-RUN by default — shows the exact
    /// steps and the exact script, writes nothing, runs nothing.
    /// With BOTH --yes and --admin-understood, Tidyard writes the
    /// script file (audit-logged) for you to read and run yourself
    /// from an administrator PowerShell. Tidyard never runs it,
    /// never elevates, and never closes Docker/WSL for you. Either
    /// flag on its own is refused.
    Compact {
        /// Show the exact steps and script; write nothing
        /// (this is also the default without --yes)
        #[arg(long)]
        dry_run: bool,
        /// Prepare the script file (needs --admin-understood too)
        #[arg(long)]
        yes: bool,
        /// I understand Tidyard only writes a script and I run it
        /// myself as administrator, after quitting Docker Desktop
        /// and backing up anything that matters
        #[arg(long)]
        admin_understood: bool,
        /// Only compact this disk file (a path from `tidyard vhdx`)
        #[arg(long)]
        only: Option<String>,
        /// Where to write the script (default: Tidyard's data
        /// folder; an existing file is never overwritten)
        #[arg(long)]
        script_out: Option<PathBuf>,
        /// Look here instead of the usual Windows locations
        /// (repeatable)
        #[arg(long = "root")]
        roots: Vec<PathBuf>,
        /// Config file (default: OS config dir)
        #[arg(long)]
        config: Option<PathBuf>,
        /// Emit as JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum QuarantineAction {
    /// List cleaned items that can still be put back
    List {
        /// Config file (default: OS config dir)
        #[arg(long)]
        config: Option<PathBuf>,
        /// Emit as JSON
        #[arg(long)]
        json: bool,
    },
    /// Put one cleaned item back where it came from (never overwrites)
    Restore {
        /// Quarantine uid from `tidyard quarantine list`
        uid: String,
        /// If something new is at the original place, restore beside it
        #[arg(long)]
        keep_both: bool,
        /// Recreate the original folder if it is missing
        #[arg(long)]
        create_parent: bool,
        /// Config file (default: OS config dir)
        #[arg(long)]
        config: Option<PathBuf>,
        /// Emit as JSON
        #[arg(long)]
        json: bool,
    },
    /// Permanently delete one cleaned item now, before its
    /// put-back window expires. This cannot be put back.
    /// Without --yes it only explains and deletes nothing.
    DeleteNow {
        /// Quarantine uid from `tidyard quarantine list`
        uid: String,
        /// I understand this deletes the item for good, with no undo
        #[arg(long)]
        yes: bool,
        /// Config file (default: OS config dir)
        #[arg(long)]
        config: Option<PathBuf>,
        /// Emit as JSON
        #[arg(long)]
        json: bool,
    },
    /// Permanently delete cleaned items whose put-back window expired
    PurgeExpired {
        /// Config file (default: OS config dir)
        #[arg(long)]
        config: Option<PathBuf>,
        /// Emit as JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum ScheduleAction {
    /// Register `tidyard check --scheduled` with the OS scheduler.
    /// Dry-run by default; --yes actually registers it. Cadence
    /// defaults come from config (weekly, Monday 09:00); flags
    /// override for this registration only and are not saved.
    /// Each scheduled check deletes for good any cleaned items
    /// whose put-back window has ended — even when automatic
    /// cleaning is off — unless cleaning is turned off entirely,
    /// and notifies you when it does.
    Install {
        /// Actually register it (default is a dry-run that changes nothing)
        #[arg(long)]
        yes: bool,
        /// daily or weekly (default: config scheduled_check_cadence)
        #[arg(long, value_parser = ["daily", "weekly"])]
        cadence: Option<String>,
        /// Weekday for weekly checks, monday..sunday (default: config)
        #[arg(long)]
        weekday: Option<String>,
        /// Local time of day, HH:MM 24-hour (default: config)
        #[arg(long)]
        time: Option<String>,
        /// Linux only: systemd (default) or cron
        #[arg(long, value_parser = ["systemd", "cron"])]
        backend: Option<String>,
        /// Path to the tidyard program the scheduler should run
        /// (default: this program)
        #[arg(long)]
        exe: Option<PathBuf>,
        /// Config file the scheduled check should use
        /// (default: OS config dir; embedded in the registration)
        #[arg(long)]
        config: Option<PathBuf>,
        /// Emit as JSON
        #[arg(long)]
        json: bool,
    },
    /// Remove the scheduled check from the OS scheduler.
    /// Dry-run by default; --yes actually removes it.
    Uninstall {
        /// Actually remove it (default is a dry-run that changes nothing)
        #[arg(long)]
        yes: bool,
        /// Linux only: systemd (default) or cron
        #[arg(long, value_parser = ["systemd", "cron"])]
        backend: Option<String>,
        /// Config file (default: OS config dir)
        #[arg(long)]
        config: Option<PathBuf>,
        /// Emit as JSON
        #[arg(long)]
        json: bool,
    },
    /// Show whether the scheduled check is registered (read-only).
    /// Exit 0 when the OS answered, 1 when Tidyard could not tell.
    Status {
        /// Linux only: systemd (default) or cron
        #[arg(long, value_parser = ["systemd", "cron"])]
        backend: Option<String>,
        /// Config file (default: OS config dir)
        #[arg(long)]
        config: Option<PathBuf>,
        /// Emit as JSON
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
                    process_snapshot: None,
                });
                let _ = record_history(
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
                    // Phase 7 session activity (names/mtimes
                    // only), respecting the agent_state toggle.
                    let scan_config = loaded.as_ref().map(|(c, _)| c.clone()).unwrap_or_default();
                    if scan_config.categories.agent_state {
                        if let Some(home) = home_dir() {
                            let _ = attach_agent_activity(
                                &mut items,
                                &home,
                                OsKind::current(),
                                now_unix(),
                            );
                        }
                    }
                    classify_items(&mut items, &ClassifyContext::from_config(&scan_config));
                    let history_enabled = loaded
                        .as_ref()
                        .map(|(c, _)| c.history_enabled)
                        .unwrap_or(true);
                    let retention = loaded
                        .as_ref()
                        .map(|(c, _)| c.history_retention)
                        .unwrap_or(100);
                    let _ = record_history(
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
                process_snapshot: None,
            });
            let plan = build_plan(&report.items, now_unix());
            let _ = record_history(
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
        Command::Clean {
            roots,
            yes,
            docker,
            worktrees,
            irreversible,
            only,
            config,
            json,
            top,
        } => run_clean(
            roots,
            yes,
            docker,
            worktrees,
            irreversible,
            only,
            config,
            json,
            top,
        ),
        Command::Quarantine { action } => run_quarantine(action),
        Command::Check {
            roots,
            scheduled,
            config,
            no_docker,
            no_history,
            notify,
            no_notify,
            notification_log,
            json,
            top,
        } => run_check(CheckArgs {
            roots,
            scheduled,
            config_file: config,
            no_docker,
            no_history,
            notify,
            no_notify,
            notification_log,
            json,
            top,
        }),
        Command::Schedule { action } => run_schedule(action),
        Command::History { config, json, top } => run_history(config, json, top),
        Command::Vhdx {
            roots,
            json,
            action,
        } => run_vhdx(roots, json, action),
        Command::UpdateCheck { json, api_url } => run_update_check(json, api_url),
        Command::Autostart { action } => run_autostart(action),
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

/// Persist a snapshot. Returns the failure, if any: scan/plan
/// callers degrade it to a warning, but `tidyard check` treats a
/// history failure as a partial failure (exit 1, M2) — a scheduled
/// check that cannot record what it found must not report success.
fn record_history(
    enabled: bool,
    roots: Vec<String>,
    items: &[Item],
    plan: Option<&Plan>,
    started_at_unix: i64,
    retention: usize,
) -> Option<String> {
    if !enabled {
        return None;
    }
    let snapshot = ScanSnapshot::new(roots, items.to_vec(), started_at_unix, now_unix());
    match HistoryStore::open_default()
        .and_then(|mut store| store.record_scan_retaining(&snapshot, plan, retention))
    {
        Ok(_) => None,
        Err(e) => {
            eprintln!("warning: history not recorded: {e}");
            Some(format!("history not recorded: {e}"))
        }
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
            let name = i.display_label();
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
                "  {:>10}  [{:<14}] {} — {}",
                humanize(c.size_rw_bytes),
                c.verdict.label(),
                c.display_label(),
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
                v.display_label(),
                v.reason
            );
        }
    }
    if !report.top_build_cache.is_empty() {
        println!("\nLargest build cache:");
        for c in &report.top_build_cache {
            println!(
                "  {:>10}  [{:<14}] {} — {}",
                humanize(c.size_bytes),
                c.verdict.label(),
                c.display_label(),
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

// ---------------------------------------------------------- clean (v0.2)

fn load_config_or_report(config_file: Option<&PathBuf>) -> Result<Config, ExitCode> {
    match load_config(config_file.map(|p| p.as_path())) {
        Ok((config, _path)) => Ok(config),
        Err(e) => {
            eprintln!("error: {e}");
            Err(ExitCode::FAILURE)
        }
    }
}

fn open_executor(config: &Config) -> Result<Executor, ExitCode> {
    let root = match default_quarantine_root(config) {
        Ok(root) => root,
        Err(e) => {
            eprintln!("error: {e}");
            return Err(ExitCode::FAILURE);
        }
    };
    let store = match HistoryStore::open_default() {
        Ok(store) => store,
        Err(e) => {
            eprintln!("error: {e}");
            return Err(ExitCode::FAILURE);
        }
    };
    match Executor::open(root, store, config, ExecutorOptions::from_config(config)) {
        Ok(executor) => {
            if let Some(reason) = executor.broke_stale_lock() {
                eprintln!("note: recovered a stale Tidyard store lock ({reason})");
            }
            if let Some(warning) = executor.audit_warning() {
                eprintln!("warning: {warning}");
            }
            // Surface startup cleanup/recovery (P2-9): never silent.
            let cleanup = executor.startup_cleanup();
            if !cleanup.cleaned.is_empty()
                || !cleanup.recovered.is_empty()
                || !cleanup.finalized.is_empty()
            {
                eprintln!(
                    "note: startup recovery cleaned {} incomplete item(s),                      recovered {} completed move(s), finalised {} interrupted                      operation(s)",
                    cleanup.cleaned.len(),
                    cleanup.recovered.len(),
                    cleanup.finalized.len()
                );
            }
            for aside in &cleanup.recovery_aside_paths {
                eprintln!(
                    "note: a partial restore copy was preserved at {}",
                    aside.display()
                );
            }
            if let Some(reason) = &cleanup.skipped_reason {
                eprintln!("note: startup cleanup skipped: {reason}");
            }
            for problem in &cleanup.problems {
                eprintln!(
                    "warning: cleaned-items store problem: {} — {}",
                    problem.path.display(),
                    problem.message
                );
            }
            Ok(executor)
        }
        Err(e) => {
            eprintln!("error: {e}");
            Err(ExitCode::FAILURE)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_clean(
    roots: Vec<PathBuf>,
    yes: bool,
    docker: bool,
    worktrees: bool,
    irreversible: bool,
    only: Vec<String>,
    config_file: Option<PathBuf>,
    json: bool,
    top: usize,
) -> ExitCode {
    if docker && worktrees {
        eprintln!(
            "error: --docker and --worktrees are separate steps and never mix. \
             Run one at a time; nothing was cleaned."
        );
        return ExitCode::FAILURE;
    }
    if docker {
        return run_clean_docker(roots, yes, irreversible, only, config_file, json, top);
    }
    if worktrees {
        return run_clean_worktrees(roots, yes, irreversible, only, config_file, json, top);
    }
    if irreversible {
        eprintln!(
            "error: --irreversible only applies to Docker cleaning and removing              extra project copies. Filesystem cleaning goes to quarantine and can              be put back; use `tidyard clean --docker --yes --irreversible` for              Docker or `tidyard clean --worktrees --yes --irreversible` for copies."
        );
        return ExitCode::FAILURE;
    }
    let mut config = match load_config_or_report(config_file.as_ref()) {
        Ok(config) => config,
        Err(code) => return code,
    };
    let Some(home) = home_dir() else {
        eprintln!("error: could not determine home directory (HOME/USERPROFILE unset)");
        return ExitCode::FAILURE;
    };
    // Explicit roots scope the clean (P2-7): known locations
    // outside them are labelled out of scope and never approved.
    // No roots = configured discovery scope (config roots + known
    // locations), as before.
    let scope_roots: Option<Vec<PathBuf>> = if roots.is_empty() {
        None
    } else {
        let expanded: Vec<PathBuf> = roots
            .iter()
            .map(|root| {
                let text = root.to_string_lossy();
                if text == "~" {
                    home.clone()
                } else if let Some(rest) =
                    text.strip_prefix("~/").or_else(|| text.strip_prefix("~\\"))
                {
                    home.join(rest)
                } else {
                    root.clone()
                }
            })
            .collect();
        config.roots = expanded.clone();
        Some(expanded)
    };

    // Filesystem clean only: Docker is never queried or cleaned here.
    let discover_actions = |config: &Config| {
        let report = discover(&DiscoveryOptions {
            home: home.clone(),
            os: OsKind::current(),
            config: config.clone(),
            include_docker: false,
            docker_top_n: 50,
            process_snapshot: None,
        });
        let plan = build_plan(&report.items, now_unix());
        let check_first_items = report
            .items
            .iter()
            .filter(|i| i.verdict == Verdict::NeedsDecision && i.counts_toward_totals)
            .count();
        let other_actions = plan
            .actions
            .iter()
            .filter(|a| a.action_kind != "quarantine_move")
            .count();
        let actions: Vec<_> = plan
            .actions
            .iter()
            .filter(|a| a.action_kind == "quarantine_move")
            .cloned()
            .collect();
        (report, actions, check_first_items, other_actions)
    };

    let (report, mut actions, check_first_items, other_actions) = discover_actions(&config);

    if !only.is_empty() {
        let not_safe: Vec<&String> = only
            .iter()
            .filter(|id| !actions.iter().any(|a| &a.item_id == *id))
            .collect();
        if !not_safe.is_empty() {
            eprintln!(
                "error: --only item(s) are not in the Safe-to-clean list, so nothing was cleaned: {}",
                not_safe
                    .iter()
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            eprintln!("  Run `tidyard clean` without --only to see what is Safe, Check first, and never cleaned.");
            return ExitCode::FAILURE;
        }
        actions.retain(|a| only.contains(&a.item_id));
    }

    // Preview first, always: approval binds to the ids previewed
    // Safe in this same run (P2-7).
    let preview = preview_clean_scoped(&actions, &config, scope_roots.as_deref());
    // Safe in the preview, or Safe but for the kill switch (so
    // --yes reports the kill-switch refusal per item instead of a
    // misleading not-approved).
    let previewed_ids: Vec<String> = preview
        .outcomes
        .iter()
        .filter(|o| {
            o.status == "would-quarantine"
                || (o.status == "skipped" && o.reasons.iter().any(|r| r.contains("kill switch")))
        })
        .map(|o| o.item_id.clone())
        .collect();

    let mut startup_cleanup = None;
    let (clean_report, exit) = if yes {
        // Re-discover, then approve only ids that were previewed
        // Safe above and are still Safe actions now. Anything new
        // since the preview is labelled not-approved; anything
        // that stopped being Safe simply is not approved.
        // Check-first items are never approved here, even with D5.
        let (_report2, mut actions2, _check_first2, _other2) = discover_actions(&config);
        if !only.is_empty() {
            actions2.retain(|a| only.contains(&a.item_id));
        }
        let approval = BatchApproval::approve_batch(
            actions2
                .iter()
                .filter(|a| previewed_ids.contains(&a.item_id))
                .map(|a| a.item_id.clone())
                .collect::<Vec<_>>(),
        );
        let mut executor = match open_executor(&config) {
            Ok(executor) => executor,
            Err(code) => return code,
        };
        startup_cleanup = Some(
            serde_json::to_value(executor.startup_cleanup()).unwrap_or(serde_json::Value::Null),
        );
        let clean_report =
            executor.execute_scoped(&actions2, Some(&approval), scope_roots.as_deref());
        let exit = if !config.reclaim_allowed() || clean_report.totals.failed > 0 {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        };
        (clean_report, exit)
    } else {
        (preview, ExitCode::SUCCESS)
    };

    if json {
        let value = serde_json::json!({
            "clean": clean_report,
            "check_first_items": check_first_items,
            "other_actions_not_cleaned": other_actions,
            "scope_roots": scope_roots.as_ref().map(|roots| {
                roots.iter().map(|r| r.display().to_string()).collect::<Vec<_>>()
            }),
            "previewed_item_ids": previewed_ids,
            "startup_cleanup": startup_cleanup,
            "roots_scanned": report.roots_scanned,
            "errors": report.errors,
            "notes": report.notes,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&value).unwrap_or_default()
        );
    } else {
        print_clean(
            &clean_report,
            &config,
            check_first_items,
            other_actions,
            &report,
            top,
        );
    }
    exit
}

fn print_clean(
    report: &CleanReport,
    config: &Config,
    check_first_items: usize,
    other_actions: usize,
    discovery: &DiscoveryReport,
    top: usize,
) {
    let t = &report.totals;
    if report.dry_run {
        println!("Tidyard clean — DRY RUN, nothing was cleaned");
        println!(
            "  {} thing(s) can be safely cleaned · {} on disk (allocated) · {} apparent",
            t.would_quarantine,
            humanize(t.allocated_bytes),
            humanize(t.apparent_bytes)
        );
    } else {
        println!("Tidyard clean — done");
        println!(
            "  Cleaned {} thing(s) · {} on disk (allocated) · {} apparent",
            t.quarantined,
            humanize(t.allocated_bytes),
            humanize(t.apparent_bytes)
        );
        if t.quarantined > 0 {
            println!(
                "  They wait in Cleaned items for {} day(s) so you can put them back \
                 (`tidyard quarantine list`). Space is freed for good after that, \
                 or when you delete them for good — cleaning frees 0 bytes right now.",
                config.quarantine_retention_days
            );
        }
    }
    println!(
        "  Reclaimable estimate {} (allocated bytes; hardlink-shared files may free less)",
        humanize(t.reclaimable_est_bytes)
    );

    let group = |title: &str, statuses: &[&str]| {
        let shown: Vec<_> = report
            .outcomes
            .iter()
            .filter(|o| statuses.contains(&o.status.as_str()))
            .collect();
        if shown.is_empty() {
            return;
        }
        println!("\n{title} ({}):", shown.len());
        for outcome in shown.iter().take(top) {
            println!(
                "  {:>10} allocated · {:>10} apparent  {} — {}",
                humanize(outcome.allocated_bytes),
                humanize(outcome.apparent_bytes),
                plain_category_name(outcome.category),
                outcome.path
            );
            println!("      {}", outcome.plain_reason);
            if report.dry_run && outcome.status == "would-quarantine" {
                println!("      id {}", outcome.item_id);
            }
            if let (Some(uid), Some(expires)) = (&outcome.uid, outcome.expires_at_unix) {
                println!(
                    "      put back with `tidyard quarantine restore {uid}` until {}",
                    fmt_unix(expires)
                );
            }
            for warning in &outcome.warnings {
                println!("      warning: {warning}");
            }
        }
        if shown.len() > top {
            println!("  … {} more (raise --top or use --json)", shown.len() - top);
        }
    };
    if report.dry_run {
        group(
            "Safe to clean — would be cleaned with --yes",
            &["would-quarantine"],
        );
    } else {
        group("Cleaned", &["quarantined"]);
    }
    group(
        "Skipped — left alone",
        &["skipped", "not-approved", "covered", "failed"],
    );
    group("Never cleaned by Tidyard", &["excluded"]);

    if check_first_items > 0 {
        println!(
            "\n  {check_first_items} Check-first item(s) were not cleaned. \
             Tidyard never touches those without you deciding one by one."
        );
    }
    if other_actions > 0 {
        println!(
            "  {other_actions} planned Docker/extra-copy action(s) are not cleaned by \
             this command (Docker: `tidyard clean --docker`; extra copies: \
             `tidyard clean --worktrees`)."
        );
    }
    for note in &discovery.notes {
        println!("  note: {note}");
    }
    for error in &discovery.errors {
        println!("  error: {error}");
    }
    if report.dry_run {
        if t.would_quarantine > 0 {
            println!("\n  To clean the Safe items above, run the same command with --yes.");
        } else {
            println!("\n  Nothing is proven Safe to clean right now.");
        }
    }
}

// ------------------------------------------- clean --docker (v0.2 Phase 3)

/// Docker cleaning: irreversible, separately consented (D4).
/// Dry-run by default; `--yes` without `--irreversible` is refused
/// before any daemon contact; approval binds to the previewed
/// would-delete list, re-fetched before execution (P2-7 pattern).
fn run_clean_docker(
    roots: Vec<PathBuf>,
    yes: bool,
    irreversible: bool,
    only: Vec<String>,
    config_file: Option<PathBuf>,
    json: bool,
    top: usize,
) -> ExitCode {
    if !roots.is_empty() {
        eprintln!(
            "error: Docker cleaning has no folder scope, so roots do not apply. \
             Run `tidyard clean --docker` without roots."
        );
        return ExitCode::FAILURE;
    }
    if yes && !irreversible {
        eprintln!(
            "error: Docker cleaning cannot be put back, so --yes alone is not enough. \
             Nothing was deleted."
        );
        eprintln!("  First see the list:  tidyard clean --docker");
        eprintln!(
            "  Then, if you accept these things are gone for good:  \
             tidyard clean --docker --yes --irreversible"
        );
        return ExitCode::FAILURE;
    }
    let config = match load_config_or_report(config_file.as_ref()) {
        Ok(config) => config,
        Err(code) => return code,
    };
    let endpoint = match DockerEndpoint::from_env() {
        Ok(endpoint) => endpoint,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };

    // Full (untruncated) Docker accounting -> items -> plan; only
    // Safe docker_api actions are candidates. Check-first Docker
    // items (tagged images, shared cache, named volumes) are
    // counted and explained, never offered.
    let discover_actions = |endpoint: &DockerEndpoint| -> Result<(Vec<PlanAction>, usize), String> {
        let report = docker_report_at(endpoint, usize::MAX).map_err(|e| e.to_string())?;
        let items = items_from_docker(&report);
        let check_first = items
            .iter()
            .filter(|i| i.verdict == Verdict::NeedsDecision)
            .count();
        let plan = build_plan(&items, now_unix());
        let actions: Vec<PlanAction> = plan
            .actions
            .into_iter()
            .filter(|a| a.action_kind == "docker_api")
            .collect();
        Ok((actions, check_first))
    };

    let (mut actions, check_first_items) = match discover_actions(&endpoint) {
        Ok(pair) => pair,
        Err(e) => {
            eprintln!("error: {e}");
            eprintln!("  Nothing was deleted.");
            return ExitCode::FAILURE;
        }
    };
    if !only.is_empty() {
        let not_safe: Vec<&String> = only
            .iter()
            .filter(|id| !actions.iter().any(|a| &a.item_id == *id))
            .collect();
        if !not_safe.is_empty() {
            eprintln!(
                "error: --only item(s) are not in the Safe Docker list, so nothing was deleted: {}",
                not_safe
                    .iter()
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            eprintln!(
                "  Run `tidyard clean --docker` without --only to see what is Safe, \
                 Check first, and never deleted."
            );
            return ExitCode::FAILURE;
        }
        actions.retain(|a| only.contains(&a.item_id));
    }

    // Preview first, always: approval binds to ids previewed
    // would-delete in this same run (or Safe but for the kill
    // switch, so execution reports that refusal per item).
    let preview = preview_docker_clean(&actions, &config, &endpoint);
    let previewed_ids: Vec<String> = preview
        .outcomes
        .iter()
        .filter(|o| {
            o.status == "would-delete"
                || (o.status == "skipped" && o.reasons.iter().any(|r| r.contains("kill switch")))
        })
        .map(|o| o.item_id.clone())
        .collect();

    let mut startup_cleanup = None;
    let (clean_report, exit) = if yes {
        // yes implies irreversible here (refused above otherwise).
        let (mut actions2, _check_first2) = match discover_actions(&endpoint) {
            Ok(pair) => pair,
            Err(e) => {
                eprintln!("error: {e}");
                eprintln!("  Nothing was deleted.");
                return ExitCode::FAILURE;
            }
        };
        if !only.is_empty() {
            actions2.retain(|a| only.contains(&a.item_id));
        }
        let approval = DockerApproval::approve_irreversible(
            actions2
                .iter()
                .filter(|a| previewed_ids.contains(&a.item_id))
                .map(|a| a.item_id.clone())
                .collect::<Vec<_>>(),
        );
        let mut executor = match open_executor(&config) {
            Ok(executor) => executor,
            Err(code) => return code,
        };
        startup_cleanup = Some(
            serde_json::to_value(executor.startup_cleanup()).unwrap_or(serde_json::Value::Null),
        );
        let clean_report = executor.execute_docker(&actions2, Some(&approval), &endpoint);
        let exit = if !config.reclaim_allowed() || clean_report.totals.failed > 0 {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        };
        (clean_report, exit)
    } else {
        (preview, ExitCode::SUCCESS)
    };

    if json {
        let value = serde_json::json!({
            "docker_clean": clean_report,
            "check_first_items": check_first_items,
            "previewed_item_ids": previewed_ids,
            "startup_cleanup": startup_cleanup,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&value).unwrap_or_default()
        );
    } else {
        print_clean_docker(&clean_report, check_first_items, &only, top);
    }
    exit
}

fn print_clean_docker(
    report: &DockerCleanReport,
    check_first_items: usize,
    only: &[String],
    top: usize,
) {
    let t = &report.totals;
    if report.dry_run {
        println!("Tidyard clean --docker — DRY RUN, nothing was deleted");
        println!("  Docker: {}", report.endpoint);
        println!(
            "  {} Docker thing(s) can be deleted for good · about {} (estimate)",
            t.would_delete,
            humanize(t.est_bytes)
        );
        println!("  These cannot be put back. There is no undo for Docker cleaning.");
    } else {
        println!("Tidyard clean --docker — done");
        println!("  Docker: {}", report.endpoint);
        println!(
            "  Deleted {} Docker thing(s) for good · about {} (estimate)",
            t.deleted,
            humanize(t.est_bytes)
        );
        if let Some(measured) = t.measured_space_reclaimed_bytes {
            println!(
                "  Docker measured {} actually reclaimed from build leftovers",
                humanize(measured)
            );
        }
        if t.already_gone > 0 {
            println!("  {} thing(s) were already gone", t.already_gone);
        }
    }

    let group = |title: &str, statuses: &[&str]| {
        let shown: Vec<_> = report
            .outcomes
            .iter()
            .filter(|o| statuses.contains(&o.status.as_str()))
            .collect();
        if shown.is_empty() {
            return;
        }
        println!("\n{title} ({}):", shown.len());
        for outcome in shown.iter().take(top) {
            println!(
                "  {:>10} est.  {} — {}",
                humanize(outcome.est_bytes),
                plain_category_name(outcome.category),
                outcome.display_label
            );
            println!("      {}", outcome.plain_reason);
            if report.dry_run && outcome.status == "would-delete" {
                println!("      id {}", outcome.item_id);
            }
            for warning in &outcome.warnings {
                println!("      warning: {warning}");
            }
        }
        if shown.len() > top {
            if report.dry_run && statuses.contains(&"would-delete") {
                // The rerun command approves every Safe item, not
                // only the rows on screen: say so before consent.
                println!(
                    "  … {} more Safe item(s) not shown here — the command below \
                     would delete those too. Raise --top or use --json to see \
                     every item before approving.",
                    shown.len() - top
                );
            } else {
                println!(
                    "  … {} more not shown here (raise --top or use --json)",
                    shown.len() - top
                );
            }
        }
    };
    if report.dry_run {
        group(
            "Safe to delete for good — would be deleted with --yes --irreversible",
            &["would-delete"],
        );
    } else {
        group("Deleted for good", &["deleted", "already-gone"]);
    }
    group(
        "Skipped — left alone",
        &["skipped", "not-approved", "failed"],
    );
    group("Never deleted by Tidyard", &["excluded"]);

    if check_first_items > 0 {
        println!(
            "\n  {check_first_items} Check-first Docker item(s) were not deleted \
             (tagged images, shared build leftovers, named saved data). \
             Tidyard never deletes those for you."
        );
    }
    for note in &report.notes {
        println!("  note: {note}");
    }
    if report.dry_run {
        if t.would_delete > 0 {
            let only_args: String = only.iter().map(|id| format!(" --only {id}")).collect();
            println!(
                "\n  To delete the Safe items above for good (cannot be put back), run:\n    \
                 tidyard clean --docker{only_args} --yes --irreversible"
            );
        } else {
            println!("\n  Nothing in Docker is proven Safe to delete right now.");
        }
    }
}

// ---------------------------------------- clean --worktrees (v0.2 Phase 4)

/// Worktree removal: distinct consent type, dry-run by default,
/// `--yes --irreversible` executes Safe copies only (the copy has
/// no undo; `--irreversible` alone still dry-runs). Approval binds to the
/// previewed would-remove list, re-discovered before execution
/// (P2-7 pattern). Roots are discovery roots, not a path scope on
/// the copy itself (design §2).
fn run_clean_worktrees(
    roots: Vec<PathBuf>,
    yes: bool,
    irreversible: bool,
    only: Vec<String>,
    config_file: Option<PathBuf>,
    json: bool,
    top: usize,
) -> ExitCode {
    if yes && !irreversible {
        eprintln!(
            "error: removing extra project copies deletes each copy for good — there is \
             no undo for the copy (the work is saved online and the branch stays, and \
             build folders inside must be rebuilt). --yes alone is refused: \
             --irreversible is also required. Nothing was removed."
        );
        eprintln!("  First see the list:  tidyard clean --worktrees");
        eprintln!("  Then:  tidyard clean --worktrees --yes --irreversible");
        return ExitCode::FAILURE;
    }
    let mut config = match load_config_or_report(config_file.as_ref()) {
        Ok(config) => config,
        Err(code) => return code,
    };
    let Some(home) = home_dir() else {
        eprintln!("error: could not determine home directory (HOME/USERPROFILE unset)");
        return ExitCode::FAILURE;
    };
    if !roots.is_empty() {
        config.roots = roots
            .iter()
            .map(|root| {
                let text = root.to_string_lossy();
                if text == "~" {
                    home.clone()
                } else if let Some(rest) =
                    text.strip_prefix("~/").or_else(|| text.strip_prefix("~\\"))
                {
                    home.join(rest)
                } else {
                    root.clone()
                }
            })
            .collect();
    }

    // Discovery (Docker never queried) -> plan; only Safe
    // git_worktree_remove actions are candidates. Check-first and
    // In-use copies are counted and explained, never offered.
    let discover_actions = |config: &Config| {
        let report = discover(&DiscoveryOptions {
            home: home.clone(),
            os: OsKind::current(),
            config: config.clone(),
            include_docker: false,
            docker_top_n: 50,
            process_snapshot: None,
        });
        let plan = build_plan(&report.items, now_unix());
        let check_first = report
            .items
            .iter()
            .filter(|i| {
                i.category == tidyard_core::Category::Worktree
                    && i.verdict == Verdict::NeedsDecision
            })
            .count();
        let in_use = report
            .items
            .iter()
            .filter(|i| {
                i.category == tidyard_core::Category::Worktree && i.verdict == Verdict::KeepActive
            })
            .count();
        let actions: Vec<PlanAction> = plan
            .actions
            .into_iter()
            .filter(|a| a.action_kind == "git_worktree_remove")
            .collect();
        (report, actions, check_first, in_use)
    };

    let (report, mut actions, check_first_items, in_use_items) = discover_actions(&config);
    if !only.is_empty() {
        let not_safe: Vec<&String> = only
            .iter()
            .filter(|id| !actions.iter().any(|a| &a.item_id == *id))
            .collect();
        if !not_safe.is_empty() {
            eprintln!(
                "error: --only item(s) are not in the Safe extra-copy list, so nothing was removed: {}",
                not_safe
                    .iter()
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            eprintln!(
                "  Run `tidyard clean --worktrees` without --only to see what is Safe, \
                 Check first, and never removed."
            );
            return ExitCode::FAILURE;
        }
        actions.retain(|a| only.contains(&a.item_id));
    }

    // Preview first, always: approval binds to ids previewed
    // would-remove in this same run (or Safe but for the kill
    // switch, so execution reports that refusal per item).
    let preview = preview_worktree_clean(&actions, &config);
    let previewed_ids: Vec<String> = preview
        .outcomes
        .iter()
        .filter(|o| {
            o.status == "would-remove"
                || (o.status == "skipped" && o.reasons.iter().any(|r| r.contains("kill switch")))
        })
        .map(|o| o.item_id.clone())
        .collect();

    let mut startup_cleanup = None;
    let (clean_report, exit) = if yes {
        let (_report2, mut actions2, _check2, _in_use2) = discover_actions(&config);
        if !only.is_empty() {
            actions2.retain(|a| only.contains(&a.item_id));
        }
        let approval = WorktreeApproval::approve_worktree_removal(
            actions2
                .iter()
                .filter(|a| previewed_ids.contains(&a.item_id))
                .map(|a| a.item_id.clone())
                .collect::<Vec<_>>(),
        );
        let mut executor = match open_executor(&config) {
            Ok(executor) => executor,
            Err(code) => return code,
        };
        startup_cleanup = Some(
            serde_json::to_value(executor.startup_cleanup()).unwrap_or(serde_json::Value::Null),
        );
        let clean_report = executor.execute_worktrees(&actions2, Some(&approval));
        let exit = if !config.reclaim_allowed() || clean_report.totals.failed > 0 {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        };
        (clean_report, exit)
    } else {
        (preview, ExitCode::SUCCESS)
    };

    if json {
        let value = serde_json::json!({
            "worktree_clean": clean_report,
            "check_first_items": check_first_items,
            "in_use_items": in_use_items,
            "previewed_item_ids": previewed_ids,
            "startup_cleanup": startup_cleanup,
            "roots_scanned": report.roots_scanned,
            "errors": report.errors,
            "notes": report.notes,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&value).unwrap_or_default()
        );
    } else {
        print_clean_worktrees(
            &clean_report,
            check_first_items,
            in_use_items,
            &only,
            &report,
            top,
        );
    }
    exit
}

fn print_clean_worktrees(
    report: &WorktreeCleanReport,
    check_first_items: usize,
    in_use_items: usize,
    only: &[String],
    discovery: &DiscoveryReport,
    top: usize,
) {
    let t = &report.totals;
    if report.dry_run {
        println!("Tidyard clean --worktrees — DRY RUN, nothing was removed");
        println!(
            "  {} extra project copy(ies) can be safely removed · about {} (estimate)",
            t.would_remove,
            humanize(t.est_bytes)
        );
        println!(
            "  The work is saved online and the branch stays. The copy itself has no \
             undo, and build folders inside it are deleted for good."
        );
    } else {
        println!("Tidyard clean --worktrees — done");
        println!(
            "  Removed {} extra project copy(ies) · about {} freed (estimate)",
            t.removed,
            humanize(t.est_bytes)
        );
        if t.removed > 0 {
            println!(
                "  The branches stay, so any copy can be made again from its branch. \
                 Build folders that were inside must be rebuilt."
            );
        }
    }

    let group = |title: &str, statuses: &[&str]| {
        let shown: Vec<_> = report
            .outcomes
            .iter()
            .filter(|o| statuses.contains(&o.status.as_str()))
            .collect();
        if shown.is_empty() {
            return;
        }
        println!("\n{title} ({}):", shown.len());
        for outcome in shown.iter().take(top) {
            println!(
                "  {:>10} est.  Extra project copy — {}",
                humanize(outcome.est_bytes),
                outcome.path
            );
            if let Some(branch) = &outcome.branch {
                println!("      branch '{branch}' stays");
            }
            println!("      {}", outcome.plain_reason);
            if report.dry_run && outcome.status == "would-remove" {
                println!("      id {}", outcome.item_id);
            }
            for warning in &outcome.warnings {
                println!("      warning: {warning}");
            }
        }
        if shown.len() > top {
            if report.dry_run && statuses.contains(&"would-remove") {
                println!(
                    "  … {} more Safe copy(ies) not shown here — the command below \
                     would remove those too. Raise --top or use --json to see \
                     every copy before approving.",
                    shown.len() - top
                );
            } else {
                println!(
                    "  … {} more not shown here (raise --top or use --json)",
                    shown.len() - top
                );
            }
        }
    };
    if report.dry_run {
        group(
            "Safe to remove — would be removed with --yes --irreversible",
            &["would-remove"],
        );
    } else {
        group("Removed", &["removed"]);
    }
    group(
        "Skipped — left alone",
        &["skipped", "not-approved", "failed"],
    );
    group("Never removed by Tidyard", &["excluded"]);

    if check_first_items > 0 {
        println!(
            "\n  {check_first_items} Check-first extra copy(ies) were not removed \
             (not merged, not saved online, or holding files that exist only there)."
        );
    }
    if in_use_items > 0 {
        println!(
            "  {in_use_items} In-use copy(ies) were left alone (your main copy, \
             unsaved changes, or something working there)."
        );
    }
    for note in &discovery.notes {
        println!("  note: {note}");
    }
    for error in &discovery.errors {
        println!("  error: {error}");
    }
    for note in &report.notes {
        println!("  note: {note}");
    }
    if report.dry_run {
        if t.would_remove > 0 {
            let only_args: String = only.iter().map(|id| format!(" --only {id}")).collect();
            println!(
                "\n  To remove the Safe copies above for good (branch stays, build \
                 folders inside must be rebuilt), run the same command with \
                 --yes --irreversible:\n    \
                 tidyard clean --worktrees{only_args} --yes --irreversible"
            );
        } else {
            println!("\n  No extra project copy is proven Safe to remove right now.");
        }
    }
}

// ----------------------------------------------------- quarantine (v0.2)

fn run_quarantine(action: QuarantineAction) -> ExitCode {
    let config_file = match &action {
        QuarantineAction::List { config, .. } => config,
        QuarantineAction::Restore { config, .. } => config,
        QuarantineAction::DeleteNow { config, .. } => config,
        QuarantineAction::PurgeExpired { config, .. } => config,
    };
    let config = match load_config_or_report(config_file.as_ref()) {
        Ok(config) => config,
        Err(code) => return code,
    };
    let mut executor = match open_executor(&config) {
        Ok(executor) => executor,
        Err(code) => return code,
    };
    match action {
        QuarantineAction::List { json, .. } => {
            let outcome = match executor.list_quarantine() {
                Ok(outcome) => outcome,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::FAILURE;
                }
            };
            if json {
                let value = serde_json::json!({
                    "quarantine_root": executor.root().display().to_string(),
                    "startup_cleanup": executor.startup_cleanup(),
                    "items": outcome.items,
                    "problems": outcome.problems,
                });
                println!(
                    "{}",
                    serde_json::to_string_pretty(&value).unwrap_or_default()
                );
            } else if outcome.items.is_empty() {
                println!("Cleaned items — nothing here yet");
                println!(
                    "  When you clean, things wait here for {} day(s) so you can change your mind.",
                    config.quarantine_retention_days
                );
            } else {
                println!(
                    "Cleaned items — {} thing(s) can still be put back",
                    outcome.items.len()
                );
                for item in &outcome.items {
                    let category = tidyard_core::Category::from_key(&item.category)
                        .map(plain_category_name)
                        .unwrap_or("Cleaned item");
                    println!(
                        "  {:>10} allocated · {:>10} apparent  {} — {}",
                        humanize(item.allocated_bytes),
                        humanize(item.apparent_bytes),
                        category,
                        item.original_path.display()
                    );
                    println!(
                        "      id {} · cleaned {} · put back by {} · status {}",
                        item.uid,
                        fmt_unix(item.moved_at_unix),
                        fmt_unix(item.expires_at_unix),
                        item.payload_status
                    );
                    println!(
                        "      put back with `tidyard quarantine restore {}`",
                        item.uid
                    );
                }
            }
            if !json {
                for problem in &outcome.problems {
                    println!(
                        "  problem: {} — {}",
                        problem.path.display(),
                        problem.message
                    );
                }
            }
            ExitCode::SUCCESS
        }
        QuarantineAction::Restore {
            uid,
            keep_both,
            create_parent,
            json,
            ..
        } => {
            let options = RestoreOptions {
                on_conflict: if keep_both {
                    OnConflict::RenameKeepBoth
                } else {
                    OnConflict::Refuse
                },
                create_parent,
            };
            match executor.restore(&uid, options) {
                Ok(restored) => {
                    if json {
                        let value = serde_json::json!({
                            "uid": restored.uid,
                            "restored_to": restored.restored_to.display().to_string(),
                            "original_path": restored.original_path.display().to_string(),
                            "kept_both": restored.kept_both,
                            "apparent_bytes": restored.apparent_bytes,
                            "hardlinks_broken": restored.hardlinks_broken,
                            "content_verified": restored.content_verified,
                            "warnings": restored.warnings,
                        });
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&value).unwrap_or_default()
                        );
                    } else {
                        if restored.kept_both {
                            println!(
                                "Put back beside the new one at {} ({}) — kept both. \
                                 The new one at {} was not overwritten.",
                                restored.restored_to.display(),
                                humanize(restored.apparent_bytes),
                                restored.original_path.display()
                            );
                        } else {
                            println!(
                                "Put back {} ({})",
                                restored.restored_to.display(),
                                humanize(restored.apparent_bytes)
                            );
                        }
                        for warning in &restored.warnings {
                            println!("  warning: {warning}");
                        }
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("error: could not put it back: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        QuarantineAction::DeleteNow { uid, yes, json, .. } => {
            if !yes {
                eprintln!(
                    "error: deleting a cleaned item now is for good — it cannot be put back. \
                     Nothing was deleted."
                );
                eprintln!("  First see the list:  tidyard quarantine list");
                eprintln!(
                    "  Then, if you accept it is gone for good:  \
                     tidyard quarantine delete-now {uid} --yes"
                );
                return ExitCode::FAILURE;
            }
            match executor.purge(&uid) {
                Ok(purged) => {
                    if json {
                        let value = serde_json::json!({
                            "uid": purged.uid,
                            "original_path": purged.original_path.display().to_string(),
                            "apparent_bytes": purged.apparent_bytes,
                            "allocated_bytes": purged.allocated_bytes,
                            "may_free_zero_bytes": purged.may_free_zero_bytes,
                            "payload_missing": purged.payload_missing,
                            "payload_damaged": purged.payload_damaged,
                            "warnings": purged.warnings,
                        });
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&value).unwrap_or_default()
                        );
                    } else {
                        println!(
                            "Deleted for good: {} (was {}) · {} allocated · {} apparent. \
                             This cannot be put back.",
                            purged.uid,
                            purged.original_path.display(),
                            humanize(purged.allocated_bytes),
                            humanize(purged.apparent_bytes)
                        );
                        if purged.payload_missing {
                            println!(
                                "  Note: its files were already gone, so nothing was \
                                 deleted and no space was freed."
                            );
                        } else if purged.may_free_zero_bytes {
                            println!(
                                "  Note: this may have freed 0 bytes (its files were \
                                 still linked from elsewhere)."
                            );
                        }
                        if purged.payload_damaged {
                            println!(
                                "  Note: the cleaned item was damaged and could not \
                                 have been put back safely."
                            );
                        }
                        for warning in &purged.warnings {
                            println!("  warning: {warning}");
                        }
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("error: could not delete it for good: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        QuarantineAction::PurgeExpired { json, .. } => match executor.purge_expired() {
            Ok(outcome) => {
                let apparent: u64 = outcome.purged.iter().map(|p| p.apparent_bytes).sum();
                let allocated: u64 = outcome.purged.iter().map(|p| p.allocated_bytes).sum();
                if json {
                    let value = serde_json::json!({
                        "purged": outcome.purged.iter().map(|p| serde_json::json!({
                            "uid": p.uid,
                            "original_path": p.original_path.display().to_string(),
                            "apparent_bytes": p.apparent_bytes,
                            "allocated_bytes": p.allocated_bytes,
                            "may_free_zero_bytes": p.may_free_zero_bytes,
                            "payload_missing": p.payload_missing,
                            "payload_damaged": p.payload_damaged,
                            "warnings": p.warnings,
                        })).collect::<Vec<_>>(),
                        "failures": outcome.failures,
                        "problems": outcome.problems,
                        "apparent_bytes": apparent,
                        "allocated_bytes": allocated,
                    });
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&value).unwrap_or_default()
                    );
                } else if outcome.purged.is_empty() {
                    println!("Nothing to delete for good — no cleaned items have expired");
                } else {
                    println!(
                        "Deleted for good: {} expired thing(s) · {} allocated · {} apparent",
                        outcome.purged.len(),
                        humanize(allocated),
                        humanize(apparent)
                    );
                    for purged in &outcome.purged {
                        println!("  {} — was {}", purged.uid, purged.original_path.display());
                        for warning in &purged.warnings {
                            println!("      warning: {warning}");
                        }
                    }
                }
                if !json {
                    for failure in &outcome.failures {
                        println!("  could not delete {}: {}", failure.target, failure.reason);
                    }
                    for problem in &outcome.problems {
                        println!(
                            "  problem: {} — {}",
                            problem.path.display(),
                            problem.message
                        );
                    }
                }
                if outcome.failures.is_empty() {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::FAILURE
                }
            }
            Err(e) => {
                eprintln!("error: could not delete expired items: {e}");
                ExitCode::FAILURE
            }
        },
    }
}

// ----------------------------------------------------- history (v0.2 Phase 5)

/// Plain audit history: every clean / skip / put-back / delete,
/// newest first. Internal bookkeeping rows (audit preflight) are
/// hidden in human output and kept in JSON. Read-only apart from
/// opening the store exactly like `quarantine list` does.
fn run_history(config_file: Option<PathBuf>, json: bool, top: usize) -> ExitCode {
    let config = match load_config_or_report(config_file.as_ref()) {
        Ok(config) => config,
        Err(code) => return code,
    };
    let executor = match open_executor(&config) {
        Ok(executor) => executor,
        Err(code) => return code,
    };
    let total = executor.audit_count().unwrap_or(0);
    // JSON is the export: every row, never silently capped by
    // --top. Human output is capped and discloses the cap below.
    let limit = if json {
        usize::try_from(total).unwrap_or(usize::MAX)
    } else {
        top.max(1)
    };
    let rows = match executor.list_audit(limit) {
        Ok(rows) => rows,
        Err(e) => {
            eprintln!("error: could not read history: {e}");
            return ExitCode::FAILURE;
        }
    };
    if json {
        let entries: Vec<_> = rows
            .iter()
            .map(|row| {
                let plain = plain_audit(row);
                serde_json::json!({
                    "row": row,
                    "plain_title": plain.title,
                    "plain_reason": plain.reason,
                    "plain_target": plain.target,
                    "technical_only": plain.technical_only,
                })
            })
            .collect();
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "entries": entries,
                "total": total,
                "has_more": false,
            }))
            .unwrap_or_default()
        );
        return ExitCode::SUCCESS;
    }
    let visible: Vec<_> = rows
        .iter()
        .map(|row| (row, plain_audit(row)))
        .filter(|(_, plain)| !plain.technical_only)
        .collect();
    if visible.is_empty() {
        println!("History — nothing cleaned yet");
        println!(
            "  When Tidyard cleans, skips, puts back or deletes something, it is listed here."
        );
        return ExitCode::SUCCESS;
    }
    let hidden = rows.len() - visible.len();
    println!(
        "History — newest first (showing {} of {} entries{})",
        visible.len(),
        total,
        if (rows.len() as u64) < total {
            "; raise --top to see more, or use --json to export all".to_string()
        } else if hidden > 0 {
            format!(
                "; {hidden} technical bookkeeping entr{} hidden, --json shows them",
                if hidden == 1 { "y" } else { "ies" }
            )
        } else {
            String::new()
        }
    );
    for (row, plain) in &visible {
        println!("  {}  {}", fmt_unix(row.at_unix), plain.title);
        println!("      {}", plain.target);
        if !plain.reason.is_empty() {
            println!("      {}", plain.reason);
        }
        if let Some(bytes) = row.bytes_freed {
            if bytes > 0 {
                println!("      about {} (apparent)", humanize(bytes as u64));
            }
        }
    }
    ExitCode::SUCCESS
}

// ------------------------------------------- check + schedule (Phase 6)

struct CheckArgs {
    roots: Vec<PathBuf>,
    scheduled: bool,
    config_file: Option<PathBuf>,
    no_docker: bool,
    no_history: bool,
    notify: bool,
    no_notify: bool,
    notification_log: Option<PathBuf>,
    json: bool,
    top: usize,
}

/// Record audit rows best-effort; returns an error string when the
/// audit log could not be written (callers surface it, never hide).
fn record_audit_rows(rows: &[(&str, &str, &str, serde_json::Value)]) -> Option<String> {
    let mut store = match HistoryStore::open_default() {
        Ok(store) => store,
        Err(e) => return Some(format!("could not open the audit log: {e}")),
    };
    for (action, target, result, detail) in rows {
        if let Err(e) = store.record_audit(
            now_unix(),
            action,
            target,
            None,
            None,
            result,
            Some(&detail.to_string()),
        ) {
            return Some(format!("could not write the audit log: {e}"));
        }
    }
    None
}

fn run_check(args: CheckArgs) -> ExitCode {
    let started = now_unix();
    let mut config = match load_config_or_report(args.config_file.as_ref()) {
        Ok(config) => config,
        Err(code) => return code,
    };
    let Some(home) = home_dir() else {
        eprintln!("error: could not determine home directory (HOME/USERPROFILE unset)");
        return ExitCode::FAILURE;
    };
    // Explicit roots scope both the check and any auto-clean,
    // exactly like `tidyard clean <roots>` (P2-7).
    let scope_roots: Option<Vec<PathBuf>> = if args.roots.is_empty() {
        None
    } else {
        let expanded: Vec<PathBuf> = args
            .roots
            .iter()
            .map(|root| {
                let text = root.to_string_lossy();
                if text == "~" {
                    home.clone()
                } else if let Some(rest) =
                    text.strip_prefix("~/").or_else(|| text.strip_prefix("~\\"))
                {
                    home.join(rest)
                } else {
                    root.clone()
                }
            })
            .collect();
        config.roots = expanded.clone();
        Some(expanded)
    };

    let mut partial_failure = false;
    // M2/M3: every partial failure is collected in plain words for
    // human output, JSON and the audit row; purge/auto-clean
    // problems additionally go into the notification so a
    // scheduled run never fails silently.
    let mut problems: Vec<String> = Vec::new();
    let mut notification_problems: Vec<String> = Vec::new();

    // Scheduled housekeeping first, so freed space counts in the
    // budget evaluation: delete expired cleaned items for good.
    // The engine audit-logs each purge. Kill switch = skip with a
    // plain reason, not an error; other failures are partial.
    let mut purge_json = serde_json::Value::Null;
    let mut purge_skipped: Option<String> = None;
    let mut purge_error: Option<String> = None;
    let mut expired_purged: Option<(u64, u64)> = None;
    if args.scheduled {
        if !config.reclaim_allowed() {
            purge_skipped = Some(
                "Cleaning is turned off (kill switch), so expired cleaned items \
                 were not deleted for good."
                    .to_string(),
            );
        } else {
            match open_executor(&config) {
                Ok(mut executor) => match executor.purge_expired() {
                    Ok(outcome) => {
                        let allocated: u64 = outcome.purged.iter().map(|p| p.allocated_bytes).sum();
                        expired_purged = Some((outcome.purged.len() as u64, allocated));
                        // M2: purge failures, store problems and
                        // post-delete warnings are partial failures,
                        // surfaced in human output — not buried in
                        // JSON while the header says "all good".
                        for failure in &outcome.failures {
                            partial_failure = true;
                            problems.push(format!(
                                "An expired cleaned item could not be deleted for \
                                 good ({}): {}",
                                failure.target, failure.reason
                            ));
                        }
                        for problem in &outcome.problems {
                            partial_failure = true;
                            problems.push(format!(
                                "Cleaned-items store problem at {}: {}",
                                problem.path.display(),
                                problem.message
                            ));
                        }
                        for purged in &outcome.purged {
                            for warning in &purged.warnings {
                                partial_failure = true;
                                problems.push(format!(
                                    "Expired cleaned item {} was deleted for good, \
                                     but Tidyard could not finish recording it: \
                                     {warning}",
                                    purged.uid
                                ));
                            }
                        }
                        if outcome.purged.iter().any(|p| !p.warnings.is_empty()) {
                            notification_problems.push(
                                "Expired cleaned items were deleted for good, but \
                                 Tidyard could not finish recording every deletion. \
                                 Open Tidyard to review Cleaned items."
                                    .to_string(),
                            );
                        }
                        if !outcome.failures.is_empty() || !outcome.problems.is_empty() {
                            notification_problems.push(format!(
                                "Some expired cleaned items could not be deleted \
                                 for good ({} failure(s), {} store problem(s)). \
                                 Open Tidyard to see them; nothing was forced.",
                                outcome.failures.len(),
                                outcome.problems.len()
                            ));
                        }
                        purge_json = serde_json::json!({
                            "purged": outcome.purged.iter().map(|p| serde_json::json!({
                                "uid": p.uid,
                                "original_path": p.original_path.display().to_string(),
                                "apparent_bytes": p.apparent_bytes,
                                "allocated_bytes": p.allocated_bytes,
                                "may_free_zero_bytes": p.may_free_zero_bytes,
                                "payload_missing": p.payload_missing,
                                "payload_damaged": p.payload_damaged,
                                "warnings": p.warnings,
                            })).collect::<Vec<_>>(),
                            "failures": outcome.failures,
                            "problems": outcome.problems,
                            "allocated_bytes": allocated,
                        });
                    }
                    Err(e) => {
                        partial_failure = true;
                        purge_error = Some(format!(
                            "Expired cleaned items could not be deleted for good: {e}"
                        ));
                        problems.push(purge_error.clone().unwrap());
                        notification_problems.push(
                            "Expired cleaned items could not be deleted for good. \
                             Open Tidyard to see what happened."
                                .to_string(),
                        );
                    }
                },
                Err(_) => {
                    partial_failure = true;
                    purge_error = Some(
                        "Tidyard could not open its cleaned-items store, so expired \
                         items were not deleted for good and nothing was auto-cleaned."
                            .to_string(),
                    );
                    problems.push(purge_error.clone().unwrap());
                    notification_problems.push(
                        "Tidyard could not open its cleaned-items store, so expired \
                         items were not deleted for good and nothing was \
                         auto-cleaned."
                            .to_string(),
                    );
                }
            }
        }
    }

    // Scan + plan (read-only), history snapshot, budget evaluation.
    let report = discover(&DiscoveryOptions {
        home: home.clone(),
        os: OsKind::current(),
        config: config.clone(),
        include_docker: !args.no_docker,
        docker_top_n: 50,
        process_snapshot: None,
    });
    let plan = build_plan(&report.items, now_unix());
    // M2: discovery errors mean the check did not see everything;
    // that is a partial failure (exit 1), never "all good".
    for error in &report.errors {
        partial_failure = true;
        problems.push(format!("Tidyard could not check everything: {error}"));
    }
    let history_intended = !args.no_history && config.history_enabled;
    let history_error = record_history(
        history_intended,
        report.roots_scanned.clone(),
        &report.items,
        Some(&plan),
        started,
        config.history_retention,
    );
    if let Some(error) = &history_error {
        partial_failure = true;
        problems.push(format!(
            "This check could not be recorded in Tidyard history ({error})."
        ));
    }
    let history_recorded = history_intended && history_error.is_none();
    let disk_root = config
        .roots
        .first()
        .cloned()
        .unwrap_or_else(|| home.clone());
    let evaluation = evaluate_budgets(&config, plan.totals.est_bytes, disk_space(&disk_root));

    let candidates = auto_clean_candidates(&plan.actions);
    let safe_filesystem_bytes: u64 = candidates.iter().map(|a| a.est_bytes).sum();
    let safe_filesystem_count = candidates.len() as u64;
    let check_first_items = report
        .items
        .iter()
        .filter(|i| i.verdict == Verdict::NeedsDecision && i.counts_toward_totals)
        .count();
    let docker_actions = plan
        .actions
        .iter()
        .filter(|a| a.action_kind == "docker_api")
        .count();
    let worktree_actions = plan
        .actions
        .iter()
        .filter(|a| a.action_kind == "git_worktree_remove")
        .count();

    // D3 auto-clean: scheduled + explicitly enabled + kill switch
    // allows. Same preview-bind-then-re-discover approval as
    // `tidyard clean --yes`; executor re-proves every item.
    let decision = decide_auto_clean(&config, args.scheduled);
    // L3: `considered` counts only approved candidates actually
    // submitted to the executor — 0 when auto-clean did not run,
    // and quarantined+skipped+failed accounts for exactly them
    // (non-candidate actions the executor labels skipped/excluded
    // are not auto-clean's to count).
    let mut auto_summary = AutoCleanSummary {
        ran: false,
        considered: 0,
        retention_days: config.quarantine_retention_days,
        ..AutoCleanSummary::default()
    };
    let mut auto_report: Option<CleanReport> = None;
    let mut auto_error: Option<String> = None;
    if decision.run && purge_error.is_some() {
        auto_error =
            Some("Automatic cleaning did not run because expiry housekeeping failed.".to_string());
        problems.push(auto_error.clone().unwrap());
        notification_problems
            .push("Automatic cleaning did not run because expiry housekeeping failed.".to_string());
    }
    if decision.run && purge_error.is_none() {
        let fs_actions: Vec<PlanAction> = plan
            .actions
            .iter()
            .filter(|a| a.action_kind == "quarantine_move")
            .cloned()
            .collect();
        let preview = preview_clean_scoped(&fs_actions, &config, scope_roots.as_deref());
        let previewed_ids: Vec<String> = preview
            .outcomes
            .iter()
            .filter(|o| o.status == "would-quarantine")
            .map(|o| o.item_id.clone())
            .collect();
        // Re-discover filesystem only; approve only ids previewed
        // Safe above that are still auto-clean candidates now.
        let report2 = discover(&DiscoveryOptions {
            home: home.clone(),
            os: OsKind::current(),
            config: config.clone(),
            include_docker: false,
            docker_top_n: 50,
            process_snapshot: None,
        });
        for error in &report2.errors {
            partial_failure = true;
            problems.push(format!(
                "Tidyard could not re-check everything before automatic \
                 cleaning: {error}"
            ));
        }
        let plan2 = build_plan(&report2.items, now_unix());
        let actions2: Vec<PlanAction> = plan2
            .actions
            .iter()
            .filter(|a| a.action_kind == "quarantine_move")
            .cloned()
            .collect();
        let approved_ids: Vec<String> = auto_clean_candidates(&actions2)
            .iter()
            .filter(|a| previewed_ids.contains(&a.item_id))
            .map(|a| a.item_id.clone())
            .collect();
        let approval = BatchApproval::approve_batch(approved_ids.clone());
        match open_executor(&config) {
            Ok(mut executor) => {
                let clean =
                    executor.execute_scoped(&actions2, Some(&approval), scope_roots.as_deref());
                auto_summary.ran = true;
                auto_summary.considered = approved_ids.len() as u64;
                for outcome in clean
                    .outcomes
                    .iter()
                    .filter(|o| approved_ids.contains(&o.item_id))
                {
                    match outcome.status.as_str() {
                        "quarantined" => {
                            auto_summary.quarantined += 1;
                            auto_summary.allocated_bytes += outcome.allocated_bytes;
                        }
                        "failed" => auto_summary.failed += 1,
                        _ => auto_summary.skipped += 1,
                    }
                    for warning in &outcome.warnings {
                        partial_failure = true;
                        problems.push(format!(
                            "Automatic cleaning moved {} but could not finish \
                             recording it: {warning}",
                            outcome.item_id
                        ));
                        notification_problems.push(
                            "Automatic cleaning moved something but could not \
                             finish recording it. Open Tidyard to review \
                             Cleaned items."
                                .to_string(),
                        );
                    }
                }
                // Any approved candidate with no outcome at all is
                // a skip, never silently uncounted (L3).
                let accounted =
                    auto_summary.quarantined + auto_summary.skipped + auto_summary.failed;
                if accounted < auto_summary.considered {
                    auto_summary.skipped += auto_summary.considered - accounted;
                }
                if auto_summary.failed > 0 {
                    partial_failure = true;
                    problems.push(format!(
                        "{} thing(s) could not be cleaned automatically.",
                        auto_summary.failed
                    ));
                    // The notification body carries the failure
                    // count from the summary (M3).
                }
                auto_report = Some(clean);
            }
            Err(_) => {
                partial_failure = true;
                auto_error = Some(
                    "Tidyard could not open its cleaned-items store, so automatic \
                     cleaning did not run."
                        .to_string(),
                );
                problems.push(auto_error.clone().unwrap());
                notification_problems.push(auto_error.clone().unwrap());
            }
        }
    }

    // Notification decision + delivery. The notification only
    // opens review; it never cleans (core wording guarantees it).
    let notification = build_notification(
        &evaluation,
        safe_filesystem_bytes,
        safe_filesystem_count,
        Some(&auto_summary),
        expired_purged,
        &notification_problems,
    );
    let (notify_decision, notify_reason, delivery): (&str, String, Option<NotifyOutcome>) =
        match &notification {
            None => (
                "none",
                "No alert, no automatic-cleaning run, no expired items deleted and no housekeeping problem, so no notification.".to_string(),
                None,
            ),
            Some(note) => {
                if args.no_notify {
                    (
                        "suppressed",
                        "Notification suppressed by --no-notify.".to_string(),
                        None,
                    )
                } else if !config.notifications_enabled {
                    (
                        "suppressed",
                        "Notifications are turned off in Settings \
                         (notifications_enabled = false)."
                            .to_string(),
                        None,
                    )
                } else if !args.scheduled && !args.notify {
                    (
                        "suppressed",
                        "Manual check: pass --notify to send this notification. \
                         Scheduled checks send it automatically."
                            .to_string(),
                        None,
                    )
                } else {
                    let outcome = match &args.notification_log {
                        Some(path) => LogNotifier::new(path.clone()).notify(note),
                        None => {
                            let fallback = data_dir().ok().map(|dir| dir.join("notifications.log"));
                            OsNotifier {
                                os: OsKind::current(),
                                runner: Box::new(RealCommandRunner::default()),
                                fallback_log: fallback,
                            }
                            .notify(note)
                        }
                    };
                    if !outcome.delivered {
                        partial_failure = true;
                        problems.push(format!(
                            "The notification could not be delivered ({}).",
                            outcome.detail.clone().unwrap_or_else(|| outcome.method.clone())
                        ));
                    }
                    ("notify", "Notification sent.".to_string(), Some(outcome))
                }
            }
        };

    let mut exit = if partial_failure {
        ExitCode::FAILURE
    } else if evaluation.alert {
        ExitCode::from(2)
    } else {
        ExitCode::SUCCESS
    };
    let mut exit_code = if partial_failure {
        1
    } else if evaluation.alert {
        2
    } else {
        0
    };

    // Audit the scheduled run (and the auto-clean batch summary).
    // Manual checks are read-only and audit nothing.
    let mut audit_error: Option<String> = None;
    if args.scheduled {
        let mut rows: Vec<(&str, &str, &str, serde_json::Value)> = Vec::new();
        if auto_summary.ran {
            rows.push((
                "auto-clean",
                "scheduled-check",
                if auto_summary.quarantined > 0 {
                    "ok"
                } else {
                    "skipped"
                },
                serde_json::json!({
                    "plain_reason": decision.plain_reason,
                    "considered": auto_summary.considered,
                    "quarantined": auto_summary.quarantined,
                    "skipped": auto_summary.skipped,
                    "failed": auto_summary.failed,
                    "allocated_bytes": auto_summary.allocated_bytes,
                    "retention_days": auto_summary.retention_days,
                }),
            ));
        }
        rows.push((
            "scheduled-check",
            "disk",
            if partial_failure {
                "failed"
            } else if evaluation.alert {
                "alert"
            } else {
                "ok"
            },
            serde_json::json!({
                "plain_reason": if partial_failure {
                    format!(
                        "Scheduled check could not do everything: {}",
                        problems.join(" ")
                    )
                } else if evaluation.alert {
                    evaluation.reasons.join(" ")
                } else if evaluation.disk_unknown {
                    "Scheduled check found nothing over your limits, but free \
                     space could not be measured."
                        .to_string()
                } else {
                    "Scheduled check found nothing over your limits.".to_string()
                },
                "problems": problems,
                "alert": evaluation.alert,
                "low_disk": evaluation.low_disk,
                "over_reclaimable_threshold": evaluation.over_reclaimable_threshold,
                "reclaimable_bytes": evaluation.reclaimable_bytes,
                "safe_filesystem_bytes": safe_filesystem_bytes,
                "safe_filesystem_count": safe_filesystem_count,
                "auto_clean_enabled": config.auto_clean_enabled,
                "auto_clean_ran": auto_summary.ran,
                "auto_cleaned": auto_summary.quarantined,
                "expired_purged": expired_purged.map(|(count, _)| count),
                "notification_decision": notify_decision,
                "notification_method": delivery.as_ref().map(|d| d.method.clone()),
                "notification_delivered": delivery.as_ref().map(|d| d.delivered),
                "exit_code": exit_code,
            }),
        ));
        audit_error = record_audit_rows(&rows);
        if let Some(error) = &audit_error {
            // The summary audit failed: partial failure, exit 1.
            // (Per-item purge/clean rows were written by the engine.)
            eprintln!("warning: {error}");
            problems.push(format!(
                "This scheduled check could not be written to Tidyard history \
                 ({error})."
            ));
            partial_failure = true;
            exit = ExitCode::FAILURE;
            exit_code = 1;
        }
    }

    if args.json {
        let value = serde_json::json!({
            "check": {
                "scheduled": args.scheduled,
                "alert": evaluation.alert,
                "partial_failure": partial_failure,
                "problems": problems,
                "exit_code": exit_code,
                "budget": evaluation,
                "plan_totals": plan.totals,
                "safe_filesystem": {
                    "count": safe_filesystem_count,
                    "est_bytes": safe_filesystem_bytes,
                },
                "check_first_items": check_first_items,
                "docker_actions_not_auto_cleaned": docker_actions,
                "worktree_actions_not_auto_cleaned": worktree_actions,
                "housekeeping": {
                    "purge_expired": purge_json,
                    "skipped_reason": purge_skipped,
                    "error": purge_error,
                },
                "auto_clean": {
                    "enabled": config.auto_clean_enabled,
                    "decision": decision,
                    "summary": auto_summary,
                    "error": auto_error,
                    "report": auto_report,
                },
                "notification": {
                    "decision": notify_decision,
                    "reason": notify_reason,
                    "notification": notification,
                    "delivery": delivery,
                },
                "history_recorded": history_recorded,
                "history_error": history_error,
                "audit_error": audit_error,
                "roots_scanned": report.roots_scanned,
                "errors": report.errors,
                "notes": report.notes,
            }
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&value).unwrap_or_default()
        );
    } else {
        print_check(
            &args,
            &config,
            &evaluation,
            &plan,
            &report,
            safe_filesystem_bytes,
            safe_filesystem_count,
            check_first_items,
            docker_actions,
            worktree_actions,
            &decision.plain_reason,
            &auto_summary,
            expired_purged,
            purge_skipped.as_deref(),
            purge_error.as_deref(),
            auto_error.as_deref(),
            &problems,
            &notification,
            notify_decision,
            &notify_reason,
            delivery.as_ref(),
            exit_code,
        );
    }
    exit
}

#[allow(clippy::too_many_arguments)]
fn print_check(
    args: &CheckArgs,
    config: &Config,
    evaluation: &tidyard_core::BudgetEvaluation,
    plan: &Plan,
    report: &DiscoveryReport,
    safe_filesystem_bytes: u64,
    safe_filesystem_count: u64,
    check_first_items: usize,
    docker_actions: usize,
    worktree_actions: usize,
    auto_clean_reason: &str,
    auto_summary: &AutoCleanSummary,
    expired_purged: Option<(u64, u64)>,
    purge_skipped: Option<&str>,
    purge_error: Option<&str>,
    auto_error: Option<&str>,
    problems: &[String],
    notification: &Option<tidyard_core::Notification>,
    notify_decision: &str,
    notify_reason: &str,
    delivery: Option<&NotifyOutcome>,
    exit_code: u8,
) {
    println!(
        "Tidyard check{} — {}",
        if args.scheduled { " (scheduled)" } else { "" },
        if exit_code == 1 {
            "some things could not be done"
        } else if evaluation.alert {
            "your disk needs attention"
        } else if evaluation.disk_unknown {
            "no alert found, but free space could not be measured"
        } else {
            "all good"
        }
    );
    match &evaluation.disk {
        Some(disk) => println!(
            "  Free space: {} free of {} on {}",
            humanize(disk.available_bytes),
            humanize(disk.total_bytes),
            disk.path
        ),
        None => println!("  Free space: could not be measured, so no low-disk alert is claimed"),
    }
    println!(
        "  Could be cleaned: {} in total (estimate) · {} in {} Safe-to-clean file thing(s)",
        humanize(plan.totals.est_bytes),
        humanize(safe_filesystem_bytes),
        safe_filesystem_count
    );
    if check_first_items > 0 {
        println!("  {check_first_items} Check-first item(s) need you to decide one by one.");
    }
    if docker_actions > 0 || worktree_actions > 0 {
        println!(
            "  {docker_actions} Docker and {worktree_actions} extra-copy action(s) are \
             never cleaned automatically; they keep their own separate confirms."
        );
    }
    for reason in &evaluation.reasons {
        println!("  ALERT: {reason}");
    }
    if args.scheduled {
        if let Some((count, allocated)) = expired_purged {
            if count > 0 {
                println!(
                    "  Deleted for good: {count} expired cleaned item(s) · {} allocated",
                    humanize(allocated)
                );
            } else {
                println!("  No cleaned items had expired.");
            }
        }
        if let Some(reason) = purge_skipped {
            println!("  {reason}");
        }
        if let Some(error) = purge_error {
            println!("  Problem: {error}");
        }
        println!("  {auto_clean_reason}");
        if let Some(error) = auto_error {
            println!("  Problem: {error}");
        }
        if auto_summary.ran {
            println!(
                "  Automatic cleaning moved {} thing(s) ({}) to Cleaned items; \
                 {} skipped, {} failed. They can be put back for {} day(s) \
                 (`tidyard quarantine list`).",
                auto_summary.quarantined,
                humanize(auto_summary.allocated_bytes),
                auto_summary.skipped,
                auto_summary.failed,
                config.quarantine_retention_days
            );
        }
    }
    match notification {
        Some(note) => {
            println!("  Notification: {} — {}", note.title, note.body);
            println!("  {notify_reason}");
            if let Some(delivery) = delivery {
                println!(
                    "  Delivered: {} via {}{}",
                    if delivery.delivered { "yes" } else { "no" },
                    delivery.method,
                    delivery
                        .detail
                        .as_deref()
                        .map(|d| format!(" ({d})"))
                        .unwrap_or_default()
                );
            } else if notify_decision == "suppressed" {
                println!("  (Not sent this run.)");
            }
        }
        None => println!("  {notify_reason}"),
    }
    if !problems.is_empty() {
        println!("  Problems (this check did not do everything):");
        for problem in problems {
            println!("    - {problem}");
        }
    }
    for note in &report.notes {
        println!("  note: {note}");
    }
    let shown = plan.actions.iter().take(args.top).count();
    if shown > 0 {
        println!(
            "\n  Planned actions (showing {shown} of {}):",
            plan.actions.len()
        );
        for action in plan.actions.iter().take(args.top) {
            println!(
                "    {:>10} est.  {} — {}",
                humanize(action.est_bytes),
                plain_category_name(action.category),
                action.path_or_ref
            );
        }
    }
    println!(
        "\n  Exit code {exit_code}: {}",
        match exit_code {
            0 if evaluation.disk_unknown => {
                "no alert found, but free space could not be measured"
            }
            0 => "all good",
            2 => "alert (over a limit you set)",
            _ => "something could not be done — see above",
        }
    );
    if evaluation.alert && !auto_summary.ran {
        println!("  Review what can be cleaned: `tidyard clean` (dry-run) or open Tidyard.");
    }
}

fn absolutize(path: &std::path::Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    }
}

fn resolve_backend(flag: Option<&str>) -> Result<ScheduleBackend, ExitCode> {
    let os = OsKind::current();
    match (os, flag) {
        (OsKind::Linux, Some("cron")) => Ok(ScheduleBackend::LinuxCron),
        (OsKind::Linux, _) => Ok(ScheduleBackend::LinuxSystemd),
        (_, Some(backend)) => {
            eprintln!(
                "error: --backend {backend} only applies on Linux. On this system \
                 Tidyard uses {}.",
                ScheduleBackend::for_os(os).label()
            );
            Err(ExitCode::FAILURE)
        }
        (_, None) => Ok(ScheduleBackend::for_os(os)),
    }
}

/// M1 disclosure shown wherever the schedule is offered: a
/// scheduled check deletes expired cleaned items for good even
/// when automatic cleaning is off. Saying "only reports / never
/// cleans" without this would be false.
fn schedule_housekeeping_disclosure(config: &Config) -> String {
    format!(
        "Each scheduled check also deletes for good any cleaned items whose \
         put-back window has ended ({} days) — even when automatic cleaning \
         is off — unless cleaning is turned off entirely. Tidyard notifies \
         you when it deletes expired items. Automatic cleaning of new Safe \
         files is {}.",
        config.quarantine_retention_days,
        if config.auto_clean_enabled {
            "ON (Safe files only, into Cleaned items)"
        } else {
            "off"
        }
    )
}

fn run_schedule(action: ScheduleAction) -> ExitCode {
    let (config_file, backend_flag, json) = match &action {
        ScheduleAction::Install {
            config,
            backend,
            json,
            ..
        } => (config, backend, *json),
        ScheduleAction::Uninstall {
            config,
            backend,
            json,
            ..
        } => (config, backend, *json),
        ScheduleAction::Status {
            config,
            backend,
            json,
        } => (config, backend, *json),
    };
    let explicit_config = config_file.is_some();
    let (config, config_path) = match load_config(config_file.as_deref()) {
        Ok(pair) => pair,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    let backend = match resolve_backend(backend_flag.as_deref()) {
        Ok(backend) => backend,
        Err(code) => return code,
    };
    let Some(home) = home_dir() else {
        eprintln!("error: could not determine home directory (HOME/USERPROFILE unset)");
        return ExitCode::FAILURE;
    };
    let manager = ScheduleManager::new(home, Box::new(RealCommandRunner::default()));

    match action {
        ScheduleAction::Install {
            yes,
            cadence,
            weekday,
            time,
            exe,
            ..
        } => {
            let exe_path = match exe {
                Some(path) => absolutize(&path),
                None => match std::env::current_exe() {
                    Ok(path) => absolutize(&path),
                    Err(e) => {
                        eprintln!("error: could not find this program's path: {e}");
                        return ExitCode::FAILURE;
                    }
                },
            };
            // H2: never silently register a command that cannot
            // run. A missing/non-file exe warns in dry-run and is
            // refused with --yes.
            let mut warnings: Vec<String> = Vec::new();
            if !exe_path.is_file() {
                let warning = format!(
                    "the tidyard program does not exist (or is not a file) at {} — \
                     the scheduled check would fail every time it runs",
                    exe_path.display()
                );
                if yes {
                    if json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&serde_json::json!({
                                "schedule": {
                                    "dry_run": false,
                                    "error": warning,
                                },
                                "warnings": [warning],
                            }))
                            .unwrap_or_default()
                        );
                    } else {
                        eprintln!("error: refusing to register: {warning}.");
                        eprintln!(
                            "  Install Tidyard there first, or pass --exe <path> \
                             to the real program."
                        );
                    }
                    return ExitCode::FAILURE;
                }
                warnings.push(warning);
            }
            // H2: embed --config only when a config file actually
            // exists (explicit, or the default location). Embedding
            // a missing default path would make every scheduled
            // run fail to load config; omitting it means defaults
            // now and a config created later at the default
            // location is picked up.
            let embedded_config = if explicit_config || config_path.exists() {
                Some(absolutize(&config_path))
            } else {
                warnings.push(format!(
                    "no config file exists at the default location ({}), so the \
                     registration omits --config: the scheduled check uses \
                     built-in defaults, and a config file created there later \
                     will be picked up",
                    config_path.display()
                ));
                None
            };
            let cadence = cadence
                .as_deref()
                .and_then(ScheduleCadence::parse)
                .unwrap_or(config.scheduled_check_cadence);
            let weekday = match weekday.as_deref() {
                Some(text) => match parse_weekday(text) {
                    Some(day) => day,
                    None => {
                        eprintln!("error: --weekday {text:?} is not a weekday (monday..sunday)");
                        return ExitCode::FAILURE;
                    }
                },
                None => parse_weekday(&config.scheduled_check_weekday).unwrap_or(0),
            };
            let (hour, minute) = match time.as_deref() {
                Some(text) => match parse_time_of_day(text) {
                    Some(pair) => pair,
                    None => {
                        eprintln!("error: --time {text:?} is not a 24-hour HH:MM time");
                        return ExitCode::FAILURE;
                    }
                },
                None => parse_time_of_day(&config.scheduled_check_time).unwrap_or((9, 0)),
            };
            let spec = match ScheduleSpec::new(
                exe_path,
                embedded_config.clone(),
                cadence,
                weekday,
                hour,
                minute,
            ) {
                Ok(spec) => spec,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::FAILURE;
                }
            };
            let outcome = manager.install(&spec, backend, !yes);
            if yes {
                let audit_error = record_audit_rows(&[(
                    "schedule-install",
                    backend.label(),
                    if outcome.error.is_none() {
                        "ok"
                    } else {
                        "failed"
                    },
                    serde_json::json!({
                        "plain_reason": format!(
                            "{} ({}). {}",
                            spec.plain_summary(),
                            backend.label(),
                            schedule_housekeeping_disclosure(&config)
                        ),
                        "backend": backend.label(),
                        "cadence": cadence.label(),
                        "exe": spec.exe.display().to_string(),
                        "config": embedded_config
                            .as_ref()
                            .map(|path| path.display().to_string()),
                        "warnings": warnings,
                        "error": outcome.error,
                    }),
                )]);
                if let Some(error) = audit_error {
                    eprintln!("warning: {error}");
                }
            }
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "schedule": outcome,
                        "command": format!(
                            "{} {}",
                            spec.exe.display(),
                            spec.command_args().join(" ")
                        ),
                        "auto_clean_enabled": config.auto_clean_enabled,
                        "config_embedded": embedded_config
                            .as_ref()
                            .map(|path| path.display().to_string()),
                        "warnings": warnings,
                        "housekeeping_disclosure":
                            schedule_housekeeping_disclosure(&config),
                    }))
                    .unwrap_or_default()
                );
            } else if let Some(error) = &outcome.error {
                eprintln!("error: could not register the scheduled check: {error}");
                for warning in &warnings {
                    eprintln!("  warning: {warning}");
                }
                for step in &outcome.steps {
                    eprintln!("  done: {step}");
                }
            } else if outcome.dry_run {
                println!("Tidyard schedule install — DRY RUN, nothing was registered");
                println!("  {}", spec.plain_summary());
                println!(
                    "  It runs: {} {}",
                    spec.exe.display(),
                    spec.command_args().join(" ")
                );
                println!("  {}", schedule_housekeeping_disclosure(&config));
                for warning in &warnings {
                    println!("  Warning: {warning}.");
                }
                for step in &outcome.steps {
                    println!("\n  {step}");
                }
                println!(
                    "\n  To register it with {}, run the same command with --yes.",
                    backend.label()
                );
                println!("  Cadence flags are not saved; set scheduled_check_* in config to make them the default.");
            } else {
                println!("Scheduled check registered with {}.", backend.label());
                println!("  {}", spec.plain_summary());
                println!("  {}", schedule_housekeeping_disclosure(&config));
                for warning in &warnings {
                    println!("  Warning: {warning}.");
                }
                for step in &outcome.steps {
                    println!("  {step}");
                }
                println!("  Turn it off any time: `tidyard schedule uninstall --yes`");
            }
            if outcome.error.is_some() {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            }
        }
        ScheduleAction::Uninstall { yes, .. } => {
            let outcome = manager.uninstall(backend, !yes);
            if yes {
                let audit_error = record_audit_rows(&[(
                    "schedule-uninstall",
                    backend.label(),
                    if outcome.error.is_none() {
                        "ok"
                    } else {
                        "failed"
                    },
                    serde_json::json!({
                        "plain_reason": format!(
                            "Scheduled checks turned off ({}).",
                            backend.label()
                        ),
                        "backend": backend.label(),
                        "error": outcome.error,
                    }),
                )]);
                if let Some(error) = audit_error {
                    eprintln!("warning: {error}");
                }
            }
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({ "schedule": outcome }))
                        .unwrap_or_default()
                );
            } else if outcome.dry_run {
                println!("Tidyard schedule uninstall — DRY RUN, nothing was removed");
                for step in &outcome.steps {
                    println!("\n  {step}");
                }
                println!("\n  To remove it, run the same command with --yes.");
            } else if let Some(error) = &outcome.error {
                eprintln!("error: could not remove the scheduled check: {error}");
                for step in &outcome.steps {
                    eprintln!("  done: {step}");
                }
            } else {
                println!("Scheduled check removed from {}.", backend.label());
                for step in &outcome.steps {
                    println!("  {step}");
                }
            }
            if outcome.error.is_some() {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            }
        }
        ScheduleAction::Status { .. } => {
            let status = manager.status(backend);
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "schedule": status,
                        "configured_cadence": config.scheduled_check_cadence.label(),
                        "configured_weekday": config.scheduled_check_weekday,
                        "configured_time": config.scheduled_check_time,
                        "auto_clean_enabled": config.auto_clean_enabled,
                    }))
                    .unwrap_or_default()
                );
            } else {
                println!("{}", status.plain_summary);
                println!(
                    "  Configured cadence: {} {} {} · automatic cleaning {}",
                    config.scheduled_check_cadence.label(),
                    config.scheduled_check_weekday,
                    config.scheduled_check_time,
                    if config.auto_clean_enabled {
                        "ON"
                    } else {
                        "off"
                    }
                );
                for detail in &status.details {
                    if !detail.is_empty() {
                        println!("  {detail}");
                    }
                }
                if status.registered == Some(false) {
                    println!("  Turn it on: `tidyard schedule install` (dry-run first)");
                }
            }
            if status.registered.is_none() {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            }
        }
    }
}

// ------------------------------------------------- vhdx guided (Phase 8)

fn print_vhdx_report(report: &VhdxReport) {
    if report.files.is_empty() {
        println!("No Docker/Linux disk files (vhdx) found.");
    } else {
        println!(
            "Docker/Linux disk files: {} file(s), {} total.",
            report.files.len(),
            humanize(report.total_bytes)
        );
        for file in &report.files {
            println!("\n  {} — {}", file.label, humanize(file.size_bytes));
            println!("    {}", file.path);
            if let Some(found_via) = &file.found_via {
                println!(
                    "    (found through {found_via}; the path above is the \
                     real file a script would name)"
                );
            }
            println!("    {}", file.plain_explanation);
        }
    }
    println!("\nBefore compacting:");
    for check in &report.checks {
        let mark = match check.status.as_str() {
            "ok" => "ok  ",
            "blocker" => "STOP",
            _ => "note",
        };
        println!("  [{mark}] {}", check.plain);
    }
    println!("\nGuided steps:");
    for (i, step) in report.steps.iter().enumerate() {
        println!("  {}. {step}", i + 1);
    }
    for note in &report.notes {
        println!("\nnote: {note}");
    }
}

fn run_vhdx(roots: Vec<PathBuf>, json: bool, action: Option<VhdxAction>) -> ExitCode {
    match action {
        None => {
            let report = vhdx_report(&roots);
            if json {
                match serde_json::to_string_pretty(&report) {
                    Ok(text) => println!("{text}"),
                    Err(e) => {
                        eprintln!("error: could not serialize report: {e}");
                        return ExitCode::FAILURE;
                    }
                }
            } else {
                print_vhdx_report(&report);
            }
            ExitCode::SUCCESS
        }
        Some(VhdxAction::Compact {
            dry_run,
            yes,
            admin_understood,
            only,
            script_out,
            roots: compact_roots,
            config: config_file,
            json: compact_json,
        }) => {
            // Merge (never replace) top-level and compact-level
            // --root flags (review low): `tidyard vhdx --root A
            // compact --root B` looks in both.
            let mut roots = roots;
            for root in compact_roots {
                if !roots.contains(&root) {
                    roots.push(root);
                }
            }
            let json = json || compact_json;
            if dry_run && (yes || admin_understood) {
                eprintln!(
                    "error: --dry-run contradicts --yes/--admin-understood. \
                     Use --dry-run alone to see the exact steps, or both \
                     --yes and --admin-understood to prepare the script. \
                     Nothing was written."
                );
                return ExitCode::FAILURE;
            }
            if !yes && !admin_understood {
                // Default dry-run: exact steps + exact script,
                // writes nothing, runs nothing.
                let report = vhdx_report(&roots);
                match vhdx_compact_plan(&report, only.as_deref()) {
                    Ok(plan) => {
                        if json {
                            let value = serde_json::json!({
                                "dry_run": true,
                                "report": report,
                                "plan": plan,
                            });
                            println!(
                                "{}",
                                serde_json::to_string_pretty(&value).unwrap_or_default()
                            );
                        } else {
                            print_vhdx_report(&report);
                            println!(
                                "\nDry run — nothing was written or run. The exact \
                                 script Tidyard would prepare:\n"
                            );
                            println!("{}", plan.script);
                            println!(
                                "To prepare it: tidyard vhdx compact --yes \
                                 --admin-understood"
                            );
                        }
                        ExitCode::SUCCESS
                    }
                    Err(plain) => {
                        eprintln!("error: {plain}");
                        ExitCode::FAILURE
                    }
                }
            } else {
                let config = match load_config_or_report(config_file.as_ref()) {
                    Ok(config) => config,
                    Err(code) => return code,
                };
                let now_unix = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0);
                let opts = PrepareVhdxOptions {
                    roots,
                    only,
                    script_out,
                    yes,
                    admin_understood,
                    // CLI consent is given in this same invocation
                    // (no earlier shown set to pin); --only pins.
                    expected_files: None,
                    reclaim_allowed: config.reclaim_allowed(),
                    now_unix,
                    data_dir: None,
                    history_path: None,
                };
                match prepare_vhdx_script(&opts) {
                    Ok(prepared) => {
                        if json {
                            println!(
                                "{}",
                                serde_json::to_string_pretty(&prepared).unwrap_or_default()
                            );
                        } else {
                            println!("{}", prepared.plain_summary);
                            // Prepared files printed exactly (M3),
                            // with the script hash to verify (M5)
                            // and a single-quoted run command.
                            println!("\nThe script covers exactly:");
                            for file in &prepared.files {
                                println!(
                                    "  {} — {}\n    {}",
                                    file.label,
                                    humanize(file.size_bytes),
                                    file.path
                                );
                                if let Some(found_via) = &file.found_via {
                                    println!("    (found through {found_via})");
                                }
                            }
                            println!(
                                "\nScript SHA-256: {}\nCheck it before running \
                                 as administrator: Get-FileHash '{}'",
                                prepared.script_sha256,
                                prepared.script_path.replace('\'', "''")
                            );
                            println!("\nNext steps:");
                            for (i, step) in prepared.steps.iter().enumerate() {
                                println!("  {}. {step}", i + 1);
                            }
                            println!(
                                "\nRun it yourself from an administrator \
                                 PowerShell:\n  {}",
                                prepared.run_command
                            );
                        }
                        ExitCode::SUCCESS
                    }
                    Err(plain) => {
                        eprintln!("error: {plain}");
                        ExitCode::FAILURE
                    }
                }
            }
        }
    }
}

// ------------------------------------- update check + autostart (P9)

fn run_update_check(json: bool, api_url: Option<String>) -> ExitCode {
    let url = api_url.as_deref().unwrap_or(RELEASES_API_URL);
    let check = check_for_updates(&CurlTransport::default(), url, CURRENT_VERSION);
    if json {
        match serde_json::to_string_pretty(&check) {
            Ok(text) => println!("{text}"),
            Err(e) => {
                eprintln!("error: could not serialize result: {e}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        println!("{}", check.plain_summary);
    }
    if check.status == "check_failed" {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn run_autostart(action: AutostartAction) -> ExitCode {
    let home = match home_dir() {
        Some(home) => home,
        None => {
            eprintln!("error: could not determine home directory (HOME/USERPROFILE unset)");
            return ExitCode::FAILURE;
        }
    };
    let runner = RealCommandRunner::with_timeout(std::time::Duration::from_secs(15));
    match action {
        AutostartAction::Status { config, json } => {
            let config = match load_config_or_report(config.as_ref()) {
                Ok(config) => config,
                Err(code) => return code,
            };
            let status = autostart_status(OsKind::current(), &home, &runner);
            if json {
                let value = serde_json::json!({
                    "configured": config.start_at_login,
                    "registered": status.registered,
                    "registered_program": status.registered_program,
                    "plain_summary": status.plain_summary,
                    "details": status.details,
                });
                println!(
                    "{}",
                    serde_json::to_string_pretty(&value).unwrap_or_default()
                );
            } else {
                println!("{}", status.plain_summary);
                println!(
                    "Settings (start_at_login): {}",
                    if config.start_at_login { "on" } else { "off" }
                );
                if config.start_at_login && status.registered == Some(false) {
                    println!("They disagree: run `tidyard autostart on --yes` to register it.");
                }
                if !config.start_at_login && status.registered == Some(true) {
                    println!("They disagree: run `tidyard autostart off --yes` to remove it.");
                }
                for detail in &status.details {
                    println!("  {detail}");
                }
            }
            // Exit 0 when the OS answered, 1 when Tidyard could
            // not tell (same rule as `schedule status`).
            if status.registered.is_some() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        AutostartAction::On {
            yes,
            exe,
            config,
            json,
        } => run_autostart_change(true, yes, exe, config, json, &home, &runner),
        AutostartAction::Off { yes, config, json } => {
            run_autostart_change(false, yes, None, config, json, &home, &runner)
        }
    }
}

fn run_autostart_change(
    enabled: bool,
    yes: bool,
    exe: Option<PathBuf>,
    config_file: Option<PathBuf>,
    json: bool,
    home: &std::path::Path,
    runner: &RealCommandRunner,
) -> ExitCode {
    let exe = match exe {
        Some(exe) => exe,
        None => match std::env::current_exe() {
            Ok(exe) => {
                // The CLI binary alone does nothing at sign-in
                // (it needs a subcommand); the desktop app is
                // what should start. Use the sibling app binary
                // when it sits next to this one, else refuse
                // plainly instead of registering a no-op.
                if enabled {
                    let app_name = if cfg!(windows) {
                        "tidyard-app.exe"
                    } else {
                        "tidyard-app"
                    };
                    let sibling = exe.with_file_name(app_name);
                    if sibling.exists() {
                        sibling
                    } else {
                        eprintln!(
                            "error: could not find the Tidyard app program \
                             ({app_name}) next to {}. Start-at-sign-in opens \
                             the app window, so register that program: \
                             tidyard autostart on --yes --exe <path to {app_name}>",
                            exe.display()
                        );
                        return ExitCode::FAILURE;
                    }
                } else {
                    exe
                }
            }
            Err(e) => {
                eprintln!("error: could not find the Tidyard program path: {e}");
                return ExitCode::FAILURE;
            }
        },
    };
    let plan = match build_autostart_plan(enabled, OsKind::current(), home, &exe) {
        Ok(plan) => plan,
        Err(plain) => {
            eprintln!("error: {plain}");
            return ExitCode::FAILURE;
        }
    };
    if !yes {
        // Dry-run: exact steps, changes nothing.
        if json {
            let value = serde_json::json!({ "dry_run": true, "plan": plan });
            println!(
                "{}",
                serde_json::to_string_pretty(&value).unwrap_or_default()
            );
        } else {
            println!("Dry run — nothing was changed. Tidyard would:");
            for step in &plan.steps {
                println!("  - {}", step.description());
            }
            println!(
                "To apply it: tidyard autostart {} --yes",
                if enabled { "on" } else { "off" }
            );
        }
        return ExitCode::SUCCESS;
    }
    // Load config first: if it cannot be read or later written,
    // do not leave a registration config disagrees with.
    let (mut config, config_path) = match load_config(config_file.as_deref()) {
        Ok(pair) => pair,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    let outcome = apply_autostart_plan(&plan, runner);
    if let Some(error) = &outcome.error {
        if json {
            println!(
                "{}",
                serde_json::to_string_pretty(&outcome).unwrap_or_default()
            );
        } else {
            eprintln!("error: {} ({error})", outcome.plain_summary);
        }
        return ExitCode::FAILURE;
    }
    config.start_at_login = enabled;
    if let Err(e) = write_config(&config_path, &config) {
        eprintln!(
            "error: the start-at-sign-in registration was changed, but \
             Tidyard could not record it in {}: {e}. Set \
             start_at_login = {enabled} there so Settings agree.",
            config_path.display()
        );
        return ExitCode::FAILURE;
    }
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&outcome).unwrap_or_default()
        );
    } else {
        println!("{}", outcome.plain_summary);
        for step in &outcome.steps_done {
            println!("  - {step}");
        }
    }
    ExitCode::SUCCESS
}
