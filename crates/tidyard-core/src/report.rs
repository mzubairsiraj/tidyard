//! Serializable scan report — the contract shared by CLI `--json` output
//! and, later, the Tauri GUI.

use crate::category::Category;
use serde::Serialize;
use std::path::PathBuf;

#[derive(Debug, Clone, Default, Serialize)]
pub struct Totals {
    pub files: u64,
    pub dirs: u64,
    pub symlinks: u64,
    /// Sum of file lengths.
    pub apparent_bytes: u64,
    /// Bytes actually allocated on disk (Unix: blocks*512), with hardlinked
    /// files counted once. On Windows: GetCompressedFileSizeW rounded to
    /// cluster size (Phase 7 prep; runtime validation pending).
    pub allocated_bytes: u64,
    /// Entries that could not be read (permission errors etc.). Recorded,
    /// never fatal.
    pub errors: u64,
    /// Newest file modification time seen (unix seconds), if any file
    /// reported one. Agent-activity signal (Phase C evidence;
    /// Phase 7 D7): a recent mtime suggests something may be
    /// working in the tree. Evidence only by default; it
    /// downgrades REMOVE to Check first only when
    /// `recent_activity_blocks_remove` is explicitly on, and its
    /// absence never proves inactivity.
    pub newest_file_mtime_unix: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CategoryTotal {
    pub category: Category,
    pub label: String,
    pub files: u64,
    pub apparent_bytes: u64,
    pub allocated_bytes: u64,
    /// Newest file mtime among files in this category
    /// (Phase 7 review L3: per-category, not the scan-root
    /// total, so activity is attributed to the right item).
    pub newest_file_mtime_unix: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DirTotal {
    pub path: PathBuf,
    pub files: u64,
    pub apparent_bytes: u64,
    pub allocated_bytes: u64,
    /// Newest file mtime in this directory's subtree (Phase 7:
    /// per-item recent-activity signal for discovery leaves).
    pub newest_file_mtime_unix: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileTotal {
    pub path: PathBuf,
    pub apparent_bytes: u64,
    pub allocated_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScanReport {
    pub root: PathBuf,
    pub totals: Totals,
    /// Sorted by allocated bytes, descending. Only non-empty categories.
    pub categories: Vec<CategoryTotal>,
    /// Largest directories by subtree allocated bytes (root excluded).
    pub top_dirs: Vec<DirTotal>,
    /// Largest individual files by allocated bytes.
    pub top_files: Vec<FileTotal>,
    pub elapsed_ms: u64,
}
