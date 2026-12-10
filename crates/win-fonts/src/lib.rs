//! Windows font plumbing.
//!
//! This crate is the only place allowed to touch the Win32 font APIs and the
//! per-user font registry (`docs/adr/0003-three-crate-workspace.md`). Planned
//! surface (see `.trellis/research/reference-fontmanager.md`):
//!
//! - **Activate**: `AddFontResourceW(path)` + a `REG_SZ` value under
//!   `HKCU\Software\Microsoft\Windows NT\CurrentVersion\Fonts` pointing at the
//!   full path, then one `WM_FONTCHANGE` broadcast per batch.
//! - **Deactivate**: remove the HKCU value, `RemoveFontResourceW(path)`.
//! - **Session activation**: `AddFontResourceW` only, reverted on exit.
//! - HKLM entries and `%SystemRoot%\Fonts` are read-only.
//!
//! Nothing is implemented yet; the module exists so the crate boundary is in
//! place before the first ticket.

/// Registry key (under `HKEY_CURRENT_USER`) that lists per-user fonts.
pub const HKCU_FONTS_KEY: &str = r"Software\Microsoft\Windows NT\CurrentVersion\Fonts";

/// Per-user font directory, relative to `%LOCALAPPDATA%`.
pub const USER_FONTS_DIR: &str = r"Microsoft\Windows\Fonts";
