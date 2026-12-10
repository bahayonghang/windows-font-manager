//! Windows Font Manager: GPUI Kit shell on a Windows 11 Mica / Mica Alt / Opaque backdrop.
//!
//! Startup order matters (see `DESIGN.md` and design-atlas `gpui-windows.md`):
//! 1. `gpui_kit::init` registers the component Root plugin.
//! 2. Our [`root::MaterialPlugin`] registers *after* it, so its root background
//!    (transparent under Mica / Mica Alt, solid `window-bg` otherwise) wins.
//! 3. Persisted [`font_core::model::AppearanceConfig`] and OS [`material::OsFacts`]
//!    resolve the initial material before the window opens.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod material;
mod overlays;
mod preview_cache;
mod root;
mod shell;
mod theme;
mod views;

use font_core::model::AppearanceConfig;
use font_core::paths::DataRoot;
use gpui_kit::component::TitleBar;
use gpui_kit::*;

fn load_startup_appearance() -> AppearanceConfig {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(std::path::Path::to_path_buf));
    DataRoot::resolve(exe_dir.as_deref())
        .ok()
        .and_then(|root| root.load_config().ok())
        .map(|cfg| cfg.appearance)
        .unwrap_or_default()
}

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            gpui_kit::base::LayoutDirection::Ltr.set_global(cx);

            let facts = material::probe();
            cx.set_reduce_motion(facts.reduce_motion);
            let appearance = load_startup_appearance();
            let material =
                theme::install_with_config(cx, cx.window_appearance(), &appearance, &facts);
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
