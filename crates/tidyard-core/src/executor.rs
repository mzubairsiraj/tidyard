//! Filesystem reclaim executor (v0.2 Phase 2).
//!
//! Design: `docs/v0.2/phase-2-design.md`. This is the only code path
//! that turns an approved plan into filesystem mutation: it re-proves
//! every action immediately before acting (fresh classification
//! signals — process, age, owner-worktree state, sensitive/ignored
//! guard) and quarantines only what is still proven Safe, via the
//! Phase 1 quarantine engine. Unknown anything ⇒ skip-and-report;
//! the batch continues. Agent history and the shared pnpm store are
//! excluded outright (D6, never offered). Check-first items are
//! never cleaned by default (D5 flag off); see the design note for
//! the narrow individually-approved exception when the flag is on.
//!
//! Phase 2 review fixes (P1–P3) hardened this module:
//! - **Canonical identity (P1-1).** Every identity, shape, D6,
//!   owner, process and dedup check runs on the canonicalised path,
//!   and the item id must name that canonical path. A symlinked
//!   ancestor can no longer disguise agent history / the pnpm store
//!   / a `.git` tree as a build dir. Case, trailing-dot and 8.3
//!   aliases are best-effort: canonicalisation resolves them to the
//!   real name where the OS supports it, and an id that does not
//!   match the canonical path is rejected rather than moved.
//! - **OS store lock (P1-2).** The quarantine store is serialised by
//!   an advisory lock held on an open file descriptor (`flock` on
//!   Unix, `LockFileEx` on a sentinel byte far outside the record
//!   on Windows — round 2 H1, so the record stays readable via a
//!   second handle), released by the OS if the holder dies. The
//!   lock file also carries a token that is revalidated (held
//!   handle identity + record) before every mutation — batch,
//!   pre-move callback, restore move, purge deletion — so a
//!   manually replaced lock file is detected. A failed Windows
//!   process snapshot is Unknown, never "pid is dead"; a
//!   foreign-host lock record's pid is never trusted locally.
//! - **Pre-move re-proof (P1-3).** The engine invokes a callback
//!   immediately before the rename (same-volume), before a
//!   cross-volume copy, and before cross-volume source deletion;
//!   the callback re-checks the store lock, identity (dev+inode),
//!   sensitive/excluded inventory entries, process and owner
//!   state. This *narrows* the re-proof→rename race; it does not
//!   close it — between the callback returning and the rename /
//!   deletion, an actor with write access can still change the
//!   tree. Quarantine reversibility and manifest verification are
//!   the backstop, not a proof of atomicity.
//! - **Sensitive walk (P1-4)** flags nested `.git` / agent-state /
//!   pnpm-store directories and an expanded secret-name list.
//! - Partial process snapshots downgrade to Unknown (P2-5); the
//!   engine is exposed only through a narrow list/restore/
//!   purge-expired wrapper and options are bound to `Config`
//!   (P2-6); explicit roots scope what may be cleaned (P2-7);
//!   main-worktree build dirs follow the P2-8 owner rule; the audit
//!   log is preflighted writable before the first mutation (P2-9).
//!
//! Batch approval is required to mutate: `execute(actions, None)`
//! is dry-run only. `preview_clean` is the same re-proof with no
//! store access at all (CLI dry-run creates nothing).

use crate::agent_activity::{
    is_recent, is_sensitive_name, matched_session_for, minutes_ago, probe_locked_file,
    AGENT_DIR_NAMES, SENSITIVE_ANCESTOR_NAMES,
};
use crate::category::Category;
use crate::classifier::{classify_items, ClassifyContext};
use crate::config::{env_no_clean, home_dir, Config, OsKind};
use crate::docker::DockerEndpoint;
use crate::docker_reclaim::{
    aborted_docker_report, run_docker_actions, DockerApproval, DockerCleanReport, RunContext,
};
use crate::git::{owner_worktree_state, GitError};
use crate::history::{AuditRow, HistoryError, HistoryStore};
use crate::item::{Evidence, Item, Verdict};
use crate::plan::PlanAction;
use crate::process::{process_cwds, ProcessSnapshot};
use crate::quarantine::{
    CleanupReport, ListOutcome, PreMoveCheck, PurgeOutcome, PurgedItem, QuarantineEngine,
    QuarantineError, QuarantineOptions, QuarantineRequest, RestoreOptions, RestoredItem,
    STORE_LOCK_FILE,
};
use crate::scan::{scan, ScanOptions};
use crate::worktree_reclaim::{
    aborted_worktree_report, run_worktree_actions, WorktreeApproval, WorktreeCleanReport,
    WorktreeRunContext,
};
use serde::Serialize;
use std::collections::HashSet;
use std::fmt;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// Executor options, bound to the user's `Config` (P2-6): the only
/// production constructor is [`ExecutorOptions::from_config`], so a
/// caller cannot widen `min_age_days`, the D5 flag or the kill
/// switch past what the config allows. `Executor::open` re-binds
/// those fields from the config it is given as well. Clock /
/// process-snapshot / lock-stale seams exist only behind the
/// `test-seams` feature (release builds refuse it, see lib.rs).
#[derive(Debug, Clone)]
pub struct ExecutorOptions {
    min_age_days: u64,
    /// D5, default OFF. See design note §D5 for the narrow rule.
    allow_check_first_quarantine: bool,
    /// D7, default OFF (Phase 7): recent activity downgrades
    /// Safe to Check first at re-proof. Bound to config.
    recent_activity_blocks_remove: bool,
    /// Home for session-file activity matching (names/mtimes
    /// only). Production: the OS home from the environment;
    /// tests inject a fixture home via the test seam.
    agent_home: Option<PathBuf>,
    /// `categories.agent_state` toggle (Phase 7 review M1):
    /// off means Tidyard does not look at session folders at
    /// all — discovery already honoured it; executor/worktree
    /// re-proof must too. Bound to config.
    agent_state_enabled: bool,
    /// Test seam: positive-only lock probe override (the
    /// production probe is Windows-only). `None` = production.
    #[cfg_attr(not(feature = "test-seams"), allow(dead_code))]
    lock_probe: Option<fn(&Path) -> Option<PathBuf>>,
    /// Kill switch (config flag; env `TIDYARD_NO_CLEAN` also applies).
    reclaim_enabled: bool,
    /// Injected clock (unix seconds); `None` = system time.
    now_unix: Option<i64>,
    /// Test seam: process-cwd snapshot override (e.g. simulate the
    /// Windows unknown process check). `None` = fresh snapshot per item.
    process_snapshot: Option<Result<ProcessSnapshot, String>>,
    /// An unparseable lock record is stale only after this many seconds.
    lock_stale_after_secs: u64,
    /// Test seam: adversarial hook run at the start of the
    /// pre-move callback, simulating a change between re-proof
    /// and rename (add a .env, dirty the owner, swap the dir).
    pre_move_hook: Option<fn(&Path)>,
    /// Test seam: adversarial hook run between the worktree
    /// executor's first re-proof and its final re-proof/removal,
    /// simulating an agent writing into the copy at the last
    /// moment (dirty it, add a .env).
    #[cfg_attr(not(feature = "test-seams"), allow(dead_code))]
    pre_worktree_remove_hook: Option<fn(&Path)>,
    /// Test seam: force the engine's cross-volume copy path.
    #[cfg_attr(not(feature = "test-seams"), allow(dead_code))]
    force_cross_volume: bool,
    /// Test seam: adversarial engine hook (e.g. replace the store
    /// lock just before a restore rename / purge deletion, proving
    /// the move-time lock revalidation catches it — round 2 M2).
    #[cfg_attr(not(feature = "test-seams"), allow(dead_code))]
    engine_hook: Option<fn(crate::quarantine::HookPoint, &Path, &Path)>,
}

impl ExecutorOptions {
    pub fn from_config(config: &Config) -> ExecutorOptions {
        ExecutorOptions {
            min_age_days: config.min_age_days,
            allow_check_first_quarantine: config.allow_check_first_quarantine,
            recent_activity_blocks_remove: config.recent_activity_blocks_remove,
            agent_home: home_dir(),
            agent_state_enabled: config.categories.agent_state,
            lock_probe: None,
            reclaim_enabled: config.reclaim_allowed(),
            now_unix: None,
            process_snapshot: None,
            lock_stale_after_secs: 3600,
            pre_move_hook: None,
            pre_worktree_remove_hook: None,
            force_cross_volume: false,
            engine_hook: None,
        }
    }

    pub fn min_age_days(&self) -> u64 {
        self.min_age_days
    }
    pub fn allow_check_first_quarantine(&self) -> bool {
        self.allow_check_first_quarantine
    }
    pub fn recent_activity_blocks_remove(&self) -> bool {
        self.recent_activity_blocks_remove
    }
    pub fn reclaim_enabled(&self) -> bool {
        self.reclaim_enabled
    }

    #[cfg(feature = "test-seams")]
    pub fn with_now_unix(mut self, now_unix: i64) -> Self {
        self.now_unix = Some(now_unix);
        self
    }
    #[cfg(feature = "test-seams")]
    pub fn with_process_snapshot(mut self, snapshot: Result<ProcessSnapshot, String>) -> Self {
        self.process_snapshot = Some(snapshot);
        self
    }
    #[cfg(feature = "test-seams")]
    pub fn with_agent_home(mut self, home: PathBuf) -> Self {
        self.agent_home = Some(home);
        self
    }
    #[cfg(feature = "test-seams")]
    pub fn with_lock_probe(mut self, probe: fn(&Path) -> Option<PathBuf>) -> Self {
        self.lock_probe = Some(probe);
        self
    }
    #[cfg(feature = "test-seams")]
    pub fn with_lock_stale_after_secs(mut self, secs: u64) -> Self {
        self.lock_stale_after_secs = secs;
        self
    }
    #[cfg(feature = "test-seams")]
    pub fn with_pre_move_hook(mut self, hook: fn(&Path)) -> Self {
        self.pre_move_hook = Some(hook);
        self
    }
    #[cfg(feature = "test-seams")]
    pub fn with_pre_worktree_remove_hook(mut self, hook: fn(&Path)) -> Self {
        self.pre_worktree_remove_hook = Some(hook);
        self
    }
    #[cfg(feature = "test-seams")]
    pub fn with_force_cross_volume(mut self, force: bool) -> Self {
        self.force_cross_volume = force;
        self
    }
    #[cfg(feature = "test-seams")]
    pub fn with_engine_hook(
        mut self,
        hook: fn(crate::quarantine::HookPoint, &Path, &Path),
    ) -> Self {
        self.engine_hook = Some(hook);
        self
    }

    fn now(&self) -> i64 {
        self.now_unix.unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0)
        })
    }

    fn reclaim_allowed(&self) -> bool {
        self.reclaim_enabled && !env_no_clean()
    }

    pub(crate) fn now_unix(&self) -> i64 {
        self.now()
    }
    pub(crate) fn process_snapshot_override(&self) -> Option<Result<ProcessSnapshot, String>> {
        self.process_snapshot.clone()
    }
    pub(crate) fn pre_worktree_remove_hook(&self) -> Option<fn(&Path)> {
        self.pre_worktree_remove_hook
    }
    pub(crate) fn agent_home(&self) -> Option<PathBuf> {
        self.agent_home.clone()
    }
    pub(crate) fn agent_state_enabled(&self) -> bool {
        self.agent_state_enabled
    }
    pub(crate) fn lock_probe(&self) -> Option<fn(&Path) -> Option<PathBuf>> {
        self.lock_probe
    }
    /// Positive-only lock probe for `root`: a locked file path
    /// when proven, `None` = no signal (proves nothing).
    pub(crate) fn probe_locked(&self, root: &Path) -> Option<PathBuf> {
        match self.lock_probe {
            Some(probe) => probe(root),
            None => probe_locked_file(root),
        }
    }
}

/// Explicit batch approval. Private fields: approval is always a
/// deliberate constructor call, never a default or a stray bool.
#[derive(Debug, Clone, Default)]
pub struct BatchApproval {
    batch: HashSet<String>,
    individual: HashSet<String>,
}

impl BatchApproval {
    /// Approve these item ids as a batch (CLI `--yes`, GUI confirm).
    pub fn approve_batch<I: IntoIterator<Item = String>>(item_ids: I) -> BatchApproval {
        BatchApproval {
            batch: item_ids.into_iter().collect(),
            individual: HashSet::new(),
        }
    }

    /// Approve these item ids individually (ticked one by one).
    /// Individually approved items are also batch-approved; the
    /// distinction matters only for the D5 Check-first rule.
    pub fn approve_individually<I: IntoIterator<Item = String>>(item_ids: I) -> BatchApproval {
        let individual: HashSet<String> = item_ids.into_iter().collect();
        BatchApproval {
            batch: individual.clone(),
            individual,
        }
    }

    /// Approve a mixed GUI batch (Phase 5): Safe items ticked as a
    /// batch plus Check-first items ticked one by one. The
    /// individual set is always a subset of the batch set; only
    /// individually approved ids can use the D5 narrow rule.
    pub fn approve_batch_and_individually<B, I>(batch_ids: B, individual_ids: I) -> BatchApproval
    where
        B: IntoIterator<Item = String>,
        I: IntoIterator<Item = String>,
    {
        let individual: HashSet<String> = individual_ids.into_iter().collect();
        let mut batch: HashSet<String> = batch_ids.into_iter().collect();
        batch.extend(individual.iter().cloned());
        BatchApproval { batch, individual }
    }

    pub fn contains(&self, item_id: &str) -> bool {
        self.batch.contains(item_id)
    }

    pub fn is_individually_approved(&self, item_id: &str) -> bool {
        self.individual.contains(item_id)
    }
}

/// One action's outcome. `status` is one of `quarantined`,
/// `would-quarantine` (dry-run), `skipped`, `excluded`,
/// `not-approved`, `covered`, `failed`.
#[derive(Debug, Clone, Serialize)]
pub struct CleanOutcome {
    pub item_id: String,
    pub category: Category,
    pub category_label: String,
    /// Canonical path the checks ran on (the action's path when it
    /// could not be canonicalised, e.g. it vanished).
    pub path: String,
    pub status: String,
    /// Plain-language reason a non-technical person understands.
    pub plain_reason: String,
    pub reasons: Vec<String>,
    pub evidence: Vec<Evidence>,
    pub plan_verdict: Verdict,
    /// Verdict recomputed at action time; `None` when re-proof could
    /// not run (excluded/covered/not-approved identity failures).
    pub fresh_verdict: Option<Verdict>,
    pub apparent_bytes: u64,
    pub allocated_bytes: u64,
    /// Estimated bytes freed for good at purge/expiry (= allocated;
    /// hardlink-shared files may free less). Always an estimate.
    pub reclaimable_est_bytes: u64,
    pub uid: Option<String>,
    pub expires_at_unix: Option<i64>,
    pub cross_volume: bool,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct CleanTotals {
    pub actions: u64,
    pub quarantined: u64,
    pub would_quarantine: u64,
    pub skipped: u64,
    pub excluded: u64,
    pub failed: u64,
    /// Bytes of quarantined (or would-quarantine, dry-run) items only.
    pub apparent_bytes: u64,
    pub allocated_bytes: u64,
    pub reclaimable_est_bytes: u64,
    /// Quarantining frees nothing now (same-volume rename); space is
    /// freed for good only at purge/expiry. Always 0 in Phase 2.
    pub freed_now_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct CleanReport {
    pub dry_run: bool,
    pub batch_id: Option<String>,
    pub outcomes: Vec<CleanOutcome>,
    pub totals: CleanTotals,
    pub notes: Vec<String>,
}

#[derive(Debug)]
pub enum ExecutorError {
    /// Another Tidyard process holds the store lock (or the lock
    /// cannot be proven stale). Plain message; nothing was touched.
    Locked {
        path: PathBuf,
        message: String,
    },
    Quarantine(QuarantineError),
    Io {
        path: PathBuf,
        message: String,
    },
}

impl fmt::Display for ExecutorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExecutorError::Locked { message, .. } => write!(f, "{message}"),
            ExecutorError::Quarantine(e) => write!(f, "{e}"),
            ExecutorError::Io { path, message } => write!(f, "{}: {message}", path.display()),
        }
    }
}

impl std::error::Error for ExecutorError {}

impl From<HistoryError> for ExecutorError {
    fn from(e: HistoryError) -> Self {
        ExecutorError::Quarantine(QuarantineError::from(e))
    }
}

impl From<QuarantineError> for ExecutorError {
    fn from(e: QuarantineError) -> Self {
        ExecutorError::Quarantine(e)
    }
}

/// Plain name for a filesystem category (CLI; mirrors `plain.ts`).
pub fn plain_category_name(category: Category) -> &'static str {
    match category {
        Category::NodeModules => "Project libraries",
        Category::RustTarget => "App build files",
        Category::PythonVenv => "Python environment",
        Category::PythonCache => "Python cache files",
        Category::NextBuild => "Website build files",
        Category::BuildOutput => "Build leftovers",
        Category::PackageCache => "Downloaded files cache",
        Category::LocalCiCache => "Test-runner files",
        Category::AgentState => "AI agent history",
        Category::Worktree => "Extra project copy",
        Category::Git => "Project history data",
        Category::DockerImage => "App copy (Docker)",
        Category::DockerContainer => "Stopped app container",
        Category::DockerVolume => "Saved app data (Docker)",
        Category::DockerBuildCache => "Old build leftovers (Docker)",
        Category::Other => "Other files",
    }
}

static TOKEN_COUNTER: AtomicU64 = AtomicU64::new(0);

fn new_token(prefix: &str, now: i64) -> String {
    let n = TOKEN_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}{now}-{}-{n}", std::process::id())
}

/// Strip the Windows verbatim prefix `canonicalize` adds, so paths
/// compare equal to git's / discovery's plain forms. Best-effort
/// string handling, identical on every OS.
fn strip_verbatim(path: &Path) -> PathBuf {
    let text = path.to_string_lossy().into_owned();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

/// Canonical path in plain (non-verbatim) form. This is the only
/// path identity/shape/D6/owner/process/dedup checks may use.
pub(crate) fn canonical_plain(path: &Path) -> std::io::Result<PathBuf> {
    std::fs::canonicalize(path).map(|c| strip_verbatim(&c))
}

/// Canonical plain form of a path that may not exist yet (Phase
/// 4 review M1: the quarantine store root during dry-run
/// preview, before anything creates it). The nearest existing
/// ancestor is canonicalised — resolving symlinked ancestors,
/// case and 8.3 aliases — and the missing suffix is appended
/// lexically (`.` dropped, `..` pops). Comparing the raw
/// configured root against a canonical candidate missed overlaps
/// whenever an ancestor was a symlink. Preview-grade only:
/// execution re-checks against the real canonical root once the
/// store exists, because a missing component created later as a
/// symlink could still redirect the path.
pub(crate) fn canonical_plain_allow_missing(path: &Path) -> PathBuf {
    if let Ok(canonical) = canonical_plain(path) {
        return canonical;
    }
    use std::path::Component;
    let components: Vec<Component<'_>> = path.components().collect();
    for split in (1..=components.len()).rev() {
        let prefix: PathBuf = components[..split].iter().collect();
        if let Ok(mut resolved) = canonical_plain(&prefix) {
            for component in &components[split..] {
                match component {
                    Component::Normal(name) => resolved.push(name),
                    Component::ParentDir => {
                        resolved.pop();
                    }
                    Component::CurDir => {}
                    Component::RootDir | Component::Prefix(_) => {
                        return strip_verbatim(path);
                    }
                }
            }
            return resolved;
        }
    }
    strip_verbatim(path)
}

/// `(device/volume, inode/file-index)` identity of a directory.
/// `None` = cannot be proven (unknown is never safe).
fn identity_of(path: &Path) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(path).ok().map(|md| (md.dev(), md.ino()))
    }
    #[cfg(windows)]
    {
        crate::winapi::file_identity(path).map(|(volume, index, _)| (volume, index))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        None
    }
}

/// Normalised path components for exclusion/shape matching:
/// lowercased, trailing dots/spaces stripped per component (the
/// Windows aliasing rules; canonicalisation has already resolved
/// symlinks, case and 8.3 names where the OS supports it).
fn normalized_components(path: &Path) -> Vec<String> {
    path.components()
        .filter_map(|c| c.as_os_str().to_str())
        // Windows-shaped paths seen on Unix (tests, manifests):
        // split backslash separators too so shape/exclusion checks
        // judge the same components on every OS.
        .flat_map(|c| c.split('\\'))
        .filter(|c| !c.is_empty())
        .map(|c| {
            let lower = c.to_ascii_lowercase();
            let trimmed = lower.trim_end_matches(['.', ' ']);
            if trimmed.is_empty() {
                lower
            } else {
                trimmed.to_string()
            }
        })
        .collect()
}

// ------------------------------------------------------------ store lock

/// Single-writer lock for the quarantine store (P1-2).
///
/// Primary mechanism: an OS advisory lock held on the open file
/// descriptor (`flock` Unix / `LockFileEx` on a sentinel byte far
/// outside the record on Windows, round 2 H1 — Windows byte-range
/// locks are mandatory for other handles, so locking the record
/// itself made it unreadable to contenders and to revalidation)
/// for the executor's lifetime. The OS releases it if the
/// holder dies, so a crashed holder never leaves a live lock. The lock *file* is
/// never unlinked while held (unlinking would let a contender
/// create a fresh inode and lock that instead); on clean drop its
/// record is truncated while still locked, then the lock is
/// released. A leftover record therefore means a crash (or an
/// older Tidyard's create-exclusive lock) and is reported as a
/// recovered stale lock — except a record naming a live pid on
/// this host, which is refused (pid reuse after a crash, or an
/// older version still running: manual removal is the safe answer,
/// and the message says so).
///
/// If the OS lock itself is unavailable (filesystem without
/// advisory-lock support), acquisition falls back to the token
/// protocol: create-exclusive / atomic rename-aside of a provably
/// stale record. In both modes the token is revalidated against
/// the lock path before every mutation (`validate`), so a lock
/// file replaced behind our back aborts the batch instead of
/// racing the new holder. Sharing a store across hosts requires a
/// filesystem whose advisory locks are honoured across hosts;
/// a foreign-host record's pid is never trusted locally.
pub struct StoreLock {
    path: PathBuf,
    token: String,
    file: std::fs::File,
    /// Identity of the locked file at acquisition, for revalidation.
    identity: Option<(u64, u64)>,
    broke_stale: Option<String>,
}

impl StoreLock {
    pub fn path(&self) -> &Path {
        &self.path
    }
    /// Set when a provably stale lock record was recovered.
    pub fn broke_stale(&self) -> Option<&str> {
        self.broke_stale.as_deref()
    }

    /// Revalidate before a mutation: the lock path must still name
    /// the file we hold locked, still carrying our token.
    ///
    /// Round 2 H1: identity and record are read via the *held*
    /// handle (its identity must equal the path's current
    /// identity, and its record must still carry our token), not
    /// by opening the path afresh — on Windows the old whole-file
    /// byte-range lock made that second-handle read fail outright.
    /// The sentinel-byte lock now also leaves the record readable
    /// via the path, which is the fallback on platforms with no
    /// file identity to compare.
    pub(crate) fn validate(&self) -> Result<(), ExecutorError> {
        let lost = |why: String| ExecutorError::Locked {
            path: self.path.clone(),
            message: format!(
                "the Tidyard store lock was lost or replaced ({why}); \
                 refusing to continue — another Tidyard may be using \
                 the cleaned-items store"
            ),
        };
        let md = std::fs::symlink_metadata(&self.path)
            .map_err(|e| lost(format!("lock file unreadable: {e}")))?;
        if md.file_type().is_symlink() || !md.is_file() || is_reparse_point(&md) {
            return Err(lost("lock path is no longer a regular file".into()));
        }
        let held = file_identity_of(&self.file, &self.path).or(self.identity);
        let current = identity_of(&self.path);
        let text = match (held, current) {
            (Some(held), Some(current)) => {
                if held != current {
                    return Err(lost("lock file identity changed".into()));
                }
                // Path still names the held file: read the record
                // through the held handle itself.
                read_record_from(&self.file)
            }
            (Some(_), None) => {
                return Err(lost("lock file identity could not be proven".into()));
            }
            // No identity on this platform/filesystem: fall back
            // to the record at the path (readable under the
            // sentinel lock on Windows; advisory on Unix).
            _ => {
                let file = std::fs::File::open(&self.path)
                    .map_err(|e| lost(format!("lock record unreadable: {e}")))?;
                read_record_from(&file)
            }
        };
        if !text.lines().any(|l| l == format!("token={}", self.token)) {
            return Err(lost("lock token no longer matches".into()));
        }
        Ok(())
    }
}

impl Drop for StoreLock {
    fn drop(&mut self) {
        // Clear our record while still holding the OS lock, but
        // only if the path still names our file with our token —
        // never truncate a replacement holder's record.
        if self.validate().is_ok() {
            let _ = self.file.set_len(0);
            let _ = self.file.sync_all();
        }
        unlock_file(&self.file);
        // The file itself stays (see type docs); closing the fd on
        // drop releases the OS lock even if unlock failed.
    }
}

fn hostname() -> String {
    #[cfg(unix)]
    {
        let mut buf = [0 as libc::c_char; 256];
        // SAFETY: buf is a valid writable buffer of the given size.
        if unsafe { libc::gethostname(buf.as_mut_ptr(), buf.len()) } == 0 {
            // SAFETY: gethostname NUL-terminates on success when
            // the name fits; force termination regardless.
            buf[buf.len() - 1] = 0;
            let name = unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            if !name.is_empty() {
                return name;
            }
        }
    }
    #[cfg(windows)]
    {
        if let Some(name) = crate::winapi::computer_name() {
            if !name.is_empty() {
                return name;
            }
        }
    }
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| "unknown".to_string())
}

/// Is `pid` alive? `None` = cannot be proven either way (in
/// particular a failed Windows process snapshot is Unknown, never
/// "dead" — P1-2).
fn pid_alive(pid: u32) -> Option<bool> {
    if pid == 0 {
        return Some(false);
    }
    #[cfg(unix)]
    {
        // kill(pid, 0): ESRCH = no such process, EPERM = exists but
        // owned by someone else. Anything else is unknown.
        let rc = unsafe { libc::kill(pid as i32, 0) };
        if rc == 0 {
            return Some(true);
        }
        match std::io::Error::last_os_error().raw_os_error() {
            Some(e) if e == libc::ESRCH => Some(false),
            Some(e) if e == libc::EPERM => Some(true),
            _ => None,
        }
    }
    #[cfg(windows)]
    {
        crate::winapi::process_names().map(|names| names.iter().any(|(p, _)| *p == pid))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        None
    }
}

enum TryLock {
    Acquired,
    Contended,
    Unsupported(String),
}

fn try_lock_file(file: &std::fs::File) -> TryLock {
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        // SAFETY: fd is a valid open file descriptor owned by `file`.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            return TryLock::Acquired;
        }
        let err = std::io::Error::last_os_error();
        match err.raw_os_error() {
            Some(e) if e == libc::EWOULDBLOCK || e == libc::EAGAIN => TryLock::Contended,
            _ => TryLock::Unsupported(format!("flock failed: {err}")),
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        match crate::winapi::lock_file_exclusive(file.as_raw_handle()) {
            Ok(()) => TryLock::Acquired,
            Err(code) if code == crate::winapi::ERROR_LOCK_VIOLATION => TryLock::Contended,
            Err(code) => TryLock::Unsupported(format!("LockFileEx failed (error {code})")),
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = file;
        TryLock::Unsupported("no OS advisory lock on this platform".into())
    }
}

fn unlock_file(file: &std::fs::File) {
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        // SAFETY: fd is valid and owned by `file`; unlocking an
        // unlocked fd is harmless.
        unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) };
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        crate::winapi::unlock_file(file.as_raw_handle());
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = file;
    }
}

fn file_identity_of(file: &std::fs::File, path: &Path) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let _ = path;
        file.metadata().ok().map(|md| (md.dev(), md.ino()))
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        let _ = path;
        crate::winapi::file_identity_handle(file.as_raw_handle())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (file, path);
        None
    }
}

struct LockRecord {
    pid: Option<u32>,
    host: Option<String>,
    started_at_unix: Option<i64>,
}

fn parse_lock_record(text: &str) -> LockRecord {
    let field = |name: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(name).and_then(|v| v.strip_prefix('=')))
            .map(str::to_string)
    };
    LockRecord {
        pid: field("pid").and_then(|v| v.parse::<u32>().ok()),
        host: field("host").filter(|h| !h.is_empty()),
        started_at_unix: field("started_at_unix").and_then(|v| v.parse::<i64>().ok()),
    }
}

enum ExistingRecord {
    /// No record (fresh file, or previous holder dropped cleanly).
    Empty,
    /// Provably stale; safe to take over, report the reason.
    Recovered(String),
    /// Must refuse; plain message.
    Refuse(String),
}

/// Decide what an existing lock record means once we hold the OS
/// lock (or, in fallback mode, before attempting takeover).
/// `alive` is the pid-liveness proof, consulted only for a
/// same-host record — a foreign host's pid means nothing locally.
fn judge_existing_record(
    text: &str,
    mtime_age_secs: Option<i64>,
    stale_after_secs: u64,
    our_host: &str,
    alive: Option<bool>,
    lock_path: &Path,
) -> ExistingRecord {
    if text.trim().is_empty() {
        return ExistingRecord::Empty;
    }
    let record = parse_lock_record(text);
    let old_enough = mtime_age_secs
        .map(|age| age > stale_after_secs as i64)
        .unwrap_or(false);
    if let Some(host) = &record.host {
        if !host.eq_ignore_ascii_case(our_host) && host != "unknown" {
            // Foreign-host record: its pid is meaningless here.
            // The OS lock we now hold is the authority (the store
            // filesystem must honour advisory locks across hosts
            // for a shared store — see StoreLock docs).
            return ExistingRecord::Recovered(format!(
                "previous lock record was from host {host} (pid not trusted across hosts)"
            ));
        }
    }
    match record.pid {
        Some(pid) => match alive {
            Some(false) => ExistingRecord::Recovered(format!(
                "previous Tidyard process {pid} is no longer running"
            )),
            Some(true) => ExistingRecord::Refuse(format!(
                "the Tidyard store lock at {} names process {pid}, which is \
                 still running, but no OS lock is held — a crashed holder \
                 whose pid was reused, or an older Tidyard. If no Tidyard \
                 is using the cleaned-items store, remove that lock file \
                 and try again",
                lock_path.display()
            )),
            None if old_enough => ExistingRecord::Recovered(format!(
                "lock holder pid {pid} could not be checked and the lock \
                 record is older than {stale_after_secs}s"
            )),
            None => ExistingRecord::Refuse(format!(
                "Tidyard could not check whether lock holder process {pid} \
                 is still running, so it will not break the store lock at \
                 {}. Wait and try again; if no Tidyard is running, remove \
                 that lock file and retry",
                lock_path.display()
            )),
        },
        None if old_enough => ExistingRecord::Recovered(format!(
            "unreadable lock record is older than {stale_after_secs}s"
        )),
        None => ExistingRecord::Refuse(format!(
            "the Tidyard store lock at {} is unreadable and too recent to \
             treat as stale. Wait and try again; if no Tidyard is \
             running, remove that lock file and retry",
            lock_path.display()
        )),
    }
}

/// Is this metadata a Windows reparse point (symlink, junction,
/// …)? Always false elsewhere, where `is_symlink` covers it.
/// Junctions in particular must be refused as lock files: they
/// can redirect the lock outside the store (round 2 H1).
pub(crate) fn is_reparse_point(md: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
        md.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        let _ = md;
        false
    }
}

/// Lock records are a few short lines. Reads are capped far below
/// the Windows sentinel-lock offset (1 GiB, see `winapi`) so a
/// tampered huge lock file is never slurped whole and the record
/// can never overlap the locked sentinel byte.
const LOCK_RECORD_MAX_BYTES: u64 = 8192;

fn read_record_from(file: &std::fs::File) -> String {
    let mut handle = file;
    let mut text = String::new();
    if handle.seek(SeekFrom::Start(0)).is_ok() {
        let _ = handle.take(LOCK_RECORD_MAX_BYTES).read_to_string(&mut text);
        let _ = handle.seek(SeekFrom::Start(0));
    }
    text
}

fn read_record(file: &mut std::fs::File) -> String {
    read_record_from(file)
}

fn write_record(
    file: &mut std::fs::File,
    token: &str,
    now: i64,
    host: &str,
) -> std::io::Result<()> {
    file.seek(SeekFrom::Start(0))?;
    file.set_len(0)?;
    writeln!(
        file,
        "pid={}\ntoken={token}\nstarted_at_unix={now}\nhost={host}",
        std::process::id()
    )?;
    file.sync_all()
}

/// Refuse an opened lock handle that is a reparse point
/// (symlink/junction) or not a regular file. Checked on the
/// handle itself, so a link swapped in between the path stat and
/// the open is still caught (round 2 H1).
fn refuse_reparse_handle(file: &std::fs::File, lock_path: &Path) -> Result<(), ExecutorError> {
    match file.metadata() {
        Ok(md) if !md.is_file() || is_reparse_point(&md) => Err(ExecutorError::Locked {
            path: lock_path.to_path_buf(),
            message: format!(
                "the Tidyard store lock at {} is not a regular file; \
                 refusing to follow it. If no Tidyard is running, \
                 remove that entry and try again",
                lock_path.display()
            ),
        }),
        Ok(_) => Ok(()),
        Err(e) => Err(ExecutorError::Io {
            path: lock_path.to_path_buf(),
            message: format!("could not stat the store lock file: {e}"),
        }),
    }
}

/// Open the lock file without following a symlink/junction.
/// Returns the file and whether we created it exclusively.
///
/// Windows (round 2 H1): the existing-file open uses
/// `FILE_FLAG_OPEN_REPARSE_POINT`, so a symlink/junction swapped
/// in after the stat opens as the link itself and is refused by
/// the handle attribute check instead of being followed outside
/// the store. (Opening a junction handle may itself fail with
/// access-denied; that is also a refusal, never a follow.)
/// Runtime-unverified on Windows until Muhammad's validation —
/// see `docs/v0.2/phase-2-design.md` round 2.
fn open_lock_file(lock_path: &Path) -> Result<(std::fs::File, bool), ExecutorError> {
    let mut create = std::fs::OpenOptions::new();
    create.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        create.custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_OPEN_REPARSE_POINT: never resolve a link.
        create.custom_flags(0x0020_0000);
    }
    match create.open(lock_path) {
        Ok(file) => {
            refuse_reparse_handle(&file, lock_path)?;
            return Ok((file, true));
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => {
            return Err(ExecutorError::Io {
                path: lock_path.to_path_buf(),
                message: format!("could not create the store lock file: {e}"),
            })
        }
    }
    // Existing entry: never follow a symlink, junction or non-file.
    let md = std::fs::symlink_metadata(lock_path).map_err(|e| ExecutorError::Io {
        path: lock_path.to_path_buf(),
        message: format!("could not stat the store lock file: {e}"),
    })?;
    if md.file_type().is_symlink() || !md.is_file() || is_reparse_point(&md) {
        return Err(ExecutorError::Locked {
            path: lock_path.to_path_buf(),
            message: format!(
                "the Tidyard store lock at {} is not a regular file; \
                 refusing to follow it. If no Tidyard is running, \
                 remove that entry and try again",
                lock_path.display()
            ),
        });
    }
    let mut open = std::fs::OpenOptions::new();
    open.read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open.custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_OPEN_REPARSE_POINT: open the link itself if
        // one was swapped in after the stat; the handle check
        // below then refuses it instead of following it.
        open.custom_flags(0x0020_0000);
    }
    let file = open.open(lock_path).map_err(|e| ExecutorError::Io {
        path: lock_path.to_path_buf(),
        message: format!("could not open the store lock file: {e}"),
    })?;
    refuse_reparse_handle(&file, lock_path)?;
    Ok((file, false))
}

fn acquire_store_lock(
    root: &Path,
    stale_after_secs: u64,
    now: i64,
) -> Result<StoreLock, ExecutorError> {
    let lock_path = root.join(STORE_LOCK_FILE);
    let token = new_token("lock-", now);
    let host = hostname();
    let (mut file, created) = open_lock_file(&lock_path)?;

    let judge = |file: &mut std::fs::File| -> ExistingRecord {
        let text = read_record(file);
        let record = parse_lock_record(&text);
        let same_host = record
            .host
            .as_deref()
            .map(|h| h.eq_ignore_ascii_case(&host) || h == "unknown")
            .unwrap_or(true);
        let alive = if same_host {
            record.pid.and_then(pid_alive)
        } else {
            None // foreign pid: never trusted locally
        };
        let mtime_age_secs = file
            .metadata()
            .ok()
            .and_then(|md| md.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| now.saturating_sub(d.as_secs() as i64));
        judge_existing_record(
            &text,
            mtime_age_secs,
            stale_after_secs,
            &host,
            alive,
            &lock_path,
        )
    };

    let finish = |mut file: std::fs::File,
                  broke_stale: Option<String>|
     -> Result<StoreLock, ExecutorError> {
        write_record(&mut file, &token, now, &host).map_err(|e| ExecutorError::Io {
            path: lock_path.clone(),
            message: format!("could not write the store lock record: {e}"),
        })?;
        let identity = file_identity_of(&file, &lock_path);
        Ok(StoreLock {
            path: lock_path.clone(),
            token: token.clone(),
            file,
            identity,
            broke_stale,
        })
    };

    match try_lock_file(&file) {
        TryLock::Acquired => match judge(&mut file) {
            ExistingRecord::Empty => finish(file, None),
            ExistingRecord::Recovered(reason) => finish(file, Some(reason)),
            ExistingRecord::Refuse(message) => {
                unlock_file(&file);
                Err(ExecutorError::Locked {
                    path: lock_path,
                    message,
                })
            }
        },
        TryLock::Contended => {
            let text = read_record(&mut file);
            let record = parse_lock_record(&text);
            let holder = match (record.pid, record.host, record.started_at_unix) {
                (Some(pid), Some(h), Some(started)) => {
                    format!(" (process {pid} on {h}, started at unix {started})")
                }
                (Some(pid), Some(h), None) => format!(" (process {pid} on {h})"),
                (Some(pid), None, _) => format!(" (process {pid})"),
                _ => String::new(),
            };
            Err(ExecutorError::Locked {
                path: lock_path.clone(),
                message: format!(
                    "Tidyard is already using the cleaned-items store{holder}. \
                     Wait for it to finish, then try again"
                ),
            })
        }
        TryLock::Unsupported(why) => {
            // Token-protocol fallback (see StoreLock docs): sole
            // holder is proven by exclusive creation, or by atomic
            // rename-aside of a provably stale record + exclusive
            // creation. Token revalidation before every mutation
            // is what makes this mode safe enough to proceed.
            if created {
                return finish(file, None);
            }
            match judge(&mut file) {
                ExistingRecord::Refuse(message) => Err(ExecutorError::Locked {
                    path: lock_path,
                    message: format!("{message} (OS lock unavailable: {why})"),
                }),
                verdict => {
                    let reason = match verdict {
                        ExistingRecord::Recovered(reason) => Some(reason),
                        _ => None,
                    };
                    drop(file);
                    let aside = root.join(format!(".tidyard-lock.stale-{token}"));
                    std::fs::rename(&lock_path, &aside).map_err(|e| ExecutorError::Locked {
                        path: lock_path.clone(),
                        message: format!(
                            "could not take over the Tidyard store lock at {} \
                                 ({e}; OS lock unavailable: {why})",
                            lock_path.display()
                        ),
                    })?;
                    match open_lock_file(&lock_path) {
                        Ok((file, true)) => {
                            let _ = std::fs::remove_file(&aside);
                            finish(file, reason)
                        }
                        Ok(_) | Err(_) => {
                            let _ = std::fs::remove_file(&aside);
                            Err(ExecutorError::Locked {
                                path: lock_path.clone(),
                                message: format!(
                                    "Tidyard is already using the cleaned-items \
                                     store (lock at {} was just taken by another \
                                     process). Wait for it to finish, then try again",
                                    lock_path.display()
                                ),
                            })
                        }
                    }
                }
            }
        }
    }
}

// --------------------------------------------------------------- executor

pub struct Executor {
    engine: QuarantineEngine,
    options: ExecutorOptions,
    // Held for the executor's lifetime; released on drop. Shared
    // (`Arc`) so the engine's mutation guard and the pre-move
    // callback can revalidate it at move/delete time (round 2 M2).
    lock: Arc<StoreLock>,
    broke_stale_lock: Option<String>,
    audit_warning: Option<String>,
}

impl Executor {
    /// Open the store under the single-writer lock (acquired before
    /// the engine's startup cleanup runs). `root` is created if
    /// needed. Policy fields of `options` are re-bound to `config`
    /// (P2-6): a caller cannot widen age/D5/kill-switch past config.
    pub fn open(
        root: PathBuf,
        store: HistoryStore,
        config: &Config,
        mut options: ExecutorOptions,
    ) -> Result<Executor, ExecutorError> {
        options.min_age_days = config.min_age_days;
        options.allow_check_first_quarantine = config.allow_check_first_quarantine;
        options.recent_activity_blocks_remove = config.recent_activity_blocks_remove;
        options.agent_state_enabled = config.categories.agent_state;
        options.reclaim_enabled = config.reclaim_allowed();
        std::fs::create_dir_all(&root).map_err(|e| ExecutorError::Io {
            path: root.clone(),
            message: format!("could not create quarantine store: {e}"),
        })?;
        let root = canonical_plain(&root).map_err(|e| ExecutorError::Io {
            path: root.clone(),
            message: format!("could not resolve quarantine store: {e}"),
        })?;
        let lock = Arc::new(acquire_store_lock(
            &root,
            options.lock_stale_after_secs,
            options.now(),
        )?);
        let broke_stale_lock = lock.broke_stale().map(str::to_string);
        let mut quarantine_options = QuarantineOptions::from_config(config);
        quarantine_options.set_now_unix(options.now_unix);
        // Move/delete-time lock revalidation (round 2 M2): the
        // engine invokes this guard immediately before a restore
        // rename/copy/source-deletion and before purge deletion,
        // not only at executor entry. Set before `open` so
        // startup cleanup is covered too.
        let guard_lock = Arc::clone(&lock);
        quarantine_options.set_mutation_guard(Arc::new(move || {
            guard_lock.validate().map_err(|e| e.to_string())
        }));
        #[cfg(feature = "test-seams")]
        quarantine_options.set_force_cross_volume(options.force_cross_volume);
        #[cfg(feature = "test-seams")]
        if let Some(hook) = options.engine_hook {
            quarantine_options = quarantine_options.with_hook(hook);
        }
        let mut engine = QuarantineEngine::open(root, store, quarantine_options)?;
        // Stale-lock recovery is audit-logged and the result is
        // checked (P2-9): a failed audit write is surfaced as a
        // warning, and the execute/restore/purge audit preflight
        // will refuse to mutate while the log stays unwritable.
        let mut audit_warning = None;
        if let Some(reason) = &broke_stale_lock {
            let root_text = engine.root().to_string_lossy().into_owned();
            if let Err(e) = engine.store_mut().record_audit(
                options.now(),
                "store-lock",
                &root_text,
                None,
                None,
                "recovered",
                Some(
                    &serde_json::json!({"reason": format!("broke stale store lock: {reason}")})
                        .to_string(),
                ),
            ) {
                audit_warning = Some(format!(
                    "recovered a stale store lock ({reason}) but could not \
                     write the audit log: {e}"
                ));
            }
        }
        Ok(Executor {
            engine,
            options,
            lock,
            broke_stale_lock,
            audit_warning,
        })
    }

    pub fn options(&self) -> &ExecutorOptions {
        &self.options
    }

    /// Quarantine store root (canonical).
    pub fn root(&self) -> &Path {
        self.engine.root()
    }

    /// What startup cleanup/recovery did at open (also
    /// audit-logged); callers must surface this, not swallow it.
    pub fn startup_cleanup(&self) -> &CleanupReport {
        self.engine.startup_cleanup()
    }

    /// Set when opening recovered a provably stale store lock.
    pub fn broke_stale_lock(&self) -> Option<&str> {
        self.broke_stale_lock.as_deref()
    }

    /// Set when the stale-lock audit write failed at open.
    pub fn audit_warning(&self) -> Option<&str> {
        self.audit_warning.as_deref()
    }

    /// Recent audit rows (read-only).
    pub fn list_audit(&self, limit: usize) -> Result<Vec<AuditRow>, ExecutorError> {
        Ok(self.engine.store().list_audit(limit)?)
    }

    /// Total audit rows (read-only), for disclosing history caps.
    pub fn audit_count(&self) -> Result<u64, ExecutorError> {
        Ok(self.engine.store().audit_count()?)
    }

    // Narrow store wrapper (P2-6): list / restore / purge one /
    // purge-expired only (purge-one added Phase 5 for the GUI
    // "Delete now", one explicit uid at a time). There is
    // deliberately no `engine_mut`: arbitrary quarantine/rebuild
    // through the executor would bypass re-proof, approval and
    // scope. Each call revalidates the
    // store lock token first; the engine re-checks the kill
    // switch and preflights the audit log before mutating.

    /// List cleaned items that can still be put back. Read-only;
    /// available even when the kill switch is off.
    pub fn list_quarantine(&self) -> Result<ListOutcome, ExecutorError> {
        self.lock.validate()?;
        Ok(self.engine.list())
    }

    /// Put one cleaned item back (never overwrites).
    pub fn restore(
        &mut self,
        uid: &str,
        options: RestoreOptions,
    ) -> Result<RestoredItem, ExecutorError> {
        self.lock.validate()?;
        Ok(self.engine.restore(uid, options)?)
    }

    /// Permanently delete one cleaned item now (Phase 5 "Delete
    /// now"), before its put-back window expires. Explicit,
    /// irreversible, audit-logged by the engine; the kill switch
    /// and store-lock revalidation apply exactly as for expiry
    /// purge. There is no bulk form: each uid is its own decision.
    pub fn purge(&mut self, uid: &str) -> Result<PurgedItem, ExecutorError> {
        self.lock.validate()?;
        Ok(self.engine.purge(uid)?)
    }

    /// Permanently delete cleaned items whose put-back window has
    /// expired as of the executor's clock. Callers cannot supply a
    /// future "now" to purge unexpired items.
    pub fn purge_expired(&mut self) -> Result<PurgeOutcome, ExecutorError> {
        self.lock.validate()?;
        Ok(self.engine.purge_expired(self.options.now())?)
    }

    /// Execute approved actions. `approval = None` is dry-run only:
    /// full re-proof, audit rows marked dry-run, nothing moved.
    pub fn execute(
        &mut self,
        actions: &[PlanAction],
        approval: Option<&BatchApproval>,
    ) -> CleanReport {
        self.execute_scoped(actions, approval, None)
    }

    /// Execute with an explicit scope: actions whose canonical
    /// path is outside every scope root are labelled excluded and
    /// never moved, even if approved (P2-7 — `tidyard clean
    /// <roots> --yes` must not clean known locations elsewhere).
    pub fn execute_scoped(
        &mut self,
        actions: &[PlanAction],
        approval: Option<&BatchApproval>,
        scope_roots: Option<&[PathBuf]>,
    ) -> CleanReport {
        let dry_run = approval.is_none();
        let batch_id = if dry_run {
            None
        } else {
            Some(new_token("b", self.options.now()))
        };
        if !dry_run {
            // Lock-token revalidation + audit preflight before the
            // first mutation (P1-2/P2-9): either failing aborts
            // the whole batch with nothing moved.
            if let Err(e) = self.lock.validate() {
                return aborted_report(actions, approval, &e.to_string());
            }
            let root_text = self.engine.root().to_string_lossy().into_owned();
            if let Err(e) = self.engine.audit_preflight("clean", &root_text) {
                return aborted_report(actions, approval, &e.to_string());
            }
        }
        let options = self.options.clone();
        run_actions(
            actions,
            approval,
            BatchContext {
                options: &options,
                engine: Some(&mut self.engine),
                batch_id,
                audit: true,
                dry_run,
                scope_roots,
                lock: Some(Arc::clone(&self.lock)),
            },
        )
    }
    /// Execute approved Docker actions (v0.2 Phase 3, irreversible).
    /// Consent is the distinct [`DockerApproval`] type; a filesystem
    /// `BatchApproval` cannot authorise this and vice versa.
    /// `approval = None` is dry-run only: full re-proof against the
    /// daemon, audit rows marked dry-run, no mutating call. Runs
    /// under the same store lock as filesystem cleaning, with the
    /// audit log preflighted before the first mutating call.
    pub fn execute_docker(
        &mut self,
        actions: &[PlanAction],
        approval: Option<&DockerApproval>,
        endpoint: &DockerEndpoint,
    ) -> DockerCleanReport {
        let dry_run = approval.is_none();
        let batch_id = if dry_run {
            None
        } else {
            Some(new_token("d", self.options.now()))
        };
        if !dry_run {
            if let Err(e) = self.lock.validate() {
                return aborted_docker_report(
                    actions,
                    approval,
                    endpoint,
                    &e.to_string(),
                    batch_id,
                    self.options.now(),
                    Some(self.engine.store_mut()),
                );
            }
            let root_text = self.engine.root().to_string_lossy().into_owned();
            if let Err(e) = self.engine.audit_preflight("docker-clean", &root_text) {
                return aborted_docker_report(
                    actions,
                    approval,
                    endpoint,
                    &e.to_string(),
                    batch_id,
                    self.options.now(),
                    Some(self.engine.store_mut()),
                );
            }
        }
        run_docker_actions(
            actions,
            approval,
            endpoint,
            RunContext {
                reclaim_enabled: self.options.reclaim_enabled,
                now_unix: self.options.now(),
                batch_id,
                audit: Some(self.engine.store_mut()),
                // Revalidated before every Docker action and again
                // immediately before each mutating call.
                lock: Some(Arc::clone(&self.lock)),
            },
        )
    }

    /// Execute approved worktree removals (v0.2 Phase 4). Consent
    /// is the distinct [`WorktreeApproval`] type; a filesystem
    /// `BatchApproval` or `DockerApproval` cannot authorise this.
    /// `approval = None` is dry-run only: full re-proof, audit rows
    /// marked dry-run, no git mutation. Runs under the same store
    /// lock as filesystem cleaning, with the audit log preflighted
    /// before the first removal. Removal is `git worktree remove`
    /// without `--force`; the branch is kept and verified.
    pub fn execute_worktrees(
        &mut self,
        actions: &[PlanAction],
        approval: Option<&WorktreeApproval>,
    ) -> WorktreeCleanReport {
        let dry_run = approval.is_none();
        let batch_id = if dry_run {
            None
        } else {
            Some(new_token("w", self.options.now()))
        };
        if !dry_run {
            if let Err(e) = self.lock.validate() {
                return aborted_worktree_report(
                    actions,
                    approval,
                    &e.to_string(),
                    batch_id,
                    self.options.now(),
                    Some(self.engine.store_mut()),
                );
            }
            let root_text = self.engine.root().to_string_lossy().into_owned();
            if let Err(e) = self.engine.audit_preflight("worktree-clean", &root_text) {
                return aborted_worktree_report(
                    actions,
                    approval,
                    &e.to_string(),
                    batch_id,
                    self.options.now(),
                    Some(self.engine.store_mut()),
                );
            }
        }
        // Canonical plain form for the overlap guard (M1): the
        // engine root was canonicalised at open, but never hand
        // the guard a raw/verbatim path to compare against the
        // canonical candidate.
        let store_root = canonical_plain_allow_missing(self.engine.root());
        run_worktree_actions(
            actions,
            approval,
            WorktreeRunContext {
                reclaim_enabled: self.options.reclaim_enabled,
                now_unix: self.options.now(),
                batch_id,
                audit: Some(self.engine.store_mut()),
                // Revalidated before every action and again
                // immediately before each removal.
                lock: Some(Arc::clone(&self.lock)),
                store_root: Some(store_root),
                process_snapshot: self.options.process_snapshot_override(),
                pre_remove_hook: self.options.pre_worktree_remove_hook(),
                recent_activity_blocks_remove: self.options.recent_activity_blocks_remove,
                agent_home: self.options.agent_home(),
                agent_state_enabled: self.options.agent_state_enabled,
                lock_probe: self.options.lock_probe(),
            },
        )
    }
}

/// Whole-batch abort before any mutation (lock lost / audit log
/// unwritable): approved actions fail plainly, the rest are
/// labelled not-approved. Nothing was moved.
fn aborted_report(
    actions: &[PlanAction],
    approval: Option<&BatchApproval>,
    why: &str,
) -> CleanReport {
    let mut outcomes = Vec::new();
    for action in actions {
        let approved = approval
            .map(|a| a.contains(&action.item_id))
            .unwrap_or(false);
        outcomes.push(CleanOutcome {
            item_id: action.item_id.clone(),
            category: action.category,
            category_label: action.category_label.clone(),
            path: canonical_plain(Path::new(&action.path_or_ref))
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| action.path_or_ref.clone()),
            status: if approved {
                "failed".to_string()
            } else {
                "not-approved".to_string()
            },
            plain_reason: "Tidyard could not prove it was safe to start, so nothing was cleaned"
                .to_string(),
            reasons: vec![format!("batch aborted before any mutation: {why}")],
            evidence: Vec::new(),
            plan_verdict: action.verdict,
            fresh_verdict: None,
            apparent_bytes: 0,
            allocated_bytes: 0,
            reclaimable_est_bytes: 0,
            uid: None,
            expires_at_unix: None,
            cross_volume: false,
            warnings: Vec::new(),
        });
    }
    let mut totals = CleanTotals {
        actions: outcomes.len() as u64,
        ..CleanTotals::default()
    };
    for outcome in &outcomes {
        if outcome.status == "failed" {
            totals.failed += 1;
        } else {
            totals.skipped += 1;
        }
    }
    CleanReport {
        dry_run: false,
        batch_id: None,
        outcomes,
        totals,
        notes: vec![format!("batch aborted before any mutation: {why}")],
    }
}

/// Dry-run preview with no store access: re-proves every action and
/// reports what would happen. Creates nothing, audits nothing,
/// takes no lock. This is `tidyard clean` without `--yes`.
/// Options are bound to `config` (P2-6).
pub fn preview_clean(actions: &[PlanAction], config: &Config) -> CleanReport {
    preview_clean_scoped(actions, config, None)
}

/// [`preview_clean`] with an explicit scope (P2-7): actions
/// outside every scope root are labelled excluded.
pub fn preview_clean_scoped(
    actions: &[PlanAction],
    config: &Config,
    scope_roots: Option<&[PathBuf]>,
) -> CleanReport {
    let options = ExecutorOptions::from_config(config);
    run_actions(
        actions,
        None,
        BatchContext {
            options: &options,
            engine: None,
            batch_id: None,
            audit: false,
            dry_run: true,
            scope_roots,
            lock: None,
        },
    )
}

/// Dry-run preview honouring a ticked approval (Phase 5 GUI
/// re-preview binding): full re-proof, no store access, no lock,
/// no audit, nothing moved — but individually approved ids are
/// judged by the D5 narrow rule exactly as execution would judge
/// them, so a Check-first item that would quarantine previews as
/// `would-quarantine` and one that would skip previews with its
/// plain skip reason. Ids outside the approval preview as
/// `not-approved`. Approval here authorises nothing: execution
/// re-proves again under the store lock.
pub fn preview_clean_approved(
    actions: &[PlanAction],
    config: &Config,
    approval: &BatchApproval,
    scope_roots: Option<&[PathBuf]>,
) -> CleanReport {
    let options = ExecutorOptions::from_config(config);
    run_actions(
        actions,
        Some(approval),
        BatchContext {
            options: &options,
            engine: None,
            batch_id: None,
            audit: false,
            dry_run: true,
            scope_roots,
            lock: None,
        },
    )
}

/// May this Check-first item be *offered* as individually tickable
/// in the GUI (Phase 5)? Offering policy lives here, not in the
/// frontend: D5 flag on, NEEDS-DECISION verdict, eligible
/// filesystem category, counted toward totals (not a container
/// duplicate), and not D6-excluded (agent history / shared pnpm
/// store / `.git` internals are never offered). Docker and
/// worktree Check-first items are never offered — D5's safety net
/// is quarantine reversibility, which they do not have. Offered
/// is not eligible: execution re-proof (D5 sole-blocker rule)
/// remains the final word and skips anything unproven.
pub fn check_first_offered(item: &Item, config: &Config) -> bool {
    // D7 on + recent activity: not offered. Execution could
    // never clean it (D5's sole-blocker proof runs through the
    // D7 classifier), so offering the tick would be a false
    // promise; it becomes offerable when activity cools.
    let d7_recent = config.recent_activity_blocks_remove && {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        item.newest_file_mtime_unix
            .is_some_and(|mtime| is_recent(mtime, now))
            // Owner activity counts too (H1): the classifier
            // carries it on the item for exactly this check.
            || item
                .owner_newest_file_mtime_unix
                .is_some_and(|mtime| is_recent(mtime, now))
            || item
                .agent_session_mtime_unix
                .is_some_and(|mtime| is_recent(mtime, now))
    };
    config.allow_check_first_quarantine
        && !d7_recent
        && item.verdict == Verdict::NeedsDecision
        && item.counts_toward_totals
        && is_eligible_category(item.category)
        && exclusion_for_components(&normalized_components(Path::new(&item.path_or_ref))).is_none()
}

/// May the D3 auto-clean policy (Phase 6) even *consider* this
/// plan action? Policy selection lives here, next to the D5/D6
/// rules it must never widen: Safe-to-clean (REMOVE) filesystem
/// quarantine moves in eligible categories only, never
/// D6-excluded (agent history / shared pnpm store / `.git` /
/// sensitive ancestors). Docker actions (`docker_api`), worktree
/// removals (`git_worktree_remove`) and Check-first items have no
/// auto-clean path by construction. Considered is not approved:
/// execution re-proof remains the final word per item.
pub fn auto_clean_candidate(action: &PlanAction) -> bool {
    action.action_kind == "quarantine_move"
        && action.verdict == Verdict::Remove
        && is_eligible_category(action.category)
        && exclusion_for_components(&normalized_components(Path::new(&action.path_or_ref)))
            .is_none()
}

/// Test-seam preview with injected clock/process snapshot.
#[cfg(feature = "test-seams")]
pub fn preview_clean_with_options(
    actions: &[PlanAction],
    options: &ExecutorOptions,
    scope_roots: Option<&[PathBuf]>,
) -> CleanReport {
    run_actions(
        actions,
        None,
        BatchContext {
            options,
            engine: None,
            batch_id: None,
            audit: false,
            dry_run: true,
            scope_roots,
            lock: None,
        },
    )
}

// --------------------------------------------------------------- re-proof

struct Reproof {
    /// Proven eligible to quarantine now.
    eligible: bool,
    /// Never offered (D6 / non-filesystem / sensitive contents).
    excluded: bool,
    fresh_verdict: Option<Verdict>,
    plain_reason: String,
    reasons: Vec<String>,
    evidence: Vec<Evidence>,
    apparent_bytes: u64,
    allocated_bytes: u64,
    /// Canonical path all checks ran on (when it could be proven).
    canonical_path: Option<PathBuf>,
    /// Dev+inode identity of the canonical path at re-proof time;
    /// the pre-move callback must see the same identity.
    identity: Option<(u64, u64)>,
}

impl Reproof {
    fn excluded(plain: &str, reason: String) -> Reproof {
        Reproof {
            eligible: false,
            excluded: true,
            fresh_verdict: None,
            plain_reason: plain.to_string(),
            reasons: vec![reason],
            evidence: Vec::new(),
            apparent_bytes: 0,
            allocated_bytes: 0,
            canonical_path: None,
            identity: None,
        }
    }
    fn skipped(plain: &str, reason: String) -> Reproof {
        Reproof {
            eligible: false,
            excluded: false,
            fresh_verdict: None,
            plain_reason: plain.to_string(),
            reasons: vec![reason],
            evidence: Vec::new(),
            apparent_bytes: 0,
            allocated_bytes: 0,
            canonical_path: None,
            identity: None,
        }
    }
}

fn is_eligible_category(category: Category) -> bool {
    matches!(
        category,
        Category::NodeModules
            | Category::RustTarget
            | Category::PythonVenv
            | Category::PythonCache
            | Category::NextBuild
            | Category::BuildOutput
            | Category::PackageCache
            | Category::LocalCiCache
    )
}

fn is_regenerable(category: Category) -> bool {
    matches!(
        category,
        Category::NodeModules
            | Category::RustTarget
            | Category::PythonVenv
            | Category::PythonCache
            | Category::NextBuild
            | Category::BuildOutput
    )
}

/// D6 / history exclusion for a component list, if any. Returns
/// (plain reason, technical reason).
fn exclusion_for_components(components: &[String]) -> Option<(&'static str, String)> {
    if components
        .iter()
        .any(|c| AGENT_DIR_NAMES.contains(&c.as_str()))
    {
        return Some((
            "This is your AI session history — Tidyard never cleans it",
            "path is inside an agent state directory (D6), never offered".into(),
        ));
    }
    if components
        .iter()
        .any(|c| c == ".pnpm-store" || c == "pnpm-store")
        || components
            .windows(2)
            .any(|w| w[0] == "pnpm" && w[1] == "store")
    {
        return Some((
            "Shared by all your projects — Tidyard never cleans this",
            "shared pnpm store is excluded from reclaim (D6), never offered".into(),
        ));
    }
    if components.iter().any(|c| c == ".git") {
        return Some((
            "This is project history data — Tidyard never cleans it directly",
            "path is inside a .git directory".into(),
        ));
    }
    if components
        .iter()
        .any(|c| SENSITIVE_ANCESTOR_NAMES.contains(&c.as_str()))
    {
        return Some((
            "This is inside a settings or passwords folder — Tidyard never cleans it",
            "path is inside a sensitive ancestor directory (.ssh/.gnupg/.aws/.kube), \
             never offered"
                .into(),
        ));
    }
    None
}

/// Does the canonical path still look like the category claims? A
/// hand-built or stale action must not quarantine e.g. a whole
/// `.cargo` home or a source directory that merely shares a
/// cache's category label.
fn category_path_shape(category: Category, path: &Path) -> bool {
    let components = normalized_components(path);
    let name = components.last().map(String::as_str).unwrap_or("");
    let parent = components
        .get(components.len().saturating_sub(2))
        .map(String::as_str)
        .unwrap_or("");
    let grandparent = components
        .get(components.len().saturating_sub(3))
        .map(String::as_str)
        .unwrap_or("");
    if is_regenerable(category) {
        // Canonical name is the real name; compare case-insensitively
        // via the normalised component.
        return Category::from_dir_name(name) == Some(category);
    }
    match category {
        Category::LocalCiCache => {
            matches!(name, ".act" | "act-cache")
                || (name == "act"
                    && (matches!(parent, ".cache" | "local" | "caches")
                        || (parent == "share" && grandparent == ".local")))
        }
        Category::PackageCache => match name {
            ".npm" | "npm-cache" | "ms-playwright" => true,
            "uv" | "yarn" => parent == ".cache",
            "cache" => matches!(parent, "uv" | ".yarn"),
            "registry" => parent == ".cargo",
            _ => false,
        },
        _ => false,
    }
}

/// One forbidden thing found inside an item tree.
enum InsideHit {
    /// Nested excluded directory (.git / agent state / pnpm store).
    ExcludedDir(String),
    /// Sensitive-named entry.
    Sensitive(String),
}

/// Walk the tree by name only. Returns the first forbidden
/// relative path found, or an error string when any entry cannot
/// be read (unknown ⇒ skip). Symlinks are never followed. Nested
/// `.git`/agent-state/pnpm-store directories anywhere inside the
/// item exclude it (P1-4): a `node_modules` containing a nested
/// checkout or agent history is not plain regenerable output.
fn forbidden_inside(root: &Path) -> Result<Option<InsideHit>, String> {
    // (dir, normalised parent component) — parent tracked for the
    // nested `pnpm/store` pair.
    let mut stack: Vec<(PathBuf, String)> = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, parent_name)) = stack.pop() {
        let entries =
            std::fs::read_dir(&dir).map_err(|e| format!("cannot list {}: {e}", dir.display()))?;
        for entry in entries {
            let entry =
                entry.map_err(|e| format!("cannot read entry in {}: {e}", dir.display()))?;
            let name = entry.file_name();
            let name_text = name.to_string_lossy().into_owned();
            let normalized = name_text
                .to_ascii_lowercase()
                .trim_end_matches(['.', ' '])
                .to_string();
            let rel = entry
                .path()
                .strip_prefix(root)
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| name_text.clone());
            if normalized == ".git"
                || AGENT_DIR_NAMES.contains(&normalized.as_str())
                || normalized == ".pnpm-store"
                || normalized == "pnpm-store"
                || (normalized == "store" && parent_name == "pnpm")
            {
                return Ok(Some(InsideHit::ExcludedDir(rel)));
            }
            if is_sensitive_name(&name_text) {
                return Ok(Some(InsideHit::Sensitive(rel)));
            }
            let md = entry
                .metadata()
                .map_err(|e| format!("cannot stat {}: {e}", entry.path().display()))?;
            // DirEntry::metadata does not follow symlinks.
            if md.is_dir() && !md.file_type().is_symlink() {
                stack.push((entry.path(), normalized));
            }
        }
    }
    Ok(None)
}

/// Check engine inventory entry paths (relative, `/`-joined)
/// against the same forbidden-name rules. Used by the pre-move
/// callback (P1-3) so the inventoried tree itself — not just a
/// fresh walk — is proven clean at move time.
fn forbidden_inventory_entry(rel_paths: &[String]) -> Option<String> {
    for rel in rel_paths {
        if rel == "." {
            continue;
        }
        let components: Vec<String> = rel
            .split('/')
            .map(|c| {
                c.to_ascii_lowercase()
                    .trim_end_matches(['.', ' '])
                    .to_string()
            })
            .collect();
        if let Some((_, why)) = exclusion_for_components(&components) {
            return Some(format!("inventory entry {rel}: {why}"));
        }
        if let Some(name) = components.last() {
            if is_sensitive_name(name) {
                return Some(format!("sensitive file in inventory: {rel}"));
            }
        }
    }
    None
}

fn has_git_ancestor(path: &Path) -> bool {
    let mut cur: Option<&Path> = Some(path);
    while let Some(dir) = cur {
        if std::fs::symlink_metadata(dir.join(".git")).is_ok() {
            return true;
        }
        cur = dir.parent();
    }
    false
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProcessSignal {
    Pass,
    Fail,
    Unknown,
}

/// Identity-level exclusion (D6 / non-filesystem) on the canonical
/// path when it exists, else the raw path: such an action will
/// never move anything, so it must not "cover" descendants in
/// batch dedup either — each descendant is excluded on its own.
fn quick_excluded(action: &PlanAction) -> bool {
    if action.action_kind != "quarantine_move" || !is_eligible_category(action.category) {
        return true;
    }
    let raw = Path::new(&action.path_or_ref);
    let path = canonical_plain(raw).unwrap_or_else(|_| raw.to_path_buf());
    exclusion_for_components(&normalized_components(&path)).is_some()
}

/// Dedup key: the canonical path, but only for actions whose id
/// actually names that canonical path and which are not excluded.
/// An alias action (id naming the alias, not the canonical path)
/// can neither cover nor be covered — it is rejected on its own
/// by re-proof, and the canonical action remains eligible.
fn dedup_key(action: &PlanAction) -> Option<PathBuf> {
    if quick_excluded(action) {
        return None;
    }
    let canonical = canonical_plain(Path::new(&action.path_or_ref)).ok()?;
    if action.item_id != format!("fs:{}", canonical.display()) {
        // Windows discovery ids may carry the verbatim prefix on
        // the canonical path (never on an alias).
        let verbatim = format!(r"fs:\\?\{}", canonical.display());
        if action.item_id != verbatim {
            return None;
        }
    }
    Some(canonical)
}

/// Does `item_id` name exactly the canonical path — plain form,
/// or the Windows verbatim form of that same path? An empty or
/// missing verbatim form never matches (in particular the id
/// `"fs:"` matches nothing), and a verbatim path that strips to
/// a *different* path (raced swap between canonicalisations)
/// does not match either.
fn item_id_matches_canonical(item_id: &str, canonical: &Path, verbatim: Option<&Path>) -> bool {
    if item_id == format!("fs:{}", canonical.display()) {
        return true;
    }
    match verbatim {
        Some(verbatim)
            if !verbatim.as_os_str().is_empty() && strip_verbatim(verbatim) == canonical =>
        {
            item_id == format!("fs:{}", verbatim.display())
        }
        _ => false,
    }
}

fn reprove(action: &PlanAction, options: &ExecutorOptions, individually_approved: bool) -> Reproof {
    // --- identity / category / D6 exclusions -------------------------
    if action.action_kind != "quarantine_move" {
        return Reproof::excluded(
            "Not cleaned by filesystem clean — this needs its own step",
            format!(
                "action kind {} is not a filesystem quarantine move (Phase 3/4 own it)",
                action.action_kind
            ),
        );
    }
    match action.category {
        Category::AgentState => {
            return Reproof::excluded(
                "This is your AI session history — Tidyard never cleans it",
                "agent state/history is excluded from reclaim (D6), never offered".into(),
            )
        }
        c if !is_eligible_category(c) => {
            return Reproof::excluded(
                "Not something Tidyard cleans automatically",
                format!(
                    "category {} is not an eligible filesystem category",
                    c.key()
                ),
            )
        }
        _ => {}
    }
    let raw_path = PathBuf::from(&action.path_or_ref);
    if !raw_path.is_absolute() {
        return Reproof::skipped(
            "Tidyard could not prove this is safe, so it was skipped",
            format!("path is not absolute: {}", action.path_or_ref),
        );
    }
    // Raw-path D6 first (labels a vanished agent-history action as
    // excluded, not merely skipped), then canonical D6 — the
    // canonical check is the one that cannot be disguised by a
    // symlinked ancestor (P1-1).
    if let Some((plain, why)) = exclusion_for_components(&normalized_components(&raw_path)) {
        return Reproof::excluded(plain, why);
    }
    let canonical = match canonical_plain(&raw_path) {
        Ok(c) => c,
        Err(e) => {
            return Reproof::skipped(
                "This is already gone, so there was nothing to clean",
                format!("cannot canonicalise {}: {e}", raw_path.display()),
            )
        }
    };
    if let Some((plain, why)) = exclusion_for_components(&normalized_components(&canonical)) {
        let mut proof = Reproof::excluded(
            plain,
            format!("{why} (canonical path {})", canonical.display()),
        );
        proof.canonical_path = Some(canonical);
        return proof;
    }
    // The id must name the canonical path (plain or verbatim form).
    // An alias id — symlink, case variant, trailing dot, 8.3 name —
    // is rejected, never silently moved under a different identity.
    // A failed second canonicalise yields no verbatim id at all
    // (round 2 small): the old empty-string fallback made the id
    // "fs:" match any path whose re-canonicalise raced/vanished.
    let verbatim = std::fs::canonicalize(&raw_path).ok();
    if !item_id_matches_canonical(&action.item_id, &canonical, verbatim.as_deref()) {
        let mut proof = Reproof::skipped(
            "Tidyard could not prove this is safe, so it was skipped",
            format!(
                "item id {} does not match canonical path {} (alias ids are rejected)",
                action.item_id,
                canonical.display()
            ),
        );
        proof.canonical_path = Some(canonical);
        return proof;
    }
    if !category_path_shape(action.category, &canonical) {
        let mut proof = Reproof::skipped(
            "Tidyard could not prove this is safe, so it was skipped",
            format!(
                "canonical path {} does not match the {} shape it was planned as",
                canonical.display(),
                action.category.key()
            ),
        );
        proof.canonical_path = Some(canonical);
        return proof;
    }

    // --- existence / shape / identity --------------------------------
    let md = match std::fs::symlink_metadata(&canonical) {
        Ok(md) => md,
        Err(e) => {
            return Reproof::skipped(
                "This is already gone, so there was nothing to clean",
                format!("cannot stat {}: {e}", canonical.display()),
            )
        }
    };
    if md.file_type().is_symlink() || !md.is_dir() {
        let mut proof = Reproof::skipped(
            "Tidyard could not prove this is safe, so it was skipped",
            format!(
                "{} is not a real directory (link or file)",
                canonical.display()
            ),
        );
        proof.canonical_path = Some(canonical);
        return proof;
    }
    let Some(identity) = identity_of(&canonical) else {
        let mut proof = Reproof::skipped(
            "Tidyard could not prove this is safe, so it was skipped",
            format!(
                "cannot prove the identity (dev+inode) of {}",
                canonical.display()
            ),
        );
        proof.canonical_path = Some(canonical);
        return proof;
    };

    // --- sensitive / excluded contents guard (names only) ------------
    match forbidden_inside(&canonical) {
        Ok(Some(InsideHit::ExcludedDir(rel))) => {
            let mut proof = Reproof::excluded(
                "Contains project history or AI session data — Tidyard never cleans this",
                format!(
                    "excluded directory inside item: {rel} (nested .git/agent-state/pnpm-store/sensitive)"
                ),
            );
            proof.canonical_path = Some(canonical);
            proof.identity = Some(identity);
            return proof;
        }
        Ok(Some(InsideHit::Sensitive(rel))) => {
            let mut proof = Reproof::excluded(
                "Contains a settings or passwords file — Tidyard never cleans this",
                format!("sensitive file inside item: {rel} (name only; contents never read)"),
            );
            proof.canonical_path = Some(canonical);
            proof.identity = Some(identity);
            return proof;
        }
        Ok(None) => {}
        Err(why) => {
            let mut proof = Reproof::skipped(
                "Tidyard could not check everything inside, so it was skipped",
                why,
            );
            proof.canonical_path = Some(canonical);
            proof.identity = Some(identity);
            return proof;
        }
    }

    // --- fresh size scan ----------------------------------------------
    let report = match scan(
        &canonical,
        &ScanOptions {
            top_n: 1,
            threads: 0,
            stay_on_device: false,
            include_top_files: false,
        },
    ) {
        Ok(r) => r,
        Err(e) => {
            let mut proof = Reproof::skipped(
                "Tidyard could not check this just now, so it was skipped",
                format!("fresh scan failed: {e}"),
            );
            proof.canonical_path = Some(canonical);
            proof.identity = Some(identity);
            return proof;
        }
    };
    if report.totals.errors > 0 {
        let mut proof = Reproof::skipped(
            "Tidyard could not check everything inside, so it was skipped",
            format!(
                "fresh scan hit {} unreadable entr(ies); unknown is never safe",
                report.totals.errors
            ),
        );
        proof.canonical_path = Some(canonical);
        proof.identity = Some(identity);
        return proof;
    }
    let apparent_bytes = report.totals.apparent_bytes;
    let allocated_bytes = report.totals.allocated_bytes;
    let with_bytes = |mut proof: Reproof| {
        proof.apparent_bytes = apparent_bytes;
        proof.allocated_bytes = allocated_bytes;
        proof.canonical_path = Some(canonical.clone());
        proof.identity = Some(identity);
        proof
    };

    // --- owner worktree state, fresh (canonical path) -----------------
    let git_ancestor = has_git_ancestor(&canonical);
    let owner = match owner_worktree_state(&canonical) {
        Ok(Some(state)) => Some(state),
        Ok(None) if git_ancestor => {
            return with_bytes(Reproof::skipped(
                "Tidyard could not prove the project is finished, so it was skipped",
                "a .git directory encloses this item but its worktree state \
                 could not be determined; unknown is never safe"
                    .into(),
            ))
        }
        Ok(None) => None,
        Err(GitError::NotInstalled) if !git_ancestor => None,
        Err(e) => {
            return with_bytes(Reproof::skipped(
                "Tidyard could not prove the project is finished, so it was skipped",
                format!("owner worktree check failed: {e}"),
            ))
        }
    };

    // --- process check, fresh ------------------------------------------
    let snapshot = match &options.process_snapshot {
        Some(s) => s.clone(),
        None => process_cwds(),
    };
    let (process_signal, process_evidence) = match &snapshot {
        Ok(snapshot) => {
            let found = snapshot.entries.iter().find(|(_, cwd)| {
                let cwd_plain = canonical_plain(cwd).unwrap_or_else(|_| strip_verbatim(cwd));
                cwd_plain == canonical || cwd_plain.starts_with(&canonical)
            });
            match found {
                Some((pid, cwd)) => (
                    ProcessSignal::Fail,
                    Evidence::fail(
                        "process",
                        format!(
                            "pid {pid} is running with cwd inside this item ({})",
                            cwd.display()
                        ),
                    ),
                ),
                None if !snapshot.is_complete() => (
                    // Partial snapshot (P2-5): a pass cannot be proven.
                    ProcessSignal::Unknown,
                    Evidence::unknown(
                        "process",
                        format!(
                            "partial process snapshot: {} process(es) could not be \
                             inspected, so no-process-inside cannot be proven",
                            snapshot.unreadable
                        ),
                    ),
                ),
                None => (
                    ProcessSignal::Pass,
                    Evidence::pass("process", "no process cwd inside item (checked just now)"),
                ),
            }
        }
        Err(why) => (
            ProcessSignal::Unknown,
            Evidence::unknown("process", why.clone()),
        ),
    };

    // --- agent session activity, fresh (Phase 7, names/mtimes only) ---
    // Matched to this item or its owning worktree. Global
    // activity never matches. No home / no match = no signal,
    // which proves nothing.
    // M1: agent_state off = do not look at session folders.
    let session = if options.agent_state_enabled {
        options.agent_home.as_ref()
    } else {
        None
    }
    .and_then(|home| {
        let mut candidates: Vec<&Path> = vec![canonical.as_path()];
        if let Some(owner) = &owner {
            candidates.push(owner.path.as_path());
        }
        matched_session_for(home, OsKind::current(), &candidates)
    });
    let newest_file_mtime_unix = report.totals.newest_file_mtime_unix;
    // H1: owner newest-file (fresh via OwnerWorktreeState)
    // counts as recent activity for this item.
    let owner_newest_file_mtime_unix = owner.as_ref().and_then(|o| o.newest_file_mtime_unix);
    let recent_file_mins = [newest_file_mtime_unix, owner_newest_file_mtime_unix]
        .into_iter()
        .flatten()
        .max()
        .filter(|mtime| is_recent(*mtime, options.now()))
        .map(|mtime| minutes_ago(mtime, options.now()));
    let recent_session = session.filter(|(_, _, mtime)| is_recent(*mtime, options.now()));

    // --- age, fresh (same signal discovery uses: dir mtime) -----------
    let last_used_at_unix = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64);
    let age_days = last_used_at_unix.map(|used| (options.now() - used).div_euclid(86_400));
    let age_old = age_days
        .map(|days| days >= 0 && days as u64 >= options.min_age_days)
        .unwrap_or(false);

    // --- fresh classification (existing policy, fresh signals) --------
    let classify_fresh = |process_evidence: Evidence| -> Item {
        let mut item = Item::new(
            format!("fs:{}", canonical.display()),
            action.category,
            canonical.display().to_string(),
        );
        item.apparent_bytes = apparent_bytes;
        item.allocated_bytes = allocated_bytes;
        item.last_used_at_unix = last_used_at_unix;
        item.newest_file_mtime_unix = newest_file_mtime_unix;
        if let Some((agent, _label, mtime)) = session {
            item.agent_session_agent = Some(agent.to_string());
            item.agent_session_mtime_unix = Some(mtime);
        }
        item.evidence.push(process_evidence);
        let mut items: Vec<Item> = Vec::new();
        if let Some(owner) = &owner {
            let owner_path = canonical_plain(&owner.path).unwrap_or_else(|_| owner.path.clone());
            let mut owner_item = Item::new(
                format!("worktree:{}", owner_path.display()),
                Category::Worktree,
                owner_path.display().to_string(),
            );
            owner_item.verdict = owner.verdict;
            owner_item.counts_toward_totals = false;
            // H1: fresh owner newest-file drives the D7
            // owner-inheritance in classify_items.
            owner_item.newest_file_mtime_unix = owner.newest_file_mtime_unix;
            if let Some((agent, _label, mtime)) = session {
                owner_item.agent_session_agent = Some(agent.to_string());
                owner_item.agent_session_mtime_unix = Some(mtime);
            }
            // Fresh owner checks + main/linked kind drive the
            // classifier's owner gate (P2-8 main-worktree rule).
            for check in &owner.checks {
                owner_item.evidence.push(check.clone());
            }
            owner_item.evidence.push(Evidence::pass(
                "worktree-kind",
                if owner.is_main { "main" } else { "linked" },
            ));
            // The owner's verdict was recomputed fresh above; the
            // process signal under test is the item's, so the pseudo
            // owner item must not be downgraded by it here.
            owner_item.evidence.push(Evidence::pass(
                "process",
                "owner verdict recomputed fresh at action time",
            ));
            items.push(owner_item);
        }
        items.push(item);
        classify_items(
            &mut items,
            &ClassifyContext {
                min_age_days: options.min_age_days,
                now_unix: options.now(),
                recent_activity_blocks_remove: options.recent_activity_blocks_remove,
            },
        );
        items.pop().expect("item is last")
    };

    let fresh = classify_fresh(process_evidence);
    let mut evidence = fresh.evidence.clone();
    let mut reasons = fresh.reasons.clone();
    if let Some(owner) = &owner {
        for check in &owner.checks {
            evidence.push(Evidence {
                name: format!("owner-{}", check.name),
                status: check.status.clone(),
                detail: check.detail.clone(),
            });
        }
        for reason in &owner.reasons {
            reasons.push(format!("owner worktree: {reason}"));
        }
    }

    let base = |eligible: bool, plain_reason: String| Reproof {
        eligible,
        excluded: false,
        fresh_verdict: Some(fresh.verdict),
        plain_reason,
        reasons: reasons.clone(),
        evidence: evidence.clone(),
        apparent_bytes,
        allocated_bytes,
        canonical_path: Some(canonical.clone()),
        identity: Some(identity),
    };

    let proof = match fresh.verdict {
        Verdict::Remove => base(
            true,
            "Checked again just now and still safe to clean".to_string(),
        ),
        Verdict::NeedsDecision
            if options.allow_check_first_quarantine
                && individually_approved
                && process_signal == ProcessSignal::Unknown
                // D5 sole-blocker must not mask age (P3): a recent
                // item is a blocker of its own, even when a REMOVE
                // owner would bypass age in the classifier.
                && age_old
                && classify_fresh(Evidence::pass(
                    "process",
                    "hypothetical pass for D5 sole-blocker check",
                ))
                .verdict
                    == Verdict::Remove =>
        {
            // D5 narrow rule: individually approved, flag on, old
            // enough, and the unknown process check is the ONLY
            // blocker. Quarantine reversibility is the safety net.
            let mut proof = base(
                true,
                "Check first, approved by you one by one: running apps could not be \
                 checked on this system, but everything else is proven and this can \
                 be put back"
                    .to_string(),
            );
            proof.reasons.push(
                "D5: allow_check_first_quarantine on, individually approved, \
                 unknown process check is the sole blocker, age proof passes"
                    .to_string(),
            );
            proof
        }
        _ => {
            let owner_dirty = owner
                .as_ref()
                .map(|o| {
                    o.checks
                        .iter()
                        .any(|c| c.name == "clean" && c.status == "fail")
                })
                .unwrap_or(false);
            let owner_ignored = owner
                .as_ref()
                .map(|o| {
                    o.checks
                        .iter()
                        .any(|c| c.name == "ignored-files" && c.status != "pass")
                })
                .unwrap_or(false);
            let plain = if options.recent_activity_blocks_remove
                && (recent_file_mins.is_some() || recent_session.is_some())
            {
                // D7 downgrade at re-proof: name the activity in
                // plain words. (D5 cannot bypass this: its
                // hypothetical-process-pass classification runs
                // through the same D7 rule and stays Check first.)
                match (recent_session, recent_file_mins) {
                    (Some((_, label, mtime)), _) => format!(
                        "{label} was active in this project {} minute(s) ago, \
                         so this is Check first and was skipped",
                        minutes_ago(mtime, options.now())
                    ),
                    (None, Some(mins)) => format!(
                        "Files in here changed {mins} minute(s) ago — someone \
                         may be working here, so this is Check first and was skipped"
                    ),
                    (None, None) => unreachable!("guarded by the branch condition"),
                }
            } else if process_signal == ProcessSignal::Fail {
                "An app is using this right now, so it was skipped".to_string()
            } else if owner_dirty
                || matches!(owner.as_ref().map(|o| o.verdict), Some(Verdict::KeepActive))
                    && !owner.as_ref().map(|o| o.is_main).unwrap_or(false)
            {
                "The project this belongs to is still in use, so it was skipped".to_string()
            } else if owner_ignored
                || matches!(
                    owner.as_ref().map(|o| o.verdict),
                    Some(Verdict::NeedsDecision)
                )
            {
                "Tidyard could not prove the project is finished, so it was skipped".to_string()
            } else if let Some(days) = age_days {
                if days < options.min_age_days as i64 {
                    format!(
                        "Used recently ({}), so Tidyard leaves it alone for now",
                        if days <= 0 {
                            "today".to_string()
                        } else if days == 1 {
                            "yesterday".to_string()
                        } else {
                            format!("{days} days ago")
                        }
                    )
                } else if process_signal == ProcessSignal::Unknown {
                    "Tidyard could not check running apps on this system, so this \
                     is Check first and was skipped"
                        .to_string()
                } else {
                    "Tidyard could not prove this is safe, so it was skipped".to_string()
                }
            } else if process_signal == ProcessSignal::Unknown {
                "Tidyard could not check running apps on this system, so this \
                 is Check first and was skipped"
                    .to_string()
            } else {
                "Tidyard could not prove this is safe, so it was skipped".to_string()
            };
            base(false, plain)
        }
    };
    if !proof.eligible {
        return proof;
    }
    // --- Windows positive-only lock probe (Phase 7, M4) --------------
    // Only now, after fresh classification proved the item
    // eligible (Safe, or D5 sole-blocker): probing items that
    // will skip anyway would open files for no decision.
    // A proven locked file inside the item skips it outright
    // (an app is using it now; the move would likely fail on
    // Windows anyway). No positive = no signal, recorded
    // nowhere as a pass.
    if let Some(locked) = options.probe_locked(&canonical) {
        let rel = locked
            .strip_prefix(&canonical)
            .unwrap_or(&locked)
            .display()
            .to_string();
        let mut proof = Reproof::skipped(
            "An app is using a file in here right now, so it was skipped",
            format!(
                "file-lock positive: {rel} is open in another app (positive-only \
                 probe; absence would prove nothing)"
            ),
        );
        proof.fresh_verdict = Some(Verdict::KeepActive);
        proof.evidence = {
            let mut ev = evidence.clone();
            ev.push(Evidence::fail(
                "file-lock",
                format!("{rel} is open in another app right now"),
            ));
            ev
        };
        proof.apparent_bytes = apparent_bytes;
        proof.allocated_bytes = allocated_bytes;
        proof.canonical_path = Some(canonical);
        proof.identity = Some(identity);
        return proof;
    }

    proof
}

// ------------------------------------------------------------ batch runner

/// Everything one batch run needs besides the actions/approval.
struct BatchContext<'a> {
    options: &'a ExecutorOptions,
    engine: Option<&'a mut QuarantineEngine>,
    batch_id: Option<String>,
    audit: bool,
    /// Explicit dry-run (Phase 5): previewing with a ticked
    /// approval is still a dry-run — approval presence alone no
    /// longer implies mutation. Execution sets this false only
    /// with an engine + lock present.
    dry_run: bool,
    scope_roots: Option<&'a [PathBuf]>,
    lock: Option<Arc<StoreLock>>,
}

fn run_actions(
    actions: &[PlanAction],
    approval: Option<&BatchApproval>,
    ctx: BatchContext<'_>,
) -> CleanReport {
    let BatchContext {
        options,
        mut engine,
        batch_id,
        audit,
        dry_run,
        scope_roots,
        lock,
    } = ctx;
    let approved = |action: &PlanAction| match approval {
        None => true,
        Some(a) => a.contains(&action.item_id),
    };
    // Scope roots canonicalised once; an action is in scope when
    // its canonical path (raw path when it vanished) is inside a
    // root. No scope = everything the plan offered (P2-7).
    let scope: Option<Vec<PathBuf>> = scope_roots.map(|roots| {
        roots
            .iter()
            .map(|r| canonical_plain(r).unwrap_or_else(|_| strip_verbatim(r)))
            .collect()
    });
    let in_scope = |action: &PlanAction| -> bool {
        let Some(roots) = &scope else {
            return true;
        };
        let raw = Path::new(&action.path_or_ref);
        let path = canonical_plain(raw).unwrap_or_else(|_| strip_verbatim(raw));
        roots.iter().any(|root| path.starts_with(root))
    };

    // Ancestor/duplicate coverage among approved, in-scope actions
    // on canonical paths (P1-1/P3): outermost wins, descendants
    // and canonical duplicates are covered (never double-moved or
    // double-counted). Excluded or alias-id actions never cover.
    let mut covered: HashSet<usize> = HashSet::new();
    {
        let mut order: Vec<usize> = (0..actions.len())
            .filter(|&i| {
                approved(&actions[i]) && in_scope(&actions[i]) && dedup_key(&actions[i]).is_some()
            })
            .collect();
        order.sort_by_key(|&i| {
            (
                dedup_key(&actions[i])
                    .map(|p| p.components().count())
                    .unwrap_or(usize::MAX),
                actions[i].order,
            )
        });
        let mut kept: Vec<PathBuf> = Vec::new();
        for i in order {
            let path = dedup_key(&actions[i]).expect("filtered above");
            if kept.iter().any(|k| path == *k || path.starts_with(k)) {
                covered.insert(i);
            } else {
                kept.push(path);
            }
        }
    }

    let mut outcomes: Vec<CleanOutcome> = Vec::new();
    for (idx, action) in actions.iter().enumerate() {
        let mut outcome = CleanOutcome {
            item_id: action.item_id.clone(),
            category: action.category,
            category_label: action.category_label.clone(),
            path: canonical_plain(Path::new(&action.path_or_ref))
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| action.path_or_ref.clone()),
            status: "skipped".to_string(),
            plain_reason: String::new(),
            reasons: Vec::new(),
            evidence: Vec::new(),
            plan_verdict: action.verdict,
            fresh_verdict: None,
            apparent_bytes: 0,
            allocated_bytes: 0,
            reclaimable_est_bytes: 0,
            uid: None,
            expires_at_unix: None,
            cross_volume: false,
            warnings: Vec::new(),
        };

        if !in_scope(action) {
            outcome.status = "excluded".to_string();
            outcome.plain_reason =
                "Outside the folders you asked to clean — left alone".to_string();
            outcome.reasons.push(
                "canonical path is outside every requested root; known locations \
                 outside the requested scope are never cleaned (P2-7)"
                    .into(),
            );
        } else if covered.contains(&idx) {
            outcome.status = "covered".to_string();
            outcome.plain_reason = "Already covered by a larger item in this batch".to_string();
            outcome.reasons.push(
                "descendant/duplicate of an approved ancestor action (canonical \
                 path); not double-moved"
                    .into(),
            );
        } else if !approved(action) {
            outcome.status = "not-approved".to_string();
            outcome.plain_reason = "Not approved in this batch, so it was left alone".to_string();
            outcome
                .reasons
                .push("item id not in the batch approval set".into());
        } else {
            let individually = approval
                .map(|a| a.is_individually_approved(&action.item_id))
                .unwrap_or(false);
            let proof = reprove(action, options, individually);
            outcome.fresh_verdict = proof.fresh_verdict;
            outcome.reasons = proof.reasons.clone();
            outcome.evidence = proof.evidence.clone();
            outcome.apparent_bytes = proof.apparent_bytes;
            outcome.allocated_bytes = proof.allocated_bytes;
            outcome.reclaimable_est_bytes = proof.allocated_bytes;
            outcome.plain_reason = proof.plain_reason.clone();
            if let Some(canonical) = &proof.canonical_path {
                outcome.path = canonical.display().to_string();
            }

            if proof.excluded {
                outcome.status = "excluded".to_string();
            } else if !proof.eligible {
                outcome.status = "skipped".to_string();
            } else if !options.reclaim_allowed() {
                outcome.status = "skipped".to_string();
                outcome.plain_reason = "Cleaning is turned off, so nothing was cleaned".to_string();
                outcome
                    .reasons
                    .push("kill switch: reclaim_enabled = false or TIDYARD_NO_CLEAN is set".into());
            } else if dry_run {
                outcome.status = "would-quarantine".to_string();
            } else if lock.as_ref().is_some_and(|l| l.validate().is_err()) {
                // Lock lost/replaced mid-batch: stop moving things.
                outcome.status = "failed".to_string();
                outcome.plain_reason =
                    "Tidyard lost its place in the cleaned-items store, so this was skipped"
                        .to_string();
                outcome
                    .reasons
                    .push("store lock token revalidation failed before mutation".into());
            } else {
                // Approved + re-proven: quarantine via Phase 1 engine,
                // with a pre-move callback that re-proves identity,
                // sensitive/excluded contents, process and owner at
                // the last moment before the rename/copy-delete
                // (P1-3, same-volume included).
                let engine = engine
                    .as_deref_mut()
                    .expect("approved execution always has an engine");
                let expected_canonical = proof
                    .canonical_path
                    .clone()
                    .expect("eligible proof has a canonical path");
                let expected_identity = proof.identity;
                let callback_canonical = expected_canonical.clone();
                let callback_action = action.clone();
                let callback_options = options.clone();
                let callback_lock = lock.clone();
                let pre_move_check: PreMoveCheck = Arc::new(move |src, entries| {
                    if let Some(hook) = callback_options.pre_move_hook {
                        hook(src);
                    }
                    // Store-lock revalidation at move time (round 2
                    // M2), not only before the batch/item: a lock
                    // replaced during inventory/hashing must stop
                    // the rename/copy/source-deletion.
                    if let Some(lock) = &callback_lock {
                        lock.validate().map_err(|e| e.to_string())?;
                    }
                    if !callback_options.reclaim_allowed() {
                        return Err(
                            "cleaning was turned off (kill switch) before the move".to_string()
                        );
                    }
                    if let Some(why) = forbidden_inventory_entry(entries) {
                        return Err(why);
                    }
                    let now_canonical = canonical_plain(src)
                        .map_err(|e| format!("cannot canonicalise {}: {e}", src.display()))?;
                    if now_canonical != callback_canonical {
                        return Err(format!(
                            "canonical path changed: {} -> {}",
                            callback_canonical.display(),
                            now_canonical.display()
                        ));
                    }
                    if identity_of(&now_canonical) != expected_identity {
                        return Err(
                            "directory identity (dev+inode) changed since re-proof".to_string()
                        );
                    }
                    let reproof = reprove(&callback_action, &callback_options, individually);
                    if !reproof.eligible {
                        return Err(format!(
                            "{} ({})",
                            reproof.plain_reason,
                            reproof.reasons.join("; ")
                        ));
                    }
                    if reproof.canonical_path.as_deref() != Some(callback_canonical.as_path())
                        || reproof.identity != expected_identity
                    {
                        return Err("identity changed during pre-move re-proof".to_string());
                    }
                    Ok(())
                });
                let request = QuarantineRequest {
                    path: expected_canonical.clone(),
                    item_id: action.item_id.clone(),
                    category: action.category.key().to_string(),
                    verdict: proof
                        .fresh_verdict
                        .map(|v| v.label().to_string())
                        .unwrap_or_default(),
                    batch_id: batch_id.clone(),
                    audit_detail: Some(serde_json::json!({
                        "batch_id": batch_id,
                        "approval": if individually { "individual" } else { "batch" },
                        "plan_verdict": action.verdict.label(),
                        "fresh_verdict": proof.fresh_verdict.map(|v| v.label()),
                        "plain_reason": proof.plain_reason,
                        "reasons": proof.reasons,
                        "evidence": proof.evidence,
                        "canonical_path": expected_canonical.display().to_string(),
                        "apparent_bytes": proof.apparent_bytes,
                        "allocated_bytes": proof.allocated_bytes,
                        "reclaimable_est_bytes": proof.allocated_bytes,
                        "reclaimable_is_estimate": true,
                    })),
                    pre_move_check: Some(pre_move_check),
                };
                match engine.quarantine_item(&request) {
                    Ok(item) => {
                        outcome.status = "quarantined".to_string();
                        outcome.plain_reason =
                            "Cleaned — moved to Cleaned items, where it can be put back"
                                .to_string();
                        outcome.apparent_bytes = item.apparent_bytes;
                        outcome.allocated_bytes = item.allocated_bytes;
                        outcome.reclaimable_est_bytes = item.allocated_bytes;
                        outcome.uid = Some(item.uid);
                        outcome.expires_at_unix = Some(item.expires_at_unix);
                        outcome.cross_volume = item.cross_volume;
                        outcome.warnings.extend(item.warnings);
                    }
                    Err(e) => {
                        // Partial failure: skip-and-report, batch continues.
                        // The engine already audit-logged this failure.
                        outcome.status = match e.kind() {
                            "io" | "fault-injected" => "failed".to_string(),
                            _ => "skipped".to_string(),
                        };
                        outcome.plain_reason = match e.kind() {
                            "locked" => {
                                "An app is using this right now, so it was skipped".to_string()
                            }
                            "disabled" => {
                                "Cleaning is turned off, so nothing was cleaned".to_string()
                            }
                            "insufficient-space" => {
                                "Not enough free space where cleaned items wait, so it was skipped"
                                    .to_string()
                            }
                            "source-changed" => {
                                "This changed while it was being cleaned; both copies were kept"
                                    .to_string()
                            }
                            _ => {
                                "This could not be cleaned just now, so it was skipped".to_string()
                            }
                        };
                        outcome.reasons.push(e.to_string());
                        outcomes.push(outcome);
                        continue;
                    }
                }
            }
        }

        // Audit every non-engine outcome (engine audits its own
        // quarantine success/failure above). Standalone preview
        // (audit = false) writes nothing.
        if audit {
            if let Some(engine) = engine.as_deref_mut() {
                let result = match outcome.status.as_str() {
                    "quarantined" => None, // engine already logged it
                    "would-quarantine" => Some("dry-run"),
                    "failed" => Some("failed"),
                    _ => Some("skipped"),
                };
                if let Some(result) = result {
                    let detail = serde_json::json!({
                        "status": outcome.status,
                        "batch_id": batch_id,
                        "dry_run": dry_run,
                        "plain_reason": outcome.plain_reason,
                        "reasons": outcome.reasons,
                        "evidence": outcome.evidence,
                        "plan_verdict": outcome.plan_verdict.label(),
                        "fresh_verdict": outcome.fresh_verdict.map(|v| v.label()),
                        "apparent_bytes": outcome.apparent_bytes,
                        "allocated_bytes": outcome.allocated_bytes,
                        "reclaimable_est_bytes": outcome.reclaimable_est_bytes,
                        "reclaimable_is_estimate": true,
                    });
                    if let Err(e) = engine.store_mut().record_audit(
                        options.now(),
                        "clean",
                        &outcome.path,
                        outcome
                            .fresh_verdict
                            .map(|v| v.label())
                            .or(Some(outcome.plan_verdict.label())),
                        None,
                        result,
                        Some(&detail.to_string()),
                    ) {
                        outcome
                            .warnings
                            .push(format!("audit log write failed: {e}"));
                    }
                }
            }
        }
        outcomes.push(outcome);
    }

    let mut totals = CleanTotals {
        actions: outcomes.len() as u64,
        ..CleanTotals::default()
    };
    for outcome in &outcomes {
        match outcome.status.as_str() {
            "quarantined" => {
                totals.quarantined += 1;
                totals.apparent_bytes =
                    totals.apparent_bytes.saturating_add(outcome.apparent_bytes);
                totals.allocated_bytes = totals
                    .allocated_bytes
                    .saturating_add(outcome.allocated_bytes);
                totals.reclaimable_est_bytes = totals
                    .reclaimable_est_bytes
                    .saturating_add(outcome.reclaimable_est_bytes);
            }
            "would-quarantine" => {
                totals.would_quarantine += 1;
                totals.apparent_bytes =
                    totals.apparent_bytes.saturating_add(outcome.apparent_bytes);
                totals.allocated_bytes = totals
                    .allocated_bytes
                    .saturating_add(outcome.allocated_bytes);
                totals.reclaimable_est_bytes = totals
                    .reclaimable_est_bytes
                    .saturating_add(outcome.reclaimable_est_bytes);
            }
            "excluded" => totals.excluded += 1,
            "failed" => totals.failed += 1,
            _ => totals.skipped += 1,
        }
    }
    totals.freed_now_bytes = 0;

    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut notes = vec![
        "cleaned items wait in quarantine and can be put back until they expire; \
             space is freed for good only then (or with delete-now), so freed-now is 0"
            .to_string(),
        "reclaimable bytes are an estimate based on allocated (on-disk) bytes; \
             apparent bytes are file lengths, and hardlink-shared files may free less"
            .to_string(),
    ];
    // M4 dry-run disclosure: on Windows the re-proof's
    // positive-only lock probe momentarily opens a bounded
    // sample of files in eligible items (share-mode 0,
    // contents never read) even in a dry run — say so, so
    // "dry run changes nothing" is never overclaimed.
    #[cfg(windows)]
    if dry_run {
        notes.push(
            "dry run: nothing was moved; to check whether an app is using a file, \
             Tidyard momentarily opened a small sample of files in eligible items \
             (Windows lock check, contents never read)"
                .to_string(),
        );
    }
    CleanReport {
        dry_run,
        batch_id,
        outcomes,
        totals,
        notes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shape_and_sensitive_rules() {
        assert!(category_path_shape(
            Category::NodeModules,
            Path::new("/y/p/node_modules")
        ));
        assert!(!category_path_shape(
            Category::NodeModules,
            Path::new("/y/p/src")
        ));
        // Whole tool homes are not caches.
        assert!(!category_path_shape(
            Category::PackageCache,
            Path::new("/home/dev/.cargo")
        ));
        assert!(category_path_shape(
            Category::PackageCache,
            Path::new("/home/dev/.cargo/registry")
        ));
        assert!(!category_path_shape(
            Category::PackageCache,
            Path::new("/home/dev/.cache")
        ));
        assert!(category_path_shape(
            Category::PackageCache,
            Path::new("/home/dev/.cache/uv")
        ));
        assert!(category_path_shape(
            Category::LocalCiCache,
            Path::new("/home/dev/.cache/act")
        ));
        // act cache shapes per OS (P3).
        for path in [
            "/home/dev/.act",
            "/home/dev/act-cache",
            "/home/dev/.local/share/act",
            "/Users/dev/Library/Caches/act",
            r"C:\Users\dev\AppData\Local\act",
        ] {
            assert!(
                category_path_shape(Category::LocalCiCache, Path::new(path)),
                "{path}"
            );
        }
        assert!(!category_path_shape(
            Category::LocalCiCache,
            Path::new("/home/dev/projects/act")
        ));
        for name in [
            ".env",
            ".env.local",
            "prod.env",
            "key.pem",
            "credentials.toml",
            ".npmrc",
            "id_ecdsa",
            "id_dsa.pub",
            "server.ppk",
            "vault.kdbx",
            "terraform.tfstate",
            "terraform.tfstate.backup",
            ".ssh",
            ".gnupg",
            ".aws",
            ".kube",
        ] {
            assert!(is_sensitive_name(name), "{name}");
        }
        for name in ["index.js", "environment.ts", "keynote.md", "env"] {
            assert!(!is_sensitive_name(name), "{name}");
        }
    }

    #[test]
    fn exclusion_components_cover_agent_and_pnpm() {
        for path in [
            "/home/dev/.claude/projects/x",
            "/home/dev/.config/Cursor/User",
            "/home/dev/.config/github-copilot",
            "/home/dev/.github-copilot/sessions",
            "/home/dev/.config/Code/User/globalStorage/github.copilot-chat",
            "/home/dev/AppData/Roaming/Code/User/globalStorage/github.copilot-chat/x",
            // Sensitive ancestors (round 2 M1): regenerable shape
            // inside them is still excluded.
            "/home/dev/.ssh/node_modules",
            "/home/dev/.gnupg/target",
            "/home/dev/.aws/node_modules/pkg",
            "/home/dev/.kube/dist",
            "/home/dev/.continue/sessions",
            "/home/dev/.windsurf",
            "/home/dev/.gemini",
            "/home/dev/.pnpm-store/v3",
            "/home/dev/pnpm-store/v3",
            "/home/dev/.local/share/pnpm/store/v3",
            "/home/dev/repo/.git/objects",
        ] {
            assert!(
                exclusion_for_components(&normalized_components(Path::new(path))).is_some(),
                "{path}"
            );
        }
        assert!(exclusion_for_components(&normalized_components(Path::new(
            "/home/dev/projects/app/node_modules"
        )))
        .is_none());
    }

    #[test]
    fn verbatim_id_empty_fallback_never_matches() {
        let canonical = Path::new("/y/p/node_modules");
        assert!(item_id_matches_canonical(
            "fs:/y/p/node_modules",
            canonical,
            None
        ));
        // The old empty fallback produced the id "fs:" — it must
        // match nothing, with or without a verbatim form.
        assert!(!item_id_matches_canonical("fs:", canonical, None));
        assert!(!item_id_matches_canonical(
            "fs:",
            canonical,
            Some(Path::new(""))
        ));
        assert!(!item_id_matches_canonical("", canonical, None));
        // Verbatim form of the same path matches; of another
        // path (raced swap) does not.
        let win_canonical = Path::new(r"C:\y\p\node_modules");
        assert!(item_id_matches_canonical(
            r"fs:\\?\C:\y\p\node_modules",
            win_canonical,
            Some(Path::new(r"\\?\C:\y\p\node_modules"))
        ));
        assert!(!item_id_matches_canonical(
            r"fs:\\?\C:\other\node_modules",
            win_canonical,
            Some(Path::new(r"\\?\C:\other\node_modules"))
        ));
    }

    #[test]
    fn lock_record_judgement() {
        let path = Path::new("/store/.tidyard-lock");
        // Empty: clean drop.
        assert!(matches!(
            judge_existing_record("", None, 3600, "host-a", None, path),
            ExistingRecord::Empty
        ));
        // Dead pid same host: recovered.
        assert!(matches!(
            judge_existing_record(
                "pid=42\ntoken=t\nhost=host-a\n",
                Some(10),
                3600,
                "host-a",
                Some(false),
                path
            ),
            ExistingRecord::Recovered(_)
        ));
        // Live pid same host: refuse (pid reuse / older version).
        assert!(matches!(
            judge_existing_record(
                "pid=42\ntoken=t\nhost=host-a\n",
                Some(10),
                3600,
                "host-a",
                Some(true),
                path
            ),
            ExistingRecord::Refuse(_)
        ));
        // Unknown pid liveness (Windows snapshot failure): refuse
        // while fresh, recover only once old.
        assert!(matches!(
            judge_existing_record(
                "pid=42\ntoken=t\nhost=host-a\n",
                Some(10),
                3600,
                "host-a",
                None,
                path
            ),
            ExistingRecord::Refuse(_)
        ));
        assert!(matches!(
            judge_existing_record(
                "pid=42\ntoken=t\nhost=host-a\n",
                Some(7200),
                3600,
                "host-a",
                None,
                path
            ),
            ExistingRecord::Recovered(_)
        ));
        // Foreign host: pid never trusted; OS lock is authority.
        assert!(matches!(
            judge_existing_record(
                "pid=42\ntoken=t\nhost=other-host\n",
                Some(10),
                3600,
                "host-a",
                Some(true),
                path
            ),
            ExistingRecord::Recovered(_)
        ));
        // Fresh corrupt: refuse. Old corrupt: recovered.
        assert!(matches!(
            judge_existing_record("garbage", Some(10), 3600, "host-a", None, path),
            ExistingRecord::Refuse(_)
        ));
        assert!(matches!(
            judge_existing_record("garbage", Some(7200), 3600, "host-a", None, path),
            ExistingRecord::Recovered(_)
        ));
    }

    #[test]
    fn approval_is_explicit() {
        let batch = BatchApproval::approve_batch(["fs:/a".to_string()]);
        assert!(batch.contains("fs:/a"));
        assert!(!batch.is_individually_approved("fs:/a"));
        let individual = BatchApproval::approve_individually(["fs:/b".to_string()]);
        assert!(individual.contains("fs:/b"));
        assert!(individual.is_individually_approved("fs:/b"));
        // Mixed GUI batch: individual ids are batch-approved too,
        // batch ids do not become individual (D5 stays narrow).
        let mixed = BatchApproval::approve_batch_and_individually(
            ["fs:/a".to_string()],
            ["fs:/b".to_string()],
        );
        assert!(mixed.contains("fs:/a") && mixed.contains("fs:/b"));
        assert!(!mixed.is_individually_approved("fs:/a"));
        assert!(mixed.is_individually_approved("fs:/b"));
        assert!(!mixed.contains("fs:/c"));
    }

    #[test]
    fn check_first_offered_is_d5_and_filesystem_only() {
        let item = |category: Category, path: &str| {
            Item::new(format!("fs:{path}"), category, path.to_string())
        };
        let off = Config::default();
        assert!(!off.allow_check_first_quarantine);
        let on = Config {
            allow_check_first_quarantine: true,
            ..Config::default()
        };

        let build = item(Category::NodeModules, "/y/p/node_modules");
        // D5 off (default): nothing Check-first is offered.
        assert!(!check_first_offered(&build, &off));
        assert!(check_first_offered(&build, &on));

        // D6 never offered, even with D5 on.
        assert!(!check_first_offered(
            &item(Category::AgentState, "/home/dev/.codex"),
            &on
        ));
        assert!(!check_first_offered(
            &item(Category::PackageCache, "/home/dev/.local/share/pnpm/store"),
            &on
        ));
        assert!(!check_first_offered(
            &item(Category::NodeModules, "/home/dev/.claude/x/node_modules"),
            &on
        ));
        // Docker / worktree Check-first: never offered (no
        // quarantine safety net).
        assert!(!check_first_offered(
            &item(Category::DockerImage, "docker:image:foo:latest"),
            &on
        ));
        assert!(!check_first_offered(
            &item(Category::Worktree, "/y/p-wt"),
            &on
        ));
        // Only NEEDS-DECISION, only counted items.
        let mut safe = build.clone();
        safe.verdict = Verdict::Remove;
        assert!(!check_first_offered(&safe, &on));
        let mut keep = build.clone();
        keep.verdict = Verdict::KeepActive;
        assert!(!check_first_offered(&keep, &on));
        let mut container = build;
        container.counts_toward_totals = false;
        assert!(!check_first_offered(&container, &on));

        // H1/D7: owner-recent activity (item itself old) is
        // not offered while D7 is on; offered when D7 off.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let mut owner_recent = item(Category::NodeModules, "/y/p/node_modules");
        owner_recent.owner_newest_file_mtime_unix = Some(now - 60);
        let d5_d7 = Config {
            allow_check_first_quarantine: true,
            recent_activity_blocks_remove: true,
            ..Config::default()
        };
        assert!(!check_first_offered(&owner_recent, &d5_d7));
        assert!(check_first_offered(&owner_recent, &on));
    }
}
