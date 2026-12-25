//! Tidyard core engine.
//!
//! Spike 1–3 scope: a read-only, parallel directory scanner, Docker
//! read-only accounting (see `docker`), and Git worktree safety
//! classification (see `git`), accounting for
//! storage by category, with apparent vs. allocated bytes and hardlink dedup.
//! No deletion anywhere — classification, planning and reclaim come later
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
//!   files report honestly. On Windows we currently fall back to apparent
//!   size; see the TODO in `allocated_size`.

pub mod category;
pub mod docker;
pub mod git;
pub mod report;
pub mod scan;

pub use category::Category;
pub use docker::{
    docker_report, docker_report_at, DockerEndpoint, DockerError, DockerReport, Verdict,
};
pub use git::{worktrees_report, GitError, WorktreeInfo, WorktreesReport};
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
