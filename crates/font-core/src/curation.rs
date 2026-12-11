//! Family-keyed curation: Favorites, 1–5 star ratings, semantic Tags, Notes,
//! and Collections (`GLOSSARY.md`, Issue #9 / T08).
//!
//! All curation rows are keyed by normalized **Family** identity rather than file
//! paths, so deleting and re-importing a **Font file** preserves user curation.

use std::collections::{BTreeMap, HashSet};

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::db::{DbError, StateDb};
use crate::model::{LicenseSource, LicenseVerdict, TagColorKey};

/// Maximum valid star rating (`1..=5`, with `0` meaning unrated / cleared).
pub const MAX_RATING: u8 = 5;

/// Errors returned by curation operations.
#[derive(Debug, Error)]
pub enum CurationError {
    #[error("invalid family name: {0}")]
    InvalidFamily(String),
    #[error("invalid rating {rating}: must be between 0 and {MAX_RATING} (0 clears rating)")]
    InvalidRating { rating: u8 },
    #[error("invalid tag name: {0}")]
    InvalidTagName(String),
    #[error("invalid tag color key '{0}': expected one of blue, green, amber, red, purple, gray")]
    InvalidTagColor(String),
    #[error("tag '{0}' already exists")]
    TagAlreadyExists(String),
    #[error("tag '{0}' not found")]
    TagNotFound(String),
    #[error("invalid collection name: {0}")]
    InvalidCollectionName(String),
    #[error("collection '{0}' already exists")]
    CollectionAlreadyExists(String),
    #[error("collection '{0}' not found")]
    CollectionNotFound(String),
    #[error("database error: {0}")]
    Db(#[from] DbError),
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

/// Normalize a **Family** name into a case-insensitive lookup key.
pub fn normalize_family_key(family: &str) -> String {
    family.trim().to_lowercase()
}

/// Strictly parse a semantic [`TagColorKey`] string.
///
/// Rejects raw hex colours (e.g. `#ff0000`) and unknown names so tags always map
/// through theme tokens (`DESIGN.md`).
pub fn parse_tag_color_key(raw: &str) -> Result<TagColorKey, CurationError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "blue" => Ok(TagColorKey::Blue),
        "green" => Ok(TagColorKey::Green),
        "amber" => Ok(TagColorKey::Amber),
        "red" => Ok(TagColorKey::Red),
        "purple" => Ok(TagColorKey::Purple),
        "gray" | "grey" => Ok(TagColorKey::Gray),
        _ => Err(CurationError::InvalidTagColor(raw.trim().to_owned())),
    }
}

/// Full curation state for a single **Family**.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FamilyCuration {
    pub family: String,
    pub favorite: bool,
    pub rating: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub tags: Vec<String>,
    pub collections: Vec<String>,
}

/// A semantic user **Tag** and its attached **Families**.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagRecord {
    pub id: i64,
    pub name: String,
    pub color_key: TagColorKey,
    pub family_count: usize,
    pub families: Vec<String>,
}

/// A named **Collection** of **Families**.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectionRecord {
    pub id: i64,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub created_at: String,
    pub families: Vec<String>,
}

/// Slim or full curation overview returned by `list_curation(full)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CurationList {
    pub slim: bool,
    pub favorites_count: usize,
    pub rated_count: usize,
    pub tags_count: usize,
    pub collections_count: usize,
    pub notes_count: usize,
    pub favorites: Vec<String>,
    pub ratings: BTreeMap<String, u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<TagRecord>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collections: Option<Vec<CollectionRecord>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl StateDb {
    /// Resolve a canonical stored family key matching `raw_family` case-insensitively.
    ///
    /// Checks existing `family_curation`, `faces`, `family_tags`, and `collection_families`
    /// rows before falling back to `raw_family.trim()` so case variants never create
    /// duplicate curation rows.
    fn resolve_family_key(&self, raw_family: &str) -> Result<String, CurationError> {
        let trimmed = raw_family.trim();
        if trimmed.is_empty() {
            return Err(CurationError::InvalidFamily(
                "family name cannot be empty".into(),
            ));
        }
        let norm = normalize_family_key(trimmed);

        for sql in [
            "SELECT family FROM family_curation WHERE LOWER(TRIM(family)) = ?1 LIMIT 1",
            "SELECT family FROM faces WHERE LOWER(TRIM(family)) = ?1 LIMIT 1",
            "SELECT family FROM family_tags WHERE LOWER(TRIM(family)) = ?1 LIMIT 1",
            "SELECT family FROM collection_families WHERE LOWER(TRIM(family)) = ?1 LIMIT 1",
        ] {
            if let Some(existing) = self
                .conn
                .query_row(sql, params![norm], |row| row.get::<_, String>(0))
                .optional()?
            {
                return Ok(existing);
            }
        }

        Ok(trimmed.to_owned())
    }

    fn ensure_curation_row(&self, family: &str) -> Result<(), CurationError> {
        let now = chrono::Utc::now().to_rfc3339();
        self.conn.execute(
            "INSERT OR IGNORE INTO family_curation (
                family, favorite, rating, notes, license_verdict, license_source, updated_at
            ) VALUES (?1, 0, 0, NULL, ?2, ?3, ?4)",
            params![
                family,
                LicenseVerdict::Unknown.as_str(),
                LicenseSource::Auto.as_str(),
                now,
            ],
        )?;
        Ok(())
    }

    /// Read full curation details for one **Family**.
    pub fn get_family_curation(&self, raw_family: &str) -> Result<FamilyCuration, CurationError> {
        let family = self.resolve_family_key(raw_family)?;
        let norm = normalize_family_key(&family);

        let row: Option<(i32, i64, Option<String>)> = self
            .conn
            .query_row(
                "SELECT favorite, rating, notes
                 FROM family_curation
                 WHERE LOWER(TRIM(family)) = ?1
                 LIMIT 1",
                params![norm],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;

        let (favorite, rating, note) = match row {
            Some((fav, rat, note)) => (
                fav != 0,
                rat.clamp(0, i64::from(MAX_RATING)) as u8,
                note.and_then(|s| {
                    let t = s.trim();
                    if t.is_empty() {
                        None
                    } else {
                        Some(t.to_owned())
                    }
                }),
            ),
            None => (false, 0, None),
        };

        let mut tags = Vec::new();
        {
            let mut stmt = self.conn.prepare(
                "SELECT t.name
                 FROM family_tags ft
                 JOIN tags t ON t.id = ft.tag_id
                 WHERE LOWER(TRIM(ft.family)) = ?1
                 ORDER BY t.name COLLATE NOCASE ASC",
            )?;
            let rows = stmt.query_map(params![norm], |r| r.get::<_, String>(0))?;
            for r in rows {
                tags.push(r?);
            }
        }

        let mut collections = Vec::new();
        {
            let mut stmt = self.conn.prepare(
                "SELECT c.name
                 FROM collection_families cf
                 JOIN collections c ON c.id = cf.collection_id
                 WHERE LOWER(TRIM(cf.family)) = ?1
                 ORDER BY c.name COLLATE NOCASE ASC",
            )?;
            let rows = stmt.query_map(params![norm], |r| r.get::<_, String>(0))?;
            for r in rows {
                collections.push(r?);
            }
        }

        Ok(FamilyCuration {
            family,
            favorite,
            rating,
            note,
            tags,
            collections,
        })
    }

    /// Explicitly set the **Favorite** flag for a **Family** without altering rating or notes.
    pub fn set_favorite(
        &mut self,
        raw_family: &str,
        favorite: bool,
    ) -> Result<FamilyCuration, CurationError> {
        let family = self.resolve_family_key(raw_family)?;
        self.ensure_curation_row(&family)?;
        let now = chrono::Utc::now().to_rfc3339();
        self.conn.execute(
            "UPDATE family_curation SET favorite = ?1, updated_at = ?2 WHERE family = ?3",
            params![i32::from(favorite), now, family],
        )?;
        self.get_family_curation(&family)
    }

    /// Toggle the **Favorite** flag for a **Family** and return the updated record.
    pub fn toggle_favorite(&mut self, raw_family: &str) -> Result<FamilyCuration, CurationError> {
        let current = self.get_family_curation(raw_family)?;
        self.set_favorite(&current.family, !current.favorite)
    }

    /// Set a **Family**'s star rating (`1..=5`), or clear it with `0`.
    ///
    /// - Passing `rating > 5` returns `Err(CurationError::InvalidRating)`.
    /// - Passing `rating == 0` clears `rating` to `0` and **NEVER** clears `favorite`.
    pub fn set_rating(
        &mut self,
        raw_family: &str,
        rating: u8,
    ) -> Result<FamilyCuration, CurationError> {
        if rating > MAX_RATING {
            return Err(CurationError::InvalidRating { rating });
        }
        let family = self.resolve_family_key(raw_family)?;
        self.ensure_curation_row(&family)?;
        let now = chrono::Utc::now().to_rfc3339();
        self.conn.execute(
            "UPDATE family_curation SET rating = ?1, updated_at = ?2 WHERE family = ?3",
            params![i64::from(rating), now, family],
        )?;
        self.get_family_curation(&family)
    }

    /// Set or clear a **Family**'s note (empty or whitespace-only string clears the note).
    pub fn set_note(
        &mut self,
        raw_family: &str,
        note: &str,
    ) -> Result<FamilyCuration, CurationError> {
        let family = self.resolve_family_key(raw_family)?;
        self.ensure_curation_row(&family)?;
        let trimmed = note.trim();
        let stored: Option<&str> = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        };
        let now = chrono::Utc::now().to_rfc3339();
        self.conn.execute(
            "UPDATE family_curation SET notes = ?1, updated_at = ?2 WHERE family = ?3",
            params![stored, now, family],
        )?;
        self.get_family_curation(&family)
    }

    // -----------------------------------------------------------------------
    // Tags CRUD
    // -----------------------------------------------------------------------

    fn find_tag_id_and_name(&self, name: &str) -> Result<Option<(i64, String)>, CurationError> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(CurationError::InvalidTagName(
                "tag name cannot be empty".into(),
            ));
        }
        let found = self
            .conn
            .query_row(
                "SELECT id, name FROM tags WHERE LOWER(TRIM(name)) = LOWER(?1) LIMIT 1",
                params![trimmed],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?;
        Ok(found)
    }

    fn load_tag_by_id(&self, id: i64) -> Result<TagRecord, CurationError> {
        let (name, color_str): (String, String) = self.conn.query_row(
            "SELECT name, color_key FROM tags WHERE id = ?1",
            params![id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;

        let mut families = Vec::new();
        {
            let mut stmt = self.conn.prepare(
                "SELECT family FROM family_tags WHERE tag_id = ?1 ORDER BY family COLLATE NOCASE ASC",
            )?;
            let rows = stmt.query_map(params![id], |r| r.get::<_, String>(0))?;
            for r in rows {
                families.push(r?);
            }
        }

        Ok(TagRecord {
            id,
            name,
            color_key: TagColorKey::parse(&color_str),
            family_count: families.len(),
            families,
        })
    }

    /// Create a new semantic **Tag** using a [`TagColorKey`] (never raw hex).
    pub fn create_tag(
        &mut self,
        name: &str,
        color_key: TagColorKey,
    ) -> Result<TagRecord, CurationError> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(CurationError::InvalidTagName(
                "tag name cannot be empty".into(),
            ));
        }
        if self.find_tag_id_and_name(trimmed)?.is_some() {
            return Err(CurationError::TagAlreadyExists(trimmed.to_owned()));
        }
        self.conn.execute(
            "INSERT INTO tags (name, color_key) VALUES (?1, ?2)",
            params![trimmed, color_key.as_str()],
        )?;
        let id = self.conn.last_insert_rowid();
        self.load_tag_by_id(id)
    }

    /// Rename a **Tag** and/or change its semantic [`TagColorKey`].
    pub fn update_tag(
        &mut self,
        name: &str,
        new_name: Option<&str>,
        color_key: Option<TagColorKey>,
    ) -> Result<TagRecord, CurationError> {
        let Some((id, current_name)) = self.find_tag_id_and_name(name)? else {
            return Err(CurationError::TagNotFound(name.trim().to_owned()));
        };

        if let Some(raw_new) = new_name {
            let trimmed_new = raw_new.trim();
            if trimmed_new.is_empty() {
                return Err(CurationError::InvalidTagName(
                    "new tag name cannot be empty".into(),
                ));
            }
            if !trimmed_new.eq_ignore_ascii_case(&current_name)
                && self.find_tag_id_and_name(trimmed_new)?.is_some()
            {
                return Err(CurationError::TagAlreadyExists(trimmed_new.to_owned()));
            }
            self.conn.execute(
                "UPDATE tags SET name = ?1 WHERE id = ?2",
                params![trimmed_new, id],
            )?;
        }

        if let Some(key) = color_key {
            self.conn.execute(
                "UPDATE tags SET color_key = ?1 WHERE id = ?2",
                params![key.as_str(), id],
            )?;
        }

        self.load_tag_by_id(id)
    }

    /// Delete a **Tag** (cascades removal from `family_tags`).
    pub fn delete_tag(&mut self, name: &str) -> Result<(), CurationError> {
        let Some((id, _)) = self.find_tag_id_and_name(name)? else {
            return Err(CurationError::TagNotFound(name.trim().to_owned()));
        };
        self.conn
            .execute("DELETE FROM tags WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Attach an existing **Tag** to a **Family** (idempotent).
    pub fn attach_tag(
        &mut self,
        raw_family: &str,
        tag_name: &str,
    ) -> Result<FamilyCuration, CurationError> {
        let family = self.resolve_family_key(raw_family)?;
        let Some((tag_id, _)) = self.find_tag_id_and_name(tag_name)? else {
            return Err(CurationError::TagNotFound(tag_name.trim().to_owned()));
        };
        self.conn.execute(
            "INSERT OR IGNORE INTO family_tags (family, tag_id) VALUES (?1, ?2)",
            params![family, tag_id],
        )?;
        self.get_family_curation(&family)
    }

    /// Detach a **Tag** from a **Family** (idempotent if not attached; errors if tag does not exist).
    pub fn detach_tag(
        &mut self,
        raw_family: &str,
        tag_name: &str,
    ) -> Result<FamilyCuration, CurationError> {
        let family = self.resolve_family_key(raw_family)?;
        let Some((tag_id, _)) = self.find_tag_id_and_name(tag_name)? else {
            return Err(CurationError::TagNotFound(tag_name.trim().to_owned()));
        };
        let norm = normalize_family_key(&family);
        self.conn.execute(
            "DELETE FROM family_tags WHERE LOWER(TRIM(family)) = ?1 AND tag_id = ?2",
            params![norm, tag_id],
        )?;
        self.get_family_curation(&family)
    }

    /// List all defined **Tags** sorted case-insensitively by name.
    pub fn list_tags(&self) -> Result<Vec<TagRecord>, CurationError> {
        let ids: Vec<i64> = {
            let mut stmt = self
                .conn
                .prepare("SELECT id FROM tags ORDER BY name COLLATE NOCASE ASC")?;
            let rows = stmt.query_map([], |r| r.get::<_, i64>(0))?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            out
        };
        let mut tags = Vec::with_capacity(ids.len());
        for id in ids {
            tags.push(self.load_tag_by_id(id)?);
        }
        Ok(tags)
    }

    /// Normalized family keys carrying `tag_name`.
    pub fn list_tag_family_keys(&self, tag_name: &str) -> Result<HashSet<String>, CurationError> {
        let Some((id, _)) = self.find_tag_id_and_name(tag_name)? else {
            return Err(CurationError::TagNotFound(tag_name.trim().to_owned()));
        };
        let tag = self.load_tag_by_id(id)?;
        Ok(tag
            .families
            .iter()
            .map(|f| normalize_family_key(f))
            .collect())
    }

    // -----------------------------------------------------------------------
    // Collections CRUD
    // -----------------------------------------------------------------------

    fn find_collection_id_and_name(
        &self,
        name: &str,
    ) -> Result<Option<(i64, String)>, CurationError> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(CurationError::InvalidCollectionName(
                "collection name cannot be empty".into(),
            ));
        }
        let found = self
            .conn
            .query_row(
                "SELECT id, name FROM collections WHERE LOWER(TRIM(name)) = LOWER(?1) LIMIT 1",
                params![trimmed],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?;
        Ok(found)
    }

    fn load_collection_by_id(&self, id: i64) -> Result<CollectionRecord, CurationError> {
        let (name, description, created_at): (String, Option<String>, String) =
            self.conn.query_row(
                "SELECT name, description, created_at FROM collections WHERE id = ?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;

        let mut families = Vec::new();
        {
            let mut stmt = self.conn.prepare(
                "SELECT family FROM collection_families WHERE collection_id = ?1 ORDER BY family COLLATE NOCASE ASC",
            )?;
            let rows = stmt.query_map(params![id], |r| r.get::<_, String>(0))?;
            for r in rows {
                families.push(r?);
            }
        }

        Ok(CollectionRecord {
            id,
            name,
            description,
            created_at,
            families,
        })
    }

    /// Create a new named **Collection**.
    pub fn create_collection(
        &mut self,
        name: &str,
        description: Option<&str>,
    ) -> Result<CollectionRecord, CurationError> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(CurationError::InvalidCollectionName(
                "collection name cannot be empty".into(),
            ));
        }
        if self.find_collection_id_and_name(trimmed)?.is_some() {
            return Err(CurationError::CollectionAlreadyExists(trimmed.to_owned()));
        }
        let desc = description
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let now = chrono::Utc::now().to_rfc3339();
        self.conn.execute(
            "INSERT INTO collections (name, description, created_at) VALUES (?1, ?2, ?3)",
            params![trimmed, desc, now],
        )?;
        let id = self.conn.last_insert_rowid();
        self.load_collection_by_id(id)
    }

    /// Rename an existing **Collection**.
    pub fn rename_collection(
        &mut self,
        name: &str,
        new_name: &str,
    ) -> Result<CollectionRecord, CurationError> {
        let Some((id, current_name)) = self.find_collection_id_and_name(name)? else {
            return Err(CurationError::CollectionNotFound(name.trim().to_owned()));
        };
        let trimmed_new = new_name.trim();
        if trimmed_new.is_empty() {
            return Err(CurationError::InvalidCollectionName(
                "new collection name cannot be empty".into(),
            ));
        }
        if !trimmed_new.eq_ignore_ascii_case(&current_name)
            && self.find_collection_id_and_name(trimmed_new)?.is_some()
        {
            return Err(CurationError::CollectionAlreadyExists(
                trimmed_new.to_owned(),
            ));
        }
        self.conn.execute(
            "UPDATE collections SET name = ?1 WHERE id = ?2",
            params![trimmed_new, id],
        )?;
        self.load_collection_by_id(id)
    }

    /// Delete a **Collection** (cascades removal from `collection_families`).
    pub fn delete_collection(&mut self, name: &str) -> Result<(), CurationError> {
        let Some((id, _)) = self.find_collection_id_and_name(name)? else {
            return Err(CurationError::CollectionNotFound(name.trim().to_owned()));
        };
        self.conn
            .execute("DELETE FROM collections WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Fetch one **Collection** by name.
    pub fn get_collection(&self, name: &str) -> Result<CollectionRecord, CurationError> {
        let Some((id, _)) = self.find_collection_id_and_name(name)? else {
            return Err(CurationError::CollectionNotFound(name.trim().to_owned()));
        };
        self.load_collection_by_id(id)
    }

    /// Add a **Family** to a **Collection** (idempotent).
    pub fn add_to_collection(
        &mut self,
        collection_name: &str,
        raw_family: &str,
    ) -> Result<CollectionRecord, CurationError> {
        let Some((col_id, _)) = self.find_collection_id_and_name(collection_name)? else {
            return Err(CurationError::CollectionNotFound(
                collection_name.trim().to_owned(),
            ));
        };
        let family = self.resolve_family_key(raw_family)?;
        let norm = normalize_family_key(&family);
        let already: Option<i64> = self
            .conn
            .query_row(
                "SELECT 1 FROM collection_families WHERE collection_id = ?1 AND LOWER(TRIM(family)) = ?2 LIMIT 1",
                params![col_id, norm],
                |r| r.get(0),
            )
            .optional()?;
        if already.is_none() {
            self.conn.execute(
                "INSERT INTO collection_families (collection_id, family) VALUES (?1, ?2)",
                params![col_id, family],
            )?;
        }
        self.load_collection_by_id(col_id)
    }

    /// Remove a **Family** from a **Collection** (idempotent if absent; errors if collection missing).
    pub fn remove_from_collection(
        &mut self,
        collection_name: &str,
        raw_family: &str,
    ) -> Result<CollectionRecord, CurationError> {
        let Some((col_id, _)) = self.find_collection_id_and_name(collection_name)? else {
            return Err(CurationError::CollectionNotFound(
                collection_name.trim().to_owned(),
            ));
        };
        let trimmed_fam = raw_family.trim();
        if trimmed_fam.is_empty() {
            return Err(CurationError::InvalidFamily(
                "family name cannot be empty".into(),
            ));
        }
        let norm = normalize_family_key(trimmed_fam);
        self.conn.execute(
            "DELETE FROM collection_families WHERE collection_id = ?1 AND LOWER(TRIM(family)) = ?2",
            params![col_id, norm],
        )?;
        self.load_collection_by_id(col_id)
    }

    /// List all **Collections** sorted case-insensitively by name.
    pub fn list_collections(&self) -> Result<Vec<CollectionRecord>, CurationError> {
        let ids: Vec<i64> = {
            let mut stmt = self
                .conn
                .prepare("SELECT id FROM collections ORDER BY name COLLATE NOCASE ASC")?;
            let rows = stmt.query_map([], |r| r.get::<_, i64>(0))?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            out
        };
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            out.push(self.load_collection_by_id(id)?);
        }
        Ok(out)
    }

    /// Normalized family keys belonging to `collection_name`.
    pub fn list_collection_family_keys(
        &self,
        collection_name: &str,
    ) -> Result<HashSet<String>, CurationError> {
        let col = self.get_collection(collection_name)?;
        Ok(col
            .families
            .iter()
            .map(|f| normalize_family_key(f))
            .collect())
    }

    // -----------------------------------------------------------------------
    // Slim vs Full Curation Listing
    // -----------------------------------------------------------------------

    /// Return slim (`full == false`) or expanded (`full == true`) curation state.
    ///
    /// Slim output includes aggregate counts, `favorites`, and `ratings`, along with a
    /// `note` explaining that `full: true` expands `tags`, `collections`, and `notes`.
    pub fn list_curation(&self, full: bool) -> Result<CurationList, CurationError> {
        let mut favorites = Vec::new();
        let mut ratings = BTreeMap::new();
        let mut notes = BTreeMap::new();

        {
            let mut stmt = self.conn.prepare(
                "SELECT family, favorite, rating, notes
                 FROM family_curation
                 ORDER BY family COLLATE NOCASE ASC",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i32>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            })?;
            for row in rows {
                let (family, fav, rating, note) = row?;
                if fav != 0 {
                    favorites.push(family.clone());
                }
                let r_u8 = rating.clamp(0, i64::from(MAX_RATING)) as u8;
                if r_u8 > 0 {
                    ratings.insert(family.clone(), r_u8);
                }
                if let Some(n) = note {
                    let trimmed = n.trim();
                    if !trimmed.is_empty() {
                        notes.insert(family, trimmed.to_owned());
                    }
                }
            }
        }

        let tags_count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM tags", [], |r| r.get(0))?;
        let collections_count: i64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM collections", [], |r| r.get(0))?;

        let (tags, collections, notes_opt, note) = if full {
            (
                Some(self.list_tags()?),
                Some(self.list_collections()?),
                Some(notes.clone()),
                None,
            )
        } else {
            (
                None,
                None,
                None,
                Some(
                    "Slim curation view: counts, favorites, and ratings only. Pass full: true (--full) to expand tags, collections, and notes."
                        .into(),
                ),
            )
        };

        Ok(CurationList {
            slim: !full,
            favorites_count: favorites.len(),
            rated_count: ratings.len(),
            tags_count: tags_count.max(0) as usize,
            collections_count: collections_count.max(0) as usize,
            notes_count: notes.len(),
            favorites,
            ratings,
            tags,
            collections,
            notes: notes_opt,
            note,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::path::Path;

    use tempfile::TempDir;

    use super::{CurationError, normalize_family_key, parse_tag_color_key};
    use crate::db::{FamilyFilter, ScannedFileRecord, StateDb};
    use crate::model::{Face, FaceId, FontFormat, Source, TagColorKey};
    use crate::paths::normalize_path_key;

    fn sample_face(path: &Path, family: &str) -> Face {
        Face {
            id: FaceId {
                path: path.to_path_buf(),
                index: 0,
            },
            source: Source::Library,
            format: FontFormat::Ttf,
            family: family.into(),
            localized_family: None,
            style: "Regular".into(),
            postscript_name: None,
            active: false,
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
        }
    }

    #[test]
    fn rating_zero_clears_rating_without_clearing_favorite_and_out_of_range_errors() {
        let tmp = TempDir::new().unwrap();
        let mut db = StateDb::open(&tmp.path().join("state.db")).unwrap();

        let fav = db.set_favorite("Alpha Sans", true).unwrap();
        assert!(fav.favorite);
        assert_eq!(fav.rating, 0);

        let rated = db.set_rating("alpha sans", 5).unwrap();
        assert!(rated.favorite);
        assert_eq!(rated.rating, 5);
        assert_eq!(rated.family, "Alpha Sans");

        // Rating > 5 MUST return explicit error.
        let err = db.set_rating("Alpha Sans", 6).unwrap_err();
        assert!(matches!(err, CurationError::InvalidRating { rating: 6 }));

        // Rating == 0 clears rating to 0 and MUST NEVER clear favorite = true!
        let cleared = db.set_rating("Alpha Sans", 0).unwrap();
        assert_eq!(cleared.rating, 0);
        assert!(
            cleared.favorite,
            "clearing rating with 0 must never clear favorite"
        );

        let slim = db.list_curation(false).unwrap();
        assert_eq!(slim.favorites_count, 1);
        assert_eq!(slim.rated_count, 0);
        assert_eq!(slim.favorites, vec!["Alpha Sans".to_string()]);
        assert!(slim.ratings.is_empty());
    }

    #[test]
    fn tags_enforce_semantic_color_keys_and_crud() {
        let tmp = TempDir::new().unwrap();
        let mut db = StateDb::open(&tmp.path().join("state.db")).unwrap();

        assert_eq!(parse_tag_color_key("amber").unwrap(), TagColorKey::Amber);
        assert!(matches!(
            parse_tag_color_key("#ff0000"),
            Err(CurationError::InvalidTagColor(_))
        ));

        let tag = db.create_tag("Display", TagColorKey::Amber).unwrap();
        assert_eq!(tag.name, "Display");
        assert_eq!(tag.color_key, TagColorKey::Amber);

        // Case-insensitive duplicate rejected.
        assert!(matches!(
            db.create_tag("display", TagColorKey::Blue),
            Err(CurationError::TagAlreadyExists(_))
        ));

        let attached = db.attach_tag("Poster Sans", "display").unwrap();
        assert_eq!(attached.tags, vec!["Display".to_string()]);

        let updated = db
            .update_tag("Display", Some("Headline"), Some(TagColorKey::Purple))
            .unwrap();
        assert_eq!(updated.name, "Headline");
        assert_eq!(updated.color_key, TagColorKey::Purple);
        assert_eq!(updated.family_count, 1);

        let detached = db.detach_tag("Poster Sans", "Headline").unwrap();
        assert!(detached.tags.is_empty());

        db.delete_tag("Headline").unwrap();
        assert!(db.list_tags().unwrap().is_empty());
    }

    #[test]
    fn curation_survives_file_delete_and_reimport_with_normalized_family_key() {
        let tmp = TempDir::new().unwrap();
        let mut db = StateDb::open(&tmp.path().join("state.db")).unwrap();

        let file_path = tmp.path().join("Gamma.ttf");
        let norm_path = normalize_path_key(&file_path);
        let face = sample_face(&file_path, "Gamma Display");
        let rec = ScannedFileRecord {
            normalized_path: norm_path.clone(),
            original_path: file_path.clone(),
            source: Source::Library,
            format: FontFormat::Ttf,
            mtime_secs: 100,
            mtime_nanos: 0,
            file_size: 2048,
            file_hash: None,
        };

        db.upsert_file_and_faces(&rec, std::slice::from_ref(&face))
            .unwrap();

        db.set_favorite("gamma display", true).unwrap();
        db.set_rating("GAMMA DISPLAY", 4).unwrap();
        db.set_note("Gamma Display", "Hero titles").unwrap();
        db.create_tag("Editorial", TagColorKey::Green).unwrap();
        db.attach_tag("gamma display", "Editorial").unwrap();
        db.create_collection("Brand Kit", Some("Core brand fonts"))
            .unwrap();
        db.add_to_collection("Brand Kit", "gamma display").unwrap();

        // Delete font file from DB (simulates removing file from disk and rescanning).
        assert_eq!(db.remove_missing_files(&HashSet::new()).unwrap(), 1);

        // Re-import the font file at a brand new path.
        let reimport_path = tmp.path().join("reimported").join("Gamma-New.ttf");
        let reimport_face = sample_face(&reimport_path, "Gamma Display");
        let reimport_rec = ScannedFileRecord {
            normalized_path: normalize_path_key(&reimport_path),
            original_path: reimport_path,
            source: Source::Library,
            format: FontFormat::Ttf,
            mtime_secs: 200,
            mtime_nanos: 0,
            file_size: 2048,
            file_hash: None,
        };
        db.upsert_file_and_faces(&reimport_rec, &[reimport_face])
            .unwrap();

        let (families, total) = db.list_families(&FamilyFilter::default(), 50, 0).unwrap();
        assert_eq!(total, 1);
        assert!(families[0].favorite);
        assert_eq!(families[0].rating, 4);
        assert_eq!(families[0].tags, vec!["Editorial".to_string()]);

        let details = db.get_family_curation("Gamma Display").unwrap();
        assert!(details.favorite);
        assert_eq!(details.rating, 4);
        assert_eq!(details.note.as_deref(), Some("Hero titles"));
        assert_eq!(details.tags, vec!["Editorial".to_string()]);
        assert_eq!(details.collections, vec!["Brand Kit".to_string()]);

        // Clearing note with empty string removes it from notes_count.
        let cleared = db.set_note("Gamma Display", "   ").unwrap();
        assert_eq!(cleared.note, None);
    }

    #[test]
    fn list_curation_slim_vs_full_and_collection_crud() {
        let tmp = TempDir::new().unwrap();
        let mut db = StateDb::open(&tmp.path().join("state.db")).unwrap();

        db.set_favorite("Alpha", true).unwrap();
        db.set_rating("Alpha", 5).unwrap();
        db.set_note("Alpha", "Primary UI").unwrap();
        db.create_tag("Sans", TagColorKey::Blue).unwrap();
        db.attach_tag("Alpha", "Sans").unwrap();
        db.create_collection("Work", None).unwrap();
        db.add_to_collection("Work", "Alpha").unwrap();
        db.rename_collection("Work", "Client Work").unwrap();

        let slim = db.list_curation(false).unwrap();
        assert!(slim.slim);
        assert_eq!(slim.favorites_count, 1);
        assert_eq!(slim.rated_count, 1);
        assert_eq!(slim.tags_count, 1);
        assert_eq!(slim.collections_count, 1);
        assert_eq!(slim.notes_count, 1);
        assert_eq!(slim.favorites, vec!["Alpha".to_string()]);
        assert_eq!(slim.ratings.get("Alpha"), Some(&5));
        assert!(slim.tags.is_none());
        assert!(slim.collections.is_none());
        assert!(slim.notes.is_none());
        assert!(slim.note.as_deref().is_some_and(|n| n.contains("full")));

        let full = db.list_curation(true).unwrap();
        assert!(!full.slim);
        assert!(full.note.is_none());
        assert_eq!(full.tags.as_ref().unwrap().len(), 1);
        assert_eq!(full.collections.as_ref().unwrap().len(), 1);
        assert_eq!(full.collections.as_ref().unwrap()[0].name, "Client Work");
        assert_eq!(
            full.notes
                .as_ref()
                .unwrap()
                .get("Alpha")
                .map(String::as_str),
            Some("Primary UI")
        );

        assert!(
            db.list_collection_family_keys("Client Work")
                .unwrap()
                .contains(&normalize_family_key("Alpha"))
        );
        db.remove_from_collection("Client Work", "Alpha").unwrap();
        assert!(
            db.get_collection("Client Work")
                .unwrap()
                .families
                .is_empty()
        );
        db.delete_collection("Client Work").unwrap();
        assert!(db.list_collections().unwrap().is_empty());
    }
}
