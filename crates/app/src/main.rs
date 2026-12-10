//! Windows Font Manager: GPUI Kit shell on a Windows 11 Mica backdrop.
//!
//! Startup order matters (see `DESIGN.md` and design-atlas `gpui-windows.md`):
//! 1. `gpui_kit::init` registers the component Root plugin.
//! 2. Our [`root::MaterialPlugin`] registers *after* it, so its root background
//!    (transparent under Mica, solid `window-bg` otherwise) wins.
//! 3. The material is resolved once from OS facts before the window opens.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod material;
mod root;
mod shell;
mod theme;

use gpui_kit::component::TitleBar;
use gpui_kit::*;

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            gpui_kit::base::LayoutDirection::Ltr.set_global(cx);

            let facts = material::probe();
            cx.set_reduce_motion(facts.reduce_motion);
            let material = material::resolve(&facts);
            theme::install(cx, cx.window_appearance(), material);
            root::register(cx);

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1280.), px(820.)),
                    cx,
                ))),
                window_min_size: Some(size(px(900.), px(600.))),
                window_background: material.window_background(),
                app_id: Some("WindowsFontManager".into()),
                ..TitleBar::window_options()
            };

            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| shell::AppShell::new(window, cx))
            })
            .detach_and_log_err(cx);

            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            cx.activate(true);
        });
}
