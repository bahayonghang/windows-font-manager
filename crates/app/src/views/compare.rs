//! 2–4 **Family** side-by-side **Compare** view (`DESIGN.md`, `GLOSSARY.md`).
//!
//! Shares the global live Preview text and synced preview size (including `Ctrl+ScrollWheel`
//! zoom), renders side-by-side multi-line rasterized specimens and aligned metadata comparisons,
//! supports per-column Remove, a quick Add picker when `< 4` families are pinned, and 1-click
//! "返回列表".

use std::collections::{HashMap, hash_map::Entry};

use font_core::activator::ActivationMode;
use font_core::curation::normalize_family_key;
use font_core::export::FamilyDetail;
use font_core::model::LanguagePref;
use font_core::raster::{DEFAULT_CJK_PREVIEW_TEXT, DEFAULT_LATIN_PREVIEW_TEXT};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::i18n::{
    StrKey, fmt_compare_faces_active, fmt_compare_header, fmt_compare_subtitle,
    fmt_conflicts_count, tr,
};
use crate::preview_cache::{PreviewLookup, PreviewRequest, ink_channels_from_tint};
use crate::shell::AppShell;
use crate::theme::{
    self, RADIUS_CARD, RADIUS_CONTROL, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XL, SPACE_XS, TypeScale,
    UiTheme,
};
use crate::views::{render_license_chip, render_preview_slot};

/// Hard ceiling for side-by-side Family comparison columns.
pub const MAX_COMPARE_FAMILIES: usize = 4;

/// Outcome of toggling or adding a Family in [`CompareState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompareToggleOutcome {
    Added,
    Removed,
    LimitReached,
}

/// Self-contained state for the 2–4 Family side-by-side Compare view.
#[derive(Debug, Default)]
pub struct CompareState {
    pub active: bool,
    pub families: Vec<String>,
    cached_details: HashMap<String, FamilyDetail>,
    in_flight: HashMap<String, u64>,
    next_request: u64,
}

impl CompareState {
    pub fn count(&self) -> usize {
        self.families.len()
    }

    pub fn contains(&self, family: &str) -> bool {
        let key = normalize_family_key(family);
        self.families.iter().any(|f| normalize_family_key(f) == key)
    }

    pub fn toggle_family(&mut self, family: String) -> CompareToggleOutcome {
        if self.remove_family(&family) {
            return CompareToggleOutcome::Removed;
        }
        self.push_if_room(family)
    }

    pub fn add_family(&mut self, family: String) -> CompareToggleOutcome {
        if self.contains(&family) {
            return CompareToggleOutcome::Added;
        }
        self.push_if_room(family)
    }

    fn push_if_room(&mut self, family: String) -> CompareToggleOutcome {
        if self.families.len() >= MAX_COMPARE_FAMILIES {
            return CompareToggleOutcome::LimitReached;
        }
        self.families.push(family);
        CompareToggleOutcome::Added
    }

    pub fn remove_family(&mut self, family: &str) -> bool {
        let key = normalize_family_key(family);
        if let Some(pos) = self
            .families
            .iter()
            .position(|f| normalize_family_key(f) == key)
        {
            self.families.remove(pos);
            self.cached_details.remove(&key);
            self.in_flight.remove(&key);
            true
        } else {
            false
        }
    }

    pub fn clear(&mut self) {
        self.families.clear();
        self.invalidate_cache();
    }

    pub fn invalidate_cache(&mut self) {
        self.cached_details.clear();
        self.in_flight.clear();
    }

    /// Return already-cached [`FamilyDetail`] items in pinned order without querying SQLite.
    pub(crate) fn cached_details(&self) -> impl Iterator<Item = &FamilyDetail> {
        self.families
            .iter()
            .filter_map(|fam| self.cached_details.get(&normalize_family_key(fam)))
    }

    /// Claim asynchronous background detail fetches for any pinned families not yet cached.
    pub fn take_missing_fetches(&mut self) -> Vec<(u64, String)> {
        let mut missing = Vec::new();
        for fam in &self.families {
            let key = normalize_family_key(fam);
            if !self.cached_details.contains_key(&key)
                && let Entry::Vacant(request) = self.in_flight.entry(key)
            {
                self.next_request = self.next_request.wrapping_add(1);
                request.insert(self.next_request);
                missing.push((self.next_request, fam.clone()));
            }
        }
        missing
    }

    /// Invalidating or unpinning a column cancels its request, even across a re-add.
    pub fn apply_loaded_detail(
        &mut self,
        req_gen: u64,
        family_name: &str,
        detail: Option<FamilyDetail>,
    ) -> bool {
        let key = normalize_family_key(family_name);
        if self.in_flight.get(&key) != Some(&req_gen) {
            return false;
        }
        self.in_flight.remove(&key);
        if let Some(d) = detail
            && self.contains(family_name)
        {
            self.cached_details.insert(key, d);
            return true;
        }
        false
    }
}

/// A filtered-out pin is a new shortcut target. The service also resolves
/// localized names, and a Family summary exposes only one of its aliases.
/// Check every matching Face off-thread before sending this name to a mutation.
pub(crate) fn check_compare_name(
    svc: &wfm::FontService,
    family: &str,
    lang: LanguagePref,
) -> Result<(), wfm::ServiceError> {
    let key = normalize_family_key(family);
    let filter = font_core::db::FaceFilter {
        search: Some(key.clone()),
        ..Default::default()
    };
    let mut offset = None;
    let mut found = false;
    loop {
        let page = svc.list_faces(&filter, wfm::PageParams::new(Some(wfm::MAX_LIMIT), offset))?;
        for face in &page.items {
            if face.family == family {
                found = true;
            } else if normalize_family_key(&face.family) == key
                || face
                    .localized_family
                    .as_deref()
                    .is_some_and(|alias| normalize_family_key(alias) == key)
            {
                return Err(wfm::ServiceError::InvalidTarget(
                    crate::i18n::fmt_ambiguous_compare_name(lang, family),
                ));
            }
        }
        offset = page.next_offset;
        if offset.is_none() {
            break;
        }
    }
    if !found {
        return Err(wfm::ServiceError::NotFound(
            crate::i18n::fmt_missing_family(lang, family),
        ));
    }
    Ok(())
}

/// Render the 2–4 Family side-by-side Compare view inside the main content area.
pub fn render_compare_view(
    shell: &mut AppShell,
    window: &Window,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    if let Some(svc) = shell.service_arc() {
        let pending = shell.compare_state.take_missing_fetches();
        if !pending.is_empty() {
            cx.spawn(async move |this, cx| {
                let loaded = cx
                    .background_executor()
                    .spawn(async move {
                        pending
                            .into_iter()
                            .map(|(req_gen, fam)| {
                                let detail = svc.get_family_detail(&fam, false).ok();
                                (req_gen, fam, detail)
                            })
                            .collect::<Vec<_>>()
                    })
                    .await;
                let _ = this.update(cx, |shell, cx| {
                    let mut changed = false;
                    for (req_gen, fam, detail) in loaded {
                        changed |= shell
                            .compare_state
                            .apply_loaded_detail(req_gen, &fam, detail);
                    }
                    if changed {
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }
    let details: Vec<_> = shell.compare_state.cached_details().cloned().collect();
    let pinned_count = shell.compare_state.count();
    let preview_size = shell.preview_size();
    let dpi = window.scale_factor();
    let t = cx.global::<UiTheme>().tokens;
    let tnum = theme::tnum_features();
    let hover = t.hover.color();
    let ink_channels = ink_channels_from_tint(t.ink);
    let lang = shell.language();

    let col_count = details.len().max(2);
    let max_width_px = match col_count {
        2 => 480,
        3 => 320,
        _ => 240,
    };
    let slot_height = (preview_size * 2.2 + 28.0).clamp(96.0, 220.0);

    // Pre-fetch preview bitmaps for every compared column.
    let mut column_data: Vec<(FamilyDetail, PreviewLookup)> = Vec::with_capacity(details.len());
    for detail in details {
        let text = resolve_compare_preview_text(shell, &detail);
        let lookup = match detail.sample_face_id().cloned() {
            Some(face_id) => shell.preview_cache_mut().request_or_get(PreviewRequest {
                face_id,
                text,
                size_px: preview_size,
                dpi_scale: dpi,
                ink_channels,
                max_width_px,
                max_lines: 4,
            }),
            None => PreviewLookup::Failed,
        };
        column_data.push((detail, lookup));
    }

    // Collect quick-add candidates not already in Compare.
    let quick_add_candidates: Vec<String> = if pinned_count < MAX_COMPARE_FAMILIES {
        shell
            .families()
            .iter()
            .filter(|f| !shell.compare_state.contains(&f.family))
            .take(8)
            .map(|f| f.family.clone())
            .collect()
    } else {
        Vec::new()
    };

    let header_bar = h_flex()
        .px(px(SPACE_XL))
        .py(px(SPACE_MD))
        .gap(px(SPACE_MD))
        .items_center()
        .justify_between()
        .child(
            h_flex()
                .gap(px(SPACE_MD))
                .items_baseline()
                .child(
                    div()
                        .type_title()
                        .font_features(tnum.clone())
                        .text_color(t.ink.color())
                        .child(fmt_compare_header(lang, pinned_count, MAX_COMPARE_FAMILIES)),
                )
                .child(
                    div()
                        .type_meta()
                        .font_features(tnum.clone())
                        .text_color(t.muted.color())
                        .child(fmt_compare_subtitle(lang, preview_size.round() as u32)),
                ),
        )
        .child(
            h_flex()
                .gap(px(SPACE_SM))
                .items_center()
                .when(pinned_count > 0, |el| {
                    el.child(
                        div()
                            .id("compare-clear-all")
                            .test_support()
                            .h(px(28.))
                            .px(px(SPACE_MD))
                            .flex()
                            .items_center()
                            .rounded(px(RADIUS_CONTROL))
                            .bg(t.tile_bg.color())
                            .border_1()
                            .border_color(t.border.color())
                            .type_meta()
                            .text_color(t.muted.color())
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.clear_compare_families(cx);
                            }))
                            .child(tr(lang, StrKey::CommonClear)),
                    )
                })
                .child(
                    div()
                        .id("compare-back-to-list")
                        .accessibility_id("compare-back-to-list")
                        .h(px(28.))
                        .px(px(SPACE_MD))
                        .flex()
                        .items_center()
                        .rounded(px(RADIUS_CONTROL))
                        .bg(t.accent.color())
                        .type_meta()
                        .text_color(t.on_accent.color())
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.exit_compare_view(cx);
                        }))
                        .child(tr(lang, StrKey::CompareBackToList)),
                ),
        );

    let mut page = v_flex()
        .id("compare-scroll-body")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .child(header_bar);

    if !quick_add_candidates.is_empty() {
        let mut picker = h_flex()
            .px(px(SPACE_XL))
            .pb(px(SPACE_MD))
            .gap(px(SPACE_XS))
            .flex_wrap()
            .items_center()
            .child(
                div()
                    .type_meta()
                    .text_color(t.muted.color())
                    .child(tr(lang, StrKey::CompareQuickAdd)),
            );
        for (ix, name) in quick_add_candidates.into_iter().enumerate() {
            let add_name = name.clone();
            picker = picker.child(
                div()
                    .id(("compare-quick-add", ix))
                    .test_support()
                    .px(px(SPACE_SM))
                    .py(px(2.))
                    .rounded(px(RADIUS_CONTROL))
                    .bg(t.tile_bg.color())
                    .border_1()
                    .border_color(t.border.color())
                    .type_meta()
                    .text_color(t.ink.color())
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.add_compare_family(add_name.clone(), cx);
                    }))
                    .child(format!("+ {name}")),
            );
        }
        page = page.child(picker);
    }

    if column_data.is_empty() {
        return page
            .child(
                v_flex()
                    .flex_1()
                    .py(px(SPACE_XL))
                    .items_center()
                    .justify_center()
                    .gap(px(SPACE_SM))
                    .child(
                        div()
                            .type_title()
                            .text_color(t.ink.color())
                            .child(tr(lang, StrKey::CompareEmptyTitle)),
                    )
                    .child(
                        div()
                            .max_w(px(380.))
                            .text_center()
                            .type_body()
                            .text_color(t.muted.color())
                            .child(tr(lang, StrKey::CompareEmptyBody)),
                    ),
            )
            .into_any_element();
    }

    let mut columns = h_flex()
        .px(px(SPACE_XL))
        .pb(px(SPACE_XL))
        .gap(px(SPACE_MD))
        .items_start()
        .w_full();

    for (ix, (detail, lookup)) in column_data.into_iter().enumerate() {
        columns = columns.child(render_compare_column(
            &detail,
            ix,
            slot_height,
            lookup,
            tnum.clone(),
            lang,
            cx,
        ));
    }

    if pinned_count == 1 {
        columns = columns.child(
            v_flex()
                .flex_1()
                .min_w_0()
                .p(px(SPACE_XL))
                .gap(px(SPACE_SM))
                .items_center()
                .justify_center()
                .rounded(px(RADIUS_CARD))
                .bg(t.tile_bg.color())
                .border_1()
                .border_color(t.border.color())
                .child(
                    div()
                        .type_body()
                        .text_color(t.muted.color())
                        .child(tr(lang, StrKey::CompareNeedMoreHint)),
                ),
        );
    }

    page.child(columns).into_any_element()
}

fn resolve_compare_preview_text(shell: &AppShell, detail: &FamilyDetail) -> String {
    let custom = shell.raw_preview_text().trim();
    if !custom.is_empty() {
        return custom.to_owned();
    }
    if detail.localized_family.is_some() || detail.cjk_chars > 0 {
        DEFAULT_CJK_PREVIEW_TEXT.to_owned()
    } else {
        DEFAULT_LATIN_PREVIEW_TEXT.to_owned()
    }
}

fn render_compare_column(
    detail: &FamilyDetail,
    idx: usize,
    slot_height: f32,
    lookup: PreviewLookup,
    tnum: FontFeatures,
    lang: LanguagePref,
    cx: &mut Context<AppShell>,
) -> impl IntoElement {
    let t = cx.global::<UiTheme>().tokens;
    let hover = t.hover.color();
    let remove_family = detail.family.clone();
    let info_family = detail.family.clone();
    let act_family = detail.family.clone();

    let formats_text = detail
        .formats
        .iter()
        .map(|f| f.label())
        .collect::<Vec<_>>()
        .join(" / ");
    let scripts_text = if detail.scripts.is_empty() {
        "—".to_owned()
    } else {
        detail.scripts.join(" · ")
    };
    let features_text = if detail.opentype_features.is_empty() {
        "0".to_owned()
    } else {
        let preview = detail
            .opentype_features
            .iter()
            .take(5)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        format!("{} ({preview})", detail.opentype_features_total)
    };
    let conflict_text = fmt_conflicts_count(lang, detail.duplicate_conflicts.len());

    let header = v_flex()
        .gap(px(SPACE_XS))
        .child(
            h_flex()
                .items_start()
                .justify_between()
                .gap(px(SPACE_XS))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .w_full()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .type_title()
                                .text_color(t.ink.color())
                                .child(detail.family.clone()),
                        )
                        .when_some(detail.localized_family.clone(), |el, loc| {
                            el.child(
                                div()
                                    .w_full()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .type_meta()
                                    .text_color(t.muted.color())
                                    .child(loc),
                            )
                        }),
                )
                .child(
                    div()
                        .id(("compare-col-remove", idx))
                        .test_support()
                        .px(px(6.))
                        .py(px(2.))
                        .rounded(px(RADIUS_CONTROL))
                        .type_meta()
                        .text_color(t.muted.color())
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.remove_compare_family(remove_family.clone(), cx);
                        }))
                        .child(tr(lang, StrKey::CommonRemove)),
                ),
        )
        .child(
            h_flex()
                .flex_wrap()
                .gap(px(4.))
                .items_center()
                .child(render_license_chip(detail.license_verdict, lang, t))
                .child(if detail.is_system() {
                    div()
                        .px(px(SPACE_SM))
                        .py(px(2.))
                        .rounded(px(RADIUS_CONTROL))
                        .bg(t.tile_bg.color())
                        .border_1()
                        .border_color(t.border.color())
                        .type_meta()
                        .text_color(t.muted.color())
                        .child(tr(lang, StrKey::BadgeOsLocked))
                        .into_any_element()
                } else {
                    let active = detail.is_active();
                    div()
                        .id(("compare-col-act", idx))
                        .px(px(SPACE_SM))
                        .py(px(2.))
                        .rounded(px(RADIUS_CONTROL))
                        .bg(if active {
                            t.selection.color()
                        } else {
                            t.tile_bg.color()
                        })
                        .border_1()
                        .border_color(if active {
                            t.accent.color()
                        } else {
                            t.control_edge.color()
                        })
                        .type_meta()
                        .text_color(if active {
                            t.accent_text.color()
                        } else {
                            t.ink.color()
                        })
                        .cursor_pointer()
                        .when(!active, |el| el.hover(move |s| s.bg(hover)))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.toggle_family_activation(
                                act_family.clone(),
                                active,
                                ActivationMode::Persistent,
                                cx,
                            );
                        }))
                        .child(if active {
                            tr(lang, StrKey::BadgeActive)
                        } else {
                            tr(lang, StrKey::BadgeActivate)
                        })
                        .into_any_element()
                })
                .child(
                    div()
                        .id(("compare-col-info", idx))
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
                            this.open_detail_panel(info_family.clone(), window, cx);
                        }))
                        .child(tr(lang, StrKey::BadgeInfo)),
                ),
        );

    let meta = v_flex()
        .gap(px(SPACE_XS))
        .child(compare_meta_row(
            tr(lang, StrKey::CompareMetaFaces),
            &fmt_compare_faces_active(lang, detail.face_count, detail.active_face_count),
            t,
            tnum.clone(),
            false,
        ))
        .child(compare_meta_row(
            tr(lang, StrKey::CompareMetaTotalChars),
            &detail.total_chars.to_string(),
            t,
            tnum.clone(),
            false,
        ))
        .child(compare_meta_row(
            tr(lang, StrKey::CompareMetaCjkChars),
            &detail.cjk_chars.to_string(),
            t,
            tnum.clone(),
            false,
        ))
        .child(compare_meta_row(
            tr(lang, StrKey::DetailFormat),
            &formats_text,
            t,
            tnum.clone(),
            false,
        ))
        .child(compare_meta_row(
            tr(lang, StrKey::DetailVariable),
            if detail.has_variable {
                tr(lang, StrKey::CommonYes)
            } else {
                tr(lang, StrKey::CommonNo)
            },
            t,
            tnum.clone(),
            false,
        ))
        .child(compare_meta_row(
            tr(lang, StrKey::DetailScripts),
            &scripts_text,
            t,
            tnum.clone(),
            false,
        ))
        .child(compare_meta_row(
            "OpenType",
            &features_text,
            t,
            tnum.clone(),
            false,
        ))
        .child(compare_meta_row(
            tr(lang, StrKey::CompareMetaConflicts),
            &conflict_text,
            t,
            tnum,
            !detail.duplicate_conflicts.is_empty(),
        ));

    v_flex()
        .id(("compare-col", idx))
        .flex_1()
        .min_w_0()
        .p(px(SPACE_LG))
        .gap(px(SPACE_MD))
        .rounded(px(RADIUS_CARD))
        .bg(t.card_bg.color())
        .border_1()
        .border_color(t.border.color())
        .child(header)
        .child(div().h(px(1.)).bg(t.divider.color()))
        .child(render_preview_slot(lookup, slot_height, lang, cx))
        .child(div().h(px(1.)).bg(t.divider.color()))
        .child(meta)
}

fn compare_meta_row(
    label: &str,
    value: &str,
    t: theme::Tokens,
    tnum: FontFeatures,
    is_danger: bool,
) -> Div {
    h_flex()
        .gap(px(SPACE_SM))
        .items_baseline()
        .justify_between()
        .child(
            div()
                .flex_shrink_0()
                .type_meta()
                .text_color(t.muted.color())
                .child(label.to_owned()),
        )
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .type_meta()
                .font_features(tnum)
                .text_color(if is_danger {
                    t.danger.color()
                } else {
                    t.ink.color()
                })
                .child(value.to_owned()),
        )
}

#[cfg(test)]
mod tests {
    use super::{CompareState, CompareToggleOutcome, MAX_COMPARE_FAMILIES};

    #[test]
    fn compare_state_enforces_four_family_limit_and_case_insensitive_toggle() {
        let mut state = CompareState::default();
        for name in ["Alpha", "Beta", "Gamma", "Delta"] {
            assert_eq!(
                state.toggle_family(name.into()),
                CompareToggleOutcome::Added
            );
        }
        assert_eq!(state.count(), MAX_COMPARE_FAMILIES);
        assert!(state.contains("beta"));

        // 5th family is rejected cleanly without mutating the list.
        assert_eq!(
            state.toggle_family("Epsilon".into()),
            CompareToggleOutcome::LimitReached
        );
        assert_eq!(state.count(), 4);

        // Toggling an existing family removes it (case-insensitive) and frees a slot.
        assert_eq!(
            state.toggle_family("BETA".into()),
            CompareToggleOutcome::Removed
        );
        assert_eq!(state.count(), 3);
        assert!(!state.contains("Beta"));

        assert_eq!(
            state.add_family("Epsilon".into()),
            CompareToggleOutcome::Added
        );
        assert_eq!(state.count(), 4);
    }
}
