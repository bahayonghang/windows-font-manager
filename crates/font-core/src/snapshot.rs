//! Exact-`FaceId` **Snapshots** and automatic **Safety snapshots** (`GLOSSARY.md`, Issue #9 / T08).
//!
//! Snapshots store exact `(normalized_path, face_index)` tuples in `snapshots` / `snapshot_faces`
//! so restoring a snapshot NEVER activates duplicate copies of another file sharing the same
//! **Family** name.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::db::{DbError, StateDb};
use crate::model::FaceId;
use crate::paths::normalize_path_key;

/// Deactivating at least this many library faces triggers an automatic **Safety snapshot**.
pub const SAFETY_DEACTIVATE_THRESHOLD: usize = 5;

/// Maximum number of existing snapshot names enumerated inside a missing-snapshot error message.
pub const MAX_LISTED_SNAPSHOTS_IN_ERROR: usize = 10;

/// Current JSON export schema version.
pub const SNAPSHOT_EXPORT_SCHEMA_VERSION: u32 = 1;

/// Mode for applying a **Snapshot** or **Collection**.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotApplyMode {
    /// Activate target faces and deactivate any extraneous active non-system faces
    /// (capturing an automatic Safety snapshot first if anything will be deactivated).
    #[default]
    Switch,
    /// Activate target faces without deactivating any currently active faces.
    Merge,
}

impl SnapshotApplyMode {
    pub fn as_str(self) -> &'static str {
        match self {
            SnapshotApplyMode::Switch => "switch",
            SnapshotApplyMode::Merge => "merge",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "switch" => Some(SnapshotApplyMode::Switch),
            "merge" => Some(SnapshotApplyMode::Merge),
            _ => None,
        }
    }
}

/// Errors returned by snapshot operations.
#[derive(Debug, Error)]
pub enum SnapshotError {
    #[error("invalid snapshot name: {0}")]
    InvalidName(String),
    #[error("{message}")]
    NotFound {
        requested: String,
        existing_total: usize,
        existing_sample: Vec<String>,
        message: String,
    },
    #[error("invalid snapshot JSON file: {0}")]
    InvalidFormat(String),
    #[error("snapshot I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("database error: {0}")]
    Db(#[from] DbError),
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

/// Exact recorded **Face** inside a **Snapshot**.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotFaceEntry {
    pub face_id: FaceId,
    pub family: String,
    pub style: String,
}

/// Summary (and optional full exact-face list) for one **Snapshot**.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotSummary {
    pub name: String,
    pub is_safety: bool,
    pub created_at: String,
    pub face_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub faces: Option<Vec<SnapshotFaceEntry>>,
}

/// Result of taking or importing a **Snapshot**, including overwrite metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeSnapshotResult {
    pub snapshot: SnapshotSummary,
    pub overwritten: bool,
    pub previous_summary: Option<SnapshotSummary>,
}

/// Slim or full listing of stored **Snapshots**.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotList {
    pub slim: bool,
    pub total: usize,
    pub snapshots: Vec<SnapshotSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Result of applying a **Snapshot** (`Switch` or `Merge`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ApplySnapshotResult {
    pub snapshot: String,
    pub mode: SnapshotApplyMode,
    pub changed: bool,
    pub activated: Vec<FaceId>,
    pub deactivated: Vec<FaceId>,
    pub already_active: Vec<FaceId>,
    pub missing_files: Vec<FaceId>,
    pub safety_snapshot: Option<String>,
    pub errors: Vec<String>,
}

/// Result of applying a **Collection** (`Switch` or `Merge`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CollectionApplyResult {
    pub collection: String,
    pub mode: SnapshotApplyMode,
    pub changed: bool,
    pub activated: Vec<FaceId>,
    pub deactivated: Vec<FaceId>,
    pub already_active: Vec<FaceId>,
    pub skipped_system: Vec<FaceId>,
    pub missing_families: Vec<String>,
    pub safety_snapshot: Option<String>,
    pub errors: Vec<String>,
}

/// Portable JSON file representation for snapshot export/import.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotExportFile {
    pub schema_version: u32,
    pub name: String,
    pub is_safety: bool,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub faces: Vec<SnapshotFaceEntry>,
}

/// Normalize a snapshot name into a stable case-insensitive database ID.
pub fn normalize_snapshot_id(name: &str) -> Result<(String, String), SnapshotError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(SnapshotError::InvalidName(
            "snapshot name cannot be empty".into(),
        ));
    }
    Ok((trimmed.to_lowercase(), trimmed.to_owned()))
}

/// Serialize a [`SnapshotSummary`] to a portable JSON file on disk without holding any DB lock.
pub fn write_snapshot_export_file(
    snap: &SnapshotSummary,
    path: &Path,
) -> Result<(), SnapshotError> {
    let export = SnapshotExportFile {
        schema_version: SNAPSHOT_EXPORT_SCHEMA_VERSION,
        name: snap.name.clone(),
        is_safety: snap.is_safety,
        created_at: snap.created_at.clone(),
        description: snap.description.clone(),
        faces: snap.faces.clone().unwrap_or_default(),
    };
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|source| SnapshotError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let json = serde_json::to_string_pretty(&export)
        .map_err(|e| SnapshotError::InvalidFormat(e.to_string()))?;
    fs::write(path, json).map_err(|source| SnapshotError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    Ok(())
}

/// Read and parse a [`SnapshotExportFile`] from disk without holding any DB lock.
pub fn read_snapshot_export_file(path: &Path) -> Result<SnapshotExportFile, SnapshotError> {
    let raw = fs::read_to_string(path).map_err(|source| SnapshotError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    serde_json::from_str(&raw)
        .map_err(|e| SnapshotError::InvalidFormat(format!("malformed snapshot JSON: {e}")))
}

impl StateDb {
    fn snapshot_not_found_error(&self, requested: &str) -> Result<SnapshotError, SnapshotError> {
        let mut stmt = self.conn.prepare(
            "SELECT name FROM snapshots ORDER BY created_at DESC, name COLLATE NOCASE ASC",
        )?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut all_names = Vec::new();
        for r in rows {
            all_names.push(r?);
        }
        let existing_total = all_names.len();
        let existing_sample: Vec<String> = all_names
            .into_iter()
            .take(MAX_LISTED_SNAPSHOTS_IN_ERROR)
            .collect();

        let message = if existing_total == 0 {
            format!("snapshot '{requested}' not found; existing snapshots (0 total): none")
        } else if existing_total <= MAX_LISTED_SNAPSHOTS_IN_ERROR {
            format!(
                "snapshot '{requested}' not found; existing snapshots ({existing_total} total): {}",
                existing_sample.join(", ")
            )
        } else {
            format!(
                "snapshot '{requested}' not found; existing snapshots ({existing_total} total, showing first {}): {}",
                existing_sample.len(),
                existing_sample.join(", ")
            )
        };

        Ok(SnapshotError::NotFound {
            requested: requested.to_owned(),
            existing_total,
            existing_sample,
            message,
        })
    }

    fn load_snapshot_faces(
        &self,
        snapshot_id: &str,
    ) -> Result<Vec<SnapshotFaceEntry>, SnapshotError> {
        let mut stmt = self.conn.prepare(
            "SELECT original_path, face_index, family, style
             FROM snapshot_faces
             WHERE snapshot_id = ?1
             ORDER BY family COLLATE NOCASE ASC, normalized_path ASC, face_index ASC",
        )?;
        let rows = stmt.query_map(params![snapshot_id], |r| {
            let path: String = r.get(0)?;
            let idx: i64 = r.get(1)?;
            let family: String = r.get(2)?;
            let style: String = r.get(3)?;
            Ok(SnapshotFaceEntry {
                face_id: FaceId {
                    path: PathBuf::from(path),
                    index: idx.max(0) as u32,
                },
                family,
                style,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    fn load_snapshot_summary_by_id(
        &self,
        snapshot_id: &str,
        include_faces: bool,
    ) -> Result<Option<SnapshotSummary>, SnapshotError> {
        let meta: Option<(String, String, String, Option<String>)> = self
            .conn
            .query_row(
                "SELECT name, kind, created_at, note FROM snapshots WHERE id = ?1",
                params![snapshot_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((name, kind, created_at, note)) = meta else {
            return Ok(None);
        };
        let face_count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM snapshot_faces WHERE snapshot_id = ?1",
            params![snapshot_id],
            |r| r.get(0),
        )?;
        let faces = if include_faces {
            Some(self.load_snapshot_faces(snapshot_id)?)
        } else {
            None
        };
        Ok(Some(SnapshotSummary {
            name,
            is_safety: kind == "safety",
            created_at,
            face_count: face_count.max(0) as usize,
            description: note.filter(|s| !s.trim().is_empty()),
            faces,
        }))
    }

    /// Collect all currently active non-system faces stored in SQLite `faces`.
    pub fn collect_active_non_system_faces(&self) -> Result<Vec<SnapshotFaceEntry>, SnapshotError> {
        let mut stmt = self.conn.prepare(
            "SELECT original_path, face_index, family, style
             FROM faces
             WHERE source != 'system' AND active != 0
             ORDER BY family COLLATE NOCASE ASC, normalized_path ASC, face_index ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            let path: String = r.get(0)?;
            let idx: i64 = r.get(1)?;
            let family: String = r.get(2)?;
            let style: String = r.get(3)?;
            Ok(SnapshotFaceEntry {
                face_id: FaceId {
                    path: PathBuf::from(path),
                    index: idx.max(0) as u32,
                },
                family,
                style,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Collect all non-system faces belonging to any named **Family** (case-insensitive,
    /// matching either `family` or `localized_family`).
    pub fn collect_non_system_faces_for_families(
        &self,
        families: &[String],
    ) -> Result<Vec<SnapshotFaceEntry>, SnapshotError> {
        let wanted: HashSet<String> = families
            .iter()
            .map(|f| f.trim().to_lowercase())
            .filter(|f| !f.is_empty())
            .collect();
        if wanted.is_empty() {
            return Ok(Vec::new());
        }

        let mut stmt = self.conn.prepare(
            "SELECT original_path, face_index, family, localized_family, style
             FROM faces
             WHERE source != 'system'
             ORDER BY family COLLATE NOCASE ASC, normalized_path ASC, face_index ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            let path: String = r.get(0)?;
            let idx: i64 = r.get(1)?;
            let family: String = r.get(2)?;
            let localized: Option<String> = r.get(3)?;
            let style: String = r.get(4)?;
            Ok((path, idx, family, localized, style))
        })?;

        let mut out = Vec::new();
        for row in rows {
            let (path, idx, family, localized, style) = row?;
            let matches = wanted.contains(&family.trim().to_lowercase())
                || localized
                    .as_deref()
                    .is_some_and(|loc| wanted.contains(&loc.trim().to_lowercase()));
            if matches {
                out.push(SnapshotFaceEntry {
                    face_id: FaceId {
                        path: PathBuf::from(path),
                        index: idx.max(0) as u32,
                    },
                    family,
                    style,
                });
            }
        }
        Ok(out)
    }

    /// Save a **Snapshot** with an explicit list of exact `SnapshotFaceEntry` rows.
    ///
    /// If a snapshot with the same name already exists, overwrites it atomically and
    /// returns `overwritten: true` with `previous_summary`.
    pub fn save_snapshot_entries(
        &mut self,
        name: &str,
        faces: &[SnapshotFaceEntry],
        description: Option<&str>,
        is_safety: bool,
    ) -> Result<TakeSnapshotResult, SnapshotError> {
        let (id, display_name) = normalize_snapshot_id(name)?;
        let previous_summary = self.load_snapshot_summary_by_id(&id, false)?;
        let overwritten = previous_summary.is_some();

        let kind = if is_safety { "safety" } else { "manual" };
        let created_at = chrono::Utc::now().to_rfc3339();
        let note = description
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO snapshots (id, name, kind, created_at, note)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET
                 name = excluded.name,
                 kind = excluded.kind,
                 created_at = excluded.created_at,
                 note = excluded.note",
            params![id, display_name, kind, created_at, note],
        )?;
        tx.execute(
            "DELETE FROM snapshot_faces WHERE snapshot_id = ?1",
            params![id],
        )?;

        let mut dedup: HashSet<(String, u32)> = HashSet::new();
        let mut stored_faces = Vec::new();
        {
            let mut insert = tx.prepare(
                "INSERT INTO snapshot_faces (
                    snapshot_id, normalized_path, face_index, original_path, family, style
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for entry in faces {
                let norm = normalize_path_key(&entry.face_id.path);
                if !dedup.insert((norm.clone(), entry.face_id.index)) {
                    continue;
                }
                insert.execute(params![
                    id,
                    norm,
                    i64::from(entry.face_id.index),
                    entry.face_id.path.to_string_lossy().as_ref(),
                    entry.family,
                    entry.style,
                ])?;
                stored_faces.push(entry.clone());
            }
        }
        tx.commit()?;

        let snapshot = SnapshotSummary {
            name: display_name,
            is_safety,
            created_at,
            face_count: stored_faces.len(),
            description: note,
            faces: Some(stored_faces),
        };
        Ok(TakeSnapshotResult {
            snapshot,
            overwritten,
            previous_summary,
        })
    }

    /// Take a full (`families == None`) or partial (`families == Some(list)`) **Snapshot**
    /// from SQLite state.
    pub fn take_snapshot(
        &mut self,
        name: &str,
        families: Option<&[String]>,
        description: Option<&str>,
    ) -> Result<TakeSnapshotResult, SnapshotError> {
        let faces = match families {
            None => self.collect_active_non_system_faces()?,
            Some(list) => self.collect_non_system_faces_for_families(list)?,
        };
        self.save_snapshot_entries(name, &faces, description, false)
    }

    /// Capture a uniquely named timestamped **Safety snapshot** (`safety-YYYYMMDD-HHMMSS`,
    /// with `-<n>` suffix only if another safety snapshot already exists for that second).
    pub fn take_safety_snapshot(
        &mut self,
        faces: &[SnapshotFaceEntry],
        description: Option<&str>,
    ) -> Result<SnapshotSummary, SnapshotError> {
        let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S");
        let base = format!("safety-{stamp}");
        let mut candidate = base.clone();
        let mut suffix = 1u32;
        while self
            .load_snapshot_summary_by_id(&candidate.to_lowercase(), false)?
            .is_some()
        {
            candidate = format!("{base}-{suffix}");
            suffix += 1;
        }
        let saved = self.save_snapshot_entries(&candidate, faces, description, true)?;
        Ok(saved.snapshot)
    }

    /// Fetch a **Snapshot** with its exact `faces` list, or return a structured `NotFound`
    /// error listing up to 10 existing snapshot names + total count.
    pub fn get_snapshot(&self, name: &str) -> Result<SnapshotSummary, SnapshotError> {
        let (id, trimmed) = normalize_snapshot_id(name)?;
        match self.load_snapshot_summary_by_id(&id, true)? {
            Some(snap) => Ok(snap),
            None => Err(self.snapshot_not_found_error(&trimmed)?),
        }
    }

    /// List stored **Snapshots** (`full == false` omits `faces`; `full == true` includes them).
    pub fn list_snapshots(&self, full: bool) -> Result<SnapshotList, SnapshotError> {
        let ids: Vec<String> = {
            let mut stmt = self.conn.prepare(
                "SELECT id FROM snapshots ORDER BY created_at DESC, name COLLATE NOCASE ASC",
            )?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            out
        };

        let mut snapshots = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(summary) = self.load_snapshot_summary_by_id(&id, full)? {
                snapshots.push(summary);
            }
        }
        let total = snapshots.len();
        let note = if full {
            None
        } else {
            Some(
                "Slim snapshot list: exact face entries omitted. Pass full: true (--full) to include every recorded FaceId."
                    .into(),
            )
        };
        Ok(SnapshotList {
            slim: !full,
            total,
            snapshots,
            note,
        })
    }

    /// Delete a **Snapshot** by name; missing names return `SnapshotError::NotFound`
    /// enumerating up to 10 existing names + total count.
    pub fn delete_snapshot(&mut self, name: &str) -> Result<SnapshotSummary, SnapshotError> {
        let (id, trimmed) = normalize_snapshot_id(name)?;
        let Some(summary) = self.load_snapshot_summary_by_id(&id, false)? else {
            return Err(self.snapshot_not_found_error(&trimmed)?);
        };
        self.conn
            .execute("DELETE FROM snapshots WHERE id = ?1", params![id])?;
        Ok(summary)
    }

    /// Export a **Snapshot** as pretty-printed JSON to `path`.
    pub fn export_snapshot_json(
        &self,
        name: &str,
        path: &Path,
    ) -> Result<SnapshotSummary, SnapshotError> {
        let snap = self.get_snapshot(name)?;
        write_snapshot_export_file(&snap, path)?;
        Ok(snap)
    }

    /// Import a **Snapshot** from a JSON file written by [`Self::export_snapshot_json`].
    pub fn import_snapshot_json(
        &mut self,
        path: &Path,
    ) -> Result<TakeSnapshotResult, SnapshotError> {
        let parsed = read_snapshot_export_file(path)?;
        self.save_snapshot_entries(
            &parsed.name,
            &parsed.faces,
            parsed.description.as_deref(),
            parsed.is_safety,
        )
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use tempfile::TempDir;

    use super::{MAX_LISTED_SNAPSHOTS_IN_ERROR, SnapshotError, SnapshotFaceEntry};
    use crate::db::{ScannedFileRecord, StateDb};
    use crate::model::{Face, FaceId, FontFormat, Source};
    use crate::paths::normalize_path_key;

    fn add_face(db: &mut StateDb, path: &Path, family: &str, source: Source, active: bool) {
        let face = Face {
            id: FaceId {
                path: path.to_path_buf(),
                index: 0,
            },
            source,
            format: FontFormat::Ttf,
            family: family.into(),
            localized_family: None,
            style: "Regular".into(),
            postscript_name: None,
            active,
            session_only: false,
            is_variable: false,
            weight_class: 400,
            is_italic: false,
            glyph_count: 100,
            char_count: 80,
            cjk_count: 0,
            scripts: vec!["Latin".into()],
            opentype_features: Vec::new(),
            copyright: None,
            license_text: None,
            license_url: None,
            version: None,
            designer: None,
            manufacturer: None,
            file_size: 2048,
            file_hash: None,
            cmap_ranges: vec![(0x41, 0x5A)],
        };
        db.upsert_file_and_faces(
            &ScannedFileRecord {
                normalized_path: normalize_path_key(path),
                original_path: path.to_path_buf(),
                source,
                format: FontFormat::Ttf,
                mtime_secs: 100,
                mtime_nanos: 0,
                file_size: 2048,
                file_hash: None,
            },
            &[face],
        )
        .unwrap();
    }

    #[test]
    fn take_snapshot_overwrite_reports_previous_summary_and_partial_mode() {
        let tmp = TempDir::new().unwrap();
        let mut db = StateDb::open(&tmp.path().join("state.db")).unwrap();

        let sys_p = tmp.path().join("sys.ttf");
        let a_p = tmp.path().join("a.ttf");
        let b_p = tmp.path().join("b.ttf");
        add_face(&mut db, &sys_p, "WinSys", Source::System, true);
        add_face(&mut db, &a_p, "Alpha", Source::Library, true);
        add_face(&mut db, &b_p, "Beta", Source::Library, false);

        // Full snapshot records ONLY active non-system faces (Alpha, never WinSys or inactive Beta).
        let first = db
            .take_snapshot("work", None, Some("Initial work set"))
            .unwrap();
        assert!(!first.overwritten);
        assert!(first.previous_summary.is_none());
        assert_eq!(first.snapshot.face_count, 1);
        assert_eq!(first.snapshot.faces.as_ref().unwrap()[0].family, "Alpha");

        // Partial snapshot overwrites "work" with both Alpha and Beta, returning previous_summary!
        let families = vec!["Alpha".to_string(), "Beta".to_string()];
        let second = db
            .take_snapshot("work", Some(&families), Some("Expanded set"))
            .unwrap();
        assert!(second.overwritten);
        let prev = second
            .previous_summary
            .expect("previous_summary expected on overwrite");
        assert_eq!(prev.name, "work");
        assert_eq!(prev.face_count, 1);
        assert!(!prev.is_safety);
        assert_eq!(second.snapshot.face_count, 2);

        // Slim vs full listing.
        let slim = db.list_snapshots(false).unwrap();
        assert!(slim.slim);
        assert_eq!(slim.total, 1);
        assert!(slim.snapshots[0].faces.is_none());

        let full = db.list_snapshots(true).unwrap();
        assert!(!full.slim);
        assert_eq!(full.snapshots[0].faces.as_ref().unwrap().len(), 2);
    }

    #[test]
    fn missing_snapshot_error_lists_up_to_ten_existing_names_and_total() {
        let tmp = TempDir::new().unwrap();
        let mut db = StateDb::open(&tmp.path().join("state.db")).unwrap();

        for idx in 1..=12 {
            db.save_snapshot_entries(&format!("snap-{idx:02}"), &[], None, false)
                .unwrap();
        }

        let err = db.get_snapshot("does-not-exist").unwrap_err();
        match err {
            SnapshotError::NotFound {
                requested,
                existing_total,
                existing_sample,
                message,
            } => {
                assert_eq!(requested, "does-not-exist");
                assert_eq!(existing_total, 12);
                assert_eq!(existing_sample.len(), MAX_LISTED_SNAPSHOTS_IN_ERROR);
                assert!(message.contains("12 total"));
                assert!(message.contains("snap-"));
            }
            other => panic!("expected NotFound, got {other:?}"),
        }

        // delete_snapshot also returns the same structured NotFound error.
        let del_err = db.delete_snapshot("missing-del").unwrap_err();
        assert!(matches!(
            del_err,
            SnapshotError::NotFound {
                existing_total: 12,
                ..
            }
        ));
    }

    #[test]
    fn export_and_import_snapshot_json_round_trips_exact_face_ids() {
        let tmp = TempDir::new().unwrap();
        let mut db = StateDb::open(&tmp.path().join("state.db")).unwrap();

        let exact_entry = SnapshotFaceEntry {
            face_id: FaceId {
                path: tmp.path().join("v1").join("Poster.ttf"),
                index: 1,
            },
            family: "Poster Sans".into(),
            style: "Bold".into(),
        };
        db.save_snapshot_entries(
            "poster-set",
            std::slice::from_ref(&exact_entry),
            Some("Poster export"),
            false,
        )
        .unwrap();

        let json_path = tmp.path().join("exports").join("poster.json");
        let exported = db.export_snapshot_json("poster-set", &json_path).unwrap();
        assert_eq!(exported.face_count, 1);
        assert!(json_path.is_file());

        db.delete_snapshot("poster-set").unwrap();
        assert_eq!(db.list_snapshots(false).unwrap().total, 0);

        let imported = db.import_snapshot_json(&json_path).unwrap();
        assert!(!imported.overwritten);
        assert_eq!(imported.snapshot.name, "poster-set");
        assert_eq!(imported.snapshot.face_count, 1);
        assert_eq!(imported.snapshot.faces.as_ref().unwrap()[0], exact_entry);
    }
}
