//! Headless GPUI events against a disposable Library. No HWND, tray or OS font registration.
use std::fs;
use std::sync::Arc;

use font_core::activator::InMemoryFontActivator;
use font_core::model::Source;
use font_core::paths::DataRoot;
use font_core::scanner::ScanSourceDir;
use font_core::test_fixtures::{TestFontSpec, build_ttf};
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{AppContext, Entity, TestAppContext, VisualTestContext, WindowAppearance, px, size};
use tempfile::TempDir;
use wfm::FontService;

use super::AppShell;
use crate::material::OsFacts;

struct Library {
    shell: Entity<AppShell>,
    ui: VisualTestContext,
    _dir: TempDir,
}

impl Library {
    fn new() -> Self {
        let mut cx = TestAppContext::single();
        let exe = std::env::current_exe().unwrap();
        let dir = TempDir::new_in(exe.parent().unwrap()).unwrap();
        let fonts = dir.path().join("fonts");
        fs::create_dir(&fonts).unwrap();
        for i in 0..30 {
            let name = format!("Family {i:02}");
            fs::write(
                fonts.join(format!("{name}.ttf")),
                build_ttf(&TestFontSpec::regular(&name)),
            )
            .unwrap();
        }
        let svc = FontService::open_with_activator(
            DataRoot::new(dir.path().join("data"), true),
            Some(vec![ScanSourceDir {
                source: Source::Library,
                path: fonts,
            }]),
            Arc::new(InMemoryFontActivator::new()),
        )
        .unwrap();
        svc.scan().unwrap();
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install_with_config(
                cx,
                WindowAppearance::Light,
                &Default::default(),
                &OsFacts {
                    high_contrast: false,
                    transparency_effects: false,
                    os_build: None,
                    reduce_transparency: false,
                    reduce_motion: true,
                },
            );
            crate::root::register(cx);
        });
        let mut shell = None;
        let window = cx.open_window(size(px(1280.), px(820.)), |window, cx| {
            let view = cx.new(|cx| {
                let mut app = AppShell::new(window, cx);
                app.service = Some(Arc::new(svc));
                app.reload_cached(cx);
                app
            });
            shell = Some(view.clone());
            Root::new(view, window, cx)
        });
        let ui = VisualTestContext::from_window(window.into(), &cx);
        ui.run_until_parked();
        Self {
            shell: shell.unwrap(),
            ui,
            _dir: dir,
        }
    }
}

#[test]
fn grid_click_keeps_three_columns_and_navigation_at_the_same_position() {
    let Library { ui, shell, .. } = &mut Library::new();
    let positions = |ui: &mut VisualTestContext| {
        ui.update(|w, _| [0, 1, 2].map(|i: usize| w.find(("family-card", i)).bounds()))
    };
    let before = positions(ui);
    assert_eq!(before[0].origin.y, before[2].origin.y);
    ui.update(|w, cx| w.click(("family-card", 1usize), cx));
    assert_eq!(positions(ui), before, "loading must not reflow the grid");
    ui.run_until_parked();
    ui.update(|_, cx| {
        let app = shell.read(cx);
        assert!(app.is_family_selected("Family 01"));
        assert_eq!(
            app.detail_state.detail.as_ref().unwrap().family,
            "Family 01"
        );
    });
    assert_eq!(positions(ui), before);
    ui.simulate_keystrokes("escape");
    assert_eq!(positions(ui), before);
    ui.simulate_keystrokes("down");
    ui.update(|_, cx| assert!(shell.read(cx).is_family_selected("Family 04")));
}
