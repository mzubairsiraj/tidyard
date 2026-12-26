//! Tidyard Tauri shell (Phase 6).
//!
//! Thin by design: every command delegates to `tidyard-app-api`, which
//! delegates to `tidyard-core`. No scanning/classification/safety logic
//! lives here or in the frontend. The frontend can only call these named
//! commands (capability-scoped; see `capabilities/default.json`) — it has
//! no shell, filesystem or network access of its own.
//!
//! Long scans run on a blocking thread (`spawn_blocking`) so the UI stays
//! responsive; stage progress is emitted as `scan-progress` events.
//! Cancellation is honoured between stages — a filesystem walk already in
//! progress cannot be interrupted in v0.1, so cancelling then discards
//! the result rather than returning partial numbers.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, State};
use tidyard_app_api::{
    get_config, get_report, run_doctor, run_scan, save_config, AppContext, ConfigResponse,
    ScanRequest, ScanResponse,
};
use tidyard_core::{Config, DoctorReport, HistoryReport};

#[derive(Default)]
struct ScanState {
    cancelled: Arc<AtomicBool>,
}

fn context() -> Result<AppContext, String> {
    AppContext::from_env()
}

#[tauri::command(rename = "run_scan")]
async fn run_scan_command(
    app: AppHandle,
    state: State<'_, ScanState>,
    request: ScanRequest,
) -> Result<ScanResponse, String> {
    let cancelled = state.cancelled.clone();
    cancelled.store(false, Ordering::Relaxed);
    let ctx = context()?;
    tauri::async_runtime::spawn_blocking(move || {
        run_scan(
            &ctx,
            &request,
            &|stage| {
                let _ = app.emit("scan-progress", stage);
            },
            &cancelled,
        )
    })
    .await
    .map_err(|e| format!("scan task failed: {e}"))?
}

// Command names exposed to the frontend (invoke("run_scan", …) etc.).
// The Rust fn is `run_scan_command` to avoid clashing with the imported
// `tidyard_app_api::run_scan`; `rename` keeps the IPC name clean.
#[tauri::command(rename = "cancel_scan")]
fn cancel_scan_command(state: State<'_, ScanState>) {
    state.cancelled.store(true, Ordering::Relaxed);
}

#[tauri::command(rename = "get_report")]
async fn get_report_command(group_by: String) -> Result<HistoryReport, String> {
    let ctx = context()?;
    tauri::async_runtime::spawn_blocking(move || get_report(&ctx, &group_by))
        .await
        .map_err(|e| format!("report task failed: {e}"))?
}

#[tauri::command(rename = "get_config")]
fn get_config_command() -> Result<ConfigResponse, String> {
    get_config(&context()?)
}

#[tauri::command(rename = "save_config")]
fn save_config_command(config: Config) -> Result<ConfigResponse, String> {
    save_config(&context()?, &config)
}

#[tauri::command(rename = "run_doctor")]
async fn run_doctor_command() -> Result<DoctorReport, String> {
    let ctx = context()?;
    tauri::async_runtime::spawn_blocking(move || run_doctor(&ctx))
        .await
        .map_err(|e| format!("doctor task failed: {e}"))
}

pub fn run() {
    tauri::Builder::default()
        .manage(ScanState::default())
        .invoke_handler(tauri::generate_handler![
            run_scan_command,
            cancel_scan_command,
            get_report_command,
            get_config_command,
            save_config_command,
            run_doctor_command
        ])
        .setup(|app| {
            // The single main window is declared in tauri.conf.json.
            let _ = app.get_webview_window("main");
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running Tidyard");
}
