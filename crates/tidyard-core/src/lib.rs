//! Tidyard core engine.
//!
//! Phase 5 scope: a read-only, parallel directory scanner, Docker
//! read-only accounting (see `docker`), Git worktree safety
//! classification (see `git`), unified into one item model (see `item`)
//! with discovery of known locations and TOML config (see `discovery`,
//! `config`), accounting for
//! storage by category, with apparent vs. allocated bytes and hardlink dedup.
//! No deletion anywhere — classification (see `classifier`) and the dry-run
//! reclaim plan (see `plan`) are labels and documentation only; scan
//! snapshots persist to Tidyard's own SQLite history DB (see `history`)
//! for diffs/reports. Reclaim comes later
//! (see `docs/` and the MVP architecture document).
//!
//! Design notes:
//! - Walking uses the `ignore` crate's `WalkParallel` (the ripgrep engine):
//!   proven parallel traversal, symlink-safe by default, permissively
//!   licensed (Unlicense OR MIT). We disable its gitignore/hidden filtering —
//!   a storage scanner must see *everything*, including ignored build output.
//! - We descend into categorized directories (`node_modules`, `target`, …)
//!   because totals must be exact; categorization is a label derived from
//!   path components, not a pruning rule. Speed comes from parallelism and
//!   from keeping per-thread aggregates that merge once at the end.
//! - Allocated size on Unix is `blocks * 512` (`MetadataExt`), so sparse
//!   files report honestly. On Windows it is `GetCompressedFileSizeW`
//!   rounded to cluster size with file-id hardlink dedup (Phase 7 prep,
//!   cross-compiled only — runtime validation pending, see `winapi`).

// Test seams (injected clock/process snapshot, fault injection)
// must never ship in a release build (Phase 2 review P2-6).
#[cfg(all(feature = "test-seams", not(debug_assertions)))]
compile_error!("tidyard-core test-seams feature must not be enabled in release builds");

pub mod agent_activity;
pub mod autostart;
pub mod category;
pub mod classifier;
pub mod config;
pub mod discovery;
pub mod docker;
pub mod docker_reclaim;
pub mod doctor;
pub mod executor;
pub mod git;
pub mod history;
pub mod item;
pub mod plan;
pub mod process;
// Quarantine engine gating (round 2 M3): the engine is
// crate-private in production. External crates (CLI, app-api,
// Tauri shell) must go through the `Executor` wrapper —
// re-proof, approval, scope and the store lock — and cannot
// construct a `QuarantineEngine` to quarantine/purge/rebuild
// directly. Only this crate's own integration tests see it,
// via the `test-seams` feature (enabled solely by the
// dev-dependency; release builds refuse that feature above).
// The read-only/report types the executor wrapper returns stay
// public via the re-exports below.
#[cfg(feature = "test-seams")]
pub mod quarantine;
#[cfg(not(feature = "test-seams"))]
pub(crate) mod quarantine;
pub mod report;
pub mod scan;
pub mod scheduled;
pub mod tray;
pub mod update;
pub mod vhdx;
#[cfg(windows)]
pub mod winapi;
pub mod worktree_reclaim;

pub use agent_activity::{
    attach_agent_activity, collect_agent_activity, is_recent as is_recent_activity,
    matched_session_for, minutes_ago, probe_locked_file, AgentSessionActivity,
    RECENT_ACTIVITY_WINDOW_SECS,
};
pub use autostart::{
    apply_autostart_plan, autostart_status, build_autostart_plan, desktop_file_path,
    launch_agent_path, parse_reg_query, AutostartOutcome, AutostartPlan, AutostartStatus,
    AutostartStep, DESKTOP_FILE_NAME, LAUNCH_AGENT_LABEL, WINDOWS_RUN_VALUE,
};
pub use category::Category;
pub use classifier::{classify_items, ClassifyContext};
pub use config::{
    config_path, config_to_toml, home_dir, load_config, parse_config, parse_time_of_day,
    parse_weekday, write_config, CategoryToggles, Config, ConfigError, OsKind, ScheduleCadence,
    WEEKDAY_NAMES,
};
pub use discovery::{discover, known_locations, DiscoveryOptions, DiscoveryReport};
pub use docker::{docker_report, docker_report_at, DockerEndpoint, DockerError, DockerReport};
pub use docker_reclaim::{
    preview_docker_clean, DockerApproval, DockerCleanOutcome, DockerCleanReport, DockerCleanTotals,
    VHDX_CAVEAT,
};
pub use doctor::{doctor, CheckStatus, DoctorCheck, DoctorReport};
#[cfg(feature = "test-seams")]
pub use executor::preview_clean_with_options;
pub use executor::{
    auto_clean_candidate, check_first_offered, plain_category_name, preview_clean,
    preview_clean_approved, preview_clean_scoped, BatchApproval, CleanOutcome, CleanReport,
    CleanTotals, Executor, ExecutorError, ExecutorOptions, StoreLock,
};
pub use git::{
    owner_worktree_state, worktrees_report, GitError, OwnerWorktreeState, WorktreeInfo,
    WorktreesReport,
};
pub use history::{
    build_report, data_dir, diff_snapshots, group_totals, history_db_path, over_budget,
    plain_audit, AuditRow, GroupBy, GroupTotal, HistoryError, HistoryReport, HistoryStore,
    PlainAudit, QuarantineRow, ScanDiff, ScanMeta, ScanSnapshot, SnapshotTotals,
};
pub use item::{
    category_totals, items_from_docker, items_from_scan, items_from_worktrees, Evidence, Item,
    Verdict,
};
pub use plan::{build_plan, Plan, PlanAction};
pub use process::{apply_process_check, ProcessSnapshot};
// Public quarantine surface: only what the executor wrapper
// returns/accepts (list/restore/purge-expired reports, restore
// options, the error type, the default root). The engine,
// request/options constructors and fault/hook seams are
// test-seams only (round 2 M3, see module gating above).
pub use quarantine::{
    default_quarantine_root, CleanupReport, ItemFailure, ListOutcome, ManifestProblem, OnConflict,
    PurgeOutcome, PurgedItem, QuarantineError, QuarantinedItem, RestoreOptions, RestoredItem,
};
#[cfg(feature = "test-seams")]
pub use quarantine::{
    BatchOutcome, FaultPoint, HookPoint, PreMoveCheck, QuarantineEngine, QuarantineOptions,
    QuarantineRequest, RebuildReport,
};
pub use report::{CategoryTotal, DirTotal, FileTotal, ScanReport, Totals};
pub use scan::{scan, ScanError, ScanOptions};
pub use scheduled::{
    auto_clean_candidates, build_install_plan, build_notification, build_uninstall_plan,
    cron_block_line, cron_line, decide_auto_clean, disk_space, evaluate_budgets,
    launchd_plist_path, notification_command, parse_cron_block, parse_launchctl_active,
    parse_launchctl_status, parse_schtasks_active, parse_schtasks_status, remove_cron_block,
    systemd_unit_paths, upsert_cron_block, weekday_name, windows_system_program, AutoCleanDecision,
    AutoCleanSummary, BudgetEvaluation, CommandOutput, CommandRunner, DiskSpaceInfo, LogNotifier,
    Notification, Notifier, NotifyOutcome, OsNotifier, RealCommandRunner, ScheduleBackend,
    ScheduleManager, ScheduleOutcome, SchedulePlan, ScheduleSpec, ScheduleStatus, ScheduleStep,
    CRON_BEGIN, CRON_END, LAUNCHD_LABEL, SYSTEMD_UNIT, WINDOWS_TASK_NAME,
};
#[cfg(feature = "test-seams")]
pub use worktree_reclaim::preview_worktree_clean_with_options;
pub use worktree_reclaim::{
    preview_worktree_clean, WorktreeApproval, WorktreeCleanOutcome, WorktreeCleanReport,
    WorktreeCleanTotals, WORKTREE_CONSENT_NOTE,
};

/// Humanize a byte count (binary units, one decimal).
pub fn humanize(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

pub use tray::{
    build_tray_status, checked_ago, close_action, tray_menu_items, CloseAction, TrayFacts,
    TrayMenuItem, TrayStatus,
};
pub use update::{
    check_for_updates, compare_versions, curl_args, interpret_response, parse_version,
    split_curl_output, validate_api_url, CurlTransport, UpdateCheck, UpdateHttpResponse,
    UpdateTransport, Version, CURRENT_VERSION, RELEASES_API_URL, RELEASES_PAGE_URL,
};
pub use vhdx::{
    build_compact_script, classify_vhdx_processes, prepare_vhdx_script, ps_single_quote,
    select_vhdx_files, vhdx_compact_plan, vhdx_report, vhdx_report_with, PreflightCheck,
    PrepareVhdxOptions, PreparedVhdxScript, VhdxCompactPlan, VhdxFile, VhdxKind, VhdxProcessState,
    VhdxReport, LOW_FREE_SPACE_BYTES,
};

#[cfg(test)]
mod tests {
    use super::humanize;

    #[test]
    fn humanize_units() {
        assert_eq!(humanize(0), "0 B");
        assert_eq!(humanize(512), "512 B");
        assert_eq!(humanize(1024), "1.0 KiB");
        assert_eq!(humanize(1536), "1.5 KiB");
        assert_eq!(humanize(5 * 1024 * 1024 * 1024), "5.0 GiB");
    }
}
