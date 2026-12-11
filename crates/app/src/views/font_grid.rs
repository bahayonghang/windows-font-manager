//! Virtualized Grid view (`uniform_list` over 3-card rows) with live off-thread previews.
//!
//! Keeps card density clean (3 cards per row, flat token surfaces with 1 px border and
//! no card shadows per `DESIGN.md`).

use std::ops::Range;

use font_core::model::{FamilySummary, LanguagePref};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::i18n::{StrKey, tr};
use crate::preview_cache::{PreviewRequest, ink_channels_from_tint};
use crate::shell::AppShell;
use crate::theme::{self, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XL, SPACE_XS, TypeScale, UiTheme};
use crate::views::collections::{DraggedFamily, DraggedFamilyBadge};
use crate::views::{render_family_badges, render_preview_slot};

/// Default cards per virtualized grid row when the right Detail Panel is closed.
pub const CARDS_PER_ROW: usize = 3;

/// Compact cards per row when the right Detail Panel is open so cards stay roomy.
pub const CARDS_PER_ROW_WITH_DETAIL: usize = 2;

/// Resolve Grid column count for the current Detail Panel open state.
pub const fn grid_columns(detail_open: bool) -> usize {
    if detail_open {
        CARDS_PER_ROW_WITH_DETAIL
    } else {
        CARDS_PER_ROW
    }
}

/// Render the virtualized 2- or 3-column Grid view over all filtered families.
pub fn render_font_grid(
    total_families: usize,
    cols: usize,
    scroll_handle: &UniformListScrollHandle,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let cols = cols.max(1);
    let row_count = total_families.div_ceil(cols);
    uniform_list(
        "family-grid",
        row_count,
        cx.processor(move |this, range: Range<usize>, window, cx| {
            let dpi = window.scale_factor();
            let preview_size = this.preview_size();
            let slot_height = (preview_size * 1.55 + 16.0).clamp(56.0, 168.0);
            let t = cx.global::<UiTheme>().tokens;
            let ink_channels = ink_channels_from_tint(t.ink);
            let lang = this.language();

            range
                .map(|row_ix| {
                    let start = row_ix * cols;
                    let mut row = h_flex()
                        .w_full()
                        .px(px(SPACE_XL))
                        .py(px(SPACE_XS))
                        .gap(px(SPACE_MD));

                    for col in 0..cols {
                        let ix = start + col;
                        if let Some(family) = this.families().get(ix).cloned() {
                            let text = this.effective_preview_text(&family);
                            let lookup = this.preview_cache_mut().request_or_get(PreviewRequest {
                                face_id: family.sample_face_id.clone(),
                                text,
                                size_px: preview_size,
                                dpi_scale: dpi,
                                ink_channels,
                                max_width_px: 320,
                                max_lines: 2,
                            });
                            let selected = this.is_family_selected(&family.family);
                            let in_compare = this.is_in_compare(&family.family);
                            row = row.child(render_grid_card(
                                &family,
                                ix,
                                selected,
                                in_compare,
                                slot_height,
                                lookup,
                                lang,
                                cx,
                            ));
                        } else {
                            // Keep trailing partial row aligned cleanly to the column grid.
                            row = row.child(div().flex_1().min_w_0());
                        }
                    }
                    row
                })
                .collect()
        }),
    )
    .track_scroll(scroll_handle)
    .flex_1()
    .py(px(SPACE_SM))
    .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_grid_card(
    family: &FamilySummary,
    idx: usize,
    selected: bool,
    in_compare: bool,
    slot_height: f32,
    lookup: crate::preview_cache::PreviewLookup,
    lang: LanguagePref,
    cx: &mut Context<AppShell>,
) -> Stateful<Div> {
    let t = cx.global::<UiTheme>().tokens;
    let hover = t.hover.color();
    let family_name = family.family.clone();
    let ctx_family = family.family.clone();
    let drag_family = family.family.clone();
    let cmp_family = family.family.clone();
    let info_family = family.family.clone();

    let display_title = match &family.localized_family {
        Some(loc) => format!("{} · {}", family.family, loc),
        None => family.family.clone(),
    };

    v_flex()
        .id(("family-card", idx))
        .aria_label(display_title.clone())
        .flex_1()
        .min_w_0()
        .p(px(SPACE_LG))
        .gap(px(SPACE_MD))
        .rounded(px(theme::RADIUS_CARD))
        .bg(if selected {
            t.selection.color()
        } else {
            t.card_bg.color()
        })
        .border_1()
        .border_color(if selected {
            t.accent.color()
        } else {
            t.border.color()
        })
        .cursor_pointer()
        .when(!selected, |el| el.hover(move |s| s.bg(hover)))
        .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
            this.handle_family_click(family_name.clone(), ev.modifiers(), window, cx);
        }))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                this.open_family_context_menu(ctx_family.clone(), ev.position, window, cx);
            }),
        )
        .on_drag(
            DraggedFamily {
                family: drag_family,
                lang,
            },
            |drag, _, _, cx| {
                cx.new(|_| DraggedFamilyBadge {
                    family: drag.family.clone(),
                    lang: drag.lang,
                })
            },
        )
        .child(
            v_flex()
                .gap(px(SPACE_XS))
                .min_w_0()
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .gap(px(SPACE_XS))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .type_title()
                                .text_color(t.ink.color())
                                .child(display_title),
                        )
                        .child(
                            h_flex()
                                .gap(px(4.))
                                .flex_shrink_0()
                                .items_center()
                                .child(
                                    div()
                                        .id(("card-cmp", idx))
                                        .px(px(SPACE_SM))
                                        .py(px(1.))
                                        .rounded(px(theme::RADIUS_CONTROL))
                                        .bg(if in_compare {
                                            t.selection.color()
                                        } else {
                                            t.tile_bg.color()
                                        })
                                        .border_1()
                                        .border_color(if in_compare {
                                            t.accent.color()
                                        } else {
                                            t.border.color()
                                        })
                                        .type_meta()
                                        .text_color(if in_compare {
                                            t.accent_text.color()
                                        } else {
                                            t.muted.color()
                                        })
                                        .cursor_pointer()
                                        .when(!in_compare, |el| el.hover(move |s| s.bg(hover)))
                                        .on_click(cx.listener(
                                            move |this, _: &ClickEvent, _, cx| {
                                                cx.stop_propagation();
                                                this.toggle_compare_family(cmp_family.clone(), cx);
                                            },
                                        ))
                                        .child(if in_compare {
                                            tr(lang, StrKey::BadgeCompared)
                                        } else {
                                            tr(lang, StrKey::ToolbarCompare)
                                        }),
                                )
                                .child(
                                    div()
                                        .id(("card-info", idx))
                                        .px(px(SPACE_SM))
                                        .py(px(1.))
                                        .rounded(px(theme::RADIUS_CONTROL))
                                        .bg(t.tile_bg.color())
                                        .border_1()
                                        .border_color(t.border.color())
                                        .type_meta()
                                        .text_color(t.muted.color())
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(hover))
                                        .on_click(cx.listener(
                                            move |this, _: &ClickEvent, window, cx| {
                                                cx.stop_propagation();
                                                this.open_detail_panel(
                                                    info_family.clone(),
                                                    window,
                                                    cx,
                                                );
                                            },
                                        ))
                                        .child(tr(lang, StrKey::BadgeInfo)),
                                ),
                        ),
                )
                .child(render_family_badges(family, idx, lang, cx)),
        )
        .child(render_preview_slot(lookup, slot_height, lang, cx))
}
