//! Multi-dimensional font query, filter, sort, and **License verdict** coverage types.
//!
//! Pure domain logic shared across `StateDb`, `wfm` CLI/service, and the GPUI desktop app.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::model::{FaceSlim, FamilySummary, FontFormat, LicenseVerdict};

/// Validated parsing errors for query filter/sort enums.
///
/// Every variant lists all valid values so CLI / MCP / API consumers receive
/// immediate, self-documenting guidance.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum QueryParseError {
    #[error("unknown format '{value}'; valid values: ttf, otf, ttc, otc, woff")]
    UnknownFormat { value: String },
    #[error(
        "unknown license filter '{value}'; valid values: free, free_commercial, free_personal, paid, unknown"
    )]
    UnknownLicense { value: String },
    #[error(
        "unknown sort order '{value}'; valid values: name_asc, name_desc, faces_desc, recent_desc, active_first"
    )]
    UnknownSort { value: String },
    #[error(
        "unknown scope '{value}'; valid values: all, favorites, recent_imports, active, session_active, inactive, system"
    )]
    UnknownScope { value: String },
    #[error(
        "unknown license verdict '{value}'; valid values: free_commercial, free_personal, paid, unknown"
    )]
    UnknownLicenseVerdict { value: String },
}

/// Parse a `FontFormat` strictly, returning all valid values on error.
pub fn parse_format_strict(s: &str) -> Result<FontFormat, QueryParseError> {
    FontFormat::parse(s.trim()).ok_or_else(|| QueryParseError::UnknownFormat {
        value: s.to_owned(),
    })
}

/// Parse a `LicenseVerdict` strictly, returning all valid values on error.
pub fn parse_license_verdict_strict(s: &str) -> Result<LicenseVerdict, QueryParseError> {
    match s.trim().to_ascii_lowercase().as_str() {
        "free_commercial" => Ok(LicenseVerdict::FreeCommercial),
        "free_personal" => Ok(LicenseVerdict::FreePersonal),
        "paid" => Ok(LicenseVerdict::Paid),
        "unknown" => Ok(LicenseVerdict::Unknown),
        _ => Err(QueryParseError::UnknownLicenseVerdict {
            value: s.to_owned(),
        }),
    }
}

/// Browse scopes matching the GUI sidebar, CLI `--scope`, and future Collection/Tag views.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FamilyScope {
    #[default]
    All,
    Favorites,
    RecentImports,
    Active,
    SessionActive,
    Inactive,
    System,
    Collection(i64),
    Tag(i64),
}

impl FamilyScope {
    pub fn parse_strict(s: &str) -> Result<Self, QueryParseError> {
        match s.trim().to_ascii_lowercase().as_str() {
            "all" => Ok(FamilyScope::All),
            "favorites" | "favorite" => Ok(FamilyScope::Favorites),
            "recent_imports" | "recent-imports" | "recent" => Ok(FamilyScope::RecentImports),
            "active" => Ok(FamilyScope::Active),
            "session_active" | "session-active" | "session" => Ok(FamilyScope::SessionActive),
            "inactive" => Ok(FamilyScope::Inactive),
            "system" => Ok(FamilyScope::System),
            _ => Err(QueryParseError::UnknownScope {
                value: s.to_owned(),
            }),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            FamilyScope::All => "all",
            FamilyScope::Favorites => "favorites",
            FamilyScope::RecentImports => "recent_imports",
            FamilyScope::Active => "active",
            FamilyScope::SessionActive => "session_active",
            FamilyScope::Inactive => "inactive",
            FamilyScope::System => "system",
            FamilyScope::Collection(_) => "collection",
            FamilyScope::Tag(_) => "tag",
        }
    }
}

/// License filter selector supporting individual verdicts plus the aggregate `free` alias.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LicenseFilter {
    /// Aggregate alias matching `FreeCommercial` OR `FreePersonal`.
    Free,
    FreeCommercial,
    FreePersonal,
    Paid,
    Unknown,
}

impl LicenseFilter {
    pub const ALL: [Self; 5] = [
        Self::Free,
        Self::FreeCommercial,
        Self::FreePersonal,
        Self::Paid,
        Self::Unknown,
    ];

    pub fn parse_strict(s: &str) -> Result<Self, QueryParseError> {
        match s.trim().to_ascii_lowercase().as_str() {
            "free" => Ok(Self::Free),
            "free_commercial" => Ok(Self::FreeCommercial),
            "free_personal" => Ok(Self::FreePersonal),
            "paid" => Ok(Self::Paid),
            "unknown" => Ok(Self::Unknown),
            _ => Err(QueryParseError::UnknownLicense {
                value: s.to_owned(),
            }),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Free => "free",
            Self::FreeCommercial => "free_commercial",
            Self::FreePersonal => "free_personal",
            Self::Paid => "paid",
            Self::Unknown => "unknown",
        }
    }

    pub fn matches(self, verdict: LicenseVerdict) -> bool {
        match self {
            Self::Free => matches!(
                verdict,
                LicenseVerdict::FreeCommercial | LicenseVerdict::FreePersonal
            ),
            Self::FreeCommercial => verdict == LicenseVerdict::FreeCommercial,
            Self::FreePersonal => verdict == LicenseVerdict::FreePersonal,
            Self::Paid => verdict == LicenseVerdict::Paid,
            Self::Unknown => verdict == LicenseVerdict::Unknown,
        }
    }
}

/// Supported result sort orders for `list_families` and `list_faces`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortOrder {
    #[default]
    NameAsc,
    NameDesc,
    FacesDesc,
    RecentDesc,
    ActiveFirst,
}

impl SortOrder {
    pub const ALL: [Self; 5] = [
        Self::NameAsc,
        Self::NameDesc,
        Self::FacesDesc,
        Self::RecentDesc,
        Self::ActiveFirst,
    ];

    pub fn parse_strict(s: &str) -> Result<Self, QueryParseError> {
        match s.trim().to_ascii_lowercase().as_str() {
            "name_asc" => Ok(Self::NameAsc),
            "name_desc" => Ok(Self::NameDesc),
            "faces_desc" => Ok(Self::FacesDesc),
            "recent_desc" => Ok(Self::RecentDesc),
            "active_first" => Ok(Self::ActiveFirst),
            _ => Err(QueryParseError::UnknownSort {
                value: s.to_owned(),
            }),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::NameAsc => "name_asc",
            Self::NameDesc => "name_desc",
            Self::FacesDesc => "faces_desc",
            Self::RecentDesc => "recent_desc",
            Self::ActiveFirst => "active_first",
        }
    }
}

/// Face-level **License verdict** coverage summary returned alongside every query response.
///
/// Invariant: `classified + unclassified == faces` ALWAYS holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LicenseCoverage {
    pub faces: usize,
    pub classified: usize,
    pub unclassified: usize,
}

impl LicenseCoverage {
    pub fn record(&mut self, face_count: usize, verdict: LicenseVerdict) {
        self.faces += face_count;
        if verdict == LicenseVerdict::Unknown {
            self.unclassified += face_count;
        } else {
            self.classified += face_count;
        }
    }
}

/// Live counts for every GUI sidebar browse scope (including `RecentImports` & `SessionActive`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeCounts {
    pub all: usize,
    pub favorites: usize,
    pub recent_imports: usize,
    pub active: usize,
    pub session_active: usize,
    pub inactive: usize,
    pub system: usize,
    pub trash: usize,
}

/// Full query result for `StateDb::query_families`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FamilyQueryResult {
    pub items: Vec<FamilySummary>,
    pub total: usize,
    pub coverage: LicenseCoverage,
}

/// Full query result for `StateDb::query_faces`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FaceQueryResult {
    pub items: Vec<FaceSlim>,
    pub total: usize,
    pub coverage: LicenseCoverage,
}

/// Lightweight quick-jump candidate for one indexed **Family** (used by desktop context-menu
/// and command-palette quick search without re-querying SQLite).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FamilyJumpCandidate {
    pub family: String,
    pub localized_family: Option<String>,
    pub is_active: bool,
}

/// Merge overlapping or adjacent inclusive Unicode codepoint ranges into sorted disjoint intervals.
pub fn merge_cmap_ranges(mut ranges: Vec<(u32, u32)>) -> Vec<(u32, u32)> {
    ranges.sort_unstable();
    let mut merged: Vec<(u32, u32)> = Vec::new();
    for (start, end) in ranges {
        if let Some(last) = merged.last_mut()
            && start <= last.1.saturating_add(1)
        {
            last.1 = last.1.max(end);
            continue;
        }
        merged.push((start, end));
    }
    merged
}

/// Binary-search whether a single Unicode scalar `cp` is covered by sorted inclusive `cmap_ranges`.
pub fn ranges_contain_codepoint(sorted_ranges: &[(u32, u32)], cp: u32) -> bool {
    sorted_ranges
        .binary_search_by(|&(start, end)| {
            if cp < start {
                std::cmp::Ordering::Greater
            } else if cp > end {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

/// Verify that EVERY non-whitespace Unicode scalar in `text` is covered by `sorted_ranges`.
pub fn ranges_contain_all_chars(sorted_ranges: &[(u32, u32)], text: &str) -> bool {
    text.chars()
        .filter(|ch| !ch.is_whitespace())
        .all(|ch| ranges_contain_codepoint(sorted_ranges, ch as u32))
}

/// Case-insensitive script match supporting the aggregate `CJK` alias (`Han`/`Hiragana`/`Katakana`/`Hangul`)
/// and common language-to-script aliases (`chinese`/`zh` -> `Han`, `japanese`/`ja` -> `Hiragana`/`Katakana`/`Han`,
/// `korean`/`ko` -> `Hangul`).
pub fn matches_script(scripts: &[String], query_script: &str) -> bool {
    let q = query_script.trim();
    if q.is_empty() {
        return true;
    }
    match q.to_ascii_lowercase().as_str() {
        "cjk" => scripts.iter().any(|s| {
            s.eq_ignore_ascii_case("han")
                || s.eq_ignore_ascii_case("cjk")
                || s.eq_ignore_ascii_case("hiragana")
                || s.eq_ignore_ascii_case("katakana")
                || s.eq_ignore_ascii_case("hangul")
        }),
        "chinese" | "zh" | "hans" | "hant" => scripts
            .iter()
            .any(|s| s.eq_ignore_ascii_case("han") || s.eq_ignore_ascii_case("cjk")),
        "japanese" | "ja" | "jp" | "kana" => scripts.iter().any(|s| {
            s.eq_ignore_ascii_case("hiragana")
                || s.eq_ignore_ascii_case("katakana")
                || s.eq_ignore_ascii_case("han")
        }),
        "korean" | "ko" | "kr" => scripts.iter().any(|s| s.eq_ignore_ascii_case("hangul")),
        _ => scripts.iter().any(|s| s.eq_ignore_ascii_case(q)),
    }
}

/// Case-insensitive OpenType feature tag match (e.g. `liga`, `kern`, `tnum`, `smcp`, `ss01`, `vert`).
pub fn matches_opentype_feature(features: &[String], query_feature: &str) -> bool {
    let q = query_feature.trim();
    if q.is_empty() {
        return true;
    }
    features.iter().any(|f| f.eq_ignore_ascii_case(q))
}
