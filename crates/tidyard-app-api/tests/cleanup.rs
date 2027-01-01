//! Phase 5 acceptance: GUI cleanup commands end-to-end on a
//! fixture yard — scan review info → ticked execute (re-preview
//! binding) → Cleaned items → put back / delete now → plain audit
//! history. Consent refusals (Docker / extra copies / delete-now
//! without their separate confirms, Check-first with D5 off)
//! touch nothing. Fixture home only.

#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::{SystemTime, UNIX_EPOCH};
use tidyard_app_api::{
    delete_cleaned_item_now, execute_cleanup, get_audit_history, list_cleaned_items,
    restore_cleaned_item, run_scan, AppContext, CleanupRequest, ScanRequest,
};
use tidyard_core::{preview_clean, Config, DockerEndpoint, OsKind};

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
    _tmp: tempfile::TempDir,
    home: PathBuf,
    ctx: AppContext,
    node_modules: PathBuf,
}

fn fixture() -> Fixture {
    // Debug-build test seam: pin a complete process snapshot so
    // the old node_modules is provably Safe on any host.
    std::env::set_var("TIDYARD_TEST_PROCESS_SNAPSHOT", "complete");
    std::env::remove_var("TIDYARD_NO_CLEAN");
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let node_modules = home.join("projects/old/node_modules");
    write(&node_modules.join("dep/index.js"), 5_000);
    write(&home.join(".claude/projects/session.jsonl"), 2_000);
    backdate(&node_modules, 90);
    backdate(&home.join(".claude"), 90);
    fs::create_dir_all(&home).unwrap();
    let config = Config {
        roots: vec![home.join("projects")],
        quarantine_dir: Some(home.join("quarantine")),
        ..Config::default()
    };
    let config_path = home.join("config.toml");
    fs::write(&config_path, tidyard_core::config_to_toml(&config).unwrap()).unwrap();
    let ctx = AppContext {
        home: home.clone(),
        os: OsKind::Linux,
        config_path: Some(config_path),
        history_path: Some(home.join("history.db")),
        // Unreachable Docker: the Docker group must skip plainly
        // without blocking the filesystem group.
        docker_endpoint: Some(DockerEndpoint::Unix(
            home.join("no-docker.sock").display().to_string(),
        )),
        vhdx_roots: Vec::new(),
        update_api_url: None,
        autostart_exe: None,
        schedule_status_override: None,
    };
    Fixture {
        _tmp: tmp,
        home,
        ctx,
        node_modules,
    }
}

fn safe_id(f: &Fixture) -> String {
    let scan = run_scan(
        &f.ctx,
        &ScanRequest {
            include_docker: false,
            record_history: true,
        },
        &|_| {},
        &AtomicBool::new(false),
    )
    .unwrap();
    // Review-screen facts: retention default, D5 off, nothing
    // Check-first offered (agent history is never offered).
    assert_eq!(scan.cleanup.retention_days, 14);
    assert!(scan.cleanup.reclaim_enabled);
    assert!(!scan.cleanup.allow_check_first_quarantine);
    assert!(scan.cleanup.check_first_offered_ids.is_empty());
    let action = scan
        .plan
        .actions
        .iter()
        .find(|a| a.action_kind == "quarantine_move")
        .expect("one Safe filesystem action");
    // Parity: core preview of the same plan agrees it would clean.
    let config = Config {
        roots: vec![f.home.join("projects")],
        quarantine_dir: Some(f.home.join("quarantine")),
        ..Config::default()
    };
    let preview = preview_clean(&scan.plan.actions, &config);
    assert_eq!(preview.totals.would_quarantine, 1);
    action.item_id.clone()
}

#[test]
fn cleanup_execute_list_restore_history_round_trip() {
    let f = fixture();
    let id = safe_id(&f);

    // D4: Docker ticked without the separate irreversible confirm
    // is refused before anything is touched.
    let err = execute_cleanup(
        &f.ctx,
        &CleanupRequest {
            filesystem_ids: vec![id.clone()],
            docker_ids: vec!["docker:image:abc".to_string()],
            docker_irreversible_confirmed: false,
            ..CleanupRequest::default()
        },
        &|_| {},
        &AtomicBool::new(false),
    )
    .unwrap_err();
    assert!(err.contains("cannot be put back"), "{err}");
    assert!(f.node_modules.exists());

    // Extra copies ticked without their separate confirm are
    // refused before anything is touched, filesystem included.
    let err = execute_cleanup(
        &f.ctx,
        &CleanupRequest {
            filesystem_ids: vec![id.clone()],
            worktree_ids: vec!["worktree:/no/such/copy".to_string()],
            worktree_irreversible_confirmed: false,
            ..CleanupRequest::default()
        },
        &|_| {},
        &AtomicBool::new(false),
    )
    .unwrap_err();
    assert!(err.contains("separate confirm"), "{err}");
    assert!(f.node_modules.exists());

    // D5 off: Check-first ticked is refused, nothing touched.
    let err = execute_cleanup(
        &f.ctx,
        &CleanupRequest {
            check_first_ids: vec![format!("fs:{}", f.home.join(".claude").display())],
            ..CleanupRequest::default()
        },
        &|_| {},
        &AtomicBool::new(false),
    )
    .unwrap_err();
    assert!(err.contains("Check-first"), "{err}");
    assert!(f.home.join(".claude/projects/session.jsonl").exists());

    // Execute: Safe item + a stale unknown id + confirmed Docker
    // id with Docker unreachable. Filesystem cleans; the rest are
    // reported plainly as not cleaned.
    let stages = std::sync::Mutex::new(Vec::new());
    let response = execute_cleanup(
        &f.ctx,
        &CleanupRequest {
            filesystem_ids: vec![id.clone(), "fs:/no/such/place/node_modules".to_string()],
            docker_ids: vec!["docker:image:abc".to_string()],
            docker_irreversible_confirmed: true,
            ..CleanupRequest::default()
        },
        &|stage| stages.lock().unwrap().push(stage.to_string()),
        &AtomicBool::new(false),
    )
    .unwrap();
    assert!(!f.node_modules.exists(), "quarantined");
    assert!(f.home.join(".claude/projects/session.jsonl").exists());
    assert_eq!(response.summary.cleaned_count, 1);
    assert!(response.summary.reversible_bytes > 0);
    assert_eq!(response.summary.irreversible_est_bytes, 0);
    assert!(response
        .not_cleaned
        .iter()
        .any(|n| n.group == "filesystem" && n.status == "missing"));
    assert!(response
        .not_cleaned
        .iter()
        .any(|n| n.group == "docker" && n.plain_reason.contains("Docker could not be reached")));
    let fs_report = response.filesystem.expect("filesystem report");
    assert_eq!(fs_report.totals.quarantined, 1);
    assert_eq!(fs_report.totals.freed_now_bytes, 0);
    assert!(stages
        .into_inner()
        .unwrap()
        .contains(&"cleaning-files".to_string()));

    // Cleaned items: one entry, put-back window in the future.
    let cleaned = list_cleaned_items(&f.ctx).unwrap();
    assert_eq!(cleaned.items.len(), 1);
    assert_eq!(cleaned.retention_days, 14);
    let item = &cleaned.items[0];
    assert!(item.expires_at_unix > cleaned.now_unix);
    assert_eq!(item.original_path, f.node_modules);
    let uid = item.uid.clone();

    // Put back: bytes return, list empties.
    let restored = restore_cleaned_item(&f.ctx, &uid, false, false).unwrap();
    assert_eq!(restored.status, "restored", "{restored:?}");
    assert_eq!(
        fs::read(f.node_modules.join("dep/index.js")).unwrap().len(),
        5_000
    );
    assert!(list_cleaned_items(&f.ctx).unwrap().items.is_empty());

    // Plain history: clean + restore visible; audit-preflight
    // bookkeeping marked technical-only, not dropped.
    let history = get_audit_history(&f.ctx, 100).unwrap();
    assert!(history
        .entries
        .iter()
        .any(|e| !e.technical_only && e.plain_title.contains("Cleaned")));
    assert!(history
        .entries
        .iter()
        .any(|e| !e.technical_only && e.plain_title.contains("Put back")));
    assert!(history.entries.iter().any(|e| e.technical_only));
    assert_eq!(history.total as usize, history.entries.len());
    assert!(!history.has_more);

    // Capped history discloses the cap; limit 0 exports every row.
    let capped = get_audit_history(&f.ctx, 2).unwrap();
    assert_eq!(capped.entries.len(), 2);
    assert!(capped.total > 2);
    assert!(capped.has_more);
    let full = get_audit_history(&f.ctx, 0).unwrap();
    assert_eq!(full.entries.len() as u64, full.total);
    assert!(!full.has_more);
}

#[test]
fn restore_conflict_keep_both_and_delete_now() {
    let f = fixture();
    let id = safe_id(&f);
    let response = execute_cleanup(
        &f.ctx,
        &CleanupRequest {
            filesystem_ids: vec![id],
            ..CleanupRequest::default()
        },
        &|_| {},
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(response.summary.cleaned_count, 1);
    let uid = list_cleaned_items(&f.ctx).unwrap().items[0].uid.clone();

    // Something new at the original place: restore refuses to
    // overwrite and reports a structured conflict.
    write(&f.node_modules.join("new.txt"), 10);
    let conflict = restore_cleaned_item(&f.ctx, &uid, false, false).unwrap();
    assert_eq!(conflict.status, "conflict", "{conflict:?}");
    assert!(f.node_modules.join("new.txt").exists());
    assert_eq!(list_cleaned_items(&f.ctx).unwrap().items.len(), 1);

    // Keep both: restored beside the new one, and the message
    // says where it went instead of claiming the original place.
    let restored = restore_cleaned_item(&f.ctx, &uid, true, false).unwrap();
    assert_eq!(restored.status, "restored", "{restored:?}");
    assert!(restored.kept_both, "{restored:?}");
    assert!(
        restored.plain_message.contains("beside the new one"),
        "{}",
        restored.plain_message
    );
    assert!(
        restored
            .plain_message
            .contains(restored.restored_to.as_deref().unwrap()),
        "{}",
        restored.plain_message
    );
    let restored_to = PathBuf::from(restored.restored_to.unwrap());
    assert_ne!(restored_to, f.node_modules);
    assert_eq!(
        fs::read(restored_to.join("dep/index.js")).unwrap().len(),
        5_000
    );
    assert!(f.node_modules.join("new.txt").exists());

    // Delete now: clean again, then purge the cleaned item.
    backdate(&restored_to, 90);
    // The restored copy sits beside the original inside the
    // project; rename it back over a fresh Safe shape is complex,
    // so instead delete-now is exercised on a fresh clean of the
    // original-shaped tree: remove the new placeholder, move the
    // restored copy back, backdate, clean, delete now.
    fs::remove_dir_all(&f.node_modules).unwrap();
    fs::rename(&restored_to, &f.node_modules).unwrap();
    backdate(&f.node_modules, 90);
    let id = safe_id(&f);
    let response = execute_cleanup(
        &f.ctx,
        &CleanupRequest {
            filesystem_ids: vec![id],
            ..CleanupRequest::default()
        },
        &|_| {},
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(response.summary.cleaned_count, 1);
    let uid = list_cleaned_items(&f.ctx).unwrap().items[0].uid.clone();
    // Delete-now without its separate confirm refuses, item stays.
    let err = delete_cleaned_item_now(&f.ctx, &uid, false).unwrap_err();
    assert!(err.contains("separate confirm"), "{err}");
    assert_eq!(list_cleaned_items(&f.ctx).unwrap().items.len(), 1);
    let deleted = delete_cleaned_item_now(&f.ctx, &uid, true).unwrap();
    assert!(!deleted.payload_damaged && !deleted.payload_missing);
    assert_eq!(deleted.status, "deleted", "{deleted:?}");
    assert!(list_cleaned_items(&f.ctx).unwrap().items.is_empty());
    assert!(!f.node_modules.exists());
    let history = get_audit_history(&f.ctx, 100).unwrap();
    assert!(history
        .entries
        .iter()
        .any(|e| !e.technical_only && e.plain_title.contains("Deleted for good")));
    assert!(
        history
            .entries
            .iter()
            .any(|e| e.plain_title.contains("beside the new one")),
        "keep-both restore must not read as put back where it came from"
    );
}
