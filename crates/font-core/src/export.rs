//! Family detail inspection, duplicate-name conflict detection, virtualized
//! glyph codepoint enumeration, and Family export (directory or `.zip`).
//!
//! Pure domain + SQLite read logic (no UI, no Win32, `ADR-0003` / `ADR-0005`).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::curation::{CurationError, normalize_family_key};
use crate::db::{DbError, StateDb};
use crate::license::{LicenseSource as DetailLicenseSource, find_sibling_license_files};
use crate::model::{FaceId, FontFormat, LicenseVerdict, Source};
use crate::paths::normalize_path_key;
use crate::query::merge_cmap_ranges;

/// Maximum number of OpenType feature tags included in a slim `FamilyDetail` response.
pub const SLIM_OPENTYPE_FEATURE_LIMIT: usize = 12;

/// Inclusive Unicode CJK Unified Ideographs ranges (matching `parser::is_cjk_ideograph`).
const CJK_IDEOGRAPH_RANGES: [(u32, u32); 9] = [
    (0x3400, 0x4DBF),
    (0x4E00, 0x9FFF),
    (0xF900, 0xFAFF),
    (0x20000, 0x2A6DF),
    (0x2A700, 0x2B73F),
    (0x2B740, 0x2B81F),
    (0x2B820, 0x2CEAF),
    (0x2CEB0, 0x2EBEF),
    (0x30000, 0x3134F),
];

/// Errors returned by Family detail queries and Family export operations.
#[derive(Debug, Error)]
pub enum ExportError {
    #[error("family '{0}' not found")]
    NotFound(String),
    #[error("invalid export argument: {0}")]
    InvalidArgument(String),
    #[error("source font file missing on disk: {0}")]
    MissingSourceFile(PathBuf),
    #[error("file I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("zip archive error: {0}")]
    Zip(String),
    #[error("database error: {0}")]
    Db(#[from] DbError),
    #[error("curation error: {0}")]
    Curation(#[from] CurationError),
}

/// Classification of a duplicate-name conflict within a **Family**.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DuplicateConflictKind {
    /// Two or more distinct font files declare the same `(family, style)`.
    DuplicateStyleFile,
    /// The same family spans multiple distinct **Sources** (e.g. `System` + `Library`).
    CrossSourceFamily,
}

/// Detected duplicate-name or cross-source conflict inside a **Family**.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuplicateConflict {
    pub kind: DuplicateConflictKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
    pub sources: Vec<Source>,
    pub paths: Vec<PathBuf>,
    pub summary: String,
}

/// Curation projection embedded inside [`FamilyDetail`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FamilyCurationDetail {
    pub favorite: bool,
    pub rating: u8,
    pub tags: Vec<String>,
    pub collections: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Per-face detail projection inside [`FamilyDetail`].
///
/// Slim mode populates core identity/metrics; `full: true` adds `copyright`,
/// `license_text`, `license_url`, `version`, `designer`, `manufacturer`,
/// complete `opentype_features`, `file_size`, and explicit `file_path`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FaceDetail {
    pub id: FaceId,
    pub source: Source,
    pub style: String,
    pub weight_class: u16,
    pub is_italic: bool,
    pub is_variable: bool,
    pub active: bool,
    pub session_only: bool,
    pub format: FontFormat,
    pub char_count: u32,
    pub cjk_count: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub postscript_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub glyph_count: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copyright: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub license_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub license_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub designer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manufacturer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opentype_features: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_path: Option<PathBuf>,
}

/// Detailed view of a single **Family** (slim by default; expanded with `full: true`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FamilyDetail {
    pub slim: bool,
    pub family: String,
    pub localized_family: Option<String>,
    pub face_count: usize,
    pub active_face_count: usize,
    pub sources: Vec<Source>,
    pub formats: Vec<FontFormat>,
    pub has_variable: bool,
    pub scripts: Vec<String>,
    pub total_chars: u32,
    pub cjk_chars: u32,
    pub opentype_features: Vec<String>,
    pub opentype_features_total: usize,
    pub license_verdict: LicenseVerdict,
    pub license_source: DetailLicenseSource,
    pub license_evidence: String,
    pub duplicate_conflicts: Vec<DuplicateConflict>,
    pub curation: FamilyCurationDetail,
    pub faces: Vec<FaceDetail>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Merged union `cmap` ranges retained in memory for O(ranges) virtualized glyph paging
    /// without bloating serialized JSON payloads.
    #[serde(skip)]
    pub union_cmap_ranges: Vec<(u32, u32)>,
}

impl FamilyDetail {
    pub fn is_system(&self) -> bool {
        self.sources.contains(&Source::System)
    }

    pub fn is_active(&self) -> bool {
        self.active_face_count > 0
    }

    /// Pick the most representative sample face (preferring Regular / weight 400 non-italic).
    pub fn sample_face_id(&self) -> Option<&FaceId> {
        self.faces
            .iter()
            .min_by_key(|f| {
                (
                    (i32::from(f.weight_class) - 400).abs() + if f.is_italic { 1000 } else { 0 },
                    f.id.index,
                )
            })
            .map(|f| &f.id)
    }
}

/// Single Unicode codepoint entry returned by paginated glyph listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlyphEntry {
    pub codepoint: u32,
    pub hex: String,
    pub ch: String,
}

/// Paginated glyph codepoint slice for a **Family**.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlyphPage {
    pub family: String,
    pub total_chars: u32,
    pub offset: usize,
    pub limit: usize,
    pub has_more: bool,
    pub glyphs: Vec<GlyphEntry>,
}

/// Summary returned by [`export_family`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportFamilyResult {
    pub destination: PathBuf,
    pub is_zip: bool,
    pub exported_font_files: Vec<PathBuf>,
    pub exported_license_files: Vec<PathBuf>,
}

// ---------------------------------------------------------------------------
// Exact Unicode Codepoint Counting & On-Demand Paging
// ---------------------------------------------------------------------------

/// Split an inclusive `(start, end)` range into valid Unicode scalar sub-ranges
/// (excluding UTF-16 surrogates `0xD800..=0xDFFF` and codepoints above `0x10FFFF`).
fn valid_scalar_subranges(start: u32, end: u32) -> [Option<(u32, u32)>; 2] {
    const SURROGATE_START: u32 = 0xD800;
    const SURROGATE_END: u32 = 0xDFFF;
    const MAX_SCALAR: u32 = 0x10FFFF;

    if start > end || start > MAX_SCALAR {
        return [None, None];
    }
    let end = end.min(MAX_SCALAR);

    if end < SURROGATE_START || start > SURROGATE_END {
        return [Some((start, end)), None];
    }

    let first = (start < SURROGATE_START).then_some((start, SURROGATE_START - 1));
    let second = (end > SURROGATE_END).then_some((SURROGATE_END + 1, end));
    [first, second]
}

/// Count the exact number of unique valid Unicode scalar codepoints in `ranges`.
///
/// Accepts arbitrary (possibly unsorted or overlapping) inclusive `(start, end)` ranges.
pub fn count_codepoints(ranges: &[(u32, u32)]) -> u32 {
    let merged = merge_cmap_ranges(ranges.to_vec());
    let mut total: u64 = 0;
    for (start, end) in merged {
        for (lo, hi) in valid_scalar_subranges(start, end).into_iter().flatten() {
            total += u64::from(hi - lo) + 1;
        }
    }
    total.min(u64::from(u32::MAX)) as u32
}

/// Count exact CJK Unified Ideographs codepoints covered by `ranges`.
///
/// Uses interval intersection over merged `ranges` so large fonts are counted in microseconds.
pub fn count_cjk_ideographs(ranges: &[(u32, u32)]) -> u32 {
    let merged = merge_cmap_ranges(ranges.to_vec());
    let mut total: u64 = 0;
    for (start, end) in merged {
        for &(cjk_lo, cjk_hi) in &CJK_IDEOGRAPH_RANGES {
            if end < cjk_lo || start > cjk_hi {
                continue;
            }
            let lo = start.max(cjk_lo);
            let hi = end.min(cjk_hi);
            total += u64::from(hi - lo) + 1;
        }
    }
    total.min(u64::from(u32::MAX)) as u32
}

/// Materialize at most `limit` valid Unicode `char`s starting at `offset` from sorted,
/// disjoint inclusive `cmap_ranges` without allocating the full codepoint list.
///
/// Powers virtualized glyph grids (`uniform_list`) over 65k+ CJK fonts in O(ranges + limit).
pub fn enumerate_codepoints(ranges: &[(u32, u32)], offset: usize, limit: usize) -> Vec<char> {
    if limit == 0 || ranges.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(limit.min(256));
    let mut skip = offset;

    for &(start, end) in ranges {
        for (lo, hi) in valid_scalar_subranges(start, end).into_iter().flatten() {
            let len = (hi - lo) as usize + 1;
            if skip >= len {
                skip -= len;
                continue;
            }
            let begin = lo + skip as u32;
            skip = 0;
            let remaining = limit - out.len();
            let take_end = hi.min(begin.saturating_add(remaining as u32 - 1));
            for cp in begin..=take_end {
                if let Some(ch) = char::from_u32(cp) {
                    out.push(ch);
                }
            }
            if out.len() >= limit {
                return out;
            }
        }
    }

    out
}

// ---------------------------------------------------------------------------
// StateDb Family Detail & Duplicate Conflict Queries
// ---------------------------------------------------------------------------

struct RawFaceRow {
    normalized_path: String,
    face_index: u32,
    original_path: PathBuf,
    source: Source,
    format: FontFormat,
    family: String,
    localized_family: Option<String>,
    style: String,
    postscript_name: Option<String>,
    active: bool,
    session_only: bool,
    is_variable: bool,
    weight_class: u16,
    is_italic: bool,
    glyph_count: u32,
    char_count: u32,
    cjk_count: u32,
    scripts: Vec<String>,
    opentype_features: Vec<String>,
    copyright: Option<String>,
    license_text: Option<String>,
    license_url: Option<String>,
    version: Option<String>,
    designer: Option<String>,
    manufacturer: Option<String>,
    file_size: u64,
    cmap_ranges: Vec<(u32, u32)>,
}

impl StateDb {
    fn load_family_raw_faces(&self, raw_family: &str) -> Result<Vec<RawFaceRow>, DbError> {
        let norm = normalize_family_key(raw_family);
        if norm.is_empty() {
            return Ok(Vec::new());
        }

        let mut stmt = self.conn.prepare(
            "SELECT
                normalized_path, face_index, original_path, source, format,
                family, localized_family, style, postscript_name,
                active, session_only, is_variable, weight_class, is_italic,
                glyph_count, char_count, cjk_count,
                scripts_json, opentype_features_json,
                copyright, license_text, license_url, version, designer, manufacturer,
                file_size, cmap_ranges_json
             FROM faces
             WHERE LOWER(TRIM(family)) = ?1
             ORDER BY weight_class ASC, is_italic ASC, style COLLATE NOCASE ASC, original_path ASC, face_index ASC",
        )?;

        let rows = stmt.query_map(params![norm], |row| {
            let normalized_path: String = row.get(0)?;
            let face_index: i64 = row.get(1)?;
            let original_path: String = row.get(2)?;
            let source_s: String = row.get(3)?;
            let format_s: String = row.get(4)?;
            let family: String = row.get(5)?;
            let localized_family: Option<String> = row.get(6)?;
            let style: String = row.get(7)?;
            let postscript_name: Option<String> = row.get(8)?;
            let active: i32 = row.get(9)?;
            let session_only: i32 = row.get(10)?;
            let is_variable: i32 = row.get(11)?;
            let weight_class: i64 = row.get(12)?;
            let is_italic: i32 = row.get(13)?;
            let glyph_count: i64 = row.get(14)?;
            let char_count: i64 = row.get(15)?;
            let cjk_count: i64 = row.get(16)?;
            let scripts_json: String = row.get(17)?;
            let features_json: String = row.get(18)?;
            let copyright: Option<String> = row.get(19)?;
            let license_text: Option<String> = row.get(20)?;
            let license_url: Option<String> = row.get(21)?;
            let version: Option<String> = row.get(22)?;
            let designer: Option<String> = row.get(23)?;
            let manufacturer: Option<String> = row.get(24)?;
            let file_size: i64 = row.get(25)?;
            let cmap_json: String = row.get(26)?;

            Ok(RawFaceRow {
                normalized_path,
                face_index: face_index.max(0) as u32,
                original_path: PathBuf::from(original_path),
                source: Source::parse(&source_s).unwrap_or(Source::Library),
                format: FontFormat::parse(&format_s).unwrap_or(FontFormat::Ttf),
                family,
                localized_family,
                style,
                postscript_name,
                active: active != 0,
                session_only: session_only != 0,
                is_variable: is_variable != 0,
                weight_class: weight_class.clamp(0, i64::from(u16::MAX)) as u16,
                is_italic: is_italic != 0,
                glyph_count: glyph_count.max(0) as u32,
                char_count: char_count.max(0) as u32,
                cjk_count: cjk_count.max(0) as u32,
                scripts: serde_json::from_str(&scripts_json).unwrap_or_default(),
                opentype_features: serde_json::from_str(&features_json).unwrap_or_default(),
                copyright,
                license_text,
                license_url,
                version,
                designer,
                manufacturer,
                file_size: file_size.max(0) as u64,
                cmap_ranges: serde_json::from_str(&cmap_json).unwrap_or_default(),
            })
        })?;

        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Resolve a **Family**'s detailed metadata, union character/CJK counts, duplicate-name
    /// conflicts, license evidence, curation, and faces (slim or `full: true`).
    ///
    /// Lookup is case-insensitive on `family`; returns `Ok(None)` if not indexed.
    pub fn get_family_detail(
        &self,
        raw_family: &str,
        full: bool,
    ) -> Result<Option<FamilyDetail>, ExportError> {
        let raw_faces = self.load_family_raw_faces(raw_family)?;
        if raw_faces.is_empty() {
            return Ok(None);
        }

        let canonical_family = raw_faces[0].family.clone();
        let localized_family = raw_faces.iter().find_map(|f| f.localized_family.clone());
        let face_count = raw_faces.len();
        let active_face_count = raw_faces.iter().filter(|f| f.active).count();

        let mut sources: BTreeSet<Source> = BTreeSet::new();
        let mut formats: BTreeSet<FontFormat> = BTreeSet::new();
        let mut scripts: BTreeSet<String> = BTreeSet::new();
        let mut all_features: BTreeSet<String> = BTreeSet::new();
        let mut all_cmap_ranges: Vec<(u32, u32)> = Vec::new();
        let mut has_variable = false;

        for f in &raw_faces {
            sources.insert(f.source);
            formats.insert(f.format);
            has_variable |= f.is_variable;
            scripts.extend(f.scripts.iter().cloned());
            all_features.extend(f.opentype_features.iter().cloned());
            all_cmap_ranges.extend_from_slice(&f.cmap_ranges);
        }

        let union_cmap_ranges = merge_cmap_ranges(all_cmap_ranges);
        let total_chars = count_codepoints(&union_cmap_ranges);
        let cjk_chars = count_cjk_ideographs(&union_cmap_ranges);

        let all_features_vec: Vec<String> = all_features.into_iter().collect();
        let opentype_features_total = all_features_vec.len();
        let opentype_features = if full {
            all_features_vec
        } else {
            all_features_vec
                .into_iter()
                .take(SLIM_OPENTYPE_FEATURE_LIMIT)
                .collect()
        };

        // Resolve stored curation family key case-insensitively so license overrides
        // written under any casing are always reflected.
        let license_lookup_key = self
            .conn
            .query_row(
                "SELECT family FROM family_curation WHERE LOWER(TRIM(family)) = ?1 LIMIT 1",
                params![normalize_family_key(&canonical_family)],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(DbError::from)?
            .unwrap_or_else(|| canonical_family.clone());

        let license = self.get_family_license_assessment(&license_lookup_key)?;
        let curation_full = self.get_family_curation(&canonical_family)?;
        let curation = FamilyCurationDetail {
            favorite: curation_full.favorite,
            rating: curation_full.rating,
            tags: curation_full.tags,
            collections: curation_full.collections,
            note: if full { curation_full.note } else { None },
        };

        let duplicate_conflicts = detect_duplicate_conflicts(&canonical_family, &raw_faces);

        let faces: Vec<FaceDetail> = raw_faces
            .into_iter()
            .map(|f| {
                let id = FaceId {
                    path: f.original_path.clone(),
                    index: f.face_index,
                };
                if full {
                    FaceDetail {
                        id,
                        source: f.source,
                        style: f.style,
                        weight_class: f.weight_class,
                        is_italic: f.is_italic,
                        is_variable: f.is_variable,
                        active: f.active,
                        session_only: f.session_only,
                        format: f.format,
                        char_count: f.char_count,
                        cjk_count: f.cjk_count,
                        postscript_name: f.postscript_name,
                        glyph_count: Some(f.glyph_count),
                        copyright: f.copyright,
                        license_text: f.license_text,
                        license_url: f.license_url,
                        version: f.version,
                        designer: f.designer,
                        manufacturer: f.manufacturer,
                        opentype_features: Some(f.opentype_features),
                        file_size: Some(f.file_size),
                        file_path: Some(f.original_path),
                    }
                } else {
                    FaceDetail {
                        id,
                        source: f.source,
                        style: f.style,
                        weight_class: f.weight_class,
                        is_italic: f.is_italic,
                        is_variable: f.is_variable,
                        active: f.active,
                        session_only: f.session_only,
                        format: f.format,
                        char_count: f.char_count,
                        cjk_count: f.cjk_count,
                        postscript_name: None,
                        glyph_count: None,
                        copyright: None,
                        license_text: None,
                        license_url: None,
                        version: None,
                        designer: None,
                        manufacturer: None,
                        opentype_features: None,
                        file_size: None,
                        file_path: None,
                    }
                }
            })
            .collect();

        let note = if full {
            None
        } else {
            Some(
                "Slim family detail: per-face copyright, license text/url, designer, manufacturer, file paths, and extra OpenType features omitted. Pass full: true (--full) to expand all metadata."
                    .into(),
            )
        };

        Ok(Some(FamilyDetail {
            slim: !full,
            family: canonical_family,
            localized_family,
            face_count,
            active_face_count,
            sources: sources.into_iter().collect(),
            formats: formats.into_iter().collect(),
            has_variable,
            scripts: scripts.into_iter().collect(),
            total_chars,
            cjk_chars,
            opentype_features,
            opentype_features_total,
            license_verdict: license.verdict,
            license_source: license.source,
            license_evidence: license.evidence,
            duplicate_conflicts,
            curation,
            faces,
            note,
            union_cmap_ranges,
        }))
    }

    /// Return a paginated slice of Unicode codepoints supported across a **Family**'s union `cmap`.
    pub fn list_family_glyphs(
        &self,
        raw_family: &str,
        offset: usize,
        limit: usize,
    ) -> Result<Option<GlyphPage>, ExportError> {
        let raw_faces = self.load_family_raw_faces(raw_family)?;
        if raw_faces.is_empty() {
            return Ok(None);
        }
        let family = raw_faces[0].family.clone();
        let mut all_ranges = Vec::new();
        for f in &raw_faces {
            all_ranges.extend_from_slice(&f.cmap_ranges);
        }
        let union = merge_cmap_ranges(all_ranges);
        let total_chars = count_codepoints(&union);
        let chars = enumerate_codepoints(&union, offset, limit);
        let has_more = offset.saturating_add(chars.len()) < total_chars as usize;
        let glyphs = chars
            .into_iter()
            .map(|ch| {
                let cp = ch as u32;
                GlyphEntry {
                    codepoint: cp,
                    hex: format!("U+{cp:04X}"),
                    ch: ch.to_string(),
                }
            })
            .collect();

        Ok(Some(GlyphPage {
            family,
            total_chars,
            offset,
            limit,
            has_more,
            glyphs,
        }))
    }
}

fn detect_duplicate_conflicts(family: &str, faces: &[RawFaceRow]) -> Vec<DuplicateConflict> {
    let mut conflicts = Vec::new();

    // 1. Same `(family, style)` provided by 2+ distinct font files.
    //    Keyed by normalized style -> map of normalized_path -> (Source, original_path).
    type StyleFilesMap = BTreeMap<String, (Source, PathBuf)>;
    let mut by_style: BTreeMap<String, (String, StyleFilesMap)> = BTreeMap::new();
    for face in faces {
        let style_key = face.style.trim().to_lowercase();
        let entry = by_style
            .entry(style_key)
            .or_insert_with(|| (face.style.clone(), BTreeMap::new()));
        entry
            .1
            .entry(face.normalized_path.clone())
            .or_insert_with(|| (face.source, face.original_path.clone()));
    }

    for (_, (canonical_style, file_map)) in by_style {
        if file_map.len() >= 2 {
            let sources: BTreeSet<Source> = file_map.values().map(|(s, _)| *s).collect();
            let paths: Vec<PathBuf> = file_map.values().map(|(_, p)| p.clone()).collect();
            let src_labels: Vec<&str> = sources.iter().map(|s| s.as_str()).collect();
            let summary = format!(
                "字重「{family} {canonical_style}」存在 {} 个重复字体文件（来源：{}）",
                paths.len(),
                src_labels.join(" / ")
            );
            conflicts.push(DuplicateConflict {
                kind: DuplicateConflictKind::DuplicateStyleFile,
                style: Some(canonical_style),
                sources: sources.into_iter().collect(),
                paths,
                summary,
            });
        }
    }

    // 2. Same family spans 2+ distinct sources (e.g. System + Library or User + Library).
    let mut all_sources: BTreeSet<Source> = BTreeSet::new();
    let mut unique_files: BTreeMap<String, PathBuf> = BTreeMap::new();
    for face in faces {
        all_sources.insert(face.source);
        unique_files
            .entry(face.normalized_path.clone())
            .or_insert_with(|| face.original_path.clone());
    }
    if all_sources.len() >= 2 {
        let sources_vec: Vec<Source> = all_sources.into_iter().collect();
        let paths: Vec<PathBuf> = unique_files.into_values().collect();
        let src_labels: Vec<&str> = sources_vec.iter().map(|s| s.as_str()).collect();
        let summary = format!(
            "字族「{family}」同时存在于多个来源（{}），共 {} 个文件可能产生同名覆盖冲突",
            src_labels.join(" / "),
            paths.len()
        );
        conflicts.push(DuplicateConflict {
            kind: DuplicateConflictKind::CrossSourceFamily,
            style: None,
            sources: sources_vec,
            paths,
            summary,
        });
    }

    conflicts
}

// ---------------------------------------------------------------------------
// Family Export (Directory or .zip)
// ---------------------------------------------------------------------------

/// Export all font files of a **Family** to a destination directory or `.zip` archive.
///
/// Sibling license/README files are included ONLY when a font file resides inside a
/// dedicated subfolder (i.e. NOT directly in any Library root, System fonts dir, or
/// User fonts dir). Loose font files directly in a Library root export ONLY the font
/// files themselves — never bundling unrelated files or fabricating license files.
pub fn export_family(
    faces: &[FaceDetail],
    library_roots: &[PathBuf],
    system_dir: Option<&Path>,
    user_dir: Option<&Path>,
    destination: &Path,
) -> Result<ExportFamilyResult, ExportError> {
    if faces.is_empty() {
        return Err(ExportError::InvalidArgument(
            "cannot export family with zero faces".into(),
        ));
    }

    // Build excluded root directory keys (normalized both raw and canonicalized).
    let mut excluded_root_keys: HashSet<String> = HashSet::new();
    for dir in library_roots
        .iter()
        .map(PathBuf::as_path)
        .chain(system_dir)
        .chain(user_dir)
    {
        insert_dir_keys(&mut excluded_root_keys, dir);
    }

    // Collect unique font files (a `.ttc` contains multiple faces in one physical file).
    let mut font_files: Vec<PathBuf> = Vec::new();
    let mut seen_fonts: HashSet<String> = HashSet::new();
    for face in faces {
        let path = &face.id.path;
        let key = normalize_path_key(path);
        if seen_fonts.insert(key) {
            if !path.is_file() {
                return Err(ExportError::MissingSourceFile(path.clone()));
            }
            font_files.push(path.clone());
        }
    }
    font_files.sort();

    // Collect eligible sibling license/README files strictly from dedicated subfolders.
    let mut license_files: Vec<PathBuf> = Vec::new();
    let mut seen_licenses: HashSet<String> = HashSet::new();
    let mut inspected_dirs: HashSet<String> = HashSet::new();
    for font_path in &font_files {
        let Some(parent) = font_path.parent() else {
            continue;
        };
        if parent.as_os_str().is_empty() {
            continue;
        }
        let parent_key = normalize_path_key(parent);
        if !inspected_dirs.insert(parent_key.clone()) {
            continue;
        }
        if is_excluded_root(parent, &excluded_root_keys) {
            continue;
        }
        for sibling in find_sibling_license_files(parent) {
            let sib_key = normalize_path_key(&sibling);
            if !seen_fonts.contains(&sib_key) && seen_licenses.insert(sib_key) {
                license_files.push(sibling);
            }
        }
    }
    license_files.sort();

    let is_zip = destination
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("zip"));

    if is_zip {
        export_to_zip(&font_files, &license_files, destination)
    } else {
        export_to_directory(&font_files, &license_files, destination)
    }
}

fn insert_dir_keys(set: &mut HashSet<String>, dir: &Path) {
    set.insert(normalize_path_key(dir));
    if let Ok(canon) = fs::canonicalize(dir) {
        set.insert(normalize_path_key(&canon));
    }
}

fn is_excluded_root(dir: &Path, excluded: &HashSet<String>) -> bool {
    if excluded.contains(&normalize_path_key(dir)) {
        return true;
    }
    if let Ok(canon) = fs::canonicalize(dir)
        && excluded.contains(&normalize_path_key(&canon))
    {
        return true;
    }
    false
}

fn allocate_unique_filename(used: &mut HashSet<String>, src: &Path) -> String {
    let raw_name = src
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("font.bin");

    if used.insert(raw_name.to_ascii_lowercase()) {
        return raw_name.to_owned();
    }

    let stem = src
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("file");
    let ext = src.extension().and_then(|e| e.to_str());

    let mut suffix = 2usize;
    loop {
        let candidate = match ext {
            Some(e) if !e.is_empty() => format!("{stem}_{suffix}.{e}"),
            _ => format!("{stem}_{suffix}"),
        };
        if used.insert(candidate.to_ascii_lowercase()) {
            return candidate;
        }
        suffix += 1;
    }
}

fn export_to_zip(
    font_files: &[PathBuf],
    license_files: &[PathBuf],
    destination: &Path,
) -> Result<ExportFamilyResult, ExportError> {
    if let Some(parent) = destination.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|source| ExportError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }

    let file = File::create(destination).map_err(|source| ExportError::Io {
        path: destination.to_path_buf(),
        source,
    })?;
    let mut writer = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    let mut used_names = HashSet::new();
    let mut exported_font_files = Vec::with_capacity(font_files.len());
    let mut exported_license_files = Vec::with_capacity(license_files.len());

    for src in font_files {
        let entry_name = allocate_unique_filename(&mut used_names, src);
        let bytes = fs::read(src).map_err(|source| ExportError::Io {
            path: src.clone(),
            source,
        })?;
        writer
            .start_file(&entry_name, opts)
            .map_err(|e| ExportError::Zip(e.to_string()))?;
        writer.write_all(&bytes).map_err(|source| ExportError::Io {
            path: destination.to_path_buf(),
            source,
        })?;
        exported_font_files.push(PathBuf::from(entry_name));
    }

    for src in license_files {
        let entry_name = allocate_unique_filename(&mut used_names, src);
        let bytes = fs::read(src).map_err(|source| ExportError::Io {
            path: src.clone(),
            source,
        })?;
        writer
            .start_file(&entry_name, opts)
            .map_err(|e| ExportError::Zip(e.to_string()))?;
        writer.write_all(&bytes).map_err(|source| ExportError::Io {
            path: destination.to_path_buf(),
            source,
        })?;
        exported_license_files.push(PathBuf::from(entry_name));
    }

    writer
        .finish()
        .map_err(|e| ExportError::Zip(e.to_string()))?;

    Ok(ExportFamilyResult {
        destination: destination.to_path_buf(),
        is_zip: true,
        exported_font_files,
        exported_license_files,
    })
}

fn export_to_directory(
    font_files: &[PathBuf],
    license_files: &[PathBuf],
    destination: &Path,
) -> Result<ExportFamilyResult, ExportError> {
    fs::create_dir_all(destination).map_err(|source| ExportError::Io {
        path: destination.to_path_buf(),
        source,
    })?;

    let mut used_names = HashSet::new();
    let mut exported_font_files = Vec::with_capacity(font_files.len());
    let mut exported_license_files = Vec::with_capacity(license_files.len());

    for src in font_files {
        let name = allocate_unique_filename(&mut used_names, src);
        let target = destination.join(&name);
        fs::copy(src, &target).map_err(|source| ExportError::Io {
            path: target.clone(),
            source,
        })?;
        exported_font_files.push(target);
    }

    for src in license_files {
        let name = allocate_unique_filename(&mut used_names, src);
        let target = destination.join(&name);
        fs::copy(src, &target).map_err(|source| ExportError::Io {
            path: target.clone(),
            source,
        })?;
        exported_license_files.push(target);
    }

    Ok(ExportFamilyResult {
        destination: destination.to_path_buf(),
        is_zip: false,
        exported_font_files,
        exported_license_files,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::fs::{self, File};
    use std::path::PathBuf;

    use tempfile::TempDir;
    use zip::ZipArchive;

    use super::{
        DuplicateConflictKind, SLIM_OPENTYPE_FEATURE_LIMIT, count_cjk_ideographs, count_codepoints,
        enumerate_codepoints, export_family,
    };
    use crate::db::StateDb;
    use crate::model::{LicenseVerdict, Source, TagColorKey};
    use crate::scanner::{ScanSourceDir, scan_sources};
    use crate::test_fixtures::{TestFontSpec, build_ttf};

    #[test]
    fn codepoint_counts_and_pagination_match_exact_unicode_ranges() {
        // Latin A..Z (26) + CJK 0x4E00..=0x4E09 (10) + surrogate-spanning guard
        let ranges = vec![(0x0041, 0x005A), (0x4E00, 0x4E09), (0xD7FF, 0xE001)];
        // 26 + 10 + 3 (0xD7FF, 0xE000, 0xE001) = 39 valid scalars
        assert_eq!(count_codepoints(&ranges), 39);
        assert_eq!(count_cjk_ideographs(&ranges), 10);

        let page1 = enumerate_codepoints(&ranges, 0, 5);
        assert_eq!(page1, vec!['A', 'B', 'C', 'D', 'E']);

        let page_cjk = enumerate_codepoints(&ranges, 26, 4);
        assert_eq!(
            page_cjk,
            vec![
                char::from_u32(0x4E00).unwrap(),
                char::from_u32(0x4E01).unwrap(),
                char::from_u32(0x4E02).unwrap(),
                char::from_u32(0x4E03).unwrap(),
            ]
        );

        // Surrogates skipped cleanly around 0xD800..=0xDFFF
        let page_end = enumerate_codepoints(&ranges, 36, 10);
        assert_eq!(
            page_end,
            vec![
                char::from_u32(0xD7FF).unwrap(),
                char::from_u32(0xE000).unwrap(),
                char::from_u32(0xE001).unwrap(),
            ]
        );
        assert!(enumerate_codepoints(&ranges, 100, 10).is_empty());
        assert!(enumerate_codepoints(&ranges, 0, 0).is_empty());
    }

    #[test]
    fn family_detail_slim_vs_full_union_cjk_and_duplicate_conflicts() {
        let tmp = TempDir::new().unwrap();
        let sys_dir = tmp.path().join("sys");
        let lib_dir = tmp.path().join("lib");
        fs::create_dir_all(&sys_dir).unwrap();
        fs::create_dir_all(&lib_dir).unwrap();

        // 15 OpenType features so slim truncates to 12 while full returns all 15.
        let many_features: Vec<[u8; 4]> = vec![
            *b"aalt", *b"calt", *b"case", *b"ccmp", *b"dlig", *b"frac", *b"kern", *b"liga",
            *b"lnum", *b"onum", *b"pnum", *b"salt", *b"smcp", *b"ss01", *b"tnum",
        ];

        // File 1 in System: Regular with Latin A, B + CJK 永, 和
        let spec_sys = TestFontSpec::regular("Conflict Sans")
            .with_localized_family("冲突测试体")
            .with_codepoints(vec![b'A' as u16, b'B' as u16, '永' as u16, '和' as u16])
            .with_gsub_features(many_features.clone());
        fs::write(sys_dir.join("ConflictSys.ttf"), build_ttf(&spec_sys)).unwrap();

        // File 2 in Library: same Regular style (triggers BOTH DuplicateStyleFile and CrossSourceFamily!)
        // plus extra Latin C + extra CJK 九 (union = A, B, C, 永, 和, 九 -> total 6, cjk 3).
        let spec_lib_reg = TestFontSpec::regular("Conflict Sans")
            .with_codepoints(vec![b'B' as u16, b'C' as u16, '和' as u16, '九' as u16])
            .with_gsub_features(vec![*b"liga", *b"vert"]);
        fs::write(lib_dir.join("ConflictLibReg.ttf"), build_ttf(&spec_lib_reg)).unwrap();

        // File 3 in Library: Bold style
        let spec_lib_bold = TestFontSpec::regular("Conflict Sans")
            .with_style("Bold", 700, false)
            .with_codepoints(vec![b'A' as u16, '年' as u16]);
        fs::write(
            lib_dir.join("ConflictLibBold.ttf"),
            build_ttf(&spec_lib_bold),
        )
        .unwrap();

        let mut db = StateDb::open(&tmp.path().join("state.db")).unwrap();
        scan_sources(
            &mut db,
            &[
                ScanSourceDir {
                    source: Source::System,
                    path: sys_dir,
                },
                ScanSourceDir {
                    source: Source::Library,
                    path: lib_dir,
                },
            ],
            &HashSet::new(),
        )
        .unwrap();

        db.set_favorite("Conflict Sans", true).unwrap();
        db.set_rating("Conflict Sans", 4).unwrap();
        db.set_note("Conflict Sans", "Design note for body text")
            .unwrap();
        db.create_tag("Display", TagColorKey::Blue).unwrap();
        db.attach_tag("Conflict Sans", "Display").unwrap();

        // Case-insensitive lookup, slim mode
        let slim = db
            .get_family_detail("conflict sans", false)
            .unwrap()
            .expect("family found");
        assert!(slim.slim);
        assert_eq!(slim.family, "Conflict Sans");
        assert_eq!(slim.localized_family.as_deref(), Some("冲突测试体"));
        assert_eq!(slim.face_count, 3);
        // Union: A, B, C (3 Latin) + 永, 和, 九, 年 (4 CJK) = 7 total, 4 CJK
        assert_eq!(slim.total_chars, 7);
        assert_eq!(slim.cjk_chars, 4);
        assert_eq!(slim.opentype_features.len(), SLIM_OPENTYPE_FEATURE_LIMIT);
        assert_eq!(slim.opentype_features_total, 16); // 15 + vert
        assert_eq!(slim.license_verdict, LicenseVerdict::FreeCommercial);
        assert!(slim.curation.favorite);
        assert_eq!(slim.curation.rating, 4);
        assert_eq!(slim.curation.note, None);
        assert!(slim.faces[0].copyright.is_none());
        assert!(slim.faces[0].file_size.is_none());
        assert!(slim.faces[0].file_path.is_none());
        assert!(
            slim.duplicate_conflicts
                .iter()
                .any(|c| c.kind == DuplicateConflictKind::DuplicateStyleFile
                    && c.style.as_deref() == Some("Regular")
                    && c.paths.len() == 2)
        );
        assert!(
            slim.duplicate_conflicts
                .iter()
                .any(|c| c.kind == DuplicateConflictKind::CrossSourceFamily)
        );

        // Full mode
        let full = db
            .get_family_detail("CONFLICT SANS", true)
            .unwrap()
            .expect("family found");
        assert!(!full.slim);
        assert_eq!(full.opentype_features.len(), 16);
        assert_eq!(
            full.curation.note.as_deref(),
            Some("Design note for body text")
        );
        assert!(full.faces[0].copyright.is_some());
        assert!(full.faces[0].license_text.is_some());
        assert!(full.faces[0].license_url.is_some());
        assert!(full.faces[0].version.is_some());
        assert!(full.faces[0].designer.is_some());
        assert!(full.faces[0].manufacturer.is_some());
        assert!(full.faces[0].opentype_features.is_some());
        assert!(full.faces[0].file_size.is_some());
        assert!(full.faces[0].file_path.is_some());

        // Missing family -> None
        assert!(
            db.get_family_detail("NoSuchFamily", false)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn export_family_subfolder_includes_sibling_license_while_loose_root_excludes_unrelated() {
        let tmp = TempDir::new().unwrap();
        let lib_root = tmp.path().join("Library");
        let sub_dir = lib_root.join("SubFamily");
        fs::create_dir_all(&sub_dir).unwrap();

        // Dedicated subfolder family: font + OFL.txt + README.md + unrelated notes.txt
        fs::write(
            sub_dir.join("SubRegular.ttf"),
            build_ttf(&TestFontSpec::regular("Sub Family")),
        )
        .unwrap();
        fs::write(sub_dir.join("OFL.txt"), "SIL Open Font License 1.1").unwrap();
        fs::write(sub_dir.join("README.md"), "# Sub Family").unwrap();
        fs::write(sub_dir.join("random_notes.txt"), "not a license").unwrap();

        // Loose font sitting directly in Library root alongside a root LICENSE.txt & another font
        fs::write(
            lib_root.join("LooseFont.ttf"),
            build_ttf(&TestFontSpec::regular("Loose Family")),
        )
        .unwrap();
        fs::write(
            lib_root.join("LICENSE.txt"),
            "Unrelated root license that must NEVER be bundled for loose fonts",
        )
        .unwrap();
        fs::write(
            lib_root.join("OtherFont.ttf"),
            build_ttf(&TestFontSpec::regular("Other Family")),
        )
        .unwrap();

        let mut db = StateDb::open(&tmp.path().join("state.db")).unwrap();
        scan_sources(
            &mut db,
            &[ScanSourceDir {
                source: Source::Library,
                path: lib_root.clone(),
            }],
            &HashSet::new(),
        )
        .unwrap();

        let roots: Vec<PathBuf> = vec![lib_root.clone()];

        // 1. Subfolder family -> ZIP includes font + OFL.txt + README.md, NOT random_notes.txt
        let sub_detail = db.get_family_detail("Sub Family", true).unwrap().unwrap();
        let zip_dest = tmp.path().join("out").join("sub_family.zip");
        let zip_res = export_family(&sub_detail.faces, &roots, None, None, &zip_dest).unwrap();
        assert!(zip_res.is_zip);
        assert_eq!(zip_res.exported_font_files.len(), 1);
        assert_eq!(zip_res.exported_license_files.len(), 2);

        let mut archive = ZipArchive::new(File::open(&zip_dest).unwrap()).unwrap();
        let mut names: Vec<String> = (0..archive.len())
            .map(|i| archive.by_index(i).unwrap().name().to_owned())
            .collect();
        names.sort();
        assert_eq!(names, vec!["OFL.txt", "README.md", "SubRegular.ttf"]);

        // 2. Loose family in Library root -> Directory export includes ONLY LooseFont.ttf
        let loose_detail = db.get_family_detail("Loose Family", true).unwrap().unwrap();
        let dir_dest = tmp.path().join("out_loose");
        let dir_res = export_family(&loose_detail.faces, &roots, None, None, &dir_dest).unwrap();
        assert!(!dir_res.is_zip);
        assert_eq!(dir_res.exported_font_files.len(), 1);
        assert!(dir_res.exported_license_files.is_empty());

        let mut written: Vec<String> = fs::read_dir(&dir_dest)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        written.sort();
        assert_eq!(written, vec!["LooseFont.ttf"]);
    }
}
