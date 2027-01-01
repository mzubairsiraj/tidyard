use std::fs;
use tidyard_core::{scan, Category, ScanOptions};

fn write(path: &std::path::Path, bytes: usize) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, vec![b'x'; bytes]).unwrap();
}

#[test]
fn totals_and_categories() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(&root.join("src/main.rs"), 1000);
    write(&root.join("node_modules/react/index.js"), 5000);
    write(&root.join("node_modules/react/dist/bundle.js"), 3000);
    write(&root.join("target/debug/app"), 9000);
    write(&root.join(".git/objects/pack/pack-1.pack"), 2000);

    let report = scan(root, &ScanOptions::default()).unwrap();
    assert_eq!(report.totals.files, 5);
    assert_eq!(report.totals.apparent_bytes, 20_000);
    assert_eq!(report.totals.errors, 0);
    // Allocated is at least apparent here (no sparse files), block-rounded.
    assert!(report.totals.allocated_bytes >= report.totals.apparent_bytes);

    let cat = |c: Category| {
        report
            .categories
            .iter()
            .find(|t| t.category == c)
            .unwrap_or_else(|| panic!("missing category {c:?}"))
    };
    // Outermost wins: dist inside node_modules stays node_modules.
    assert_eq!(cat(Category::NodeModules).apparent_bytes, 8000);
    assert_eq!(cat(Category::NodeModules).files, 2);
    assert_eq!(cat(Category::RustTarget).apparent_bytes, 9000);
    assert_eq!(cat(Category::Git).apparent_bytes, 2000);
    assert_eq!(cat(Category::Other).apparent_bytes, 1000);

    // Largest file and dir rollup.
    assert!(report.top_files[0].path.ends_with("target/debug/app"));
    let nm = report
        .top_dirs
        .iter()
        .find(|d| d.path.ends_with("node_modules"))
        .expect("node_modules in top dirs");
    assert_eq!(nm.files, 2);
    assert_eq!(nm.apparent_bytes, 8000);

    // Report serializes to JSON with the expected shape.
    let json = serde_json::to_value(&report).unwrap();
    assert_eq!(json["totals"]["files"], 5);
    assert!(json["categories"].is_array());
}

#[test]
fn empty_dir_and_bad_path() {
    let dir = tempfile::tempdir().unwrap();
    let report = scan(dir.path(), &ScanOptions::default()).unwrap();
    assert_eq!(report.totals.files, 0);
    assert_eq!(report.totals.apparent_bytes, 0);

    let file = dir.path().join("a.txt");
    fs::write(&file, b"hi").unwrap();
    assert!(scan(&file, &ScanOptions::default()).is_err());
    assert!(scan(&dir.path().join("missing"), &ScanOptions::default()).is_err());
}

#[cfg(unix)]
#[test]
fn hardlinks_counted_once_for_allocated() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let original = root.join("big.bin");
    write(&original, 100_000);
    fs::hard_link(&original, root.join("big-link.bin")).unwrap();

    let report = scan(root, &ScanOptions::default()).unwrap();
    assert_eq!(report.totals.files, 2);
    // Apparent counts each link; allocated counts the blocks once.
    assert_eq!(report.totals.apparent_bytes, 200_000);
    assert!(
        report.totals.allocated_bytes < 150_000,
        "allocated {} should not double-count the hardlink",
        report.totals.allocated_bytes
    );
}

#[cfg(unix)]
#[test]
fn symlinks_not_followed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(&root.join("real/file.txt"), 4000);
    std::os::unix::fs::symlink(root.join("real"), root.join("link-to-real")).unwrap();
    std::os::unix::fs::symlink(root.join("real/file.txt"), root.join("link.txt")).unwrap();

    let report = scan(root, &ScanOptions::default()).unwrap();
    assert_eq!(report.totals.files, 1);
    assert_eq!(report.totals.symlinks, 2);
    assert_eq!(report.totals.apparent_bytes, 4000);
}

#[test]
fn newest_file_mtime_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    write(&dir.path().join("a.txt"), 10);
    let report = scan(dir.path(), &ScanOptions::default()).unwrap();
    let mtime = report
        .totals
        .newest_file_mtime_unix
        .expect("file mtime reported");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    assert!((now - mtime).abs() < 60, "mtime {mtime} vs now {now}");

    let empty = tempfile::tempdir().unwrap();
    let report = scan(empty.path(), &ScanOptions::default()).unwrap();
    assert_eq!(report.totals.newest_file_mtime_unix, None);
}

#[cfg(unix)]
#[test]
fn category_newest_mtime_is_per_category_not_root_total() {
    // L3: a fresh file in one category must not make another
    // category look recently active.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(&root.join("node_modules/dep/index.js"), 100);
    write(&root.join("target/debug/app"), 100);
    let epoch = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
        - 90 * 86_400;
    let out = std::process::Command::new("touch")
        .args(["-d", &format!("@{epoch}")])
        .arg(root.join("target/debug/app"))
        .output()
        .unwrap();
    assert!(out.status.success());
    let report = scan(root, &ScanOptions::default()).unwrap();
    let cat = |c: Category| {
        report
            .categories
            .iter()
            .find(|t| t.category == c)
            .unwrap()
            .newest_file_mtime_unix
            .unwrap()
    };
    assert!(
        cat(Category::NodeModules) > epoch + 86_400,
        "fresh category"
    );
    assert_eq!(cat(Category::RustTarget), epoch, "old category stays old");
    assert!(report.totals.newest_file_mtime_unix.unwrap() > epoch);
}
