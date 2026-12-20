//! The single design-token module (`DESIGN.md`, `style:native-glass`).
//!
//! Every colour literal, font family and text size in the app lives here; the
//! style guard (`tests/style_guard.rs`) fails the build otherwise. Values come
//! from `design-atlas` (`style:native-glass` Colourway Dial) across all six
//! chromatic accent presets and all six contrast groups
//! (`{light, dark, oled} x {translucent-reference, opaque-fallback}`).

use std::sync::{Arc, LazyLock, RwLock};

#[allow(unused_imports)]
pub use font_core::model::{
    AccentPreset, AppearanceConfig, BackdropPref, ThemeModePref, UiScalePref,
};
use font_core::model::{TagColorKey, normalize_font_family};
use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::*;

use crate::material::{self, Material, OsFacts};

// ---------------------------------------------------------------------------
// Colour
// ---------------------------------------------------------------------------

/// A colour and its alpha, kept together so a fill and its alpha cannot drift.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tint {
    pub rgb: u32,
    pub alpha: f32,
}

impl Tint {
    pub const fn solid(rgb: u32) -> Self {
        Self { rgb, alpha: 1.0 }
    }

    pub const fn alpha(rgb: u32, alpha: f32) -> Self {
        Self { rgb, alpha }
    }

    fn channels(self) -> [u8; 3] {
        [
            (self.rgb >> 16) as u8,
            (self.rgb >> 8) as u8,
            self.rgb as u8,
        ]
    }

    pub fn color(self) -> Hsla {
        let [r, g, b] = self.channels();
        Hsla::from(Rgba {
            r: r as f32 / 255.0,
            g: g as f32 / 255.0,
            b: b as f32 / 255.0,
            a: self.alpha,
        })
    }

    /// Source-over composite onto an opaque colour (per-channel sRGB, rounded).
    #[cfg(test)]
    pub fn over(self, ground: Tint) -> Tint {
        let fg = self.channels();
        let bg = ground.channels();
        let mix = |i: usize| {
            (fg[i] as f32 * self.alpha + bg[i] as f32 * (1.0 - self.alpha)).round() as u32
        };
        Tint::solid((mix(0) << 16) | (mix(1) << 8) | mix(2))
    }
}

/// Fully transparent: the root ground under Mica / Mica Alt.
pub fn clear() -> Hsla {
    transparent_black()
}

/// Resolved concrete appearance mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Light,
    Dark,
    /// OLED Pure Black (`#000000`): always opaque (`alpha == 1.0`).
    Oled,
}

impl Mode {
    pub const fn is_dark(self) -> bool {
        matches!(self, Mode::Dark | Mode::Oled)
    }
}

/// Resolve a persisted [`ThemeModePref`] against the OS window appearance.
pub fn resolve_mode(pref: ThemeModePref, system_appearance: WindowAppearance) -> Mode {
    match pref {
        ThemeModePref::Light => Mode::Light,
        ThemeModePref::Dark => Mode::Dark,
        ThemeModePref::Oled => Mode::Oled,
        ThemeModePref::System => match system_appearance {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Mode::Dark,
            WindowAppearance::Light | WindowAppearance::VibrantLight => Mode::Light,
        },
    }
}

/// Accent roles for one [`AccentPreset`] across Light, Dark, and OLED groups.
#[derive(Debug, Clone, Copy)]
struct PresetAccents {
    light_accent: u32,
    light_accent_text: u32,
    light_on_accent: u32,
    light_sel_opaque: u32,
    dark_accent: u32,
    dark_accent_text: u32,
    dark_on_accent: u32,
    dark_sel_opaque: u32,
    oled_sel: u32,
}

const fn preset_accents(preset: AccentPreset) -> PresetAccents {
    match preset {
        AccentPreset::FluentBlue => PresetAccents {
            light_accent: 0x005FB8,
            light_accent_text: 0x0054A6,
            light_on_accent: 0xFFFFFF,
            light_sel_opaque: 0xDBE7F1,
            dark_accent: 0x60CDFF,
            dark_accent_text: 0x76D4FF,
            dark_on_accent: 0x101418,
            dark_sel_opaque: 0x334750,
            oled_sel: 0x1A2E37,
        },
        AccentPreset::Terracotta => PresetAccents {
            light_accent: 0x9E3E14,
            light_accent_text: 0x8C3510,
            light_on_accent: 0xFFFFFF,
            light_sel_opaque: 0xEEE3DE,
            dark_accent: 0xF2A072,
            dark_accent_text: 0xF6B089,
            dark_on_accent: 0x101418,
            dark_sel_opaque: 0x4D3E36,
            oled_sel: 0x35261E,
        },
        AccentPreset::Emerald => PresetAccents {
            light_accent: 0x0E6B47,
            light_accent_text: 0x0B5C3C,
            light_on_accent: 0xFFFFFF,
            light_sel_opaque: 0xDDE8E4,
            dark_accent: 0x62D9A6,
            dark_accent_text: 0x78E1B4,
            dark_on_accent: 0x101418,
            dark_sel_opaque: 0x334940,
            oled_sel: 0x1B3027,
        },
        AccentPreset::Violet => PresetAccents {
            light_accent: 0x6B3FA0,
            light_accent_text: 0x5E3590,
            light_on_accent: 0xFFFFFF,
            light_sel_opaque: 0xE8E3EE,
            dark_accent: 0xC6A1FF,
            dark_accent_text: 0xD2B4FF,
            dark_on_accent: 0x101418,
            dark_sel_opaque: 0x453F50,
            oled_sel: 0x2D2637,
        },
        AccentPreset::Rose => PresetAccents {
            light_accent: 0xA62C4B,
            light_accent_text: 0x922440,
            light_on_accent: 0xFFFFFF,
            light_sel_opaque: 0xEFE0E4,
            dark_accent: 0xFF94AD,
            dark_accent_text: 0xFFA6BC,
            dark_on_accent: 0x101418,
            dark_sel_opaque: 0x503C41,
            oled_sel: 0x372428,
        },
        AccentPreset::Graphite => PresetAccents {
            light_accent: 0x3B4D61,
            light_accent_text: 0x314152,
            light_on_accent: 0xFFFFFF,
            light_sel_opaque: 0xE2E4E7,
            dark_accent: 0xA8BCD2,
            dark_accent_text: 0xB9CBE0,
            dark_on_accent: 0x101418,
            dark_sel_opaque: 0x404347,
            oled_sel: 0x272B2F,
        },
    }
}

/// Solid accent swatch colour for a given [`AccentPreset`] in the active [`Mode`].
///
/// Exposed so views (e.g. the Appearance Colourway Dial) never contain hex literals.
pub const fn accent_swatch(preset: AccentPreset, mode: Mode) -> Tint {
    let a = preset_accents(preset);
    match mode {
        Mode::Light => Tint::solid(a.light_accent),
        Mode::Dark | Mode::Oled => Tint::solid(a.dark_accent),
    }
}

/// Foreground, surface fill, and hairline border for semantic tags and status badges.
#[derive(Debug, Clone, Copy, PartialEq)]
#[allow(dead_code)]
pub struct BadgeTint {
    pub bg: Tint,
    pub fg: Tint,
    pub border: Tint,
}

/// Neutral selected navigation row colours for the Settings left rail.
///
/// Under Mica / Mica Alt, `bg` uses translucent `tile_bg`; under OLED Pure Black
/// and Opaque fallback, `bg` resolves to solid `tile_bg` (`alpha == 1.0`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SettingsNavSelectedTints {
    pub bg: Tint,
    pub fg: Tint,
    pub icon: Tint,
    pub pill: Tint,
}

/// Borderless ghost utility button colours for the custom title bar.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GhostButtonTints {
    pub rest_fg: Tint,
    pub rest_muted_fg: Tint,
    pub hover_bg: Tint,
    pub pressed_bg: Tint,
    pub active_bg: Tint,
    pub active_fg: Tint,
}

/// Semantic status badge categories.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum StatusKind {
    Success,
    Warning,
    Danger,
    Info,
}

/// The 17 canonical `native-glass` roles, tagged with active mode and preset.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tokens {
    pub mode: Mode,
    pub preset: AccentPreset,
    pub window_bg: Tint,
    pub content_bg: Tint,
    pub tile_bg: Tint,
    pub card_bg: Tint,
    pub bar_bg: Tint,
    pub hover: Tint,
    pub pressed: Tint,
    pub selection: Tint,
    pub border: Tint,
    pub divider: Tint,
    pub control_edge: Tint,
    pub ink: Tint,
    pub muted: Tint,
    pub accent: Tint,
    pub accent_text: Tint,
    pub on_accent: Tint,
    pub danger: Tint,
}

impl Tokens {
    /// Light, translucent reference (default `fluent-blue`).
    #[allow(dead_code)]
    pub const fn light() -> Self {
        Self::light_with(AccentPreset::FluentBlue)
    }

    /// Dark, translucent reference (default `fluent-blue`).
    #[allow(dead_code)]
    pub const fn dark() -> Self {
        Self::dark_with(AccentPreset::FluentBlue)
    }

    /// OLED Pure Black: every surface opaque (default `fluent-blue`).
    #[allow(dead_code)]
    pub const fn oled() -> Self {
        Self::oled_with(AccentPreset::FluentBlue)
    }

    /// Light, translucent reference for a chosen [`AccentPreset`] (composited over `#F3F3F3` / Mica).
    pub const fn light_with(preset: AccentPreset) -> Self {
        let a = preset_accents(preset);
        Self {
            mode: Mode::Light,
            preset,
            window_bg: Tint::solid(0xF3F3F3),
            content_bg: Tint::alpha(0xFFFFFF, 0.50),
            tile_bg: Tint::alpha(0xFFFFFF, 0.65),
            card_bg: Tint::alpha(0xFFFFFF, 0.75),
            bar_bg: Tint::alpha(0xFFFFFF, 0.70),
            hover: Tint::alpha(0x000000, 0.04),
            pressed: Tint::alpha(0x000000, 0.08),
            selection: Tint::alpha(a.light_accent, 0.12),
            border: Tint::alpha(0x000000, 0.08),
            divider: Tint::alpha(0x000000, 0.06),
            control_edge: Tint::alpha(0x000000, 0.52),
            ink: Tint::solid(0x1A1A1A),
            muted: Tint::solid(0x595959),
            accent: Tint::solid(a.light_accent),
            accent_text: Tint::solid(a.light_accent_text),
            on_accent: Tint::solid(a.light_on_accent),
            danger: Tint::solid(0xB91C1C),
        }
    }

    /// Dark, translucent reference for a chosen [`AccentPreset`] (composited over `#202020` / Mica).
    pub const fn dark_with(preset: AccentPreset) -> Self {
        let a = preset_accents(preset);
        Self {
            mode: Mode::Dark,
            preset,
            window_bg: Tint::solid(0x202020),
            content_bg: Tint::alpha(0xFFFFFF, 0.04),
            tile_bg: Tint::alpha(0xFFFFFF, 0.06),
            card_bg: Tint::alpha(0xFFFFFF, 0.07),
            bar_bg: Tint::alpha(0x262626, 0.70),
            hover: Tint::alpha(0xFFFFFF, 0.08),
            pressed: Tint::alpha(0xFFFFFF, 0.05),
            selection: Tint::alpha(a.dark_accent, 0.18),
            border: Tint::alpha(0xFFFFFF, 0.09),
            divider: Tint::alpha(0xFFFFFF, 0.07),
            control_edge: Tint::alpha(0xFFFFFF, 0.55),
            ink: Tint::solid(0xF3F3F3),
            muted: Tint::solid(0xB4B4B4),
            accent: Tint::solid(a.dark_accent),
            accent_text: Tint::solid(a.dark_accent_text),
            on_accent: Tint::solid(a.dark_on_accent),
            danger: Tint::solid(0xFF99A4),
        }
    }

    /// OLED Pure Black (`#000000`, every surface `alpha == 1.0`) for a chosen [`AccentPreset`].
    pub const fn oled_with(preset: AccentPreset) -> Self {
        let a = preset_accents(preset);
        Self {
            mode: Mode::Oled,
            preset,
            window_bg: Tint::solid(0x000000),
            content_bg: Tint::solid(0x0B0B0B),
            tile_bg: Tint::solid(0x121212),
            card_bg: Tint::solid(0x161616),
            bar_bg: Tint::solid(0x0A0A0A),
            hover: Tint::solid(0x1E1E1E),
            pressed: Tint::solid(0x141414),
            selection: Tint::solid(a.oled_sel),
            border: Tint::solid(0x262626),
            divider: Tint::solid(0x1F1F1F),
            control_edge: Tint::solid(0x8A8A8A),
            ink: Tint::solid(0xF5F5F5),
            muted: Tint::solid(0xADADAD),
            accent: Tint::solid(a.dark_accent),
            accent_text: Tint::solid(a.dark_accent_text),
            on_accent: Tint::solid(a.dark_on_accent),
            danger: Tint::solid(0xFF99A4),
        }
    }

    /// Resolve tokens for a concrete [`Mode`] and [`AccentPreset`].
    pub const fn for_mode(mode: Mode, preset: AccentPreset) -> Self {
        match mode {
            Mode::Light => Self::light_with(preset),
            Mode::Dark => Self::dark_with(preset),
            Mode::Oled => Self::oled_with(preset),
        }
    }

    /// Whether every surface in this token set is fully opaque (`alpha == 1.0`).
    pub fn is_opaque(self) -> bool {
        self.content_bg.alpha >= 1.0
    }

    /// The pre-composited opaque fallback of this mode and preset (`alpha == 1.0`).
    pub const fn opaque(self) -> Self {
        let a = preset_accents(self.preset);
        match self.mode {
            Mode::Light => Self {
                content_bg: Tint::solid(0xF9F9F9),
                tile_bg: Tint::solid(0xFBFBFB),
                card_bg: Tint::solid(0xFCFCFC),
                bar_bg: Tint::solid(0xFBFBFB),
                hover: Tint::solid(0xE9E9E9),
                pressed: Tint::solid(0xE0E0E0),
                selection: Tint::solid(a.light_sel_opaque),
                border: Tint::solid(0xE0E0E0),
                divider: Tint::solid(0xE4E4E4),
                control_edge: Tint::solid(0x757575),
                ..Self::light_with(self.preset)
            },
            Mode::Dark => Self {
                content_bg: Tint::solid(0x292929),
                tile_bg: Tint::solid(0x2D2D2D),
                card_bg: Tint::solid(0x303030),
                bar_bg: Tint::solid(0x242424),
                hover: Tint::solid(0x323232),
                pressed: Tint::solid(0x2B2B2B),
                selection: Tint::solid(a.dark_sel_opaque),
                border: Tint::solid(0x343434),
                divider: Tint::solid(0x303030),
                control_edge: Tint::solid(0x9B9B9B),
                ..Self::dark_with(self.preset)
            },
            Mode::Oled => Self::oled_with(self.preset),
        }
    }

    /// Semantic fill + foreground + border for a user tag colour key.
    ///
    /// Guarantees WCAG 2.2 AA (`>= 4.5:1`) text contrast across Light, Dark, and
    /// OLED, and returns `alpha == 1.0` fills whenever `self` is opaque or OLED.
    #[allow(dead_code)]
    pub fn tag_tint(self, key: TagColorKey) -> BadgeTint {
        let solid = self.is_opaque();
        match (self.mode, key) {
            (Mode::Light, TagColorKey::Blue) => BadgeTint {
                bg: if solid {
                    Tint::solid(0xDBE7F1)
                } else {
                    Tint::alpha(0x005FB8, 0.12)
                },
                fg: Tint::solid(0x0054A6),
                border: self.border,
            },
            (Mode::Light, TagColorKey::Green) => BadgeTint {
                bg: if solid {
                    Tint::solid(0xDDE8E4)
                } else {
                    Tint::alpha(0x0E6B47, 0.12)
                },
                fg: Tint::solid(0x0B5C3C),
                border: self.border,
            },
            (Mode::Light, TagColorKey::Amber) => BadgeTint {
                bg: if solid {
                    Tint::solid(0xF2E7D8)
                } else {
                    Tint::alpha(0xB4690E, 0.14)
                },
                fg: Tint::solid(0x7A4400),
                border: self.border,
            },
            (Mode::Light, TagColorKey::Red) => BadgeTint {
                bg: if solid {
                    Tint::solid(0xF1DFE0)
                } else {
                    Tint::alpha(0xB91C1C, 0.12)
                },
                fg: Tint::solid(0xB91C1C),
                border: self.border,
            },
            (Mode::Light, TagColorKey::Purple) => BadgeTint {
                bg: if solid {
                    Tint::solid(0xE8E3EE)
                } else {
                    Tint::alpha(0x6B3FA0, 0.12)
                },
                fg: Tint::solid(0x5E3590),
                border: self.border,
            },
            (Mode::Light, TagColorKey::Gray) => BadgeTint {
                bg: self.tile_bg,
                fg: self.muted,
                border: self.border,
            },
            (Mode::Dark, TagColorKey::Blue) => BadgeTint {
                bg: if solid {
                    Tint::solid(0x334750)
                } else {
                    Tint::alpha(0x60CDFF, 0.18)
                },
                fg: Tint::solid(0x76D4FF),
                border: self.border,
            },
            (Mode::Dark, TagColorKey::Green) => BadgeTint {
                bg: if solid {
                    Tint::solid(0x334940)
                } else {
                    Tint::alpha(0x62D9A6, 0.18)
                },
                fg: Tint::solid(0x78E1B4),
                border: self.border,
            },
            (Mode::Dark, TagColorKey::Amber) => BadgeTint {
                bg: if solid {
                    Tint::solid(0x4B4431)
                } else {
                    Tint::alpha(0xF6C667, 0.18)
                },
                fg: Tint::solid(0xF6C667),
                border: self.border,
            },
            (Mode::Dark, TagColorKey::Red) => BadgeTint {
                bg: if solid {
                    Tint::solid(0x4F3B3E)
                } else {
                    Tint::alpha(0xFF99A4, 0.18)
                },
                fg: Tint::solid(0xFF99A4),
                border: self.border,
            },
            (Mode::Dark, TagColorKey::Purple) => BadgeTint {
                bg: if solid {
                    Tint::solid(0x453F50)
                } else {
                    Tint::alpha(0xC6A1FF, 0.18)
                },
                fg: Tint::solid(0xD2B4FF),
                border: self.border,
            },
            (Mode::Dark, TagColorKey::Gray) => BadgeTint {
                bg: self.tile_bg,
                fg: self.muted,
                border: self.border,
            },
            (Mode::Oled, TagColorKey::Blue) => BadgeTint {
                bg: Tint::solid(0x1A2E37),
                fg: Tint::solid(0x76D4FF),
                border: self.border,
            },
            (Mode::Oled, TagColorKey::Green) => BadgeTint {
                bg: Tint::solid(0x1B3027),
                fg: Tint::solid(0x78E1B4),
                border: self.border,
            },
            (Mode::Oled, TagColorKey::Amber) => BadgeTint {
                bg: Tint::solid(0x332B18),
                fg: Tint::solid(0xF6C667),
                border: self.border,
            },
            (Mode::Oled, TagColorKey::Red) => BadgeTint {
                bg: Tint::solid(0x382023),
                fg: Tint::solid(0xFF99A4),
                border: self.border,
            },
            (Mode::Oled, TagColorKey::Purple) => BadgeTint {
                bg: Tint::solid(0x2D2637),
                fg: Tint::solid(0xD2B4FF),
                border: self.border,
            },
            (Mode::Oled, TagColorKey::Gray) => BadgeTint {
                bg: self.tile_bg,
                fg: self.muted,
                border: self.border,
            },
        }
    }

    /// Semantic status badge pair (`Success`, `Warning`, `Danger`, `Info`).
    #[allow(dead_code)]
    pub fn status_tint(self, kind: StatusKind) -> BadgeTint {
        match kind {
            StatusKind::Success => self.tag_tint(TagColorKey::Green),
            StatusKind::Warning => self.tag_tint(TagColorKey::Amber),
            StatusKind::Danger => self.tag_tint(TagColorKey::Red),
            StatusKind::Info => self.tag_tint(TagColorKey::Blue),
        }
    }

    #[allow(dead_code)]
    pub fn success(self) -> BadgeTint {
        self.status_tint(StatusKind::Success)
    }

    #[allow(dead_code)]
    pub fn warning(self) -> BadgeTint {
        self.status_tint(StatusKind::Warning)
    }

    #[allow(dead_code)]
    pub fn danger_badge(self) -> BadgeTint {
        self.status_tint(StatusKind::Danger)
    }

    #[allow(dead_code)]
    pub fn info(self) -> BadgeTint {
        self.status_tint(StatusKind::Info)
    }

    /// Fill colour for destructive primary buttons (e.g. `ConfirmDialog` danger action).
    #[allow(dead_code)]
    pub const fn danger_fill(self) -> Tint {
        self.danger
    }

    /// Foreground text on [`Tokens::danger_fill`] (`>= 4.5:1` across Light/Dark/OLED).
    #[allow(dead_code)]
    pub const fn on_danger(self) -> Tint {
        match self.mode {
            Mode::Light => Tint::solid(0xFFFFFF),
            Mode::Dark | Mode::Oled => Tint::solid(0x101418),
        }
    }

    /// Visible hairline separator inside `card_bg` containers.
    ///
    /// In Dark Opaque mode, `divider` (`#303030`) matches `card_bg` (`#303030`, 1.00:1),
    /// so fall back to `border` (`#343434`) to keep logical section rules legible.
    pub const fn card_section_rule(self) -> Tint {
        if matches!(self.mode, Mode::Dark) && self.content_bg.alpha >= 1.0 {
            self.border
        } else {
            self.divider
        }
    }

    /// Neutral selected row colours for the Settings navigation rail (3 px accent capsule + ink).
    pub const fn settings_nav_selected(self) -> SettingsNavSelectedTints {
        SettingsNavSelectedTints {
            bg: self.tile_bg,
            fg: self.ink,
            icon: self.ink,
            pill: self.accent,
        }
    }

    /// Ghost utility button colours on the custom title bar (no permanent border or rest fill).
    pub const fn ghost_titlebar_tints(self) -> GhostButtonTints {
        GhostButtonTints {
            rest_fg: self.ink,
            rest_muted_fg: self.muted,
            hover_bg: self.hover,
            pressed_bg: self.pressed,
            active_bg: self.tile_bg,
            active_fg: self.accent_text,
        }
    }

    /// Modal backdrop scrim: pre-blended opaque (`alpha == 1.0`) when `self` is opaque or OLED.
    #[allow(dead_code)]
    pub fn scrim(self) -> Tint {
        if self.is_opaque() {
            match self.mode {
                Mode::Light => Tint::solid(0xD6D6D6),
                Mode::Dark => Tint::solid(0x141414),
                Mode::Oled => Tint::solid(0x000000),
            }
        } else {
            dimming_mask(self.mode)
        }
    }

    #[cfg(test)]
    fn surfaces(&self) -> [Tint; 17] {
        [
            self.window_bg,
            self.content_bg,
            self.tile_bg,
            self.card_bg,
            self.bar_bg,
            self.hover,
            self.pressed,
            self.selection,
            self.border,
            self.divider,
            self.control_edge,
            self.ink,
            self.muted,
            self.accent,
            self.accent_text,
            self.on_accent,
            self.danger,
        ]
    }
}

/// Paint-only coverage over existing pixels, not a window or panel material.
/// Solid/OLED keep an opaque root below this pass and an opaque dialog above it.
pub(crate) fn dimming_mask(mode: Mode) -> Tint {
    Tint::alpha(
        Tokens::oled().window_bg.rgb,
        if mode.is_dark() { 0.52 } else { 0.28 },
    )
}

/// The active token set, resolved material, resolved typography, persisted appearance config, and OS facts.
pub struct UiTheme {
    pub tokens: Tokens,
    pub material: Material,
    pub typography: ResolvedTypography,
    pub appearance: AppearanceConfig,
    pub facts: OsFacts,
}

impl Global for UiTheme {}

/// What the root surface paints under the current material.
pub fn root_ground(ui: &UiTheme) -> Hsla {
    match ui.material {
        Material::Mica | Material::MicaAlt => clear(),
        Material::Opaque => ui.tokens.window_bg.color(),
    }
}

/// Resolve tokens, material, and typography from persisted [`AppearanceConfig`] + [`OsFacts`],
/// install [`UiTheme`], and map tokens once into `gpui_kit::component::Theme`.
///
/// Used before the first window opens (when no `&mut Window` exists yet).
pub fn install_with_config(
    cx: &mut App,
    system_appearance: WindowAppearance,
    config: &AppearanceConfig,
    facts: &OsFacts,
) -> Material {
    let effective_facts = facts.with_reduce_transparency(config.reduce_transparency);
    let material = material::resolve(&effective_facts, config.theme, config.backdrop);
    let mode = resolve_mode(config.theme, system_appearance);
    let base = Tokens::for_mode(mode, config.accent_preset);
    let tokens = if material.is_opaque() {
        base.opaque()
    } else {
        base
    };
    let typography = resolve_typography(cx, config);
    {
        let mut active = ACTIVE_TYPOGRAPHY.write().unwrap_or_else(|e| e.into_inner());
        *active = typography.clone();
    }

    cx.set_global(UiTheme {
        tokens,
        material,
        typography: typography.clone(),
        appearance: config.clone(),
        facts: *facts,
    });

    sync_component_theme(cx, tokens, material, &typography, config.ui_scale);
    material
}

/// Apply updated appearance settings to a live window without restart:
/// 1. Resolves mode + material + typography and updates `UiTheme` + `gpui_kit::component::Theme`.
/// 2. Calls `window.set_background_appearance(...)` whenever the material changes
///    (so `Mica -> Solid/Opaque` immediately paints solid `window_bg`).
/// 3. Synchronizes DWM dark mode (`DWMWA_USE_IMMERSIVE_DARK_MODE`).
/// 4. Updates the window `rem` root size and refreshes the window.
pub fn apply_appearance(
    window: &mut Window,
    cx: &mut App,
    config: &AppearanceConfig,
    facts: &OsFacts,
) -> Material {
    let prev_material = cx.try_global::<UiTheme>().map(|ui| ui.material);
    let material = install_with_config(cx, window.appearance(), config, facts);
    let is_dark = cx.global::<UiTheme>().tokens.mode.is_dark();

    if prev_material != Some(material) {
        window.set_background_appearance(material.window_background());
    }
    material::sync_dwm_dark_mode(window, is_dark);
    window.set_rem_size(px(cx.global::<UiTheme>().typography.rem_size_px));
    window.refresh();
    material
}

fn sync_component_theme(
    cx: &mut App,
    tokens: Tokens,
    material: Material,
    typography: &ResolvedTypography,
    scale: UiScalePref,
) {
    let theme_mode = if tokens.mode.is_dark() {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };
    // Components draw on opaque fills (inputs, popovers, menus never translucent).
    let solid = tokens.opaque();
    let chrome = match material {
        Material::Mica | Material::MicaAlt => clear(),
        Material::Opaque => tokens.window_bg.color(),
    };
    Theme::change(theme_mode, None, cx);
    Theme::update(cx, |theme| {
        let c = &mut theme.colors;
        c.background = solid.card_bg.color();
        c.foreground = solid.ink.color();
        c.muted_foreground = solid.muted.color();
        c.border = solid.border.color();
        c.input = solid.control_edge.color();
        c.ring = solid.accent.color();
        c.primary = solid.accent.color();
        c.primary_foreground = solid.on_accent.color();
        c.popover = solid.card_bg.color();
        c.list_hover = solid.hover.color();
        c.list_active = solid.selection.color();
        c.accent = solid.hover.color();
        c.secondary = solid.tile_bg.color();
        c.secondary_hover = solid.hover.color();
        c.secondary_active = solid.pressed.color();
        c.danger = solid.danger.color();
        c.table = solid.card_bg.color();
        c.title_bar = chrome;
        c.title_bar_border = clear();
        c.sidebar = chrome;
        c.sidebar_border = solid.divider.color();
        theme.shadow = false;
        theme.radius = px(RADIUS_CONTROL);
        theme.radius_lg = px(RADIUS_CARD);
        theme.font_family = typography.ui_font.clone();
        theme.mono_font_family = typography.code_font.clone();
        // Align with gpui-component's WindowState::prepare, which calls window.set_rem_size(cx.theme().font_size).
        theme.font_size = px(typography.rem_size_px);
        theme.mono_font_size = px(TEXT_CODE * scale.factor());
    });
}

// ---------------------------------------------------------------------------
// Typography (two weights only: NORMAL and SEMIBOLD; never MEDIUM)
// ---------------------------------------------------------------------------

pub const UI_FONT: &str = "Segoe UI Variable Text";
pub const CODE_FONT: &str = "Cascadia Mono";
pub const LINE_HEIGHT: f32 = 1.4;

pub const REM_BASE_PX: f32 = 16.0;

const TEXT_DISPLAY: f32 = 24.0;
const TEXT_TITLE: f32 = 15.0;
const TEXT_BODY: f32 = 13.0;
const TEXT_META: f32 = 12.0;
const TEXT_CODE: f32 = 12.0;

pub const TEXT_DISPLAY_REM: f32 = TEXT_DISPLAY / REM_BASE_PX;
pub const TEXT_TITLE_REM: f32 = TEXT_TITLE / REM_BASE_PX;
pub const TEXT_BODY_REM: f32 = TEXT_BODY / REM_BASE_PX;
pub const TEXT_META_REM: f32 = TEXT_META / REM_BASE_PX;
pub const TEXT_CODE_REM: f32 = TEXT_CODE / REM_BASE_PX;

/// Compute the root `rem` size in logical pixels for a [`UiScalePref`].
pub const fn rem_size_px(scale: UiScalePref) -> f32 {
    REM_BASE_PX * scale.factor()
}

/// Active resolved UI and monospace font stacks plus root `rem` size.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedTypography {
    pub ui_font: SharedString,
    pub ui_fallbacks: FontFallbacks,
    pub ui_font_missing: Option<String>,
    pub code_font: SharedString,
    pub code_fallbacks: FontFallbacks,
    pub code_font_missing: Option<String>,
    pub rem_size_px: f32,
}

/// Private read-mirror of `UiTheme.typography`, written exclusively inside `install_with_config`
/// so zero-arg `TypeScale::type_code()` reads the active code font without changing view signatures.
static ACTIVE_TYPOGRAPHY: LazyLock<RwLock<ResolvedTypography>> = LazyLock::new(|| {
    RwLock::new(resolve_typography_with(
        &AppearanceConfig::default(),
        |_| false,
    ))
});

const UI_FALLBACK_FONTS: [&str; 5] = [
    "Segoe UI",
    "Microsoft YaHei UI",
    "Yu Gothic UI",
    "Segoe UI Symbol",
    "Segoe UI Emoji",
];

const CODE_FALLBACK_FONTS: [&str; 3] = ["Consolas", "Microsoft YaHei UI", "Segoe UI Symbol"];

fn build_font_fallbacks(primary: Option<&str>, defaults: &[&str]) -> FontFallbacks {
    let mut fonts = Vec::with_capacity(defaults.len() + usize::from(primary.is_some()));
    if let Some(name) = primary.map(str::trim).filter(|s| !s.is_empty()) {
        fonts.push(name.to_owned());
    }
    for fallback in defaults {
        if !fonts
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(fallback))
        {
            fonts.push((*fallback).to_owned());
        }
    }
    FontFallbacks::from_fonts(fonts)
}

/// UI fallback chain: optional custom primary, then Latin face, zh-CN UI face
/// ahead of Japanese faces (avoids Han glyphs resolving to Yu Gothic), then symbols and emoji.
pub fn build_ui_font_fallbacks(primary: Option<&str>) -> FontFallbacks {
    build_font_fallbacks(primary, &UI_FALLBACK_FONTS)
}

/// Monospace fallback chain for `type_code()` (file paths, OpenType tags, codepoints).
pub fn build_code_font_fallbacks(primary: Option<&str>) -> FontFallbacks {
    build_font_fallbacks(primary, &CODE_FALLBACK_FONTS)
}

/// Default UI fallback chain without a custom primary family.
pub fn ui_font_fallbacks() -> FontFallbacks {
    build_ui_font_fallbacks(None)
}

/// Default monospace fallback chain without a custom primary family.
pub fn code_font_fallbacks() -> FontFallbacks {
    build_code_font_fallbacks(None)
}

/// Check whether `family` resolves directly in the platform text system rather than falling back.
pub fn is_font_family_available(text_system: &TextSystem, family: &str) -> bool {
    let trimmed = family.trim();
    if trimmed.is_empty() {
        return false;
    }
    let id = text_system.resolve_font(&font(trimmed.to_owned()));
    text_system
        .get_font_for_id(id)
        .is_some_and(|resolved| resolved.family.eq_ignore_ascii_case(trimmed))
}

/// Pure typography resolution seam: validates custom families via `is_available` without mutating `config`.
pub fn resolve_typography_with<F: FnMut(&str) -> bool>(
    config: &AppearanceConfig,
    mut is_available: F,
) -> ResolvedTypography {
    let (ui_font, ui_fallbacks, ui_font_missing) =
        match normalize_font_family(config.ui_font_family.clone()) {
            Some(req) if is_available(&req) => {
                let fallbacks = build_ui_font_fallbacks(Some(&req));
                (req.into(), fallbacks, None)
            }
            Some(req) => (UI_FONT.into(), ui_font_fallbacks(), Some(req)),
            None => (UI_FONT.into(), ui_font_fallbacks(), None),
        };
    let (code_font, code_fallbacks, code_font_missing) =
        match normalize_font_family(config.code_font_family.clone()) {
            Some(req) if is_available(&req) => {
                let fallbacks = build_code_font_fallbacks(Some(&req));
                (req.into(), fallbacks, None)
            }
            Some(req) => (CODE_FONT.into(), code_font_fallbacks(), Some(req)),
            None => (CODE_FONT.into(), code_font_fallbacks(), None),
        };
    ResolvedTypography {
        ui_font,
        ui_fallbacks,
        ui_font_missing,
        code_font,
        code_fallbacks,
        code_font_missing,
        rem_size_px: rem_size_px(config.ui_scale),
    }
}

/// Resolve UI/code font stacks and root `rem` size against the app's `TextSystem`.
pub fn resolve_typography(cx: &App, config: &AppearanceConfig) -> ResolvedTypography {
    let text_system = cx.text_system();
    resolve_typography_with(config, |family| {
        is_font_family_available(text_system, family)
    })
}

/// OpenType tabular numerals (`tnum`) feature set for counters, metrics, and readouts.
pub fn tnum_features() -> FontFeatures {
    static TNUM: LazyLock<FontFeatures> =
        LazyLock::new(|| FontFeatures(Arc::new(vec![("tnum".into(), 1)])));
    TNUM.clone()
}

/// Clamp the rendered font size inside the Appearance companion preview specimen card
/// so extreme `8..=96 px` slider values remain legible inside the `320 px` side panel.
pub const fn clamp_specimen_display_px(preview_size_px: u32) -> u32 {
    if preview_size_px < 12 {
        12
    } else if preview_size_px > 42 {
        42
    } else {
        preview_size_px
    }
}

/// The type scale from `DESIGN.md`. Views call these instead of `text_size`.
pub trait TypeScale: Styled + Sized {
    #[allow(dead_code)]
    fn type_display(self) -> Self {
        self.text_size(rems(TEXT_DISPLAY_REM))
            .font_weight(FontWeight::SEMIBOLD)
    }
    fn type_title(self) -> Self {
        self.text_size(rems(TEXT_TITLE_REM))
            .font_weight(FontWeight::SEMIBOLD)
    }
    fn type_body(self) -> Self {
        self.text_size(rems(TEXT_BODY_REM))
            .font_weight(FontWeight::NORMAL)
    }
    fn type_meta(self) -> Self {
        self.text_size(rems(TEXT_META_REM))
            .font_weight(FontWeight::NORMAL)
    }
    fn type_preview_specimen(self, preview_size_px: u32) -> Self {
        let clamped_px = clamp_specimen_display_px(preview_size_px) as f32;
        self.text_size(rems(clamped_px / REM_BASE_PX))
            .font_weight(FontWeight::NORMAL)
    }
    #[allow(dead_code)]
    fn type_code(mut self) -> Self {
        let (code_font, code_fallbacks) = {
            let active = ACTIVE_TYPOGRAPHY.read().unwrap_or_else(|e| e.into_inner());
            (active.code_font.clone(), active.code_fallbacks.clone())
        };
        self.style().text.font_fallbacks = Some(code_fallbacks);
        self.font_family(code_font)
            .text_size(rems(TEXT_CODE_REM))
            .font_weight(FontWeight::NORMAL)
    }
}

impl<T: Styled> TypeScale for T {}

// ---------------------------------------------------------------------------
// Geometry
// ---------------------------------------------------------------------------

pub const RADIUS_CONTROL: f32 = 6.0;
pub const RADIUS_CARD: f32 = 8.0;
pub const SPACE_XS: f32 = 4.0;
pub const SPACE_SM: f32 = 8.0;
pub const SPACE_MD: f32 = 12.0;
pub const SPACE_LG: f32 = 16.0;
pub const SPACE_XL: f32 = 24.0;
pub const SIDEBAR_WIDTH: f32 = 232.0;
pub const SELECTION_PILL: f32 = 3.0;
pub const SETTINGS_COMPACT_RAIL_WIDTH: f32 = 56.0;
pub const SETTINGS_NARROW_BREAKPOINT: f32 = 760.0;
pub const PREVIEW_MAX_WIDTH: f32 = 980.0;
pub const PREVIEW_SIZE_LABEL_WIDTH: f32 = 40.0;
pub const PREVIEW_MAX_HEIGHT: f32 = 880.0;
pub const SETTINGS_MAX_CONTENT_WIDTH: f32 = 980.0;
pub const SETTINGS_MIN_LABEL_WIDTH: f32 = 120.0;
pub const SETTINGS_TWO_COL_BREAKPOINT: f32 = 1280.0;
pub const SETTINGS_PRIMARY_COL_MAX_WIDTH: f32 = 740.0;
pub const SETTINGS_COMPANION_MIN_WIDTH: f32 = 300.0;
pub const SETTINGS_COMPANION_MAX_WIDTH: f32 = 320.0;
pub const SETTINGS_TWO_COL_GAP: f32 = SPACE_XL;

// ---------------------------------------------------------------------------
// Contrast gates (6 presets × 6 groups + semantic tags/status + tabular numerals)
// ---------------------------------------------------------------------------

#[cfg(test)]
pub(crate) mod tests {
    use font_core::model::{
        AccentPreset, AppearanceConfig, TagColorKey, ThemeModePref, UiScalePref,
    };
    use gpui_kit::WindowAppearance;

    use super::{
        CODE_FONT, Mode, REM_BASE_PX, StatusKind, TEXT_BODY_REM, TEXT_CODE_REM, TEXT_DISPLAY_REM,
        TEXT_META_REM, TEXT_TITLE_REM, Tint, Tokens, UI_FONT, accent_swatch,
        build_code_font_fallbacks, build_ui_font_fallbacks, rem_size_px, resolve_mode,
        resolve_typography_with, tnum_features,
    };

    fn luminance(t: Tint) -> f64 {
        let lin = |c: u32| {
            let c = c as f64 / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        let (r, g, b) = ((t.rgb >> 16) & 0xFF, (t.rgb >> 8) & 0xFF, t.rgb & 0xFF);
        0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
    }

    pub(crate) fn ratio(fg: Tint, bg: Tint) -> f64 {
        let (a, b) = (luminance(fg), luminance(bg));
        let (hi, lo) = if a > b { (a, b) } else { (b, a) };
        (hi + 0.05) / (lo + 0.05)
    }

    fn check(t: Tokens) {
        let ground = t.window_bg;
        let content = t.content_bg.over(ground);
        let grounds = [
            ("window", ground),
            ("content", content),
            ("tile", t.tile_bg.over(ground)),
            ("card", t.card_bg.over(ground)),
            ("bar", t.bar_bg.over(ground)),
            ("hover", t.hover.over(content)),
            ("selection", t.selection.over(content)),
        ];
        for (name, bg) in grounds {
            for (role, fg, min) in [
                ("ink", t.ink, 4.5),
                ("muted", t.muted, 4.5),
                ("accent-text", t.accent_text, 4.5),
                ("control-edge", t.control_edge.over(bg), 3.0),
                ("accent", t.accent, 3.0),
            ] {
                let r = ratio(fg, bg);
                assert!(
                    r >= min,
                    "{:?}/{:?} (opaque={}): {role} on {name} = {r:.2} < {min}",
                    t.preset,
                    t.mode,
                    t.is_opaque()
                );
            }
        }
        let r = ratio(t.on_accent, t.accent);
        assert!(
            r >= 4.5,
            "{:?}/{:?}: on-accent on accent = {r:.2}",
            t.preset,
            t.mode
        );
        let r = ratio(t.danger, content);
        assert!(
            r >= 4.5,
            "{:?}/{:?}: danger on content = {r:.2}",
            t.preset,
            t.mode
        );
        let r = ratio(t.on_danger(), t.danger_fill());
        assert!(
            r >= 4.5,
            "{:?}/{:?}: on-danger on danger-fill = {r:.2}",
            t.preset,
            t.mode
        );
    }

    #[test]
    fn card_section_rule_is_distinct_from_card_bg_in_every_mode() {
        for base in [Tokens::light(), Tokens::dark(), Tokens::oled()] {
            for t in [base, base.opaque()] {
                let card = t.card_bg.over(t.window_bg);
                let rule = t.card_section_rule().over(card);
                assert_ne!(
                    rule,
                    card,
                    "{:?} (opaque={}) card_section_rule must remain distinct from card_bg",
                    t.mode,
                    t.is_opaque()
                );
            }
        }
    }

    #[test]
    fn settings_nav_selected_passes_wcag_aa_and_opacity_across_all_presets_and_groups() {
        for preset in AccentPreset::ALL {
            for t in [
                Tokens::light_with(preset),
                Tokens::dark_with(preset),
                Tokens::oled_with(preset),
                Tokens::light_with(preset).opaque(),
                Tokens::dark_with(preset).opaque(),
                Tokens::oled_with(preset).opaque(),
            ] {
                let nav = t.settings_nav_selected();
                if t.is_opaque() {
                    for tint in [nav.bg, nav.fg, nav.icon, nav.pill] {
                        assert_eq!(
                            tint.alpha, 1.0,
                            "{preset:?}/{:?} opaque settings nav selected tint {tint:?} must be alpha == 1.0",
                            t.mode
                        );
                    }
                }
                let bg = nav.bg.over(t.window_bg);
                let r_fg = ratio(nav.fg, bg);
                let r_icon = ratio(nav.icon, bg);
                let r_pill = ratio(nav.pill, bg);
                assert!(
                    r_fg >= 4.5,
                    "{preset:?}/{:?} (opaque={}) nav selected fg = {r_fg:.2} < 4.5",
                    t.mode,
                    t.is_opaque()
                );
                assert!(
                    r_icon >= 4.5,
                    "{preset:?}/{:?} (opaque={}) nav selected icon = {r_icon:.2} < 4.5",
                    t.mode,
                    t.is_opaque()
                );
                assert!(
                    r_pill >= 3.0,
                    "{preset:?}/{:?} (opaque={}) nav selected pill = {r_pill:.2} < 3.0",
                    t.mode,
                    t.is_opaque()
                );
            }
        }
    }

    #[test]
    fn ghost_titlebar_tints_pass_wcag_aa_and_opacity_across_all_presets_and_groups() {
        for preset in AccentPreset::ALL {
            for t in [
                Tokens::light_with(preset),
                Tokens::dark_with(preset),
                Tokens::oled_with(preset),
                Tokens::light_with(preset).opaque(),
                Tokens::dark_with(preset).opaque(),
                Tokens::oled_with(preset).opaque(),
            ] {
                let ghost = t.ghost_titlebar_tints();
                if t.is_opaque() {
                    for tint in [
                        ghost.rest_fg,
                        ghost.rest_muted_fg,
                        ghost.hover_bg,
                        ghost.pressed_bg,
                        ghost.active_bg,
                        ghost.active_fg,
                    ] {
                        assert_eq!(
                            tint.alpha, 1.0,
                            "{preset:?}/{:?} opaque ghost titlebar tint {tint:?} must be alpha == 1.0",
                            t.mode
                        );
                    }
                }
                for (host_name, host) in [
                    ("window_bg", t.window_bg),
                    ("bar_bg", t.bar_bg.over(t.window_bg)),
                ] {
                    let hover_ground = ghost.hover_bg.over(host);
                    let pressed_ground = ghost.pressed_bg.over(host);
                    let active_ground = ghost.active_bg.over(host);
                    for (state, fg_name, fg, bg) in [
                        ("rest", "rest_fg", ghost.rest_fg, host),
                        ("rest", "rest_muted_fg", ghost.rest_muted_fg, host),
                        ("hover", "rest_fg", ghost.rest_fg, hover_ground),
                        ("hover", "rest_muted_fg", ghost.rest_muted_fg, hover_ground),
                        ("pressed", "rest_fg", ghost.rest_fg, pressed_ground),
                        (
                            "pressed",
                            "rest_muted_fg",
                            ghost.rest_muted_fg,
                            pressed_ground,
                        ),
                        ("active", "active_fg", ghost.active_fg, active_ground),
                        ("active", "rest_fg", ghost.rest_fg, active_ground),
                    ] {
                        let r = ratio(fg, bg);
                        assert!(
                            r >= 4.5,
                            "{preset:?}/{:?} (opaque={}) ghost titlebar {state} {fg_name} on {host_name} = {r:.2} < 4.5",
                            t.mode,
                            t.is_opaque()
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn contrast_across_all_six_presets_and_all_six_groups() {
        for preset in AccentPreset::ALL {
            for t in [
                Tokens::light_with(preset),
                Tokens::dark_with(preset),
                Tokens::oled_with(preset),
                Tokens::light_with(preset).opaque(),
                Tokens::dark_with(preset).opaque(),
                Tokens::oled_with(preset).opaque(),
            ] {
                check(t);
            }
        }
    }

    #[test]
    fn opaque_and_oled_sets_have_no_translucent_surface_for_every_preset() {
        for preset in AccentPreset::ALL {
            let oled = Tokens::oled_with(preset);
            for s in oled.surfaces() {
                assert_eq!(s.alpha, 1.0, "{preset:?} OLED surface {s:?}");
            }
            assert_eq!(oled.opaque(), oled);
            assert_eq!(oled.scrim().alpha, 1.0);

            for base in [Tokens::light_with(preset), Tokens::dark_with(preset), oled] {
                let solid = base.opaque();
                assert!(solid.is_opaque());
                for s in solid.surfaces() {
                    assert_eq!(s.alpha, 1.0, "{preset:?}/{:?} opaque {s:?}", base.mode);
                }
                assert_eq!(solid.scrim().alpha, 1.0);
                assert_eq!(solid.preset, preset);
            }
        }
    }

    #[test]
    fn family_preview_dims_without_erasing_the_browser_in_every_material() {
        for base in [Tokens::light(), Tokens::dark(), Tokens::oled()] {
            for t in [base, base.opaque()] {
                let veil = super::dimming_mask(t.mode);
                assert!(veil.alpha > 0.0 && veil.alpha < 1.0);
                let ink = veil.over(t.ink);
                let card = veil.over(t.opaque().card_bg);
                assert_ne!(
                    ink, card,
                    "the browser should remain visible in {:?}",
                    t.mode
                );
                assert!(luminance(card) < luminance(t.opaque().card_bg));
                let base_alpha = t.opaque().card_bg.alpha;
                assert_eq!(veil.alpha + base_alpha * (1. - veil.alpha), 1.0);
            }
        }
    }

    #[test]
    fn semantic_tag_and_status_tints_pass_wcag_aa_across_all_modes() {
        let all_keys = [
            TagColorKey::Blue,
            TagColorKey::Green,
            TagColorKey::Amber,
            TagColorKey::Red,
            TagColorKey::Purple,
            TagColorKey::Gray,
        ];
        let all_statuses = [
            StatusKind::Success,
            StatusKind::Warning,
            StatusKind::Danger,
            StatusKind::Info,
        ];

        for t in [
            Tokens::light(),
            Tokens::dark(),
            Tokens::oled(),
            Tokens::light().opaque(),
            Tokens::dark().opaque(),
            Tokens::oled().opaque(),
        ] {
            let content = t.content_bg.over(t.window_bg);
            for key in all_keys {
                let badge = t.tag_tint(key);
                if t.is_opaque() {
                    assert_eq!(
                        badge.bg.alpha, 1.0,
                        "{:?} opaque tag {key:?} must be alpha == 1.0",
                        t.mode
                    );
                }
                let bg = badge.bg.over(content);
                let r_badge = ratio(badge.fg, bg);
                assert!(
                    r_badge >= 4.5,
                    "{:?} (opaque={}) tag {key:?}: fg on bg = {r_badge:.2} < 4.5",
                    t.mode,
                    t.is_opaque()
                );
                let r_content = ratio(badge.fg, content);
                assert!(
                    r_content >= 4.5,
                    "{:?} (opaque={}) tag {key:?}: fg on content = {r_content:.2} < 4.5",
                    t.mode,
                    t.is_opaque()
                );
            }
            for kind in all_statuses {
                let badge = t.status_tint(kind);
                let bg = badge.bg.over(content);
                let r = ratio(badge.fg, bg);
                assert!(r >= 4.5, "{:?} status {kind:?} = {r:.2} < 4.5", t.mode);
            }
        }
    }

    #[test]
    fn opaque_light_window_layers_match_compositing() {
        let t = Tokens::light();
        let o = t.opaque();
        assert_eq!(t.content_bg.over(t.window_bg), o.content_bg);
        assert_eq!(t.control_edge.over(t.window_bg), o.control_edge);
        assert_eq!(t.hover.over(t.window_bg), o.hover);
    }

    #[test]
    fn resolve_mode_handles_system_and_explicit_preferences() {
        assert_eq!(
            resolve_mode(ThemeModePref::System, WindowAppearance::Light),
            Mode::Light
        );
        assert_eq!(
            resolve_mode(ThemeModePref::System, WindowAppearance::VibrantLight),
            Mode::Light
        );
        assert_eq!(
            resolve_mode(ThemeModePref::System, WindowAppearance::Dark),
            Mode::Dark
        );
        assert_eq!(
            resolve_mode(ThemeModePref::System, WindowAppearance::VibrantDark),
            Mode::Dark
        );
        assert_eq!(
            resolve_mode(ThemeModePref::Light, WindowAppearance::Dark),
            Mode::Light
        );
        assert_eq!(
            resolve_mode(ThemeModePref::Dark, WindowAppearance::Light),
            Mode::Dark
        );
        assert_eq!(
            resolve_mode(ThemeModePref::Oled, WindowAppearance::Light),
            Mode::Oled
        );
        assert!(!Mode::Light.is_dark());
        assert!(Mode::Dark.is_dark());
        assert!(Mode::Oled.is_dark());
    }

    #[test]
    fn tnum_features_enables_tabular_numerals() {
        let feats = tnum_features();
        assert_eq!(feats.tag_value_list(), &[("tnum".to_string(), 1)]);
    }

    #[test]
    fn accent_swatch_matches_tokens_accent_for_every_preset_and_mode() {
        for preset in AccentPreset::ALL {
            assert_eq!(
                accent_swatch(preset, Mode::Light),
                Tokens::light_with(preset).accent
            );
            assert_eq!(
                accent_swatch(preset, Mode::Dark),
                Tokens::dark_with(preset).accent
            );
            assert_eq!(
                accent_swatch(preset, Mode::Oled),
                Tokens::oled_with(preset).accent
            );
        }
    }

    #[test]
    fn resolve_typography_with_handles_defaults_custom_dedup_and_missing_fonts() {
        let default_cfg = AppearanceConfig::default();
        let default_resolved = resolve_typography_with(&default_cfg, |_| {
            panic!("availability probe must not run for default font families")
        });
        assert_eq!(default_resolved.ui_font.as_ref(), UI_FONT);
        assert_eq!(default_resolved.code_font.as_ref(), CODE_FONT);
        assert_eq!(default_resolved.ui_font_missing, None);
        assert_eq!(default_resolved.code_font_missing, None);
        assert_eq!(default_resolved.rem_size_px, REM_BASE_PX);
        assert_eq!(
            default_resolved.ui_fallbacks.fallback_list(),
            &[
                "Segoe UI",
                "Microsoft YaHei UI",
                "Yu Gothic UI",
                "Segoe UI Symbol",
                "Segoe UI Emoji",
            ]
        );
        assert_eq!(
            default_resolved.code_fallbacks.fallback_list(),
            &["Consolas", "Microsoft YaHei UI", "Segoe UI Symbol"]
        );

        let blank_cfg = AppearanceConfig {
            ui_font_family: Some("   ".into()),
            code_font_family: Some("\t ".into()),
            ..default_cfg.clone()
        };
        let blank_resolved = resolve_typography_with(&blank_cfg, |_| {
            panic!("availability probe must not run for blank font families")
        });
        assert_eq!(blank_resolved, default_resolved);

        let custom_cfg = AppearanceConfig {
            ui_font_family: Some("  Inter  ".into()),
            code_font_family: Some("  JetBrains Mono  ".into()),
            ui_scale: UiScalePref::Comfortable,
            ..default_cfg.clone()
        };
        let custom =
            resolve_typography_with(&custom_cfg, |f| matches!(f, "Inter" | "JetBrains Mono"));
        assert_eq!(custom.ui_font.as_ref(), "Inter");
        assert_eq!(custom.ui_font_missing, None);
        assert_eq!(
            custom.ui_fallbacks.fallback_list(),
            &[
                "Inter",
                "Segoe UI",
                "Microsoft YaHei UI",
                "Yu Gothic UI",
                "Segoe UI Symbol",
                "Segoe UI Emoji",
            ]
        );
        assert_eq!(custom.code_font.as_ref(), "JetBrains Mono");
        assert_eq!(custom.code_font_missing, None);
        assert_eq!(
            custom.code_fallbacks.fallback_list(),
            &[
                "JetBrains Mono",
                "Consolas",
                "Microsoft YaHei UI",
                "Segoe UI Symbol",
            ]
        );
        assert!((custom.rem_size_px - 17.6).abs() < 1e-4);

        // Case-insensitive deduplication when custom primary matches an existing fallback.
        assert_eq!(
            build_ui_font_fallbacks(Some("segoe ui")).fallback_list(),
            &[
                "segoe ui",
                "Microsoft YaHei UI",
                "Yu Gothic UI",
                "Segoe UI Symbol",
                "Segoe UI Emoji",
            ]
        );
        assert_eq!(
            build_code_font_fallbacks(Some("CONSOLAS")).fallback_list(),
            &["CONSOLAS", "Microsoft YaHei UI", "Segoe UI Symbol"]
        );

        let missing_cfg = AppearanceConfig {
            ui_font_family: Some(" Missing Sans ".into()),
            code_font_family: Some(" Missing Mono ".into()),
            ..default_cfg
        };
        let missing = resolve_typography_with(&missing_cfg, |_| false);
        assert_eq!(missing.ui_font.as_ref(), UI_FONT);
        assert_eq!(missing.ui_fallbacks, default_resolved.ui_fallbacks);
        assert_eq!(missing.ui_font_missing.as_deref(), Some("Missing Sans"));
        assert_eq!(missing.code_font.as_ref(), CODE_FONT);
        assert_eq!(missing.code_fallbacks, default_resolved.code_fallbacks);
        assert_eq!(missing.code_font_missing.as_deref(), Some("Missing Mono"));
        // Input config is never mutated.
        assert_eq!(
            missing_cfg.ui_font_family.as_deref(),
            Some(" Missing Sans ")
        );
        assert_eq!(
            missing_cfg.code_font_family.as_deref(),
            Some(" Missing Mono ")
        );
    }

    #[test]
    fn rem_scale_produces_proportional_pixel_sizes_for_all_presets() {
        for (scale, expected_rem) in [
            (UiScalePref::Compact, 14.4_f32),
            (UiScalePref::Standard, 16.0_f32),
            (UiScalePref::Comfortable, 17.6_f32),
            (UiScalePref::Large, 20.0_f32),
        ] {
            let rem = rem_size_px(scale);
            assert!((rem - expected_rem).abs() < 1e-4, "{scale:?}: {rem}");
            let factor = scale.factor();
            assert!((rem * TEXT_DISPLAY_REM - 24.0 * factor).abs() < 1e-4);
            assert!((rem * TEXT_TITLE_REM - 15.0 * factor).abs() < 1e-4);
            assert!((rem * TEXT_BODY_REM - 13.0 * factor).abs() < 1e-4);
            assert!((rem * TEXT_META_REM - 12.0 * factor).abs() < 1e-4);
            assert!((rem * TEXT_CODE_REM - 12.0 * factor).abs() < 1e-4);
        }
    }
}
