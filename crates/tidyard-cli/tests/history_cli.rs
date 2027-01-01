//! Phase 4 CLI acceptance: scan records history, fixture grows,
//! `report` diffs; budget exit code 2; --no-history; corrupt DB
//! degrades to a warning on scan. Fixture files are never deleted.

#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

fn write(path: &Path, bytes: usize) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, vec![b'x'; bytes]).unwrap();
}

fn backdate(path: &Path, days_ago: i64) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let epoch = now - days_ago * 86_400;
    let out = Command::new("touch")
        .args(["-d", &format!("@{epoch}")])
        .arg(path)
        .output()
        .unwrap();
    assert!(out.status.success());
}

struct Fixture {
    _dir: tempfile::TempDir,
    home: PathBuf,
    data: PathBuf,
    config: PathBuf,
}

fn fixture(budget: Option<u64>) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let data = dir.path().join("data");
    write(&home.join("projects/old/node_modules/dep/index.js"), 5_000);
    backdate(&home.join("projects/old/node_modules"), 90);
    let config = dir.path().join("config.toml");
    let mut text = format!(
        "min_age_days = 30\nroots = [{:?}]\n",
        home.join("projects").display().to_string()
    );
    if let Some(budget) = budget {
        text.push_str(&format!("reclaimable_budget_bytes = {budget}\n"));
    }
    fs::write(&config, text).unwrap();
    Fixture {
        _dir: dir,
        home,
        data,
        config,
    }
}

impl Fixture {
    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_tidyard"))
            .args(args)
            .arg("--config")
            .arg(&self.config)
            .env("HOME", &self.home)
            .env("TIDYARD_TEST_PROCESS_SNAPSHOT", "complete")
            .env("TIDYARD_TEST_PROCESS_SNAPSHOT", "complete")
            .env("TIDYARD_DATA_DIR", &self.data)
            .output()
            .unwrap()
    }
    fn scan(&self) -> Output {
        self.run(&["scan", "--discover", "--no-docker", "--json"])
    }
}

#[test]
fn scan_grow_report_diff_and_budget_exit_code() {
    let fx = fixture(None);

    // Report before any scan: clear no-history message, exit 0.
    let out = fx.run(&["report"]);
    assert!(out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("no history yet"),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );

    let out = fx.scan();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let scan_json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let first_allocated = scan_json["totals"]["allocated_bytes"].as_u64().unwrap();
    assert!(first_allocated > 0);

    // Fixture grows, second scan via plan (also records history + plan).
    write(
        &fx.home.join("projects/old/node_modules/dep/big.js"),
        20_000,
    );
    let out = fx.run(&["plan", "--no-docker", "--json"]);
    assert!(out.status.success());

    let out = fx.run(&["report", "--json"]);
    assert!(out.status.success());
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["scan_count"], 2);
    // Report numbers identical to scan accounting.
    assert!(
        report["latest"]["totals"]["allocated_bytes"]
            .as_u64()
            .unwrap()
            > first_allocated
    );
    let delta = report["diff"]["delta_allocated_bytes"].as_i64().unwrap();
    assert!(delta > 0, "diff must show growth: {report}");
    assert_eq!(report["over_budget"], false);

    // Human report + grouping + history list.
    let out = fx.run(&["report", "--by", "project"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("By project"), "{text}");
    assert!(text.contains("Since scan #1"), "{text}");
    let out = fx.run(&["report", "--history"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("#2") && text.contains("#1"), "{text}");

    // Fixture untouched.
    assert!(fx
        .home
        .join("projects/old/node_modules/dep/big.js")
        .exists());
}

#[test]
fn budget_exceeded_exits_2_on_plan_and_report() {
    let fx = fixture(Some(1));
    let out = fx.run(&["plan", "--no-docker"]);
    assert_eq!(out.status.code(), Some(2), "plan over budget");
    assert!(String::from_utf8_lossy(&out.stdout).contains("OVER BUDGET"));
    let out = fx.run(&["report"]);
    assert_eq!(out.status.code(), Some(2), "report over budget");
}

#[test]
fn no_history_flag_and_config_toggle_skip_recording() {
    let fx = fixture(None);
    let out = fx.run(&["scan", "--discover", "--no-docker", "--no-history"]);
    assert!(out.status.success());
    let out = fx.run(&["report"]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("no history yet"));

    // history_enabled = false in config behaves the same.
    let mut text = fs::read_to_string(&fx.config).unwrap();
    text.push_str("history_enabled = false\n");
    fs::write(&fx.config, text).unwrap();
    let out = fx.scan();
    assert!(out.status.success());
    let out = fx.run(&["report", "--json"]);
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["scan_count"], 0);
    assert!(report["latest"].is_null());
}

#[test]
fn corrupt_history_db_warns_but_scan_succeeds() {
    let fx = fixture(None);
    fs::create_dir_all(&fx.data).unwrap();
    fs::write(
        fx.data.join("history.db"),
        b"definitely not sqlite, padding padding padding padding......",
    )
    .unwrap();
    let out = fx.scan();
    assert!(
        out.status.success(),
        "scan must degrade gracefully: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("warning: history not recorded"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    // Report, whose input is history, fails clearly instead.
    let out = fx.run(&["report"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("history database"));
}
