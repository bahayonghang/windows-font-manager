//! Live preview toolbar: Search input, Preview text input, `8–96 px` font size slider
//! with tabular-numeral (`tnum`) readout, rescan button, and Grid / List / Specimen switcher.

use std::sync::Arc;

use font_core::query::SortOrder;
use gpui_kit::component::h_flex;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::slider::{Slider, SliderState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::shell::AppShell;
use crate::theme::{self, SPACE_MD, SPACE_SM, SPACE_XL, TypeScale, UiTheme};
use crate::views::ViewMode;
use crate::views::filter_popover::sort_label;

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
    active_filter_count: usize,
    filter_open: bool,
    sort_order: SortOrder,
    sort_open: bool,
    compare_count: usize,
    compare_active: bool,
    filter_focus: &FocusHandle,
    sort_focus: &FocusHandle,
    cx: &mut Context<AppShell>,
) -> impl IntoElement + use<> {
    let t = cx.global::<UiTheme>().tokens;
    let tnum = FontFeatures(Arc::new(vec![("tnum".into(), 1)]));

    h_flex()
        .px(px(SPACE_XL))
        .py(px(SPACE_MD))
        .gap(px(SPACE_SM))
        .items_center()
        .child(
            div()
                .w(px(190.))
                .flex_shrink_0()
                .child(Input::new(search).cleanable(true)),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(140.))
                .child(Input::new(preview_input).cleanable(true)),
        )
        .child(
            h_flex()
                .gap(px(SPACE_SM))
                .items_center()
                .flex_shrink_0()
                .child(
                    div()
                        .w(px(104.))
                        .child(Slider::new(size_slider).accessibility_label("预览字号")),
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
            cx,
        ))
        .child(render_sort_button(sort_order, sort_open, sort_focus, cx))
        .child(render_compare_button(compare_count, compare_active, cx))
        .child(render_rescan_button(scanning, cx))
        .child(render_view_switch(view_mode, cx))
}

fn render_compare_button(
    compare_count: usize,
    compare_active: bool,
    cx: &mut Context<AppShell>,
) -> impl IntoElement {
    let t = cx.global::<UiTheme>().tokens;
    let hover = t.hover.color();
    let tnum = theme::tnum_features();
    let highlighted = compare_active || compare_count > 0;
    let label = if compare_count > 0 {
        format!("对比 ({compare_count})")
    } else {
        "对比".to_owned()
    };

    div()
        .id("btn-compare")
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
    cx: &mut Context<AppShell>,
) -> impl IntoElement {
    let t = cx.global::<UiTheme>().tokens;
    let hover = t.hover.color();
    let highlighted = open || active_count > 0;
    let label = if active_count > 0 {
        format!("筛选 ({active_count})")
    } else {
        "筛选".to_string()
    };

    div()
        .id("btn-filter")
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
    cx: &mut Context<AppShell>,
) -> impl IntoElement {
    let t = cx.global::<UiTheme>().tokens;
    let hover = t.hover.color();
    let label = format!("排序：{} ▾", sort_label(sort_order));

    div()
        .id("btn-sort")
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

fn render_rescan_button(scanning: bool, cx: &mut Context<AppShell>) -> impl IntoElement {
    let t = cx.global::<UiTheme>().tokens;
    let hover = t.hover.color();
    let label = if scanning {
        "扫描中…"
    } else {
        "重新扫描"
    };

    div()
        .id("btn-rescan")
        .h(px(30.))
        .px(px(SPACE_MD))
        .flex()
        .items_center()
        .flex_shrink_0()
        .rounded(px(theme::RADIUS_CONTROL))
        .bg(t.tile_bg.color())
        .border_1()
        .border_color(t.border.color())
        .type_body()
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

fn render_view_switch(view_mode: ViewMode, cx: &mut Context<AppShell>) -> impl IntoElement {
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
        track = track.child(
            div()
                .id(mode.id())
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
                .child(mode.label()),
        );
    }
    track
}
