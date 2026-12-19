//! Font library domain model, SQLite WAL persistence, parser, and scanner.
//!
//! Owns the vocabulary in `GLOSSARY.md` (`Face`, `Family`, `Source`, `Library`,
//! `LicenseVerdict`, etc.) and stays strictly free of UI and Win32 (`ADR-0003` / `ADR-0005`).

pub mod activator;
pub mod audit;
pub mod curation;
pub mod db;
pub mod export;
pub mod importer;
pub mod license;
pub mod model;
pub mod parser;
pub mod paths;
pub mod query;
pub mod raster;
pub mod scanner;
pub mod snapshot;
#[cfg(any(test, feature = "test-fixtures"))]
pub mod test_fixtures;
pub mod trash;

pub use audit::{AuditEntry, AuditFilter, NewAuditEntry};
pub use db::{DbDesktopCatalog, DesktopCatalogQuery};
pub use export::{
    DuplicateConflict, DuplicateConflictKind, ExportError, ExportFamilyResult, FaceDetail,
    FamilyCurationDetail, FamilyDetail, GlyphEntry, GlyphPage, SLIM_OPENTYPE_FEATURE_LIMIT,
    count_cjk_ideographs, count_codepoints, enumerate_codepoints, export_family,
};
pub use importer::{DuplicateEntry, ImportError, ImportReport, ImportedFile, SkippedEntry};
pub use license::LicenseAssessment;
pub use model::{
    AgentPolicyConfig, AppearanceConfig, ClientPermission, Config, DEFAULT_PREVIEW_SIZE_PX, Face,
    FaceId, FaceSlim, FamilySummary, FontFormat, HttpApiConfig, LanguagePref, LibraryConfig,
    LicenseSource, LicenseVerdict, MAX_PREVIEW_SIZE_PX, MIN_PREVIEW_SIZE_PX, Page, ScanError,
    ScanReport, Source, StatusSummary, SystemConfig, TagColorKey, UiScalePref,
    normalize_font_family,
};
pub use paths::DataRoot;
pub use query::{
    FaceQueryResult, FamilyJumpCandidate, FamilyQueryResult, FamilyScope, LicenseCoverage,
    LicenseFilter, QueryParseError, ScopeCounts, SortOrder,
};
pub use trash::{
    MoveToTrashResult, PurgeTrashResult, RestoreFromTrashResult, RestoredTrashItem, TrashItem,
};

#[cfg(test)]
mod tests {
    use super::Source;

    #[test]
    fn system_faces_are_not_toggleable() {
        assert!(!Source::System.is_toggleable());
        assert!(Source::User.is_toggleable());
        assert!(Source::Library.is_toggleable());
    }
}
