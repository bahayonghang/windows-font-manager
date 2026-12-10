//! Virtualized Grid view (`uniform_list` over 3-card rows) with live off-thread previews.
//!
//! Keeps card density clean (3 cards per row, flat token surfaces with 1 px border and
//! no card shadows per `DESIGN.md`).

use std::ops::Range;

use font_core::model::FamilySummary;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::preview_cache::{PreviewRequest, ink_channels_from_tint};
use crate::shell::AppShell;
use crate::theme::{self, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XL, SPACE_XS, TypeScale, UiTheme};
use crate::views::collections::{DraggedFamily, DraggedFamilyBadge};
use crate::views::{render_family_badges, render_preview_slot};

/// Fixed cards per virtualized grid row (keeps density <= 3–4 cards per row).
pub const CARDS_PER_ROW: usize = 3;

/// Render the virtualized 3-column Grid view over all filtered families.
pub fn render_font_grid(total_families: usize, cx: &mut Context<AppShell>) -> AnyElement {
    let row_count = total_families.div_ceil(CARDS_PER_ROW);
    uniform_list(
        "family-grid",
        row_count,
        cx.processor(|this, range: Range<usize>, window, cx| {
            let dpi = window.scale_factor();
            let preview_size = this.preview_size();
            let slot_height = (preview_size * 1.55 + 16.0).clamp(56.0, 168.0);
            let t = cx.global::<UiTheme>().tokens;
            let ink_channels = ink_channels_from_tint(t.ink);

            range
                .map(|row_ix| {
                    let start = row_ix * CARDS_PER_ROW;
                    let mut row = h_flex()
                        .w_full()
                        .px(px(SPACE_XL))
                        .py(px(SPACE_XS))
                        .gap(px(SPACE_MD));

                    for col in 0..CARDS_PER_ROW {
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
                            row = row.child(render_grid_card(
                                &family,
                                ix,
                                selected,
                                slot_height,
                                lookup,
                                cx,
                            ));
                        } else {
                            // Keep trailing partial row aligned cleanly to the 3-column grid.
                            row = row.child(div().flex_1().min_w_0());
                        }
                    }
                    row
                })
                .collect()
        }),
    )
    .flex_1()
    .py(px(SPACE_SM))
    .into_any_element()
}

fn render_grid_card(
    family: &FamilySummary,
    idx: usize,
    selected: bool,
    slot_height: f32,
    lookup: crate::preview_cache::PreviewLookup,
    cx: &mut Context<AppShell>,
) -> Stateful<Div> {
    let t = cx.global::<UiTheme>().tokens;
    let hover = t.hover.color();
    let family_name = family.family.clone();
    let drag_family = family.family.clone();

    let display_title = match &family.localized_family {
        Some(loc) => format!("{} · {}", family.family, loc),
        None => family.family.clone(),
    };

    v_flex()
        .id(("family-card", idx))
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
        .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
            this.handle_family_click(family_name.clone(), ev.modifiers(), cx);
        }))
        .on_drag(
            DraggedFamily {
                family: drag_family,
            },
            |drag, _, _, cx| {
                cx.new(|_| DraggedFamilyBadge {
                    family: drag.family.clone(),
                })
            },
        )
        .child(
            v_flex()
                .gap(px(SPACE_XS))
                .min_w_0()
                .child(
                    div()
                        .w_full()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .type_title()
                        .text_color(t.ink.color())
                        .child(display_title),
                )
                .child(render_family_badges(family, idx, cx)),
        )
        .child(render_preview_slot(lookup, slot_height, cx))
}
