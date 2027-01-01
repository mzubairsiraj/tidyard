//! Phase 6 acceptance: GUI command layer numbers == CLI numbers.
//!
//! The CLI `plan` flow is: load_config → discover(DiscoveryOptions) →
//! build_plan. The GUI command layer (`run_scan`) must produce identical
//! totals, verdicts and plan actions on the same fixture yard.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use tidyard_app_api::{get_config, get_report, run_scan, save_config, AppContext, ScanRequest};
use tidyard_core::{build_plan, discover, Config, DiscoveryOptions, OsKind};

fn write(path: &Path, bytes: usize) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, vec![b'x'; bytes]).unwrap();
}

/// Fixture yard: two projects (one with node_modules+target), agent state
/// and a package cache under a fake home. Returns (home, yard).
fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let yard = tmp.path().join("yard");
    write(&yard.join("alpha/node_modules/pkg/index.js"), 5_000);
    write(&yard.join("alpha/node_modules/pkg/data.bin"), 8_000);
    write(&yard.join("alpha/src/main.rs"), 1_000);
    write(&yard.join("beta/target/debug/app"), 5_000);
    write(&yard.join("beta/Cargo.toml"), 200);
    write(&home.join(".claude/projects/session.jsonl"), 2_000);
    write(&home.join(".npm/_cacache/blob"), 11_000);
    (tmp, home, yard)
}

fn context(home: &Path, config_path: &Path) -> AppContext {
    AppContext {
        home: home.to_path_buf(),
        os: OsKind::Linux,
        config_path: Some(config_path.to_path_buf()),
        history_path: Some(home.join("history.db")),
        docker_endpoint: None,
        vhdx_roots: Vec::new(),
        update_api_url: None,
        autostart_exe: None,
        schedule_status_override: None,
    }
}

#[test]
fn gui_scan_matches_cli_flow_on_fixture_yard() {
    let (_tmp, home, yard) = fixture();
    let config_path = home.join("config.toml");
    let config = Config {
        roots: vec![yard.clone()],
        ..Config::default()
    };
    fs::create_dir_all(&home).unwrap();
    fs::write(&config_path, tidyard_core::config_to_toml(&config).unwrap()).unwrap();

    // CLI flow (mirrors crates/tidyard-cli plan command).
    let cli_discovery = discover(&DiscoveryOptions {
        home: home.clone(),
        os: OsKind::Linux,
        config: config.clone(),
        include_docker: false,
        docker_top_n: 50,
        process_snapshot: None,
    });
    let cli_plan = build_plan(&cli_discovery.items, 1_700_000_000);

    // GUI command layer.
    let ctx = context(&home, &config_path);
    let stages = std::sync::Mutex::new(Vec::new());
    let gui = run_scan(
        &ctx,
        &ScanRequest {
            include_docker: false,
            record_history: true,
        },
        &|stage| stages.lock().unwrap().push(stage.to_string()),
        &AtomicBool::new(false),
    )
    .unwrap();

    // Totals identical.
    assert_eq!(gui.discovery.totals.items, cli_discovery.totals.items);
    assert_eq!(
        gui.discovery.totals.apparent_bytes,
        cli_discovery.totals.apparent_bytes
    );
    assert_eq!(
        gui.discovery.totals.allocated_bytes,
        cli_discovery.totals.allocated_bytes
    );
    assert_eq!(
        gui.discovery.totals.reclaimable_bytes,
        cli_discovery.totals.reclaimable_bytes
    );
    assert!(gui.discovery.totals.apparent_bytes >= 32_200);

    // Category totals identical.
    let cats = |r: &tidyard_core::DiscoveryReport| {
        r.category_totals
            .iter()
            .map(|c| {
                (
                    c.label.clone(),
                    c.items,
                    c.apparent_bytes,
                    c.allocated_bytes,
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(cats(&gui.discovery), cats(&cli_discovery));

    // Per-item verdicts identical (by id).
    let verdicts = |items: &[tidyard_core::Item]| {
        items
            .iter()
            .map(|i| (i.id.clone(), i.verdict.label().to_string()))
            .collect::<BTreeMap<_, _>>()
    };
    assert_eq!(
        verdicts(&gui.discovery.items),
        verdicts(&cli_discovery.items)
    );

    // Plan identical (actions + estimates; generated_at differs by design).
    assert_eq!(gui.plan.totals.actions, cli_plan.totals.actions);
    assert_eq!(gui.plan.totals.est_bytes, cli_plan.totals.est_bytes);
    let actions = |p: &tidyard_core::Plan| {
        p.actions
            .iter()
            .map(|a| (a.item_id.clone(), a.est_bytes, a.command.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(actions(&gui.plan), actions(&cli_plan));
    assert!(gui.plan.dry_run);

    // Progress stages + history recorded + report present.
    assert_eq!(
        stages.into_inner().unwrap(),
        vec![
            "loading-config",
            "discovering",
            "planning",
            "recording-history",
            "done"
        ]
    );
    let report = gui.report.expect("history report after scan");
    assert_eq!(report.scan_count, 1);
    assert!(gui.history_warning.is_none(), "{:?}", gui.history_warning);

    // Second scan: diff vs previous exists and is zero-growth.
    let gui2 = run_scan(
        &ctx,
        &ScanRequest {
            include_docker: false,
            record_history: true,
        },
        &|_| {},
        &AtomicBool::new(false),
    )
    .unwrap();
    let diff = gui2.report.unwrap().diff.expect("diff on second scan");
    assert_eq!(diff.delta_allocated_bytes, 0);

    // get_report command agrees.
    let report = get_report(&ctx, "project").unwrap();
    assert_eq!(report.scan_count, 2);
    assert!(get_report(&ctx, "bogus").is_err());
}

#[test]
fn config_save_load_round_trip_and_validation() {
    let (_tmp, home, yard) = fixture();
    fs::create_dir_all(&home).unwrap();
    let config_path = home.join("nested/config.toml");
    let ctx = context(&home, &config_path);

    let before = get_config(&ctx).unwrap();
    assert!(!before.exists);

    let mut config = before.config.clone();
    config.roots = vec![yard];
    config.min_age_days = 14;
    config.reclaimable_budget_bytes = Some(1_000_000);
    config.categories.docker = false;
    let saved = save_config(&ctx, &config).unwrap();
    assert!(saved.exists);
    assert_eq!(saved.config.min_age_days, 14);

    let loaded = get_config(&ctx).unwrap();
    assert!(loaded.exists);
    assert_eq!(loaded.config.roots.len(), 1);
    assert_eq!(loaded.config.reclaimable_budget_bytes, Some(1_000_000));
    assert!(!loaded.config.categories.docker);

    // Invalid values are rejected and the file is untouched.
    let mut bad = loaded.config.clone();
    bad.min_age_days = 999_999;
    assert!(save_config(&ctx, &bad).is_err());
    assert_eq!(get_config(&ctx).unwrap().config.min_age_days, 14);
}
