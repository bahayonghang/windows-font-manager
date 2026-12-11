//! Named Pipe single-writer control plane and cross-process OS file-lock fallback (`ADR-0005` / Issue #10).
//!
//! - When an active host (the GPUI desktop app or a hosted `FontService` server) owns the
//!   deterministic data-root-scoped Named Pipe `\\.\pipe\wfm-<16hex>`, headless callers
//!   forward mutating requests as line-delimited JSON and the host invokes `on_change`
//!   immediately after every successful mutation.
//! - When no host is listening:
//!   - Headless **Session activation** (`ActivationMode::Session`) is rejected with
//!     [`ServiceError::SessionRequiresGuiHost`] (`code = "session_requires_gui_host"`)
//!     without invoking `AddFontResourceW`.
//!   - All other operations acquire an exclusive cross-process OS file lock on
//!     `<data_root>/.wfm.lock` (Win32 `LockFileEx(LOCKFILE_EXCLUSIVE_LOCK)` with RAII
//!     unlock on `Drop`) and execute directly against `FontService`.

use std::fs::{self, File, OpenOptions};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};

use font_core::activator::ActivationMode;
use font_core::model::LicenseVerdict;
use font_core::paths::DataRoot;
use font_core::snapshot::SnapshotApplyMode;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::curation_service::CurationSetRequest;
use crate::policy::{CallerContext, PermissionTier};
use crate::service::{FontService, ServiceError, pipe_name_for_root};

/// Maximum single line-delimited JSON frame accepted over the Named Pipe (4 MiB).
const MAX_IPC_FRAME_BYTES: usize = 4 * 1024 * 1024;
/// Wait timeout (ms) when probing a busy Named Pipe before retrying.
const PIPE_WAIT_TIMEOUT_MS: u32 = 150;
/// Total probe deadline (ms) when retrying `ERROR_PIPE_BUSY`.
const PIPE_CONNECT_DEADLINE_MS: u64 = 500;

static NEXT_REQ_ID: AtomicU64 = AtomicU64::new(1);

/// Generate a unique monotonic request ID for [`IpcRequest`].
pub fn next_request_id() -> String {
    let n = NEXT_REQ_ID.fetch_add(1, Ordering::Relaxed);
    format!("req-{}-{n}", std::process::id())
}

/// All operations routable over the Named Pipe single-writer control plane.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IpcAction {
    Ping,
    WakeWindow,
    Scan,
    SetLicenseOverride {
        family: String,
        verdict: Option<LicenseVerdict>,
        reason: Option<String>,
    },
    ActivateFonts {
        targets: Vec<String>,
        mode: ActivationMode,
    },
    DeactivateFonts {
        targets: Vec<String>,
    },
    RepairRegistry {
        dry_run: bool,
    },
    ImportFonts {
        paths: Vec<PathBuf>,
    },
    AddLibrary {
        name: String,
        path: PathBuf,
    },
    SetActiveLibrary {
        id: String,
    },
    RemoveLibrary {
        id: String,
    },
    MoveToTrash {
        targets: Vec<String>,
    },
    RestoreFromTrash {
        ids: Vec<String>,
    },
    DeleteFromTrashPermanently {
        ids: Vec<String>,
    },
    EmptyTrash,
    SetCuration {
        request: CurationSetRequest,
    },
    DeleteTag {
        name: String,
    },
    CreateCollection {
        name: String,
        description: Option<String>,
    },
    RenameCollection {
        name: String,
        new_name: String,
    },
    DeleteCollection {
        name: String,
    },
    SwitchCollection {
        name: String,
    },
    MergeCollection {
        name: String,
    },
    TakeSnapshot {
        name: String,
        families: Option<Vec<String>>,
        description: Option<String>,
    },
    ApplySnapshot {
        name: String,
        mode: SnapshotApplyMode,
    },
    DeleteSnapshot {
        name: String,
    },
    ImportSnapshotJson {
        path: PathBuf,
    },
}

impl IpcAction {
    /// Stable snake_case action identifier used in audit log records.
    pub fn action_name(&self) -> &'static str {
        match self {
            Self::Ping => "ping",
            Self::WakeWindow => "wake_window",
            Self::Scan => "scan",
            Self::SetLicenseOverride { .. } => "set_license_override",
            Self::ActivateFonts { .. } => "activate_fonts",
            Self::DeactivateFonts { .. } => "deactivate_fonts",
            Self::RepairRegistry { .. } => "repair_registry",
            Self::ImportFonts { .. } => "import_fonts",
            Self::AddLibrary { .. } => "add_library",
            Self::SetActiveLibrary { .. } => "set_active_library",
            Self::RemoveLibrary { .. } => "remove_library",
            Self::MoveToTrash { .. } => "trash_fonts",
            Self::RestoreFromTrash { .. } => "restore_from_trash",
            Self::DeleteFromTrashPermanently { .. } => "delete_from_trash_permanently",
            Self::EmptyTrash => "empty_trash",
            Self::SetCuration { .. } => "manage_curation",
            Self::DeleteTag { .. } => "delete_tag",
            Self::CreateCollection { .. } => "create_collection",
            Self::RenameCollection { .. } => "rename_collection",
            Self::DeleteCollection { .. } => "delete_collection",
            Self::SwitchCollection { .. } => "switch_collection",
            Self::MergeCollection { .. } => "merge_collection",
            Self::TakeSnapshot { .. } => "take_snapshot",
            Self::ApplySnapshot { .. } => "apply_snapshot",
            Self::DeleteSnapshot { .. } => "delete_snapshot",
            Self::ImportSnapshotJson { .. } => "import_snapshot",
        }
    }

    /// Whether this action mutates persistent or activation state and should trigger `on_change`.
    pub fn is_mutating(&self) -> bool {
        !matches!(
            self,
            Self::Ping | Self::WakeWindow | Self::RepairRegistry { dry_run: true }
        )
    }

    /// Whether this action requests a session-only GDI activation (`ActivationMode::Session`).
    pub fn is_session_activation(&self) -> bool {
        matches!(
            self,
            Self::ActivateFonts {
                mode: ActivationMode::Session,
                ..
            }
        )
    }

    /// Required permission tier for this action.
    pub fn permission_tier(&self) -> PermissionTier {
        match self {
            Self::Ping | Self::WakeWindow | Self::Scan | Self::RepairRegistry { dry_run: true } => {
                PermissionTier::L0ReadOnly
            }
            Self::EmptyTrash
            | Self::DeleteFromTrashPermanently { .. }
            | Self::RepairRegistry { dry_run: false } => PermissionTier::L2Dangerous,
            _ => PermissionTier::L1Reversible,
        }
    }
}

/// Line-delimited JSON request frame sent from an [`IpcClient`] to an [`IpcServer`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcRequest {
    pub id: String,
    pub caller: CallerContext,
    pub action: IpcAction,
}

impl IpcRequest {
    pub fn new(caller: CallerContext, action: IpcAction) -> Self {
        Self {
            id: next_request_id(),
            caller,
            action,
        }
    }
}

/// Line-delimited JSON response frame returned by [`IpcServer`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcResponse {
    pub id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
}

impl IpcResponse {
    pub fn success(id: String, data: Value) -> Self {
        Self {
            id,
            ok: true,
            data: Some(data),
            error_code: None,
            error_message: None,
        }
    }

    pub fn failure(id: String, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            id,
            ok: false,
            data: None,
            error_code: Some(code.into()),
            error_message: Some(message.into()),
        }
    }
}

/// RAII handle for a running Named Pipe [`IpcServer`].
///
/// Dropping this handle signals shutdown, wakes the blocking `ConnectNamedPipe` call
/// with a dummy self-connect, and joins the listener thread cleanly without hanging.
pub struct IpcServerHandle {
    pipe_name: String,
    shutdown: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl IpcServerHandle {
    /// Return the full Win32 Named Pipe path (`\\.\pipe\wfm-<16hex>`).
    pub fn pipe_name(&self) -> &str {
        &self.pipe_name
    }

    /// Stop the server explicitly (also invoked automatically on `Drop`).
    pub fn shutdown(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        if self.shutdown.swap(true, Ordering::SeqCst) {
            // Already signalled; still ensure thread is joined if present.
        } else {
            platform::wake_pipe_server(&self.pipe_name);
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for IpcServerHandle {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

/// Single-writer Named Pipe server hosted by the desktop GUI (or a long-running service host).
pub struct IpcServer;

impl IpcServer {
    /// Start listening on `pipe_name_for_root(service.data_root())`.
    ///
    /// Returns ONLY after the initial Named Pipe instance has been created and is ready
    /// to accept client connections.
    pub fn start(
        service: Arc<FontService>,
        on_change: Arc<dyn Fn() + Send + Sync>,
        on_wake: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Result<IpcServerHandle, ServiceError> {
        let pipe_name = pipe_name_for_root(service.data_root());
        let shutdown = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), ServiceError>>(1);

        let thread_pipe = pipe_name.clone();
        let thread_shutdown = Arc::clone(&shutdown);

        let handle = thread::Builder::new()
            .name("wfm-ipc-server".into())
            .spawn(move || {
                platform::run_server_loop(
                    &thread_pipe,
                    service,
                    on_change,
                    on_wake,
                    thread_shutdown,
                    ready_tx,
                );
            })
            .map_err(|e| ServiceError::Ipc(format!("failed to spawn IPC server thread: {e}")))?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(IpcServerHandle {
                pipe_name,
                shutdown,
                thread: Some(handle),
            }),
            Ok(Err(err)) => {
                let _ = handle.join();
                Err(err)
            }
            Err(_) => {
                let _ = handle.join();
                Err(ServiceError::Ipc(
                    "IPC server thread exited before becoming ready".into(),
                ))
            }
        }
    }
}

/// Client for probing and forwarding requests to an active [`IpcServer`].
pub struct IpcClient;

impl IpcClient {
    /// Probe the data-root Named Pipe and forward `request` if an active host is listening.
    ///
    /// Returns `Ok(None)` immediately when no active host owns the pipe.
    pub fn send(
        data_root: &DataRoot,
        request: &IpcRequest,
    ) -> Result<Option<IpcResponse>, ServiceError> {
        let pipe_name = pipe_name_for_root(data_root);
        platform::send_pipe_request(&pipe_name, request)
    }

    /// Convenience probe returning `true` if a live host answers [`IpcAction::Ping`].
    pub fn ping(data_root: &DataRoot) -> bool {
        let req = IpcRequest::new(CallerContext::cli(), IpcAction::Ping);
        matches!(Self::send(data_root, &req), Ok(Some(resp)) if resp.ok)
    }

    /// Send [`IpcAction::WakeWindow`] to an active host (used by single-instance launch).
    pub fn wake_window(data_root: &DataRoot) -> Result<bool, ServiceError> {
        let req = IpcRequest::new(CallerContext::cli(), IpcAction::WakeWindow);
        Ok(matches!(Self::send(data_root, &req)?, Some(resp) if resp.ok))
    }
}

/// Exclusive cross-process OS file lock on `<data_root>/.wfm.lock`.
///
/// Automatically unlocks and closes the lock file when dropped.
pub struct FileLockGuard {
    _file: File,
    #[cfg(windows)]
    raw_handle: isize,
}

impl FileLockGuard {
    /// Acquire an exclusive blocking OS lock on `<data_root>/.wfm.lock`.
    pub fn acquire(data_root: &DataRoot) -> Result<Self, ServiceError> {
        fs::create_dir_all(data_root.root()).map_err(|source| ServiceError::Io {
            path: data_root.root().to_path_buf(),
            source,
        })?;
        let lock_path = data_root.root().join(".wfm.lock");
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|source| ServiceError::Io {
                path: lock_path.clone(),
                source,
            })?;
        platform::lock_file_exclusive(file, &lock_path)
    }
}

#[cfg(windows)]
impl Drop for FileLockGuard {
    fn drop(&mut self) {
        platform::unlock_file_exclusive(self.raw_handle);
    }
}

/// Convert an [`IpcResponse`] into `Result<Value, ServiceError>`.
pub fn unpack_ipc_response(resp: IpcResponse) -> Result<Value, ServiceError> {
    if resp.ok {
        Ok(resp.data.unwrap_or(Value::Null))
    } else {
        Err(ServiceError::Remote {
            code: resp.error_code.unwrap_or_else(|| "ipc_error".into()),
            message: resp
                .error_message
                .unwrap_or_else(|| "remote host returned an error".into()),
        })
    }
}

/// Execute `action` via an active Named Pipe host if one is running; otherwise fall back
/// to exclusive file-locked direct execution against `data_root`.
///
/// Headless **Session activation** (`ActivationMode::Session`) is rejected with
/// [`ServiceError::SessionRequiresGuiHost`] whenever no GUI/IPC host is listening.
pub fn execute_or_forward_at(
    data_root: &DataRoot,
    caller: &CallerContext,
    action: IpcAction,
) -> Result<Value, ServiceError> {
    let request = IpcRequest::new(caller.clone(), action.clone());
    if let Some(resp) = IpcClient::send(data_root, &request)? {
        return unpack_ipc_response(resp);
    }

    let _lock = FileLockGuard::acquire(data_root)?;
    let service = FontService::open_with_activator(
        data_root.clone(),
        None,
        Arc::new(win_fonts::WinFontsActivator::new()),
    )?;

    if action.is_session_activation() {
        return Err(service.reject_headless_session_activation(caller, &action));
    }

    service.execute_ipc_action(caller, action)
}

#[cfg(windows)]
mod platform {
    use std::ffi::OsStr;
    use std::fs::File;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::SyncSender;
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{
        CloseHandle, ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY,
        ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACE_REVISION, ACL, AddAccessAllowedAce, GetLengthSid,
        GetTokenInformation, InitializeAcl, InitializeSecurityDescriptor, PSECURITY_DESCRIPTOR,
        SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR, SetSecurityDescriptorDacl, TOKEN_QUERY,
        TOKEN_USER, TokenUser,
    };
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ALL_ACCESS, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_FIRST_PIPE_INSTANCE,
        FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_NONE, FlushFileBuffers, LOCKFILE_EXCLUSIVE_LOCK,
        LockFileEx, OPEN_EXISTING, PIPE_ACCESS_DUPLEX, ReadFile, UnlockFileEx, WriteFile,
    };
    use windows::Win32::System::IO::OVERLAPPED;
    use windows::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
        PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
        WaitNamedPipeW,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows::core::PCWSTR;

    use super::{
        FileLockGuard, IpcAction, IpcRequest, IpcResponse, MAX_IPC_FRAME_BYTES,
        PIPE_CONNECT_DEADLINE_MS, PIPE_WAIT_TIMEOUT_MS,
    };
    use crate::policy::CallerChannel;
    use crate::service::{FontService, ServiceError};

    fn to_wide_null(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    struct CurrentUserDacl {
        sd: SECURITY_DESCRIPTOR,
        _acl_buf: Vec<u32>,
    }

    impl CurrentUserDacl {
        fn build() -> Result<Self, ServiceError> {
            const ACL_REVISION_NUM: u32 = 2;
            const SECURITY_DESCRIPTOR_REVISION_NUM: u32 = 1;

            let mut token = HANDLE::default();
            unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }
                .map_err(|e| ServiceError::Ipc(format!("OpenProcessToken failed: {e}")))?;

            let mut needed: u32 = 0;
            let _ = unsafe { GetTokenInformation(token, TokenUser, None, 0, &mut needed) };
            if needed == 0 {
                unsafe {
                    let _ = CloseHandle(token);
                }
                return Err(ServiceError::Ipc(
                    "GetTokenInformation(TokenUser) returned zero length".into(),
                ));
            }
            let mut token_buf = vec![0u8; needed as usize];
            let res = unsafe {
                GetTokenInformation(
                    token,
                    TokenUser,
                    Some(token_buf.as_mut_ptr().cast()),
                    needed,
                    &mut needed,
                )
            };
            unsafe {
                let _ = CloseHandle(token);
            }
            res.map_err(|e| ServiceError::Ipc(format!("GetTokenInformation failed: {e}")))?;

            let token_user = unsafe { &*(token_buf.as_ptr().cast::<TOKEN_USER>()) };
            let user_sid = token_user.User.Sid;
            let sid_len = unsafe { GetLengthSid(user_sid) } as usize;
            let raw_acl_bytes =
                std::mem::size_of::<ACL>() + std::mem::size_of::<ACCESS_ALLOWED_ACE>() + sid_len;
            let acl_u32_len = raw_acl_bytes.div_ceil(4);
            let acl_byte_len = (acl_u32_len * 4) as u32;
            let mut acl_buf = vec![0u32; acl_u32_len];
            let acl_ptr = acl_buf.as_mut_ptr().cast::<ACL>();

            unsafe { InitializeAcl(acl_ptr, acl_byte_len, ACE_REVISION(ACL_REVISION_NUM)) }
                .map_err(|e| ServiceError::Ipc(format!("InitializeAcl failed: {e}")))?;
            unsafe {
                AddAccessAllowedAce(
                    acl_ptr,
                    ACE_REVISION(ACL_REVISION_NUM),
                    FILE_ALL_ACCESS.0,
                    user_sid,
                )
            }
            .map_err(|e| ServiceError::Ipc(format!("AddAccessAllowedAce failed: {e}")))?;

            let mut sd = SECURITY_DESCRIPTOR::default();
            let psd = PSECURITY_DESCRIPTOR((&mut sd as *mut SECURITY_DESCRIPTOR).cast());
            unsafe { InitializeSecurityDescriptor(psd, SECURITY_DESCRIPTOR_REVISION_NUM) }
                .map_err(|e| {
                    ServiceError::Ipc(format!("InitializeSecurityDescriptor failed: {e}"))
                })?;
            unsafe { SetSecurityDescriptorDacl(psd, true, Some(acl_ptr), false) }
                .map_err(|e| ServiceError::Ipc(format!("SetSecurityDescriptorDacl failed: {e}")))?;

            Ok(Self {
                sd,
                _acl_buf: acl_buf,
            })
        }

        fn as_security_attributes(&mut self) -> SECURITY_ATTRIBUTES {
            SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: (&mut self.sd as *mut SECURITY_DESCRIPTOR).cast(),
                bInheritHandle: false.into(),
            }
        }
    }

    fn create_pipe_instance(pipe_name: &str, first_instance: bool) -> Result<HANDLE, ServiceError> {
        let wide = to_wide_null(pipe_name);
        let mut dacl = CurrentUserDacl::build()?;
        let sa = dacl.as_security_attributes();
        let open_mode = if first_instance {
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE
        } else {
            PIPE_ACCESS_DUPLEX | FILE_FLAGS_AND_ATTRIBUTES(0)
        };
        let handle = unsafe {
            CreateNamedPipeW(
                PCWSTR(wide.as_ptr()),
                open_mode,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                64 * 1024,
                64 * 1024,
                0,
                Some(&sa),
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle.is_invalid() {
            let err = std::io::Error::last_os_error();
            return Err(ServiceError::Ipc(format!(
                "CreateNamedPipeW({pipe_name}) failed: {err}"
            )));
        }
        Ok(handle)
    }

    pub(super) fn run_server_loop(
        pipe_name: &str,
        service: Arc<FontService>,
        on_change: Arc<dyn Fn() + Send + Sync>,
        on_wake: Option<Arc<dyn Fn() + Send + Sync>>,
        shutdown: Arc<AtomicBool>,
        ready_tx: SyncSender<Result<(), ServiceError>>,
    ) {
        let mut current_pipe = match create_pipe_instance(pipe_name, true) {
            Ok(h) => {
                let _ = ready_tx.send(Ok(()));
                h
            }
            Err(err) => {
                let _ = ready_tx.send(Err(err));
                return;
            }
        };

        loop {
            if shutdown.load(Ordering::Acquire) {
                unsafe {
                    let _ = CloseHandle(current_pipe);
                }
                break;
            }

            let connect_res = unsafe { ConnectNamedPipe(current_pipe, None) };
            let connected = match connect_res {
                Ok(()) => true,
                Err(err) => err.code() == ERROR_PIPE_CONNECTED.to_hresult(),
            };

            if shutdown.load(Ordering::Acquire) {
                unsafe {
                    let _ = DisconnectNamedPipe(current_pipe);
                    let _ = CloseHandle(current_pipe);
                }
                break;
            }

            if !connected {
                unsafe {
                    let _ = CloseHandle(current_pipe);
                }
                match create_pipe_instance(pipe_name, false) {
                    Ok(h) => {
                        current_pipe = h;
                        continue;
                    }
                    Err(_) => break,
                }
            }

            // Immediately prepare the next pipe instance BEFORE serving the connected client
            // so concurrent clients see ERROR_PIPE_BUSY instead of ERROR_FILE_NOT_FOUND.
            let next_pipe = if shutdown.load(Ordering::Acquire) {
                None
            } else {
                create_pipe_instance(pipe_name, false).ok()
            };

            handle_connected_client(current_pipe, &service, &on_change, on_wake.as_deref());

            unsafe {
                let _ = FlushFileBuffers(current_pipe);
                let _ = DisconnectNamedPipe(current_pipe);
                let _ = CloseHandle(current_pipe);
            }

            if shutdown.load(Ordering::Acquire) {
                if let Some(h) = next_pipe {
                    unsafe {
                        let _ = CloseHandle(h);
                    }
                }
                break;
            }

            match next_pipe {
                Some(h) => current_pipe = h,
                None => match create_pipe_instance(pipe_name, false) {
                    Ok(h) => current_pipe = h,
                    Err(_) => break,
                },
            }
        }
    }

    fn handle_connected_client(
        pipe: HANDLE,
        service: &FontService,
        on_change: &Arc<dyn Fn() + Send + Sync>,
        on_wake: Option<&(dyn Fn() + Send + Sync)>,
    ) {
        let Ok(line) = read_line_from_handle(pipe) else {
            return;
        };
        if line.trim().is_empty() {
            return;
        }

        let response = match serde_json::from_str::<IpcRequest>(&line) {
            Ok(req) => {
                let id = req.id;
                let was_mutating = req.action.is_mutating();
                match req.action {
                    IpcAction::Ping => IpcResponse::success(
                        id,
                        serde_json::json!({
                            "pong": true,
                            "pid": std::process::id(),
                        }),
                    ),
                    IpcAction::WakeWindow => {
                        if let Some(cb) = on_wake {
                            cb();
                        }
                        IpcResponse::success(id, serde_json::json!({ "woken": true }))
                    }
                    other => {
                        // Never trust an external wire client claiming `CallerChannel::Gui`.
                        let mut effective_caller = req.caller;
                        if effective_caller.channel == CallerChannel::Gui {
                            effective_caller.channel = CallerChannel::NamedPipe;
                        }
                        match service.execute_ipc_action(&effective_caller, other) {
                            Ok(data) => {
                                if was_mutating {
                                    on_change();
                                }
                                IpcResponse::success(id, data)
                            }
                            Err(err) => IpcResponse::failure(id, err.code(), err.to_string()),
                        }
                    }
                }
            }
            Err(err) => IpcResponse::failure(
                String::new(),
                "invalid_ipc_request",
                format!("malformed IPC request JSON: {err}"),
            ),
        };

        if let Ok(mut payload) = serde_json::to_vec(&response) {
            payload.push(b'\n');
            let _ = write_all_to_handle(pipe, &payload);
        }
    }

    pub(super) fn wake_pipe_server(pipe_name: &str) {
        let wide = to_wide_null(pipe_name);
        let _ = unsafe { WaitNamedPipeW(PCWSTR(wide.as_ptr()), 50) };
        if let Ok(handle) = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        } {
            unsafe {
                let _ = CloseHandle(handle);
            }
        }
    }

    pub(super) fn send_pipe_request(
        pipe_name: &str,
        request: &IpcRequest,
    ) -> Result<Option<IpcResponse>, ServiceError> {
        let wide = to_wide_null(pipe_name);
        let deadline = Instant::now() + Duration::from_millis(PIPE_CONNECT_DEADLINE_MS);

        let handle = loop {
            match unsafe {
                CreateFileW(
                    PCWSTR(wide.as_ptr()),
                    GENERIC_READ.0 | GENERIC_WRITE.0,
                    FILE_SHARE_NONE,
                    None,
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    None,
                )
            } {
                Ok(h) => break h,
                Err(err) => {
                    let code = err.code();
                    if code == ERROR_FILE_NOT_FOUND.to_hresult() {
                        return Ok(None);
                    }
                    if code == ERROR_PIPE_BUSY.to_hresult() {
                        let now = Instant::now();
                        if now >= deadline {
                            return Err(ServiceError::Ipc(format!(
                                "Named Pipe {pipe_name} remained busy past timeout"
                            )));
                        }
                        let remaining_ms = deadline
                            .saturating_duration_since(now)
                            .as_millis()
                            .min(u128::from(PIPE_WAIT_TIMEOUT_MS))
                            .max(1) as u32;
                        let _ = unsafe { WaitNamedPipeW(PCWSTR(wide.as_ptr()), remaining_ms) };
                        continue;
                    }
                    return Err(ServiceError::Ipc(format!(
                        "failed to connect to Named Pipe {pipe_name}: {err}"
                    )));
                }
            }
        };

        let result = (|| {
            let mut payload = serde_json::to_vec(request)
                .map_err(|e| ServiceError::Ipc(format!("serialize IPC request failed: {e}")))?;
            payload.push(b'\n');
            write_all_to_handle(handle, &payload)?;
            let _ = unsafe { FlushFileBuffers(handle) };

            let line = read_line_from_handle(handle)?;
            let resp: IpcResponse = serde_json::from_str(&line)
                .map_err(|e| ServiceError::Ipc(format!("invalid IPC response JSON: {e}")))?;
            Ok(Some(resp))
        })();

        unsafe {
            let _ = CloseHandle(handle);
        }
        result
    }

    fn write_all_to_handle(handle: HANDLE, mut data: &[u8]) -> Result<(), ServiceError> {
        while !data.is_empty() {
            let mut written: u32 = 0;
            unsafe { WriteFile(handle, Some(data), Some(&mut written), None) }
                .map_err(|e| ServiceError::Ipc(format!("Named Pipe WriteFile failed: {e}")))?;
            if written == 0 {
                return Err(ServiceError::Ipc(
                    "Named Pipe WriteFile wrote 0 bytes".into(),
                ));
            }
            data = &data[written as usize..];
        }
        Ok(())
    }

    fn read_line_from_handle(handle: HANDLE) -> Result<String, ServiceError> {
        let mut out = Vec::with_capacity(256);
        let mut buf = [0u8; 4096];
        loop {
            let mut read_bytes: u32 = 0;
            match unsafe { ReadFile(handle, Some(&mut buf), Some(&mut read_bytes), None) } {
                Ok(()) => {
                    if read_bytes == 0 {
                        break;
                    }
                    let slice = &buf[..read_bytes as usize];
                    if let Some(pos) = slice.iter().position(|&b| b == b'\n') {
                        out.extend_from_slice(&slice[..pos]);
                        break;
                    }
                    out.extend_from_slice(slice);
                    if out.len() > MAX_IPC_FRAME_BYTES {
                        return Err(ServiceError::Ipc(
                            "IPC frame exceeded maximum allowed size".into(),
                        ));
                    }
                }
                Err(err) => {
                    if err.code() == ERROR_BROKEN_PIPE.to_hresult() {
                        break;
                    }
                    return Err(ServiceError::Ipc(format!(
                        "Named Pipe ReadFile failed: {err}"
                    )));
                }
            }
        }
        String::from_utf8(out)
            .map_err(|e| ServiceError::Ipc(format!("IPC frame was not valid UTF-8: {e}")))
    }

    pub(super) fn lock_file_exclusive(
        file: File,
        lock_path: &Path,
    ) -> Result<FileLockGuard, ServiceError> {
        let raw_handle = file.as_raw_handle() as isize;
        let handle = HANDLE(raw_handle as *mut core::ffi::c_void);
        let mut overlapped = OVERLAPPED::default();
        unsafe {
            LockFileEx(
                handle,
                LOCKFILE_EXCLUSIVE_LOCK,
                Some(0),
                u32::MAX,
                u32::MAX,
                &mut overlapped,
            )
        }
        .map_err(|e| ServiceError::Io {
            path: lock_path.to_path_buf(),
            source: std::io::Error::other(format!("LockFileEx failed: {e}")),
        })?;
        Ok(FileLockGuard {
            _file: file,
            raw_handle,
        })
    }

    pub(super) fn unlock_file_exclusive(raw_handle: isize) {
        let handle = HANDLE(raw_handle as *mut core::ffi::c_void);
        let mut overlapped = OVERLAPPED::default();
        let _ = unsafe { UnlockFileEx(handle, Some(0), u32::MAX, u32::MAX, &mut overlapped) };
    }
}

#[cfg(not(windows))]
mod platform {
    use std::fs::File;
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc::SyncSender;

    use super::{FileLockGuard, IpcRequest, IpcResponse};
    use crate::service::{FontService, ServiceError};

    pub(super) fn run_server_loop(
        _pipe_name: &str,
        _service: Arc<FontService>,
        _on_change: Arc<dyn Fn() + Send + Sync>,
        _on_wake: Option<Arc<dyn Fn() + Send + Sync>>,
        _shutdown: Arc<AtomicBool>,
        ready_tx: SyncSender<Result<(), ServiceError>>,
    ) {
        let _ = ready_tx.send(Err(ServiceError::Ipc(
            "Named Pipe IPC server is only supported on Windows".into(),
        )));
    }

    pub(super) fn wake_pipe_server(_pipe_name: &str) {}

    pub(super) fn send_pipe_request(
        _pipe_name: &str,
        _request: &IpcRequest,
    ) -> Result<Option<IpcResponse>, ServiceError> {
        Ok(None)
    }

    pub(super) fn lock_file_exclusive(
        file: File,
        _lock_path: &Path,
    ) -> Result<FileLockGuard, ServiceError> {
        Ok(FileLockGuard { _file: file })
    }
}
