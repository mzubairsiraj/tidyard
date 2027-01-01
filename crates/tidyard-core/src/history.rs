//! History store (Phase 4): SQLite snapshots of scans/plans + diffs.
//!
//! Tidyard's own database — the only file v0.1 writes besides config.
//! It records what scans saw (items, verdicts, reasons) so `tidyard
//! report` can answer "what grew since last time?". It never touches
//! user data: no deletion, no modification of scanned files.
//!
//! Location: `$TIDYARD_DATA_DIR/history.db` if set, else OS data dir —
//! Windows `%LOCALAPPDATA%\tidyard\history.db`, macOS
//! `~/Library/Application Support/tidyard/history.db`, Linux
//! `$XDG_DATA_HOME/tidyard/history.db` or `~/.local/share/tidyard/…`.
//! Hand-rolled like config paths; Windows layout validated in Phase 7.
//!
//! Failure policy: a corrupt/unwritable DB is a clear error from this
//! module; callers degrade gracefully (scan/plan still succeed with a
//! warning, `report` fails because history *is* its input).

use crate::category::Category;
use crate::config::{home_dir, OsKind};
use crate::item::{Evidence, Item, Verdict};
use crate::plan::Plan;
use rusqlite::{params, Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

/// v1: scans/items/plans + empty audit/quarantine tables.
/// v2 (v0.2 Phase 1): `quarantine.uid` (+ unique index) keys a DB row
/// to its on-disk manifest; `audit.detail_json` holds the evidence
/// snapshot / plain reason for an action.
pub const HISTORY_SCHEMA_VERSION: i64 = 2;

#[derive(Debug)]
pub enum HistoryError {
    /// Could not determine home/data directory from the environment.
    NoDataDir,
    /// DB file exists but is corrupt / not a database / newer schema.
    Corrupt { path: PathBuf, message: String },
    /// DB could not be opened/written (permissions, parent is a file, …).
    Io { path: PathBuf, message: String },
    /// Stored data could not be decoded (should not happen; clear error).
    Decode { message: String },
}

impl fmt::Display for HistoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HistoryError::NoDataDir => {
                write!(
                    f,
                    "could not determine data directory (HOME/USERPROFILE unset)"
                )
            }
            HistoryError::Corrupt { path, message } => write!(
                f,
                "history database {} is corrupt or unsupported: {message} \
                 (move it aside to start fresh; scans work without history)",
                path.display()
            ),
            HistoryError::Io { path, message } => {
                write!(f, "history database {}: {message}", path.display())
            }
            HistoryError::Decode { message } => {
                write!(f, "could not decode stored history: {message}")
            }
        }
    }
}

impl std::error::Error for HistoryError {}

fn sql_err(path: &Path, e: rusqlite::Error) -> HistoryError {
    let msg = e.to_string();
    if msg.contains("not a database")
        || msg.contains("malformed")
        || msg.contains("file is encrypted")
    {
        HistoryError::Corrupt {
            path: path.to_path_buf(),
            message: msg,
        }
    } else {
        HistoryError::Io {
            path: path.to_path_buf(),
            message: msg,
        }
    }
}

/// Data directory for this OS/environment (history DB lives here).
pub fn data_dir() -> Result<PathBuf, HistoryError> {
    if let Some(p) = std::env::var_os("TIDYARD_DATA_DIR").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(p));
    }
    let home = home_dir().ok_or(HistoryError::NoDataDir)?;
    Ok(data_dir_for(&home, OsKind::current()))
}

pub fn data_dir_for(home: &Path, os: OsKind) -> PathBuf {
    match os {
        OsKind::Windows => {
            if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
                if home == home_dir().unwrap_or_default() {
                    return PathBuf::from(local).join("tidyard");
                }
            }
            home.join("AppData").join("Local").join("tidyard")
        }
        OsKind::MacOs => home
            .join("Library")
            .join("Application Support")
            .join("tidyard"),
        OsKind::Linux => {
            if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
                if home == home_dir().unwrap_or_default() {
                    return PathBuf::from(xdg).join("tidyard");
                }
            }
            home.join(".local").join("share").join("tidyard")
        }
    }
}

pub fn history_db_path() -> Result<PathBuf, HistoryError> {
    Ok(data_dir()?.join("history.db"))
}

/// Leaf-only totals for a snapshot (containers excluded, no double-count).
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct SnapshotTotals {
    pub items: u64,
    pub apparent_bytes: u64,
    pub allocated_bytes: u64,
    /// Sum of reclaimable estimates (REMOVE items only). Estimate.
    pub reclaimable_bytes: u64,
}

impl SnapshotTotals {
    pub fn from_items(items: &[Item]) -> SnapshotTotals {
        let mut t = SnapshotTotals::default();
        for item in items.iter().filter(|i| i.counts_toward_totals) {
            t.items += 1;
            t.apparent_bytes += item.apparent_bytes;
            t.allocated_bytes += item.allocated_bytes;
            if item.verdict == Verdict::Remove {
                t.reclaimable_bytes += item.reclaimable_bytes.unwrap_or(0);
            }
        }
        t
    }
}

/// One persisted scan: metadata + the full item list as classified then.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanSnapshot {
    /// DB row id; `None` before recording.
    pub id: Option<i64>,
    pub started_at_unix: i64,
    pub finished_at_unix: i64,
    pub host: String,
    pub roots: Vec<String>,
    pub totals: SnapshotTotals,
    pub items: Vec<Item>,
}

impl ScanSnapshot {
    pub fn new(
        roots: Vec<String>,
        items: Vec<Item>,
        started_at_unix: i64,
        finished_at_unix: i64,
    ) -> ScanSnapshot {
        let totals = SnapshotTotals::from_items(&items);
        ScanSnapshot {
            id: None,
            started_at_unix,
            finished_at_unix,
            host: host_name(),
            roots,
            totals,
            items,
        }
    }

    pub fn meta(&self) -> ScanMeta {
        ScanMeta {
            id: self.id.unwrap_or(0),
            started_at_unix: self.started_at_unix,
            finished_at_unix: self.finished_at_unix,
            host: self.host.clone(),
            roots: self.roots.clone(),
            totals: self.totals,
        }
    }
}

fn host_name() -> String {
    std::env::var("HOSTNAME")
        .ok()
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var("COMPUTERNAME").ok().filter(|v| !v.is_empty()))
        .unwrap_or_else(|| "unknown".to_string())
}

/// Scan metadata without items (history listing, report header).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanMeta {
    pub id: i64,
    pub started_at_unix: i64,
    pub finished_at_unix: i64,
    pub host: String,
    pub roots: Vec<String>,
    pub totals: SnapshotTotals,
}

/// The history store. Open creates parent dirs + migrates from empty.
pub struct HistoryStore {
    conn: Connection,
    path: PathBuf,
}

/// `file:…?immutable=1` URI for `path`, percent-encoding every
/// byte that could be read as URI syntax (`?`, `#`, `%`, …).
fn immutable_uri(path: &Path) -> String {
    let text = path.display().to_string();
    #[cfg(windows)]
    let text = text.replace('\\', "/");
    let mut uri = String::from("file:");
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b':' | b'.' | b'-' | b'_' | b'~' => {
                uri.push(byte as char)
            }
            _ => uri.push_str(&format!("%{byte:02X}")),
        }
    }
    uri.push_str("?immutable=1");
    uri
}

impl HistoryStore {
    pub fn open_default() -> Result<HistoryStore, HistoryError> {
        HistoryStore::open(&history_db_path()?)
    }

    pub fn open(path: &Path) -> Result<HistoryStore, HistoryError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| HistoryError::Io {
                    path: path.to_path_buf(),
                    message: format!("could not create data directory: {e}"),
                })?;
            }
        }
        let conn = Connection::open(path).map_err(|e| sql_err(path, e))?;
        let mut store = HistoryStore {
            conn,
            path: path.to_path_buf(),
        };
        store.init()?;
        Ok(store)
    }

    /// Open an existing DB strictly read-only: no parent-dir or
    /// file creation, no WAL switch, no migration. For status
    /// surfaces (the tray) that must never write — a missing,
    /// older-schema or unreadable DB is an error the caller
    /// renders as "unknown", and the next real open migrates it.
    /// `query_only` is belt-and-braces on top of the open flags.
    pub fn open_read_only(path: &Path) -> Result<HistoryStore, HistoryError> {
        // A plain read-only open of a WAL database still creates
        // `-shm`/`-wal` sidecars. When no WAL content is pending
        // (the normal case: the last writer checkpointed on
        // close), `immutable=1` reads the main file only and
        // creates nothing. With pending WAL content, correctness
        // wins and the ordinary read-only open replays it.
        let wal = PathBuf::from(format!("{}-wal", path.display()));
        let wal_pending = std::fs::metadata(&wal)
            .map(|meta| meta.len() > 0)
            .unwrap_or(false);
        let conn = if wal_pending {
            Connection::open_with_flags(
                path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
        } else {
            Connection::open_with_flags(
                immutable_uri(path),
                OpenFlags::SQLITE_OPEN_READ_ONLY
                    | OpenFlags::SQLITE_OPEN_NO_MUTEX
                    | OpenFlags::SQLITE_OPEN_URI,
            )
        }
        .map_err(|e| sql_err(path, e))?;
        conn.execute_batch("PRAGMA query_only=ON;")
            .map_err(|e| sql_err(path, e))?;
        // A garbage file only fails on first read; probe the
        // schema version so callers learn that here, and refuse a
        // newer schema exactly like the read-write open does.
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(|e| sql_err(path, e))?;
        if version > HISTORY_SCHEMA_VERSION {
            return Err(HistoryError::Corrupt {
                path: path.to_path_buf(),
                message: format!(
                    "schema version {version} is newer than this build supports ({HISTORY_SCHEMA_VERSION})"
                ),
            });
        }
        Ok(HistoryStore {
            conn,
            path: path.to_path_buf(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn init(&mut self) -> Result<(), HistoryError> {
        let path = self.path.clone();
        // WAL: readers (report) don't block a scan recording its snapshot.
        // On a garbage file this is where "not a database" surfaces.
        let _: String = self
            .conn
            .query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))
            .map_err(|e| sql_err(&path, e))?;
        self.conn
            .execute_batch("PRAGMA foreign_keys=ON; PRAGMA synchronous=NORMAL;")
            .map_err(|e| sql_err(&path, e))?;
        self.migrate()
    }

    fn migrate(&mut self) -> Result<(), HistoryError> {
        let path = self.path.clone();
        let version: i64 = self
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(|e| sql_err(&path, e))?;
        if version > HISTORY_SCHEMA_VERSION {
            return Err(HistoryError::Corrupt {
                path,
                message: format!(
                    "schema version {version} is newer than this build supports ({HISTORY_SCHEMA_VERSION})"
                ),
            });
        }
        if version < 1 {
            self.conn
                .execute_batch(
                    "
                    CREATE TABLE IF NOT EXISTS scans (
                        id INTEGER PRIMARY KEY,
                        started_at INTEGER NOT NULL,
                        finished_at INTEGER NOT NULL,
                        host TEXT NOT NULL,
                        roots_json TEXT NOT NULL,
                        totals_json TEXT NOT NULL
                    );
                    CREATE TABLE IF NOT EXISTS items (
                        id INTEGER PRIMARY KEY,
                        scan_id INTEGER NOT NULL REFERENCES scans(id) ON DELETE CASCADE,
                        item_key TEXT NOT NULL,
                        category TEXT NOT NULL,
                        category_label TEXT NOT NULL,
                        path_or_ref TEXT NOT NULL,
                        project TEXT,
                        agent TEXT,
                        apparent_bytes INTEGER NOT NULL,
                        allocated_bytes INTEGER NOT NULL,
                        reclaimable_bytes INTEGER,
                        verdict TEXT NOT NULL,
                        reasons_json TEXT NOT NULL,
                        evidence_json TEXT NOT NULL,
                        last_used_at INTEGER,
                        counts_toward_totals INTEGER NOT NULL DEFAULT 1
                    );
                    CREATE INDEX IF NOT EXISTS idx_items_scan ON items(scan_id);
                    CREATE TABLE IF NOT EXISTS plans (
                        id INTEGER PRIMARY KEY,
                        scan_id INTEGER NOT NULL REFERENCES scans(id) ON DELETE CASCADE,
                        created_at INTEGER NOT NULL,
                        actions_json TEXT NOT NULL,
                        est_bytes INTEGER NOT NULL
                    );
                    -- v0.2 tables, created empty now so the schema is stable.
                    CREATE TABLE IF NOT EXISTS audit (
                        id INTEGER PRIMARY KEY,
                        at INTEGER NOT NULL,
                        action TEXT NOT NULL,
                        target TEXT NOT NULL,
                        verdict_at_action TEXT,
                        bytes_freed INTEGER,
                        result TEXT
                    );
                    CREATE TABLE IF NOT EXISTS quarantine (
                        id INTEGER PRIMARY KEY,
                        created_at INTEGER NOT NULL,
                        original_path TEXT NOT NULL,
                        quarantine_path TEXT NOT NULL,
                        manifest_json TEXT NOT NULL,
                        expires_at INTEGER,
                        status TEXT NOT NULL DEFAULT 'active'
                    );
                    PRAGMA user_version = 1;
                    ",
                )
                .map_err(|e| sql_err(&path, e))?;
        }
        if version < 2 {
            // v0.2 Phase 1: key quarantine rows to manifests, give
            // audit rows room for an evidence snapshot. Guarded by
            // column checks so a half-applied migration re-runs safely.
            for (table, column, ddl) in [
                (
                    "quarantine",
                    "uid",
                    "ALTER TABLE quarantine ADD COLUMN uid TEXT",
                ),
                (
                    "audit",
                    "detail_json",
                    "ALTER TABLE audit ADD COLUMN detail_json TEXT",
                ),
            ] {
                if !self.column_exists(table, column)? {
                    self.conn
                        .execute_batch(ddl)
                        .map_err(|e| sql_err(&path, e))?;
                }
            }
            self.conn
                .execute_batch(
                    "CREATE UNIQUE INDEX IF NOT EXISTS idx_quarantine_uid
                     ON quarantine(uid) WHERE uid IS NOT NULL;
                     PRAGMA user_version = 2;",
                )
                .map_err(|e| sql_err(&path, e))?;
        }
        Ok(())
    }

    fn column_exists(&self, table: &str, column: &str) -> Result<bool, HistoryError> {
        let mut stmt = self
            .conn
            .prepare(&format!("PRAGMA table_info({table})"))
            .map_err(|e| sql_err(&self.path, e))?;
        let names = stmt
            .query_map([], |row| row.get::<_, String>(1))
            .map_err(|e| sql_err(&self.path, e))?;
        for name in names {
            if name.map_err(|e| sql_err(&self.path, e))? == column {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Persist a snapshot (and optionally its dry-run plan) atomically.
    /// Returns the scan id.
    pub fn record_scan(
        &mut self,
        snapshot: &ScanSnapshot,
        plan: Option<&Plan>,
    ) -> Result<i64, HistoryError> {
        self.record_scan_retaining(snapshot, plan, 100)
    }

    /// Like [`Self::record_scan`], then prunes all but the newest
    /// `retention` scans in the same transaction (items/plans follow
    /// via ON DELETE CASCADE). `retention` is clamped to >= 1.
    pub fn record_scan_retaining(
        &mut self,
        snapshot: &ScanSnapshot,
        plan: Option<&Plan>,
        retention: usize,
    ) -> Result<i64, HistoryError> {
        let path = self.path.clone();
        let roots_json = serde_json::to_string(&snapshot.roots).unwrap_or_else(|_| "[]".into());
        let totals_json = serde_json::to_string(&snapshot.totals).unwrap_or_else(|_| "{}".into());
        let tx = self.conn.transaction().map_err(|e| sql_err(&path, e))?;
        tx.execute(
            "INSERT INTO scans (started_at, finished_at, host, roots_json, totals_json)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                snapshot.started_at_unix,
                snapshot.finished_at_unix,
                snapshot.host,
                roots_json,
                totals_json
            ],
        )
        .map_err(|e| sql_err(&path, e))?;
        let scan_id = tx.last_insert_rowid();
        {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO items (scan_id, item_key, category, category_label,
                        path_or_ref, project, agent, apparent_bytes, allocated_bytes,
                        reclaimable_bytes, verdict, reasons_json, evidence_json,
                        last_used_at, counts_toward_totals)
                     VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)",
                )
                .map_err(|e| sql_err(&path, e))?;
            for item in &snapshot.items {
                stmt.execute(params![
                    scan_id,
                    item.id,
                    item.category.key(),
                    item.category_label,
                    item.path_or_ref,
                    item.project,
                    item.agent,
                    item.apparent_bytes as i64,
                    item.allocated_bytes as i64,
                    item.reclaimable_bytes.map(|v| v as i64),
                    item.verdict.label(),
                    serde_json::to_string(&item.reasons).unwrap_or_else(|_| "[]".into()),
                    serde_json::to_string(&item.evidence).unwrap_or_else(|_| "[]".into()),
                    item.last_used_at_unix,
                    item.counts_toward_totals as i64,
                ])
                .map_err(|e| sql_err(&path, e))?;
            }
        }
        if let Some(plan) = plan {
            tx.execute(
                "INSERT INTO plans (scan_id, created_at, actions_json, est_bytes)
                 VALUES (?1, ?2, ?3, ?4)",
                params![
                    scan_id,
                    plan.generated_at_unix,
                    serde_json::to_string(&plan.actions).unwrap_or_else(|_| "[]".into()),
                    plan.totals.est_bytes as i64,
                ],
            )
            .map_err(|e| sql_err(&path, e))?;
        }
        tx.execute(
            "DELETE FROM scans WHERE id NOT IN
             (SELECT id FROM scans ORDER BY id DESC LIMIT ?1)",
            params![retention.max(1) as i64],
        )
        .map_err(|e| sql_err(&path, e))?;
        tx.commit().map_err(|e| sql_err(&path, e))?;
        Ok(scan_id)
    }

    pub fn scan_count(&self) -> Result<i64, HistoryError> {
        self.conn
            .query_row("SELECT COUNT(*) FROM scans", [], |r| r.get(0))
            .map_err(|e| sql_err(&self.path, e))
    }

    /// Most recent scans first (metadata only).
    pub fn list_scans(&self, limit: usize) -> Result<Vec<ScanMeta>, HistoryError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, started_at, finished_at, host, roots_json, totals_json
                 FROM scans ORDER BY id DESC LIMIT ?1",
            )
            .map_err(|e| sql_err(&self.path, e))?;
        let rows = stmt
            .query_map(params![limit as i64], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                ))
            })
            .map_err(|e| sql_err(&self.path, e))?;
        let mut out = Vec::new();
        for row in rows {
            let (id, started, finished, host, roots_json, totals_json) =
                row.map_err(|e| sql_err(&self.path, e))?;
            out.push(ScanMeta {
                id,
                started_at_unix: started,
                finished_at_unix: finished,
                host,
                roots: decode(&roots_json)?,
                totals: decode(&totals_json)?,
            });
        }
        Ok(out)
    }

    pub fn latest_scan(&self) -> Result<Option<ScanSnapshot>, HistoryError> {
        match self.list_scans(1)?.into_iter().next() {
            Some(meta) => Ok(Some(self.load_scan(meta)?)),
            None => Ok(None),
        }
    }

    /// The scan recorded immediately before `scan_id`, if any.
    pub fn previous_scan(&self, scan_id: i64) -> Result<Option<ScanSnapshot>, HistoryError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, started_at, finished_at, host, roots_json, totals_json
                 FROM scans WHERE id < ?1 ORDER BY id DESC LIMIT 1",
            )
            .map_err(|e| sql_err(&self.path, e))?;
        let meta = stmt
            .query_row(params![scan_id], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                ))
            })
            .ok();
        match meta {
            Some((id, started, finished, host, roots_json, totals_json)) => {
                let meta = ScanMeta {
                    id,
                    started_at_unix: started,
                    finished_at_unix: finished,
                    host,
                    roots: decode(&roots_json)?,
                    totals: decode(&totals_json)?,
                };
                Ok(Some(self.load_scan(meta)?))
            }
            None => Ok(None),
        }
    }

    fn load_scan(&self, meta: ScanMeta) -> Result<ScanSnapshot, HistoryError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT item_key, category, category_label, path_or_ref, project, agent,
                        apparent_bytes, allocated_bytes, reclaimable_bytes, verdict,
                        reasons_json, evidence_json, last_used_at, counts_toward_totals
                 FROM items WHERE scan_id = ?1 ORDER BY allocated_bytes DESC",
            )
            .map_err(|e| sql_err(&self.path, e))?;
        let rows = stmt
            .query_map(params![meta.id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, i64>(7)?,
                    row.get::<_, Option<i64>>(8)?,
                    row.get::<_, String>(9)?,
                    row.get::<_, String>(10)?,
                    row.get::<_, String>(11)?,
                    row.get::<_, Option<i64>>(12)?,
                    row.get::<_, i64>(13)?,
                ))
            })
            .map_err(|e| sql_err(&self.path, e))?;
        let mut items = Vec::new();
        for row in rows {
            let (
                id,
                category_key,
                category_label,
                path_or_ref,
                project,
                agent,
                apparent,
                allocated,
                reclaimable,
                verdict_label,
                reasons_json,
                evidence_json,
                last_used_at,
                counts,
            ) = row.map_err(|e| sql_err(&self.path, e))?;
            let category =
                Category::from_key(&category_key).ok_or_else(|| HistoryError::Decode {
                    message: format!("unknown category key {category_key:?}"),
                })?;
            let verdict =
                Verdict::from_label(&verdict_label).ok_or_else(|| HistoryError::Decode {
                    message: format!("unknown verdict {verdict_label:?}"),
                })?;
            let reasons: Vec<String> = decode(&reasons_json)?;
            let evidence: Vec<Evidence> = decode(&evidence_json)?;
            items.push(Item {
                id,
                category,
                category_label,
                path_or_ref,
                project,
                agent,
                apparent_bytes: apparent.max(0) as u64,
                allocated_bytes: allocated.max(0) as u64,
                reclaimable_bytes: reclaimable.map(|v| v.max(0) as u64),
                reclaimable_is_estimate: true,
                verdict,
                reasons,
                evidence,
                last_used_at_unix: last_used_at,
                // Phase 7 activity fields are not history columns;
                // the reasons/evidence snapshot above preserves
                // what was shown at scan time.
                newest_file_mtime_unix: None,
                owner_newest_file_mtime_unix: None,
                agent_session_agent: None,
                agent_session_mtime_unix: None,
                counts_toward_totals: counts != 0,
            });
        }
        Ok(ScanSnapshot {
            id: Some(meta.id),
            started_at_unix: meta.started_at_unix,
            finished_at_unix: meta.finished_at_unix,
            host: meta.host,
            roots: meta.roots,
            totals: meta.totals,
            items,
        })
    }
}

// ------------------------------------------------- audit + quarantine
//
// v0.2 Phase 1: the audit table is the user-visible history of every
// mutating action (success, skip, refusal, failure); the quarantine
// table mirrors on-disk manifests, which remain the source of truth
// (see quarantine.rs). Rows here are written by the quarantine engine.

/// One audit-log row: what happened, when, to what, with what result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditRow {
    pub id: i64,
    pub at_unix: i64,
    /// e.g. "quarantine", "restore", "purge", "purge-expired",
    /// "cleanup", "recover", "rebuild-db".
    pub action: String,
    /// Original path (or quarantine uid for store-level actions).
    pub target: String,
    pub verdict_at_action: Option<String>,
    pub bytes_freed: Option<i64>,
    /// "ok" | "skipped" | "refused" | "failed" (+ plain reason in detail).
    pub result: Option<String>,
    /// JSON evidence snapshot / reason detail, when present.
    pub detail_json: Option<String>,
}

/// DB mirror of one quarantine manifest.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuarantineRow {
    pub id: i64,
    /// Manifest uid (schema v2); `None` only for pre-v2 rows.
    pub uid: Option<String>,
    pub created_at_unix: i64,
    pub original_path: String,
    pub quarantine_path: String,
    pub manifest_json: String,
    pub expires_at_unix: Option<i64>,
    /// "active" | "incomplete" | "restored" | "purged".
    pub status: String,
}

impl HistoryStore {
    /// Append one audit row. Every mutating reclaim action calls this,
    /// including skips/refusals/failures.
    #[allow(clippy::too_many_arguments)]
    pub fn record_audit(
        &mut self,
        at_unix: i64,
        action: &str,
        target: &str,
        verdict_at_action: Option<&str>,
        bytes_freed: Option<i64>,
        result: &str,
        detail_json: Option<&str>,
    ) -> Result<i64, HistoryError> {
        self.conn
            .execute(
                "INSERT INTO audit (at, action, target, verdict_at_action,
                    bytes_freed, result, detail_json)
                 VALUES (?1,?2,?3,?4,?5,?6,?7)",
                params![
                    at_unix,
                    action,
                    target,
                    verdict_at_action,
                    bytes_freed,
                    result,
                    detail_json
                ],
            )
            .map_err(|e| sql_err(&self.path, e))?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Most recent audit rows first.
    pub fn list_audit(&self, limit: usize) -> Result<Vec<AuditRow>, HistoryError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, at, action, target, verdict_at_action, bytes_freed,
                        result, detail_json
                 FROM audit ORDER BY id DESC LIMIT ?1",
            )
            .map_err(|e| sql_err(&self.path, e))?;
        let rows = stmt
            .query_map(params![limit as i64], |row| {
                Ok(AuditRow {
                    id: row.get(0)?,
                    at_unix: row.get(1)?,
                    action: row.get(2)?,
                    target: row.get(3)?,
                    verdict_at_action: row.get(4)?,
                    bytes_freed: row.get(5)?,
                    result: row.get(6)?,
                    detail_json: row.get(7)?,
                })
            })
            .map_err(|e| sql_err(&self.path, e))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| sql_err(&self.path, e))?);
        }
        Ok(out)
    }

    /// Total audit rows, so capped history views can disclose the
    /// cap instead of looking complete.
    pub fn audit_count(&self) -> Result<u64, HistoryError> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM audit", [], |row| row.get(0))
            .map_err(|e| sql_err(&self.path, e))?;
        Ok(count.max(0) as u64)
    }

    /// Insert or replace the mirror row for one manifest uid.
    #[allow(clippy::too_many_arguments)]
    pub fn upsert_quarantine_row(
        &mut self,
        uid: &str,
        created_at_unix: i64,
        original_path: &str,
        quarantine_path: &str,
        manifest_json: &str,
        expires_at_unix: Option<i64>,
        status: &str,
    ) -> Result<(), HistoryError> {
        self.conn
            .execute(
                "INSERT INTO quarantine (uid, created_at, original_path,
                    quarantine_path, manifest_json, expires_at, status)
                 VALUES (?1,?2,?3,?4,?5,?6,?7)
                 ON CONFLICT(uid) WHERE uid IS NOT NULL DO UPDATE SET
                    created_at=excluded.created_at,
                    original_path=excluded.original_path,
                    quarantine_path=excluded.quarantine_path,
                    manifest_json=excluded.manifest_json,
                    expires_at=excluded.expires_at,
                    status=excluded.status",
                params![
                    uid,
                    created_at_unix,
                    original_path,
                    quarantine_path,
                    manifest_json,
                    expires_at_unix,
                    status
                ],
            )
            .map_err(|e| sql_err(&self.path, e))?;
        Ok(())
    }

    pub fn set_quarantine_status(&mut self, uid: &str, status: &str) -> Result<(), HistoryError> {
        self.conn
            .execute(
                "UPDATE quarantine SET status=?2 WHERE uid=?1",
                params![uid, status],
            )
            .map_err(|e| sql_err(&self.path, e))?;
        Ok(())
    }

    pub fn delete_quarantine_row(&mut self, uid: &str) -> Result<(), HistoryError> {
        self.conn
            .execute("DELETE FROM quarantine WHERE uid=?1", params![uid])
            .map_err(|e| sql_err(&self.path, e))?;
        Ok(())
    }

    /// Count of cleaned items still put-back-able. Works on a
    /// v1 schema too (no `uid` column needed), so a read-only
    /// tray open of an unmigrated DB still answers honestly.
    pub fn count_active_quarantine_rows(&self) -> Result<u64, HistoryError> {
        let count: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM quarantine WHERE status='active'",
                [],
                |r| r.get(0),
            )
            .map_err(|e| sql_err(&self.path, e))?;
        Ok(count.max(0) as u64)
    }

    pub fn list_quarantine_rows(&self) -> Result<Vec<QuarantineRow>, HistoryError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, uid, created_at, original_path, quarantine_path,
                        manifest_json, expires_at, status
                 FROM quarantine ORDER BY id",
            )
            .map_err(|e| sql_err(&self.path, e))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(QuarantineRow {
                    id: row.get(0)?,
                    uid: row.get(1)?,
                    created_at_unix: row.get(2)?,
                    original_path: row.get(3)?,
                    quarantine_path: row.get(4)?,
                    manifest_json: row.get(5)?,
                    expires_at_unix: row.get(6)?,
                    status: row.get(7)?,
                })
            })
            .map_err(|e| sql_err(&self.path, e))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| sql_err(&self.path, e))?);
        }
        Ok(out)
    }

    /// DB-loss rebuild support: drop every non-terminal mirror row.
    /// Terminal rows (restored/purged) are history and are kept; the
    /// caller re-inserts live rows from on-disk manifests.
    pub fn delete_live_quarantine_rows(&mut self) -> Result<usize, HistoryError> {
        let n = self
            .conn
            .execute(
                "DELETE FROM quarantine WHERE status NOT IN ('restored','purged')",
                [],
            )
            .map_err(|e| sql_err(&self.path, e))?;
        Ok(n)
    }
}

/// Plain-language view of one audit row (Phase 5 history screen /
/// `tidyard history`): title + reason a non-technical person
/// understands, human-recognisable target, and whether the row is
/// internal bookkeeping (audit preflight) that plain history hides
/// but technical mode / export keep. The raw row is never altered.
#[derive(Debug, Clone, Serialize)]
pub struct PlainAudit {
    pub title: String,
    pub reason: String,
    pub target: String,
    pub technical_only: bool,
}

pub fn plain_audit(row: &AuditRow) -> PlainAudit {
    let detail: serde_json::Value = row
        .detail_json
        .as_deref()
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or(serde_json::Value::Null);
    let status = detail.get("status").and_then(|v| v.as_str()).unwrap_or("");
    let flag = |name: &str| detail.get(name).and_then(|v| v.as_bool()).unwrap_or(false);
    let mut plain_reason = detail
        .get("plain_reason")
        .and_then(|v| v.as_str())
        .or_else(|| detail.get("reason").and_then(|v| v.as_str()))
        .unwrap_or("")
        .to_string();
    let plain_target = detail
        .get("display_label")
        .and_then(|v| v.as_str())
        .filter(|label| !label.is_empty())
        .unwrap_or(&row.target)
        .to_string();
    let result = row.result.as_deref().unwrap_or("");
    // Honesty flags recorded in the audit detail (Phase 5 review):
    // a keep-both restore did not go back where it came from, and a
    // delete-now may have freed nothing or deleted a damaged /
    // already-missing payload. Titles must say so.
    let kept_both = flag("kept_both");
    let (title, technical_only): (&str, bool) = match row.action.as_str() {
        "audit-preflight" => ("Audit log check", true),
        "quarantine" if result == "ok" => {
            ("Cleaned — moved to Cleaned items, can be put back", false)
        }
        "quarantine" => ("Could not clean — left alone", false),
        "clean" => match status {
            "quarantined" => ("Cleaned — moved to Cleaned items, can be put back", false),
            "would-quarantine" => ("Checked only — nothing was cleaned (dry run)", false),
            "covered" => ("Already covered by a larger cleaned item", false),
            "failed" => ("Could not clean — left alone", false),
            "excluded" => ("Never cleaned by Tidyard — left alone", false),
            "not-approved" => ("Not approved — left alone", false),
            _ => ("Skipped — left alone", false),
        },
        "docker-clean" => match status {
            "deleted" => ("Docker deleted for good — cannot be put back", false),
            "already-gone" => ("Docker item was already gone", false),
            "would-delete" => ("Checked only — nothing was deleted (dry run)", false),
            "failed" => ("Could not delete from Docker — left alone", false),
            "excluded" => ("Never deleted by Tidyard — left alone", false),
            "not-approved" => ("Not approved — left alone", false),
            _ => ("Skipped — left alone", false),
        },
        "worktree-clean" => match status {
            "removed" => ("Extra project copy removed — the branch stays", false),
            "would-remove" => ("Checked only — nothing was removed (dry run)", false),
            "failed" => ("Could not remove the copy — left alone", false),
            "excluded" => ("Never removed by Tidyard — left alone", false),
            "not-approved" => ("Not approved — left alone", false),
            _ => ("Skipped — left alone", false),
        },
        "restore" if result == "ok" && kept_both => {
            ("Put back beside the new one — kept both", false)
        }
        "restore" if result == "ok" => ("Put back where it came from", false),
        "restore" => ("Could not put back", false),
        "purge" if result == "ok" && flag("payload_missing") => (
            "Cleaned item record removed — its files were already gone",
            false,
        ),
        "purge" if result == "ok" && flag("payload_damaged") => {
            ("Damaged cleaned item deleted for good", false)
        }
        "purge" if result == "ok" => ("Deleted for good — cannot be put back", false),
        "purge" => ("Could not delete for good", false),
        "purge-expired" if result == "ok" => ("Expired cleaned items deleted for good", false),
        "purge-expired" => ("Could not delete expired cleaned items", false),
        "cleanup" if result == "ok" => ("Tidyard tidied its cleaned-items store", false),
        "cleanup" => ("Could not tidy the cleaned-items store", false),
        "recover" if result == "ok" => ("Recovered an interrupted clean", false),
        "recover" => ("Could not recover an interrupted clean", false),
        "rebuild-db" if result == "ok" => ("Rebuilt the cleaned-items list", false),
        "rebuild-db" => ("Could not rebuild the cleaned-items list", false),
        "store-lock" if result == "ok" => ("Recovered Tidyard's cleaned-items store lock", false),
        "store-lock" => ("Could not recover the cleaned-items store lock", false),
        // Phase 6 scheduled checks / auto-clean / scheduler registration.
        "scheduled-check" if result == "alert" => {
            ("Scheduled check — your disk needs attention", false)
        }
        "scheduled-check" if result == "ok" => ("Scheduled check — all good", false),
        "scheduled-check" => ("Scheduled check — something could not be done", false),
        "auto-clean" if result == "ok" => (
            "Automatic cleaning — safe leftovers moved to Cleaned items",
            false,
        ),
        "auto-clean" => ("Automatic cleaning — nothing was cleaned", false),
        "schedule-install" if result == "ok" => ("Scheduled checks turned on", false),
        "schedule-install" => ("Could not turn on scheduled checks", false),
        "schedule-uninstall" if result == "ok" => ("Scheduled checks turned off", false),
        "schedule-uninstall" => ("Could not turn off scheduled checks", false),
        // Phase 8 guided vhdx compaction: Tidyard only ever writes
        // the script; the user runs it as administrator themselves.
        "vhdx-compact-script" if result == "ok" => (
            "Prepared Docker/Linux disk compaction steps — Tidyard did not run them",
            false,
        ),
        "vhdx-compact-script" => ("Compaction steps not prepared — nothing was written", false),
        _ if result == "ok" => ("Done", false),
        _ if result == "failed" => ("Something could not be done — left alone", false),
        _ => ("Skipped — left alone", false),
    };
    if plain_reason.is_empty() {
        plain_reason = match row.action.as_str() {
            "restore" if result == "ok" && kept_both => format!(
                "Something new was already at the original place, so this was put back                  beside it at {plain_target}. The new one was not overwritten."
            ),
            "restore" if result == "ok" => format!("Put back at {plain_target}."),
            "purge" if result == "ok" && flag("payload_missing") => {
                "Nothing was deleted and no space was freed — the files were already gone;                  only Tidyard's record was removed."
                    .to_string()
            }
            "purge" if result == "ok" && flag("may_free_zero_bytes") => {
                "This may have freed 0 bytes: its files were still linked from elsewhere,                  so the space may not have come back."
                    .to_string()
            }
            "purge" if result == "ok" && flag("payload_damaged") => {
                "The cleaned item was damaged and could not have been put back safely;                  it was deleted as requested."
                    .to_string()
            }
            _ => String::new(),
        };
    }
    PlainAudit {
        title: title.to_string(),
        reason: plain_reason,
        target: plain_target,
        technical_only,
    }
}

fn decode<T: serde::de::DeserializeOwned>(text: &str) -> Result<T, HistoryError> {
    serde_json::from_str(text).map_err(|e| HistoryError::Decode {
        message: e.to_string(),
    })
}

// ---------------------------------------------------------------- diff

#[derive(Debug, Clone, Serialize)]
pub struct CategoryDelta {
    pub category: Category,
    pub label: String,
    pub prev_allocated_bytes: u64,
    pub allocated_bytes: u64,
    /// Signed: positive = grew.
    pub delta_allocated_bytes: i64,
    pub delta_reclaimable_bytes: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ItemDelta {
    pub item_id: String,
    pub category_label: String,
    pub path_or_ref: String,
    pub project: Option<String>,
    pub agent: Option<String>,
    pub prev_allocated_bytes: u64,
    pub allocated_bytes: u64,
    pub delta_allocated_bytes: i64,
}

/// Pure diff between two snapshots (previous → current).
#[derive(Debug, Clone, Serialize)]
pub struct ScanDiff {
    pub prev_scan_id: Option<i64>,
    pub scan_id: Option<i64>,
    pub delta_items: i64,
    pub delta_apparent_bytes: i64,
    pub delta_allocated_bytes: i64,
    pub delta_reclaimable_bytes: i64,
    /// Leaf items only, largest absolute change first.
    pub by_category: Vec<CategoryDelta>,
    /// Items only in current (largest first, capped; counts are full).
    pub new_items: Vec<ItemDelta>,
    pub new_count: u64,
    pub new_bytes: u64,
    /// Items only in previous.
    pub gone_items: Vec<ItemDelta>,
    pub gone_count: u64,
    pub gone_bytes: u64,
    /// Items in both whose allocated size changed, |delta| desc, capped.
    pub top_movers: Vec<ItemDelta>,
}

const DIFF_LIST_CAP: usize = 10;

fn delta_i64(curr: u64, prev: u64) -> i64 {
    curr as i64 - prev as i64
}

/// Aggregate leaf items by stable id (ids should be unique; summing is
/// the honest fallback if an adapter ever duplicates one).
fn aggregate(items: &[Item]) -> BTreeMap<String, ItemDelta> {
    let mut map: BTreeMap<String, ItemDelta> = BTreeMap::new();
    for item in items.iter().filter(|i| i.counts_toward_totals) {
        let entry = map.entry(item.id.clone()).or_insert_with(|| ItemDelta {
            item_id: item.id.clone(),
            category_label: item.category_label.clone(),
            path_or_ref: item.path_or_ref.clone(),
            project: item.project.clone(),
            agent: item.agent.clone(),
            prev_allocated_bytes: 0,
            allocated_bytes: 0,
            delta_allocated_bytes: 0,
        });
        entry.allocated_bytes += item.allocated_bytes;
    }
    map
}

pub fn diff_snapshots(prev: &ScanSnapshot, curr: &ScanSnapshot) -> ScanDiff {
    // Per-category (leaf only).
    let mut cats: BTreeMap<&'static str, CategoryDelta> = BTreeMap::new();
    let mut add_cat = |item: &Item, is_curr: bool| {
        let entry = cats
            .entry(item.category.key())
            .or_insert_with(|| CategoryDelta {
                category: item.category,
                label: item.category_label.clone(),
                prev_allocated_bytes: 0,
                allocated_bytes: 0,
                delta_allocated_bytes: 0,
                delta_reclaimable_bytes: 0,
            });
        let reclaimable = if item.verdict == Verdict::Remove {
            item.reclaimable_bytes.unwrap_or(0) as i64
        } else {
            0
        };
        if is_curr {
            entry.allocated_bytes += item.allocated_bytes;
            entry.delta_reclaimable_bytes += reclaimable;
        } else {
            entry.prev_allocated_bytes += item.allocated_bytes;
            entry.delta_reclaimable_bytes -= reclaimable;
        }
    };
    for item in prev.items.iter().filter(|i| i.counts_toward_totals) {
        add_cat(item, false);
    }
    for item in curr.items.iter().filter(|i| i.counts_toward_totals) {
        add_cat(item, true);
    }
    let mut by_category: Vec<CategoryDelta> = cats
        .into_values()
        .map(|mut c| {
            c.delta_allocated_bytes = delta_i64(c.allocated_bytes, c.prev_allocated_bytes);
            c
        })
        .collect();
    by_category.sort_by_key(|c| std::cmp::Reverse(c.delta_allocated_bytes.abs()));

    let prev_map = aggregate(&prev.items);
    let curr_map = aggregate(&curr.items);
    let mut new_items: Vec<ItemDelta> = Vec::new();
    let mut gone_items: Vec<ItemDelta> = Vec::new();
    let mut movers: Vec<ItemDelta> = Vec::new();
    for (id, curr_item) in &curr_map {
        match prev_map.get(id) {
            None => {
                let mut d = curr_item.clone();
                d.delta_allocated_bytes = d.allocated_bytes as i64;
                new_items.push(d);
            }
            Some(prev_item) => {
                if prev_item.allocated_bytes != curr_item.allocated_bytes {
                    let mut d = curr_item.clone();
                    d.prev_allocated_bytes = prev_item.allocated_bytes;
                    d.delta_allocated_bytes =
                        delta_i64(curr_item.allocated_bytes, prev_item.allocated_bytes);
                    movers.push(d);
                }
            }
        }
    }
    for (id, prev_item) in &prev_map {
        if !curr_map.contains_key(id) {
            let mut d = prev_item.clone();
            d.prev_allocated_bytes = prev_item.allocated_bytes;
            d.allocated_bytes = 0;
            d.delta_allocated_bytes = -(prev_item.allocated_bytes as i64);
            gone_items.push(d);
        }
    }
    let new_count = new_items.len() as u64;
    let new_bytes: u64 = new_items.iter().map(|i| i.allocated_bytes).sum();
    let gone_count = gone_items.len() as u64;
    let gone_bytes: u64 = gone_items.iter().map(|i| i.prev_allocated_bytes).sum();
    new_items.sort_by_key(|i| std::cmp::Reverse(i.allocated_bytes));
    new_items.truncate(DIFF_LIST_CAP);
    gone_items.sort_by_key(|i| std::cmp::Reverse(i.prev_allocated_bytes));
    gone_items.truncate(DIFF_LIST_CAP);
    movers.sort_by_key(|i| std::cmp::Reverse(i.delta_allocated_bytes.abs()));
    movers.truncate(DIFF_LIST_CAP);

    ScanDiff {
        prev_scan_id: prev.id,
        scan_id: curr.id,
        delta_items: delta_i64(curr.totals.items, prev.totals.items),
        delta_apparent_bytes: delta_i64(curr.totals.apparent_bytes, prev.totals.apparent_bytes),
        delta_allocated_bytes: delta_i64(curr.totals.allocated_bytes, prev.totals.allocated_bytes),
        delta_reclaimable_bytes: delta_i64(
            curr.totals.reclaimable_bytes,
            prev.totals.reclaimable_bytes,
        ),
        by_category,
        new_items,
        new_count,
        new_bytes,
        gone_items,
        gone_count,
        gone_bytes,
        top_movers: movers,
    }
}

// ------------------------------------------------------------- grouping

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupBy {
    Category,
    Project,
    Agent,
}

impl GroupBy {
    pub fn parse(text: &str) -> Option<GroupBy> {
        match text {
            "category" => Some(GroupBy::Category),
            "project" => Some(GroupBy::Project),
            "agent" => Some(GroupBy::Agent),
            _ => None,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            GroupBy::Category => "category",
            GroupBy::Project => "project",
            GroupBy::Agent => "agent",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct GroupTotal {
    pub name: String,
    pub items: u64,
    pub apparent_bytes: u64,
    pub allocated_bytes: u64,
    pub reclaimable_bytes: u64,
}

/// Leaf-item totals grouped by category/project/agent. Unknown
/// project/agent groups under "(unknown)" — never silently dropped.
pub fn group_totals(items: &[Item], by: GroupBy) -> Vec<GroupTotal> {
    let mut map: BTreeMap<String, GroupTotal> = BTreeMap::new();
    for item in items.iter().filter(|i| i.counts_toward_totals) {
        let name = match by {
            GroupBy::Category => item.category_label.clone(),
            GroupBy::Project => item.project.clone().unwrap_or_else(|| "(unknown)".into()),
            GroupBy::Agent => item.agent.clone().unwrap_or_else(|| "(unknown)".into()),
        };
        let entry = map.entry(name.clone()).or_insert_with(|| GroupTotal {
            name,
            items: 0,
            apparent_bytes: 0,
            allocated_bytes: 0,
            reclaimable_bytes: 0,
        });
        entry.items += 1;
        entry.apparent_bytes += item.apparent_bytes;
        entry.allocated_bytes += item.allocated_bytes;
        if item.verdict == Verdict::Remove {
            entry.reclaimable_bytes += item.reclaimable_bytes.unwrap_or(0);
        }
    }
    let mut out: Vec<GroupTotal> = map.into_values().collect();
    out.sort_by_key(|g| std::cmp::Reverse(g.allocated_bytes));
    out
}

/// Budget rule (exit code 2): only when a budget is configured *and*
/// the reclaimable estimate strictly exceeds it.
pub fn over_budget(reclaimable_bytes: u64, budget_bytes: Option<u64>) -> bool {
    budget_bytes.map(|b| reclaimable_bytes > b).unwrap_or(false)
}

// --------------------------------------------------------------- report

/// Everything `tidyard report` renders (JSON shape = this struct).
#[derive(Debug, Clone, Serialize)]
pub struct HistoryReport {
    pub db_path: String,
    pub scan_count: i64,
    pub group_by: String,
    /// `None` = no history recorded yet.
    pub latest: Option<ScanMeta>,
    pub previous: Option<ScanMeta>,
    /// Latest grouped totals (leaf items).
    pub groups: Vec<GroupTotal>,
    /// Diff previous → latest, when both exist.
    pub diff: Option<ScanDiff>,
    pub budget_bytes: Option<u64>,
    /// Latest reclaimable estimate exceeds the configured budget.
    pub over_budget: bool,
    pub message: Option<String>,
}

pub fn build_report(
    store: &HistoryStore,
    by: GroupBy,
    budget_bytes: Option<u64>,
) -> Result<HistoryReport, HistoryError> {
    let scan_count = store.scan_count()?;
    let latest = store.latest_scan()?;
    match latest {
        None => Ok(HistoryReport {
            db_path: store.path().display().to_string(),
            scan_count,
            group_by: by.label().to_string(),
            latest: None,
            previous: None,
            groups: Vec::new(),
            diff: None,
            budget_bytes,
            over_budget: false,
            message: Some(
                "no history yet — run `tidyard scan --discover` or `tidyard plan` first \
                 (history is recorded unless --no-history / history_enabled = false)"
                    .to_string(),
            ),
        }),
        Some(latest) => {
            let previous = match latest.id {
                Some(id) => store.previous_scan(id)?,
                None => None,
            };
            let diff = previous.as_ref().map(|prev| diff_snapshots(prev, &latest));
            Ok(HistoryReport {
                db_path: store.path().display().to_string(),
                scan_count,
                group_by: by.label().to_string(),
                groups: group_totals(&latest.items, by),
                over_budget: over_budget(latest.totals.reclaimable_bytes, budget_bytes),
                latest: Some(latest.meta()),
                previous: previous.map(|p| p.meta()),
                diff,
                budget_bytes,
                message: None,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, cat: Category, allocated: u64, verdict: Verdict) -> Item {
        let mut item = Item::new(id.into(), cat, id.into());
        item.apparent_bytes = allocated;
        item.allocated_bytes = allocated;
        item.verdict = verdict;
        if verdict == Verdict::Remove {
            item.reclaimable_bytes = Some(allocated);
        }
        item
    }

    fn snapshot(id: i64, items: Vec<Item>) -> ScanSnapshot {
        let mut snap = ScanSnapshot::new(vec!["/yard".into()], items, 100, 110);
        snap.id = Some(id);
        snap
    }

    #[test]
    fn diff_grown_new_gone_and_reclaimable() {
        let prev = snapshot(
            1,
            vec![
                item(
                    "fs:/a/node_modules",
                    Category::NodeModules,
                    1000,
                    Verdict::Remove,
                ),
                item("fs:/gone", Category::Other, 500, Verdict::NeedsDecision),
                item("fs:/same", Category::Other, 200, Verdict::KeepActive),
            ],
        );
        let curr = snapshot(
            2,
            vec![
                item(
                    "fs:/a/node_modules",
                    Category::NodeModules,
                    3000,
                    Verdict::Remove,
                ),
                item("fs:/same", Category::Other, 200, Verdict::KeepActive),
                item("fs:/new", Category::PackageCache, 700, Verdict::Remove),
            ],
        );
        let diff = diff_snapshots(&prev, &curr);
        assert_eq!(diff.delta_allocated_bytes, 3900 - 1700);
        assert_eq!(diff.delta_reclaimable_bytes, 3700 - 1000);
        assert_eq!(diff.new_count, 1);
        assert_eq!(diff.new_bytes, 700);
        assert_eq!(diff.gone_count, 1);
        assert_eq!(diff.gone_bytes, 500);
        assert_eq!(diff.top_movers.len(), 1);
        assert_eq!(diff.top_movers[0].delta_allocated_bytes, 2000);
        let nm = diff
            .by_category
            .iter()
            .find(|c| c.category == Category::NodeModules)
            .unwrap();
        assert_eq!(nm.delta_allocated_bytes, 2000);
        assert_eq!(nm.delta_reclaimable_bytes, 2000);
    }

    #[test]
    fn diff_ignores_container_items() {
        let mut container = item("worktree:/a", Category::Worktree, 9999, Verdict::Remove);
        container.counts_toward_totals = false;
        let prev = snapshot(1, vec![container.clone()]);
        let curr = snapshot(2, vec![container]);
        let diff = diff_snapshots(&prev, &curr);
        assert_eq!(diff.delta_allocated_bytes, 0);
        assert!(diff.by_category.is_empty());
        assert_eq!(curr.totals.allocated_bytes, 0);
    }

    #[test]
    fn group_totals_by_project_agent_category() {
        let mut a = item("fs:/a", Category::NodeModules, 100, Verdict::Remove);
        a.project = Some("alpha".into());
        let mut b = item("fs:/b", Category::AgentState, 50, Verdict::NeedsDecision);
        b.agent = Some("claude".into());
        let items = vec![a, b];
        let by_project = group_totals(&items, GroupBy::Project);
        assert_eq!(by_project[0].name, "alpha");
        assert_eq!(by_project[0].reclaimable_bytes, 100);
        assert!(by_project.iter().any(|g| g.name == "(unknown)"));
        let by_agent = group_totals(&items, GroupBy::Agent);
        assert!(by_agent.iter().any(|g| g.name == "claude"));
        let by_cat = group_totals(&items, GroupBy::Category);
        assert_eq!(by_cat.len(), 2);
    }

    #[test]
    fn budget_only_when_configured_and_exceeded() {
        assert!(!over_budget(1_000_000, None));
        assert!(!over_budget(100, Some(100)));
        assert!(over_budget(101, Some(100)));
    }

    #[test]
    fn migration_v1_to_v2_adds_uid_and_detail() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.db");
        {
            // Hand-built v1 schema, as shipped in v0.1.
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE audit (id INTEGER PRIMARY KEY, at INTEGER NOT NULL,
                    action TEXT NOT NULL, target TEXT NOT NULL,
                    verdict_at_action TEXT, bytes_freed INTEGER, result TEXT);
                 CREATE TABLE quarantine (id INTEGER PRIMARY KEY,
                    created_at INTEGER NOT NULL, original_path TEXT NOT NULL,
                    quarantine_path TEXT NOT NULL, manifest_json TEXT NOT NULL,
                    expires_at INTEGER, status TEXT NOT NULL DEFAULT 'active');
                 INSERT INTO audit (at, action, target, result)
                    VALUES (1, 'quarantine', '/x', 'ok');
                 PRAGMA user_version = 1;",
            )
            .unwrap();
        }
        let mut store = HistoryStore::open(&path).unwrap();
        assert!(store.column_exists("quarantine", "uid").unwrap());
        assert!(store.column_exists("audit", "detail_json").unwrap());
        // Pre-v2 audit row survives; new writes use the new columns.
        store
            .record_audit(
                2,
                "restore",
                "/x",
                Some("REMOVE"),
                Some(5),
                "ok",
                Some("{}"),
            )
            .unwrap();
        let rows = store.list_audit(10).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].detail_json.as_deref(), Some("{}"));
        assert_eq!(rows[1].detail_json, None);
        store
            .upsert_quarantine_row("uid1", 2, "/x", "/q/payload", "{}", Some(9), "active")
            .unwrap();
        store
            .upsert_quarantine_row("uid1", 3, "/x", "/q/payload", "{}", Some(9), "active")
            .unwrap();
        assert_eq!(store.list_quarantine_rows().unwrap().len(), 1);
        // Reopening an already-v2 DB is a no-op.
        drop(store);
        let store = HistoryStore::open(&path).unwrap();
        assert_eq!(store.list_quarantine_rows().unwrap().len(), 1);
    }

    #[test]
    fn plain_audit_titles_are_honest_about_keep_both_and_purge_flags() {
        let row = |action: &str, result: &str, detail: &str| AuditRow {
            id: 1,
            at_unix: 1,
            action: action.to_string(),
            target: "/x/node_modules.tidyard-restored-abc".to_string(),
            verdict_at_action: None,
            bytes_freed: None,
            result: Some(result.to_string()),
            detail_json: Some(detail.to_string()),
        };
        let kept = plain_audit(&row(
            "restore",
            "ok",
            r#"{"kept_both":true,"original_path":"/x/node_modules"}"#,
        ));
        assert!(kept.title.contains("beside"), "{}", kept.title);
        assert!(!kept.title.contains("where it came from"));
        assert!(kept.reason.contains("not overwritten"), "{}", kept.reason);

        let zero = plain_audit(&row("purge", "ok", r#"{"may_free_zero_bytes":true}"#));
        assert!(zero.reason.contains("freed 0 bytes"), "{}", zero.reason);
        let damaged = plain_audit(&row("purge", "ok", r#"{"payload_damaged":true}"#));
        assert!(damaged.title.contains("Damaged"), "{}", damaged.title);
        let missing = plain_audit(&row("purge", "ok", r#"{"payload_missing":true}"#));
        assert!(missing.title.contains("already gone"), "{}", missing.title);
        assert!(
            missing.reason.contains("no space was freed"),
            "{}",
            missing.reason
        );

        // Failed housekeeping must not read as done.
        let failed = plain_audit(&row("purge-expired", "failed", "{}"));
        assert!(failed.title.contains("Could not"), "{}", failed.title);
        let excluded = plain_audit(&row("clean", "skipped", r#"{"status":"excluded"}"#));
        assert!(
            excluded.title.contains("Never cleaned"),
            "{}",
            excluded.title
        );
    }

    #[test]
    fn data_dir_paths_per_os() {
        let home = Path::new("/home/dev");
        assert_eq!(
            data_dir_for(home, OsKind::Linux),
            PathBuf::from("/home/dev/.local/share/tidyard")
        );
        assert_eq!(
            data_dir_for(home, OsKind::MacOs),
            PathBuf::from("/home/dev/Library/Application Support/tidyard")
        );
        assert!(data_dir_for(Path::new("C:\\Users\\dev"), OsKind::Windows).ends_with("tidyard"));
    }
}
