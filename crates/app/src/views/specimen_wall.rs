//! Multi-column large **Specimen Wall** view (`uniform_list` of 2-column rows).
//!
//! Replaces the single-family specimen view with a virtualized 2-column wall where each
//! card keeps its header (family, localized name, license chip, star, activation / OS lock,
//! compare toggle) plus per-card **Face** selection and independent font size — both
//! remembered per family in [`SpecimenWallState`].

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use font_core::curation::normalize_family_key;
use font_core::db::FaceFilter;
use font_core::model::{FaceId, FamilySummary, LanguagePref};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use wfm::{MAX_LIMIT, PageParams};

use crate::i18n::{StrKey, tr};
use crate::preview_cache::{PreviewLookup, PreviewRequest, ink_channels_from_tint};
use crate::shell::AppShell;
use crate::theme::{
    self, RADIUS_CARD, RADIUS_CONTROL, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XL, SPACE_XS, TypeScale,
    UiTheme,
};
use crate::views::toolbar::{MAX_PREVIEW_SIZE, MIN_PREVIEW_SIZE};
use crate::views::{render_family_badges, render_preview_slot};

/// Fixed 2-column density for the large Specimen Wall.
pub const SPECIMEN_WALL_COLS: usize = 2;
/// Uniform preview slot height across Specimen Wall rows so `uniform_list` geometry stays crisp.
pub const SPECIMEN_SLOT_HEIGHT: f32 = 164.0;
/// Step size in px for per-card `-` / `+` font size buttons.
pub const SPECIMEN_SIZE_STEP: f32 = 4.0;

/// Compact face descriptor cached per family for the Specimen Wall Face picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecimenFaceChoice {
    pub id: FaceId,
    pub style: String,
    pub weight_class: u16,
}

/// Per-family persisted UI state for the Specimen Wall (Face choice & independent font size).
#[derive(Debug, Default)]
pub struct SpecimenWallState {
    face_index_by_family: HashMap<String, usize>,
    size_by_family: HashMap<String, f32>,
    cached_faces: HashMap<String, Vec<SpecimenFaceChoice>>,
    in_flight: HashSet<String>,
    cache_gen: u64,
}

impl SpecimenWallState {
    /// Drop cached face metadata (e.g. after rescan/trash/import) while keeping user preferences.
    pub fn invalidate_face_cache(&mut self) {
        self.cache_gen = self.cache_gen.wrapping_add(1);
        self.cached_faces.clear();
        self.in_flight.clear();
    }

    /// Resolve the current per-card font size for `family`, falling back to `default_size`.
    pub fn font_size_for(&self, family: &str, default_size: f32) -> f32 {
        let key = normalize_family_key(family);
        self.size_by_family
            .get(&key)
            .copied()
            .unwrap_or(default_size)
            .clamp(MIN_PREVIEW_SIZE, MAX_PREVIEW_SIZE)
    }

    /// Whether the user has customized an independent font size for `family`.
    pub fn has_custom_size(&self, family: &str) -> bool {
        self.size_by_family
            .contains_key(&normalize_family_key(family))
    }

    /// Adjust the per-card independent font size for `family` by `delta_px` and remember it.
    pub fn adjust_font_size(&mut self, family: &str, default_size: f32, delta_px: f32) -> f32 {
        let key = normalize_family_key(family);
        let cur = self.font_size_for(family, default_size);
        let next = (cur + delta_px)
            .round()
            .clamp(MIN_PREVIEW_SIZE, MAX_PREVIEW_SIZE);
        self.size_by_family.insert(key, next);
        next
    }

    /// Reset a family's independent size back to tracking the global toolbar size.
    pub fn reset_font_size(&mut self, family: &str) {
        self.size_by_family.remove(&normalize_family_key(family));
    }

    /// Cycle a family's selected Face forward (`step = 1`) or backward (`step = -1`),
    /// wrapping cleanly around `face_count`.
    pub fn cycle_face(&mut self, family: &str, face_count: usize, step: isize) -> usize {
        if face_count <= 1 {
            return 0;
        }
        let key = normalize_family_key(family);
        let current = self
            .face_index_by_family
            .get(&key)
            .copied()
            .unwrap_or(0)
            .min(face_count - 1);
        let next = if step >= 0 {
            (current + step as usize) % face_count
        } else {
            let back = (-step) as usize % face_count;
            (current + face_count - back) % face_count
        };
        self.face_index_by_family.insert(key, next);
        next
    }

    /// Return the remembered face index for `family` (clamped to `face_count`).
    pub fn face_index_for(&self, family: &str, face_count: usize) -> usize {
        if face_count == 0 {
            return 0;
        }
        let key = normalize_family_key(family);
        self.face_index_by_family
            .get(&key)
            .copied()
            .unwrap_or(0)
            .min(face_count - 1)
    }

    /// Return cached Face choices for `family` without ever querying SQLite on the UI thread.
    ///
    /// Single-face families resolve directly from `FamilySummary::sample_face_id`; multi-face
    /// families return a fallback slice immediately on cache miss while [`Self::take_missing_fetch`]
    /// schedules an asynchronous background load.
    pub fn cached_or_fallback_faces(&mut self, family: &FamilySummary) -> Vec<SpecimenFaceChoice> {
        let key = normalize_family_key(&family.family);
        if let Some(cached) = self.cached_faces.get(&key) {
            return cached.clone();
        }
        let fallback = vec![SpecimenFaceChoice {
            id: family.sample_face_id.clone(),
            style: "Regular".to_owned(),
            weight_class: 400,
        }];
        if family.face_count <= 1 {
            self.cached_faces.insert(key, fallback.clone());
        }
        fallback
    }

    /// Claim one asynchronous background Face-list fetch if `family` has multiple faces and is not
    /// yet cached or in-flight.
    pub fn take_missing_fetch(&mut self, family: &FamilySummary) -> Option<(u64, String, FaceId)> {
        if family.face_count <= 1 {
            return None;
        }
        let key = normalize_family_key(&family.family);
        if self.cached_faces.contains_key(&key) || !self.in_flight.insert(key) {
            return None;
        }
        Some((
            self.cache_gen,
            family.family.clone(),
            family.sample_face_id.clone(),
        ))
    }

    /// Apply asynchronously loaded Face choices if `req_gen` still matches `cache_gen`.
    pub fn apply_loaded_faces(
        &mut self,
        req_gen: u64,
        family_name: &str,
        sample_face_id: &FaceId,
        loaded: Vec<SpecimenFaceChoice>,
    ) -> bool {
        if req_gen != self.cache_gen {
            return false;
        }
        let key = normalize_family_key(family_name);
        self.in_flight.remove(&key);
        let choices = if loaded.is_empty() {
            vec![SpecimenFaceChoice {
                id: sample_face_id.clone(),
                style: "Regular".to_owned(),
                weight_class: 400,
            }]
        } else {
            loaded
        };
        if !self.face_index_by_family.contains_key(&key)
            && let Some(pos) = choices.iter().position(|f| &f.id == sample_face_id)
        {
            self.face_index_by_family.insert(key.clone(), pos);
        }
        self.cached_faces.insert(key, choices);
        true
    }
}

/// Render the virtualized 2-column large **Specimen Wall** over all filtered families.
pub fn render_specimen_wall(
    total_families: usize,
    scroll_handle: &UniformListScrollHandle,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let row_count = total_families.div_ceil(SPECIMEN_WALL_COLS);
    uniform_list(
        "specimen-wall",
        row_count,
        cx.processor(|this, range: Range<usize>, window, cx| {
            let dpi = window.scale_factor();
            let global_size = this.preview_size();
            let t = cx.global::<UiTheme>().tokens;
            let ink_channels = ink_channels_from_tint(t.ink);
            let svc = this.service_arc();
            let lang = this.language();
            let mut pending_fetches: Vec<(u64, String, FaceId)> = Vec::new();

            let rows: Vec<_> =
                range
                    .map(|row_ix| {
                        let start = row_ix * SPECIMEN_WALL_COLS;
                        let mut row = h_flex()
                            .w_full()
                            .px(px(SPACE_XL))
                            .py(px(SPACE_XS))
                            .gap(px(SPACE_MD));

                        for col in 0..SPECIMEN_WALL_COLS {
                            let ix = start + col;
                            if let Some(family) = this.families().get(ix).cloned() {
                                if svc.is_some()
                                    && let Some(req) =
                                        this.specimen_state.take_missing_fetch(&family)
                                {
                                    pending_fetches.push(req);
                                }
                                let (
                                    face_id,
                                    face_style,
                                    face_idx,
                                    face_count,
                                    card_size,
                                    custom_size,
                                ) = {
                                    let faces =
                                        this.specimen_state.cached_or_fallback_faces(&family);
                                    let face_count = family.face_count.max(faces.len()).max(1);
                                    let face_idx = this
                                        .specimen_state
                                        .face_index_for(&family.family, faces.len().max(1));
                                    let chosen = faces.get(face_idx);
                                    let fid = chosen
                                        .map(|f| f.id.clone())
                                        .unwrap_or_else(|| family.sample_face_id.clone());
                                    let style = chosen
                                        .map(|f| f.style.clone())
                                        .unwrap_or_else(|| "Regular".to_owned());
                                    let sz = this
                                        .specimen_state
                                        .font_size_for(&family.family, global_size);
                                    let is_custom =
                                        this.specimen_state.has_custom_size(&family.family);
                                    (fid, style, face_idx, face_count, sz, is_custom)
                                };

                                let text = this.effective_preview_text(&family);
                                let lookup =
                                    this.preview_cache_mut().request_or_get(PreviewRequest {
                                        face_id,
                                        text,
                                        size_px: card_size,
                                        dpi_scale: dpi,
                                        ink_channels,
                                        max_width_px: 520,
                                        max_lines: 3,
                                    });
                                let selected = this.is_family_selected(&family.family);
                                let in_compare = this.is_in_compare(&family.family);
                                row = row.child(render_specimen_card(
                                    &family,
                                    ix,
                                    selected,
                                    in_compare,
                                    &face_style,
                                    face_idx,
                                    face_count,
                                    card_size,
                                    custom_size,
                                    lookup,
                                    lang,
                                    cx,
                                ));
                            } else {
                                row = row.child(div().flex_1().min_w_0());
                            }
                        }
                        row
                    })
                    .collect();

            if !pending_fetches.is_empty()
                && let Some(svc) = svc
            {
                cx.spawn(async move |this, cx| {
                    let loaded_batch = cx
                        .background_executor()
                        .spawn(async move {
                            pending_fetches
                                .into_iter()
                                .map(|(req_gen, fam_name, sample_id)| {
                                    let filter = FaceFilter {
                                        family: Some(fam_name.clone()),
                                        ..Default::default()
                                    };
                                    let choices = svc
                                        .list_faces(
                                            &filter,
                                            PageParams::new(Some(MAX_LIMIT), Some(0)),
                                        )
                                        .map(|page| {
                                            page.into_items()
                                                .into_iter()
                                                .map(|f| SpecimenFaceChoice {
                                                    id: f.id,
                                                    style: f.style,
                                                    weight_class: f.weight_class,
                                                })
                                                .collect::<Vec<_>>()
                                        })
                                        .unwrap_or_default();
                                    (req_gen, fam_name, sample_id, choices)
                                })
                                .collect::<Vec<_>>()
                        })
                        .await;

                    let _ = this.update(cx, |shell, cx| {
                        let mut changed = false;
                        for (req_gen, fam_name, sample_id, choices) in loaded_batch {
                            changed |= shell
                                .specimen_state
                                .apply_loaded_faces(req_gen, &fam_name, &sample_id, choices);
                        }
                        if changed {
                            cx.notify();
                        }
                    });
                })
                .detach();
            }

            rows
        }),
    )
    .track_scroll(scroll_handle)
    .flex_1()
    .py(px(SPACE_SM))
    .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_specimen_card(
    family: &FamilySummary,
    idx: usize,
    selected: bool,
    in_compare: bool,
    face_style: &str,
    face_idx: usize,
    face_count: usize,
    card_size: f32,
    custom_size: bool,
    lookup: PreviewLookup,
    lang: LanguagePref,
    cx: &mut Context<AppShell>,
) -> impl IntoElement + use<> {
    let t = cx.global::<UiTheme>().tokens;
    let hover = t.hover.color();
    let tnum = theme::tnum_features();

    let click_family = family.family.clone();
    let ctx_family = family.family.clone();
    let prev_family = family.family.clone();
    let next_family = family.family.clone();
    let dec_family = family.family.clone();
    let inc_family = family.family.clone();
    let rst_family = family.family.clone();
    let cmp_family = family.family.clone();
    let info_family = family.family.clone();

    let display_title = match &family.localized_family {
        Some(loc) => format!("{} · {}", family.family, loc),
        None => family.family.clone(),
    };

    let face_label = if face_count > 1 {
        format!("{face_style} ({}/{face_count})", face_idx + 1)
    } else {
        face_style.to_owned()
    };

    let header = v_flex()
        .gap(px(SPACE_XS))
        .min_w_0()
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .gap(px(SPACE_SM))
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
                                .id(("spec-cmp", idx))
                                .px(px(SPACE_SM))
                                .py(px(2.))
                                .rounded(px(RADIUS_CONTROL))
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
                                    t.ink.color()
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
                                .id(("spec-info", idx))
                                .test_support()
                                .px(px(SPACE_SM))
                                .py(px(2.))
                                .rounded(px(RADIUS_CONTROL))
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
                        ),
                ),
        )
        .child(render_family_badges(family, idx, lang, cx));

    let face_picker = h_flex()
        .gap(px(4.))
        .items_center()
        .child(
            div()
                .id(("spec-face-prev", idx))
                .block_mouse_except_scroll()
                .px(px(6.))
                .py(px(1.))
                .rounded(px(RADIUS_CONTROL))
                .bg(t.tile_bg.color())
                .border_1()
                .border_color(t.border.color())
                .type_meta()
                .text_color(if face_count > 1 {
                    t.ink.color()
                } else {
                    t.muted.color()
                })
                .when(face_count > 1, |el| {
                    el.cursor_pointer()
                        .hover(move |s| s.bg(hover))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            this.cycle_specimen_face(prev_family.clone(), face_count, -1, cx);
                        }))
                })
                .child("◀"),
        )
        .child(
            div()
                .max_w(px(160.))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .type_meta()
                .font_features(tnum.clone())
                .text_color(t.ink.color())
                .child(face_label),
        )
        .child(
            div()
                .id(("spec-face-next", idx))
                .block_mouse_except_scroll()
                .test_support()
                .px(px(6.))
                .py(px(1.))
                .rounded(px(RADIUS_CONTROL))
                .bg(t.tile_bg.color())
                .border_1()
                .border_color(t.border.color())
                .type_meta()
                .text_color(if face_count > 1 {
                    t.ink.color()
                } else {
                    t.muted.color()
                })
                .when(face_count > 1, |el| {
                    el.cursor_pointer()
                        .hover(move |s| s.bg(hover))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            this.cycle_specimen_face(next_family.clone(), face_count, 1, cx);
                        }))
                })
                .child("▶"),
        );

    let size_controls = h_flex()
        .gap(px(4.))
        .items_center()
        .child(
            div()
                .id(("spec-size-dec", idx))
                .px(px(6.))
                .py(px(1.))
                .rounded(px(RADIUS_CONTROL))
                .bg(t.tile_bg.color())
                .border_1()
                .border_color(t.border.color())
                .type_meta()
                .text_color(t.ink.color())
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.adjust_specimen_card_size(dec_family.clone(), -SPECIMEN_SIZE_STEP, cx);
                }))
                .child("−"),
        )
        .child(
            div()
                .id(("spec-size-val", idx))
                .block_mouse_except_scroll()
                .test_support()
                .w(px(44.))
                .text_center()
                .type_meta()
                .font_features(tnum)
                .text_color(if custom_size {
                    t.accent_text.color()
                } else {
                    t.muted.color()
                })
                .when(custom_size, |el| {
                    el.cursor_pointer()
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            this.reset_specimen_card_size(rst_family.clone(), cx);
                        }))
                })
                .child(format!("{} px", card_size.round() as u32)),
        )
        .child(
            div()
                .id(("spec-size-inc", idx))
                .test_support()
                .px(px(6.))
                .py(px(1.))
                .rounded(px(RADIUS_CONTROL))
                .bg(t.tile_bg.color())
                .border_1()
                .border_color(t.border.color())
                .type_meta()
                .text_color(t.ink.color())
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.adjust_specimen_card_size(inc_family.clone(), SPECIMEN_SIZE_STEP, cx);
                }))
                .child("+"),
        );

    let controls_row = h_flex()
        .items_center()
        .justify_between()
        .gap(px(SPACE_SM))
        .child(face_picker)
        .child(size_controls);

    v_flex()
        .id(("specimen-card", idx))
        .test_support()
        .flex_1()
        .min_w_0()
        .p(px(SPACE_LG))
        .gap(px(SPACE_SM))
        .rounded(px(RADIUS_CARD))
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
            this.handle_family_click(click_family.clone(), ev.modifiers(), window, cx);
        }))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                this.open_family_context_menu(ctx_family.clone(), ev.position, window, cx);
            }),
        )
        .child(header)
        .child(div().h(px(1.)).bg(t.divider.color()))
        .child(controls_row)
        .child(render_preview_slot(lookup, SPECIMEN_SLOT_HEIGHT, lang, cx))
}

#[cfg(test)]
mod tests {
    use super::SpecimenWallState;

    #[test]
    fn specimen_wall_remembers_face_index_and_independent_size_per_family() {
        let mut state = SpecimenWallState::default();

        // Independent font sizes are tracked per family (case-insensitive) and clamped 8..=96.
        assert_eq!(state.font_size_for("Inter", 32.0), 32.0);
        assert!(!state.has_custom_size("Inter"));

        assert_eq!(state.adjust_font_size("Inter", 32.0, 12.0), 44.0);
        assert!(state.has_custom_size("Inter"));
        assert_eq!(state.font_size_for("inter", 24.0), 44.0);
        // Unrelated family still follows global default.
        assert_eq!(state.font_size_for("Noto Sans", 24.0), 24.0);
        assert_eq!(state.adjust_font_size("Inter", 32.0, 200.0), 96.0);
        assert_eq!(state.adjust_font_size("Inter", 32.0, -200.0), 8.0);
        state.reset_font_size("Inter");
        assert!(!state.has_custom_size("Inter"));

        // Per-family Face cycling wraps smoothly both forward and backward.
        assert_eq!(state.face_index_for("Inter", 3), 0);
        assert_eq!(state.cycle_face("Inter", 3, 1), 1);
        assert_eq!(state.cycle_face("Inter", 3, 1), 2);
        assert_eq!(state.cycle_face("Inter", 3, 1), 0);
        assert_eq!(state.cycle_face("Inter", 3, -1), 2);
        assert_eq!(state.face_index_for("INTER", 3), 2);
        assert_eq!(state.face_index_for("Noto Sans", 3), 0);
    }
}
