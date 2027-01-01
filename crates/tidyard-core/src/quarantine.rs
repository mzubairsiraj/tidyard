//! Quarantine engine (v0.2 Phase 1): reversible filesystem reclaim.
//!
//! Design: `docs/v0.2/phase-1-design.md`. This module moves an
//! already-approved file/directory/symlink into a quarantine store
//! with a JSON manifest, and can list, restore, purge (explicit or
//! expiry), and rebuild its DB mirror from manifests. It does not
//! decide *what* may be cleaned — the classifier/executor re-proof
//! (Phase 2) decides that; this engine only moves, or refuses.
//!
//! Safety invariants:
//! - The on-disk manifest is the source of truth; the DB mirrors it.
//!   Payload paths are derived from the manifest's own directory,
//!   never read from manifest content.
//! - An intent manifest (`incomplete`) is written before the source
//!   is touched, so a crash always leaves an explanation and
//!   `cleanup_incomplete` (run by `open`) can recover or roll back.
//!   Cross-volume moves persist distinct `verified` (copy verified,
//!   source deletion not started) and `deleting-source` (deletion
//!   may have started; the verified copy is authoritative and is
//!   never deleted by recovery/rollback) phases — mirrored for
//!   restore as `restore-verified` / `restore-deleting-payload`,
//!   with the exact restore destination persisted before moving.
//!   Recovery never trusts mere existence: when both copies exist
//!   it hash-compares content, and a differing/recreated original
//!   means both copies are preserved.
//! - The original is deleted only on the cross-volume path, after a
//!   copy that verified byte-for-byte (SHA-256 per file). Permanent
//!   deletion happens only as purge/expiry of a quarantined item.
//! - Single-writer: one engine process at a time per store. Cleanup
//!   at `open` assumes no other process is mid-move in the same
//!   store; the Phase 2 executor serialises access with a store lock
//!   file (see `executor`), acquired before the engine opens.
//! - Symlinks/junctions are moved as links, never followed. Unknown
//!   (unreadable entry, unknown free space, corrupt manifest) always
//!   refuses/skips. Kill switch (`reclaim_enabled=false` or env
//!   `TIDYARD_NO_CLEAN`) refuses every mutating entry point.

use crate::config::{env_no_clean, home_dir, Config};
use crate::history::{data_dir, HistoryError, HistoryStore};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// Current manifest schema. v2 adds a per-file SHA-256 to every
/// file entry; v1 manifests (no stored hashes) are still read,
/// with their content treated as unverified (finding N5).
pub const MANIFEST_SCHEMA_VERSION: u32 = 2;

/// Store lock file name (Phase 2 executor single-writer lock, held
/// inside the quarantine root). The manifest scan ignores exactly
/// this entry when it is a regular file; a symlink with this name is
/// still a reported problem and is never followed.
pub(crate) const STORE_LOCK_FILE: &str = ".tidyard-lock";
const MIN_MANIFEST_SCHEMA_VERSION: u32 = 1;
const DAY_SECS: i64 = 86_400;

// ---------------------------------------------------------------- types

#[derive(Debug)]
pub enum QuarantineError {
    /// Kill switch off: reclaim disabled by config or env.
    Disabled,
    /// Path/item refused by safety validation; plain reason.
    Refused {
        path: PathBuf,
        reason: String,
    },
    /// An app is using the item (Windows sharing/lock violation, or
    /// permission-denied on Windows during move/delete).
    Locked {
        path: PathBuf,
        reason: String,
    },
    /// Cross-volume copy would not fit; refused before copying.
    InsufficientSpace {
        needed: u64,
        available: u64,
    },
    /// Restore destination already exists; never overwritten.
    Conflict {
        path: PathBuf,
    },
    /// The source changed while it was being copied (cross-volume).
    /// Both copies are kept: nothing was deleted.
    SourceChanged {
        path: PathBuf,
    },
    /// No quarantined item with this uid.
    NotFound {
        uid: String,
    },
    /// Manifest on disk is corrupt/tampered; no action taken on it.
    CorruptManifest {
        path: PathBuf,
        message: String,
    },
    Io {
        path: PathBuf,
        message: String,
    },
    History(HistoryError),
    /// Test-only simulated crash (fault injection). Real crashes
    /// leave the same on-disk state this error leaves.
    FaultInjected(&'static str),
}

impl QuarantineError {
    /// Stable machine-readable kind for batch skip reporting.
    pub fn kind(&self) -> &'static str {
        match self {
            QuarantineError::Disabled => "disabled",
            QuarantineError::Refused { .. } => "refused",
            QuarantineError::Locked { .. } => "locked",
            QuarantineError::InsufficientSpace { .. } => "insufficient-space",
            QuarantineError::Conflict { .. } => "conflict",
            QuarantineError::SourceChanged { .. } => "source-changed",
            QuarantineError::NotFound { .. } => "not-found",
            QuarantineError::CorruptManifest { .. } => "corrupt-manifest",
            QuarantineError::Io { .. } | QuarantineError::History(_) => "io",
            QuarantineError::FaultInjected(_) => "fault-injected",
        }
    }
}

impl fmt::Display for QuarantineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            QuarantineError::Disabled => write!(
                f,
                "cleaning is turned off (reclaim_enabled = false or TIDYARD_NO_CLEAN is set)"
            ),
            QuarantineError::Refused { path, reason } => {
                write!(f, "refused {}: {reason}", path.display())
            }
            QuarantineError::Locked { path, reason } => write!(
                f,
                "skipped {}: an app is using this right now ({reason})",
                path.display()
            ),
            QuarantineError::InsufficientSpace { needed, available } => write!(
                f,
                "not enough free space in the quarantine location: \
                 need {needed} bytes, {available} available"
            ),
            QuarantineError::Conflict { path } => write!(
                f,
                "something already exists at {}; refusing to overwrite it",
                path.display()
            ),
            QuarantineError::SourceChanged { path } => write!(
                f,
                "{} changed while it was being copied; both copies were kept, \
                 nothing was deleted",
                path.display()
            ),
            QuarantineError::NotFound { uid } => {
                write!(f, "no quarantined item with id {uid}")
            }
            QuarantineError::CorruptManifest { path, message } => {
                write!(
                    f,
                    "quarantine manifest {} is invalid: {message}",
                    path.display()
                )
            }
            QuarantineError::Io { path, message } => {
                write!(f, "{}: {message}", path.display())
            }
            QuarantineError::History(e) => write!(f, "{e}"),
            QuarantineError::FaultInjected(point) => {
                write!(f, "fault injected at {point} (simulated crash)")
            }
        }
    }
}

impl std::error::Error for QuarantineError {}

impl From<HistoryError> for QuarantineError {
    fn from(e: HistoryError) -> Self {
        QuarantineError::History(e)
    }
}

fn io_err(path: &Path, e: &std::io::Error) -> QuarantineError {
    QuarantineError::Io {
        path: path.to_path_buf(),
        message: e.to_string(),
    }
}

/// Fault-injection points for crash-simulation tests. Production
/// callers never set these.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultPoint {
    /// Cross-volume: after copy, before verify + source delete.
    AfterCopyBeforeDelete,
    /// Cross-volume: copy verified and `verified` phase persisted,
    /// before source deletion starts.
    AfterVerifiedBeforeDelete,
    /// Cross-volume: `deleting-source` persisted and source
    /// deletion partially done (one leaf removed), then "crash".
    AfterPartialSourceDelete,
    /// After the move completed, before the manifest is activated.
    AfterMoveBeforeActivate,
    /// Restore: `restoring` + exact destination persisted, before
    /// the move starts.
    AfterRestoreIntentBeforeMove,
    /// Cleanup: `restore-deleting-payload` persisted and payload
    /// deletion partially done (one leaf removed), then "crash"
    /// (finding N3).
    DuringCleanupRestorePayloadDelete,
}

/// Points where a test hook may run (adversarial race/mutation
/// tests). Production callers never set a hook.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookPoint {
    /// Cross-volume: copy finished, before verify/source-recheck.
    AfterCopy,
    /// Same-volume: immediately before the no-replace rename.
    BeforeRename,
    /// Purge: immediately before the permanent payload deletion
    /// (and before the mutation guard is checked — round 2 M2).
    BeforePurgeDelete,
}

/// Last-moment mutation guard (round 2 M2), set crate-privately
/// by the executor to its store-lock revalidation. Invoked
/// immediately before a move rename/copy/source-deletion
/// (quarantine and restore), before purge deletion, and before
/// startup cleanup deletes anything. `Err(reason)` refuses the
/// mutation with the payload/source intact. Direct engine use
/// in tests sets no guard.
pub(crate) type MutationGuard = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;

/// Engine options. Fields are private: production options come
/// from `from_config` (bound to the user's config, Phase 2 review
/// P2-6); the fault/hook/override seams exist only behind the
/// `test-seams` feature, which release builds refuse (see lib.rs).
#[derive(Clone)]
pub struct QuarantineOptions {
    /// Undo window in days (D1 default 14, clamped 1..=90).
    retention_days: u64,
    /// Kill switch (plan §3). Env `TIDYARD_NO_CLEAN` also disables
    /// and is re-checked at every mutating entry point.
    reclaim_enabled: bool,
    /// Injected clock (unix seconds); `None` = system time.
    now_unix: Option<i64>,
    /// Home directory for path-safety checks; `None` = detect.
    home_dir: Option<PathBuf>,
    /// Test seam: treat every move as cross-volume.
    force_cross_volume: bool,
    /// Test seam: pretend this many bytes are available.
    available_bytes_override: Option<u64>,
    /// Test seam: simulate a crash at this point.
    fault: Option<FaultPoint>,
    /// Test seam: adversarial hook `(point, src, dst)`, e.g. mutate
    /// the source mid-copy or create the destination just before
    /// the rename. Never set in production.
    hook: Option<fn(HookPoint, &Path, &Path)>,
    /// Executor-only mutation guard (store-lock revalidation at
    /// move/delete time, round 2 M2). Never set by direct callers.
    mutation_guard: Option<MutationGuard>,
}

impl fmt::Debug for QuarantineOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QuarantineOptions")
            .field("retention_days", &self.retention_days)
            .field("reclaim_enabled", &self.reclaim_enabled)
            .field("now_unix", &self.now_unix)
            .field("home_dir", &self.home_dir)
            .field("force_cross_volume", &self.force_cross_volume)
            .field("available_bytes_override", &self.available_bytes_override)
            .field("fault", &self.fault)
            .field("hook", &self.hook.is_some())
            .field("mutation_guard", &self.mutation_guard.is_some())
            .finish()
    }
}

impl Default for QuarantineOptions {
    fn default() -> Self {
        QuarantineOptions {
            retention_days: 14,
            reclaim_enabled: true,
            now_unix: None,
            home_dir: None,
            force_cross_volume: false,
            available_bytes_override: None,
            fault: None,
            hook: None,
            mutation_guard: None,
        }
    }
}

impl QuarantineOptions {
    pub fn from_config(config: &Config) -> QuarantineOptions {
        QuarantineOptions {
            retention_days: config.quarantine_retention_days,
            reclaim_enabled: config.reclaim_allowed(),
            ..QuarantineOptions::default()
        }
    }

    #[cfg_attr(not(feature = "test-seams"), allow(dead_code))] // test-seams surface (M3)
    pub fn retention_days(&self) -> u64 {
        self.retention_days
    }
    #[cfg_attr(not(feature = "test-seams"), allow(dead_code))] // test-seams surface (M3)
    pub fn reclaim_enabled(&self) -> bool {
        self.reclaim_enabled
    }

    /// Executor-only: share the executor's (config-bound, or
    /// test-seam) clock with the engine.
    pub(crate) fn set_now_unix(&mut self, now_unix: Option<i64>) {
        self.now_unix = now_unix;
    }

    /// Executor-only: install the store-lock mutation guard
    /// (round 2 M2). Crate-private so no external caller can
    /// install, replace or clear it.
    pub(crate) fn set_mutation_guard(&mut self, guard: MutationGuard) {
        self.mutation_guard = Some(guard);
    }

    #[cfg(feature = "test-seams")]
    pub(crate) fn set_force_cross_volume(&mut self, force: bool) {
        self.force_cross_volume = force;
    }

    #[cfg(feature = "test-seams")]
    pub fn with_now_unix(mut self, now_unix: i64) -> Self {
        self.now_unix = Some(now_unix);
        self
    }
    #[cfg(feature = "test-seams")]
    pub fn with_home_dir(mut self, home_dir: PathBuf) -> Self {
        self.home_dir = Some(home_dir);
        self
    }
    #[cfg(feature = "test-seams")]
    pub fn with_retention_days(mut self, retention_days: u64) -> Self {
        self.retention_days = retention_days;
        self
    }
    #[cfg(feature = "test-seams")]
    pub fn with_reclaim_enabled(mut self, reclaim_enabled: bool) -> Self {
        self.reclaim_enabled = reclaim_enabled;
        self
    }
    #[cfg(feature = "test-seams")]
    pub fn with_force_cross_volume(mut self, force: bool) -> Self {
        self.force_cross_volume = force;
        self
    }
    #[cfg(feature = "test-seams")]
    pub fn with_available_bytes_override(mut self, bytes: u64) -> Self {
        self.available_bytes_override = Some(bytes);
        self
    }
    #[cfg(feature = "test-seams")]
    pub fn with_fault(mut self, fault: FaultPoint) -> Self {
        self.fault = Some(fault);
        self
    }
    #[cfg(feature = "test-seams")]
    pub fn with_hook(mut self, hook: fn(HookPoint, &Path, &Path)) -> Self {
        self.hook = Some(hook);
        self
    }
}

/// Default quarantine root (D2): config override, else env
/// `TIDYARD_QUARANTINE_DIR`, else OS data dir + `quarantine`
/// (Windows `%LOCALAPPDATA%\tidyard\quarantine`).
pub fn default_quarantine_root(config: &Config) -> Result<PathBuf, HistoryError> {
    if let Some(dir) = &config.quarantine_dir {
        return Ok(dir.clone());
    }
    if let Some(dir) = std::env::var_os("TIDYARD_QUARANTINE_DIR").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(dir));
    }
    Ok(data_dir()?.join("quarantine"))
}

/// Pre-move re-proof callback (Phase 2 review P1-3). Invoked by
/// the engine immediately before the same-volume rename, before a
/// cross-volume copy starts, and again immediately before the
/// cross-volume source deletion — i.e. after inventory/hashing,
/// at the last moment the move can still be refused with the
/// source intact. Receives the source path and the inventory's
/// relative entry paths; `Err(reason)` refuses the move (source
/// kept, intent/copy rolled back or kept per the flow rules).
/// The executor uses it to re-check the store lock, identity
/// (dev+inode), sensitive/excluded contents, process and owner
/// state at move time. Honest limit: this *narrows* the
/// re-proof→rename TOCTOU window, it does not close it — an
/// actor with write access can still change the tree between
/// the callback returning and the rename/deletion itself.
/// There is no dirfd-pinned rename here; quarantine
/// reversibility plus manifest hash verification on
/// list/restore are the backstop for that residual race.
pub type PreMoveCheck = Arc<dyn Fn(&Path, &[String]) -> Result<(), String> + Send + Sync>;

/// One approved item to quarantine. `item_id`/`category`/`verdict`
/// are the caller's evidence snapshot, recorded verbatim.
#[derive(Clone)]
pub struct QuarantineRequest {
    pub path: PathBuf,
    pub item_id: String,
    pub category: String,
    pub verdict: String,
    pub batch_id: Option<String>,
    /// Caller evidence snapshot (Phase 2 executor re-proof) merged
    /// into the audit row detail for both success and failure, so
    /// the audit log shows *why* the item was approved at action
    /// time. Recorded verbatim; never interpreted by the engine.
    pub audit_detail: Option<serde_json::Value>,
    /// Last-moment re-proof before the move (see [`PreMoveCheck`]).
    pub pre_move_check: Option<PreMoveCheck>,
}

impl fmt::Debug for QuarantineRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QuarantineRequest")
            .field("path", &self.path)
            .field("item_id", &self.item_id)
            .field("category", &self.category)
            .field("verdict", &self.verdict)
            .field("batch_id", &self.batch_id)
            .field("pre_move_check", &self.pre_move_check.is_some())
            .finish_non_exhaustive()
    }
}

impl QuarantineRequest {
    #[cfg_attr(not(feature = "test-seams"), allow(dead_code))] // test-seams surface (M3)
    pub fn new(path: PathBuf) -> QuarantineRequest {
        QuarantineRequest {
            path,
            item_id: String::new(),
            category: String::new(),
            verdict: String::new(),
            batch_id: None,
            audit_detail: None,
            pre_move_check: None,
        }
    }
}

fn default_payload_status() -> String {
    "unverified".to_string()
}

/// Public view of one quarantined item (from its manifest).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuarantinedItem {
    pub uid: String,
    pub batch_id: String,
    pub item_id: String,
    pub category: String,
    pub verdict: String,
    pub original_path: PathBuf,
    pub payload_path: PathBuf,
    pub moved_at_unix: i64,
    pub expires_at_unix: i64,
    pub apparent_bytes: u64,
    pub allocated_bytes: u64,
    pub file_count: u64,
    pub dir_count: u64,
    pub symlink_count: u64,
    /// Files whose hardlink count was > 1 at quarantine time.
    pub hardlink_files: u64,
    /// Cross-volume copy could not preserve links to outside the tree.
    pub hardlinks_broken: bool,
    pub cross_volume: bool,
    pub status: String,
    /// Payload verification status from `list()` (shape + stored
    /// SHA-256): `"verified"`, `"unverified"` (legacy v1 manifest
    /// without stored hashes — content identity unproven), or
    /// `"damaged"` (payload shape/content does not match the
    /// manifest; restore refuses it, purge still works). Items
    /// returned directly by `quarantine_item` are `"verified"`
    /// (hashes recorded and re-checked after the move).
    #[serde(default = "default_payload_status")]
    pub payload_status: String,
    /// Non-fatal problems after the move itself succeeded (e.g. the
    /// DB mirror or audit write failed). The manifest on disk is
    /// truth; these never turn a completed move into a failure.
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ItemFailure {
    pub target: String,
    pub kind: String,
    pub reason: String,
}

#[derive(Debug, Default)]
#[cfg_attr(not(feature = "test-seams"), allow(dead_code))] // test-seams surface (M3)
pub struct BatchOutcome {
    pub quarantined: Vec<QuarantinedItem>,
    pub skipped: Vec<ItemFailure>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestProblem {
    pub path: PathBuf,
    pub message: String,
}

#[derive(Debug, Default)]
pub struct ListOutcome {
    pub items: Vec<QuarantinedItem>,
    pub problems: Vec<ManifestProblem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnConflict {
    /// Refuse; never overwrite (default).
    Refuse,
    /// Restore beside the existing item with a suffixed name.
    RenameKeepBoth,
}

#[derive(Debug, Clone, Copy)]
pub struct RestoreOptions {
    pub on_conflict: OnConflict,
    /// Recreate the original parent chain if it is missing.
    pub create_parent: bool,
}

impl Default for RestoreOptions {
    fn default() -> Self {
        RestoreOptions {
            on_conflict: OnConflict::Refuse,
            create_parent: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RestoredItem {
    pub uid: String,
    pub restored_to: PathBuf,
    /// Where the item originally came from.
    pub original_path: PathBuf,
    /// True when something new occupied the original place and the
    /// item was restored beside it (keep-both), so `restored_to`
    /// is not the original path. Callers must not claim it went
    /// back where it came from.
    pub kept_both: bool,
    pub apparent_bytes: u64,
    /// Hardlinks to outside the tree were broken either when the
    /// item was quarantined (cross-volume copy) or when it was
    /// restored (cross-volume copy back).
    pub hardlinks_broken: bool,
    /// Restored content was verified against the manifest's
    /// stored per-file SHA-256 hashes. `false` only for legacy
    /// v1 manifests without stored hashes (also a warning).
    pub content_verified: bool,
    /// Non-fatal post-move problems (DB mirror / audit / manifest
    /// cleanup). The restore itself succeeded.
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct PurgedItem {
    pub uid: String,
    pub original_path: PathBuf,
    pub apparent_bytes: u64,
    pub allocated_bytes: u64,
    /// No solely-owned allocated bytes were in the payload (every
    /// allocated byte still had a hardlink outside the tree, or the
    /// tree was empty), so purging may have freed 0 bytes.
    pub may_free_zero_bytes: bool,
    /// The payload was already missing: nothing was deleted, the
    /// manifest record was removed, and the byte counts above are
    /// honestly 0 — never the manifest's recorded sizes (N5).
    pub payload_missing: bool,
    /// The payload did not match its manifest (shape/content
    /// mismatch, or unreadable). The byte counts above are then
    /// the actual inventoried payload bytes — or 0 when the
    /// damaged payload could not be inventoried at all — never
    /// the manifest's recorded sizes claimed as freed.
    pub payload_damaged: bool,
    /// Non-fatal post-delete problems (DB mirror / audit / manifest
    /// cleanup). The purge itself succeeded.
    pub warnings: Vec<String>,
}

#[derive(Debug, Default)]
pub struct PurgeOutcome {
    pub purged: Vec<PurgedItem>,
    pub failures: Vec<ItemFailure>,
    /// Store problems seen while scanning (corrupt/unreadable/
    /// duplicate manifests) — surfaced, never silently skipped.
    pub problems: Vec<ManifestProblem>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct CleanupReport {
    /// Incomplete partial copies removed (source was intact).
    pub cleaned: Vec<String>,
    /// Complete moves promoted to active after a crash.
    pub recovered: Vec<String>,
    /// Interrupted restore/purge operations finalised or reverted.
    pub finalized: Vec<String>,
    /// Where partial restore destinations were preserved (renamed
    /// aside), including ones renamed by an earlier cleanup run
    /// that crashed before reporting them.
    pub recovery_aside_paths: Vec<PathBuf>,
    pub problems: Vec<ManifestProblem>,
    /// Set when cleanup was skipped (kill switch).
    pub skipped_reason: Option<String>,
}

#[derive(Debug, Default)]
#[cfg_attr(not(feature = "test-seams"), allow(dead_code))] // test-seams surface (M3)
pub struct RebuildReport {
    pub rows_written: usize,
    pub rows_removed: usize,
    pub problems: Vec<ManifestProblem>,
    pub warnings: Vec<String>,
}

// ------------------------------------------------------------- manifest

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum EntryKind {
    File,
    Dir,
    Symlink,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct ManifestEntry {
    /// Relative to payload root, `/`-joined; `"."` is the root itself.
    rel_path: String,
    kind: EntryKind,
    /// Apparent bytes for files; 0 for dirs/symlinks.
    size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    link_target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hardlink_count: Option<u32>,
    /// Source mtime (unix nanos) at inventory time; used to detect
    /// source mutation during a cross-volume copy. `None` in
    /// manifests written before this field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    modified_unix_nanos: Option<i64>,
    /// Unix mode bits at inventory time (mutation detection).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mode: Option<u32>,
    /// SHA-256 (lowercase hex) of the file's content at quarantine
    /// time (schema v2, files only). `None` in legacy v1 manifests:
    /// content identity is then unverified, never assumed (N5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sha256: Option<String>,
}

/// Manifest state machine (design §6). The `verified` /
/// `deleting-source` split is the load-bearing distinction: before
/// `deleting-source` the source is authoritative and a duplicate
/// copy may be rolled back *only if content-identical*; once
/// `deleting-source` is persisted the verified payload is
/// authoritative and recovery must never delete it. Restore mirrors
/// this with `restore-verified` / `restore-deleting-payload`, where
/// the persisted destination copy becomes authoritative.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum ManifestStatus {
    #[serde(rename = "incomplete")]
    Incomplete,
    #[serde(rename = "verified")]
    Verified,
    #[serde(rename = "deleting-source")]
    DeletingSource,
    #[serde(rename = "active")]
    Active,
    #[serde(rename = "restoring")]
    Restoring,
    #[serde(rename = "restore-verified")]
    RestoreVerified,
    #[serde(rename = "restore-deleting-payload")]
    RestoreDeletingPayload,
    #[serde(rename = "purging")]
    Purging,
}

impl ManifestStatus {
    fn label(self) -> &'static str {
        match self {
            ManifestStatus::Incomplete => "incomplete",
            ManifestStatus::Verified => "verified",
            ManifestStatus::DeletingSource => "deleting-source",
            ManifestStatus::Active => "active",
            ManifestStatus::Restoring => "restoring",
            ManifestStatus::RestoreVerified => "restore-verified",
            ManifestStatus::RestoreDeletingPayload => "restore-deleting-payload",
            ManifestStatus::Purging => "purging",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Manifest {
    schema_version: u32,
    uid: String,
    batch_id: String,
    item_id: String,
    category: String,
    verdict: String,
    original_path: String,
    moved_at_unix: i64,
    expires_at_unix: i64,
    status: ManifestStatus,
    apparent_bytes: u64,
    allocated_bytes: u64,
    file_count: u64,
    dir_count: u64,
    symlink_count: u64,
    hardlink_files: u64,
    hardlinks_broken: bool,
    cross_volume: bool,
    /// Exact destination chosen for an in-progress restore
    /// (including the keep-both name), persisted *before* moving so
    /// recovery resolves the real destination, not a guess.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    restore_destination: Option<String>,
    /// Where recovery planned to rename a partial restore
    /// destination aside, persisted before the rename.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recovery_aside_path: Option<String>,
    entries: Vec<ManifestEntry>,
}

/// A validated manifest plus where it was found.
struct FoundManifest {
    manifest: Manifest,
    item_dir: PathBuf,
}

impl FoundManifest {
    fn payload_path(&self) -> PathBuf {
        self.item_dir.join("payload")
    }
    fn manifest_path(&self) -> PathBuf {
        self.item_dir.join("manifest.json")
    }
    fn to_item(&self) -> QuarantinedItem {
        let m = &self.manifest;
        QuarantinedItem {
            uid: m.uid.clone(),
            batch_id: m.batch_id.clone(),
            item_id: m.item_id.clone(),
            category: m.category.clone(),
            verdict: m.verdict.clone(),
            original_path: PathBuf::from(&m.original_path),
            payload_path: self.payload_path(),
            moved_at_unix: m.moved_at_unix,
            expires_at_unix: m.expires_at_unix,
            apparent_bytes: m.apparent_bytes,
            allocated_bytes: m.allocated_bytes,
            file_count: m.file_count,
            dir_count: m.dir_count,
            symlink_count: m.symlink_count,
            hardlink_files: m.hardlink_files,
            hardlinks_broken: m.hardlinks_broken,
            cross_volume: m.cross_volume,
            status: m.status.label().to_string(),
            // `list()` replaces this with the verified status;
            // quarantine sets it after post-move verification.
            payload_status: default_payload_status(),
            warnings: Vec::new(),
        }
    }
}

fn valid_token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

static TOKEN_COUNTER: AtomicU64 = AtomicU64::new(0);

fn new_token(prefix: &str, now_unix: i64) -> String {
    let n = TOKEN_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!(
        "{prefix}{:x}-{:x}-{:x}",
        now_unix.max(0),
        std::process::id(),
        n
    )
}

// ------------------------------------------------------------ inventory

struct Inventory {
    entries: Vec<ManifestEntry>,
    apparent_bytes: u64,
    allocated_bytes: u64,
    file_count: u64,
    dir_count: u64,
    symlink_count: u64,
    hardlink_files: u64,
}

/// A single path component we are willing to record in a manifest
/// and recreate on any OS. Rejects Windows drive/ADS colons and
/// other characters Windows cannot represent (`C:foo`, `a:b`,
/// `name:stream`), reserved device names, and trailing dot/space
/// (which Windows silently strips, changing the name). Refusing at
/// inventory time — before anything moves — keeps a Linux file
/// named `a:b` from becoming an unrestorable manifest entry.
fn valid_entry_name(name: &str) -> bool {
    if name.is_empty() || name == "." || name == ".." {
        return false;
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return false;
    }
    if name.chars().any(|c| {
        matches!(c, ':' | '<' | '>' | '"' | '|' | '?' | '*' | '/' | '\\') || (c as u32) < 0x20
    }) {
        return false;
    }
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn entry_mode(md: &std::fs::Metadata) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(md.mode() & 0o7777)
    }
    #[cfg(not(unix))]
    {
        let _ = md;
        None
    }
}

fn modified_unix_nanos(md: &std::fs::Metadata) -> Option<i64> {
    let modified = md.modified().ok()?;
    match modified.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_nanos()).ok(),
        Err(e) => i64::try_from(e.duration().as_nanos()).ok().map(|n| -n),
    }
}

/// Walk `root` without following symlinks. Any unreadable entry, any
/// non-file/dir/symlink node, or any non-UTF-8 name/target is an
/// error: unknown is never moved.
fn inventory(root: &Path) -> Result<Inventory, QuarantineError> {
    if let Some(name) = root.file_name().and_then(|n| n.to_str()) {
        if !valid_entry_name(name) {
            return Err(QuarantineError::Refused {
                path: root.to_path_buf(),
                reason: format!(
                    "file name {name:?} cannot be represented safely on every OS \
                     (drive/ADS colon, reserved name, or trailing dot/space)"
                ),
            });
        }
    }
    let mut inv = Inventory {
        entries: Vec::new(),
        apparent_bytes: 0,
        allocated_bytes: 0,
        file_count: 0,
        dir_count: 0,
        symlink_count: 0,
        hardlink_files: 0,
    };
    let mut seen_hardlinks: HashSet<(u64, u64)> = HashSet::new();
    // Stack of (absolute path, rel_path); children pushed sorted so
    // entries are deterministic and parents precede children.
    let mut stack: Vec<(PathBuf, String)> = vec![(root.to_path_buf(), ".".to_string())];
    while let Some((path, rel)) = stack.pop() {
        let md = std::fs::symlink_metadata(&path).map_err(|e| io_err(&path, &e))?;
        let ft = md.file_type();
        if ft.is_symlink() {
            let target = std::fs::read_link(&path).map_err(|e| io_err(&path, &e))?;
            let target = target.to_str().ok_or_else(|| QuarantineError::Refused {
                path: path.clone(),
                reason: "symlink target is not valid UTF-8; refusing to mangle it".into(),
            })?;
            inv.symlink_count = inv.symlink_count.saturating_add(1);
            inv.entries.push(ManifestEntry {
                rel_path: rel,
                kind: EntryKind::Symlink,
                size: 0,
                link_target: Some(target.to_string()),
                hardlink_count: None,
                modified_unix_nanos: modified_unix_nanos(&md),
                mode: entry_mode(&md),
                sha256: None,
            });
        } else if ft.is_dir() {
            inv.dir_count = inv.dir_count.saturating_add(1);
            inv.allocated_bytes = inv
                .allocated_bytes
                .saturating_add(allocated_size(&path, &md));
            inv.entries.push(ManifestEntry {
                rel_path: rel.clone(),
                kind: EntryKind::Dir,
                size: 0,
                link_target: None,
                hardlink_count: None,
                modified_unix_nanos: modified_unix_nanos(&md),
                mode: entry_mode(&md),
                sha256: None,
            });
            let mut children: Vec<(PathBuf, String)> = Vec::new();
            let read = std::fs::read_dir(&path).map_err(|e| io_err(&path, &e))?;
            for child in read {
                let child = child.map_err(|e| io_err(&path, &e))?;
                let name = child.file_name();
                let name = name.to_str().ok_or_else(|| QuarantineError::Refused {
                    path: child.path(),
                    reason: "file name is not valid UTF-8; refusing to mangle it".into(),
                })?;
                if !valid_entry_name(name) {
                    return Err(QuarantineError::Refused {
                        path: child.path(),
                        reason: format!(
                            "file name {name:?} cannot be represented safely on every \
                             OS (drive/ADS colon, reserved name, or trailing dot/space)"
                        ),
                    });
                }
                let child_rel = if rel == "." {
                    name.to_string()
                } else {
                    format!("{rel}/{name}")
                };
                children.push((child.path(), child_rel));
            }
            children.sort_by(|a, b| a.1.cmp(&b.1));
            // Push reversed so pop order is sorted (pre-order DFS).
            for child in children.into_iter().rev() {
                stack.push(child);
            }
        } else if ft.is_file() {
            let links = hardlink_count(&path, &md);
            let mut allocated = allocated_size(&path, &md);
            if links.map(|n| n > 1).unwrap_or(false) {
                inv.hardlink_files = inv.hardlink_files.saturating_add(1);
                if let Some(key) = identity_key(&path, &md) {
                    if !seen_hardlinks.insert(key) {
                        allocated = 0; // already counted via another link
                    }
                }
            }
            inv.file_count = inv.file_count.saturating_add(1);
            inv.apparent_bytes = inv.apparent_bytes.saturating_add(md.len());
            inv.allocated_bytes = inv.allocated_bytes.saturating_add(allocated);
            inv.entries.push(ManifestEntry {
                rel_path: rel,
                kind: EntryKind::File,
                size: md.len(),
                link_target: None,
                hardlink_count: links,
                modified_unix_nanos: modified_unix_nanos(&md),
                mode: entry_mode(&md),
                sha256: None,
            });
        } else {
            return Err(QuarantineError::Refused {
                path: path.clone(),
                reason: "not a regular file, directory, or symlink; \
                         cannot be quarantined honestly"
                    .into(),
            });
        }
    }
    Ok(inv)
}

/// Entry-list equality for verify: rel/kind/size/link target must
/// match. Hardlink counts legitimately change across a copy.
fn entries_match(expected: &[ManifestEntry], actual: &[ManifestEntry]) -> bool {
    if expected.len() != actual.len() {
        return false;
    }
    let mut actual_by_rel: HashMap<&str, &ManifestEntry> = HashMap::new();
    for e in actual {
        actual_by_rel.insert(e.rel_path.as_str(), e);
    }
    expected.iter().all(|e| {
        actual_by_rel
            .get(e.rel_path.as_str())
            .map(|a| a.kind == e.kind && a.size == e.size && a.link_target == e.link_target)
            == Some(true)
    })
}

/// Does the tree at `path` match the manifest entries (structure,
/// kinds, sizes, link targets)? Size-only: see `trees_content_equal`
/// when identity, not just shape, matters.
fn tree_matches_manifest(path: &Path, entries: &[ManifestEntry]) -> bool {
    inventory(path)
        .map(|inv| entries_match(entries, &inv.entries))
        .unwrap_or(false)
}

/// Content verification of a tree against the manifest (N5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TreeVerify {
    /// Shape matches and every file's SHA-256 matches the stored
    /// hash (vacuously true for a tree with no files: dir/symlink
    /// identity is fully described by the shape).
    Verified,
    /// Shape matches, but some file entries carry no stored hash
    /// (legacy v1 manifest): content identity is unproven.
    ShapeOnly,
    /// Shape or content provably differs from the manifest.
    Mismatch,
    /// Could not read/hash the tree; identity unproven.
    Unknown,
}

fn verify_tree(path: &Path, entries: &[ManifestEntry]) -> TreeVerify {
    let Ok(inv) = inventory(path) else {
        return TreeVerify::Unknown;
    };
    if !entries_match(entries, &inv.entries) {
        return TreeVerify::Mismatch;
    }
    let mut all_hashed = true;
    for entry in entries.iter().filter(|e| e.kind == EntryKind::File) {
        let Some(expected) = &entry.sha256 else {
            all_hashed = false;
            continue;
        };
        let file_path = if entry.rel_path == "." {
            path.to_path_buf()
        } else {
            path.join(&entry.rel_path)
        };
        match hash_file(&file_path) {
            Ok(actual) if hex_encode(&actual) == *expected => {}
            Ok(_) => return TreeVerify::Mismatch,
            Err(_) => return TreeVerify::Unknown,
        }
    }
    if all_hashed {
        TreeVerify::Verified
    } else {
        TreeVerify::ShapeOnly
    }
}

fn payload_status_label(verify: TreeVerify) -> &'static str {
    match verify {
        TreeVerify::Verified => "verified",
        TreeVerify::ShapeOnly => "unverified",
        TreeVerify::Mismatch | TreeVerify::Unknown => "damaged",
    }
}

/// Record the SHA-256 of every file in `entries` (schema v2, N5).
/// Runs on the source before the intent manifest is written: a
/// file that cannot be read, or whose size changes while hashing,
/// refuses the quarantine before anything moves (unknown is never
/// moved).
fn fill_entry_hashes(root: &Path, entries: &mut [ManifestEntry]) -> Result<(), QuarantineError> {
    for entry in entries.iter_mut().filter(|e| e.kind == EntryKind::File) {
        let path = if entry.rel_path == "." {
            root.to_path_buf()
        } else {
            root.join(&entry.rel_path)
        };
        let (hash, len) = hash_file_with_len(&path)?;
        if len != entry.size {
            return Err(QuarantineError::SourceChanged {
                path: root.to_path_buf(),
            });
        }
        entry.sha256 = Some(hex_encode(&hash));
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TreeCompare {
    /// Both trees match the manifest and every file's content hash
    /// is identical: one is a true duplicate of the other.
    Equal,
    /// Both readable, but content/structure differs somewhere.
    Differ,
    /// Could not read/hash one side; identity unproven.
    Unknown,
}

/// Content identity of two trees against the manifest. Existence is
/// not identity (finding C2/H6): a recreated original with the same
/// sizes but different bytes is `Differ`, never a duplicate.
fn trees_content_equal(a: &Path, b: &Path, entries: &[ManifestEntry]) -> TreeCompare {
    let (Ok(inv_a), Ok(inv_b)) = (inventory(a), inventory(b)) else {
        return TreeCompare::Unknown;
    };
    if !entries_match(entries, &inv_a.entries) || !entries_match(entries, &inv_b.entries) {
        return TreeCompare::Differ;
    }
    for entry in entries.iter().filter(|e| e.kind == EntryKind::File) {
        let pa = if entry.rel_path == "." {
            a.to_path_buf()
        } else {
            a.join(&entry.rel_path)
        };
        let pb = if entry.rel_path == "." {
            b.to_path_buf()
        } else {
            b.join(&entry.rel_path)
        };
        match (hash_file(&pa), hash_file(&pb)) {
            (Ok(ha), Ok(hb)) if ha == hb => {}
            (Ok(_), Ok(_)) => return TreeCompare::Differ,
            _ => return TreeCompare::Unknown,
        }
    }
    TreeCompare::Equal
}

#[cfg(unix)]
fn allocated_size(_path: &Path, md: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    md.blocks().saturating_mul(512)
}

#[cfg(windows)]
fn allocated_size(path: &Path, md: &std::fs::Metadata) -> u64 {
    use std::os::windows::fs::MetadataExt;
    if md.is_dir() {
        return 0; // Explorer sums files (see scan.rs)
    }
    crate::winapi::allocated_bytes(path, md.len(), md.file_attributes()).unwrap_or(md.len())
}

#[cfg(not(any(unix, windows)))]
fn allocated_size(_path: &Path, md: &std::fs::Metadata) -> u64 {
    if md.is_dir() {
        0
    } else {
        md.len()
    }
}

#[cfg(unix)]
fn hardlink_count(_path: &Path, md: &std::fs::Metadata) -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    Some(md.nlink().min(u32::MAX as u64) as u32)
}

#[cfg(windows)]
fn hardlink_count(path: &Path, _md: &std::fs::Metadata) -> Option<u32> {
    crate::winapi::file_identity(path).map(|(_, _, links)| links)
}

#[cfg(not(any(unix, windows)))]
fn hardlink_count(_path: &Path, _md: &std::fs::Metadata) -> Option<u32> {
    None
}

/// `(device/volume, inode/file-index)` identity, for hardlink
/// dedup/re-linking. `None` when it cannot be proven.
#[cfg(unix)]
fn identity_key(_path: &Path, md: &std::fs::Metadata) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    Some((md.dev(), md.ino()))
}

#[cfg(windows)]
fn identity_key(path: &Path, _md: &std::fs::Metadata) -> Option<(u64, u64)> {
    crate::winapi::file_identity(path).map(|(volume, index, _)| (volume, index))
}

#[cfg(not(any(unix, windows)))]
fn identity_key(_path: &Path, _md: &std::fs::Metadata) -> Option<(u64, u64)> {
    None
}

/// Volume identity of the filesystem containing `path` (a directory).
/// `None` = unknown, treated as cross-volume by callers.
#[cfg(unix)]
fn volume_key(path: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).ok().map(|md| md.dev())
}

#[cfg(windows)]
fn volume_key(path: &Path) -> Option<u64> {
    crate::winapi::file_identity(path).map(|(volume, _, _)| volume)
}

#[cfg(not(any(unix, windows)))]
fn volume_key(_path: &Path) -> Option<u64> {
    None
}

/// Bytes available to the caller on the volume containing `path`.
/// `None` = unknown; cross-volume moves refuse on unknown.
#[cfg(unix)]
fn available_bytes(path: &Path) -> Option<u64> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: statvfs writes into the provided struct; c_path is a
    // valid NUL-terminated string for the duration of the call.
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) };
    if rc != 0 {
        return None;
    }
    Some((stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64))
}

#[cfg(windows)]
fn available_bytes(path: &Path) -> Option<u64> {
    crate::winapi::disk_space(path).map(|(_, _, available)| available)
}

#[cfg(not(any(unix, windows)))]
fn available_bytes(_path: &Path) -> Option<u64> {
    None
}

// -------------------------------------------------------------- SHA-256
//
// Hand-rolled (no new dependency) for cross-volume copy verification.
// Known-vector tested below.

struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

impl Sha256 {
    fn new() -> Sha256 {
        Sha256 {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buf: [0; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let (block, rest) = data.split_at(64);
            let mut b = [0u8; 64];
            b.copy_from_slice(block);
            self.compress(&b);
            data = rest;
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h) = (
            self.state[0],
            self.state[1],
            self.state[2],
            self.state[3],
            self.state[4],
            self.state[5],
            self.state[6],
            self.state[7],
        );
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (s, v) in self.state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *s = s.wrapping_add(v);
        }
    }

    fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.update(&[0x80]);
        while self.buf_len != 56 {
            self.update(&[0]);
        }
        // Append length without counting it in total_len (update
        // already ran; feed bytes through the buffer directly).
        let len_bytes = bit_len.to_be_bytes();
        self.buf[56..64].copy_from_slice(&len_bytes);
        let block = self.buf;
        self.compress(&block);
        let mut out = [0u8; 32];
        for (i, s) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&s.to_be_bytes());
        }
        out
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    hex_encode(&h.finalize())
}

fn hash_file(path: &Path) -> Result<[u8; 32], QuarantineError> {
    hash_file_with_len(path).map(|(hash, _)| hash)
}

fn hash_file_with_len(path: &Path) -> Result<([u8; 32], u64), QuarantineError> {
    let mut file = std::fs::File::open(path).map_err(|e| io_err(path, &e))?;
    let mut h = Sha256::new();
    let mut len: u64 = 0;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|e| io_err(path, &e))?;
        if n == 0 {
            break;
        }
        len = len.saturating_add(n as u64);
        h.update(&buf[..n]);
    }
    Ok((h.finalize(), len))
}

// ---------------------------------------------------------- path safety

/// Context for path-safety validation.
struct SafetyContext {
    root: PathBuf,         // canonical quarantine root
    db_path: PathBuf,      // history DB (canonical parent + name)
    home: Option<PathBuf>, // canonical home, if known
}

/// Refuse reasons for a path that must never be quarantined into, or
/// restored onto. `path` is expected normalised (canonical parent).
/// When in doubt, refuse.
fn path_safety_reason(path: &Path, ctx: &SafetyContext) -> Option<String> {
    if !path.is_absolute() {
        return Some("path is not absolute".into());
    }
    if path.parent().is_none() || path.file_name().is_none() {
        return Some("path is a filesystem root".into());
    }
    if path == ctx.root || path.starts_with(&ctx.root) {
        return Some("path is the quarantine store or inside it".into());
    }
    if ctx.root.starts_with(path) {
        return Some("path contains the quarantine store".into());
    }
    if path == ctx.db_path || ctx.db_path.starts_with(path) {
        return Some("path is or contains Tidyard's history database".into());
    }
    if let Some(home) = &ctx.home {
        if path == home {
            return Some("path is the home directory itself".into());
        }
        if home.starts_with(path) {
            return Some("path is an ancestor of the home directory".into());
        }
    }
    if is_system_path(path) {
        return Some("path is a system location".into());
    }
    None
}

fn is_system_path(path: &Path) -> bool {
    // String-based, OS-independent parsing so a manifest validates
    // identically everywhere — including Windows shapes seen on
    // Unix (`C:/Windows/...`, `\\server\share\Windows\...`,
    // `\\?\C:\Windows\...`, `\\?\Volume{guid}\...`), which
    // `Path::components` on Unix would misread as ordinary names.
    let raw = path.to_string_lossy().replace('\\', "/");
    let lower = raw.to_ascii_lowercase();
    // Device / volume-GUID / global-root paths cannot be proven
    // non-system (a volume GUID may be the Windows volume): refuse.
    if lower.starts_with("//./")
        || lower.starts_with("//?/volume{")
        || lower.starts_with("//?/globalroot")
    {
        return true;
    }
    // Reduce Windows shapes to the components after the drive/share.
    let mut comps: Vec<&str> = lower.split('/').filter(|c| !c.is_empty()).collect();
    let mut windows_shaped = raw.contains(':') || lower.starts_with("//");
    if lower.starts_with("//?/unc/") {
        comps.drain(..4.min(comps.len())); // ?, unc, server, share
    } else if lower.starts_with("//?/") {
        comps.drain(..1.min(comps.len())); // ?
        if comps.first().map(|c| c.ends_with(':')).unwrap_or(false) {
            comps.drain(..1);
        }
    } else if lower.starts_with("//") {
        // UNC \\server\share\... : drop server + share. A bare
        // share root (nothing after) is a root: refuse.
        if comps.len() <= 2 {
            return true;
        }
        comps.drain(..2);
    } else if comps
        .first()
        .map(|c| c.len() == 2 && c.ends_with(':'))
        .unwrap_or(false)
    {
        windows_shaped = true;
        if comps.len() == 1 {
            return true; // drive root C:\ or C:
        }
        comps.drain(..1);
    }
    if windows_shaped {
        if let Some(first) = comps.first() {
            if matches!(
                *first,
                "windows"
                    | "program files"
                    | "program files (x86)"
                    | "programdata"
                    | "system volume information"
                    | "$recycle.bin"
                    | "recovery"
            ) {
                return true;
            }
        }
    }
    // Unix system prefixes. `/var` itself is refused but not all of
    // `/var/...`: macOS temp/cache data lives under /var/folders
    // (canonicalised as /private/var/folders), which stays allowed.
    const PREFIXES: &[&str] = &[
        "/etc",
        "/usr",
        "/bin",
        "/sbin",
        "/lib",
        "/lib32",
        "/lib64",
        "/libx32",
        "/boot",
        "/dev",
        "/proc",
        "/sys",
        "/root",
        "/private/etc",
        "/private/var/db",
        "/private/var/lib",
        "/System",
        "/var/lib",
        "/var/db",
    ];
    for prefix in PREFIXES {
        if path.starts_with(prefix) {
            return true;
        }
    }
    if path.starts_with("/private/var") && !path.starts_with("/private/var/folders") {
        return true;
    }
    matches!(
        path.to_str(),
        Some("/")
            | Some("/var")
            | Some("/opt")
            | Some("/home")
            | Some("/Users")
            | Some("/private")
            | Some("/private/var")
    )
}

/// Normalise a source path: canonical parent + final component
/// (final component never resolved, so a symlink item stays a link).
fn normalise_source(path: &Path) -> Result<PathBuf, QuarantineError> {
    if !path.is_absolute() {
        return Err(QuarantineError::Refused {
            path: path.to_path_buf(),
            reason: "path is not absolute".into(),
        });
    }
    let parent = path.parent().ok_or_else(|| QuarantineError::Refused {
        path: path.to_path_buf(),
        reason: "path is a filesystem root".into(),
    })?;
    let name = path.file_name().ok_or_else(|| QuarantineError::Refused {
        path: path.to_path_buf(),
        reason: "path is a filesystem root".into(),
    })?;
    if name.to_str().is_none() {
        return Err(QuarantineError::Refused {
            path: path.to_path_buf(),
            reason: "file name is not valid UTF-8; refusing to mangle it".into(),
        });
    }
    let parent = std::fs::canonicalize(parent).map_err(|e| QuarantineError::Refused {
        path: path.to_path_buf(),
        reason: format!("parent directory cannot be resolved: {e}"),
    })?;
    // The manifest stores the original path as text. A non-UTF-8
    // ancestor would be mangled by lossy conversion and restore
    // would target a different (wrong) folder: refuse (M6).
    if parent.to_str().is_none() {
        return Err(QuarantineError::Refused {
            path: path.to_path_buf(),
            reason: "a parent folder name is not valid UTF-8; refusing to mangle it".into(),
        });
    }
    Ok(parent.join(name))
}

/// Does a manifest path contain a `.` or `..` component? Stored
/// paths are canonical-parent absolute paths and never
/// legitimately contain one; a tampered manifest with `..` could
/// make cleanup act on a different directory than the one
/// recorded (finding N2).
///
/// Separator rules follow the path's shape, not the host OS: a
/// single-slash Unix-absolute path (`/home/dev/...`) treats
/// backslash as an ordinary filename character, so a real Unix
/// ancestor literally named `a\..\b` is one component, not a
/// traversal — splitting it on `\` made such an item quarantine
/// successfully and then strand it as a "corrupt" manifest.
/// Every other shape (Windows drive/UNC/verbatim/rooted, `//`
/// network-style, or relative) splits on both separators, so
/// `C:\Users\..\evil` and `\\server\share\..\evil` are still
/// rejected on any OS. A Unix-shaped path read on Windows is not
/// absolute there, so path-safety refuses it before any use.
fn has_dot_component(path: &str) -> bool {
    if path.starts_with('/') && !path.starts_with("//") {
        path.split('/').any(|c| c == "." || c == "..")
    } else {
        path.split(['/', '\\']).any(|c| c == "." || c == "..")
    }
}

/// Strip the Windows verbatim prefix for path comparison
/// (`\\?\C:\...` → `C:\...`, `\\?\UNC\server\share\...` →
/// `\\server\share\...`, matching how canonicalised paths compare
/// against stored parents).
fn strip_verbatim(p: &Path) -> String {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else {
        s.trim_start_matches(r"\\?\").to_string()
    }
}

/// Is the parent of `path` still exactly the directory recorded
/// in the manifest (canonical parent == stored parent)? A parent
/// swapped for a symlink since quarantine resolves elsewhere, and
/// acting on `path` would touch a different place than recorded
/// (finding N2). Missing/unresolvable parent is not ok.
fn stored_parent_intact(path: &Path) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    match std::fs::canonicalize(parent) {
        Ok(resolved) => strip_verbatim(&resolved) == strip_verbatim(parent),
        Err(_) => false,
    }
}

/// Recreate a missing parent chain one level at a time (N4).
/// Every existing ancestor must canonicalise to exactly its
/// recorded prefix before anything is created below it, and each
/// newly created level is re-checked: if an ancestor was swapped
/// for a symlink to elsewhere, refuse *before* creating
/// directories inside the diverted target (`create_dir_all`
/// would create them first and only then let us refuse).
fn create_parent_chain(parent: &Path) -> Result<(), QuarantineError> {
    // Prefixes from the root down to `parent` itself.
    let mut prefixes: Vec<PathBuf> = Vec::new();
    let mut cursor = Some(parent);
    while let Some(p) = cursor {
        prefixes.push(p.to_path_buf());
        cursor = p.parent();
    }
    prefixes.reverse();
    for prefix in &prefixes {
        match std::fs::symlink_metadata(prefix) {
            Ok(md) => {
                if !md.is_dir() && !md.file_type().is_symlink() {
                    return Err(QuarantineError::Refused {
                        path: parent.to_path_buf(),
                        reason: "an ancestor of the original folder is not a directory".into(),
                    });
                }
                // Existing ancestor (real dir or symlink): it must
                // resolve to exactly this recorded location.
                if !stored_parent_intact(&prefix.join("x")) {
                    return Err(QuarantineError::Refused {
                        path: parent.to_path_buf(),
                        reason: "the original folder now points somewhere else \
                                 (symlink changed since quarantine); refusing to \
                                 create folders inside the new target"
                            .into(),
                    });
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                match std::fs::create_dir(prefix) {
                    Ok(()) => {}
                    // Raced creation (possibly a planted symlink):
                    // fall through to the re-check below, which
                    // refuses anything diverted; we created nothing
                    // inside it either way.
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(io_err(prefix, &e)),
                }
                if !stored_parent_intact(&prefix.join("x")) {
                    return Err(QuarantineError::Refused {
                        path: parent.to_path_buf(),
                        reason: "the recreated folder resolves somewhere else; \
                                 refusing to restore into it"
                            .into(),
                    });
                }
            }
            Err(e) => return Err(io_err(prefix, &e)),
        }
    }
    Ok(())
}

/// Audit byte counts saturate at `i64::MAX` instead of wrapping
/// negative for a tampered huge `apparent_bytes`.
fn audit_bytes(bytes: u64) -> i64 {
    i64::try_from(bytes).unwrap_or(i64::MAX)
}

/// Validate a manifest found on disk before any use. Manifests are
/// data; a tampered one must not redirect restore/purge.
fn validate_manifest(
    m: &Manifest,
    expected_uid: &str,
    expected_batch: &str,
    ctx: &SafetyContext,
) -> Result<(), String> {
    if !(MIN_MANIFEST_SCHEMA_VERSION..=MANIFEST_SCHEMA_VERSION).contains(&m.schema_version) {
        return Err(format!(
            "unknown manifest schema_version {}",
            m.schema_version
        ));
    }
    if !valid_token(&m.uid) || m.uid != expected_uid {
        return Err("manifest uid does not match its directory".into());
    }
    if !valid_token(&m.batch_id) || m.batch_id != expected_batch {
        return Err("manifest batch_id does not match its directory".into());
    }
    let original = Path::new(&m.original_path);
    if has_dot_component(&m.original_path) {
        return Err("original_path contains a '.' or '..' component".into());
    }
    if let Some(reason) = path_safety_reason(original, ctx) {
        return Err(format!("original_path is unsafe: {reason}"));
    }
    // Persisted restore/aside destinations must be the exact
    // keep-both / partial names beside the original — a tampered
    // manifest cannot redirect recovery elsewhere.
    for (field, value, marker) in [
        (
            "restore_destination",
            &m.restore_destination,
            ".tidyard-restored-",
        ),
        (
            "recovery_aside_path",
            &m.recovery_aside_path,
            ".tidyard-partial-",
        ),
    ] {
        if let Some(value) = value {
            if has_dot_component(value) {
                return Err(format!("{field} contains a '.' or '..' component"));
            }
            let dest = Path::new(value);
            if let Some(reason) = path_safety_reason(dest, ctx) {
                return Err(format!("{field} is unsafe: {reason}"));
            }
            let orig_name = original
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let dest_name = dest
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            // Restore destination: exactly `<orig>.tidyard-restored-…`.
            // Aside path: `<dest>.tidyard-partial-…` where dest may
            // itself be a keep-both name, so the marker follows the
            // original name somewhere later.
            let name_ok = if marker == ".tidyard-restored-" && dest == original {
                true // normal restore: destination is the original path
            } else if marker == ".tidyard-partial-" {
                dest_name.starts_with(&orig_name) && dest_name.contains(marker)
            } else {
                dest_name.starts_with(&format!("{orig_name}{marker}"))
            };
            if dest.parent() != original.parent() || !name_ok {
                return Err(format!(
                    "{field} is not a keep-both name beside the original path"
                ));
            }
        }
    }
    if m.expires_at_unix <= m.moved_at_unix {
        return Err("expires_at is not after moved_at".into());
    }
    let mut seen: HashSet<&str> = HashSet::new();
    let mut kinds: HashMap<&str, EntryKind> = HashMap::new();
    let (mut files, mut dirs, mut links, mut apparent) = (0u64, 0u64, 0u64, 0u64);
    for entry in &m.entries {
        if !seen.insert(entry.rel_path.as_str()) {
            return Err(format!("duplicate entry {:?}", entry.rel_path));
        }
        kinds.insert(entry.rel_path.as_str(), entry.kind);
        if entry.rel_path != "." {
            // Relative, `/`-joined, every component a safe name.
            // This rejects `..`, absolute paths, backslashes, and
            // Windows drive/ADS components (`C:`, `C:/x`, `a:b`)
            // that `Path::join` would treat as a new root (H4).
            if entry.rel_path.is_empty()
                || entry.rel_path.starts_with('/')
                || entry.rel_path.contains('\\')
                || entry.rel_path.split('/').any(|c| !valid_entry_name(c))
            {
                return Err(format!("unsafe entry path {:?}", entry.rel_path));
            }
        }
        if entry.hardlink_count == Some(0) {
            return Err("entry hardlink_count is zero".into());
        }
        match entry.kind {
            EntryKind::File => {
                files = files.saturating_add(1);
                apparent = apparent.saturating_add(entry.size);
                if entry.link_target.is_some() {
                    return Err("file entry carries a link target".into());
                }
                // Schema v2 records a SHA-256 per file (N5); v1
                // may omit it (content then unverified). A present
                // hash must be well-formed lowercase hex.
                match &entry.sha256 {
                    Some(hash)
                        if hash.len() == 64
                            && hash
                                .bytes()
                                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) => {}
                    Some(_) => return Err("file entry sha256 is malformed".into()),
                    None if m.schema_version >= 2 => {
                        return Err("schema v2 file entry has no sha256".into())
                    }
                    None => {}
                }
            }
            EntryKind::Dir => {
                dirs = dirs.saturating_add(1);
                if entry.size != 0 || entry.link_target.is_some() || entry.sha256.is_some() {
                    return Err("dir entry carries size/link target/hash".into());
                }
            }
            EntryKind::Symlink => {
                links = links.saturating_add(1);
                if entry.size != 0 || entry.sha256.is_some() {
                    return Err("symlink entry carries a size/hash".into());
                }
                match &entry.link_target {
                    Some(t) if !t.is_empty() => {}
                    _ => return Err("symlink entry has no link target".into()),
                }
            }
        }
    }
    if !seen.contains(".") {
        return Err("manifest has no root entry".into());
    }
    // Every non-root entry's parent must be a dir entry, so a
    // tampered manifest cannot make copy/delete walk through a
    // symlink entry (`link/evil`).
    for entry in &m.entries {
        if entry.rel_path == "." {
            continue;
        }
        let parent = match entry.rel_path.rfind('/') {
            Some(i) => &entry.rel_path[..i],
            None => ".",
        };
        if kinds.get(parent) != Some(&EntryKind::Dir) {
            return Err(format!(
                "entry {:?} has no parent directory entry",
                entry.rel_path
            ));
        }
    }
    if files != m.file_count || dirs != m.dir_count || links != m.symlink_count {
        return Err("manifest counts do not match its entries".into());
    }
    if apparent != m.apparent_bytes {
        return Err("manifest apparent_bytes does not match its entries".into());
    }
    Ok(())
}

// ------------------------------------------------------ move primitives

/// Is this error a Windows sharing/lock violation (file in use)?
fn is_locked_error(e: &std::io::Error) -> bool {
    // ERROR_SHARING_VIOLATION=32, ERROR_LOCK_VIOLATION=33.
    if matches!(e.raw_os_error(), Some(32) | Some(33)) {
        return true;
    }
    // On Windows, moving/deleting an in-use file commonly surfaces
    // as PermissionDenied; treat it as locked (skip-and-report).
    cfg!(windows) && e.kind() == std::io::ErrorKind::PermissionDenied
}

fn locked_or_io(path: &Path, e: &std::io::Error, what: &str) -> QuarantineError {
    if is_locked_error(e) {
        QuarantineError::Locked {
            path: path.to_path_buf(),
            reason: format!("{what}: {e}"),
        }
    } else {
        QuarantineError::Io {
            path: path.to_path_buf(),
            message: format!("{what}: {e}"),
        }
    }
}

/// Rename that refuses to overwrite: if `dst` exists (or appears
/// between our existence check and the rename) the OS fails the
/// rename instead of replacing the destination (finding H1).
/// Linux: `renameat2(RENAME_NOREPLACE)`. macOS:
/// `renamex_np(RENAME_EXCL)`. Windows: `MoveFileExW` without
/// `MOVEFILE_REPLACE_EXISTING`. Anywhere else, or if the primitive
/// is unavailable (old kernel/filesystem), refuse rather than fall
/// back to a racy check-then-rename.
#[cfg(target_os = "linux")]
fn rename_no_replace(src: &Path, dst: &Path) -> Result<(), std::io::Error> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let c_src = CString::new(src.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::from_raw_os_error(libc::EINVAL))?;
    let c_dst = CString::new(dst.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::from_raw_os_error(libc::EINVAL))?;
    // SAFETY: both C strings are NUL-terminated and outlive the
    // syscall; AT_FDCWD makes them cwd-relative like rename(2).
    let rc = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            c_src.as_ptr(),
            libc::AT_FDCWD,
            c_dst.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if rc == 0 {
        return Ok(());
    }
    let err = std::io::Error::last_os_error();
    // ENOSYS/EINVAL: kernel or filesystem without renameat2.
    // Refuse (unsupported) instead of overwriting racily.
    if matches!(err.raw_os_error(), Some(libc::ENOSYS) | Some(libc::EINVAL)) {
        return Err(std::io::Error::from_raw_os_error(libc::ENOTSUP));
    }
    Err(err)
}

#[cfg(target_os = "macos")]
fn rename_no_replace(src: &Path, dst: &Path) -> Result<(), std::io::Error> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let c_src = CString::new(src.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::from_raw_os_error(libc::EINVAL))?;
    let c_dst = CString::new(dst.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::from_raw_os_error(libc::EINVAL))?;
    // SAFETY: both C strings are NUL-terminated and outlive the
    // call; RENAME_EXCL fails if the destination exists.
    let rc = unsafe { libc::renamex_np(c_src.as_ptr(), c_dst.as_ptr(), libc::RENAME_EXCL) };
    if rc == 0 {
        return Ok(());
    }
    Err(std::io::Error::last_os_error())
}

#[cfg(windows)]
fn rename_no_replace(src: &Path, dst: &Path) -> Result<(), std::io::Error> {
    crate::winapi::move_file_no_replace(src, dst)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn rename_no_replace(src: &Path, dst: &Path) -> Result<(), std::io::Error> {
    let _ = (src, dst);
    Err(std::io::Error::from_raw_os_error(95)) // ENOTSUP-ish; refuse
}

/// fsync a directory so a rename/creation inside it is durable
/// (finding M4). Unix only; Windows has no std equivalent for
/// directory handles — documented best-effort there (the manifest
/// file itself is still `sync_all`ed).
fn sync_dir(dir: &Path) -> Result<(), QuarantineError> {
    #[cfg(unix)]
    {
        let file = std::fs::File::open(dir).map_err(|e| io_err(dir, &e))?;
        file.sync_all().map_err(|e| io_err(dir, &e))
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Ok(())
    }
}

/// Add owner-write (and owner rwx for directories) so a read-only
/// tree we own can be deleted. **Never** follows a symlink:
/// `set_permissions` on a link would chmod its target (a symlink's
/// own mode reads as 0777, so the target would become world-
/// writable — finding H3). Callers also never pass a parent
/// outside the tree being deleted.
fn make_writable(path: &Path) {
    let Ok(md) = std::fs::symlink_metadata(path) else {
        return;
    };
    if md.file_type().is_symlink() {
        return;
    }
    let mut perms = md.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let add = if md.is_dir() { 0o700 } else { 0o200 };
        perms.set_mode(perms.mode() | add);
    }
    #[cfg(not(unix))]
    {
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
    }
    let _ = std::fs::set_permissions(path, perms);
}

/// Delete a file/dir/symlink tree. Symlinks are deleted as links,
/// never followed. Read-only entries inside the tree get one retry
/// after clearing read-only bits; a parent *outside* the tree is
/// never chmodded, and a symlink target is never chmodded (H3).
fn delete_tree(path: &Path) -> Result<(), QuarantineError> {
    #[cfg(unix)]
    {
        delete_tree_unix(path)
    }
    #[cfg(not(unix))]
    {
        delete_tree_inner(path, path)
    }
}

#[cfg(not(unix))]
fn delete_tree_inner(path: &Path, root: &Path) -> Result<(), QuarantineError> {
    let md = match std::fs::symlink_metadata(path) {
        Ok(md) => md,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(io_err(path, &e)),
    };
    if md.file_type().is_dir() && !md.file_type().is_symlink() {
        // Re-check immediately before listing: if the dir was
        // swapped for a symlink, delete the link, not its target.
        let read = match std::fs::read_dir(path) {
            Ok(r) => r,
            Err(first) => {
                make_writable(path);
                std::fs::read_dir(path)
                    .map_err(|_| locked_or_io(path, &first, "list for delete"))?
            }
        };
        for child in read {
            let child = child.map_err(|e| io_err(path, &e))?;
            delete_tree_inner(&child.path(), root)?;
        }
        remove_with_retry(path, true, path != root)
    } else {
        remove_with_retry(path, false, path != root)
    }
}

#[cfg(not(unix))]
fn remove_with_retry(
    path: &Path,
    is_dir: bool,
    parent_inside_tree: bool,
) -> Result<(), QuarantineError> {
    let attempt = |path: &Path| {
        if is_dir {
            std::fs::remove_dir(path)
        } else {
            std::fs::remove_file(path)
        }
    };
    match attempt(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(first) => {
            make_writable(path); // no-op for symlinks (H3)
            if parent_inside_tree {
                if let Some(parent) = path.parent() {
                    make_writable(parent);
                }
            }
            attempt(path).map_err(|_| locked_or_io(path, &first, "delete"))
        }
    }
}

/// Unix delete via directory file descriptors (`openat` with
/// `O_NOFOLLOW`, `unlinkat`): a directory swapped for a symlink
/// mid-delete cannot redirect deletion into the link target, and
/// non-UTF-8 names inside the tree are handled as bytes.
#[cfg(unix)]
fn delete_tree_unix(path: &Path) -> Result<(), QuarantineError> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let md = match std::fs::symlink_metadata(path) {
        Ok(md) => md,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(io_err(path, &e)),
    };
    if !(md.file_type().is_dir() && !md.file_type().is_symlink()) {
        // File or symlink root: unlink the node itself. Never chmod
        // the parent (outside the tree) or a symlink target.
        return match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(first) => {
                make_writable(path);
                std::fs::remove_file(path).map_err(|_| locked_or_io(path, &first, "delete"))
            }
        };
    }
    let c_path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io_err(path, &std::io::Error::from_raw_os_error(libc::EINVAL)))?;
    // SAFETY: c_path is NUL-terminated; O_NOFOLLOW refuses a symlink
    // swapped in after the metadata check.
    let open_dir = || unsafe {
        libc::open(
            c_path.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    let mut fd = open_dir();
    if fd < 0 {
        let first = std::io::Error::last_os_error();
        if first.kind() == std::io::ErrorKind::NotFound {
            return Ok(());
        }
        // Unreadable directory inside the tree being deleted:
        // make_writable re-checks it is not a symlink (H3), retry.
        make_writable(path);
        fd = open_dir();
        if fd < 0 {
            return Err(locked_or_io(path, &first, "open directory for delete"));
        }
    }
    let result = delete_dir_contents_unix(fd, path);
    // SAFETY: fd from open above, closed exactly once.
    unsafe { libc::close(fd) };
    result?;
    match std::fs::remove_dir(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(first) => {
            make_writable(path);
            std::fs::remove_dir(path).map_err(|_| locked_or_io(path, &first, "delete"))
        }
    }
}

#[cfg(unix)]
fn delete_dir_contents_unix(dir_fd: i32, display: &Path) -> Result<(), QuarantineError> {
    // Collect names first (readdir on a dup'ed fd), then unlink via
    // the original dir fd so names are resolved inside this
    // directory only, whatever happens to the path above it.
    // SAFETY: dup of a valid fd; fdopendir takes ownership of the dup.
    let dup_fd = unsafe { libc::dup(dir_fd) };
    if dup_fd < 0 {
        return Err(locked_or_io(
            display,
            &std::io::Error::last_os_error(),
            "list for delete",
        ));
    }
    // SAFETY: dup_fd is valid and owned by the DIR* after this call.
    let dir = unsafe { libc::fdopendir(dup_fd) };
    if dir.is_null() {
        let e = std::io::Error::last_os_error();
        // SAFETY: fdopendir failed, dup_fd still ours to close.
        unsafe { libc::close(dup_fd) };
        // A read-only directory can still be listed; an unreadable
        // one gets owner rwx (it is inside the tree being deleted)
        // and one retry via the path-based listing is not safe, so
        // chmod the fd and retry once.
        // SAFETY: dir_fd is a valid directory fd.
        if unsafe { libc::fchmod(dir_fd, 0o700) } == 0 {
            // SAFETY: as above.
            let dup2 = unsafe { libc::dup(dir_fd) };
            if dup2 >= 0 {
                // SAFETY: dup2 valid, owned by DIR* on success.
                let dir2 = unsafe { libc::fdopendir(dup2) };
                if !dir2.is_null() {
                    return delete_dir_entries_unix(dir_fd, dir2, display);
                }
                // SAFETY: fdopendir failed; close the dup.
                unsafe { libc::close(dup2) };
            }
        }
        return Err(locked_or_io(display, &e, "list for delete"));
    }
    delete_dir_entries_unix(dir_fd, dir, display)
}

#[cfg(unix)]
fn delete_dir_entries_unix(
    dir_fd: i32,
    dir: *mut libc::DIR,
    display: &Path,
) -> Result<(), QuarantineError> {
    use std::ffi::{CStr, CString};
    let mut names: Vec<CString> = Vec::new();
    loop {
        // SAFETY: dir is a valid DIR* until closedir below.
        let entry = unsafe { libc::readdir(dir) };
        if entry.is_null() {
            break;
        }
        // SAFETY: d_name is NUL-terminated within the dirent.
        let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
        if name.to_bytes() == b"." || name.to_bytes() == b".." {
            continue;
        }
        names.push(name.to_owned());
    }
    // SAFETY: dir owned by us; closed exactly once.
    unsafe { libc::closedir(dir) };

    for name in &names {
        let child_display = display
            .join(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(name.as_bytes()));
        // SAFETY: stat is a plain out-struct; name is NUL-terminated.
        let mut stat: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: dir_fd valid; AT_SYMLINK_NOFOLLOW stats the link.
        let rc =
            unsafe { libc::fstatat(dir_fd, name.as_ptr(), &mut stat, libc::AT_SYMLINK_NOFOLLOW) };
        if rc != 0 {
            let e = std::io::Error::last_os_error();
            if e.kind() == std::io::ErrorKind::NotFound {
                continue;
            }
            return Err(locked_or_io(&child_display, &e, "stat for delete"));
        }
        let is_dir = stat.st_mode & libc::S_IFMT == libc::S_IFDIR;
        if is_dir {
            // SAFETY: openat inside dir_fd; O_NOFOLLOW refuses a
            // symlink swapped in after fstatat.
            let child_fd = unsafe {
                libc::openat(
                    dir_fd,
                    name.as_ptr(),
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            };
            if child_fd < 0 {
                let e = std::io::Error::last_os_error();
                if e.kind() == std::io::ErrorKind::NotFound {
                    continue;
                }
                return Err(locked_or_io(
                    &child_display,
                    &e,
                    "open directory for delete",
                ));
            }
            let result = delete_dir_contents_unix(child_fd, &child_display);
            if result.is_err() {
                // SAFETY: child_fd valid, closed exactly once.
                unsafe { libc::close(child_fd) };
                return result;
            }
            // SAFETY: unlinkat inside dir_fd; AT_REMOVEDIR for dirs.
            let mut rc = unsafe { libc::unlinkat(dir_fd, name.as_ptr(), libc::AT_REMOVEDIR) };
            if rc != 0 {
                let first = std::io::Error::last_os_error();
                // Retry after making the child dir and this parent
                // dir writable — both inside the tree (H3).
                // SAFETY: both fds are valid directories we own.
                unsafe {
                    libc::fchmod(child_fd, (stat.st_mode | 0o700) & 0o7777);
                    libc::fchmod(dir_fd, 0o700);
                }
                // SAFETY: same unlinkat as above.
                rc = unsafe { libc::unlinkat(dir_fd, name.as_ptr(), libc::AT_REMOVEDIR) };
                if rc != 0 {
                    let e = std::io::Error::last_os_error();
                    // SAFETY: child_fd valid, closed exactly once.
                    unsafe { libc::close(child_fd) };
                    if e.kind() != std::io::ErrorKind::NotFound {
                        return Err(locked_or_io(&child_display, &first, "delete"));
                    }
                }
            }
            // SAFETY: child_fd valid, closed exactly once.
            unsafe { libc::close(child_fd) };
        } else {
            // File or symlink: unlink the node itself.
            // SAFETY: unlinkat inside dir_fd, flags 0 (not a dir).
            let mut rc = unsafe { libc::unlinkat(dir_fd, name.as_ptr(), 0) };
            if rc != 0 {
                let first = std::io::Error::last_os_error();
                if first.kind() == std::io::ErrorKind::NotFound {
                    continue;
                }
                // Retry: parent dir (inside tree) writable; the file
                // itself writable only if it is a regular file —
                // never chmod through a symlink (H3).
                // SAFETY: dir_fd is a valid directory we own.
                unsafe { libc::fchmod(dir_fd, 0o700) };
                if stat.st_mode & libc::S_IFMT == libc::S_IFREG {
                    // SAFETY: openat O_NOFOLLOW inside dir_fd.
                    let file_fd = unsafe {
                        libc::openat(
                            dir_fd,
                            name.as_ptr(),
                            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                        )
                    };
                    if file_fd >= 0 {
                        // SAFETY: file_fd valid; fchmod then close.
                        unsafe {
                            libc::fchmod(file_fd, (stat.st_mode | 0o200) & 0o7777);
                            libc::close(file_fd);
                        }
                    }
                }
                // SAFETY: same unlinkat as above.
                rc = unsafe { libc::unlinkat(dir_fd, name.as_ptr(), 0) };
                if rc != 0 {
                    let e = std::io::Error::last_os_error();
                    if e.kind() != std::io::ErrorKind::NotFound {
                        return Err(locked_or_io(&child_display, &first, "delete"));
                    }
                }
            }
        }
    }
    Ok(())
}

/// Create a symlink at `dst` pointing to `target` (verbatim).
/// Windows: junctions are recreated as symlinks (documented semantic
/// change; may need privilege/developer mode — failure skips item).
fn create_link(target: &str, dst: &Path, src_link: &Path) -> Result<(), QuarantineError> {
    #[cfg(unix)]
    let _ = src_link; // only Windows needs it (file vs dir link)
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, dst).map_err(|e| locked_or_io(dst, &e, "create symlink"))
    }
    #[cfg(windows)]
    {
        // Decide file vs dir link by what the source link points at.
        let points_to_dir = std::fs::metadata(src_link)
            .map(|md| md.is_dir())
            .unwrap_or(false);
        let result = if points_to_dir {
            std::os::windows::fs::symlink_dir(target, dst)
        } else {
            std::os::windows::fs::symlink_file(target, dst)
        };
        result.map_err(|e| locked_or_io(dst, &e, "create symlink"))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (target, src_link);
        Err(QuarantineError::Refused {
            path: dst.to_path_buf(),
            reason: "symlinks are not supported on this platform".into(),
        })
    }
}

/// Permissions for a copied node: source mode without setuid /
/// setgid / sticky bits (a copy must never gain privilege bits).
fn copy_permissions(md: &std::fs::Metadata) -> std::fs::Permissions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::Permissions::from_mode(md.permissions().mode() & 0o777)
    }
    #[cfg(not(unix))]
    {
        md.permissions()
    }
}

/// Copy one regular file, returning the SHA-256 of the source bytes.
fn copy_file_hashing(src: &Path, dst: &Path) -> Result<[u8; 32], QuarantineError> {
    let mut input = std::fs::File::open(src).map_err(|e| locked_or_io(src, &e, "open for copy"))?;
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dst)
        .map_err(|e| locked_or_io(dst, &e, "create copy"))?;
    let mut h = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = input
            .read(&mut buf)
            .map_err(|e| locked_or_io(src, &e, "read for copy"))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        output
            .write_all(&buf[..n])
            .map_err(|e| locked_or_io(dst, &e, "write copy"))?;
    }
    output
        .sync_all()
        .map_err(|e| locked_or_io(dst, &e, "flush copy"))?;
    drop(output);
    if let Ok(md) = std::fs::metadata(src) {
        let _ = std::fs::set_permissions(dst, copy_permissions(&md));
    }
    Ok(h.finalize())
}

struct CopyOutcome {
    /// rel_path -> SHA-256 of source file bytes.
    hashes: HashMap<String, [u8; 32]>,
    hardlinks_broken: bool,
}

/// Copy the tree at `src` to `dst` (which must not exist), following
/// the manifest entry list. Symlinks recreated as links; hardlinks
/// within the tree re-linked to the first copy; links to outside the
/// tree become independent copies (`hardlinks_broken`).
fn copy_tree(
    src: &Path,
    dst: &Path,
    entries: &[ManifestEntry],
) -> Result<CopyOutcome, QuarantineError> {
    let mut hashes: HashMap<String, [u8; 32]> = HashMap::new();
    let mut hardlinks_broken = false;
    // identity -> (first dst path, rel_path of first copy)
    let mut first_copy: HashMap<(u64, u64), (PathBuf, String)> = HashMap::new();
    // How many in-tree links each hardlinked file has, by identity:
    // link count beyond this means links outside the tree break.
    let mut in_tree_links: HashMap<(u64, u64), usize> = HashMap::new();
    for entry in entries
        .iter()
        .filter(|e| e.kind == EntryKind::File && e.hardlink_count.map(|n| n > 1).unwrap_or(false))
    {
        let src_path = if entry.rel_path == "." {
            src.to_path_buf()
        } else {
            src.join(&entry.rel_path)
        };
        if let Ok(md) = std::fs::symlink_metadata(&src_path) {
            if let Some(key) = identity_key(&src_path, &md) {
                *in_tree_links.entry(key).or_default() += 1;
            }
        }
    }
    let mut dirs_to_chmod: Vec<(PathBuf, PathBuf)> = Vec::new(); // (src, dst)
    for entry in entries {
        let src_path = if entry.rel_path == "." {
            src.to_path_buf()
        } else {
            src.join(&entry.rel_path)
        };
        let dst_path = if entry.rel_path == "." {
            dst.to_path_buf()
        } else {
            dst.join(&entry.rel_path)
        };
        match entry.kind {
            EntryKind::Dir => {
                std::fs::create_dir(&dst_path)
                    .map_err(|e| locked_or_io(&dst_path, &e, "create directory copy"))?;
                dirs_to_chmod.push((src_path, dst_path));
            }
            EntryKind::Symlink => {
                let target = entry.link_target.as_deref().unwrap_or_default();
                create_link(target, &dst_path, &src_path)?;
            }
            EntryKind::File => {
                let md = std::fs::symlink_metadata(&src_path)
                    .map_err(|e| locked_or_io(&src_path, &e, "stat for copy"))?;
                let links = entry.hardlink_count.unwrap_or(1);
                let identity = if links > 1 {
                    identity_key(&src_path, &md)
                } else {
                    None
                };
                if let Some(key) = identity {
                    if let Some((first_dst, first_rel)) = first_copy.get(&key) {
                        // Another link to a file already copied:
                        // re-link instead of copying bytes again.
                        std::fs::hard_link(first_dst, &dst_path)
                            .map_err(|e| locked_or_io(&dst_path, &e, "recreate hardlink"))?;
                        if let Some(hash) = hashes.get(first_rel).copied() {
                            hashes.insert(entry.rel_path.clone(), hash);
                        }
                        continue;
                    }
                }
                let hash = copy_file_hashing(&src_path, &dst_path)?;
                hashes.insert(entry.rel_path.clone(), hash);
                if let Some(key) = identity {
                    first_copy.insert(key, (dst_path.clone(), entry.rel_path.clone()));
                    let in_tree = in_tree_links.get(&key).copied().unwrap_or(1);
                    if (links as usize) > in_tree {
                        hardlinks_broken = true;
                    }
                } else if links > 1 {
                    hardlinks_broken = true; // identity unprovable
                }
            }
        }
    }
    // Directory permissions last (a read-only dir must not block its
    // own children being copied), deepest first.
    for (src_dir, dst_dir) in dirs_to_chmod.into_iter().rev() {
        if let Ok(md) = std::fs::metadata(&src_dir) {
            let _ = std::fs::set_permissions(&dst_dir, copy_permissions(&md));
        }
    }
    Ok(CopyOutcome {
        hashes,
        hardlinks_broken,
    })
}

/// Verify a copied tree against the manifest + source hashes.
fn verify_copy(
    dst: &Path,
    entries: &[ManifestEntry],
    hashes: &HashMap<String, [u8; 32]>,
) -> Result<(), QuarantineError> {
    let actual = inventory(dst)?;
    if !entries_match(entries, &actual.entries) {
        return Err(QuarantineError::Io {
            path: dst.to_path_buf(),
            message: "copied tree does not match the manifest (entries/sizes/links)".into(),
        });
    }
    for entry in entries.iter().filter(|e| e.kind == EntryKind::File) {
        let expected = hashes
            .get(&entry.rel_path)
            .ok_or_else(|| QuarantineError::Io {
                path: dst.to_path_buf(),
                message: format!("missing source hash for {}", entry.rel_path),
            })?;
        let dst_path = if entry.rel_path == "." {
            dst.to_path_buf()
        } else {
            dst.join(&entry.rel_path)
        };
        if &hash_file(&dst_path)? != expected {
            return Err(QuarantineError::Io {
                path: dst_path,
                message: "copied file content does not match the source (hash mismatch)".into(),
            });
        }
        // The copy must also match the manifest's stored hash
        // (N5): this catches a source that changed between the
        // quarantine-time hashing and this copy.
        if let Some(stored) = &entry.sha256 {
            if hex_encode(expected) != *stored {
                return Err(QuarantineError::Io {
                    path: dst_path,
                    message: "copied file content does not match the manifest hash".into(),
                });
            }
        }
    }
    Ok(())
}

struct MoveOutcome {
    cross_volume: bool,
    hardlinks_broken: bool,
}

/// Phase transitions a cross-volume move asks the caller to persist
/// in the manifest *before* proceeding. If persisting fails, the
/// move aborts with both copies intact.
enum MovePhase {
    /// Copy verified byte-for-byte; source deletion not started.
    Verified { hardlinks_broken: bool },
    /// Source deletion is about to start and may be partial after
    /// a crash: from here the verified copy is authoritative.
    DeletingSource,
}

/// What the caller may do with its intent manifest after a failed
/// move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FlowDisposition {
    /// Move did not happen or was safely rolled back (proven
    /// content-identical duplicate): caller removes/reverts intent.
    Clean,
    /// A partial/complete copy may exist and identity is unproven:
    /// leave the manifest phase for recovery to resolve.
    Leave,
    /// Source changed during copy: both copies are kept on purpose;
    /// caller activates/reverts so the kept copy stays undoable.
    KeepBoth,
}

/// Error plus its disposition.
struct FlowError {
    err: QuarantineError,
    disposition: FlowDisposition,
}

impl FlowError {
    fn clean(err: QuarantineError) -> FlowError {
        FlowError {
            err,
            disposition: FlowDisposition::Clean,
        }
    }
    fn leave(err: QuarantineError) -> FlowError {
        FlowError {
            err,
            disposition: FlowDisposition::Leave,
        }
    }
    fn keep_both(err: QuarantineError) -> FlowError {
        FlowError {
            err,
            disposition: FlowDisposition::KeepBoth,
        }
    }
}

/// Bytes a cross-volume copy will actually need at the destination:
/// per-file apparent size rounded up to a 4 KiB allocation unit
/// (a sparse source still writes every byte), plus per-entry
/// metadata overhead and room for the manifest, plus margin.
/// Apparent bytes alone underestimate many-small-files trees (M1).
fn required_bytes(entries: &[ManifestEntry]) -> u64 {
    const UNIT: u64 = 4096;
    let mut total: u64 = 0;
    for entry in entries {
        let data = match entry.kind {
            EntryKind::File if entry.size > 0 => entry.size.saturating_add(UNIT - 1) / UNIT * UNIT,
            _ => 0,
        };
        total = total.saturating_add(data).saturating_add(UNIT);
    }
    // Manifest JSON (~512 B/entry) + margin (1 MiB or 1%).
    total = total.saturating_add((entries.len() as u64).saturating_mul(512));
    let margin = (total / 100).max(1024 * 1024);
    total.saturating_add(margin)
}

/// Re-inventory + re-hash the source after copying: it must be
/// exactly what was copied (entries, sizes, link targets, mtimes,
/// content hashes). Any change means the copy is a stale snapshot
/// and deleting the source would lose the new data (finding H5).
fn source_unchanged(
    src: &Path,
    entries: &[ManifestEntry],
    before: &[ManifestEntry],
    hashes: &HashMap<String, [u8; 32]>,
) -> bool {
    let Ok(now) = inventory(src) else {
        return false;
    };
    if !entries_match(entries, &now.entries) {
        return false;
    }
    let before_by_rel: HashMap<&str, &ManifestEntry> =
        before.iter().map(|e| (e.rel_path.as_str(), e)).collect();
    for entry in &now.entries {
        let Some(was) = before_by_rel.get(entry.rel_path.as_str()) else {
            return false;
        };
        if was.hardlink_count != entry.hardlink_count || was.mode != entry.mode {
            return false;
        }
        if let (Some(was_mtime), Some(is)) = (was.modified_unix_nanos, entry.modified_unix_nanos) {
            if was_mtime != is {
                return false;
            }
        }
    }
    for entry in entries.iter().filter(|e| e.kind == EntryKind::File) {
        let Some(expected) = hashes.get(&entry.rel_path) else {
            return false;
        };
        let path = if entry.rel_path == "." {
            src.to_path_buf()
        } else {
            src.join(&entry.rel_path)
        };
        match hash_file(&path) {
            Ok(actual) if &actual == expected => {}
            _ => return false,
        }
    }
    true
}

/// Move `src` to `dst` (dst must not exist; dst parent must exist).
/// Same volume: no-replace rename (H1). Cross volume: free-space
/// pre-check, copy, verify (entries + SHA-256), persist `verified`,
/// re-check the source is unchanged (H5), persist
/// `deleting-source`, then delete the source — the only place an
/// original is deleted, and only after a verified copy exists.
/// Rollback deletes the copy **only** when it is proven
/// content-identical to a still-complete source (C1); otherwise
/// both copies are kept for recovery.
/// Run the caller's pre-move re-proof (P1-3). A refusal here is
/// always `Clean`: at every invocation point the source is still
/// intact and no source deletion has started, so the caller may
/// roll back the intent/copy (quarantine) or revert to active
/// (restore) without losing anything.
fn run_pre_move_check(
    src: &Path,
    entries: &[ManifestEntry],
    options: &QuarantineOptions,
    check: Option<&PreMoveCheck>,
) -> Result<(), FlowError> {
    // Store-lock mutation guard first (round 2 M2): restore has
    // no executor pre-move callback of its own, so this is what
    // revalidates the lock at restore move time (rename, copy,
    // and payload deletion points alike).
    if let Some(guard) = &options.mutation_guard {
        guard().map_err(|reason| {
            FlowError::clean(QuarantineError::Refused {
                path: src.to_path_buf(),
                reason: format!("store lock revalidation failed before move: {reason}"),
            })
        })?;
    }
    let Some(check) = check else {
        return Ok(());
    };
    let rel_paths: Vec<String> = entries.iter().map(|e| e.rel_path.clone()).collect();
    check(src, &rel_paths).map_err(|reason| {
        FlowError::clean(QuarantineError::Refused {
            path: src.to_path_buf(),
            reason: format!("pre-move re-proof failed: {reason}"),
        })
    })
}

fn move_tree(
    src: &Path,
    dst: &Path,
    entries: &[ManifestEntry],
    options: &QuarantineOptions,
    on_phase: &mut dyn FnMut(MovePhase) -> Result<(), QuarantineError>,
    pre_move_check: Option<&PreMoveCheck>,
) -> Result<MoveOutcome, FlowError> {
    let src_parent = src.parent().unwrap_or(src);
    let dst_parent = dst.parent().unwrap_or(dst);
    let same_volume = !options.force_cross_volume
        && match (volume_key(src_parent), volume_key(dst_parent)) {
            (Some(a), Some(b)) => a == b,
            _ => false, // unknown volume: copy path is the safe path
        };
    if same_volume {
        if let Some(hook) = options.hook {
            hook(HookPoint::BeforeRename, src, dst);
        }
        // Last-moment re-proof immediately before the rename
        // (P1-3): identity, sensitive/excluded contents, process
        // and owner state as they are *now*, not at scan time.
        run_pre_move_check(src, entries, options, pre_move_check)?;
        match rename_no_replace(src, dst) {
            Ok(()) => {
                return Ok(MoveOutcome {
                    cross_volume: false,
                    hardlinks_broken: false,
                })
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::CrossesDevices
                    || (cfg!(windows) && e.raw_os_error() == Some(17)) =>
            {
                // Volume detection said same, OS says otherwise
                // (EXDEV / Windows ERROR_NOT_SAME_DEVICE=17): copy
                // path below. Raw 17 on Unix is EEXIST — the
                // no-replace rename refusing an existing
                // destination — and must route to Conflict below,
                // never to the copy path.
                // The destination was not created by the failed
                // rename; if it now exists the copy will refuse.
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(FlowError::clean(QuarantineError::Conflict {
                    path: dst.to_path_buf(),
                }));
            }
            Err(e) => {
                return Err(FlowError::clean(locked_or_io(src, &e, "move")));
            }
        }
    }
    // Re-proof before copying anything (also covers the EXDEV
    // fallback from the rename path above).
    run_pre_move_check(src, entries, options, pre_move_check)?;
    // The destination must not exist for the copy path either
    // (copy_tree creates it with create_dir/create_new semantics,
    // but refuse early with a clear conflict).
    if std::fs::symlink_metadata(dst).is_ok() {
        return Err(FlowError::clean(QuarantineError::Conflict {
            path: dst.to_path_buf(),
        }));
    }
    // Snapshot the source as it is now; the manifest must describe
    // it, and the post-copy recheck compares against this.
    let before = inventory(src).map_err(FlowError::clean)?;
    if !entries_match(entries, &before.entries) {
        return Err(FlowError::clean(QuarantineError::SourceChanged {
            path: src.to_path_buf(),
        }));
    }
    // Cross-volume: refuse before copying if it cannot fit, or if
    // free space is unknown.
    let needed = required_bytes(entries);
    let available = options
        .available_bytes_override
        .or_else(|| available_bytes(dst_parent));
    match available {
        None => {
            return Err(FlowError::clean(QuarantineError::Refused {
                path: dst_parent.to_path_buf(),
                reason: "free space at the destination is unknown; \
                         refusing a cross-volume copy"
                    .into(),
            }))
        }
        Some(available) if available < needed => {
            return Err(FlowError::clean(QuarantineError::InsufficientSpace {
                needed,
                available,
            }))
        }
        Some(_) => {}
    }
    let copy = copy_tree(src, dst, entries).map_err(FlowError::leave)?;
    if let Some(hook) = options.hook {
        hook(HookPoint::AfterCopy, src, dst);
    }
    if options.fault == Some(FaultPoint::AfterCopyBeforeDelete) {
        return Err(FlowError::leave(QuarantineError::FaultInjected(
            "after-copy-before-delete",
        )));
    }
    verify_copy(dst, entries, &copy.hashes).map_err(FlowError::leave)?;
    // Persist `verified` before anything is deleted (C1).
    on_phase(MovePhase::Verified {
        hardlinks_broken: copy.hardlinks_broken,
    })
    .map_err(FlowError::leave)?;
    if options.fault == Some(FaultPoint::AfterVerifiedBeforeDelete) {
        return Err(FlowError::leave(QuarantineError::FaultInjected(
            "after-verified-before-delete",
        )));
    }
    // Source must still be exactly what we copied (H5). If it
    // changed, keep both copies and delete nothing.
    if !source_unchanged(src, entries, &before.entries, &copy.hashes) {
        return Err(FlowError::keep_both(QuarantineError::SourceChanged {
            path: src.to_path_buf(),
        }));
    }
    // Final re-proof immediately before source deletion (P1-3):
    // a process that moved in, or sensitive content that appeared,
    // during the copy must stop the deletion with both copies kept
    // (the copy is rolled back by the caller; the source is intact).
    run_pre_move_check(src, entries, options, pre_move_check)?;
    // Persist `deleting-source`: from here a crash may leave a
    // partial source, and the verified copy must never be deleted
    // by rollback or recovery (C1).
    on_phase(MovePhase::DeletingSource).map_err(FlowError::leave)?;
    if options.fault == Some(FaultPoint::AfterPartialSourceDelete) {
        // Simulate a crash mid-delete: remove one leaf (or the root
        // itself for a single-node tree), then stop.
        let leaf = entries
            .iter()
            .find(|e| e.kind == EntryKind::File && e.rel_path != ".")
            .map(|e| src.join(&e.rel_path))
            .unwrap_or_else(|| src.to_path_buf());
        let _ = delete_tree(&leaf);
        return Err(FlowError::leave(QuarantineError::FaultInjected(
            "after-partial-source-delete",
        )));
    }
    if let Err(e) = delete_tree(src) {
        // Source deletion failed (e.g. locked). Roll back the copy
        // only if the source is proven still complete and
        // content-identical; a partial source means the copy is
        // now the only complete version and must be kept (C1).
        if trees_content_equal(src, dst, entries) == TreeCompare::Equal {
            match delete_tree(dst) {
                Ok(()) => return Err(FlowError::clean(e)),
                Err(_) => return Err(FlowError::leave(e)),
            }
        }
        return Err(FlowError::leave(e));
    }
    Ok(MoveOutcome {
        cross_volume: true,
        hardlinks_broken: copy.hardlinks_broken,
    })
}

/// Read a manifest without following a symlink swapped in after
/// the caller's check (unix `O_NOFOLLOW`; other platforms rely on
/// the symlink_metadata check in `scan_manifests`).
fn read_manifest_file(path: &Path) -> Result<String, std::io::Error> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = options.open(path)?;
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    Ok(text)
}

/// Create a store subdirectory if missing; refuse if the existing
/// path is a symlink or not a directory (H2). Single-level only:
/// the parent is the canonical store root or a checked batch dir.
fn ensure_store_dir(dir: &Path) -> Result<(), QuarantineError> {
    match std::fs::symlink_metadata(dir) {
        Ok(md) if md.file_type().is_symlink() => Err(QuarantineError::Refused {
            path: dir.to_path_buf(),
            reason: "quarantine store directory is a symlink; refusing to follow it".into(),
        }),
        Ok(md) if md.is_dir() => Ok(()),
        Ok(_) => Err(QuarantineError::Refused {
            path: dir.to_path_buf(),
            reason: "quarantine store path exists and is not a directory".into(),
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            match std::fs::create_dir(dir) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    // Raced creation: re-check what appeared.
                    ensure_store_dir(dir)
                }
                Err(e) => Err(io_err(dir, &e)),
            }
        }
        Err(e) => Err(io_err(dir, &e)),
    }
}

/// Precise `may_free_zero_bytes` (M10): true only when no
/// solely-owned allocated bytes exist in the payload — every
/// allocated byte belongs to a file that still has hardlinks
/// outside the tree (in-tree link count < total link count), or
/// the tree holds no allocated bytes at all. A mixed tree (some
/// shared, some solely-owned) frees real bytes: false.
fn may_free_zero_bytes(payload: &Path, entries: &[ManifestEntry]) -> bool {
    // Count in-tree links per identity.
    let mut in_tree: HashMap<(u64, u64), u32> = HashMap::new();
    type FileLinks = (PathBuf, Option<(u64, u64)>, Option<u32>);
    let mut files: Vec<FileLinks> = Vec::new();
    for entry in entries.iter().filter(|e| e.kind == EntryKind::File) {
        let path = if entry.rel_path == "." {
            payload.to_path_buf()
        } else {
            payload.join(&entry.rel_path)
        };
        let Ok(md) = std::fs::symlink_metadata(&path) else {
            return true; // unknown: claim nothing freed
        };
        let identity = identity_key(&path, &md);
        if let Some(key) = identity {
            *in_tree.entry(key).or_default() += 1;
        }
        let links = hardlink_count(&path, &md);
        files.push((path, identity, links));
    }
    let mut counted: HashSet<(u64, u64)> = HashSet::new();
    for (path, identity, links) in files {
        let Ok(md) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        let allocated = allocated_size(&path, &md);
        if allocated == 0 {
            continue;
        }
        if let Some(key) = identity {
            if !counted.insert(key) {
                continue; // same inode already judged
            }
        }
        let total_links = links.unwrap_or(1);
        let tree_links = identity
            .and_then(|key| in_tree.get(&key).copied())
            .unwrap_or(1);
        if total_links <= tree_links {
            return false; // solely-owned allocated bytes will be freed
        }
    }
    true
}

/// Honest byte counts for deleting a payload (purge / finishing
/// an interrupted purge). A payload that verifies against its
/// manifest (or a legacy shape-only match) reports the manifest
/// sizes. A damaged payload (mismatch or unreadable content)
/// reports the bytes actually inventoried in the payload right
/// now — a shrunk/grown/partial payload must not claim the
/// manifest's recorded sizes as freed — or 0 when the damaged
/// payload cannot be inventoried at all (unknown is never
/// claimed as freed). A missing payload is 0/0.
struct PayloadPurgeMeasure {
    apparent_bytes: u64,
    allocated_bytes: u64,
    may_free_zero_bytes: bool,
    damaged: bool,
}

fn measure_payload_for_purge(payload: &Path, manifest: &Manifest) -> PayloadPurgeMeasure {
    if std::fs::symlink_metadata(payload).is_err() {
        return PayloadPurgeMeasure {
            apparent_bytes: 0,
            allocated_bytes: 0,
            may_free_zero_bytes: true,
            damaged: false,
        };
    }
    match verify_tree(payload, &manifest.entries) {
        TreeVerify::Verified | TreeVerify::ShapeOnly => PayloadPurgeMeasure {
            apparent_bytes: manifest.apparent_bytes,
            allocated_bytes: manifest.allocated_bytes,
            may_free_zero_bytes: may_free_zero_bytes(payload, &manifest.entries),
            damaged: false,
        },
        TreeVerify::Mismatch | TreeVerify::Unknown => match inventory(payload) {
            Ok(inv) => PayloadPurgeMeasure {
                apparent_bytes: inv.apparent_bytes,
                allocated_bytes: inv.allocated_bytes,
                may_free_zero_bytes: may_free_zero_bytes(payload, &inv.entries),
                damaged: true,
            },
            Err(_) => PayloadPurgeMeasure {
                apparent_bytes: 0,
                allocated_bytes: 0,
                may_free_zero_bytes: true,
                damaged: true,
            },
        },
    }
}

/// Warning for a leftover recovery-aside record whose manifest is
/// about to be removed (successful restore / explicit purge), so
/// the recorded partial-copy location is reported to the user
/// instead of silently dropped with the manifest. `None` only
/// when there is no record, or the parent still resolves to the
/// recorded location and the aside is provably absent there. A
/// diverted/missing parent cannot prove absence — the partial
/// copy may still sit in the real folder — so the location is
/// reported as unconfirmed rather than cleared unreported.
fn aside_location_warning(manifest: &Manifest) -> Option<String> {
    let aside = manifest.recovery_aside_path.as_ref()?;
    let aside_path = PathBuf::from(aside);
    if !stored_parent_intact(&aside_path) {
        return Some(format!(
            "a partial restore destination may still be at {aside} \
             (its folder no longer resolves to the recorded location, \
             so this could not be confirmed)"
        ));
    }
    match std::fs::symlink_metadata(&aside_path) {
        Ok(_) => Some(format!(
            "partial restore destination was preserved at {aside}"
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => Some(format!(
            "a partial restore destination may still be at {aside} \
             (its presence could not be confirmed)"
        )),
    }
}

// ---------------------------------------------------------------- engine

pub struct QuarantineEngine {
    root: PathBuf,
    store: HistoryStore,
    options: QuarantineOptions,
    safety: SafetyContext,
    startup_cleanup: CleanupReport,
}

impl QuarantineEngine {
    /// Open (creating the root if needed) and run incomplete-move
    /// cleanup/recovery. Kill switch: options flag AND env
    /// `TIDYARD_NO_CLEAN`; when disabled, cleanup deletes nothing.
    pub fn open(
        root: PathBuf,
        store: HistoryStore,
        mut options: QuarantineOptions,
    ) -> Result<QuarantineEngine, QuarantineError> {
        options.retention_days = options.retention_days.clamp(1, 90);
        if env_no_clean() {
            options.reclaim_enabled = false;
        }
        if let Some(home) = &options.home_dir {
            if !home.is_absolute() {
                return Err(QuarantineError::Refused {
                    path: home.clone(),
                    reason: "home_dir option must be an absolute path".into(),
                });
            }
        }
        std::fs::create_dir_all(&root).map_err(|e| io_err(&root, &e))?;
        // The configured root itself may be a symlink (user-chosen
        // location); it is canonicalised once here. Batch/item
        // directories *inside* the store may never be symlinks.
        let root = std::fs::canonicalize(&root).map_err(|e| io_err(&root, &e))?;
        if !root.is_dir() {
            return Err(QuarantineError::Refused {
                path: root,
                reason: "quarantine root is not a directory".into(),
            });
        }
        let db_path = {
            let p = store.path().to_path_buf();
            match (p.parent(), p.file_name()) {
                (Some(parent), Some(name)) => std::fs::canonicalize(parent)
                    .map(|c| c.join(name))
                    .unwrap_or(p),
                _ => p,
            }
        };
        let home = options
            .home_dir
            .clone()
            .or_else(home_dir)
            .and_then(|h| std::fs::canonicalize(&h).ok().or(Some(h)));
        let mut engine = QuarantineEngine {
            root: root.clone(),
            store,
            options,
            safety: SafetyContext {
                root,
                db_path,
                home,
            },
            startup_cleanup: CleanupReport::default(),
        };
        engine.startup_cleanup = engine.cleanup_incomplete();
        Ok(engine)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn store(&self) -> &HistoryStore {
        &self.store
    }

    pub(crate) fn store_mut(&mut self) -> &mut HistoryStore {
        &mut self.store
    }

    /// What startup cleanup/recovery did (also audit-logged).
    pub fn startup_cleanup(&self) -> &CleanupReport {
        &self.startup_cleanup
    }

    fn now(&self) -> i64 {
        self.options.now_unix.unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0)
        })
    }

    /// Kill switch, re-checked on every call: the config flag as
    /// opened AND the env switch as it is *now* (P3: toggling
    /// `TIDYARD_NO_CLEAN` after open must stop restore/purge too).
    fn reclaim_allowed_now(&self) -> bool {
        self.options.reclaim_enabled && !env_no_clean()
    }

    /// Store-lock mutation guard (round 2 M2): refuse before a
    /// permanent deletion / cleanup if the executor's lock was
    /// lost or replaced since entry. No guard (direct test use)
    /// is a pass.
    fn check_mutation_guard(&self, path: &Path) -> Result<(), QuarantineError> {
        match &self.options.mutation_guard {
            Some(guard) => guard().map_err(|reason| QuarantineError::Refused {
                path: path.to_path_buf(),
                reason: format!("store lock revalidation failed before deletion: {reason}"),
            }),
            None => Ok(()),
        }
    }

    fn check_enabled(&mut self, action: &str, target: &str) -> Result<(), QuarantineError> {
        if self.reclaim_allowed_now() {
            Ok(())
        } else {
            let _ = self.audit(
                action,
                target,
                None,
                None,
                "refused",
                Some(serde_json::json!({"reason": "reclaim disabled (kill switch)"})),
            );
            Err(QuarantineError::Disabled)
        }
    }

    /// Prove the audit log is writable *before* the first mutation
    /// (Phase 2 review P2-9). Writes a probe row; if that fails the
    /// caller must abort with nothing moved/deleted — an unaudited
    /// mutation is never acceptable. A failure *after* a successful
    /// preflight (race) remains a warning on the completed move.
    pub(crate) fn audit_preflight(
        &mut self,
        action: &str,
        target: &str,
    ) -> Result<(), QuarantineError> {
        self.audit(
            "audit-preflight",
            target,
            None,
            None,
            "ok",
            Some(serde_json::json!({"for": action})),
        )
        .map_err(|e| QuarantineError::Io {
            path: self.store.path().to_path_buf(),
            message: format!(
                "audit log is not writable ({e}); refusing to {action}                  anything without an audit trail"
            ),
        })
    }

    fn audit(
        &mut self,
        action: &str,
        target: &str,
        verdict: Option<&str>,
        bytes: Option<i64>,
        result: &str,
        detail: Option<serde_json::Value>,
    ) -> Result<(), QuarantineError> {
        let detail_json = detail.map(|d| d.to_string());
        self.store.record_audit(
            self.now(),
            action,
            target,
            verdict,
            bytes,
            result,
            detail_json.as_deref(),
        )?;
        Ok(())
    }

    fn audit_failure(
        &mut self,
        action: &str,
        target: &str,
        verdict: Option<&str>,
        err: &QuarantineError,
    ) {
        self.audit_failure_detail(action, target, verdict, err, None)
    }

    fn audit_failure_detail(
        &mut self,
        action: &str,
        target: &str,
        verdict: Option<&str>,
        err: &QuarantineError,
        extra: Option<&serde_json::Value>,
    ) {
        if matches!(err, QuarantineError::FaultInjected(_)) {
            return; // simulated crash: no audit row, as in a real crash
        }
        let result = match err {
            QuarantineError::Refused { .. }
            | QuarantineError::Disabled
            | QuarantineError::InsufficientSpace { .. }
            | QuarantineError::Conflict { .. } => "refused",
            QuarantineError::Locked { .. } => "skipped",
            _ => "failed",
        };
        let mut detail = serde_json::json!({"kind": err.kind(), "reason": err.to_string()});
        if let (Some(extra), Some(obj)) = (extra, detail.as_object_mut()) {
            obj.insert("evidence_snapshot".to_string(), extra.clone());
        }
        let _ = self.audit(action, target, verdict, None, result, Some(detail));
    }

    // ------------------------------------------------------ manifests

    /// All valid manifests on disk + problems. Manifests are truth.
    /// Symlinked batch/item directories, a symlinked manifest file,
    /// unreadable directories, and duplicate uids are reported as
    /// problems and never acted on (findings H2/M3): following a
    /// planted symlink could redirect purge/restore outside the
    /// store.
    fn scan_manifests(&self) -> (Vec<FoundManifest>, Vec<ManifestProblem>) {
        let mut found = Vec::new();
        let mut problems = Vec::new();
        let batches = match std::fs::read_dir(&self.root) {
            Ok(r) => r,
            Err(e) => {
                problems.push(ManifestProblem {
                    path: self.root.clone(),
                    message: format!("cannot list quarantine store: {e}"),
                });
                return (found, problems);
            }
        };
        for batch in batches {
            let batch = match batch {
                Ok(b) => b,
                Err(e) => {
                    problems.push(ManifestProblem {
                        path: self.root.clone(),
                        message: format!("cannot read a store entry: {e}"),
                    });
                    continue;
                }
            };
            let batch_path = batch.path();
            // Phase 2 store lock: a regular file with exactly this
            // name is the executor's single-writer lock, not a batch.
            // A symlink/dir with this name falls through to the
            // problem reporting below and is never followed.
            if batch.file_name().to_str() == Some(STORE_LOCK_FILE)
                && std::fs::symlink_metadata(&batch_path)
                    .map(|md| md.is_file() && !md.file_type().is_symlink())
                    .unwrap_or(false)
            {
                continue;
            }
            match std::fs::symlink_metadata(&batch_path) {
                Ok(md) if md.file_type().is_symlink() => {
                    problems.push(ManifestProblem {
                        path: batch_path,
                        message: "symlinked batch directory in quarantine store; refused".into(),
                    });
                    continue;
                }
                Ok(md) if !md.is_dir() => {
                    problems.push(ManifestProblem {
                        path: batch_path,
                        message: "unexpected non-directory entry in quarantine store".into(),
                    });
                    continue;
                }
                Ok(_) => {}
                Err(e) => {
                    problems.push(ManifestProblem {
                        path: batch_path,
                        message: format!("cannot stat store entry: {e}"),
                    });
                    continue;
                }
            }
            let Some(batch_id) = batch.file_name().to_str().map(str::to_string) else {
                problems.push(ManifestProblem {
                    path: batch_path,
                    message: "batch directory name is not valid UTF-8".into(),
                });
                continue;
            };
            let items = match std::fs::read_dir(&batch_path) {
                Ok(r) => r,
                Err(e) => {
                    problems.push(ManifestProblem {
                        path: batch_path,
                        message: format!("cannot list batch directory: {e}"),
                    });
                    continue;
                }
            };
            for item in items {
                let item = match item {
                    Ok(i) => i,
                    Err(e) => {
                        problems.push(ManifestProblem {
                            path: batch_path.clone(),
                            message: format!("cannot read a batch entry: {e}"),
                        });
                        continue;
                    }
                };
                let item_dir = item.path();
                match std::fs::symlink_metadata(&item_dir) {
                    Ok(md) if md.file_type().is_symlink() => {
                        problems.push(ManifestProblem {
                            path: item_dir,
                            message: "symlinked item directory in quarantine store; refused".into(),
                        });
                        continue;
                    }
                    Ok(md) if !md.is_dir() => {
                        problems.push(ManifestProblem {
                            path: item_dir,
                            message: "unexpected non-directory entry in batch directory".into(),
                        });
                        continue;
                    }
                    Ok(_) => {}
                    Err(e) => {
                        problems.push(ManifestProblem {
                            path: item_dir,
                            message: format!("cannot stat item directory: {e}"),
                        });
                        continue;
                    }
                }
                let Some(uid) = item.file_name().to_str().map(str::to_string) else {
                    problems.push(ManifestProblem {
                        path: item_dir,
                        message: "item directory name is not valid UTF-8".into(),
                    });
                    continue;
                };
                let manifest_path = item_dir.join("manifest.json");
                match std::fs::symlink_metadata(&manifest_path) {
                    Ok(md) if md.file_type().is_symlink() => {
                        problems.push(ManifestProblem {
                            path: manifest_path,
                            message: "manifest.json is a symlink; refused".into(),
                        });
                        continue;
                    }
                    Ok(_) => {}
                    Err(e) => {
                        problems.push(ManifestProblem {
                            path: item_dir.clone(),
                            message: format!("manifest missing or unreadable: {e}"),
                        });
                        continue;
                    }
                }
                let text = match read_manifest_file(&manifest_path) {
                    Ok(t) => t,
                    Err(e) => {
                        problems.push(ManifestProblem {
                            path: item_dir.clone(),
                            message: format!("manifest missing or unreadable: {e}"),
                        });
                        continue;
                    }
                };
                let manifest: Manifest = match serde_json::from_str(&text) {
                    Ok(m) => m,
                    Err(e) => {
                        problems.push(ManifestProblem {
                            path: manifest_path.clone(),
                            message: format!("manifest is corrupt: {e}"),
                        });
                        continue;
                    }
                };
                if let Err(message) = validate_manifest(&manifest, &uid, &batch_id, &self.safety) {
                    problems.push(ManifestProblem {
                        path: manifest_path.clone(),
                        message,
                    });
                    continue;
                }
                found.push(FoundManifest { manifest, item_dir });
            }
        }
        // Duplicate uids (same uid in two batch dirs): identity is
        // ambiguous, so none of them may be acted on (M3).
        let mut uid_counts: HashMap<&str, usize> = HashMap::new();
        for f in &found {
            *uid_counts.entry(f.manifest.uid.as_str()).or_default() += 1;
        }
        let duplicated: HashSet<String> = uid_counts
            .into_iter()
            .filter(|(_, n)| *n > 1)
            .map(|(uid, _)| uid.to_string())
            .collect();
        if !duplicated.is_empty() {
            found.retain(|f| {
                if duplicated.contains(&f.manifest.uid) {
                    problems.push(ManifestProblem {
                        path: f.item_dir.clone(),
                        message: format!(
                            "duplicate quarantine uid {}; refusing to act on any copy",
                            f.manifest.uid
                        ),
                    });
                    false
                } else {
                    true
                }
            });
        }
        found.sort_by(|a, b| {
            a.manifest
                .moved_at_unix
                .cmp(&b.manifest.moved_at_unix)
                .then_with(|| a.manifest.uid.cmp(&b.manifest.uid))
        });
        (found, problems)
    }

    /// Atomically replace the manifest: exclusive no-follow temp
    /// file in the item directory (a pre-planted `manifest.json.tmp`
    /// symlink is never followed — the temp name is unique and
    /// created with `create_new` + `O_NOFOLLOW`), fsync the file,
    /// rename over the old manifest, fsync the directory (H2/M4).
    fn write_manifest(&self, found: &FoundManifest) -> Result<(), QuarantineError> {
        let path = found.manifest_path();
        // Refuse to write through a symlinked item dir or over a
        // symlinked manifest (rename would replace the link itself
        // on Unix, but on other platforms semantics vary; refuse).
        match std::fs::symlink_metadata(&found.item_dir) {
            Ok(md) if md.file_type().is_symlink() || !md.is_dir() => {
                return Err(QuarantineError::Refused {
                    path: found.item_dir.clone(),
                    reason: "quarantine item directory is a symlink or not a directory".into(),
                });
            }
            Ok(_) => {}
            Err(e) => return Err(io_err(&found.item_dir, &e)),
        }
        if let Ok(md) = std::fs::symlink_metadata(&path) {
            if md.file_type().is_symlink() {
                return Err(QuarantineError::Refused {
                    path: path.clone(),
                    reason: "manifest.json is a symlink; refusing to write through it".into(),
                });
            }
        }
        let text =
            serde_json::to_string_pretty(&found.manifest).map_err(|e| QuarantineError::Io {
                path: path.clone(),
                message: format!("cannot serialise manifest: {e}"),
            })?;
        static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp = found
            .item_dir
            .join(format!("manifest.json.tmp-{}-{n}", std::process::id()));
        let write_tmp = |tmp: &Path| -> Result<(), QuarantineError> {
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.custom_flags(libc::O_NOFOLLOW);
            }
            let mut file = options.open(tmp).map_err(|e| io_err(tmp, &e))?;
            file.write_all(text.as_bytes())
                .map_err(|e| io_err(tmp, &e))?;
            file.sync_all().map_err(|e| io_err(tmp, &e))?;
            Ok(())
        };
        if let Err(e) = write_tmp(&tmp) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        if let Err(e) = std::fs::rename(&tmp, &path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(io_err(&path, &e));
        }
        sync_dir(&found.item_dir)
    }

    fn mirror_row(&mut self, found: &FoundManifest, status: &str) -> Result<(), QuarantineError> {
        let m = &found.manifest;
        let manifest_json = serde_json::to_string(m).unwrap_or_else(|_| "{}".into());
        self.store.upsert_quarantine_row(
            &m.uid,
            m.moved_at_unix,
            &m.original_path,
            &found.payload_path().to_string_lossy(),
            &manifest_json,
            Some(m.expires_at_unix),
            status,
        )?;
        Ok(())
    }

    fn find(&self, uid: &str) -> Result<FoundManifest, QuarantineError> {
        let (found, problems) = self.scan_manifests();
        for f in found {
            if f.manifest.uid == uid {
                return Ok(f);
            }
        }
        for p in &problems {
            if p.path
                .components()
                .any(|c| c.as_os_str().to_string_lossy() == uid)
            {
                return Err(QuarantineError::CorruptManifest {
                    path: p.path.clone(),
                    message: p.message.clone(),
                });
            }
        }
        Err(QuarantineError::NotFound {
            uid: uid.to_string(),
        })
    }

    // ----------------------------------------------------------- list

    /// Active quarantined items + problems (corrupt/incomplete
    /// manifests are reported, never silently hidden). Each active
    /// item's payload shape and stored SHA-256 hashes are verified
    /// and flagged in `payload_status` (`verified` / `unverified`
    /// legacy / `damaged`) (N5). Read-only: available even when
    /// the kill switch is off.
    pub fn list(&self) -> ListOutcome {
        let (found, mut problems) = self.scan_manifests();
        let mut items = Vec::new();
        for f in found {
            if f.manifest.status == ManifestStatus::Active {
                if std::fs::symlink_metadata(f.payload_path()).is_err() {
                    problems.push(ManifestProblem {
                        path: f.manifest_path(),
                        message: format!(
                            "active item {} has a missing payload; undo is not possible",
                            f.manifest.uid
                        ),
                    });
                } else {
                    let verify = verify_tree(&f.payload_path(), &f.manifest.entries);
                    let mut item = f.to_item();
                    item.payload_status = payload_status_label(verify).to_string();
                    if verify == TreeVerify::Mismatch || verify == TreeVerify::Unknown {
                        problems.push(ManifestProblem {
                            path: f.manifest_path(),
                            message: format!(
                                "active item {} payload is damaged (does not match \
                                 its manifest); restore will refuse it, purge still works",
                                f.manifest.uid
                            ),
                        });
                    }
                    items.push(item);
                }
            } else {
                problems.push(ManifestProblem {
                    path: f.manifest_path(),
                    message: format!(
                        "item {} is in '{}' state (interrupted operation); \
                         cleanup runs at engine open",
                        f.manifest.uid,
                        f.manifest.status.label()
                    ),
                });
            }
        }
        ListOutcome { items, problems }
    }

    /// Total apparent bytes held in active quarantine.
    #[cfg_attr(not(feature = "test-seams"), allow(dead_code))] // test-seams surface (M3)
    pub fn total_bytes(&self) -> u64 {
        self.list()
            .items
            .iter()
            .fold(0u64, |acc, i| acc.saturating_add(i.apparent_bytes))
    }

    // ----------------------------------------------------- quarantine

    pub fn quarantine_item(
        &mut self,
        request: &QuarantineRequest,
    ) -> Result<QuarantinedItem, QuarantineError> {
        let target = request.path.to_string_lossy().into_owned();
        let verdict = if request.verdict.is_empty() {
            None
        } else {
            Some(request.verdict.as_str())
        };
        self.check_enabled("quarantine", &target)?;
        if let Err(e) = self.audit_preflight("quarantine", &target) {
            self.audit_failure_detail(
                "quarantine",
                &target,
                verdict,
                &e,
                request.audit_detail.as_ref(),
            );
            return Err(e);
        }
        match self.quarantine_inner(request) {
            Ok(mut item) => {
                // The move already happened and the manifest is
                // truth: an audit failure is a warning, never a
                // reported operation failure (M2).
                if let Err(e) = self.audit(
                    "quarantine",
                    &item.original_path.to_string_lossy(),
                    verdict,
                    None, // quarantine frees nothing yet; purge does
                    "ok",
                    Some({
                        let mut detail = serde_json::json!({
                            "uid": item.uid, "batch_id": item.batch_id,
                            "apparent_bytes": item.apparent_bytes,
                            "bytes_kind": "apparent",
                            "item_id": item.item_id, "category": item.category,
                            "allocated_bytes": item.allocated_bytes,
                            "cross_volume": item.cross_volume,
                            "expires_at_unix": item.expires_at_unix,
                        });
                        if let (Some(extra), Some(obj)) =
                            (&request.audit_detail, detail.as_object_mut())
                        {
                            obj.insert("evidence_snapshot".to_string(), extra.clone());
                        }
                        detail
                    }),
                ) {
                    item.warnings.push(format!("audit log write failed: {e}"));
                }
                Ok(item)
            }
            Err(e) => {
                self.audit_failure_detail(
                    "quarantine",
                    &target,
                    verdict,
                    &e,
                    request.audit_detail.as_ref(),
                );
                Err(e)
            }
        }
    }

    fn quarantine_inner(
        &mut self,
        request: &QuarantineRequest,
    ) -> Result<QuarantinedItem, QuarantineError> {
        let source = normalise_source(&request.path)?;
        if let Some(reason) = path_safety_reason(&source, &self.safety) {
            return Err(QuarantineError::Refused {
                path: source,
                reason,
            });
        }
        // Must exist as file/dir/symlink (dangling symlink counts).
        let md = std::fs::symlink_metadata(&source).map_err(|e| QuarantineError::Refused {
            path: source.clone(),
            reason: format!("item does not exist or cannot be stat'ed: {e}"),
        })?;
        let ft = md.file_type();
        if !ft.is_file() && !ft.is_dir() && !ft.is_symlink() {
            return Err(QuarantineError::Refused {
                path: source.clone(),
                reason: "not a regular file, directory, or symlink".into(),
            });
        }
        let mut inv = inventory(&source)?;
        // Record per-file SHA-256 in the manifest (schema v2, N5)
        // before anything moves; unreadable/changing source
        // refuses here with the source intact.
        fill_entry_hashes(&source, &mut inv.entries)?;
        let now = self.now();
        let batch_id = match &request.batch_id {
            Some(b) if valid_token(b) => b.clone(),
            Some(b) => {
                return Err(QuarantineError::Refused {
                    path: source.clone(),
                    reason: format!("invalid batch id {b:?}"),
                })
            }
            None => new_token("b", now),
        };
        // Batch directory: create if needed, refuse a symlinked one
        // (a planted link must not redirect the store, H2).
        let batch_dir = self.root.join(&batch_id);
        ensure_store_dir(&batch_dir)?;
        // Allocate a fresh item directory (create_dir only: an
        // existing path — symlink or not — is never reused).
        let (uid, item_dir) = loop {
            let uid = new_token("q", now);
            let dir = batch_dir.join(&uid);
            match std::fs::create_dir(&dir) {
                Ok(()) => break (uid, dir),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(io_err(&dir, &e)),
            }
        };
        let mut found = FoundManifest {
            manifest: Manifest {
                schema_version: MANIFEST_SCHEMA_VERSION,
                uid: uid.clone(),
                batch_id: batch_id.clone(),
                item_id: request.item_id.clone(),
                category: request.category.clone(),
                verdict: request.verdict.clone(),
                original_path: source.to_string_lossy().into_owned(),
                moved_at_unix: now,
                expires_at_unix: now
                    .saturating_add((self.options.retention_days as i64).saturating_mul(DAY_SECS)),
                status: ManifestStatus::Incomplete,
                apparent_bytes: inv.apparent_bytes,
                allocated_bytes: inv.allocated_bytes,
                file_count: inv.file_count,
                dir_count: inv.dir_count,
                symlink_count: inv.symlink_count,
                hardlink_files: inv.hardlink_files,
                hardlinks_broken: false,
                cross_volume: false,
                restore_destination: None,
                recovery_aside_path: None,
                entries: inv.entries,
            },
            item_dir,
        };
        // The manifest we are about to persist must pass the same
        // validation every later read applies (original_path
        // rules, entry shapes, counts, expiry). If it would not,
        // refuse now with the source intact instead of moving the
        // item and stranding it behind a "corrupt" manifest that
        // list/restore/purge/cleanup all refuse to act on.
        if let Err(reason) = validate_manifest(&found.manifest, &uid, &batch_id, &self.safety) {
            let _ = std::fs::remove_dir(&found.item_dir);
            return Err(QuarantineError::Refused {
                path: source,
                reason: format!(
                    "this item cannot be recorded safely in a quarantine \
                     manifest ({reason}); refusing before moving anything"
                ),
            });
        }
        // Intent manifest before touching the source.
        self.write_manifest(&found)?;
        let payload = found.payload_path();
        let options = self.options.clone();
        let entries = found.manifest.entries.clone();
        let outcome = {
            let engine = &*self;
            let mut on_phase = |phase: MovePhase| -> Result<(), QuarantineError> {
                match phase {
                    MovePhase::Verified { hardlinks_broken } => {
                        found.manifest.status = ManifestStatus::Verified;
                        found.manifest.cross_volume = true;
                        found.manifest.hardlinks_broken = hardlinks_broken;
                    }
                    MovePhase::DeletingSource => {
                        found.manifest.status = ManifestStatus::DeletingSource;
                    }
                }
                engine.write_manifest(&found)
            };
            move_tree(
                &source,
                &payload,
                &entries,
                &options,
                &mut on_phase,
                request.pre_move_check.as_ref(),
            )
        };
        let outcome = match outcome {
            Ok(o) => o,
            Err(flow) => {
                match flow.disposition {
                    FlowDisposition::Clean => {
                        let _ = delete_tree(&found.item_dir);
                    }
                    FlowDisposition::Leave => {
                        // Manifest phase on disk explains the state;
                        // recovery resolves it without deleting the
                        // verified copy.
                    }
                    FlowDisposition::KeepBoth => {
                        // Source changed mid-copy: the verified copy
                        // is kept as a normal active item (undoable
                        // via keep-both restore), the changed source
                        // stays where it is. Nothing deleted.
                        found.manifest.status = ManifestStatus::Active;
                        found.manifest.cross_volume = true;
                        let _ = self.write_manifest(&found);
                        let _ = self.mirror_row(&found, "active");
                    }
                }
                return Err(flow.err);
            }
        };
        if self.options.fault == Some(FaultPoint::AfterMoveBeforeActivate) {
            return Err(QuarantineError::FaultInjected("after-move-before-activate"));
        }
        // Verify the payload matches the manifest (shape + stored
        // hashes, N5) before activating.
        if verify_tree(&payload, &found.manifest.entries) != TreeVerify::Verified {
            return Err(QuarantineError::Io {
                path: payload,
                message: "quarantined payload does not match the manifest; \
                          left in its current phase for recovery"
                    .into(),
            });
        }
        found.manifest.status = ManifestStatus::Active;
        found.manifest.cross_volume = outcome.cross_volume;
        found.manifest.hardlinks_broken = outcome.hardlinks_broken;
        self.write_manifest(&found)?;
        // DB mirror; manifest on disk is truth if this fails (M2).
        let mut item = found.to_item();
        item.payload_status = "verified".to_string();
        if let Err(e) = self.mirror_row(&found, "active") {
            item.warnings
                .push(format!("database mirror write failed: {e}"));
        }
        Ok(item)
    }

    /// Quarantine a batch: per-item failures skip, never abort.
    #[cfg_attr(not(feature = "test-seams"), allow(dead_code))] // test-seams surface (M3)
    pub fn quarantine_batch(&mut self, requests: &[QuarantineRequest]) -> BatchOutcome {
        let batch_id = new_token("b", self.now());
        let mut outcome = BatchOutcome::default();
        for request in requests {
            let mut request = request.clone();
            if request.batch_id.is_none() {
                request.batch_id = Some(batch_id.clone());
            }
            match self.quarantine_item(&request) {
                Ok(item) => outcome.quarantined.push(item),
                Err(e) => outcome.skipped.push(ItemFailure {
                    target: request.path.to_string_lossy().into_owned(),
                    kind: e.kind().to_string(),
                    reason: e.to_string(),
                }),
            }
        }
        outcome
    }

    // -------------------------------------------------------- restore

    pub fn restore(
        &mut self,
        uid: &str,
        options: RestoreOptions,
    ) -> Result<RestoredItem, QuarantineError> {
        self.check_enabled("restore", uid)?;
        if let Err(e) = self.audit_preflight("restore", uid) {
            self.audit_failure("restore", uid, None, &e);
            return Err(e);
        }
        match self.restore_inner(uid, options) {
            Ok(mut restored) => {
                if let Err(e) = self.audit(
                    "restore",
                    &restored.restored_to.to_string_lossy(),
                    None,
                    None,
                    "ok",
                    Some(serde_json::json!({"uid": uid,
                        "apparent_bytes": restored.apparent_bytes,
                        "bytes_kind": "apparent",
                        "kept_both": restored.kept_both,
                        "original_path": restored.original_path.to_string_lossy(),
                        "restored_to": restored.restored_to.to_string_lossy(),
                        "hardlinks_broken": restored.hardlinks_broken})),
                ) {
                    restored
                        .warnings
                        .push(format!("audit log write failed: {e}"));
                }
                Ok(restored)
            }
            Err(e) => {
                self.audit_failure("restore", uid, None, &e);
                Err(e)
            }
        }
    }

    fn restore_inner(
        &mut self,
        uid: &str,
        options: RestoreOptions,
    ) -> Result<RestoredItem, QuarantineError> {
        let mut found = self.find(uid)?;
        if found.manifest.status != ManifestStatus::Active {
            return Err(QuarantineError::Refused {
                path: found.manifest_path(),
                reason: format!(
                    "item is in '{}' state, not active",
                    found.manifest.status.label()
                ),
            });
        }
        let original = PathBuf::from(&found.manifest.original_path);
        if let Some(reason) = path_safety_reason(&original, &self.safety) {
            return Err(QuarantineError::Refused {
                path: original,
                reason,
            });
        }
        let parent = original.parent().ok_or_else(|| QuarantineError::Refused {
            path: original.clone(),
            reason: "original path has no parent".into(),
        })?;
        // Payload must exist before we create anything (M5 order).
        let payload = found.payload_path();
        if std::fs::symlink_metadata(&payload).is_err() {
            return Err(QuarantineError::Io {
                path: payload,
                message: "quarantined payload is missing; cannot restore".into(),
            });
        }
        // Verify payload content against the stored hashes before
        // moving anything (N5): a damaged payload is refused and
        // kept quarantined (purge still works), never restored and
        // finalised as if it were the original. Legacy v1
        // manifests have no hashes: restore proceeds unverified
        // and says so.
        let content_verified = match verify_tree(&payload, &found.manifest.entries) {
            TreeVerify::Verified => true,
            TreeVerify::ShapeOnly => false,
            TreeVerify::Mismatch | TreeVerify::Unknown => {
                return Err(QuarantineError::Refused {
                    path: payload,
                    reason: "quarantined payload is damaged (does not match its \
                             manifest hashes); refusing to restore it"
                        .into(),
                });
            }
        };
        // Destination must not exist (dangling symlink counts).
        // Checked before creating a missing parent chain.
        let dest = if std::fs::symlink_metadata(&original).is_ok() {
            match options.on_conflict {
                OnConflict::Refuse => return Err(QuarantineError::Conflict { path: original }),
                OnConflict::RenameKeepBoth => {
                    let name = original
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let short: String = uid.chars().take(12).collect();
                    let mut candidate = parent.join(format!("{name}.tidyard-restored-{short}"));
                    let mut n = 2;
                    while std::fs::symlink_metadata(&candidate).is_ok() {
                        candidate = parent.join(format!("{name}.tidyard-restored-{short}-{n}"));
                        n += 1;
                    }
                    candidate
                }
            }
        } else {
            original.clone()
        };
        if let Some(reason) = path_safety_reason(&dest, &self.safety) {
            return Err(QuarantineError::Refused { path: dest, reason });
        }
        // A leftover aside record dies with the manifest on a
        // successful restore: capture its location warning first
        // (before any parent recreation can make an unconfirmed
        // location look provably absent) and report it on
        // success — never clear it unreported.
        let prior_aside = found.manifest.recovery_aside_path.clone();
        let aside_warning = aside_location_warning(&found.manifest);
        // Parent handling. The stored original_path has a canonical
        // parent. If that parent now resolves elsewhere (symlink
        // swapped in since quarantine) — or cannot be resolved at
        // all — refuse rather than restore into a new place (M5).
        // A missing chain is recreated one level at a time with
        // each existing ancestor checked first, so nothing is ever
        // created inside a symlink-diverted target (N4).
        match std::fs::symlink_metadata(parent) {
            Ok(_) => {
                if !parent.is_dir() {
                    return Err(QuarantineError::Refused {
                        path: original.clone(),
                        reason: "the original parent is not a directory".into(),
                    });
                }
                if !stored_parent_intact(&original) {
                    return Err(QuarantineError::Refused {
                        path: original.clone(),
                        reason: "the original folder now points somewhere else \
                                 (symlink changed since quarantine)"
                            .into(),
                    });
                }
            }
            Err(_) => {
                if !options.create_parent {
                    return Err(QuarantineError::Refused {
                        path: original.clone(),
                        reason: "the original folder no longer exists".into(),
                    });
                }
                create_parent_chain(parent)?;
            }
        }
        // Persist restoring + the exact destination before moving
        // (C3): recovery resolves this destination, including the
        // keep-both name, never a re-derived guess.
        found.manifest.status = ManifestStatus::Restoring;
        found.manifest.restore_destination = Some(dest.to_string_lossy().into_owned());
        // Any leftover recovery_aside_path stays recorded through
        // the restore: a crash here must not lose the partial
        // copy's location before cleanup can report it.
        self.write_manifest(&found)?;
        if self.options.fault == Some(FaultPoint::AfterRestoreIntentBeforeMove) {
            return Err(QuarantineError::FaultInjected(
                "after-restore-intent-before-move",
            ));
        }
        let apparent = found.manifest.apparent_bytes;
        let entries = found.manifest.entries.clone();
        let engine_options = self.options.clone();
        let outcome = {
            let engine = &*self;
            let mut on_phase = |phase: MovePhase| -> Result<(), QuarantineError> {
                match phase {
                    MovePhase::Verified { hardlinks_broken } => {
                        found.manifest.status = ManifestStatus::RestoreVerified;
                        found.manifest.hardlinks_broken |= hardlinks_broken;
                    }
                    MovePhase::DeletingSource => {
                        found.manifest.status = ManifestStatus::RestoreDeletingPayload;
                    }
                }
                engine.write_manifest(&found)
            };
            // Kill-switch recheck at move time (P3): env toggled
            // during the restore must stop the payload deletion.
            let kill_switch_check: PreMoveCheck = Arc::new(|_src, _entries| {
                if env_no_clean() {
                    Err("cleaning was turned off (TIDYARD_NO_CLEAN) during restore".to_string())
                } else {
                    Ok(())
                }
            });
            move_tree(
                &payload,
                &dest,
                &entries,
                &engine_options,
                &mut on_phase,
                Some(&kill_switch_check),
            )
        };
        let outcome = match outcome {
            Ok(o) => o,
            Err(flow) => {
                match flow.disposition {
                    FlowDisposition::Clean | FlowDisposition::KeepBoth => {
                        // Payload is whole in quarantine again
                        // (Clean: move never happened / rolled back
                        // with proof; KeepBoth: destination copy is
                        // kept beside it, payload stays undoable).
                        found.manifest.status = ManifestStatus::Active;
                        found.manifest.restore_destination = None;
                        found.manifest.recovery_aside_path = prior_aside;
                        let _ = self.write_manifest(&found);
                    }
                    FlowDisposition::Leave => {}
                }
                return Err(flow.err);
            }
        };
        // Verify restored tree matches the manifest (shape +
        // stored hashes, N5). On mismatch, leave the persisted
        // phase for recovery; never finalise a failed verify as
        // success (H6).
        match verify_tree(&dest, &found.manifest.entries) {
            TreeVerify::Verified | TreeVerify::ShapeOnly => {}
            TreeVerify::Mismatch | TreeVerify::Unknown => {
                return Err(QuarantineError::Io {
                    path: dest,
                    message: "restored tree does not match the manifest; \
                              left in its current phase for recovery"
                        .into(),
                });
            }
        }
        let mut warnings = Vec::new();
        if let Some(warning) = aside_warning {
            warnings.push(warning);
        }
        if !content_verified {
            warnings.push(
                "restored content could not be verified against stored hashes \
                 (legacy manifest without hashes)"
                    .to_string(),
            );
        }
        if let Err(e) = self.mirror_row(&found, "restored") {
            warnings.push(format!("database mirror write failed: {e}"));
        }
        if let Err(e) = delete_tree(&found.item_dir) {
            warnings.push(format!(
                "could not remove quarantine manifest after restore: {e}"
            ));
        }
        Ok(RestoredItem {
            uid: uid.to_string(),
            kept_both: dest != original,
            original_path: original,
            restored_to: dest,
            apparent_bytes: apparent,
            hardlinks_broken: found.manifest.hardlinks_broken || outcome.hardlinks_broken,
            content_verified,
            warnings,
        })
    }

    // ---------------------------------------------------------- purge

    /// Explicit "delete now" for one active item.
    pub fn purge(&mut self, uid: &str) -> Result<PurgedItem, QuarantineError> {
        self.check_enabled("purge", uid)?;
        if let Err(e) = self.audit_preflight("purge", uid) {
            self.audit_failure("purge", uid, None, &e);
            return Err(e);
        }
        match self.purge_inner(uid) {
            Ok(mut purged) => {
                if let Err(e) = self.audit(
                    "purge",
                    &purged.original_path.to_string_lossy(),
                    None,
                    Some(audit_bytes(purged.apparent_bytes)),
                    "ok",
                    Some(serde_json::json!({
                        "uid": uid,
                        "apparent_bytes": purged.apparent_bytes,
                        "bytes_kind": "apparent",
                        "allocated_bytes": purged.allocated_bytes,
                        "may_free_zero_bytes": purged.may_free_zero_bytes,
                        "payload_missing": purged.payload_missing,
                        "payload_damaged": purged.payload_damaged,
                    })),
                ) {
                    purged.warnings.push(format!("audit log write failed: {e}"));
                }
                Ok(purged)
            }
            Err(e) => {
                self.audit_failure("purge", uid, None, &e);
                Err(e)
            }
        }
    }

    fn purge_inner(&mut self, uid: &str) -> Result<PurgedItem, QuarantineError> {
        let mut found = self.find(uid)?;
        if found.manifest.status != ManifestStatus::Active {
            return Err(QuarantineError::Refused {
                path: found.manifest_path(),
                reason: format!(
                    "item is in '{}' state, not active; incomplete items are \
                     handled by cleanup, never purged blindly",
                    found.manifest.status.label()
                ),
            });
        }
        let payload = found.payload_path();
        // Missing payload (N5): nothing exists to delete, so the
        // report must not claim the manifest's recorded bytes as
        // freed. Damaged payload: report the actual inventoried
        // bytes (or 0 when uninventoriable), never the manifest
        // sizes. The manifest record is still removed (explicit
        // purge / expiry), with warnings saying what happened.
        let payload_missing = std::fs::symlink_metadata(&payload).is_err();
        let measure = measure_payload_for_purge(&payload, &found.manifest);
        let mut warnings = Vec::new();
        if payload_missing {
            warnings.push(
                "payload was already missing; nothing was deleted and no bytes were freed"
                    .to_string(),
            );
        } else if measure.damaged {
            warnings.push(
                "payload was damaged (did not match its manifest); deleted as requested"
                    .to_string(),
            );
        }
        // A leftover aside record dies with this manifest: report
        // its location instead of clearing it unreported.
        if let Some(warning) = aside_location_warning(&found.manifest) {
            warnings.push(warning);
        }
        // Kill-switch recheck immediately before the permanent
        // deletion (P3), not just at entry.
        if !self.reclaim_allowed_now() {
            return Err(QuarantineError::Disabled);
        }
        if let Some(hook) = self.options.hook {
            hook(HookPoint::BeforePurgeDelete, &payload, &found.item_dir);
        }
        // Store-lock revalidation immediately before the
        // permanent deletion (round 2 M2), not only at executor
        // entry: a lock replaced while measuring must stop the
        // purge with the payload intact and still active.
        self.check_mutation_guard(&payload)?;
        found.manifest.status = ManifestStatus::Purging;
        self.write_manifest(&found)?;
        // And again after persisting `purging`, right before the
        // delete itself; on failure revert to active so cleanup
        // does not finalise a purge the lock no longer covers.
        if let Err(e) = self.check_mutation_guard(&payload) {
            found.manifest.status = ManifestStatus::Active;
            let _ = self.write_manifest(&found);
            return Err(e);
        }
        delete_tree(&payload)?;
        if let Err(e) = self.mirror_row(&found, "purged") {
            warnings.push(format!("database mirror write failed: {e}"));
        }
        if let Err(e) = delete_tree(&found.item_dir) {
            warnings.push(format!(
                "could not remove quarantine manifest after purge: {e}"
            ));
        }
        Ok(PurgedItem {
            uid: uid.to_string(),
            original_path: PathBuf::from(&found.manifest.original_path),
            apparent_bytes: measure.apparent_bytes,
            allocated_bytes: measure.allocated_bytes,
            may_free_zero_bytes: measure.may_free_zero_bytes,
            payload_missing,
            payload_damaged: measure.damaged,
            warnings,
        })
    }

    /// Purge only expired active items. Unexpired/incomplete items
    /// are never touched. Per-item failures and store problems are
    /// collected and surfaced (M3).
    pub fn purge_expired(&mut self, now_unix: i64) -> Result<PurgeOutcome, QuarantineError> {
        self.check_enabled("purge-expired", "quarantine")?;
        self.audit_preflight("purge-expired", "quarantine")?;
        let (found, problems) = self.scan_manifests();
        let expired: Vec<String> = found
            .iter()
            .filter(|f| {
                f.manifest.status == ManifestStatus::Active
                    && f.manifest.expires_at_unix <= now_unix
            })
            .map(|f| f.manifest.uid.clone())
            .collect();
        let mut outcome = PurgeOutcome {
            problems,
            ..PurgeOutcome::default()
        };
        for uid in expired {
            match self.purge(&uid) {
                Ok(p) => outcome.purged.push(p),
                Err(e) => outcome.failures.push(ItemFailure {
                    target: uid,
                    kind: e.kind().to_string(),
                    reason: e.to_string(),
                }),
            }
        }
        Ok(outcome)
    }

    // ------------------------------------------------- rebuild/cleanup

    /// Rebuild DB mirror rows from manifests (DB-loss recovery).
    /// Terminal rows (restored/purged history) are kept. This
    /// mutates the DB, so the kill switch gates it like every
    /// other mutating entry point (M9); `list` stays available.
    #[cfg_attr(not(feature = "test-seams"), allow(dead_code))] // test-seams surface (M3)
    pub fn rebuild_db(&mut self) -> Result<RebuildReport, QuarantineError> {
        self.check_enabled("rebuild-db", "quarantine")?;
        self.audit_preflight("rebuild-db", "quarantine")?;
        let (found, mut problems) = self.scan_manifests();
        let rows_removed = self.store.delete_live_quarantine_rows()?;
        let mut rows_written = 0;
        for f in &found {
            match self.mirror_row(f, f.manifest.status.label()) {
                Ok(()) => rows_written += 1,
                Err(e) => problems.push(ManifestProblem {
                    path: f.manifest_path(),
                    message: format!("could not write DB mirror row: {e}"),
                }),
            }
        }
        let mut warnings = Vec::new();
        if let Err(e) = self.audit(
            "rebuild-db",
            "quarantine",
            None,
            None,
            "ok",
            Some(serde_json::json!({
                "rows_written": rows_written, "rows_removed": rows_removed,
                "problems": problems.len(),
            })),
        ) {
            warnings.push(format!("audit log write failed: {e}"));
        }
        Ok(RebuildReport {
            rows_written,
            rows_removed,
            problems,
            warnings,
        })
    }

    /// Resolve interrupted operations. Run by `open`; safe to call
    /// again. Respects the kill switch (deletes nothing when off).
    /// See design §6 for the full state table. Core rules:
    /// existence is not identity (both-copies cases hash-compare);
    /// once source/payload deletion may have started, the verified
    /// copy is authoritative and is never deleted here; every
    /// failure (delete, manifest write, DB mirror, audit) is
    /// surfaced in the report, never swallowed (M3).
    pub fn cleanup_incomplete(&mut self) -> CleanupReport {
        let mut report = CleanupReport::default();
        if !self.reclaim_allowed_now() {
            report.skipped_reason = Some("reclaim disabled (kill switch)".into());
            return report;
        }
        // Store-lock guard (round 2 M2): cleanup deletes/renames,
        // so a lost/replaced lock skips it entirely.
        if let Err(e) = self.check_mutation_guard(&self.root.clone()) {
            report.skipped_reason = Some(format!("{e}"));
            report.problems.push(ManifestProblem {
                path: self.root.clone(),
                message: format!("startup cleanup skipped: {e}"),
            });
            return report;
        }
        let (found, problems) = self.scan_manifests();
        report.problems = problems;
        // Audit preflight before cleanup deletes/renames anything
        // (P2-9): unwritable audit ⇒ skip cleanup, surface why.
        let needs_cleanup = found
            .iter()
            .any(|f| f.manifest.status != ManifestStatus::Active);
        if needs_cleanup {
            if let Err(e) = self.audit_preflight("cleanup", "quarantine") {
                report.skipped_reason = Some(format!("{e}"));
                report.problems.push(ManifestProblem {
                    path: self.root.clone(),
                    message: format!("startup cleanup skipped: {e}"),
                });
                return report;
            }
        }
        for mut f in found {
            self.cleanup_one(&mut f, &mut report);
        }
        report
    }

    fn cleanup_problem(&self, report: &mut CleanupReport, f: &FoundManifest, message: String) {
        report.problems.push(ManifestProblem {
            path: f.manifest_path(),
            message,
        });
    }

    /// Audit from cleanup; failures surface as report problems.
    /// `apparent_bytes` is the count the detail records: the
    /// manifest size for recover/restore actions, but the actual
    /// measured payload bytes when finishing a purge (a damaged
    /// or missing payload must not claim manifest bytes).
    fn cleanup_audit(
        &mut self,
        report: &mut CleanupReport,
        f: &FoundManifest,
        action: &str,
        bytes: Option<i64>,
        detail_action: &str,
        apparent_bytes: u64,
    ) {
        let detail = serde_json::json!({
            "uid": f.manifest.uid,
            "action": detail_action,
            "apparent_bytes": apparent_bytes,
            "bytes_kind": "apparent",
        });
        if let Err(e) = self.audit(
            action,
            &f.manifest.original_path,
            None,
            bytes,
            "ok",
            Some(detail),
        ) {
            self.cleanup_problem(
                report,
                f,
                format!("audit log write failed during cleanup: {e}"),
            );
        }
    }

    fn cleanup_mirror(&mut self, report: &mut CleanupReport, f: &FoundManifest, status: &str) {
        if let Err(e) = self.mirror_row(f, status) {
            self.cleanup_problem(
                report,
                f,
                format!("database mirror write failed during cleanup: {e}"),
            );
        }
    }

    /// Promote a complete payload to `active` (undoable). The
    /// original location, whatever is there now, is left untouched.
    fn cleanup_promote(&mut self, report: &mut CleanupReport, f: &mut FoundManifest, note: &str) {
        // Report any aside an earlier crashed cleanup left; clear
        // the record only when reported or provably absent, else
        // keep it on the promoted item for a later run.
        let clear_aside = self.cleanup_report_aside(report, f);
        f.manifest.status = ManifestStatus::Active;
        f.manifest.restore_destination = None;
        if clear_aside {
            f.manifest.recovery_aside_path = None;
        }
        match self.write_manifest(f) {
            Ok(()) => {
                self.cleanup_mirror(report, f, "active");
                self.cleanup_audit(report, f, "recover", None, note, f.manifest.apparent_bytes);
                report.recovered.push(f.manifest.uid.clone());
            }
            Err(e) => self.cleanup_problem(
                report,
                f,
                format!("could not promote recovered item to active: {e}"),
            ),
        }
    }

    /// Remove an intent whose payload is a proven duplicate (or
    /// absent) while the source is intact.
    fn cleanup_drop_intent(&mut self, report: &mut CleanupReport, f: &FoundManifest, note: &str) {
        // Deleting the manifest deletes the aside record with it:
        // only drop when the aside location was reported or is
        // provably absent; otherwise keep everything.
        if !self.cleanup_report_aside(report, f) {
            return;
        }
        match delete_tree(&f.item_dir) {
            Ok(()) => {
                if let Err(e) = self.store.delete_quarantine_row(&f.manifest.uid) {
                    self.cleanup_problem(
                        report,
                        f,
                        format!("could not delete DB mirror row during cleanup: {e}"),
                    );
                }
                self.cleanup_audit(report, f, "cleanup", None, note, f.manifest.apparent_bytes);
                report.cleaned.push(f.manifest.uid.clone());
            }
            Err(e) => self.cleanup_problem(
                report,
                f,
                format!("could not remove incomplete quarantine copy: {e}"),
            ),
        }
    }

    /// Finalise a completed restore: manifest dir removed, DB row
    /// `restored`. Only called when the destination is verified.
    fn cleanup_finalize_restored(&mut self, report: &mut CleanupReport, f: &FoundManifest) {
        // Deleting the manifest deletes the aside record with it:
        // only finalise when the aside location was reported or
        // is provably absent; otherwise keep everything.
        if !self.cleanup_report_aside(report, f) {
            return;
        }
        self.cleanup_mirror(report, f, "restored");
        match delete_tree(&f.item_dir) {
            Ok(()) => {
                self.cleanup_audit(
                    report,
                    f,
                    "cleanup",
                    Some(audit_bytes(f.manifest.apparent_bytes)),
                    "finalised interrupted restore",
                    f.manifest.apparent_bytes,
                );
                report.finalized.push(f.manifest.uid.clone());
            }
            Err(e) => self.cleanup_problem(
                report,
                f,
                format!("could not remove manifest after restore: {e}"),
            ),
        }
    }

    /// Revert an interrupted restore to `active` (payload whole).
    fn cleanup_revert_restore(
        &mut self,
        report: &mut CleanupReport,
        f: &mut FoundManifest,
        note: &str,
    ) {
        // Report any recorded aside; clear the record only when
        // reported or provably absent. A diverted/missing parent
        // keeps the record on the reverted active item so a later
        // run (folder restored) still reports the location.
        let clear_aside = self.cleanup_report_aside(report, f);
        f.manifest.status = ManifestStatus::Active;
        f.manifest.restore_destination = None;
        if clear_aside {
            f.manifest.recovery_aside_path = None;
        }
        match self.write_manifest(f) {
            Ok(()) => {
                self.cleanup_mirror(report, f, "active");
                self.cleanup_audit(report, f, "cleanup", None, note, f.manifest.apparent_bytes);
                report.finalized.push(f.manifest.uid.clone());
            }
            Err(e) => self.cleanup_problem(
                report,
                f,
                format!("could not revert interrupted restore to active: {e}"),
            ),
        }
    }

    /// N2 guard: cleanup may act on the recorded original /
    /// destination (rename aside, drop intent, delete payload,
    /// finalise) only while its parent still canonicalises to
    /// exactly the stored parent. A symlinked/diverted parent
    /// means the path now points somewhere else: keep everything
    /// and report.
    fn cleanup_parent_guard(
        &self,
        report: &mut CleanupReport,
        f: &FoundManifest,
        path: &Path,
    ) -> bool {
        if stored_parent_intact(path) {
            true
        } else {
            self.cleanup_problem(
                report,
                f,
                format!(
                    "the folder containing {} no longer resolves to the recorded \
                     location (symlink changed?); everything left untouched",
                    path.display()
                ),
            );
            false
        }
    }

    /// Report a previously persisted recovery-aside location.
    /// Covers a cleanup run that renamed the partial destination
    /// aside and then crashed before reporting/reverting: the
    /// next run still tells the user where the partial copy is.
    ///
    /// Returns whether the aside record may be cleared: only
    /// when there is no record, the aside was found in its
    /// recorded (still-intact) parent and reported, or that
    /// parent is intact and the aside is provably absent there.
    /// When the parent is diverted (symlink swapped) or missing,
    /// looking up the recorded path proves nothing — the partial
    /// copy may still sit in the real folder, hidden behind the
    /// diversion — so the record must be kept (and a problem
    /// reported) until the folder is back; clearing it would
    /// lose the only pointer to the partial copy unreported.
    fn cleanup_report_aside(&self, report: &mut CleanupReport, f: &FoundManifest) -> bool {
        let Some(aside) = &f.manifest.recovery_aside_path else {
            return true;
        };
        let aside = PathBuf::from(aside);
        if !stored_parent_intact(&aside) {
            self.cleanup_problem(
                report,
                f,
                format!(
                    "a partial restore destination may still be at {} but its \
                     folder no longer resolves to the recorded location \
                     (symlink changed or folder missing); the recovery aside \
                     record was kept so the location is not lost",
                    aside.display()
                ),
            );
            return false;
        }
        match std::fs::symlink_metadata(&aside) {
            Ok(_) => {
                if !report.recovery_aside_paths.contains(&aside) {
                    self.cleanup_problem(
                        report,
                        f,
                        format!(
                            "partial restore destination was preserved at {}",
                            aside.display()
                        ),
                    );
                    report.recovery_aside_paths.push(aside);
                }
                true
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
            Err(_) => {
                self.cleanup_problem(
                    report,
                    f,
                    format!(
                        "a partial restore destination may still be at {} but \
                         its presence could not be confirmed; the recovery \
                         aside record was kept so the location is not lost",
                        aside.display()
                    ),
                );
                false
            }
        }
    }

    /// Delete the payload and finalise a restore whose
    /// destination the caller has already proven content-identical
    /// to the manifest/payload (hash comparison, never shape
    /// alone — N1). Persists `restore-deleting-payload` *before*
    /// deleting (N3), so a crash mid-delete is recovered by the
    /// payload-deletion branch, never by renaming the verified
    /// destination aside and reactivating a partial payload.
    fn cleanup_delete_payload_and_finalize(
        &mut self,
        report: &mut CleanupReport,
        f: &mut FoundManifest,
        dest: &Path,
    ) {
        // Finalising deletes the manifest (and aside record):
        // refuse while the aside location is unconfirmed.
        if !self.cleanup_report_aside(report, f) {
            return;
        }
        f.manifest.status = ManifestStatus::RestoreDeletingPayload;
        f.manifest.restore_destination = Some(dest.to_string_lossy().into_owned());
        if let Err(e) = self.write_manifest(f) {
            self.cleanup_problem(
                report,
                f,
                format!(
                    "could not persist restore-deleting-payload phase; \
                     payload kept: {e}"
                ),
            );
            return;
        }
        let payload = f.payload_path();
        if self.options.fault == Some(FaultPoint::DuringCleanupRestorePayloadDelete) {
            // Simulate a crash mid-delete: remove one leaf, stop.
            let leaf = f
                .manifest
                .entries
                .iter()
                .find(|e| e.kind == EntryKind::File && e.rel_path != ".")
                .map(|e| payload.join(&e.rel_path))
                .unwrap_or_else(|| payload.clone());
            let _ = delete_tree(&leaf);
            self.cleanup_problem(
                report,
                f,
                "fault injected during cleanup payload deletion (simulated crash)".into(),
            );
            return;
        }
        if std::fs::symlink_metadata(&payload).is_ok() {
            if let Err(e) = delete_tree(&payload) {
                self.cleanup_problem(
                    report,
                    f,
                    format!("could not delete payload after verified restore: {e}"),
                );
                return;
            }
        }
        self.cleanup_finalize_restored(report, f);
    }

    fn cleanup_one(&mut self, f: &mut FoundManifest, report: &mut CleanupReport) {
        let payload = f.payload_path();
        let original = PathBuf::from(&f.manifest.original_path);
        let payload_exists = std::fs::symlink_metadata(&payload).is_ok();
        let original_exists = std::fs::symlink_metadata(&original).is_ok();
        match f.manifest.status {
            ManifestStatus::Active => {
                if !payload_exists {
                    self.cleanup_problem(
                        report,
                        f,
                        "active item has a missing payload; left untouched".into(),
                    );
                }
                // A leftover aside record means an earlier cleanup
                // renamed a partial destination aside and crashed
                // before reporting it: report the location now,
                // then clear the record so it is reported once —
                // but only when the parent is intact and the aside
                // was reported or is provably absent. A diverted
                // or missing parent proves nothing: keep the
                // record (problem already reported) so the
                // location survives until the folder is back.
                if f.manifest.recovery_aside_path.is_some() && self.cleanup_report_aside(report, f)
                {
                    f.manifest.recovery_aside_path = None;
                    f.manifest.restore_destination = None;
                    if let Err(e) = self.write_manifest(f) {
                        self.cleanup_problem(
                            report,
                            f,
                            format!("could not clear recovery aside record: {e}"),
                        );
                    }
                }
            }
            ManifestStatus::Incomplete | ManifestStatus::Verified => {
                // Source deletion had not started (or, for legacy
                // `incomplete` manifests, is unproven): decide by
                // content identity, never by existence alone (C2).
                if !payload_exists && original_exists {
                    // Dropping the intent relies on the source
                    // being at the recorded location (N2).
                    if self.cleanup_parent_guard(report, f, &original) {
                        self.cleanup_drop_intent(
                            report,
                            f,
                            "removed intent manifest; source intact, no copy made",
                        );
                    }
                } else if payload_exists && !original_exists {
                    if tree_matches_manifest(&payload, &f.manifest.entries) {
                        let damaged = matches!(
                            verify_tree(&payload, &f.manifest.entries),
                            TreeVerify::Mismatch | TreeVerify::Unknown
                        );
                        self.cleanup_promote(report, f, "promoted completed move to active");
                        if damaged {
                            self.cleanup_problem(
                                report,
                                f,
                                "promoted payload is damaged (does not match its \
                                 manifest hashes); listed as damaged"
                                    .into(),
                            );
                        }
                    } else {
                        self.cleanup_problem(
                            report,
                            f,
                            "incomplete item with missing source and mismatched \
                             payload; left untouched"
                                .into(),
                        );
                    }
                } else if payload_exists && original_exists {
                    match trees_content_equal(&original, &payload, &f.manifest.entries) {
                        TreeCompare::Equal => {
                            // Proven duplicate: dropping the copy
                            // loses nothing — provided the source
                            // is at the recorded location (N2).
                            if self.cleanup_parent_guard(report, f, &original) {
                                self.cleanup_drop_intent(
                                    report,
                                    f,
                                    "removed duplicate copy; source content-identical",
                                );
                            }
                        }
                        TreeCompare::Differ => {
                            let payload_verify = verify_tree(&payload, &f.manifest.entries);
                            let original_verify = verify_tree(&original, &f.manifest.entries);
                            if matches!(
                                payload_verify,
                                TreeVerify::Verified | TreeVerify::ShapeOnly
                            ) && original_verify != TreeVerify::Verified
                            {
                                // Payload is the quarantined original;
                                // whatever is at the original path now
                                // is different (recreated/changed).
                                // Preserve both (C2).
                                self.cleanup_promote(
                                    report,
                                    f,
                                    "original path now holds different content; \
                                     quarantined copy preserved as active",
                                );
                                self.cleanup_problem(
                                    report,
                                    f,
                                    "original path holds different content from the \
                                     quarantined copy; both were preserved"
                                        .into(),
                                );
                            } else if (original_verify == TreeVerify::Verified
                                && matches!(
                                    payload_verify,
                                    TreeVerify::Mismatch | TreeVerify::Unknown
                                ))
                                || (original_verify == TreeVerify::ShapeOnly
                                    && !tree_matches_manifest(&payload, &f.manifest.entries))
                            {
                                // Partial/damaged copy, source proven
                                // whole (hash-verified, or legacy
                                // shape-whole with a shape-partial
                                // copy): drop copy (N2 guard first).
                                if self.cleanup_parent_guard(report, f, &original) {
                                    self.cleanup_drop_intent(
                                        report,
                                        f,
                                        "removed partial copy; source intact",
                                    );
                                }
                            } else {
                                self.cleanup_problem(
                                    report,
                                    f,
                                    "incomplete item where neither source nor payload \
                                     matches the manifest; both left untouched"
                                        .into(),
                                );
                            }
                        }
                        TreeCompare::Unknown => {
                            self.cleanup_problem(
                                report,
                                f,
                                "could not compare source and quarantined copy; \
                                 both left untouched"
                                    .into(),
                            );
                        }
                    }
                } else {
                    self.cleanup_problem(
                        report,
                        f,
                        "incomplete item with neither source nor payload present; \
                         left untouched"
                            .into(),
                    );
                }
            }
            ManifestStatus::DeletingSource => {
                // Source deletion may have started: the verified
                // payload is authoritative and is NEVER deleted
                // here (C1). Promote it; any source remains are
                // left in place for the user (they may include
                // recreated files we cannot distinguish).
                if payload_exists && tree_matches_manifest(&payload, &f.manifest.entries) {
                    let damaged = matches!(
                        verify_tree(&payload, &f.manifest.entries),
                        TreeVerify::Mismatch | TreeVerify::Unknown
                    );
                    self.cleanup_promote(
                        report,
                        f,
                        "source deletion was interrupted; verified copy \
                         promoted to active",
                    );
                    if damaged {
                        self.cleanup_problem(
                            report,
                            f,
                            "promoted payload is damaged (does not match its \
                             manifest hashes); listed as damaged"
                                .into(),
                        );
                    }
                    if original_exists {
                        self.cleanup_problem(
                            report,
                            f,
                            "source deletion was interrupted and remains were left \
                             at the original path; the quarantined copy is active \
                             (restore with keep-both to combine)"
                                .into(),
                        );
                    }
                } else {
                    self.cleanup_problem(
                        report,
                        f,
                        "interrupted source deletion with missing/mismatched \
                         payload; everything left untouched"
                            .into(),
                    );
                }
            }
            ManifestStatus::Restoring | ManifestStatus::RestoreVerified => {
                // Exact persisted destination (C3); legacy manifests
                // without one fall back to the original path.
                let dest = f
                    .manifest
                    .restore_destination
                    .as_ref()
                    .map(PathBuf::from)
                    .unwrap_or_else(|| original.clone());
                let dest_exists = std::fs::symlink_metadata(&dest).is_ok();
                if payload_exists && !dest_exists {
                    // Destination may have been renamed aside by an
                    // earlier cleanup that crashed before reporting:
                    // reverting reports the aside location, or keeps
                    // the record when the parent is diverted/missing
                    // and absence cannot be proven.
                    self.cleanup_revert_restore(
                        report,
                        f,
                        "restore had not happened; back to active",
                    );
                } else if !payload_exists && dest_exists {
                    // Verify content before finalising (H6/N5): a
                    // shape-matching but hash-mismatched destination
                    // is not a successful restore.
                    if matches!(
                        verify_tree(&dest, &f.manifest.entries),
                        TreeVerify::Verified | TreeVerify::ShapeOnly
                    ) {
                        if self.cleanup_parent_guard(report, f, &dest) {
                            // Finalise reports any aside record
                            // before deleting the manifest.
                            self.cleanup_finalize_restored(report, f);
                        }
                    } else {
                        self.cleanup_problem(
                            report,
                            f,
                            "interrupted restore destination does not match the \
                             manifest and payload is missing; left untouched"
                                .into(),
                        );
                    }
                } else if payload_exists && dest_exists {
                    match trees_content_equal(&dest, &payload, &f.manifest.entries) {
                        TreeCompare::Equal => {
                            // Copies are content-identical. Still
                            // check the destination against the
                            // manifest hashes: both copies damaged
                            // the same way is not a verified
                            // restore (N5). Then persist
                            // restore-deleting-payload before
                            // deleting the payload (N3, N2 guard).
                            if matches!(
                                verify_tree(&dest, &f.manifest.entries),
                                TreeVerify::Mismatch | TreeVerify::Unknown
                            ) {
                                self.cleanup_problem(
                                    report,
                                    f,
                                    "restore destination and payload match each other \
                                     but not the manifest hashes (damaged); both \
                                     left untouched"
                                        .into(),
                                );
                            } else if self.cleanup_parent_guard(report, f, &dest) {
                                self.cleanup_delete_payload_and_finalize(report, f, &dest);
                            }
                        }
                        TreeCompare::Differ => {
                            let dest_verify = verify_tree(&dest, &f.manifest.entries);
                            let payload_verify = verify_tree(&payload, &f.manifest.entries);
                            if dest_verify == TreeVerify::Verified {
                                // Destination is the proven original
                                // content; the payload is partial
                                // (crash mid-cleanup-delete, N3) or
                                // damaged/redundant. Finish deleting
                                // it — never rename the verified
                                // destination aside.
                                if self.cleanup_parent_guard(report, f, &dest) {
                                    self.cleanup_delete_payload_and_finalize(report, f, &dest);
                                }
                            } else if matches!(
                                payload_verify,
                                TreeVerify::Verified | TreeVerify::ShapeOnly
                            ) {
                                // Partial/different destination;
                                // payload is truth. Rename the
                                // destination aside (no-replace,
                                // persisted first), never delete it:
                                // anything put there since the crash
                                // is preserved.
                                self.cleanup_aside_and_revert(report, f, &dest);
                            } else {
                                // Payload partial/damaged and the
                                // destination is not hash-verified:
                                // identity unproven either way.
                                // Keep both; never reactivate a
                                // partial payload as if whole.
                                self.cleanup_problem(
                                    report,
                                    f,
                                    "interrupted restore with partial/damaged payload \
                                     and unverified destination; both left untouched"
                                        .into(),
                                );
                            }
                        }
                        TreeCompare::Unknown => {
                            self.cleanup_problem(
                                report,
                                f,
                                "could not compare restore destination and payload; \
                                 both left untouched"
                                    .into(),
                            );
                        }
                    }
                } else {
                    self.cleanup_problem(
                        report,
                        f,
                        "interrupted restore with neither payload nor destination \
                         present; left untouched"
                            .into(),
                    );
                }
            }
            ManifestStatus::RestoreDeletingPayload => {
                // Payload deletion may have started — but shape is
                // not identity (N1): a destination recreated with
                // same-size different content must never cause the
                // remaining original payload to be deleted. The
                // payload is deleted only when the destination is
                // proven to hold the original content:
                // - hash-verified against the manifest (v2), or
                // - legacy v1: payload already gone (nothing left
                //   to lose), or payload still complete and
                //   hash-identical to the destination.
                // Differ/unknown keeps both copies and reports.
                let dest = f
                    .manifest
                    .restore_destination
                    .as_ref()
                    .map(PathBuf::from)
                    .unwrap_or_else(|| original.clone());
                let dest_exists = std::fs::symlink_metadata(&dest).is_ok();
                let dest_verify = if dest_exists {
                    verify_tree(&dest, &f.manifest.entries)
                } else {
                    TreeVerify::Unknown
                };
                let proven = dest_exists
                    && match dest_verify {
                        TreeVerify::Verified => true,
                        TreeVerify::ShapeOnly => {
                            !payload_exists
                                || (tree_matches_manifest(&payload, &f.manifest.entries)
                                    && trees_content_equal(&dest, &payload, &f.manifest.entries)
                                        == TreeCompare::Equal)
                        }
                        TreeVerify::Mismatch | TreeVerify::Unknown => false,
                    };
                if proven {
                    if self.cleanup_parent_guard(report, f, &dest) {
                        self.cleanup_delete_payload_and_finalize(report, f, &dest);
                    }
                } else if dest_exists
                    && payload_exists
                    && tree_matches_manifest(&payload, &f.manifest.entries)
                    && tree_matches_manifest(&dest, &f.manifest.entries)
                {
                    // Both complete, same shape, content differs or
                    // unprovable: the destination was recreated or
                    // changed. Preserve both (N1).
                    self.cleanup_problem(
                        report,
                        f,
                        "restore destination content differs from the quarantined \
                         payload (possibly recreated); both copies preserved, \
                         payload NOT deleted"
                            .into(),
                    );
                } else {
                    self.cleanup_problem(
                        report,
                        f,
                        "interrupted restore (payload deletion phase) with \
                         missing/mismatched/unverified destination; everything \
                         left untouched"
                            .into(),
                    );
                }
            }
            ManifestStatus::Purging => {
                // User already asked for permanent deletion: finish.
                // Audit the bytes actually present: a missing
                // payload freed nothing (0, N5) and a damaged
                // payload reports its inventoried bytes (or 0),
                // never the manifest's recorded size.
                let payload_missing = !payload_exists;
                let measure = measure_payload_for_purge(&payload, &f.manifest);
                // Report any aside location before the manifest
                // (its only record) is removed below; the explicit
                // purge still proceeds once reported.
                let _ = self.cleanup_report_aside(report, f);
                match delete_tree(&payload) {
                    Ok(()) => {
                        self.cleanup_mirror(report, f, "purged");
                        match delete_tree(&f.item_dir) {
                            Ok(()) => {
                                self.cleanup_audit(
                                    report,
                                    f,
                                    "cleanup",
                                    Some(audit_bytes(measure.apparent_bytes)),
                                    if payload_missing {
                                        "finished interrupted purge (payload already missing)"
                                    } else if measure.damaged {
                                        "finished interrupted purge (payload damaged)"
                                    } else {
                                        "finished interrupted purge"
                                    },
                                    measure.apparent_bytes,
                                );
                                report.finalized.push(f.manifest.uid.clone());
                            }
                            Err(e) => self.cleanup_problem(
                                report,
                                f,
                                format!("could not remove manifest after purge: {e}"),
                            ),
                        }
                    }
                    Err(e) => self.cleanup_problem(
                        report,
                        f,
                        format!("could not finish interrupted purge: {e}"),
                    ),
                }
            }
        }
    }

    /// Rename a partial/different restore destination aside
    /// (persisted name, no-replace rename H1) and revert to active.
    fn cleanup_aside_and_revert(
        &mut self,
        report: &mut CleanupReport,
        f: &mut FoundManifest,
        dest: &Path,
    ) {
        // Never rename anything in a diverted parent (N2), and
        // report any aside an earlier crashed cleanup left before
        // overwriting its record with the new aside name below.
        if !self.cleanup_parent_guard(report, f, dest) {
            return;
        }
        if !self.cleanup_report_aside(report, f) {
            return;
        }
        let uid = f.manifest.uid.clone();
        let name = dest
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let parent = dest.parent().unwrap_or(dest);
        let short = &uid[..uid.len().min(12)];
        let mut aside = parent.join(format!("{name}.tidyard-partial-{short}"));
        let mut n = 2;
        while std::fs::symlink_metadata(&aside).is_ok() {
            aside = parent.join(format!("{name}.tidyard-partial-{short}-{n}"));
            n += 1;
        }
        // Persist the planned aside path before renaming, so a
        // crash here still explains where the partial went. The
        // aside name must validate as beside-the-original; for a
        // keep-both destination the name is longer than the
        // original, so validation accepts the marker anywhere
        // after the original name (see validate_manifest).
        f.manifest.recovery_aside_path = Some(aside.to_string_lossy().into_owned());
        if let Err(e) = self.write_manifest(f) {
            self.cleanup_problem(
                report,
                f,
                format!("could not persist recovery aside path: {e}"),
            );
            return;
        }
        match rename_no_replace(dest, &aside) {
            Ok(()) => {
                // Reverting reports the new aside location
                // (problem + recovery_aside_paths) and only then
                // clears its record.
                self.cleanup_revert_restore(
                    report,
                    f,
                    "partial restore destination renamed aside; back to active",
                );
            }
            Err(e) => {
                self.cleanup_problem(
                    report,
                    f,
                    format!(
                        "interrupted restore left a partial destination that \
                         could not be moved aside ({e}); left untouched"
                    ),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        // Multi-block + padding edge (1,000,000 x 'a', FIPS vector).
        assert_eq!(
            sha256_hex(&vec![b'a'; 1_000_000]),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
        // Streaming in odd chunks equals one-shot.
        let data: Vec<u8> = (0..10_000u32).map(|i| (i % 251) as u8).collect();
        let mut h = Sha256::new();
        for chunk in data.chunks(63) {
            h.update(chunk);
        }
        let streamed: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(streamed, sha256_hex(&data));
    }

    #[test]
    fn token_validation() {
        assert!(valid_token("qabc-123_X"));
        assert!(!valid_token(""));
        assert!(!valid_token("../etc"));
        assert!(!valid_token("a/b"));
        assert!(!valid_token("a b"));
    }

    #[test]
    fn system_path_detection() {
        assert!(is_system_path(Path::new("/etc/passwd")));
        assert!(is_system_path(Path::new("/usr/local/bin")));
        assert!(is_system_path(Path::new("/var/lib/docker")));
        assert!(is_system_path(Path::new("/var")));
        assert!(!is_system_path(Path::new("/var/folders/xx/T/item")));
        assert!(!is_system_path(Path::new("/home/dev/project/node_modules")));
        assert!(!is_system_path(Path::new("/tmp/item")));
        // M5 gaps.
        assert!(is_system_path(Path::new("/lib32/libc.so")));
        assert!(is_system_path(Path::new("/libx32/libc.so")));
        assert!(is_system_path(Path::new("/private/var")));
        assert!(is_system_path(Path::new("/private/var/db/dslocal")));
        assert!(!is_system_path(Path::new("/private/var/folders/xx/T/item")));
        // H4: Windows shapes on any OS.
        assert!(is_system_path(Path::new("C:/Windows/System32")));
        assert!(is_system_path(Path::new(r"C:\Windows\System32")));
        assert!(is_system_path(Path::new(r"C:\Program Files\app")));
        assert!(is_system_path(Path::new("C:/")));
        assert!(is_system_path(Path::new(
            r"\\server\share\Windows\System32"
        )));
        assert!(is_system_path(Path::new(r"\\?\C:\Windows\System32")));
        assert!(is_system_path(Path::new(
            r"\\?\Volume{12345678-1234-1234-1234-123456789abc}\Windows"
        )));
        assert!(is_system_path(Path::new(r"\\.\PhysicalDrive0")));
        assert!(!is_system_path(Path::new(
            r"C:\Users\dev\project\node_modules"
        )));
        assert!(!is_system_path(Path::new(
            r"\\server\share\Users\dev\cache"
        )));
    }

    #[test]
    fn home_ancestor_is_refused() {
        let ctx = test_ctx(); // home /home/dev
        assert!(path_safety_reason(Path::new("/home"), &ctx).is_some());
        assert!(path_safety_reason(Path::new("/home/dev"), &ctx).is_some());
        assert!(path_safety_reason(Path::new("/"), &ctx).is_some());
        assert!(path_safety_reason(Path::new("/home/dev/project"), &ctx).is_none());
    }

    #[test]
    fn entry_name_validation() {
        assert!(valid_entry_name("node_modules"));
        assert!(valid_entry_name("ünïcode-文件.txt"));
        for bad in [
            "C:",
            "C:foo",
            "a:b",
            "name:stream",
            "CON",
            "nul.txt",
            "com1",
            "trailing.",
            "trailing ",
            "a/b",
            "a\\b",
            "",
        ] {
            assert!(!valid_entry_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn required_bytes_counts_overhead() {
        let entries: Vec<ManifestEntry> = (0..100)
            .map(|i| ManifestEntry {
                rel_path: format!("f{i}"),
                kind: EntryKind::File,
                size: 1,
                link_target: None,
                hardlink_count: Some(1),
                modified_unix_nanos: None,
                mode: None,
                sha256: None,
            })
            .collect();
        // 100 apparent bytes, but allocation+overhead+margin >> 1 MiB.
        assert!(required_bytes(&entries) > 1024 * 1024 + 100 * 8192);
    }

    #[cfg(unix)]
    #[test]
    fn make_writable_never_chmods_symlink_target() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        std::fs::write(&target, b"x").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        make_writable(&link);
        let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn rename_no_replace_refuses_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        std::fs::write(&src, b"src").unwrap();
        std::fs::write(&dst, b"dst").unwrap();
        let err = rename_no_replace(&src, &dst).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists, "{err}");
        assert_eq!(std::fs::read(&dst).unwrap(), b"dst");
        assert_eq!(std::fs::read(&src).unwrap(), b"src");
        std::fs::remove_file(&dst).unwrap();
        rename_no_replace(&src, &dst).unwrap();
        assert_eq!(std::fs::read(&dst).unwrap(), b"src");
    }

    #[test]
    fn db_failure_after_mutation_is_warning_not_failure() {
        // P2-9 (supersedes M2's move-anyway): drop audit +
        // quarantine tables after open; the audit preflight must
        // refuse before anything moves. Manifest remains truth.
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let tree = home.join("cache");
        std::fs::create_dir_all(&tree).unwrap();
        std::fs::write(tree.join("x"), b"x").unwrap();
        let db = dir.path().join("history.db");
        let store = HistoryStore::open(&db).unwrap();
        let mut eng = QuarantineEngine::open(
            dir.path().join("quarantine"),
            store,
            QuarantineOptions::default().with_home_dir(home.clone()),
        )
        .unwrap();
        {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.execute_batch("DROP TABLE audit; DROP TABLE quarantine;")
                .unwrap();
        }
        let err = eng
            .quarantine_item(&QuarantineRequest::new(tree.clone()))
            .unwrap_err();
        assert!(
            err.to_string().contains("audit log is not writable"),
            "{err}"
        );
        assert!(tree.join("x").exists(), "nothing moved without audit");
        assert_eq!(eng.list().items.len(), 0, "no manifest was created");
    }

    fn test_manifest(original: &str) -> Manifest {
        Manifest {
            schema_version: MANIFEST_SCHEMA_VERSION,
            uid: "q1".into(),
            batch_id: "b1".into(),
            item_id: "fs:/x".into(),
            category: "node_modules".into(),
            verdict: "REMOVE".into(),
            original_path: original.into(),
            moved_at_unix: 100,
            expires_at_unix: 200,
            status: ManifestStatus::Active,
            apparent_bytes: 3,
            allocated_bytes: 4096,
            file_count: 1,
            dir_count: 1,
            symlink_count: 0,
            hardlink_files: 0,
            hardlinks_broken: false,
            cross_volume: false,
            restore_destination: None,
            recovery_aside_path: None,
            entries: vec![
                ManifestEntry {
                    rel_path: ".".into(),
                    kind: EntryKind::Dir,
                    size: 0,
                    link_target: None,
                    hardlink_count: None,
                    modified_unix_nanos: None,
                    mode: None,
                    sha256: None,
                },
                ManifestEntry {
                    rel_path: "a.txt".into(),
                    kind: EntryKind::File,
                    size: 3,
                    link_target: None,
                    hardlink_count: Some(1),
                    modified_unix_nanos: None,
                    mode: None,
                    sha256: Some(sha256_hex(b"abc")),
                },
            ],
        }
    }

    fn test_ctx() -> SafetyContext {
        SafetyContext {
            root: PathBuf::from("/tmp/tidyard-q"),
            db_path: PathBuf::from("/tmp/tidyard-data/history.db"),
            home: Some(PathBuf::from("/home/dev")),
        }
    }

    #[test]
    fn manifest_validation_accepts_good_and_rejects_tampered() {
        let ctx = test_ctx();
        let good = test_manifest("/home/dev/project/node_modules");
        assert!(validate_manifest(&good, "q1", "b1", &ctx).is_ok());

        // Path traversal in an entry.
        let mut m = test_manifest("/home/dev/project/node_modules");
        m.entries[1].rel_path = "../escape".into();
        assert!(validate_manifest(&m, "q1", "b1", &ctx).is_err());

        // Absolute entry path.
        let mut m = test_manifest("/home/dev/project/node_modules");
        m.entries[1].rel_path = "/etc/passwd".into();
        assert!(validate_manifest(&m, "q1", "b1", &ctx).is_err());

        // Restore target redirected into a system dir / store / home.
        for bad in ["/etc/cron.d/x", "/tmp/tidyard-q/evil", "/home/dev"] {
            let m = test_manifest(bad);
            assert!(validate_manifest(&m, "q1", "b1", &ctx).is_err(), "{bad}");
        }

        // uid/batch mismatch with directory names.
        assert!(validate_manifest(&good, "qOTHER", "b1", &ctx).is_err());
        assert!(validate_manifest(&good, "q1", "bOTHER", &ctx).is_err());

        // Count/byte inconsistency.
        let mut m = test_manifest("/home/dev/project/node_modules");
        m.apparent_bytes = 999;
        assert!(validate_manifest(&m, "q1", "b1", &ctx).is_err());

        // H4: drive-prefixed / colon entry paths.
        for bad in [
            "C:/evil",
            "C:evil",
            "a:b",
            "//server/share/x",
            "CON",
            "x/../y",
        ] {
            let mut m = test_manifest("/home/dev/project/node_modules");
            m.entries[1].rel_path = bad.into();
            assert!(validate_manifest(&m, "q1", "b1", &ctx).is_err(), "{bad}");
        }

        // Entry under a symlink entry (walk-through-link tamper).
        let mut m = test_manifest("/home/dev/project/node_modules");
        m.entries[1] = ManifestEntry {
            rel_path: "link".into(),
            kind: EntryKind::Symlink,
            size: 0,
            link_target: Some("/etc".into()),
            hardlink_count: None,
            modified_unix_nanos: None,
            mode: None,
            sha256: None,
        };
        m.entries.push(ManifestEntry {
            rel_path: "link/evil".into(),
            kind: EntryKind::File,
            size: 3,
            link_target: None,
            hardlink_count: Some(1),
            modified_unix_nanos: None,
            mode: None,
            sha256: None,
        });
        m.symlink_count = 1;
        assert!(validate_manifest(&m, "q1", "b1", &ctx).is_err());

        // Tampered restore destination outside the original parent.
        let mut m = test_manifest("/home/dev/project/node_modules");
        m.restore_destination = Some("/home/dev/evil.tidyard-restored-x".into());
        assert!(validate_manifest(&m, "q1", "b1", &ctx).is_err());
        // Legit destinations: original itself, keep-both beside it.
        let mut m = test_manifest("/home/dev/project/node_modules");
        m.restore_destination = Some("/home/dev/project/node_modules".into());
        assert!(validate_manifest(&m, "q1", "b1", &ctx).is_ok());
        m.restore_destination = Some("/home/dev/project/node_modules.tidyard-restored-q1".into());
        assert!(validate_manifest(&m, "q1", "b1", &ctx).is_ok());

        // N2: '.'/'..' components in any manifest path are
        // rejected (either separator), even when they would
        // resolve back to a safe-looking location.
        for bad in [
            "/home/dev/project/../project/node_modules",
            "/home/dev/./project/node_modules",
            "/home/dev/project/../../etc/node_modules",
        ] {
            let m = test_manifest(bad);
            assert!(validate_manifest(&m, "q1", "b1", &ctx).is_err(), "{bad}");
        }
        let mut m = test_manifest("/home/dev/project/node_modules");
        m.restore_destination =
            Some("/home/dev/project/../project/node_modules.tidyard-restored-q1".into());
        assert!(validate_manifest(&m, "q1", "b1", &ctx).is_err());
        let mut m = test_manifest("/home/dev/project/node_modules");
        m.recovery_aside_path = Some("/home/dev/project/./node_modules.tidyard-partial-q1".into());
        assert!(validate_manifest(&m, "q1", "b1", &ctx).is_err());
        assert!(has_dot_component(r"C:\Users\dev\..\evil"));
        assert!(!has_dot_component("/home/dev/.hidden/node_modules"));
        assert!(!has_dot_component("/home/dev/project/.../node_modules"));
        // Backslash is a separator only in Windows-shaped (or
        // relative) paths. In a single-slash Unix-absolute path it
        // is an ordinary filename character: a real ancestor
        // literally named `a\..\b` must validate and round-trip,
        // not strand the payload behind a "corrupt" manifest.
        assert!(!has_dot_component(r"/home/dev/a\..\b/node_modules"));
        assert!(!has_dot_component(r"/home/dev/a\.\b/node_modules"));
        let m = test_manifest(r"/home/dev/a\..\b/node_modules");
        assert!(validate_manifest(&m, "q1", "b1", &ctx).is_ok());
        for bad in [
            r"\\server\share\a\..\b",
            r"\\?\C:\Users\..\evil",
            r"\Users\..\evil",
            r"a\..\b",
            "//server/share/a\\..\\b",
        ] {
            assert!(has_dot_component(bad), "{bad}");
        }

        // N5 schema handling: v1 without hashes is readable
        // (unverified); v2 requires a well-formed hash per file.
        let mut m = test_manifest("/home/dev/project/node_modules");
        m.schema_version = 1;
        m.entries[1].sha256 = None;
        assert!(validate_manifest(&m, "q1", "b1", &ctx).is_ok(), "v1 legacy");
        let mut m = test_manifest("/home/dev/project/node_modules");
        m.entries[1].sha256 = None;
        assert!(
            validate_manifest(&m, "q1", "b1", &ctx).is_err(),
            "v2 needs hash"
        );
        let mut m = test_manifest("/home/dev/project/node_modules");
        m.entries[1].sha256 = Some("XYZ".into());
        assert!(
            validate_manifest(&m, "q1", "b1", &ctx).is_err(),
            "malformed hash"
        );
        let mut m = test_manifest("/home/dev/project/node_modules");
        m.schema_version = 3;
        assert!(
            validate_manifest(&m, "q1", "b1", &ctx).is_err(),
            "future schema"
        );

        // Audit bytes saturate instead of wrapping negative.
        assert_eq!(audit_bytes(42), 42);
        assert_eq!(audit_bytes(u64::MAX), i64::MAX);

        // Overflow: huge entry sizes saturate, never panic/wrap.
        let mut m = test_manifest("/home/dev/project/node_modules");
        m.entries[1].size = u64::MAX;
        m.entries.push(ManifestEntry {
            rel_path: "b.txt".into(),
            kind: EntryKind::File,
            size: u64::MAX,
            link_target: None,
            hardlink_count: Some(1),
            modified_unix_nanos: None,
            mode: None,
            sha256: Some(sha256_hex(b"b")),
        });
        m.file_count = 2;
        m.apparent_bytes = 3;
        assert!(validate_manifest(&m, "q1", "b1", &ctx).is_err());
    }

    #[test]
    fn locked_error_classification() {
        assert!(is_locked_error(&std::io::Error::from_raw_os_error(32)));
        assert!(is_locked_error(&std::io::Error::from_raw_os_error(33)));
        assert!(!is_locked_error(&std::io::Error::from_raw_os_error(2)));
    }
}
