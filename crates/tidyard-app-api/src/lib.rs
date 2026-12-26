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
    build_plan, build_report, config_path, config_to_toml, discover, doctor, history_db_path,
    home_dir, load_config, parse_config, Config, DiscoveryOptions, DiscoveryReport, DoctorReport,
    GroupBy, HistoryReport, HistoryStore, OsKind, Plan, ScanSnapshot,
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
        })
    }

    fn load_config(&self) -> Result<(Config, PathBuf), String> {
        load_config(self.config_path.as_deref()).map_err(|e| e.to_string())
    }

    fn open_history(&self) -> Result<HistoryStore, String> {
        let path = match &self.history_path {
            Some(p) => p.clone(),
            None => history_db_path().map_err(|e| e.to_string())?,
        };
        HistoryStore::open(&path).map_err(|e| e.to_string())
    }
}

fn now_unix() -> i64 {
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
}

#[derive(Debug, Clone, Serialize)]
pub struct ConfigResponse {
    pub config: Config,
    pub path: String,
    pub exists: bool,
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

    check_cancel("loading-config")?;
    progress("discovering");
    let started = now_unix();
    let discovery = discover(&DiscoveryOptions {
        home: ctx.home.clone(),
        os: ctx.os,
        config,
        include_docker: request.include_docker,
        docker_top_n: 50,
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

    progress("done");
    Ok(ScanResponse {
        over_budget: tidyard_core::over_budget(plan.totals.est_bytes, budget),
        discovery,
        plan,
        disk: disk_space(&disk_root),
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
        }),
        Err(tidyard_core::ConfigError::NotFound(path)) => Ok(ConfigResponse {
            exists: false,
            path: path.display().to_string(),
            config: Config::default(),
        }),
        Err(e) => Err(e.to_string()),
    }
}

/// Validate then atomically write the config TOML (tmp file + rename in
/// the same directory). Invalid values are rejected before any write.
pub fn save_config(ctx: &AppContext, config: &Config) -> Result<ConfigResponse, String> {
    let path = match &ctx.config_path {
        Some(p) => p.clone(),
        None => config_path().map_err(|e| e.to_string())?,
    };
    let text = config_to_toml(config).map_err(|e| e.to_string())?;
    // Round-trip through the same validation the loader uses.
    let validated = parse_config(&text, &path).map_err(|e| e.to_string())?;
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("could not create {}: {e}", parent.display()))?;
        }
    }
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, &text).map_err(|e| format!("could not write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &path)
        .map_err(|e| format!("could not replace {}: {e}", path.display()))?;
    Ok(ConfigResponse {
        exists: true,
        path: path.display().to_string(),
        config: validated,
    })
}

pub fn run_doctor(ctx: &AppContext) -> DoctorReport {
    doctor(ctx.config_path.as_deref())
}

// ------------------------------------------------------------ disk space

/// Free/total bytes for the filesystem containing `path`.
/// Unix: `statvfs`. Windows: `GetDiskFreeSpaceExW` via tidyard-core's
/// hand-rolled FFI (Phase 7 prep — cross-compiled only, runtime
/// validation pending). Other OSes: `None`, dashboard hides the
/// free-space header rather than guessing.
pub fn disk_space(path: &Path) -> Option<DiskSpace> {
    disk_space_impl(path)
}

#[cfg(unix)]
fn disk_space_impl(path: &Path) -> Option<DiskSpace> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: statvfs writes into the provided struct; c_path is a valid
    // NUL-terminated string for the duration of the call.
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) };
    if rc != 0 {
        return None;
    }
    let block = stat.f_frsize as u64;
    Some(DiskSpace {
        path: path.display().to_string(),
        total_bytes: stat.f_blocks as u64 * block,
        free_bytes: stat.f_bfree as u64 * block,
        available_bytes: stat.f_bavail as u64 * block,
    })
}

#[cfg(windows)]
fn disk_space_impl(path: &Path) -> Option<DiskSpace> {
    let (total, free, available) = tidyard_core::winapi::disk_space(path)?;
    Some(DiskSpace {
        path: path.display().to_string(),
        total_bytes: total,
        free_bytes: free,
        available_bytes: available,
    })
}

#[cfg(not(any(unix, windows)))]
fn disk_space_impl(_path: &Path) -> Option<DiskSpace> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn cancelled_scan_errors_before_discovery() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("config.toml"), "").unwrap();
        let ctx = AppContext {
            home: home.path().to_path_buf(),
            os: OsKind::Linux,
            config_path: Some(home.path().join("config.toml")),
            history_path: Some(home.path().join("history.db")),
        };
        let cancelled = AtomicBool::new(true);
        let err = run_scan(&ctx, &ScanRequest::default(), &|_| {}, &cancelled).unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
    }
}
