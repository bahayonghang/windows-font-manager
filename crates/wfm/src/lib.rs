//! Unified Windows Font Manager service library (`ADR-0005`).

pub mod activation;
pub mod curation_service;
pub mod detail_service;
pub mod import_service;
pub mod ipc;
pub mod policy;
pub mod query_service;
pub mod service;
pub mod specimen;
pub mod watcher;

pub use curation_service::{CurationSetRequest, CurationSetResult};
pub use import_service::{
    ImportFontsResult, LibraryListResult, RemoveLibraryResult, SwitchLibraryResult,
};
pub use ipc::{
    FileLockGuard, IpcAction, IpcClient, IpcRequest, IpcResponse, IpcServer, IpcServerHandle,
    execute_or_forward_at, unpack_ipc_response,
};
pub use policy::{
    CallerChannel, CallerContext, PermissionError, PermissionTier, StrictConfirm, check_permission,
};
pub use query_service::{QueryArgs, QueryPage};
pub use service::{
    DEFAULT_LIMIT, FontService, MAX_LIMIT, PageParams, ServiceError, pipe_name_for_root,
};
pub use specimen::{RenderSpecimenRequest, RenderSpecimenResult};
pub use watcher::{
    DEFAULT_WATCH_DEBOUNCE, LibraryWatchManager, LibraryWatcher, WatchEventBatch, WatcherError,
};
