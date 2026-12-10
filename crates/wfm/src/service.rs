//! Unified application service layer (`ADR-0005`).
//!
//! Shared by GPUI views (`crates/app`), the console CLI (`wfm`), and future
//! stdio MCP / local loopback HTTP hosts.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use font_core::activator::{
    ActivationMode, ActivationResult, ActivatorError, DeactivationResult, FontActivator,
    RepairRegistryReport,
};
use font_core::db::{DbError, FaceFilter, FamilyFilter, StateDb};
use font_core::model::{Config, FaceSlim, FamilySummary, Page, ScanReport, StatusSummary};
use font_core::paths::{DataRoot, PathError, normalize_path_key};
use font_core::raster::RasterError;
use font_core::scanner::{ScanFailure, ScanSourceDir, default_scan_sources, scan_sources};
use sha2::{Digest, Sha256};
use thiserror::Error;
use win_fonts::WinFontsActivator;

use crate::specimen::{RenderSpecimenRequest, RenderSpecimenResult, execute_render_specimen};

/// Default page size for paginated listings.
pub const DEFAULT_LIMIT: usize = 50;
/// Hard ceiling for paginated listings; requests above this fail explicitly.
pub const MAX_LIMIT: usize = 200;

#[derive(Debug, Error)]
pub enum ServiceError {
    #[error("invalid pagination limit {requested}: must be between 1 and {max}")]
    InvalidLimit { requested: usize, max: usize },
    #[error("invalid specimen parameter: {0}")]
    InvalidSpecimenArg(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("rasterization error: {0}")]
    Raster(#[from] RasterError),
    #[error("file I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("data path error: {0}")]
    Path(#[from] PathError),
    #[error("database error: {0}")]
    Db(#[from] DbError),
    #[error("scan error: {0}")]
    Scan(#[from] ScanFailure),
    #[error("invalid activation target: {0}")]
    InvalidTarget(String),
    #[error("font target not found: {0}")]
    TargetNotFound(String),
    #[error("activator error: {0}")]
    Activator(#[from] ActivatorError),
    #[error("internal state lock poisoned")]
    LockPoisoned,
}

impl ServiceError {
    /// Stable machine-readable error code for JSON/CLI/MCP consumers.
    pub fn code(&self) -> &'static str {
        match self {
            ServiceError::InvalidLimit { .. } => "invalid_limit",
            ServiceError::InvalidTarget(_) => "invalid_target",
            ServiceError::TargetNotFound(_) => "target_not_found",
            ServiceError::InvalidSpecimenArg(_) => "invalid_argument",
            ServiceError::NotFound(_) => "not_found",
            ServiceError::Raster(_) => "raster_error",
            ServiceError::Io { .. } => "io_error",
            ServiceError::Path(_) => "path_error",
            ServiceError::Db(_) => "db_error",
            ServiceError::Scan(_) => "scan_error",
            ServiceError::Activator(_) => "activator_error",
            ServiceError::LockPoisoned => "internal_error",
        }
    }
}

/// Validated pagination parameters (`limit` defaults to 50, max 200; never truncated).
#[derive(Debug, Clone, Copy, Default)]
pub struct PageParams {
    pub limit: Option<usize>,
    pub offset: Option<usize>,
}

impl PageParams {
    pub fn new(limit: Option<usize>, offset: Option<usize>) -> Self {
        Self { limit, offset }
    }

    pub fn resolve(self) -> Result<(usize, usize), ServiceError> {
        let limit = self.limit.unwrap_or(DEFAULT_LIMIT);
        if limit == 0 || limit > MAX_LIMIT {
            return Err(ServiceError::InvalidLimit {
                requested: limit,
                max: MAX_LIMIT,
            });
        }
        Ok((limit, self.offset.unwrap_or(0)))
    }
}

/// Deterministic Named Pipe endpoint name derived from a `DataRoot` (`ADR-0005`).
pub fn pipe_name_for_root(root: &DataRoot) -> String {
    let key = normalize_path_key(root.root());
    let digest = Sha256::digest(key.as_bytes());
    let mut suffix = String::with_capacity(16);
    for b in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(&mut suffix, "{b:02x}");
    }
    format!(r"\\.\pipe\wfm-{suffix}")
}

/// Single high-level application seam wrapping persistence, scanning, and activation.
pub struct FontService {
    data_root: DataRoot,
    config: Config,
    custom_sources: Option<Vec<ScanSourceDir>>,
    db: Mutex<StateDb>,
    activator: Arc<dyn FontActivator>,
}

impl FontService {
    /// Open using default data root resolution (`WFM_DATA_DIR` > `portable.flag` > `%LOCALAPPDATA%`)
    /// and the default `WinFontsActivator`.
    pub fn open_default() -> Result<Self, ServiceError> {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));
        let data_root = DataRoot::resolve(exe_dir.as_deref())?;
        Self::open_with_activator(data_root, None, Arc::new(WinFontsActivator::new()))
    }

    /// Open against an explicit `DataRoot`, optional custom scan directories, and injected activator.
    pub fn open_with_activator(
        data_root: DataRoot,
        scan_sources: Option<Vec<ScanSourceDir>>,
        activator: Arc<dyn FontActivator>,
    ) -> Result<Self, ServiceError> {
        let config = data_root.ensure_initialized()?;
        let db = StateDb::open(&data_root.db_path())?;
        Ok(Self {
            data_root,
            config,
            custom_sources: scan_sources,
            db: Mutex::new(db),
            activator,
        })
    }

    pub fn data_root(&self) -> &DataRoot {
        &self.data_root
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Return current database counts and resolved storage paths.
    pub fn status(&self) -> Result<StatusSummary, ServiceError> {
        let db = self.db.lock().map_err(|_| ServiceError::LockPoisoned)?;
        let counts = db.status_counts()?;
        Ok(StatusSummary {
            data_root: self.data_root.root().to_path_buf(),
            portable: self.data_root.is_portable(),
            db_path: self.data_root.db_path(),
            total_files: counts.total_files,
            total_faces: counts.total_faces,
            total_families: counts.total_families,
            active_families: counts.active_families,
            inactive_families: counts.inactive_families,
            system_families: counts.system_families,
            favorite_families: counts.favorite_families,
            trash_count: counts.trash_count,
        })
    }

    /// Run an incremental scan across configured sources and persist changes to SQLite.
    pub fn scan(&self) -> Result<ScanReport, ServiceError> {
        let sources = match &self.custom_sources {
            Some(custom) => custom.clone(),
            None => default_scan_sources(&self.config),
        };
        let active_keys = self.activator.active_face_keys()?;
        let mut db = self.db.lock().map_err(|_| ServiceError::LockPoisoned)?;
        Ok(scan_sources(&mut db, &sources, &active_keys)?)
    }

    /// Return a paginated, slim listing of **Families**.
    pub fn list_families(
        &self,
        filter: &FamilyFilter,
        page: PageParams,
    ) -> Result<Page<FamilySummary>, ServiceError> {
        let (limit, offset) = page.resolve()?;
        let db = self.db.lock().map_err(|_| ServiceError::LockPoisoned)?;
        let (items, total) = db.list_families(filter, limit, offset)?;
        Ok(Page::new(items, total, limit, offset, true))
    }

    /// Return a paginated, slim listing of **Faces**.
    pub fn list_faces(
        &self,
        filter: &FaceFilter,
        page: PageParams,
    ) -> Result<Page<FaceSlim>, ServiceError> {
        let (limit, offset) = page.resolve()?;
        let db = self.db.lock().map_err(|_| ServiceError::LockPoisoned)?;
        let (items, total) = db.list_faces(filter, limit, offset)?;
        Ok(Page::new(items, total, limit, offset, true))
    }

    /// Activate one or more target Families or font file paths in place.
    ///
    /// Prechecks against DB and activator state so already-active targets return
    /// `changed: false` with zero Win32 calls. System fonts are always skipped.
    pub fn activate_fonts(
        &self,
        targets: &[String],
        mode: ActivationMode,
    ) -> Result<ActivationResult, ServiceError> {
        crate::activation::activate_fonts(&self.db, self.activator.as_ref(), targets, mode)
    }

    /// Deactivate one or more target Families or font file paths without deleting files.
    ///
    /// Prechecks against DB and activator state so already-inactive targets return
    /// `changed: false` with zero Win32 calls. System fonts are always skipped.
    pub fn deactivate_fonts(&self, targets: &[String]) -> Result<DeactivationResult, ServiceError> {
        crate::activation::deactivate_fonts(&self.db, self.activator.as_ref(), targets)
    }

    /// Re-load active non-system HKCU fonts into GDI on startup and reconcile SQLite state.
    pub fn reconcile_startup(&self) -> Result<Vec<PathBuf>, ServiceError> {
        crate::activation::reconcile_startup(&self.db, self.activator.as_ref())
    }

    /// Inspect (or when `dry_run == false`, back up and repair) HKCU font registry anomalies.
    pub fn repair_registry(&self, dry_run: bool) -> Result<RepairRegistryReport, ServiceError> {
        crate::activation::repair_registry(
            &self.db,
            self.activator.as_ref(),
            &self.data_root.backups_dir(),
            dry_run,
        )
    }

    /// Unload all session-activated fonts and clear session activation records in SQLite.
    pub fn cleanup_session_activations(&self) -> Result<usize, ServiceError> {
        crate::activation::cleanup_session_activations(&self.db, self.activator.as_ref())
    }

    /// Render a headless PNG **Specimen** for a **Face** (by `--family` or `--face-path`).
    pub fn render_specimen(
        &self,
        req: &RenderSpecimenRequest,
    ) -> Result<RenderSpecimenResult, ServiceError> {
        let db = self.db.lock().map_err(|_| ServiceError::LockPoisoned)?;
        execute_render_specimen(&db, self.data_root.root(), req)
    }
}
