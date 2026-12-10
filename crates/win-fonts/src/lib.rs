//! Windows font plumbing (`ADR-0003` / `ADR-0005`).
//!
//! This crate is the only place allowed to touch the Win32 font APIs and the
//! per-user font registry:
//! - **Activate**: `AddFontResourceW(path)` + a `REG_SZ` value under
//!   `HKCU\Software\Microsoft\Windows NT\CurrentVersion\Fonts` pointing at the
//!   full path, then one `WM_FONTCHANGE` broadcast per batch.
//! - **Deactivate**: remove the HKCU value, `RemoveFontResourceW(path)`.
//! - **Session activation**: `AddFontResourceW` only, reverted on exit.
//! - HKLM entries and `%SystemRoot%\Fonts` are read-only.

use std::collections::HashSet;

use font_core::activator::{ActivationMode, ActivatorError, FontActivator};
use font_core::model::FaceId;
use thiserror::Error;

/// Registry key (under `HKEY_CURRENT_USER`) that lists per-user fonts.
pub const HKCU_FONTS_KEY: &str = r"Software\Microsoft\Windows NT\CurrentVersion\Fonts";

/// Per-user font directory, relative to `%LOCALAPPDATA%`.
pub const USER_FONTS_DIR: &str = r"Microsoft\Windows\Fonts";

#[derive(Debug, Error)]
pub enum WinFontsError {
    #[error("Win32 font activation is not yet implemented")]
    NotImplemented,
}

/// Win32 font activator boundary (concrete Win32 GDI/registry calls land in T04).
#[derive(Debug, Default)]
pub struct WinFontsActivator;

impl WinFontsActivator {
    pub fn new() -> Self {
        Self
    }
}

impl FontActivator for WinFontsActivator {
    fn activate(&self, _face: &FaceId, _mode: ActivationMode) -> Result<(), ActivatorError> {
        Err(ActivatorError::Failed(
            WinFontsError::NotImplemented.to_string(),
        ))
    }

    fn deactivate(&self, _face: &FaceId) -> Result<(), ActivatorError> {
        Err(ActivatorError::Failed(
            WinFontsError::NotImplemented.to_string(),
        ))
    }

    fn active_face_keys(&self) -> Result<HashSet<String>, ActivatorError> {
        // Real HKCU registry enumeration lands in T04.
        Ok(HashSet::new())
    }
}
