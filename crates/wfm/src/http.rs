//! Optional local loopback (`127.0.0.1`) Bearer-token HTTP REST API and
//! Streamable HTTP MCP host (`ADR-0004` / `ADR-0005`, Issue #11).
//!
//! - Strictly binds `127.0.0.1:<port>` (NEVER `0.0.0.0`).
//! - Constant-time `Authorization: Bearer <token>` validation on every route.
//! - Propagates optional `x-wfm-client` header into `CallerContext::http(client_name)`
//!   so per-client L1/L2 permissions and `audit_log` tracking are enforced identically.
//! - Writes `<data_root>/api.json` atomically on startup, removes it on shutdown/drop,
//!   and evicts stale-PID discovery files via `read_live_api_discovery`.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use font_core::curation::CurationError;
use font_core::export::ExportError;
use font_core::paths::DataRoot;
use font_core::snapshot::SnapshotError;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use subtle::ConstantTimeEq;
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use crate::mcp::{handle_mcp_jsonrpc, jsonrpc_parse_error};
use crate::policy::{CallerContext, PermissionError};
use crate::service::{FontService, ServiceError};
use crate::tools::{dispatch_tool_with_on_change, tool_registry};

/// Header name carrying an optional Agent client identity (e.g. `mcp:cursor`).
pub const CLIENT_HEADER_NAME: &str = "x-wfm-client";
/// Hard loopback bind host (`127.0.0.1` only).
pub const LOOPBACK_HOST: &str = "127.0.0.1";

/// Runtime discovery metadata written atomically to `<data_root>/api.json` while HTTP is active.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiDiscoveryInfo {
    pub host: String,
    pub port: u16,
    pub token: String,
    pub pid: u32,
    pub started_at: String,
}

/// Generate a 256-bit cryptographically random hex Bearer token (64 lowercase hex chars).
pub fn generate_bearer_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    let mut hex = String::with_capacity(64);
    for b in bytes {
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

/// Validate that a configured bind host is strictly IPv4 loopback (`127.0.0.1`).
pub fn validate_loopback_host(host: &str) -> Result<(), ServiceError> {
    if host.trim() == LOOPBACK_HOST {
        Ok(())
    } else {
        Err(ServiceError::Http(format!(
            "HTTP API must bind strictly to {LOOPBACK_HOST} (refusing non-loopback host '{host}')"
        )))
    }
}

/// Constant-time Bearer token equality check.
pub fn constant_time_token_eq(expected: &str, provided: &str) -> bool {
    let a = expected.as_bytes();
    let b = provided.as_bytes();
    a.len() == b.len() && bool::from(a.ct_eq(b))
}

/// Return `true` if OS process `pid` is currently alive.
pub fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    platform::is_pid_alive(pid)
}

/// Read `<data_root>/api.json` if present AND its owning PID is still alive.
///
/// If `api.json` exists for a dead PID (e.g. after a crash), removes the stale file
/// and returns `None`.
pub fn read_live_api_discovery(data_root: &DataRoot) -> Option<ApiDiscoveryInfo> {
    let path = data_root.api_json_path();
    let raw = fs::read_to_string(&path).ok()?;
    let Ok(info) = serde_json::from_str::<ApiDiscoveryInfo>(&raw) else {
        let _ = fs::remove_file(&path);
        return None;
    };
    if info.host != LOOPBACK_HOST || info.port == 0 || !is_pid_alive(info.pid) {
        let _ = fs::remove_file(&path);
        return None;
    }
    Some(info)
}

fn write_api_discovery_atomic(
    data_root: &DataRoot,
    info: &ApiDiscoveryInfo,
) -> Result<(), ServiceError> {
    fs::create_dir_all(data_root.root()).map_err(|source| ServiceError::Io {
        path: data_root.root().to_path_buf(),
        source,
    })?;
    let path = data_root.api_json_path();
    let tmp = data_root
        .root()
        .join(format!("api.json.tmp.{}", std::process::id()));
    let body = serde_json::to_string_pretty(info)
        .map_err(|e| ServiceError::Http(format!("serialize api.json: {e}")))?;
    fs::write(&tmp, body).map_err(|source| ServiceError::Io {
        path: tmp.clone(),
        source,
    })?;
    fs::rename(&tmp, &path).map_err(|source| ServiceError::Io { path, source })?;
    Ok(())
}

fn cleanup_owned_api_discovery(path: &PathBuf, expected_pid: u32, expected_port: u16) {
    let Ok(raw) = fs::read_to_string(path) else {
        return;
    };
    let should_remove = match serde_json::from_str::<ApiDiscoveryInfo>(&raw) {
        Ok(info) => info.pid == expected_pid && info.port == expected_port,
        Err(_) => true,
    };
    if should_remove {
        let _ = fs::remove_file(path);
    }
}

#[derive(Clone)]
struct HttpAppState {
    service: Arc<FontService>,
    token: Arc<String>,
    on_change: Arc<dyn Fn() + Send + Sync>,
}

/// RAII handle for a running `127.0.0.1` HTTP REST + Streamable HTTP MCP server.
///
/// Dropping this handle triggers graceful shutdown, joins the server thread cleanly,
/// and deletes `<data_root>/api.json`.
pub struct HttpServerHandle {
    addr: SocketAddr,
    discovery: ApiDiscoveryInfo,
    api_json_path: PathBuf,
    shutdown_tx: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl HttpServerHandle {
    /// Start the `127.0.0.1` HTTP API & Streamable HTTP MCP server on `bind_port` (`0` picks an ephemeral port).
    ///
    /// Returns ONLY after `127.0.0.1:<port>` is bound and `<data_root>/api.json` has been written atomically.
    pub fn start(
        service: Arc<FontService>,
        bind_port: u16,
        token: String,
        on_change: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Self, ServiceError> {
        if token.trim().is_empty() {
            return Err(ServiceError::Http(
                "HTTP Bearer token must not be empty".into(),
            ));
        }

        let api_json_path = service.data_root().api_json_path();
        let (ready_tx, ready_rx) =
            mpsc::sync_channel::<Result<(SocketAddr, ApiDiscoveryInfo), ServiceError>>(1);
        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

        let thread = thread::Builder::new()
            .name("wfm-http-server".into())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => {
                        let _ = ready_tx.send(Err(ServiceError::Http(format!(
                            "failed to create Tokio runtime: {e}"
                        ))));
                        return;
                    }
                };

                rt.block_on(async move {
                    let bind_addr = SocketAddr::from((Ipv4Addr::LOCALHOST, bind_port));
                    let listener = match TcpListener::bind(bind_addr).await {
                        Ok(l) => l,
                        Err(e) => {
                            let _ = ready_tx.send(Err(ServiceError::Http(format!(
                                "failed to bind {bind_addr}: {e}"
                            ))));
                            return;
                        }
                    };
                    let local_addr = match listener.local_addr() {
                        Ok(a) => a,
                        Err(e) => {
                            let _ = ready_tx.send(Err(ServiceError::Http(format!(
                                "failed to read local_addr: {e}"
                            ))));
                            return;
                        }
                    };

                    let discovery = ApiDiscoveryInfo {
                        host: LOOPBACK_HOST.into(),
                        port: local_addr.port(),
                        token: token.clone(),
                        pid: std::process::id(),
                        started_at: chrono::Utc::now().to_rfc3339(),
                    };

                    if let Err(err) = write_api_discovery_atomic(service.data_root(), &discovery) {
                        let _ = ready_tx.send(Err(err));
                        return;
                    }

                    let state = HttpAppState {
                        service,
                        token: Arc::new(token),
                        on_change,
                    };
                    let app = build_router(state);

                    let _ = ready_tx.send(Ok((local_addr, discovery)));

                    let _ = axum::serve(listener, app)
                        .with_graceful_shutdown(async move {
                            let _ = shutdown_rx.await;
                        })
                        .await;
                });
            })
            .map_err(|e| ServiceError::Http(format!("failed to spawn HTTP server thread: {e}")))?;

        match ready_rx.recv() {
            Ok(Ok((addr, discovery))) => Ok(Self {
                addr,
                discovery,
                api_json_path,
                shutdown_tx: Some(shutdown_tx),
                thread: Some(thread),
            }),
            Ok(Err(err)) => {
                let _ = thread.join();
                Err(err)
            }
            Err(_) => {
                let _ = thread.join();
                Err(ServiceError::Http(
                    "HTTP server thread exited before becoming ready".into(),
                ))
            }
        }
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    pub fn token(&self) -> &str {
        &self.discovery.token
    }

    pub fn discovery_info(&self) -> &ApiDiscoveryInfo {
        &self.discovery
    }

    /// Gracefully stop the server and remove `api.json` (also invoked on `Drop`).
    pub fn shutdown(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        cleanup_owned_api_discovery(&self.api_json_path, self.discovery.pid, self.discovery.port);
    }
}

impl Drop for HttpServerHandle {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

fn build_router(state: HttpAppState) -> Router {
    Router::new()
        .route("/api/v1/status", get(handle_status))
        .route("/api/v1/tools", get(handle_list_tools))
        .route("/api/v1/tools/{name}", post(handle_generic_tool))
        .route("/api/v1/families", get(handle_list_families))
        .route("/api/v1/faces", get(handle_list_faces))
        .route("/api/v1/families/{name}", get(handle_family_detail))
        .route(
            "/api/v1/curation",
            get(handle_list_curation).post(handle_manage_curation),
        )
        .route(
            "/api/v1/snapshots",
            get(handle_list_snapshots).post(handle_take_snapshot),
        )
        .route(
            "/api/v1/snapshots/{name}/apply",
            post(handle_apply_snapshot),
        )
        .route("/api/v1/snapshots/{name}", delete(handle_delete_snapshot))
        .route("/api/v1/audit-log", get(handle_list_audit_log))
        .route("/api/v1/specimen", post(handle_render_specimen))
        .route("/api/v1/activate", post(handle_activate))
        .route("/api/v1/deactivate", post(handle_deactivate))
        .route("/api/v1/import", post(handle_import))
        .route("/api/v1/trash", post(handle_trash))
        .route("/api/v1/empty-trash", post(handle_empty_trash))
        .route("/api/v1/repair-registry", post(handle_repair_registry))
        .route("/mcp", post(handle_streamable_mcp))
        .with_state(state)
}

fn authenticate(state: &HttpAppState, headers: &HeaderMap) -> Result<CallerContext, Response> {
    let provided = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| {
            raw.strip_prefix("Bearer ")
                .or_else(|| raw.strip_prefix("bearer "))
        });

    let Some(token) = provided else {
        return Err(json_error_response(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "missing or invalid Authorization: Bearer <token> header",
        ));
    };

    if !constant_time_token_eq(state.token.as_str(), token) {
        return Err(json_error_response(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "invalid Bearer token",
        ));
    }

    let client = headers
        .get(CLIENT_HEADER_NAME)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    Ok(CallerContext::http(client))
}

fn parse_optional_json_body(bytes: &Bytes) -> Result<Value, Response> {
    if bytes.is_empty() || bytes.iter().all(|b| b.is_ascii_whitespace()) {
        return Ok(Value::Object(Map::new()));
    }
    serde_json::from_slice::<Value>(bytes).map_err(|e| {
        json_error_response(
            StatusCode::BAD_REQUEST,
            "invalid_json",
            format!("invalid JSON request body: {e}"),
        )
    })
}

fn query_map_to_json(query: HashMap<String, String>) -> Value {
    let mut map = Map::new();
    for (k, v) in query {
        map.insert(k, Value::String(v));
    }
    Value::Object(map)
}

async fn execute_tool_http(
    state: HttpAppState,
    caller: CallerContext,
    tool_name: String,
    args: Value,
) -> Response {
    let result = tokio::task::spawn_blocking(move || {
        let data_root = state.service.data_root().clone();
        dispatch_tool_with_on_change(
            &data_root,
            Some(&state.service),
            &caller,
            &tool_name,
            args,
            Some(state.on_change.as_ref()),
        )
    })
    .await;

    match result {
        Ok(Ok(val)) => (StatusCode::OK, axum::Json(val)).into_response(),
        Ok(Err(err)) => service_error_to_response(err),
        Err(join_err) => json_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            format!("tool task panicked: {join_err}"),
        ),
    }
}

fn service_error_to_response(err: ServiceError) -> Response {
    let status = match &err {
        ServiceError::Permission(PermissionError::PermissionDenied { .. }) => StatusCode::FORBIDDEN,
        ServiceError::Permission(
            PermissionError::ConfirmRequired { .. } | PermissionError::InvalidConfirm { .. },
        ) => StatusCode::BAD_REQUEST,
        ServiceError::InvalidLimit { .. }
        | ServiceError::InvalidArgument(_)
        | ServiceError::InvalidSpecimenArg(_)
        | ServiceError::InvalidQuery(_)
        | ServiceError::InvalidTarget(_) => StatusCode::BAD_REQUEST,
        ServiceError::UnknownTool(_) => StatusCode::NOT_FOUND,
        ServiceError::NotFound(_) | ServiceError::TargetNotFound(_) => StatusCode::NOT_FOUND,
        ServiceError::Snapshot(SnapshotError::NotFound { .. }) => StatusCode::NOT_FOUND,
        ServiceError::Snapshot(SnapshotError::InvalidName(_) | SnapshotError::InvalidFormat(_)) => {
            StatusCode::BAD_REQUEST
        }
        ServiceError::Curation(
            CurationError::TagNotFound(_) | CurationError::CollectionNotFound(_),
        ) => StatusCode::NOT_FOUND,
        ServiceError::Curation(
            CurationError::TagAlreadyExists(_) | CurationError::CollectionAlreadyExists(_),
        ) => StatusCode::CONFLICT,
        ServiceError::Curation(
            CurationError::InvalidFamily(_)
            | CurationError::InvalidRating { .. }
            | CurationError::InvalidTagName(_)
            | CurationError::InvalidTagColor(_)
            | CurationError::InvalidCollectionName(_),
        ) => StatusCode::BAD_REQUEST,
        ServiceError::Export(ExportError::NotFound(_) | ExportError::MissingSourceFile(_)) => {
            StatusCode::NOT_FOUND
        }
        ServiceError::Export(ExportError::InvalidArgument(_)) => StatusCode::BAD_REQUEST,
        ServiceError::SessionRequiresGuiHost | ServiceError::HostAlreadyRunning(_) => {
            StatusCode::CONFLICT
        }
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };

    json_error_response(status, err.code(), err.to_string())
}

fn json_error_response(status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    let body = json!({
        "ok": false,
        "error": {
            "code": code,
            "message": message.into()
        }
    });
    (status, axum::Json(body)).into_response()
}

// ---------------------------------------------------------------------------
// Route handlers
// ---------------------------------------------------------------------------

async fn handle_status(State(state): State<HttpAppState>, headers: HeaderMap) -> Response {
    let caller = match authenticate(&state, &headers) {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    execute_tool_http(state, caller, "status".into(), json!({})).await
}

async fn handle_list_tools(State(state): State<HttpAppState>, headers: HeaderMap) -> Response {
    if let Err(resp) = authenticate(&state, &headers) {
        return resp;
    }
    let tools = tool_registry();
    (StatusCode::OK, axum::Json(json!({ "tools": tools }))).into_response()
}

async fn handle_generic_tool(
    State(state): State<HttpAppState>,
    headers: HeaderMap,
    AxumPath(name): AxumPath<String>,
    body: Bytes,
) -> Response {
    let caller = match authenticate(&state, &headers) {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let args = match parse_optional_json_body(&body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    execute_tool_http(state, caller, name, args).await
}

async fn handle_list_families(
    State(state): State<HttpAppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let caller = match authenticate(&state, &headers) {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    execute_tool_http(
        state,
        caller,
        "list_families".into(),
        query_map_to_json(query),
    )
    .await
}

async fn handle_list_faces(
    State(state): State<HttpAppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let caller = match authenticate(&state, &headers) {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    execute_tool_http(state, caller, "list_faces".into(), query_map_to_json(query)).await
}

async fn handle_family_detail(
    State(state): State<HttpAppState>,
    headers: HeaderMap,
    AxumPath(name): AxumPath<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let caller = match authenticate(&state, &headers) {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let mut map = Map::new();
    for (k, v) in query {
        map.insert(k, Value::String(v));
    }
    map.insert("family".into(), Value::String(name));
    execute_tool_http(
        state,
        caller,
        "get_family_detail".into(),
        Value::Object(map),
    )
    .await
}

async fn handle_list_curation(
    State(state): State<HttpAppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let caller = match authenticate(&state, &headers) {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    execute_tool_http(
        state,
        caller,
        "list_curation".into(),
        query_map_to_json(query),
    )
    .await
}

async fn handle_manage_curation(
    State(state): State<HttpAppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let caller = match authenticate(&state, &headers) {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let args = match parse_optional_json_body(&body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    execute_tool_http(state, caller, "manage_curation".into(), args).await
}

async fn handle_list_snapshots(
    State(state): State<HttpAppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let caller = match authenticate(&state, &headers) {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    execute_tool_http(
        state,
        caller,
        "list_snapshots".into(),
        query_map_to_json(query),
    )
    .await
}

async fn handle_take_snapshot(
    State(state): State<HttpAppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let caller = match authenticate(&state, &headers) {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let args = match parse_optional_json_body(&body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    execute_tool_http(state, caller, "take_snapshot".into(), args).await
}

async fn handle_apply_snapshot(
    State(state): State<HttpAppState>,
    headers: HeaderMap,
    AxumPath(name): AxumPath<String>,
    body: Bytes,
) -> Response {
    let caller = match authenticate(&state, &headers) {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let mut args = match parse_optional_json_body(&body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if let Value::Object(ref mut map) = args {
        map.entry("name".to_owned()).or_insert(Value::String(name));
    }
    execute_tool_http(state, caller, "apply_snapshot".into(), args).await
}

async fn handle_delete_snapshot(
    State(state): State<HttpAppState>,
    headers: HeaderMap,
    AxumPath(name): AxumPath<String>,
) -> Response {
    let caller = match authenticate(&state, &headers) {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    execute_tool_http(
        state,
        caller,
        "delete_snapshot".into(),
        json!({ "name": name }),
    )
    .await
}

async fn handle_list_audit_log(
    State(state): State<HttpAppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let caller = match authenticate(&state, &headers) {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    execute_tool_http(
        state,
        caller,
        "list_audit_log".into(),
        query_map_to_json(query),
    )
    .await
}

async fn handle_render_specimen(
    State(state): State<HttpAppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let caller = match authenticate(&state, &headers) {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let args = match parse_optional_json_body(&body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    execute_tool_http(state, caller, "render_specimen".into(), args).await
}

async fn handle_activate(
    State(state): State<HttpAppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let caller = match authenticate(&state, &headers) {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let args = match parse_optional_json_body(&body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    execute_tool_http(state, caller, "activate_fonts".into(), args).await
}

async fn handle_deactivate(
    State(state): State<HttpAppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let caller = match authenticate(&state, &headers) {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let args = match parse_optional_json_body(&body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    execute_tool_http(state, caller, "deactivate_fonts".into(), args).await
}

async fn handle_import(
    State(state): State<HttpAppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let caller = match authenticate(&state, &headers) {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let args = match parse_optional_json_body(&body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    execute_tool_http(state, caller, "import_fonts".into(), args).await
}

async fn handle_trash(
    State(state): State<HttpAppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let caller = match authenticate(&state, &headers) {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let args = match parse_optional_json_body(&body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    execute_tool_http(state, caller, "trash_fonts".into(), args).await
}

async fn handle_empty_trash(
    State(state): State<HttpAppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let caller = match authenticate(&state, &headers) {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let args = match parse_optional_json_body(&body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    execute_tool_http(state, caller, "empty_trash".into(), args).await
}

async fn handle_repair_registry(
    State(state): State<HttpAppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let caller = match authenticate(&state, &headers) {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let args = match parse_optional_json_body(&body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    execute_tool_http(state, caller, "repair_registry".into(), args).await
}

async fn handle_streamable_mcp(
    State(state): State<HttpAppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let caller = match authenticate(&state, &headers) {
        Ok(c) => c,
        Err(resp) => return resp,
    };

    let req: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                axum::Json(jsonrpc_parse_error(&e.to_string())),
            )
                .into_response();
        }
    };

    let res = tokio::task::spawn_blocking(move || {
        let data_root = state.service.data_root().clone();
        handle_mcp_jsonrpc(
            &req,
            &data_root,
            Some(&state.service),
            &caller,
            Some(state.on_change.as_ref()),
        )
    })
    .await;

    match res {
        Ok(Some(resp)) => (StatusCode::OK, axum::Json(resp)).into_response(),
        Ok(None) => StatusCode::ACCEPTED.into_response(),
        Err(join_err) => json_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            format!("MCP task panicked: {join_err}"),
        ),
    }
}

#[cfg(windows)]
mod platform {
    use windows::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, STILL_ACTIVE};
    use windows::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    pub(super) fn is_pid_alive(pid: u32) -> bool {
        match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
            Ok(handle) => {
                let mut exit_code: u32 = 0;
                let ok = unsafe { GetExitCodeProcess(handle, &mut exit_code) }.is_ok();
                unsafe {
                    let _ = CloseHandle(handle);
                }
                ok && exit_code == STILL_ACTIVE.0 as u32
            }
            Err(err) => err.code() == ERROR_ACCESS_DENIED.to_hresult(),
        }
    }
}

#[cfg(not(windows))]
mod platform {
    pub(super) fn is_pid_alive(pid: u32) -> bool {
        pid == std::process::id()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        constant_time_token_eq, generate_bearer_token, is_pid_alive, validate_loopback_host,
    };

    #[test]
    fn token_generation_and_loopback_validation_work() {
        let t1 = generate_bearer_token();
        let t2 = generate_bearer_token();
        assert_eq!(t1.len(), 64);
        assert_ne!(t1, t2);
        assert!(t1.chars().all(|c| c.is_ascii_hexdigit()));
        assert!(constant_time_token_eq(&t1, &t1));
        assert!(!constant_time_token_eq(&t1, &t2));
        assert!(!constant_time_token_eq(&t1, "short"));

        assert!(validate_loopback_host("127.0.0.1").is_ok());
        assert!(validate_loopback_host("0.0.0.0").is_err());
        assert!(validate_loopback_host("::").is_err());
        assert!(validate_loopback_host("192.168.1.10").is_err());

        assert!(is_pid_alive(std::process::id()));
        assert!(!is_pid_alive(0));
        assert!(!is_pid_alive(999_999));
    }
}
