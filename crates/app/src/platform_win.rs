//! Windows desktop platform integration (`#13 / T12`):
//! - Data-root-scoped single-instance mutex (`Local\WindowsFontManager-<hash>`)
//! - Window show/restore/hide helpers for wake-on-relaunch and close-to-tray
//! - Pure Win32 `Shell_NotifyIconW` system tray icon with a shadow-free, opaque,
//!   1 px-bordered popup menu (zero external crates, zero idle polling timers)
//! - HKCU autostart (`Software\Microsoft\Windows\CurrentVersion\Run`) with an
//!   injectable subkey path so unit tests run isolated and clean up via RAII.

use std::path::Path;
use std::sync::mpsc;

use font_core::paths::DataRoot;
use sha2::{Digest, Sha256};

/// Production HKCU Run registry subkey for user login autostart.
pub const AUTOSTART_RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Registry value name under [`AUTOSTART_RUN_SUBKEY`].
pub const AUTOSTART_VALUE_NAME: &str = "WindowsFontManager";

/// Build the deterministic, data-root-scoped Win32 mutex name so isolated test
/// `WFM_DATA_DIR` instances never collide with each other or with a real user instance.
pub fn mutex_name_for_root(root: &DataRoot) -> String {
    let canonical =
        std::fs::canonicalize(root.root()).unwrap_or_else(|_| root.root().to_path_buf());
    let mut normalized = canonical.to_string_lossy().to_ascii_lowercase();
    if let Some(stripped) = normalized.strip_prefix(r"\\?\") {
        normalized = stripped.to_owned();
    }
    normalized = normalized.replace('/', r"\");
    while normalized.ends_with('\\') && normalized.len() > 3 {
        normalized.pop();
    }
    let digest = Sha256::digest(normalized.as_bytes());
    let mut suffix = String::with_capacity(16);
    for b in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(&mut suffix, "{b:02x}");
    }
    format!(r"Local\WindowsFontManager-{suffix}")
}

/// Format the quoted command string written into `HKCU\...\Run`.
pub fn format_autostart_command(exe_path: &Path) -> String {
    format!("\"{}\"", exe_path.display())
}

/// Events sent from the Win32 system tray thread back to `AppShell` via an
/// event-driven channel (zero polling timers).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEvent {
    ShowWindow,
    ToggleHttpApi,
    Quit,
}

/// Opaque RGB (`0xRRGGBB` as `u32` from `Tokens::opaque()`) palette passed into
/// the shadow-free tray popup so `platform_win.rs` contains zero hardcoded colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrayPalette {
    pub card_bg: u32,
    pub border: u32,
    pub divider: u32,
    pub hover: u32,
    pub ink: u32,
    pub muted: u32,
    pub danger: u32,
}

/// Live localized labels and opaque theme palette rendered by the tray icon and popup menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayMenuSnapshot {
    pub tooltip: String,
    pub show_window_label: String,
    pub status_line: String,
    pub http_toggle_label: String,
    pub quit_label: String,
    pub palette: TrayPalette,
}

/// RAII guard owning the process-wide single-instance Win32 named mutex.
pub struct SingleInstanceGuard {
    #[cfg(windows)]
    raw_handle: isize,
}

impl SingleInstanceGuard {
    /// Attempt to acquire the data-root-scoped single-instance mutex.
    ///
    /// Returns:
    /// - `Ok(Some(guard))` when this process is the primary instance.
    /// - `Ok(None)` when another instance already owns the mutex (`ERROR_ALREADY_EXISTS`).
    pub fn try_acquire(root: &DataRoot) -> Result<Option<Self>, String> {
        let name = mutex_name_for_root(root);
        platform::try_acquire_mutex(&name)
    }
}

#[cfg(windows)]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        platform::close_mutex(self.raw_handle);
    }
}

/// Extract the Win32 `HWND` as a `Send`-safe `isize` from a GPUI [`gpui_kit::Window`].
pub fn window_hwnd(window: &gpui_kit::Window) -> Option<isize> {
    platform::window_hwnd(window)
}

/// Restore (even if hidden in the system tray) and foreground the main window.
pub fn wake_hwnd(hwnd: isize) {
    platform::wake_hwnd(hwnd);
}

/// Hide the main window to the system tray without destroying it.
pub fn hide_hwnd(hwnd: isize) {
    platform::hide_hwnd(hwnd);
}

/// Sync the current executable's `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` entry.
pub fn sync_autostart(enabled: bool) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("failed to locate current exe: {e}"))?;
    sync_autostart_at_key(AUTOSTART_RUN_SUBKEY, AUTOSTART_VALUE_NAME, enabled, &exe)
}

/// Sync an autostart value under an arbitrary HKCU `subkey` (used by unit tests
/// against a disposable temporary subkey so the user's real `Run` key is never touched).
pub fn sync_autostart_at_key(
    subkey: &str,
    value_name: &str,
    enabled: bool,
    exe_path: &Path,
) -> Result<(), String> {
    platform::sync_autostart_at_key(subkey, value_name, enabled, exe_path)
}

/// Read an autostart `REG_SZ` string from `HKCU\<subkey>\<value_name>` (`None` if absent).
#[allow(dead_code)]
pub fn read_autostart_at_key(subkey: &str, value_name: &str) -> Result<Option<String>, String> {
    platform::read_autostart_at_key(subkey, value_name)
}

/// Live handle to the Win32 system tray icon + hidden message-only window thread.
///
/// Dropping this handle removes the tray icon (`NIM_DELETE`) and joins the tray thread cleanly.
pub struct TrayHandle {
    #[cfg(windows)]
    inner: platform::WinTrayHandle,
}

impl TrayHandle {
    /// Spawn the hidden `HWND_MESSAGE` tray host and return `(handle, receiver)`.
    pub fn start(initial: TrayMenuSnapshot) -> Result<(Self, mpsc::Receiver<TrayEvent>), String> {
        let (tx, rx) = mpsc::channel();
        #[cfg(windows)]
        {
            let inner = platform::WinTrayHandle::start(initial, tx)?;
            Ok((Self { inner }, rx))
        }
        #[cfg(not(windows))]
        {
            let _ = (initial, tx);
            Ok((Self {}, rx))
        }
    }

    /// Update live tray tooltip, localized menu strings, and theme palette.
    pub fn update_snapshot(&self, snapshot: TrayMenuSnapshot) {
        #[cfg(windows)]
        self.inner.update_snapshot(snapshot);
        #[cfg(not(windows))]
        let _ = snapshot;
    }
}

#[cfg(windows)]
mod platform {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::sync::atomic::{AtomicIsize, Ordering};
    use std::sync::{Arc, Mutex, mpsc};
    use std::thread::{self, JoinHandle};

    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::Foundation::{
        COLORREF, CloseHandle, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, GetLastError, HANDLE,
        HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
    };
    use windows::Win32::Graphics::Dwm::{
        DWMNCRP_DISABLED, DWMWA_NCRENDERING_POLICY, DwmSetWindowAttribute,
    };
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, CreateSolidBrush,
        DEFAULT_CHARSET, DEFAULT_PITCH, DT_END_ELLIPSIS, DT_LEFT, DT_SINGLELINE, DT_VCENTER,
        DeleteObject, DrawTextW, EndPaint, FF_DONTCARE, FW_NORMAL, FW_SEMIBOLD, FillRect,
        FrameRect, HFONT, InvalidateRect, OUT_DEFAULT_PRECIS, PAINTSTRUCT, SelectObject, SetBkMode,
        SetTextColor, TRANSPARENT,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
        REG_VALUE_TYPE, RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW,
        RegQueryValueExW, RegSetValueExW,
    };
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::Shell::{
        NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
        Shell_NotifyIconW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
        GWLP_USERDATA, GetCursorPos, GetMessageW, GetSystemMetrics, GetWindowLongPtrW, HICON,
        HWND_MESSAGE, HWND_TOPMOST, IDI_APPLICATION, IMAGE_ICON, LR_DEFAULTCOLOR, LR_SHARED,
        LoadIconW, LoadImageW, MSG, PostMessageW, PostQuitMessage, RegisterClassW, SM_CXSMICON,
        SM_CYSMICON, SW_HIDE, SW_RESTORE, SW_SHOW, SWP_SHOWWINDOW, SetForegroundWindow,
        SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, WA_INACTIVE, WM_ACTIVATE,
        WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONUP,
        WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONUP, WNDCLASSW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    };
    use windows::core::{PCWSTR, PWSTR};

    use super::{SingleInstanceGuard, TrayEvent, TrayMenuSnapshot, format_autostart_command};

    const VK_RETURN_CODE: u16 = 13;
    const VK_ESCAPE_CODE: u16 = 27;
    const VK_UP_CODE: u16 = 38;
    const VK_DOWN_CODE: u16 = 40;

    const WM_TRAY_CALLBACK: u32 = WM_APP + 1;
    const WM_TRAY_UPDATE_TIP: u32 = WM_APP + 2;
    const TRAY_ICON_ID: u32 = 1;

    const POPUP_WIDTH: i32 = 248;
    const POPUP_PAD: i32 = 6;
    const POPUP_ROW_H: i32 = 32;
    const POPUP_DIV_H: i32 = 9;
    // Total height: pad + 3 rows + divider + 1 row + pad
    const POPUP_HEIGHT: i32 = POPUP_PAD * 2 + POPUP_ROW_H * 4 + POPUP_DIV_H;

    fn wide_null(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    fn colorref_from_rgb(rgb: u32) -> COLORREF {
        let r = (rgb >> 16) as u8;
        let g = (rgb >> 8) as u8;
        let b = rgb as u8;
        COLORREF(u32::from(r) | (u32::from(g) << 8) | (u32::from(b) << 16))
    }

    pub fn try_acquire_mutex(name: &str) -> Result<Option<SingleInstanceGuard>, String> {
        let wide = wide_null(name);
        // SAFETY: `wide` is null-terminated UTF-16 valid for the duration of the call.
        let handle = unsafe { CreateMutexW(None, false, PCWSTR(wide.as_ptr())) }
            .map_err(|e| format!("CreateMutexW failed: {e}"))?;
        // SAFETY: reading thread-local Win32 last error immediately after CreateMutexW.
        let last_err = unsafe { GetLastError() };
        if last_err == ERROR_ALREADY_EXISTS {
            // SAFETY: closing duplicate mutex handle returned by CreateMutexW.
            let _ = unsafe { CloseHandle(handle) };
            return Ok(None);
        }
        Ok(Some(SingleInstanceGuard {
            raw_handle: handle.0 as isize,
        }))
    }

    pub fn close_mutex(raw_handle: isize) {
        if raw_handle != 0 {
            // SAFETY: `raw_handle` was created by `CreateMutexW` and owned uniquely by `SingleInstanceGuard`.
            let _ = unsafe { CloseHandle(HANDLE(raw_handle as *mut core::ffi::c_void)) };
        }
    }

    pub fn window_hwnd(window: &gpui_kit::Window) -> Option<isize> {
        let handle = HasWindowHandle::window_handle(window).ok()?;
        let RawWindowHandle::Win32(win32) = handle.as_raw() else {
            return None;
        };
        Some(win32.hwnd.get())
    }

    pub fn wake_hwnd(hwnd_raw: isize) {
        if hwnd_raw == 0 {
            return;
        }
        let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
        // SAFETY: `hwnd` is the application's live top-level window handle.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(hwnd);
        }
    }

    pub fn hide_hwnd(hwnd_raw: isize) {
        if hwnd_raw == 0 {
            return;
        }
        let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
        // SAFETY: `hwnd` is the application's live top-level window handle.
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }

    pub fn sync_autostart_at_key(
        subkey: &str,
        value_name: &str,
        enabled: bool,
        exe_path: &Path,
    ) -> Result<(), String> {
        let subkey_w = wide_null(subkey);
        let value_w = wide_null(value_name);

        if enabled {
            let mut key = HKEY::default();
            // SAFETY: null-terminated UTF-16 subkey; writes valid HKEY out-param.
            let status = unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    PCWSTR(subkey_w.as_ptr()),
                    None,
                    None,
                    REG_OPTION_NON_VOLATILE,
                    KEY_SET_VALUE,
                    None,
                    &mut key,
                    None,
                )
            };
            if status.is_err() {
                return Err(format!("RegCreateKeyExW failed: {:?}", status));
            }
            let cmd = format_autostart_command(exe_path);
            let cmd_w = wide_null(&cmd);
            // SAFETY: byte slice aliases valid u16 buffer for duration of RegSetValueExW.
            let bytes =
                unsafe { std::slice::from_raw_parts(cmd_w.as_ptr().cast::<u8>(), cmd_w.len() * 2) };
            let set_status =
                unsafe { RegSetValueExW(key, PCWSTR(value_w.as_ptr()), None, REG_SZ, Some(bytes)) };
            let _ = unsafe { RegCloseKey(key) };
            if set_status.is_err() {
                return Err(format!("RegSetValueExW failed: {:?}", set_status));
            }
            Ok(())
        } else {
            let mut key = HKEY::default();
            let open_status = unsafe {
                RegOpenKeyExW(
                    HKEY_CURRENT_USER,
                    PCWSTR(subkey_w.as_ptr()),
                    None,
                    KEY_SET_VALUE,
                    &mut key,
                )
            };
            if open_status == ERROR_FILE_NOT_FOUND {
                return Ok(());
            }
            if open_status.is_err() {
                return Err(format!("RegOpenKeyExW failed: {:?}", open_status));
            }
            let del_status = unsafe { RegDeleteValueW(key, PCWSTR(value_w.as_ptr())) };
            let _ = unsafe { RegCloseKey(key) };
            if del_status.is_err() && del_status != ERROR_FILE_NOT_FOUND {
                return Err(format!("RegDeleteValueW failed: {:?}", del_status));
            }
            Ok(())
        }
    }

    pub fn read_autostart_at_key(subkey: &str, value_name: &str) -> Result<Option<String>, String> {
        let subkey_w = wide_null(subkey);
        let value_w = wide_null(value_name);
        let mut key = HKEY::default();
        let open_status = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey_w.as_ptr()),
                None,
                KEY_QUERY_VALUE,
                &mut key,
            )
        };
        if open_status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if open_status.is_err() {
            return Err(format!("RegOpenKeyExW failed: {:?}", open_status));
        }

        let mut value_type = REG_VALUE_TYPE(0);
        let mut byte_len = 0u32;
        let query_len = unsafe {
            RegQueryValueExW(
                key,
                PCWSTR(value_w.as_ptr()),
                None,
                Some(&mut value_type),
                None,
                Some(&mut byte_len),
            )
        };
        if query_len == ERROR_FILE_NOT_FOUND {
            let _ = unsafe { RegCloseKey(key) };
            return Ok(None);
        }
        if query_len.is_err() {
            let _ = unsafe { RegCloseKey(key) };
            return Err(format!("RegQueryValueExW(len) failed: {:?}", query_len));
        }

        let mut buf = vec![0u8; byte_len as usize];
        let query_data = unsafe {
            RegQueryValueExW(
                key,
                PCWSTR(value_w.as_ptr()),
                None,
                Some(&mut value_type),
                Some(buf.as_mut_ptr()),
                Some(&mut byte_len),
            )
        };
        let _ = unsafe { RegCloseKey(key) };
        if query_data.is_err() {
            return Err(format!("RegQueryValueExW(data) failed: {:?}", query_data));
        }

        let u16s: Vec<u16> = buf
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        let trimmed_len = u16s.iter().position(|&c| c == 0).unwrap_or(u16s.len());
        Ok(Some(String::from_utf16_lossy(&u16s[..trimmed_len])))
    }

    // -----------------------------------------------------------------------
    // System Tray Icon + Shadow-Free Opaque 1 px Bordered Popup Menu
    // -----------------------------------------------------------------------

    struct TraySharedState {
        snapshot: Mutex<TrayMenuSnapshot>,
        sender: mpsc::Sender<TrayEvent>,
        popup_hwnd: AtomicIsize,
    }

    struct PopupMenuState {
        shared: Arc<TraySharedState>,
        hovered_row: Option<usize>,
    }

    pub struct WinTrayHandle {
        shared: Arc<TraySharedState>,
        host_hwnd: Arc<AtomicIsize>,
        thread: Option<JoinHandle<()>>,
    }

    impl WinTrayHandle {
        pub fn start(
            initial: TrayMenuSnapshot,
            sender: mpsc::Sender<TrayEvent>,
        ) -> Result<Self, String> {
            let shared = Arc::new(TraySharedState {
                snapshot: Mutex::new(initial),
                sender,
                popup_hwnd: AtomicIsize::new(0),
            });
            let host_hwnd = Arc::new(AtomicIsize::new(0));
            let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();

            let shared_thread = Arc::clone(&shared);
            let hwnd_thread = Arc::clone(&host_hwnd);

            let thread = thread::Builder::new()
                .name("wfm-tray".into())
                .spawn(move || {
                    run_tray_thread(shared_thread, hwnd_thread, ready_tx);
                })
                .map_err(|e| format!("failed to spawn tray thread: {e}"))?;

            match ready_rx.recv() {
                Ok(Ok(())) => Ok(Self {
                    shared,
                    host_hwnd,
                    thread: Some(thread),
                }),
                Ok(Err(err)) => {
                    let _ = thread.join();
                    Err(err)
                }
                Err(_) => {
                    let _ = thread.join();
                    Err("tray thread exited before initialization".into())
                }
            }
        }

        pub fn update_snapshot(&self, snapshot: TrayMenuSnapshot) {
            if let Ok(mut guard) = self.shared.snapshot.lock() {
                *guard = snapshot;
            }
            let hwnd_raw = self.host_hwnd.load(Ordering::Acquire);
            if hwnd_raw != 0 {
                let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
                // SAFETY: posting custom message to our live message-only tray window.
                let _ =
                    unsafe { PostMessageW(Some(hwnd), WM_TRAY_UPDATE_TIP, WPARAM(0), LPARAM(0)) };
            }
        }
    }

    impl Drop for WinTrayHandle {
        fn drop(&mut self) {
            let popup_raw = self.shared.popup_hwnd.swap(0, Ordering::AcqRel);
            if popup_raw != 0 {
                let _ = unsafe {
                    PostMessageW(
                        Some(HWND(popup_raw as *mut core::ffi::c_void)),
                        WM_CLOSE,
                        WPARAM(0),
                        LPARAM(0),
                    )
                };
            }
            let hwnd_raw = self.host_hwnd.load(Ordering::Acquire);
            if hwnd_raw != 0 {
                let _ = unsafe {
                    PostMessageW(
                        Some(HWND(hwnd_raw as *mut core::ffi::c_void)),
                        WM_CLOSE,
                        WPARAM(0),
                        LPARAM(0),
                    )
                };
            }
            if let Some(handle) = self.thread.take() {
                let _ = handle.join();
            }
        }
    }

    fn fill_tip(buf: &mut [u16; 128], text: &str) {
        buf.fill(0);
        for (slot, ch) in buf.iter_mut().take(127).zip(text.encode_utf16()) {
            *slot = ch;
        }
    }

    pub(crate) struct LoadedTrayIcon {
        pub hicon: HICON,
        #[cfg_attr(not(test), allow(dead_code))]
        pub from_resource: bool,
    }

    pub(crate) fn load_tray_icon_from_current_module(resource_id: u16) -> LoadedTrayIcon {
        // SAFETY: querying standard small-icon dimensions from the OS.
        let cx = unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16);
        let cy = unsafe { GetSystemMetrics(SM_CYSMICON) }.max(16);
        // SAFETY: loading a shared icon resource from the current module; LR_SHARED transfers
        // lifetime ownership to Windows so the caller must not destroy the returned HICON.
        if let Ok(module) = unsafe { GetModuleHandleW(None) }
            && let Ok(handle) = unsafe {
                LoadImageW(
                    Some(module.into()),
                    PCWSTR(resource_id as usize as *const u16),
                    IMAGE_ICON,
                    cx,
                    cy,
                    LR_DEFAULTCOLOR | LR_SHARED,
                )
            }
            && !handle.is_invalid()
        {
            return LoadedTrayIcon {
                hicon: HICON(handle.0),
                from_resource: true,
            };
        }
        // SAFETY: fallback to the stock system application icon when resource loading fails.
        let fallback = unsafe { LoadIconW(None, IDI_APPLICATION) }.unwrap_or_default();
        LoadedTrayIcon {
            hicon: fallback,
            from_resource: false,
        }
    }

    fn build_notify_data(hwnd: HWND, tip: &str) -> NOTIFYICONDATAW {
        let icon =
            load_tray_icon_from_current_module(crate::brand_icon::APP_ICON_RESOURCE_ID).hicon;
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_TRAY_CALLBACK,
            hIcon: icon,
            ..Default::default()
        };
        fill_tip(&mut data.szTip, tip);
        data
    }

    fn run_tray_thread(
        shared: Arc<TraySharedState>,
        host_hwnd_out: Arc<AtomicIsize>,
        ready_tx: mpsc::Sender<Result<(), String>>,
    ) {
        let instance = match unsafe { GetModuleHandleW(None) } {
            Ok(h) => h,
            Err(e) => {
                let _ = ready_tx.send(Err(format!("GetModuleHandleW failed: {e}")));
                return;
            }
        };

        let host_class = wide_null("WfmTrayHostWindowClass");
        let wc_host = WNDCLASSW {
            lpfnWndProc: Some(tray_host_wnd_proc),
            hInstance: instance.into(),
            lpszClassName: PCWSTR(host_class.as_ptr()),
            ..Default::default()
        };
        unsafe { RegisterClassW(&wc_host) };

        // Popup class explicitly omits CS_DROPSHADOW so Windows renders zero drop shadow.
        let popup_class = wide_null("WfmTrayPopupMenuClass");
        let wc_popup = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(tray_popup_wnd_proc),
            hInstance: instance.into(),
            lpszClassName: PCWSTR(popup_class.as_ptr()),
            ..Default::default()
        };
        unsafe { RegisterClassW(&wc_popup) };

        let hwnd = match unsafe {
            CreateWindowExW(
                Default::default(),
                PCWSTR(host_class.as_ptr()),
                PCWSTR(host_class.as_ptr()),
                Default::default(),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(instance.into()),
                None,
            )
        } {
            Ok(h) => h,
            Err(e) => {
                let _ = ready_tx.send(Err(format!("CreateWindowExW(tray) failed: {e}")));
                return;
            }
        };

        let state_ptr = Arc::into_raw(Arc::clone(&shared)) as isize;
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr) };

        let initial_tip = shared
            .snapshot
            .lock()
            .map(|s| s.tooltip.clone())
            .unwrap_or_else(|_| "Windows Font Manager".to_owned());
        let nid = build_notify_data(hwnd, &initial_tip);
        let added = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) };
        if !added.as_bool() {
            let _ = unsafe { DestroyWindow(hwnd) };
            let _ = ready_tx.send(Err("Shell_NotifyIconW(NIM_ADD) failed".into()));
            return;
        }

        host_hwnd_out.store(hwnd.0 as isize, Ordering::Release);
        let _ = ready_tx.send(Ok(()));

        // Pure blocking Win32 message loop: zero CPU and zero timers while idle.
        let mut msg = MSG::default();
        while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        host_hwnd_out.store(0, Ordering::Release);
    }

    fn show_flat_tray_popup(shared: &Arc<TraySharedState>) {
        // Close any existing popup first.
        let prev = shared.popup_hwnd.swap(0, Ordering::AcqRel);
        if prev != 0 {
            let _ = unsafe { DestroyWindow(HWND(prev as *mut core::ffi::c_void)) };
        }

        let Ok(instance) = (unsafe { GetModuleHandleW(None) }) else {
            return;
        };
        let mut pt = POINT::default();
        let _ = unsafe { GetCursorPos(&mut pt) };

        let x = (pt.x - POPUP_WIDTH + 24).max(8);
        let y = (pt.y - POPUP_HEIGHT - 8).max(8);

        let popup_class = wide_null("WfmTrayPopupMenuClass");
        let Ok(popup) = (unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                PCWSTR(popup_class.as_ptr()),
                PCWSTR::null(),
                WS_POPUP,
                x,
                y,
                POPUP_WIDTH,
                POPUP_HEIGHT,
                None,
                None,
                Some(instance.into()),
                None,
            )
        }) else {
            return;
        };

        // Disable DWM non-client rendering so Windows never adds a drop shadow halo.
        let policy = DWMNCRP_DISABLED.0 as u32;
        let _ = unsafe {
            DwmSetWindowAttribute(
                popup,
                DWMWA_NCRENDERING_POLICY,
                (&raw const policy).cast(),
                size_of::<u32>() as u32,
            )
        };

        let box_state = Box::new(PopupMenuState {
            shared: Arc::clone(shared),
            hovered_row: Some(0),
        });
        unsafe { SetWindowLongPtrW(popup, GWLP_USERDATA, Box::into_raw(box_state) as isize) };
        shared.popup_hwnd.store(popup.0 as isize, Ordering::Release);

        unsafe {
            let _ = SetWindowPos(
                popup,
                Some(HWND_TOPMOST),
                x,
                y,
                POPUP_WIDTH,
                POPUP_HEIGHT,
                SWP_SHOWWINDOW,
            );
            let _ = SetForegroundWindow(popup);
        }
    }

    /// Map a Y pixel coordinate inside the popup window to a clickable row index:
    /// 0 = Show Window, 2 = Pause/Resume HTTP API, 3 = Quit (row 1 is read-only status).
    fn row_at_y(y: i32) -> Option<usize> {
        let r0_top = POPUP_PAD;
        let r1_top = r0_top + POPUP_ROW_H;
        let r2_top = r1_top + POPUP_ROW_H;
        let r3_top = r2_top + POPUP_ROW_H + POPUP_DIV_H;
        if (r0_top..r1_top).contains(&y) {
            Some(0)
        } else if (r2_top..r2_top + POPUP_ROW_H).contains(&y) {
            Some(2)
        } else if (r3_top..r3_top + POPUP_ROW_H).contains(&y) {
            Some(3)
        } else {
            None
        }
    }

    fn row_rect(row_idx: usize) -> RECT {
        let top = match row_idx {
            0 => POPUP_PAD,
            1 => POPUP_PAD + POPUP_ROW_H,
            2 => POPUP_PAD + POPUP_ROW_H * 2,
            _ => POPUP_PAD + POPUP_ROW_H * 3 + POPUP_DIV_H,
        };
        RECT {
            left: POPUP_PAD,
            top,
            right: POPUP_WIDTH - POPUP_PAD,
            bottom: top + POPUP_ROW_H,
        }
    }

    fn send_popup_row_event(state: &PopupMenuState, row: usize) {
        let ev = match row {
            0 => Some(TrayEvent::ShowWindow),
            2 => Some(TrayEvent::ToggleHttpApi),
            3 => Some(TrayEvent::Quit),
            _ => None,
        };
        if let Some(ev) = ev {
            let _ = state.shared.sender.send(ev);
        }
    }

    unsafe extern "system" fn tray_host_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const TraySharedState;
        match msg {
            WM_TRAY_CALLBACK => {
                if !ptr.is_null() {
                    let shared = unsafe { &*ptr };
                    let mouse_msg = (lparam.0 & 65535) as u32;
                    match mouse_msg {
                        WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                            let _ = shared.sender.send(TrayEvent::ShowWindow);
                        }
                        WM_RBUTTONUP | WM_CONTEXTMENU => {
                            // Reconstruct a temporary Arc clone without altering the stored raw refcount.
                            unsafe { Arc::increment_strong_count(ptr) };
                            let cloned = unsafe { Arc::from_raw(ptr) };
                            show_flat_tray_popup(&cloned);
                        }
                        _ => {}
                    }
                }
                LRESULT(0)
            }
            WM_TRAY_UPDATE_TIP => {
                if !ptr.is_null() {
                    let shared = unsafe { &*ptr };
                    if let Ok(snap) = shared.snapshot.lock() {
                        let nid = build_notify_data(hwnd, &snap.tooltip);
                        let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) };
                    }
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                let nid = NOTIFYICONDATAW {
                    cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                    hWnd: hwnd,
                    uID: TRAY_ICON_ID,
                    ..Default::default()
                };
                let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &nid) };
                let _ = unsafe { DestroyWindow(hwnd) };
                LRESULT(0)
            }
            WM_DESTROY => {
                if !ptr.is_null() {
                    unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
                    let _ = unsafe { Arc::from_raw(ptr) };
                }
                unsafe { PostQuitMessage(0) };
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    unsafe extern "system" fn tray_popup_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut PopupMenuState;
        match msg {
            WM_ACTIVATE => {
                let active_state = (wparam.0 & 65535) as u32;
                if active_state == WA_INACTIVE {
                    let _ = unsafe { DestroyWindow(hwnd) };
                }
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                if !ptr.is_null() {
                    let state = unsafe { &mut *ptr };
                    let y = ((lparam.0 >> 16) & 65535) as i16 as i32;
                    let next = row_at_y(y);
                    if state.hovered_row != next {
                        state.hovered_row = next;
                        let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
                    }
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let mut should_destroy = false;
                if !ptr.is_null() {
                    let y = ((lparam.0 >> 16) & 65535) as i16 as i32;
                    if let Some(row) = row_at_y(y) {
                        let state = unsafe { &*ptr };
                        send_popup_row_event(state, row);
                        should_destroy = true;
                    }
                }
                if should_destroy {
                    let _ = unsafe { DestroyWindow(hwnd) };
                }
                LRESULT(0)
            }
            WM_KEYDOWN => {
                let mut should_destroy = false;
                if !ptr.is_null() {
                    let vk = (wparam.0 & 65535) as u16;
                    let state = unsafe { &mut *ptr };
                    if vk == VK_ESCAPE_CODE {
                        should_destroy = true;
                    } else if vk == VK_DOWN_CODE {
                        state.hovered_row = Some(match state.hovered_row {
                            Some(0) => 2,
                            Some(2) => 3,
                            _ => 0,
                        });
                        let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
                    } else if vk == VK_UP_CODE {
                        state.hovered_row = Some(match state.hovered_row {
                            Some(3) => 2,
                            Some(2) => 0,
                            _ => 3,
                        });
                        let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
                    } else if vk == VK_RETURN_CODE
                        && let Some(row) = state.hovered_row
                    {
                        send_popup_row_event(state, row);
                        should_destroy = true;
                    }
                }
                if should_destroy {
                    let _ = unsafe { DestroyWindow(hwnd) };
                }
                LRESULT(0)
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
                if !ptr.is_null() {
                    let state = unsafe { &*ptr };
                    if let Ok(snap) = state.shared.snapshot.lock() {
                        let pal = snap.palette;
                        let full = RECT {
                            left: 0,
                            top: 0,
                            right: POPUP_WIDTH,
                            bottom: POPUP_HEIGHT,
                        };
                        let bg_brush = unsafe { CreateSolidBrush(colorref_from_rgb(pal.card_bg)) };
                        let border_brush =
                            unsafe { CreateSolidBrush(colorref_from_rgb(pal.border)) };
                        let div_brush = unsafe { CreateSolidBrush(colorref_from_rgb(pal.divider)) };
                        let hover_brush = unsafe { CreateSolidBrush(colorref_from_rgb(pal.hover)) };

                        unsafe {
                            FillRect(hdc, &full, bg_brush);
                            FrameRect(hdc, &full, border_brush);
                        }

                        let font_name = wide_null("Segoe UI");
                        let normal_font: HFONT = unsafe {
                            CreateFontW(
                                -13,
                                0,
                                0,
                                0,
                                FW_NORMAL.0 as i32,
                                0,
                                0,
                                0,
                                DEFAULT_CHARSET,
                                OUT_DEFAULT_PRECIS,
                                CLIP_DEFAULT_PRECIS,
                                CLEARTYPE_QUALITY,
                                (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
                                PCWSTR(font_name.as_ptr()),
                            )
                        };
                        let semi_font: HFONT = unsafe {
                            CreateFontW(
                                -13,
                                0,
                                0,
                                0,
                                FW_SEMIBOLD.0 as i32,
                                0,
                                0,
                                0,
                                DEFAULT_CHARSET,
                                OUT_DEFAULT_PRECIS,
                                CLIP_DEFAULT_PRECIS,
                                CLEARTYPE_QUALITY,
                                (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
                                PCWSTR(font_name.as_ptr()),
                            )
                        };

                        unsafe { SetBkMode(hdc, TRANSPARENT) };

                        let rows: [(usize, &str, u32, bool); 4] = [
                            (0, &snap.show_window_label, pal.ink, true),
                            (1, &snap.status_line, pal.muted, false),
                            (2, &snap.http_toggle_label, pal.ink, false),
                            (3, &snap.quit_label, pal.danger, false),
                        ];

                        for (idx, text, fg, bold) in rows {
                            let mut rc = row_rect(idx);
                            if state.hovered_row == Some(idx) && idx != 1 {
                                unsafe { FillRect(hdc, &rc, hover_brush) };
                            }
                            rc.left += 10;
                            rc.right -= 10;
                            let font = if bold { semi_font } else { normal_font };
                            let old_font = unsafe { SelectObject(hdc, font.into()) };
                            unsafe { SetTextColor(hdc, colorref_from_rgb(fg)) };
                            let mut text_w = wide_null(text);
                            let len = text_w.len().saturating_sub(1) as i32;
                            unsafe {
                                DrawTextW(
                                    hdc,
                                    &mut text_w[..len as usize],
                                    &mut rc,
                                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                                );
                                SelectObject(hdc, old_font);
                            }
                        }

                        // 1 px divider above Quit
                        let div_y = POPUP_PAD + POPUP_ROW_H * 3 + POPUP_DIV_H / 2;
                        let div_rc = RECT {
                            left: POPUP_PAD + 6,
                            top: div_y,
                            right: POPUP_WIDTH - POPUP_PAD - 6,
                            bottom: div_y + 1,
                        };
                        unsafe { FillRect(hdc, &div_rc, div_brush) };

                        let _ = unsafe { DeleteObject(normal_font.into()) };
                        let _ = unsafe { DeleteObject(semi_font.into()) };
                        let _ = unsafe { DeleteObject(bg_brush.into()) };
                        let _ = unsafe { DeleteObject(border_brush.into()) };
                        let _ = unsafe { DeleteObject(div_brush.into()) };
                        let _ = unsafe { DeleteObject(hover_brush.into()) };
                        let _ = PWSTR::null();
                    }
                }
                let _ = unsafe { EndPaint(hwnd, &ps) };
                LRESULT(0)
            }
            WM_CLOSE => {
                let _ = unsafe { DestroyWindow(hwnd) };
                LRESULT(0)
            }
            WM_DESTROY => {
                if !ptr.is_null() {
                    let state = unsafe { Box::from_raw(ptr) };
                    state.shared.popup_hwnd.store(0, Ordering::Release);
                    unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
                }
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use std::path::Path;

    use super::SingleInstanceGuard;

    pub fn try_acquire_mutex(_name: &str) -> Result<Option<SingleInstanceGuard>, String> {
        Ok(Some(SingleInstanceGuard {}))
    }

    pub fn window_hwnd(_window: &gpui_kit::Window) -> Option<isize> {
        None
    }

    pub fn wake_hwnd(_hwnd: isize) {}

    pub fn hide_hwnd(_hwnd: isize) {}

    pub fn sync_autostart_at_key(
        _subkey: &str,
        _value_name: &str,
        _enabled: bool,
        _exe_path: &Path,
    ) -> Result<(), String> {
        Ok(())
    }

    pub fn read_autostart_at_key(
        _subkey: &str,
        _value_name: &str,
    ) -> Result<Option<String>, String> {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use font_core::paths::DataRoot;
    use tempfile::TempDir;

    use super::{
        SingleInstanceGuard, format_autostart_command, mutex_name_for_root, read_autostart_at_key,
        sync_autostart_at_key,
    };

    #[test]
    fn mutex_name_is_deterministic_and_isolated_per_data_root() {
        let a = TempDir::new().unwrap();
        let b = TempDir::new().unwrap();
        let root_a = DataRoot::new(a.path().to_path_buf(), true);
        let root_b = DataRoot::new(b.path().to_path_buf(), true);

        let name_a1 = mutex_name_for_root(&root_a);
        let name_a2 = mutex_name_for_root(&root_a);
        let name_b = mutex_name_for_root(&root_b);

        assert!(name_a1.starts_with(r"Local\WindowsFontManager-"));
        assert_eq!(name_a1, name_a2);
        assert_ne!(name_a1, name_b);
    }

    #[test]
    fn single_instance_guard_detects_second_acquisition_and_releases_on_drop() {
        let tmp = TempDir::new().unwrap();
        let root = DataRoot::new(tmp.path().join("data"), true);
        std::fs::create_dir_all(root.root()).unwrap();

        let first = SingleInstanceGuard::try_acquire(&root)
            .expect("first mutex acquire")
            .expect("first acquire must succeed");

        // Second attempt on the same data root detects ERROR_ALREADY_EXISTS cleanly.
        let second = SingleInstanceGuard::try_acquire(&root).expect("second mutex probe");
        assert!(second.is_none(), "second acquire must detect collision");

        drop(first);

        // After dropping the first guard, a fresh acquire succeeds again.
        let third = SingleInstanceGuard::try_acquire(&root)
            .expect("re-acquire after drop")
            .expect("re-acquire must succeed after release");
        drop(third);
    }

    #[cfg(windows)]
    struct RegTestKeyGuard {
        subkey: String,
    }

    #[cfg(windows)]
    impl Drop for RegTestKeyGuard {
        fn drop(&mut self) {
            use std::ffi::OsStr;
            use std::os::windows::ffi::OsStrExt;
            use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RegDeleteTreeW};
            use windows::core::PCWSTR;

            let wide: Vec<u16> = OsStr::new(&self.subkey)
                .encode_wide()
                .chain(Some(0))
                .collect();
            let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(wide.as_ptr())) };
        }
    }

    #[cfg(windows)]
    #[test]
    fn autostart_roundtrip_on_isolated_hkcu_test_key_with_raii_cleanup() {
        let pid = std::process::id();
        let subkey = format!(r"Software\WindowsFontManager_Test_{pid}_Autostart");
        let _cleanup = RegTestKeyGuard {
            subkey: subkey.clone(),
        };
        let fake_exe = PathBuf::from(r"D:\Apps\FontManager\windows-font-manager.exe");

        assert_eq!(
            read_autostart_at_key(&subkey, "WindowsFontManager").unwrap(),
            None
        );

        sync_autostart_at_key(&subkey, "WindowsFontManager", true, &fake_exe).unwrap();
        assert_eq!(
            read_autostart_at_key(&subkey, "WindowsFontManager").unwrap(),
            Some(format_autostart_command(&fake_exe))
        );

        sync_autostart_at_key(&subkey, "WindowsFontManager", false, &fake_exe).unwrap();
        assert_eq!(
            read_autostart_at_key(&subkey, "WindowsFontManager").unwrap(),
            None
        );

        // Disabling when already absent is idempotent.
        sync_autostart_at_key(&subkey, "WindowsFontManager", false, &fake_exe).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn tray_icon_loader_falls_back_for_missing_resource_and_handles_app_id() {
        let missing = super::platform::load_tray_icon_from_current_module(u16::MAX);
        assert!(!missing.from_resource);
        assert!(!missing.hicon.is_invalid());

        let app_icon = super::platform::load_tray_icon_from_current_module(
            crate::brand_icon::APP_ICON_RESOURCE_ID,
        );
        assert!(!app_icon.hicon.is_invalid());
    }
}
