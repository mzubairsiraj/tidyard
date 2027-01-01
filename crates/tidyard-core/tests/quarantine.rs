//! v0.2 Phase 1 quarantine engine integration tests.
//! All tempdir-based; no real user paths are touched.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use tidyard_core::{
    FaultPoint, HistoryStore, HookPoint, OnConflict, QuarantineEngine, QuarantineError,
    QuarantineOptions, QuarantineRequest, RestoreOptions,
};

const NOW: i64 = 1_800_000_000;

struct Fixture {
    _dir: tempfile::TempDir,
    home: PathBuf,
    root: PathBuf,
    db: PathBuf,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    Fixture {
        root: dir.path().join("quarantine"),
        db: dir.path().join("data").join("history.db"),
        home,
        _dir: dir,
    }
}

fn options(fx: &Fixture) -> QuarantineOptions {
    QuarantineOptions::default()
        .with_now_unix(NOW)
        .with_home_dir(fx.home.clone())
}

fn engine(fx: &Fixture) -> QuarantineEngine {
    engine_with(fx, options(fx))
}

fn engine_with(fx: &Fixture, opts: QuarantineOptions) -> QuarantineEngine {
    let store = HistoryStore::open(&fx.db).unwrap();
    QuarantineEngine::open(fx.root.clone(), store, opts).unwrap()
}

fn request(path: &Path) -> QuarantineRequest {
    QuarantineRequest {
        path: path.to_path_buf(),
        item_id: format!("fs:{}", path.display()),
        category: "node_modules".into(),
        verdict: "REMOVE".into(),
        batch_id: None,
        audit_detail: None,
        pre_move_check: None,
    }
}

/// Recursive snapshot: rel path -> ("dir"|"file:<bytes>"|"link:<target>").
fn snapshot(root: &Path) -> BTreeMap<String, String> {
    fn walk(path: &Path, rel: &str, out: &mut BTreeMap<String, String>) {
        let md = std::fs::symlink_metadata(path).unwrap();
        if md.file_type().is_symlink() {
            let target = std::fs::read_link(path).unwrap();
            out.insert(rel.into(), format!("link:{}", target.display()));
        } else if md.is_dir() {
            out.insert(rel.into(), "dir".into());
            let mut children: Vec<_> = std::fs::read_dir(path)
                .unwrap()
                .map(|c| c.unwrap().path())
                .collect();
            children.sort();
            for child in children {
                let name = child.file_name().unwrap().to_string_lossy().into_owned();
                let child_rel = if rel == "." {
                    name
                } else {
                    format!("{rel}/{name}")
                };
                walk(&child, &child_rel, out);
            }
        } else {
            let bytes = std::fs::read(path).unwrap();
            out.insert(
                rel.into(),
                format!("file:{}", String::from_utf8_lossy(&bytes)),
            );
        }
    }
    let mut out = BTreeMap::new();
    walk(root, ".", &mut out);
    out
}

fn make_tree(home: &Path) -> PathBuf {
    let tree = home.join("project").join("node_modules");
    std::fs::create_dir_all(tree.join("pkg").join("lib")).unwrap();
    std::fs::create_dir_all(tree.join("empty-dir")).unwrap();
    std::fs::write(tree.join("pkg").join("index.js"), b"console.log('hi')\n").unwrap();
    std::fs::write(
        tree.join("pkg").join("lib").join("data.bin"),
        [0u8, 1, 2, 250, 255],
    )
    .unwrap();
    std::fs::write(tree.join("ünïcode-文件.txt"), "unicode name\n").unwrap();
    std::fs::write(tree.join("empty-file"), b"").unwrap();
    tree
}

#[test]
fn round_trip_tree_byte_identical() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let before = snapshot(&tree);
    let mut eng = engine(&fx);
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    assert!(!tree.exists(), "source moved away");
    assert!(item.payload_path.exists());
    assert_eq!(
        item.expires_at_unix,
        NOW + 14 * 86_400,
        "D1 default 14 days"
    );
    assert!(!item.cross_volume);
    let list = eng.list();
    assert_eq!(list.items.len(), 1);
    assert!(list.problems.is_empty(), "{:?}", list.problems);
    assert_eq!(eng.total_bytes(), item.apparent_bytes);

    let restored = eng.restore(&item.uid, RestoreOptions::default()).unwrap();
    assert_eq!(restored.restored_to, tree);
    assert_eq!(snapshot(&tree), before, "byte-identical round trip");
    assert!(eng.list().items.is_empty());
    // DB mirror + audit reflect both operations.
    let rows = eng.store().list_quarantine_rows().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status, "restored");
    let audit = eng.store().list_audit(10).unwrap();
    let actions: Vec<_> = audit
        .iter()
        .map(|a| (a.action.as_str(), a.result.as_deref()))
        .collect();
    assert!(actions.contains(&("quarantine", Some("ok"))));
    assert!(actions.contains(&("restore", Some("ok"))));
}

#[test]
fn round_trip_single_file_and_empty_dir() {
    let fx = fixture();
    let file = fx.home.join("cache.bin");
    std::fs::write(&file, vec![7u8; 100_000]).unwrap();
    let empty = fx.home.join("empty");
    std::fs::create_dir(&empty).unwrap();
    let mut eng = engine(&fx);
    let a = eng.quarantine_item(&request(&file)).unwrap();
    let b = eng.quarantine_item(&request(&empty)).unwrap();
    assert_eq!(a.apparent_bytes, 100_000);
    assert_eq!(b.apparent_bytes, 0);
    eng.restore(&a.uid, RestoreOptions::default()).unwrap();
    eng.restore(&b.uid, RestoreOptions::default()).unwrap();
    assert_eq!(std::fs::read(&file).unwrap().len(), 100_000);
    assert!(empty.is_dir());
}

#[test]
fn cross_volume_simulated_round_trip_with_links() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    // Hardlink within the tree + symlink to outside + symlink inside.
    let original = tree.join("pkg").join("index.js");
    std::fs::hard_link(&original, tree.join("pkg").join("index-copy.js")).unwrap();
    let outside = fx.home.join("outside.txt");
    std::fs::write(&outside, b"outside data").unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, tree.join("outside-link")).unwrap();
        std::os::unix::fs::symlink("pkg/index.js", tree.join("inside-link")).unwrap();
    }
    let before = snapshot(&tree);
    let mut opts = options(&fx);
    opts = opts.with_force_cross_volume(true);
    let mut eng = engine_with(&fx, opts);
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    assert!(item.cross_volume);
    assert!(!tree.exists());
    assert_eq!(
        std::fs::read(&outside).unwrap(),
        b"outside data",
        "link target untouched"
    );
    eng.restore(&item.uid, RestoreOptions::default()).unwrap();
    assert_eq!(snapshot(&tree), before);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let a = std::fs::metadata(tree.join("pkg").join("index.js")).unwrap();
        let b = std::fs::metadata(tree.join("pkg").join("index-copy.js")).unwrap();
        assert_eq!(a.ino(), b.ino(), "in-tree hardlink preserved across copy");
        assert!(std::fs::symlink_metadata(tree.join("outside-link"))
            .unwrap()
            .file_type()
            .is_symlink());
    }
}

#[test]
fn cross_volume_insufficient_space_refuses_before_copying() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let before = snapshot(&tree);
    let mut opts = options(&fx);
    opts = opts.with_force_cross_volume(true);
    opts = opts.with_available_bytes_override(10);
    let mut eng = engine_with(&fx, opts);
    let err = eng.quarantine_item(&request(&tree)).unwrap_err();
    assert_eq!(err.kind(), "insufficient-space");
    assert_eq!(snapshot(&tree), before, "source intact");
    let list = eng.list();
    assert!(
        list.items.is_empty() && list.problems.is_empty(),
        "no intent left behind"
    );
    let audit = eng.store().list_audit(5).unwrap();
    assert_eq!(audit[0].result.as_deref(), Some("refused"));
}

#[test]
fn restore_destination_exists_refuses_and_keep_both_works() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let mut eng = engine(&fx);
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    std::fs::create_dir_all(&tree).unwrap();
    std::fs::write(tree.join("new.txt"), b"new work").unwrap();
    let err = eng
        .restore(&item.uid, RestoreOptions::default())
        .unwrap_err();
    assert_eq!(err.kind(), "conflict");
    assert_eq!(eng.list().items.len(), 1, "still quarantined");
    assert_eq!(std::fs::read(tree.join("new.txt")).unwrap(), b"new work");

    let restored = eng
        .restore(
            &item.uid,
            RestoreOptions {
                on_conflict: OnConflict::RenameKeepBoth,
                create_parent: false,
            },
        )
        .unwrap();
    assert_ne!(restored.restored_to, tree);
    assert!(restored.restored_to.join("pkg").join("index.js").exists());
    assert_eq!(std::fs::read(tree.join("new.txt")).unwrap(), b"new work");
}

#[test]
fn restore_parent_missing_refuses_then_create_parent_works() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let mut eng = engine(&fx);
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    std::fs::remove_dir_all(fx.home.join("project")).unwrap();
    let err = eng
        .restore(&item.uid, RestoreOptions::default())
        .unwrap_err();
    assert_eq!(err.kind(), "refused");
    eng.restore(
        &item.uid,
        RestoreOptions {
            on_conflict: OnConflict::Refuse,
            create_parent: true,
        },
    )
    .unwrap();
    assert!(tree.join("pkg").join("index.js").exists());
}

#[test]
fn expiry_purges_only_expired_and_explicit_purge_works() {
    let fx = fixture();
    let mut eng = engine(&fx);
    let a = eng.quarantine_item(&request(&make_tree(&fx.home))).unwrap();
    let other = fx.home.join("other-cache");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("x"), b"x").unwrap();
    // Second item quarantined 10 days later (expires later).
    drop(eng);
    let mut opts = options(&fx);
    opts = opts.with_now_unix(NOW + 10 * 86_400);
    let mut eng = engine_with(&fx, opts);
    let b = eng.quarantine_item(&request(&other)).unwrap();

    // At NOW+14d: a expired, b has 10 days left.
    let outcome = eng.purge_expired(NOW + 14 * 86_400).unwrap();
    assert_eq!(outcome.purged.len(), 1);
    assert_eq!(outcome.purged[0].uid, a.uid);
    assert!(outcome.failures.is_empty());
    let list = eng.list();
    assert_eq!(list.items.len(), 1);
    assert_eq!(list.items[0].uid, b.uid, "unexpired untouched");

    // Explicit purge of the unexpired item ("delete now").
    let purged = eng.purge(&b.uid).unwrap();
    assert_eq!(purged.apparent_bytes, 1);
    assert!(eng.list().items.is_empty());
    let rows = eng.store().list_quarantine_rows().unwrap();
    assert!(rows.iter().all(|r| r.status == "purged"));
    // Purging again: not found, audit-logged failure.
    assert_eq!(eng.purge(&b.uid).unwrap_err().kind(), "not-found");
}

#[test]
fn purge_hardlink_honesty() {
    let fx = fixture();
    let tree = fx.home.join("store");
    std::fs::create_dir_all(&tree).unwrap();
    let file = tree.join("shared.bin");
    std::fs::write(&file, vec![1u8; 4096]).unwrap();
    let external = fx.home.join("external-link.bin");
    std::fs::hard_link(&file, &external).unwrap();
    let mut eng = engine(&fx);
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    assert_eq!(item.hardlink_files, 1);
    let purged = eng.purge(&item.uid).unwrap();
    assert!(purged.may_free_zero_bytes, "still-linked file may free 0");
    assert_eq!(
        std::fs::read(&external).unwrap().len(),
        4096,
        "external link intact"
    );
}

#[test]
fn db_loss_rebuild_from_manifests() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let uid = {
        let mut eng = engine(&fx);
        eng.quarantine_item(&request(&tree)).unwrap().uid
    };
    // Lose the DB entirely (plus WAL sidecars).
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", fx.db.display()));
    }
    let mut eng = engine(&fx);
    assert_eq!(eng.list().items.len(), 1, "manifests are truth, list works");
    assert!(eng.store().list_quarantine_rows().unwrap().is_empty());
    let report = eng.rebuild_db().unwrap();
    assert_eq!(report.rows_written, 1);
    assert_eq!(eng.store().list_quarantine_rows().unwrap().len(), 1);
    eng.restore(&uid, RestoreOptions::default()).unwrap();
    assert!(tree.join("pkg").join("index.js").exists());
}

#[test]
fn kill_switch_refuses_mutations_but_list_works() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let uid = {
        let mut eng = engine(&fx);
        eng.quarantine_item(&request(&tree)).unwrap().uid
    };
    let mut opts = options(&fx);
    opts = opts.with_reclaim_enabled(false);
    let mut eng = engine_with(&fx, opts);
    assert_eq!(eng.list().items.len(), 1, "read-only list still works");
    let other = fx.home.join("other");
    std::fs::create_dir_all(&other).unwrap();
    for err in [
        eng.quarantine_item(&request(&other)).unwrap_err(),
        eng.restore(&uid, RestoreOptions::default()).unwrap_err(),
        eng.purge(&uid).unwrap_err(),
        eng.purge_expired(NOW + 999 * 86_400).unwrap_err(),
    ] {
        assert!(matches!(err, QuarantineError::Disabled), "{err}");
    }
    assert!(other.exists());
    assert_eq!(
        eng.list().items.len(),
        1,
        "undo copy preserved while disabled"
    );
    let audit = eng.store().list_audit(10).unwrap();
    assert!(
        audit
            .iter()
            .filter(|a| a.result.as_deref() == Some("refused"))
            .count()
            >= 4
    );
}

#[cfg(unix)]
#[test]
fn symlink_item_moves_link_never_target() {
    let fx = fixture();
    let target = fx.home.join("real-dir");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("keep.txt"), b"keep me").unwrap();
    let link = fx.home.join("link-to-real");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let dangling = fx.home.join("dangling");
    std::os::unix::fs::symlink(fx.home.join("no-such-place"), &dangling).unwrap();

    let mut opts = options(&fx);
    opts = opts.with_force_cross_volume(true); // exercise link recreation too
    let mut eng = engine_with(&fx, opts);
    let a = eng.quarantine_item(&request(&link)).unwrap();
    assert!(!link.exists() && std::fs::symlink_metadata(&link).is_err());
    assert_eq!(std::fs::read(target.join("keep.txt")).unwrap(), b"keep me");
    let b = eng.quarantine_item(&request(&dangling)).unwrap();
    eng.restore(&a.uid, RestoreOptions::default()).unwrap();
    eng.restore(&b.uid, RestoreOptions::default()).unwrap();
    assert_eq!(std::fs::read_link(&link).unwrap(), target);
    assert_eq!(
        std::fs::read_link(&dangling).unwrap(),
        fx.home.join("no-such-place")
    );
    assert_eq!(std::fs::read(target.join("keep.txt")).unwrap(), b"keep me");
}

#[test]
fn batch_partial_failure_skips_and_reports() {
    let fx = fixture();
    let good = make_tree(&fx.home);
    let missing = fx.home.join("does-not-exist");
    let mut eng = engine(&fx);
    let outcome = eng.quarantine_batch(&[request(&missing), request(&good)]);
    assert_eq!(outcome.quarantined.len(), 1);
    assert_eq!(outcome.skipped.len(), 1);
    assert_eq!(outcome.skipped[0].kind, "refused");
    assert!(!good.exists());
    let audit = eng.store().list_audit(10).unwrap();
    assert!(audit
        .iter()
        .any(|a| a.action == "quarantine" && a.result.as_deref() == Some("ok")));
    assert!(audit
        .iter()
        .any(|a| a.action == "quarantine" && a.result.as_deref() == Some("refused")));
}

#[test]
fn fault_after_copy_before_delete_cleans_partial_source_intact() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let before = snapshot(&tree);
    let mut opts = options(&fx);
    opts = opts.with_force_cross_volume(true);
    opts = opts.with_fault(FaultPoint::AfterCopyBeforeDelete);
    {
        let mut eng = engine_with(&fx, opts);
        let err = eng.quarantine_item(&request(&tree)).unwrap_err();
        assert_eq!(err.kind(), "fault-injected");
    }
    assert_eq!(snapshot(&tree), before, "source intact after crash");
    // Next open cleans the partial copy.
    let eng = engine(&fx);
    assert_eq!(eng.startup_cleanup().cleaned.len(), 1);
    assert!(eng.list().items.is_empty());
    assert!(eng.list().problems.is_empty());
    assert_eq!(snapshot(&tree), before);
    let audit = eng.store().list_audit(10).unwrap();
    assert!(audit
        .iter()
        .any(|a| a.action == "cleanup" && a.result.as_deref() == Some("ok")));
}

#[test]
fn fault_after_move_before_activate_recovers_to_active() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let before = snapshot(&tree);
    let mut opts = options(&fx);
    opts = opts.with_fault(FaultPoint::AfterMoveBeforeActivate);
    {
        let mut eng = engine_with(&fx, opts);
        assert_eq!(
            eng.quarantine_item(&request(&tree)).unwrap_err().kind(),
            "fault-injected"
        );
    }
    assert!(!tree.exists(), "move had completed before the crash");
    let mut eng = engine(&fx);
    assert_eq!(eng.startup_cleanup().recovered.len(), 1);
    let list = eng.list();
    assert_eq!(list.items.len(), 1, "recovered item is undoable");
    eng.restore(&list.items[0].uid, RestoreOptions::default())
        .unwrap();
    assert_eq!(snapshot(&tree), before);
}

#[test]
fn path_safety_refusals() {
    let fx = fixture();
    let mut eng = engine(&fx);
    let root = eng.root().to_path_buf();
    let cases: Vec<PathBuf> = vec![
        root.clone(),                   // quarantine root itself
        fx.home.clone(),                // home root
        PathBuf::from("/etc"),          // system
        PathBuf::from("/"),             // filesystem root
        PathBuf::from("relative/path"), // relative
        fx.home.join("missing"),        // nonexistent
        fx._dir.path().to_path_buf(),   // ancestor of store+db
    ];
    for case in &cases {
        let err = eng.quarantine_item(&request(case)).unwrap_err();
        assert_eq!(err.kind(), "refused", "{}: {err}", case.display());
    }
    // Inside the quarantine store.
    let inside = root.join("sneaky");
    std::fs::create_dir_all(&inside).unwrap();
    assert_eq!(
        eng.quarantine_item(&request(&inside)).unwrap_err().kind(),
        "refused"
    );
    assert!(inside.exists());
    assert!(eng.list().items.is_empty());
}

#[test]
fn corrupt_and_tampered_manifests_are_problems_never_acted_on() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let mut eng = engine(&fx);
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    let manifest_path = item.payload_path.parent().unwrap().join("manifest.json");
    let original_text = std::fs::read_to_string(&manifest_path).unwrap();

    // 1. Corrupt JSON.
    std::fs::write(&manifest_path, "{not json").unwrap();
    let list = eng.list();
    assert!(list.items.is_empty());
    assert_eq!(list.problems.len(), 1);
    assert_eq!(
        eng.restore(&item.uid, RestoreOptions::default())
            .unwrap_err()
            .kind(),
        "corrupt-manifest"
    );
    assert!(item.payload_path.exists(), "payload untouched");

    // 2. Tampered entry path traversal.
    let tampered = original_text.replace("pkg/index.js", "../escape");
    assert_ne!(tampered, original_text);
    std::fs::write(&manifest_path, &tampered).unwrap();
    assert_eq!(eng.list().problems.len(), 1);
    assert_eq!(eng.purge(&item.uid).unwrap_err().kind(), "corrupt-manifest");
    assert!(item.payload_path.exists());

    // 3. Tampered original_path into a system dir.
    let tampered = original_text.replace(&tree.to_string_lossy().into_owned(), "/etc/cron.d/evil");
    assert_ne!(tampered, original_text);
    std::fs::write(&manifest_path, &tampered).unwrap();
    assert_eq!(eng.list().problems.len(), 1);
    assert_eq!(
        eng.restore(&item.uid, RestoreOptions::default())
            .unwrap_err()
            .kind(),
        "corrupt-manifest"
    );
    assert!(!Path::new("/etc/cron.d/evil").exists());

    // Restoring the honest manifest makes it work again.
    std::fs::write(&manifest_path, &original_text).unwrap();
    eng.restore(&item.uid, RestoreOptions::default()).unwrap();
    assert!(tree.exists());
}

#[test]
fn retention_configurable_and_baked_into_manifest() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let mut opts = options(&fx);
    opts = opts.with_retention_days(30);
    let mut eng = engine_with(&fx, opts);
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    assert_eq!(item.expires_at_unix, NOW + 30 * 86_400);
    // Expiry at day 14 (old default) must not purge it.
    let outcome = eng.purge_expired(NOW + 14 * 86_400).unwrap();
    assert!(outcome.purged.is_empty());
    assert_eq!(eng.list().items.len(), 1);
}

/// Windows validation (Muhammad's machine): a file opened with no
/// sharing cannot be moved; the item is skipped-and-reported, the
/// batch continues, nothing is force-closed.
#[cfg(windows)]
#[test]
fn windows_locked_file_is_skipped_and_reported() {
    use std::os::windows::fs::OpenOptionsExt;
    let fx = fixture();
    let tree = fx.home.join("locked-cache");
    std::fs::create_dir_all(&tree).unwrap();
    let locked = tree.join("in-use.bin");
    std::fs::write(&locked, b"busy").unwrap();
    let _handle = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0) // no sharing: move/delete must fail
        .open(&locked)
        .unwrap();
    let good = fx.home.join("good-cache");
    std::fs::create_dir_all(&good).unwrap();
    std::fs::write(good.join("x"), b"x").unwrap();

    let mut eng = engine(&fx);
    let outcome = eng.quarantine_batch(&[request(&tree), request(&good)]);
    assert_eq!(
        outcome.quarantined.len(),
        1,
        "batch continues past locked item"
    );
    assert_eq!(outcome.skipped.len(), 1);
    assert_eq!(outcome.skipped[0].kind, "locked");
    assert!(locked.exists(), "locked item left in place");
}

#[cfg(unix)]
#[test]
fn restore_refuses_when_original_parent_became_symlink_elsewhere() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let mut eng = engine(&fx);
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    // Replace project/ with a symlink to somewhere else.
    let elsewhere = fx.home.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::remove_dir_all(fx.home.join("project")).unwrap();
    std::os::unix::fs::symlink(&elsewhere, fx.home.join("project")).unwrap();
    let err = eng
        .restore(&item.uid, RestoreOptions::default())
        .unwrap_err();
    assert_eq!(err.kind(), "refused");
    assert!(
        !elsewhere.join("node_modules").exists(),
        "nothing restored into the new target"
    );
    assert_eq!(eng.list().items.len(), 1, "still safely quarantined");
}

// ------------------------------------------------- review-fix tests
// Adversarial tests for the Phase 1 review findings (C1-C3, H1-H6,
// M1-M6, M9, M10). Each simulates the crash/race/tamper scenario.

fn manifest_text(item: &tidyard_core::QuarantinedItem) -> String {
    std::fs::read_to_string(item.payload_path.parent().unwrap().join("manifest.json")).unwrap()
}

#[test]
fn c1_partial_source_delete_never_deletes_verified_copy() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let before = snapshot(&tree);
    let mut opts = options(&fx);
    opts = opts.with_force_cross_volume(true);
    opts = opts.with_fault(FaultPoint::AfterPartialSourceDelete);
    {
        let mut eng = engine_with(&fx, opts);
        assert_eq!(
            eng.quarantine_item(&request(&tree)).unwrap_err().kind(),
            "fault-injected"
        );
    }
    // Source is partially deleted; the verified copy must survive.
    assert!(tree.exists(), "partial source remains");
    let eng = engine(&fx);
    let cleanup = eng.startup_cleanup();
    assert_eq!(cleanup.recovered.len(), 1, "{cleanup:?}");
    assert!(
        cleanup
            .problems
            .iter()
            .any(|p| p.message.contains("remains")),
        "interrupted deletion surfaced: {:?}",
        cleanup.problems
    );
    let list = eng.list();
    assert_eq!(list.items.len(), 1, "verified copy preserved as active");
    // Restore keep-both recovers the complete original content;
    // the partial remains are untouched.
    let mut eng = eng;
    let restored = eng
        .restore(
            &list.items[0].uid,
            RestoreOptions {
                on_conflict: OnConflict::RenameKeepBoth,
                create_parent: false,
            },
        )
        .unwrap();
    assert_eq!(snapshot(&restored.restored_to), before);
    assert!(tree.exists(), "partial remains left in place");
}

#[test]
fn c1_verified_phase_rolls_back_only_identical_duplicate() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let before = snapshot(&tree);
    let mut opts = options(&fx);
    opts = opts.with_force_cross_volume(true);
    opts = opts.with_fault(FaultPoint::AfterVerifiedBeforeDelete);
    {
        let mut eng = engine_with(&fx, opts);
        assert_eq!(
            eng.quarantine_item(&request(&tree)).unwrap_err().kind(),
            "fault-injected"
        );
    }
    // Distinct verified phase was persisted before the crash.
    let mut manifests = Vec::new();
    for batch in std::fs::read_dir(&fx.root).unwrap() {
        for item in std::fs::read_dir(batch.unwrap().path()).unwrap() {
            manifests
                .push(std::fs::read_to_string(item.unwrap().path().join("manifest.json")).unwrap());
        }
    }
    assert_eq!(manifests.len(), 1);
    assert!(manifests[0].contains("\"verified\""), "{}", manifests[0]);
    // Both copies content-identical: cleanup drops the duplicate.
    let eng = engine(&fx);
    assert_eq!(eng.startup_cleanup().cleaned.len(), 1);
    assert!(eng.list().items.is_empty());
    assert_eq!(snapshot(&tree), before, "source intact");
}

#[test]
fn c2_recreated_original_after_rename_preserves_both() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let before = snapshot(&tree);
    let mut opts = options(&fx);
    opts = opts.with_fault(FaultPoint::AfterMoveBeforeActivate);
    {
        let mut eng = engine_with(&fx, opts);
        assert_eq!(
            eng.quarantine_item(&request(&tree)).unwrap_err().kind(),
            "fault-injected"
        );
    }
    assert!(!tree.exists());
    // Recreate the original path with same-shaped, different data.
    std::fs::create_dir_all(tree.join("pkg").join("lib")).unwrap();
    std::fs::create_dir_all(tree.join("empty-dir")).unwrap();
    std::fs::write(tree.join("pkg").join("index.js"), b"console.log('NEW')\n").unwrap();
    std::fs::write(
        tree.join("pkg").join("lib").join("data.bin"),
        [9u8, 9, 9, 9, 9],
    )
    .unwrap();
    std::fs::write(tree.join("ünïcode-文件.txt"), "unicode name\n").unwrap();
    std::fs::write(tree.join("empty-file"), b"").unwrap();
    let recreated = snapshot(&tree);

    let mut eng = engine(&fx);
    assert_eq!(eng.startup_cleanup().recovered.len(), 1);
    let list = eng.list();
    assert_eq!(list.items.len(), 1, "quarantined copy NOT deleted");
    assert_eq!(snapshot(&tree), recreated, "recreated original untouched");
    let restored = eng
        .restore(
            &list.items[0].uid,
            RestoreOptions {
                on_conflict: OnConflict::RenameKeepBoth,
                create_parent: false,
            },
        )
        .unwrap();
    assert_eq!(
        snapshot(&restored.restored_to),
        before,
        "old content recovered"
    );
    assert_eq!(snapshot(&tree), recreated);
}

#[test]
fn c3_keep_both_destination_persisted_and_recovered() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let before = snapshot(&tree);
    let uid = {
        let mut opts = options(&fx);
        opts = opts.with_force_cross_volume(true);
        let mut eng = engine_with(&fx, opts);
        eng.quarantine_item(&request(&tree)).unwrap().uid
    };
    // New work at the original path; restore keep-both, crash
    // after the copy lands but before payload deletion.
    std::fs::create_dir_all(&tree).unwrap();
    std::fs::write(tree.join("new.txt"), b"new work").unwrap();
    {
        let mut opts = options(&fx);
        opts = opts.with_force_cross_volume(true);
        opts = opts.with_fault(FaultPoint::AfterCopyBeforeDelete);
        let mut eng = engine_with(&fx, opts);
        assert_eq!(
            eng.restore(
                &uid,
                RestoreOptions {
                    on_conflict: OnConflict::RenameKeepBoth,
                    create_parent: false,
                },
            )
            .unwrap_err()
            .kind(),
            "fault-injected"
        );
    }
    // Recovery must resolve the persisted keep-both destination.
    let eng = engine(&fx);
    assert_eq!(eng.startup_cleanup().finalized.len(), 1);
    assert!(eng.list().items.is_empty());
    assert_eq!(std::fs::read(tree.join("new.txt")).unwrap(), b"new work");
    let parent = tree.parent().unwrap();
    let keep_both: Vec<_> = std::fs::read_dir(parent)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .contains("tidyard-restored")
        })
        .collect();
    assert_eq!(keep_both.len(), 1, "{keep_both:?}");
    assert_eq!(snapshot(&keep_both[0]), before);
}

#[test]
fn c3_restore_intent_persists_destination_before_move() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let mut eng = engine(&fx);
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    std::fs::create_dir_all(&tree).unwrap();
    std::fs::write(tree.join("new.txt"), b"new work").unwrap();
    drop(eng);
    let mut opts = options(&fx);
    opts = opts.with_fault(FaultPoint::AfterRestoreIntentBeforeMove);
    {
        let mut eng = engine_with(&fx, opts);
        assert_eq!(
            eng.restore(
                &item.uid,
                RestoreOptions {
                    on_conflict: OnConflict::RenameKeepBoth,
                    create_parent: false,
                },
            )
            .unwrap_err()
            .kind(),
            "fault-injected"
        );
    }
    let text = manifest_text(&item);
    assert!(text.contains("restore_destination"), "{text}");
    assert!(text.contains("tidyard-restored"), "{text}");
    // Crash before move: back to active, then restore works.
    let mut eng = engine(&fx);
    assert_eq!(eng.startup_cleanup().finalized.len(), 1);
    assert_eq!(eng.list().items.len(), 1);
    let restored = eng
        .restore(
            &item.uid,
            RestoreOptions {
                on_conflict: OnConflict::RenameKeepBoth,
                create_parent: false,
            },
        )
        .unwrap();
    assert!(restored.restored_to.join("pkg").join("index.js").exists());
    assert_eq!(std::fs::read(tree.join("new.txt")).unwrap(), b"new work");
}

fn hook_create_destination(point: HookPoint, _src: &Path, dst: &Path) {
    if point == HookPoint::BeforeRename {
        std::fs::write(dst, b"raced into existence").unwrap();
    }
}

#[test]
fn h1_rename_never_overwrites_raced_destination() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let mut eng = engine(&fx);
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    drop(eng);
    // Destination appears after the conflict check, just before
    // the rename: no-replace rename must refuse, not overwrite.
    let mut opts = options(&fx);
    opts = opts.with_hook(hook_create_destination);
    let mut eng = engine_with(&fx, opts);
    let err = eng
        .restore(&item.uid, RestoreOptions::default())
        .unwrap_err();
    assert_eq!(err.kind(), "conflict", "{err}");
    assert_eq!(
        std::fs::read(&tree).unwrap(),
        b"raced into existence",
        "raced file untouched"
    );
    assert_eq!(eng.list().items.len(), 1, "payload still quarantined");
}

#[cfg(unix)]
#[test]
fn h2_symlinked_store_dirs_and_manifest_tmp_refused() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let mut eng = engine(&fx);
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    let item_dir = item.payload_path.parent().unwrap().to_path_buf();
    let batch_dir = item_dir.parent().unwrap().to_path_buf();

    // Planted manifest temp symlink: purge must not follow it.
    let victim = fx.home.join("victim.txt");
    std::fs::write(&victim, b"victim data").unwrap();
    std::os::unix::fs::symlink(&victim, item_dir.join("manifest.json.tmp")).unwrap();
    // Symlinked manifest.json itself: reported, never acted on.
    let saved = std::fs::read_to_string(item_dir.join("manifest.json")).unwrap();
    let elsewhere = fx.home.join("elsewhere-manifest.json");
    std::fs::write(&elsewhere, &saved).unwrap();
    std::fs::remove_file(item_dir.join("manifest.json")).unwrap();
    std::os::unix::fs::symlink(&elsewhere, item_dir.join("manifest.json")).unwrap();
    let list = eng.list();
    assert!(list.items.is_empty());
    assert!(
        list.problems.iter().any(|p| p.message.contains("symlink")),
        "{:?}",
        list.problems
    );
    assert!(item.payload_path.exists(), "payload untouched");
    // Restore the honest manifest; purge works and victim is intact.
    std::fs::remove_file(item_dir.join("manifest.json")).unwrap();
    std::fs::write(item_dir.join("manifest.json"), &saved).unwrap();
    eng.purge(&item.uid).unwrap();
    assert_eq!(std::fs::read(&victim).unwrap(), b"victim data");

    // Symlinked batch directory: contents refused, not followed.
    let tree2 = fx.home.join("cache2");
    std::fs::create_dir_all(&tree2).unwrap();
    std::fs::write(tree2.join("x"), b"x").unwrap();
    let item2 = eng.quarantine_item(&request(&tree2)).unwrap();
    let batch2 = item2
        .payload_path
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let moved_batch = fx.home.join("moved-batch");
    std::fs::rename(&batch2, &moved_batch).unwrap();
    std::os::unix::fs::symlink(&moved_batch, &batch2).unwrap();
    let list = eng.list();
    assert!(list.items.is_empty(), "symlinked batch not listed");
    assert!(
        list.problems.iter().any(|p| p.message.contains("symlink")),
        "{:?}",
        list.problems
    );
    assert!(
        moved_batch.join(&item2.uid).join("payload").exists(),
        "payload behind symlink untouched"
    );
    let _ = batch_dir;
}

#[cfg(unix)]
#[test]
fn h2_preplanted_symlinked_batch_dir_refuses_quarantine() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let mut eng = engine(&fx);
    let outside = fx.home.join("outside-store");
    std::fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, eng.root().join("evilbatch")).unwrap();
    let mut req = request(&tree);
    req.batch_id = Some("evilbatch".into());
    let err = eng.quarantine_item(&req).unwrap_err();
    assert_eq!(err.kind(), "refused", "{err}");
    assert!(tree.exists(), "source untouched");
    assert!(
        std::fs::read_dir(&outside).unwrap().next().is_none(),
        "nothing written through the symlink"
    );
}

#[cfg(unix)]
#[test]
fn h3_purge_never_chmods_symlink_target() {
    use std::os::unix::fs::PermissionsExt;
    let fx = fixture();
    let target = fx.home.join("target.txt");
    std::fs::write(&target, b"target data").unwrap();
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
    let tree = fx.home.join("cache");
    std::fs::create_dir_all(&tree).unwrap();
    std::os::unix::fs::symlink(&target, tree.join("link")).unwrap();
    std::fs::write(tree.join("f"), b"f").unwrap();
    let mut eng = engine(&fx);
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    eng.purge(&item.uid).unwrap();
    let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "symlink target permissions unchanged");
    assert_eq!(std::fs::read(&target).unwrap(), b"target data");
}

fn hook_mutate_source(point: HookPoint, src: &Path, _dst: &Path) {
    if point == HookPoint::AfterCopy {
        // Same size, different bytes, mid-copy mutation.
        std::fs::write(src.join("pkg").join("index.js"), b"console.log('MUT')\n").unwrap();
    }
}

#[test]
fn h5_source_mutation_during_copy_aborts_keeping_both() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let before = snapshot(&tree);
    let mut opts = options(&fx);
    opts = opts.with_force_cross_volume(true);
    opts = opts.with_hook(hook_mutate_source);
    let mut eng = engine_with(&fx, opts);
    let err = eng.quarantine_item(&request(&tree)).unwrap_err();
    assert_eq!(err.kind(), "source-changed", "{err}");
    // Mutated source stays; verified copy kept as active item.
    assert_eq!(
        std::fs::read(tree.join("pkg").join("index.js")).unwrap(),
        b"console.log('MUT')\n"
    );
    let list = eng.list();
    assert_eq!(list.items.len(), 1, "copy kept, nothing deleted");
    drop(eng);
    let mut eng = engine(&fx);
    let restored = eng
        .restore(
            &list.items[0].uid,
            RestoreOptions {
                on_conflict: OnConflict::RenameKeepBoth,
                create_parent: false,
            },
        )
        .unwrap();
    assert_eq!(snapshot(&restored.restored_to), before, "pre-mutation copy");
}

#[test]
fn h6_restoring_both_exist_different_content_aside_and_revert() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let before = snapshot(&tree);
    let uid = {
        let mut opts = options(&fx);
        opts = opts.with_force_cross_volume(true);
        let mut eng = engine_with(&fx, opts);
        eng.quarantine_item(&request(&tree)).unwrap().uid
    };
    {
        let mut opts = options(&fx);
        opts = opts.with_force_cross_volume(true);
        opts = opts.with_fault(FaultPoint::AfterCopyBeforeDelete);
        let mut eng = engine_with(&fx, opts);
        assert_eq!(
            eng.restore(&uid, RestoreOptions::default())
                .unwrap_err()
                .kind(),
            "fault-injected"
        );
    }
    // Destination copy exists; change it same-size before recovery.
    // Size-only comparison would wrongly finalise and delete payload.
    std::fs::write(tree.join("pkg").join("index.js"), b"console.log('XXX')\n").unwrap();
    let mut eng = engine(&fx);
    assert_eq!(
        eng.startup_cleanup().finalized.len(),
        1,
        "{:?}",
        eng.startup_cleanup()
    );
    assert_eq!(
        eng.list().items.len(),
        1,
        "payload preserved, back to active"
    );
    assert!(!tree.exists(), "different destination renamed aside");
    let parent = tree.parent().unwrap();
    let aside: Vec<_> = std::fs::read_dir(parent)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .contains("tidyard-partial")
        })
        .collect();
    assert_eq!(aside.len(), 1);
    assert_eq!(
        std::fs::read(aside[0].join("pkg").join("index.js")).unwrap(),
        b"console.log('XXX')\n",
        "aside content preserved"
    );
    eng.restore(&uid, RestoreOptions::default()).unwrap();
    assert_eq!(snapshot(&tree), before);
}

#[cfg(unix)]
#[test]
fn h6_verify_failure_is_not_finalised_as_restored() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let mut eng = engine(&fx);
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    let item_dir = item.payload_path.parent().unwrap().to_path_buf();
    // Craft: restoring, payload gone, destination wrong content.
    let text = manifest_text(&item)
        .replace("\"status\": \"active\"", "\"status\": \"restoring\"")
        .replace(
            "\"entries\"",
            &format!(
                "\"restore_destination\": {:?}, \"entries\"",
                tree.to_string_lossy()
            ),
        );
    std::fs::write(item_dir.join("manifest.json"), text).unwrap();
    std::fs::remove_dir_all(&item.payload_path).unwrap();
    std::fs::create_dir_all(&tree).unwrap();
    std::fs::write(tree.join("wrong.txt"), b"wrong").unwrap();
    drop(eng);
    let eng = engine(&fx);
    let cleanup = eng.startup_cleanup();
    assert!(cleanup.finalized.is_empty(), "not finalised: {cleanup:?}");
    assert!(!cleanup.problems.is_empty());
    assert!(item_dir.join("manifest.json").exists(), "manifest kept");
    assert_eq!(std::fs::read(tree.join("wrong.txt")).unwrap(), b"wrong");
    let rows = eng.store().list_quarantine_rows().unwrap();
    assert!(
        rows.iter().all(|r| r.status != "restored"),
        "DB not marked restored"
    );
}

#[test]
fn m1_free_space_estimate_counts_small_file_overhead() {
    let fx = fixture();
    let tree = fx.home.join("many-small");
    std::fs::create_dir_all(&tree).unwrap();
    for i in 0..2000 {
        std::fs::write(tree.join(format!("f{i}")), b"x").unwrap();
    }
    // Apparent bytes ~2 KB; allocated+overhead is many MB.
    let mut opts = options(&fx);
    opts = opts.with_force_cross_volume(true);
    opts = opts.with_available_bytes_override(3 * 1024 * 1024);
    let mut eng = engine_with(&fx, opts);
    let err = eng.quarantine_item(&request(&tree)).unwrap_err();
    assert_eq!(err.kind(), "insufficient-space", "{err}");
    assert!(tree.exists(), "source intact");
}

#[test]
fn m3_duplicate_uid_and_store_problems_surfaced() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let mut eng = engine(&fx);
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    // Duplicate the item dir under another batch (same uid).
    let dup_batch = eng.root().join("bdup");
    std::fs::create_dir_all(&dup_batch).unwrap();
    let dup_dir = dup_batch.join(&item.uid);
    std::fs::create_dir_all(dup_dir.join("payload")).unwrap();
    // Fix batch_id in the copy so only the duplicate uid is wrong.
    let text = manifest_text(&item).replace(
        &format!("\"batch_id\": {:?}", item.batch_id),
        "\"batch_id\": \"bdup\"",
    );
    std::fs::write(dup_dir.join("manifest.json"), text).unwrap();
    // A stray regular file in the store root is also surfaced.
    std::fs::write(eng.root().join("stray-file"), b"stray").unwrap();

    let list = eng.list();
    assert!(list.items.is_empty(), "duplicate uid not listed as usable");
    assert!(
        list.problems
            .iter()
            .any(|p| p.message.contains("duplicate")),
        "{:?}",
        list.problems
    );
    assert!(
        list.problems
            .iter()
            .any(|p| p.message.contains("non-directory")),
        "{:?}",
        list.problems
    );
    assert_eq!(eng.purge(&item.uid).unwrap_err().kind(), "corrupt-manifest");
    assert!(item.payload_path.exists(), "nothing deleted");
    // purge_expired surfaces the same problems.
    let outcome = eng.purge_expired(NOW + 999 * 86_400).unwrap();
    assert!(outcome.purged.is_empty());
    assert!(!outcome.problems.is_empty());
}

#[cfg(unix)]
#[test]
fn m6_non_utf8_ancestor_refused() {
    use std::os::unix::ffi::OsStrExt;
    let fx = fixture();
    let bad_dir = fx.home.join(std::ffi::OsStr::from_bytes(b"bad-\xff-dir"));
    std::fs::create_dir_all(&bad_dir).unwrap();
    let file = bad_dir.join("cache.bin");
    std::fs::write(&file, b"data").unwrap();
    let mut eng = engine(&fx);
    let err = eng.quarantine_item(&request(&file)).unwrap_err();
    assert_eq!(err.kind(), "refused", "{err}");
    assert!(file.exists(), "source untouched");
}

#[test]
fn m9_rebuild_db_gated_by_kill_switch() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    {
        let mut eng = engine(&fx);
        eng.quarantine_item(&request(&tree)).unwrap();
    }
    let mut opts = options(&fx);
    opts = opts.with_reclaim_enabled(false);
    let mut eng = engine_with(&fx, opts);
    assert!(matches!(
        eng.rebuild_db().unwrap_err(),
        QuarantineError::Disabled
    ));
    assert_eq!(eng.list().items.len(), 1, "list still works");
}

#[test]
fn m10_mixed_hardlinks_and_restored_hardlinks_broken_and_audit_label() {
    let fx = fixture();
    // Mixed tree: one shared file + one solely-owned file.
    let tree = fx.home.join("store");
    std::fs::create_dir_all(&tree).unwrap();
    std::fs::write(tree.join("shared.bin"), vec![1u8; 4096]).unwrap();
    std::fs::write(tree.join("owned.bin"), vec![2u8; 4096]).unwrap();
    let external = fx.home.join("external.bin");
    std::fs::hard_link(tree.join("shared.bin"), &external).unwrap();
    let mut opts = options(&fx);
    opts = opts.with_force_cross_volume(true);
    let mut eng = engine_with(&fx, opts);
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    assert!(item.hardlinks_broken, "external link broken by copy");
    let restored = eng.restore(&item.uid, RestoreOptions::default()).unwrap();
    assert!(restored.hardlinks_broken, "reported on restore (M10)");

    // Re-link shared.bin externally, re-quarantine (rename) and
    // purge: solely-owned bytes exist,
    // so may_free_zero must be false despite the shared file.
    std::fs::hard_link(tree.join("shared.bin"), fx.home.join("external2.bin")).unwrap();
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    let purged = eng.purge(&item.uid).unwrap();
    assert!(!purged.may_free_zero_bytes, "owned bytes will be freed");
    let audit = eng.store().list_audit(10).unwrap();
    let purge_row = audit.iter().find(|a| a.action == "purge").unwrap();
    let detail = purge_row.detail_json.as_deref().unwrap_or_default();
    assert!(detail.contains("\"bytes_kind\":\"apparent\""), "{detail}");
    assert!(detail.contains("\"apparent_bytes\""), "{detail}");
}

#[cfg(unix)]
#[test]
fn purge_readonly_tree_succeeds() {
    use std::os::unix::fs::PermissionsExt;
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let mut eng = engine(&fx);
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    // Make the payload tree read-only, then purge it.
    fn chmod_tree(path: &Path) {
        let md = std::fs::symlink_metadata(path).unwrap();
        if md.is_dir() {
            for child in std::fs::read_dir(path).unwrap() {
                chmod_tree(&child.unwrap().path());
            }
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o555)).unwrap();
        } else {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o444)).unwrap();
        }
    }
    chmod_tree(&item.payload_path);
    eng.purge(&item.uid).unwrap();
    assert!(!item.payload_path.exists());
    assert!(eng.list().items.is_empty());
}

// ------------------------------------------- review-fix round 2 (N1-N5)

/// Recursively copy a tree (test crafting of crash states).
fn copy_tree_for_test(src: &Path, dst: &Path) {
    let md = std::fs::symlink_metadata(src).unwrap();
    if md.file_type().is_symlink() {
        #[cfg(unix)]
        std::os::unix::fs::symlink(std::fs::read_link(src).unwrap(), dst).unwrap();
    } else if md.is_dir() {
        std::fs::create_dir_all(dst).unwrap();
        for child in std::fs::read_dir(src).unwrap() {
            let child = child.unwrap();
            copy_tree_for_test(&child.path(), &dst.join(child.file_name()));
        }
    } else {
        std::fs::copy(src, dst).unwrap();
    }
}

/// Rewrite an item's manifest status (and optionally persist a
/// restore destination), simulating a crash in that phase.
fn craft_manifest_status(item: &tidyard_core::QuarantinedItem, status: &str, dest: Option<&Path>) {
    let mut text = manifest_text(item).replace(
        "\"status\": \"active\"",
        &format!("\"status\": \"{status}\""),
    );
    if let Some(dest) = dest {
        text = text.replace(
            "\"entries\"",
            &format!(
                "\"restore_destination\": {:?}, \"entries\"",
                dest.to_string_lossy()
            ),
        );
    }
    let manifest = item.payload_path.parent().unwrap().join("manifest.json");
    std::fs::write(manifest, text).unwrap();
}

/// Downgrade a manifest to schema v1 (strip stored hashes).
fn craft_legacy_v1_manifest(item: &tidyard_core::QuarantinedItem) {
    let text = manifest_text(item).replace("\"schema_version\": 2", "\"schema_version\": 1");
    let kept: Vec<&str> = text
        .lines()
        .filter(|line| !line.contains("\"sha256\""))
        .collect();
    let text = kept.join("\n").replace(",\n    }", "\n    }");
    assert!(!text.contains("sha256"), "{text}");
    let manifest = item.payload_path.parent().unwrap().join("manifest.json");
    std::fs::write(manifest, text).unwrap();
}

#[test]
fn n1_restore_deleting_payload_recreated_destination_preserves_both() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let before = snapshot(&tree);
    let mut eng = engine(&fx);
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    // Destination recreated same-shape/same-size, different bytes,
    // while the manifest claims payload deletion had started.
    // Shape-only cleanup would delete the original payload (N1).
    copy_tree_for_test(&item.payload_path, &tree);
    std::fs::write(tree.join("pkg").join("index.js"), b"console.log('yo')\n").unwrap();
    let recreated = snapshot(&tree);
    craft_manifest_status(&item, "restore-deleting-payload", Some(&tree));
    drop(eng);

    let eng = engine(&fx);
    let cleanup = eng.startup_cleanup();
    assert!(cleanup.finalized.is_empty(), "{cleanup:?}");
    assert!(
        cleanup
            .problems
            .iter()
            .any(|p| p.message.contains("both copies preserved")),
        "{:?}",
        cleanup.problems
    );
    assert_eq!(
        snapshot(&item.payload_path),
        before,
        "original payload kept"
    );
    assert_eq!(snapshot(&tree), recreated, "recreated destination kept");
    drop(eng);

    // Once the destination again holds the original content,
    // cleanup may finish: payload deleted, restore finalised.
    std::fs::write(tree.join("pkg").join("index.js"), b"console.log('hi')\n").unwrap();
    let eng = engine(&fx);
    assert_eq!(eng.startup_cleanup().finalized.len(), 1);
    assert!(!item.payload_path.exists());
    assert_eq!(snapshot(&tree), before);
}

#[test]
fn n1_legacy_v1_restore_deleting_payload_hash_compares_both_copies() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let before = snapshot(&tree);
    let mut eng = engine(&fx);
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    copy_tree_for_test(&item.payload_path, &tree);
    std::fs::write(tree.join("pkg").join("index.js"), b"console.log('yo')\n").unwrap();
    craft_legacy_v1_manifest(&item);
    craft_manifest_status(&item, "restore-deleting-payload", Some(&tree));
    drop(eng);

    // No stored hashes: both copies complete, so cleanup must
    // hash-compare them; differing content keeps both (N1).
    let eng = engine(&fx);
    assert!(eng.startup_cleanup().finalized.is_empty());
    assert_eq!(snapshot(&item.payload_path), before, "payload kept");
    assert_eq!(
        std::fs::read(tree.join("pkg").join("index.js")).unwrap(),
        b"console.log('yo')\n",
        "recreated destination kept"
    );
}

#[test]
fn n2_dotdot_manifest_paths_are_never_acted_on() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let before = snapshot(&tree);
    let mut eng = engine(&fx);
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    // Identical destination in place: cleanup would finalise and
    // delete the payload if it acted on the tampered path.
    copy_tree_for_test(&item.payload_path, &tree);
    let parent = tree.parent().unwrap().to_path_buf();
    let dotdot = format!("{}/../project/node_modules", parent.display());
    let text = manifest_text(&item)
        .replace(&tree.to_string_lossy().into_owned(), &dotdot)
        .replace(
            "\"status\": \"active\"",
            "\"status\": \"restore-deleting-payload\"",
        )
        .replace(
            "\"entries\"",
            &format!("\"restore_destination\": {dotdot:?}, \"entries\""),
        );
    std::fs::write(
        item.payload_path.parent().unwrap().join("manifest.json"),
        text,
    )
    .unwrap();
    drop(eng);

    let eng = engine(&fx);
    let cleanup = eng.startup_cleanup();
    assert!(cleanup.finalized.is_empty(), "{cleanup:?}");
    assert!(
        cleanup
            .problems
            .iter()
            .any(|p| p.message.contains("'..' component")),
        "{:?}",
        cleanup.problems
    );
    assert_eq!(snapshot(&item.payload_path), before, "payload untouched");
    assert_eq!(snapshot(&tree), before, "destination untouched");
}

#[cfg(unix)]
#[test]
fn n2_symlinked_parent_cleanup_keeps_everything() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let before = snapshot(&tree);
    let mut eng = engine(&fx);
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    // Identical copy under elsewhere/, then the recorded parent
    // (project/) becomes a symlink to elsewhere/.
    let elsewhere = fx.home.join("elsewhere");
    copy_tree_for_test(&item.payload_path, &elsewhere.join("node_modules"));
    std::fs::remove_dir_all(fx.home.join("project")).unwrap();
    std::os::unix::fs::symlink(&elsewhere, fx.home.join("project")).unwrap();
    craft_manifest_status(&item, "restore-deleting-payload", Some(&tree));
    drop(eng);

    // Delete-payload/finalise must refuse: canonical parent is
    // elsewhere/, not the recorded project/ (N2).
    let eng = engine(&fx);
    let cleanup = eng.startup_cleanup();
    assert!(cleanup.finalized.is_empty(), "{cleanup:?}");
    assert!(
        cleanup
            .problems
            .iter()
            .any(|p| p.message.contains("no longer resolves")),
        "{:?}",
        cleanup.problems
    );
    assert_eq!(snapshot(&item.payload_path), before, "payload kept");
    assert_eq!(
        snapshot(&elsewhere.join("node_modules")),
        before,
        "diverted destination kept"
    );
    drop(eng);

    // Rename-aside must also refuse in the diverted parent.
    std::fs::write(
        elsewhere.join("node_modules").join("pkg").join("index.js"),
        b"console.log('XXX')\n",
    )
    .unwrap();
    let text = manifest_text(&item).replace(
        "\"status\": \"restore-deleting-payload\"",
        "\"status\": \"restoring\"",
    );
    std::fs::write(
        item.payload_path.parent().unwrap().join("manifest.json"),
        text,
    )
    .unwrap();
    let eng = engine(&fx);
    assert!(eng.startup_cleanup().finalized.is_empty());
    assert!(elsewhere.join("node_modules").exists(), "not renamed aside");
    assert!(
        std::fs::read_dir(&elsewhere).unwrap().all(|e| !e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .contains("tidyard-partial")),
        "nothing created in the diverted target"
    );
    assert_eq!(snapshot(&item.payload_path), before, "payload kept");
    drop(eng);

    // Drop-intent must also refuse: identical copies, but the
    // source is not at the recorded location.
    std::fs::write(
        elsewhere.join("node_modules").join("pkg").join("index.js"),
        b"console.log('hi')\n",
    )
    .unwrap();
    let text =
        manifest_text(&item).replace("\"status\": \"restoring\"", "\"status\": \"incomplete\"");
    std::fs::write(
        item.payload_path.parent().unwrap().join("manifest.json"),
        text,
    )
    .unwrap();
    let eng = engine(&fx);
    assert!(eng.startup_cleanup().cleaned.is_empty());
    assert_eq!(snapshot(&item.payload_path), before, "copy not dropped");
}

#[test]
fn n3_crash_mid_cleanup_payload_delete_finalises_next_open() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let before = snapshot(&tree);
    let mut eng = engine(&fx);
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    // Verified destination copy landed; payload still complete.
    copy_tree_for_test(&item.payload_path, &tree);
    craft_manifest_status(&item, "restoring", Some(&tree));
    drop(eng);

    // Cleanup persists restore-deleting-payload, deletes one
    // payload leaf, then "crashes" (fault injection, N3).
    let mut opts = options(&fx);
    opts = opts.with_fault(FaultPoint::DuringCleanupRestorePayloadDelete);
    let eng = engine_with(&fx, opts);
    assert!(
        eng.startup_cleanup()
            .problems
            .iter()
            .any(|p| p.message.contains("fault injected")),
        "{:?}",
        eng.startup_cleanup().problems
    );
    let text = manifest_text(&item);
    assert!(
        text.contains("\"restore-deleting-payload\""),
        "phase persisted before delete: {text}"
    );
    assert!(item.payload_path.exists(), "partial payload remains");
    assert_eq!(snapshot(&tree), before, "verified destination intact");
    drop(eng);

    // Next open finishes the deletion and finalises; the verified
    // destination is NOT renamed aside.
    let eng = engine(&fx);
    assert_eq!(eng.startup_cleanup().finalized.len(), 1);
    assert_eq!(snapshot(&tree), before);
    assert!(!item.payload_path.exists());
    assert!(eng.list().items.is_empty());
    let parent = tree.parent().unwrap();
    assert!(
        std::fs::read_dir(parent).unwrap().all(|e| !e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .contains("tidyard-partial")),
        "destination was not renamed aside"
    );
}

#[test]
fn n3_partial_payload_complete_destination_is_finalised_not_aside() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let before = snapshot(&tree);
    let mut eng = engine(&fx);
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    copy_tree_for_test(&item.payload_path, &tree);
    // Legacy crash shape: phase never persisted (still restoring)
    // and the payload is already partial.
    std::fs::remove_file(item.payload_path.join("pkg").join("index.js")).unwrap();
    craft_manifest_status(&item, "restoring", Some(&tree));
    drop(eng);

    let eng = engine(&fx);
    assert_eq!(eng.startup_cleanup().finalized.len(), 1);
    assert_eq!(
        snapshot(&tree),
        before,
        "complete destination kept in place"
    );
    assert!(!item.payload_path.exists(), "partial payload finished off");
    assert!(eng.list().items.is_empty());
}

#[cfg(unix)]
#[test]
fn n4_create_parent_refuses_symlink_diverted_ancestor() {
    let fx = fixture();
    let tree = fx.home.join("outer").join("inner").join("cache");
    std::fs::create_dir_all(&tree).unwrap();
    std::fs::write(tree.join("x.bin"), b"data").unwrap();
    let mut eng = engine(&fx);
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    // outer/ becomes a symlink elsewhere; inner/ is missing there.
    let elsewhere = fx.home.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::remove_dir_all(fx.home.join("outer")).unwrap();
    std::os::unix::fs::symlink(&elsewhere, fx.home.join("outer")).unwrap();

    let err = eng
        .restore(
            &item.uid,
            RestoreOptions {
                on_conflict: OnConflict::Refuse,
                create_parent: true,
            },
        )
        .unwrap_err();
    assert_eq!(err.kind(), "refused", "{err}");
    assert!(
        !elsewhere.join("inner").exists(),
        "no directories created inside the diverted target (N4)"
    );
    assert_eq!(eng.list().items.len(), 1, "still safely quarantined");

    // With the symlink gone, the whole chain is recreated.
    std::fs::remove_file(fx.home.join("outer")).unwrap();
    let restored = eng
        .restore(
            &item.uid,
            RestoreOptions {
                on_conflict: OnConflict::Refuse,
                create_parent: true,
            },
        )
        .unwrap();
    assert_eq!(
        std::fs::read(restored.restored_to.join("x.bin")).unwrap(),
        b"data"
    );
}

#[test]
fn n5_hashes_recorded_list_verified_damaged_restore_refuses() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let mut eng = engine(&fx);
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    assert_eq!(item.payload_status, "verified");
    let text = manifest_text(&item);
    assert!(text.contains("\"schema_version\": 2"), "{text}");
    assert!(
        text.contains("\"sha256\""),
        "per-file hashes stored: {text}"
    );
    let list = eng.list();
    assert_eq!(list.items[0].payload_status, "verified");
    assert!(list.problems.is_empty(), "{:?}", list.problems);

    // Same-size damage inside the payload.
    std::fs::write(
        item.payload_path.join("pkg").join("index.js"),
        b"console.log('no')\n",
    )
    .unwrap();
    let list = eng.list();
    assert_eq!(list.items.len(), 1, "damaged item still listed, flagged");
    assert_eq!(list.items[0].payload_status, "damaged");
    assert!(
        list.problems.iter().any(|p| p.message.contains("damaged")),
        "{:?}",
        list.problems
    );
    let err = eng
        .restore(&item.uid, RestoreOptions::default())
        .unwrap_err();
    assert_eq!(err.kind(), "refused", "{err}");
    assert!(item.payload_path.exists(), "damaged payload kept");
    assert!(!tree.exists(), "nothing restored");

    // Purge of a damaged payload still works and says so.
    // Same-size damage: actual inventoried bytes equal the
    // manifest count, reported as damaged.
    let purged = eng.purge(&item.uid).unwrap();
    assert!(!purged.payload_missing);
    assert!(purged.payload_damaged);
    assert_eq!(purged.apparent_bytes, item.apparent_bytes);
    assert!(
        purged.warnings.iter().any(|w| w.contains("damaged")),
        "{:?}",
        purged.warnings
    );
}

#[test]
fn n5_legacy_v1_manifest_unverified_list_and_restore() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let before = snapshot(&tree);
    let mut eng = engine(&fx);
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    craft_legacy_v1_manifest(&item);
    drop(eng);

    let mut eng = engine(&fx);
    let list = eng.list();
    assert_eq!(list.items.len(), 1, "v1 manifest still readable");
    assert_eq!(list.items[0].payload_status, "unverified");
    assert!(list.problems.is_empty(), "{:?}", list.problems);
    let restored = eng.restore(&item.uid, RestoreOptions::default()).unwrap();
    assert!(!restored.content_verified, "legacy restore is unverified");
    assert!(
        restored
            .warnings
            .iter()
            .any(|w| w.contains("unverified") || w.contains("could not be verified")),
        "{:?}",
        restored.warnings
    );
    assert_eq!(snapshot(&tree), before);
}

#[test]
fn n5_purge_missing_payload_reports_zero_bytes() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let mut eng = engine(&fx);
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    assert!(item.apparent_bytes > 0);
    std::fs::remove_dir_all(&item.payload_path).unwrap();

    let purged = eng.purge(&item.uid).unwrap();
    assert!(purged.payload_missing);
    assert_eq!(purged.apparent_bytes, 0, "not success bytes (N5)");
    assert_eq!(purged.allocated_bytes, 0);
    assert!(purged.may_free_zero_bytes);
    assert!(
        purged
            .warnings
            .iter()
            .any(|w| w.contains("already missing")),
        "{:?}",
        purged.warnings
    );
    let audit = eng.store().list_audit(10).unwrap();
    let purge_row = audit.iter().find(|a| a.action == "purge").unwrap();
    assert_eq!(purge_row.bytes_freed, Some(0));
    assert!(eng.list().items.is_empty(), "manifest record removed");
}

#[test]
fn aside_location_reported_after_recovery_crash() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let before = snapshot(&tree);
    let mut eng = engine(&fx);
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    // Earlier cleanup renamed a partial destination aside and
    // crashed before reverting/reporting.
    let aside = tree
        .parent()
        .unwrap()
        .join("node_modules.tidyard-partial-qtest");
    std::fs::create_dir_all(&aside).unwrap();
    std::fs::write(aside.join("partial.txt"), b"partial").unwrap();
    let text = manifest_text(&item)
        .replace("\"status\": \"active\"", "\"status\": \"restoring\"")
        .replace(
            "\"entries\"",
            &format!(
                "\"restore_destination\": {:?}, \"recovery_aside_path\": {:?}, \"entries\"",
                tree.to_string_lossy(),
                aside.to_string_lossy()
            ),
        );
    std::fs::write(
        item.payload_path.parent().unwrap().join("manifest.json"),
        text,
    )
    .unwrap();
    drop(eng);

    let eng = engine(&fx);
    let cleanup = eng.startup_cleanup();
    assert_eq!(
        cleanup.finalized.len(),
        1,
        "reverted to active: {cleanup:?}"
    );
    assert_eq!(cleanup.recovery_aside_paths, vec![aside.clone()]);
    assert!(
        cleanup
            .problems
            .iter()
            .any(|p| p.message.contains(&aside.display().to_string())),
        "{:?}",
        cleanup.problems
    );
    assert_eq!(eng.list().items.len(), 1);
    assert_eq!(snapshot(&item.payload_path), before);
    assert_eq!(
        std::fs::read(aside.join("partial.txt")).unwrap(),
        b"partial"
    );
}

/// Craft a manifest with a persisted restore destination and
/// recovery-aside record, simulating a cleanup that renamed a
/// partial destination aside and crashed before reporting it.
fn craft_aside_record(
    item: &tidyard_core::QuarantinedItem,
    status: &str,
    dest: &Path,
    aside: &Path,
) {
    let text = manifest_text(item)
        .replace(
            "\"status\": \"active\"",
            &format!("\"status\": \"{status}\""),
        )
        .replace(
            "\"entries\"",
            &format!(
                "\"restore_destination\": {:?}, \"recovery_aside_path\": {:?}, \"entries\"",
                dest.to_string_lossy(),
                aside.to_string_lossy()
            ),
        );
    std::fs::write(
        item.payload_path.parent().unwrap().join("manifest.json"),
        text,
    )
    .unwrap();
}

#[cfg(unix)]
#[test]
fn backslash_ancestor_name_round_trips_not_stranded() {
    // A Unix ancestor literally named `a\..\b` is one component,
    // not a traversal. Splitting the stored original_path on
    // backslash used to quarantine fine, then strand the payload
    // behind a manifest every later read called corrupt.
    let fx = fixture();
    let tree = fx.home.join(r"a\..\b").join("node_modules");
    std::fs::create_dir_all(tree.join("pkg")).unwrap();
    std::fs::write(tree.join("pkg").join("index.js"), b"data\n").unwrap();
    let before = snapshot(&tree);
    let mut eng = engine(&fx);
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    assert!(!tree.exists(), "source moved away");
    let list = eng.list();
    assert_eq!(
        list.items.len(),
        1,
        "listed, not stranded: {:?}",
        list.problems
    );
    assert!(list.problems.is_empty(), "{:?}", list.problems);
    drop(eng);

    // Reopen (cleanup + manifest validation) and restore.
    let mut eng = engine(&fx);
    assert!(eng.startup_cleanup().problems.is_empty());
    assert_eq!(eng.list().items.len(), 1);
    let restored = eng.restore(&item.uid, RestoreOptions::default()).unwrap();
    assert_eq!(restored.restored_to, tree);
    assert_eq!(snapshot(&tree), before, "byte-identical round trip");
}

#[cfg(unix)]
#[test]
fn aside_record_kept_when_active_parent_diverted_or_missing() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let mut eng = engine(&fx);
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    let aside = tree
        .parent()
        .unwrap()
        .join("node_modules.tidyard-partial-qtest");
    std::fs::create_dir_all(&aside).unwrap();
    std::fs::write(aside.join("partial.txt"), b"partial").unwrap();
    craft_aside_record(&item, "active", &tree, &aside);
    drop(eng);

    // Parent diverted: the recorded aside path now looks inside
    // elsewhere/ (where nothing is), but the real partial copy is
    // still in the hidden real folder. The record must be kept,
    // not cleared as if the aside were absent.
    let project = fx.home.join("project");
    let project_real = fx.home.join("project-real");
    let elsewhere = fx.home.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::rename(&project, &project_real).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &project).unwrap();
    let eng = engine(&fx);
    let cleanup = eng.startup_cleanup();
    assert!(
        cleanup.recovery_aside_paths.is_empty(),
        "aside not proven in diverted parent: {cleanup:?}"
    );
    assert!(
        cleanup.problems.iter().any(|p| {
            p.message.contains(&aside.display().to_string())
                && p.message.contains("record was kept")
        }),
        "{:?}",
        cleanup.problems
    );
    assert!(
        manifest_text(&item).contains("recovery_aside_path"),
        "aside record kept while parent diverted"
    );
    assert_eq!(eng.list().items.len(), 1, "item stays active/undoable");
    drop(eng);

    // Parent missing entirely: same, absence cannot be proven.
    std::fs::remove_file(&project).unwrap();
    let eng = engine(&fx);
    let cleanup = eng.startup_cleanup();
    assert!(cleanup.recovery_aside_paths.is_empty(), "{cleanup:?}");
    assert!(
        cleanup
            .problems
            .iter()
            .any(|p| p.message.contains("record was kept")),
        "{:?}",
        cleanup.problems
    );
    assert!(
        manifest_text(&item).contains("recovery_aside_path"),
        "aside record kept while parent missing"
    );
    drop(eng);

    // Folder back: now the aside is reported and the record cleared.
    std::fs::rename(&project_real, &project).unwrap();
    let eng = engine(&fx);
    let cleanup = eng.startup_cleanup();
    assert_eq!(cleanup.recovery_aside_paths, vec![aside.clone()]);
    assert!(
        cleanup
            .problems
            .iter()
            .any(|p| p.message.contains("was preserved at")),
        "{:?}",
        cleanup.problems
    );
    assert!(
        !manifest_text(&item).contains("recovery_aside_path"),
        "aside record cleared once reported"
    );
    assert_eq!(
        std::fs::read(aside.join("partial.txt")).unwrap(),
        b"partial",
        "partial copy untouched throughout"
    );
}

#[cfg(unix)]
#[test]
fn aside_record_kept_when_restoring_parent_diverted() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let before = snapshot(&tree);
    let mut eng = engine(&fx);
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    let aside = tree
        .parent()
        .unwrap()
        .join("node_modules.tidyard-partial-qtest");
    std::fs::create_dir_all(&aside).unwrap();
    std::fs::write(aside.join("partial.txt"), b"partial").unwrap();
    craft_aside_record(&item, "restoring", &tree, &aside);
    drop(eng);

    // Divert the parent: destination and aside both look missing
    // in the diverted target. Reverting to active must keep the
    // aside record instead of clearing it unreported.
    let project = fx.home.join("project");
    let project_real = fx.home.join("project-real");
    let elsewhere = fx.home.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::rename(&project, &project_real).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &project).unwrap();
    let eng = engine(&fx);
    let cleanup = eng.startup_cleanup();
    assert_eq!(cleanup.finalized.len(), 1, "reverted: {cleanup:?}");
    assert!(
        cleanup.recovery_aside_paths.is_empty(),
        "aside not proven in diverted parent: {cleanup:?}"
    );
    assert!(
        cleanup.problems.iter().any(|p| {
            p.message.contains(&aside.display().to_string())
                && p.message.contains("record was kept")
        }),
        "{:?}",
        cleanup.problems
    );
    let text = manifest_text(&item);
    assert!(text.contains("\"active\""), "back to active: {text}");
    assert!(
        text.contains("recovery_aside_path"),
        "aside record kept on the reverted item: {text}"
    );
    assert_eq!(snapshot(&item.payload_path), before, "payload kept");
    assert!(
        std::fs::read_dir(&elsewhere).unwrap().next().is_none(),
        "nothing created in the diverted target"
    );
    drop(eng);

    // Folder back: the kept record is reported, then cleared.
    std::fs::remove_file(&project).unwrap();
    std::fs::rename(&project_real, &project).unwrap();
    let eng = engine(&fx);
    let cleanup = eng.startup_cleanup();
    assert_eq!(cleanup.recovery_aside_paths, vec![aside.clone()]);
    assert!(
        !manifest_text(&item).contains("recovery_aside_path"),
        "aside record cleared once reported"
    );
    assert_eq!(
        std::fs::read(aside.join("partial.txt")).unwrap(),
        b"partial"
    );
}

#[test]
fn aside_record_cleared_when_provably_absent_in_intact_parent() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let mut eng = engine(&fx);
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    // Recorded aside, but nothing there and the parent is intact:
    // provably absent, so the record clears silently.
    let aside = tree
        .parent()
        .unwrap()
        .join("node_modules.tidyard-partial-qtest");
    craft_aside_record(&item, "active", &tree, &aside);
    drop(eng);

    let eng = engine(&fx);
    let cleanup = eng.startup_cleanup();
    assert!(cleanup.recovery_aside_paths.is_empty(), "{cleanup:?}");
    assert!(cleanup.problems.is_empty(), "{:?}", cleanup.problems);
    assert!(
        !manifest_text(&item).contains("recovery_aside_path"),
        "provably-absent aside record cleared"
    );
    assert_eq!(eng.list().items.len(), 1);
}

#[test]
fn damaged_payload_purge_reports_actual_inventoried_bytes() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let index_len = std::fs::metadata(tree.join("pkg").join("index.js"))
        .unwrap()
        .len();
    let mut eng = engine(&fx);
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    // Damage: one file gone (5 bytes), one shrunk to 3 bytes.
    std::fs::remove_file(item.payload_path.join("pkg").join("lib").join("data.bin")).unwrap();
    std::fs::write(item.payload_path.join("pkg").join("index.js"), b"hi\n").unwrap();
    let expected = item.apparent_bytes - 5 - (index_len - 3);
    assert!(expected < item.apparent_bytes);

    let purged = eng.purge(&item.uid).unwrap();
    assert!(purged.payload_damaged);
    assert!(!purged.payload_missing);
    assert_eq!(
        purged.apparent_bytes, expected,
        "actual inventoried bytes, not manifest bytes"
    );
    assert!(purged.allocated_bytes <= item.allocated_bytes);
    assert!(!purged.may_free_zero_bytes, "owned bytes were freed");
    assert!(
        purged.warnings.iter().any(|w| w.contains("damaged")),
        "{:?}",
        purged.warnings
    );
    let audit = eng.store().list_audit(10).unwrap();
    let purge_row = audit.iter().find(|a| a.action == "purge").unwrap();
    assert_eq!(purge_row.bytes_freed, Some(expected as i64));
    let detail = purge_row.detail_json.as_deref().unwrap();
    assert!(
        detail.contains(&format!("\"apparent_bytes\":{expected}")),
        "{detail}"
    );
    assert!(detail.contains("\"payload_damaged\":true"), "{detail}");
    assert!(!item.payload_path.exists());
    assert!(eng.list().items.is_empty());
}

#[cfg(unix)]
#[test]
fn uninventoriable_damaged_payload_purge_reports_zero_bytes() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let mut eng = engine(&fx);
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    assert!(item.apparent_bytes > 0);
    // A name inventory must refuse (drive/ADS colon): the damaged
    // payload cannot be inventoried, so no bytes may be claimed.
    std::fs::write(item.payload_path.join("a:b"), b"extra").unwrap();

    let purged = eng.purge(&item.uid).unwrap();
    assert!(purged.payload_damaged);
    assert_eq!(purged.apparent_bytes, 0, "unknown is never claimed freed");
    assert_eq!(purged.allocated_bytes, 0);
    assert!(purged.may_free_zero_bytes);
    let audit = eng.store().list_audit(10).unwrap();
    let purge_row = audit.iter().find(|a| a.action == "purge").unwrap();
    assert_eq!(purge_row.bytes_freed, Some(0));
    assert!(
        purge_row
            .detail_json
            .as_deref()
            .unwrap()
            .contains("\"apparent_bytes\":0"),
        "{:?}",
        purge_row.detail_json
    );
    assert!(!item.payload_path.exists(), "payload still deleted");
}

#[test]
fn cleanup_purging_damaged_payload_audits_actual_bytes() {
    let fx = fixture();
    let tree = make_tree(&fx.home);
    let mut eng = engine(&fx);
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    // Interrupted purge of a damaged (shrunk) payload.
    std::fs::remove_file(item.payload_path.join("pkg").join("lib").join("data.bin")).unwrap();
    let expected = item.apparent_bytes - 5;
    craft_manifest_status(&item, "purging", None);
    drop(eng);

    let eng = engine(&fx);
    assert_eq!(eng.startup_cleanup().finalized.len(), 1);
    assert!(!item.payload_path.exists());
    let audit = eng.store().list_audit(10).unwrap();
    let row = audit
        .iter()
        .find(|a| {
            a.action == "cleanup"
                && a.detail_json
                    .as_deref()
                    .map(|d| d.contains("finished interrupted purge (payload damaged)"))
                    .unwrap_or(false)
        })
        .unwrap();
    assert_eq!(row.bytes_freed, Some(expected as i64));
    assert!(
        row.detail_json
            .as_deref()
            .unwrap()
            .contains(&format!("\"apparent_bytes\":{expected}")),
        "{:?}",
        row.detail_json
    );
}
