//! Reusable `style:native-glass` Settings primitives:
//! - Standard `64 px` setting cards (zero nested cards)
//! - Whole-row clickable expanders (`64 px` header + `1 px` divider + `56 px` indented `48 px` child rows)
//! - Responsive `< 120 px` label-width wrapping
//! - Native-glass toggle switches, segmented option pills, and flat action buttons

use font_core::model::LanguagePref;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::i18n::{StrKey, tr};
use crate::icons::{AppIcon, render_icon};
use crate::shell::AppShell;
use crate::theme::{
    RADIUS_CARD, RADIUS_CONTROL, SETTINGS_MAX_CONTENT_WIDTH, SPACE_LG, SPACE_MD, SPACE_SM, Tokens,
    TypeScale,
};

/// Render a standard `64 px` `style:native-glass` setting card with leading monochrome Lucide SVG icon,
/// title (`SEMIBOLD`) / description (`muted`) stack, right-aligned trailing control (wrapping
/// cleanly below when `wrap_control` is `true`), and optional search-jump accent highlight.
#[allow(clippy::too_many_arguments)]
pub fn render_setting_card(
    id: impl Into<ElementId>,
    icon: AppIcon,
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    trailing: AnyElement,
    wrap_control: bool,
    highlighted: bool,
    t: Tokens,
) -> Stateful<Div> {
    let label_stack = v_flex()
        .min_w_0()
        .flex_1()
        .gap(px(2.))
        .child(
            div()
                .type_body()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.ink.color())
                .child(title.into()),
        )
        .child(
            div()
                .type_meta()
                .text_color(t.muted.color())
                .child(description.into()),
        );

    let leading = div()
        .w(px(28.))
        .h(px(28.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .child(render_icon(icon, 18.0, t.ink.color()));

    let base = div()
        .id(id)
        .w_full()
        .flex_shrink_0()
        .max_w(px(SETTINGS_MAX_CONTENT_WIDTH))
        .min_h(px(64.))
        .px(px(SPACE_LG))
        .py(px(SPACE_MD))
        .rounded(px(RADIUS_CARD))
        .shadow_none()
        .when(highlighted, |el| {
            el.bg(t.selection.color())
                .border_2()
                .border_color(t.accent.color())
        })
        .when(!highlighted, |el| {
            el.bg(t.card_bg.color())
                .border_1()
                .border_color(t.border.color())
        });

    if wrap_control {
        base.child(
            v_flex()
                .w_full()
                .gap(px(SPACE_SM))
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap(px(SPACE_MD))
                        .child(leading)
                        .child(label_stack),
                )
                .child(h_flex().w_full().pl(px(40.)).child(trailing)),
        )
    } else {
        base.child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(px(SPACE_MD))
                .child(
                    h_flex()
                        .min_w_0()
                        .flex_1()
                        .items_center()
                        .gap(px(SPACE_MD))
                        .child(leading)
                        .child(label_stack),
                )
                .child(div().flex_shrink_0().child(trailing)),
        )
    }
}

/// Render a whole-row clickable `style:native-glass` expander card.
///
/// The `64 px` header row toggles expansion on click (with Lucide disclosure chevron);
/// when expanded, children render directly inside the SAME outer card container separated
/// by `1 px` `divider` hairlines (zero nested cards).
#[allow(clippy::too_many_arguments)]
pub fn render_setting_expander(
    card_id: impl Into<ElementId>,
    header_id: impl Into<ElementId>,
    expander_id: &'static str,
    icon: AppIcon,
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    header_trailing: Option<AnyElement>,
    expanded: bool,
    wrap_header_control: bool,
    header_highlighted: bool,
    children: Vec<AnyElement>,
    t: Tokens,
    cx: &mut Context<AppShell>,
) -> Stateful<Div> {
    let hover = t.hover.color();
    let pressed = t.pressed.color();
    let chevron = if expanded {
        AppIcon::ChevronDown
    } else {
        AppIcon::ChevronRight
    };

    let leading = div()
        .w(px(28.))
        .h(px(28.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .child(render_icon(icon, 18.0, t.ink.color()));

    let label_stack = v_flex()
        .min_w_0()
        .flex_1()
        .gap(px(2.))
        .child(
            div()
                .type_body()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.ink.color())
                .child(title.into()),
        )
        .child(
            div()
                .type_meta()
                .text_color(t.muted.color())
                .child(description.into()),
        );

    let chevron_el = div()
        .w(px(20.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .child(render_icon(chevron, 16.0, t.muted.color()));

    let header_base = div()
        .id(header_id)
        .w_full()
        .min_h(px(64.))
        .px(px(SPACE_LG))
        .py(px(SPACE_MD))
        .cursor_pointer()
        .when(header_highlighted, |el| el.bg(t.selection.color()))
        .when(!header_highlighted, |el| {
            el.hover(move |s| s.bg(hover))
                .active(move |s| s.bg(pressed))
        })
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.settings_state.toggle_expander(expander_id);
            cx.notify();
        }));

    let header = if wrap_header_control && header_trailing.is_some() {
        header_base.child(
            v_flex()
                .w_full()
                .gap(px(SPACE_SM))
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(px(SPACE_MD))
                        .child(
                            h_flex()
                                .min_w_0()
                                .flex_1()
                                .items_center()
                                .gap(px(SPACE_MD))
                                .child(leading)
                                .child(label_stack),
                        )
                        .child(chevron_el),
                )
                .when_some(header_trailing, |el, trailing| {
                    el.child(h_flex().w_full().pl(px(40.)).child(trailing))
                }),
        )
    } else {
        header_base.child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(px(SPACE_MD))
                .child(
                    h_flex()
                        .min_w_0()
                        .flex_1()
                        .items_center()
                        .gap(px(SPACE_MD))
                        .child(leading)
                        .child(label_stack),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(SPACE_MD))
                        .when_some(header_trailing, |el, trailing| el.child(trailing))
                        .child(chevron_el),
                ),
        )
    };

    let mut outer = div()
        .id(card_id)
        .w_full()
        .flex_shrink_0()
        .max_w(px(SETTINGS_MAX_CONTENT_WIDTH))
        .overflow_hidden()
        .rounded(px(RADIUS_CARD))
        .shadow_none()
        .bg(t.card_bg.color())
        .when(header_highlighted, |el| {
            el.border_2().border_color(t.accent.color())
        })
        .when(!header_highlighted, |el| {
            el.border_1().border_color(t.border.color())
        })
        .child(header);

    if expanded {
        for child in children {
            outer = outer
                .child(div().w_full().h(px(1.)).bg(t.divider.color()))
                .child(child);
        }
    }

    outer
}

/// Render a `56 px` left-indented, `48 px` min-height child row inside an expanded card.
#[allow(clippy::too_many_arguments)]
pub fn render_expander_child_row(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    trailing: AnyElement,
    wrap_control: bool,
    highlighted: bool,
    t: Tokens,
) -> Stateful<Div> {
    let label_stack = v_flex()
        .min_w_0()
        .flex_1()
        .gap(px(2.))
        .child(
            div()
                .type_body()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.ink.color())
                .child(title.into()),
        )
        .child(
            div()
                .type_meta()
                .text_color(t.muted.color())
                .child(description.into()),
        );

    let base = div()
        .id(id)
        .w_full()
        .flex_shrink_0()
        .min_h(px(48.))
        .pl(px(56.))
        .pr(px(SPACE_LG))
        .py(px(SPACE_SM))
        .when(highlighted, |el| {
            el.bg(t.selection.color())
                .border_2()
                .border_color(t.accent.color())
        });

    if wrap_control {
        base.child(
            v_flex()
                .w_full()
                .gap(px(SPACE_SM))
                .child(label_stack)
                .child(h_flex().w_full().child(trailing)),
        )
    } else {
        base.child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(px(SPACE_MD))
                .child(label_stack)
                .child(div().flex_shrink_0().child(trailing)),
        )
    }
}

/// Render an indented full-width body block inside an expanded card (e.g. notices, snippets, tables).
pub fn render_expander_body_block(
    id: impl Into<ElementId>,
    highlighted: bool,
    t: Tokens,
    content: AnyElement,
) -> Stateful<Div> {
    div()
        .id(id)
        .w_full()
        .flex_shrink_0()
        .pl(px(56.))
        .pr(px(SPACE_LG))
        .py(px(SPACE_MD))
        .when(highlighted, |el| {
            el.bg(t.selection.color())
                .border_2()
                .border_color(t.accent.color())
        })
        .child(content)
}

/// Native-glass toggle switch (`control_edge` border when off, `accent` fill + `on_accent` thumb when on).
pub fn render_switch(
    id: impl Into<ElementId>,
    checked: bool,
    lang: LanguagePref,
    t: Tokens,
    on_toggle: impl Fn(&mut AppShell, &ClickEvent, &mut Window, &mut Context<AppShell>) + 'static,
    cx: &mut Context<AppShell>,
) -> Stateful<Div> {
    let hover = t.hover.color();
    let label = if checked {
        tr(lang, StrKey::CommonOn)
    } else {
        tr(lang, StrKey::CommonOff)
    };

    h_flex()
        .id(id)
        .gap(px(SPACE_SM))
        .items_center()
        .cursor_pointer()
        .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
            cx.stop_propagation();
            on_toggle(this, ev, window, cx);
        }))
        .child(
            div()
                .type_meta()
                .text_color(if checked {
                    t.accent_text.color()
                } else {
                    t.muted.color()
                })
                .child(label),
        )
        .child(
            div()
                .w(px(40.))
                .h(px(20.))
                .px(px(3.))
                .flex()
                .items_center()
                .when(checked, |el| el.justify_end())
                .when(!checked, |el| el.justify_start())
                .rounded_full()
                .border_1()
                .shadow_none()
                .when(checked, |el| {
                    el.bg(t.accent.color()).border_color(t.accent.color())
                })
                .when(!checked, |el| {
                    el.bg(t.tile_bg.color())
                        .border_color(t.control_edge.color())
                        .hover(move |s| s.bg(hover))
                })
                .child(div().w(px(12.)).h(px(12.)).rounded_full().bg(if checked {
                    t.on_accent.color()
                } else {
                    t.control_edge.color()
                })),
        )
}

/// Flat segmented option pill (no shadow, `selection` + `accent` border when selected).
pub fn render_option_pill(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    t: Tokens,
    on_click: impl Fn(&mut AppShell, &ClickEvent, &mut Window, &mut Context<AppShell>) + 'static,
    cx: &mut Context<AppShell>,
) -> Stateful<Div> {
    let hover = t.hover.color();
    let pressed = t.pressed.color();

    div()
        .id(id)
        .h(px(28.))
        .px(px(SPACE_MD))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(RADIUS_CONTROL))
        .border_1()
        .shadow_none()
        .type_meta()
        .cursor_pointer()
        .when(selected, |el| {
            el.bg(t.selection.color())
                .border_color(t.accent.color())
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.accent_text.color())
        })
        .when(!selected, |el| {
            el.bg(t.tile_bg.color())
                .border_color(t.control_edge.color())
                .text_color(t.ink.color())
                .hover(move |s| s.bg(hover))
                .active(move |s| s.bg(pressed))
        })
        .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
            cx.stop_propagation();
            on_click(this, ev, window, cx);
        }))
        .child(label.into())
}

/// Flat action button (`primary == true` uses `accent` / `on_accent`; `danger == true` uses `danger`).
pub fn render_action_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    primary: bool,
    danger: bool,
    t: Tokens,
    on_click: impl Fn(&mut AppShell, &ClickEvent, &mut Window, &mut Context<AppShell>) + 'static,
    cx: &mut Context<AppShell>,
) -> Stateful<Div> {
    let hover = t.hover.color();
    let pressed = t.pressed.color();

    div()
        .id(id)
        .h(px(30.))
        .px(px(SPACE_MD))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .rounded(px(RADIUS_CONTROL))
        .border_1()
        .shadow_none()
        .type_meta()
        .cursor_pointer()
        .when(primary, |el| {
            el.bg(t.accent.color())
                .border_color(t.accent.color())
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.on_accent.color())
        })
        .when(!primary && danger, |el| {
            el.bg(t.tile_bg.color())
                .border_color(t.danger.color())
                .text_color(t.danger.color())
                .hover(move |s| s.bg(hover))
                .active(move |s| s.bg(pressed))
        })
        .when(!primary && !danger, |el| {
            el.bg(t.tile_bg.color())
                .border_color(t.control_edge.color())
                .text_color(t.ink.color())
                .hover(move |s| s.bg(hover))
                .active(move |s| s.bg(pressed))
        })
        .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
            cx.stop_propagation();
            on_click(this, ev, window, cx);
        }))
        .child(label.into())
}

/// Small non-interactive status badge (flat, 1 px border, shadow-none).
pub fn render_status_badge(label: impl Into<SharedString>, badge: crate::theme::BadgeTint) -> Div {
    div()
        .flex_shrink_0()
        .whitespace_nowrap()
        .px(px(SPACE_SM))
        .py(px(2.))
        .rounded(px(RADIUS_CONTROL))
        .bg(badge.bg.color())
        .border_1()
        .border_color(badge.border.color())
        .shadow_none()
        .type_meta()
        .text_color(badge.fg.color())
        .child(label.into())
}
