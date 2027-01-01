//! Phase 2 acceptance: one discovery pass over a fixture dev yard
//! produces a single Item list with correct category totals.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use tidyard_core::config::OsKind;
use tidyard_core::{
    discover, items_from_docker, known_locations, load_config, scan, Category, Config,
    DiscoveryOptions, ScanOptions, Verdict,
};

fn write(path: &Path, bytes: usize) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, vec![b'x'; bytes]).unwrap();
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.email=test@example.com", "-c", "user.name=Test"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Fixture home:
///   projects/proj-a (git repo: src + node_modules 10_000 + target 5_000)
///   projects/proj-b (node_modules 3_000 + file 100)
///   .claude (2_000) · .cache/uv (4_000) · .cache/ms-playwright (6_000)
///   .npm (1_000) · .cache/act (7_000)
fn fixture_home() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let proj_a = h.join("projects/proj-a");
    write(&proj_a.join("src/main.rs"), 200);
    write(&proj_a.join("node_modules/dep/index.js"), 10_000);
    write(&proj_a.join("target/debug/app"), 5_000);
    git(&proj_a, &["init", "-b", "main"]);
    git(&proj_a, &["add", "src/main.rs"]);
    git(&proj_a, &["commit", "-m", "init"]);

    write(&h.join("projects/proj-b/node_modules/dep/index.js"), 3_000);
    write(&h.join("projects/proj-b/readme.md"), 100);
    write(&h.join(".claude/projects/session.jsonl"), 2_000);
    write(&h.join(".cache/uv/pkg.whl"), 4_000);
    write(&h.join(".cache/ms-playwright/chromium/chrome"), 6_000);
    write(&h.join(".npm/_cacache/blob"), 1_000);
    write(&h.join(".cache/act/image.tar"), 7_000);
    home
}

fn options(home: &Path, roots: Vec<PathBuf>) -> DiscoveryOptions {
    let config = Config {
        roots,
        ..Default::default()
    };
    DiscoveryOptions {
        home: home.to_path_buf(),
        os: OsKind::Linux,
        config,
        include_docker: false,
        docker_top_n: 20,
        process_snapshot: Some(Ok(tidyard_core::ProcessSnapshot::complete(Vec::new()))),
    }
}

#[test]
fn fixture_yard_single_item_list_correct_totals() {
    let home = fixture_home();
    let report = discover(&options(home.path(), vec![home.path().join("projects")]));

    assert!(report.errors.is_empty(), "errors: {:?}", report.errors);

    let total = |cat: Category| {
        report
            .category_totals
            .iter()
            .find(|t| t.category == cat)
            .unwrap_or_else(|| panic!("missing category {cat:?} in {:?}", report.category_totals))
    };
    // Apparent bytes are exact fixture sizes.
    assert_eq!(total(Category::NodeModules).apparent_bytes, 13_000);
    assert_eq!(total(Category::NodeModules).items, 2);
    assert_eq!(total(Category::RustTarget).apparent_bytes, 5_000);
    assert_eq!(total(Category::AgentState).apparent_bytes, 2_000);
    assert_eq!(total(Category::PackageCache).apparent_bytes, 11_000); // uv+playwright+npm
    assert_eq!(total(Category::LocalCiCache).apparent_bytes, 7_000);
    assert!(total(Category::Git).apparent_bytes > 0);

    // Grand totals = sum of leaf category totals (no double-counting,
    // worktree container excluded).
    let cat_apparent: u64 = report
        .category_totals
        .iter()
        .map(|t| t.apparent_bytes)
        .sum();
    let cat_allocated: u64 = report
        .category_totals
        .iter()
        .map(|t| t.allocated_bytes)
        .sum();
    assert_eq!(report.totals.apparent_bytes, cat_apparent);
    assert_eq!(report.totals.allocated_bytes, cat_allocated);

    // Worktree item present, classified, container (not in totals).
    let wt: Vec<_> = report
        .items
        .iter()
        .filter(|i| i.category == Category::Worktree)
        .collect();
    assert_eq!(wt.len(), 1);
    assert_eq!(wt[0].verdict, Verdict::KeepActive); // main worktree
    assert!(!wt[0].counts_toward_totals);
    assert_eq!(wt[0].project.as_deref(), Some("proj-a"));

    // Agent hint + project hints.
    let claude = report
        .items
        .iter()
        .find(|i| i.category == Category::AgentState)
        .unwrap();
    assert_eq!(claude.agent.as_deref(), Some("claude"));
    assert!(report
        .items
        .iter()
        .any(|i| i.category == Category::NodeModules && i.project.as_deref() == Some("proj-b")));

    // Nothing filesystem-side is REMOVE before Phase 3 classification
    // (process check may only push toward KEEP).
    assert!(report
        .items
        .iter()
        .all(|i| i.verdict != Verdict::Remove || i.category == Category::Worktree));
    assert_eq!(report.totals.reclaimable_bytes, 0);

    // JSON shape for GUI/CLI.
    let json = serde_json::to_value(&report).unwrap();
    assert!(json["items"].as_array().unwrap().len() >= 8);
    assert!(json["category_totals"].is_array());
}

#[test]
fn overlapping_known_location_not_double_counted() {
    let home = fixture_home();
    // Root = whole home: .claude is inside it, known-location pass must skip.
    let report = discover(&options(home.path(), vec![home.path().to_path_buf()]));
    let agent: Vec<_> = report
        .items
        .iter()
        .filter(|i| i.category == Category::AgentState)
        .collect();
    assert_eq!(agent.len(), 1, "agent items: {agent:?}");
    assert_eq!(agent[0].apparent_bytes, 2_000);
    assert!(report.notes.iter().any(|n| n.contains("already covered")));
}

#[test]
fn missing_root_is_error_not_failure_and_defaults_work() {
    let home = fixture_home();
    let report = discover(&options(home.path(), vec![home.path().join("nope")]));
    assert_eq!(report.errors.len(), 1);
    assert!(report.errors[0].contains("configured root missing"));
    // Known locations still discovered with zero other config.
    assert!(report.totals.apparent_bytes >= 20_000);
}

#[test]
fn known_locations_per_os() {
    let win = known_locations(Path::new("C:\\Users\\dev"), OsKind::Windows);
    let text: Vec<String> = win.iter().map(|l| l.path.display().to_string()).collect();
    assert!(text
        .iter()
        .any(|p| p.contains("AppData") && p.contains("ms-playwright")));
    assert!(text.iter().any(|p| p.ends_with(".claude")));
    let mac = known_locations(Path::new("/Users/dev"), OsKind::MacOs);
    assert!(mac.iter().any(|l| l
        .path
        .display()
        .to_string()
        .replace('\\', "/")
        .contains("Library/Caches/ms-playwright")));
    let linux = known_locations(Path::new("/home/dev"), OsKind::Linux);
    assert!(linux.iter().any(|l| l
        .path
        .display()
        .to_string()
        .replace('\\', "/")
        .ends_with("/.cache/uv")));
}

#[test]
fn config_file_loading() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");
    fs::write(
        &file,
        "roots = [\"~/projects\"]\nmin_age_days = 14\nstay_on_device = true\n[categories]\ndocker = false\n",
    )
    .unwrap();
    let (cfg, _) = load_config(Some(&file)).unwrap();
    assert_eq!(cfg.min_age_days, 14);
    assert!(cfg.stay_on_device);
    assert!(!cfg.categories.docker);

    // Explicit missing file and invalid file are clear errors.
    assert!(load_config(Some(&dir.path().join("missing.toml"))).is_err());
    fs::write(&file, "roots = [").unwrap();
    let err = load_config(Some(&file)).unwrap_err();
    assert!(err.to_string().contains("invalid config"));
}

#[test]
fn docker_items_carry_verdicts() {
    use tidyard_core::docker::{DaemonInfo, DockerReport, ImageItem, TypeTotals, VolumeItem};
    let report = DockerReport {
        endpoint: "unix:///var/run/docker.sock".into(),
        daemon: DaemonInfo::default(),
        images: TypeTotals::default(),
        containers: TypeTotals::default(),
        volumes: TypeTotals::default(),
        build_cache: TypeTotals::default(),
        top_images: vec![ImageItem {
            id: "sha256:abc".into(),
            tags: vec![],
            repo_digests: vec![],
            dangling: true,
            created_unix: 0,
            size_bytes: 1_000,
            shared_bytes: 400,
            unique_bytes: 600,
            containers: Some(0),
            verdict: Verdict::Remove,
            reason: "dangling".into(),
        }],
        top_containers: vec![],
        top_volumes: vec![VolumeItem {
            name: "db-data".into(),
            driver: "local".into(),
            mountpoint: "/var/lib/docker/volumes/db-data".into(),
            labels: Default::default(),
            anonymous_label: false,
            anonymous: false,
            size_bytes: Some(5_000),
            ref_count: Some(0),
            verdict: Verdict::NeedsDecision,
            reason: "named volume".into(),
        }],
        top_build_cache: vec![],
        caveats: vec![],
        elapsed_ms: 1,
    };
    let items = items_from_docker(&report);
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].verdict, Verdict::Remove);
    assert_eq!(items[0].reclaimable_bytes, Some(600));
    assert!(items[0].reclaimable_is_estimate);
    // Named volume never reclaimable.
    assert_eq!(items[1].verdict, Verdict::NeedsDecision);
    assert_eq!(items[1].reclaimable_bytes, None);
    assert!(items[1].fs_path().is_none());
}

#[test]
fn stay_on_device_scan_still_works() {
    let home = fixture_home();
    let report = scan(
        &home.path().join("projects/proj-b"),
        &ScanOptions {
            top_n: 20,
            threads: 0,
            stay_on_device: true,
            include_top_files: true,
        },
    )
    .unwrap();
    assert_eq!(report.totals.apparent_bytes, 3_100);
}

#[test]
fn windows_vhdx_note_has_no_stretched_spaces() {
    // Phase C: the note literal carried runs of spaces from source
    // wrapping, visible verbatim in plan output on Windows.
    let home = tempfile::tempdir().unwrap();
    let mut opts = options(home.path(), vec![]);
    opts.os = OsKind::Windows;
    let report = discover(&opts);
    let note = report
        .notes
        .iter()
        .find(|n| n.contains("vhdx"))
        .expect("windows discovery emits vhdx note");
    assert!(!note.contains("  "), "stretched spaces in note: {note:?}");
    assert!(note.contains("does not shrink"));
}

#[test]
fn phase7_session_activity_attached_and_d7_gates_verdict() {
    // Old build dir (dir backdated) + fresh matched Claude
    // session + fresh global Codex session.
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let project = h.join("projects/old");
    write(&project.join("node_modules/dep/index.js"), 5_000);
    let backdate = |path: &Path| {
        let epoch = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            - 90 * 86_400;
        let out = Command::new("touch")
            .args(["-d", &format!("@{epoch}")])
            .arg(path)
            .output()
            .unwrap();
        assert!(out.status.success());
    };
    backdate(&project.join("node_modules/dep/index.js"));
    backdate(&project.join("node_modules"));
    let encoded: String = project
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    write(
        &h.join(".claude/projects").join(&encoded).join("s.jsonl"),
        100,
    );
    write(&h.join(".codex/sessions/2027/01/01/r.jsonl"), 100);

    let run = |d7: bool| {
        let mut opts = options(h, vec![h.join("projects")]);
        opts.config.recent_activity_blocks_remove = d7;
        discover(&opts)
    };
    // D7 off: Safe, with plain recent-activity reason; global
    // Codex note present and verdict-neutral.
    let report = run(false);
    let nm = report
        .items
        .iter()
        .find(|i| i.category == Category::NodeModules)
        .unwrap();
    assert_eq!(nm.verdict, Verdict::Remove, "{nm:?}");
    assert_eq!(nm.agent_session_agent.as_deref(), Some("claude"));
    assert!(nm
        .reasons
        .iter()
        .any(|r| r.contains("Claude was active in this project")));
    assert!(report
        .notes
        .iter()
        .any(|n| n.contains("Codex was active") && n.contains("changes no verdict")));
    // D7 on: same yard, Check first.
    let report = run(true);
    let nm = report
        .items
        .iter()
        .find(|i| i.category == Category::NodeModules)
        .unwrap();
    assert_eq!(nm.verdict, Verdict::NeedsDecision, "{nm:?}");
    assert_eq!(nm.reclaimable_bytes, None);
}
