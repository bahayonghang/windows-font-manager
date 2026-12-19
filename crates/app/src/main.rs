//! Windows Font Manager: GPUI Kit shell on a Windows 11 Mica / Mica Alt / Opaque backdrop.
//!
//! Startup order matters (see `DESIGN.md` and design-atlas `gpui-windows.md`):
//! 1. `gpui_kit::init` registers the component Root plugin.
//! 2. Our [`root::MaterialPlugin`] registers *after* it, so its root background
//!    (transparent under Mica / Mica Alt, solid `window-bg` otherwise) wins.
//! 3. Persisted [`font_core::model::AppearanceConfig`] and OS [`material::OsFacts`]
//!    resolve the initial material before the window opens.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod brand_icon;
mod i18n;
mod material;
mod overlays;
mod platform_win;
mod preview_cache;
mod root;
mod shell;
mod theme;
mod views;

use font_core::model::{AppearanceConfig, Config, LanguagePref};
use font_core::paths::DataRoot;
use gpui_kit::component::TitleBar;
use gpui_kit::*;
use wfm::IpcClient;

struct StartupBootstrap {
    data_root: Option<DataRoot>,
    appearance: AppearanceConfig,
    language: LanguagePref,
    single_instance: bool,
}

fn load_startup_bootstrap() -> StartupBootstrap {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(std::path::Path::to_path_buf));
    let data_root = DataRoot::resolve(exe_dir.as_deref()).ok();
    let config: Config = data_root
        .as_ref()
        .and_then(|root| root.load_config().ok())
        .unwrap_or_else(|| Config::default_for_library_dir("Library".into()));
    StartupBootstrap {
        data_root,
        appearance: config.appearance,
        language: config.language,
        single_instance: config.system.single_instance,
    }
}

fn main() {
    let bootstrap = load_startup_bootstrap();

    // Respect `config.system.single_instance` (default true) before creating the GPUI window:
    // if an existing instance already owns the data-root mutex, wake it over Named Pipe IPC and exit 0.
    let _single_instance_guard = if bootstrap.single_instance {
        if let Some(ref root) = bootstrap.data_root {
            let _ = std::fs::create_dir_all(root.root());
            match platform_win::SingleInstanceGuard::try_acquire(root) {
                Ok(Some(guard)) => Some(guard),
                Ok(None) => {
                    let _ = IpcClient::wake_window(root);
                    return;
                }
                Err(_) => None,
            }
        } else {
            None
        }
    } else {
        None
    };

    let startup_appearance = bootstrap.appearance;
    let startup_language = bootstrap.language;

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            gpui_kit::base::LayoutDirection::Ltr.set_global(cx);
            i18n::apply_gpui_locale(startup_language);

            let facts = material::probe();
            cx.set_reduce_motion(facts.reduce_motion);
            let material =
                theme::install_with_config(cx, cx.window_appearance(), &startup_appearance, &facts);
            root::register(cx);

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1280.), px(820.)),
                    cx,
                ))),
                window_min_size: Some(size(px(640.), px(520.))),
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
