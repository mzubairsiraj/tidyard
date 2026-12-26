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
/// Windows (Phase 7 prep, not yet run on Windows):
/// `GetCompressedFileSizeW` (compressed/sparse aware) rounded up to
/// the volume cluster size, matching Explorer "Size on disk";
/// directories contribute 0 (Explorer sums files). Any failure falls
/// back to apparent size — an overestimate, never an underestimate
/// that would hide storage. See `winapi`.
#[cfg(unix)]
fn allocated_size(_path: &Path, md: &Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    md.blocks() * 512
}

#[cfg(windows)]
fn allocated_size(path: &Path, md: &Metadata) -> u64 {
    crate::winapi::allocated_bytes(path, md.len()).unwrap_or(md.len())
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
}

impl Agg {
    fn add(&mut self, other: Agg) {
        self.files += other.files;
        self.apparent += other.apparent;
        self.allocated += other.allocated;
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
            let mut seen = self.seen_hardlinks.lock().unwrap();
            if !seen.insert(key) {
                allocated = 0; // already counted via another link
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

        if let Some(parent) = path.parent() {
            let d = self.dirs.entry(parent.to_path_buf()).or_default();
            d.files += 1;
            d.apparent += apparent;
            d.allocated += allocated;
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
        self.trim_top_files();
        let mut shared = self.shared.lock().unwrap();
        shared.totals.files += self.totals.files;
        shared.totals.dirs += self.totals.dirs;
        shared.totals.symlinks += self.totals.symlinks;
        shared.totals.apparent_bytes += self.totals.apparent_bytes;
        shared.totals.allocated_bytes += self.totals.allocated_bytes;
        shared.totals.errors += self.totals.errors;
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
