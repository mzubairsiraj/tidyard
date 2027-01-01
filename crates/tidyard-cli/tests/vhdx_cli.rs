//! v0.2 Phase 8 CLI acceptance: `tidyard vhdx` report and
//! `tidyard vhdx compact` dry-run/refusals/script generation over a
//! fixture root. Tidyard never runs compaction; these tests assert
//! the script is only ever written, under both consent flags.

#![cfg(unix)]

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    data: PathBuf,
    config: PathBuf,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("docker-data");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("docker_data.vhdx"), vec![b'x'; 40_000]).unwrap();
    let config = dir.path().join("config.toml");
    fs::write(&config, "").unwrap();
    Fixture {
        data: dir.path().join("data"),
        root,
        config,
        _dir: dir,
    }
}

fn run(fx: &Fixture, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tidyard"))
        .args(args)
        .env("TIDYARD_DATA_DIR", &fx.data)
        .env("TIDYARD_CONFIG", &fx.config)
        .env_remove("TIDYARD_NO_CLEAN")
        .output()
        .unwrap()
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}
fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}
fn root_arg(fx: &Fixture) -> String {
    fx.root.display().to_string()
}

#[test]
fn report_lists_files_checks_and_steps() {
    let fx = fixture();
    let out = run(&fx, &["vhdx", "--root", &root_arg(&fx)]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("Docker's disk file"), "{text}");
    assert!(text.contains("only shrinks when it is compacted"), "{text}");
    assert!(text.contains("Back up first"), "{text}");
    assert!(text.contains("--admin-understood"), "{text}");
    assert!(
        text.contains("never asks for administrator rights"),
        "{text}"
    );
    // Read-only: no data dir / history created by a report.
    assert!(!fx.data.exists());
}

#[test]
fn report_json_shape() {
    let fx = fixture();
    let out = run(&fx, &["vhdx", "--root", &root_arg(&fx), "--json"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let value: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(value["files"][0]["size_bytes"], 40_000);
    assert_eq!(value["total_bytes"], 40_000);
    assert!(value["checks"].as_array().unwrap().len() >= 3);
    assert!(value["steps"].as_array().unwrap().len() >= 4);
}

#[test]
fn compact_default_is_dry_run_and_writes_nothing() {
    let fx = fixture();
    let script_out = fx.data.join("compact.ps1");
    for args in [
        vec!["vhdx", "compact", "--root", &root_arg(&fx)],
        vec!["vhdx", "compact", "--dry-run", "--root", &root_arg(&fx)],
    ] {
        let out = run(&fx, &args);
        assert!(out.status.success(), "{}", stderr(&out));
        let text = stdout(&out);
        assert!(
            text.contains("Dry run — nothing was written or run"),
            "{text}"
        );
        assert!(text.contains("Optimize-VHD"), "{text}");
        assert!(text.contains("wsl.exe --shutdown"), "{text}");
        assert!(!script_out.exists());
        assert!(!fx.data.exists(), "dry run must not create the data dir");
    }
    // Dry-run JSON carries the exact script too.
    let out = run(
        &fx,
        &["vhdx", "compact", "--root", &root_arg(&fx), "--json"],
    );
    let value: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(value["dry_run"], true);
    assert!(value["plan"]["script"]
        .as_str()
        .unwrap()
        .contains("compact vdisk"));
}

#[test]
fn compact_single_consent_flag_is_refused() {
    let fx = fixture();
    for flag in ["--yes", "--admin-understood"] {
        let out = run(&fx, &["vhdx", "compact", flag, "--root", &root_arg(&fx)]);
        assert!(!out.status.success(), "{flag} alone must refuse");
        assert!(
            stderr(&out).contains("both confirmations"),
            "{}",
            stderr(&out)
        );
    }
    // Contradictory dry-run + consent is refused too.
    let out = run(
        &fx,
        &[
            "vhdx",
            "compact",
            "--dry-run",
            "--yes",
            "--admin-understood",
            "--root",
            &root_arg(&fx),
        ],
    );
    assert!(!out.status.success());
    assert!(stderr(&out).contains("contradicts"), "{}", stderr(&out));
    assert!(!fx.data.join("compact.ps1").exists());
}

#[test]
fn compact_both_flags_writes_script_and_history_records_it() {
    let fx = fixture();
    let script_out = fx.data.join("my-compact.ps1");
    let out = run(
        &fx,
        &[
            "vhdx",
            "compact",
            "--yes",
            "--admin-understood",
            "--root",
            &root_arg(&fx),
            "--script-out",
            &script_out.display().to_string(),
        ],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("Tidyard did not run it"), "{text}");
    let script = fs::read_to_string(&script_out).unwrap();
    assert!(script.contains("docker_data.vhdx"));
    assert!(!script.contains("runas"));
    // History shows the preparation, plainly, as not-run.
    let out = run(&fx, &["history"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.contains("Prepared Docker/Linux disk compaction steps"),
        "{text}"
    );
    assert!(text.contains("did not run them"), "{text}");
    // Overwrite refusal on a second run.
    let out = run(
        &fx,
        &[
            "vhdx",
            "compact",
            "--yes",
            "--admin-understood",
            "--root",
            &root_arg(&fx),
            "--script-out",
            &script_out.display().to_string(),
        ],
    );
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("never overwrites"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn compact_kill_switch_refuses() {
    let fx = fixture();
    fs::write(&fx.config, "reclaim_enabled = false\n").unwrap();
    let out = run(
        &fx,
        &[
            "vhdx",
            "compact",
            "--yes",
            "--admin-understood",
            "--root",
            &root_arg(&fx),
        ],
    );
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("Cleaning is turned off"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn compact_only_undetected_path_refused() {
    let fx = fixture();
    let out = run(
        &fx,
        &[
            "vhdx",
            "compact",
            "--root",
            &root_arg(&fx),
            "--only",
            "/elsewhere/evil.vhdx",
        ],
    );
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("will not script it"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn report_no_files_is_success_with_plain_note() {
    let fx = fixture();
    let empty = fx.root.join("empty");
    fs::create_dir_all(&empty).unwrap();
    let out = run(&fx, &["vhdx", "--root", &empty.display().to_string()]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).contains("No Docker/Linux disk files"));
    // But compacting nothing is a refusal, not a silent success.
    let out = run(
        &fx,
        &["vhdx", "compact", "--root", &empty.display().to_string()],
    );
    assert!(!out.status.success());
}

#[test]
fn compact_merges_top_level_and_compact_roots() {
    // Review low: --root before `compact` and --root after it
    // merge; neither replaces the other.
    let fx = fixture();
    let other = fx.root.parent().unwrap().join("other-data");
    fs::create_dir_all(&other).unwrap();
    fs::write(other.join("ext4.vhdx"), vec![b'y'; 30_000]).unwrap();
    let out = run(
        &fx,
        &[
            "vhdx",
            "--root",
            &root_arg(&fx),
            "compact",
            "--root",
            &other.display().to_string(),
        ],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("docker_data.vhdx"), "{text}");
    assert!(text.contains("ext4.vhdx"), "{text}");
    assert!(text.contains("2 file(s)"), "{text}");
}

#[test]
fn compact_both_flags_prints_files_hash_and_single_quoted_run_command() {
    let fx = fixture();
    let script_out = fx.data.join("O'Brien $out").join("my-compact.ps1");
    let out = run(
        &fx,
        &[
            "vhdx",
            "compact",
            "--yes",
            "--admin-understood",
            "--root",
            &root_arg(&fx),
            "--script-out",
            &script_out.display().to_string(),
        ],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    // Prepared files printed exactly (M3) + hash (M5).
    assert!(text.contains("The script covers exactly:"), "{text}");
    assert!(text.contains("docker_data.vhdx"), "{text}");
    assert!(text.contains("Script SHA-256: "), "{text}");
    assert!(text.contains("Get-FileHash"), "{text}");
    // Single-quoted run command with doubled apostrophe; the
    // $ in the folder name stays inert (review low).
    assert!(text.contains("-File '"), "{text}");
    assert!(text.contains("O''Brien $out"), "{text}");
    assert!(!text.contains("-File \""), "{text}");
    // UTF-8 BOM on disk (H2) and no diskpart temp file in script.
    let bytes = fs::read(&script_out).unwrap();
    assert_eq!(&bytes[..3], b"\xef\xbb\xbf");
    let script = String::from_utf8(bytes).unwrap();
    assert!(script.contains("$dpLines | & diskpart.exe"), "{script}");
    assert!(!script.contains("GetTempPath"), "{script}");
}
