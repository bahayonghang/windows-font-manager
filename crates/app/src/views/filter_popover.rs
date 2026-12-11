//! Shadow-free opaque Filter & Sort popovers built on [`crate::overlays::AnchoredPopover`].
//!
//! Uses only tokens from `crate::theme` (`opaque()` fills, 1 px borders, `.shadow_none()`,
//! `TypeScale`, and `NORMAL`/`SEMIBOLD` weights) so Mica never halos.

use font_core::db::FamilyFilter;
use font_core::model::{FontFormat, LanguagePref};
use font_core::query::{FamilyScope, LicenseCoverage, LicenseFilter, SortOrder};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::i18n::{StrKey, fmt_license_coverage, license_filter_label, sort_label, tr};
use crate::overlays::AnchoredPopover;
use crate::shell::AppShell;
use crate::theme::{
    self, RADIUS_CONTROL, SPACE_MD, SPACE_SM, SPACE_XS, Tokens, TypeScale, UiTheme,
};

const FORMAT_OPTIONS: [FontFormat; 5] = [
    FontFormat::Ttf,
    FontFormat::Otf,
    FontFormat::Ttc,
    FontFormat::Otc,
    FontFormat::Woff,
];

const SCRIPT_OPTIONS: [&str; 9] = [
    "Latin", "Han", "CJK", "Hiragana", "Katakana", "Hangul", "Cyrillic", "Greek", "Arabic",
];

/// Interactive multi-dimensional filter and sort state owned by [`AppShell`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FilterState {
    pub format: Option<FontFormat>,
    pub variable_only: bool,
    pub contains_chars: String,
    pub script: Option<String>,
    pub opentype_feature: String,
    pub license: Option<LicenseFilter>,
    pub sort: SortOrder,
}

impl FilterState {
    pub fn active_filter_count(&self) -> usize {
        usize::from(self.format.is_some())
            + usize::from(self.variable_only)
            + usize::from(self.contains_chars.chars().any(|c| !c.is_whitespace()))
            + usize::from(self.script.is_some())
            + usize::from(!self.opentype_feature.trim().is_empty())
            + usize::from(self.license.is_some())
    }

    pub fn has_active_filters(&self) -> bool {
        self.active_filter_count() > 0
    }

    pub fn clear_filters(&mut self) {
        self.format = None;
        self.variable_only = false;
        self.contains_chars.clear();
        self.script = None;
        self.opentype_feature.clear();
        self.license = None;
    }

    pub fn to_family_filter(&self, scope: FamilyScope, search: &str) -> FamilyFilter {
        FamilyFilter {
            scope,
            search: (!search.trim().is_empty()).then(|| search.trim().to_owned()),
            format: self.format,
            variable_only: self.variable_only,
            contains_chars: self
                .contains_chars
                .chars()
                .any(|c| !c.is_whitespace())
                .then(|| self.contains_chars.clone()),
            script: self.script.clone(),
            opentype_feature: (!self.opentype_feature.trim().is_empty())
                .then(|| self.opentype_feature.trim().to_owned()),
            license: self.license,
            sort: self.sort,
        }
    }
}

fn chip_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    solid: Tokens,
) -> Stateful<Div> {
    let hover = solid.hover.color();
    div()
        .id(id)
        .h(px(26.))
        .px(px(SPACE_SM))
        .flex()
        .items_center()
        .rounded(px(RADIUS_CONTROL))
        .border_1()
        .border_color(if selected {
            solid.accent.color()
        } else {
            solid.border.color()
        })
        .bg(if selected {
            solid.selection.color()
        } else {
            solid.tile_bg.color()
        })
        .shadow_none()
        .type_meta()
        .text_color(if selected {
            solid.accent_text.color()
        } else {
            solid.ink.color()
        })
        .cursor_pointer()
        .when(!selected, |el| el.hover(move |s| s.bg(hover)))
        .child(label.into())
}

fn section_heading(label: &'static str, solid: Tokens) -> Div {
    div()
        .type_meta()
        .text_color(solid.muted.color())
        .child(label)
}

/// Render the multi-dimensional Filter popover anchored to the toolbar's Filter button.
#[allow(clippy::too_many_arguments)]
pub fn render_filter_popover(
    anchor: Point<Pixels>,
    focus_handle: FocusHandle,
    return_focus: FocusHandle,
    filter: &FilterState,
    coverage: LicenseCoverage,
    contains_chars_input: &Entity<InputState>,
    opentype_feature_input: &Entity<InputState>,
    lang: LanguagePref,
    cx: &mut Context<AppShell>,
) -> impl IntoElement + use<> {
    let solid = cx.global::<UiTheme>().tokens.opaque();
    let hover = solid.hover.color();
    let has_active = filter.has_active_filters();
    let weak_shell = cx.entity().downgrade();

    // Format chips
    let mut format_row = h_flex().flex_wrap().gap(px(SPACE_XS));
    for (idx, fmt) in FORMAT_OPTIONS.into_iter().enumerate() {
        let selected = filter.format == Some(fmt);
        format_row = format_row.child(
            chip_button(("filter-fmt", idx), fmt.label(), selected, solid).on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    this.toggle_format_filter(fmt, cx);
                },
            )),
        );
    }

    // Variable toggle chip
    let var_chip = chip_button(
        "filter-variable",
        if filter.variable_only {
            tr(lang, StrKey::FilterVariableOnlyChecked)
        } else {
            tr(lang, StrKey::FilterVariableOnly)
        },
        filter.variable_only,
        solid,
    )
    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
        this.toggle_variable_filter(cx);
    }));

    // Script chips
    let mut script_row = h_flex().flex_wrap().gap(px(SPACE_XS));
    for (idx, script) in SCRIPT_OPTIONS.into_iter().enumerate() {
        let selected = filter
            .script
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case(script));
        script_row = script_row.child(
            chip_button(("filter-script", idx), script, selected, solid).on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    this.toggle_script_filter(script, cx);
                },
            )),
        );
    }

    // License chips (including aggregate Free)
    let mut license_row = h_flex().flex_wrap().gap(px(SPACE_XS));
    for (idx, lic) in LicenseFilter::ALL.into_iter().enumerate() {
        let selected = filter.license == Some(lic);
        license_row = license_row.child(
            chip_button(
                ("filter-license", idx),
                license_filter_label(lang, lic),
                selected,
                solid,
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.toggle_license_filter(lic, cx);
            })),
        );
    }

    let header = h_flex()
        .items_center()
        .justify_between()
        .child(
            div()
                .type_title()
                .text_color(solid.ink.color())
                .child(tr(lang, StrKey::FilterTitle)),
        )
        .child(
            div()
                .id("filter-clear-all")
                .px(px(SPACE_SM))
                .py(px(SPACE_XS))
                .rounded(px(RADIUS_CONTROL))
                .type_meta()
                .text_color(if has_active {
                    solid.accent_text.color()
                } else {
                    solid.muted.color()
                })
                .when(has_active, |el| {
                    el.cursor_pointer()
                        .hover(move |s| s.bg(hover))
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.clear_all_filters(window, cx);
                        }))
                })
                .child(tr(lang, StrKey::FilterClearAll)),
        );

    let coverage_summary = h_flex()
        .items_center()
        .justify_between()
        .pt(px(SPACE_SM))
        .border_t_1()
        .border_color(solid.divider.color())
        .child(
            div()
                .type_meta()
                .font_features(theme::tnum_features())
                .text_color(solid.muted.color())
                .child(fmt_license_coverage(
                    lang,
                    coverage.classified,
                    coverage.faces,
                    coverage.unclassified,
                )),
        );

    let body = v_flex()
        .gap(px(SPACE_MD))
        .child(header)
        .child(
            v_flex()
                .gap(px(SPACE_XS))
                .child(section_heading(tr(lang, StrKey::FilterFormat), solid))
                .child(format_row),
        )
        .child(
            v_flex()
                .gap(px(SPACE_XS))
                .child(section_heading(
                    tr(lang, StrKey::FilterFaceAttributes),
                    solid,
                ))
                .child(h_flex().child(var_chip)),
        )
        .child(
            v_flex()
                .gap(px(SPACE_XS))
                .child(section_heading(
                    tr(lang, StrKey::FilterContainsChars),
                    solid,
                ))
                .child(Input::new(contains_chars_input).cleanable(true)),
        )
        .child(
            v_flex()
                .gap(px(SPACE_XS))
                .child(section_heading(tr(lang, StrKey::FilterScript), solid))
                .child(script_row),
        )
        .child(
            v_flex()
                .gap(px(SPACE_XS))
                .child(section_heading(tr(lang, StrKey::FilterOpenType), solid))
                .child(Input::new(opentype_feature_input).cleanable(true)),
        )
        .child(
            v_flex()
                .gap(px(SPACE_XS))
                .child(section_heading(tr(lang, StrKey::FilterLicense), solid))
                .child(license_row),
        )
        .child(coverage_summary);

    AnchoredPopover::new("filter-popover", anchor, focus_handle)
        .anchor_corner(Anchor::TopRight)
        .width(px(380.))
        .return_focus(Some(return_focus))
        .on_dismiss(move |_, cx| {
            let _ = weak_shell.update(cx, |this, cx| {
                this.close_popovers(cx);
            });
        })
        .child(body)
}

/// Render the shadow-free self-drawn Sort selector popover anchored to the toolbar's Sort button.
pub fn render_sort_popover(
    anchor: Point<Pixels>,
    focus_handle: FocusHandle,
    return_focus: FocusHandle,
    current: SortOrder,
    lang: LanguagePref,
    cx: &mut Context<AppShell>,
) -> impl IntoElement + use<> {
    let solid = cx.global::<UiTheme>().tokens.opaque();
    let hover = solid.hover.color();
    let weak_shell = cx.entity().downgrade();

    let mut list = v_flex().gap(px(2.));
    for (idx, order) in SortOrder::ALL.into_iter().enumerate() {
        let selected = current == order;
        list = list.child(
            h_flex()
                .id(("sort-opt", idx))
                .h(px(30.))
                .px(px(SPACE_SM))
                .items_center()
                .justify_between()
                .rounded(px(RADIUS_CONTROL))
                .shadow_none()
                .when(selected, |el| el.bg(solid.selection.color()))
                .when(!selected, |el| el.hover(move |s| s.bg(hover)))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.set_sort_order(order, cx);
                }))
                .child(
                    div()
                        .type_body()
                        .text_color(if selected {
                            solid.accent_text.color()
                        } else {
                            solid.ink.color()
                        })
                        .child(sort_label(lang, order)),
                )
                .when(selected, |el| {
                    el.child(
                        div()
                            .type_meta()
                            .text_color(solid.accent_text.color())
                            .child("✓"),
                    )
                }),
        );
    }

    AnchoredPopover::new("sort-popover", anchor, focus_handle)
        .anchor_corner(Anchor::TopRight)
        .width(px(164.))
        .return_focus(Some(return_focus))
        .on_dismiss(move |_, cx| {
            let _ = weak_shell.update(cx, |this, cx| {
                this.close_popovers(cx);
            });
        })
        .child(list)
}
