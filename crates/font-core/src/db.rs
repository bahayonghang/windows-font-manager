//! SQLite WAL persistence (`state.db`, `ADR-0007`).
//!
//! Stores the incremental parse cache (`font_files`, `faces`), active-face state,
//! family-keyed curation (`family_curation`, `tags`, `family_tags`, `collections`,
//! `collection_families`), `snapshots`/`snapshot_faces`, `trash_items`, and `audit_log`.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};
use thiserror::Error;

use crate::model::{
    Face, FaceId, FaceSlim, FamilySummary, FontFormat, LicenseSource, LicenseVerdict, Source,
};

pub const SCHEMA_VERSION: i64 = 1;

#[derive(Debug, Error)]
pub enum DbError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("json serialization error: {0}")]
    Json(#[from] serde_json::Error),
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

/// Browse scopes matching the GUI sidebar and CLI filters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FamilyScope {
    #[default]
    All,
    Active,
    Inactive,
    System,
    Favorites,
}

/// Filter criteria for `list_families`.
#[derive(Debug, Clone, Default)]
pub struct FamilyFilter {
    pub scope: FamilyScope,
    pub search: Option<String>,
}

/// Filter criteria for `list_faces`.
#[derive(Debug, Clone, Default)]
pub struct FaceFilter {
    pub family: Option<String>,
    pub source: Option<Source>,
    pub active: Option<bool>,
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

pub struct StateDb {
    pub(crate) conn: Connection,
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
        let db = Self { conn };
        db.migrate()?;
        Ok(db)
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

        self.conn.execute(
            "INSERT OR REPLACE INTO schema_meta (key, value) VALUES ('schema_version', ?1)",
            params![SCHEMA_VERSION.to_string()],
        )?;
        Ok(())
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
        self.conn.execute(
            "INSERT INTO family_curation (
                family, favorite, rating, notes, license_verdict, license_source, updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
            ON CONFLICT(family) DO UPDATE SET
                favorite = excluded.favorite,
                rating = excluded.rating,
                notes = excluded.notes,
                license_verdict = excluded.license_verdict,
                license_source = excluded.license_source,
                updated_at = excluded.updated_at",
            params![
                family,
                i32::from(favorite),
                i64::from(rating.min(5)),
                notes,
                license_verdict.as_str(),
                license_source.as_str(),
                now,
            ],
        )?;
        Ok(())
    }

    /// Aggregate all indexed faces into **FamilySummary** records, apply filters, and paginate.
    pub fn list_families(
        &self,
        filter: &FamilyFilter,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<FamilySummary>, usize), DbError> {
        let all = self.load_all_families()?;
        let search_lc = filter
            .search
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);

        let filtered: Vec<FamilySummary> = all
            .into_iter()
            .filter(|fam| match filter.scope {
                FamilyScope::All => true,
                FamilyScope::Active => fam.active_face_count > 0,
                FamilyScope::Inactive => fam.active_face_count == 0,
                FamilyScope::System => fam.sources.contains(&Source::System),
                FamilyScope::Favorites => fam.favorite,
            })
            .filter(|fam| match &search_lc {
                None => true,
                Some(q) => {
                    fam.family.to_lowercase().contains(q)
                        || fam
                            .localized_family
                            .as_deref()
                            .is_some_and(|loc| loc.to_lowercase().contains(q))
                }
            })
            .collect();

        let total = filtered.len();
        let page = filtered.into_iter().skip(offset).take(limit).collect();
        Ok((page, total))
    }

    /// List slim **Face** records with optional filters and pagination.
    pub fn list_faces(
        &self,
        filter: &FaceFilter,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<FaceSlim>, usize), DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT
                original_path, face_index, source, format,
                family, localized_family, style, postscript_name,
                active, session_only, is_variable, weight_class, is_italic,
                glyph_count, char_count, cjk_count, scripts_json
             FROM faces
             ORDER BY family COLLATE NOCASE ASC, weight_class ASC, style COLLATE NOCASE ASC, face_index ASC",
        )?;

        let rows = stmt.query_map([], |row| {
            let path: String = row.get(0)?;
            let index: i64 = row.get(1)?;
            let source_s: String = row.get(2)?;
            let format_s: String = row.get(3)?;
            let family: String = row.get(4)?;
            let localized_family: Option<String> = row.get(5)?;
            let style: String = row.get(6)?;
            let postscript_name: Option<String> = row.get(7)?;
            let active: i32 = row.get(8)?;
            let session_only: i32 = row.get(9)?;
            let is_variable: i32 = row.get(10)?;
            let weight_class: i64 = row.get(11)?;
            let is_italic: i32 = row.get(12)?;
            let glyph_count: i64 = row.get(13)?;
            let char_count: i64 = row.get(14)?;
            let cjk_count: i64 = row.get(15)?;
            let scripts_json: String = row.get(16)?;
            Ok((
                FaceSlim {
                    id: FaceId {
                        path: PathBuf::from(path),
                        index: index.max(0) as u32,
                    },
                    source: Source::parse(&source_s).unwrap_or(Source::Library),
                    format: FontFormat::parse(&format_s).unwrap_or(FontFormat::Ttf),
                    family,
                    localized_family,
                    style,
                    postscript_name,
                    active: active != 0,
                    session_only: session_only != 0,
                    is_variable: is_variable != 0,
                    weight_class: weight_class.clamp(0, u16::MAX as i64) as u16,
                    is_italic: is_italic != 0,
                    glyph_count: glyph_count.max(0) as u32,
                    char_count: char_count.max(0) as u32,
                    cjk_count: cjk_count.max(0) as u32,
                    scripts: Vec::new(),
                },
                scripts_json,
            ))
        })?;

        let mut all = Vec::new();
        for item in rows {
            let (mut face, scripts_json) = item?;
            face.scripts = serde_json::from_str(&scripts_json).unwrap_or_default();
            if let Some(ref fam) = filter.family
                && !face.family.eq_ignore_ascii_case(fam)
            {
                continue;
            }
            if let Some(src) = filter.source
                && face.source != src
            {
                continue;
            }
            if let Some(act) = filter.active
                && face.active != act
            {
                continue;
            }
            all.push(face);
        }

        let total = all.len();
        let page = all.into_iter().skip(offset).take(limit).collect();
        Ok((page, total))
    }

    /// Compute aggregate counts for `status` and the sidebar badges.
    pub fn status_counts(&self) -> Result<DbCounts, DbError> {
        let total_files: i64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM font_files", [], |row| row.get(0))?;
        let total_faces: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM faces", [], |row| row.get(0))?;
        let trash_count: i64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM trash_items", [], |row| row.get(0))?;

        let families = self.load_all_families()?;
        let total_families = families.len();
        let active_families = families.iter().filter(|f| f.active_face_count > 0).count();
        let inactive_families = total_families.saturating_sub(active_families);
        let system_families = families
            .iter()
            .filter(|f| f.sources.contains(&Source::System))
            .count();
        let favorite_families = families.iter().filter(|f| f.favorite).count();

        Ok(DbCounts {
            total_files: total_files.max(0) as usize,
            total_faces: total_faces.max(0) as usize,
            total_families,
            active_families,
            inactive_families,
            system_families,
            favorite_families,
            trash_count: trash_count.max(0) as usize,
        })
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

    fn load_all_families(&self) -> Result<Vec<FamilySummary>, DbError> {
        // Load curation map.
        let mut curation: HashMap<String, (bool, u8, LicenseVerdict, LicenseSource)> =
            HashMap::new();
        {
            let mut stmt = self.conn.prepare(
                "SELECT family, favorite, rating, license_verdict, license_source FROM family_curation",
            )?;
            let rows = stmt.query_map([], |row| {
                let family: String = row.get(0)?;
                let favorite: i32 = row.get(1)?;
                let rating: i64 = row.get(2)?;
                let verdict: String = row.get(3)?;
                let source: String = row.get(4)?;
                Ok((
                    family,
                    (
                        favorite != 0,
                        rating.clamp(0, 5) as u8,
                        LicenseVerdict::parse(&verdict),
                        LicenseSource::parse(&source),
                    ),
                ))
            })?;
            for r in rows {
                let (k, v) = r?;
                curation.insert(k.trim().to_lowercase(), v);
            }
        }

        // Load tags map.
        let mut family_tags: HashMap<String, Vec<String>> = HashMap::new();
        {
            let mut stmt = self.conn.prepare(
                "SELECT ft.family, t.name
                 FROM family_tags ft
                 JOIN tags t ON t.id = ft.tag_id
                 ORDER BY t.name COLLATE NOCASE ASC",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            for r in rows {
                let (fam, tag) = r?;
                family_tags
                    .entry(fam.trim().to_lowercase())
                    .or_default()
                    .push(tag);
            }
        }

        // Aggregate faces by family name.
        struct Acc {
            family: String,
            localized_family: Option<String>,
            face_count: usize,
            active_face_count: usize,
            sources: BTreeSet<Source>,
            formats: BTreeSet<FontFormat>,
            has_variable: bool,
            sample_face_id: FaceId,
            sample_score: i32,
        }

        let mut grouped: HashMap<String, Acc> = HashMap::new();
        {
            let mut stmt = self.conn.prepare(
                "SELECT
                    family, localized_family, original_path, face_index,
                    source, format, active, is_variable, weight_class, is_italic
                 FROM faces",
            )?;
            let rows = stmt.query_map([], |row| {
                let family: String = row.get(0)?;
                let localized_family: Option<String> = row.get(1)?;
                let original_path: String = row.get(2)?;
                let face_index: i64 = row.get(3)?;
                let source_s: String = row.get(4)?;
                let format_s: String = row.get(5)?;
                let active: i32 = row.get(6)?;
                let is_variable: i32 = row.get(7)?;
                let weight_class: i64 = row.get(8)?;
                let is_italic: i32 = row.get(9)?;
                Ok((
                    family,
                    localized_family,
                    FaceId {
                        path: PathBuf::from(original_path),
                        index: face_index.max(0) as u32,
                    },
                    Source::parse(&source_s).unwrap_or(Source::Library),
                    FontFormat::parse(&format_s).unwrap_or(FontFormat::Ttf),
                    active != 0,
                    is_variable != 0,
                    weight_class as i32,
                    is_italic != 0,
                ))
            })?;

            for r in rows {
                let (
                    family,
                    localized_family,
                    face_id,
                    source,
                    format,
                    active,
                    is_variable,
                    weight_class,
                    is_italic,
                ) = r?;
                // Prefer non-italic Regular (weight ~400) as sample face.
                let score = (weight_class - 400).abs() + if is_italic { 1000 } else { 0 };
                let entry = grouped.entry(family.clone()).or_insert_with(|| Acc {
                    family,
                    localized_family: localized_family.clone(),
                    face_count: 0,
                    active_face_count: 0,
                    sources: BTreeSet::new(),
                    formats: BTreeSet::new(),
                    has_variable: false,
                    sample_face_id: face_id.clone(),
                    sample_score: score,
                });
                entry.face_count += 1;
                if active {
                    entry.active_face_count += 1;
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
            }
        }

        let mut families: Vec<FamilySummary> = grouped
            .into_values()
            .map(|acc| {
                let norm_family = acc.family.trim().to_lowercase();
                let (favorite, rating, license_verdict, license_source) = curation
                    .get(&norm_family)
                    .copied()
                    .unwrap_or((false, 0, LicenseVerdict::Unknown, LicenseSource::Auto));
                let tags = family_tags.remove(&norm_family).unwrap_or_default();
                FamilySummary {
                    family: acc.family,
                    localized_family: acc.localized_family,
                    face_count: acc.face_count,
                    active_face_count: acc.active_face_count,
                    sources: acc.sources.into_iter().collect(),
                    formats: acc.formats.into_iter().collect(),
                    has_variable: acc.has_variable,
                    favorite,
                    rating,
                    license_verdict,
                    license_source,
                    tags,
                    sample_face_id: acc.sample_face_id,
                }
            })
            .collect();

        families.sort_by(|a, b| {
            a.family
                .to_lowercase()
                .cmp(&b.family.to_lowercase())
                .then_with(|| a.family.cmp(&b.family))
        });
        Ok(families)
    }
}
