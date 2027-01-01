//! Tidyard GUI command layer (Phase 6).
//!
//! The Tauri shell (`app/src-tauri`) exposes exactly the functions in this
//! crate as named IPC commands; the React frontend only displays what they
//! return. All scanning / classification / planning decisions stay in
//! `tidyard-core` — this crate is orchestration only, mirroring the CLI's
//! flow (`discover` → `build_plan` → record history) so GUI numbers are
//! identical to CLI numbers for the same yard.
//!
//! Why a separate crate: the Tauri shell cannot build without OS webview
//! libraries (WebKitGTK on Linux, WebView2 on Windows), which CI/VMs may
//! lack. Keeping the command layer here means it is unit-tested headlessly
//! in the workspace, and `app/src-tauri` stays a thin, excluded shell.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use tidyard_core::{
    apply_autostart_plan, autostart_status as core_autostart_status, build_autostart_plan,
    build_plan, build_report, build_tray_status, check_first_offered, config_path, discover,
    disk_space as core_disk_space, doctor, evaluate_budgets, history_db_path, home_dir,
    load_config, prepare_vhdx_script, vhdx_report, write_config, AutostartStatus, BudgetEvaluation,
    Config, CurlTransport, DiscoveryOptions, DiscoveryReport, DockerEndpoint, DoctorReport,
    GroupBy, HistoryReport, HistoryStore, OsKind, Plan, PrepareVhdxOptions, RealCommandRunner,
    ScanSnapshot, ScheduleBackend, ScheduleManager, ScheduleStatus, TrayFacts, UpdateTransport,
    CURRENT_VERSION, RELEASES_API_URL,
};
pub use tidyard_core::{PreparedVhdxScript, TrayStatus, UpdateCheck, VhdxReport};

mod cleanup;
pub use cleanup::{
    delete_cleaned_item_now, execute_cleanup, get_audit_history, list_cleaned_items,
    restore_cleaned_item, AuditHistoryEntry, AuditHistoryResponse, CleanedItemsResponse,
    CleanupRequest, CleanupResponse, CleanupSummary, DeleteNowResponse, NotCleaned,
    RestoreResponse,
};

/// Injectable environment so tests never touch the real home/config/DB.
#[derive(Debug, Clone)]
pub struct AppContext {
    pub home: PathBuf,
    pub os: OsKind,
    /// `None` = default OS config location.
    pub config_path: Option<PathBuf>,
    /// `None` = default history DB location.
    pub history_path: Option<PathBuf>,
    /// `None` = resolve Docker endpoint from the environment
    /// (`DOCKER_HOST` / platform default) when a Docker group is
    /// actually ticked. Tests inject an unreachable endpoint.
    pub docker_endpoint: Option<DockerEndpoint>,
    /// Explicit vhdx search roots (Phase 8); empty = the known
    /// Windows locations. Tests inject a fixture root.
    pub vhdx_roots: Vec<PathBuf>,
    /// Update-check API URL override (Phase 9); `None` = the
    /// GitHub Releases endpoint. Tests inject a loopback URL.
    pub update_api_url: Option<String>,
    /// Program registered for start-at-sign-in (Phase 9); `None`
    /// = the running executable. Tests inject a fixture path.
    pub autostart_exe: Option<PathBuf>,
    /// Scheduled-check status override for tray composition
    /// (Phase 9); `None` = ask the OS scheduler. Tests inject a
    /// canned status so they never run scheduler commands.
    pub schedule_status_override: Option<ScheduleStatus>,
}

impl AppContext {
    pub fn from_env() -> Result<AppContext, String> {
        let home = home_dir().ok_or_else(|| {
            "could not determine home directory (HOME/USERPROFILE unset)".to_string()
        })?;
        Ok(AppContext {
            home,
            os: OsKind::current(),
            config_path: None,
            history_path: None,
            docker_endpoint: None,
            vhdx_roots: Vec::new(),
            update_api_url: None,
            autostart_exe: None,
            schedule_status_override: None,
        })
    }

    pub(crate) fn load_config(&self) -> Result<(Config, PathBuf), String> {
        load_config(self.config_path.as_deref()).map_err(|e| e.to_string())
    }

    pub(crate) fn open_history(&self) -> Result<HistoryStore, String> {
        let path = match &self.history_path {
            Some(p) => p.clone(),
            None => history_db_path().map_err(|e| e.to_string())?,
        };
        HistoryStore::open(&path).map_err(|e| e.to_string())
    }
}

pub(crate) fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

// ------------------------------------------------------------------ DTOs

#[derive(Debug, Clone, Deserialize)]
pub struct ScanRequest {
    #[serde(default = "yes")]
    pub include_docker: bool,
    #[serde(default = "yes")]
    pub record_history: bool,
}

fn yes() -> bool {
    true
}

impl Default for ScanRequest {
    fn default() -> Self {
        ScanRequest {
            include_docker: true,
            record_history: true,
        }
    }
}

/// Free/total space of the filesystem holding a path (dashboard header).
#[derive(Debug, Clone, Serialize)]
pub struct DiskSpace {
    pub path: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub available_bytes: u64,
}

/// Everything the GUI needs after one scan: items + plan + growth.
#[derive(Debug, Clone, Serialize)]
pub struct ScanResponse {
    pub discovery: DiscoveryReport,
    pub plan: Plan,
    pub disk: Option<DiskSpace>,
    /// History report after recording (diff vs previous scan), when the
    /// history DB could be opened. `None` + warning explains itself.
    pub report: Option<HistoryReport>,
    pub history_warning: Option<String>,
    pub budget_bytes: Option<u64>,
    pub over_budget: bool,
    /// Phase 6 budget evaluation (reclaimable threshold + free-space
    /// floor), decided by core; the frontend only renders it.
    pub budget: BudgetEvaluation,
    /// Phase 5 review-screen facts, decided by core/config — the
    /// frontend renders tickability from this, never re-decides it.
    pub cleanup: CleanupInfo,
}

/// Cleanup facts for the review screen (Phase 5).
#[derive(Debug, Clone, Serialize)]
pub struct CleanupInfo {
    /// Put-back window in days for newly cleaned filesystem items.
    pub retention_days: u64,
    /// Kill switch state (config + env): false = cleaning refused.
    pub reclaim_enabled: bool,
    /// D5 flag: Check-first filesystem items may be ticked
    /// individually (never pre-ticked) when true.
    pub allow_check_first_quarantine: bool,
    /// Item ids core offers as individually tickable Check-first
    /// (`check_first_offered`); empty when D5 is off. Docker and
    /// worktree Check-first items are never in this list.
    pub check_first_offered_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ConfigResponse {
    pub config: Config,
    pub path: String,
    pub exists: bool,
    /// Plain warning when the save succeeded but a side effect
    /// did not (Phase 9: start-at-sign-in registration). `None`
    /// is the normal case.
    pub warning: Option<String>,
}

// -------------------------------------------------------------- commands

/// Run discovery + classification (inside `discover`) + dry-run plan,
/// record history like the CLI does, and return the lot.
///
/// `progress` receives stage names ("loading-config", "discovering",
/// "planning", "recording-history", "done") for UI events. `cancelled`
/// is honoured between stages; a scan already walking the filesystem
/// cannot be interrupted mid-walk in v0.1, so cancelling then discards
/// the result instead of returning partial numbers.
pub fn run_scan(
    ctx: &AppContext,
    request: &ScanRequest,
    progress: &dyn Fn(&str),
    cancelled: &AtomicBool,
) -> Result<ScanResponse, String> {
    let check_cancel = |stage: &str| -> Result<(), String> {
        if cancelled.load(Ordering::Relaxed) {
            Err(format!("scan cancelled during {stage}"))
        } else {
            Ok(())
        }
    };

    progress("loading-config");
    let (config, _path) = ctx.load_config()?;
    let history_enabled = config.history_enabled;
    let retention = config.history_retention;
    let budget = config.reclaimable_budget_bytes;
    let disk_root = config
        .roots
        .first()
        .cloned()
        .unwrap_or_else(|| ctx.home.clone());
    let cleanup_config = config.clone();

    check_cancel("loading-config")?;
    progress("discovering");
    let started = now_unix();
    let discovery = discover(&DiscoveryOptions {
        home: ctx.home.clone(),
        os: ctx.os,
        config,
        include_docker: request.include_docker,
        docker_top_n: 50,
        process_snapshot: None,
    });

    check_cancel("discovering")?;
    progress("planning");
    let plan = build_plan(&discovery.items, now_unix());

    check_cancel("planning")?;
    progress("recording-history");
    let mut history_warning = None;
    let mut report = None;
    match ctx.open_history() {
        Ok(mut store) => {
            if request.record_history && history_enabled {
                let snapshot = ScanSnapshot::new(
                    discovery.roots_scanned.clone(),
                    discovery.items.clone(),
                    started,
                    now_unix(),
                );
                if let Err(e) = store.record_scan_retaining(&snapshot, Some(&plan), retention) {
                    history_warning = Some(format!("history not recorded: {e}"));
                }
            }
            match build_report(&store, GroupBy::Category, budget) {
                Ok(r) => report = Some(r),
                Err(e) => {
                    history_warning = Some(format!("history report unavailable: {e}"));
                }
            }
        }
        Err(e) => {
            history_warning = Some(format!("history unavailable: {e}"));
        }
    }

    let cleanup = CleanupInfo {
        retention_days: cleanup_config.quarantine_retention_days,
        reclaim_enabled: cleanup_config.reclaim_allowed(),
        allow_check_first_quarantine: cleanup_config.allow_check_first_quarantine,
        check_first_offered_ids: discovery
            .items
            .iter()
            .filter(|item| check_first_offered(item, &cleanup_config))
            .map(|item| item.id.clone())
            .collect(),
    };
    let disk = disk_space(&disk_root);
    let budget_evaluation = evaluate_budgets(
        &cleanup_config,
        plan.totals.est_bytes,
        core_disk_space(&disk_root),
    );
    progress("done");
    Ok(ScanResponse {
        over_budget: tidyard_core::over_budget(plan.totals.est_bytes, budget),
        budget: budget_evaluation,
        cleanup,
        discovery,
        plan,
        disk,
        report,
        history_warning,
        budget_bytes: budget,
    })
}

/// Latest history report grouped by category|project|agent.
pub fn get_report(ctx: &AppContext, group_by: &str) -> Result<HistoryReport, String> {
    let (config, _path) = ctx.load_config()?;
    let store = ctx.open_history()?;
    let by = GroupBy::parse(group_by)
        .ok_or_else(|| format!("unknown group_by {group_by:?} (category|project|agent)"))?;
    build_report(&store, by, config.reclaimable_budget_bytes).map_err(|e| e.to_string())
}

pub fn get_config(ctx: &AppContext) -> Result<ConfigResponse, String> {
    // GUI first run: a missing config file means defaults (Settings shows
    // them; saving creates the file). Unlike the CLI's explicit --config,
    // absence here is not an error.
    match load_config(ctx.config_path.as_deref()) {
        Ok((config, path)) => Ok(ConfigResponse {
            exists: path.exists(),
            path: path.display().to_string(),
            config,
            warning: None,
        }),
        Err(tidyard_core::ConfigError::NotFound(path)) => Ok(ConfigResponse {
            exists: false,
            path: path.display().to_string(),
            config: Config::default(),
            warning: None,
        }),
        Err(e) => Err(e.to_string()),
    }
}

/// Validate then atomically write the config TOML (core
/// `write_config`). Invalid values are rejected before any write.
///
/// Phase 9: the autostart registration is applied to match
/// `start_at_login` whenever it does not already — the toggle
/// changed, a previous apply failed (so config and registration
/// disagree and this save is the retry the warning promised), the
/// registration points at a different program, or its state
/// could not be told. The config is written first (it is the
/// recorded intent); a registration failure comes back as
/// `warning`, plainly, with the CLI remedy — never silently,
/// and the save itself is not rolled back.
pub fn save_config(ctx: &AppContext, config: &Config) -> Result<ConfigResponse, String> {
    let path = match &ctx.config_path {
        Some(p) => p.clone(),
        None => config_path().map_err(|e| e.to_string())?,
    };
    let previous_start_at_login = match load_config(Some(&path)) {
        Ok((previous, _)) => previous.start_at_login,
        Err(tidyard_core::ConfigError::NotFound(_)) => false,
        Err(e) => return Err(e.to_string()),
    };
    let validated = write_config(&path, config).map_err(|e| e.to_string())?;
    let mut warning = None;
    if validated.start_at_login != previous_start_at_login
        || autostart_mismatch(ctx, validated.start_at_login)
    {
        if let Err(e) = apply_start_at_login(ctx, validated.start_at_login) {
            warning = Some(format!(
                "Settings were saved, but Tidyard could not {} start-at-sign-in: {e}. \
                 You can retry here, or run `tidyard autostart {} --yes`.",
                if validated.start_at_login {
                    "turn on"
                } else {
                    "turn off"
                },
                if validated.start_at_login {
                    "on"
                } else {
                    "off"
                },
            ));
        }
    }
    Ok(ConfigResponse {
        exists: true,
        path: path.display().to_string(),
        config: validated,
        warning,
    })
}

/// Register/unregister start-at-sign-in for the running app
/// executable (or the injected fixture path in tests).
fn apply_start_at_login(ctx: &AppContext, enabled: bool) -> Result<(), String> {
    let exe = autostart_exe(ctx)?;
    let plan = build_autostart_plan(enabled, ctx.os, &ctx.home, &exe)?;
    let runner = RealCommandRunner::with_timeout(std::time::Duration::from_secs(15));
    let outcome = apply_autostart_plan(&plan, &runner);
    match outcome.error {
        None => Ok(()),
        Some(e) => Err(e),
    }
}

/// Does the actual registration disagree with `configured`?
/// Unknown counts as disagreement (applying is idempotent and
/// either fixes it or surfaces the real error as the warning);
/// a registration for a different program path counts too.
fn autostart_mismatch(ctx: &AppContext, configured: bool) -> bool {
    let runner = RealCommandRunner::with_timeout(std::time::Duration::from_secs(15));
    let status = core_autostart_status(ctx.os, &ctx.home, &runner);
    if status.registered != Some(configured) {
        return true;
    }
    if configured {
        if let (Some(registered), Some(expected)) =
            (&status.registered_program, autostart_exe(ctx).ok())
        {
            return registered != &expected.display().to_string();
        }
    }
    false
}

fn autostart_exe(ctx: &AppContext) -> Result<PathBuf, String> {
    match &ctx.autostart_exe {
        Some(exe) => Ok(exe.clone()),
        None => std::env::current_exe()
            .map_err(|e| format!("could not find the Tidyard program path: {e}")),
    }
}

/// What is actually registered for start-at-sign-in, plus what
/// config says — Settings shows both so a mismatch is visible.
#[derive(Debug, Clone, Serialize)]
pub struct AutostartInfo {
    pub configured: bool,
    pub status: AutostartStatus,
    pub plain_summary: String,
}

pub fn get_autostart_info(ctx: &AppContext) -> Result<AutostartInfo, String> {
    let (config, _path) = ctx.load_config()?;
    let runner = RealCommandRunner::with_timeout(std::time::Duration::from_secs(15));
    let status = core_autostart_status(ctx.os, &ctx.home, &runner);
    let plain_summary = match (config.start_at_login, status.registered) {
        (true, Some(true)) => status.plain_summary.clone(),
        (false, Some(false)) => status.plain_summary.clone(),
        (true, Some(false)) => "Settings say Tidyard should start when you sign in, but it is \
             not registered. Save settings again, or run \
             `tidyard autostart on --yes`."
            .to_string(),
        (false, Some(true)) => "Tidyard is registered to start when you sign in, but Settings \
             say it should not. Save settings again, or run \
             `tidyard autostart off --yes`."
            .to_string(),
        (_, None) => status.plain_summary.clone(),
    };
    Ok(AutostartInfo {
        configured: config.start_at_login,
        status,
        plain_summary,
    })
}

pub fn run_doctor(ctx: &AppContext) -> DoctorReport {
    doctor(ctx.config_path.as_deref())
}

// ------------------------------------------- vhdx guided compaction (P8)

/// Read-only Docker/Linux disk-file report for the Settings card.
/// Tidyard never compacts these files and never elevates.
pub fn get_vhdx_report(ctx: &AppContext) -> VhdxReport {
    vhdx_report(&ctx.vhdx_roots)
}

/// Prepare the compaction script file. The button click is the
/// `--yes`; `admin_understood` is the explicit tick;
/// `expected_files` is the exact set the card showed when the
/// user ticked. Core refuses (audit-logged) unless both
/// confirmations are present, the kill switch is off, and the
/// detected set still matches `expected_files` exactly (review
/// M3). The script is written, never run.
pub fn prepare_vhdx_compact(
    ctx: &AppContext,
    admin_understood: bool,
    expected_files: Vec<String>,
) -> Result<PreparedVhdxScript, String> {
    let (config, _path) = ctx.load_config()?;
    let data_dir = ctx
        .history_path
        .as_ref()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()));
    prepare_vhdx_script(&PrepareVhdxOptions {
        roots: ctx.vhdx_roots.clone(),
        only: None,
        script_out: None,
        yes: true,
        admin_understood,
        expected_files: Some(expected_files),
        reclaim_allowed: config.reclaim_allowed(),
        now_unix: now_unix(),
        data_dir,
        history_path: ctx.history_path.clone(),
    })
}

// ------------------------------------- tray + update check (Phase 9)

/// Tray status from the last recorded check (Phase 9, D8).
///
/// Strictly read-only and never a scan: latest history scan (the
/// DB is not created if none exists yet), current free space, the
/// cleaned-items count mirrored in the history DB, and the
/// scheduled-check registration. It does not open the executor —
/// no store lock, no startup recovery — so refreshing the tray
/// can never disturb a clean in progress.
pub fn get_tray_status(ctx: &AppContext) -> TrayStatus {
    let config = ctx.load_config().map(|(c, _)| c).unwrap_or_default();
    let disk_root = config
        .roots
        .first()
        .cloned()
        .unwrap_or_else(|| ctx.home.clone());
    let mut facts = TrayFacts {
        free_bytes: core_disk_space(&disk_root).map(|d| d.available_bytes),
        cadence: config.scheduled_check_cadence,
        weekday: config.scheduled_check_weekday.clone(),
        time: config.scheduled_check_time.clone(),
        now_unix: now_unix(),
        ..TrayFacts::default()
    };
    let history_path = match &ctx.history_path {
        Some(p) => Some(p.clone()),
        None => history_db_path().ok(),
    };
    if let Some(path) = history_path.filter(|p| p.exists()) {
        // Strictly read-only SQLite open: no creation, no WAL
        // switch, no migration — refreshing the tray writes
        // nothing. Metadata only; items are not loaded.
        if let Ok(store) = HistoryStore::open_read_only(&path) {
            if let Ok(latest) = store.list_scans(1) {
                if let Some(latest) = latest.into_iter().next() {
                    facts.last_check_finished_unix = Some(latest.finished_at_unix);
                    facts.last_reclaimable_bytes = Some(latest.totals.reclaimable_bytes);
                }
            }
            if let Ok(count) = store.count_active_quarantine_rows() {
                facts.cleaned_items = Some(count);
            }
        }
    }
    facts.schedule = Some(match &ctx.schedule_status_override {
        Some(status) => status.clone(),
        None => {
            let manager = ScheduleManager::new(
                ctx.home.clone(),
                Box::new(RealCommandRunner::with_timeout(
                    std::time::Duration::from_secs(10),
                )),
            );
            let primary = manager.status(ScheduleBackend::for_os(ctx.os));
            // Linux has two backends; unless the systemd timer is
            // registered *and active*, the user may be running
            // the check from cron instead — an active cron wins
            // over an inactive/unknown systemd timer.
            if ctx.os == OsKind::Linux
                && !(primary.registered == Some(true) && primary.active == Some(true))
            {
                let cron = manager.status(ScheduleBackend::LinuxCron);
                if cron.registered == Some(true) && cron.active == Some(true) {
                    cron
                } else {
                    primary
                }
            } else {
                primary
            }
        }
    });
    build_tray_status(&facts)
}

/// One explicit update check (Phase 9, D8): asks GitHub Releases
/// for the latest published version and answers plainly. Called
/// only from the Settings button — never at startup, never on a
/// timer. Nothing is downloaded or installed.
pub fn check_for_updates(ctx: &AppContext) -> UpdateCheck {
    check_for_updates_with(ctx, &CurlTransport::default())
}

pub(crate) fn check_for_updates_with(
    ctx: &AppContext,
    transport: &dyn UpdateTransport,
) -> UpdateCheck {
    let url = ctx.update_api_url.as_deref().unwrap_or(RELEASES_API_URL);
    tidyard_core::check_for_updates(transport, url, CURRENT_VERSION)
}

// ------------------------------------------------------------ disk space

/// Free/total bytes for the filesystem containing `path`
/// (core `disk_space`: statvfs on Unix, GetDiskFreeSpaceExW on
/// Windows; `None` = unknown, dashboard hides the header).
pub fn disk_space(path: &Path) -> Option<DiskSpace> {
    core_disk_space(path).map(|disk| DiskSpace {
        path: disk.path,
        total_bytes: disk.total_bytes,
        free_bytes: disk.free_bytes,
        available_bytes: disk.available_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_ctx(home: &Path) -> AppContext {
        AppContext {
            home: home.to_path_buf(),
            os: OsKind::Linux,
            config_path: Some(home.join("config.toml")),
            history_path: Some(home.join("history.db")),
            docker_endpoint: None,
            vhdx_roots: Vec::new(),
            update_api_url: None,
            autostart_exe: Some(PathBuf::from("/opt/tidyard/tidyard-app")),
            schedule_status_override: Some(ScheduleStatus {
                backend: ScheduleBackend::LinuxSystemd,
                registered: Some(false),
                active: Some(false),
                plain_summary: String::new(),
                details: Vec::new(),
            }),
        }
    }

    #[test]
    fn disk_space_for_tempdir_is_sane() {
        let dir = tempfile::tempdir().unwrap();
        if let Some(disk) = disk_space(dir.path()) {
            assert!(disk.total_bytes > 0);
            assert!(disk.available_bytes <= disk.total_bytes);
            assert!(disk.free_bytes <= disk.total_bytes);
        }
    }

    #[test]
    fn vhdx_prepare_needs_the_admin_tick_and_only_writes_a_script() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("config.toml"), "").unwrap();
        let root = home.path().join("docker-data");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("docker_data.vhdx"), vec![b'x'; 2_000]).unwrap();
        let mut ctx = test_ctx(home.path());
        ctx.vhdx_roots = vec![root];
        let report = get_vhdx_report(&ctx);
        assert_eq!(report.files.len(), 1);
        let expected: Vec<String> = report.files.iter().map(|f| f.path.clone()).collect();
        // No tick: refused, nothing written.
        let err = prepare_vhdx_compact(&ctx, false, expected.clone()).unwrap_err();
        assert!(err.contains("both confirmations"), "{err}");
        // Set changed since the tick: refused, nothing written.
        let err =
            prepare_vhdx_compact(&ctx, true, vec!["/elsewhere/other.vhdx".into()]).unwrap_err();
        assert!(err.contains("changed since you checked"), "{err}");
        // Tick for the shown set: script written beside the
        // history DB (UTF-8 BOM first), never run, hash present.
        let prepared = prepare_vhdx_compact(&ctx, true, expected).unwrap();
        let bytes = std::fs::read(&prepared.script_path).unwrap();
        assert_eq!(&bytes[..3], b"\xef\xbb\xbf");
        let script = String::from_utf8(bytes).unwrap();
        assert!(script.contains("Optimize-VHD"));
        assert!(prepared.plain_summary.contains("did not run it"));
        assert_eq!(prepared.script_sha256.len(), 64);
        assert!(
            prepared.run_command.contains("-File '"),
            "{}",
            prepared.run_command
        );
    }

    #[test]
    fn cancelled_scan_errors_before_discovery() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("config.toml"), "").unwrap();
        let ctx = test_ctx(home.path());
        let cancelled = AtomicBool::new(true);
        let err = run_scan(&ctx, &ScanRequest::default(), &|_| {}, &cancelled).unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
    }

    #[test]
    fn tray_status_reads_last_check_without_creating_history() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("config.toml"), "").unwrap();
        let ctx = test_ctx(home.path());
        // No history yet: honest "not checked", and reading tray
        // status must not create the DB.
        let status = get_tray_status(&ctx);
        assert!(status.summary_line.starts_with("Not checked yet"));
        assert_eq!(status.schedule_line, "Scheduled check: off");
        assert_eq!(status.cleaned_items, None);
        assert!(
            !home.path().join("history.db").exists(),
            "tray status created the history DB"
        );
        // Record a scan; tray now summarises it.
        let mut store = HistoryStore::open(&home.path().join("history.db")).unwrap();
        let snapshot = ScanSnapshot::new(Vec::new(), Vec::new(), 1_000, 2_000);
        store.record_scan_retaining(&snapshot, None, 100).unwrap();
        drop(store);
        let status = get_tray_status(&ctx);
        assert!(
            status.summary_line.contains("nothing safe to clean"),
            "{}",
            status.summary_line
        );
        assert_eq!(status.cleaned_items, Some(0));
        assert_eq!(status.last_check_finished_unix, Some(2_000));
        // Read-only really means read-only: no WAL sidecars, and
        // an empty (unmigrated) DB file is left byte-for-byte
        // alone instead of being migrated by a tray refresh.
        assert!(!home.path().join("history.db-wal").exists());
        assert!(!home.path().join("history.db-shm").exists());
        let empty = tempfile::tempdir().unwrap();
        std::fs::write(empty.path().join("config.toml"), "").unwrap();
        std::fs::write(empty.path().join("history.db"), b"").unwrap();
        let status = get_tray_status(&test_ctx(empty.path()));
        assert!(status.summary_line.starts_with("Not checked yet"));
        assert_eq!(status.cleaned_items, None);
        assert_eq!(
            std::fs::metadata(empty.path().join("history.db"))
                .unwrap()
                .len(),
            0,
            "tray refresh migrated/created the history DB"
        );
    }

    struct FakeTransport(tidyard_core::UpdateHttpResponse);
    impl UpdateTransport for FakeTransport {
        fn get(&self, _url: &str) -> Result<tidyard_core::UpdateHttpResponse, String> {
            Ok(self.0.clone())
        }
    }

    #[test]
    fn update_check_answers_plainly() {
        let home = tempfile::tempdir().unwrap();
        let ctx = test_ctx(home.path());
        let transport = FakeTransport(tidyard_core::UpdateHttpResponse {
            status: 404,
            body: "{}".to_string(),
        });
        let check = check_for_updates_with(&ctx, &transport);
        assert_eq!(check.status, "no_releases");
        assert_eq!(check.current_version, CURRENT_VERSION);
    }

    #[test]
    fn save_config_applies_start_at_login_change() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("config.toml"), "").unwrap();
        let ctx = test_ctx(home.path());
        let desktop = home.path().join(".config/autostart/tidyard.desktop");
        assert!(!desktop.exists());
        // Unchanged toggle: no registration written.
        let saved = save_config(&ctx, &Config::default()).unwrap();
        assert!(saved.warning.is_none());
        assert!(!desktop.exists());
        // Turn on: registered, config records it, info agrees.
        let config = Config {
            start_at_login: true,
            ..Config::default()
        };
        let saved = save_config(&ctx, &config).unwrap();
        assert!(saved.warning.is_none(), "{:?}", saved.warning);
        assert!(desktop.exists());
        let info = get_autostart_info(&ctx).unwrap();
        assert!(info.configured);
        assert_eq!(info.status.registered, Some(true));
        // Registration deleted behind Tidyard's back: saving the
        // same settings again is the retry and re-registers.
        std::fs::remove_file(&desktop).unwrap();
        let saved = save_config(&ctx, &config).unwrap();
        assert!(saved.warning.is_none(), "{:?}", saved.warning);
        assert!(desktop.exists(), "mismatch retry did not re-register");
        // Registration pointing at another program: same retry
        // rewrites it to this app.
        let contents = std::fs::read_to_string(&desktop).unwrap();
        std::fs::write(
            &desktop,
            contents.replace("/opt/tidyard/tidyard-app", "/opt/old/tidyard-app"),
        )
        .unwrap();
        let saved = save_config(&ctx, &config).unwrap();
        assert!(saved.warning.is_none(), "{:?}", saved.warning);
        assert!(
            std::fs::read_to_string(&desktop)
                .unwrap()
                .contains("/opt/tidyard/tidyard-app"),
            "stale program path not corrected on retry"
        );
        // Turn off: registration removed.
        let saved = save_config(&ctx, &Config::default()).unwrap();
        assert!(saved.warning.is_none());
        assert!(!desktop.exists());
        let info = get_autostart_info(&ctx).unwrap();
        assert_eq!(info.status.registered, Some(false));
        // Registered behind Tidyard's back while config says off:
        // saving (unchanged) removes it to match.
        std::fs::write(
            &desktop,
            "[Desktop Entry]\nExec=\"/opt/tidyard/tidyard-app\"\n",
        )
        .unwrap();
        let saved = save_config(&ctx, &Config::default()).unwrap();
        assert!(saved.warning.is_none(), "{:?}", saved.warning);
        assert!(!desktop.exists(), "mismatch retry did not unregister");
    }

    #[test]
    fn save_config_retry_after_failed_apply() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("config.toml"), "").unwrap();
        let ctx = test_ctx(home.path());
        // Block registration: the autostart directory path is a
        // regular file, so the apply fails but the save stands.
        let autostart_dir = home.path().join(".config/autostart");
        std::fs::create_dir_all(autostart_dir.parent().unwrap()).unwrap();
        std::fs::write(&autostart_dir, "not a directory").unwrap();
        let config = Config {
            start_at_login: true,
            ..Config::default()
        };
        let saved = save_config(&ctx, &config).unwrap();
        assert!(saved.warning.is_some(), "failed apply must warn");
        assert!(saved.config.start_at_login, "save is not rolled back");
        // Unblock and save the identical settings: the retry the
        // warning promised ("You can retry here") now applies.
        std::fs::remove_file(&autostart_dir).unwrap();
        let saved = save_config(&ctx, &config).unwrap();
        assert!(saved.warning.is_none(), "{:?}", saved.warning);
        assert!(autostart_dir.join("tidyard.desktop").exists());
    }
}
