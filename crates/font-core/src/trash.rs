//! Independent application **Trash** persistence and safe file-move helpers (`GLOSSARY.md`: Trash).
//!
//! Stores removed **Font files** under `<data_root>/Trash/` and tracks their metadata in the
//! SQLite `trash_items` table (`id`, `trash_filename`, `original_path`, `library_id`,
//! `family_name`, `style_name`, `trashed_at`, `file_size`).
//!
//! Deleting from `font_files` cascades to `faces` while keeping `family_curation` intact so
//! restoring or re-importing a family preserves favorites, ratings, and tags.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::db::{DbError, StateDb};
use crate::model::FaceId;

static TRASH_SEQ: AtomicU64 = AtomicU64::new(1);

/// One **Font file** held in the app's independent **Trash**.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrashItem {
    pub id: String,
    pub trash_filename: String,
    pub original_path: PathBuf,
    pub library_id: Option<String>,
    pub family_name: String,
    pub style_name: String,
    pub trashed_at: String,
    pub file_size: u64,
}

/// Outcome of moving one or more font targets into **Trash**.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MoveToTrashResult {
    pub moved: Vec<TrashItem>,
    pub skipped_system: Vec<FaceId>,
    pub deactivated_count: usize,
    pub errors: Vec<String>,
}

/// One **Trash** entry restored back to disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoredTrashItem {
    pub id: String,
    pub family_name: String,
    pub style_name: String,
    pub original_path: PathBuf,
    pub restored_path: PathBuf,
    pub renamed: bool,
}

/// Outcome of restoring one or more items from **Trash**.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RestoreFromTrashResult {
    pub restored: Vec<RestoredTrashItem>,
    pub errors: Vec<String>,
}

/// Outcome of permanently deleting selected **Trash** entries or emptying **Trash**.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PurgeTrashResult {
    pub removed_count: usize,
    pub freed_bytes: u64,
    pub removed_ids: Vec<String>,
    pub errors: Vec<String>,
}

/// Generate a collision-free Trash item ID (`trash-<millis>-<seq>`).
pub fn generate_trash_id() -> String {
    let millis = chrono::Utc::now().timestamp_millis();
    let seq = TRASH_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("trash-{millis}-{seq:04}")
}

/// Build a collision-safe filename inside `<data_root>/Trash/` for `original_path`.
pub fn unique_trash_filename(trash_dir: &Path, id: &str, original_path: &Path) -> String {
    let base = original_path
        .file_name()
        .and_then(|s| s.to_str())
        .map(sanitize_filename)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "font.bin".to_owned());

    let candidate = format!("{id}_{base}");
    if !trash_dir.join(&candidate).exists() {
        return candidate;
    }

    for n in 1u32..10_000 {
        let alt = format!("{id}_{n}_{base}");
        if !trash_dir.join(&alt).exists() {
            return alt;
        }
    }
    format!("{id}_overflow_{base}")
}

/// Compute a collision-safe restore path for `original_path`.
///
/// If `original_path` does not exist on disk, returns `(original_path, false)`.
/// Otherwise returns `(Name (restored 1).ext, true)` (incrementing until free).
pub fn resolve_restore_destination(original_path: &Path) -> (PathBuf, bool) {
    if !original_path.exists() {
        return (original_path.to_path_buf(), false);
    }

    let parent = original_path.parent().unwrap_or_else(|| Path::new("."));
    let stem = original_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("font");
    let ext = original_path.extension().and_then(|e| e.to_str());

    for n in 1u32..100_000 {
        let file_name = match ext {
            Some(ext) if !ext.is_empty() => format!("{stem} (restored {n}).{ext}"),
            _ => format!("{stem} (restored {n})"),
        };
        let candidate = parent.join(file_name);
        if !candidate.exists() {
            return (candidate, true);
        }
    }
    (parent.join(format!("{stem} (restored)")), true)
}

/// Move a file safely across directories and across volumes/drive letters.
///
/// Uses `fs::rename` first; if that fails (for instance cross-volume EXDEV on Windows),
/// falls back to copying bytes and removing the source file.
pub fn move_file_safely(src: &Path, dst: &Path) -> std::io::Result<()> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(rename_err) => {
            if !src.exists() {
                return Err(rename_err);
            }
            if let Err(copy_err) = fs::copy(src, dst) {
                let _ = fs::remove_file(dst);
                return Err(copy_err);
            }
            fs::remove_file(src)?;
            Ok(())
        }
    }
}

fn sanitize_filename(name: &str) -> String {
    name.chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0' => '_',
            _ => c,
        })
        .collect()
}

impl StateDb {
    /// Ensure `trash_items` contains the rich Trash metadata columns (`trash_filename`,
    /// `library_id`, `family_name`, `style_name`, `trashed_at`) while remaining backward
    /// compatible with databases created by the base schema v1.
    pub fn ensure_trash_schema(&self) -> Result<(), DbError> {
        if self.readonly {
            return Ok(());
        }
        let existing_cols = self.trash_table_columns()?;
        let additions = [
            ("trash_filename", "TEXT NOT NULL DEFAULT ''"),
            ("library_id", "TEXT"),
            ("family_name", "TEXT NOT NULL DEFAULT ''"),
            ("style_name", "TEXT NOT NULL DEFAULT ''"),
            ("trashed_at", "TEXT NOT NULL DEFAULT ''"),
        ];
        for (col, def) in additions {
            if !existing_cols.contains(col) {
                self.conn.execute(
                    &format!("ALTER TABLE trash_items ADD COLUMN {col} {def}"),
                    [],
                )?;
            }
        }
        Ok(())
    }

    fn trash_table_columns(&self) -> Result<HashSet<String>, DbError> {
        let mut stmt = self.conn.prepare("PRAGMA table_info(trash_items)")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
        let mut cols = HashSet::new();
        for r in rows {
            cols.insert(r?);
        }
        Ok(cols)
    }

    /// Insert one **TrashItem** row into `trash_items`.
    pub fn insert_trash_item(
        &self,
        item: &TrashItem,
        trash_full_path: &Path,
    ) -> Result<(), DbError> {
        self.ensure_trash_schema()?;
        self.conn.execute(
            "INSERT INTO trash_items (
                id, original_path, trash_path, family, file_size, deleted_at,
                trash_filename, library_id, family_name, style_name, trashed_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                item.id,
                item.original_path.to_string_lossy().as_ref(),
                trash_full_path.to_string_lossy().as_ref(),
                item.family_name,
                item.file_size as i64,
                item.trashed_at,
                item.trash_filename,
                item.library_id,
                item.family_name,
                item.style_name,
                item.trashed_at,
            ],
        )?;
        Ok(())
    }

    /// List all items currently in **Trash**, newest first.
    pub fn list_trash_items(&self) -> Result<Vec<TrashItem>, DbError> {
        self.ensure_trash_schema()?;
        let mut stmt = self.conn.prepare(
            "SELECT
                id,
                CASE WHEN trash_filename != '' THEN trash_filename ELSE trash_path END,
                original_path,
                library_id,
                CASE WHEN family_name != '' THEN family_name ELSE COALESCE(family, '') END,
                style_name,
                CASE WHEN trashed_at != '' THEN trashed_at ELSE deleted_at END,
                file_size
             FROM trash_items
             ORDER BY CASE WHEN trashed_at != '' THEN trashed_at ELSE deleted_at END DESC, id DESC",
        )?;
        let rows = stmt.query_map([], map_trash_row)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Fetch a single **TrashItem** by ID.
    pub fn get_trash_item(&self, id: &str) -> Result<Option<TrashItem>, DbError> {
        self.ensure_trash_schema()?;
        self.conn
            .query_row(
                "SELECT
                    id,
                    CASE WHEN trash_filename != '' THEN trash_filename ELSE trash_path END,
                    original_path,
                    library_id,
                    CASE WHEN family_name != '' THEN family_name ELSE COALESCE(family, '') END,
                    style_name,
                    CASE WHEN trashed_at != '' THEN trashed_at ELSE deleted_at END,
                    file_size
                 FROM trash_items
                 WHERE id = ?1",
                params![id],
                map_trash_row,
            )
            .optional()
            .map_err(DbError::from)
    }

    /// Delete one row from `trash_items` by ID.
    pub fn delete_trash_item(&self, id: &str) -> Result<bool, DbError> {
        self.ensure_trash_schema()?;
        let affected = self
            .conn
            .execute("DELETE FROM trash_items WHERE id = ?1", params![id])?;
        Ok(affected > 0)
    }

    /// Clear all rows from `trash_items` and return how many were deleted.
    pub fn clear_all_trash_items(&self) -> Result<usize, DbError> {
        self.ensure_trash_schema()?;
        let affected = self.conn.execute("DELETE FROM trash_items", [])?;
        Ok(affected)
    }

    /// Remove a single font file from `font_files` (cascading to `faces`) and `active_faces`,
    /// leaving `family_curation` untouched.
    pub fn remove_indexed_file(&mut self, normalized_path: &str) -> Result<bool, DbError> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "DELETE FROM active_faces WHERE normalized_path = ?1",
            params![normalized_path],
        )?;
        let removed = tx.execute(
            "DELETE FROM font_files WHERE normalized_path = ?1",
            params![normalized_path],
        )?;
        tx.commit()?;
        Ok(removed > 0)
    }
}

fn map_trash_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TrashItem> {
    let id: String = row.get(0)?;
    let raw_trash_filename: String = row.get(1)?;
    let trash_filename = Path::new(&raw_trash_filename)
        .file_name()
        .and_then(|n| n.to_str())
        .map(ToOwned::to_owned)
        .unwrap_or(raw_trash_filename);
    let original_path: String = row.get(2)?;
    let library_id: Option<String> = row.get(3)?;
    let family_name: String = row.get(4)?;
    let style_name: String = row.get(5)?;
    let trashed_at: String = row.get(6)?;
    let file_size: i64 = row.get(7)?;
    Ok(TrashItem {
        id,
        trash_filename,
        original_path: PathBuf::from(original_path),
        library_id,
        family_name,
        style_name,
        trashed_at,
        file_size: file_size.max(0) as u64,
    })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::{
        TrashItem, generate_trash_id, move_file_safely, resolve_restore_destination,
        unique_trash_filename,
    };
    use crate::db::StateDb;
    use crate::model::{LicenseSource, LicenseVerdict};

    #[test]
    fn resolve_restore_destination_handles_missing_and_colliding_paths() {
        let tmp = TempDir::new().unwrap();
        let orig = tmp.path().join("Alpha.ttf");

        let (dest0, renamed0) = resolve_restore_destination(&orig);
        assert_eq!(dest0, orig);
        assert!(!renamed0);

        fs::write(&orig, b"existing").unwrap();
        let (dest1, renamed1) = resolve_restore_destination(&orig);
        assert_eq!(dest1, tmp.path().join("Alpha (restored 1).ttf"));
        assert!(renamed1);

        fs::write(&dest1, b"restored 1").unwrap();
        let (dest2, renamed2) = resolve_restore_destination(&orig);
        assert_eq!(dest2, tmp.path().join("Alpha (restored 2).ttf"));
        assert!(renamed2);
    }

    #[test]
    fn trash_db_crud_and_remove_indexed_file_preserves_curation() {
        let tmp = TempDir::new().unwrap();
        let mut db = StateDb::open(&tmp.path().join("state.db")).unwrap();

        db.set_family_curation(
            "Curated Sans",
            true,
            5,
            Some("keep me"),
            LicenseVerdict::FreeCommercial,
            LicenseSource::Manual,
        )
        .unwrap();

        let id = generate_trash_id();
        let trash_dir = tmp.path().join("Trash");
        fs::create_dir_all(&trash_dir).unwrap();
        let orig = tmp.path().join("Library").join("Curated.ttf");
        let trash_filename = unique_trash_filename(&trash_dir, &id, &orig);
        let item = TrashItem {
            id: id.clone(),
            trash_filename: trash_filename.clone(),
            original_path: orig,
            library_id: Some("default".into()),
            family_name: "Curated Sans".into(),
            style_name: "Regular".into(),
            trashed_at: chrono::Utc::now().to_rfc3339(),
            file_size: 4096,
        };

        db.insert_trash_item(&item, &trash_dir.join(&trash_filename))
            .unwrap();
        let listed = db.list_trash_items().unwrap();
        assert_eq!(listed, vec![item.clone()]);
        assert_eq!(db.get_trash_item(&id).unwrap(), Some(item));
        assert_eq!(db.status_counts().unwrap().trash_count, 1);

        // Removing an indexed file must never drop family_curation.
        let _ = db.remove_indexed_file("nonexistent/path").unwrap();
        assert!(db.has_family_curation("Curated Sans").unwrap());

        assert!(db.delete_trash_item(&id).unwrap());
        assert!(db.list_trash_items().unwrap().is_empty());
        assert_eq!(db.status_counts().unwrap().trash_count, 0);
    }

    #[test]
    fn move_file_safely_relocates_file_and_creates_parent_dir() {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("a.ttf");
        let dst = tmp.path().join("nested").join("dir").join("b.ttf");
        fs::write(&src, b"font-bytes").unwrap();
        move_file_safely(&src, &dst).unwrap();
        assert!(!src.exists());
        assert_eq!(fs::read(&dst).unwrap(), b"font-bytes");
    }
}
