//! CLI acceptance: `tidyard plan --json` shape + dry-run banner in
//! human output, over a fixture home. Nothing is deleted (asserted).

#[cfg(unix)]
use std::fs;
#[cfg(unix)]
use std::path::Path;
#[cfg(unix)]
use std::process::Command;
#[cfg(unix)]
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(unix)]
fn write(path: &Path, bytes: usize) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, vec![b'x'; bytes]).unwrap();
}

#[cfg(unix)]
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

#[cfg(unix)]
#[test]
fn plan_cli_json_and_human() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    write(&h.join("projects/old/node_modules/dep/index.js"), 5_000);
    write(&h.join(".cache/uv/pkg.whl"), 3_000);
    backdate(&h.join("projects/old/node_modules"), 90);
    backdate(&h.join(".cache/uv"), 90);
    let config = h.join("config.toml");
    fs::write(&config, "min_age_days = 30\n").unwrap();

    let bin = env!("CARGO_BIN_EXE_tidyard");
    let run = |extra: &[&str]| {
        Command::new(bin)
            .arg("plan")
            .arg(h.join("projects"))
            .args(["--config"])
            .arg(&config)
            .args(extra)
            .env("HOME", h)
            .env("TIDYARD_TEST_PROCESS_SNAPSHOT", "complete")
            .env("TIDYARD_DATA_DIR", h.join("data"))
            .output()
            .unwrap()
    };

    let out = run(&["--no-docker", "--json"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("plan --json must emit JSON");
    assert_eq!(value["plan"]["dry_run"], true);
    let actions = value["plan"]["actions"].as_array().unwrap();
    assert_eq!(actions.len(), 2, "actions: {actions:?}");
    assert!(actions[0]["command"]
        .as_str()
        .unwrap()
        .contains("quarantine"));
    assert!(value["plan"]["totals"]["est_bytes"].as_u64().unwrap() > 0);
    assert!(value["plan"]["totals"]["by_verdict"].is_array());

    let out = run(&["--no-docker"]);
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("DRY RUN, nothing deleted"), "{text}");
    assert!(text.contains("would run:"), "{text}");

    // Dry-run means dry-run: fixture files still exist.
    assert!(h.join("projects/old/node_modules/dep/index.js").exists());
    assert!(h.join(".cache/uv/pkg.whl").exists());
}
