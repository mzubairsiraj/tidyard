//! Tidyard core engine.
//!
//! Phase 5 scope: a read-only, parallel directory scanner, Docker
//! read-only accounting (see `docker`), Git worktree safety
//! classification (see `git`), unified into one item model (see `item`)
//! with discovery of known locations and TOML config (see `discovery`,
//! `config`), accounting for
//! storage by category, with apparent vs. allocated bytes and hardlink dedup.
//! No deletion anywhere — classification (see `classifier`) and the dry-run
//! reclaim plan (see `plan`) are labels and documentation only; scan
//! snapshots persist to Tidyard's own SQLite history DB (see `history`)
//! for diffs/reports. Reclaim comes later
//! (see `docs/` and the MVP architecture document).
//!
//! Design notes:
//! - Walking uses the `ignore` crate's `WalkParallel` (the ripgrep engine):
//!   proven parallel traversal, symlink-safe by default, permissively
//!   licensed (Unlicense OR MIT). We disable its gitignore/hidden filtering —
//!   a storage scanner must see *everything*, including ignored build output.
//! - We descend into categorized directories (`node_modules`, `target`, …)
//!   because totals must be exact; categorization is a label derived from
//!   path components, not a pruning rule. Speed comes from parallelism and
//!   from keeping per-thread aggregates that merge once at the end.
//! - Allocated size on Unix is `blocks * 512` (`MetadataExt`), so sparse
//!   files report honestly. On Windows it is `GetCompressedFileSizeW`
//!   rounded to cluster size with file-id hardlink dedup (Phase 7 prep,
//!   cross-compiled only — runtime validation pending, see `winapi`).

pub mod category;
pub mod classifier;
pub mod config;
pub mod discovery;
pub mod docker;
pub mod doctor;
pub mod git;
pub mod history;
pub mod item;
pub mod plan;
pub mod process;
pub mod report;
pub mod scan;
#[cfg(windows)]
pub mod winapi;

pub use category::Category;
pub use classifier::{classify_items, ClassifyContext};
pub use config::{
    config_path, config_to_toml, home_dir, load_config, parse_config, CategoryToggles, Config,
    ConfigError, OsKind,
};
pub use discovery::{discover, known_locations, DiscoveryOptions, DiscoveryReport};
pub use docker::{docker_report, docker_report_at, DockerEndpoint, DockerError, DockerReport};
pub use doctor::{doctor, CheckStatus, DoctorCheck, DoctorReport};
pub use git::{worktrees_report, GitError, WorktreeInfo, WorktreesReport};
pub use history::{
    build_report, data_dir, diff_snapshots, group_totals, history_db_path, over_budget, GroupBy,
    GroupTotal, HistoryError, HistoryReport, HistoryStore, ScanDiff, ScanMeta, ScanSnapshot,
    SnapshotTotals,
};
pub use item::{
    category_totals, items_from_docker, items_from_scan, items_from_worktrees, Evidence, Item,
    Verdict,
};
pub use plan::{build_plan, Plan, PlanAction};
pub use process::apply_process_check;
pub use report::{CategoryTotal, DirTotal, FileTotal, ScanReport, Totals};
pub use scan::{scan, ScanError, ScanOptions};

/// Humanize a byte count (binary units, one decimal).
pub fn humanize(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::humanize;

    #[test]
    fn humanize_units() {
        assert_eq!(humanize(0), "0 B");
        assert_eq!(humanize(512), "512 B");
        assert_eq!(humanize(1024), "1.0 KiB");
        assert_eq!(humanize(1536), "1.5 KiB");
        assert_eq!(humanize(5 * 1024 * 1024 * 1024), "5.0 GiB");
    }
}
