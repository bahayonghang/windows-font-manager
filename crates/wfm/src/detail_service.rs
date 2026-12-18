//! Family detail inspection, paginated glyph enumeration, and Family export
//! operations for [`crate::FontService`] (`ADR-0005`).

use std::path::Path;

use font_core::export::{
    ExportFamilyResult, FamilyDetail, GlyphPage, export_family as core_export_family,
};

use crate::service::{FontService, MAX_LIMIT, ServiceError};

/// Fetch a **Family**'s detailed metadata, union character/CJK counts, duplicate-name
/// conflicts, license evidence, curation, and faces (slim by default; `full: true` expands
/// per-face legal/metadata fields, complete OpenType features, paths, and note).
pub(crate) fn get_family_detail(
    service: &FontService,
    family: &str,
    full: bool,
) -> Result<FamilyDetail, ServiceError> {
    let trimmed = family.trim();
    if trimmed.is_empty() {
        return Err(ServiceError::InvalidTarget(
            "family name cannot be empty".into(),
        ));
    }
    let detail = service.with_read_db(|db| Ok(db.get_family_detail(trimmed, full)?))?;
    detail.ok_or_else(|| ServiceError::NotFound(format!("family '{trimmed}' not found")))
}

/// Return a bounded paginated slice of Unicode codepoints supported across a **Family**'s
/// union `cmap`.
pub(crate) fn list_family_glyphs(
    service: &FontService,
    family: &str,
    offset: usize,
    limit: usize,
) -> Result<GlyphPage, ServiceError> {
    let trimmed = family.trim();
    if trimmed.is_empty() {
        return Err(ServiceError::InvalidTarget(
            "family name cannot be empty".into(),
        ));
    }
    if limit == 0 || limit > MAX_LIMIT {
        return Err(ServiceError::InvalidLimit {
            requested: limit,
            max: MAX_LIMIT,
        });
    }
    let page = service.with_read_db(|db| Ok(db.list_family_glyphs(trimmed, offset, limit)?))?;
    page.ok_or_else(|| ServiceError::NotFound(format!("family '{trimmed}' not found")))
}

/// Export all font files of a **Family** to a destination directory or `.zip` archive.
///
/// Sibling license/README files are bundled ONLY when a font resides inside a dedicated
/// subfolder — never from a Library root, System fonts dir, or User fonts dir.
pub(crate) fn export_family(
    service: &FontService,
    family: &str,
    destination: &Path,
) -> Result<ExportFamilyResult, ServiceError> {
    let detail = get_family_detail(service, family, true)?;
    let library_roots = service.effective_library_roots()?;
    let system_dir = service.effective_system_dir();
    let user_dir = service.effective_user_dir();

    Ok(core_export_family(
        &detail.faces,
        &library_roots,
        system_dir.as_deref(),
        user_dir.as_deref(),
        destination,
    )?)
}
