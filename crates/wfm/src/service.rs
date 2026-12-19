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
use font_core::audit::{AuditEntry, AuditFilter, NewAuditEntry};
use font_core::curation::{
    CollectionRecord, CurationError, CurationList, FamilyCuration, TagRecord,
};
use font_core::db::{DbError, DesktopCatalogQuery, FaceFilter, FamilyFilter, StateDb, StateDbPool};
use font_core::export::{ExportError, ExportFamilyResult, FamilyDetail, GlyphPage};
use font_core::importer::ImportError;
use font_core::license::LicenseAssessment;
use font_core::model::{
    AgentPolicyConfig, AppearanceConfig, Config, FaceSlim, FamilySummary, HttpApiConfig,
    LanguagePref, LibraryConfig, LicenseVerdict, Page, ScanReport, Source, StatusSummary,
    SystemConfig, TagColorKey,
};
use font_core::paths::{DataRoot, PathError, normalize_path_key};
use font_core::query::{QueryParseError, ScopeCounts};
use font_core::raster::RasterError;
use font_core::scanner::{
    ScanFailure, ScanProgress, ScanSourceDir, scan_sources_pooled_with_progress,
};
use font_core::snapshot::{
    ApplySnapshotResult, CollectionApplyResult, SnapshotApplyMode, SnapshotError, SnapshotList,
    SnapshotSummary, TakeSnapshotResult,
};
use font_core::trash::{MoveToTrashResult, PurgeTrashResult, RestoreFromTrashResult, TrashItem};
use sha2::{Digest, Sha256};
use thiserror::Error;
use win_fonts::WinFontsActivator;

use crate::activation::{Targets, resolve_targets};
use crate::curation_service::{CurationSetRequest, CurationSetResult};
use crate::import_service::{
    ImportFontsResult, LibraryListResult, RemoveLibraryResult, SwitchLibraryResult,
    normalize_config_active_library, resolve_scan_sources,
};
use crate::ipc::{
    FileLockGuard, IpcAction, IpcClient, IpcRequest, IpcServer, IpcServerHandle,
    unpack_ipc_response,
};
use crate::policy::{CallerContext, PermissionError, PermissionTier, check_permission};
use crate::query_service::{DesktopCatalog, QueryPage};
use crate::specimen::{RenderSpecimenRequest, RenderSpecimenResult, execute_render_specimen};

/// Default page size for paginated listings.
pub const DEFAULT_LIMIT: usize = 50;
/// Hard ceiling for paginated listings; requests above this fail explicitly.
pub const MAX_LIMIT: usize = 200;

#[derive(Debug, Error)]
pub enum ServiceError {
    #[error("invalid pagination limit {requested}: must be between 1 and {max}")]
    InvalidLimit { requested: usize, max: usize },
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    #[error("unknown tool: {0}")]
    UnknownTool(String),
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
    #[error("multiple Families use the name {0}")]
    AmbiguousFamily(String),
    #[error("activator error: {0}")]
    Activator(#[from] ActivatorError),
    #[error("import error: {0}")]
    Import(#[from] ImportError),
    #[error("{0}")]
    Curation(#[from] CurationError),
    #[error("{0}")]
    Snapshot(#[from] SnapshotError),
    #[error("{0}")]
    Permission(#[from] PermissionError),
    #[error(
        "session activation requires an active Windows Font Manager GUI host; launch the desktop app or use persistent activation (without --session)"
    )]
    SessionRequiresGuiHost,
    #[error("IPC error: {0}")]
    Ipc(String),
    #[error("HTTP server error: {0}")]
    Http(String),
    #[error("another Windows Font Manager host is already running: {0}")]
    HostAlreadyRunning(String),
    #[error("{message}")]
    Remote { code: String, message: String },
    #[error("{0}")]
    Export(#[from] ExportError),
    #[error("internal state lock poisoned")]
    LockPoisoned,
}

impl ServiceError {
    /// Stable machine-readable error code for JSON/CLI/MCP consumers.
    pub fn code(&self) -> &str {
        match self {
            ServiceError::InvalidLimit { .. } => "invalid_limit",
            ServiceError::InvalidArgument(_) => "invalid_argument",
            ServiceError::UnknownTool(_) => "unknown_tool",
            ServiceError::InvalidTarget(_) | ServiceError::AmbiguousFamily(_) => "invalid_target",
            ServiceError::TargetNotFound(_) => "target_not_found",
            ServiceError::InvalidSpecimenArg(_) | ServiceError::InvalidQuery(_) => {
                "invalid_argument"
            }
            ServiceError::NotFound(_) => "not_found",
            ServiceError::Raster(_) => "raster_error",
            ServiceError::Io { .. } => "io_error",
            ServiceError::Path(_) => "path_error",
            ServiceError::Db(DbError::LockPoisoned) => "internal_error",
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
            ServiceError::Permission(err) => err.code(),
            ServiceError::SessionRequiresGuiHost => "session_requires_gui_host",
            ServiceError::Ipc(_) => "ipc_error",
            ServiceError::Http(_) => "http_error",
            ServiceError::HostAlreadyRunning(_) => "host_already_running",
            ServiceError::Remote { code, .. } => code.as_str(),
            ServiceError::Export(err) => match err {
                ExportError::NotFound(_) | ExportError::MissingSourceFile(_) => "not_found",
                ExportError::InvalidArgument(_) => "invalid_argument",
                ExportError::Io { .. } => "io_error",
                ExportError::Zip(_) => "zip_error",
                ExportError::Db(_) => "db_error",
                ExportError::Curation(_) => "curation_error",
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
    db: StateDbPool,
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
        let db = StateDbPool::open(&data_root.db_path())?;
        Ok(Self {
            data_root,
            config: Mutex::new(config),
            custom_sources: scan_sources,
            custom_os_dirs: None,
            db,
            activator,
        })
    }

    /// Open in strict read-only mode against an existing `DataRoot` so cross-process CLI and
    /// stdio MCP read queries never open writable SQLite handles or contend with an active WAL writer.
    ///
    /// If `state.db` has not been created yet on a brand-new `DataRoot`, transparently falls back
    /// to [`Self::open_with_activator`] once to initialize the empty database.
    pub fn open_readonly_with_activator(
        data_root: DataRoot,
        activator: Arc<dyn FontActivator>,
    ) -> Result<Self, ServiceError> {
        let db_path = data_root.db_path();
        if !db_path.exists() {
            return Self::open_with_activator(data_root, None, activator);
        }
        let mut config = data_root
            .load_config()
            .unwrap_or_else(|_| Config::default_for_library_dir(data_root.library_dir()));
        normalize_config_active_library(&mut config, &data_root);
        let db = StateDbPool::open_readonly(&db_path)?;
        Ok(Self {
            data_root,
            config: Mutex::new(config),
            custom_sources: None,
            custom_os_dirs: None,
            db,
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

    pub(crate) fn db_pool(&self) -> &StateDbPool {
        &self.db
    }

    pub(crate) fn with_read_db<T>(
        &self,
        f: impl FnOnce(&StateDb) -> Result<T, ServiceError>,
    ) -> Result<T, ServiceError> {
        self.db.with_read(f)
    }

    pub(crate) fn with_write_db<T>(
        &self,
        f: impl FnOnce(&mut StateDb) -> Result<T, ServiceError>,
    ) -> Result<T, ServiceError> {
        self.db.with_write(f)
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

    pub(crate) fn effective_library_roots(&self) -> Result<Vec<PathBuf>, ServiceError> {
        let mut roots = Vec::new();
        let cfg = self.config_snapshot()?;
        for lib in cfg.libraries {
            roots.push(lib.path);
        }
        roots.push(self.data_root.library_dir());
        if let Some(ref custom) = self.custom_sources {
            for src in custom {
                if src.source == Source::Library {
                    roots.push(src.path.clone());
                }
            }
        }
        Ok(roots)
    }

    /// Return current database counts and resolved storage paths.
    pub fn status(&self) -> Result<StatusSummary, ServiceError> {
        let counts = self.with_read_db(|db| Ok(db.status_counts()?))?;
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
        self.scan_with_progress(|_| {})
    }

    /// Run an incremental scan across configured sources while streaming real-time [`ScanProgress`]
    /// notifications (`processed_files` monotonically non-decreasing to `total_files`).
    pub fn scan_with_progress(
        &self,
        on_progress: impl FnMut(ScanProgress),
    ) -> Result<ScanReport, ServiceError> {
        let sources = match &self.custom_sources {
            Some(custom) => custom.clone(),
            None => {
                let cfg = self.config_snapshot()?;
                resolve_scan_sources(&cfg, self.custom_os_dirs.as_ref())
            }
        };
        let active_keys = self.activator.active_face_keys()?;
        Ok(scan_sources_pooled_with_progress(
            &self.db,
            &sources,
            &active_keys,
            on_progress,
        )?)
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

    /// Execute a consistent single-connection catalog query for internal desktop UI refreshes.
    ///
    /// External Agent client surfaces (`list_families`, `list_faces`, CLI, MCP, HTTP API) continue
    /// enforcing [`DEFAULT_LIMIT`] (`50`) and [`MAX_LIMIT`] (`200`).
    pub fn query_desktop_catalog(
        &self,
        query: &DesktopCatalogQuery,
    ) -> Result<DesktopCatalog, ServiceError> {
        crate::query_service::query_desktop_catalog(&self.db, &self.data_root, query)
    }

    /// Read the effective [`AgentPolicyConfig`], preferring freshly persisted `config.json`
    /// so runtime policy edits are picked up immediately without restarting the host.
    pub fn effective_agent_policy(&self) -> Result<AgentPolicyConfig, ServiceError> {
        if let Ok(cfg) = self.data_root.load_config() {
            return Ok(cfg.agent_policy);
        }
        Ok(self.config_snapshot()?.agent_policy)
    }

    /// Update and persist [`AgentPolicyConfig`] in both memory and `config.json`.
    pub fn set_agent_policy(&self, policy: AgentPolicyConfig) -> Result<(), ServiceError> {
        self.update_config(|cfg, data_root| {
            cfg.agent_policy = policy;
            data_root.save_config(cfg)?;
            Ok(())
        })
    }

    /// Update and persist [`AppearanceConfig`] in both memory and `config.json`.
    pub fn update_appearance(
        &self,
        appearance: AppearanceConfig,
    ) -> Result<AppearanceConfig, ServiceError> {
        let appearance = appearance.normalized();
        self.update_config(|cfg, data_root| {
            cfg.appearance = appearance.clone();
            data_root.save_config(cfg)?;
            Ok(appearance)
        })
    }

    /// Update and persist [`LanguagePref`] in both memory and `config.json`.
    pub fn update_language(&self, language: LanguagePref) -> Result<LanguagePref, ServiceError> {
        self.update_config(|cfg, data_root| {
            cfg.language = language;
            data_root.save_config(cfg)?;
            Ok(language)
        })
    }

    /// Update and persist [`SystemConfig`] in both memory and `config.json`.
    pub fn update_system_config(&self, system: SystemConfig) -> Result<SystemConfig, ServiceError> {
        self.update_config(|cfg, data_root| {
            cfg.system = system.clone();
            data_root.save_config(cfg)?;
            Ok(system)
        })
    }

    /// Update and persist [`HttpApiConfig`] in both memory and `config.json`,
    /// enforcing strict IPv4 loopback (`127.0.0.1`) binding.
    pub fn update_http_api_config(
        &self,
        http_api: HttpApiConfig,
    ) -> Result<HttpApiConfig, ServiceError> {
        crate::http::validate_loopback_host(&http_api.bind_addr)?;
        if http_api.port == 0 {
            return Err(ServiceError::InvalidArgument(
                "HTTP API port must be between 1 and 65535".into(),
            ));
        }
        self.update_config(|cfg, data_root| {
            cfg.http_api = http_api.clone();
            data_root.save_config(cfg)?;
            Ok(http_api)
        })
    }

    /// Query the immutable append-only `audit_log` with pagination (default 50, max 200).
    pub fn list_audit_log(
        &self,
        filter: &AuditFilter,
        page: PageParams,
    ) -> Result<Page<AuditEntry>, ServiceError> {
        let (limit, offset) = page.resolve()?;
        let (items, total) =
            self.with_read_db(|db| Ok(db.list_audit_log(filter, limit, offset)?))?;
        Ok(Page::new(items, total, limit, offset, false))
    }

    /// Start the Named Pipe single-writer IPC server for this `FontService`'s `DataRoot`.
    ///
    /// Every successful mutating request received over the pipe invokes `on_change` immediately
    /// so a hosted GUI can refresh without stale `active` state. Dropping the returned
    /// [`IpcServerHandle`] performs a clean, non-hanging shutdown.
    pub fn start_ipc_server(
        self: &Arc<Self>,
        on_change: impl Fn() + Send + Sync + 'static,
    ) -> Result<IpcServerHandle, ServiceError> {
        IpcServer::start(Arc::clone(self), Arc::new(on_change), None)
    }

    /// Start the Named Pipe IPC server with both a mutation `on_change` callback and a
    /// single-instance `on_wake` callback (triggered by [`IpcAction::WakeWindow`]).
    pub fn start_ipc_server_with_wake(
        self: &Arc<Self>,
        on_change: impl Fn() + Send + Sync + 'static,
        on_wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<IpcServerHandle, ServiceError> {
        IpcServer::start(
            Arc::clone(self),
            Arc::new(on_change),
            Some(Arc::new(on_wake)),
        )
    }

    /// Forward `action` to an active Named Pipe host for `self.data_root()` if one is running;
    /// otherwise acquire `<data_root>/.wfm.lock` and execute directly on `self`.
    ///
    /// Headless **Session activation** (`ActivationMode::Session`) is rejected with
    /// [`ServiceError::SessionRequiresGuiHost`] when no host is listening.
    pub fn execute_or_forward(
        &self,
        caller: &CallerContext,
        action: IpcAction,
    ) -> Result<serde_json::Value, ServiceError> {
        let req = IpcRequest::new(caller.clone(), action.clone());
        if let Some(resp) = IpcClient::send(&self.data_root, &req)? {
            return unpack_ipc_response(resp);
        }

        let _lock = FileLockGuard::acquire(&self.data_root)?;
        if action.is_session_activation() {
            return Err(self.reject_headless_session_activation(caller, &action));
        }
        self.execute_ipc_action(caller, action)
    }

    pub(crate) fn reject_headless_session_activation(
        &self,
        caller: &CallerContext,
        action: &IpcAction,
    ) -> ServiceError {
        let summary = match action {
            IpcAction::ActivateFonts { targets, .. } => summarize_strings(targets),
            _ => "session".into(),
        };
        let err = ServiceError::SessionRequiresGuiHost;
        self.record_audit(caller, "activate_fonts", &summary, None, Err(&err));
        err
    }

    /// Dispatch a typed [`IpcAction`] through permission checks, audit logging, and core logic.
    pub fn execute_ipc_action(
        &self,
        caller: &CallerContext,
        action: IpcAction,
    ) -> Result<serde_json::Value, ServiceError> {
        let val = match action {
            IpcAction::Ping => serde_json::json!({ "pong": true, "pid": std::process::id() }),
            IpcAction::WakeWindow => serde_json::json!({ "woken": true }),
            IpcAction::Scan => {
                serde_json::to_value(self.scan()?).map_err(|e| ServiceError::Ipc(e.to_string()))?
            }
            IpcAction::SetLicenseOverride {
                family,
                verdict,
                reason,
            } => serde_json::to_value(
                self.set_license_override_for_caller(caller, &family, verdict, reason)?,
            )
            .map_err(|e| ServiceError::Ipc(e.to_string()))?,
            IpcAction::ActivateFonts { targets, mode } => {
                serde_json::to_value(self.activate_fonts_for_caller(caller, &targets, mode)?)
                    .map_err(|e| ServiceError::Ipc(e.to_string()))?
            }
            IpcAction::DeactivateFonts { targets } => {
                serde_json::to_value(self.deactivate_fonts_for_caller(caller, &targets)?)
                    .map_err(|e| ServiceError::Ipc(e.to_string()))?
            }
            IpcAction::RepairRegistry { dry_run } => {
                serde_json::to_value(self.repair_registry_for_caller(caller, dry_run)?)
                    .map_err(|e| ServiceError::Ipc(e.to_string()))?
            }
            IpcAction::ImportFonts { paths } => {
                serde_json::to_value(self.import_fonts_for_caller(caller, &paths)?)
                    .map_err(|e| ServiceError::Ipc(e.to_string()))?
            }
            IpcAction::AddLibrary { name, path } => {
                serde_json::to_value(self.add_library_for_caller(caller, &name, path)?)
                    .map_err(|e| ServiceError::Ipc(e.to_string()))?
            }
            IpcAction::SetActiveLibrary { id } => {
                serde_json::to_value(self.set_active_library_for_caller(caller, &id)?)
                    .map_err(|e| ServiceError::Ipc(e.to_string()))?
            }
            IpcAction::RemoveLibrary { id } => {
                serde_json::to_value(self.remove_library_for_caller(caller, &id)?)
                    .map_err(|e| ServiceError::Ipc(e.to_string()))?
            }
            IpcAction::MoveToTrash { targets } => {
                serde_json::to_value(self.move_to_trash_for_caller(caller, &targets)?)
                    .map_err(|e| ServiceError::Ipc(e.to_string()))?
            }
            IpcAction::RestoreFromTrash { ids } => {
                serde_json::to_value(self.restore_from_trash_for_caller(caller, &ids)?)
                    .map_err(|e| ServiceError::Ipc(e.to_string()))?
            }
            IpcAction::DeleteFromTrashPermanently { ids } => {
                serde_json::to_value(self.delete_from_trash_permanently_for_caller(caller, &ids)?)
                    .map_err(|e| ServiceError::Ipc(e.to_string()))?
            }
            IpcAction::EmptyTrash => serde_json::to_value(self.empty_trash_for_caller(caller)?)
                .map_err(|e| ServiceError::Ipc(e.to_string()))?,
            IpcAction::SetCuration { request } => {
                serde_json::to_value(self.set_curation_for_caller(caller, &request)?)
                    .map_err(|e| ServiceError::Ipc(e.to_string()))?
            }
            IpcAction::DeleteTag { name } => {
                self.delete_tag_for_caller(caller, &name)?;
                serde_json::json!({ "deleted": name })
            }
            IpcAction::CreateCollection { name, description } => serde_json::to_value(
                self.create_collection_for_caller(caller, &name, description.as_deref())?,
            )
            .map_err(|e| ServiceError::Ipc(e.to_string()))?,
            IpcAction::RenameCollection { name, new_name } => {
                serde_json::to_value(self.rename_collection_for_caller(caller, &name, &new_name)?)
                    .map_err(|e| ServiceError::Ipc(e.to_string()))?
            }
            IpcAction::DeleteCollection { name } => {
                self.delete_collection_for_caller(caller, &name)?;
                serde_json::json!({ "deleted": name })
            }
            IpcAction::SwitchCollection { name } => {
                serde_json::to_value(self.switch_collection_for_caller(caller, &name)?)
                    .map_err(|e| ServiceError::Ipc(e.to_string()))?
            }
            IpcAction::MergeCollection { name } => {
                serde_json::to_value(self.merge_collection_for_caller(caller, &name)?)
                    .map_err(|e| ServiceError::Ipc(e.to_string()))?
            }
            IpcAction::TakeSnapshot {
                name,
                families,
                description,
            } => serde_json::to_value(self.take_snapshot_for_caller(
                caller,
                &name,
                families.as_deref(),
                description.as_deref(),
            )?)
            .map_err(|e| ServiceError::Ipc(e.to_string()))?,
            IpcAction::ApplySnapshot { name, mode } => {
                serde_json::to_value(self.apply_snapshot_for_caller(caller, &name, mode)?)
                    .map_err(|e| ServiceError::Ipc(e.to_string()))?
            }
            IpcAction::DeleteSnapshot { name } => {
                serde_json::to_value(self.delete_snapshot_for_caller(caller, &name)?)
                    .map_err(|e| ServiceError::Ipc(e.to_string()))?
            }
            IpcAction::ImportSnapshotJson { path } => {
                serde_json::to_value(self.import_snapshot_json_for_caller(caller, &path)?)
                    .map_err(|e| ServiceError::Ipc(e.to_string()))?
            }
        };
        Ok(val)
    }

    fn record_audit(
        &self,
        caller: &CallerContext,
        action: &str,
        target_summary: &str,
        safety_snapshot: Option<String>,
        outcome: Result<(), &ServiceError>,
    ) {
        let (success, error_code, error_message) = match outcome {
            Ok(()) => (true, None, None),
            Err(err) => (false, Some(err.code().to_owned()), Some(err.to_string())),
        };
        let entry = NewAuditEntry {
            channel: caller.channel.as_str().to_owned(),
            client_name: caller.client_name.clone(),
            action: action.to_owned(),
            target_summary: target_summary.to_owned(),
            safety_snapshot,
            success,
            error_code,
            error_message,
        };
        if let Ok(db) = self.db.write() {
            let _ = db.append_audit_entry(&entry);
        }
    }

    fn run_audited<T>(
        &self,
        caller: &CallerContext,
        tier: PermissionTier,
        action: &str,
        target_summary: String,
        op: impl FnOnce() -> Result<(T, Option<String>), ServiceError>,
    ) -> Result<T, ServiceError> {
        let policy = self.effective_agent_policy()?;
        if let Err(perm_err) = check_permission(&policy, caller, tier, action) {
            let err = ServiceError::Permission(perm_err);
            self.record_audit(caller, action, &target_summary, None, Err(&err));
            return Err(err);
        }

        match op() {
            Ok((val, safety_snapshot)) => {
                self.record_audit(caller, action, &target_summary, safety_snapshot, Ok(()));
                Ok(val)
            }
            Err(err) => {
                self.record_audit(caller, action, &target_summary, None, Err(&err));
                Err(err)
            }
        }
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
        self.set_license_override_for_caller(&CallerContext::gui(), family, verdict, reason)
    }

    pub fn set_license_override_for_caller(
        &self,
        caller: &CallerContext,
        family: &str,
        verdict: Option<LicenseVerdict>,
        reason: Option<String>,
    ) -> Result<LicenseAssessment, ServiceError> {
        let summary = match verdict {
            Some(v) => format!("{family} -> {}", v.as_str()),
            None => format!("{family} -> clear"),
        };
        self.run_audited(
            caller,
            PermissionTier::L1Reversible,
            "set_license_override",
            summary,
            || {
                let res =
                    crate::query_service::set_license_override(&self.db, family, verdict, reason)?;
                Ok((res, None))
            },
        )
    }

    /// Read the effective **LicenseAssessment** (verdict, provenance, and evidence) for a **Family**.
    pub fn get_family_license(&self, family: &str) -> Result<LicenseAssessment, ServiceError> {
        crate::query_service::get_family_license(&self.db, family)
    }

    /// Inspect a single **Family**'s full metadata, union character/CJK counts, duplicate-name
    /// conflicts, license evidence, curation, and faces (slim by default; `full: true` expands all fields).
    pub fn get_family_detail(
        &self,
        family: &str,
        full: bool,
    ) -> Result<FamilyDetail, ServiceError> {
        crate::detail_service::get_family_detail(self, family, full)
    }

    /// Return a paginated slice of Unicode codepoints supported across a **Family**'s union `cmap`.
    pub fn list_family_glyphs(
        &self,
        family: &str,
        offset: usize,
        limit: usize,
    ) -> Result<GlyphPage, ServiceError> {
        crate::detail_service::list_family_glyphs(self, family, offset, limit)
    }

    /// Export all font files of a **Family** to a destination directory or `.zip` archive.
    pub fn export_family(
        &self,
        family: &str,
        destination: &Path,
    ) -> Result<ExportFamilyResult, ServiceError> {
        crate::detail_service::export_family(self, family, destination)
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
        self.activate_fonts_for_caller(&CallerContext::gui(), targets, mode)
    }

    pub fn activate_fonts_for_caller(
        &self,
        caller: &CallerContext,
        targets: &[String],
        mode: ActivationMode,
    ) -> Result<ActivationResult, ServiceError> {
        self.activate_targets(caller, Targets::Lookup(targets), mode)
    }

    /// Activate only unambiguous primary Family names selected in the catalog.
    pub fn activate_selected_families(
        &self,
        families: &[String],
        mode: ActivationMode,
    ) -> Result<ActivationResult, ServiceError> {
        self.activate_targets(
            &CallerContext::gui(),
            Targets::SelectedFamilies(families),
            mode,
        )
    }

    fn activate_targets(
        &self,
        caller: &CallerContext,
        targets: Targets<'_>,
        mode: ActivationMode,
    ) -> Result<ActivationResult, ServiceError> {
        let summary = format!("{} [{}]", summarize_strings(targets.names()), mode.as_str());
        self.run_audited(
            caller,
            PermissionTier::L1Reversible,
            "activate_fonts",
            summary,
            || {
                let res = crate::activation::activate_fonts(
                    &self.db,
                    self.activator.as_ref(),
                    targets,
                    mode,
                )?;
                Ok((res, None))
            },
        )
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

    pub fn deactivate_fonts_for_caller(
        &self,
        caller: &CallerContext,
        targets: &[String],
    ) -> Result<DeactivationResult, ServiceError> {
        let (result, _safety) = self.deactivate_fonts_with_safety_for_caller(caller, targets)?;
        Ok(result)
    }

    /// Deactivate target Families or font file paths and return any automatic **Safety snapshot**
    /// name captured prior to a bulk (`>= 5` faces) deactivation.
    pub fn deactivate_fonts_with_safety(
        &self,
        targets: &[String],
    ) -> Result<(DeactivationResult, Option<String>), ServiceError> {
        self.deactivate_fonts_with_safety_for_caller(&CallerContext::gui(), targets)
    }

    pub fn deactivate_fonts_with_safety_for_caller(
        &self,
        caller: &CallerContext,
        targets: &[String],
    ) -> Result<(DeactivationResult, Option<String>), ServiceError> {
        self.deactivate_targets(caller, Targets::Lookup(targets))
    }

    /// Deactivate only unambiguous primary Family names selected in the catalog.
    pub fn deactivate_selected_families(
        &self,
        families: &[String],
    ) -> Result<DeactivationResult, ServiceError> {
        self.deactivate_targets(&CallerContext::gui(), Targets::SelectedFamilies(families))
            .map(|(result, _)| result)
    }

    fn deactivate_targets(
        &self,
        caller: &CallerContext,
        targets: Targets<'_>,
    ) -> Result<(DeactivationResult, Option<String>), ServiceError> {
        let summary = summarize_strings(targets.names());
        self.run_audited(
            caller,
            PermissionTier::L1Reversible,
            "deactivate_fonts",
            summary,
            || {
                let resolved = resolve_targets(&self.db, targets)?;
                let safety = if self.effective_agent_policy()?.auto_safety_snapshot {
                    crate::curation_service::maybe_capture_bulk_deactivate_safety_snapshot(
                        &self.db,
                        self.activator.as_ref(),
                        &resolved,
                    )?
                } else {
                    None
                };
                let res = crate::activation::deactivate_fonts(
                    &self.db,
                    self.activator.as_ref(),
                    resolved,
                )?;
                Ok(((res, safety.clone()), safety))
            },
        )
    }

    /// Re-load active non-system HKCU fonts into GDI on startup and reconcile SQLite state.
    pub fn reconcile_startup(&self) -> Result<Vec<PathBuf>, ServiceError> {
        crate::activation::reconcile_startup(&self.db, self.activator.as_ref())
    }

    /// Inspect (or when `dry_run == false`, back up and repair) HKCU font registry anomalies.
    pub fn repair_registry(&self, dry_run: bool) -> Result<RepairRegistryReport, ServiceError> {
        self.repair_registry_for_caller(&CallerContext::gui(), dry_run)
    }

    pub fn repair_registry_for_caller(
        &self,
        caller: &CallerContext,
        dry_run: bool,
    ) -> Result<RepairRegistryReport, ServiceError> {
        if dry_run {
            return crate::activation::repair_registry(
                &self.db,
                self.activator.as_ref(),
                &self.data_root.backups_dir(),
                true,
            );
        }
        self.run_audited(
            caller,
            PermissionTier::L2Dangerous,
            "repair_registry",
            "hkcu_fonts".into(),
            || {
                let report = crate::activation::repair_registry(
                    &self.db,
                    self.activator.as_ref(),
                    &self.data_root.backups_dir(),
                    false,
                )?;
                Ok((report, None))
            },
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
        execute_render_specimen(&self.db, self.data_root.root(), req)
    }

    /// Import one or more files, recursive folders, or `.zip` archives into the active **Library**.
    ///
    /// Validates magic bytes, rejects zip-slip payloads, reports duplicates without overwriting,
    /// NEVER auto-activates imported fonts, and rescans when files were imported.
    pub fn import_fonts(&self, paths: &[PathBuf]) -> Result<ImportFontsResult, ServiceError> {
        self.import_fonts_for_caller(&CallerContext::gui(), paths)
    }

    pub fn import_fonts_for_caller(
        &self,
        caller: &CallerContext,
        paths: &[PathBuf],
    ) -> Result<ImportFontsResult, ServiceError> {
        let summary = summarize_paths(paths);
        self.run_audited(
            caller,
            PermissionTier::L1Reversible,
            "import_fonts",
            summary,
            || Ok((crate::import_service::import_fonts(self, paths)?, None)),
        )
    }

    /// List all configured local **Libraries** and the active selection.
    pub fn list_libraries(&self) -> Result<LibraryListResult, ServiceError> {
        crate::import_service::list_libraries(self)
    }

    /// Add a new local **Library** folder to `config.json`.
    pub fn add_library(&self, name: &str, path: PathBuf) -> Result<LibraryConfig, ServiceError> {
        self.add_library_for_caller(&CallerContext::gui(), name, path)
    }

    pub fn add_library_for_caller(
        &self,
        caller: &CallerContext,
        name: &str,
        path: PathBuf,
    ) -> Result<LibraryConfig, ServiceError> {
        self.run_audited(
            caller,
            PermissionTier::L1Reversible,
            "add_library",
            name.to_owned(),
            || Ok((crate::import_service::add_library(self, name, path)?, None)),
        )
    }

    /// Switch the active **Library** by ID and immediately rescan while keeping `System` and
    /// `User` fonts visible.
    pub fn set_active_library(&self, id: &str) -> Result<SwitchLibraryResult, ServiceError> {
        self.set_active_library_for_caller(&CallerContext::gui(), id)
    }

    pub fn set_active_library_for_caller(
        &self,
        caller: &CallerContext,
        id: &str,
    ) -> Result<SwitchLibraryResult, ServiceError> {
        self.run_audited(
            caller,
            PermissionTier::L1Reversible,
            "set_active_library",
            id.to_owned(),
            || Ok((crate::import_service::set_active_library(self, id)?, None)),
        )
    }

    /// Detach a **Library** from `config.json` without deleting any files on disk.
    pub fn remove_library(&self, id: &str) -> Result<RemoveLibraryResult, ServiceError> {
        self.remove_library_for_caller(&CallerContext::gui(), id)
    }

    pub fn remove_library_for_caller(
        &self,
        caller: &CallerContext,
        id: &str,
    ) -> Result<RemoveLibraryResult, ServiceError> {
        self.run_audited(
            caller,
            PermissionTier::L1Reversible,
            "remove_library",
            id.to_owned(),
            || Ok((crate::import_service::remove_library(self, id)?, None)),
        )
    }

    /// List all items currently in `<data_root>/Trash/`.
    pub fn list_trash(&self) -> Result<Vec<TrashItem>, ServiceError> {
        crate::import_service::list_trash(self)
    }

    /// Move one or more font targets into `<data_root>/Trash/`.
    ///
    /// Strictly refuses `Source::System` and deactivates active faces BEFORE moving files.
    pub fn move_to_trash(&self, targets: &[String]) -> Result<MoveToTrashResult, ServiceError> {
        self.move_to_trash_for_caller(&CallerContext::gui(), targets)
    }

    pub fn move_to_trash_for_caller(
        &self,
        caller: &CallerContext,
        targets: &[String],
    ) -> Result<MoveToTrashResult, ServiceError> {
        self.trash_targets(caller, Targets::Lookup(targets))
    }

    /// Move only unambiguous primary Family names selected in the catalog to Trash.
    pub fn move_selected_families_to_trash(
        &self,
        families: &[String],
    ) -> Result<MoveToTrashResult, ServiceError> {
        self.trash_targets(&CallerContext::gui(), Targets::SelectedFamilies(families))
    }

    fn trash_targets(
        &self,
        caller: &CallerContext,
        targets: Targets<'_>,
    ) -> Result<MoveToTrashResult, ServiceError> {
        let summary = summarize_strings(targets.names());
        self.run_audited(
            caller,
            PermissionTier::L1Reversible,
            "trash_fonts",
            summary,
            || Ok((crate::import_service::move_to_trash(self, targets)?, None)),
        )
    }

    /// Restore one or more **Trash** items by ID (using collision-safe rename when needed)
    /// and re-index the restored files.
    pub fn restore_from_trash(
        &self,
        ids: &[String],
    ) -> Result<RestoreFromTrashResult, ServiceError> {
        self.restore_from_trash_for_caller(&CallerContext::gui(), ids)
    }

    pub fn restore_from_trash_for_caller(
        &self,
        caller: &CallerContext,
        ids: &[String],
    ) -> Result<RestoreFromTrashResult, ServiceError> {
        let summary = summarize_strings(ids);
        self.run_audited(
            caller,
            PermissionTier::L1Reversible,
            "restore_from_trash",
            summary,
            || Ok((crate::import_service::restore_from_trash(self, ids)?, None)),
        )
    }

    /// Permanently delete selected items from `<data_root>/Trash/` and `trash_items`.
    pub fn delete_from_trash_permanently(
        &self,
        ids: &[String],
    ) -> Result<PurgeTrashResult, ServiceError> {
        self.delete_from_trash_permanently_for_caller(&CallerContext::gui(), ids)
    }

    pub fn delete_from_trash_permanently_for_caller(
        &self,
        caller: &CallerContext,
        ids: &[String],
    ) -> Result<PurgeTrashResult, ServiceError> {
        let summary = summarize_strings(ids);
        self.run_audited(
            caller,
            PermissionTier::L2Dangerous,
            "delete_from_trash_permanently",
            summary,
            || {
                Ok((
                    crate::import_service::delete_from_trash_permanently(self, ids)?,
                    None,
                ))
            },
        )
    }

    /// Permanently delete all files from `<data_root>/Trash/` and clear `trash_items`.
    pub fn empty_trash(&self) -> Result<PurgeTrashResult, ServiceError> {
        self.empty_trash_for_caller(&CallerContext::gui())
    }

    pub fn empty_trash_for_caller(
        &self,
        caller: &CallerContext,
    ) -> Result<PurgeTrashResult, ServiceError> {
        self.run_audited(
            caller,
            PermissionTier::L2Dangerous,
            "empty_trash",
            "all_trash".into(),
            || Ok((crate::import_service::empty_trash(self)?, None)),
        )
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
        self.set_curation_for_caller(&CallerContext::gui(), req)
    }

    pub fn set_curation_for_caller(
        &self,
        caller: &CallerContext,
        req: &CurationSetRequest,
    ) -> Result<CurationSetResult, ServiceError> {
        let summary = req
            .family
            .clone()
            .unwrap_or_else(|| "curation_metadata".into());
        self.run_audited(
            caller,
            PermissionTier::L1Reversible,
            "manage_curation",
            summary,
            || {
                Ok((
                    crate::curation_service::apply_curation_set(&self.db, req)?,
                    None,
                ))
            },
        )
    }

    pub fn get_family_curation(&self, family: &str) -> Result<FamilyCuration, ServiceError> {
        self.with_read_db(|db| Ok(db.get_family_curation(family)?))
    }

    pub fn set_favorite(
        &self,
        family: &str,
        favorite: bool,
    ) -> Result<FamilyCuration, ServiceError> {
        self.run_audited(
            &CallerContext::gui(),
            PermissionTier::L1Reversible,
            "manage_curation",
            format!("{family} (favorite={favorite})"),
            || {
                let res = self.with_write_db(|db| Ok(db.set_favorite(family, favorite)?))?;
                Ok((res, None))
            },
        )
    }

    pub fn toggle_favorite(&self, family: &str) -> Result<FamilyCuration, ServiceError> {
        self.run_audited(
            &CallerContext::gui(),
            PermissionTier::L1Reversible,
            "manage_curation",
            format!("{family} (toggle_favorite)"),
            || {
                let res = self.with_write_db(|db| Ok(db.toggle_favorite(family)?))?;
                Ok((res, None))
            },
        )
    }

    pub fn set_rating(&self, family: &str, rating: u8) -> Result<FamilyCuration, ServiceError> {
        self.run_audited(
            &CallerContext::gui(),
            PermissionTier::L1Reversible,
            "manage_curation",
            format!("{family} (rating={rating})"),
            || {
                let res = self.with_write_db(|db| Ok(db.set_rating(family, rating)?))?;
                Ok((res, None))
            },
        )
    }

    pub fn set_note(&self, family: &str, note: &str) -> Result<FamilyCuration, ServiceError> {
        self.run_audited(
            &CallerContext::gui(),
            PermissionTier::L1Reversible,
            "manage_curation",
            format!("{family} (note)"),
            || {
                let res = self.with_write_db(|db| Ok(db.set_note(family, note)?))?;
                Ok((res, None))
            },
        )
    }

    pub fn create_tag(
        &self,
        name: &str,
        color_key: TagColorKey,
    ) -> Result<TagRecord, ServiceError> {
        self.run_audited(
            &CallerContext::gui(),
            PermissionTier::L1Reversible,
            "manage_curation",
            format!("tag:{name}"),
            || {
                let res = self.with_write_db(|db| Ok(db.create_tag(name, color_key)?))?;
                Ok((res, None))
            },
        )
    }

    pub fn update_tag(
        &self,
        name: &str,
        new_name: Option<&str>,
        color_key: Option<TagColorKey>,
    ) -> Result<TagRecord, ServiceError> {
        self.run_audited(
            &CallerContext::gui(),
            PermissionTier::L1Reversible,
            "manage_curation",
            format!("tag:{name}"),
            || {
                let res = self.with_write_db(|db| Ok(db.update_tag(name, new_name, color_key)?))?;
                Ok((res, None))
            },
        )
    }

    pub fn delete_tag(&self, name: &str) -> Result<(), ServiceError> {
        self.delete_tag_for_caller(&CallerContext::gui(), name)
    }

    pub fn delete_tag_for_caller(
        &self,
        caller: &CallerContext,
        name: &str,
    ) -> Result<(), ServiceError> {
        self.run_audited(
            caller,
            PermissionTier::L1Reversible,
            "manage_curation",
            format!("delete tag:{name}"),
            || {
                self.with_write_db(|db| {
                    db.delete_tag(name)?;
                    Ok(())
                })?;
                Ok(((), None))
            },
        )
    }

    pub fn attach_tag(&self, family: &str, tag_name: &str) -> Result<FamilyCuration, ServiceError> {
        self.run_audited(
            &CallerContext::gui(),
            PermissionTier::L1Reversible,
            "manage_curation",
            format!("{family} +tag:{tag_name}"),
            || {
                let res = self.with_write_db(|db| Ok(db.attach_tag(family, tag_name)?))?;
                Ok((res, None))
            },
        )
    }

    pub fn detach_tag(&self, family: &str, tag_name: &str) -> Result<FamilyCuration, ServiceError> {
        self.run_audited(
            &CallerContext::gui(),
            PermissionTier::L1Reversible,
            "manage_curation",
            format!("{family} -tag:{tag_name}"),
            || {
                let res = self.with_write_db(|db| Ok(db.detach_tag(family, tag_name)?))?;
                Ok((res, None))
            },
        )
    }

    pub fn list_tags(&self) -> Result<Vec<TagRecord>, ServiceError> {
        self.with_read_db(|db| Ok(db.list_tags()?))
    }

    pub fn create_collection(
        &self,
        name: &str,
        description: Option<&str>,
    ) -> Result<CollectionRecord, ServiceError> {
        self.create_collection_for_caller(&CallerContext::gui(), name, description)
    }

    pub fn create_collection_for_caller(
        &self,
        caller: &CallerContext,
        name: &str,
        description: Option<&str>,
    ) -> Result<CollectionRecord, ServiceError> {
        self.run_audited(
            caller,
            PermissionTier::L1Reversible,
            "create_collection",
            name.to_owned(),
            || {
                let res = self.with_write_db(|db| Ok(db.create_collection(name, description)?))?;
                Ok((res, None))
            },
        )
    }

    pub fn rename_collection(
        &self,
        name: &str,
        new_name: &str,
    ) -> Result<CollectionRecord, ServiceError> {
        self.rename_collection_for_caller(&CallerContext::gui(), name, new_name)
    }

    pub fn rename_collection_for_caller(
        &self,
        caller: &CallerContext,
        name: &str,
        new_name: &str,
    ) -> Result<CollectionRecord, ServiceError> {
        self.run_audited(
            caller,
            PermissionTier::L1Reversible,
            "rename_collection",
            format!("{name} -> {new_name}"),
            || {
                let res = self.with_write_db(|db| Ok(db.rename_collection(name, new_name)?))?;
                Ok((res, None))
            },
        )
    }

    pub fn delete_collection(&self, name: &str) -> Result<(), ServiceError> {
        self.delete_collection_for_caller(&CallerContext::gui(), name)
    }

    pub fn delete_collection_for_caller(
        &self,
        caller: &CallerContext,
        name: &str,
    ) -> Result<(), ServiceError> {
        self.run_audited(
            caller,
            PermissionTier::L1Reversible,
            "delete_collection",
            name.to_owned(),
            || {
                self.with_write_db(|db| {
                    db.delete_collection(name)?;
                    Ok(())
                })?;
                Ok(((), None))
            },
        )
    }

    pub fn add_to_collection(
        &self,
        collection_name: &str,
        family: &str,
    ) -> Result<CollectionRecord, ServiceError> {
        self.run_audited(
            &CallerContext::gui(),
            PermissionTier::L1Reversible,
            "manage_curation",
            format!("{collection_name} +{family}"),
            || {
                let res =
                    self.with_write_db(|db| Ok(db.add_to_collection(collection_name, family)?))?;
                Ok((res, None))
            },
        )
    }

    pub fn remove_from_collection(
        &self,
        collection_name: &str,
        family: &str,
    ) -> Result<CollectionRecord, ServiceError> {
        self.run_audited(
            &CallerContext::gui(),
            PermissionTier::L1Reversible,
            "manage_curation",
            format!("{collection_name} -{family}"),
            || {
                let res = self
                    .with_write_db(|db| Ok(db.remove_from_collection(collection_name, family)?))?;
                Ok((res, None))
            },
        )
    }

    pub fn list_collections(&self) -> Result<Vec<CollectionRecord>, ServiceError> {
        self.with_read_db(|db| Ok(db.list_collections()?))
    }

    /// Switch to a **Collection** (activate its library faces, deactivate other active library faces,
    /// capturing an automatic Safety snapshot first whenever any active library face will be deactivated).
    pub fn switch_collection(&self, name: &str) -> Result<CollectionApplyResult, ServiceError> {
        self.switch_collection_for_caller(&CallerContext::gui(), name)
    }

    pub fn switch_collection_for_caller(
        &self,
        caller: &CallerContext,
        name: &str,
    ) -> Result<CollectionApplyResult, ServiceError> {
        self.run_audited(
            caller,
            PermissionTier::L1Reversible,
            "switch_collection",
            name.to_owned(),
            || {
                let auto_safety = self.effective_agent_policy()?.auto_safety_snapshot;
                let res = crate::curation_service::apply_collection(
                    &self.db,
                    self.activator.as_ref(),
                    name,
                    SnapshotApplyMode::Switch,
                    auto_safety,
                )?;
                let safety = res.safety_snapshot.clone();
                Ok((res, safety))
            },
        )
    }

    /// Merge a **Collection** (activate its library faces without deactivating other active faces).
    pub fn merge_collection(&self, name: &str) -> Result<CollectionApplyResult, ServiceError> {
        self.merge_collection_for_caller(&CallerContext::gui(), name)
    }

    pub fn merge_collection_for_caller(
        &self,
        caller: &CallerContext,
        name: &str,
    ) -> Result<CollectionApplyResult, ServiceError> {
        self.run_audited(
            caller,
            PermissionTier::L1Reversible,
            "merge_collection",
            name.to_owned(),
            || {
                let auto_safety = self.effective_agent_policy()?.auto_safety_snapshot;
                let res = crate::curation_service::apply_collection(
                    &self.db,
                    self.activator.as_ref(),
                    name,
                    SnapshotApplyMode::Merge,
                    auto_safety,
                )?;
                let safety = res.safety_snapshot.clone();
                Ok((res, safety))
            },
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
        self.take_snapshot_for_caller(&CallerContext::gui(), name, families, description)
    }

    pub fn take_snapshot_for_caller(
        &self,
        caller: &CallerContext,
        name: &str,
        families: Option<&[String]>,
        description: Option<&str>,
    ) -> Result<TakeSnapshotResult, ServiceError> {
        self.snapshot_targets(caller, name, families.map(Targets::Lookup), description)
    }

    /// Save the exact Faces of selected primary Families, refusing ambiguous names.
    pub fn take_selection_snapshot(
        &self,
        name: &str,
        families: &[String],
    ) -> Result<TakeSnapshotResult, ServiceError> {
        self.snapshot_targets(
            &CallerContext::gui(),
            name,
            Some(Targets::SelectedFamilies(families)),
            None,
        )
    }

    fn snapshot_targets(
        &self,
        caller: &CallerContext,
        name: &str,
        families: Option<Targets<'_>>,
        description: Option<&str>,
    ) -> Result<TakeSnapshotResult, ServiceError> {
        let is_overwrite = self.with_read_db(|db| Ok(db.get_snapshot(name).is_ok()))?;
        let tier = if is_overwrite {
            PermissionTier::L2Dangerous
        } else {
            PermissionTier::L1Reversible
        };
        self.run_audited(caller, tier, "take_snapshot", name.to_owned(), || {
            let res = crate::curation_service::take_snapshot(
                &self.db,
                self.activator.as_ref(),
                name,
                families,
                description,
            )?;
            Ok((res, None))
        })
    }

    /// Apply a **Snapshot** in `Switch` or `Merge` mode by exact `FaceId`.
    pub fn apply_snapshot(
        &self,
        name: &str,
        mode: SnapshotApplyMode,
    ) -> Result<ApplySnapshotResult, ServiceError> {
        self.apply_snapshot_for_caller(&CallerContext::gui(), name, mode)
    }

    pub fn apply_snapshot_for_caller(
        &self,
        caller: &CallerContext,
        name: &str,
        mode: SnapshotApplyMode,
    ) -> Result<ApplySnapshotResult, ServiceError> {
        const BULK_SNAPSHOT_DEACTIVATE_THRESHOLD: usize = 5;
        let deactivation_count = crate::curation_service::estimate_snapshot_deactivation_count(
            &self.db,
            self.activator.as_ref(),
            name,
            mode,
        )
        .unwrap_or(0);
        let tier = if mode == SnapshotApplyMode::Switch
            && deactivation_count >= BULK_SNAPSHOT_DEACTIVATE_THRESHOLD
        {
            PermissionTier::L2Dangerous
        } else {
            PermissionTier::L1Reversible
        };
        self.run_audited(
            caller,
            tier,
            "apply_snapshot",
            format!("{name} [{}]", mode.as_str()),
            || {
                let auto_safety = self.effective_agent_policy()?.auto_safety_snapshot;
                let res = crate::curation_service::apply_snapshot(
                    &self.db,
                    self.activator.as_ref(),
                    name,
                    mode,
                    auto_safety,
                )?;
                let safety = res.safety_snapshot.clone();
                Ok((res, safety))
            },
        )
    }

    /// List stored **Snapshots** (`full == false` returns slim summaries without `faces`).
    pub fn list_snapshots(&self, full: bool) -> Result<SnapshotList, ServiceError> {
        crate::curation_service::list_snapshots(&self.db, full)
    }

    /// Delete a **Snapshot** by name.
    pub fn delete_snapshot(&self, name: &str) -> Result<SnapshotSummary, ServiceError> {
        self.delete_snapshot_for_caller(&CallerContext::gui(), name)
    }

    pub fn delete_snapshot_for_caller(
        &self,
        caller: &CallerContext,
        name: &str,
    ) -> Result<SnapshotSummary, ServiceError> {
        self.run_audited(
            caller,
            PermissionTier::L1Reversible,
            "delete_snapshot",
            name.to_owned(),
            || {
                Ok((
                    crate::curation_service::delete_snapshot(&self.db, name)?,
                    None,
                ))
            },
        )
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
        self.import_snapshot_json_for_caller(&CallerContext::gui(), path)
    }

    pub fn import_snapshot_json_for_caller(
        &self,
        caller: &CallerContext,
        path: &Path,
    ) -> Result<TakeSnapshotResult, ServiceError> {
        let label = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("snapshot.json")
            .to_owned();
        self.run_audited(
            caller,
            PermissionTier::L1Reversible,
            "import_snapshot",
            label,
            || {
                Ok((
                    crate::curation_service::import_snapshot_json(&self.db, path)?,
                    None,
                ))
            },
        )
    }
}

fn summarize_strings(items: &[String]) -> String {
    match items.len() {
        0 => "(empty)".into(),
        1..=3 => items.join(", "),
        n => format!("{n} targets ({}, ...)", items[0]),
    }
}

fn summarize_paths(paths: &[PathBuf]) -> String {
    let names: Vec<String> = paths
        .iter()
        .take(3)
        .map(|p| {
            p.file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("path")
                .to_owned()
        })
        .collect();
    match paths.len() {
        0 => "(empty)".into(),
        1..=3 => names.join(", "),
        n => format!("{n} paths ({}, ...)", names[0]),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use font_core::activator::InMemoryFontActivator;
    use font_core::model::{
        AccentPreset, AgentPolicyConfig, AppearanceConfig, BackdropPref, ClientPermission,
        HttpApiConfig, LanguagePref, MAX_PREVIEW_SIZE_PX, SystemConfig, ThemeModePref, UiScalePref,
    };
    use font_core::paths::DataRoot;
    use tempfile::TempDir;

    use super::FontService;

    #[test]
    fn settings_config_persistence_round_trips_across_reopen() {
        let tmp = TempDir::new().unwrap();
        let root = DataRoot::new(tmp.path().join("data"), true);
        let svc = FontService::open_with_activator(
            root.clone(),
            Some(Vec::new()),
            Arc::new(InMemoryFontActivator::new()),
        )
        .unwrap();

        let raw_appearance = AppearanceConfig {
            theme: ThemeModePref::Oled,
            backdrop: BackdropPref::MicaAlt,
            accent_preset: AccentPreset::Emerald,
            reduce_transparency: true,
            preview_text: "测试预览".into(),
            preview_size: 200,
            ui_font_family: Some("   ".into()),
            code_font_family: Some("  JetBrains Mono  ".into()),
            ui_scale: UiScalePref::Large,
        };
        let expected_appearance = AppearanceConfig {
            preview_size: MAX_PREVIEW_SIZE_PX,
            ui_font_family: None,
            code_font_family: Some("JetBrains Mono".into()),
            ..raw_appearance.clone()
        };
        assert_eq!(
            svc.update_appearance(raw_appearance).unwrap(),
            expected_appearance
        );

        assert_eq!(
            svc.update_language(LanguagePref::En).unwrap(),
            LanguagePref::En
        );

        let system = SystemConfig {
            scan_system_fonts: true,
            scan_user_fonts: false,
            single_instance: false,
            close_to_tray: true,
            autostart: true,
        };
        assert_eq!(svc.update_system_config(system.clone()).unwrap(), system);

        // Non-loopback bind_addr and port 0 must be rejected.
        assert!(
            svc.update_http_api_config(HttpApiConfig {
                bind_addr: "0.0.0.0".into(),
                ..HttpApiConfig::default()
            })
            .is_err()
        );
        assert!(
            svc.update_http_api_config(HttpApiConfig {
                port: 0,
                ..HttpApiConfig::default()
            })
            .is_err()
        );

        let http_cfg = HttpApiConfig {
            enabled: true,
            bind_addr: "127.0.0.1".into(),
            port: 17890,
            token: Some("0123456789abcdef".into()),
        };
        assert_eq!(
            svc.update_http_api_config(http_cfg.clone()).unwrap(),
            http_cfg
        );

        let mut policy = AgentPolicyConfig {
            allow_l1_http: true,
            allow_l2: true,
            auto_safety_snapshot: false,
            ..AgentPolicyConfig::default()
        };
        policy.clients.insert(
            "mcp:claude".into(),
            ClientPermission {
                allow_l1: Some(true),
                allow_l2: Some(false),
            },
        );
        svc.set_agent_policy(policy.clone()).unwrap();

        // Re-open FontService from disk and confirm every section persisted intact.
        let reopened = FontService::open_with_activator(
            root,
            Some(Vec::new()),
            Arc::new(InMemoryFontActivator::new()),
        )
        .unwrap();
        let cfg = reopened.config();
        assert_eq!(cfg.appearance, expected_appearance);
        assert_eq!(cfg.language, LanguagePref::En);
        assert_eq!(cfg.system, system);
        assert_eq!(cfg.http_api, http_cfg);
        assert_eq!(cfg.agent_policy, policy);
    }
}
