//! Unified Windows Font Manager service library (`ADR-0005`).

pub mod activation;
pub mod curation_service;
pub mod detail_service;
pub mod http;
pub mod import_service;
pub mod ipc;
pub mod mcp;
pub mod params;
pub mod policy;
pub mod query_service;
pub mod service;
pub mod specimen;
pub mod tools;
pub mod watcher;

pub use curation_service::{CurationSetRequest, CurationSetResult};
pub use http::{
    ApiDiscoveryInfo, CLIENT_HEADER_NAME, HttpServerHandle, LOOPBACK_HOST, generate_bearer_token,
    is_pid_alive, read_live_api_discovery, validate_loopback_host,
};
pub use import_service::{
    ImportFontsResult, LibraryListResult, RemoveLibraryResult, SwitchLibraryResult,
};
pub use ipc::{
    FileLockGuard, IpcAction, IpcClient, IpcRequest, IpcResponse, IpcServer, IpcServerHandle,
    execute_or_forward_at, unpack_ipc_response,
};
pub use mcp::{
    DEFAULT_MCP_PROTOCOL_VERSION, ENV_CLIENT_NAME, generate_mcp_client_config, handle_mcp_jsonrpc,
    run_stdio_mcp, run_stdio_mcp_with_io,
};
pub use params::{
    parse_lenient_bool, parse_lenient_f32, parse_lenient_u8, parse_lenient_u32,
    parse_lenient_usize, parse_strict_confirm, parse_strict_confirm_for_action,
};
pub use policy::{
    CallerChannel, CallerContext, PermissionError, PermissionTier, StrictConfirm, check_permission,
};
pub use query_service::{DesktopSnapshot, QueryArgs, QueryPage};
pub use service::{
    DEFAULT_LIMIT, FontService, MAX_LIMIT, PageParams, ServiceError, pipe_name_for_root,
};
pub use specimen::{RenderSpecimenRequest, RenderSpecimenResult};
pub use tools::{TOOL_NAMES, ToolSpec, dispatch_tool, dispatch_tool_with_on_change, tool_registry};
pub use watcher::{
    DEFAULT_WATCH_DEBOUNCE, LibraryWatchManager, LibraryWatcher, WatchEventBatch, WatcherError,
};
