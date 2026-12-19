//! Root surface plugin: paints the window ground and sets the global text style.
//!
//! Registered after `gpui_kit::init`, so its `style` runs after the component
//! plugin and replaces the opaque theme background (which would hide Mica / Mica Alt).
//! When the active material switches live to `Material::Opaque`, [`theme::root_ground`]
//! immediately paints solid `window_bg` without restarting the window.

use gpui_kit::base::{Root, RootPlugin};
use gpui_kit::*;

use crate::theme::{self, UiTheme};

pub struct MaterialPlugin;

pub fn register(cx: &mut App) {
    Root::register_plugin::<MaterialPlugin>(cx, |_, _| MaterialPlugin);
}

impl Render for MaterialPlugin {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl RootPlugin for MaterialPlugin {
    fn prepare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.set_rem_size(px(cx.global::<UiTheme>().typography.rem_size_px));
    }

    fn style(&self, surface: &mut Stateful<Div>, _window: &mut Window, cx: &mut App) {
        let ui = cx.global::<UiTheme>();
        let ground = theme::root_ground(ui);
        let ink = ui.tokens.ink.color();
        let s = surface.style();
        s.background = Some(ground.into());
        let text = &mut s.text;
        text.color = Some(ink);
        text.font_family = Some(ui.typography.ui_font.clone());
        text.font_fallbacks = Some(ui.typography.ui_fallbacks.clone());
        text.font_size = Some(rems(theme::TEXT_BODY_REM).into());
        text.line_height = Some(relative(theme::LINE_HEIGHT));
    }

    fn has_open_layers(&self, _cx: &App) -> bool {
        false
    }
}
