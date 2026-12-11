//! Windows font plumbing (`ADR-0003` / `ADR-0005`).
//!
//! This crate is the ONLY place allowed to touch the Win32 font APIs and the
//! per-user font registry:
//! - **Activate**: `AddFontResourceW(path)` + a `REG_SZ` value under
//!   `HKCU\Software\Microsoft\Windows NT\CurrentVersion\Fonts` pointing at the
//!   full in-place path, then one `WM_FONTCHANGE` broadcast per batch.
//! - **Deactivate**: remove matching HKCU value(s), compact any orphan `(2)`/`(3)`
//!   entries for that base name, loop `RemoveFontResourceW(path)` until `0`,
//!   then one `WM_FONTCHANGE` broadcast per batch.
//! - **Session activation**: `AddFontResourceW` / `RemoveFontResourceW` only,
//!   zero HKCU writes, reverted on `cleanup_session_activations` and `Drop`.
//! - **Startup reconcile**: re-load non-system, non-user-folder HKCU files into GDI.
//! - **HKCU repair**: inspect/fix duplicates, orphan `(2)`/`(3)`, and broken library
//!   targets with mandatory timestamped JSON backup before apply.
//! - HKLM and `%SystemRoot%\Fonts` are strictly read-only; font files are never deleted.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use font_core::activator::{
    ActivationResult, ActivationTarget, ActivatorError, DeactivationResult, FontActivator,
    RegistryValue, RepairActionKind, RepairRegistryReport, allocate_registry_value_name,
    has_path_separator, is_protected_target, is_system_font_path, is_windows_managed_font_path,
    parse_registry_name, plan_orphan_compaction, plan_registry_repair, registry_base_name,
    system_fonts_dir, user_fonts_dir, write_registry_backup,
};
use font_core::paths::normalize_path_key;
use thiserror::Error;

/// Registry key (under `HKEY_CURRENT_USER`) that lists per-user fonts.
pub const HKCU_FONTS_KEY: &str = r"Software\Microsoft\Windows NT\CurrentVersion\Fonts";

/// Per-user font directory, relative to `%LOCALAPPDATA%`.
pub const USER_FONTS_DIR: &str = r"Microsoft\Windows\Fonts";

/// Maximum `RemoveFontResourceW` loop iterations to drain GDI reference counts safely.
pub const MAX_REMOVE_FONT_ITERATIONS: usize = 64;

#[derive(Debug, Error)]
pub enum WinFontsError {
    #[error("Win32 font activation is only supported on Windows")]
    UnsupportedPlatform,
    #[error("Win32 API call {api} failed: {detail}")]
    Win32 { api: &'static str, detail: String },
}

/// Normalize a path into a clean Win32 absolute path (backslashes, no verbatim `\\?\` prefix).
pub fn win32_font_path(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let raw = abs.to_string_lossy();
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    if cfg!(windows) {
        PathBuf::from(stripped.replace('/', "\\"))
    } else {
        PathBuf::from(stripped)
    }
}

/// Concrete Win32 font activator using GDI (`AddFontResourceW`/`RemoveFontResourceW`),
/// `HKCU\Software\Microsoft\Windows NT\CurrentVersion\Fonts`, and `WM_FONTCHANGE`.
#[derive(Debug, Default)]
pub struct WinFontsActivator {
    session_paths: Mutex<HashSet<PathBuf>>,
}

impl WinFontsActivator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Read all `REG_SZ` / `REG_EXPAND_SZ` values currently stored under `HKCU\...\Fonts`.
    pub fn read_hkcu_values(&self) -> Result<Vec<RegistryValue>, ActivatorError> {
        platform::enum_hkcu_fonts()
    }

    /// Delete a specific `HKCU\...\Fonts` value by exact name if present.
    /// Primarily useful for isolated test cleanup guards.
    pub fn delete_hkcu_value_if_present(name: &str) -> Result<bool, ActivatorError> {
        platform::delete_hkcu_value_standalone(name)
    }

    /// Loop `RemoveFontResourceW` on `path` until GDI returns `0` (capped at 64).
    /// Returns the number of reference counts drained.
    pub fn unload_gdi_resource(path: &Path) -> usize {
        let full = win32_font_path(path);
        platform::remove_font_resource_until_zero(&full)
    }
}

impl Drop for WinFontsActivator {
    fn drop(&mut self) {
        let _ = self.cleanup_session_activations();
    }
}

impl FontActivator for WinFontsActivator {
    fn activate_persistent(
        &self,
        targets: &[ActivationTarget],
    ) -> Result<ActivationResult, ActivatorError> {
        let mut hkcu_values = platform::enum_hkcu_fonts()?;
        let existing_keys: HashSet<String> = hkcu_values
            .iter()
            .map(|v| normalize_path_key(Path::new(&v.path)))
            .collect();

        let mut res = ActivationResult::default();
        let mut just_activated: HashSet<String> = HashSet::new();
        let mut reg_write_key: Option<platform::RegKeyGuard> = None;

        for target in targets {
            if is_protected_target(target) {
                res.skipped_system.push(target.face_id.clone());
                continue;
            }

            let full_path = win32_font_path(&target.face_id.path);
            let norm = normalize_path_key(&full_path);

            if existing_keys.contains(&norm) {
                res.already_active.push(target.face_id.clone());
                continue;
            }
            if just_activated.contains(&norm) {
                res.activated.push(target.face_id.clone());
                continue;
            }
            if !full_path.is_file() {
                res.errors
                    .push(format!("font file does not exist: {}", full_path.display()));
                continue;
            }

            let added = platform::add_font_resource(&full_path);
            if added <= 0 {
                res.errors.push(format!(
                    "AddFontResourceW returned 0 for {}",
                    full_path.display()
                ));
                continue;
            }

            let base_name = registry_base_name(&target.family, &target.style, target.format);
            let value_name = allocate_registry_value_name(&hkcu_values, &base_name, &full_path);
            let path_str = full_path.to_string_lossy().into_owned();

            let key_ref = match reg_write_key.as_ref() {
                Some(k) => k,
                None => {
                    let opened = platform::open_hkcu_fonts_write()?;
                    reg_write_key = Some(opened);
                    reg_write_key.as_ref().expect("just assigned")
                }
            };

            if let Err(err) = platform::set_hkcu_value(key_ref, &value_name, &path_str) {
                // Roll back GDI load if registry write failed.
                let _ = platform::remove_font_resource_until_zero(&full_path);
                res.errors
                    .push(format!("failed to write HKCU entry '{value_name}': {err}"));
                continue;
            }

            hkcu_values.push(RegistryValue {
                name: value_name,
                path: path_str,
            });
            just_activated.insert(norm.clone());

            // If upgraded from session activation, remove from session tracking.
            if let Ok(mut session) = self.session_paths.lock() {
                session.retain(|p| normalize_path_key(p) != norm);
            }

            res.activated.push(target.face_id.clone());
        }

        drop(reg_write_key);

        if !res.activated.is_empty() {
            res.changed = true;
            platform::broadcast_font_change();
        }
        Ok(res)
    }

    fn deactivate_persistent(
        &self,
        targets: &[ActivationTarget],
    ) -> Result<DeactivationResult, ActivatorError> {
        let mut hkcu_values = platform::enum_hkcu_fonts()?;
        let mut res = DeactivationResult::default();
        let mut deactivated_keys: HashSet<String> = HashSet::new();
        let mut affected_bases: HashSet<String> = HashSet::new();
        let mut reg_write_key: Option<platform::RegKeyGuard> = None;

        for target in targets {
            if is_protected_target(target) {
                res.skipped_system.push(target.face_id.clone());
                continue;
            }

            let full_path = win32_font_path(&target.face_id.path);
            let norm = normalize_path_key(&full_path);

            if deactivated_keys.contains(&norm) {
                res.deactivated.push(target.face_id.clone());
                continue;
            }

            let matching_names: Vec<String> = hkcu_values
                .iter()
                .filter(|entry| {
                    normalize_path_key(Path::new(&entry.path)) == norm
                        && !is_system_font_path(Path::new(&entry.path))
                })
                .map(|entry| entry.name.clone())
                .collect();

            if matching_names.is_empty() {
                res.already_inactive.push(target.face_id.clone());
                continue;
            }

            let key_ref = match reg_write_key.as_ref() {
                Some(k) => k,
                None => {
                    let opened = platform::open_hkcu_fonts_write()?;
                    reg_write_key = Some(opened);
                    reg_write_key.as_ref().expect("just assigned")
                }
            };

            let mut delete_failed = false;
            for name in &matching_names {
                if let Err(err) = platform::delete_hkcu_value(key_ref, name) {
                    res.errors
                        .push(format!("failed to delete HKCU entry '{name}': {err}"));
                    delete_failed = true;
                } else {
                    let parsed = parse_registry_name(name);
                    affected_bases.insert(parsed.base_name.to_ascii_lowercase());
                }
            }

            if delete_failed {
                continue;
            }

            hkcu_values.retain(|entry| {
                !matching_names
                    .iter()
                    .any(|m| m.eq_ignore_ascii_case(&entry.name))
            });

            // Loop RemoveFontResourceW until GDI returns 0 (capped at 64).
            let _ = platform::remove_font_resource_until_zero(&full_path);

            deactivated_keys.insert(norm);
            res.deactivated.push(target.face_id.clone());
        }

        // Compact orphan (2)/(3) entries for affected base names.
        if !affected_bases.is_empty() {
            let protected: HashSet<String> = hkcu_values
                .iter()
                .filter(|e| is_system_font_path(Path::new(&e.path)))
                .map(|e| e.name.to_ascii_lowercase())
                .collect();
            let compactions =
                plan_orphan_compaction(&hkcu_values, &protected, Some(&affected_bases));
            if !compactions.is_empty() {
                let key_ref = match reg_write_key.as_ref() {
                    Some(k) => k,
                    None => {
                        let opened = platform::open_hkcu_fonts_write()?;
                        reg_write_key = Some(opened);
                        reg_write_key.as_ref().expect("just assigned")
                    }
                };
                for c in compactions {
                    match platform::set_hkcu_value(key_ref, &c.new_name, &c.target_path) {
                        Ok(()) => match platform::delete_hkcu_value(key_ref, &c.old_name) {
                            Ok(_) => {
                                res.compacted_entries
                                    .push(format!("{} -> {}", c.old_name, c.new_name));
                            }
                            Err(err) => {
                                res.errors.push(format!(
                                    "failed to remove compacted old entry '{}': {err}",
                                    c.old_name
                                ));
                            }
                        },
                        Err(err) => {
                            res.errors.push(format!(
                                "failed to write compacted entry '{}': {err}",
                                c.new_name
                            ));
                        }
                    }
                }
            }
        }

        drop(reg_write_key);

        if !res.deactivated.is_empty() || !res.compacted_entries.is_empty() {
            res.changed = true;
            platform::broadcast_font_change();
        }
        Ok(res)
    }

    fn activate_session(
        &self,
        targets: &[ActivationTarget],
    ) -> Result<ActivationResult, ActivatorError> {
        let persistent_keys: HashSet<String> = self
            .list_active_persistent_paths()?
            .into_iter()
            .map(|p| normalize_path_key(&p))
            .collect();

        let mut session_guard = self
            .session_paths
            .lock()
            .map_err(|_| ActivatorError::Failed("session lock poisoned".into()))?;
        let existing_session_keys: HashSet<String> = session_guard
            .iter()
            .map(|p| normalize_path_key(p))
            .collect();

        let mut res = ActivationResult::default();
        let mut just_activated: HashSet<String> = HashSet::new();

        for target in targets {
            if is_protected_target(target) {
                res.skipped_system.push(target.face_id.clone());
                continue;
            }

            let full_path = win32_font_path(&target.face_id.path);
            let norm = normalize_path_key(&full_path);

            if persistent_keys.contains(&norm) || existing_session_keys.contains(&norm) {
                res.already_active.push(target.face_id.clone());
                continue;
            }
            if just_activated.contains(&norm) {
                res.activated.push(target.face_id.clone());
                continue;
            }
            if !full_path.is_file() {
                res.errors
                    .push(format!("font file does not exist: {}", full_path.display()));
                continue;
            }

            // Session activation: AddFontResourceW ONLY, zero HKCU writes.
            let added = platform::add_font_resource(&full_path);
            if added <= 0 {
                res.errors.push(format!(
                    "AddFontResourceW returned 0 for {}",
                    full_path.display()
                ));
                continue;
            }

            session_guard.insert(full_path);
            just_activated.insert(norm);
            res.activated.push(target.face_id.clone());
        }

        drop(session_guard);

        if !res.activated.is_empty() {
            res.changed = true;
            platform::broadcast_font_change();
        }
        Ok(res)
    }

    fn deactivate_session(
        &self,
        targets: &[ActivationTarget],
    ) -> Result<DeactivationResult, ActivatorError> {
        let mut session_guard = self
            .session_paths
            .lock()
            .map_err(|_| ActivatorError::Failed("session lock poisoned".into()))?;

        let mut res = DeactivationResult::default();
        let mut deactivated_keys: HashSet<String> = HashSet::new();

        for target in targets {
            if is_protected_target(target) {
                res.skipped_system.push(target.face_id.clone());
                continue;
            }

            let full_path = win32_font_path(&target.face_id.path);
            let norm = normalize_path_key(&full_path);

            if deactivated_keys.contains(&norm) {
                res.deactivated.push(target.face_id.clone());
                continue;
            }

            let matched = session_guard
                .iter()
                .find(|p| normalize_path_key(p) == norm)
                .cloned();
            let Some(tracked_path) = matched else {
                res.already_inactive.push(target.face_id.clone());
                continue;
            };

            session_guard.remove(&tracked_path);
            let _ = platform::remove_font_resource_until_zero(&tracked_path);
            deactivated_keys.insert(norm);
            res.deactivated.push(target.face_id.clone());
        }

        drop(session_guard);

        if !res.deactivated.is_empty() {
            res.changed = true;
            platform::broadcast_font_change();
        }
        Ok(res)
    }

    fn cleanup_session_activations(&self) -> Result<usize, ActivatorError> {
        let drained: Vec<PathBuf> = {
            let mut guard = self
                .session_paths
                .lock()
                .map_err(|_| ActivatorError::Failed("session lock poisoned".into()))?;
            guard.drain().collect()
        };

        if drained.is_empty() {
            return Ok(0);
        }

        let count = drained.len();
        for path in drained {
            let _ = platform::remove_font_resource_until_zero(&path);
        }
        platform::broadcast_font_change();
        Ok(count)
    }

    fn reconcile_startup(&self) -> Result<Vec<PathBuf>, ActivatorError> {
        let entries = platform::enum_hkcu_fonts()?;
        let mut seen = HashSet::new();
        let mut reloaded = Vec::new();

        for entry in entries {
            if !has_path_separator(&entry.path) {
                continue;
            }
            let path = win32_font_path(Path::new(&entry.path));
            if is_windows_managed_font_path(&path) {
                continue;
            }
            if !path.is_file() {
                continue;
            }
            let norm = normalize_path_key(&path);
            if !seen.insert(norm) {
                continue;
            }
            if platform::add_font_resource(&path) > 0 {
                reloaded.push(path);
            }
        }

        if !reloaded.is_empty() {
            platform::broadcast_font_change();
        }
        Ok(reloaded)
    }

    fn repair_registry(
        &self,
        dry_run: bool,
        backups_dir: &Path,
    ) -> Result<RepairRegistryReport, ActivatorError> {
        let entries = platform::enum_hkcu_fonts()?;
        let actions = plan_registry_repair(
            &entries,
            system_fonts_dir().as_deref(),
            user_fonts_dir().as_deref(),
            |p| p.exists(),
        );

        if dry_run || actions.is_empty() {
            return Ok(RepairRegistryReport {
                dry_run,
                actions,
                backup_path: None,
                applied_count: 0,
            });
        }

        // Write timestamped JSON backup of all affected HKCU values BEFORE any registry writes.
        let affected_names: HashSet<String> = actions
            .iter()
            .map(|a| a.value_name.to_ascii_lowercase())
            .collect();
        let affected: Vec<RegistryValue> = entries
            .iter()
            .filter(|v| affected_names.contains(&v.name.to_ascii_lowercase()))
            .cloned()
            .collect();
        let backup_path = write_registry_backup(backups_dir, &affected)?;

        let key_guard = platform::open_hkcu_fonts_write()?;
        let mut applied_count = 0usize;

        for action in &actions {
            match action.kind {
                RepairActionKind::RemoveDuplicate | RepairActionKind::RemoveBrokenTarget => {
                    if platform::delete_hkcu_value(&key_guard, &action.value_name)? {
                        applied_count += 1;
                    }
                }
                RepairActionKind::CompactOrphanNumber => {
                    if let Some(ref new_name) = action.new_value_name {
                        platform::set_hkcu_value(&key_guard, new_name, &action.target_path)?;
                        let _ = platform::delete_hkcu_value(&key_guard, &action.value_name)?;
                        applied_count += 1;
                    }
                }
            }
        }

        drop(key_guard);

        if applied_count > 0 {
            platform::broadcast_font_change();
        }

        Ok(RepairRegistryReport {
            dry_run: false,
            actions,
            backup_path: Some(backup_path),
            applied_count,
        })
    }

    fn list_active_persistent_paths(&self) -> Result<Vec<PathBuf>, ActivatorError> {
        let entries = platform::enum_hkcu_fonts()?;
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for entry in entries {
            if !has_path_separator(&entry.path) {
                continue;
            }
            let path = win32_font_path(Path::new(&entry.path));
            if is_system_font_path(&path) {
                continue;
            }
            let norm = normalize_path_key(&path);
            if seen.insert(norm) {
                out.push(path);
            }
        }
        Ok(out)
    }

    fn list_session_active_paths(&self) -> Result<Vec<PathBuf>, ActivatorError> {
        let guard = self
            .session_paths
            .lock()
            .map_err(|_| ActivatorError::Failed("session lock poisoned".into()))?;
        Ok(guard.iter().cloned().collect())
    }
}

#[cfg(windows)]
mod platform {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    use font_core::activator::{ActivatorError, RegistryValue};
    use windows::Win32::Foundation::{
        ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, LPARAM,
        WIN32_ERROR, WPARAM,
    };
    use windows::Win32::Graphics::Gdi::{AddFontResourceW, RemoveFontResourceW};
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_EXPAND_SZ, REG_SZ, REG_VALUE_TYPE,
        RegCloseKey, RegCreateKeyW, RegDeleteValueW, RegEnumValueW, RegOpenKeyExW, RegSetValueExW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        HWND_BROADCAST, SendNotifyMessageW, WM_FONTCHANGE,
    };
    use windows::core::{PCWSTR, PWSTR};

    use super::{HKCU_FONTS_KEY, MAX_REMOVE_FONT_ITERATIONS};

    /// RAII handle guard ensuring `RegCloseKey` is always called.
    pub struct RegKeyGuard(HKEY);

    impl Drop for RegKeyGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `self.0` is an open HKEY acquired from RegOpenKeyExW/RegCreateKeyExW.
                let _ = unsafe { RegCloseKey(self.0) };
            }
        }
    }

    fn to_wide_null(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    fn str_to_wide_null(s: &str) -> Vec<u16> {
        to_wide_null(OsStr::new(s))
    }

    pub fn add_font_resource(path: &Path) -> i32 {
        let wide = to_wide_null(path.as_os_str());
        // SAFETY: `wide` is a valid null-terminated UTF-16 string.
        unsafe { AddFontResourceW(PCWSTR(wide.as_ptr())) }
    }

    pub fn remove_font_resource_until_zero(path: &Path) -> usize {
        let wide = to_wide_null(path.as_os_str());
        let mut drained = 0usize;
        for _ in 0..MAX_REMOVE_FONT_ITERATIONS {
            // SAFETY: `wide` is a valid null-terminated UTF-16 string.
            let removed = unsafe { RemoveFontResourceW(PCWSTR(wide.as_ptr())) };
            if !removed.as_bool() {
                break;
            }
            drained += 1;
        }
        drained
    }

    pub fn broadcast_font_change() {
        // SAFETY: Non-blocking broadcast of WM_FONTCHANGE to top-level windows.
        let _ = unsafe { SendNotifyMessageW(HWND_BROADCAST, WM_FONTCHANGE, WPARAM(0), LPARAM(0)) };
    }

    pub fn open_hkcu_fonts_read() -> Result<Option<RegKeyGuard>, ActivatorError> {
        let subkey = str_to_wide_null(HKCU_FONTS_KEY);
        let mut hkey = HKEY::default();
        // SAFETY: Opens HKCU\...\Fonts read-only; never touches HKLM.
        let status = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                None,
                KEY_READ,
                &mut hkey,
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if status != ERROR_SUCCESS {
            return Err(ActivatorError::Failed(format!(
                "RegOpenKeyExW(HKCU\\{HKCU_FONTS_KEY}) failed with Win32 error {}",
                status.0
            )));
        }
        Ok(Some(RegKeyGuard(hkey)))
    }

    pub fn open_hkcu_fonts_write() -> Result<RegKeyGuard, ActivatorError> {
        let subkey = str_to_wide_null(HKCU_FONTS_KEY);
        let mut hkey = HKEY::default();
        // SAFETY: Opens HKCU\...\Fonts under HKEY_CURRENT_USER only (never HKLM).
        let status = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                None,
                KEY_READ | KEY_SET_VALUE,
                &mut hkey,
            )
        };
        if status == ERROR_SUCCESS {
            return Ok(RegKeyGuard(hkey));
        }
        if status == ERROR_FILE_NOT_FOUND {
            // SAFETY: Creates HKCU\...\Fonts under HKEY_CURRENT_USER if absent.
            let create_status =
                unsafe { RegCreateKeyW(HKEY_CURRENT_USER, PCWSTR(subkey.as_ptr()), &mut hkey) };
            if create_status == ERROR_SUCCESS {
                return Ok(RegKeyGuard(hkey));
            }
            return Err(ActivatorError::Failed(format!(
                "RegCreateKeyW(HKCU\\{HKCU_FONTS_KEY}) failed with Win32 error {}",
                create_status.0
            )));
        }
        Err(ActivatorError::Failed(format!(
            "RegOpenKeyExW(HKCU\\{HKCU_FONTS_KEY}) failed with Win32 error {}",
            status.0
        )))
    }

    pub fn enum_hkcu_fonts() -> Result<Vec<RegistryValue>, ActivatorError> {
        let Some(guard) = open_hkcu_fonts_read()? else {
            return Ok(Vec::new());
        };

        let mut values = Vec::new();
        let mut index: u32 = 0;
        let mut name_buf: Vec<u16> = vec![0u16; 512];
        let mut data_buf: Vec<u8> = vec![0u8; 2048];

        loop {
            let mut name_len = name_buf.len() as u32;
            let mut data_len = data_buf.len() as u32;
            let mut value_type: u32 = 0;

            // SAFETY: Buffers and lengths match; `guard.0` is an open HKCU key handle.
            let status: WIN32_ERROR = unsafe {
                RegEnumValueW(
                    guard.0,
                    index,
                    Some(PWSTR(name_buf.as_mut_ptr())),
                    &mut name_len,
                    None,
                    Some(&mut value_type),
                    Some(data_buf.as_mut_ptr()),
                    Some(&mut data_len),
                )
            };

            if status == ERROR_NO_MORE_ITEMS {
                break;
            }
            if status == ERROR_MORE_DATA {
                if name_len as usize >= name_buf.len() {
                    name_buf.resize(name_buf.len().saturating_mul(2).max(1024), 0);
                }
                if data_len as usize > data_buf.len() {
                    data_buf.resize((data_len as usize).saturating_add(64), 0);
                }
                continue;
            }
            if status != ERROR_SUCCESS {
                return Err(ActivatorError::Failed(format!(
                    "RegEnumValueW failed at index {index} with Win32 error {}",
                    status.0
                )));
            }

            index += 1;

            let rtype = REG_VALUE_TYPE(value_type);
            if rtype != REG_SZ && rtype != REG_EXPAND_SZ {
                continue;
            }

            let name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
            let raw_bytes = &data_buf[..data_len as usize];
            let path = decode_utf16le_sz(raw_bytes);
            if !name.is_empty() && !path.is_empty() {
                values.push(RegistryValue { name, path });
            }
        }

        Ok(values)
    }

    fn decode_utf16le_sz(bytes: &[u8]) -> String {
        let mut units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&pair| u16::from_le_bytes(pair))
            .collect();
        while units.last() == Some(&0) {
            units.pop();
        }
        String::from_utf16_lossy(&units)
    }

    pub fn set_hkcu_value(
        guard: &RegKeyGuard,
        name: &str,
        path: &str,
    ) -> Result<(), ActivatorError> {
        let name_wide = str_to_wide_null(name);
        let path_wide = str_to_wide_null(path);
        let path_bytes: Vec<u8> = path_wide.iter().flat_map(|u| u.to_le_bytes()).collect();

        // SAFETY: `guard.0` is an open HKCU key with KEY_SET_VALUE; wide strings are null-terminated.
        let status = unsafe {
            RegSetValueExW(
                guard.0,
                PCWSTR(name_wide.as_ptr()),
                None,
                REG_SZ,
                Some(&path_bytes),
            )
        };
        if status != ERROR_SUCCESS {
            return Err(ActivatorError::Failed(format!(
                "RegSetValueExW('{name}') failed with Win32 error {}",
                status.0
            )));
        }
        Ok(())
    }

    pub fn delete_hkcu_value(guard: &RegKeyGuard, name: &str) -> Result<bool, ActivatorError> {
        let name_wide = str_to_wide_null(name);
        // SAFETY: `guard.0` is an open HKCU key with KEY_SET_VALUE; `name_wide` is null-terminated.
        let status = unsafe { RegDeleteValueW(guard.0, PCWSTR(name_wide.as_ptr())) };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(false);
        }
        if status != ERROR_SUCCESS {
            return Err(ActivatorError::Failed(format!(
                "RegDeleteValueW('{name}') failed with Win32 error {}",
                status.0
            )));
        }
        Ok(true)
    }

    pub fn delete_hkcu_value_standalone(name: &str) -> Result<bool, ActivatorError> {
        let guard = open_hkcu_fonts_write()?;
        delete_hkcu_value(&guard, name)
    }
}

#[cfg(not(windows))]
mod platform {
    use std::path::Path;

    use font_core::activator::{ActivatorError, RegistryValue};

    use super::WinFontsError;

    pub struct RegKeyGuard;

    pub fn add_font_resource(_path: &Path) -> i32 {
        0
    }

    pub fn remove_font_resource_until_zero(_path: &Path) -> usize {
        0
    }

    pub fn broadcast_font_change() {}

    pub fn open_hkcu_fonts_write() -> Result<RegKeyGuard, ActivatorError> {
        Err(ActivatorError::Failed(
            WinFontsError::UnsupportedPlatform.to_string(),
        ))
    }

    pub fn enum_hkcu_fonts() -> Result<Vec<RegistryValue>, ActivatorError> {
        Ok(Vec::new())
    }

    pub fn set_hkcu_value(
        _guard: &RegKeyGuard,
        _name: &str,
        _path: &str,
    ) -> Result<(), ActivatorError> {
        Err(ActivatorError::Failed(
            WinFontsError::UnsupportedPlatform.to_string(),
        ))
    }

    pub fn delete_hkcu_value(_guard: &RegKeyGuard, _name: &str) -> Result<bool, ActivatorError> {
        Err(ActivatorError::Failed(
            WinFontsError::UnsupportedPlatform.to_string(),
        ))
    }

    pub fn delete_hkcu_value_standalone(_name: &str) -> Result<bool, ActivatorError> {
        Ok(false)
    }
}
