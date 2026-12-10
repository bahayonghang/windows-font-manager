//! The single design-token module (`DESIGN.md`, `style:native-glass`, colourway
//! `fluent-blue`).
//!
//! Every colour literal, font family and text size in the app lives here; the
//! style guard (`tests/style_guard.rs`) fails the build otherwise. Values come
//! from `design_catalog.py palette style:native-glass --palette fluent-blue
//! --format json`; do not hand-edit them, re-run the palette instead.

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::*;

use crate::material::Material;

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

/// Fully transparent: the root ground under Mica.
pub fn clear() -> Hsla {
    transparent_black()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Light,
    Dark,
    /// OLED Pure Black: always opaque. Not selectable until a theme setting exists.
    #[allow(dead_code)]
    Oled,
}

/// The 17 canonical `native-glass` roles.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tokens {
    pub mode: Mode,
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
    /// Light, translucent reference (composited over `#F3F3F3` / Mica).
    pub const fn light() -> Self {
        Self {
            mode: Mode::Light,
            window_bg: Tint::solid(0xF3F3F3),
            content_bg: Tint::alpha(0xFFFFFF, 0.50),
            tile_bg: Tint::alpha(0xFFFFFF, 0.65),
            card_bg: Tint::alpha(0xFFFFFF, 0.75),
            bar_bg: Tint::alpha(0xFFFFFF, 0.70),
            hover: Tint::alpha(0x000000, 0.04),
            pressed: Tint::alpha(0x000000, 0.08),
            selection: Tint::alpha(0x005FB8, 0.12),
            border: Tint::alpha(0x000000, 0.08),
            divider: Tint::alpha(0x000000, 0.06),
            control_edge: Tint::alpha(0x000000, 0.52),
            ink: Tint::solid(0x1A1A1A),
            muted: Tint::solid(0x595959),
            accent: Tint::solid(0x005FB8),
            accent_text: Tint::solid(0x0054A6),
            on_accent: Tint::solid(0xFFFFFF),
            danger: Tint::solid(0xB91C1C),
        }
    }

    /// Dark, translucent reference (composited over `#202020` / Mica).
    pub const fn dark() -> Self {
        Self {
            mode: Mode::Dark,
            window_bg: Tint::solid(0x202020),
            content_bg: Tint::alpha(0xFFFFFF, 0.04),
            tile_bg: Tint::alpha(0xFFFFFF, 0.06),
            card_bg: Tint::alpha(0xFFFFFF, 0.07),
            bar_bg: Tint::alpha(0x262626, 0.70),
            hover: Tint::alpha(0xFFFFFF, 0.08),
            pressed: Tint::alpha(0xFFFFFF, 0.05),
            selection: Tint::alpha(0x60CDFF, 0.18),
            border: Tint::alpha(0xFFFFFF, 0.09),
            divider: Tint::alpha(0xFFFFFF, 0.07),
            control_edge: Tint::alpha(0xFFFFFF, 0.55),
            ink: Tint::solid(0xF3F3F3),
            muted: Tint::solid(0xB4B4B4),
            accent: Tint::solid(0x60CDFF),
            accent_text: Tint::solid(0x76D4FF),
            on_accent: Tint::solid(0x101418),
            danger: Tint::solid(0xFF99A4),
        }
    }

    /// OLED Pure Black: every surface opaque.
    pub const fn oled() -> Self {
        Self {
            mode: Mode::Oled,
            window_bg: Tint::solid(0x000000),
            content_bg: Tint::solid(0x0B0B0B),
            tile_bg: Tint::solid(0x121212),
            card_bg: Tint::solid(0x161616),
            bar_bg: Tint::solid(0x0A0A0A),
            hover: Tint::solid(0x1E1E1E),
            pressed: Tint::solid(0x141414),
            selection: Tint::solid(0x1A2E37),
            border: Tint::solid(0x262626),
            divider: Tint::solid(0x1F1F1F),
            control_edge: Tint::solid(0x8A8A8A),
            ink: Tint::solid(0xF5F5F5),
            muted: Tint::solid(0xADADAD),
            accent: Tint::solid(0x60CDFF),
            accent_text: Tint::solid(0x76D4FF),
            on_accent: Tint::solid(0x101418),
            danger: Tint::solid(0xFF99A4),
        }
    }

    /// The pre-composited opaque fallback of this mode (`palette` `opaque.*`).
    pub const fn opaque(self) -> Self {
        match self.mode {
            Mode::Light => Self {
                content_bg: Tint::solid(0xF9F9F9),
                tile_bg: Tint::solid(0xFBFBFB),
                card_bg: Tint::solid(0xFCFCFC),
                bar_bg: Tint::solid(0xFBFBFB),
                hover: Tint::solid(0xE9E9E9),
                pressed: Tint::solid(0xE0E0E0),
                selection: Tint::solid(0xDBE7F1),
                border: Tint::solid(0xE0E0E0),
                divider: Tint::solid(0xE4E4E4),
                control_edge: Tint::solid(0x757575),
                ..Self::light()
            },
            Mode::Dark => Self {
                content_bg: Tint::solid(0x292929),
                tile_bg: Tint::solid(0x2D2D2D),
                card_bg: Tint::solid(0x303030),
                bar_bg: Tint::solid(0x242424),
                hover: Tint::solid(0x323232),
                pressed: Tint::solid(0x2B2B2B),
                selection: Tint::solid(0x334750),
                border: Tint::solid(0x343434),
                divider: Tint::solid(0x303030),
                control_edge: Tint::solid(0x9B9B9B),
                ..Self::dark()
            },
            Mode::Oled => Self::oled(),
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

/// The active token set and material, read by every view.
pub struct UiTheme {
    pub tokens: Tokens,
    pub material: Material,
}

impl Global for UiTheme {}

/// What the root surface paints under the current material.
pub fn root_ground(ui: &UiTheme) -> Hsla {
    match ui.material {
        Material::Mica => clear(),
        Material::Opaque => ui.tokens.window_bg.color(),
    }
}

/// Resolve tokens for the appearance and material, then map them once into the
/// gpui-kit component theme (single source: no parallel token set).
pub fn install(cx: &mut App, appearance: WindowAppearance, material: Material) {
    let (base, theme_mode) = match appearance {
        WindowAppearance::Dark | WindowAppearance::VibrantDark => (Tokens::dark(), ThemeMode::Dark),
        WindowAppearance::Light | WindowAppearance::VibrantLight => {
            (Tokens::light(), ThemeMode::Light)
        }
    };
    let tokens = match material {
        Material::Mica => base,
        Material::Opaque => base.opaque(),
    };
    cx.set_global(UiTheme { tokens, material });

    // Components draw on opaque fills (inputs, popovers, menus never translucent).
    let solid = tokens.opaque();
    let chrome = match material {
        Material::Mica => clear(),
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
pub const LINE_HEIGHT: f32 = 1.4;

#[allow(dead_code)] // DESIGN.md display role; first used by the detail panel.
const TEXT_DISPLAY: f32 = 24.0;
const TEXT_TITLE: f32 = 15.0;
const TEXT_BODY: f32 = 13.0;
const TEXT_META: f32 = 12.0;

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

// ---------------------------------------------------------------------------
// Contrast gates (two chains: translucent-over-reference and opaque)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::{Mode, Tint, Tokens};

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
                assert!(r >= min, "{:?}: {role} on {name} = {r:.2} < {min}", t.mode);
            }
        }
        let r = ratio(t.on_accent, t.accent);
        assert!(r >= 4.5, "{:?}: on-accent on accent = {r:.2}", t.mode);
        let r = ratio(t.danger, content);
        assert!(r >= 4.5, "{:?}: danger on content = {r:.2}", t.mode);
    }

    #[test]
    fn contrast_across_light_dark_oled_reference_and_opaque_chains() {
        for t in [
            Tokens::light(),
            Tokens::dark(),
            Tokens::oled(),
            Tokens::light().opaque(),
            Tokens::dark().opaque(),
            Tokens::oled().opaque(),
        ] {
            check(t);
        }
    }

    #[test]
    fn opaque_sets_have_no_translucent_surface() {
        for t in [Tokens::light(), Tokens::dark(), Tokens::oled()] {
            for s in t.opaque().surfaces() {
                assert_eq!(s.alpha, 1.0, "{:?} opaque surface {s:?}", t.mode);
            }
        }
        assert_eq!(Tokens::oled().opaque(), Tokens::oled());
        assert_eq!(Tokens::dark().opaque().mode, Mode::Dark);
    }

    #[test]
    fn opaque_light_window_layers_match_compositing() {
        // The palette pre-composites window-level layers over window-bg.
        let t = Tokens::light();
        let o = t.opaque();
        assert_eq!(t.content_bg.over(t.window_bg), o.content_bg);
        assert_eq!(t.control_edge.over(t.window_bg), o.control_edge);
        assert_eq!(t.hover.over(t.window_bg), o.hover);
    }
}
