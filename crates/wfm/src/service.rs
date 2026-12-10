//! Unified application service layer (`ADR-0005`).
//!
//! Shared by GPUI views (`crates/app`), the console CLI (`wfm`), and future
//! stdio MCP / local loopback HTTP hosts.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use font_core::activator::{
    ActivationMode, ActivationResult, ActivatorError, DeactivationResult, FontActivator,
    RepairRegistryReport, system_fonts_dir, user_fonts_dir,
};
use font_core::curation::{
    CollectionRecord, CurationError, CurationList, FamilyCuration, TagRecord,
};
use font_core::db::{DbError, FaceFilter, FamilyFilter, StateDb};
use font_core::importer::ImportError;
use font_core::license::LicenseAssessment;
use font_core::model::{
    Config, FaceSlim, FamilySummary, LibraryConfig, LicenseVerdict, ScanReport, Source,
    StatusSummary, TagColorKey,
};
use font_core::paths::{DataRoot, PathError, normalize_path_key};
use font_core::query::{QueryParseError, ScopeCounts};
use font_core::raster::RasterError;
use font_core::scanner::{ScanFailure, ScanSourceDir, scan_sources};
use font_core::snapshot::{
    ApplySnapshotResult, CollectionApplyResult, SnapshotApplyMode, SnapshotError, SnapshotList,
    SnapshotSummary, TakeSnapshotResult,
};
use font_core::trash::{MoveToTrashResult, PurgeTrashResult, RestoreFromTrashResult, TrashItem};
use sha2::{Digest, Sha256};
use thiserror::Error;
use win_fonts::WinFontsActivator;

use crate::curation_service::{CurationSetRequest, CurationSetResult};
use crate::import_service::{
    ImportFontsResult, LibraryListResult, RemoveLibraryResult, SwitchLibraryResult,
    normalize_config_active_library, resolve_scan_sources,
};
use crate::query_service::QueryPage;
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
    #[error("{0}")]
    InvalidQuery(#[from] QueryParseError),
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
    #[error("import error: {0}")]
    Import(#[from] ImportError),
    #[error("{0}")]
    Curation(#[from] CurationError),
    #[error("{0}")]
    Snapshot(#[from] SnapshotError),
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
            ServiceError::InvalidSpecimenArg(_) | ServiceError::InvalidQuery(_) => {
                "invalid_argument"
            }
            ServiceError::NotFound(_) => "not_found",
            ServiceError::Raster(_) => "raster_error",
            ServiceError::Io { .. } => "io_error",
            ServiceError::Path(_) => "path_error",
            ServiceError::Db(_) => "db_error",
            ServiceError::Scan(_) => "scan_error",
            ServiceError::Activator(_) => "activator_error",
            ServiceError::Import(_) => "import_error",
            ServiceError::Curation(err) => match err {
                CurationError::InvalidRating { .. } => "invalid_rating",
                CurationError::InvalidFamily(_)
                | CurationError::InvalidTagName(_)
                | CurationError::InvalidTagColor(_)
                | CurationError::InvalidCollectionName(_) => "invalid_argument",
                CurationError::TagAlreadyExists(_) | CurationError::CollectionAlreadyExists(_) => {
                    "already_exists"
                }
                CurationError::TagNotFound(_) | CurationError::CollectionNotFound(_) => "not_found",
                CurationError::Db(_) | CurationError::Sqlite(_) => "db_error",
            },
            ServiceError::Snapshot(err) => match err {
                SnapshotError::InvalidName(_) | SnapshotError::InvalidFormat(_) => {
                    "invalid_argument"
                }
                SnapshotError::NotFound { .. } => "snapshot_not_found",
                SnapshotError::Io { .. } => "io_error",
                SnapshotError::Db(_) | SnapshotError::Sqlite(_) => "db_error",
            },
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
    config: Mutex<Config>,
    custom_sources: Option<Vec<ScanSourceDir>>,
    custom_os_dirs: Option<(Option<PathBuf>, Option<PathBuf>)>,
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
        let mut config = data_root.ensure_initialized()?;
        normalize_config_active_library(&mut config, &data_root);
        let db = StateDb::open(&data_root.db_path())?;
        db.ensure_trash_schema()?;
        Ok(Self {
            data_root,
            config: Mutex::new(config),
            custom_sources: scan_sources,
            custom_os_dirs: None,
            db: Mutex::new(db),
            activator,
        })
    }

    /// Override OS System/User font directories (for isolated testing) while keeping
    /// dynamic multi-Library scanning from `config.libraries`.
    pub fn with_os_font_dirs(
        mut self,
        system_dir: Option<PathBuf>,
        user_dir: Option<PathBuf>,
    ) -> Self {
        self.custom_os_dirs = Some((system_dir, user_dir));
        self
    }

    pub fn data_root(&self) -> &DataRoot {
        &self.data_root
    }

    /// Return a cloned snapshot of the current `Config`.
    pub fn config(&self) -> Config {
        self.config
            .lock()
            .map(|c| c.clone())
            .unwrap_or_else(|_| Config::default_for_library_dir(self.data_root.library_dir()))
    }

    pub(crate) fn config_snapshot(&self) -> Result<Config, ServiceError> {
        let guard = self.config.lock().map_err(|_| ServiceError::LockPoisoned)?;
        Ok(guard.clone())
    }

    pub(crate) fn update_config<T>(
        &self,
        f: impl FnOnce(&mut Config, &DataRoot) -> Result<T, ServiceError>,
    ) -> Result<T, ServiceError> {
        let mut guard = self.config.lock().map_err(|_| ServiceError::LockPoisoned)?;
        f(&mut guard, &self.data_root)
    }

    pub(crate) fn with_db<T>(
        &self,
        f: impl FnOnce(&StateDb) -> Result<T, ServiceError>,
    ) -> Result<T, ServiceError> {
        let guard = self.db.lock().map_err(|_| ServiceError::LockPoisoned)?;
        f(&guard)
    }

    pub(crate) fn with_db_mut<T>(
        &self,
        f: impl FnOnce(&mut StateDb) -> Result<T, ServiceError>,
    ) -> Result<T, ServiceError> {
        let mut guard = self.db.lock().map_err(|_| ServiceError::LockPoisoned)?;
        f(&mut guard)
    }

    pub(crate) fn activator_ref(&self) -> &dyn FontActivator {
        self.activator.as_ref()
    }

    pub(crate) fn effective_system_dir(&self) -> Option<PathBuf> {
        if let Some((ref sys, _)) = self.custom_os_dirs {
            return sys.clone();
        }
        if let Some(ref custom) = self.custom_sources
            && let Some(sys) = custom.iter().find(|s| s.source == Source::System)
        {
            return Some(sys.path.clone());
        }
        system_fonts_dir()
    }

    pub(crate) fn effective_user_dir(&self) -> Option<PathBuf> {
        if let Some((_, ref user)) = self.custom_os_dirs {
            return user.clone();
        }
        if let Some(ref custom) = self.custom_sources
            && let Some(user) = custom.iter().find(|s| s.source == Source::User)
        {
            return Some(user.path.clone());
        }
        user_fonts_dir()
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
            None => {
                let cfg = self.config_snapshot()?;
                resolve_scan_sources(&cfg, self.custom_os_dirs.as_ref())
            }
        };
        let active_keys = self.activator.active_face_keys()?;
        let mut db = self.db.lock().map_err(|_| ServiceError::LockPoisoned)?;
        Ok(scan_sources(&mut db, &sources, &active_keys)?)
    }

    /// Return a paginated, slim listing of **Families** with face-level **LicenseCoverage**.
    pub fn list_families(
        &self,
        filter: &FamilyFilter,
        page: PageParams,
    ) -> Result<QueryPage<FamilySummary>, ServiceError> {
        crate::query_service::list_families(&self.db, filter, page)
    }

    /// Return a paginated, slim listing of **Faces** with face-level **LicenseCoverage**.
    pub fn list_faces(
        &self,
        filter: &FaceFilter,
        page: PageParams,
    ) -> Result<QueryPage<FaceSlim>, ServiceError> {
        crate::query_service::list_faces(&self.db, filter, page)
    }

    /// Compute live counts across all GUI browse scopes (including `RecentImports` & `SessionActive`).
    pub fn scope_counts(&self) -> Result<ScopeCounts, ServiceError> {
        crate::query_service::scope_counts(&self.db)
    }

    /// Set (`Some`) or clear (`None`) a per-family manual **License verdict** override.
    ///
    /// Manual overrides always beat automatic verdicts and survive re-scans; passing `None`
    /// immediately reverts the family to its stored automatic verdict.
    pub fn set_license_override(
        &self,
        family: &str,
        verdict: Option<LicenseVerdict>,
        reason: Option<String>,
    ) -> Result<LicenseAssessment, ServiceError> {
        crate::query_service::set_license_override(&self.db, family, verdict, reason)
    }

    /// Read the effective **LicenseAssessment** (verdict, provenance, and evidence) for a **Family**.
    pub fn get_family_license(&self, family: &str) -> Result<LicenseAssessment, ServiceError> {
        crate::query_service::get_family_license(&self.db, family)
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
    /// When `>= 5` active library faces will be deactivated and `auto_safety_snapshot`
    /// is enabled, captures a timestamped **Safety snapshot** beforehand.
    pub fn deactivate_fonts(&self, targets: &[String]) -> Result<DeactivationResult, ServiceError> {
        let (result, _safety) = self.deactivate_fonts_with_safety(targets)?;
        Ok(result)
    }

    /// Deactivate target Families or font file paths and return any automatic **Safety snapshot**
    /// name captured prior to a bulk (`>= 5` faces) deactivation.
    pub fn deactivate_fonts_with_safety(
        &self,
        targets: &[String],
    ) -> Result<(DeactivationResult, Option<String>), ServiceError> {
        let safety = if self.config_snapshot()?.agent_policy.auto_safety_snapshot {
            crate::curation_service::maybe_capture_bulk_deactivate_safety_snapshot(
                &self.db,
                self.activator.as_ref(),
                targets,
            )?
        } else {
            None
        };
        let res = crate::activation::deactivate_fonts(&self.db, self.activator.as_ref(), targets)?;
        Ok((res, safety))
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

    /// Import one or more files, recursive folders, or `.zip` archives into the active **Library**.
    ///
    /// Validates magic bytes, rejects zip-slip payloads, reports duplicates without overwriting,
    /// NEVER auto-activates imported fonts, and rescans when files were imported.
    pub fn import_fonts(&self, paths: &[PathBuf]) -> Result<ImportFontsResult, ServiceError> {
        crate::import_service::import_fonts(self, paths)
    }

    /// List all configured local **Libraries** and the active selection.
    pub fn list_libraries(&self) -> Result<LibraryListResult, ServiceError> {
        crate::import_service::list_libraries(self)
    }

    /// Add a new local **Library** folder to `config.json`.
    pub fn add_library(&self, name: &str, path: PathBuf) -> Result<LibraryConfig, ServiceError> {
        crate::import_service::add_library(self, name, path)
    }

    /// Switch the active **Library** by ID and immediately rescan while keeping `System` and
    /// `User` fonts visible.
    pub fn set_active_library(&self, id: &str) -> Result<SwitchLibraryResult, ServiceError> {
        crate::import_service::set_active_library(self, id)
    }

    /// Detach a **Library** from `config.json` without deleting any files on disk.
    pub fn remove_library(&self, id: &str) -> Result<RemoveLibraryResult, ServiceError> {
        crate::import_service::remove_library(self, id)
    }

    /// List all items currently in `<data_root>/Trash/`.
    pub fn list_trash(&self) -> Result<Vec<TrashItem>, ServiceError> {
        crate::import_service::list_trash(self)
    }

    /// Move one or more font targets into `<data_root>/Trash/`.
    ///
    /// Strictly refuses `Source::System` and deactivates active faces BEFORE moving files.
    pub fn move_to_trash(&self, targets: &[String]) -> Result<MoveToTrashResult, ServiceError> {
        crate::import_service::move_to_trash(self, targets)
    }

    /// Restore one or more **Trash** items by ID (using collision-safe rename when needed)
    /// and re-index the restored files.
    pub fn restore_from_trash(
        &self,
        ids: &[String],
    ) -> Result<RestoreFromTrashResult, ServiceError> {
        crate::import_service::restore_from_trash(self, ids)
    }

    /// Permanently delete selected items from `<data_root>/Trash/` and `trash_items`.
    pub fn delete_from_trash_permanently(
        &self,
        ids: &[String],
    ) -> Result<PurgeTrashResult, ServiceError> {
        crate::import_service::delete_from_trash_permanently(self, ids)
    }

    /// Permanently delete all files from `<data_root>/Trash/` and clear `trash_items`.
    pub fn empty_trash(&self) -> Result<PurgeTrashResult, ServiceError> {
        crate::import_service::empty_trash(self)
    }

    // -----------------------------------------------------------------------
    // Curation (Favorites, Ratings, Notes, Tags, Collections)
    // -----------------------------------------------------------------------

    /// List curation state (`full == false` returns slim counts, favorites, and ratings).
    pub fn list_curation(&self, full: bool) -> Result<CurationList, ServiceError> {
        crate::curation_service::list_curation(&self.db, full)
    }

    /// Apply a batched curation update (favorite, rating, note, tags, collections).
    pub fn set_curation(
        &self,
        req: &CurationSetRequest,
    ) -> Result<CurationSetResult, ServiceError> {
        crate::curation_service::apply_curation_set(&self.db, req)
    }

    pub fn get_family_curation(&self, family: &str) -> Result<FamilyCuration, ServiceError> {
        let db = self.db.lock().map_err(|_| ServiceError::LockPoisoned)?;
        Ok(db.get_family_curation(family)?)
    }

    pub fn set_favorite(
        &self,
        family: &str,
        favorite: bool,
    ) -> Result<FamilyCuration, ServiceError> {
        let mut db = self.db.lock().map_err(|_| ServiceError::LockPoisoned)?;
        Ok(db.set_favorite(family, favorite)?)
    }

    pub fn toggle_favorite(&self, family: &str) -> Result<FamilyCuration, ServiceError> {
        let mut db = self.db.lock().map_err(|_| ServiceError::LockPoisoned)?;
        Ok(db.toggle_favorite(family)?)
    }

    pub fn set_rating(&self, family: &str, rating: u8) -> Result<FamilyCuration, ServiceError> {
        let mut db = self.db.lock().map_err(|_| ServiceError::LockPoisoned)?;
        Ok(db.set_rating(family, rating)?)
    }

    pub fn set_note(&self, family: &str, note: &str) -> Result<FamilyCuration, ServiceError> {
        let mut db = self.db.lock().map_err(|_| ServiceError::LockPoisoned)?;
        Ok(db.set_note(family, note)?)
    }

    pub fn create_tag(
        &self,
        name: &str,
        color_key: TagColorKey,
    ) -> Result<TagRecord, ServiceError> {
        let mut db = self.db.lock().map_err(|_| ServiceError::LockPoisoned)?;
        Ok(db.create_tag(name, color_key)?)
    }

    pub fn update_tag(
        &self,
        name: &str,
        new_name: Option<&str>,
        color_key: Option<TagColorKey>,
    ) -> Result<TagRecord, ServiceError> {
        let mut db = self.db.lock().map_err(|_| ServiceError::LockPoisoned)?;
        Ok(db.update_tag(name, new_name, color_key)?)
    }

    pub fn delete_tag(&self, name: &str) -> Result<(), ServiceError> {
        let mut db = self.db.lock().map_err(|_| ServiceError::LockPoisoned)?;
        Ok(db.delete_tag(name)?)
    }

    pub fn attach_tag(&self, family: &str, tag_name: &str) -> Result<FamilyCuration, ServiceError> {
        let mut db = self.db.lock().map_err(|_| ServiceError::LockPoisoned)?;
        Ok(db.attach_tag(family, tag_name)?)
    }

    pub fn detach_tag(&self, family: &str, tag_name: &str) -> Result<FamilyCuration, ServiceError> {
        let mut db = self.db.lock().map_err(|_| ServiceError::LockPoisoned)?;
        Ok(db.detach_tag(family, tag_name)?)
    }

    pub fn list_tags(&self) -> Result<Vec<TagRecord>, ServiceError> {
        let db = self.db.lock().map_err(|_| ServiceError::LockPoisoned)?;
        Ok(db.list_tags()?)
    }

    pub fn create_collection(
        &self,
        name: &str,
        description: Option<&str>,
    ) -> Result<CollectionRecord, ServiceError> {
        let mut db = self.db.lock().map_err(|_| ServiceError::LockPoisoned)?;
        Ok(db.create_collection(name, description)?)
    }

    pub fn rename_collection(
        &self,
        name: &str,
        new_name: &str,
    ) -> Result<CollectionRecord, ServiceError> {
        let mut db = self.db.lock().map_err(|_| ServiceError::LockPoisoned)?;
        Ok(db.rename_collection(name, new_name)?)
    }

    pub fn delete_collection(&self, name: &str) -> Result<(), ServiceError> {
        let mut db = self.db.lock().map_err(|_| ServiceError::LockPoisoned)?;
        Ok(db.delete_collection(name)?)
    }

    pub fn add_to_collection(
        &self,
        collection_name: &str,
        family: &str,
    ) -> Result<CollectionRecord, ServiceError> {
        let mut db = self.db.lock().map_err(|_| ServiceError::LockPoisoned)?;
        Ok(db.add_to_collection(collection_name, family)?)
    }

    pub fn remove_from_collection(
        &self,
        collection_name: &str,
        family: &str,
    ) -> Result<CollectionRecord, ServiceError> {
        let mut db = self.db.lock().map_err(|_| ServiceError::LockPoisoned)?;
        Ok(db.remove_from_collection(collection_name, family)?)
    }

    pub fn list_collections(&self) -> Result<Vec<CollectionRecord>, ServiceError> {
        let db = self.db.lock().map_err(|_| ServiceError::LockPoisoned)?;
        Ok(db.list_collections()?)
    }

    /// Switch to a **Collection** (activate its library faces, deactivate other active library faces,
    /// capturing an automatic Safety snapshot first whenever any active library face will be deactivated).
    pub fn switch_collection(&self, name: &str) -> Result<CollectionApplyResult, ServiceError> {
        crate::curation_service::apply_collection(
            &self.db,
            self.activator.as_ref(),
            name,
            SnapshotApplyMode::Switch,
            self.config_snapshot()?.agent_policy.auto_safety_snapshot,
        )
    }

    /// Merge a **Collection** (activate its library faces without deactivating other active faces).
    pub fn merge_collection(&self, name: &str) -> Result<CollectionApplyResult, ServiceError> {
        crate::curation_service::apply_collection(
            &self.db,
            self.activator.as_ref(),
            name,
            SnapshotApplyMode::Merge,
            self.config_snapshot()?.agent_policy.auto_safety_snapshot,
        )
    }

    // -----------------------------------------------------------------------
    // Exact-FaceId Snapshots & Safety Snapshots
    // -----------------------------------------------------------------------

    /// Take a full (`families == None`) or partial (`families == Some(list)`) **Snapshot**.
    pub fn take_snapshot(
        &self,
        name: &str,
        families: Option<&[String]>,
        description: Option<&str>,
    ) -> Result<TakeSnapshotResult, ServiceError> {
        crate::curation_service::take_snapshot(
            &self.db,
            self.activator.as_ref(),
            name,
            families,
            description,
        )
    }

    /// Apply a **Snapshot** in `Switch` or `Merge` mode by exact `FaceId`.
    pub fn apply_snapshot(
        &self,
        name: &str,
        mode: SnapshotApplyMode,
    ) -> Result<ApplySnapshotResult, ServiceError> {
        crate::curation_service::apply_snapshot(
            &self.db,
            self.activator.as_ref(),
            name,
            mode,
            self.config_snapshot()?.agent_policy.auto_safety_snapshot,
        )
    }

    /// List stored **Snapshots** (`full == false` returns slim summaries without `faces`).
    pub fn list_snapshots(&self, full: bool) -> Result<SnapshotList, ServiceError> {
        crate::curation_service::list_snapshots(&self.db, full)
    }

    /// Delete a **Snapshot** by name.
    pub fn delete_snapshot(&self, name: &str) -> Result<SnapshotSummary, ServiceError> {
        crate::curation_service::delete_snapshot(&self.db, name)
    }

    /// Export a **Snapshot** to a JSON file.
    pub fn export_snapshot_json(
        &self,
        name: &str,
        path: &Path,
    ) -> Result<SnapshotSummary, ServiceError> {
        crate::curation_service::export_snapshot_json(&self.db, name, path)
    }

    /// Import a **Snapshot** from a JSON file.
    pub fn import_snapshot_json(&self, path: &Path) -> Result<TakeSnapshotResult, ServiceError> {
        crate::curation_service::import_snapshot_json(&self.db, path)
    }
}
