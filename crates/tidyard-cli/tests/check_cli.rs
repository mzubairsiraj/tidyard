//! CLI acceptance (v0.2 Phase 6): `tidyard check [--scheduled]`
//! budgets/low-disk alerts, D3 auto-clean policy (default off =
//! no clean mutation; on = Safe filesystem only into quarantine),
//! expiry housekeeping with audit, and `tidyard schedule`
//! install/uninstall/status (dry-run default, --yes executes,
//! exercised against PATH shims — never the real scheduler).
//! Fixture home only.

#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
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

/// Safe node_modules + agent history + pnpm store + recent cache,
/// mirroring the Phase 2 fixture.
fn fixture_home(config: &str) -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    write(&h.join("projects/old/node_modules/dep/index.js"), 5_000);
    write(&h.join(".claude/projects/session.jsonl"), 2_000);
    write(&h.join(".pnpm-store/v3/files/blob"), 4_000);
    write(&h.join(".npm/_cacache/blob"), 1_000);
    for rel in ["projects/old/node_modules", ".claude", ".pnpm-store"] {
        backdate(&h.join(rel), 90);
    }
    fs::write(h.join("config.toml"), config).unwrap();
    home
}

fn run(home: &Path, args: &[&str]) -> Output {
    run_env(home, args, &[])
}

fn run_env(home: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tidyard"));
    cmd.args(args)
        .env("HOME", home)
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

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

const CALM_CONFIG: &str =
    "min_age_days = 30\nfree_space_floor_bytes = 0\nfree_space_floor_percent = 0\n";

#[test]
fn manual_check_alerts_exit_2_and_cleans_nothing() {
    let home = fixture_home(
        "min_age_days = 30\nreclaimable_budget_bytes = 1000\n\
         free_space_floor_bytes = 0\nfree_space_floor_percent = 0\n",
    );
    let h = home.path();
    let config = h.join("config.toml");
    let config_s = config.to_str().unwrap();
    let projects = h.join("projects");
    let projects_s = projects.to_str().unwrap();

    let out = run(
        h,
        &["check", projects_s, "--config", config_s, "--no-docker"],
    );
    assert_eq!(out.status.code(), Some(2), "{}", stdout(&out));
    let text = stdout(&out);
    assert!(text.contains("your disk needs attention"), "{text}");
    assert!(text.contains("ALERT:"), "{text}");
    assert!(
        text.contains("Nothing is cleaned from this notification"),
        "{text}"
    );
    assert!(text.contains("Manual check: pass --notify"), "{text}");
    // Nothing cleaned, no quarantine store created by a manual check.
    assert!(h.join("projects/old/node_modules/dep/index.js").exists());
    assert!(
        !h.join("data/quarantine").exists(),
        "manual check is read-only"
    );

    // JSON shape + history snapshot recorded.
    let out = run(
        h,
        &[
            "check",
            projects_s,
            "--config",
            config_s,
            "--no-docker",
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(2));
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).expect("check --json");
    assert_eq!(value["check"]["alert"], true);
    assert_eq!(value["check"]["exit_code"], 2);
    assert_eq!(value["check"]["budget"]["over_reclaimable_threshold"], true);
    assert_eq!(value["check"]["auto_clean"]["enabled"], false);
    assert_eq!(value["check"]["auto_clean"]["summary"]["ran"], false);
    assert_eq!(value["check"]["notification"]["decision"], "suppressed");
    assert_eq!(value["check"]["history_recorded"], true);
    assert!(h.join("data/history.db").exists());
}

#[test]
fn scheduled_check_auto_clean_off_is_no_clean_mutation() {
    // D3 default off, even with an alert firing.
    let home = fixture_home(
        "min_age_days = 30\nreclaimable_budget_bytes = 1000\n\
         free_space_floor_bytes = 0\nfree_space_floor_percent = 0\n",
    );
    let h = home.path();
    let config_s = h.join("config.toml").to_str().unwrap().to_string();
    let projects_s = h.join("projects").to_str().unwrap().to_string();
    let notify_log = h.join("notify.log");
    let notify_s = notify_log.to_str().unwrap().to_string();

    let out = run(
        h,
        &[
            "check",
            &projects_s,
            "--config",
            &config_s,
            "--no-docker",
            "--scheduled",
            "--notification-log",
            &notify_s,
        ],
    );
    assert_eq!(out.status.code(), Some(2), "{}", stdout(&out));
    let text = stdout(&out);
    assert!(text.contains("Automatic cleaning is off"), "{text}");
    assert!(text.contains("moved nothing new"), "{text}");
    // M1: expiry deletion is disclosed even with auto-clean off.
    assert!(text.contains("deleted for good"), "{text}");
    // The Safe item, agent history and pnpm store are all untouched,
    // and nothing entered quarantine.
    assert!(h.join("projects/old/node_modules/dep/index.js").exists());
    assert!(h.join(".claude/projects/session.jsonl").exists());
    assert!(h.join(".pnpm-store/v3/files/blob").exists());
    let out = run(h, &["quarantine", "list", "--config", &config_s, "--json"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["items"].as_array().unwrap().len(), 0);

    // Notification was delivered to the log, review-only wording.
    let log = fs::read_to_string(&notify_log).unwrap();
    assert!(log.contains("Open Tidyard to review"), "{log}");
    assert!(
        log.contains("Nothing is cleaned from this notification"),
        "{log}"
    );

    // The scheduled run is in plain history.
    let out = run(h, &["history", "--config", &config_s]);
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(
        text.contains("Scheduled check — your disk needs attention"),
        "{text}"
    );
}

#[test]
fn scheduled_check_auto_clean_on_moves_only_safe_filesystem() {
    let home = fixture_home(&format!("{CALM_CONFIG}auto_clean_enabled = true\n"));
    let h = home.path();
    let config_s = h.join("config.toml").to_str().unwrap().to_string();
    let projects_s = h.join("projects").to_str().unwrap().to_string();
    let notify_log = h.join("notify.log");
    let notify_s = notify_log.to_str().unwrap().to_string();

    // Manual check first: policy on, but manual never cleans.
    let out = run(
        h,
        &["check", &projects_s, "--config", &config_s, "--no-docker"],
    );
    assert!(out.status.success(), "{}", stdout(&out));
    assert!(
        h.join("projects/old/node_modules/dep/index.js").exists(),
        "manual check must not auto-clean"
    );

    // Scheduled: Safe node_modules quarantined; agent history,
    // pnpm store and the recent npm cache untouched.
    let out = run(
        h,
        &[
            "check",
            &projects_s,
            "--config",
            &config_s,
            "--no-docker",
            "--scheduled",
            "--notification-log",
            &notify_s,
            "--json",
        ],
    );
    assert!(out.status.success(), "{} {}", stdout(&out), stderr(&out));
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).expect("check --json");
    assert_eq!(value["check"]["auto_clean"]["enabled"], true);
    assert_eq!(value["check"]["auto_clean"]["summary"]["ran"], true);
    assert_eq!(value["check"]["auto_clean"]["summary"]["quarantined"], 1);
    // L3: considered = approved candidates submitted; counts add up.
    assert_eq!(value["check"]["auto_clean"]["summary"]["considered"], 1);
    assert_eq!(value["check"]["auto_clean"]["summary"]["skipped"], 0);
    assert_eq!(value["check"]["auto_clean"]["summary"]["failed"], 0);
    assert_eq!(value["check"]["notification"]["decision"], "notify");
    assert!(!h.join("projects/old/node_modules").exists());
    assert!(h.join(".claude/projects/session.jsonl").exists());
    assert!(h.join(".pnpm-store/v3/files/blob").exists());
    assert!(h.join(".npm/_cacache/blob").exists());

    // It waits in Cleaned items, put-back-able.
    let out = run(h, &["quarantine", "list", "--config", &config_s, "--json"]);
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let items = value["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert!(
        items[0]["original_path"]
            .as_str()
            .unwrap()
            .ends_with("node_modules"),
        "{items:?}"
    );

    // Notification after the run, honest about the undo window.
    let log = fs::read_to_string(&notify_log).unwrap();
    assert!(log.contains("put them back for 14 days"), "{log}");
    assert!(
        log.contains("Nothing else is cleaned from this notification"),
        "{log}"
    );

    // History shows the auto-clean batch and the scheduled check.
    let out = run(h, &["history", "--config", &config_s]);
    let text = stdout(&out);
    assert!(text.contains("Automatic cleaning"), "{text}");
    assert!(text.contains("Scheduled check"), "{text}");
}

#[test]
fn scheduled_check_purges_expired_with_audit() {
    let home = fixture_home(CALM_CONFIG);
    let h = home.path();
    let config_s = h.join("config.toml").to_str().unwrap().to_string();
    let projects_s = h.join("projects").to_str().unwrap().to_string();

    // Clean the Safe item into quarantine first.
    let out = run(h, &["clean", &projects_s, "--config", &config_s, "--yes"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(!h.join("projects/old/node_modules").exists());

    // Expire it by editing its manifest's expiry into the past
    // (fixture surgery; the engine re-validates the manifest).
    let mut manifests = Vec::new();
    collect_manifests(&h.join("data/quarantine"), &mut manifests);
    assert_eq!(manifests.len(), 1, "{manifests:?}");
    let text = fs::read_to_string(&manifests[0]).unwrap();
    let mut value: serde_json::Value = serde_json::from_str(&text).unwrap();
    value["moved_at_unix"] = serde_json::json!(999_000_000);
    value["expires_at_unix"] = serde_json::json!(1_000_000_000);
    fs::write(&manifests[0], serde_json::to_string_pretty(&value).unwrap()).unwrap();

    // Scheduled check housekeeping deletes it for good — and
    // notifies about the permanent deletion even with no alert
    // and automatic cleaning off (M1).
    let notify_log = h.join("notify.log");
    let notify_s = notify_log.to_str().unwrap().to_string();
    let out = run(
        h,
        &[
            "check",
            &projects_s,
            "--config",
            &config_s,
            "--no-docker",
            "--scheduled",
            "--notification-log",
            &notify_s,
            "--json",
        ],
    );
    assert!(out.status.success(), "{} {}", stdout(&out), stderr(&out));
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let purged = value["check"]["housekeeping"]["purge_expired"]["purged"]
        .as_array()
        .unwrap();
    assert_eq!(purged.len(), 1, "{value}");
    assert_eq!(value["check"]["notification"]["decision"], "notify");
    let log = fs::read_to_string(&notify_log).unwrap();
    assert!(log.contains("deleted expired cleaned items"), "{log}");
    assert!(log.contains("deleted for good"), "{log}");

    let out = run(h, &["quarantine", "list", "--config", &config_s, "--json"]);
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["items"].as_array().unwrap().len(), 0);

    // Audit: per-item purge + scheduled-check rows in plain history.
    let out = run(h, &["history", "--config", &config_s]);
    let text = stdout(&out);
    assert!(
        text.contains("Deleted for good — cannot be put back"),
        "{text}"
    );
    assert!(text.contains("Scheduled check"), "{text}");
}

fn collect_manifests(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_manifests(&path, out);
        } else if path.file_name().is_some_and(|n| n == "manifest.json") {
            out.push(path);
        }
    }
}

/// A PATH shim dir with fake systemctl/crontab recording calls.
fn shim_dir(home: &Path) -> PathBuf {
    let bin = home.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let systemctl = bin.join("systemctl");
    fs::write(
        &systemctl,
        "#!/bin/sh\n\
         echo \"systemctl $@\" >> \"$HOME/shim-calls.log\"\n\
         case \"$*\" in\n\
         *is-enabled*) echo enabled ;;\n\
         *is-active*) echo active ;;\n\
         esac\n\
         exit 0\n",
    )
    .unwrap();
    let crontab = bin.join("crontab");
    fs::write(
        &crontab,
        "#!/bin/sh\n\
         echo \"crontab $@\" >> \"$HOME/shim-calls.log\"\n\
         if [ \"$1\" = \"-l\" ]; then\n\
         \x20 if [ -f \"$HOME/crontab.txt\" ]; then cat \"$HOME/crontab.txt\"; else echo \"no crontab for test\" >&2; exit 1; fi\n\
         elif [ \"$1\" = \"-\" ]; then\n\
         \x20 cat > \"$HOME/crontab.txt\"\n\
         fi\n\
         exit 0\n",
    )
    .unwrap();
    for shim in [&systemctl, &crontab] {
        let mut perms = fs::metadata(shim).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(shim, perms).unwrap();
    }
    bin
}

#[test]
fn schedule_install_dry_run_then_yes_then_status_then_uninstall() {
    let home = fixture_home(CALM_CONFIG);
    let h = home.path();
    let config_s = h.join("config.toml").to_str().unwrap().to_string();
    let bin = shim_dir(h);
    let path_env = format!("{}:/usr/bin:/bin", bin.display());
    let env: &[(&str, &str)] = &[("PATH", &path_env)];

    // Dry-run: exact plan shown, nothing written, no shim calls.
    let out = run_env(h, &["schedule", "install", "--config", &config_s], env);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("DRY RUN, nothing was registered"), "{text}");
    assert!(
        text.contains("Tidyard checks every Monday at 09:00"),
        "{text}"
    );
    assert!(text.contains("check --scheduled"), "{text}");
    // M1 disclosure on install, even though auto-clean is off.
    assert!(
        text.contains("deletes for good any cleaned items"),
        "{text}"
    );
    assert!(text.contains("even when automatic cleaning"), "{text}");
    assert!(text.contains("Automatic cleaning of new Safe"), "{text}");
    assert!(text.contains("OnCalendar=Mon *-*-* 09:00:00"), "{text}");
    assert!(!h.join(".config/systemd").exists());
    assert!(!h.join("shim-calls.log").exists());

    // --yes: units written, systemctl shim called, audit recorded.
    let out = run_env(
        h,
        &["schedule", "install", "--config", &config_s, "--yes"],
        env,
    );
    assert!(out.status.success(), "{} {}", stdout(&out), stderr(&out));
    let timer = h.join(".config/systemd/user/tidyard-check.timer");
    let service = h.join(".config/systemd/user/tidyard-check.service");
    assert!(timer.exists() && service.exists());
    assert!(fs::read_to_string(&service)
        .unwrap()
        .contains("\"check\" \"--scheduled\""));
    let calls = fs::read_to_string(h.join("shim-calls.log")).unwrap();
    assert!(calls.contains("systemctl --user daemon-reload"), "{calls}");
    assert!(
        calls.contains("enable --now tidyard-check.timer"),
        "{calls}"
    );

    // Status reads the registration back.
    let out = run_env(h, &["schedule", "status", "--config", &config_s], env);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stdout(&out).contains("registered as a systemd user timer"),
        "{}",
        stdout(&out)
    );

    // Uninstall dry-run removes nothing; --yes removes the units.
    let out = run_env(h, &["schedule", "uninstall", "--config", &config_s], env);
    assert!(out.status.success());
    assert!(stdout(&out).contains("DRY RUN"));
    assert!(timer.exists());
    let out = run_env(
        h,
        &["schedule", "uninstall", "--config", &config_s, "--yes"],
        env,
    );
    assert!(out.status.success(), "{} {}", stdout(&out), stderr(&out));
    assert!(!timer.exists() && !service.exists());

    // Install/uninstall are in plain history.
    let out = run(h, &["history", "--config", &config_s]);
    let text = stdout(&out);
    assert!(text.contains("Scheduled checks turned on"), "{text}");
    assert!(text.contains("Scheduled checks turned off"), "{text}");
}

#[test]
fn schedule_cron_backend_round_trip() {
    let home = fixture_home(CALM_CONFIG);
    let h = home.path();
    let config_s = h.join("config.toml").to_str().unwrap().to_string();
    let bin = shim_dir(h);
    let path_env = format!("{}:/usr/bin:/bin", bin.display());
    let env: &[(&str, &str)] = &[("PATH", &path_env)];
    fs::write(h.join("crontab.txt"), "0 1 * * * backup\n").unwrap();

    let out = run_env(
        h,
        &[
            "schedule",
            "install",
            "--config",
            &config_s,
            "--backend",
            "cron",
            "--cadence",
            "daily",
            "--time",
            "08:30",
            "--yes",
        ],
        env,
    );
    assert!(out.status.success(), "{} {}", stdout(&out), stderr(&out));
    let crontab = fs::read_to_string(h.join("crontab.txt")).unwrap();
    assert!(crontab.contains("0 1 * * * backup"), "{crontab}");
    assert!(crontab.contains("30 8 * * *"), "{crontab}");
    assert!(crontab.contains("check --scheduled"), "{crontab}");

    let out = run_env(
        h,
        &[
            "schedule",
            "status",
            "--config",
            &config_s,
            "--backend",
            "cron",
        ],
        env,
    );
    assert!(out.status.success());
    assert!(
        stdout(&out).contains("registered in your crontab"),
        "{}",
        stdout(&out)
    );

    let out = run_env(
        h,
        &[
            "schedule",
            "uninstall",
            "--config",
            &config_s,
            "--backend",
            "cron",
            "--yes",
        ],
        env,
    );
    assert!(out.status.success(), "{} {}", stdout(&out), stderr(&out));
    let crontab = fs::read_to_string(h.join("crontab.txt")).unwrap();
    assert_eq!(crontab, "0 1 * * * backup\n");
}

#[test]
fn check_partial_failures_exit_1_and_never_say_all_good() {
    let home = fixture_home(CALM_CONFIG);
    let h = home.path();
    let config_s = h.join("config.toml").to_str().unwrap().to_string();

    // M2 discovery error: a missing root is a partial failure.
    let missing_s = h.join("no-such-root").to_str().unwrap().to_string();
    let out = run(
        h,
        &["check", &missing_s, "--config", &config_s, "--no-docker"],
    );
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    let text = stdout(&out);
    assert!(text.contains("some things could not be done"), "{text}");
    assert!(!text.contains("all good"), "{text}");
    assert!(text.contains("Problems"), "{text}");

    let out = run(
        h,
        &[
            "check",
            &missing_s,
            "--config",
            &config_s,
            "--no-docker",
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(1));
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["check"]["partial_failure"], true);
    assert_eq!(value["check"]["exit_code"], 1);
    assert!(!value["check"]["problems"].as_array().unwrap().is_empty());

    // M2 history failure: data dir is a file, so history cannot
    // be recorded — exit 1, history_recorded honestly false.
    let data_file = h.join("data-file");
    fs::write(&data_file, b"not a directory").unwrap();
    let projects_s = h.join("projects").to_str().unwrap().to_string();
    let out = run_env(
        h,
        &[
            "check",
            &projects_s,
            "--config",
            &config_s,
            "--no-docker",
            "--json",
        ],
        &[("TIDYARD_DATA_DIR", data_file.to_str().unwrap())],
    );
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["check"]["history_recorded"], false);
    assert!(value["check"]["history_error"].is_string(), "{value}");
    assert_eq!(value["check"]["partial_failure"], true);
}

#[test]
fn scheduled_purge_problems_exit_1_and_notify() {
    // M2/M3: a corrupt manifest in the store is a purge problem:
    // exit 1, human problem line, and a notification.
    let home = fixture_home(CALM_CONFIG);
    let h = home.path();
    let config_s = h.join("config.toml").to_str().unwrap().to_string();
    let projects_s = h.join("projects").to_str().unwrap().to_string();
    let item_dir = h.join("data/quarantine/batch1/item1");
    fs::create_dir_all(&item_dir).unwrap();
    fs::write(item_dir.join("manifest.json"), b"{not json").unwrap();
    let notify_log = h.join("notify.log");
    let notify_s = notify_log.to_str().unwrap().to_string();

    let out = run(
        h,
        &[
            "check",
            &projects_s,
            "--config",
            &config_s,
            "--no-docker",
            "--scheduled",
            "--notification-log",
            &notify_s,
        ],
    );
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    let text = stdout(&out);
    assert!(text.contains("some things could not be done"), "{text}");
    assert!(!text.contains("all good"), "{text}");
    assert!(text.contains("Cleaned-items store problem"), "{text}");
    let log = fs::read_to_string(&notify_log).unwrap();
    assert!(log.contains("needs attention"), "{log}");
    assert!(log.contains("could not be deleted for good"), "{log}");
}

#[test]
fn schedule_install_omits_missing_default_config_and_refuses_missing_exe() {
    let home = fixture_home(CALM_CONFIG);
    let h = home.path();
    let bin = shim_dir(h);
    let path_env = format!("{}:/usr/bin:/bin", bin.display());
    let env: &[(&str, &str)] = &[("PATH", &path_env)];

    // H2: no --config and no default config file exists in this
    // fixture home — registration must omit --config, with a
    // warning, instead of embedding a path that does not exist.
    let out = run_env(h, &["schedule", "install"], env);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    let runs_line = text
        .lines()
        .find(|line| line.contains("It runs:"))
        .unwrap_or("");
    assert!(runs_line.contains("check --scheduled"), "{text}");
    assert!(!runs_line.contains("--config"), "{text}");
    assert!(text.contains("omits --config"), "{text}");
    assert!(
        text.contains("deletes for good any cleaned items"),
        "{text}"
    );

    // H2: missing exe warns in dry-run, refuses with --yes, and
    // registers nothing.
    let missing_exe = h.join("no-such-tidyard");
    let missing_s = missing_exe.to_str().unwrap().to_string();
    let config_s = h.join("config.toml").to_str().unwrap().to_string();
    let out = run_env(
        h,
        &[
            "schedule", "install", "--config", &config_s, "--exe", &missing_s,
        ],
        env,
    );
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).contains("does not exist"), "{}", stdout(&out));
    let out = run_env(
        h,
        &[
            "schedule", "install", "--config", &config_s, "--exe", &missing_s, "--yes",
        ],
        env,
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).contains("refusing to register"),
        "{}",
        stderr(&out)
    );
    assert!(!h.join(".config/systemd").exists(), "nothing registered");

    // H1: a control character in the exe path is refused outright.
    let bad_exe = format!("{}/bad\ntidyard", h.display());
    let out = run_env(
        h,
        &[
            "schedule", "install", "--config", &config_s, "--exe", &bad_exe,
        ],
        env,
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).contains("control character"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn schedule_cron_malformed_markers_refuse_and_write_nothing() {
    let home = fixture_home(CALM_CONFIG);
    let h = home.path();
    let config_s = h.join("config.toml").to_str().unwrap().to_string();
    let bin = shim_dir(h);
    let path_env = format!("{}:/usr/bin:/bin", bin.display());
    let env: &[(&str, &str)] = &[("PATH", &path_env)];
    // Unterminated Tidyard block (M4).
    let malformed = "0 1 * * * backup\n# BEGIN tidyard scheduled check (managed by `tidyard schedule`)\n0 9 * * 1 tidyard check --scheduled\n";
    fs::write(h.join("crontab.txt"), malformed).unwrap();

    for action in ["install", "uninstall"] {
        let out = run_env(
            h,
            &[
                "schedule",
                action,
                "--config",
                &config_s,
                "--backend",
                "cron",
                "--yes",
            ],
            env,
        );
        assert_eq!(out.status.code(), Some(1), "{action}: {}", stdout(&out));
        assert_eq!(
            fs::read_to_string(h.join("crontab.txt")).unwrap(),
            malformed,
            "{action} must write nothing"
        );
    }
    // Status cannot tell — exit 1, not a guessed answer.
    let out = run_env(
        h,
        &[
            "schedule",
            "status",
            "--config",
            &config_s,
            "--backend",
            "cron",
        ],
        env,
    );
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert!(stdout(&out).contains("malformed"), "{}", stdout(&out));
}
