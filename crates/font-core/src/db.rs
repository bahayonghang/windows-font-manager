//! SQLite WAL persistence (`state.db`, `ADR-0007`).
//!
//! Stores the incremental parse cache (`font_files`, `faces`), active-face state,
//! family-keyed curation (`family_curation`, `tags`, `family_tags`, `collections`,
//! `collection_families`), `snapshots`/`snapshot_faces`, `trash_items`, and `audit_log`.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use chrono::{DateTime, Duration, Utc};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use thiserror::Error;

use crate::license::{LicenseAssessment, LicenseFaceInput, LicenseSource as DetailLicenseSource};
use crate::model::{
    Face, FaceId, FaceSlim, FamilySummary, FontFormat, LicenseSource, LicenseVerdict, Source,
};
pub use crate::query::{
    FaceQueryResult, FamilyQueryResult, FamilyScope, LicenseCoverage, LicenseFilter, ScopeCounts,
    SortOrder,
};
use crate::query::{
    matches_opentype_feature, matches_script, merge_cmap_ranges, ranges_contain_all_chars,
};

pub const SCHEMA_VERSION: i64 = 1;
const RECENT_IMPORT_WINDOW_DAYS: i64 = 30;

#[derive(Debug, Error)]
pub enum DbError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("json serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("database state lock poisoned")]
    LockPoisoned,
}

/// Cached file stamp used for incremental scan skips.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedFileMeta {
    pub normalized_path: String,
    pub mtime_secs: i64,
    pub mtime_nanos: u32,
    pub file_size: u64,
    pub source: Source,
}

/// Metadata written for one scanned **Font file**.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScannedFileRecord {
    pub normalized_path: String,
    pub original_path: PathBuf,
    pub source: Source,
    pub format: FontFormat,
    pub mtime_secs: i64,
    pub mtime_nanos: u32,
    pub file_size: u64,
    pub file_hash: Option<String>,
}

/// Filter criteria for `list_families` / `query_families`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FamilyFilter {
    pub scope: FamilyScope,
    pub search: Option<String>,
    pub format: Option<FontFormat>,
    pub variable_only: bool,
    pub contains_chars: Option<String>,
    pub script: Option<String>,
    pub opentype_feature: Option<String>,
    pub license: Option<LicenseFilter>,
    pub sort: SortOrder,
}

/// Filter criteria for `list_faces` / `query_faces`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FaceFilter {
    pub family: Option<String>,
    pub source: Option<Source>,
    pub active: Option<bool>,
    pub scope: FamilyScope,
    pub search: Option<String>,
    pub format: Option<FontFormat>,
    pub variable_only: bool,
    pub contains_chars: Option<String>,
    pub script: Option<String>,
    pub opentype_feature: Option<String>,
    pub license: Option<LicenseFilter>,
    pub sort: SortOrder,
}

/// Aggregate counts powering `status` and the sidebar badges.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DbCounts {
    pub total_files: usize,
    pub total_faces: usize,
    pub total_families: usize,
    pub active_families: usize,
    pub inactive_families: usize,
    pub system_families: usize,
    pub favorite_families: usize,
    pub trash_count: usize,
}

const DEFAULT_MAX_IDLE_READERS: usize = 8;

pub struct StateDb {
    pub(crate) conn: Connection,
    pub(crate) readonly: bool,
}

/// RAII guard for an explicit `BEGIN IMMEDIATE` write transaction on [`StateDb`].
///
/// Automatically executes `ROLLBACK` on drop unless [`Self::commit`] succeeds.
pub struct ImmediateWriteGuard<'a> {
    db: &'a mut StateDb,
    committed: bool,
}

impl ImmediateWriteGuard<'_> {
    pub fn commit(mut self) -> Result<(), DbError> {
        self.db.conn.execute_batch("COMMIT;")?;
        self.committed = true;
        Ok(())
    }
}

impl Deref for ImmediateWriteGuard<'_> {
    type Target = StateDb;

    fn deref(&self) -> &Self::Target {
        self.db
    }
}

impl DerefMut for ImmediateWriteGuard<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.db
    }
}

impl Drop for ImmediateWriteGuard<'_> {
    fn drop(&mut self) {
        if !self.committed {
            let _ = self.db.conn.execute_batch("ROLLBACK;");
        }
    }
}

/// WAL-backed single-writer + concurrent read-only connection pool (`ADR-0007`, Issue #16).
///
/// Serializes all SQLite mutations through one exclusive writer [`StateDb`] while allowing
/// concurrent readers (`SQLITE_OPEN_READ_ONLY` + `PRAGMA query_only = ON`) to query consistent
/// WAL snapshots without ever waiting on the writer mutex.
pub struct StateDbPool {
    db_path: PathBuf,
    writer: Mutex<StateDb>,
    readers: Mutex<Vec<StateDb>>,
    max_idle_readers: usize,
}

/// Checked-out read-only [`StateDb`] returned to [`StateDbPool`] on drop.
pub struct ReadDbGuard<'a> {
    pool: &'a StateDbPool,
    db: Option<StateDb>,
}

impl Deref for ReadDbGuard<'_> {
    type Target = StateDb;

    fn deref(&self) -> &Self::Target {
        self.db
            .as_ref()
            .expect("ReadDbGuard holds an active StateDb")
    }
}

impl Drop for ReadDbGuard<'_> {
    fn drop(&mut self) {
        if let Some(db) = self.db.take()
            && let Ok(mut idle) = self.pool.readers.lock()
            && idle.len() < self.pool.max_idle_readers
        {
            idle.push(db);
        }
    }
}

impl StateDbPool {
    /// Open or initialize `state.db` in WAL mode with one writer and a pre-warmed read pool.
    pub fn open(path: &Path) -> Result<Self, DbError> {
        let writer = StateDb::open(path)?;
        let initial_reader = StateDb::open_readonly(path)?;
        Ok(Self {
            db_path: path.to_path_buf(),
            writer: Mutex::new(writer),
            readers: Mutex::new(vec![initial_reader]),
            max_idle_readers: DEFAULT_MAX_IDLE_READERS,
        })
    }

    /// Check out a concurrent read-only [`StateDb`] without acquiring the writer lock.
    pub fn read(&self) -> Result<ReadDbGuard<'_>, DbError> {
        let cached = {
            let mut idle = self.readers.lock().map_err(|_| DbError::LockPoisoned)?;
            idle.pop()
        };
        let db = match cached {
            Some(conn) => conn,
            None => StateDb::open_readonly(&self.db_path)?,
        };
        Ok(ReadDbGuard {
            pool: self,
            db: Some(db),
        })
    }

    /// Acquire exclusive access to the single writer [`StateDb`].
    pub fn write(&self) -> Result<MutexGuard<'_, StateDb>, DbError> {
        self.writer.lock().map_err(|_| DbError::LockPoisoned)
    }

    /// Run a read-only query closure on a concurrent WAL reader connection.
    pub fn with_read<T, E>(&self, f: impl FnOnce(&StateDb) -> Result<T, E>) -> Result<T, E>
    where
        E: From<DbError>,
    {
        let guard = self.read()?;
        f(&guard)
    }

    /// Run a short mutating closure on the exclusive writer connection.
    pub fn with_write<T, E>(&self, f: impl FnOnce(&mut StateDb) -> Result<T, E>) -> Result<T, E>
    where
        E: From<DbError>,
    {
        let mut guard = self.write()?;
        f(&mut guard)
    }
}

impl StateDb {
    /// Open or create `state.db`, configure WAL + foreign keys + busy timeout, and apply schema v1.
    pub fn open(path: &Path) -> Result<Self, DbError> {
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 5000;",
        )?;
        let db = Self {
            conn,
            readonly: false,
        };
        db.migrate()?;
        db.ensure_trash_schema()?;
        db.ensure_audit_schema()?;
        Ok(db)
    }

    /// Open an existing WAL-initialized `state.db` in strict read-only mode
    /// (`SQLITE_OPEN_READ_ONLY` + `PRAGMA busy_timeout = 5000` + `PRAGMA query_only = ON`).
    pub fn open_readonly(path: &Path) -> Result<Self, DbError> {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(path, flags)?;
        conn.execute_batch(
            "PRAGMA busy_timeout = 5000;
             PRAGMA query_only = ON;",
        )?;
        Ok(Self {
            conn,
            readonly: true,
        })
    }

    /// Whether this handle was opened in strict read-only mode.
    pub fn is_readonly(&self) -> bool {
        self.readonly
    }

    /// Acquire SQLite's WAL writer lock immediately (`BEGIN IMMEDIATE`), rolling back on drop
    /// unless [`ImmediateWriteGuard::commit`] is called.
    pub fn begin_immediate(&mut self) -> Result<ImmediateWriteGuard<'_>, DbError> {
        self.conn.execute_batch("BEGIN IMMEDIATE;")?;
        Ok(ImmediateWriteGuard {
            db: self,
            committed: false,
        })
    }

    /// Return the active SQLite `journal_mode` pragma value (expected `"wal"`).
    pub fn journal_mode(&self) -> Result<String, DbError> {
        let mode: String = self
            .conn
            .query_row("PRAGMA journal_mode;", [], |row| row.get(0))?;
        Ok(mode)
    }

    /// List user table names in `state.db` (useful for diagnostics and tests).
    pub fn list_tables(&self) -> Result<HashSet<String>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
        )?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut out = HashSet::new();
        for r in rows {
            out.insert(r?);
        }
        Ok(out)
    }

    fn migrate(&self) -> Result<(), DbError> {
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_meta (
                key   TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS font_files (
                normalized_path TEXT PRIMARY KEY,
                original_path   TEXT NOT NULL,
                source          TEXT NOT NULL,
                format          TEXT NOT NULL,
                mtime_secs      INTEGER NOT NULL,
                mtime_nanos     INTEGER NOT NULL,
                file_size       INTEGER NOT NULL,
                file_hash       TEXT,
                updated_at      TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS faces (
                normalized_path       TEXT NOT NULL,
                face_index            INTEGER NOT NULL,
                original_path         TEXT NOT NULL,
                source                TEXT NOT NULL,
                format                TEXT NOT NULL,
                family                TEXT NOT NULL,
                localized_family      TEXT,
                style                 TEXT NOT NULL,
                postscript_name       TEXT,
                active                INTEGER NOT NULL DEFAULT 0,
                session_only          INTEGER NOT NULL DEFAULT 0,
                is_variable           INTEGER NOT NULL DEFAULT 0,
                weight_class          INTEGER NOT NULL DEFAULT 400,
                is_italic             INTEGER NOT NULL DEFAULT 0,
                glyph_count           INTEGER NOT NULL DEFAULT 0,
                char_count            INTEGER NOT NULL DEFAULT 0,
                cjk_count             INTEGER NOT NULL DEFAULT 0,
                scripts_json          TEXT NOT NULL DEFAULT '[]',
                opentype_features_json TEXT NOT NULL DEFAULT '[]',
                copyright             TEXT,
                license_text          TEXT,
                license_url           TEXT,
                version               TEXT,
                designer              TEXT,
                manufacturer          TEXT,
                file_size             INTEGER NOT NULL DEFAULT 0,
                file_hash             TEXT,
                cmap_ranges_json      TEXT NOT NULL DEFAULT '[]',
                PRIMARY KEY (normalized_path, face_index),
                FOREIGN KEY (normalized_path) REFERENCES font_files(normalized_path) ON DELETE CASCADE
            );

            CREATE INDEX IF NOT EXISTS idx_faces_family ON faces(family);
            CREATE INDEX IF NOT EXISTS idx_faces_source ON faces(source);
            CREATE INDEX IF NOT EXISTS idx_faces_active ON faces(active);

            CREATE TABLE IF NOT EXISTS active_faces (
                normalized_path TEXT NOT NULL,
                face_index      INTEGER NOT NULL,
                mode            TEXT NOT NULL,
                registry_value  TEXT,
                activated_at    TEXT NOT NULL,
                PRIMARY KEY (normalized_path, face_index)
            );

            CREATE TABLE IF NOT EXISTS family_curation (
                family          TEXT PRIMARY KEY,
                favorite        INTEGER NOT NULL DEFAULT 0,
                rating          INTEGER NOT NULL DEFAULT 0,
                notes           TEXT,
                license_verdict TEXT NOT NULL DEFAULT 'unknown',
                license_source  TEXT NOT NULL DEFAULT 'auto',
                updated_at      TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS tags (
                id        INTEGER PRIMARY KEY AUTOINCREMENT,
                name      TEXT NOT NULL UNIQUE,
                color_key TEXT NOT NULL DEFAULT 'blue'
            );

            CREATE TABLE IF NOT EXISTS family_tags (
                family TEXT NOT NULL,
                tag_id INTEGER NOT NULL,
                PRIMARY KEY (family, tag_id),
                FOREIGN KEY (tag_id) REFERENCES tags(id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS collections (
                id          INTEGER PRIMARY KEY AUTOINCREMENT,
                name        TEXT NOT NULL UNIQUE,
                description TEXT,
                created_at  TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS collection_families (
                collection_id INTEGER NOT NULL,
                family        TEXT NOT NULL,
                PRIMARY KEY (collection_id, family),
                FOREIGN KEY (collection_id) REFERENCES collections(id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS snapshots (
                id          TEXT PRIMARY KEY,
                name        TEXT NOT NULL,
                kind        TEXT NOT NULL DEFAULT 'manual',
                created_at  TEXT NOT NULL,
                note        TEXT
            );

            CREATE TABLE IF NOT EXISTS snapshot_faces (
                snapshot_id     TEXT NOT NULL,
                normalized_path TEXT NOT NULL,
                face_index      INTEGER NOT NULL,
                original_path   TEXT NOT NULL,
                family          TEXT NOT NULL,
                style           TEXT NOT NULL,
                PRIMARY KEY (snapshot_id, normalized_path, face_index),
                FOREIGN KEY (snapshot_id) REFERENCES snapshots(id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS trash_items (
                id            TEXT PRIMARY KEY,
                original_path TEXT NOT NULL,
                trash_path    TEXT NOT NULL,
                family        TEXT,
                file_size     INTEGER NOT NULL DEFAULT 0,
                deleted_at    TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS audit_log (
                id          INTEGER PRIMARY KEY AUTOINCREMENT,
                timestamp   TEXT NOT NULL,
                actor       TEXT NOT NULL,
                action      TEXT NOT NULL,
                target      TEXT,
                outcome     TEXT NOT NULL,
                detail_json TEXT
            );

            CREATE INDEX IF NOT EXISTS idx_audit_timestamp ON audit_log(timestamp);",
        )?;

        self.ensure_column("family_curation", "license_override", "TEXT")?;
        self.ensure_column("family_curation", "license_override_reason", "TEXT")?;
        self.ensure_column(
            "family_curation",
            "auto_license_verdict",
            "TEXT NOT NULL DEFAULT 'unknown'",
        )?;
        self.ensure_column(
            "family_curation",
            "auto_license_source",
            "TEXT NOT NULL DEFAULT 'none'",
        )?;
        self.ensure_column(
            "family_curation",
            "auto_license_evidence",
            "TEXT NOT NULL DEFAULT ''",
        )?;
        self.ensure_column(
            "family_curation",
            "license_evidence",
            "TEXT NOT NULL DEFAULT ''",
        )?;

        self.conn.execute(
            "INSERT OR REPLACE INTO schema_meta (key, value) VALUES ('schema_version', ?1)",
            params![SCHEMA_VERSION.to_string()],
        )?;
        Ok(())
    }

    fn ensure_column(&self, table: &str, column: &str, definition: &str) -> Result<(), DbError> {
        let mut stmt = self.conn.prepare(&format!("PRAGMA table_info({table})"))?;
        let cols = stmt.query_map([], |row| row.get::<_, String>(1))?;
        for col in cols {
            if col? == column {
                return Ok(());
            }
        }
        self.conn.execute(
            &format!("ALTER TABLE {table} ADD COLUMN {column} {definition}"),
            [],
        )?;
        Ok(())
    }
}

/// Extended cached file snapshot loaded once on a read connection for zero-write incremental scanning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedScanFile {
    pub normalized_path: String,
    pub mtime_secs: i64,
    pub mtime_nanos: u32,
    pub file_size: u64,
    pub source: Source,
    pub file_hash: Option<String>,
    pub face_count: usize,
    pub all_active: bool,
    pub any_active: bool,
    pub all_faces_match_source: bool,
    pub families: Vec<String>,
}

impl CachedScanFile {
    /// Whether `font_files.source` and every indexed face's `(source, active)` already match `(source, active)`.
    pub fn matches_source_and_active(&self, source: Source, active: bool) -> bool {
        if self.source != source || !self.all_faces_match_source {
            return false;
        }
        if active {
            self.all_active
        } else {
            !self.any_active
        }
    }
}

impl StateDb {
    /// Cumulative count of rows inserted, modified, or deleted on this SQLite connection.
    pub fn total_changes(&self) -> u64 {
        self.conn.total_changes()
    }

    /// Fetch cached file stamps keyed by `normalized_path` for incremental scanning.
    pub fn get_cached_files(&self) -> Result<HashMap<String, CachedFileMeta>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT normalized_path, mtime_secs, mtime_nanos, file_size, source FROM font_files",
        )?;
        let rows = stmt.query_map([], |row| {
            let normalized_path: String = row.get(0)?;
            let mtime_secs: i64 = row.get(1)?;
            let mtime_nanos: i64 = row.get(2)?;
            let file_size: i64 = row.get(3)?;
            let source_str: String = row.get(4)?;
            Ok(CachedFileMeta {
                normalized_path,
                mtime_secs,
                mtime_nanos: mtime_nanos.max(0) as u32,
                file_size: file_size.max(0) as u64,
                source: Source::parse(&source_str).unwrap_or(Source::Library),
            })
        })?;
        let mut out = HashMap::new();
        for row in rows {
            let meta = row?;
            out.insert(meta.normalized_path.clone(), meta);
        }
        Ok(out)
    }

    /// Fetch cached file stamps together with aggregated face activation state and family membership
    /// in a single read-only pass so unchanged warm files require zero SQLite writes.
    pub fn get_cached_scan_files(&self) -> Result<HashMap<String, CachedScanFile>, DbError> {
        let mut out = HashMap::new();
        {
            let mut stmt = self.conn.prepare(
                "SELECT normalized_path, mtime_secs, mtime_nanos, file_size, source, file_hash FROM font_files",
            )?;
            let rows = stmt.query_map([], |row| {
                let normalized_path: String = row.get(0)?;
                let mtime_secs: i64 = row.get(1)?;
                let mtime_nanos: i64 = row.get(2)?;
                let file_size: i64 = row.get(3)?;
                let source_str: String = row.get(4)?;
                let file_hash: Option<String> = row.get(5)?;
                Ok(CachedScanFile {
                    normalized_path,
                    mtime_secs,
                    mtime_nanos: mtime_nanos.max(0) as u32,
                    file_size: file_size.max(0) as u64,
                    source: Source::parse(&source_str).unwrap_or(Source::Library),
                    file_hash,
                    face_count: 0,
                    all_active: true,
                    any_active: false,
                    all_faces_match_source: true,
                    families: Vec::new(),
                })
            })?;
            for row in rows {
                let entry = row?;
                out.insert(entry.normalized_path.clone(), entry);
            }
        }

        if !out.is_empty() {
            let mut face_stmt = self
                .conn
                .prepare("SELECT normalized_path, source, active, family FROM faces")?;
            let face_rows = face_stmt.query_map([], |row| {
                let norm: String = row.get(0)?;
                let src_str: String = row.get(1)?;
                let active_int: i32 = row.get(2)?;
                let family: String = row.get(3)?;
                Ok((
                    norm,
                    Source::parse(&src_str).unwrap_or(Source::Library),
                    active_int != 0,
                    family,
                ))
            })?;
            for row in face_rows {
                let (norm, face_src, face_active, family) = row?;
                if let Some(entry) = out.get_mut(&norm) {
                    entry.face_count += 1;
                    entry.all_active &= face_active;
                    entry.any_active |= face_active;
                    entry.all_faces_match_source &= face_src == entry.source;
                    if !entry.families.contains(&family) {
                        entry.families.push(family);
                    }
                }
            }
        }
        Ok(out)
    }

    /// Update active flag for all cached faces of a file when cache hits without re-parsing.
    pub fn update_file_active_state(
        &mut self,
        normalized_path: &str,
        source: Source,
        active: bool,
    ) -> Result<(), DbError> {
        self.conn.execute(
            "UPDATE faces SET active = ?1, source = ?2 WHERE normalized_path = ?3",
            params![i32::from(active), source.as_str(), normalized_path],
        )?;
        self.conn.execute(
            "UPDATE font_files SET source = ?1 WHERE normalized_path = ?2",
            params![source.as_str(), normalized_path],
        )?;
        Ok(())
    }

    /// Batch-update active flags and sources for cached files inside a single short transaction.
    pub fn batch_update_file_active_states(
        &mut self,
        updates: &[(String, Source, bool)],
    ) -> Result<(), DbError> {
        if updates.is_empty() {
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        {
            let mut upd_faces =
                tx.prepare("UPDATE faces SET active = ?1, source = ?2 WHERE normalized_path = ?3")?;
            let mut upd_files =
                tx.prepare("UPDATE font_files SET source = ?1 WHERE normalized_path = ?2")?;
            for (normalized_path, source, active) in updates {
                let src = source.as_str();
                upd_faces.execute(params![i32::from(*active), src, normalized_path])?;
                upd_files.execute(params![src, normalized_path])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Insert or replace a scanned file record and all its parsed faces atomically.
    pub fn upsert_file_and_faces(
        &mut self,
        file: &ScannedFileRecord,
        faces: &[Face],
    ) -> Result<(), DbError> {
        let now = chrono::Utc::now().to_rfc3339();
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO font_files (
                normalized_path, original_path, source, format,
                mtime_secs, mtime_nanos, file_size, file_hash, updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
            ON CONFLICT(normalized_path) DO UPDATE SET
                original_path = excluded.original_path,
                source = excluded.source,
                format = excluded.format,
                mtime_secs = excluded.mtime_secs,
                mtime_nanos = excluded.mtime_nanos,
                file_size = excluded.file_size,
                file_hash = excluded.file_hash,
                updated_at = excluded.updated_at",
            params![
                file.normalized_path,
                file.original_path.to_string_lossy().as_ref(),
                file.source.as_str(),
                file.format.as_str(),
                file.mtime_secs,
                i64::from(file.mtime_nanos),
                file.file_size as i64,
                file.file_hash,
                now,
            ],
        )?;

        tx.execute(
            "DELETE FROM faces WHERE normalized_path = ?1",
            params![file.normalized_path],
        )?;

        {
            let mut insert_face = tx.prepare(
                "INSERT INTO faces (
                    normalized_path, face_index, original_path, source, format,
                    family, localized_family, style, postscript_name,
                    active, session_only, is_variable, weight_class, is_italic,
                    glyph_count, char_count, cjk_count,
                    scripts_json, opentype_features_json,
                    copyright, license_text, license_url, version, designer, manufacturer,
                    file_size, file_hash, cmap_ranges_json
                ) VALUES (
                    ?1, ?2, ?3, ?4, ?5,
                    ?6, ?7, ?8, ?9,
                    ?10, ?11, ?12, ?13, ?14,
                    ?15, ?16, ?17,
                    ?18, ?19,
                    ?20, ?21, ?22, ?23, ?24, ?25,
                    ?26, ?27, ?28
                )",
            )?;

            for face in faces {
                let scripts_json = serde_json::to_string(&face.scripts)?;
                let features_json = serde_json::to_string(&face.opentype_features)?;
                let cmap_json = serde_json::to_string(&face.cmap_ranges)?;
                insert_face.execute(params![
                    file.normalized_path,
                    i64::from(face.id.index),
                    face.id.path.to_string_lossy().as_ref(),
                    face.source.as_str(),
                    face.format.as_str(),
                    face.family,
                    face.localized_family,
                    face.style,
                    face.postscript_name,
                    i32::from(face.active),
                    i32::from(face.session_only),
                    i32::from(face.is_variable),
                    i64::from(face.weight_class),
                    i32::from(face.is_italic),
                    i64::from(face.glyph_count),
                    i64::from(face.char_count),
                    i64::from(face.cjk_count),
                    scripts_json,
                    features_json,
                    face.copyright,
                    face.license_text,
                    face.license_url,
                    face.version,
                    face.designer,
                    face.manufacturer,
                    face.file_size as i64,
                    face.file_hash,
                    cmap_json,
                ])?;
            }
        }

        tx.commit()?;
        Ok(())
    }

    /// Insert or replace a batch of scanned file records and their parsed faces inside a single
    /// short transaction, preparing SQL statements once across the entire batch.
    pub fn batch_upsert_files_and_faces(
        &mut self,
        batch: &[(ScannedFileRecord, Vec<Face>)],
    ) -> Result<(), DbError> {
        if batch.is_empty() {
            return Ok(());
        }
        let now = chrono::Utc::now().to_rfc3339();
        let tx = self.conn.transaction()?;
        {
            let mut upsert_file = tx.prepare(
                "INSERT INTO font_files (
                    normalized_path, original_path, source, format,
                    mtime_secs, mtime_nanos, file_size, file_hash, updated_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                ON CONFLICT(normalized_path) DO UPDATE SET
                    original_path = excluded.original_path,
                    source = excluded.source,
                    format = excluded.format,
                    mtime_secs = excluded.mtime_secs,
                    mtime_nanos = excluded.mtime_nanos,
                    file_size = excluded.file_size,
                    file_hash = excluded.file_hash,
                    updated_at = excluded.updated_at",
            )?;
            let mut delete_faces = tx.prepare("DELETE FROM faces WHERE normalized_path = ?1")?;
            let mut insert_face = tx.prepare(
                "INSERT INTO faces (
                    normalized_path, face_index, original_path, source, format,
                    family, localized_family, style, postscript_name,
                    active, session_only, is_variable, weight_class, is_italic,
                    glyph_count, char_count, cjk_count,
                    scripts_json, opentype_features_json,
                    copyright, license_text, license_url, version, designer, manufacturer,
                    file_size, file_hash, cmap_ranges_json
                ) VALUES (
                    ?1, ?2, ?3, ?4, ?5,
                    ?6, ?7, ?8, ?9,
                    ?10, ?11, ?12, ?13, ?14,
                    ?15, ?16, ?17,
                    ?18, ?19,
                    ?20, ?21, ?22, ?23, ?24, ?25,
                    ?26, ?27, ?28
                )",
            )?;

            for (file, faces) in batch {
                upsert_file.execute(params![
                    file.normalized_path,
                    file.original_path.to_string_lossy().as_ref(),
                    file.source.as_str(),
                    file.format.as_str(),
                    file.mtime_secs,
                    i64::from(file.mtime_nanos),
                    file.file_size as i64,
                    file.file_hash,
                    now,
                ])?;
                delete_faces.execute(params![file.normalized_path])?;

                for face in faces {
                    let scripts_json = serde_json::to_string(&face.scripts)?;
                    let features_json = serde_json::to_string(&face.opentype_features)?;
                    let cmap_json = serde_json::to_string(&face.cmap_ranges)?;
                    insert_face.execute(params![
                        file.normalized_path,
                        i64::from(face.id.index),
                        face.id.path.to_string_lossy().as_ref(),
                        face.source.as_str(),
                        face.format.as_str(),
                        face.family,
                        face.localized_family,
                        face.style,
                        face.postscript_name,
                        i32::from(face.active),
                        i32::from(face.session_only),
                        i32::from(face.is_variable),
                        i64::from(face.weight_class),
                        i32::from(face.is_italic),
                        i64::from(face.glyph_count),
                        i64::from(face.char_count),
                        i64::from(face.cjk_count),
                        scripts_json,
                        features_json,
                        face.copyright,
                        face.license_text,
                        face.license_url,
                        face.version,
                        face.designer,
                        face.manufacturer,
                        face.file_size as i64,
                        face.file_hash,
                        cmap_json,
                    ])?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Delete any `font_files` rows not present in `keep_keys` (cascading to `faces`).
    /// Leaves `family_curation` untouched so user curation survives delete/re-import.
    pub fn remove_missing_files(&mut self, keep_keys: &HashSet<String>) -> Result<usize, DbError> {
        let existing: Vec<String> = {
            let mut stmt = self
                .conn
                .prepare("SELECT normalized_path FROM font_files")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            let mut keys = Vec::new();
            for row in rows {
                keys.push(row?);
            }
            keys
        };

        let to_remove: Vec<String> = existing
            .into_iter()
            .filter(|k| !keep_keys.contains(k))
            .collect();
        if to_remove.is_empty() {
            return Ok(0);
        }

        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare("DELETE FROM font_files WHERE normalized_path = ?1")?;
            for key in &to_remove {
                stmt.execute(params![key])?;
            }
        }
        tx.commit()?;
        Ok(to_remove.len())
    }

    /// Delete the specified `font_files` keys in a single batch transaction (cascading to `faces`),
    /// leaving `family_curation` intact and performing zero SQLite operations when `keys` is empty.
    pub fn remove_files_by_keys(&mut self, keys: &[String]) -> Result<usize, DbError> {
        if keys.is_empty() {
            return Ok(0);
        }
        let tx = self.conn.transaction()?;
        let mut removed = 0usize;
        {
            let mut stmt = tx.prepare("DELETE FROM font_files WHERE normalized_path = ?1")?;
            for key in keys {
                removed += stmt.execute(params![key])?;
            }
        }
        tx.commit()?;
        Ok(removed)
    }

    /// Set or update curation fields for a **Family**.
    pub fn set_family_curation(
        &mut self,
        family: &str,
        favorite: bool,
        rating: u8,
        notes: Option<&str>,
        license_verdict: LicenseVerdict,
        license_source: LicenseSource,
    ) -> Result<(), DbError> {
        let now = chrono::Utc::now().to_rfc3339();
        let override_val = match license_source {
            LicenseSource::Manual => Some(license_verdict.as_str()),
            LicenseSource::Auto => None,
        };
        let evidence = match license_source {
            LicenseSource::Manual => "Manual override",
            LicenseSource::Auto => "",
        };
        self.conn.execute(
            "INSERT INTO family_curation (
                family, favorite, rating, notes, license_verdict, license_source,
                license_override, license_evidence, updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
            ON CONFLICT(family) DO UPDATE SET
                favorite = excluded.favorite,
                rating = excluded.rating,
                notes = excluded.notes,
                license_verdict = excluded.license_verdict,
                license_source = excluded.license_source,
                license_override = excluded.license_override,
                license_evidence = CASE
                    WHEN excluded.license_override IS NOT NULL THEN excluded.license_evidence
                    ELSE family_curation.auto_license_evidence
                END,
                updated_at = excluded.updated_at",
            params![
                family,
                i32::from(favorite),
                i64::from(rating.min(5)),
                notes,
                license_verdict.as_str(),
                license_source.as_str(),
                override_val,
                evidence,
                now,
            ],
        )?;
        Ok(())
    }

    /// Set or clear a manual **License verdict** override for a **Family**.
    ///
    /// - `Some(verdict)` persists the override and always beats the automatic verdict.
    /// - `None` clears the override and immediately reverts to the stored automatic verdict.
    pub fn set_license_override(
        &mut self,
        family: &str,
        verdict: Option<LicenseVerdict>,
        reason: Option<&str>,
    ) -> Result<LicenseAssessment, DbError> {
        let now = chrono::Utc::now().to_rfc3339();
        let existing_auto: Option<(String, String, String)> = self
            .conn
            .query_row(
                "SELECT auto_license_verdict, auto_license_source, auto_license_evidence
                 FROM family_curation WHERE family = ?1",
                params![family],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;

        match verdict {
            Some(v) => {
                let clean_reason = reason.map(str::trim).filter(|s| !s.is_empty());
                let evidence = clean_reason.unwrap_or("Manual override").to_owned();
                self.conn.execute(
                    "INSERT INTO family_curation (
                        family, favorite, rating, notes,
                        license_verdict, license_source, license_override, license_override_reason,
                        license_evidence, updated_at
                    ) VALUES (?1, 0, 0, NULL, ?2, 'manual', ?2, ?3, ?4, ?5)
                    ON CONFLICT(family) DO UPDATE SET
                        license_verdict = excluded.license_verdict,
                        license_source = 'manual',
                        license_override = excluded.license_override,
                        license_override_reason = excluded.license_override_reason,
                        license_evidence = excluded.license_evidence,
                        updated_at = excluded.updated_at",
                    params![family, v.as_str(), clean_reason, evidence, now],
                )?;
                Ok(LicenseAssessment {
                    verdict: v,
                    source: DetailLicenseSource::ManualOverride,
                    evidence,
                })
            }
            None => {
                let fallback = match existing_auto {
                    Some((v_str, s_str, ev)) => LicenseAssessment {
                        verdict: LicenseVerdict::parse(&v_str),
                        source: DetailLicenseSource::parse(&s_str),
                        evidence: if ev.is_empty() {
                            LicenseAssessment::default().evidence
                        } else {
                            ev
                        },
                    },
                    None => LicenseAssessment::default(),
                };
                self.conn.execute(
                    "INSERT INTO family_curation (
                        family, favorite, rating, notes,
                        license_verdict, license_source, license_override, license_override_reason,
                        license_evidence, updated_at
                    ) VALUES (?1, 0, 0, NULL, ?2, 'auto', NULL, NULL, ?3, ?4)
                    ON CONFLICT(family) DO UPDATE SET
                        license_verdict = excluded.license_verdict,
                        license_source = 'auto',
                        license_override = NULL,
                        license_override_reason = NULL,
                        license_evidence = excluded.license_evidence,
                        updated_at = excluded.updated_at",
                    params![family, fallback.verdict.as_str(), fallback.evidence, now],
                )?;
                Ok(fallback)
            }
        }
    }

    /// Read the effective **LicenseAssessment** (verdict, detailed source, evidence) for a **Family**.
    pub fn get_family_license_assessment(
        &self,
        family: &str,
    ) -> Result<LicenseAssessment, DbError> {
        struct CurationLicenseRow {
            override_verdict: Option<String>,
            override_reason: Option<String>,
            auto_verdict: String,
            auto_source: String,
            auto_evidence: String,
            eff_verdict: String,
            eff_source: String,
            eff_evidence: String,
        }

        let row = self
            .conn
            .query_row(
                "SELECT
                    license_override, license_override_reason,
                    auto_license_verdict, auto_license_source, auto_license_evidence,
                    license_verdict, license_source, license_evidence
                 FROM family_curation WHERE family = ?1",
                params![family],
                |r| {
                    Ok(CurationLicenseRow {
                        override_verdict: r.get(0)?,
                        override_reason: r.get(1)?,
                        auto_verdict: r.get(2)?,
                        auto_source: r.get(3)?,
                        auto_evidence: r.get(4)?,
                        eff_verdict: r.get(5)?,
                        eff_source: r.get(6)?,
                        eff_evidence: r.get(7)?,
                    })
                },
            )
            .optional()?;

        let Some(CurationLicenseRow {
            override_verdict,
            override_reason,
            auto_verdict,
            auto_source,
            auto_evidence,
            eff_verdict,
            eff_source,
            eff_evidence,
        }) = row
        else {
            return Ok(LicenseAssessment::default());
        };

        if let Some(ov) = override_verdict {
            let evidence = override_reason
                .filter(|s| !s.trim().is_empty())
                .or_else(|| (!eff_evidence.is_empty()).then_some(eff_evidence))
                .unwrap_or_else(|| "Manual override".into());
            return Ok(LicenseAssessment {
                verdict: LicenseVerdict::parse(&ov),
                source: DetailLicenseSource::ManualOverride,
                evidence,
            });
        }
        if eff_source == "manual" {
            return Ok(LicenseAssessment {
                verdict: LicenseVerdict::parse(&eff_verdict),
                source: DetailLicenseSource::ManualOverride,
                evidence: if eff_evidence.is_empty() {
                    "Manual override".into()
                } else {
                    eff_evidence
                },
            });
        }
        Ok(LicenseAssessment {
            verdict: LicenseVerdict::parse(&auto_verdict),
            source: DetailLicenseSource::parse(&auto_source),
            evidence: if auto_evidence.is_empty() {
                LicenseAssessment::default().evidence
            } else {
                auto_evidence
            },
        })
    }

    /// Persist auto-computed license assessments for indexed families without clobbering
    /// any manual overrides in `family_curation`.
    pub fn upsert_auto_license_verdicts(
        &mut self,
        assessments: &[(String, LicenseAssessment)],
    ) -> Result<(), DbError> {
        if assessments.is_empty() {
            return Ok(());
        }
        let now = chrono::Utc::now().to_rfc3339();
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO family_curation (
                    family, favorite, rating, notes,
                    license_verdict, license_source, license_evidence,
                    auto_license_verdict, auto_license_source, auto_license_evidence,
                    updated_at
                ) VALUES (?1, 0, 0, NULL, ?2, 'auto', ?3, ?2, ?4, ?3, ?5)
                ON CONFLICT(family) DO UPDATE SET
                    auto_license_verdict = excluded.auto_license_verdict,
                    auto_license_source = excluded.auto_license_source,
                    auto_license_evidence = excluded.auto_license_evidence,
                    license_verdict = CASE
                        WHEN family_curation.license_override IS NOT NULL
                             OR family_curation.license_source = 'manual'
                        THEN family_curation.license_verdict
                        ELSE excluded.license_verdict
                    END,
                    license_source = CASE
                        WHEN family_curation.license_override IS NOT NULL
                             OR family_curation.license_source = 'manual'
                        THEN family_curation.license_source
                        ELSE 'auto'
                    END,
                    license_evidence = CASE
                        WHEN family_curation.license_override IS NOT NULL
                             OR family_curation.license_source = 'manual'
                        THEN family_curation.license_evidence
                        ELSE excluded.license_evidence
                    END,
                    updated_at = excluded.updated_at",
            )?;
            for (family, assessment) in assessments {
                stmt.execute(params![
                    family,
                    assessment.verdict.as_str(),
                    assessment.evidence,
                    assessment.source.as_str(),
                    now,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Load per-family face metadata inputs needed by the automatic license classifier.
    pub fn load_family_license_inputs(
        &self,
    ) -> Result<HashMap<String, Vec<LicenseFaceInput>>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT family, original_path, copyright, license_text, license_url, manufacturer
             FROM faces
             ORDER BY family ASC, original_path ASC, face_index ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            let family: String = row.get(0)?;
            let original_path: String = row.get(1)?;
            let copyright: Option<String> = row.get(2)?;
            let license_text: Option<String> = row.get(3)?;
            let license_url: Option<String> = row.get(4)?;
            let manufacturer: Option<String> = row.get(5)?;
            Ok((
                family,
                LicenseFaceInput {
                    path: PathBuf::from(original_path),
                    copyright,
                    license_text,
                    license_url,
                    manufacturer,
                },
            ))
        })?;
        let mut out: HashMap<String, Vec<LicenseFaceInput>> = HashMap::new();
        for r in rows {
            let (fam, input) = r?;
            out.entry(fam).or_default().push(input);
        }
        Ok(out)
    }

    /// Load per-family face metadata inputs ONLY for the specified affected `families` using
    /// `idx_faces_family`, skipping untouched cached families on incremental scans.
    pub fn load_family_license_inputs_for_families(
        &self,
        families: &BTreeSet<String>,
    ) -> Result<HashMap<String, Vec<LicenseFaceInput>>, DbError> {
        if families.is_empty() {
            return Ok(HashMap::new());
        }
        let mut stmt = self.conn.prepare(
            "SELECT original_path, copyright, license_text, license_url, manufacturer
             FROM faces
             WHERE family = ?1
             ORDER BY original_path ASC, face_index ASC",
        )?;
        let mut out: HashMap<String, Vec<LicenseFaceInput>> = HashMap::new();
        for family in families {
            let rows = stmt.query_map(params![family], |row| {
                let original_path: String = row.get(0)?;
                let copyright: Option<String> = row.get(1)?;
                let license_text: Option<String> = row.get(2)?;
                let license_url: Option<String> = row.get(3)?;
                let manufacturer: Option<String> = row.get(4)?;
                Ok(LicenseFaceInput {
                    path: PathBuf::from(original_path),
                    copyright,
                    license_text,
                    license_url,
                    manufacturer,
                })
            })?;
            let mut inputs = Vec::new();
            for r in rows {
                inputs.push(r?);
            }
            if !inputs.is_empty() {
                out.insert(family.clone(), inputs);
            }
        }
        Ok(out)
    }

    /// Aggregate all indexed faces into **FamilySummary** records, apply multi-dimensional
    /// filters, compute **LicenseCoverage**, sort, and paginate.
    ///
    /// Lazily projects `scripts_json`, `opentype_features_json`, and `cmap_ranges_json` ONLY
    /// when the corresponding filter criterion is active.
    pub fn query_families(
        &self,
        filter: &FamilyFilter,
        limit: usize,
        offset: usize,
    ) -> Result<FamilyQueryResult, DbError> {
        let script_q = filter
            .script
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let feature_q = filter
            .opentype_feature
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let all = self.load_family_records(script_q.is_some(), feature_q.is_some())?;
        let (filtered, coverage) = self.filter_and_sort_family_records(all, filter)?;

        let total = filtered.len();
        let items = filtered
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(|r| r.summary)
            .collect();
        Ok(FamilyQueryResult {
            items,
            total,
            coverage,
        })
    }

    fn filter_and_sort_family_records(
        &self,
        all: Vec<FamilyRecord>,
        filter: &FamilyFilter,
    ) -> Result<(Vec<FamilyRecord>, LicenseCoverage), DbError> {
        let search_lc = filter
            .search
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);
        let contains_chars = filter
            .contains_chars
            .as_deref()
            .filter(|s| s.chars().any(|c| !c.is_whitespace()));
        let script_q = filter
            .script
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let feature_q = filter
            .opentype_feature
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let mut filtered: Vec<FamilyRecord> = all
            .into_iter()
            .filter(|rec| match filter.scope {
                FamilyScope::All => true,
                FamilyScope::Favorites => rec.summary.favorite,
                FamilyScope::RecentImports => rec.is_recent_import,
                FamilyScope::Active => rec.summary.active_face_count > 0,
                FamilyScope::SessionActive => rec.session_active_face_count > 0,
                FamilyScope::Inactive => rec.summary.active_face_count == 0,
                FamilyScope::System => rec.summary.sources.contains(&Source::System),
                FamilyScope::Collection(id) => rec.collection_ids.contains(&id),
                FamilyScope::Tag(id) => rec.tag_ids.contains(&id),
            })
            .filter(|rec| match &search_lc {
                None => true,
                Some(q) => {
                    rec.summary.family.to_lowercase().contains(q)
                        || rec
                            .summary
                            .localized_family
                            .as_deref()
                            .is_some_and(|loc| loc.to_lowercase().contains(q))
                        || rec
                            .postscript_names
                            .iter()
                            .any(|ps| ps.to_lowercase().contains(q))
                }
            })
            .filter(|rec| match filter.format {
                None => true,
                Some(fmt) => rec.summary.formats.contains(&fmt),
            })
            .filter(|rec| !filter.variable_only || rec.summary.has_variable)
            .filter(|rec| match script_q {
                None => true,
                Some(s) => matches_script(&rec.scripts, s),
            })
            .filter(|rec| match feature_q {
                None => true,
                Some(f) => matches_opentype_feature(&rec.opentype_features, f),
            })
            .filter(|rec| match filter.license {
                None => true,
                Some(lic) => lic.matches(rec.summary.license_verdict),
            })
            .collect();

        if let Some(chars) = contains_chars {
            self.retain_families_matching_chars(&mut filtered, chars)?;
        }

        let mut coverage = LicenseCoverage::default();
        for rec in &filtered {
            coverage.record(rec.summary.face_count, rec.summary.license_verdict);
        }

        sort_family_records(&mut filtered, filter.sort);
        Ok((filtered, coverage))
    }

    fn retain_families_matching_chars(
        &self,
        candidates: &mut Vec<FamilyRecord>,
        chars: &str,
    ) -> Result<(), DbError> {
        if candidates.is_empty() {
            return Ok(());
        }
        if candidates.len() <= 64 {
            let mut stmt = self
                .conn
                .prepare("SELECT cmap_ranges_json FROM faces WHERE family = ?1")?;
            let mut kept = Vec::with_capacity(candidates.len());
            for rec in candidates.drain(..) {
                let mut rows = stmt.query(params![rec.summary.family])?;
                let mut union_ranges: Vec<(u32, u32)> = Vec::new();
                while let Some(row) = rows.next()? {
                    let cmap_json: String = row.get(0)?;
                    let ranges: Vec<(u32, u32)> = parse_json_vec_or_empty(&cmap_json)?;
                    union_ranges.extend(ranges);
                }
                let merged = merge_cmap_ranges(union_ranges);
                if ranges_contain_all_chars(&merged, chars) {
                    kept.push(rec);
                }
            }
            *candidates = kept;
        } else {
            let mut by_family: HashMap<String, Vec<(u32, u32)>> =
                HashMap::with_capacity(candidates.len());
            for rec in candidates.iter() {
                by_family.insert(rec.summary.family.clone(), Vec::new());
            }
            let mut stmt = self
                .conn
                .prepare("SELECT family, cmap_ranges_json FROM faces")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let family: String = row.get(0)?;
                if let Some(acc) = by_family.get_mut(&family) {
                    let cmap_json: String = row.get(1)?;
                    let ranges: Vec<(u32, u32)> = parse_json_vec_or_empty(&cmap_json)?;
                    acc.extend(ranges);
                }
            }
            candidates.retain(|rec| {
                by_family.remove(&rec.summary.family).is_some_and(|ranges| {
                    ranges_contain_all_chars(&merge_cmap_ranges(ranges), chars)
                })
            });
        }
        Ok(())
    }

    /// Aggregate all indexed faces into **FamilySummary** records, apply filters, and paginate.
    pub fn list_families(
        &self,
        filter: &FamilyFilter,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<FamilySummary>, usize), DbError> {
        let res = self.query_families(filter, limit, offset)?;
        Ok((res.items, res.total))
    }

    /// Query slim **Face** records with full multi-dimensional filters, coverage, sort, and pagination.
    ///
    /// Lazily projects `cmap_ranges_json` and `opentype_features_json` ONLY when their corresponding
    /// filter is active; when `script` filter is absent, `scripts_json` is fetched only for the
    /// paginated output window (`<= limit` faces).
    pub fn query_faces(
        &self,
        filter: &FaceFilter,
        limit: usize,
        offset: usize,
    ) -> Result<FaceQueryResult, DbError> {
        let search_lc = filter
            .search
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);
        let contains_chars = filter
            .contains_chars
            .as_deref()
            .filter(|s| s.chars().any(|c| !c.is_whitespace()));
        let script_q = filter
            .script
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let feature_q = filter
            .opentype_feature
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let recent_cutoff = Utc::now() - Duration::days(RECENT_IMPORT_WINDOW_DAYS);

        let curation = self.load_curation_lookup_map()?;
        let scope_allowlist: Option<HashSet<String>> = match filter.scope {
            FamilyScope::Collection(col_id) => {
                let mut stmt = self
                    .conn
                    .prepare("SELECT family FROM collection_families WHERE collection_id = ?1")?;
                let rows = stmt.query_map(params![col_id], |r| r.get::<_, String>(0))?;
                let mut set = HashSet::new();
                for r in rows {
                    set.insert(r?.trim().to_lowercase());
                }
                Some(set)
            }
            FamilyScope::Tag(tag_id) => {
                let mut stmt = self
                    .conn
                    .prepare("SELECT family FROM family_tags WHERE tag_id = ?1")?;
                let rows = stmt.query_map(params![tag_id], |r| r.get::<_, String>(0))?;
                let mut set = HashSet::new();
                for r in rows {
                    set.insert(r?.trim().to_lowercase());
                }
                Some(set)
            }
            _ => None,
        };
        let family_face_counts: Option<HashMap<String, usize>> =
            if filter.sort == SortOrder::FacesDesc {
                let mut stmt = self
                    .conn
                    .prepare("SELECT family, COUNT(*) FROM faces GROUP BY family")?;
                let rows = stmt.query_map([], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?.max(0) as usize))
                })?;
                let mut counts = HashMap::new();
                for r in rows {
                    let (fam, cnt) = r?;
                    counts.insert(fam, cnt);
                }
                Some(counts)
            } else {
                None
            };

        let need_scripts = script_q.is_some();
        let need_features = feature_q.is_some();
        let need_cmap = contains_chars.is_some();

        let mut sql = String::from(
            "SELECT
                f.normalized_path, f.original_path, f.face_index, f.source, f.format,
                f.family, f.localized_family, f.style, f.postscript_name,
                f.active, f.session_only, f.is_variable, f.weight_class, f.is_italic,
                f.glyph_count, f.char_count, f.cjk_count,
                ff.mtime_secs, ff.mtime_nanos, ff.updated_at",
        );
        let mut next_col = 20usize;
        let scripts_col = if need_scripts {
            sql.push_str(", f.scripts_json");
            let idx = next_col;
            next_col += 1;
            Some(idx)
        } else {
            None
        };
        let features_col = if need_features {
            sql.push_str(", f.opentype_features_json");
            let idx = next_col;
            next_col += 1;
            Some(idx)
        } else {
            None
        };
        let cmap_col = if need_cmap {
            sql.push_str(", f.cmap_ranges_json");
            let idx = next_col;
            Some(idx)
        } else {
            None
        };
        sql.push_str(
            " FROM faces f
              JOIN font_files ff ON ff.normalized_path = f.normalized_path",
        );

        struct FaceRow {
            norm_path: String,
            slim: FaceSlim,
            verdict: LicenseVerdict,
            family_face_count: usize,
            mtime: (i64, u32),
            updated_at: String,
        }

        let mut matched: Vec<FaceRow> = Vec::new();
        {
            let mut stmt = self.conn.prepare(&sql)?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let norm_path: String = row.get(0)?;
                let path: String = row.get(1)?;
                let index: i64 = row.get(2)?;
                let source_s: String = row.get(3)?;
                let format_s: String = row.get(4)?;
                let family: String = row.get(5)?;
                let localized_family: Option<String> = row.get(6)?;
                let style: String = row.get(7)?;
                let postscript_name: Option<String> = row.get(8)?;
                let active_i: i32 = row.get(9)?;
                let session_only_i: i32 = row.get(10)?;
                let is_variable_i: i32 = row.get(11)?;
                let weight_class_i: i64 = row.get(12)?;
                let is_italic_i: i32 = row.get(13)?;
                let glyph_count_i: i64 = row.get(14)?;
                let char_count_i: i64 = row.get(15)?;
                let cjk_count_i: i64 = row.get(16)?;
                let mtime_secs: i64 = row.get(17)?;
                let mtime_nanos: i64 = row.get(18)?;
                let updated_at: String = row.get(19)?;

                let source = Source::parse(&source_s).unwrap_or(Source::Library);
                let format = FontFormat::parse(&format_s).unwrap_or(FontFormat::Ttf);
                let active = active_i != 0;
                let session_only = session_only_i != 0;
                let is_variable = is_variable_i != 0;
                let mtime = (mtime_secs, mtime_nanos.max(0) as u32);

                if let Some(ref fam) = filter.family
                    && !family.eq_ignore_ascii_case(fam)
                {
                    continue;
                }
                if let Some(src) = filter.source
                    && source != src
                {
                    continue;
                }
                if let Some(act) = filter.active
                    && active != act
                {
                    continue;
                }

                let norm_family = family.trim().to_lowercase();
                let cur = curation.get(&norm_family).copied().unwrap_or_default();
                let is_fav = cur.favorite;
                let verdict = cur.verdict;

                let scope_ok = match filter.scope {
                    FamilyScope::All => true,
                    FamilyScope::Favorites => is_fav,
                    FamilyScope::RecentImports => {
                        source == Source::Library
                            && is_recent_timestamp(&updated_at, mtime.0, recent_cutoff)
                    }
                    FamilyScope::Active => active,
                    FamilyScope::SessionActive => active && session_only,
                    FamilyScope::Inactive => !active,
                    FamilyScope::System => source == Source::System,
                    FamilyScope::Collection(_) | FamilyScope::Tag(_) => scope_allowlist
                        .as_ref()
                        .is_some_and(|set| set.contains(&norm_family)),
                };
                if !scope_ok {
                    continue;
                }
                if let Some(ref q) = search_lc {
                    let hit = family.to_lowercase().contains(q)
                        || localized_family
                            .as_deref()
                            .is_some_and(|loc| loc.to_lowercase().contains(q))
                        || postscript_name
                            .as_deref()
                            .is_some_and(|ps| ps.to_lowercase().contains(q));
                    if !hit {
                        continue;
                    }
                }
                if let Some(fmt) = filter.format
                    && format != fmt
                {
                    continue;
                }
                if filter.variable_only && !is_variable {
                    continue;
                }
                if let Some(lic) = filter.license
                    && !lic.matches(verdict)
                {
                    continue;
                }

                let mut scripts: Vec<String> = Vec::new();
                if let (Some(s_q), Some(col)) = (script_q, scripts_col) {
                    let raw_s: String = row.get(col)?;
                    scripts = parse_json_vec_or_empty(&raw_s)?;
                    if !matches_script(&scripts, s_q) {
                        continue;
                    }
                }
                if let (Some(f_q), Some(col)) = (feature_q, features_col) {
                    let raw_f: String = row.get(col)?;
                    let features: Vec<String> = parse_json_vec_or_empty(&raw_f)?;
                    if !matches_opentype_feature(&features, f_q) {
                        continue;
                    }
                }
                if let (Some(chars), Some(col)) = (contains_chars, cmap_col) {
                    let raw_c: String = row.get(col)?;
                    let cmap: Vec<(u32, u32)> = parse_json_vec_or_empty(&raw_c)?;
                    if !ranges_contain_all_chars(&cmap, chars) {
                        continue;
                    }
                }

                let family_face_count = family_face_counts
                    .as_ref()
                    .and_then(|m| m.get(&family).copied())
                    .unwrap_or(1);

                matched.push(FaceRow {
                    norm_path,
                    slim: FaceSlim {
                        id: FaceId {
                            path: PathBuf::from(path),
                            index: index.max(0) as u32,
                        },
                        source,
                        format,
                        family,
                        localized_family,
                        style,
                        postscript_name,
                        active,
                        session_only,
                        is_variable,
                        weight_class: weight_class_i.clamp(0, u16::MAX as i64) as u16,
                        is_italic: is_italic_i != 0,
                        glyph_count: glyph_count_i.max(0) as u32,
                        char_count: char_count_i.max(0) as u32,
                        cjk_count: cjk_count_i.max(0) as u32,
                        scripts,
                    },
                    verdict,
                    family_face_count,
                    mtime,
                    updated_at,
                });
            }
        }

        let mut coverage = LicenseCoverage::default();
        for row in &matched {
            coverage.record(1, row.verdict);
        }

        let cmp_face_base = |a: &FaceRow, b: &FaceRow| {
            a.slim
                .family
                .to_lowercase()
                .cmp(&b.slim.family.to_lowercase())
                .then_with(|| a.slim.family.cmp(&b.slim.family))
                .then_with(|| a.slim.weight_class.cmp(&b.slim.weight_class))
                .then_with(|| {
                    a.slim
                        .style
                        .to_lowercase()
                        .cmp(&b.slim.style.to_lowercase())
                })
                .then_with(|| a.slim.id.index.cmp(&b.slim.id.index))
        };

        matched.sort_by(|a, b| match filter.sort {
            SortOrder::NameAsc => cmp_face_base(a, b),
            SortOrder::NameDesc => b
                .slim
                .family
                .to_lowercase()
                .cmp(&a.slim.family.to_lowercase())
                .then_with(|| b.slim.family.cmp(&a.slim.family))
                .then_with(|| a.slim.weight_class.cmp(&b.slim.weight_class))
                .then_with(|| a.slim.id.index.cmp(&b.slim.id.index)),
            SortOrder::FacesDesc => b
                .family_face_count
                .cmp(&a.family_face_count)
                .then_with(|| cmp_face_base(a, b)),
            SortOrder::RecentDesc => b
                .mtime
                .cmp(&a.mtime)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| cmp_face_base(a, b)),
            SortOrder::ActiveFirst => b
                .slim
                .active
                .cmp(&a.slim.active)
                .then_with(|| cmp_face_base(a, b)),
        });

        let total = matched.len();
        let mut page_rows: Vec<FaceRow> = matched.into_iter().skip(offset).take(limit).collect();

        if !need_scripts && !page_rows.is_empty() {
            let mut scripts_stmt = self.conn.prepare(
                "SELECT scripts_json FROM faces WHERE normalized_path = ?1 AND face_index = ?2",
            )?;
            for item in &mut page_rows {
                let raw_s: String = scripts_stmt.query_row(
                    params![item.norm_path, i64::from(item.slim.id.index)],
                    |r| r.get(0),
                )?;
                item.slim.scripts = parse_json_vec_or_empty(&raw_s)?;
            }
        }

        let items = page_rows.into_iter().map(|r| r.slim).collect();
        Ok(FaceQueryResult {
            items,
            total,
            coverage,
        })
    }

    /// List slim **Face** records with optional filters and pagination.
    pub fn list_faces(
        &self,
        filter: &FaceFilter,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<FaceSlim>, usize), DbError> {
        let res = self.query_faces(filter, limit, offset)?;
        Ok((res.items, res.total))
    }

    /// Compute aggregate counts for `status` and the sidebar badges via scalar SQL aggregation.
    pub fn status_counts(&self) -> Result<DbCounts, DbError> {
        let (counts, _) = self.query_counts_and_scopes()?;
        Ok(counts)
    }

    /// Compute live counts for all GUI browse scopes (including `RecentImports` & `SessionActive`)
    /// directly in SQLite without reading or deserializing any JSON columns.
    pub fn scope_counts(&self) -> Result<ScopeCounts, DbError> {
        let (_, scopes) = self.query_counts_and_scopes()?;
        Ok(scopes)
    }

    fn query_counts_and_scopes(&self) -> Result<(DbCounts, ScopeCounts), DbError> {
        let recent_cutoff = Utc::now() - Duration::days(RECENT_IMPORT_WINDOW_DAYS);
        let cutoff_secs = recent_cutoff.timestamp();
        let cutoff_subsec = cutoff_secs as f64
            + f64::from(recent_cutoff.timestamp_subsec_nanos()) / 1_000_000_000.0;

        let (
            total_files,
            total_faces,
            all,
            favorites,
            recent_imports,
            active,
            session_active,
            system,
            trash,
        ) = self.conn.query_row(
            "WITH fav_keys AS (
                 SELECT DISTINCT LOWER(TRIM(family)) AS norm_family
                 FROM family_curation
                 WHERE favorite != 0
             ),
             per_family AS (
                 SELECT
                     f.family AS family,
                     MAX(CASE WHEN f.active != 0 THEN 1 ELSE 0 END) AS is_active,
                     MAX(CASE WHEN f.active != 0 AND f.session_only != 0 THEN 1 ELSE 0 END) AS is_session_active,
                     MAX(CASE WHEN f.source = 'system' THEN 1 ELSE 0 END) AS is_system,
                     MAX(CASE
                         WHEN f.source = 'library' AND (
                             ff.mtime_secs >= ?1
                             OR unixepoch(ff.updated_at, 'subsec') >= ?2
                         ) THEN 1
                         ELSE 0
                     END) AS is_recent_import
                 FROM faces f
                 JOIN font_files ff ON ff.normalized_path = f.normalized_path
                 GROUP BY f.family
             )
             SELECT
                 (SELECT COUNT(*) FROM font_files) AS total_files,
                 (SELECT COUNT(*) FROM faces) AS total_faces,
                 COUNT(*) AS all_count,
                 COALESCE(SUM(CASE WHEN fk.norm_family IS NOT NULL THEN 1 ELSE 0 END), 0) AS favorites_count,
                 COALESCE(SUM(pf.is_recent_import), 0) AS recent_imports_count,
                 COALESCE(SUM(pf.is_active), 0) AS active_count,
                 COALESCE(SUM(pf.is_session_active), 0) AS session_active_count,
                 COALESCE(SUM(pf.is_system), 0) AS system_count,
                 (SELECT COUNT(*) FROM trash_items) AS trash_count
             FROM per_family pf
             LEFT JOIN fav_keys fk ON fk.norm_family = LOWER(TRIM(pf.family))",
            params![cutoff_secs, cutoff_subsec],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?.max(0) as usize,
                    row.get::<_, i64>(1)?.max(0) as usize,
                    row.get::<_, i64>(2)?.max(0) as usize,
                    row.get::<_, i64>(3)?.max(0) as usize,
                    row.get::<_, i64>(4)?.max(0) as usize,
                    row.get::<_, i64>(5)?.max(0) as usize,
                    row.get::<_, i64>(6)?.max(0) as usize,
                    row.get::<_, i64>(7)?.max(0) as usize,
                    row.get::<_, i64>(8)?.max(0) as usize,
                ))
            },
        )?;

        let inactive = all.saturating_sub(active);
        let scopes = ScopeCounts {
            all,
            favorites,
            recent_imports,
            active,
            session_active,
            inactive,
            system,
            trash,
        };
        let counts = DbCounts {
            total_files,
            total_faces,
            total_families: all,
            active_families: active,
            inactive_families: inactive,
            system_families: system,
            favorite_families: favorites,
            trash_count: trash,
        };
        Ok((counts, scopes))
    }

    /// Read a stored curation row if present.
    pub fn has_family_curation(&self, family: &str) -> Result<bool, DbError> {
        let found: Option<i64> = self
            .conn
            .query_row(
                "SELECT 1 FROM family_curation WHERE family = ?1",
                params![family],
                |row| row.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    fn load_curation_lookup_map(&self) -> Result<HashMap<String, CurationLookupEntry>, DbError> {
        let mut curation: HashMap<String, CurationLookupEntry> = HashMap::new();
        let mut stmt = self.conn.prepare(
            "SELECT family, favorite, rating, license_verdict, license_source, license_override
             FROM family_curation",
        )?;
        let rows = stmt.query_map([], |row| {
            let family: String = row.get(0)?;
            let favorite: i32 = row.get(1)?;
            let rating: i64 = row.get(2)?;
            let verdict: String = row.get(3)?;
            let source: String = row.get(4)?;
            let override_v: Option<String> = row.get(5)?;
            let (eff_verdict, eff_source) = match override_v {
                Some(ov) => (LicenseVerdict::parse(&ov), LicenseSource::Manual),
                None => (
                    LicenseVerdict::parse(&verdict),
                    LicenseSource::parse(&source),
                ),
            };
            Ok((
                family,
                CurationLookupEntry {
                    favorite: favorite != 0,
                    rating: rating.clamp(0, 5) as u8,
                    verdict: eff_verdict,
                    source: eff_source,
                },
            ))
        })?;
        for r in rows {
            let (k, v) = r?;
            curation.insert(k.trim().to_lowercase(), v);
        }
        Ok(curation)
    }

    fn load_family_records(
        &self,
        load_scripts: bool,
        load_features: bool,
    ) -> Result<Vec<FamilyRecord>, DbError> {
        let curation = self.load_curation_lookup_map()?;

        // Load tags map (names and tag IDs).
        let mut family_tags: HashMap<String, Vec<String>> = HashMap::new();
        let mut family_tag_ids: HashMap<String, HashSet<i64>> = HashMap::new();
        {
            let mut stmt = self.conn.prepare(
                "SELECT ft.family, t.id, t.name
                 FROM family_tags ft
                 JOIN tags t ON t.id = ft.tag_id
                 ORDER BY t.name COLLATE NOCASE ASC",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?;
            for r in rows {
                let (fam, tag_id, tag) = r?;
                let norm = fam.trim().to_lowercase();
                family_tag_ids
                    .entry(norm.clone())
                    .or_default()
                    .insert(tag_id);
                family_tags.entry(norm).or_default().push(tag);
            }
        }

        // Load collection memberships.
        let mut family_collections: HashMap<String, HashSet<i64>> = HashMap::new();
        {
            let mut stmt = self
                .conn
                .prepare("SELECT family, collection_id FROM collection_families")?;
            let rows = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?;
            for r in rows {
                let (fam, col_id) = r?;
                family_collections
                    .entry(fam.trim().to_lowercase())
                    .or_default()
                    .insert(col_id);
            }
        }

        let recent_cutoff = Utc::now() - Duration::days(RECENT_IMPORT_WINDOW_DAYS);

        struct Acc {
            family: String,
            localized_family: Option<String>,
            face_count: usize,
            active_face_count: usize,
            session_active_face_count: usize,
            sources: BTreeSet<Source>,
            formats: BTreeSet<FontFormat>,
            has_variable: bool,
            sample_face_id: FaceId,
            sample_score: i32,
            postscript_names: BTreeSet<String>,
            scripts: BTreeSet<String>,
            opentype_features: BTreeSet<String>,
            max_mtime: (i64, u32),
            max_updated_at: String,
            is_recent_import: bool,
        }

        let mut sql = String::from(
            "SELECT
                f.family, f.localized_family, f.original_path, f.face_index,
                f.source, f.format, f.active, f.session_only, f.is_variable,
                f.weight_class, f.is_italic, f.postscript_name,
                ff.mtime_secs, ff.mtime_nanos, ff.updated_at",
        );
        let mut next_col = 15usize;
        let scripts_col = if load_scripts {
            sql.push_str(", f.scripts_json");
            let idx = next_col;
            next_col += 1;
            Some(idx)
        } else {
            None
        };
        let features_col = if load_features {
            sql.push_str(", f.opentype_features_json");
            let idx = next_col;
            Some(idx)
        } else {
            None
        };
        sql.push_str(
            " FROM faces f
              JOIN font_files ff ON ff.normalized_path = f.normalized_path",
        );

        let mut grouped: HashMap<String, Acc> = HashMap::new();
        {
            let mut stmt = self.conn.prepare(&sql)?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let family: String = row.get(0)?;
                let localized_family: Option<String> = row.get(1)?;
                let original_path: String = row.get(2)?;
                let face_index: i64 = row.get(3)?;
                let source_s: String = row.get(4)?;
                let format_s: String = row.get(5)?;
                let active: bool = row.get::<_, i32>(6)? != 0;
                let session_only: bool = row.get::<_, i32>(7)? != 0;
                let is_variable: bool = row.get::<_, i32>(8)? != 0;
                let weight_class: i32 = row.get::<_, i64>(9)? as i32;
                let is_italic: bool = row.get::<_, i32>(10)? != 0;
                let postscript_name: Option<String> = row.get(11)?;
                let mtime_secs: i64 = row.get(12)?;
                let mtime_nanos: i64 = row.get(13)?;
                let updated_at: String = row.get(14)?;

                let face_id = FaceId {
                    path: PathBuf::from(original_path),
                    index: face_index.max(0) as u32,
                };
                let source = Source::parse(&source_s).unwrap_or(Source::Library);
                let format = FontFormat::parse(&format_s).unwrap_or(FontFormat::Ttf);
                let mtime = (mtime_secs, mtime_nanos.max(0) as u32);

                let score = (weight_class - 400).abs() + if is_italic { 1000 } else { 0 };
                let entry = grouped.entry(family.clone()).or_insert_with(|| Acc {
                    family,
                    localized_family: localized_family.clone(),
                    face_count: 0,
                    active_face_count: 0,
                    session_active_face_count: 0,
                    sources: BTreeSet::new(),
                    formats: BTreeSet::new(),
                    has_variable: false,
                    sample_face_id: face_id.clone(),
                    sample_score: score,
                    postscript_names: BTreeSet::new(),
                    scripts: BTreeSet::new(),
                    opentype_features: BTreeSet::new(),
                    max_mtime: mtime,
                    max_updated_at: updated_at.clone(),
                    is_recent_import: false,
                });

                entry.face_count += 1;
                if active {
                    entry.active_face_count += 1;
                    if session_only {
                        entry.session_active_face_count += 1;
                    }
                }
                entry.sources.insert(source);
                entry.formats.insert(format);
                entry.has_variable |= is_variable;
                if entry.localized_family.is_none() && localized_family.is_some() {
                    entry.localized_family = localized_family;
                }
                if score < entry.sample_score {
                    entry.sample_face_id = face_id;
                    entry.sample_score = score;
                }
                if let Some(ps) = postscript_name
                    && !ps.trim().is_empty()
                {
                    entry.postscript_names.insert(ps);
                }
                if let Some(col) = scripts_col {
                    let scripts_json: String = row.get(col)?;
                    let scripts: Vec<String> = parse_json_vec_or_empty(&scripts_json)?;
                    entry.scripts.extend(scripts);
                }
                if let Some(col) = features_col {
                    let features_json: String = row.get(col)?;
                    let features: Vec<String> = parse_json_vec_or_empty(&features_json)?;
                    entry.opentype_features.extend(features);
                }
                if mtime > entry.max_mtime {
                    entry.max_mtime = mtime;
                }
                if updated_at > entry.max_updated_at {
                    entry.max_updated_at = updated_at.clone();
                }
                if source == Source::Library
                    && is_recent_timestamp(&updated_at, mtime.0, recent_cutoff)
                {
                    entry.is_recent_import = true;
                }
            }
        }

        let mut records: Vec<FamilyRecord> = grouped
            .into_values()
            .map(|acc| {
                let norm_family = acc.family.trim().to_lowercase();
                let cur = curation.get(&norm_family).copied().unwrap_or_default();
                let tags = family_tags.remove(&norm_family).unwrap_or_default();
                let tag_ids = family_tag_ids.remove(&norm_family).unwrap_or_default();
                let collection_ids = family_collections.remove(&norm_family).unwrap_or_default();
                FamilyRecord {
                    summary: FamilySummary {
                        family: acc.family,
                        localized_family: acc.localized_family,
                        face_count: acc.face_count,
                        active_face_count: acc.active_face_count,
                        sources: acc.sources.into_iter().collect(),
                        formats: acc.formats.into_iter().collect(),
                        has_variable: acc.has_variable,
                        favorite: cur.favorite,
                        rating: cur.rating,
                        license_verdict: cur.verdict,
                        license_source: cur.source,
                        tags,
                        sample_face_id: acc.sample_face_id,
                    },
                    session_active_face_count: acc.session_active_face_count,
                    postscript_names: acc.postscript_names.into_iter().collect(),
                    scripts: acc.scripts.into_iter().collect(),
                    opentype_features: acc.opentype_features.into_iter().collect(),
                    max_mtime: acc.max_mtime,
                    max_updated_at: acc.max_updated_at,
                    is_recent_import: acc.is_recent_import,
                    collection_ids,
                    tag_ids,
                }
            })
            .collect();

        sort_family_records(&mut records, SortOrder::NameAsc);
        Ok(records)
    }

    /// Execute a consistent single-connection desktop UI snapshot query inside one WAL read mark.
    ///
    /// Computes `DbCounts`, all 8 `ScopeCounts`, `LicenseCoverage`, the complete filtered/sorted
    /// `Vec<FamilySummary>` (including Collection/Tag narrowing without 200-item pagination loops),
    /// full `Vec<FamilyJumpCandidate>` across all indexed families, plus `collections`, `tags`,
    /// `snapshots`, and `trash_items` in a single scalar-only pass over `faces JOIN font_files`
    /// (`cmap_ranges_json` is read only when `contains_chars` is active).
    pub fn query_desktop_snapshot(
        &self,
        query: &DesktopSnapshotQuery,
    ) -> Result<DbDesktopSnapshot, DbError> {
        let _read_tx = self.conn.unchecked_transaction()?;

        let total_files: usize =
            self.conn
                .query_row("SELECT COUNT(*) FROM font_files", [], |row| {
                    Ok(row.get::<_, i64>(0)?.max(0) as usize)
                })?;
        let trash_items = self.list_trash_items()?;
        let trash_count = trash_items.len();

        let collections = self.list_collections().map_err(curation_err_to_db)?;
        let tags = self.list_tags().map_err(curation_err_to_db)?;
        let snapshots = self
            .list_snapshots(false)
            .map(|s| s.snapshots)
            .map_err(snapshot_err_to_db)?;

        let (load_scripts, load_features) = match &query.family_filter {
            Some(f) => (
                f.script
                    .as_deref()
                    .map(str::trim)
                    .is_some_and(|s| !s.is_empty()),
                f.opentype_feature
                    .as_deref()
                    .map(str::trim)
                    .is_some_and(|s| !s.is_empty()),
            ),
            None => (false, false),
        };

        let all_records = self.load_family_records(load_scripts, load_features)?;

        let all_count = all_records.len();
        let mut total_faces = 0usize;
        let mut favorites = 0usize;
        let mut recent_imports = 0usize;
        let mut active = 0usize;
        let mut session_active = 0usize;
        let mut system = 0usize;
        let mut jump_candidates = Vec::with_capacity(all_count);

        for rec in &all_records {
            total_faces += rec.summary.face_count;
            if rec.summary.favorite {
                favorites += 1;
            }
            if rec.is_recent_import {
                recent_imports += 1;
            }
            let is_active = rec.summary.active_face_count > 0;
            if is_active {
                active += 1;
            }
            if rec.session_active_face_count > 0 {
                session_active += 1;
            }
            if rec.summary.sources.contains(&Source::System) {
                system += 1;
            }
            jump_candidates.push(crate::query::FamilyJumpCandidate {
                family: rec.summary.family.clone(),
                localized_family: rec.summary.localized_family.clone(),
                is_active,
            });
        }

        let inactive = all_count.saturating_sub(active);
        let scope_counts = ScopeCounts {
            all: all_count,
            favorites,
            recent_imports,
            active,
            session_active,
            inactive,
            system,
            trash: trash_count,
        };
        let counts = DbCounts {
            total_files,
            total_faces,
            total_families: all_count,
            active_families: active,
            inactive_families: inactive,
            system_families: system,
            favorite_families: favorites,
            trash_count,
        };

        let (families, coverage) = match &query.family_filter {
            None => (Vec::new(), LicenseCoverage::default()),
            Some(filter) => {
                let mut candidates = all_records;

                if let Some(col_name) = query
                    .collection_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    && let Some(col) = collections
                        .iter()
                        .find(|c| c.name.eq_ignore_ascii_case(col_name))
                {
                    let allowed: HashSet<String> = col
                        .families
                        .iter()
                        .map(|f| crate::curation::normalize_family_key(f))
                        .collect();
                    candidates.retain(|r| {
                        allowed.contains(&crate::curation::normalize_family_key(&r.summary.family))
                    });
                }

                if let Some(tag_name) = query
                    .tag_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    candidates.retain(|r| {
                        r.summary
                            .tags
                            .iter()
                            .any(|t| t.eq_ignore_ascii_case(tag_name))
                    });
                }

                let (filtered, cov) = self.filter_and_sort_family_records(candidates, filter)?;
                let summaries = filtered.into_iter().map(|r| r.summary).collect();
                (summaries, cov)
            }
        };

        Ok(DbDesktopSnapshot {
            counts,
            scope_counts,
            coverage,
            families,
            jump_candidates,
            collections,
            tags,
            snapshots,
            trash_items,
        })
    }
}

/// Query parameters for [`StateDb::query_desktop_snapshot`] and `FontService::query_desktop_snapshot`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DesktopSnapshotQuery {
    /// Active **Family** filter (`None` for non-family views such as `Trash`).
    pub family_filter: Option<FamilyFilter>,
    /// Optional case-insensitive **Collection** name filter applied on top of `family_filter`.
    pub collection_name: Option<String>,
    /// Optional case-insensitive **Tag** name filter applied on top of `family_filter`.
    pub tag_name: Option<String>,
}

/// Consistent single-connection desktop UI snapshot produced in one read pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbDesktopSnapshot {
    pub counts: DbCounts,
    pub scope_counts: ScopeCounts,
    pub coverage: LicenseCoverage,
    pub families: Vec<FamilySummary>,
    pub jump_candidates: Vec<crate::query::FamilyJumpCandidate>,
    pub collections: Vec<crate::curation::CollectionRecord>,
    pub tags: Vec<crate::curation::TagRecord>,
    pub snapshots: Vec<crate::snapshot::SnapshotSummary>,
    pub trash_items: Vec<crate::trash::TrashItem>,
}

fn curation_err_to_db(err: crate::curation::CurationError) -> DbError {
    match err {
        crate::curation::CurationError::Db(db_err) => db_err,
        crate::curation::CurationError::Sqlite(sq_err) => DbError::Sqlite(sq_err),
        other => DbError::Sqlite(rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Text,
            Box::new(other),
        )),
    }
}

fn snapshot_err_to_db(err: crate::snapshot::SnapshotError) -> DbError {
    match err {
        crate::snapshot::SnapshotError::Db(db_err) => db_err,
        crate::snapshot::SnapshotError::Sqlite(sq_err) => DbError::Sqlite(sq_err),
        other => DbError::Sqlite(rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Text,
            Box::new(other),
        )),
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct CurationLookupEntry {
    favorite: bool,
    rating: u8,
    verdict: LicenseVerdict,
    source: LicenseSource,
}

fn parse_json_vec_or_empty<T: serde::de::DeserializeOwned>(raw: &str) -> Result<Vec<T>, DbError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    Ok(serde_json::from_str(trimmed)?)
}

struct FamilyRecord {
    summary: FamilySummary,
    session_active_face_count: usize,
    postscript_names: Vec<String>,
    scripts: Vec<String>,
    opentype_features: Vec<String>,
    max_mtime: (i64, u32),
    max_updated_at: String,
    is_recent_import: bool,
    collection_ids: HashSet<i64>,
    tag_ids: HashSet<i64>,
}

fn sort_family_records(records: &mut [FamilyRecord], sort: SortOrder) {
    let cmp_name_asc = |a: &FamilyRecord, b: &FamilyRecord| {
        a.summary
            .family
            .to_lowercase()
            .cmp(&b.summary.family.to_lowercase())
            .then_with(|| a.summary.family.cmp(&b.summary.family))
    };
    records.sort_by(|a, b| match sort {
        SortOrder::NameAsc => cmp_name_asc(a, b),
        SortOrder::NameDesc => b
            .summary
            .family
            .to_lowercase()
            .cmp(&a.summary.family.to_lowercase())
            .then_with(|| b.summary.family.cmp(&a.summary.family)),
        SortOrder::FacesDesc => b
            .summary
            .face_count
            .cmp(&a.summary.face_count)
            .then_with(|| cmp_name_asc(a, b)),
        SortOrder::RecentDesc => b
            .max_mtime
            .cmp(&a.max_mtime)
            .then_with(|| b.max_updated_at.cmp(&a.max_updated_at))
            .then_with(|| cmp_name_asc(a, b)),
        SortOrder::ActiveFirst => b
            .summary
            .is_active()
            .cmp(&a.summary.is_active())
            .then_with(|| {
                b.summary
                    .active_face_count
                    .cmp(&a.summary.active_face_count)
            })
            .then_with(|| cmp_name_asc(a, b)),
    });
}

fn is_recent_timestamp(updated_at: &str, mtime_secs: i64, cutoff: DateTime<Utc>) -> bool {
    if let Ok(dt) = DateTime::parse_from_rfc3339(updated_at)
        && dt.with_timezone(&Utc) >= cutoff
    {
        return true;
    }
    mtime_secs >= cutoff.timestamp()
}
