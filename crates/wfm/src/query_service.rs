//! Query, filter, sort, scope-count, and **License verdict** override operations for `FontService`.

use std::ops::Deref;
use std::sync::Mutex;

use font_core::db::{FaceFilter, FamilyFilter, StateDb};
use font_core::license::LicenseAssessment;
use font_core::model::{FaceSlim, FamilySummary, LicenseVerdict, Page};
use font_core::query::{
    FamilyScope, LicenseCoverage, LicenseFilter, ScopeCounts, SortOrder, parse_format_strict,
};
use serde::{Deserialize, Serialize};

use crate::service::{PageParams, ServiceError};

/// Paginated response envelope preserving all top-level [`Page`] JSON fields while adding
/// face-level [`LicenseCoverage`] (`classified + unclassified == faces`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryPage<T> {
    #[serde(flatten)]
    pub page: Page<T>,
    pub coverage: LicenseCoverage,
}

impl<T> QueryPage<T> {
    pub fn new(
        items: Vec<T>,
        total: usize,
        limit: usize,
        offset: usize,
        slim: bool,
        coverage: LicenseCoverage,
    ) -> Self {
        Self {
            page: Page::new(items, total, limit, offset, slim),
            coverage,
        }
    }

    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.page.note = Some(note.into());
        self
    }

    pub fn into_items(self) -> Vec<T> {
        self.page.items
    }
}

impl<T> Deref for QueryPage<T> {
    type Target = Page<T>;

    fn deref(&self) -> &Self::Target {
        &self.page
    }
}

/// Raw string query parameters accepted by CLI / MCP / HTTP surfaces and strictly validated.
#[derive(Debug, Clone, Default)]
pub struct QueryArgs {
    pub scope: Option<String>,
    pub search: Option<String>,
    pub format: Option<String>,
    pub variable: bool,
    pub contains_chars: Option<String>,
    pub script: Option<String>,
    pub opentype_feature: Option<String>,
    pub license: Option<String>,
    pub sort: Option<String>,
}

impl QueryArgs {
    pub fn into_family_filter(self) -> Result<FamilyFilter, ServiceError> {
        let scope = match self.scope.as_deref() {
            Some(s) if !s.trim().is_empty() => FamilyScope::parse_strict(s)?,
            _ => FamilyScope::All,
        };
        let format = match self.format.as_deref() {
            Some(f) if !f.trim().is_empty() => Some(parse_format_strict(f)?),
            _ => None,
        };
        let license = match self.license.as_deref() {
            Some(l) if !l.trim().is_empty() => Some(LicenseFilter::parse_strict(l)?),
            _ => None,
        };
        let sort = match self.sort.as_deref() {
            Some(s) if !s.trim().is_empty() => SortOrder::parse_strict(s)?,
            _ => SortOrder::NameAsc,
        };
        Ok(FamilyFilter {
            scope,
            search: self.search,
            format,
            variable_only: self.variable,
            contains_chars: self.contains_chars,
            script: self.script,
            opentype_feature: self.opentype_feature,
            license,
            sort,
        })
    }

    pub fn into_face_filter(self, family: Option<String>) -> Result<FaceFilter, ServiceError> {
        let fam = self.into_family_filter()?;
        Ok(FaceFilter {
            family,
            source: None,
            active: None,
            scope: fam.scope,
            search: fam.search,
            format: fam.format,
            variable_only: fam.variable_only,
            contains_chars: fam.contains_chars,
            script: fam.script,
            opentype_feature: fam.opentype_feature,
            license: fam.license,
            sort: fam.sort,
        })
    }
}

pub(crate) fn list_families(
    db: &Mutex<StateDb>,
    filter: &FamilyFilter,
    page: PageParams,
) -> Result<QueryPage<FamilySummary>, ServiceError> {
    let (limit, offset) = page.resolve()?;
    let db = db.lock().map_err(|_| ServiceError::LockPoisoned)?;
    let res = db.query_families(filter, limit, offset)?;
    Ok(QueryPage::new(
        res.items,
        res.total,
        limit,
        offset,
        true,
        res.coverage,
    )
    .with_note(
        "Slim family listing (default limit 50, max 200). Call get_family_detail(family, full: true) for full metadata or paginate via offset/limit.",
    ))
}

pub(crate) fn list_faces(
    db: &Mutex<StateDb>,
    filter: &FaceFilter,
    page: PageParams,
) -> Result<QueryPage<FaceSlim>, ServiceError> {
    let (limit, offset) = page.resolve()?;
    let db = db.lock().map_err(|_| ServiceError::LockPoisoned)?;
    let res = db.query_faces(filter, limit, offset)?;
    Ok(QueryPage::new(
        res.items,
        res.total,
        limit,
        offset,
        true,
        res.coverage,
    )
    .with_note(
        "Slim face listing (default limit 50, max 200). Call get_family_detail(family, full: true) for full per-face metadata or paginate via offset/limit.",
    ))
}

pub(crate) fn scope_counts(db: &Mutex<StateDb>) -> Result<ScopeCounts, ServiceError> {
    let db = db.lock().map_err(|_| ServiceError::LockPoisoned)?;
    Ok(db.scope_counts()?)
}

pub(crate) fn set_license_override(
    db: &Mutex<StateDb>,
    family: &str,
    verdict: Option<LicenseVerdict>,
    reason: Option<String>,
) -> Result<LicenseAssessment, ServiceError> {
    let trimmed = family.trim();
    if trimmed.is_empty() {
        return Err(ServiceError::InvalidTarget(
            "family name must not be empty".into(),
        ));
    }
    let mut db = db.lock().map_err(|_| ServiceError::LockPoisoned)?;
    Ok(db.set_license_override(trimmed, verdict, reason.as_deref())?)
}

pub(crate) fn get_family_license(
    db: &Mutex<StateDb>,
    family: &str,
) -> Result<LicenseAssessment, ServiceError> {
    let trimmed = family.trim();
    if trimmed.is_empty() {
        return Err(ServiceError::InvalidTarget(
            "family name must not be empty".into(),
        ));
    }
    let db = db.lock().map_err(|_| ServiceError::LockPoisoned)?;
    Ok(db.get_family_license_assessment(trimmed)?)
}
