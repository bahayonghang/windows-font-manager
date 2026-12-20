//! Sticky right-hand contextual companion panels and `< 1280 px` compact summary strips
//! (`DESIGN.md` `style:native-glass`, `SettingsCategory`).
//!
//! Every panel uses a single-layer `card_bg` + `1 px` `border` container with zero nested
//! cards, zero outer shadows, tabular numerals (`tnum`) on counters, and `t.card_section_rule()`
//! for Dark Opaque section legibility.

use font_core::model::{Config, LanguagePref};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::i18n::{
    StrKey, accent_preset_label, fmt_settings_audit_count, fmt_settings_companion_preview_size,
    fmt_settings_companion_repair_applied, fmt_settings_companion_repair_pending,
    fmt_settings_http_running, theme_mode_label, tr,
};
use crate::icons::{AppIcon, render_icon};
use crate::overlays;
use crate::shell::AppShell;
use crate::theme::{
    self, RADIUS_CARD, RADIUS_CONTROL, SELECTION_PILL, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XS,
    Tokens, TypeScale, UiTheme,
};
use crate::views::settings::index::{
    GlobalAuditTotalState, LibrariesTelemetrySummary, RegistryRepairAttemptState, SettingsCategory,
    backdrop_override_reason_for, configured_agent_client_count,
    resolve_appearance_preview_specimen,
};
use crate::views::settings::sections::language_label;
use crate::views::settings::{open_folder_in_explorer, refresh_audit_log};

/// Whether a category renders a sticky companion panel (`>= 1280 px`) or top compact strip (`< 1280 px`).
pub const fn has_companion_panel(_category: SettingsCategory) -> bool {
    true
}

pub fn render_companion_panel(
    category: SettingsCategory,
    shell: &AppShell,
    cx: &mut Context<AppShell>,
) -> Option<AnyElement> {
    match category {
        SettingsCategory::Appearance => Some(render_appearance_companion_panel(shell, cx)),
        SettingsCategory::Libraries => Some(render_libraries_companion_panel(shell, cx)),
        SettingsCategory::Agent => Some(render_agent_companion_panel(shell, cx)),
        SettingsCategory::System => Some(render_system_companion_panel(shell, cx)),
    }
}

pub fn render_compact_summary_strip(
    category: SettingsCategory,
    shell: &AppShell,
    cx: &mut Context<AppShell>,
) -> Option<AnyElement> {
    match category {
        SettingsCategory::Appearance => Some(render_appearance_compact_strip(shell, cx)),
        SettingsCategory::Libraries => Some(render_libraries_compact_strip(shell, cx)),
        SettingsCategory::Agent => Some(render_agent_compact_strip(shell, cx)),
        SettingsCategory::System => Some(render_system_compact_strip(shell, cx)),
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

fn compact_strip_shell(id: &'static str, t: Tokens) -> Stateful<Div> {
    div()
        .id(id)
        .w_full()
        .flex_shrink_0()
        .px(px(SPACE_MD))
        .py(px(SPACE_SM))
        .rounded(px(RADIUS_CARD))
        .bg(t.card_bg.color())
        .border_1()
        .border_color(t.border.color())
        .shadow_none()
}

fn section_rule(t: Tokens) -> Div {
    div().w_full().h(px(1.)).bg(t.card_section_rule().color())
}

fn companion_kv_row(
    label: impl Into<SharedString>,
    value: impl Into<SharedString>,
    value_color: Hsla,
    tnum: bool,
    t: Tokens,
) -> Div {
    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap(px(SPACE_SM))
        .child(
            div()
                .flex_shrink_0()
                .type_meta()
                .text_color(t.muted.color())
                .child(label.into()),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .type_meta()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(value_color)
                .when(tnum, |el| el.font_features(theme::tnum_features()))
                .child(value.into()),
        )
}

fn companion_action_button(
    id: &'static str,
    icon: AppIcon,
    label: &'static str,
    t: Tokens,
    on_click: impl Fn(&mut AppShell, &ClickEvent, &mut Window, &mut Context<AppShell>) + 'static,
    cx: &mut Context<AppShell>,
) -> Stateful<Div> {
    h_flex()
        .id(id)
        .w_full()
        .h(px(30.))
        .px(px(SPACE_MD))
        .items_center()
        .justify_center()
        .gap(px(SPACE_XS))
        .rounded(px(RADIUS_CONTROL))
        .bg(t.tile_bg.color())
        .border_1()
        .border_color(t.control_edge.color())
        .shadow_none()
        .cursor_pointer()
        .hover(move |s| s.bg(t.hover.color()))
        .active(move |s| s.bg(t.pressed.color()))
        .type_meta()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(t.ink.color())
        .child(render_icon(icon, 14.0, t.ink.color()))
        .child(label)
        .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
            cx.stop_propagation();
            on_click(this, ev, window, cx);
        }))
}

fn active_library_summary(
    shell: &AppShell,
    lang: LanguagePref,
) -> (LibrariesTelemetrySummary, std::path::PathBuf) {
    let libraries = &shell.trash_state.libraries;
    let active_id = shell.trash_state.active_library_id.as_deref();
    let active_name = libraries
        .iter()
        .find(|lib| active_id == Some(lib.id.as_str()) || lib.active)
        .or_else(|| libraries.first())
        .map(|lib| lib.name.clone())
        .unwrap_or_else(|| tr(lang, StrKey::SettingsCompanionDefaultLibrary).to_owned());
    let (data_root_path, is_portable) = shell
        .service_arc()
        .map(|svc| {
            (
                svc.data_root().root().to_path_buf(),
                svc.data_root().is_portable(),
            )
        })
        .unwrap_or_else(|| (std::path::PathBuf::from("."), false));
    let summary = LibrariesTelemetrySummary::from_status(
        shell.status_summary(),
        active_name,
        libraries.len(),
        is_portable,
    );
    (summary, data_root_path)
}

fn on_off_label(enabled: bool, lang: LanguagePref) -> &'static str {
    if enabled {
        tr(lang, StrKey::CommonOn)
    } else {
        tr(lang, StrKey::CommonOff)
    }
}

fn on_off_color(enabled: bool, t: Tokens) -> Hsla {
    if enabled {
        t.ink.color()
    } else {
        t.muted.color()
    }
}

fn audit_total_display(
    state: &GlobalAuditTotalState,
    lang: LanguagePref,
    t: Tokens,
) -> (SharedString, Hsla) {
    match state {
        GlobalAuditTotalState::Loading => (
            tr(lang, StrKey::SettingsCompanionAuditLoading).into(),
            t.muted.color(),
        ),
        GlobalAuditTotalState::Failed(_) => (
            tr(lang, StrKey::SettingsCompanionAuditFailed).into(),
            t.danger.color(),
        ),
        GlobalAuditTotalState::Ready(total) => {
            (fmt_settings_audit_count(lang, *total).into(), t.ink.color())
        }
    }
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
                                        .child({
                                            let size_label = fmt_settings_companion_preview_size(
                                                lang,
                                                specimen.size_px,
                                                theme::clamp_specimen_display_px(specimen.size_px),
                                            );
                                            if specimen.is_auto {
                                                format!(
                                                    "{} · {size_label}",
                                                    tr(
                                                        lang,
                                                        StrKey::SettingsCompanionPreviewAutoBadge
                                                    )
                                                )
                                            } else {
                                                size_label
                                            }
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
    let override_reason = backdrop_override_reason_for(&ui.facts, appearance, lang);
    let overridden = override_reason.is_some();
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

    compact_strip_shell("settings-compact-strip-appearance", t)
        .child(
            v_flex()
                .w_full()
                .gap(px(SPACE_XS))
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
                .when_some(override_reason, |el, reason| {
                    el.child(
                        div()
                            .w_full()
                            .min_w_0()
                            .type_meta()
                            .text_color(t.warning().fg.color())
                            .child(reason),
                    )
                }),
        )
        .into_any_element()
}

fn render_libraries_companion_panel(shell: &AppShell, cx: &mut Context<AppShell>) -> AnyElement {
    let t = cx.global::<UiTheme>().tokens;
    let lang = shell.language();
    let (summary, data_root_path) = active_library_summary(shell, lang);
    let mode_label = if summary.is_portable {
        tr(lang, StrKey::SettingsModePortable)
    } else {
        tr(lang, StrKey::SettingsModeStandard)
    };
    let lib_tip: SharedString = summary.active_library_name.clone().into();

    let (repair_label, repair_color, repair_detail): (SharedString, Hsla, Option<SharedString>) =
        match &shell.settings_state.repair_attempt {
            RegistryRepairAttemptState::Idle => (
                tr(lang, StrKey::SettingsCompanionRepairIdle).into(),
                t.muted.color(),
                None,
            ),
            RegistryRepairAttemptState::Running { dry_run: true } => (
                tr(lang, StrKey::SettingsCompanionRepairRunningDry).into(),
                t.info().fg.color(),
                None,
            ),
            RegistryRepairAttemptState::Running { dry_run: false } => (
                tr(lang, StrKey::SettingsCompanionRepairRunningApply).into(),
                t.info().fg.color(),
                None,
            ),
            RegistryRepairAttemptState::Succeeded(report) => {
                if report.dry_run && report.actions.is_empty() {
                    (
                        tr(lang, StrKey::SettingsRepairCleanTitle).into(),
                        t.success().fg.color(),
                        None,
                    )
                } else if report.dry_run {
                    (
                        fmt_settings_companion_repair_pending(lang, report.actions.len()).into(),
                        t.warning().fg.color(),
                        None,
                    )
                } else {
                    (
                        fmt_settings_companion_repair_applied(lang, report.applied_count).into(),
                        t.success().fg.color(),
                        None,
                    )
                }
            }
            RegistryRepairAttemptState::Failed { dry_run, error } => {
                let prefix = if *dry_run {
                    tr(lang, StrKey::SettingsCompanionRepairScanFailed)
                } else {
                    tr(lang, StrKey::SettingsCompanionRepairApplyFailed)
                };
                (
                    format!(
                        "{prefix} · {}",
                        tr(lang, StrKey::SettingsCompanionRepairFailed)
                    )
                    .into(),
                    t.danger.color(),
                    Some(error.clone().into()),
                )
            }
        };

    let open_path = data_root_path.clone();
    companion_card("settings-companion-libraries", t)
        .child(
            v_flex()
                .w_full()
                .gap(px(SPACE_MD))
                .child(
                    div()
                        .type_title()
                        .text_color(t.ink.color())
                        .child(tr(lang, StrKey::SettingsCompanionLibrariesTitle)),
                )
                .child(section_rule(t))
                .child(
                    v_flex()
                        .w_full()
                        .gap(px(SPACE_SM))
                        .child(
                            h_flex()
                                .id("settings-companion-active-lib")
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap(px(SPACE_SM))
                                .tooltip(move |_, cx| {
                                    overlays::flat_tooltip_view(lib_tip.clone(), cx)
                                })
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .type_meta()
                                        .text_color(t.muted.color())
                                        .child(tr(lang, StrKey::SettingsCompanionActiveLibrary)),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .type_meta()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.ink.color())
                                        .child(summary.active_library_name.clone()),
                                ),
                        )
                        .child(companion_kv_row(
                            tr(lang, StrKey::SettingsCompanionLibraryCount),
                            summary.library_count.to_string(),
                            t.ink.color(),
                            true,
                            t,
                        ))
                        .child(companion_kv_row(
                            tr(lang, StrKey::SettingsCompanionTotalFamilies),
                            summary.total_families.to_string(),
                            t.ink.color(),
                            true,
                            t,
                        ))
                        .child(companion_kv_row(
                            tr(lang, StrKey::SettingsCompanionTotalFaces),
                            summary.total_faces.to_string(),
                            t.ink.color(),
                            true,
                            t,
                        ))
                        .child(companion_kv_row(
                            tr(lang, StrKey::SettingsCompanionActiveFamilies),
                            summary.active_families.to_string(),
                            t.ink.color(),
                            true,
                            t,
                        ))
                        .child(companion_kv_row(
                            tr(lang, StrKey::SettingsCompanionDataMode),
                            mode_label,
                            if summary.is_portable {
                                t.info().fg.color()
                            } else {
                                t.ink.color()
                            },
                            false,
                            t,
                        )),
                )
                .child(section_rule(t))
                .child(
                    v_flex()
                        .w_full()
                        .gap(px(SPACE_XS))
                        .child(
                            div()
                                .type_meta()
                                .text_color(t.muted.color())
                                .child(tr(lang, StrKey::SettingsCompanionRepairAttempt)),
                        )
                        .child(
                            div()
                                .type_meta()
                                .font_weight(FontWeight::SEMIBOLD)
                                .font_features(theme::tnum_features())
                                .text_color(repair_color)
                                .child(repair_label),
                        )
                        .when_some(repair_detail, |el, detail| {
                            el.child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .type_meta()
                                    .text_color(t.danger.color())
                                    .child(detail),
                            )
                        }),
                )
                .child(section_rule(t))
                .child(companion_action_button(
                    "settings-companion-open-data-dir",
                    AppIcon::FolderOpen,
                    tr(lang, StrKey::SettingsOpenDataRoot),
                    t,
                    move |this, _, _, cx| open_folder_in_explorer(this, &open_path, cx),
                    cx,
                )),
        )
        .into_any_element()
}

fn render_libraries_compact_strip(shell: &AppShell, cx: &mut Context<AppShell>) -> AnyElement {
    let t = cx.global::<UiTheme>().tokens;
    let lang = shell.language();
    let (summary, _) = active_library_summary(shell, lang);
    let mode_label = if summary.is_portable {
        tr(lang, StrKey::SettingsModePortable)
    } else {
        tr(lang, StrKey::SettingsModeStandard)
    };
    let lib_tip: SharedString = summary.active_library_name.clone().into();
    let families_ratio = format!("{}/{}", summary.active_families, summary.total_families);

    compact_strip_shell("settings-compact-strip-libraries", t)
        .child(
            h_flex()
                .w_full()
                .flex_wrap()
                .items_center()
                .gap(px(SPACE_MD))
                .child(
                    div()
                        .id("settings-compact-strip-lib-name")
                        .max_w(px(160.))
                        .min_w_0()
                        .truncate()
                        .type_meta()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.ink.color())
                        .tooltip(move |_, cx| overlays::flat_tooltip_view(lib_tip.clone(), cx))
                        .child(summary.active_library_name),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(SPACE_XS))
                        .type_meta()
                        .child(
                            div()
                                .text_color(t.muted.color())
                                .child(tr(lang, StrKey::SettingsCompanionActiveFamilies)),
                        )
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .font_features(theme::tnum_features())
                                .text_color(t.ink.color())
                                .child(families_ratio),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .type_meta()
                        .text_color(if summary.is_portable {
                            t.info().fg.color()
                        } else {
                            t.muted.color()
                        })
                        .child(mode_label),
                ),
        )
        .into_any_element()
}

fn render_agent_companion_panel(shell: &AppShell, cx: &mut Context<AppShell>) -> AnyElement {
    let t = cx.global::<UiTheme>().tokens;
    let lang = shell.language();
    let cfg = shell
        .service_arc()
        .map(|svc| svc.config())
        .unwrap_or_else(|| Config::default_for_library_dir("Library".into()));
    let policy = &cfg.agent_policy;
    let running_port = shell.http_running_port();
    let (http_text, http_color): (SharedString, Hsla) = if let Some(port) = running_port {
        (
            fmt_settings_http_running(lang, port).into(),
            t.success().fg.color(),
        )
    } else {
        (
            tr(lang, StrKey::SettingsHttpStopped).into(),
            t.muted.color(),
        )
    };
    let configured_clients = configured_agent_client_count(policy);
    let (audit_text, audit_color) =
        audit_total_display(&shell.settings_state.audit_global_total, lang, t);

    companion_card("settings-companion-agent", t)
        .child(
            v_flex()
                .w_full()
                .gap(px(SPACE_MD))
                .child(
                    div()
                        .type_title()
                        .text_color(t.ink.color())
                        .child(tr(lang, StrKey::SettingsCompanionAgentTitle)),
                )
                .child(section_rule(t))
                .child(
                    v_flex()
                        .w_full()
                        .gap(px(SPACE_SM))
                        .child(companion_kv_row(
                            tr(lang, StrKey::SettingsCompanionHttpStatus),
                            http_text,
                            http_color,
                            running_port.is_some(),
                            t,
                        ))
                        .child(companion_kv_row(
                            tr(lang, StrKey::SettingsCompanionConfiguredClients),
                            configured_clients.to_string(),
                            t.ink.color(),
                            true,
                            t,
                        ))
                        .child(companion_kv_row(
                            tr(lang, StrKey::SettingsCompanionAuditTotal),
                            audit_text,
                            audit_color,
                            matches!(
                                shell.settings_state.audit_global_total,
                                GlobalAuditTotalState::Ready(_)
                            ),
                            t,
                        )),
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
                                .child(tr(lang, StrKey::SettingsCompanionPolicySummary)),
                        )
                        .child(companion_kv_row(
                            "HTTP L1",
                            on_off_label(policy.allow_l1_http, lang),
                            on_off_color(policy.allow_l1_http, t),
                            false,
                            t,
                        ))
                        .child(companion_kv_row(
                            "L2",
                            on_off_label(policy.allow_l2, lang),
                            on_off_color(policy.allow_l2, t),
                            false,
                            t,
                        ))
                        .child(companion_kv_row(
                            tr(lang, StrKey::SettingsCompanionSafetySnap),
                            on_off_label(policy.auto_safety_snapshot, lang),
                            on_off_color(policy.auto_safety_snapshot, t),
                            false,
                            t,
                        )),
                )
                .child(section_rule(t))
                .child(companion_action_button(
                    "settings-companion-refresh-audit",
                    AppIcon::RefreshCw,
                    tr(lang, StrKey::CommonRefresh),
                    t,
                    |this, _, _, cx| refresh_audit_log(this, cx),
                    cx,
                )),
        )
        .into_any_element()
}

fn render_agent_compact_strip(shell: &AppShell, cx: &mut Context<AppShell>) -> AnyElement {
    let t = cx.global::<UiTheme>().tokens;
    let lang = shell.language();
    let cfg = shell
        .service_arc()
        .map(|svc| svc.config())
        .unwrap_or_else(|| Config::default_for_library_dir("Library".into()));
    let policy = &cfg.agent_policy;
    let running_port = shell.http_running_port();
    let (http_text, http_color): (SharedString, Hsla) = if let Some(port) = running_port {
        (
            fmt_settings_http_running(lang, port).into(),
            t.success().fg.color(),
        )
    } else {
        (
            tr(lang, StrKey::SettingsHttpStopped).into(),
            t.muted.color(),
        )
    };
    let policy_summary = format!(
        "L1:{} · L2:{}",
        on_off_label(policy.allow_l1_http, lang),
        on_off_label(policy.allow_l2, lang)
    );
    let (audit_text, audit_color) =
        audit_total_display(&shell.settings_state.audit_global_total, lang, t);

    compact_strip_shell("settings-compact-strip-agent", t)
        .child(
            h_flex()
                .w_full()
                .flex_wrap()
                .items_center()
                .gap(px(SPACE_MD))
                .child(
                    div()
                        .flex_shrink_0()
                        .type_meta()
                        .font_weight(FontWeight::SEMIBOLD)
                        .when(running_port.is_some(), |el| {
                            el.font_features(theme::tnum_features())
                        })
                        .text_color(http_color)
                        .child(http_text),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .type_meta()
                        .text_color(t.muted.color())
                        .child(policy_summary),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(SPACE_XS))
                        .type_meta()
                        .child(
                            div()
                                .text_color(t.muted.color())
                                .child(tr(lang, StrKey::SettingsCompanionAuditTotal)),
                        )
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .when(
                                    matches!(
                                        shell.settings_state.audit_global_total,
                                        GlobalAuditTotalState::Ready(_)
                                    ),
                                    |el| el.font_features(theme::tnum_features()),
                                )
                                .text_color(audit_color)
                                .child(audit_text),
                        ),
                ),
        )
        .into_any_element()
}

fn render_system_companion_panel(shell: &AppShell, cx: &mut Context<AppShell>) -> AnyElement {
    let ui = cx.global::<UiTheme>();
    let t = ui.tokens;
    let lang = shell.language();
    let cfg = shell
        .service_arc()
        .map(|svc| svc.config())
        .unwrap_or_else(|| Config::default_for_library_dir("Library".into()));
    let sys = &cfg.system;
    let os_build_text = ui
        .facts
        .os_build
        .map(|b| b.to_string())
        .unwrap_or_else(|| tr(lang, StrKey::SettingsCompanionUnknownBuild).to_owned());
    let override_reason = backdrop_override_reason_for(&ui.facts, &ui.appearance, lang);
    let version_text = format!("v{}", env!("CARGO_PKG_VERSION"));

    companion_card("settings-companion-system", t)
        .child(
            v_flex()
                .w_full()
                .gap(px(SPACE_MD))
                .child(
                    div()
                        .type_title()
                        .text_color(t.ink.color())
                        .child(tr(lang, StrKey::SettingsCompanionSystemTitle)),
                )
                .child(section_rule(t))
                .child(
                    v_flex()
                        .w_full()
                        .gap(px(SPACE_SM))
                        .child(companion_kv_row(
                            tr(lang, StrKey::SettingsCompanionDisplayLang),
                            language_label(lang),
                            t.ink.color(),
                            false,
                            t,
                        ))
                        .child(companion_kv_row(
                            tr(lang, StrKey::SettingsCompanionOsBuild),
                            os_build_text,
                            t.ink.color(),
                            ui.facts.os_build.is_some(),
                            t,
                        ))
                        .child(companion_kv_row(
                            tr(lang, StrKey::SettingsCompanionEffectiveMaterial),
                            ui.material.label_for(lang),
                            if override_reason.is_some() {
                                t.warning().fg.color()
                            } else {
                                t.ink.color()
                            },
                            false,
                            t,
                        ))
                        .when_some(override_reason, |el, reason| {
                            el.child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .type_meta()
                                    .text_color(t.warning().fg.color())
                                    .child(reason),
                            )
                        })
                        .child(companion_kv_row(
                            tr(lang, StrKey::SettingsCompanionAppVersion),
                            version_text,
                            t.ink.color(),
                            true,
                            t,
                        )),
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
                                .child(tr(lang, StrKey::SettingsCompanionRuntimeFlags)),
                        )
                        .child(companion_kv_row(
                            tr(lang, StrKey::SettingsCompanionFlagSingle),
                            on_off_label(sys.single_instance, lang),
                            on_off_color(sys.single_instance, t),
                            false,
                            t,
                        ))
                        .child(companion_kv_row(
                            tr(lang, StrKey::SettingsCompanionFlagTray),
                            on_off_label(sys.close_to_tray, lang),
                            on_off_color(sys.close_to_tray, t),
                            false,
                            t,
                        ))
                        .child(companion_kv_row(
                            tr(lang, StrKey::SettingsCompanionFlagAutostart),
                            on_off_label(sys.autostart, lang),
                            on_off_color(sys.autostart, t),
                            false,
                            t,
                        ))
                        .child(companion_kv_row(
                            tr(lang, StrKey::SettingsCompanionFlagScanSys),
                            on_off_label(sys.scan_system_fonts, lang),
                            on_off_color(sys.scan_system_fonts, t),
                            false,
                            t,
                        ))
                        .child(companion_kv_row(
                            tr(lang, StrKey::SettingsCompanionFlagScanUser),
                            on_off_label(sys.scan_user_fonts, lang),
                            on_off_color(sys.scan_user_fonts, t),
                            false,
                            t,
                        )),
                ),
        )
        .into_any_element()
}

fn render_system_compact_strip(shell: &AppShell, cx: &mut Context<AppShell>) -> AnyElement {
    let ui = cx.global::<UiTheme>();
    let t = ui.tokens;
    let lang = shell.language();
    let overridden = backdrop_override_reason_for(&ui.facts, &ui.appearance, lang).is_some();
    let mat_text = if overridden {
        format!(
            "{} ({})",
            ui.material.label_for(lang),
            tr(lang, StrKey::SettingsCompanionFallbackTag)
        )
    } else {
        ui.material.label_for(lang).to_owned()
    };
    let version_text = format!("v{}", env!("CARGO_PKG_VERSION"));

    compact_strip_shell("settings-compact-strip-system", t)
        .child(
            h_flex()
                .w_full()
                .flex_wrap()
                .items_center()
                .gap(px(SPACE_MD))
                .child(
                    div()
                        .flex_shrink_0()
                        .type_meta()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.ink.color())
                        .child(language_label(lang)),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .type_meta()
                        .text_color(if overridden {
                            t.warning().fg.color()
                        } else {
                            t.muted.color()
                        })
                        .child(mat_text),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .type_meta()
                        .font_features(theme::tnum_features())
                        .text_color(t.muted.color())
                        .child(version_text),
                ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::has_companion_panel;
    use crate::views::settings::index::SettingsCategory;

    #[test]
    fn every_settings_category_enables_contextual_companion_panel() {
        for category in SettingsCategory::ALL {
            assert!(
                has_companion_panel(category),
                "expected companion panel enabled for {category:?}"
            );
        }
    }
}
