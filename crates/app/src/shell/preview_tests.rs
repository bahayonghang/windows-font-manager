//! Headless GPUI events against a disposable Library. No HWND, tray or OS font registration.
use std::fs;
use std::sync::Arc;

use font_core::activator::InMemoryFontActivator;
use font_core::model::{AppearanceConfig, FontFormat, LanguagePref, Source, UiScalePref};
use font_core::paths::DataRoot;
use font_core::query::SortOrder;
use font_core::scanner::ScanSourceDir;
use font_core::test_fixtures::{TestFontSpec, build_ttc, build_ttf};
use gpui_kit::base::Root;
use gpui_kit::test::{TestQueryExt, TestWindowExt};
use gpui_kit::{
    AppContext, Entity, Modifiers, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext,
    WindowAppearance, point, px, size,
};
use tempfile::TempDir;
use wfm::FontService;

use super::AppShell;
use crate::material::OsFacts;
use crate::theme::{AccentPreset, Mode, Tint, Tokens, UiTheme, tests::ratio};

/// A disposable Library with its headless browser, synthetic System source and test data root.
struct Library {
    shell: Entity<AppShell>,
    ui: VisualTestContext,
    _dir: TempDir,
}

impl Library {
    fn new() -> Self {
        Self::with_scale(UiScalePref::Standard)
    }

    fn with_scale(ui_scale: UiScalePref) -> Self {
        Self::with_language(ui_scale, LanguagePref::ZhCn)
    }

    fn filtered_compare() -> Self {
        let mut lib = Self::new();
        let Self { ui, shell, .. } = &mut lib;
        ui.update(|w, cx| {
            for i in 0..4usize {
                w.click(("card-cmp", i), cx);
            }
            w.press("/", cx);
            w.input("Family 1", cx);
        });
        ui.run_until_parked();
        ui.update(|_, cx| shell.update(cx, |app, cx| app.reload_cached(cx)));
        ui.run_until_parked();
        ui.update(|w, cx| {
            assert_eq!(shell.read(cx).families()[0].family, "Family 10");
            assert_eq!(shell.read(cx).compare_state.count(), 4);
            w.click("btn-compare", cx);
        });
        ui.run_until_parked();
        ui.update(|w, cx| w.click(("compare-col-info", 0usize), cx));
        ui.run_until_parked();
        ui.update(|w, _| assert_eq!(w.find("preview-scope").label(), Some("Family 00")));
        lib
    }

    fn with_language(ui_scale: UiScalePref, language: LanguagePref) -> Self {
        Self::with_context(ui_scale, language, TestAppContext::single())
    }

    fn with_context(ui_scale: UiScalePref, language: LanguagePref, mut cx: TestAppContext) -> Self {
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
        let system = dir.path().join("synthetic-system");
        fs::create_dir(&system).unwrap();
        fs::write(
            system.join("ReadOnly.ttf"),
            build_ttf(&TestFontSpec::regular("Read Only")),
        )
        .unwrap();
        let svc = FontService::open_with_activator(
            DataRoot::new(dir.path().join("data"), true),
            Some(vec![
                ScanSourceDir {
                    source: Source::Library,
                    path: fonts,
                },
                ScanSourceDir {
                    source: Source::System,
                    path: system,
                },
            ]),
            Arc::new(InMemoryFontActivator::new()),
        )
        .unwrap();
        svc.scan().unwrap();
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install_with_config(
                cx,
                WindowAppearance::Light,
                &AppearanceConfig {
                    ui_scale,
                    ..Default::default()
                },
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
                let mut app = AppShell::new(language, window, cx);
                app.service = Some(Arc::new(svc));
                app.reload_cached(cx);
                app
            });
            shell = Some(view.clone());
            Root::new(view, window, cx)
        });
        let mut ui = VisualTestContext::from_window(window.into(), &cx);
        // Only the in-memory TestPlatform: dispatch focus transitions as in a foreground view.
        ui.update(|w, _| w.activate_window());
        ui.run_until_parked();
        Self {
            shell: shell.unwrap(),
            ui,
            _dir: dir,
        }
    }
}

#[test]
fn family_click_and_details_share_a_target_but_modified_clicks_only_select() {
    let Library { ui, shell, .. } = &mut Library::new();
    for (view, row, info, next_row) in [
        ("view-grid", "family-card", "card-info", "Family 03"),
        ("view-list", "family-row", "row-info", "Family 01"),
        ("view-specimen", "specimen-card", "spec-info", "Family 02"),
    ] {
        ui.update(|w, cx| w.click(view, cx));
        ui.run_until_parked();
        ui.update(|w, cx| {
            let before = w.find((row, 0usize)).bounds();
            w.click((row, 0usize), cx);
            assert_eq!(w.find("preview-scope").label(), Some("Family 00"));
            assert_eq!(w.find((row, 0usize)).bounds(), before);
            assert!(shell.read(cx).is_family_selected("Family 00"));
            w.press("escape", cx);
            assert_eq!(w.find((row, 0usize)).bounds(), before);
            w.press("down", cx);
            assert!(shell.read(cx).is_family_selected(next_row));
            w.press("up", cx);
            for (control, shift, target) in
                [(true, false, 2usize), (true, true, 3), (false, true, 1)]
            {
                w.click_with_modifiers(
                    (row, target),
                    Modifiers {
                        control,
                        shift,
                        ..Default::default()
                    },
                    cx,
                );
                let app = shell.read(cx);
                assert!(!app.detail_state.is_open());
                assert!(app.is_family_selected("Family 02"));
                assert_eq!(app.is_family_selected("Family 00"), control);
                assert_eq!(app.is_family_selected("Family 03"), control && shift);
            }
            w.click((info, 0usize), cx);
            assert_eq!(w.find("preview-scope").label(), Some("Family 00"));
            w.click("detail-close-btn", cx);
            w.press("shift-right", cx);
            let app = shell.read(cx);
            assert!(
                app.is_family_selected("Family 00"),
                "{view}: Details resets the range anchor"
            );
            assert!(app.is_family_selected("Family 01"));
            assert!(!app.is_family_selected("Family 02"));
        });
        ui.run_until_parked();
        ui.update(|_, cx| assert!(!shell.read(cx).detail_state.is_open()));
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

#[test]
fn last_row_stays_reachable_and_stationary_from_multi_selection_through_preview() {
    let Library { ui, shell, .. } = &mut Library::new();
    let mut shifts = Vec::new();
    for (view, row) in [
        ("view-grid", "family-card"),
        ("view-list", "family-row"),
        ("view-specimen", "specimen-card"),
    ] {
        ui.update(|w, cx| {
            w.click(view, cx);
            w.press("home", cx);
            w.press("shift-right", cx);
            assert!(shell.read(cx).is_family_selected("Family 01"));
            w.scroll(
                (row, 0usize),
                ScrollDelta::Pixels(point(px(0.), px(-10000.))),
                cx,
            );
        });
        ui.run_until_parked();
        let last = (row, 30usize);
        let (before, loading) = ui.update(|w, cx| {
            let bounds = w.find(last).bounds();
            assert!(bounds.bottom() <= px(820.));
            assert!(w.find("batch-clear").visible());
            assert!(shell.read(cx).is_family_selected("Family 00"));
            // Click near the lower edge, not just the unobstructed center.
            let hit = point(bounds.size.width / 2., bounds.size.height - px(3.));
            w.click_at(last, hit, cx);
            assert!(shell.read(cx).detail_state.loading);
            assert_eq!(w.find("preview-scope").label(), Some("Read Only"), "{view}");
            (bounds, w.find(last).bounds())
        });
        ui.run_until_parked();
        ui.update(|w, cx| {
            let loaded = w.find(last).bounds();
            w.press("escape", cx);
            let closed = w.find(last).bounds();
            assert!(shell.read(cx).is_family_selected("Read Only"));
            if [loading, loaded, closed] != [before; 3] {
                shifts.push((view, before, loading, loaded, closed));
            }
        });
    }
    assert!(shifts.is_empty(), "{shifts:?}");
}

#[test]
fn batch_actions_remain_reachable_in_a_small_window() {
    let Library { ui, shell, .. } = &mut Library::with_scale(UiScalePref::Large);
    ui.simulate_resize(size(px(640.), px(520.)));
    ui.run_until_parked();
    ui.update(|w, cx| {
        w.press("home", cx);
        w.press("shift-right", cx);
        assert!(shell.read(cx).is_family_selected("Family 00"));
        assert!(shell.read(cx).is_family_selected("Family 01"));
        w.click("batch-clear", cx);
        assert!(!shell.read(cx).is_family_selected("Family 00"));
        assert!(shell.read(cx).is_family_selected("Family 01"));
    });
}

#[test]
fn dragging_and_independent_controls_do_not_dispatch_a_family_click() {
    let Library { ui, shell, .. } = &mut Library::new();
    ui.update(|w, cx| {
        w.drag_to(("family-card", 1usize), ("family-card", 0usize), cx);
        assert!(!shell.read(cx).detail_state.is_open());
        w.click(("fav-star", 1usize), cx);
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        assert!(shell.read(cx).families()[1].favorite);
        assert!(!shell.read(cx).detail_state.is_open());
        w.click(("act-toggle", 1usize), cx);
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        assert!(shell.read(cx).families()[1].is_active());
        assert!(!shell.read(cx).detail_state.is_open());
        w.click(("card-cmp", 1usize), cx);
        w.click(("card-cmp", 2usize), cx);
        assert_eq!(shell.read(cx).compare_state.count(), 2);
        assert!(!shell.read(cx).detail_state.is_open());
        w.click("btn-compare", cx);
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        let before = w.find(("compare-col-info", 1usize)).bounds();
        w.click(("compare-col-info", 1usize), cx);
        assert_eq!(w.find("preview-scope").label(), Some("Family 02"));
        assert_eq!(w.find(("compare-col-info", 1usize)).bounds(), before);
        w.press("escape", cx);
        assert!(shell.read(cx).compare_state.active);
        assert_eq!(shell.read(cx).compare_state.count(), 2);
        w.click("btn-compare", cx);
        w.click("view-specimen", cx);
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        // A single-Face Family has no next Face. Neither this nor the inactive
        // reset control should fall through to the underlying specimen card.
        for control in ["spec-face-next", "spec-size-val", "spec-size-inc"] {
            w.click((control, 1usize), cx);
            assert!(!shell.read(cx).detail_state.is_open(), "{control}");
        }
        assert!(shell.read(cx).specimen_state.has_custom_size("Family 01"));
        w.click(("spec-size-val", 1usize), cx);
        assert!(!shell.read(cx).specimen_state.has_custom_size("Family 01"));
        assert!(!shell.read(cx).detail_state.is_open());
    });
}

#[test]
fn search_defaults_to_the_first_match_only_for_a_filtered_single_selection() {
    for deselect in [false, true] {
        let Library { ui, shell, .. } = &mut Library::new();
        ui.update(|w, cx| {
            assert!(shell.read(cx).is_family_selected("Family 00"));
            if deselect {
                w.click_with_modifiers(
                    ("family-card", 0usize),
                    Modifiers {
                        control: true,
                        ..Default::default()
                    },
                    cx,
                );
            }
            w.press("/", cx);
            w.input("Family 1", cx);
            w.press("enter", cx);
        });
        ui.run_until_parked();
        ui.update(|_, cx| {
            let app = shell.read(cx);
            assert_eq!(app.families()[0].family, "Family 10");
            assert_eq!(app.is_family_selected("Family 10"), !deselect);
        });
    }
}

#[test]
fn ctrl_deselection_leaves_a_range_anchor_not_a_shortcut_target() {
    let Library { ui, shell, .. } = &mut Library::new();
    ui.update(|w, cx| {
        assert!(shell.read(cx).is_family_selected("Family 00"));
        w.click_with_modifiers(
            ("family-card", 0usize),
            Modifiers {
                control: true,
                ..Default::default()
            },
            cx,
        );
        assert!(!shell.read(cx).is_family_selected("Family 00"));
        w.press("f", cx);
        w.press("c", cx);
        shell.update(cx, |app, cx| app.reload_cached(cx));
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        let app = shell.read(cx);
        assert!(!app.families()[0].favorite);
        assert!(!app.is_in_compare("Family 00"));
        assert!(!app.is_family_selected("Family 00"));
        w.press("shift-right", cx);
        assert!(shell.read(cx).is_family_selected("Family 00"));
        assert!(shell.read(cx).is_family_selected("Family 01"));
    });
}

#[test]
fn leaving_compare_does_not_extend_a_browser_selection_with_a_hidden_preview() {
    for exit in ["escape", "btn-compare", "view-grid"] {
        let Library { ui, shell, .. } = &mut Library::filtered_compare();
        ui.update(|w, cx| {
            w.press("escape", cx);
            assert!(shell.read(cx).is_family_selected("Family 00"));
            if exit == "escape" {
                w.press(exit, cx);
            } else {
                w.click(exit, cx);
            }
            w.click_with_modifiers(
                ("family-card", 2usize),
                Modifiers {
                    control: true,
                    ..Default::default()
                },
                cx,
            );
            let app = shell.read(cx);
            assert!(app.is_family_selected("Family 12"));
            assert!(!app.is_family_selected("Family 00"), "{exit}");
            assert!(w.try_find("batch-clear").is_none(), "{exit}");
            w.press("shift-right", cx);
            assert!(w.find("batch-clear").visible());
            assert!(shell.read(cx).is_family_selected("Family 13"));
        });
    }
}

#[test]
fn compare_shortcuts_cannot_use_the_range_in_the_background_grid() {
    let Library { ui, shell, .. } = &mut Library::new();
    ui.update(|w, cx| {
        w.press("shift-right", cx);
        for i in 0..3usize {
            w.click(("card-cmp", i), cx);
        }
        w.click("btn-compare", cx);
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        w.click(("compare-col-remove", 1usize), cx);
        w.press("shift-delete", cx);
        assert!(shell.read(cx).trash_state.pending_confirm.is_none());
        w.press("escape", cx);
        w.press("shift-right", cx);
        for name in ["Family 00", "Family 01", "Family 02"] {
            assert!(shell.read(cx).is_family_selected(name));
        }
    });
}

#[derive(Clone, Copy, Debug)]
enum RemovePin {
    Column,
    Clear,
    Preview,
}

impl RemovePin {
    const ALL: [Self; 3] = [Self::Column, Self::Clear, Self::Preview];

    fn perform(self, index: usize, family: &str, w: &mut gpui_kit::Window, cx: &mut gpui_kit::App) {
        if let Self::Preview = self {
            w.click("detail-compare-toggle", cx);
            assert_eq!(w.find("preview-scope").label(), Some(family));
        }
        w.press("escape", cx);
        match self {
            Self::Column => w.click(("compare-col-remove", index), cx),
            Self::Clear => w.click("compare-clear-all", cx),
            Self::Preview => {}
        }
    }
}

#[test]
fn removing_a_compared_preview_releases_shortcuts_even_when_the_card_still_matches() {
    for remove in RemovePin::ALL {
        let Library { ui, shell, .. } = &mut Library::new();
        ui.update(|w, cx| {
            for i in 0..3usize {
                w.click(("card-cmp", i), cx);
            }
            w.click("btn-compare", cx);
        });
        ui.run_until_parked();
        ui.update(|w, cx| {
            w.click(("compare-col-info", 1usize), cx);
            assert!(shell.read(cx).is_family_selected("Family 01"));
        });
        ui.run_until_parked();
        ui.update(|w, cx| {
            remove.perform(1, "Family 01", w, cx);
            assert!(!shell.read(cx).is_in_compare("Family 01"));
            shell.update(cx, |app, cx| app.reload_cached(cx));
        });
        ui.run_until_parked();
        ui.simulate_keystrokes("shift-delete");
        ui.update(|w, cx| {
            assert!(
                shell.read(cx).trash_state.pending_confirm.is_none(),
                "{remove:?}"
            );
            w.press("f", cx);
        });
        ui.run_until_parked();
        ui.update(|w, cx| {
            let app = shell.read(cx);
            assert_eq!(app.families()[1].family, "Family 01");
            assert!(!app.families()[1].favorite && !app.is_family_selected("Family 01"));
            w.press("escape", cx);
            w.press("delete", cx);
        });
        ui.run_until_parked();
        ui.update(|_, cx| assert!(shell.read(cx).trash_state.trash_items.is_empty()));
    }
}

#[test]
fn failed_detail_refresh_releases_a_removed_compare_column_before_delete() {
    let Library { ui, shell, _dir } = &mut Library::new();
    ui.update(|w, cx| {
        for i in 0..3usize {
            w.click(("card-cmp", i), cx);
        }
        w.click("btn-compare", cx);
    });
    ui.run_until_parked();
    ui.update(|w, cx| w.click(("compare-col-info", 1usize), cx));
    ui.run_until_parked();
    let original = ui.update(|w, cx| {
        w.click("detail-compare-toggle", cx);
        assert!(!shell.read(cx).is_in_compare("Family 01"));
        assert!(shell.read(cx).is_family_selected("Family 01"));
        w.right_click("detail-panel-header", cx);
        shell.update(cx, |app, cx| {
            // The catalog still contains this Family. Only the detail reread fails.
            app.reload_cached(cx);
            app.service.replace(unreadable_catalog(_dir)).unwrap()
        })
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        shell.update(cx, |app, _| app.service = Some(original));
        let app = shell.read(cx);
        assert!(app.compare_state.active && !app.detail_state.is_open());
        assert!(app.root_focus.is_focused(w));
        assert!(app.last_error().unwrap().contains("no such table"));
        w.press("delete", cx);
    });
    ui.run_until_parked();
    ui.update(|_, cx| {
        let app = shell.read(cx);
        assert!(app.trash_state.trash_items.is_empty());
        assert!(!app.is_family_selected("Family 01"));
    });
}

#[test]
fn removing_a_hidden_compare_target_never_transfers_shortcuts_to_the_first_result() {
    for remove in RemovePin::ALL {
        let Library { ui, shell, .. } = &mut Library::filtered_compare();
        ui.update(|w, cx| {
            remove.perform(0, "Family 00", w, cx);
            assert!(!shell.read(cx).is_in_compare("Family 00"));
            shell.update(cx, |app, cx| app.reload_cached(cx));
        });
        ui.run_until_parked();
        ui.simulate_keystrokes("f");
        ui.run_until_parked();
        ui.update(|w, cx| {
            let app = shell.read(cx);
            assert!(app.compare_state.active);
            assert!(!app.families()[0].favorite, "{remove:?}");
            assert!(!app.is_family_selected("Family 00"));
            w.press("escape", cx);
            w.click_with_modifiers(
                ("family-card", 2usize),
                Modifiers {
                    control: true,
                    ..Default::default()
                },
                cx,
            );
            assert!(shell.read(cx).is_family_selected("Family 12"));
            assert!(w.try_find("batch-clear").is_none());
        });
    }
}

#[test]
fn readding_a_compare_column_rejects_its_previous_activation_read() {
    let Library { ui, shell, .. } = &mut Library::new();
    let svc = ui.update(|_, cx| shell.read(cx).service_arc().unwrap());
    let mut pins = super::CompareState::default();
    let family = "Family 00";
    pins.add_family(family.into());
    let (old, _) = pins.take_missing_fetches().pop().unwrap();
    let inactive = svc.get_family_detail(family, false).unwrap();
    assert!(!inactive.is_active());
    pins.remove_family(family);
    svc.activate_fonts(
        &[family.into()],
        font_core::activator::ActivationMode::Persistent,
    )
    .unwrap();
    pins.add_family(family.into());
    let (current, _) = pins.take_missing_fetches().pop().unwrap();
    let active = svc.get_family_detail(family, false).unwrap();
    pins.apply_loaded_detail(current, family, Some(active));
    pins.apply_loaded_detail(old, family, Some(inactive));
    assert!(pins.cached_details().next().unwrap().is_active());
}

#[test]
fn space_uses_the_activation_applied_by_a_collection_or_snapshot_in_compare() {
    use font_core::snapshot::SnapshotApplyMode::Merge;

    let Library { ui, shell, .. } = &mut Library::filtered_compare();
    ui.simulate_keystrokes("escape");
    let svc = ui.update(|_, cx| shell.read(cx).service_arc().unwrap());
    let active = |family| svc.get_family_detail(family, false).unwrap().is_active();
    svc.create_collection("Pinned", None).unwrap();
    svc.add_to_collection("Pinned", "Family 00").unwrap();
    for snapshot in [false, true] {
        assert!(!active("Family 00"));
        ui.update(|_, cx| {
            shell.update(cx, |app, cx| {
                if snapshot {
                    app.apply_snapshot("Saved".into(), Merge, cx);
                } else {
                    app.apply_collection("Pinned".into(), Merge, cx);
                }
            });
        });
        ui.run_until_parked();
        assert!(active("Family 00"));
        if !snapshot {
            svc.take_snapshot("Saved", None, None).unwrap();
        }
        ui.simulate_keystrokes("space");
        ui.run_until_parked();
        assert!(!active("Family 00"), "snapshot: {snapshot}");
        assert!(!active("Family 10"));
    }
}

fn add_family_alias(svc: &FontService, dir: &TempDir) {
    let alias = TestFontSpec::regular("Other").with_localized_family("Family 00");
    fs::write(dir.path().join("fonts/Other.ttf"), build_ttf(&alias)).unwrap();
    svc.scan().unwrap();
    assert_eq!(
        svc.get_family_detail("Other", false)
            .unwrap()
            .localized_family
            .as_deref(),
        Some("Family 00")
    );
}

#[test]
fn a_preview_cannot_activate_or_trash_a_family_through_an_ambiguous_name() {
    for compare in [true, false] {
        let Library { ui, shell, _dir } = &mut if compare {
            Library::filtered_compare()
        } else {
            Library::new()
        };
        if !compare {
            ui.update(|w, cx| w.click(("family-card", 0usize), cx));
            ui.run_until_parked();
        }
        let svc = ui.update(|_, cx| shell.read(cx).service_arc().unwrap());
        add_family_alias(&svc, _dir);
        ui.update(|w, cx| w.click("detail-act-toggle", cx));
        ui.run_until_parked();
        for family in ["Family 00", "Other"] {
            assert!(!svc.get_family_detail(family, false).unwrap().is_active());
        }
        ui.update(|w, _| assert_preview_feedback(w, "多个字族使用名称「Family 00」"));
        ui.update(request_preview_trash);
        ui.run_until_parked();
        assert!(svc.list_trash().unwrap().is_empty());
        ui.update(|w, _| assert_preview_feedback(w, "多个字族使用名称「Family 00」"));
    }
}

#[test]
fn a_compare_button_rejects_an_ambiguous_family_even_when_another_column_is_selected() {
    let Library { ui, shell, _dir } = &mut Library::filtered_compare();
    let svc = ui.update(|_, cx| shell.read(cx).service_arc().unwrap());
    ui.simulate_keystrokes("escape");
    ui.update(|w, cx| w.click(("compare-col-info", 1usize), cx));
    ui.run_until_parked();
    ui.simulate_keystrokes("escape");
    add_family_alias(&svc, _dir);
    ui.update(|w, cx| w.click(("compare-col-act", 0usize), cx));
    ui.run_until_parked();
    ui.update(|w, _| assert!(visible(w, "多个字族使用名称「Family 00」")));

    // A free-form lookup still accepts localized aliases.
    let active = svc
        .activate_fonts(
            &["Family 00".into()],
            font_core::activator::ActivationMode::Persistent,
        )
        .unwrap();
    assert_eq!(active.activated.len(), 2);
    // Updating an unambiguous column also refreshes the active state for column 0.
    ui.update(|w, cx| w.click(("compare-col-act", 1usize), cx));
    ui.run_until_parked();
    assert!(
        svc.get_family_detail("Family 01", false)
            .unwrap()
            .is_active()
    );
    ui.update(|w, cx| w.click(("compare-col-act", 0usize), cx));
    ui.run_until_parked();
    for family in ["Family 00", "Other"] {
        assert!(svc.get_family_detail(family, false).unwrap().is_active());
    }
}

#[test]
fn a_filtered_compare_shortcut_cannot_expand_a_primary_name_to_an_alias() {
    let Library { ui, shell, _dir } = &mut Library::filtered_compare();
    let svc = ui.update(|_, cx| shell.read(cx).service_arc().unwrap());
    add_family_alias(&svc, _dir);
    ui.simulate_keystrokes("escape space");
    ui.run_until_parked();
    assert!(!svc.get_family_detail("Other", false).unwrap().is_active());
    assert!(
        !svc.get_family_detail("Family 00", false)
            .unwrap()
            .is_active()
    );
    ui.simulate_keystrokes("delete");
    ui.run_until_parked();
    assert!(svc.list_trash().unwrap().is_empty());
    ui.update(|w, cx| {
        assert!(visible(w, "多个字族使用名称「Family 00」"));
        w.click("btn-take-partial-snapshot", cx);
        w.click(("input", shell.read(cx).modal_input.entity_id()), cx);
        w.input("Ambiguous", cx);
        w.click("curation-modal-confirm", cx);
    });
    ui.run_until_parked();
    assert!(svc.list_snapshots(false).unwrap().snapshots.is_empty());
}

#[test]
fn compare_marks_only_the_shortcut_target_without_resizing_active_or_inactive_columns() {
    let Library { ui, shell, .. } = &mut Library::new();
    ui.update(|w, cx| {
        for i in 0..2usize {
            w.click(("card-cmp", i), cx);
        }
        w.click("btn-compare", cx);
    });
    ui.run_until_parked();
    ui.update(|w, cx| w.click(("compare-col-act", 0usize), cx));
    ui.run_until_parked();
    let columns = |ui: &mut VisualTestContext| {
        ui.update(|w, _| {
            [0usize, 1].map(|i| {
                let col = w.find(("compare-col", i));
                (col.bounds(), painted_control(w, col).1)
            })
        })
    };
    let initial = columns(ui);
    assert_eq!(initial[0].1, initial[1].1);
    for selected in [1usize, 0] {
        ui.update(|w, cx| w.click(("compare-col-info", selected), cx));
        ui.run_until_parked();
        ui.simulate_keystrokes("escape");
        ui.run_until_parked();
        let current = columns(ui);
        assert_eq!(current[1 - selected], initial[1 - selected]);
        assert_eq!(current[selected].0, initial[selected].0);
        assert_ne!(current[selected].1, initial[selected].1);
        ui.simulate_keystrokes("space");
        ui.run_until_parked();
        ui.update(|_, cx| {
            let svc = shell.read(cx).service_arc().unwrap();
            assert_eq!(
                svc.get_family_detail("Family 00", false)
                    .unwrap()
                    .is_active(),
                selected == 1
            );
            assert!(
                svc.get_family_detail("Family 01", false)
                    .unwrap()
                    .is_active()
            );
        });
    }
}

#[test]
fn space_toggles_only_the_selected_compare_column_outside_the_filter() {
    let Library { ui, shell, .. } = &mut Library::filtered_compare();
    ui.simulate_keystrokes("escape");
    for active in [true, false] {
        ui.simulate_keystrokes("space");
        ui.run_until_parked();
        ui.update(|w, cx| {
            let app = shell.read(cx);
            assert!(w.find(("compare-col-info", 0usize)).visible());
            assert!(app.is_family_selected("Family 00"));
            let svc = app.service_arc().unwrap();
            for family in ["Family 00", "Family 01", "Family 10"] {
                let detail = svc.get_family_detail(family, false).unwrap();
                assert_eq!(
                    detail.is_active(),
                    family == "Family 00" && active,
                    "{family}"
                );
            }
        });
    }
}

#[test]
fn delete_targets_only_the_visible_compare_selection_even_when_filtered_out() {
    let Library { ui, shell, .. } = &mut Library::filtered_compare();
    ui.simulate_keystrokes("escape shift-delete");
    ui.update(|w, cx| {
        assert!(shell.read(cx).trash_state.dialog_focus.is_focused(w));
        w.press("escape", cx);
        assert!(shell.read(cx).root_focus.is_focused(w));
        assert!(shell.read(cx).trash_state.trash_items.is_empty());
        w.press("delete", cx);
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        let app = shell.read(cx);
        assert_eq!(app.trash_state.trash_items.len(), 1);
        assert_eq!(app.trash_state.trash_items[0].family_name, "Family 00");
        assert!(!app.is_in_compare("Family 00"));
        assert!(app.is_in_compare("Family 01"));
        assert_eq!(app.families()[0].family, "Family 10");
        w.press("delete", cx);
    });
    ui.run_until_parked();
    ui.update(|_, cx| assert_eq!(shell.read(cx).trash_state.trash_items.len(), 1));
}

#[test]
fn partial_snapshot_validates_every_selected_family_before_overwriting() {
    let Library { ui, shell, _dir } = &mut Library::new();
    let svc = ui.update(|_, cx| shell.read(cx).service_arc().unwrap());
    let selected = ["Family 01".to_owned(), "Family 00".to_owned()];
    let saved = svc.take_selection_snapshot("Chosen", &selected).unwrap();
    assert_eq!(saved.snapshot.face_count, 2);
    let expected = svc.list_snapshots(true).unwrap();
    let faces = expected.snapshots[0].faces.as_ref().unwrap();
    for family in &selected {
        let detail = svc.get_family_detail(family, false).unwrap();
        assert!(
            faces
                .iter()
                .any(|entry| entry.face_id == detail.faces[0].id)
        );
    }
    add_family_alias(&svc, _dir);
    assert!(matches!(
        svc.take_selection_snapshot("Chosen", &selected),
        Err(wfm::ServiceError::AmbiguousFamily(name)) if name == "Family 00"
    ));
    assert!(matches!(
        svc.take_selection_snapshot("Chosen", &["Family 01".into(), "Missing".into()]),
        Err(wfm::ServiceError::TargetNotFound(name)) if name == "Missing"
    ));
    assert_eq!(svc.list_snapshots(true).unwrap(), expected);
}

#[test]
fn partial_snapshot_records_only_the_selected_compare_face_outside_the_filter() {
    let Library { ui, shell, .. } = &mut Library::filtered_compare();
    let svc = ui.update(|_, cx| shell.read(cx).service_arc().unwrap());
    let family = "Family 00";
    let expected = svc.get_family_detail(family, false).unwrap().faces[0]
        .id
        .clone();
    svc.activate_fonts(
        &[family.into(), "Family 01".into(), "Family 10".into()],
        font_core::activator::ActivationMode::Persistent,
    )
    .unwrap();
    ui.simulate_keystrokes("escape");
    ui.update(|w, cx| {
        w.click("btn-take-partial-snapshot", cx);
        w.click(("input", shell.read(cx).modal_input.entity_id()), cx);
        w.input("Chosen", cx);
        w.click("curation-modal-confirm", cx);
    });
    ui.run_until_parked();
    let snapshots = svc.list_snapshots(true).unwrap();
    let saved = snapshots
        .snapshots
        .iter()
        .find(|s| s.name == "Chosen")
        .unwrap();
    let faces = saved.faces.as_ref().unwrap();
    assert_eq!(faces.len(), 1);
    assert_eq!(faces[0].face_id, expected);
}

#[test]
fn confirming_after_a_compare_column_disappears_cannot_move_its_old_target() {
    let Library { ui, shell, .. } = &mut Library::filtered_compare();
    ui.simulate_keystrokes("escape shift-delete");
    ui.update(|w, cx| {
        assert!(shell.read(cx).trash_state.dialog_focus.is_focused(w));
        shell.update(cx, |app, cx| {
            app.compare_state.invalidate_cache();
            cx.notify();
        });
        w.render_frame(cx);
        assert!(w.try_find(("compare-col-info", 0usize)).is_none());
        w.press("enter", cx);
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        let app = shell.read(cx);
        assert!(app.trash_state.pending_confirm.is_none());
        assert!(app.trash_state.trash_items.is_empty());
        assert!(app.is_in_compare("Family 00"));
        assert!(app.root_focus.is_focused(w));
    });
}

#[test]
fn unresolved_compare_column_cannot_target_a_shortcut_or_partial_snapshot() {
    let Library { ui, shell, .. } = &mut Library::filtered_compare();
    ui.simulate_keystrokes("escape");
    ui.update(|w, cx| {
        assert!(w.find("btn-take-partial-snapshot").visible());
        // A catalog invalidation leaves pins, but no columns until details arrive.
        shell.update(cx, |app, cx| {
            app.compare_state.invalidate_cache();
            cx.notify();
        });
        w.render_frame(cx);
        assert!(w.try_find(("compare-col-info", 0usize)).is_none());
        assert!(w.try_find("btn-take-partial-snapshot").is_none());
        for key in ["space", "f", "shift-delete", "delete"] {
            w.press(key, cx);
        }
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        let app = shell.read(cx);
        assert!(w.find("btn-take-partial-snapshot").visible());
        assert!(
            app.trash_state.trash_items.is_empty() && app.trash_state.pending_confirm.is_none()
        );
        let svc = app.service_arc().unwrap();
        for family in ["Family 00", "Family 10"] {
            let detail = svc.get_family_detail(family, false).unwrap();
            assert!(!detail.is_active() && !detail.curation.favorite);
        }
    });
}

#[test]
fn filtered_out_system_family_stays_read_only_in_compare_preview_menu() {
    let Library { ui, shell, .. } = &mut Library::new();
    ui.update(|w, cx| {
        shell.update(cx, |app, cx| {
            app.add_compare_family("Read Only".into(), cx);
            app.add_compare_family("Family 12".into(), cx);
        });
        w.press("/", cx);
        w.input("Family 1", cx);
    });
    ui.run_until_parked();
    ui.update(|_, cx| {
        shell.update(cx, |app, cx| {
            app.toggle_format_filter(FontFormat::Ttf, cx);
            app.set_sort_order(SortOrder::NameDesc, cx);
        })
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        assert_eq!(shell.read(cx).families().len(), 10);
        assert_eq!(shell.read(cx).families()[0].family, "Family 19");
        w.click("btn-compare", cx);
    });
    ui.run_until_parked();
    ui.update(|w, cx| w.click(("compare-col-info", 0usize), cx));
    ui.run_until_parked();
    ui.update(|w, cx| {
        assert_eq!(w.find("preview-scope").label(), Some("Read Only"));
        w.right_click("detail-panel-header", cx);
        // Both activation modes are disabled, so Home must land on Favorite.
        w.press("home", cx);
        w.press("enter", cx);
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        let detail = shell.read(cx).detail_state.detail.as_ref().unwrap();
        assert!(detail.is_system());
        assert!(detail.curation.favorite);
        w.press("escape", cx);
        // A newly opened header must not offer Add for an existing Favorite
        // when neither the visible summaries nor the preview has its state.
        w.click(("compare-col-info", 0usize), cx);
        assert!(shell.read(cx).detail_state.loading);
        w.right_click("detail-panel-header", cx);
        assert!(w.try_find_by_label("移入回收站").is_some());
        assert!(w.try_find_by_label("加入收藏").is_none());
        assert!(w.try_find_by_label("取消收藏").is_none());
        w.press("escape", cx);
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        w.right_click("detail-panel-header", cx);
        assert!(w.find_by_label("取消收藏").visible());
        w.press("escape", cx);
        w.press("escape", cx);
        let app = shell.read(cx);
        assert!(app.compare_state.active);
        assert_eq!(app.search.read(cx).value().as_str(), "Family 1");
        assert_eq!(app.filter_state.format, Some(FontFormat::Ttf));
        assert_eq!(app.filter_state.sort, SortOrder::NameDesc);
        assert_eq!(app.families()[0].family, "Family 19");
        assert!(app.is_family_selected("Read Only"));
        for key in ["space", "shift-delete", "delete", "f"] {
            w.press(key, cx);
        }
    });
    ui.run_until_parked();
    ui.update(|_, cx| {
        let app = shell.read(cx);
        assert!(!app.families()[0].favorite);
        let svc = app.service_arc().unwrap();
        let detail = svc.get_family_detail("Read Only", true).unwrap();
        assert!(!detail.curation.favorite);
        assert!(
            app.trash_state.trash_items.is_empty() && app.trash_state.pending_confirm.is_none()
        );
        assert!(app.is_family_selected("Read Only"));
    });
}

#[test]
fn preview_owns_pointer_and_wheel_even_above_a_scrollable_family() {
    let Library { ui, shell, .. } = &mut Library::new();
    let card =
        |ui: &mut VisualTestContext| ui.update(|w, _| w.find(("family-card", 5usize)).bounds());
    let start = card(ui);
    let outside = start.center() + point(px(100.), px(0.));
    let wheel = ScrollEvent {
        position: outside,
        delta: ScrollDelta::Pixels(point(px(0.), px(-60.))),
        ..Default::default()
    };
    ui.simulate_event(wheel.clone());
    ui.run_until_parked();
    let before = card(ui);
    assert!(
        before.origin.y < start.origin.y,
        "the grid scrolls before opening"
    );
    let zoom = ui.update(|w, cx| {
        w.click(("family-card", 4usize), cx);
        shell.read(cx).preview_size()
    });
    ui.run_until_parked();
    ui.simulate_event(wheel.clone());
    ui.simulate_event(ScrollEvent {
        modifiers: Modifiers {
            control: true,
            ..Default::default()
        },
        ..wheel
    });
    ui.run_until_parked();
    assert_eq!(
        card(ui),
        before,
        "wheel on the backdrop must not move the grid"
    );
    ui.update(|_, cx| assert_eq!(shell.read(cx).preview_size(), zoom));
    ui.simulate_click(before.center(), Modifiers::default());
    ui.update(|_, cx| {
        assert_eq!(
            shell.read(cx).detail_state.open_family.as_deref(),
            Some("Family 04")
        )
    });
    ui.simulate_click(outside, Modifiers::default());
    ui.update(|w, cx| {
        let app = shell.read(cx);
        assert!(app.root_focus.is_focused(w));
        assert!(!app.detail_state.is_open());
        assert!(app.is_family_selected("Family 04"));
    });
    assert_eq!(card(ui), before);
}

#[test]
fn closing_a_loading_family_and_refreshing_the_next_only_shows_the_next_note() {
    let Library { ui, shell, .. } = &mut Library::new();
    ui.update(|w, cx| {
        let svc = shell.read(cx).service_arc().unwrap();
        svc.set_note("Family 00", "A").unwrap();
        svc.set_note("Family 01", "B").unwrap();
        // No scheduler turn: cancel A while its detail is still outstanding.
        w.click(("family-card", 0usize), cx);
        assert!(shell.read(cx).detail_state.loading);
        w.click("detail-close-btn", cx);
        assert!(shell.read(cx).root_focus.is_focused(w));
        w.click(("family-card", 1usize), cx);
        assert!(shell.read(cx).detail_state.loading);
        // A catalog invalidation (e.g. an import) races B's first response.
        shell.update(cx, |app, cx| app.reload_cached(cx));
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        let app = shell.read(cx);
        let detail = app.detail_state.detail.as_ref().unwrap();
        assert_eq!(w.find("preview-scope").label(), Some("Family 01"));
        assert_eq!(detail.family, "Family 01");
        assert_eq!(
            app.detail_state.active_face_id(detail),
            app.families()[1].sample_face_id
        );
        assert_eq!(app.detail_state.note_input.read(cx).value().as_str(), "B");
        w.press("end", cx);
        w.click("preview-note", cx);
        w.press("ctrl-a", cx);
        w.input("unsaved", cx);
        shell.update(cx, |app, cx| app.reload_cached(cx));
    });
    ui.run_until_parked();
    ui.update(|_, cx| {
        let app = shell.read(cx);
        assert_eq!(
            app.detail_state.note_input.read(cx).value().as_str(),
            "unsaved"
        );
    });
}

#[test]
fn late_specimen_bitmap_cannot_replace_the_painted_face_of_the_next_family() {
    use crate::preview_cache::{
        PreviewCache, PreviewLookup, PreviewRequest, ink_channels_from_tint,
    };

    let Library { ui, shell, _dir } = &mut Library::new();
    let fonts = _dir.path().join("fonts");
    for name in ["Family 00.ttf", "Family 01.ttf"] {
        fs::remove_file(fonts.join(name)).unwrap();
    }
    fs::write(
        fonts.join("pair.ttc"),
        build_ttc(&[
            TestFontSpec::regular("Family 00").with_glyph_variant(0),
            TestFontSpec::regular("Family 01").with_glyph_variant(1),
        ]),
    )
    .unwrap();
    ui.update(|w, cx| {
        shell.update(cx, |app, cx| {
            app.service_arc().unwrap().scan().unwrap();
            app.apply_toolbar_preview_text("Abc".into(), w, cx);
            app.reload_cached(cx);
        });
    });
    ui.run_until_parked();

    // The desktop completion pump is disabled on TestPlatform. Give these two
    // real raster jobs a dedicated queue so grid jobs cannot affect delivery order.
    let (mut workers, done) = PreviewCache::new(1024 * 1024);
    let mut open = |index: usize| {
        ui.update(|w, cx| w.click(("card-info", index), cx));
        ui.run_until_parked();
        let req = ui.update(|w, cx| PreviewRequest {
            face_id: shell.read(cx).families()[index].sample_face_id.clone(),
            text: "Abc".into(),
            size_px: 28.,
            dpi_scale: w.scale_factor(),
            ink_channels: ink_channels_from_tint(cx.global::<UiTheme>().tokens.ink),
            max_width_px: f32::from(w.find(("specimen-line", 28usize)).bounds().size.width) as u32,
            max_lines: 2,
        });
        assert!(matches!(
            workers.request_or_get(req.clone()),
            PreviewLookup::Loading
        ));
        let batch = done.wait_drain_blocking().unwrap();
        if index == 0 {
            ui.simulate_keystrokes("escape");
        }
        (req, batch)
    };
    let (a, late) = open(0);
    let (b, first) = open(1);
    assert_eq!(a.face_id.path, b.face_id.path);
    assert_ne!(a.face_id.index, b.face_id.index);
    let deliver = |ui: &mut VisualTestContext, request, batch| {
        ui.update(|w, cx| {
            let image = shell.update(cx, |app, cx| {
                let cache = app.preview_cache_mut();
                cache.ingest_completed(batch);
                let PreviewLookup::Ready(bitmap) = cache.request_or_get(request) else {
                    panic!("worker did not deliver a specimen");
                };
                cx.notify();
                bitmap.image
            });
            w.render_frame(cx);
            image
        })
    };
    let next = deliver(ui, b.clone(), first);
    ui.update(|w, _| assert!(w.has_image_atlas_entry(&next)));
    let previous = deliver(ui, a, late);
    assert_ne!(previous.as_bytes(0).unwrap(), next.as_bytes(0).unwrap());
    ui.update(|w, cx| {
        assert_eq!(w.find("preview-scope").label(), Some("Family 01"));
        assert!(w.has_image_atlas_entry(&next));
        assert!(!w.has_image_atlas_entry(&previous));
        shell.update(cx, |app, _| {
            let PreviewLookup::Ready(line) = app.preview_cache_mut().request_or_get(b) else {
                panic!("B's specimen was lost");
            };
            assert_eq!(line.image.as_bytes(0).unwrap(), next.as_bytes(0).unwrap());
        });
        w.press("escape", cx);
        w.click(("card-info", 0usize), cx);
    });
    ui.run_until_parked();
    ui.update(|w, _| assert!(w.has_image_atlas_entry(&previous)));
}

fn request_preview_trash(w: &mut gpui_kit::Window, cx: &mut gpui_kit::App) {
    w.right_click("detail-panel-header", cx);
    w.press("end", cx);
    w.press("enter", cx);
}

#[test]
fn repeated_preview_trash_reports_busy_then_the_original_file_error_in_place() {
    let Library { ui, shell, _dir } =
        &mut Library::with_language(UiScalePref::Standard, LanguagePref::En);
    ui.update(|w, cx| w.click(("card-info", 1usize), cx));
    ui.run_until_parked();
    fs::remove_file(_dir.path().join("fonts/Family 01.ttf")).unwrap();
    ui.update(|w, cx| {
        request_preview_trash(w, cx);
        request_preview_trash(w, cx);
        assert_preview_feedback(w, "This request was not queued");
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        assert_preview_feedback(w, "Family 01.ttf");
        assert!(!visible(w, "This request was not queued"));
        assert!(shell.read(cx).trash_state.trash_items.is_empty());
    });
}

#[test]
fn overlapping_delete_cannot_replace_the_first_trash_failure() {
    for during_refresh in [false, true] {
        let Library { ui, shell, _dir } = &mut Library::new();
        fs::remove_file(_dir.path().join("fonts/Family 00.ttf")).unwrap();
        ui.update(|w, cx| {
            w.press("delete", cx);
            w.press("right", cx);
            assert!(shell.read(cx).is_family_selected("Family 01"));
        });
        if during_refresh {
            // Stop after the move returns, before its catalog refresh completes.
            while !ui.update(|_, cx| shell.read(cx).catalog_coord.is_loading()) {
                assert!(ui.dispatcher.tick(false));
            }
        }
        ui.update(|w, cx| {
            w.press("delete", cx);
            assert!(visible(w, "上次移入回收站尚未完成"));
        });
        ui.run_until_parked();
        ui.update(|w, cx| {
            let app = shell.read(cx);
            assert!(visible(w, "Family 00.ttf"), "{:?}", app.last_error());
            assert!(app.trash_state.trash_items.is_empty());
            assert!(app.is_family_selected("Family 01"));
            w.press("delete", cx);
        });
        ui.run_until_parked();
        ui.update(|_, cx| {
            let app = shell.read(cx);
            assert_eq!(app.trash_state.trash_items.len(), 1);
            assert_eq!(app.trash_state.trash_items[0].family_name, "Family 01");
            assert_eq!(app.last_error(), None);
        });
    }
}

#[test]
fn deleting_the_entire_range_does_not_arm_delete_for_the_first_survivor() {
    let Library { ui, shell, .. } = &mut Library::new();
    ui.update(|w, cx| {
        w.press("right", cx);
        w.press("shift-right", cx);
        assert!(shell.read(cx).is_family_selected("Family 01"));
        assert!(shell.read(cx).is_family_selected("Family 02"));
        w.press("delete", cx);
    });
    ui.run_until_parked();
    ui.update(|_, cx| {
        assert_eq!(shell.read(cx).trash_state.trash_items.len(), 2);
        shell.update(cx, |app, cx| app.reload_cached(cx));
    });
    ui.run_until_parked();
    ui.simulate_keystrokes("delete");
    ui.run_until_parked();
    ui.update(|_, cx| {
        let app = shell.read(cx);
        assert_eq!(app.trash_state.trash_items.len(), 2);
        assert_eq!(app.families()[0].family, "Family 00");
        assert!(!app.is_family_selected("Family 00"));
    });
}

#[test]
fn trash_from_compare_frees_the_slot_without_retargeting_delete() {
    let Library { ui, shell, .. } = &mut Library::filtered_compare();
    ui.update(request_preview_trash);
    ui.run_until_parked();
    ui.update(|w, cx| {
        let app = shell.read(cx);
        assert!(app.compare_state.active && !app.detail_state.is_open());
        assert_eq!(app.trash_state.trash_items[0].family_name, "Family 00");
        w.press("delete", cx);
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        let app = shell.read(cx);
        let moved: Vec<_> = app
            .trash_state
            .trash_items
            .iter()
            .map(|item| item.family_name.as_str())
            .collect();
        assert_eq!(
            (app.compare_state.count(), moved),
            (3, vec!["Family 00"]),
            "remaining pins: {:?}",
            app.compare_state.families
        );
        assert!(!app.is_in_compare("Family 00"));
        for name in ["Family 01", "Family 02", "Family 03"] {
            assert!(app.is_in_compare(name));
        }
        w.click(("compare-quick-add", 0usize), cx);
        assert!(shell.read(cx).is_in_compare("Family 10"));
    });
}

#[test]
fn moving_a_preview_to_trash_dismisses_only_that_family_without_a_load_error() {
    let Library { ui, shell, .. } = &mut Library::new();
    for (index, switch) in [(1usize, false), (2, true)] {
        ui.update(|w, cx| w.click(("family-card", index), cx));
        ui.run_until_parked();
        let family = ui.update(|w, cx| {
            let family = shell.read(cx).families()[index].family.clone();
            request_preview_trash(w, cx);
            if switch {
                w.press("escape", cx);
                w.click(("family-card", 0usize), cx);
            }
            family
        });
        ui.run_until_parked();
        ui.update(|w, cx| {
            let app = shell.read(cx);
            let moved = &app.trash_state.trash_items;
            assert!(moved.iter().any(|i| i.family_name == family));
            assert_eq!(app.last_error(), None);
            if switch {
                assert_eq!(w.find("preview-scope").label(), Some("Family 00"));
                assert!(app.detail_state.focus.contains_focused(w, cx));
                assert_eq!(app.last_notice(), None);
                w.press("escape", cx);
            }
            let browser = shell.read(cx);
            assert!(!browser.detail_state.is_open());
            assert!(browser.root_focus.is_focused(w));
            assert_eq!(browser.last_notice(), Some("已将 1 个字体文件移入回收站"));
            assert_eq!(browser.last_error(), None);
        });
    }
}

fn visible(w: &gpui_kit::Window, text: &str) -> bool {
    gpui_kit::base::test_support::texts(w)
        .iter()
        .any(|t| t.visible() && t.text().contains(text))
}

fn assert_preview_feedback(w: &gpui_kit::Window, message: &str) {
    let dialog = w.find("preview-scope").bounds();
    let header = w.find("detail-panel-header").bounds();
    let texts = gpui_kit::base::test_support::texts(w);
    let text = texts
        .iter()
        .find(|t| t.visible() && t.text().contains(message))
        .unwrap_or_else(|| panic!("no visible feedback containing {message}"));
    let bounds = text.bounds();
    assert!(bounds.top() >= header.bottom() && bounds.bottom() <= dialog.bottom());
    assert!(bounds.left() >= dialog.left() && bounds.right() <= dialog.right());
}

#[test]
fn failed_trash_keeps_the_preview_and_reports_the_missing_file() {
    let Library { ui, shell, _dir } = &mut Library::new();
    let card = ("family-card", 1usize);
    let before = ui.update(|w, cx| {
        let bounds = w.find(card).bounds();
        w.click(card, cx);
        bounds
    });
    ui.run_until_parked();
    fs::remove_file(_dir.path().join("fonts/Family 01.ttf")).unwrap();
    ui.update(request_preview_trash);
    ui.run_until_parked();
    ui.update(|w, cx| {
        let app = shell.read(cx);
        assert!(app.trash_state.trash_items.is_empty());
        assert_eq!(w.find("preview-scope").label(), Some("Family 01"));
        assert!(app.detail_state.focus.contains_focused(w, cx));
        assert!(app.last_notice().is_none());
        assert!(
            app.last_error()
                .is_some_and(|msg| msg.contains("Family 01.ttf"))
        );
        assert_eq!(w.find(card).bounds(), before);
        assert_preview_feedback(w, "Family 01.ttf");
        w.press("end", cx);
        assert!(w.find("preview-note").visible());
        assert_preview_feedback(w, "Family 01.ttf");
        w.press("escape", cx);
        assert_eq!(w.find(card).bounds(), before);
    });
}

fn preview_with_failed_trash() -> Library {
    let mut lib = Library::new();
    let Library { ui, _dir, .. } = &mut lib;
    ui.update(|w, cx| w.click(("family-card", 1usize), cx));
    ui.run_until_parked();
    fs::remove_file(_dir.path().join("fonts/Family 01.ttf")).unwrap();
    ui.update(request_preview_trash);
    ui.run_until_parked();
    ui.update(|w, _| assert_preview_feedback(w, "Family 01.ttf"));
    lib
}

#[test]
fn failed_reread_returns_the_file_error_to_the_browser_not_a_reopened_preview() {
    for catalog_supersedes_detail in [true, false] {
        let Library { ui, shell, _dir } = &mut preview_with_failed_trash();
        let original = ui.update(|_, cx| {
            shell.update(cx, |app, cx| {
                let original = app.service.replace(unreadable_catalog(_dir)).unwrap();
                crate::views::detail_panel::refresh_open_detail(app, cx);
                if catalog_supersedes_detail {
                    app.reload_cached(cx);
                }
                original
            })
        });
        ui.run_until_parked();
        ui.update(|w, cx| {
            let app = shell.read(cx);
            assert!(!app.detail_state.is_open() && app.root_focus.is_focused(w));
            let error = app.last_error().unwrap();
            assert!(error.contains("Family 01.ttf"), "{error}");
            shell.update(cx, |app, _| app.service = Some(original));
            w.click(("family-card", 1usize), cx);
        });
        ui.run_until_parked();
        ui.update(|w, cx| {
            assert_eq!(w.find("preview-scope").label(), Some("Family 01"));
            assert_eq!(shell.read(cx).last_error(), None);
            w.press("escape", cx);
            assert!(visible(w, "Family 01.ttf"));
        });
    }
}

#[test]
fn rescan_removing_the_last_failed_face_preserves_the_file_error() {
    let Library { ui, shell, .. } = &mut preview_with_failed_trash();
    ui.update(|_, cx| {
        shell.update(cx, |app, cx| {
            app.service_arc().unwrap().scan().unwrap();
            app.reload_cached(cx);
        });
    });
    ui.run_until_parked();
    ui.update(|_, cx| {
        let app = shell.read(cx);
        assert!(!app.detail_state.is_open());
        let error = app.last_error().unwrap();
        assert!(error.contains("Family 01.ttf"), "{error}");
    });
}

#[test]
fn browser_import_finishes_behind_a_later_preview() {
    let Library { ui, shell, _dir } = &mut Library::new();
    let source = _dir.path().join("New.ttf");
    fs::write(&source, build_ttf(&TestFontSpec::regular("New"))).unwrap();
    ui.update(|w, cx| {
        shell.update(cx, |app, cx| {
            crate::views::trash::start_import_paths(app, vec![source], cx)
        });
        assert_eq!(shell.read(cx).last_notice(), Some("正在导入字体文件…"));
        w.click(("family-card", 1usize), cx);
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        assert_eq!(w.find("preview-scope").label(), Some("Family 01"));
        assert_eq!(shell.read(cx).last_notice(), None);
        w.press("escape", cx);
        let app = shell.read(cx);
        assert!(!app.trash_state.importing);
        assert!(
            app.last_notice()
                .unwrap()
                .starts_with("已导入 1 个字体文件")
        );
    });
}

#[test]
fn late_favorite_cannot_post_to_a_different_or_reopened_preview() {
    for next in [2usize, 1] {
        let Library { ui, shell, .. } = &mut Library::new();
        ui.update(|w, cx| w.click(("family-card", 1usize), cx));
        ui.run_until_parked();
        ui.update(|w, cx| {
            w.click("detail-fav-btn", cx);
            w.press("escape", cx);
            w.click(("family-card", next), cx);
        });
        ui.run_until_parked();
        ui.update(|w, cx| {
            let app = shell.read(cx);
            assert!(app.families()[1].favorite);
            assert_eq!(
                w.find("preview-scope").label(),
                Some(app.families()[next].family.as_str())
            );
            assert_eq!(app.last_notice(), None);
            w.press("escape", cx);
            assert_eq!(
                shell.read(cx).last_notice(),
                Some("已收藏字族「Family 01」")
            );
        });
    }
}

#[test]
fn quick_add_and_preview_toggle_report_the_same_compare_count_to_their_own_surface() {
    let Library { ui, shell, .. } =
        &mut Library::with_language(UiScalePref::Standard, LanguagePref::En);
    let added = "Added \"Family 00\" to Compare (2/4)";
    let removed = "Removed \"Family 00\" from Compare";
    ui.update(|w, cx| {
        w.click(("card-cmp", 1usize), cx);
        w.click("btn-compare", cx);
        w.click(("compare-quick-add", 0usize), cx);
        assert_eq!(shell.read(cx).last_notice(), Some(added));
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        w.click(("compare-col-remove", 1usize), cx);
        assert_eq!(shell.read(cx).last_notice(), Some(removed));
        w.press("escape", cx);
        w.click(("card-info", 0usize), cx);
        assert!(shell.read(cx).detail_state.is_open());
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        w.click("detail-compare-toggle", cx);
        assert_preview_feedback(w, added);
        w.click("detail-compare-toggle", cx);
        assert_eq!(shell.read(cx).last_notice(), Some(removed));
        w.click("detail-compare-toggle", cx);
        assert_preview_feedback(w, added);
        w.press("escape", cx);
        assert_eq!(shell.read(cx).last_notice(), Some(removed));
    });
}

#[test]
fn preview_actions_report_in_place_without_replacing_browser_feedback() {
    let Library { ui, shell, .. } = &mut Library::new();
    let card = ("family-card", 1usize);
    let before = ui.update(|w, cx| {
        w.click(("card-cmp", 0usize), cx);
        let bounds = w.find(card).bounds();
        w.click(card, cx);
        bounds
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        w.click("detail-compare-toggle", cx);
        assert_preview_feedback(w, "Family 01");
        w.click("detail-fav-btn", cx);
        // A watcher refresh supersedes the detail request, not the preview session.
        shell.update(cx, |app, cx| app.reload_cached(cx));
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        assert!(shell.read(cx).families()[1].favorite);
        assert_preview_feedback(w, "已收藏字族「Family 01」");
        assert_eq!(w.find(card).bounds(), before);
        w.press("escape", cx);
        assert_eq!(w.find(card).bounds(), before);
        w.click(("family-card", 2usize), cx);
        assert!(shell.read(cx).last_notice().is_none());
    });
}

#[test]
fn mixed_trash_while_opening_a_moved_family_keeps_the_failed_files_error() {
    let Library { ui, shell, _dir } = &mut Library::new();
    fs::remove_file(_dir.path().join("fonts/Family 01.ttf")).unwrap();
    ui.update(|w, cx| {
        w.press("home", cx);
        w.press("shift-right", cx);
        w.press("delete", cx);
        // Open A before the batch completes. A moves but B is missing on disk.
        w.click(("family-card", 0usize), cx);
        assert!(shell.read(cx).detail_state.loading);
        assert_eq!(w.find("preview-scope").label(), Some("Family 00"));
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        let app = shell.read(cx);
        assert_eq!(app.trash_state.trash_items.len(), 1);
        assert_eq!(app.trash_state.trash_items[0].family_name, "Family 00");
        assert!(!app.detail_state.is_open());
        assert!(app.root_focus.is_focused(w));
        let error = app.last_error().unwrap();
        assert!(error.contains("Family 01.ttf"), "{error}");
        assert!(app.last_notice().is_some());
        assert!(
            gpui_kit::base::test_support::texts(w)
                .iter()
                .any(|t| t.visible() && t.text().contains("Family 01.ttf"))
        );
    });
}

#[test]
fn watcher_removing_a_failed_batch_member_keeps_the_browser_error_out_of_its_preview() {
    let Library { ui, shell, _dir } = &mut Library::new();
    fs::remove_file(_dir.path().join("fonts/Family 01.ttf")).unwrap();
    ui.update(|w, cx| {
        w.press("shift-right", cx);
        w.press("delete", cx);
        w.click(("family-card", 1usize), cx);
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        assert_eq!(w.find("preview-scope").label(), Some("Family 01"));
        assert_eq!(shell.read(cx).last_error(), None);
        shell.update(cx, |app, cx| {
            app.service_arc().unwrap().scan().unwrap();
            app.reload_cached(cx);
        });
    });
    ui.run_until_parked();
    ui.update(|_, cx| {
        let app = shell.read(cx);
        assert!(!app.detail_state.is_open());
        assert_eq!(app.last_notice(), Some("已将 1 个字体文件移入回收站"));
        let error = app.last_error().unwrap();
        assert!(error.contains("Family 01.ttf"), "{error}");
    });
}

#[test]
fn moving_a_shared_ttc_while_opening_its_other_family_keeps_the_real_failure() {
    let Library { ui, shell, _dir } = &mut Library::new();
    let fonts = _dir.path().join("fonts");
    for name in ["Family 00.ttf", "Family 02.ttf"] {
        fs::remove_file(fonts.join(name)).unwrap();
    }
    fs::write(
        fonts.join("Shared.ttc"),
        build_ttc(&[
            TestFontSpec::regular("Family 00"),
            TestFontSpec::regular("Family 02"),
        ]),
    )
    .unwrap();
    ui.update(|_, cx| {
        shell.update(cx, |app, cx| {
            app.service_arc().unwrap().scan().unwrap();
            app.reload_cached(cx);
        })
    });
    ui.run_until_parked();
    fs::remove_file(fonts.join("Family 01.ttf")).unwrap();
    ui.update(|w, cx| {
        w.press("home", cx);
        w.press("shift-right", cx);
        w.press("delete", cx);
        w.click(("family-card", 2usize), cx);
        assert_eq!(w.find("preview-scope").label(), Some("Family 02"));
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        let app = shell.read(cx);
        assert_eq!(app.trash_state.trash_items[0].family_name, "Family 00");
        assert!(!app.detail_state.is_open());
        assert!(app.root_focus.is_focused(w));
        let error = app.last_error().unwrap();
        assert!(error.contains("Family 01.ttf"), "{error}");
        assert!(!error.contains("Family 02"), "{error}");
        assert!(!visible(w, "目录中已找不到字族「Family 02」"));
    });
}

#[test]
fn partial_trash_keeps_the_surviving_face_and_shows_both_outcomes() {
    let Library { ui, shell, _dir } = &mut Library::new();
    let fonts = _dir.path().join("fonts");
    for (style, weight) in [("Bold", 700), ("Light", 300)] {
        let spec = TestFontSpec::regular("Family 00").with_style(style, weight, false);
        fs::write(fonts.join(format!("{style}.ttf")), build_ttf(&spec)).unwrap();
    }
    ui.update(|w, cx| {
        shell.read(cx).service_arc().unwrap().scan().unwrap();
        w.click(("family-card", 0usize), cx);
    });
    ui.run_until_parked();
    fs::remove_file(fonts.join("Bold.ttf")).unwrap();
    fs::remove_file(fonts.join("Light.ttf")).unwrap();
    ui.update(request_preview_trash);
    ui.run_until_parked();
    ui.update(|w, cx| {
        let app = shell.read(cx);
        let detail = app.detail_state.detail.as_ref().unwrap();
        assert_eq!(detail.faces.len(), 2);
        assert!(
            detail
                .faces
                .iter()
                .all(|f| matches!(f.style.as_str(), "Bold" | "Light"))
        );
        assert!(app.detail_state.focus.contains_focused(w, cx));
        assert_preview_feedback(w, "Bold.ttf");
        assert_preview_feedback(w, "Light.ttf");
        assert_preview_feedback(w, "已将 1 个字体文件移入回收站");
        shell.update(cx, |app, cx| app.reload_cached(cx));
    });
    ui.run_until_parked();
    ui.update(|w, _| {
        assert_preview_feedback(w, "Bold.ttf");
        assert_preview_feedback(w, "Light.ttf");
    });
}

#[test]
fn missing_family_reports_failure_and_releases_focus_and_pointer() {
    let Library { ui, shell, _dir } = &mut Library::new();
    let svc = ui.update(|_, cx| shell.read(cx).service_arc().unwrap());
    // Make a rendered card stale in the isolated Library before opening it.
    fs::remove_file(_dir.path().join("fonts/Family 01.ttf")).unwrap();
    svc.scan().unwrap();
    ui.update(|w, cx| w.click(("family-card", 1usize), cx));
    ui.run_until_parked();
    ui.update(|w, cx| {
        let app = shell.read(cx);
        assert!(!app.detail_state.is_open());
        assert!(
            app.last_error()
                .is_some_and(|msg| msg.contains("Family 01"))
        );
        assert!(app.root_focus.is_focused(w));
        w.press("right", cx);
        assert!(shell.read(cx).is_family_selected("Family 02"));
        w.click(("family-card", 0usize), cx);
        assert_eq!(w.find("preview-scope").label(), Some("Family 00"));
    });
}

// A read-only empty SQLite file fails reads without touching the Library.
fn unreadable_catalog(dir: &TempDir) -> Arc<FontService> {
    let empty = DataRoot::new(dir.path().join("empty"), true);
    fs::create_dir(empty.root()).unwrap();
    fs::write(empty.db_path(), []).unwrap();
    Arc::new(
        FontService::open_readonly_with_activator(empty, Arc::new(InMemoryFontActivator::new()))
            .unwrap()
            .with_os_font_dirs(None, None),
    )
}

#[test]
fn failed_catalog_after_trash_releases_only_a_preview_with_a_moved_file() {
    for affected in [true, false] {
        let Library { ui, shell, _dir } = &mut Library::new();
        let card = ("family-card", 1usize);
        ui.update(|w, cx| w.click(card, cx));
        ui.run_until_parked();
        let original = ui.update(|w, cx| {
            assert!(w.find("detail-fav-btn").visible());
            if affected {
                request_preview_trash(w, cx);
            } else {
                shell.update(cx, |app, cx| {
                    crate::views::trash::move_families_to_trash(app, vec!["Family 00".into()], cx)
                });
            }
            // The move uses the original service; only the follow-up read fails.
            shell.update(cx, |app, _| {
                app.service.replace(unreadable_catalog(_dir)).unwrap()
            })
        });
        while !ui.update(|_, cx| shell.read(cx).catalog_coord.is_loading()) {
            assert!(ui.dispatcher.tick(false));
        }
        assert_eq!(original.list_trash().unwrap().len(), 1);
        ui.update(|w, cx| {
            w.render_frame(cx);
            assert_eq!(w.try_find("detail-fav-btn").is_none(), affected);
            if affected {
                w.right_click("detail-panel-header", cx);
                assert!(w.try_find_by_label("移入回收站").is_none());
            }
        });
        ui.run_until_parked();
        ui.update(|w, cx| {
            assert_eq!(w.try_find("preview-scope").is_none(), affected);
            if affected {
                assert!(w.try_find("detail-fav-btn").is_none());
                assert!(!shell.read(cx).is_family_selected("Family 01"));
                assert!(visible(w, "已将 1 个字体文件移入回收站"));
            } else {
                assert_eq!(w.find("preview-scope").label(), Some("Family 01"));
                assert!(w.find("detail-fav-btn").visible());
                w.press("escape", cx);
            }
            assert!(shell.read(cx).root_focus.is_focused(w));
            assert!(visible(w, "no such table"));
        });
    }
}

#[test]
fn failed_preview_reread_keeps_the_browser_trash_error_visible() {
    let Library { ui, shell, _dir } = &mut Library::new();
    fs::remove_file(_dir.path().join("fonts/Family 00.ttf")).unwrap();
    ui.simulate_keystrokes("delete");
    ui.run_until_parked();
    ui.update(|w, cx| {
        assert!(visible(w, "Family 00.ttf"));
        w.click(("family-card", 1usize), cx);
    });
    ui.run_until_parked();
    let original = ui.update(|w, cx| {
        assert_eq!(w.find("preview-scope").label(), Some("Family 01"));
        shell.update(cx, |app, cx| {
            // The catalog refresh uses the original service; only the detail reread fails.
            app.reload_cached(cx);
            app.service.replace(unreadable_catalog(_dir)).unwrap()
        })
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        assert!(shell.read(cx).root_focus.is_focused(w));
        assert!(visible(w, "no such table"));
        assert!(visible(w, "Family 00.ttf"));
        shell.update(cx, |app, cx| {
            app.service = Some(original);
            app.reload_cached(cx);
        });
    });
    ui.run_until_parked();
    ui.update(|w, _| {
        assert!(!visible(w, "no such table"));
        assert!(visible(w, "Family 00.ttf"));
    });
}

#[test]
fn catalog_retry_clears_only_the_read_error_not_the_failed_trash_operation() {
    let Library { ui, shell, _dir } = &mut Library::new();
    fs::remove_file(_dir.path().join("fonts/Family 00.ttf")).unwrap();
    ui.simulate_keystrokes("delete");
    ui.run_until_parked();
    let broken = unreadable_catalog(_dir);
    let original = ui.update(|w, cx| {
        assert!(visible(w, "Family 00.ttf"));
        shell.update(cx, |app, cx| {
            let original = app.service.replace(broken).unwrap();
            app.reload_cached(cx);
            original
        })
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        assert!(visible(w, "no such table"));
        assert!(visible(w, "Family 00.ttf"));
        shell.update(cx, |app, cx| {
            app.service = Some(original);
            app.reload_cached(cx);
        });
    });
    ui.run_until_parked();
    ui.update(|w, _| {
        assert!(!visible(w, "no such table"));
        assert!(visible(w, "Family 00.ttf"));
    });
}

#[test]
fn only_a_successful_scan_clears_a_scan_failure() {
    let Library { ui, shell, _dir } = &mut Library::new();
    let scan = |ui: &mut VisualTestContext| {
        ui.update(|_, cx| shell.update(cx, |app, cx| app.start_background_scan(cx)));
        // Finish the producer before the single-threaded test scheduler runs
        // the foreground consumer's blocking wait for scan events.
        while ui.dispatcher.tick(true) {}
        ui.run_until_parked();
    };
    let original = ui.update(|_, cx| {
        shell.update(cx, |app, _| {
            app.service.replace(unreadable_catalog(_dir)).unwrap()
        })
    });
    scan(ui);
    let failure = ui.update(|w, cx| {
        let error = shell.read(cx).last_error().unwrap().to_owned();
        assert!(visible(w, &error));
        shell.update(cx, |app, cx| {
            app.service = Some(original);
            app.reload_cached(cx);
        });
        error
    });
    ui.run_until_parked();
    ui.update(|w, _| assert!(visible(w, &failure), "catalog read hid {failure}"));
    scan(ui);
    ui.update(|w, cx| {
        assert_eq!(shell.read(cx).last_error(), None);
        assert!(!visible(w, &failure));
    });
}

#[test]
fn a_late_trash_completion_preserves_the_missing_preview_that_already_closed() {
    let Library { ui, shell, _dir } = &mut Library::with_context(
        UiScalePref::Standard,
        LanguagePref::ZhCn,
        TestAppContext::build(gpui_kit::TestDispatcher::new(1), None),
    );
    fs::remove_file(_dir.path().join("fonts/Family 02.ttf")).unwrap();
    ui.update(|w, cx| {
        shell.read(cx).service_arc().unwrap().scan().unwrap();
        w.press("delete", cx);
        w.click(("family-card", 2usize), cx);
    });
    while ui.update(|_, cx| shell.read(cx).detail_state.is_open()) {
        assert!(ui.dispatcher.tick(false));
    }
    ui.update(|_, cx| {
        let app = shell.read(cx);
        assert!(app.trash_state.moving_to_trash);
        assert!(app.last_error().unwrap().contains("Family 02"));
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        assert!(shell.read(cx).root_focus.is_focused(w));
        assert!(visible(w, "已将 1 个字体文件移入回收站"));
        assert!(visible(w, "Family 02"));
    });
}

#[test]
fn a_concurrent_trash_refresh_does_not_explain_an_unrelated_missing_preview() {
    for fail_first in [false, true] {
        let Library { ui, shell, _dir } = &mut Library::new();
        let fonts = _dir.path().join("fonts");
        if fail_first {
            fs::remove_file(fonts.join("Family 00.ttf")).unwrap();
        }
        ui.update(|w, cx| w.press("delete", cx));
        while !ui.update(|_, cx| shell.read(cx).catalog_coord.is_loading()) {
            assert!(ui.dispatcher.tick(false));
        }
        fs::remove_file(fonts.join("Family 02.ttf")).unwrap();
        ui.update(|w, cx| {
            shell.read(cx).service_arc().unwrap().scan().unwrap();
            w.click(("family-card", 2usize), cx);
            assert_eq!(w.find("preview-scope").label(), Some("Family 02"));
        });
        ui.run_until_parked();
        ui.update(|w, cx| {
            assert!(shell.read(cx).root_focus.is_focused(w));
            assert!(visible(w, "目录中已找不到字族「Family 02」"));
            assert_eq!(visible(w, "Family 00.ttf"), fail_first);
            assert_eq!(visible(w, "已将 1 个字体文件移入回收站"), !fail_first);
        });
    }
}

#[test]
fn missing_preview_and_unrelated_trash_failure_are_both_visible_after_refresh() {
    for (language, message) in [
        (LanguagePref::ZhCn, "目录中已找不到字族「Family 02」"),
        (
            LanguagePref::En,
            "Family \"Family 02\" is no longer in the catalog",
        ),
    ] {
        let Library { ui, shell, _dir } =
            &mut Library::with_language(UiScalePref::Standard, language);
        fs::remove_file(_dir.path().join("fonts/Family 00.ttf")).unwrap();
        ui.simulate_keystrokes("delete");
        ui.run_until_parked();
        ui.update(|w, cx| {
            assert!(visible(w, "Family 00.ttf"));
            w.click(("card-info", 2usize), cx);
            assert!(shell.read(cx).detail_state.is_open(), "{language:?}");
        });
        ui.run_until_parked();
        fs::remove_file(_dir.path().join("fonts/Family 02.ttf")).unwrap();
        ui.update(|w, cx| {
            assert_eq!(w.find("preview-scope").label(), Some("Family 02"));
            shell.read(cx).service_arc().unwrap().scan().unwrap();
            shell.update(cx, |app, cx| app.reload_cached(cx));
        });
        ui.run_until_parked();
        ui.update(|w, cx| {
            assert!(shell.read(cx).root_focus.is_focused(w));
            assert!(visible(w, "Family 00.ttf"));
            assert!(visible(w, message), "{message}");
        });
    }
}

#[test]
fn an_earlier_catalog_success_cannot_erase_a_failed_jump_preview() {
    // This schedule finishes the new detail request before the older catalog.
    let Library { ui, shell, _dir } = &mut Library::with_context(
        UiScalePref::Standard,
        LanguagePref::ZhCn,
        TestAppContext::build(gpui_kit::TestDispatcher::new(3), None),
    );
    ui.update(|w, cx| {
        w.press("/", cx);
        w.input("Family 0", cx);
        w.press("enter", cx);
    });
    ui.run_until_parked();
    fs::remove_file(_dir.path().join("fonts/Family 29.ttf")).unwrap();
    ui.update(|w, cx| {
        let app = shell.read(cx);
        assert_eq!(app.families().len(), 10);
        app.service_arc().unwrap().scan().unwrap();
        w.right_click(("family-card", 1usize), cx);
        for key in ["2", "9", "enter"] {
            w.press(key, cx);
        }
        assert_eq!(w.find("preview-scope").label(), Some("Family 29"));
    });
    while ui.update(|_, cx| shell.read(cx).detail_state.is_open()) {
        assert!(ui.dispatcher.tick(false));
    }
    ui.update(|_, cx| {
        let app = shell.read(cx);
        assert_eq!(app.families().len(), 10);
        assert!(app.last_error().unwrap().contains("Family 29"));
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        let app = shell.read(cx);
        assert_eq!(app.families().len(), 30);
        assert!(app.root_focus.is_focused(w));
        assert!(visible(w, "Family 29"));
    });
}

#[test]
fn a_catalog_refresh_cannot_hide_a_concurrent_preview_failure() {
    let Library { ui, shell, _dir } = &mut Library::new();
    ui.update(|w, cx| w.click(("family-card", 2usize), cx));
    ui.run_until_parked();
    fs::remove_file(_dir.path().join("fonts/Family 02.ttf")).unwrap();
    ui.update(|w, cx| {
        w.right_click("detail-panel-header", cx);
        shell.read(cx).service_arc().unwrap().scan().unwrap();
        shell.update(cx, |app, cx| app.reload_cached(cx));
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        let app = shell.read(cx);
        assert!(!app.detail_state.is_open());
        assert!(!app.is_family_selected("Family 02"));
        assert!(app.root_focus.is_focused(w));
        assert!(
            app.last_error()
                .is_some_and(|msg| msg.contains("Family 02"))
        );
    });
}

#[test]
fn a_background_picker_cannot_consume_the_previews_escape() {
    let Library { ui, shell, .. } = &mut Library::new();
    for picker in ["library-switcher-pill", "btn-filter", "btn-sort"] {
        ui.update(|w, cx| {
            w.click(picker, cx);
            if picker == "library-switcher-pill" {
                w.click(("family-card", 1usize), cx);
            } else {
                // Use the shared entry while a popover still owns pointer input.
                shell.update(cx, |app, cx| {
                    app.open_detail_panel("Family 01".into(), w, cx)
                });
                w.render_frame(cx);
            }
            assert!(shell.read(cx).detail_state.focus.contains_focused(w, cx));
            w.press("escape", cx);
            assert!(!shell.read(cx).detail_state.is_open(), "{picker}");
            assert!(shell.read(cx).root_focus.is_focused(w));
        });
        ui.run_until_parked();
    }
}

#[test]
fn escape_dismisses_a_stacked_confirmation_before_the_preview_and_returns_focus() {
    let Library { ui, shell, .. } = &mut Library::new();
    // Shift+Delete is intentionally blocked inside the preview. Exercise the
    // defensive stack with a real browser confirmation and the shared preview
    // entry, not a new user shortcut. Keep the upper dialog focused.
    ui.simulate_keystrokes("shift-delete");
    ui.update(|w, cx| {
        let confirm = shell.read(cx).trash_state.dialog_focus.clone();
        assert!(confirm.is_focused(w));
        shell.update(cx, |app, cx| {
            app.open_detail_panel("Family 00".into(), w, cx)
        });
        w.focus(&confirm, cx);
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        assert!(shell.read(cx).trash_state.dialog_focus.is_focused(w));
        w.press("escape", cx);
        let app = shell.read(cx);
        assert!(app.trash_state.pending_confirm.is_none());
        assert_eq!(w.find("preview-scope").label(), Some("Family 00"));
        assert!(app.detail_state.focus.contains_focused(w, cx));
        assert!(!app.root_focus.is_focused(w));
        w.press("escape", cx);
        assert!(w.try_find("preview-scope").is_none());
        assert!(shell.read(cx).root_focus.is_focused(w));
    });
    ui.run_until_parked();
    ui.update(|_, cx| assert!(shell.read(cx).trash_state.trash_items.is_empty()));
}

#[test]
fn keys_belong_to_the_preview_until_focus_returns_to_the_browser() {
    let Library { ui, shell, .. } = &mut Library::new();
    ui.update(|w, cx| w.click(("family-card", 1usize), cx));
    let in_browser =
        |ui: &mut VisualTestContext| ui.update(|w, cx| shell.read(cx).root_focus.is_focused(w));
    assert!(!in_browser(ui), "loading must take focus immediately");
    ui.run_until_parked();
    for key in [
        "right",
        "space",
        "f",
        "c",
        "shift-delete",
        "delete",
        "/",
        "ctrl-k",
        "shift-/",
    ] {
        ui.simulate_keystrokes(key);
        ui.run_until_parked();
        ui.update(|_, cx| {
            let app = shell.read(cx);
            assert!(app.is_family_selected("Family 01"), "{key}");
            let family = &app.families()[1];
            assert_eq!(family.family, "Family 01");
            assert!(!family.is_active() && !family.favorite && !app.is_in_compare(&family.family));
            assert!(app.trash_state.pending_confirm.is_none());
            assert!(!app.command_palette.open && !app.shortcuts_modal_open);
            assert!(app.detail_state.is_open());
        });
    }
    ui.simulate_keystrokes("escape");
    assert!(in_browser(ui));
    ui.simulate_keystrokes("right");
    ui.update(|_, cx| assert!(shell.read(cx).is_family_selected("Family 02")));
}

#[test]
fn preview_close_has_a_bilingual_accessible_name_in_the_dictionary() {
    use crate::i18n::{StrKey, tr};

    let labels = [LanguagePref::ZhCn, LanguagePref::En].map(|lang| {
        let Library { ui, .. } = &mut Library::with_language(UiScalePref::Standard, lang);
        ui.update(|w, cx| {
            w.click(("card-info", 0usize), cx);
            w.find("detail-close-btn").label().unwrap().to_owned()
        })
    });
    assert_eq!(labels, ["关闭预览", "Close preview"]);
    assert!(
        StrKey::ALL
            .iter()
            .any(|&key| [tr(LanguagePref::ZhCn, key), tr(LanguagePref::En, key)] == labels)
    );
}

#[test]
fn minimum_window_can_reach_edit_and_save_a_note_without_moving_close() {
    let Library { ui, shell, .. } = &mut Library::with_scale(UiScalePref::Large);
    ui.update(|w, cx| w.click(("family-card", 0usize), cx));
    ui.run_until_parked();
    ui.simulate_resize(size(px(640.), px(520.)));
    ui.run_until_parked();
    ui.update(|w, cx| {
        w.render_frame(cx);
        let dialog = w.find("preview-scope").bounds();
        assert_eq!(dialog.center(), point(px(320.), px(260.)));
        assert!(dialog.size.width < px(640.) && dialog.size.height < px(520.));
        let close = w.find("detail-close-btn").bounds();
        assert!(w.find("preview-note").bounds().origin.y > px(520.));
        w.press("end", cx);
        assert!(w.find("preview-note").bounds().bottom() < dialog.bottom());
        assert_eq!(w.find("detail-close-btn").bounds(), close);
        w.press("home", cx);
        assert!(!w.find("preview-note").visible());
        w.scroll(
            "preview-scope",
            ScrollDelta::Pixels(point(px(0.), px(-3000.))),
            cx,
        );
        assert!(w.find("preview-note").visible());
        assert_eq!(w.find("detail-close-btn").bounds(), close);
        w.click("preview-note", cx);
        w.input("a b", cx);
        w.press("tab", cx);
        w.press("enter", cx);
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        let app = shell.read(cx);
        assert_eq!(
            app.detail_state
                .detail
                .as_ref()
                .unwrap()
                .curation
                .note
                .as_deref(),
            Some("a b")
        );
        assert!(!app.families()[0].is_active());
        assert_preview_feedback(w, "已更新字族备注");
        assert!(w.find("preview-note").visible());
        w.click("detail-close-btn", cx);
        assert!(shell.read(cx).root_focus.is_focused(w));
    });
}

fn dismiss_cross_filter_jump(lib: &mut Library) {
    let Library { ui, shell, .. } = lib;
    ui.update(|w, cx| {
        w.press("/", cx);
        w.input("Family 0", cx);
    });
    ui.run_until_parked();
    ui.update(|_, cx| shell.update(cx, |app, cx| app.reload_cached(cx)));
    ui.run_until_parked();
    ui.update(|w, cx| {
        assert_eq!(shell.read(cx).families().len(), 10);
        w.right_click(("family-card", 1usize), cx);
        for key in ["2", "9", "enter"] {
            w.press(key, cx);
        }
        assert_eq!(w.find("preview-scope").label(), Some("Family 29"));
        w.press("escape", cx);
    });
}

#[test]
fn dismissed_jump_keeps_the_target_until_the_unfiltered_list_can_reveal_it() {
    let mut lib = Library::new();
    dismiss_cross_filter_jump(&mut lib);
    let Library { ui, shell, .. } = &mut lib;
    ui.run_until_parked();
    ui.update(|w, cx| {
        let app = shell.read(cx);
        assert_eq!(app.families().len(), 31);
        assert!(app.root_focus.is_focused(w));
        assert!(w.try_find("preview-scope").is_none());
        assert!(app.is_family_selected("Family 29"));
        assert!(w.find(("family-card", 29usize)).visible());
        w.press("shift-left", cx);
        assert!(shell.read(cx).is_family_selected("Family 28"));
        assert!(shell.read(cx).is_family_selected("Family 29"));
    });
}

#[test]
fn dismissed_jump_yields_to_scrolling_or_typing_before_refresh() {
    for scroll in [true, false] {
        let mut lib = Library::new();
        lib.ui.simulate_resize(size(px(1280.), px(520.)));
        dismiss_cross_filter_jump(&mut lib);
        let Library { ui, shell, .. } = &mut lib;
        let card = ("family-card", 1usize);
        let before = ui.update(|w, cx| {
            let original = w.find(card).bounds();
            if scroll {
                w.scroll(card, ScrollDelta::Pixels(point(px(0.), px(-64.))), cx);
                assert_ne!(w.find(card).bounds(), original);
            } else {
                w.press("/", cx);
                w.input("Family 1", cx);
            }
            w.find(card).bounds()
        });
        ui.run_until_parked();
        ui.update(|w, cx| {
            assert_eq!(w.find(card).bounds(), before);
            assert!(w.try_find("preview-scope").is_none());
            if !scroll {
                w.press("enter", cx);
            }
        });
        ui.run_until_parked();
        ui.update(|_, cx| {
            let app = shell.read(cx);
            assert_eq!(app.is_family_selected("Family 29"), scroll);
            if !scroll {
                assert_eq!(app.families()[0].family, "Family 10");
            }
        });
    }
}

#[test]
fn dismissed_jump_does_not_add_an_unseen_target_to_a_new_ctrl_selection() {
    let mut lib = Library::new();
    dismiss_cross_filter_jump(&mut lib);
    let Library { ui, shell, .. } = &mut lib;
    ui.update(|w, cx| {
        w.click_with_modifiers(
            ("family-card", 2usize),
            Modifiers {
                control: true,
                ..Default::default()
            },
            cx,
        );
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        assert!(shell.read(cx).is_family_selected("Family 02"));
        assert!(!shell.read(cx).is_family_selected("Family 29"));
        assert!(w.try_find("batch-clear").is_none());
    });
}

#[test]
fn first_shift_after_dismissing_a_jump_anchors_the_new_visible_range() {
    let mut lib = Library::new();
    dismiss_cross_filter_jump(&mut lib);
    let Library { ui, shell, .. } = &mut lib;
    ui.update(|w, cx| {
        for key in ["shift-right", "shift-right", "shift-right"] {
            w.press(key, cx);
        }
        assert!(shell.read(cx).is_family_selected("Family 00"));
        w.press("ctrl-shift-right", cx);
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        let app = shell.read(cx);
        for name in ["Family 00", "Family 01", "Family 02", "Family 03"] {
            assert!(app.is_family_selected(name), "{name}");
        }
        assert!(!app.is_family_selected("Family 29"));
        w.press("shift-left", cx);
        assert!(shell.read(cx).is_family_selected("Family 00"));
        assert!(!shell.read(cx).is_family_selected("Family 03"));
    });
}

#[test]
fn a_dismissed_cross_filter_jump_cannot_replace_or_scroll_a_new_range() {
    let mut lib = Library::new();
    dismiss_cross_filter_jump(&mut lib);
    let Library { ui, shell, .. } = &mut lib;
    let card = ("family-card", 1usize);
    let before = ui.update(|w, cx| {
        w.press("home", cx);
        w.press("shift-right", cx);
        assert!(shell.read(cx).is_family_selected("Family 01"));
        w.find(card).bounds()
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        let app = shell.read(cx);
        assert_eq!(app.families().len(), 31);
        assert!(app.is_family_selected("Family 00") && app.is_family_selected("Family 01"));
        assert!(!app.is_family_selected("Family 29"));
        assert_eq!(w.find(card).bounds(), before);
    });
}

#[test]
fn context_details_and_search_jump_keep_focus_and_escape_on_the_top_layer() {
    let Library { ui, shell, .. } = &mut Library::new();
    ui.update(|w, cx| w.right_click(("family-card", 2usize), cx));
    ui.simulate_keystrokes("end up enter");
    let preview = |ui: &mut VisualTestContext, family: &str| {
        ui.update(|w, cx| {
            let app = shell.read(cx);
            assert!(app.is_family_selected(family));
            assert_eq!(w.find("preview-scope").label(), Some(family));
            assert!(app.detail_state.focus.contains_focused(w, cx));
        })
    };
    preview(ui, "Family 02");
    ui.update(|w, cx| w.right_click("detail-panel-header", cx));
    ui.simulate_keystrokes("1 7 escape");
    ui.update(|_, cx| assert!(shell.read(cx).context_menu.is_some()));
    ui.simulate_keystrokes("escape");
    preview(ui, "Family 02");
    ui.update(|w, cx| w.right_click("detail-panel-header", cx));
    ui.simulate_keystrokes("1 7 enter");
    preview(ui, "Family 17");
    ui.simulate_keystrokes("escape");
    ui.update(|w, cx| {
        assert!(shell.read(cx).root_focus.is_focused(w));
        assert!(w.find(("family-card", 17usize)).visible());
    });
}

// Read the painted fill and edge at the observed bounds, allowing GPUI's
// snapping to device pixels. This also catches a view using the wrong tokens.
fn painted_control(
    w: &gpui_kit::Window,
    element: gpui_kit::test::ElementSnapshot,
) -> (Tint, Tint, gpui_kit::BorderStyle) {
    let bounds = element.bounds().scale(w.scale_factor());
    let mut quads = w.painted_quads().into_iter().filter(|q| {
        let near = |a, b| (f64::from(a) - f64::from(b)).abs() <= 1.;
        near(q.bounds.left(), bounds.left())
            && near(q.bounds.top(), bounds.top())
            && near(q.bounds.right(), bounds.right())
            && near(q.bounds.bottom(), bounds.bottom())
    });
    // GPUI paints the background and border in separate passes.
    let fill = quads
        .clone()
        .find_map(|q| q.background.as_solid().filter(|c| c.a > 0.))
        .unwrap();
    let edge = quads.find(|q| q.border_color.a > 0.).unwrap();
    let tint = |color: gpui_kit::Hsla| {
        let c = color.to_rgb();
        let byte = |v: f32| (v * 255.).round() as u32;
        Tint::alpha((byte(c.r) << 16) | (byte(c.g) << 8) | byte(c.b), c.a)
    };
    (tint(fill), tint(edge.border_color), edge.border_style)
}

#[test]
fn preview_dims_the_painted_browser_but_keeps_solid_material_and_panel_opaque() {
    use crate::material::Material;
    let Library { ui, shell, .. } = &mut Library::new();
    ui.update(|w, cx| w.click(("family-card", 0usize), cx));
    ui.run_until_parked();
    for base in [Tokens::light(), Tokens::dark(), Tokens::oled()] {
        for t in [base, base.opaque()] {
            ui.update(|w, cx| {
                let theme = cx.global_mut::<UiTheme>();
                theme.tokens = t;
                theme.material = if t.is_opaque() {
                    Material::Opaque
                } else {
                    Material::Mica
                };
                shell.update(cx, |_, cx| cx.notify());
                w.render_frame(cx);
                let (panel, ..) = painted_control(w, w.find("preview-scope"));
                assert_eq!(panel, t.opaque().card_bg);
                assert_eq!(panel.alpha, 1.);
                let viewport = w.viewport_size().scale(w.scale_factor());
                let paints: Vec<_> = w
                    .painted_quads()
                    .into_iter()
                    .filter(|q| q.bounds.size == viewport)
                    .filter_map(|q| q.background.as_solid().filter(|c| c.a > 0.))
                    .collect();
                let mask = paints.last().unwrap().to_rgb();
                assert!(mask.a > 0. && mask.a < 1.);
                if t.is_opaque() {
                    let root = paints.first().unwrap();
                    assert_eq!(*root, t.window_bg.color());
                    assert_eq!(root.a, 1.);
                    assert_eq!(mask.a + root.a * (1. - mask.a), 1.);
                }
                let card = panel.color().to_rgb();
                let dimmed = card.blend(mask);
                assert!(dimmed.r < card.r && dimmed.g < card.g && dimmed.b < card.b);
                assert_ne!(dimmed, t.ink.color().to_rgb().blend(mask));
            });
        }
    }
}

#[test]
fn conflict_paths_and_focused_action_pass_aa_on_the_painted_preview_in_six_groups() {
    let Library { ui, shell, _dir } = &mut Library::new();
    let fonts = _dir.path().join("fonts");
    fs::copy(fonts.join("Family 00.ttf"), fonts.join("duplicate.ttf")).unwrap();
    ui.update(|w, cx| {
        shell.read(cx).service_arc().unwrap().scan().unwrap();
        w.click(("family-card", 0usize), cx);
    });
    ui.run_until_parked();
    ui.simulate_keystrokes("tab tab");
    for preset in AccentPreset::ALL {
        for mode in [Mode::Light, Mode::Dark, Mode::Oled] {
            let base = Tokens::for_mode(mode, preset);
            for t in [base, base.opaque()] {
                ui.update(|w, cx| {
                    cx.global_mut::<UiTheme>().tokens = t;
                    shell.update(cx, |_, cx| cx.notify());
                    w.render_frame(cx);
                    let (card, ..) = painted_control(w, w.find("preview-scope"));
                    let (banner, ..) = painted_control(w, w.find("detail-conflicts"));
                    let bg = banner.over(card);
                    for fg in [t.muted, t.danger] {
                        let contrast = ratio(fg, bg);
                        assert!(
                            contrast >= 4.5,
                            "{preset:?} {mode:?} {fg:?} on {bg:?}: {contrast}"
                        );
                    }
                    let (fill, ring, style) = painted_control(w, w.find("detail-fav-btn"));
                    let button = fill.over(card);
                    assert_eq!(style, gpui_kit::BorderStyle::Dashed);
                    assert_eq!(ring, t.accent, "{preset:?} {mode:?} focus ring");
                    assert!(ratio(t.muted, button) >= 4.5);
                    for surface in [button, card] {
                        assert!(ratio(ring.over(surface), surface) >= 3.0);
                    }
                });
            }
        }
    }
}

#[test]
fn selected_face_metadata_passes_aa_on_the_painted_preview_in_six_groups() {
    let Library { ui, shell, .. } = &mut Library::new();
    ui.update(|w, cx| w.click(("family-card", 0usize), cx));
    ui.run_until_parked();
    ui.simulate_keystrokes("tab shift-tab shift-tab shift-tab shift-tab");
    ui.run_until_parked();
    for preset in AccentPreset::ALL {
        for mode in [Mode::Light, Mode::Dark, Mode::Oled] {
            let base = Tokens::for_mode(mode, preset);
            for t in [base, base.opaque()] {
                ui.update(|w, cx| {
                    cx.global_mut::<UiTheme>().tokens = t;
                    shell.update(cx, |_, cx| cx.notify());
                    w.render_frame(cx);
                    let (card, ..) = painted_control(w, w.find("preview-scope"));
                    let (fill, edge, style) = painted_control(w, w.find_by_label("Regular"));
                    assert_eq!(style, gpui_kit::BorderStyle::Dashed);
                    assert_eq!(edge, t.accent);
                    assert_eq!(card.alpha, 1.);
                    let bg = fill.over(card);
                    let contrast = ratio(t.muted, bg);
                    assert!(contrast >= 4.5, "{preset:?} {mode:?} {bg:?}: {contrast}");
                    assert!(ratio(t.ink, bg) >= 4.5 && ratio(t.accent_text, bg) >= 4.5);
                    assert!(ratio(edge.over(bg), bg) >= 3.0);
                    assert!(ratio(edge.over(card), card) >= 3.0);
                });
            }
        }
    }
}

#[test]
fn keyboard_focus_is_distinct_from_selection_without_resizing_a_face() {
    let Library { ui, .. } = &mut Library::new();
    ui.update(|w, cx| w.click(("family-card", 0usize), cx));
    ui.run_until_parked();
    ui.simulate_keystrokes("tab shift-tab shift-tab shift-tab shift-tab");
    ui.run_until_parked();
    ui.update(|w, cx| {
        let face = w.find_by_label("Regular");
        let bounds = face.bounds();
        let (fill, focus, focused_style) = painted_control(w, face);
        w.press("tab", cx);
        let face = w.find_by_label("Regular");
        assert_eq!(bounds, face.bounds());
        let (selected, idle, idle_style) = painted_control(w, face);
        assert_eq!(fill, selected);
        assert_ne!(focus, idle);
        assert_ne!(focused_style, idle_style);
    });
}

#[test]
fn keyboard_face_choice_survives_a_catalog_reorder_and_focus_recovers_on_removal() {
    let Library { ui, shell, _dir } = &mut Library::new();
    let svc = ui.update(|_, cx| shell.read(cx).service_arc().unwrap());
    let add_face = |style: &str, weight| {
        let mut spec = TestFontSpec::regular("Family 02").with_style(style, weight, false);
        spec.postscript_name = Some(format!("Family02-{style}"));
        fs::write(
            _dir.path().join(format!("fonts/Family 02 {style}.ttf")),
            build_ttf(&spec),
        )
        .unwrap();
        svc.scan().unwrap();
    };
    add_face("Bold", 700);
    ui.update(|w, cx| w.click(("family-card", 2usize), cx));
    ui.run_until_parked();
    ui.simulate_resize(size(px(640.), px(520.)));
    ui.run_until_parked();
    // From Close, walk backwards through Save, Note and Glyphs to the last Face.
    ui.update(|w, cx| {
        for key in ["tab", "shift-tab", "shift-tab", "shift-tab", "shift-tab"] {
            w.press(key, cx);
        }
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        assert!(w.find_by_label("Bold").visible());
        w.press("enter", cx);
    });
    ui.run_until_parked();
    let selected = |ui: &mut VisualTestContext| {
        ui.update(|_, cx| {
            let app = shell.read(cx);
            let detail = app.detail_state.detail.as_ref().unwrap();
            assert!(!detail.is_active());
            app.detail_state.active_face_id(detail)
        })
    };
    let bold = selected(ui);
    assert!(bold.path.ends_with("Family 02 Bold.ttf"), "{bold:?}");
    add_face("Light", 300);
    ui.update(|_, cx| shell.update(cx, |app, cx| app.reload_cached(cx)));
    ui.run_until_parked();
    assert_eq!(
        selected(ui),
        bold,
        "keep the Face, not its previous list index"
    );
    ui.update(|w, cx| {
        let detail = shell.read(cx).detail_state.detail.as_ref().unwrap();
        assert_eq!(detail.faces[2].id, bold);
        let row = w.find_by_label("Bold");
        assert!(row.visible());
        assert_eq!(painted_control(w, row).2, gpui_kit::BorderStyle::Dashed);
        w.press("enter", cx);
    });
    assert_eq!(selected(ui), bold, "Enter must still select Bold");

    fs::remove_file(&bold.path).unwrap();
    svc.scan().unwrap();
    ui.update(|_, cx| shell.update(cx, |app, cx| app.reload_cached(cx)));
    ui.run_until_parked();
    assert_ne!(selected(ui), bold);
    ui.simulate_keystrokes("tab");
    ui.update(|w, cx| assert!(shell.read(cx).detail_state.focus.contains_focused(w, cx)));
    ui.simulate_keystrokes("escape");
    ui.update(|w, cx| assert!(shell.read(cx).root_focus.is_focused(w)));
}

fn focused_action(w: &gpui_kit::Window, id: &'static str) -> bool {
    let button = w.find(id);
    button.visible() && painted_control(w, button).2 == gpui_kit::BorderStyle::Dashed
}

fn tab_to_action(id: &'static str, w: &mut gpui_kit::Window, cx: &mut gpui_kit::App) {
    for _ in 0..16 {
        w.press("tab", cx);
        if focused_action(w, id) {
            return;
        }
    }
    panic!("{id} was not keyboard accessible");
}

#[test]
fn escape_still_closes_the_preview_when_session_activation_removes_the_focused_button() {
    let Library { ui, shell, .. } = &mut Library::new();
    ui.update(|w, cx| w.click(("family-card", 0usize), cx));
    ui.run_until_parked();
    ui.update(|w, cx| {
        tab_to_action("detail-session-toggle", w, cx);
        w.press("enter", cx);
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        let svc = shell.read(cx).service_arc().unwrap();
        assert!(
            svc.get_family_detail("Family 00", false)
                .unwrap()
                .is_active()
        );
        assert!(w.try_find("detail-session-toggle").is_none());
        assert!(w.find("preview-scope").visible());
    });
    ui.simulate_keystrokes("escape");
    ui.run_until_parked();
    ui.update(|w, cx| {
        assert!(w.try_find("preview-scope").is_none());
        assert!(shell.read(cx).root_focus.is_focused(w));
    });
}

#[test]
fn export_actions_are_two_tab_stops_after_compare_and_both_skipped_while_busy() {
    for exporting in [false, true] {
        let Library { ui, shell, .. } = &mut Library::new();
        ui.update(|w, cx| w.click(("family-card", 0usize), cx));
        ui.run_until_parked();
        ui.update(|w, cx| {
            // Stand in for an in-flight native picker without opening a real dialog.
            shell.update(cx, |app, cx| {
                app.detail_state.exporting = exporting;
                cx.notify();
            });
            w.render_frame(cx);
            assert!(w.find("detail-export-zip").visible());
            assert!(w.find("detail-export-dir").visible());
            tab_to_action("detail-compare-toggle", w, cx);
            if !exporting {
                for id in ["detail-export-zip", "detail-export-dir"] {
                    w.press("tab", cx);
                    assert!(focused_action(w, id), "{id}");
                }
            }
            w.press("tab", cx);
            assert!(
                !focused_action(w, "detail-export-zip") && !focused_action(w, "detail-export-dir")
            );
            assert!(shell.read(cx).detail_state.focus.contains_focused(w, cx));
            w.press("shift-tab", cx);
            assert!(focused_action(
                w,
                if exporting {
                    "detail-compare-toggle"
                } else {
                    "detail-export-dir"
                }
            ));
        });
    }
}

#[test]
fn tab_wraps_inside_preview_and_reveals_the_focused_note() {
    let Library { ui, shell, .. } = &mut Library::new();
    ui.update(|w, cx| w.click(("family-card", 2usize), cx));
    ui.run_until_parked();
    ui.update(|w, cx| {
        w.press("tab", cx);
        let first = w.focused(cx).unwrap();
        w.press("shift-tab", cx);
        assert!(shell.read(cx).detail_state.focus.contains_focused(w, cx));
        assert!(!first.is_focused(w));
        w.press("shift-tab", cx);
        w.input("draft", cx);
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        let app = shell.read(cx);
        assert_eq!(
            app.detail_state.note_input.read(cx).value().as_str(),
            "draft"
        );
        assert!(
            w.find("preview-note").visible(),
            "note {:?}, active {}",
            w.find("preview-note").bounds(),
            w.is_window_active()
        );
        w.press("tab", cx);
        w.press("tab", cx);
        w.press("enter", cx);
        assert!(!shell.read(cx).detail_state.is_open());
        assert!(shell.read(cx).root_focus.is_focused(w));
    });
}
