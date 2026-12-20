//! Sticky right-hand contextual companion panels and `< 1280 px` compact summary strips
//! (`DESIGN.md` `style:native-glass`, `SettingsCategory`).
//!
//! Every panel uses a single-layer `card_bg` + `1 px` `border` container with zero nested
//! cards, zero outer shadows, tabular numerals (`tnum`) on counters, and `t.card_section_rule()`
//! for Dark Opaque section legibility.

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::i18n::{StrKey, accent_preset_label, theme_mode_label, tr};
use crate::shell::AppShell;
use crate::theme::{
    self, RADIUS_CARD, RADIUS_CONTROL, SELECTION_PILL, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XS,
    Tokens, TypeScale, UiTheme,
};
use crate::views::settings::index::{
    SettingsCategory, backdrop_override_reason_for, resolve_appearance_preview_specimen,
};

/// Whether a category renders a sticky companion panel (`>= 1280 px`) or top compact strip (`< 1280 px`).
pub const fn has_companion_panel(category: SettingsCategory) -> bool {
    matches!(category, SettingsCategory::Appearance)
}

pub fn render_companion_panel(
    category: SettingsCategory,
    shell: &AppShell,
    cx: &mut Context<AppShell>,
) -> Option<AnyElement> {
    match category {
        SettingsCategory::Appearance => Some(render_appearance_companion_panel(shell, cx)),
        _ => None,
    }
}

pub fn render_compact_summary_strip(
    category: SettingsCategory,
    shell: &AppShell,
    cx: &mut Context<AppShell>,
) -> Option<AnyElement> {
    match category {
        SettingsCategory::Appearance => Some(render_appearance_compact_strip(shell, cx)),
        _ => None,
    }
}

fn companion_card(id: &'static str, t: Tokens) -> Stateful<Div> {
    div()
        .id(id)
        .w_full()
        .p(px(SPACE_LG))
        .rounded(px(RADIUS_CARD))
        .bg(t.card_bg.color())
        .border_1()
        .border_color(t.border.color())
        .shadow_none()
}

fn section_rule(t: Tokens) -> Div {
    div().w_full().h(px(1.)).bg(t.card_section_rule().color())
}

fn render_appearance_companion_panel(shell: &AppShell, cx: &mut Context<AppShell>) -> AnyElement {
    let ui = cx.global::<UiTheme>();
    let t = ui.tokens;
    let lang = shell.language();
    let appearance = &ui.appearance;
    let active_material = ui.material;
    let override_reason = backdrop_override_reason_for(&ui.facts, appearance, lang);
    let swatch = theme::accent_swatch(appearance.accent_preset, t.mode);
    let nav_sel = t.settings_nav_selected();
    let specimen = resolve_appearance_preview_specimen(
        &shell.settings_state.default_preview_text_draft,
        shell.settings_state.default_preview_size_draft,
        lang,
    );
    let ui_font_text = match ui.typography.ui_font_missing.as_deref() {
        Some(missing) => format!("{missing} → {}", ui.typography.ui_font),
        None => ui.typography.ui_font.to_string(),
    };
    let code_font_text = match ui.typography.code_font_missing.as_deref() {
        Some(missing) => format!("{missing} → {}", ui.typography.code_font),
        None => ui.typography.code_font.to_string(),
    };

    companion_card("settings-companion-appearance", t)
        .child(
            v_flex()
                .w_full()
                .gap(px(SPACE_MD))
                .child(
                    v_flex()
                        .w_full()
                        .gap(px(SPACE_XS))
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap(px(SPACE_SM))
                                .child(
                                    div()
                                        .type_title()
                                        .text_color(t.ink.color())
                                        .child(tr(lang, StrKey::SettingsCompanionLivePreview)),
                                )
                                .child(
                                    h_flex()
                                        .flex_shrink_0()
                                        .items_center()
                                        .gap(px(SPACE_XS))
                                        .child(
                                            div()
                                                .w(px(10.))
                                                .h(px(10.))
                                                .rounded_full()
                                                .bg(swatch.color()),
                                        )
                                        .child(
                                            div().type_meta().text_color(t.muted.color()).child(
                                                accent_preset_label(lang, appearance.accent_preset),
                                            ),
                                        ),
                                ),
                        )
                        .child(
                            h_flex()
                                .flex_wrap()
                                .gap(px(SPACE_SM))
                                .items_center()
                                .type_meta()
                                .text_color(t.muted.color())
                                .child(theme_mode_label(lang, appearance.theme))
                                .child(active_material.label_for(lang))
                                .child(
                                    div()
                                        .font_features(theme::tnum_features())
                                        .child(format!("{}%", appearance.ui_scale.percent())),
                                ),
                        )
                        .when_some(override_reason, |el, reason| {
                            let warn = t.warning();
                            el.child(
                                div()
                                    .pt(px(SPACE_XS))
                                    .type_meta()
                                    .text_color(warn.fg.color())
                                    .child(reason),
                            )
                        }),
                )
                .child(section_rule(t))
                .child(
                    v_flex()
                        .w_full()
                        .gap(px(SPACE_SM))
                        .child(
                            div()
                                .type_meta()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.muted.color())
                                .child(tr(lang, StrKey::SettingsCompanionControlsSample)),
                        )
                        .child(
                            h_flex()
                                .w_full()
                                .flex_wrap()
                                .items_center()
                                .gap(px(SPACE_SM))
                                .child(
                                    div()
                                        .h(px(26.))
                                        .px(px(SPACE_MD))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(RADIUS_CONTROL))
                                        .bg(t.accent.color())
                                        .type_meta()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.on_accent.color())
                                        .child(tr(lang, StrKey::SettingsCompanionPrimaryBtnSample)),
                                )
                                .child(
                                    div()
                                        .w(px(36.))
                                        .h(px(18.))
                                        .px(px(3.))
                                        .flex()
                                        .items_center()
                                        .justify_end()
                                        .rounded_full()
                                        .bg(t.accent.color())
                                        .child(
                                            div()
                                                .w(px(12.))
                                                .h(px(12.))
                                                .rounded_full()
                                                .bg(t.on_accent.color()),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .relative()
                                        .h(px(26.))
                                        .px(px(SPACE_SM))
                                        .pl(px(SPACE_MD))
                                        .items_center()
                                        .rounded(px(RADIUS_CONTROL))
                                        .bg(nav_sel.bg.color())
                                        .type_meta()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(nav_sel.fg.color())
                                        .child(
                                            div()
                                                .absolute()
                                                .left_0()
                                                .top(px(6.))
                                                .bottom(px(6.))
                                                .w(px(SELECTION_PILL))
                                                .rounded_full()
                                                .bg(nav_sel.pill.color()),
                                        )
                                        .child(tr(lang, StrKey::SettingsCompanionActiveNavSample)),
                                ),
                        ),
                )
                .child(section_rule(t))
                .child(
                    v_flex()
                        .w_full()
                        .gap(px(SPACE_XS))
                        .child(
                            div()
                                .type_title()
                                .text_color(t.ink.color())
                                .child(tr(lang, StrKey::SettingsTypographyPreviewSampleTitle)),
                        )
                        .child(
                            div()
                                .type_body()
                                .text_color(t.ink.color())
                                .child(tr(lang, StrKey::SettingsTypographyPreviewSampleBody)),
                        )
                        .child(
                            div()
                                .type_meta()
                                .font_features(theme::tnum_features())
                                .text_color(t.muted.color())
                                .child(format!("UI: {ui_font_text}")),
                        )
                        .child(
                            div()
                                .type_code()
                                .text_color(t.muted.color())
                                .child(format!("Mono: {code_font_text} · 0123456789")),
                        ),
                )
                .child(section_rule(t))
                .child(
                    v_flex()
                        .w_full()
                        .gap(px(SPACE_XS))
                        .child(
                            h_flex()
                                .w_full()
                                .flex_wrap()
                                .items_center()
                                .justify_between()
                                .gap(px(SPACE_XS))
                                .child(
                                    div()
                                        .type_meta()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.muted.color())
                                        .child(tr(lang, StrKey::SettingsCompanionPreviewLabel)),
                                )
                                .child(
                                    div()
                                        .type_meta()
                                        .font_features(theme::tnum_features())
                                        .text_color(t.muted.color())
                                        .child(if specimen.is_auto {
                                            format!(
                                                "{} · {} px",
                                                tr(lang, StrKey::SettingsCompanionPreviewAutoBadge),
                                                specimen.size_px
                                            )
                                        } else {
                                            format!("{} px", specimen.size_px)
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .pt(px(SPACE_XS))
                                .type_preview_specimen(specimen.size_px)
                                .text_color(t.ink.color())
                                .child(specimen.text),
                        ),
                ),
        )
        .into_any_element()
}

fn render_appearance_compact_strip(shell: &AppShell, cx: &mut Context<AppShell>) -> AnyElement {
    let ui = cx.global::<UiTheme>();
    let t = ui.tokens;
    let lang = shell.language();
    let appearance = &ui.appearance;
    let active_material = ui.material;
    let overridden = backdrop_override_reason_for(&ui.facts, appearance, lang).is_some();
    let swatch = theme::accent_swatch(appearance.accent_preset, t.mode);
    let mat_text = if overridden {
        format!(
            "{} ({})",
            active_material.label_for(lang),
            tr(lang, StrKey::SettingsCompanionFallbackTag)
        )
    } else {
        active_material.label_for(lang).to_owned()
    };

    div()
        .id("settings-compact-strip-appearance")
        .w_full()
        .flex_shrink_0()
        .px(px(SPACE_MD))
        .py(px(SPACE_SM))
        .rounded(px(RADIUS_CARD))
        .bg(t.card_bg.color())
        .border_1()
        .border_color(t.border.color())
        .shadow_none()
        .child(
            h_flex()
                .w_full()
                .flex_wrap()
                .items_center()
                .gap(px(SPACE_MD))
                .child(
                    div()
                        .type_meta()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.ink.color())
                        .child(theme_mode_label(lang, appearance.theme)),
                )
                .child(
                    div()
                        .type_meta()
                        .text_color(if overridden {
                            t.warning().fg.color()
                        } else {
                            t.muted.color()
                        })
                        .child(mat_text),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(SPACE_XS))
                        .child(div().w(px(8.)).h(px(8.)).rounded_full().bg(swatch.color()))
                        .child(
                            div()
                                .type_meta()
                                .text_color(t.ink.color())
                                .child(accent_preset_label(lang, appearance.accent_preset)),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .type_meta()
                        .font_features(theme::tnum_features())
                        .text_color(t.muted.color())
                        .child(format!("{}%", appearance.ui_scale.percent())),
                ),
        )
        .into_any_element()
}
