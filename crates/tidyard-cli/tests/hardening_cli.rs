//! Phase 5 hardening: fuzz-ish inputs must produce clear errors and
//! consistent exit codes (0 ok, 1 error, 2 only over-budget), never
//! panics or hangs.

use std::fs;
use std::path::Path;
use std::process::Command;

fn run(home: &Path, args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_tidyard"))
        .args(args)
        .env("HOME", home)
        .env("TIDYARD_TEST_PROCESS_SNAPSHOT", "complete")
        .env("TIDYARD_DATA_DIR", home.join("data"))
        .output()
        .unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn bad_inputs_exit_1_with_clear_messages() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    fs::write(h.join("file.txt"), b"x").unwrap();

    for (args, needle) in [
        (
            vec!["scan", "/nonexistent-xyz", "--no-history"],
            "cannot scan /nonexistent-xyz",
        ),
        (
            vec!["worktrees", "/nonexistent-xyz"],
            "not a git repository",
        ),
        (vec!["bogus-command"], "unrecognized subcommand"),
        (vec!["report", "--by", "bogus"], "invalid value"),
        (
            vec!["scan", "--top", "99999999999999999999", "."],
            "invalid value",
        ),
    ] {
        let (code, _out, err) = run(h, &args);
        assert_eq!(code, 1, "{args:?} stderr: {err}");
        assert!(err.contains(needle), "{args:?} stderr: {err}");
        assert!(!err.contains("panicked"), "{args:?} stderr: {err}");
    }

    // File as scan root.
    let file = h.join("file.txt");
    let (code, _o, err) = run(h, &["scan", file.to_str().unwrap(), "--no-history"]);
    assert_eq!(code, 1);
    assert!(err.contains("not a directory"), "{err}");

    // Invalid config values.
    for text in [
        "min_age_days = -5\n",
        "min_age_days = 999999999\n",
        "history_retention = 0\n",
        "roots = [\"\"]\n",
        "[categories]\nnope = true\n",
    ] {
        let cfg = h.join("bad.toml");
        fs::write(&cfg, text).unwrap();
        let (code, _o, err) = run(h, &["config", "show", "--config", cfg.to_str().unwrap()]);
        assert_eq!(code, 1, "{text}: {err}");
        assert!(err.contains("invalid config"), "{text}: {err}");
    }
}

#[test]
fn absurd_top_and_threads_are_clamped_not_fatal() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    fs::create_dir_all(h.join("proj/node_modules")).unwrap();
    fs::write(h.join("proj/node_modules/f.js"), b"xxxx").unwrap();
    let proj = h.join("proj");
    let (code, out, err) = run(
        h,
        &[
            "scan",
            proj.to_str().unwrap(),
            "--no-history",
            "--top",
            "999999999",
            "--threads",
            "99999",
        ],
    );
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("1 files"), "{out}");
}

#[cfg(unix)]
#[test]
fn broken_symlink_and_unicode_paths() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    std::os::unix::fs::symlink("/nonexistent-target", h.join("broken")).unwrap();
    let broken = h.join("broken");
    let (code, _o, err) = run(h, &["scan", broken.to_str().unwrap(), "--no-history"]);
    assert_eq!(code, 1);
    assert!(err.contains("cannot scan"), "{err}");

    let uni = h.join("ünïcode dir");
    fs::create_dir_all(uni.join("node_modules")).unwrap();
    fs::write(uni.join("node_modules/f.js"), b"x").unwrap();
    let (code, out, err) = run(h, &["scan", uni.to_str().unwrap(), "--no-history"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("node_modules"), "{out}");
}

#[test]
fn doctor_and_config_path_json() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let (code, out, err) = run(h, &["doctor", "--json"]);
    assert_eq!(code, 0, "{err}");
    let value: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(value["healthy"], true);
    let names: Vec<&str> = value["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    for expected in ["git", "config", "roots", "history data dir", "docker"] {
        assert!(names.contains(&expected), "{names:?}");
    }
    // Docker down is a warning, never a failure, in this environment
    // (and a pass where Docker exists) — either way doctor exits 0.

    let (code, out, _e) = run(h, &["config", "path", "--json"]);
    assert_eq!(code, 0);
    let value: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert!(value["config_path"]
        .as_str()
        .unwrap()
        .ends_with("config.toml"));
    assert_eq!(value["exists"], false);
}

#[test]
fn help_and_version_exit_0() {
    let home = tempfile::tempdir().unwrap();
    for args in [
        &["--help"][..],
        &["--version"][..],
        &["scan", "--help"][..],
        &["doctor", "--help"][..],
    ] {
        let (code, out, err) = run(home.path(), args);
        assert_eq!(code, 0, "{args:?}: {err}");
        assert!(!out.is_empty(), "{args:?}");
    }
    let (_c, out, _e) = run(home.path(), &["--help"]);
    assert!(out.contains("Examples:"), "{out}");
    assert!(out.contains("doctor"), "{out}");
}
