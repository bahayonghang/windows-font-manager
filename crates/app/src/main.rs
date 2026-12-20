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
mod icons;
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

impl StartupBootstrap {
    fn window_options(&self) -> WindowOptions {
        WindowOptions {
            titlebar: Some(TitlebarOptions {
                title: Some(i18n::tr(self.language, i18n::StrKey::AppTitle).into()),
                ..TitleBar::title_bar_options()
            }),
            window_min_size: Some(size(px(640.), px(520.))),
            app_id: Some("WindowsFontManager".into()),
            ..TitleBar::window_options()
        }
    }
}

fn load_startup_bootstrap(data_root: Option<DataRoot>) -> StartupBootstrap {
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
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(std::path::Path::to_path_buf));
    let bootstrap = load_startup_bootstrap(DataRoot::resolve(exe_dir.as_deref()).ok());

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

    gpui_kit::application()
        .with_assets(icons::AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            gpui_kit::base::LayoutDirection::Ltr.set_global(cx);
            i18n::apply_gpui_locale(bootstrap.language);

            let facts = material::probe();
            cx.set_reduce_motion(facts.reduce_motion);
            let material = theme::install_with_config(
                cx,
                cx.window_appearance(),
                &bootstrap.appearance,
                &facts,
            );
            root::register(cx);

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1280.), px(820.)),
                    cx,
                ))),
                window_background: material.window_background(),
                ..bootstrap.window_options()
            };

            gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| shell::AppShell::new(bootstrap.language, window, cx))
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

#[cfg(test)]
mod tests {
    use super::{Config, DataRoot, LanguagePref, load_startup_bootstrap};

    #[test]
    fn native_title_at_creation_uses_the_saved_language_with_custom_chrome() {
        let dir = tempfile::tempdir().unwrap();
        let root = DataRoot::new(dir.path().to_owned(), true);
        let mut config = Config::default_for_library_dir(root.library_dir());
        for (language, expected) in [
            (LanguagePref::ZhCn, "字体管理器"),
            (LanguagePref::En, "Font Manager"),
        ] {
            config.language = language;
            root.save_config(&config).unwrap();
            let options = load_startup_bootstrap(Some(root.clone())).window_options();
            let titlebar = options.titlebar.expect("custom title bar");
            assert_eq!(titlebar.title.as_deref(), Some(expected));
            assert!(titlebar.appears_transparent);
            assert!(options.app_owns_titlebar_drag);
        }
    }
}
