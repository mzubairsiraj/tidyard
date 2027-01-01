//! Phase 3 acceptance: fixture yard → classified verdicts → dry-run plan
//! with expected actions and estimated bytes. Read-only throughout.

use std::fs;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::Command;
#[cfg(unix)]
use std::time::{SystemTime, UNIX_EPOCH};
use tidyard_core::config::OsKind;
use tidyard_core::{build_plan, discover, Config, DiscoveryOptions};
#[cfg(unix)]
use tidyard_core::{Category, Verdict};

fn write(path: &Path, bytes: usize) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, vec![b'x'; bytes]).unwrap();
}

#[cfg(unix)]
fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.email=test@example.com", "-c", "user.name=Test"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}");
}

/// Backdate a directory's mtime (the classifier's last-used hint).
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
    assert!(out.status.success(), "touch {path:?}");
}

/// Fixture home:
///   projects/old-proj/node_modules (90d old)     -> REMOVE
///   projects/old-proj/target (90d old)           -> REMOVE
///   projects/active (git main) + node_modules    -> KEEP (owner main)
///   .cache/uv (90d)                              -> REMOVE
///   .cache/act (90d)                             -> REMOVE
///   .claude (90d)                                -> NEEDS (never REMOVE)
///   .npm (fresh)                                 -> KEEP (recent cache)
#[cfg(unix)]
fn fixture_home() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    write(
        &h.join("projects/old-proj/node_modules/dep/index.js"),
        10_000,
    );
    write(&h.join("projects/old-proj/target/debug/app"), 8_000);
    write(&h.join("projects/old-proj/src/main.rs"), 100);

    let active = h.join("projects/active");
    write(&active.join("src/main.rs"), 100);
    write(&active.join("node_modules/dep/index.js"), 6_000);
    git(&active, &["init", "-b", "main"]);
    git(&active, &["add", "src/main.rs"]);
    git(&active, &["commit", "-m", "init"]);

    write(&h.join(".cache/uv/pkg.whl"), 4_000);
    write(&h.join(".cache/act/image.tar"), 7_000);
    write(&h.join(".claude/projects/session.jsonl"), 2_000);
    write(&h.join(".npm/_cacache/blob"), 1_000);

    backdate(&h.join("projects/old-proj/node_modules"), 90);
    backdate(&h.join("projects/old-proj/target"), 90);
    backdate(&h.join(".cache/uv"), 90);
    backdate(&h.join(".cache/act"), 90);
    backdate(&h.join(".claude"), 90);
    home
}

fn options(home: &Path) -> DiscoveryOptions {
    DiscoveryOptions {
        home: home.to_path_buf(),
        os: OsKind::Linux,
        config: Config {
            roots: vec![home.join("projects")],
            ..Default::default()
        },
        include_docker: false,
        docker_top_n: 20,
        process_snapshot: Some(Ok(tidyard_core::ProcessSnapshot::complete(Vec::new()))),
    }
}

#[cfg(unix)]
#[test]
fn fixture_yard_verdicts_and_plan() {
    let home = fixture_home();
    let report = discover(&options(home.path()));
    assert!(report.errors.is_empty(), "errors: {:?}", report.errors);

    let verdict_of = |needle: &str| {
        report
            .items
            .iter()
            .find(|i| i.path_or_ref.contains(needle))
            .unwrap_or_else(|| panic!("no item containing {needle}: {:?}", report.items))
            .verdict
    };
    assert_eq!(verdict_of("old-proj/node_modules"), Verdict::Remove);
    assert_eq!(verdict_of("old-proj/target"), Verdict::Remove);
    assert_eq!(verdict_of("active/node_modules"), Verdict::KeepActive);
    assert_eq!(verdict_of(".cache/uv"), Verdict::Remove);
    assert_eq!(verdict_of(".cache/act"), Verdict::Remove);
    assert_eq!(verdict_of(".claude"), Verdict::NeedsDecision);
    assert_eq!(verdict_of(".npm"), Verdict::KeepActive);

    // Every item carries reasons + evidence; reclaimable only on REMOVE.
    for item in &report.items {
        assert!(!item.reasons.is_empty(), "no reasons: {item:?}");
        assert!(!item.evidence.is_empty(), "no evidence: {item:?}");
        if item.verdict == Verdict::Remove {
            assert_eq!(item.reclaimable_bytes, Some(item.allocated_bytes));
            assert!(item.reclaimable_is_estimate);
        } else {
            assert_eq!(item.reclaimable_bytes, None, "{item:?}");
        }
    }

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let plan = build_plan(&report.items, now);
    assert!(plan.dry_run);
    // 4 REMOVE leaf items, none covered by an ancestor action.
    assert_eq!(plan.totals.actions, 4, "actions: {:?}", plan.actions);
    assert_eq!(plan.totals.covered_items, 0);
    let expected_est: u64 = report
        .items
        .iter()
        .filter(|i| i.verdict == Verdict::Remove)
        .map(|i| i.reclaimable_bytes.unwrap())
        .sum();
    assert_eq!(plan.totals.est_bytes, expected_est);
    assert!(plan.totals.est_bytes > 0);
    assert_eq!(report.totals.reclaimable_bytes, expected_est);

    // Safest first: caches (uv, act) before build dirs (node_modules, target).
    let cats: Vec<Category> = plan.actions.iter().map(|a| a.category).collect();
    assert!(cats[..2]
        .iter()
        .all(|c| matches!(c, Category::PackageCache | Category::LocalCiCache)));
    assert!(cats[2..]
        .iter()
        .all(|c| matches!(c, Category::NodeModules | Category::RustTarget)));
    // Agent state and the active project's deps are never planned.
    assert!(plan
        .actions
        .iter()
        .all(|a| !a.path_or_ref.contains(".claude") && !a.path_or_ref.contains("active")));
    assert!(plan
        .actions
        .iter()
        .all(|a| a.command.contains("quarantine move") && !a.command.contains("rm -rf \"")));

    // JSON shape for CLI/GUI.
    let json = serde_json::to_value(&plan).unwrap();
    assert_eq!(json["dry_run"], true);
    assert_eq!(json["actions"].as_array().unwrap().len(), 4);
    assert!(json["totals"]["by_verdict"].is_array());
    assert!(json["actions"][0]["command"].is_string());
}

#[test]
fn plan_with_no_remove_items_is_empty_not_error() {
    let home = tempfile::tempdir().unwrap();
    let h: PathBuf = home.path().to_path_buf();
    write(&h.join("projects/p/node_modules/dep/index.js"), 100);
    let report = discover(&options(&h));
    let plan = build_plan(&report.items, 0);
    // Fresh node_modules is recent => KEEP; nothing planned.
    assert_eq!(plan.totals.actions, 0);
    assert_eq!(plan.totals.est_bytes, 0);
}
