//! Headless GUI-layer dump for CLI parity checks:
//! `cargo run -p tidyard-app-api --example scan_dump -- <home> <config> <history.db>`
//! prints the ScanResponse JSON the Tauri `run_scan` command would return.

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use tidyard_app_api::{run_scan, AppContext, ScanRequest};
use tidyard_core::OsKind;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 4 {
        eprintln!("usage: scan_dump <home> <config.toml> <history.db>");
        std::process::exit(2);
    }
    let ctx = AppContext {
        home: PathBuf::from(&args[1]),
        os: OsKind::current(),
        config_path: Some(PathBuf::from(&args[2])),
        history_path: Some(PathBuf::from(&args[3])),
        docker_endpoint: None,
        vhdx_roots: Vec::new(),
        update_api_url: None,
        autostart_exe: None,
        schedule_status_override: None,
    };
    let request = ScanRequest {
        include_docker: false,
        record_history: false,
    };
    match run_scan(&ctx, &request, &|_| {}, &AtomicBool::new(false)) {
        Ok(response) => println!(
            "{}",
            serde_json::to_string_pretty(&response).expect("serialize ScanResponse")
        ),
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    }
}
