//! v0.2 Phase 8 acceptance: vhdx detection fixtures, preflight
//! logic, script generation + escaping, and refusal defaults.
//! Nothing here runs compaction — by design, nothing anywhere does.

use std::fs;
use std::path::{Path, PathBuf};
use tidyard_core::{
    build_compact_script, classify_vhdx_processes, prepare_vhdx_script, ps_single_quote,
    select_vhdx_files, vhdx_compact_plan, vhdx_report_with, HistoryStore, PrepareVhdxOptions,
    VhdxKind,
};

fn write(path: &Path, bytes: usize) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, vec![b'x'; bytes]).unwrap();
}

/// Fixture %LOCALAPPDATA% with every known layout.
fn fixture_local() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let l = dir.path();
    // Docker current + legacy layouts.
    write(&l.join("Docker/wsl/disk/docker_data.vhdx"), 50_000);
    write(&l.join("Docker/wsl/data/ext4.vhdx"), 10_000);
    write(&l.join("Docker/wsl/main/ext4.vhdx"), 5_000);
    // Not a vhdx: ignored. Too deep under Docker/wsl: ignored.
    write(&l.join("Docker/wsl/disk/notes.txt"), 100);
    write(&l.join("Docker/wsl/a/b/c/deep.vhdx"), 100);
    // Store distro.
    write(
        &l.join("Packages/CanonicalGroupLimited.Ubuntu24.04LTS_79rhkp1fndgsc/LocalState/ext4.vhdx"),
        30_000,
    );
    // Newer/imported distro.
    write(&l.join("wsl/Debian/ext4.vhdx"), 20_000);
    dir
}

fn report(local: &Path) -> tidyard_core::VhdxReport {
    vhdx_report_with(&[], Some(local), Some(&[]), &|_| Some(100 << 30))
}

#[test]
fn detection_covers_known_layouts_sorted_by_size() {
    let local = fixture_local();
    let report = report(local.path());
    assert!(report.applicable);
    let labels: Vec<(&str, u64)> = report
        .files
        .iter()
        .map(|f| (f.label.as_str(), f.size_bytes))
        .collect();
    assert_eq!(
        labels,
        vec![
            ("Docker's disk file", 50_000),
            ("Ubuntu (Linux) disk file", 30_000),
            ("Debian (Linux) disk file", 20_000),
            ("Docker's disk file", 10_000),
            ("Docker's disk file", 5_000),
        ]
    );
    assert_eq!(report.total_bytes, 115_000);
    assert_eq!(report.files[0].kind, VhdxKind::DockerDesktop);
    assert_eq!(report.files[1].kind, VhdxKind::WslDistro);
    assert!(report.files[0]
        .plain_explanation
        .contains("only shrinks when it is compacted"));
    // No invented reclaimable number: unknown until it runs.
    assert!(report.files[0]
        .plain_explanation
        .contains("only known once compaction runs"));
}

#[cfg(unix)]
#[test]
fn detection_never_follows_symlinks() {
    let local = fixture_local();
    let outside = tempfile::tempdir().unwrap();
    write(&outside.path().join("secret.vhdx"), 99_000);
    std::os::unix::fs::symlink(outside.path(), local.path().join("Docker/wsl/linked")).unwrap();
    std::os::unix::fs::symlink(
        outside.path().join("secret.vhdx"),
        local.path().join("Docker/wsl/disk/linked.vhdx"),
    )
    .unwrap();
    let report = report(local.path());
    assert_eq!(report.files.len(), 5, "{:?}", report.files);
    assert!(!report.files.iter().any(|f| f.path.contains("linked")));
}

#[test]
fn explicit_roots_replace_known_locations() {
    let root = tempfile::tempdir().unwrap();
    write(&root.path().join("moved-docker/docker_data.vhdx"), 7_000);
    write(&root.path().join("ext4.vhdx"), 3_000);
    write(&root.path().join("readme.md"), 10);
    let report = vhdx_report_with(&[root.path().to_path_buf()], None, Some(&[]), &|_| {
        Some(100 << 30)
    });
    assert!(report.applicable);
    assert_eq!(report.files.len(), 2);
    assert_eq!(report.files[1].kind, VhdxKind::WslDistro);
    // A root that is the file itself works too.
    let single = vhdx_report_with(&[root.path().join("ext4.vhdx")], None, Some(&[]), &|_| {
        Some(100 << 30)
    });
    assert_eq!(single.files.len(), 1);
}

#[test]
fn non_windows_without_roots_is_plainly_not_applicable() {
    let report = vhdx_report_with(&[], None, None, &|_| None);
    assert!(!report.applicable);
    assert!(report.files.is_empty());
    assert!(report.notes.iter().any(|n| n.contains("Windows thing")));
}

#[test]
fn empty_locations_report_nothing_found() {
    let local = tempfile::tempdir().unwrap();
    let report = report(local.path());
    assert!(report.files.is_empty());
    assert!(report
        .checks
        .iter()
        .any(|c| c.id == "found" && c.plain.contains("--root")));
    let err = vhdx_compact_plan(&report, None).unwrap_err();
    assert!(err.contains("nothing to compact"), "{err}");
}

#[test]
fn process_classification_is_positive_only() {
    let state = classify_vhdx_processes(&[
        "Docker Desktop.exe".into(),
        "com.docker.backend.exe".into(),
        "docker.exe".into(),
        "vmmemWSL".into(),
        "wslhost.exe".into(),
        "wslservice.exe".into(), // idle service: never flagged
        "explorer.exe".into(),
    ]);
    assert_eq!(
        state.docker_desktop,
        vec!["com.docker.backend.exe", "docker desktop.exe"]
    );
    assert!(state.docker_cli);
    assert_eq!(state.wsl, vec!["vmmemwsl", "wslhost.exe"]);
    let idle = classify_vhdx_processes(&["wslservice.exe".into()]);
    assert!(idle.docker_desktop.is_empty() && idle.wsl.is_empty() && !idle.docker_cli);
}

#[test]
fn preflight_warns_running_docker_wsl_low_space_and_backup() {
    let local = fixture_local();
    let names = vec!["Docker Desktop.exe".to_string(), "vmmemWSL".to_string()];
    let report = vhdx_report_with(&[], Some(local.path()), Some(&names), &|_| Some(10));
    let by_id = |id: &str| report.checks.iter().find(|c| c.id == id).unwrap();
    assert_eq!(by_id("docker-running").status, "warning");
    assert!(by_id("docker-running").plain.contains("tray icon"));
    assert!(by_id("docker-running").plain.contains("script refuses"));
    assert_eq!(by_id("wsl-running").status, "warning");
    assert!(by_id("wsl-running").plain.contains("wsl --shutdown"));
    assert_eq!(by_id("free-space").status, "warning");
    assert_eq!(by_id("backup").status, "warning");
    assert_eq!(by_id("clean-inside-first").status, "warning");
    // Warnings never block generation; the script re-checks hard.
    assert!(report.blockers().is_empty());
}

#[test]
fn preflight_unknown_processes_never_claims_stopped() {
    let local = fixture_local();
    let report = vhdx_report_with(&[], Some(local.path()), None, &|_| None);
    let unknown = report
        .checks
        .iter()
        .find(|c| c.id == "processes-unknown")
        .unwrap();
    assert!(unknown.plain.contains("not claiming they are stopped"));
    assert!(!report.checks.iter().any(|c| c.id == "docker-running"));
    assert_eq!(
        report
            .checks
            .iter()
            .find(|c| c.id == "free-space")
            .unwrap()
            .status,
        "warning"
    );
}

#[test]
fn preflight_all_clear_when_stopped_with_space() {
    let local = fixture_local();
    let report = report(local.path());
    let by_id = |id: &str| report.checks.iter().find(|c| c.id == id).unwrap();
    assert_eq!(by_id("docker-running").status, "ok");
    assert_eq!(by_id("wsl-running").status, "ok");
    assert_eq!(by_id("free-space").status, "ok");
}

#[test]
fn script_has_exact_steps_and_no_self_elevation() {
    let local = fixture_local();
    let report = report(local.path());
    let plan = vhdx_compact_plan(&report, None).unwrap();
    for needle in [
        "wsl.exe --shutdown",
        "Optimize-VHD -Path $file",
        "select vdisk file=",
        "attach vdisk readonly",
        "compact vdisk",
        "detach vdisk",
        "Docker Desktop is still running",
        "not running as administrator",
        "docker_data.vhdx",
    ] {
        assert!(plan.script.contains(needle), "script missing {needle}");
    }
    // Never elevates itself, never kills Docker/WSL, never deletes.
    for banned in [
        "runas",
        "Start-Process",
        "Stop-Process",
        "taskkill",
        "Remove-Item -LiteralPath $file",
    ] {
        assert!(
            !plan.script.contains(banned),
            "script must not contain {banned}"
        );
    }
    assert!(plan.steps.iter().any(|s| s.contains("--admin-understood")));
}

#[test]
fn script_escaping_neutralizes_powershell_metacharacters() {
    // Apostrophe doubles; $, backtick, semicolon, spaces stay inert
    // inside single quotes.
    let quoted = ps_single_quote(r"C:\Users\O'Brien $HOME `tick`; rm\docker_data.vhdx").unwrap();
    assert_eq!(
        quoted,
        r"'C:\Users\O''Brien $HOME `tick`; rm\docker_data.vhdx'"
    );
    // Quote / control characters are refused outright.
    assert!(ps_single_quote("C:\\bad\"path\\x.vhdx").is_err());
    assert!(ps_single_quote("C:\\bad\npath\\x.vhdx").is_err());
    assert!(ps_single_quote("C:\\bad\tpath\\x.vhdx").is_err());

    // End to end: a folder name with an apostrophe and $ scripts fine.
    let root = tempfile::tempdir().unwrap();
    write(&root.path().join("O'Brien $data/docker_data.vhdx"), 1_000);
    let report = vhdx_report_with(&[root.path().to_path_buf()], None, Some(&[]), &|_| {
        Some(100 << 30)
    });
    let plan = vhdx_compact_plan(&report, None).unwrap();
    assert!(plan.script.contains("O''Brien $data"), "{}", plan.script);
}

#[test]
fn only_must_name_a_detected_file() {
    let local = fixture_local();
    let report = report(local.path());
    let one = select_vhdx_files(&report, Some(&report.files[0].path)).unwrap();
    assert_eq!(one.len(), 1);
    let err = select_vhdx_files(&report, Some(r"C:\elsewhere\evil.vhdx")).unwrap_err();
    assert!(err.contains("will not script it"), "{err}");
    let script = build_compact_script(&one).unwrap();
    assert!(script.contains("docker_data.vhdx"));
    assert!(!script.contains("Ubuntu"));
}

fn prepare_opts(root: &Path, out_dir: &Path) -> PrepareVhdxOptions {
    PrepareVhdxOptions {
        roots: vec![root.to_path_buf()],
        only: None,
        script_out: Some(out_dir.join("compact.ps1")),
        yes: true,
        admin_understood: true,
        expected_files: None,
        reclaim_allowed: true,
        now_unix: 1_800_000_000,
        data_dir: Some(out_dir.to_path_buf()),
        history_path: Some(out_dir.join("history.db")),
    }
}

#[test]
fn prepare_requires_both_consent_flags_and_kill_switch_off() {
    let root = tempfile::tempdir().unwrap();
    write(&root.path().join("docker_data.vhdx"), 1_000);
    let out = tempfile::tempdir().unwrap();

    for (yes, admin) in [(false, false), (true, false), (false, true)] {
        let mut opts = prepare_opts(root.path(), out.path());
        opts.yes = yes;
        opts.admin_understood = admin;
        let err = prepare_vhdx_script(&opts).unwrap_err();
        assert!(err.contains("both confirmations"), "{err}");
        assert!(!out.path().join("compact.ps1").exists());
    }
    let mut opts = prepare_opts(root.path(), out.path());
    opts.reclaim_allowed = false;
    let err = prepare_vhdx_script(&opts).unwrap_err();
    assert!(err.contains("Cleaning is turned off"), "{err}");
    assert!(!out.path().join("compact.ps1").exists());
    // Refusals are audit-logged.
    let store = HistoryStore::open(&out.path().join("history.db")).unwrap();
    let rows = store.list_audit(10).unwrap();
    assert_eq!(rows.len(), 4);
    assert!(rows.iter().all(|r| r.action == "vhdx-compact-script"));
    assert!(rows.iter().all(|r| r.result.as_deref() == Some("refused")));
}

#[test]
fn prepare_writes_script_and_audits_without_running_anything() {
    let root = tempfile::tempdir().unwrap();
    write(&root.path().join("docker_data.vhdx"), 1_000);
    let out = tempfile::tempdir().unwrap();
    let prepared = prepare_vhdx_script(&prepare_opts(root.path(), out.path())).unwrap();
    let script = fs::read_to_string(&prepared.script_path).unwrap();
    assert!(script.contains("Optimize-VHD"));
    assert!(prepared.plain_summary.contains("Tidyard did not run it"));
    let store = HistoryStore::open(&out.path().join("history.db")).unwrap();
    let rows = store.list_audit(10).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].result.as_deref(), Some("ok"));
    let plain = tidyard_core::plain_audit(&rows[0]);
    assert!(plain.title.contains("did not run them"), "{}", plain.title);
    // Second run refuses to overwrite the existing script.
    let err = prepare_vhdx_script(&prepare_opts(root.path(), out.path())).unwrap_err();
    assert!(err.contains("never overwrites"), "{err}");
    assert_eq!(fs::read_to_string(&prepared.script_path).unwrap(), script);
}

#[test]
fn prepare_refuses_when_audit_log_unavailable() {
    let root = tempfile::tempdir().unwrap();
    write(&root.path().join("docker_data.vhdx"), 1_000);
    let out = tempfile::tempdir().unwrap();
    // History path whose parent is a file: open must fail.
    let blocker = out.path().join("blocker");
    fs::write(&blocker, b"x").unwrap();
    let mut opts = prepare_opts(root.path(), out.path());
    opts.history_path = Some(blocker.join("history.db"));
    let err = prepare_vhdx_script(&opts).unwrap_err();
    assert!(err.contains("history log"), "{err}");
    assert!(
        !out.path().join("compact.ps1").exists(),
        "no unaudited script"
    );
}

#[test]
fn prepare_default_script_name_lands_in_data_dir() {
    let root = tempfile::tempdir().unwrap();
    write(&root.path().join("docker_data.vhdx"), 1_000);
    let out = tempfile::tempdir().unwrap();
    let mut opts = prepare_opts(root.path(), out.path());
    opts.script_out = None;
    let prepared = prepare_vhdx_script(&opts).unwrap();
    assert_eq!(
        PathBuf::from(&prepared.script_path),
        out.path().join("vhdx-compact-1800000000.ps1")
    );
}

#[test]
fn smart_quotes_are_refused_for_scripting() {
    // H1: PowerShell treats U+2018-U+201D as quote delimiters.
    for c in [
        '\u{2018}', '\u{2019}', '\u{201a}', '\u{201b}', '\u{201c}', '\u{201d}',
    ] {
        let path = format!("C:\\Users\\O{c}Brien\\docker_data.vhdx");
        let err = ps_single_quote(&path).unwrap_err();
        assert!(err.contains("curly/smart quote"), "{err}");
    }
    // End to end: a real folder with a curly apostrophe reports
    // fine but generation refuses plainly.
    let root = tempfile::tempdir().unwrap();
    write(&root.path().join("O\u{2019}Brien/docker_data.vhdx"), 1_000);
    let report = vhdx_report_with(&[root.path().to_path_buf()], None, Some(&[]), &|_| {
        Some(100 << 30)
    });
    assert_eq!(report.files.len(), 1);
    let err = vhdx_compact_plan(&report, None).unwrap_err();
    assert!(err.contains("curly/smart quote"), "{err}");
}

#[test]
fn script_is_utf8_bom_and_diskpart_uses_stdin_with_separate_detach() {
    let local = fixture_local();
    let report = report(local.path());
    let plan = vhdx_compact_plan(&report, None).unwrap();
    // H2: BOM is part of the exact script bytes.
    assert!(
        plan.script.starts_with('\u{feff}'),
        "script must start with BOM"
    );
    assert_eq!(&plan.script.as_bytes()[..3], b"\xef\xbb\xbf");
    // M1: diskpart over stdin, no temp file anywhere.
    for needle in [
        "$dpLines | & diskpart.exe",
        "$detachLines | & diskpart.exe",
        "Detach ALWAYS, as its own separate diskpart run",
        "successfully compacted",
        "Verified by size",
        "did not get smaller",
        // H2 plain non-ASCII detection for the diskpart fallback.
        "[^\\x00-\\x7F]",
        "non-English (non-ASCII) characters",
        // M2 runtime reparse refusal.
        "ReparsePoint",
        "link/junction",
        // M4 per-file recheck + service info only.
        "re-checked before EVERY file",
        "com.docker.service",
        "does not block compaction by itself",
    ] {
        assert!(plan.script.contains(needle), "script missing {needle}");
    }
    for banned in ["GetTempPath", "Set-Content", "dpFile", "diskpart.exe /s"] {
        assert!(
            !plan.script.contains(banned),
            "script must not contain {banned}"
        );
    }
    // The Docker-running check itself never names the service.
    assert!(
        !plan
            .script
            .contains("'com.docker.backend', 'com.docker.service'"),
        "service must not be in the running check"
    );
    // Recheck happens in the loop, not only once at the top:
    // definition + initial + per-file calls.
    assert!(plan.script.matches("Test-DockerDesktopRunning").count() >= 3);
    assert!(plan.script.matches("Test-WslRunning").count() >= 3);
}

#[test]
fn docker_service_is_info_only_never_a_blocker() {
    let state = classify_vhdx_processes(&["com.docker.service.exe".into()]);
    assert!(state.docker_service);
    assert!(state.docker_desktop.is_empty());
    let local = fixture_local();
    let names = vec!["com.docker.service.exe".to_string()];
    let report = vhdx_report_with(&[], Some(local.path()), Some(&names), &|_| Some(100 << 30));
    let by_id = |id: &str| report.checks.iter().find(|c| c.id == id).unwrap();
    assert_eq!(by_id("docker-running").status, "ok");
    assert_eq!(by_id("docker-service").status, "ok");
    assert!(by_id("docker-service").plain.contains("does not block"));
}

#[test]
fn non_ascii_path_warns_plainly_and_scripts_with_bom() {
    let root = tempfile::tempdir().unwrap();
    write(&root.path().join("اردو-data/docker_data.vhdx"), 1_000);
    let report = vhdx_report_with(&[root.path().to_path_buf()], None, Some(&[]), &|_| {
        Some(100 << 30)
    });
    let check = report
        .checks
        .iter()
        .find(|c| c.id == "non-ascii-path")
        .expect("non-ascii preflight check");
    assert_eq!(check.status, "warning");
    assert!(check.plain.contains("diskpart"), "{}", check.plain);
    let plan = vhdx_compact_plan(&report, None).unwrap();
    assert!(plan.script.starts_with('\u{feff}'));
    assert!(plan.script.contains("اردو-data"), "{}", plan.script);
}

#[test]
fn free_space_unknown_on_one_drive_is_never_hidden() {
    let root = tempfile::tempdir().unwrap();
    write(&root.path().join("known-drive/docker_data.vhdx"), 2_000);
    write(&root.path().join("unknown-drive/ext4.vhdx"), 1_000);
    let report = vhdx_report_with(&[root.path().to_path_buf()], None, Some(&[]), &|p| {
        if p.to_string_lossy().contains("unknown-drive") {
            None
        } else {
            Some(100 << 30)
        }
    });
    let free = report.checks.iter().find(|c| c.id == "free-space").unwrap();
    assert_eq!(free.status, "warning", "{}", free.plain);
    assert!(free.plain.contains("could not measure"), "{}", free.plain);
    assert!(free.plain.contains("not claiming"), "{}", free.plain);
}

#[cfg(unix)]
#[test]
fn canonical_path_disclosed_when_found_through_a_link() {
    let real = tempfile::tempdir().unwrap();
    write(&real.path().join("docker_data.vhdx"), 1_000);
    let holder = tempfile::tempdir().unwrap();
    let link = holder.path().join("moved-docker");
    std::os::unix::fs::symlink(real.path(), &link).unwrap();
    let report = vhdx_report_with(std::slice::from_ref(&link), None, Some(&[]), &|_| {
        Some(100 << 30)
    });
    assert_eq!(report.files.len(), 1);
    let file = &report.files[0];
    // Scripted path is the real canonical file; the link route
    // is disclosed, not hidden (M2).
    assert!(Path::new(&file.path).is_absolute());
    assert!(!file.path.contains("moved-docker"), "{}", file.path);
    let found_via = file.found_via.as_deref().expect("found_via disclosed");
    assert!(found_via.contains("moved-docker"), "{found_via}");
    // Generation scripts the canonical path only.
    let plan = vhdx_compact_plan(&report, None).unwrap();
    assert!(plan.script.contains(&file.path));
    assert!(!plan.script.contains("moved-docker"));
    // --only accepts either spelling of the same detected file.
    assert_eq!(
        select_vhdx_files(&report, Some(found_via)).unwrap().len(),
        1
    );
}

#[cfg(unix)]
#[test]
fn generation_refuses_reparse_ancestors() {
    let real = tempfile::tempdir().unwrap();
    write(&real.path().join("docker_data.vhdx"), 1_000);
    let holder = tempfile::tempdir().unwrap();
    let link = holder.path().join("linked");
    std::os::unix::fs::symlink(real.path(), &link).unwrap();
    // A file record naming the linked route directly (e.g. the
    // path was swapped after detection) must refuse.
    let report = vhdx_report_with(&[real.path().to_path_buf()], None, Some(&[]), &|_| {
        Some(100 << 30)
    });
    let mut file = report.files[0].clone();
    file.path = link.join("docker_data.vhdx").display().to_string();
    let err = build_compact_script(&[&file]).unwrap_err();
    assert!(err.contains("link/junction"), "{err}");
}

#[test]
fn prepare_refuses_when_file_set_changed_since_tick() {
    let root = tempfile::tempdir().unwrap();
    write(&root.path().join("docker_data.vhdx"), 1_000);
    let out = tempfile::tempdir().unwrap();
    let mut opts = prepare_opts(root.path(), out.path());
    opts.expected_files = Some(vec!["/elsewhere/other.vhdx".into()]);
    let err = prepare_vhdx_script(&opts).unwrap_err();
    assert!(err.contains("changed since you checked"), "{err}");
    assert!(!out.path().join("compact.ps1").exists());
    // Refusal audit carries the current file set + script hash.
    let store = HistoryStore::open(&out.path().join("history.db")).unwrap();
    let rows = store.list_audit(10).unwrap();
    assert_eq!(rows.len(), 1);
    let detail = rows[0].detail_json.as_deref().unwrap();
    assert!(detail.contains("docker_data.vhdx"), "{detail}");
    assert!(detail.contains("script_sha256"), "{detail}");
}

#[test]
fn prepare_audits_files_and_hash_and_prints_single_quoted_run_command() {
    let root = tempfile::tempdir().unwrap();
    write(&root.path().join("docker_data.vhdx"), 1_000);
    let out = tempfile::tempdir().unwrap();
    // Apostrophe in the script folder: run command must escape
    // it inside single quotes, never use a double-quoted path.
    let script_dir = out.path().join("O'Brien $scripts");
    let mut opts = prepare_opts(root.path(), out.path());
    opts.script_out = Some(script_dir.join("compact.ps1"));
    let prepared = prepare_vhdx_script(&opts).unwrap();
    assert!(Path::new(&prepared.script_path).is_absolute());
    assert_eq!(prepared.script_sha256.len(), 64);
    assert!(
        prepared.run_command.contains("-File '")
            && prepared.run_command.contains("O''Brien $scripts"),
        "{}",
        prepared.run_command
    );
    assert!(!prepared.run_command.contains("-File \""));
    let bytes = fs::read(&prepared.script_path).unwrap();
    assert_eq!(&bytes[..3], b"\xef\xbb\xbf", "UTF-8 BOM on disk");
    // Audit detail: exact files + the same hash that was printed.
    let store = HistoryStore::open(&out.path().join("history.db")).unwrap();
    let rows = store.list_audit(10).unwrap();
    let detail = rows[0].detail_json.as_deref().unwrap();
    assert!(detail.contains(&prepared.script_sha256), "{detail}");
    assert!(detail.contains("docker_data.vhdx"), "{detail}");
    assert!(detail.contains("\"size_bytes\":1000"), "{detail}");
}

#[test]
fn prepare_refuses_smart_quote_script_path_and_broken_link_out() {
    let root = tempfile::tempdir().unwrap();
    write(&root.path().join("docker_data.vhdx"), 1_000);
    let out = tempfile::tempdir().unwrap();
    let mut opts = prepare_opts(root.path(), out.path());
    opts.script_out = Some(out.path().join("curly\u{2019}compact.ps1"));
    let err = prepare_vhdx_script(&opts).unwrap_err();
    assert!(err.contains("curly/smart quote"), "{err}");
    assert!(!out.path().join("curly\u{2019}compact.ps1").exists());
}

#[cfg(unix)]
#[test]
fn prepare_never_overwrites_a_broken_symlink() {
    let root = tempfile::tempdir().unwrap();
    write(&root.path().join("docker_data.vhdx"), 1_000);
    let out = tempfile::tempdir().unwrap();
    let link = out.path().join("compact.ps1");
    std::os::unix::fs::symlink(out.path().join("nowhere.ps1"), &link).unwrap();
    let err = prepare_vhdx_script(&prepare_opts(root.path(), out.path())).unwrap_err();
    assert!(err.contains("never overwrites"), "{err}");
    // The link itself is untouched.
    assert!(fs::symlink_metadata(&link)
        .unwrap()
        .file_type()
        .is_symlink());
}
