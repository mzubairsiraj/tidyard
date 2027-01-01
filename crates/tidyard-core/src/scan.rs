//! Parallel read-only scanner (Spike 1).
//!
//! Accounting rules:
//! - Apparent bytes = sum of file lengths (each hardlink counted).
//! - Allocated bytes = on-disk blocks (Unix `blocks * 512`), hardlinked
//!   files counted once via `(device, inode)` dedup, plus directory blocks
//!   so totals are comparable to `du`. Symlink targets are never followed
//!   and symlink entries themselves contribute no bytes.
//! - Permission/read errors are counted in `totals.errors`, never fatal.

use crate::category::Category;
use crate::report::{CategoryTotal, DirTotal, FileTotal, ScanReport, Totals};
use ignore::{DirEntry, Error as WalkError, WalkBuilder, WalkState};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct ScanOptions {
    /// How many top dirs/files to report.
    pub top_n: usize,
    /// Walker threads; 0 = choose automatically.
    pub threads: usize,
    /// Do not cross filesystem boundaries (Unix device check via the
    /// walker; on Windows this is best-effort — see Phase 7 validation).
    pub stay_on_device: bool,
    /// Collect largest-files list. Discovery turns this off (it only
    /// needs directory aggregates) — Phase 5 benchmark hotspot.
    pub include_top_files: bool,
}

impl Default for ScanOptions {
    fn default() -> Self {
        ScanOptions {
            top_n: 20,
            threads: 0,
            stay_on_device: false,
            include_top_files: true,
        }
    }
}

#[derive(Debug)]
pub enum ScanError {
    NotADirectory(PathBuf),
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

impl fmt::Display for ScanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ScanError::NotADirectory(p) => write!(f, "not a directory: {}", p.display()),
            ScanError::Io { path, source } => {
                write!(f, "cannot scan {}: {source}", path.display())
            }
        }
    }
}

impl std::error::Error for ScanError {}

/// Allocated bytes for a file/dir.
///
/// Unix: `blocks * 512` — honest for sparse files.
/// Windows: Explorer "Size on disk" = stored bytes rounded up to the
/// volume cluster size. For ordinary files stored == apparent, so the
/// result is pure arithmetic (Phase C: no per-file syscall — validation
/// measured 721k files in 80-89 s with a `GetCompressedFileSizeW` +
/// handle-open per file). Only compressed/sparse/cloud-recall files,
/// where stored can differ from apparent, still query
/// `GetCompressedFileSizeW`. Directories contribute 0 (Explorer sums
/// files). Any failure falls back to apparent size — an overestimate,
/// never an underestimate that would hide storage. See `winapi`.
#[cfg(unix)]
fn allocated_size(_path: &Path, md: &Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    md.blocks() * 512
}

#[cfg(windows)]
fn allocated_size(path: &Path, md: &Metadata) -> u64 {
    use std::os::windows::fs::MetadataExt;
    crate::winapi::allocated_bytes(path, md.len(), md.file_attributes()).unwrap_or(md.len())
}

/// Round `bytes` up to a whole number of `cluster`-sized allocation
/// units. Pure; shared by the Windows allocated-size paths and tested
/// on every OS.
#[cfg(any(windows, test))]
pub(crate) fn cluster_rounded(bytes: u64, cluster: u64) -> u64 {
    let cluster = cluster.max(1);
    bytes.div_ceil(cluster) * cluster
}

/// Windows file attributes where stored bytes can differ from apparent
/// size, so allocated size must be queried, not computed:
/// COMPRESSED, SPARSE_FILE, OFFLINE, RECALL_ON_OPEN,
/// RECALL_ON_DATA_ACCESS (cloud placeholders). Everything else stores
/// exactly `apparent` bytes.
#[cfg(any(windows, test))]
pub(crate) fn stored_size_needs_query(file_attributes: u32) -> bool {
    const COMPRESSED: u32 = 0x0000_0800;
    const SPARSE_FILE: u32 = 0x0000_0200;
    const OFFLINE: u32 = 0x0000_1000;
    const RECALL_ON_OPEN: u32 = 0x0004_0000;
    const RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
    file_attributes & (COMPRESSED | SPARSE_FILE | OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS)
        != 0
}

#[cfg(not(any(unix, windows)))]
fn allocated_size(_path: &Path, md: &Metadata) -> u64 {
    md.len()
}

/// `(volume/device, file index/inode)` for hardlink dedup; `None`
/// when the file has a single link or identity cannot be proven
/// (then the file is counted — for a genuinely hardlinked file whose
/// identity query failed this can double-count allocated bytes;
/// Phase 7 validation checks this against a pnpm-style fixture).
///
/// Windows note: identity needs an opened handle
/// (`GetFileInformationByHandle`), i.e. extra syscalls per non-empty
/// file. Accepted for correctness (pnpm stores are hardlink farms);
/// Phase 7 benchmark on real Windows decides if it needs narrowing.
#[cfg(unix)]
fn hardlink_key(_path: &Path, md: &Metadata) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    if md.nlink() > 1 {
        Some((md.dev(), md.ino()))
    } else {
        None
    }
}

#[cfg(windows)]
fn hardlink_key(path: &Path, md: &Metadata) -> Option<(u64, u64)> {
    if md.len() == 0 {
        return None; // allocated is 0 either way
    }
    let (volume, index, links) = crate::winapi::file_identity(path)?;
    if links > 1 {
        Some((volume, index))
    } else {
        None
    }
}

#[cfg(not(any(unix, windows)))]
fn hardlink_key(_path: &Path, _md: &Metadata) -> Option<(u64, u64)> {
    None
}

#[derive(Default, Clone, Copy)]
struct Agg {
    files: u64,
    apparent: u64,
    allocated: u64,
    /// Newest file mtime in the aggregate (Phase 7 per-dir
    /// recent-activity signal; rolled up with the bytes).
    newest_file_mtime_unix: Option<i64>,
}

impl Agg {
    fn add(&mut self, other: Agg) {
        self.files += other.files;
        self.apparent += other.apparent;
        self.allocated += other.allocated;
        if let Some(mtime) = other.newest_file_mtime_unix {
            if self.newest_file_mtime_unix.is_none_or(|cur| mtime > cur) {
                self.newest_file_mtime_unix = Some(mtime);
            }
        }
    }
}

#[derive(Default)]
struct Shared {
    totals: Totals,
    categories: HashMap<Category, Agg>,
    /// Direct (non-recursive) aggregates per directory; rolled up later.
    dirs: HashMap<PathBuf, Agg>,
    top_files: Vec<FileTotal>,
}

struct Visitor {
    root: PathBuf,
    top_n: usize,
    include_top_files: bool,
    shared: Arc<Mutex<Shared>>,
    seen_hardlinks: Arc<Mutex<HashSet<(u64, u64)>>>,
    // Per-thread aggregates, merged into `shared` on drop.
    totals: Totals,
    categories: HashMap<Category, Agg>,
    dirs: HashMap<PathBuf, Agg>,
    top_files: Vec<FileTotal>,
    /// Hardlink keys this thread has already resolved against the
    /// shared set; repeats skip the shared mutex (Phase C).
    local_seen_hardlinks: HashSet<(u64, u64)>,
    /// Direct-aggregate cache for the most recent parent directory:
    /// the walker visits siblings consecutively, so most files avoid
    /// a PathBuf allocation + hash of a long path (Phase C).
    cur_parent: Option<PathBuf>,
    cur_parent_agg: Agg,
}

impl Visitor {
    fn record_error(&mut self) {
        self.totals.errors += 1;
    }

    fn visit_entry(&mut self, entry: &DirEntry) {
        let path = entry.path();
        let Some(file_type) = entry.file_type() else {
            // The root itself has no file type in some walker versions.
            if path != self.root {
                self.record_error();
            }
            return;
        };

        if file_type.is_symlink() {
            self.totals.symlinks += 1;
            return;
        }

        let md = match entry.metadata() {
            Ok(md) => md,
            Err(_) => {
                self.record_error();
                return;
            }
        };

        if file_type.is_dir() {
            self.totals.dirs += 1;
            let allocated = allocated_size(path, &md);
            self.totals.allocated_bytes += allocated;
            // Ensure every directory exists in the map so subtree rollup
            // has parents to accumulate into.
            let agg = self.dirs.entry(path.to_path_buf()).or_default();
            agg.allocated += allocated;
            let cat = path
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(Category::from_dir_name)
                .unwrap_or_else(|| Category::for_path(&self.root, path));
            self.categories.entry(cat).or_default().allocated += allocated;
            return;
        }

        if !file_type.is_file() {
            return; // sockets, fifos, devices: no storage accounting
        }

        let apparent = md.len();
        let mut allocated = allocated_size(path, &md);
        if let Some(key) = hardlink_key(path, &md) {
            if self.local_seen_hardlinks.contains(&key) {
                allocated = 0; // already counted via another link
            } else {
                let mut seen = self.seen_hardlinks.lock().unwrap();
                if !seen.insert(key) {
                    allocated = 0; // already counted via another link
                }
                self.local_seen_hardlinks.insert(key);
            }
        }
        // Newest file mtime: agent-activity signal (Phase C
        // evidence; Phase 7 D7). The metadata is already
        // fetched; this is free on both OSes.
        let file_mtime_unix = md
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64);
        if let Some(secs) = file_mtime_unix {
            if self
                .totals
                .newest_file_mtime_unix
                .is_none_or(|cur| secs > cur)
            {
                self.totals.newest_file_mtime_unix = Some(secs);
            }
        }

        self.totals.files += 1;
        self.totals.apparent_bytes += apparent;
        self.totals.allocated_bytes += allocated;

        let cat = Category::for_path(&self.root, path);
        let c = self.categories.entry(cat).or_default();
        c.files += 1;
        c.apparent += apparent;
        c.allocated += allocated;
        if let Some(secs) = file_mtime_unix {
            if c.newest_file_mtime_unix.is_none_or(|cur| secs > cur) {
                c.newest_file_mtime_unix = Some(secs);
            }
        }

        if let Some(parent) = path.parent() {
            if self.cur_parent.as_deref() != Some(parent) {
                self.flush_cur_parent();
                self.cur_parent = Some(parent.to_path_buf());
            }
            self.cur_parent_agg.files += 1;
            self.cur_parent_agg.apparent += apparent;
            self.cur_parent_agg.allocated += allocated;
            if let Some(secs) = file_mtime_unix {
                if self
                    .cur_parent_agg
                    .newest_file_mtime_unix
                    .is_none_or(|cur| secs > cur)
                {
                    self.cur_parent_agg.newest_file_mtime_unix = Some(secs);
                }
            }
        }

        if !self.include_top_files {
            return;
        }
        self.top_files.push(FileTotal {
            path: path.to_path_buf(),
            apparent_bytes: apparent,
            allocated_bytes: allocated,
        });
        // Trim rarely enough that sorting stays amortized even for
        // large top_n (Phase 5: fixed 8192 threshold made discovery's
        // top_n=10_000 sort ~200k entries repeatedly).
        if self.top_files.len() > 8192.max(self.top_n.saturating_mul(8)) {
            self.trim_top_files();
        }
    }

    fn flush_cur_parent(&mut self) {
        if let Some(parent) = self.cur_parent.take() {
            let agg = std::mem::take(&mut self.cur_parent_agg);
            self.dirs.entry(parent).or_default().add(agg);
        }
    }

    fn trim_top_files(&mut self) {
        self.top_files
            .sort_by_key(|f| std::cmp::Reverse(f.allocated_bytes));
        self.top_files.truncate(self.top_n.max(1).saturating_mul(4));
    }
}

impl ignore::ParallelVisitor for Visitor {
    fn visit(&mut self, entry: Result<DirEntry, WalkError>) -> WalkState {
        match entry {
            Ok(entry) => self.visit_entry(&entry),
            Err(_) => self.record_error(),
        }
        WalkState::Continue
    }
}

impl Drop for Visitor {
    fn drop(&mut self) {
        self.flush_cur_parent();
        self.trim_top_files();
        let mut shared = self.shared.lock().unwrap();
        shared.totals.files += self.totals.files;
        shared.totals.dirs += self.totals.dirs;
        shared.totals.symlinks += self.totals.symlinks;
        shared.totals.apparent_bytes += self.totals.apparent_bytes;
        shared.totals.allocated_bytes += self.totals.allocated_bytes;
        shared.totals.errors += self.totals.errors;
        if let Some(mtime) = self.totals.newest_file_mtime_unix {
            if shared
                .totals
                .newest_file_mtime_unix
                .is_none_or(|cur| mtime > cur)
            {
                shared.totals.newest_file_mtime_unix = Some(mtime);
            }
        }
        for (cat, agg) in self.categories.drain() {
            shared.categories.entry(cat).or_default().add(agg);
        }
        for (dir, agg) in self.dirs.drain() {
            shared.dirs.entry(dir).or_default().add(agg);
        }
        shared.top_files.append(&mut self.top_files);
    }
}

struct VisitorBuilder {
    root: PathBuf,
    top_n: usize,
    include_top_files: bool,
    shared: Arc<Mutex<Shared>>,
    seen_hardlinks: Arc<Mutex<HashSet<(u64, u64)>>>,
}

impl<'s> ignore::ParallelVisitorBuilder<'s> for VisitorBuilder {
    fn build(&mut self) -> Box<dyn ignore::ParallelVisitor + 's> {
        Box::new(Visitor {
            root: self.root.clone(),
            top_n: self.top_n,
            include_top_files: self.include_top_files,
            shared: Arc::clone(&self.shared),
            seen_hardlinks: Arc::clone(&self.seen_hardlinks),
            totals: Totals::default(),
            categories: HashMap::new(),
            dirs: HashMap::new(),
            top_files: Vec::new(),
            local_seen_hardlinks: HashSet::new(),
            cur_parent: None,
            cur_parent_agg: Agg::default(),
        })
    }
}

/// Scan `root` read-only and build a report. Never modifies anything.
pub fn scan(root: &Path, options: &ScanOptions) -> Result<ScanReport, ScanError> {
    let started = Instant::now();
    let root = root.canonicalize().map_err(|source| ScanError::Io {
        path: root.to_path_buf(),
        source,
    })?;
    // Hardening (Phase 5): absurd --top/--threads must not hang or
    // overflow. 10k top entries and 256 walker threads are far beyond
    // any real report; larger requests are clamped, not honoured.
    let top_n = options.top_n.min(10_000);
    let threads = options.threads.min(256);
    if !root.is_dir() {
        return Err(ScanError::NotADirectory(root));
    }

    let shared = Arc::new(Mutex::new(Shared::default()));
    let mut builder = VisitorBuilder {
        root: root.clone(),
        top_n,
        include_top_files: options.include_top_files,
        shared: Arc::clone(&shared),
        seen_hardlinks: Arc::new(Mutex::new(HashSet::new())),
    };

    WalkBuilder::new(&root)
        .hidden(false)
        .ignore(false)
        .git_ignore(false)
        .git_global(false)
        .git_exclude(false)
        .parents(false)
        .follow_links(false)
        .same_file_system(options.stay_on_device)
        .threads(threads)
        .build_parallel()
        .visit(&mut builder);

    let mut shared = Arc::try_unwrap(shared)
        .map(|m| m.into_inner().unwrap())
        .unwrap_or_else(|arc| {
            let mut guard = arc.lock().unwrap();
            std::mem::take(&mut *guard)
        });

    // Roll direct dir aggregates up into subtree totals, deepest first.
    let mut dir_paths: Vec<PathBuf> = shared.dirs.keys().cloned().collect();
    dir_paths.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
    for dir in &dir_paths {
        if *dir == root {
            continue;
        }
        if let Some(parent) = dir.parent() {
            if let Some(agg) = shared.dirs.get(dir).copied() {
                shared
                    .dirs
                    .entry(parent.to_path_buf())
                    .or_default()
                    .add(agg);
            }
        }
    }

    let mut top_dirs: Vec<DirTotal> = shared
        .dirs
        .iter()
        .filter(|(path, _)| **path != root)
        .map(|(path, agg)| DirTotal {
            path: path.clone(),
            files: agg.files,
            apparent_bytes: agg.apparent,
            allocated_bytes: agg.allocated,
            newest_file_mtime_unix: agg.newest_file_mtime_unix,
        })
        .collect();
    top_dirs.sort_by_key(|d| std::cmp::Reverse(d.allocated_bytes));
    top_dirs.truncate(top_n);

    shared
        .top_files
        .sort_by_key(|f| std::cmp::Reverse(f.allocated_bytes));
    shared.top_files.truncate(top_n);

    let mut categories: Vec<CategoryTotal> = shared
        .categories
        .into_iter()
        .filter(|(_, agg)| agg.files > 0 || agg.allocated > 0)
        .map(|(category, agg)| CategoryTotal {
            category,
            label: category.label().to_string(),
            files: agg.files,
            apparent_bytes: agg.apparent,
            allocated_bytes: agg.allocated,
            newest_file_mtime_unix: agg.newest_file_mtime_unix,
        })
        .collect();
    categories.sort_by_key(|c| std::cmp::Reverse(c.allocated_bytes));

    Ok(ScanReport {
        root,
        totals: shared.totals,
        categories,
        top_dirs,
        top_files: shared.top_files,
        elapsed_ms: started.elapsed().as_millis() as u64,
    })
}

#[cfg(test)]
mod tests {
    use super::{cluster_rounded, stored_size_needs_query};

    #[test]
    fn cluster_rounding_matches_explorer_fixture() {
        // Validation fixture (2026-12-29): 100_000 B file -> 100 KiB,
        // 12_345 B -> 16 KiB, 10 B -> 4 KiB on a 4 KiB-cluster volume.
        assert_eq!(cluster_rounded(100_000, 4096), 102_400);
        assert_eq!(cluster_rounded(12_345, 4096), 16_384);
        assert_eq!(cluster_rounded(10, 4096), 4096);
        assert_eq!(cluster_rounded(0, 4096), 0);
        assert_eq!(cluster_rounded(4096, 4096), 4096);
        assert_eq!(cluster_rounded(4097, 4096), 8192);
        assert_eq!(cluster_rounded(123, 0), 123); // degenerate cluster
    }

    #[test]
    fn only_special_attributes_need_stored_size_query() {
        const NORMAL: u32 = 0x80;
        const ARCHIVE: u32 = 0x20;
        const READONLY: u32 = 0x1;
        assert!(!stored_size_needs_query(NORMAL));
        assert!(!stored_size_needs_query(ARCHIVE | READONLY));
        assert!(stored_size_needs_query(0x800)); // COMPRESSED
        assert!(stored_size_needs_query(0x200)); // SPARSE_FILE
        assert!(stored_size_needs_query(0x1000)); // OFFLINE
        assert!(stored_size_needs_query(0x40000)); // RECALL_ON_OPEN
        assert!(stored_size_needs_query(0x400000)); // RECALL_ON_DATA_ACCESS
        assert!(stored_size_needs_query(ARCHIVE | 0x800));
    }
}
