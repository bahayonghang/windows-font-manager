//! Window material resolution (design-atlas `gpui-windows.md` R1 table) and
//! DWM dark-mode synchronization.
//!
//! [`resolve`] is a pure function over OS facts and user preferences so every
//! precedence row is unit-tested; [`probe`] reads OS facts from documented
//! Win32/WinRT APIs; [`sync_dwm_dark_mode`] keeps `DWMWA_USE_IMMERSIVE_DARK_MODE`
//! synchronized with the active theme.

use font_core::model::{BackdropPref, LanguagePref, ThemeModePref};
use gpui_kit::{Window, WindowBackgroundAppearance};

use crate::i18n::{StrKey, tr};

/// First Windows build with `DWMWA_SYSTEMBACKDROP_TYPE` (Windows 11 22H2).
pub const MICA_MIN_BUILD: u32 = 22621;

/// What the window and root surface paint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Material {
    /// Windows 11 Mica backdrop; the root paints transparent.
    Mica,
    /// Windows 11 Mica Alt backdrop (tabbed/stronger tint); the root paints transparent.
    MicaAlt,
    /// Solid `window-bg`, every surface pre-composited (`alpha == 1.0`).
    Opaque,
}

impl Material {
    pub fn window_background(self) -> WindowBackgroundAppearance {
        match self {
            Material::Mica => WindowBackgroundAppearance::MicaBackdrop,
            Material::MicaAlt => WindowBackgroundAppearance::MicaAltBackdrop,
            Material::Opaque => WindowBackgroundAppearance::Opaque,
        }
    }

    pub fn is_opaque(self) -> bool {
        matches!(self, Material::Opaque)
    }

    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        self.label_for(LanguagePref::ZhCn)
    }

    pub fn label_for(self, lang: LanguagePref) -> &'static str {
        match self {
            Material::Mica => "Mica",
            Material::MicaAlt => "Mica Alt",
            Material::Opaque => tr(lang, StrKey::MaterialOpaque),
        }
    }
}

/// OS facts the material decision depends on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OsFacts {
    /// `SPI_GETHIGHCONTRAST` has `HCF_HIGHCONTRASTON`.
    pub high_contrast: bool,
    /// `UISettings.AdvancedEffectsEnabled` (Settings > Personalization > Colors > Transparency effects).
    pub transparency_effects: bool,
    /// Real OS build from `RtlGetVersion`; `None` when unknown.
    pub os_build: Option<u32>,
    /// Process-level or in-app "reduce transparency" override.
    pub reduce_transparency: bool,
    /// `SPI_GETCLIENTAREAANIMATION` is off.
    pub reduce_motion: bool,
}

impl OsFacts {
    /// Combine OS facts with the user's persisted `reduce_transparency` preference.
    pub fn with_reduce_transparency(mut self, reduce_transparency: bool) -> Self {
        self.reduce_transparency = self.reduce_transparency || reduce_transparency;
        self
    }

    /// Whether the host OS can render Mica / Mica Alt at all (for stratifying pickers).
    #[allow(dead_code)]
    pub fn supports_mica(self) -> bool {
        !self.high_contrast
            && self.transparency_effects
            && matches!(self.os_build, Some(build) if build >= MICA_MIN_BUILD)
    }
}

/// R1 material resolution table (first match wins):
/// 1. `high_contrast` -> `Opaque`
/// 2. `theme_pref == Oled` -> `Opaque`
/// 3. `reduce_transparency` -> `Opaque`
/// 4. `!transparency_effects` -> `Opaque`
/// 5. `os_build < 22621 || None` -> `Opaque`
/// 6. `backdrop_pref == Solid` -> `Opaque`
/// 7. `backdrop_pref == MicaAlt` -> `MicaAlt`
/// 8. `Mica`
pub fn resolve(
    facts: &OsFacts,
    theme_pref: ThemeModePref,
    backdrop_pref: BackdropPref,
) -> Material {
    if facts.high_contrast {
        return Material::Opaque;
    }
    if theme_pref == ThemeModePref::Oled {
        return Material::Opaque;
    }
    if facts.reduce_transparency {
        return Material::Opaque;
    }
    if !facts.transparency_effects {
        return Material::Opaque;
    }
    if !matches!(facts.os_build, Some(build) if build >= MICA_MIN_BUILD) {
        return Material::Opaque;
    }
    match backdrop_pref {
        BackdropPref::Solid => Material::Opaque,
        BackdropPref::MicaAlt => Material::MicaAlt,
        BackdropPref::Mica => Material::Mica,
    }
}

/// Synchronize the Win32 DWM immersive dark-mode attribute (`DWMWA_USE_IMMERSIVE_DARK_MODE`)
/// with the active theme mode so Mica tint and window border chrome stay aligned.
///
/// Called at four moments:
/// 1. Before first frame (`AppShell::new`)
/// 2. Inside `observe_window_appearance`
/// 3. Inside `observe_window_activation`
/// 4. On every appearance setting change (`theme::apply_appearance`)
pub fn sync_dwm_dark_mode(window: &Window, is_dark: bool) {
    platform::sync_dwm_dark_mode(window, is_dark);
}

/// Read the OS facts. Debug builds honour `WFM_FORCE_OPAQUE=1` and
/// `WFM_OS_BUILD=<n>` so the fallback path can be exercised on Windows 11.
pub fn probe() -> OsFacts {
    let mut facts = platform::probe();
    if cfg!(debug_assertions) {
        if std::env::var_os("WFM_FORCE_OPAQUE").is_some_and(|v| v == "1") {
            facts.reduce_transparency = true;
        }
        if let Some(build) = std::env::var("WFM_OS_BUILD")
            .ok()
            .and_then(|v| v.parse().ok())
        {
            facts.os_build = Some(build);
        }
    }
    facts
}

#[cfg(windows)]
mod platform {
    use super::OsFacts;
    use gpui_kit::Window;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::UI::ViewManagement::UISettings;
    use windows::Wdk::System::SystemServices::RtlGetVersion;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
    use windows::Win32::System::SystemInformation::OSVERSIONINFOW;
    use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
        SystemParametersInfoW,
    };
    use windows::core::BOOL;

    pub fn probe() -> OsFacts {
        OsFacts {
            high_contrast: high_contrast(),
            transparency_effects: transparency_effects(),
            os_build: os_build(),
            reduce_transparency: false,
            reduce_motion: !client_area_animation(),
        }
    }

    pub fn sync_dwm_dark_mode(window: &Window, is_dark: bool) {
        let Ok(handle) = HasWindowHandle::window_handle(window) else {
            return;
        };
        let RawWindowHandle::Win32(win32) = handle.as_raw() else {
            return;
        };
        let hwnd = HWND(win32.hwnd.get() as *mut core::ffi::c_void);
        let value = BOOL(i32::from(is_dark));
        // SAFETY: `hwnd` is obtained from the live GPUI window handle and `value`
        // is a valid 4-byte Win32 `BOOL` matching `DWMWA_USE_IMMERSIVE_DARK_MODE`.
        let _ = unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&raw const value).cast(),
                size_of::<BOOL>() as u32,
            )
        };
    }

    fn os_build() -> Option<u32> {
        let mut info = OSVERSIONINFOW {
            dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
            ..Default::default()
        };
        // SAFETY: `info` is a valid, correctly sized OSVERSIONINFOW.
        let status = unsafe { RtlGetVersion(&mut info) };
        status.is_ok().then_some(info.dwBuildNumber)
    }

    fn high_contrast() -> bool {
        let mut hc = HIGHCONTRASTW {
            cbSize: size_of::<HIGHCONTRASTW>() as u32,
            ..Default::default()
        };
        // SAFETY: `hc` is a valid HIGHCONTRASTW whose cbSize matches uiParam.
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_GETHIGHCONTRAST,
                hc.cbSize,
                Some(&mut hc as *mut _ as *mut _),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        };
        ok.is_ok() && hc.dwFlags.contains(HCF_HIGHCONTRASTON)
    }

    fn client_area_animation() -> bool {
        let mut enabled = BOOL(1);
        // SAFETY: SPI_GETCLIENTAREAANIMATION writes one BOOL.
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                Some(&mut enabled as *mut _ as *mut _),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        };
        ok.is_err() || enabled.as_bool()
    }

    fn transparency_effects() -> bool {
        UISettings::new()
            .and_then(|s| s.AdvancedEffectsEnabled())
            .unwrap_or(true)
    }
}

#[cfg(not(windows))]
mod platform {
    use super::OsFacts;
    use gpui_kit::Window;

    pub fn probe() -> OsFacts {
        OsFacts {
            high_contrast: false,
            transparency_effects: false,
            os_build: None,
            reduce_transparency: false,
            reduce_motion: false,
        }
    }

    pub fn sync_dwm_dark_mode(_window: &Window, _is_dark: bool) {}
}

#[cfg(test)]
mod tests {
    use font_core::model::{BackdropPref, ThemeModePref};
    use gpui_kit::WindowBackgroundAppearance;

    use super::{MICA_MIN_BUILD, Material, OsFacts, resolve};

    fn win11() -> OsFacts {
        OsFacts {
            high_contrast: false,
            transparency_effects: true,
            os_build: Some(26100),
            reduce_transparency: false,
            reduce_motion: false,
        }
    }

    #[test]
    fn windows_11_resolves_mica_mica_alt_and_solid_preferences() {
        assert_eq!(
            resolve(&win11(), ThemeModePref::System, BackdropPref::Mica),
            Material::Mica
        );
        assert_eq!(
            resolve(&win11(), ThemeModePref::Dark, BackdropPref::MicaAlt),
            Material::MicaAlt
        );
        assert_eq!(
            resolve(&win11(), ThemeModePref::Light, BackdropPref::Solid),
            Material::Opaque
        );

        let edge = OsFacts {
            os_build: Some(MICA_MIN_BUILD),
            ..win11()
        };
        assert_eq!(
            resolve(&edge, ThemeModePref::System, BackdropPref::Mica),
            Material::Mica
        );
        assert_eq!(
            resolve(&edge, ThemeModePref::System, BackdropPref::MicaAlt),
            Material::MicaAlt
        );
    }

    #[test]
    fn r1_precedence_forces_opaque_for_every_override() {
        // 1) high_contrast beats everything including Mica / MicaAlt.
        let hc = OsFacts {
            high_contrast: true,
            ..win11()
        };
        assert_eq!(
            resolve(&hc, ThemeModePref::System, BackdropPref::MicaAlt),
            Material::Opaque
        );

        // 2) OLED Pure Black unconditionally forces Opaque even on Windows 11 with MicaAlt.
        assert_eq!(
            resolve(&win11(), ThemeModePref::Oled, BackdropPref::Mica),
            Material::Opaque
        );
        assert_eq!(
            resolve(&win11(), ThemeModePref::Oled, BackdropPref::MicaAlt),
            Material::Opaque
        );

        // 3) reduce_transparency -> Opaque
        let rt = OsFacts {
            reduce_transparency: true,
            ..win11()
        };
        assert_eq!(
            resolve(&rt, ThemeModePref::System, BackdropPref::MicaAlt),
            Material::Opaque
        );

        // 4) !transparency_effects -> Opaque
        let no_fx = OsFacts {
            transparency_effects: false,
            ..win11()
        };
        assert_eq!(
            resolve(&no_fx, ThemeModePref::Light, BackdropPref::Mica),
            Material::Opaque
        );

        // 5) os_build < 22621 or None -> Opaque
        for build in [Some(MICA_MIN_BUILD - 1), Some(19045), None] {
            let legacy = OsFacts {
                os_build: build,
                ..win11()
            };
            assert_eq!(
                resolve(&legacy, ThemeModePref::System, BackdropPref::MicaAlt),
                Material::Opaque,
                "build={build:?}"
            );
        }

        // 6) backdrop_pref == Solid -> Opaque
        assert_eq!(
            resolve(&win11(), ThemeModePref::System, BackdropPref::Solid),
            Material::Opaque
        );
    }

    #[test]
    fn material_maps_to_gpui_window_background_appearances() {
        assert_eq!(
            Material::Mica.window_background(),
            WindowBackgroundAppearance::MicaBackdrop
        );
        assert_eq!(
            Material::MicaAlt.window_background(),
            WindowBackgroundAppearance::MicaAltBackdrop
        );
        assert_eq!(
            Material::Opaque.window_background(),
            WindowBackgroundAppearance::Opaque
        );
        assert!(!Material::Mica.is_opaque());
        assert!(!Material::MicaAlt.is_opaque());
        assert!(Material::Opaque.is_opaque());
    }

    #[test]
    fn with_reduce_transparency_preserves_existing_override() {
        let base = win11();
        assert!(base.supports_mica());
        assert!(base.with_reduce_transparency(true).reduce_transparency);
        assert!(
            OsFacts {
                reduce_transparency: true,
                ..base
            }
            .with_reduce_transparency(false)
            .reduce_transparency
        );
    }
}
