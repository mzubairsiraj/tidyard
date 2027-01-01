//! CLI acceptance (v0.2 Phase 2): `tidyard clean` dry-run deletes
//! nothing, `--yes` quarantines only Safe items, and
//! `tidyard quarantine list|restore|purge-expired` round-trips in
//! plain language. Fixture home only.

#![cfg(unix)]

use std::fs;
use std::path::Path;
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

fn fixture_home() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    write(&h.join("projects/old/node_modules/dep/index.js"), 5_000);
    write(&h.join(".cache/uv/pkg.whl"), 3_000);
    write(&h.join(".claude/projects/session.jsonl"), 2_000);
    write(&h.join(".pnpm-store/v3/files/blob"), 4_000);
    write(&h.join(".npm/_cacache/blob"), 1_000);
    for rel in [
        "projects/old/node_modules",
        ".cache/uv",
        ".claude",
        ".pnpm-store",
    ] {
        backdate(&h.join(rel), 90);
    }
    fs::write(h.join("config.toml"), "min_age_days = 30\n").unwrap();
    home
}

fn run(home: &Path, args: &[&str]) -> Output {
    run_env(home, args, &[])
}

fn run_env(home: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tidyard"));
    cmd.args(args)
        .env("HOME", home)
        // Debug-build test seam: pin a complete process snapshot
        // (real hosts have unreadable system processes, which
        // correctly makes the snapshot partial / Check-first).
        .env("TIDYARD_TEST_PROCESS_SNAPSHOT", "complete")
        .env("TIDYARD_DATA_DIR", home.join("data"))
        .env_remove("TIDYARD_NO_CLEAN")
        .env_remove("TIDYARD_QUARANTINE_DIR");
    for (key, value) in env {
        cmd.env(key, value);
    }
    cmd.output().unwrap()
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn clean_dry_run_then_yes_then_quarantine_restore() {
    let home = fixture_home();
    let h = home.path();
    let config = h.join("config.toml");
    let projects = h.join("projects");
    let projects = projects.to_str().unwrap();
    let config_s = config.to_str().unwrap();

    // --only naming a Check-first item refuses before anything moves.
    let claude_id = format!("fs:{}", h.join(".claude").display());
    let out = run(
        h,
        &[
            "clean", projects, "--config", config_s, "--only", &claude_id, "--yes",
        ],
    );
    assert!(!out.status.success());
    assert!(h.join(".cache/uv/pkg.whl").exists());

    // Dry-run (default): plain report, deletes nothing, creates no store.
    let out = run(h, &["clean", projects, "--config", config_s]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = stdout(&out);
    assert!(text.contains("DRY RUN, nothing was cleaned"), "{text}");
    assert!(text.contains("Safe to clean"), "{text}");
    assert!(text.contains("Never cleaned by Tidyard"), "{text}");
    // Explicit roots scope the clean: the uv cache is a known
    // location outside `projects`, labelled out of scope.
    assert!(
        text.contains("Outside the folders you asked to clean"),
        "{text}"
    );
    assert!(
        text.contains("pnpm") || text.contains("Shared by all"),
        "{text}"
    );
    assert!(text.contains("Check-first"), "{text}");
    assert!(h.join("projects/old/node_modules/dep/index.js").exists());
    assert!(h.join(".cache/uv/pkg.whl").exists());
    assert!(!h.join("data").exists(), "dry-run must create no store");

    // Dry-run JSON shape.
    let out = run(h, &["clean", projects, "--config", config_s, "--json"]);
    assert!(out.status.success());
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).expect("clean --json");
    assert_eq!(value["clean"]["dry_run"], true);
    assert_eq!(value["clean"]["totals"]["would_quarantine"], 1);
    // pnpm store (D6) + uv cache (outside the requested roots).
    assert_eq!(value["clean"]["totals"]["excluded"], 2);
    assert_eq!(value["previewed_item_ids"].as_array().unwrap().len(), 1);
    assert_eq!(value["clean"]["totals"]["freed_now_bytes"], 0);
    assert!(!h.join("data").exists());

    // --yes: only the in-scope Safe item quarantined; history,
    // pnpm, the out-of-scope uv cache and the recent cache untouched.
    let out = run(h, &["clean", projects, "--config", config_s, "--yes"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = stdout(&out);
    assert!(text.contains("Cleaned 1 thing(s)"), "{text}");
    assert!(text.contains("put them back"), "{text}");
    assert!(!h.join("projects/old/node_modules").exists());
    assert!(
        h.join(".cache/uv/pkg.whl").exists(),
        "out of scope: untouched"
    );
    assert!(h.join(".claude/projects/session.jsonl").exists());
    assert!(h.join(".pnpm-store/v3/files/blob").exists());
    assert!(h.join(".npm/_cacache/blob").exists());

    // Quarantine list (plain), find the node_modules uid, restore it.
    let out = run(h, &["quarantine", "list", "--config", config_s]);
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(text.contains("Cleaned items"), "{text}");
    assert!(text.contains("put back by"), "{text}");
    let mut uid: Option<String> = None;
    let mut in_node_modules_block = false;
    for line in text.lines() {
        if line.contains("node_modules") && line.contains("allocated") {
            in_node_modules_block = true;
        } else if in_node_modules_block && line.contains("id ") {
            uid = line
                .split("id ")
                .nth(1)
                .and_then(|rest| rest.split_whitespace().next())
                .map(str::to_string);
            break;
        }
    }
    let uid = uid.expect("node_modules uid in list output");

    let out = run(h, &["quarantine", "restore", &uid, "--config", config_s]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout(&out).contains("Put back"));
    assert_eq!(
        fs::read(h.join("projects/old/node_modules/dep/index.js"))
            .unwrap()
            .len(),
        5_000
    );

    // Nothing expired yet.
    let out = run(h, &["quarantine", "purge-expired", "--config", config_s]);
    assert!(out.status.success());
    assert!(stdout(&out).contains("Nothing to delete for good"));
    // Nothing remains quarantined (the uv cache was out of scope
    // and never cleaned).
    let out = run(h, &["quarantine", "list", "--config", config_s, "--json"]);
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).expect("list --json");
    assert_eq!(value["items"].as_array().unwrap().len(), 0);
}

#[test]
fn clean_kill_switch_and_lock_contention() {
    let home = fixture_home();
    let h = home.path();
    let config = h.join("config.toml");
    let projects = h.join("projects");
    let projects = projects.to_str().unwrap();
    let config_s = config.to_str().unwrap();

    // Kill switch env: --yes refuses, nothing cleaned.
    let out = run_env(
        h,
        &["clean", projects, "--config", config_s, "--yes"],
        &[("TIDYARD_NO_CLEAN", "1")],
    );
    assert!(!out.status.success(), "kill switch must fail --yes");
    assert!(stdout(&out).contains("turned off"), "{}", stdout(&out));
    assert!(h.join("projects/old/node_modules").exists());

    // Lock record naming a live pid on this host (crashed holder +
    // pid reuse, or an older Tidyard): quarantine list refused
    // plainly, never silently taken over.
    let quarantine = h.join("data/quarantine");
    fs::create_dir_all(&quarantine).unwrap();
    let host = String::from_utf8_lossy(&Command::new("hostname").output().unwrap().stdout)
        .trim()
        .to_string();
    fs::write(
        quarantine.join(".tidyard-lock"),
        format!(
            "pid={}\ntoken=live\nstarted_at_unix=1\nhost={host}\n",
            std::process::id()
        ),
    )
    .unwrap();
    let out = run(h, &["quarantine", "list", "--config", config_s]);
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("still running"),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn clean_without_roots_includes_known_locations() {
    // P2-7 counterpart: no explicit roots = configured scope
    // (config roots + known locations), so the uv cache cleans.
    let home = fixture_home();
    let h = home.path();
    let config = h.join("config.toml");
    fs::write(
        &config,
        format!(
            "min_age_days = 30\nroots = [{:?}]\n",
            h.join("projects").display().to_string()
        ),
    )
    .unwrap();
    let config_s = config.to_str().unwrap();
    let out = run(h, &["clean", "--config", config_s, "--yes"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = stdout(&out);
    assert!(text.contains("Cleaned 2 thing(s)"), "{text}");
    assert!(!h.join("projects/old/node_modules").exists());
    assert!(!h.join(".cache/uv").exists());
    assert!(h.join(".pnpm-store/v3/files/blob").exists());
    assert!(h.join(".claude/projects/session.jsonl").exists());
}

#[test]
fn clean_partial_process_snapshot_is_check_first() {
    // P2-5: a partial process snapshot proves no pass; Safe items
    // become Check-first and --yes cleans nothing.
    let home = fixture_home();
    let h = home.path();
    let config = h.join("config.toml");
    let projects = h.join("projects");
    let projects = projects.to_str().unwrap();
    let config_s = config.to_str().unwrap();
    let out = run_env(
        h,
        &["clean", projects, "--config", config_s],
        &[("TIDYARD_TEST_PROCESS_SNAPSHOT", "partial")],
    );
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(text.contains("0 thing(s) can be safely cleaned"), "{text}");
    assert!(text.contains("Check-first"), "{text}");
    let out = run_env(
        h,
        &["clean", projects, "--config", config_s, "--yes"],
        &[("TIDYARD_TEST_PROCESS_SNAPSHOT", "partial")],
    );
    assert!(out.status.success(), "{}", stdout(&out));
    assert!(stdout(&out).contains("Cleaned 0 thing(s)"));
    assert!(h.join("projects/old/node_modules/dep/index.js").exists());
}

#[test]
fn quarantine_list_recovers_foreign_stale_lock_and_surfaces_it() {
    // P1-2/P2-9: a foreign-host lock record is recovered (pid not
    // trusted across hosts) and the recovery is surfaced.
    let home = fixture_home();
    let h = home.path();
    let config_s = h.join("config.toml");
    let config_s = config_s.to_str().unwrap();
    let quarantine = h.join("data/quarantine");
    fs::create_dir_all(&quarantine).unwrap();
    fs::write(
        quarantine.join(".tidyard-lock"),
        format!(
            "pid={}\ntoken=foreign\nstarted_at_unix=1\nhost=some-other-host\n",
            std::process::id()
        ),
    )
    .unwrap();
    let out = run(h, &["quarantine", "list", "--config", config_s]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("recovered a stale"),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn quarantine_delete_now_and_history() {
    let home = fixture_home();
    let h = home.path();
    let config = h.join("config.toml");
    let config_s = config.to_str().unwrap();
    let projects = h.join("projects");
    let projects = projects.to_str().unwrap();

    let out = run(h, &["clean", projects, "--config", config_s, "--yes"]);
    assert!(out.status.success());
    assert!(!h.join("projects/old/node_modules").exists());

    // Find the uid from JSON list.
    let out = run(h, &["quarantine", "list", "--config", config_s, "--json"]);
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).expect("list --json");
    let uid = value["items"][0]["uid"].as_str().unwrap().to_string();

    // Without --yes: refused, nothing deleted.
    let out = run(h, &["quarantine", "delete-now", &uid, "--config", config_s]);
    assert!(!out.status.success());
    let out = run(h, &["quarantine", "list", "--config", config_s, "--json"]);
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).expect("list --json");
    assert_eq!(value["items"].as_array().unwrap().len(), 1);

    // Plain history shows the clean, hides audit-preflight rows.
    let out = run(h, &["history", "--config", config_s]);
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(text.contains("Cleaned"), "{text}");
    assert!(!text.contains("Audit log check"), "{text}");

    // With --yes: deleted for good, list empty, history says so.
    let out = run(
        h,
        &[
            "quarantine",
            "delete-now",
            &uid,
            "--yes",
            "--config",
            config_s,
        ],
    );
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout(&out).contains("Deleted for good"));
    let out = run(h, &["quarantine", "list", "--config", config_s, "--json"]);
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).expect("list --json");
    assert_eq!(value["items"].as_array().unwrap().len(), 0);
    let out = run(h, &["history", "--config", config_s, "--json"]);
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).expect("history --json");
    assert!(value["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["plain_title"]
            .as_str()
            .unwrap_or("")
            .contains("Deleted for good")));
}
