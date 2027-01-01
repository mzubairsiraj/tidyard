//! Tidyard Tauri shell (Phase 6; tray + single-instance Phase 9).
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
//!
//! Phase 9 (D8): a minimal tray icon (status from the last recorded
//! check, Open / Check my disk / Cleaned items / Quit), close-to-tray
//! only when the user opted in (default: close quits), and the
//! single-instance plugin so relaunching focuses the running window.
//! All tray decisions (menu shape, status wording, close behaviour)
//! come from `tidyard-core::tray`; this file only renders them. The
//! tray never scans or cleans on its own and refreshes only at
//! startup, after a scan/clean/settings save, and when reopened.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tauri::menu::{IsMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};
use tidyard_app_api::{
    check_for_updates, delete_cleaned_item_now, execute_cleanup, get_audit_history,
    get_autostart_info, get_config, get_report, get_tray_status, get_vhdx_report,
    list_cleaned_items, prepare_vhdx_compact, restore_cleaned_item, run_doctor, run_scan,
    save_config, AppContext, AuditHistoryResponse, AutostartInfo, CleanedItemsResponse,
    CleanupRequest, CleanupResponse, ConfigResponse, DeleteNowResponse, PreparedVhdxScript,
    RestoreResponse, ScanRequest, ScanResponse, TrayStatus, UpdateCheck, VhdxReport,
};
use tidyard_core::{
    close_action, tray_menu_items, CloseAction, Config, DoctorReport, HistoryReport,
};

#[derive(Default)]
struct ScanState {
    cancelled: Arc<AtomicBool>,
    cleanup_cancelled: Arc<AtomicBool>,
}

/// Last known config, for close-to-tray decisions. Updated on
/// every settings save; defaults are the quiet ones (tray shown,
/// close quits) when the config file cannot be read.
///
/// `available` is ground truth, not config: true only while the
/// tray icon actually built and was successfully shown. Close
/// may hide to the tray only then — a failed tray must never
/// strand a hidden window. `refresh_generation` drops stale
/// refresh results that finish out of order.
struct TrayState {
    config: Mutex<Config>,
    available: AtomicBool,
    refresh_generation: AtomicU64,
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
    let emit_app = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        run_scan(
            &ctx,
            &request,
            &|stage| {
                let _ = emit_app.emit("scan-progress", stage);
            },
            &cancelled,
        )
    })
    .await
    .map_err(|e| format!("scan task failed: {e}"))?;
    if result.is_ok() {
        refresh_tray(app);
    }
    result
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
async fn save_config_command(
    app: AppHandle,
    state: State<'_, TrayState>,
    config: Config,
) -> Result<ConfigResponse, String> {
    // Saving may run reg.exe / write the autostart file; keep it
    // off the UI thread like the other commands.
    let ctx = context()?;
    let saved = tauri::async_runtime::spawn_blocking(move || save_config(&ctx, &config))
        .await
        .map_err(|e| format!("settings-save task failed: {e}"))??;
    if let Ok(mut known) = state.config.lock() {
        *known = saved.config.clone();
    }
    refresh_tray(app);
    Ok(saved)
}

#[tauri::command(rename = "run_doctor")]
async fn run_doctor_command() -> Result<DoctorReport, String> {
    let ctx = context()?;
    tauri::async_runtime::spawn_blocking(move || run_doctor(&ctx))
        .await
        .map_err(|e| format!("doctor task failed: {e}"))
}

// Phase 5 cleanup commands: thin delegation to tidyard-app-api,
// which re-discovers, re-previews and constructs the approval
// types from ticked ids. The frontend never builds an approval.
#[tauri::command(rename = "execute_cleanup")]
async fn execute_cleanup_command(
    app: AppHandle,
    state: State<'_, ScanState>,
    request: CleanupRequest,
) -> Result<CleanupResponse, String> {
    let cancelled = state.cleanup_cancelled.clone();
    cancelled.store(false, Ordering::Relaxed);
    let ctx = context()?;
    let emit_app = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        execute_cleanup(
            &ctx,
            &request,
            &|stage| {
                let _ = emit_app.emit("cleanup-progress", stage);
            },
            &cancelled,
        )
    })
    .await
    .map_err(|e| format!("cleanup task failed: {e}"))?;
    if result.is_ok() {
        refresh_tray(app);
    }
    result
}

/// Stop between cleanup groups (a running group finishes its
/// per-item re-proof/skip logic; nothing half-applies).
#[tauri::command(rename = "cancel_cleanup")]
fn cancel_cleanup_command(state: State<'_, ScanState>) {
    state.cleanup_cancelled.store(true, Ordering::Relaxed);
}

#[tauri::command(rename = "list_cleaned_items")]
async fn list_cleaned_items_command() -> Result<CleanedItemsResponse, String> {
    let ctx = context()?;
    tauri::async_runtime::spawn_blocking(move || list_cleaned_items(&ctx))
        .await
        .map_err(|e| format!("cleaned-items task failed: {e}"))?
}

#[tauri::command(rename = "restore_cleaned_item")]
async fn restore_cleaned_item_command(
    uid: String,
    keep_both: bool,
    create_parent: bool,
) -> Result<RestoreResponse, String> {
    let ctx = context()?;
    tauri::async_runtime::spawn_blocking(move || {
        restore_cleaned_item(&ctx, &uid, keep_both, create_parent)
    })
    .await
    .map_err(|e| format!("restore task failed: {e}"))?
}

#[tauri::command(rename = "delete_cleaned_item_now")]
async fn delete_cleaned_item_now_command(
    uid: String,
    irreversible_confirmed: bool,
) -> Result<DeleteNowResponse, String> {
    let ctx = context()?;
    tauri::async_runtime::spawn_blocking(move || {
        delete_cleaned_item_now(&ctx, &uid, irreversible_confirmed)
    })
    .await
    .map_err(|e| format!("delete-now task failed: {e}"))?
}

#[tauri::command(rename = "get_audit_history")]
async fn get_audit_history_command(limit: usize) -> Result<AuditHistoryResponse, String> {
    let ctx = context()?;
    tauri::async_runtime::spawn_blocking(move || get_audit_history(&ctx, limit))
        .await
        .map_err(|e| format!("history task failed: {e}"))?
}

// Phase 8 guided vhdx compaction: read-only report + script
// preparation. No command here runs compaction or elevates.
#[tauri::command(rename = "get_vhdx_report")]
async fn get_vhdx_report_command() -> Result<VhdxReport, String> {
    let ctx = context()?;
    tauri::async_runtime::spawn_blocking(move || get_vhdx_report(&ctx))
        .await
        .map_err(|e| format!("vhdx report task failed: {e}"))
}

#[tauri::command(rename = "prepare_vhdx_compact")]
async fn prepare_vhdx_compact_command(
    admin_understood: bool,
    expected_files: Vec<String>,
) -> Result<PreparedVhdxScript, String> {
    let ctx = context()?;
    tauri::async_runtime::spawn_blocking(move || {
        prepare_vhdx_compact(&ctx, admin_understood, expected_files)
    })
    .await
    .map_err(|e| format!("vhdx prepare task failed: {e}"))?
}

// Phase 9: explicit update check + autostart status. The update
// check runs only from the Settings button; nothing here runs at
// startup or on a timer, and nothing is downloaded or installed.
#[tauri::command(rename = "check_for_updates")]
async fn check_for_updates_command() -> Result<UpdateCheck, String> {
    let ctx = context()?;
    tauri::async_runtime::spawn_blocking(move || check_for_updates(&ctx))
        .await
        .map_err(|e| format!("update-check task failed: {e}"))
}

#[tauri::command(rename = "get_autostart_info")]
async fn get_autostart_info_command() -> Result<AutostartInfo, String> {
    let ctx = context()?;
    tauri::async_runtime::spawn_blocking(move || get_autostart_info(&ctx))
        .await
        .map_err(|e| format!("autostart-status task failed: {e}"))?
}

// ---------------------------------------------------------- tray (P9)

fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
    refresh_tray(app.clone());
}

/// Build the tray menu exactly as core describes it.
fn build_tray_menu(app: &AppHandle, status: &TrayStatus) -> tauri::Result<Menu<tauri::Wry>> {
    enum Holder {
        Item(MenuItem<tauri::Wry>),
        Separator(PredefinedMenuItem<tauri::Wry>),
    }
    let mut holders: Vec<Holder> = Vec::new();
    for entry in tray_menu_items(status) {
        if entry.separator {
            holders.push(Holder::Separator(PredefinedMenuItem::separator(app)?));
        } else {
            holders.push(Holder::Item(MenuItem::with_id(
                app,
                entry.id.as_str(),
                entry.label.as_str(),
                entry.enabled,
                None::<&str>,
            )?));
        }
    }
    let refs: Vec<&dyn IsMenuItem<tauri::Wry>> = holders
        .iter()
        .map(|holder| match holder {
            Holder::Item(item) => item as &dyn IsMenuItem<tauri::Wry>,
            Holder::Separator(item) => item as &dyn IsMenuItem<tauri::Wry>,
        })
        .collect();
    Menu::with_items(app, &refs)
}

/// Rebuild the tray menu/tooltip/visibility from the last
/// recorded check. Read-only, off the UI thread, never a scan.
/// Called at startup, after scan/clean/settings-save, and when
/// the window is shown — never on a timer.
fn refresh_tray(app: AppHandle) {
    let generation = app
        .state::<TrayState>()
        .refresh_generation
        .fetch_add(1, Ordering::SeqCst)
        + 1;
    tauri::async_runtime::spawn(async move {
        let Ok(ctx) = context() else { return };
        let status = tauri::async_runtime::spawn_blocking(move || get_tray_status(&ctx))
            .await
            .ok();
        let Some(status) = status else { return };
        let state = app.state::<TrayState>();
        if state.refresh_generation.load(Ordering::SeqCst) != generation {
            return; // a newer refresh superseded this one
        }
        let show = state
            .config
            .lock()
            .map(|config| config.show_tray_icon)
            .unwrap_or(true);
        match app.tray_by_id("main") {
            Some(tray) => {
                if let Ok(menu) = build_tray_menu(&app, &status) {
                    let _ = tray.set_menu(Some(menu));
                }
                let _ = tray.set_tooltip(Some(status.tooltip.as_str()));
                let shown = tray.set_visible(show).is_ok();
                state.available.store(show && shown, Ordering::SeqCst);
            }
            None => state.available.store(false, Ordering::SeqCst),
        }
    });
}

fn load_shell_config() -> Config {
    context()
        .and_then(|ctx| get_config(&ctx))
        .map(|response| response.config)
        .unwrap_or_default()
}

pub fn run() {
    let initial_config = load_shell_config();
    tauri::Builder::default()
        // Single instance first: a second launch (including from
        // the tray-hidden state) focuses this window and exits.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_main_window(app);
        }))
        .manage(ScanState::default())
        .manage(TrayState {
            config: Mutex::new(initial_config.clone()),
            available: AtomicBool::new(false),
            refresh_generation: AtomicU64::new(0),
        })
        .invoke_handler(tauri::generate_handler![
            run_scan_command,
            cancel_scan_command,
            get_report_command,
            get_config_command,
            save_config_command,
            run_doctor_command,
            execute_cleanup_command,
            cancel_cleanup_command,
            list_cleaned_items_command,
            restore_cleaned_item_command,
            delete_cleaned_item_now_command,
            get_audit_history_command,
            get_vhdx_report_command,
            prepare_vhdx_compact_command,
            check_for_updates_command,
            get_autostart_info_command
        ])
        .on_window_event(|window, event| {
            // Close-to-tray only when the user opted in and the
            // tray icon is shown (core decides); otherwise the
            // close proceeds and Tidyard quits, as before Phase 9.
            if window.label() != "main" {
                return;
            }
            if let WindowEvent::CloseRequested { api, .. } = event {
                let app = window.app_handle();
                let state = app.state::<TrayState>();
                // Gate on the tray actually being there and
                // visible, not only on config: if tray creation
                // or showing failed, prevent_close would hide
                // Tidyard with no icon to bring it back.
                let tray_available =
                    state.available.load(Ordering::SeqCst) && app.tray_by_id("main").is_some();
                let hide = state
                    .config
                    .lock()
                    .map(|config| close_action(&config, tray_available) == CloseAction::HideToTray)
                    .unwrap_or(false);
                if hide {
                    api.prevent_close();
                    if let Some(main) = app.get_webview_window("main") {
                        let _ = main.hide();
                    }
                    refresh_tray(app.clone());
                }
            }
        })
        .setup(move |app| {
            // The single main window is declared in tauri.conf.json.
            let _ = app.get_webview_window("main");
            // Tray with a placeholder status first (startup must
            // not wait on a schedule query); refresh fills it in.
            let placeholder = tidyard_core::build_tray_status(&tidyard_core::TrayFacts {
                cadence: initial_config.scheduled_check_cadence,
                weekday: initial_config.scheduled_check_weekday.clone(),
                time: initial_config.scheduled_check_time.clone(),
                ..tidyard_core::TrayFacts::default()
            });
            let menu = build_tray_menu(app.handle(), &placeholder);
            let mut builder = TrayIconBuilder::with_id("main")
                .tooltip(placeholder.tooltip.as_str())
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.0.as_str() {
                    "open" => {
                        show_main_window(app);
                        let _ = app.emit("tray-action", "open");
                    }
                    "check" => {
                        show_main_window(app);
                        let _ = app.emit("tray-action", "check");
                    }
                    "cleaned" => {
                        show_main_window(app);
                        let _ = app.emit("tray-action", "cleaned");
                    }
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        show_main_window(tray.app_handle());
                    }
                });
            if let Some(icon) = app.default_window_icon() {
                builder = builder.icon(icon.clone());
            }
            if let Ok(menu) = menu {
                builder = builder.menu(&menu);
            }
            // A tray that fails to build must never stop Tidyard
            // opening, and the failure is visible on stderr.
            // `available` stays false then, so close-to-tray is
            // gated off and closing quits instead of stranding a
            // hidden window with no icon.
            match builder.build(app) {
                Ok(tray) => {
                    let shown = tray.set_visible(initial_config.show_tray_icon).is_ok();
                    app.state::<TrayState>()
                        .available
                        .store(initial_config.show_tray_icon && shown, Ordering::SeqCst);
                }
                Err(e) => eprintln!("warning: could not create the tray icon: {e}"),
            }
            refresh_tray(app.handle().clone());
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running Tidyard");
}
