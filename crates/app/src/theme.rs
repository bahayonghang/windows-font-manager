//! The single design-token module (`DESIGN.md`, `style:native-glass`).
//!
//! Every colour literal, font family and text size in the app lives here; the
//! style guard (`tests/style_guard.rs`) fails the build otherwise. Values come
//! from `design-atlas` (`style:native-glass` Colourway Dial) across all six
//! chromatic accent presets and all six contrast groups
//! (`{light, dark, oled} x {translucent-reference, opaque-fallback}`).

use std::sync::{Arc, LazyLock};

use font_core::model::TagColorKey;
#[allow(unused_imports)]
pub use font_core::model::{AccentPreset, AppearanceConfig, BackdropPref, ThemeModePref};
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
            match self.mode {
                Mode::Light => Tint::alpha(0x000000, 0.28),
                Mode::Dark => Tint::alpha(0x000000, 0.52),
                Mode::Oled => Tint::solid(0x000000),
            }
        }
    }

    #[cfg(test)]
    fn surfaces(&self) -> [Tint; 11] {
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
        ]
    }
}

/// The active token set, resolved material, persisted appearance config, and OS facts.
pub struct UiTheme {
    pub tokens: Tokens,
    pub material: Material,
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

/// Resolve tokens and material from persisted [`AppearanceConfig`] + [`OsFacts`],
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

    cx.set_global(UiTheme {
        tokens,
        material,
        appearance: config.clone(),
        facts: *facts,
    });

    sync_component_theme(cx, tokens, material);
    material
}

/// Apply updated appearance settings to a live window without restart:
/// 1. Resolves mode + material and updates `UiTheme` + `gpui_kit::component::Theme`.
/// 2. Calls `window.set_background_appearance(...)` whenever the material changes
///    (so `Mica -> Solid/Opaque` immediately paints solid `window_bg`).
/// 3. Synchronizes DWM dark mode (`DWMWA_USE_IMMERSIVE_DARK_MODE`).
/// 4. Refreshes the window.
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
    window.refresh();
    material
}

fn sync_component_theme(cx: &mut App, tokens: Tokens, material: Material) {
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
        theme.font_size = px(TEXT_BODY);
        theme.font_family = UI_FONT.into();
    });
}

// ---------------------------------------------------------------------------
// Typography (two weights only: NORMAL and SEMIBOLD; never MEDIUM)
// ---------------------------------------------------------------------------

pub const UI_FONT: &str = "Segoe UI Variable Text";
#[allow(dead_code)]
pub const CODE_FONT: &str = "Cascadia Mono";
pub const LINE_HEIGHT: f32 = 1.4;

#[allow(dead_code)] // DESIGN.md display role; first used by the detail panel.
const TEXT_DISPLAY: f32 = 24.0;
const TEXT_TITLE: f32 = 15.0;
const TEXT_BODY: f32 = 13.0;
const TEXT_META: f32 = 12.0;
#[allow(dead_code)]
const TEXT_CODE: f32 = 12.0;

/// UI fallback chain: Latin face, then the zh-CN UI face ahead of Japanese
/// faces (avoids Han glyphs resolving to Yu Gothic), then symbols and emoji.
pub fn ui_font_fallbacks() -> FontFallbacks {
    FontFallbacks::from_fonts(
        [
            "Segoe UI",
            "Microsoft YaHei UI",
            "Yu Gothic UI",
            "Segoe UI Symbol",
            "Segoe UI Emoji",
        ]
        .map(String::from)
        .to_vec(),
    )
}

/// Monospace fallback chain for `type_code()` (file paths, OpenType tags, codepoints).
#[allow(dead_code)]
pub fn code_font_fallbacks() -> FontFallbacks {
    FontFallbacks::from_fonts(
        ["Consolas", "Microsoft YaHei UI", "Segoe UI Symbol"]
            .map(String::from)
            .to_vec(),
    )
}

/// OpenType tabular numerals (`tnum`) feature set for counters, metrics, and readouts.
#[allow(dead_code)]
pub fn tnum_features() -> FontFeatures {
    static TNUM: LazyLock<FontFeatures> =
        LazyLock::new(|| FontFeatures(Arc::new(vec![("tnum".into(), 1)])));
    TNUM.clone()
}

/// The type scale from `DESIGN.md`. Views call these instead of `text_size`.
pub trait TypeScale: Styled + Sized {
    #[allow(dead_code)]
    fn type_display(self) -> Self {
        self.text_size(px(TEXT_DISPLAY))
            .font_weight(FontWeight::SEMIBOLD)
    }
    fn type_title(self) -> Self {
        self.text_size(px(TEXT_TITLE))
            .font_weight(FontWeight::SEMIBOLD)
    }
    fn type_body(self) -> Self {
        self.text_size(px(TEXT_BODY))
            .font_weight(FontWeight::NORMAL)
    }
    fn type_meta(self) -> Self {
        self.text_size(px(TEXT_META))
            .font_weight(FontWeight::NORMAL)
    }
    #[allow(dead_code)]
    fn type_code(mut self) -> Self {
        self.style().text.font_fallbacks = Some(code_font_fallbacks());
        self.font_family(CODE_FONT)
            .text_size(px(TEXT_CODE))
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
pub const SETTINGS_MAX_CONTENT_WIDTH: f32 = 980.0;
pub const SETTINGS_MIN_LABEL_WIDTH: f32 = 120.0;

// ---------------------------------------------------------------------------
// Contrast gates (6 presets × 6 groups + semantic tags/status + tabular numerals)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use font_core::model::{AccentPreset, TagColorKey, ThemeModePref};
    use gpui_kit::WindowAppearance;

    use super::{Mode, StatusKind, Tint, Tokens, accent_swatch, resolve_mode, tnum_features};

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

    fn ratio(fg: Tint, bg: Tint) -> f64 {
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
}
