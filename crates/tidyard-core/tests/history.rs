//! Phase 4 acceptance: migration from empty, round-trip, diff over a
//! changing fixture (two recorded scans), report shape, corrupt DB.

use std::fs;
use tidyard_core::{
    build_plan, build_report, Category, Evidence, GroupBy, HistoryStore, Item, ScanSnapshot,
    Verdict,
};

fn item(id: &str, cat: Category, allocated: u64, verdict: Verdict) -> Item {
    let mut item = Item::new(id.into(), cat, id.trim_start_matches("fs:").into());
    item.project = Some("proj".into());
    item.apparent_bytes = allocated - 100;
    item.allocated_bytes = allocated;
    item.verdict = verdict;
    item.reasons.push("test reason".into());
    item.evidence.push(Evidence::pass("age", "90d old"));
    if verdict == Verdict::Remove {
        item.reclaimable_bytes = Some(allocated);
    }
    item
}

#[test]
fn migration_from_empty_and_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("nested/history.db");
    let mut store = HistoryStore::open(&db).unwrap();
    assert!(db.exists(), "DB file created incl. parent dirs");
    assert_eq!(store.scan_count().unwrap(), 0);
    assert!(store.latest_scan().unwrap().is_none());

    let items = vec![
        item(
            "fs:/yard/a/node_modules",
            Category::NodeModules,
            10_000,
            Verdict::Remove,
        ),
        item("fs:/yard/b", Category::Other, 2_000, Verdict::KeepActive),
    ];
    let plan = build_plan(&items, 1_700_000_000);
    let snap = ScanSnapshot::new(vec!["/yard".into()], items, 100, 110);
    let id = store.record_scan(&snap, Some(&plan)).unwrap();
    assert_eq!(store.scan_count().unwrap(), 1);

    // Reopen: migration is idempotent, data survives.
    drop(store);
    let store = HistoryStore::open(&db).unwrap();
    let latest = store.latest_scan().unwrap().expect("one scan");
    assert_eq!(latest.id, Some(id));
    assert_eq!(latest.roots, vec!["/yard".to_string()]);
    assert_eq!(latest.totals.allocated_bytes, 12_000);
    assert_eq!(latest.totals.reclaimable_bytes, 10_000);
    assert_eq!(latest.items.len(), 2);
    let nm = latest
        .items
        .iter()
        .find(|i| i.category == Category::NodeModules)
        .unwrap();
    assert_eq!(nm.verdict, Verdict::Remove);
    assert_eq!(nm.reclaimable_bytes, Some(10_000));
    assert_eq!(nm.reasons, vec!["test reason".to_string()]);
    assert_eq!(nm.evidence.len(), 1);
    assert!(store.previous_scan(id).unwrap().is_none());
}

#[test]
fn two_scans_diff_and_report_shape() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = HistoryStore::open(&dir.path().join("history.db")).unwrap();

    let first = ScanSnapshot::new(
        vec!["/yard".into()],
        vec![
            item(
                "fs:/yard/a/node_modules",
                Category::NodeModules,
                10_000,
                Verdict::Remove,
            ),
            item(
                "fs:/yard/gone",
                Category::Other,
                4_000,
                Verdict::NeedsDecision,
            ),
        ],
        100,
        110,
    );
    store.record_scan(&first, None).unwrap();

    // Fixture changes: node_modules grows, "gone" disappears, cache appears.
    let second = ScanSnapshot::new(
        vec!["/yard".into()],
        vec![
            item(
                "fs:/yard/a/node_modules",
                Category::NodeModules,
                25_000,
                Verdict::Remove,
            ),
            item(
                "fs:/yard/.npm",
                Category::PackageCache,
                6_000,
                Verdict::Remove,
            ),
        ],
        200,
        210,
    );
    store.record_scan(&second, None).unwrap();

    let report = build_report(&store, GroupBy::Category, Some(1_000)).unwrap();
    assert_eq!(report.scan_count, 2);
    assert!(report.over_budget, "31k reclaimable > 1k budget");
    let latest = report.latest.as_ref().unwrap();
    // Report numbers identical to the recorded scan totals.
    assert_eq!(latest.totals.allocated_bytes, 31_000);
    assert_eq!(latest.totals.reclaimable_bytes, 31_000);
    assert_eq!(report.groups.len(), 2);
    assert_eq!(report.groups[0].name, "node_modules");

    let diff = report.diff.as_ref().expect("diff vs previous");
    assert_eq!(diff.delta_allocated_bytes, 31_000 - 14_000);
    assert_eq!(diff.delta_reclaimable_bytes, 31_000 - 10_000);
    assert_eq!(diff.new_count, 1);
    assert_eq!(diff.gone_count, 1);
    assert_eq!(diff.top_movers.len(), 1);
    assert_eq!(diff.top_movers[0].delta_allocated_bytes, 15_000);

    // JSON shape.
    let value = serde_json::to_value(&report).unwrap();
    assert_eq!(value["latest"]["totals"]["allocated_bytes"], 31_000);
    assert_eq!(value["diff"]["delta_allocated_bytes"], 17_000);
    assert_eq!(value["over_budget"], true);
    assert!(value["groups"].is_array());

    // No budget configured => never over budget.
    let report = build_report(&store, GroupBy::Project, None).unwrap();
    assert!(!report.over_budget);
    assert_eq!(report.groups[0].name, "proj");

    // History listing, newest first.
    let scans = store.list_scans(10).unwrap();
    assert_eq!(scans.len(), 2);
    assert!(scans[0].id > scans[1].id);
}

#[test]
fn empty_history_report_is_clear() {
    let dir = tempfile::tempdir().unwrap();
    let store = HistoryStore::open(&dir.path().join("history.db")).unwrap();
    let report = build_report(&store, GroupBy::Category, None).unwrap();
    assert!(report.latest.is_none());
    assert!(report
        .message
        .as_deref()
        .unwrap()
        .contains("no history yet"));
    assert!(!report.over_budget);
}

#[test]
fn corrupt_db_is_clear_error_not_panic() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("history.db");
    fs::write(
        &db,
        b"this is not a sqlite database at all, just text padding......",
    )
    .unwrap();
    let err = match HistoryStore::open(&db) {
        Ok(_) => panic!("corrupt DB must error"),
        Err(e) => e,
    };
    let text = err.to_string();
    assert!(text.contains("history database"), "{text}");
}

#[test]
fn retention_prunes_old_scans_items_and_plans() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = HistoryStore::open(&dir.path().join("history.db")).unwrap();
    let mut last_id = 0;
    for i in 0..5 {
        let items = vec![item(
            "fs:/yard/a/node_modules",
            Category::NodeModules,
            10_000 + i * 100,
            Verdict::Remove,
        )];
        let plan = build_plan(&items, 1_700_000_000 + i as i64);
        let snap = ScanSnapshot::new(vec!["/yard".into()], items, i as i64, i as i64 + 1);
        last_id = store.record_scan_retaining(&snap, Some(&plan), 2).unwrap();
    }
    assert_eq!(store.scan_count().unwrap(), 2, "only newest 2 kept");
    let scans = store.list_scans(10).unwrap();
    assert_eq!(scans[0].id, last_id);
    assert!(store.previous_scan(last_id).unwrap().is_some());
    // Pruned scans' items/plans cascaded away: latest still loads fully.
    let latest = store.latest_scan().unwrap().unwrap();
    assert_eq!(latest.items.len(), 1);
    assert_eq!(latest.totals.allocated_bytes, 10_400);
}
