//! Virtualized List view (`uniform_list`) with live off-thread rasterized previews
//! and `DESIGN.md` contiguous multi-selection 3 px left-edge joined accent pills.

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

/// Top and bottom insets for the `3 px` left-edge accent pill on a selected list row (`DESIGN.md`):
/// `8 px` on outer edges of a selection span, `1 px` on joined interior edges between contiguous rows.
pub const fn selection_pill_insets(prev_selected: bool, next_selected: bool) -> (f32, f32) {
    let top = if prev_selected { 1.0 } else { 8.0 };
    let bottom = if next_selected { 1.0 } else { 8.0 };
    (top, bottom)
}

/// Render the virtualized List view over all filtered families.
pub fn render_font_list(
    count: usize,
    scroll_handle: &UniformListScrollHandle,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    uniform_list(
        "family-list",
        count,
        cx.processor(|this, range: Range<usize>, window, cx| {
            let dpi = window.scale_factor();
            let preview_size = this.preview_size();
            let slot_height = (preview_size * 1.45 + 10.0).clamp(34.0, 148.0);
            let t = cx.global::<UiTheme>().tokens;
            let ink_channels = ink_channels_from_tint(t.ink);
            let lang = this.language();

            range
                .filter_map(|ix| {
                    let family = this.families().get(ix)?.clone();
                    let text = this.effective_preview_text(&family);
                    let lookup = this.preview_cache_mut().request_or_get(PreviewRequest {
                        face_id: family.sample_face_id.clone(),
                        text,
                        size_px: preview_size,
                        dpi_scale: dpi,
                        ink_channels,
                        max_width_px: 880,
                        max_lines: 1,
                    });
                    let selected = this.is_family_selected(&family.family);
                    let prev_selected = ix > 0
                        && this
                            .families()
                            .get(ix - 1)
                            .is_some_and(|f| this.is_family_selected(&f.family));
                    let next_selected = this
                        .families()
                        .get(ix + 1)
                        .is_some_and(|f| this.is_family_selected(&f.family));
                    let in_compare = this.is_in_compare(&family.family);
                    Some(render_list_row(
                        &family,
                        ix,
                        selected,
                        prev_selected,
                        next_selected,
                        in_compare,
                        slot_height,
                        lookup,
                        lang,
                        cx,
                    ))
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
fn render_list_row(
    family: &FamilySummary,
    idx: usize,
    selected: bool,
    prev_selected: bool,
    next_selected: bool,
    in_compare: bool,
    slot_height: f32,
    lookup: crate::preview_cache::PreviewLookup,
    lang: LanguagePref,
    cx: &mut Context<AppShell>,
) -> Div {
    let t = cx.global::<UiTheme>().tokens;
    let hover = t.hover.color();
    let family_name = family.family.clone();
    let ctx_family = family.family.clone();
    let drag_family = family.family.clone();
    let cmp_family = family.family.clone();
    let info_family = family.family.clone();
    let (pill_top, pill_bottom) = selection_pill_insets(prev_selected, next_selected);

    let mut title_row = h_flex()
        .gap(px(SPACE_SM))
        .items_baseline()
        .min_w_0()
        .overflow_hidden()
        .child(
            div()
                .type_title()
                .text_color(t.ink.color())
                .child(family.family.clone()),
        );
    if let Some(ref localized) = family.localized_family {
        title_row = title_row.child(
            div()
                .type_body()
                .text_color(t.muted.color())
                .child(localized.clone()),
        );
    }

    let right_controls = h_flex()
        .gap(px(SPACE_XS))
        .items_center()
        .flex_shrink_0()
        .child(render_family_badges(family, idx, lang, cx))
        .child(
            div()
                .id(("row-cmp", idx))
                .px(px(SPACE_SM))
                .py(px(2.))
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
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.toggle_compare_family(cmp_family.clone(), cx);
                }))
                .child(if in_compare {
                    tr(lang, StrKey::BadgeCompared)
                } else {
                    tr(lang, StrKey::ToolbarCompare)
                }),
        )
        .child(
            div()
                .id(("row-info", idx))
                .test_support()
                .px(px(SPACE_SM))
                .py(px(2.))
                .rounded(px(theme::RADIUS_CONTROL))
                .bg(t.tile_bg.color())
                .border_1()
                .border_color(t.border.color())
                .type_meta()
                .text_color(t.muted.color())
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_detail_panel(info_family.clone(), window, cx);
                }))
                .child(tr(lang, StrKey::BadgeInfo)),
        );

    div().px(px(SPACE_XL)).py(px(SPACE_XS)).child(
        v_flex()
            .id(("family-row", idx))
            .test_support()
            .aria_label(family.family.clone())
            .relative()
            .px(px(SPACE_LG))
            .py(px(SPACE_MD))
            .gap(px(SPACE_SM))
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
            .when(selected, |el| {
                el.child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(pill_top))
                        .bottom(px(pill_bottom))
                        .w(px(theme::SELECTION_PILL))
                        .rounded_full()
                        .bg(t.accent.color()),
                )
            })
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
                h_flex()
                    .gap(px(SPACE_MD))
                    .items_center()
                    .justify_between()
                    .child(title_row)
                    .child(right_controls),
            )
            .child(render_preview_slot(lookup, slot_height, lang, cx)),
    )
}

#[cfg(test)]
mod tests {
    use super::selection_pill_insets;

    #[test]
    fn contiguous_selection_pill_uses_8px_outer_and_1px_joined_insets() {
        assert_eq!(selection_pill_insets(false, false), (8.0, 8.0));
        assert_eq!(selection_pill_insets(false, true), (8.0, 1.0));
        assert_eq!(selection_pill_insets(true, true), (1.0, 1.0));
        assert_eq!(selection_pill_insets(true, false), (1.0, 8.0));
    }
}
