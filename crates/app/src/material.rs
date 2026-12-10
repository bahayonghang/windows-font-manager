//! Window material resolution (design-atlas `gpui-windows.md` R1 table, subset).
//!
//! [`resolve`] is a pure function over OS facts so the decision is unit-tested;
//! [`probe`] reads those facts from documented Win32/WinRT APIs.

use gpui_kit::WindowBackgroundAppearance;

/// First Windows build with `DWMWA_SYSTEMBACKDROP_TYPE` (Windows 11 22H2).
pub const MICA_MIN_BUILD: u32 = 22621;

/// What the window and root surface paint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Material {
    /// The OS samples the wallpaper; the root paints nothing.
    Mica,
    /// Solid `window-bg`, every surface pre-composited (`alpha == 1.0`).
    Opaque,
}

impl Material {
    pub fn window_background(self) -> WindowBackgroundAppearance {
        match self {
            Material::Mica => WindowBackgroundAppearance::MicaBackdrop,
            Material::Opaque => WindowBackgroundAppearance::Opaque,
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
    /// In-app "reduce transparency" (no settings page yet, so always `false`).
    pub reduce_transparency: bool,
    /// `SPI_GETCLIENTAREAANIMATION` is off.
    pub reduce_motion: bool,
}

/// R1 table, first match wins. OLED Pure Black, Acrylic and HyperGlass rows are
/// not wired yet (no theme setting exists).
pub fn resolve(facts: &OsFacts) -> Material {
    if facts.high_contrast || facts.reduce_transparency || !facts.transparency_effects {
        return Material::Opaque;
    }
    match facts.os_build {
        Some(build) if build >= MICA_MIN_BUILD => Material::Mica,
        _ => Material::Opaque,
    }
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
    use windows::UI::ViewManagement::UISettings;
    use windows::Wdk::System::SystemServices::RtlGetVersion;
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

    pub fn probe() -> OsFacts {
        OsFacts {
            high_contrast: false,
            transparency_effects: false,
            os_build: None,
            reduce_transparency: false,
            reduce_motion: false,
        }
    }
}

#[cfg(test)]
mod tests {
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
    fn windows_11_with_transparency_gets_mica() {
        assert_eq!(resolve(&win11()), Material::Mica);
        let edge = OsFacts {
            os_build: Some(MICA_MIN_BUILD),
            ..win11()
        };
        assert_eq!(resolve(&edge), Material::Mica);
    }

    #[test]
    fn every_override_falls_back_to_opaque() {
        for facts in [
            OsFacts {
                high_contrast: true,
                ..win11()
            },
            OsFacts {
                transparency_effects: false,
                ..win11()
            },
            OsFacts {
                reduce_transparency: true,
                ..win11()
            },
            OsFacts {
                os_build: Some(MICA_MIN_BUILD - 1),
                ..win11()
            },
            OsFacts {
                os_build: None,
                ..win11()
            },
        ] {
            assert_eq!(resolve(&facts), Material::Opaque, "{facts:?}");
        }
    }
}
