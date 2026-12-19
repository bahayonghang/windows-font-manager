//! Live preview toolbar: Search input, Preview text input, `8–96 px` font size slider
//! with tabular-numeral (`tnum`) readout, rescan button, and Grid / List / Specimen switcher.

use std::sync::Arc;

use font_core::model::LanguagePref;
use font_core::query::SortOrder;
use font_core::scanner::ScanProgress;
use gpui_kit::component::h_flex;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::slider::{Slider, SliderState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::i18n::{
    StrKey, fmt_compare_button, fmt_filter_button, fmt_scan_progress, fmt_sort_button, tr,
};
use crate::shell::AppShell;
use crate::theme::{self, SPACE_MD, SPACE_SM, SPACE_XL, TypeScale, UiTheme};
use crate::views::ViewMode;

pub const MIN_PREVIEW_SIZE: f32 = 8.0;
pub const MAX_PREVIEW_SIZE: f32 = 96.0;

/// Build the top live-preview toolbar inside the content surface.
#[allow(clippy::too_many_arguments)]
pub fn render_toolbar(
    search: &Entity<InputState>,
    preview_input: &Entity<InputState>,
    size_slider: &Entity<SliderState>,
    preview_size: f32,
    view_mode: ViewMode,
    scanning: bool,
    scan_progress: Option<ScanProgress>,
    active_filter_count: usize,
    filter_open: bool,
    sort_order: SortOrder,
    sort_open: bool,
    compare_count: usize,
    compare_active: bool,
    filter_focus: &FocusHandle,
    sort_focus: &FocusHandle,
    lang: LanguagePref,
    cx: &mut Context<AppShell>,
) -> impl IntoElement + use<> {
    let t = cx.global::<UiTheme>().tokens;
    let tnum = FontFeatures(Arc::new(vec![("tnum".into(), 1)]));

    h_flex()
        .flex_wrap()
        .px(px(SPACE_XL))
        .py(px(SPACE_MD))
        .gap(px(SPACE_SM))
        .items_center()
        .child(
            div().w(px(190.)).flex_shrink_0().child(
                Input::new(search)
                    .accessibility_id("toolbar-search-input")
                    .cleanable(true),
            ),
        )
        .child(
            div().flex_1().min_w(px(140.)).child(
                Input::new(preview_input)
                    .accessibility_id("toolbar-preview-input")
                    .cleanable(true),
            ),
        )
        .child(
            h_flex()
                .gap(px(SPACE_SM))
                .items_center()
                .flex_shrink_0()
                .child(
                    div().w(px(104.)).child(
                        Slider::new(size_slider)
                            .accessibility_label(tr(lang, StrKey::ToolbarPreviewSizeA11y)),
                    ),
                )
                .child(
                    div()
                        .w(px(42.))
                        .text_right()
                        .type_meta()
                        .font_features(tnum)
                        .text_color(t.muted.color())
                        .child(format!("{} px", preview_size.round() as u32)),
                ),
        )
        .child(render_filter_button(
            active_filter_count,
            filter_open,
            filter_focus,
            lang,
            cx,
        ))
        .child(render_sort_button(
            sort_order, sort_open, sort_focus, lang, cx,
        ))
        .child(render_compare_button(
            compare_count,
            compare_active,
            lang,
            cx,
        ))
        .child(render_rescan_button(scanning, scan_progress, lang, cx))
        .child(render_view_switch(view_mode, lang, cx))
}

fn render_compare_button(
    compare_count: usize,
    compare_active: bool,
    lang: LanguagePref,
    cx: &mut Context<AppShell>,
) -> impl IntoElement {
    let t = cx.global::<UiTheme>().tokens;
    let hover = t.hover.color();
    let tnum = theme::tnum_features();
    let highlighted = compare_active || compare_count > 0;
    let label = fmt_compare_button(lang, compare_count);

    div()
        .id("btn-compare")
        .test_support()
        .accessibility_id("btn-compare")
        .aria_label(label.clone())
        .h(px(30.))
        .px(px(SPACE_MD))
        .flex()
        .items_center()
        .flex_shrink_0()
        .rounded(px(theme::RADIUS_CONTROL))
        .bg(if highlighted {
            t.selection.color()
        } else {
            t.tile_bg.color()
        })
        .border_1()
        .border_color(if highlighted {
            t.accent.color()
        } else {
            t.border.color()
        })
        .shadow_none()
        .type_body()
        .font_features(tnum)
        .text_color(if highlighted {
            t.accent_text.color()
        } else {
            t.ink.color()
        })
        .cursor_pointer()
        .when(!highlighted, |el| el.hover(move |s| s.bg(hover)))
        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            this.toggle_compare_view(cx);
        }))
        .child(label)
}

fn render_filter_button(
    active_count: usize,
    open: bool,
    focus_handle: &FocusHandle,
    lang: LanguagePref,
    cx: &mut Context<AppShell>,
) -> impl IntoElement {
    let t = cx.global::<UiTheme>().tokens;
    let hover = t.hover.color();
    let highlighted = open || active_count > 0;
    let label = fmt_filter_button(lang, active_count);

    div()
        .id("btn-filter")
        .test_support()
        .accessibility_id("btn-filter")
        .aria_label(label.clone())
        .track_focus(focus_handle)
        .h(px(30.))
        .px(px(SPACE_MD))
        .flex()
        .items_center()
        .flex_shrink_0()
        .rounded(px(theme::RADIUS_CONTROL))
        .bg(if highlighted {
            t.selection.color()
        } else {
            t.tile_bg.color()
        })
        .border_1()
        .border_color(if highlighted {
            t.accent.color()
        } else {
            t.border.color()
        })
        .shadow_none()
        .type_body()
        .text_color(if highlighted {
            t.accent_text.color()
        } else {
            t.ink.color()
        })
        .cursor_pointer()
        .when(!highlighted, |el| el.hover(move |s| s.bg(hover)))
        .on_click(cx.listener(|this, ev: &ClickEvent, window, cx| {
            this.toggle_filter_popover(ev.position(), window, cx);
        }))
        .child(label)
}

fn render_sort_button(
    sort_order: SortOrder,
    open: bool,
    focus_handle: &FocusHandle,
    lang: LanguagePref,
    cx: &mut Context<AppShell>,
) -> impl IntoElement {
    let t = cx.global::<UiTheme>().tokens;
    let hover = t.hover.color();
    let label = fmt_sort_button(lang, sort_order);

    div()
        .id("btn-sort")
        .test_support()
        .accessibility_id("btn-sort")
        .aria_label(label.clone())
        .track_focus(focus_handle)
        .h(px(30.))
        .px(px(SPACE_MD))
        .flex()
        .items_center()
        .flex_shrink_0()
        .rounded(px(theme::RADIUS_CONTROL))
        .bg(if open {
            t.selection.color()
        } else {
            t.tile_bg.color()
        })
        .border_1()
        .border_color(if open {
            t.accent.color()
        } else {
            t.border.color()
        })
        .shadow_none()
        .type_body()
        .text_color(if open {
            t.accent_text.color()
        } else {
            t.ink.color()
        })
        .cursor_pointer()
        .when(!open, |el| el.hover(move |s| s.bg(hover)))
        .on_click(cx.listener(|this, ev: &ClickEvent, window, cx| {
            this.toggle_sort_popover(ev.position(), window, cx);
        }))
        .child(label)
}

fn render_rescan_button(
    scanning: bool,
    scan_progress: Option<ScanProgress>,
    lang: LanguagePref,
    cx: &mut Context<AppShell>,
) -> impl IntoElement {
    let t = cx.global::<UiTheme>().tokens;
    let hover = t.hover.color();
    let tnum = theme::tnum_features();
    let label = if scanning {
        let (processed, total) = scan_progress
            .map(|p| (p.processed_files, p.total_files))
            .unwrap_or((0, 0));
        fmt_scan_progress(lang, processed, total)
    } else {
        tr(lang, StrKey::ToolbarRescan).to_owned()
    };

    div()
        .id("btn-rescan")
        .accessibility_id("btn-rescan")
        .aria_label(label.clone())
        .h(px(30.))
        .px(px(SPACE_MD))
        .flex()
        .items_center()
        .flex_shrink_0()
        .rounded(px(theme::RADIUS_CONTROL))
        .bg(t.tile_bg.color())
        .border_1()
        .border_color(t.border.color())
        .shadow_none()
        .type_body()
        .font_features(tnum)
        .text_color(if scanning {
            t.muted.color()
        } else {
            t.ink.color()
        })
        .when(!scanning, |el| {
            el.cursor_pointer()
                .hover(move |s| s.bg(hover))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.start_background_scan(cx);
                }))
        })
        .child(label)
}

fn render_view_switch(
    view_mode: ViewMode,
    lang: LanguagePref,
    cx: &mut Context<AppShell>,
) -> impl IntoElement {
    let t = cx.global::<UiTheme>().tokens;
    let mut track = h_flex()
        .p(px(2.))
        .gap(px(2.))
        .flex_shrink_0()
        .rounded(px(theme::RADIUS_CONTROL))
        .bg(t.tile_bg.color())
        .border_1()
        .border_color(t.border.color());

    for mode in ViewMode::ALL {
        let selected = view_mode == mode;
        let hover = t.hover.color();
        let label = mode.label_for(lang);
        track = track.child(
            div()
                .id(mode.id())
                .test_support()
                .accessibility_id(mode.id())
                .aria_label(label)
                .h(px(26.))
                .px(px(SPACE_MD))
                .flex()
                .items_center()
                .rounded(px(4.))
                .type_body()
                .cursor_pointer()
                .text_color(if selected {
                    t.ink.color()
                } else {
                    t.muted.color()
                })
                .when(selected, |el| {
                    el.bg(t.card_bg.color())
                        .border_1()
                        .border_color(t.border.color())
                })
                .when(!selected, |el| el.hover(move |s| s.bg(hover)))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.set_view_mode(mode, cx);
                }))
                .child(label),
        );
    }
    track
}
