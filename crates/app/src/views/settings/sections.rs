//! Live-wired rendering for all 5 Settings sections:
//! 1. 外观 (Appearance)
//! 2. 字体库与注册表修复 (Libraries & Registry Repair)
//! 3. AI Agent 与本地服务 (AI Agent, HTTP API, Per-Client Policy, MCP Snippets, Audit Log)
//! 4. 语言 (Language)
//! 5. 系统 (System)

use std::path::Path;

use font_core::model::{AccentPreset, ClientPermission, LanguagePref, ThemeModePref, UiScalePref};
use gpui_kit::component::input::Input;
use gpui_kit::component::slider::Slider;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use wfm::generate_mcp_client_config;

use crate::i18n::{
    StrKey, accent_preset_label, backdrop_pref_label, fmt_settings_audit_count,
    fmt_settings_audit_page, fmt_settings_backdrop_desc, fmt_settings_clients_count,
    fmt_settings_default_preview_desc, fmt_settings_font_missing, fmt_settings_http_running,
    fmt_settings_libraries_desc, fmt_settings_port_desc, fmt_settings_typography_desc,
    repair_kind_label, theme_mode_label, tr, ui_scale_label,
};
use crate::shell::AppShell;
use crate::theme::{
    self, RADIUS_CONTROL, SETTINGS_MAX_CONTENT_WIDTH, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XL,
    SPACE_XS, TypeScale, UiTheme,
};
use crate::views::settings::index::{
    EXPANDER_AGENT_CLIENTS, EXPANDER_AGENT_POLICY, EXPANDER_AUDIT_LOG, EXPANDER_BACKDROP,
    EXPANDER_DEFAULT_PREVIEW, EXPANDER_HTTP_API, EXPANDER_LIBRARIES, EXPANDER_MCP_CONFIG,
    EXPANDER_REGISTRY_REPAIR, EXPANDER_SCAN_SOURCES, EXPANDER_TYPOGRAPHY, FontPickerTarget,
    PreviewPresetKind, available_backdrop_options, backdrop_override_reason_for,
    clamp_preview_size_px, display_default_preview_text, merged_agent_clients,
    resolve_wfm_exe_path, should_wrap_card_control,
};
use crate::views::settings::widgets::{
    render_action_button, render_expander_body_block, render_expander_child_row,
    render_option_pill, render_setting_card, render_setting_expander, render_status_badge,
    render_switch,
};
use crate::views::settings::{
    AUDIT_PAGE_SIZE, MCP_CLIENTS, adopt_toolbar_as_default_preview, apply_default_preview_preset,
    apply_http_port_delta, apply_http_port_from_input, clear_audit_filters,
    copy_text_with_feedback, open_folder_in_explorer, open_font_picker, paginate_audit_log,
    refresh_audit_log, reset_default_preview, reset_http_token, reset_typography_defaults,
    run_registry_repair_dry_run, save_default_preview_text_from_input, set_accent_preset,
    set_backdrop_pref, set_client_l1_override, set_client_l2_override, set_language_pref,
    set_theme_mode_pref, set_ui_scale_pref, step_default_preview_size, toggle_allow_l1_http,
    toggle_allow_l2, toggle_auto_safety_snapshot, toggle_autostart, toggle_close_to_tray,
    toggle_http_api_enabled, toggle_reduce_transparency, toggle_scan_system_fonts,
    toggle_scan_user_fonts, toggle_single_instance,
};
use crate::views::trash::{detach_library, switch_active_library, trigger_add_library_picker};

fn language_label(lang: LanguagePref) -> &'static str {
    match lang {
        LanguagePref::ZhCn => "简体中文 (zh-CN)",
        LanguagePref::En => "English (en)",
    }
}

fn format_audit_timestamp(ts: &str) -> String {
    ts.get(..19)
        .map(|s| s.replace('T', " "))
        .unwrap_or_else(|| ts.to_owned())
}

// ---------------------------------------------------------------------------
// Section 1: 外观 (Appearance)
// ---------------------------------------------------------------------------

pub fn render_appearance_section(
    shell: &AppShell,
    window_width: f32,
    rail_width: f32,
    cx: &mut Context<AppShell>,
) -> Vec<AnyElement> {
    let ui = cx.global::<UiTheme>();
    let t = ui.tokens;
    let facts = ui.facts;
    let appearance = ui.appearance.clone();
    let active_material = ui.material;
    let ui_font_active = ui.typography.ui_font.to_string();
    let code_font_active = ui.typography.code_font.to_string();
    let ui_font_missing = ui.typography.ui_font_missing.clone();
    let code_font_missing = ui.typography.code_font_missing.clone();
    let hi = shell.settings_state.highlighted_entry_id;
    let lang = shell.language();
    let scale_factor = appearance.ui_scale.factor();
    let wrap_at = |w: f32| should_wrap_card_control(window_width, rail_width, w * scale_factor);

    // Card 0 (scroll_index = 1): Theme mode
    let mut theme_pills = h_flex().flex_wrap().gap(px(SPACE_XS)).items_center();
    for (idx, mode) in ThemeModePref::ALL.into_iter().enumerate() {
        let selected = appearance.theme == mode;
        theme_pills = theme_pills.child(render_option_pill(
            ("settings-theme-mode", idx),
            theme_mode_label(lang, mode),
            selected,
            t,
            move |this, _, window, cx| set_theme_mode_pref(this, mode, window, cx),
            cx,
        ));
    }
    let theme_card = render_setting_card(
        "settings-card-theme",
        "◐",
        tr(lang, StrKey::SettingsThemeTitle),
        tr(lang, StrKey::SettingsThemeDesc),
        theme_pills.into_any_element(),
        wrap_at(320.0),
        hi == Some("appearance-theme"),
        t,
    );

    // Card 1 (scroll_index = 2): Backdrop material expander
    let backdrop_options = available_backdrop_options(facts.os_build);
    let win10_only = backdrop_options.len() == 1;
    let mut backdrop_pills = h_flex().flex_wrap().gap(px(SPACE_XS)).items_center();
    for (idx, pref) in backdrop_options.iter().copied().enumerate() {
        let selected = if win10_only {
            true
        } else {
            appearance.backdrop == pref
        };
        backdrop_pills = backdrop_pills.child(render_option_pill(
            ("settings-backdrop-opt", idx),
            backdrop_pref_label(lang, pref),
            selected,
            t,
            move |this, _, window, cx| set_backdrop_pref(this, pref, window, cx),
            cx,
        ));
    }

    let backdrop_desc = fmt_settings_backdrop_desc(
        lang,
        win10_only,
        facts.os_build,
        active_material.label_for(lang),
    );

    let mut backdrop_children: Vec<AnyElement> = Vec::new();
    if let Some(reason) = backdrop_override_reason_for(&facts, &appearance, lang) {
        let warn = t.warning();
        backdrop_children.push(
            render_expander_body_block(
                "settings-backdrop-override",
                false,
                t,
                h_flex()
                    .w_full()
                    .px(px(SPACE_MD))
                    .py(px(SPACE_SM))
                    .gap(px(SPACE_SM))
                    .items_center()
                    .rounded(px(RADIUS_CONTROL))
                    .bg(warn.bg.color())
                    .border_1()
                    .border_color(warn.border.color())
                    .child(
                        div()
                            .type_meta()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(warn.fg.color())
                            .child(tr(lang, StrKey::SettingsBackdropOverrideBadge)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .type_meta()
                            .text_color(warn.fg.color())
                            .child(reason),
                    )
                    .into_any_element(),
            )
            .into_any_element(),
        );
    }

    backdrop_children.push(
        render_expander_child_row(
            "settings-row-reduce-transparency",
            tr(lang, StrKey::SettingsReduceTransparencyTitle),
            tr(lang, StrKey::SettingsReduceTransparencyDesc),
            render_switch(
                "switch-reduce-transparency",
                appearance.reduce_transparency,
                lang,
                t,
                |this, _, window, cx| toggle_reduce_transparency(this, window, cx),
                cx,
            )
            .into_any_element(),
            should_wrap_card_control(window_width, rail_width, 72.0),
            hi == Some("appearance-reduce-transparency"),
            t,
        )
        .into_any_element(),
    );

    let motion_badge = if facts.reduce_motion {
        render_status_badge(tr(lang, StrKey::SettingsMotionOn), t.info())
    } else {
        render_status_badge(
            tr(lang, StrKey::SettingsMotionOff),
            t.tag_tint(font_core::model::TagColorKey::Gray),
        )
    };
    backdrop_children.push(
        render_expander_child_row(
            "settings-row-reduce-motion",
            tr(lang, StrKey::SettingsReduceMotionTitle),
            tr(lang, StrKey::SettingsReduceMotionDesc),
            motion_badge.into_any_element(),
            wrap_at(140.0),
            hi == Some("appearance-reduce-motion"),
            t,
        )
        .into_any_element(),
    );

    let backdrop_expander = render_setting_expander(
        "settings-card-backdrop",
        "settings-header-backdrop",
        EXPANDER_BACKDROP,
        "▤",
        tr(lang, StrKey::SettingsBackdropTitle),
        backdrop_desc,
        Some(backdrop_pills.into_any_element()),
        shell.settings_state.is_expanded(EXPANDER_BACKDROP),
        wrap_at(260.0),
        hi == Some("appearance-backdrop"),
        backdrop_children,
        t,
        cx,
    );

    // Card 2 (scroll_index = 3): 6 Colourway Dial accent swatches
    let mut swatches = h_flex().flex_wrap().gap(px(SPACE_SM)).items_center();
    for (idx, preset) in AccentPreset::ALL.into_iter().enumerate() {
        let selected = appearance.accent_preset == preset;
        let swatch_tint = theme::accent_swatch(preset, t.mode);
        let hover = t.hover.color();
        swatches = swatches.child(
            h_flex()
                .id(("settings-accent-swatch", idx))
                .h(px(30.))
                .px(px(SPACE_SM))
                .gap(px(6.))
                .items_center()
                .rounded(px(RADIUS_CONTROL))
                .border_1()
                .shadow_none()
                .cursor_pointer()
                .when(selected, |el| {
                    el.bg(t.selection.color()).border_color(t.accent.color())
                })
                .when(!selected, |el| {
                    el.bg(t.tile_bg.color())
                        .border_color(t.border.color())
                        .hover(move |s| s.bg(hover))
                })
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    set_accent_preset(this, preset, window, cx);
                }))
                .child(
                    div()
                        .w(px(12.))
                        .h(px(12.))
                        .rounded_full()
                        .bg(swatch_tint.color())
                        .border_1()
                        .border_color(t.border.color()),
                )
                .child(
                    div()
                        .type_meta()
                        .when(selected, |el| el.font_weight(FontWeight::SEMIBOLD))
                        .text_color(if selected {
                            t.accent_text.color()
                        } else {
                            t.ink.color()
                        })
                        .child(accent_preset_label(lang, preset)),
                ),
        );
    }
    let accent_card = render_setting_card(
        "settings-card-accent",
        "◈",
        tr(lang, StrKey::SettingsAccentTitle),
        tr(lang, StrKey::SettingsAccentDesc),
        swatches.into_any_element(),
        wrap_at(460.0),
        hi == Some("appearance-accent-preset"),
        t,
    );

    // Card 3 (scroll_index = 4): Typography & Layout expander
    let ui_font_summary = match ui_font_missing.as_deref() {
        Some(missing) => fmt_settings_font_missing(lang, missing),
        None => ui_font_active.clone(),
    };
    let code_font_summary = match code_font_missing.as_deref() {
        Some(missing) => fmt_settings_font_missing(lang, missing),
        None => code_font_active.clone(),
    };
    let typography_desc = fmt_settings_typography_desc(
        lang,
        &ui_font_summary,
        &code_font_summary,
        appearance.ui_scale,
    );
    let active_picker = shell.settings_state.font_picker_target;
    let ui_trigger_focus = shell.settings_state.ui_font_trigger_focus.clone();
    let code_trigger_focus = shell.settings_state.code_font_trigger_focus.clone();

    let render_font_row_trailing = |id: &'static str,
                                    target: FontPickerTarget,
                                    configured: Option<&str>,
                                    missing: Option<&str>,
                                    focus_handle: FocusHandle,
                                    wrap_control: bool,
                                    cx: &mut Context<AppShell>| {
        let hover = t.hover.color();
        let pressed = t.pressed.color();
        let focus_ring = t.accent.color();
        let is_open = active_picker == Some(target);
        let display_label: SharedString = configured
            .map(str::to_owned)
            .unwrap_or_else(|| tr(lang, StrKey::SettingsFontFollowSystem).to_owned())
            .into();
        let corner = if wrap_control {
            Anchor::TopLeft
        } else {
            Anchor::TopRight
        };

        let trigger = h_flex()
            .id(id)
            .accessibility_id(id)
            .track_focus(&focus_handle)
            .focus_visible(move |s| s.border_color(focus_ring))
            .h(px(30.))
            .min_w(px(160.))
            .max_w(px(260.))
            .px(px(SPACE_SM))
            .gap(px(SPACE_SM))
            .items_center()
            .justify_between()
            .rounded(px(RADIUS_CONTROL))
            .border_1()
            .shadow_none()
            .cursor_pointer()
            .when(is_open, |el| {
                el.bg(t.selection.color()).border_color(t.accent.color())
            })
            .when(!is_open, |el| {
                el.bg(t.tile_bg.color())
                    .border_color(t.control_edge.color())
                    .hover(move |s| s.bg(hover))
                    .active(move |s| s.bg(pressed))
            })
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                cx.stop_propagation();
                let right_pane = (window_width - rail_width).max(0.0);
                let card_outer =
                    (right_pane - 2.0 * SPACE_XL).clamp(0.0, SETTINGS_MAX_CONTENT_WIDTH);
                let anchor_x = if wrap_control {
                    rail_width + SPACE_XL + 56.0
                } else {
                    rail_width + SPACE_XL + card_outer - SPACE_LG
                };
                open_font_picker(
                    this,
                    target,
                    Point::new(px(anchor_x), ev.position().y + px(18.)),
                    corner,
                    window,
                    cx,
                );
            }))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .type_meta()
                    .when(configured.is_some(), |el| {
                        el.font_weight(FontWeight::SEMIBOLD)
                    })
                    .text_color(if is_open {
                        t.accent_text.color()
                    } else {
                        t.ink.color()
                    })
                    .child(display_label),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .type_meta()
                    .text_color(t.muted.color())
                    .child("▾"),
            );

        h_flex()
            .flex_wrap()
            .items_center()
            .gap(px(SPACE_SM))
            .when_some(missing, |el, req| {
                el.child(render_status_badge(
                    fmt_settings_font_missing(lang, req),
                    t.warning(),
                ))
            })
            .child(trigger)
            .into_any_element()
    };

    let ui_wrap = wrap_at(if ui_font_missing.is_some() {
        420.0
    } else {
        340.0
    });
    let code_wrap = wrap_at(if code_font_missing.is_some() {
        420.0
    } else {
        340.0
    });

    let ui_font_row = render_expander_child_row(
        "settings-row-ui-font",
        tr(lang, StrKey::SettingsUiFontTitle),
        tr(lang, StrKey::SettingsUiFontDesc),
        render_font_row_trailing(
            "settings-ui-font-trigger",
            FontPickerTarget::Ui,
            appearance.ui_font_family.as_deref(),
            ui_font_missing.as_deref(),
            ui_trigger_focus,
            ui_wrap,
            cx,
        ),
        ui_wrap,
        hi == Some("appearance-ui-font"),
        t,
    );

    let code_font_row = render_expander_child_row(
        "settings-row-code-font",
        tr(lang, StrKey::SettingsCodeFontTitle),
        tr(lang, StrKey::SettingsCodeFontDesc),
        render_font_row_trailing(
            "settings-code-font-trigger",
            FontPickerTarget::Code,
            appearance.code_font_family.as_deref(),
            code_font_missing.as_deref(),
            code_trigger_focus,
            code_wrap,
            cx,
        ),
        code_wrap,
        hi == Some("appearance-code-font"),
        t,
    );

    let mut scale_pills = h_flex().flex_wrap().gap(px(SPACE_XS)).items_center();
    for (idx, scale) in UiScalePref::ALL.into_iter().enumerate() {
        let selected = appearance.ui_scale == scale;
        scale_pills = scale_pills.child(render_option_pill(
            ("settings-ui-scale-opt", idx),
            ui_scale_label(lang, scale),
            selected,
            t,
            move |this, _, window, cx| set_ui_scale_pref(this, scale, window, cx),
            cx,
        ));
    }
    let scale_row = render_expander_child_row(
        "settings-row-ui-scale",
        tr(lang, StrKey::SettingsUiScaleTitle),
        tr(lang, StrKey::SettingsUiScaleDesc),
        scale_pills.into_any_element(),
        wrap_at(420.0),
        hi == Some("appearance-ui-scale"),
        t,
    );

    let preview_block = render_expander_body_block(
        "settings-typography-preview",
        hi == Some("appearance-typography-reset"),
        t,
        v_flex()
            .w_full()
            .gap(px(SPACE_SM))
            .child(
                h_flex()
                    .flex_wrap()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_SM))
                    .child(
                        div()
                            .type_meta()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.muted.color())
                            .child(tr(lang, StrKey::SettingsTypographyPreviewTitle)),
                    )
                    .child(render_action_button(
                        "btn-reset-typography",
                        tr(lang, StrKey::SettingsTypographyResetBtn),
                        false,
                        false,
                        t,
                        |this, _, window, cx| reset_typography_defaults(this, window, cx),
                        cx,
                    )),
            )
            .child(
                v_flex()
                    .w_full()
                    .p(px(SPACE_MD))
                    .gap(px(SPACE_XS))
                    .rounded(px(RADIUS_CONTROL))
                    .bg(t.tile_bg.color())
                    .border_1()
                    .border_color(t.border.color())
                    .shadow_none()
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
                            .child(format!(
                                "0123456789 · {}% · 1280×820",
                                appearance.ui_scale.percent()
                            )),
                    )
                    .child(
                        div()
                            .type_code()
                            .text_color(t.ink.color())
                            .child(r"C:\Windows\Fonts\CascadiaMono.ttf  liga · tnum · U+6C38"),
                    ),
            )
            .into_any_element(),
    );

    let typography_expander = render_setting_expander(
        "settings-card-typography",
        "settings-header-typography",
        EXPANDER_TYPOGRAPHY,
        "Aa",
        tr(lang, StrKey::SettingsTypographyTitle),
        typography_desc,
        None,
        shell.settings_state.is_expanded(EXPANDER_TYPOGRAPHY),
        false,
        hi == Some("appearance-typography"),
        vec![
            ui_font_row.into_any_element(),
            code_font_row.into_any_element(),
            scale_row.into_any_element(),
            preview_block.into_any_element(),
        ],
        t,
        cx,
    );

    // Card 4 (scroll_index = 5): Default Preview text & size expander
    let display_preview = display_default_preview_text(&appearance.preview_text);
    let default_preview_desc = fmt_settings_default_preview_desc(
        lang,
        display_preview,
        clamp_preview_size_px(appearance.preview_size),
    );

    let mut preset_pills = h_flex().flex_wrap().gap(px(SPACE_XS)).items_center();
    for (idx, preset) in PreviewPresetKind::ALL.into_iter().enumerate() {
        let selected = display_preview == preset.text();
        preset_pills = preset_pills.child(render_option_pill(
            ("settings-preview-preset", idx),
            preset.label_for(lang),
            selected,
            t,
            move |this, _, window, cx| apply_default_preview_preset(this, preset, window, cx),
            cx,
        ));
    }

    let preview_text_block = render_expander_body_block(
        "settings-row-preview-text",
        hi == Some("appearance-preview-text"),
        t,
        v_flex()
            .w_full()
            .gap(px(SPACE_SM))
            .child(
                v_flex()
                    .w_full()
                    .gap(px(2.))
                    .child(
                        div()
                            .type_body()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.ink.color())
                            .child(tr(lang, StrKey::SettingsPreviewTextTitle)),
                    )
                    .child(
                        div()
                            .type_meta()
                            .text_color(t.muted.color())
                            .child(tr(lang, StrKey::SettingsPreviewTextDesc)),
                    ),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .w_full()
                    .items_center()
                    .gap(px(SPACE_SM))
                    .child(
                        div().flex_1().min_w(px(180.)).child(
                            Input::new(&shell.settings_state.default_preview_text_input)
                                .accessibility_id("settings-default-preview-input")
                                .cleanable(true),
                        ),
                    )
                    .child(render_action_button(
                        "btn-save-default-preview",
                        tr(lang, StrKey::SettingsPreviewSaveBtn),
                        true,
                        false,
                        t,
                        |this, _, window, cx| {
                            save_default_preview_text_from_input(this, window, cx)
                        },
                        cx,
                    )),
            )
            .child(preset_pills)
            .into_any_element(),
    );

    let preview_size_controls = h_flex()
        .flex_wrap()
        .gap(px(SPACE_XS))
        .items_center()
        .child(render_action_button(
            "btn-preview-size-dec-4",
            "−4",
            false,
            false,
            t,
            |this, _, window, cx| step_default_preview_size(this, -4, window, cx),
            cx,
        ))
        .child(render_action_button(
            "btn-preview-size-dec-1",
            "−1",
            false,
            false,
            t,
            |this, _, window, cx| step_default_preview_size(this, -1, window, cx),
            cx,
        ))
        .child(
            div().w(px(120.)).child(
                Slider::new(&shell.settings_state.default_preview_size_slider)
                    .accessibility_label(tr(lang, StrKey::ToolbarPreviewSizeA11y)),
            ),
        )
        .child(render_action_button(
            "btn-preview-size-inc-1",
            "+1",
            false,
            false,
            t,
            |this, _, window, cx| step_default_preview_size(this, 1, window, cx),
            cx,
        ))
        .child(render_action_button(
            "btn-preview-size-inc-4",
            "+4",
            false,
            false,
            t,
            |this, _, window, cx| step_default_preview_size(this, 4, window, cx),
            cx,
        ))
        .child(
            div()
                .w(px(46.))
                .text_right()
                .type_meta()
                .font_features(theme::tnum_features())
                .text_color(t.muted.color())
                .child(format!(
                    "{} px",
                    shell.settings_state.default_preview_size_draft
                )),
        );

    let preview_size_row = render_expander_child_row(
        "settings-row-preview-size",
        tr(lang, StrKey::SettingsPreviewSizeTitle),
        tr(lang, StrKey::SettingsPreviewSizeDesc),
        preview_size_controls.into_any_element(),
        wrap_at(360.0),
        hi == Some("appearance-preview-size"),
        t,
    );

    let preview_sync_buttons = h_flex()
        .flex_wrap()
        .gap(px(SPACE_SM))
        .items_center()
        .child(render_action_button(
            "btn-adopt-toolbar-preview",
            tr(lang, StrKey::SettingsPreviewAdoptToolbarBtn),
            false,
            false,
            t,
            |this, _, window, cx| adopt_toolbar_as_default_preview(this, window, cx),
            cx,
        ))
        .child(render_action_button(
            "btn-reset-default-preview",
            tr(lang, StrKey::SettingsPreviewResetBtn),
            false,
            false,
            t,
            |this, _, window, cx| reset_default_preview(this, window, cx),
            cx,
        ));

    let preview_sync_row = render_expander_child_row(
        "settings-row-preview-sync",
        tr(lang, StrKey::SettingsPreviewSyncTitle),
        tr(lang, StrKey::SettingsPreviewSyncDesc),
        preview_sync_buttons.into_any_element(),
        wrap_at(340.0),
        hi == Some("appearance-preview-sync"),
        t,
    );

    let default_preview_expander = render_setting_expander(
        "settings-card-default-preview",
        "settings-header-default-preview",
        EXPANDER_DEFAULT_PREVIEW,
        "¶",
        tr(lang, StrKey::SettingsDefaultPreviewTitle),
        default_preview_desc,
        None,
        shell.settings_state.is_expanded(EXPANDER_DEFAULT_PREVIEW),
        false,
        hi == Some("appearance-default-preview"),
        vec![
            preview_text_block.into_any_element(),
            preview_size_row.into_any_element(),
            preview_sync_row.into_any_element(),
        ],
        t,
        cx,
    );

    vec![
        theme_card.into_any_element(),
        backdrop_expander.into_any_element(),
        accent_card.into_any_element(),
        typography_expander.into_any_element(),
        default_preview_expander.into_any_element(),
    ]
}

// ---------------------------------------------------------------------------
// Section 2: 字体库与注册表修复 (Libraries & Registry Repair)
// ---------------------------------------------------------------------------

pub fn render_libraries_section(
    shell: &AppShell,
    window_width: f32,
    rail_width: f32,
    cx: &mut Context<AppShell>,
) -> Vec<AnyElement> {
    let t = cx.global::<UiTheme>().tokens;
    let hi = shell.settings_state.highlighted_entry_id;
    let lang = shell.language();
    let libraries = &shell.trash_state.libraries;
    let active_id = shell.trash_state.active_library_id.as_deref();

    // Card 0 (scroll_index = 1): Multi-Library expander
    let add_btn = render_action_button(
        "settings-add-library",
        tr(lang, StrKey::SettingsAddLibraryBtn),
        true,
        false,
        t,
        |this, _, _, cx| trigger_add_library_picker(this, cx),
        cx,
    );

    let mut lib_children: Vec<AnyElement> = Vec::new();
    for (idx, lib) in libraries.iter().enumerate() {
        let is_active = active_id == Some(lib.id.as_str()) || lib.active;
        let can_detach = lib.id != "default" && libraries.len() > 1;
        let switch_id = lib.id.clone();
        let detach_id = lib.id.clone();
        let open_path = lib.path.clone();

        let mut actions = h_flex().flex_wrap().gap(px(SPACE_XS)).items_center();
        if is_active {
            actions = actions.child(render_status_badge(
                tr(lang, StrKey::SettingsLibActiveBadge),
                t.success(),
            ));
        } else {
            actions = actions.child(render_action_button(
                ("settings-lib-switch", idx),
                tr(lang, StrKey::ActionSwitch),
                false,
                false,
                t,
                move |this, _, _, cx| switch_active_library(this, switch_id.clone(), cx),
                cx,
            ));
        }
        actions = actions.child(render_action_button(
            ("settings-lib-open", idx),
            tr(lang, StrKey::SettingsOpenFolder),
            false,
            false,
            t,
            move |this, _, _, cx| open_folder_in_explorer(this, &open_path, cx),
            cx,
        ));
        if can_detach {
            actions = actions.child(render_action_button(
                ("settings-lib-detach", idx),
                tr(lang, StrKey::SidebarDetachLibrary),
                false,
                true,
                t,
                move |this, _, _, cx| detach_library(this, detach_id.clone(), cx),
                cx,
            ));
        }

        lib_children.push(
            render_expander_child_row(
                ("settings-lib-row", idx),
                lib.name.clone(),
                lib.path.display().to_string(),
                actions.into_any_element(),
                should_wrap_card_control(window_width, rail_width, 250.0),
                false,
                t,
            )
            .into_any_element(),
        );
    }

    let libraries_expander = render_setting_expander(
        "settings-card-libraries",
        "settings-header-libraries",
        EXPANDER_LIBRARIES,
        "▤",
        tr(lang, StrKey::SettingsMultiLibTitle),
        fmt_settings_libraries_desc(lang, libraries.len()),
        Some(add_btn.into_any_element()),
        shell.settings_state.is_expanded(EXPANDER_LIBRARIES),
        should_wrap_card_control(window_width, rail_width, 130.0),
        hi == Some("libraries-list"),
        lib_children,
        t,
        cx,
    );

    // Card 1 (scroll_index = 2): Data root & Portable status
    let (data_root_path, is_portable) = shell
        .service_arc()
        .map(|svc| {
            (
                svc.data_root().root().to_path_buf(),
                svc.data_root().is_portable(),
            )
        })
        .unwrap_or_else(|| (std::path::PathBuf::from("."), false));
    let mode_badge = if is_portable {
        render_status_badge(tr(lang, StrKey::SettingsModePortable), t.info())
    } else {
        render_status_badge(
            tr(lang, StrKey::SettingsModeStandard),
            t.tag_tint(font_core::model::TagColorKey::Gray),
        )
    };
    let open_data_root = data_root_path.clone();
    let data_root_trailing = h_flex()
        .flex_wrap()
        .gap(px(SPACE_SM))
        .items_center()
        .child(mode_badge)
        .child(render_action_button(
            "settings-open-data-root",
            tr(lang, StrKey::SettingsOpenDataRoot),
            false,
            false,
            t,
            move |this, _, _, cx| open_folder_in_explorer(this, &open_data_root, cx),
            cx,
        ));
    let data_root_card = render_setting_card(
        "settings-card-data-root",
        "⌂",
        tr(lang, StrKey::SettingsDataRootTitle),
        data_root_path.display().to_string(),
        data_root_trailing.into_any_element(),
        should_wrap_card_control(window_width, rail_width, 210.0),
        hi == Some("libraries-data-root"),
        t,
    );

    // Card 2 (scroll_index = 3): Registry Repair workflow expander
    let dry_run_btn = render_action_button(
        "settings-repair-dry-run",
        tr(lang, StrKey::SettingsRepairDryRun),
        false,
        false,
        t,
        |this, _, _, cx| run_registry_repair_dry_run(this, cx),
        cx,
    );

    let mut repair_children: Vec<AnyElement> = Vec::new();
    match &shell.settings_state.repair_report {
        None => {
            repair_children.push(
                render_expander_body_block(
                    "settings-repair-idle",
                    false,
                    t,
                    div()
                        .type_meta()
                        .text_color(t.muted.color())
                        .child(tr(lang, StrKey::SettingsRepairIdleHint))
                        .into_any_element(),
                )
                .into_any_element(),
            );
        }
        Some(report) => {
            if report.dry_run && report.actions.is_empty() {
                let ok = t.success();
                repair_children.push(
                    render_expander_body_block(
                        "settings-repair-clean",
                        false,
                        t,
                        h_flex()
                            .w_full()
                            .px(px(SPACE_MD))
                            .py(px(SPACE_SM))
                            .gap(px(SPACE_SM))
                            .items_center()
                            .rounded(px(RADIUS_CONTROL))
                            .bg(ok.bg.color())
                            .border_1()
                            .border_color(ok.border.color())
                            .child(
                                div()
                                    .type_body()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(ok.fg.color())
                                    .child(tr(lang, StrKey::SettingsRepairCleanTitle)),
                            )
                            .child(
                                div()
                                    .type_meta()
                                    .text_color(ok.fg.color())
                                    .child(tr(lang, StrKey::SettingsRepairCleanDesc)),
                            )
                            .into_any_element(),
                    )
                    .into_any_element(),
                );
            } else if !report.dry_run {
                let ok = t.success();
                let backup_str = report
                    .backup_path
                    .as_deref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| tr(lang, StrKey::CommonNone).to_owned());
                let backup_dir = report
                    .backup_path
                    .as_deref()
                    .and_then(Path::parent)
                    .map(Path::to_path_buf);

                repair_children.push(
                    render_expander_body_block(
                        "settings-repair-applied",
                        false,
                        t,
                        v_flex()
                            .w_full()
                            .gap(px(SPACE_SM))
                            .child(
                                h_flex()
                                    .w_full()
                                    .px(px(SPACE_MD))
                                    .py(px(SPACE_SM))
                                    .gap(px(SPACE_SM))
                                    .items_center()
                                    .justify_between()
                                    .rounded(px(RADIUS_CONTROL))
                                    .bg(ok.bg.color())
                                    .border_1()
                                    .border_color(ok.border.color())
                                    .child(
                                        v_flex()
                                            .min_w_0()
                                            .flex_1()
                                            .gap(px(2.))
                                            .child(
                                                div()
                                                    .type_body()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(ok.fg.color())
                                                    .child(match lang {
                                                        LanguagePref::ZhCn => format!(
                                                            "已完成修复：共应用 {} 项变更",
                                                            report.applied_count
                                                        ),
                                                        LanguagePref::En => format!(
                                                            "Repair complete: {} changes applied",
                                                            report.applied_count
                                                        ),
                                                    }),
                                            )
                                            .child(
                                                div().type_code().text_color(ok.fg.color()).child(
                                                    match lang {
                                                        LanguagePref::ZhCn => {
                                                            format!("备份路径：{backup_str}")
                                                        }
                                                        LanguagePref::En => {
                                                            format!("Backup: {backup_str}")
                                                        }
                                                    },
                                                ),
                                            ),
                                    )
                                    .when_some(backup_dir, |el, dir| {
                                        el.child(render_action_button(
                                            "settings-repair-open-backup",
                                            tr(lang, StrKey::SettingsRepairOpenBackup),
                                            false,
                                            false,
                                            t,
                                            move |this, _, _, cx| {
                                                open_folder_in_explorer(this, &dir, cx);
                                            },
                                            cx,
                                        ))
                                    }),
                            )
                            .into_any_element(),
                    )
                    .into_any_element(),
                );
            } else {
                for (idx, act) in report.actions.iter().enumerate() {
                    let heading = match &act.new_value_name {
                        Some(new_name) => format!("{}  →  {}", act.value_name, new_name),
                        None => act.value_name.clone(),
                    };
                    repair_children.push(
                        render_expander_child_row(
                            ("settings-repair-plan-item", idx),
                            heading,
                            format!("{} · {}", act.reason, act.target_path),
                            render_status_badge(repair_kind_label(lang, act.kind), t.warning())
                                .into_any_element(),
                            should_wrap_card_control(window_width, rail_width, 110.0),
                            false,
                            t,
                        )
                        .into_any_element(),
                    );
                }
                repair_children.push(
                    render_expander_body_block(
                        "settings-repair-apply-bar",
                        false,
                        t,
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap(px(SPACE_MD))
                            .child(
                                div()
                                    .type_meta()
                                    .text_color(t.muted.color())
                                    .child(match lang {
                                        LanguagePref::ZhCn => format!(
                                            "发现 {} 项可修复异常，执行前将自动在 backups/ 生成带时间戳的 JSON 备份。",
                                            report.actions.len()
                                        ),
                                        LanguagePref::En => format!(
                                            "Found {} repairable entries; a timestamped JSON backup will be saved under backups/ first.",
                                            report.actions.len()
                                        ),
                                    }),
                            )
                            .child(render_action_button(
                                "settings-repair-apply-btn",
                                tr(lang, StrKey::SettingsRepairApplyBtn),
                                true,
                                false,
                                t,
                                |this, _, window, cx| {
                                    this.settings_state.repair_confirm_open = true;
                                    window.focus(&this.settings_state.repair_dialog_focus, cx);
                                    cx.notify();
                                },
                                cx,
                            ))
                            .into_any_element(),
                    )
                    .into_any_element(),
                );
            }
        }
    }

    let repair_expander = render_setting_expander(
        "settings-card-repair-registry",
        "settings-header-repair-registry",
        EXPANDER_REGISTRY_REPAIR,
        "⚒",
        tr(lang, StrKey::SettingsRepairTitle),
        tr(lang, StrKey::SettingsRepairDesc),
        Some(dry_run_btn.into_any_element()),
        shell.settings_state.is_expanded(EXPANDER_REGISTRY_REPAIR),
        should_wrap_card_control(window_width, rail_width, 160.0),
        hi == Some("libraries-repair-registry"),
        repair_children,
        t,
        cx,
    );

    vec![
        libraries_expander.into_any_element(),
        data_root_card.into_any_element(),
        repair_expander.into_any_element(),
    ]
}

// ---------------------------------------------------------------------------
// Section 3: AI Agent 与本地服务 (AI Agent & Local Service)
// ---------------------------------------------------------------------------

pub fn render_agent_section(
    shell: &AppShell,
    window_width: f32,
    rail_width: f32,
    cx: &mut Context<AppShell>,
) -> Vec<AnyElement> {
    let t = cx.global::<UiTheme>().tokens;
    let hi = shell.settings_state.highlighted_entry_id;
    let lang = shell.language();
    let cfg = shell
        .service_arc()
        .map(|svc| svc.config())
        .unwrap_or_else(|| font_core::model::Config::default_for_library_dir("Library".into()));
    let http_cfg = cfg.http_api;
    let policy = cfg.agent_policy;
    let running_port = shell.http_running_port();
    let tnum = theme::tnum_features();

    // --- Card 0 (scroll_index = 1): Local 127.0.0.1 HTTP API Expander ---
    let http_status_badge = if let Some(port) = running_port {
        render_status_badge(fmt_settings_http_running(lang, port), t.success())
    } else {
        render_status_badge(
            tr(lang, StrKey::SettingsHttpStopped),
            t.tag_tint(font_core::model::TagColorKey::Gray),
        )
    };
    let http_header_trailing = h_flex()
        .gap(px(SPACE_SM))
        .items_center()
        .child(http_status_badge)
        .child(render_switch(
            "switch-http-api",
            http_cfg.enabled && running_port.is_some(),
            lang,
            t,
            |this, _, _, cx| toggle_http_api_enabled(this, cx),
            cx,
        ));

    // Port editor / stepper child row
    let port_controls = h_flex()
        .flex_wrap()
        .gap(px(SPACE_XS))
        .items_center()
        .child(render_action_button(
            "settings-port-dec",
            "−",
            false,
            false,
            t,
            |this, _, window, cx| apply_http_port_delta(this, -1, window, cx),
            cx,
        ))
        .child(
            div()
                .w(px(88.))
                .child(Input::new(&shell.settings_state.port_input)),
        )
        .child(render_action_button(
            "settings-port-inc",
            "+",
            false,
            false,
            t,
            |this, _, window, cx| apply_http_port_delta(this, 1, window, cx),
            cx,
        ))
        .child(render_action_button(
            "settings-port-apply",
            tr(lang, StrKey::SettingsPortApply),
            false,
            false,
            t,
            |this, _, window, cx| apply_http_port_from_input(this, window, cx),
            cx,
        ));

    let port_row = render_expander_child_row(
        "settings-row-http-port",
        tr(lang, StrKey::SettingsPortTitle),
        fmt_settings_port_desc(lang, http_cfg.port),
        port_controls.into_any_element(),
        should_wrap_card_control(window_width, rail_width, 260.0),
        hi == Some("agent-http-port"),
        t,
    );

    // Bearer Token child row
    let raw_token = http_cfg.token.clone().unwrap_or_default();
    let token_display = if raw_token.is_empty() {
        tr(lang, StrKey::SettingsTokenEmpty).to_owned()
    } else if shell.settings_state.token_revealed {
        raw_token.clone()
    } else {
        let tail = raw_token
            .get(raw_token.len().saturating_sub(6)..)
            .unwrap_or("");
        format!("••••••••••••••••••••••••{tail}")
    };
    let copy_token_label = if shell.settings_state.copied_feedback == Some("token") {
        tr(lang, StrKey::CommonCopied)
    } else {
        tr(lang, StrKey::CommonCopy)
    };
    let token_to_copy = raw_token.clone();
    let token_controls = h_flex()
        .flex_wrap()
        .gap(px(SPACE_XS))
        .items_center()
        .child(render_action_button(
            "settings-token-reveal",
            if shell.settings_state.token_revealed {
                tr(lang, StrKey::SettingsTokenHide)
            } else {
                tr(lang, StrKey::SettingsTokenShow)
            },
            false,
            false,
            t,
            |this, _, _, cx| {
                this.settings_state.token_revealed = !this.settings_state.token_revealed;
                cx.notify();
            },
            cx,
        ))
        .child(render_action_button(
            "settings-token-copy",
            copy_token_label,
            false,
            false,
            t,
            move |this, _, _, cx| {
                if token_to_copy.is_empty() {
                    this.set_error(Some(match this.language() {
                        LanguagePref::ZhCn => "当前没有可复制的令牌，请先生成".into(),
                        LanguagePref::En => "No token to copy yet — generate one first".into(),
                    }));
                    cx.notify();
                } else {
                    let notice = match this.language() {
                        LanguagePref::ZhCn => "已复制 Bearer 令牌",
                        LanguagePref::En => "Copied Bearer token",
                    };
                    copy_text_with_feedback(this, token_to_copy.clone(), "token", notice, cx);
                }
            },
            cx,
        ))
        .child(render_action_button(
            "settings-token-reset",
            tr(lang, StrKey::SettingsTokenReset),
            false,
            true,
            t,
            |this, _, _, cx| reset_http_token(this, cx),
            cx,
        ));

    let token_row = render_expander_child_row(
        "settings-row-http-token",
        tr(lang, StrKey::SettingsTokenTitle),
        token_display,
        token_controls.into_any_element(),
        should_wrap_card_control(window_width, rail_width, 250.0),
        hi == Some("agent-http-token"),
        t,
    );

    let http_expander = render_setting_expander(
        "settings-card-http-api",
        "settings-header-http-api",
        EXPANDER_HTTP_API,
        "⇄",
        tr(lang, StrKey::SettingsHttpTitle),
        tr(lang, StrKey::SettingsHttpDesc),
        Some(http_header_trailing.into_any_element()),
        shell.settings_state.is_expanded(EXPANDER_HTTP_API),
        should_wrap_card_control(window_width, rail_width, 240.0),
        hi == Some("agent-http-api"),
        vec![port_row.into_any_element(), token_row.into_any_element()],
        t,
        cx,
    );

    // --- Card 1 (scroll_index = 2): Global Agent Permission Policy Expander ---
    let policy_summary = format!(
        "HTTP L1: {} · L2: {}",
        if policy.allow_l1_http {
            tr(lang, StrKey::CommonOn)
        } else {
            tr(lang, StrKey::CommonOff)
        },
        if policy.allow_l2 {
            tr(lang, StrKey::CommonOn)
        } else {
            tr(lang, StrKey::CommonOff)
        }
    );
    let policy_expander = render_setting_expander(
        "settings-card-agent-policy",
        "settings-header-agent-policy",
        EXPANDER_AGENT_POLICY,
        "⛨",
        tr(lang, StrKey::SettingsPolicyTitle),
        tr(lang, StrKey::SettingsPolicyDesc),
        Some(
            render_status_badge(
                policy_summary,
                if policy.allow_l2 {
                    t.warning()
                } else {
                    t.info()
                },
            )
            .into_any_element(),
        ),
        shell.settings_state.is_expanded(EXPANDER_AGENT_POLICY),
        should_wrap_card_control(window_width, rail_width, 160.0),
        false,
        vec![
            render_expander_child_row(
                "settings-row-allow-l1-http",
                tr(lang, StrKey::SettingsAllowL1Title),
                tr(lang, StrKey::SettingsAllowL1Desc),
                render_switch(
                    "switch-allow-l1-http",
                    policy.allow_l1_http,
                    lang,
                    t,
                    |this, _, _, cx| toggle_allow_l1_http(this, cx),
                    cx,
                )
                .into_any_element(),
                should_wrap_card_control(window_width, rail_width, 72.0),
                hi == Some("agent-allow-l1-http"),
                t,
            )
            .into_any_element(),
            render_expander_child_row(
                "settings-row-allow-l2",
                tr(lang, StrKey::SettingsAllowL2Title),
                tr(lang, StrKey::SettingsAllowL2Desc),
                render_switch(
                    "switch-allow-l2",
                    policy.allow_l2,
                    lang,
                    t,
                    |this, _, _, cx| toggle_allow_l2(this, cx),
                    cx,
                )
                .into_any_element(),
                should_wrap_card_control(window_width, rail_width, 72.0),
                hi == Some("agent-allow-l2"),
                t,
            )
            .into_any_element(),
            render_expander_child_row(
                "settings-row-auto-safety-snapshot",
                tr(lang, StrKey::SettingsAutoSafetyTitle),
                tr(lang, StrKey::SettingsAutoSafetyDesc),
                render_switch(
                    "switch-auto-safety-snapshot",
                    policy.auto_safety_snapshot,
                    lang,
                    t,
                    |this, _, _, cx| toggle_auto_safety_snapshot(this, cx),
                    cx,
                )
                .into_any_element(),
                should_wrap_card_control(window_width, rail_width, 72.0),
                hi == Some("agent-auto-safety-snapshot"),
                t,
            )
            .into_any_element(),
        ],
        t,
        cx,
    );

    // --- Card 2 (scroll_index = 3): Per-Client Permission Table Expander ---
    let clients = merged_agent_clients(&policy, &shell.settings_state.audit_entries);
    let mut client_children: Vec<AnyElement> = Vec::new();
    client_children.push(
        render_expander_body_block(
            "settings-clients-add-bar",
            false,
            t,
            h_flex()
                .w_full()
                .gap(px(SPACE_SM))
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(160.))
                        .child(Input::new(&shell.settings_state.add_client_input).cleanable(true)),
                )
                .child(render_action_button(
                    "settings-client-add-btn",
                    tr(lang, StrKey::SettingsAddClientBtn),
                    false,
                    false,
                    t,
                    |this, _, window, cx| {
                        let name = this
                            .settings_state
                            .add_client_input
                            .read(cx)
                            .value()
                            .trim()
                            .to_owned();
                        if name.is_empty() {
                            return;
                        }
                        if let Some(svc) = this.service_arc() {
                            let mut next = svc.config().agent_policy;
                            next.clients
                                .entry(name.clone())
                                .or_insert_with(ClientPermission::default);
                            match svc.set_agent_policy(next) {
                                Ok(()) => {
                                    this.settings_state.add_client_input.update(cx, |s, cx| {
                                        s.set_value("", window, cx);
                                    });
                                    this.set_notice(Some(match this.language() {
                                        LanguagePref::ZhCn => {
                                            format!("已添加客户端权限条目：{name}")
                                        }
                                        LanguagePref::En => {
                                            format!("Added client permission entry: {name}")
                                        }
                                    }));
                                    this.set_error(None);
                                }
                                Err(err) => this.set_error(Some(err.to_string())),
                            }
                            cx.notify();
                        }
                    },
                    cx,
                ))
                .into_any_element(),
        )
        .into_any_element(),
    );

    for (idx, client_id) in clients.iter().enumerate() {
        let override_perm = policy
            .clients
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(client_id))
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        let default_l1 = if client_id.to_ascii_lowercase().starts_with("http:") {
            policy.allow_l1_http
        } else {
            policy.allow_reversible_mutations
        };
        let eff_l1 = override_perm.allow_l1.unwrap_or(default_l1);
        let eff_l2 = override_perm
            .allow_l2
            .unwrap_or(policy.allow_l2 || policy.allow_destructive_mutations);

        let l1_label = match override_perm.allow_l1 {
            Some(true) => tr(lang, StrKey::SettingsL1Allow),
            Some(false) => tr(lang, StrKey::SettingsL1Deny),
            None => {
                if default_l1 {
                    tr(lang, StrKey::SettingsL1DefaultOn)
                } else {
                    tr(lang, StrKey::SettingsL1DefaultOff)
                }
            }
        };
        let l2_label = match override_perm.allow_l2 {
            Some(true) => tr(lang, StrKey::SettingsL2Allow),
            Some(false) => tr(lang, StrKey::SettingsL2Deny),
            None => {
                if eff_l2 {
                    tr(lang, StrKey::SettingsL2DefaultOn)
                } else {
                    tr(lang, StrKey::SettingsL2DefaultOff)
                }
            }
        };

        let c_l1 = client_id.clone();
        let c_l2 = client_id.clone();
        let c_reset = client_id.clone();
        let has_override = override_perm.allow_l1.is_some() || override_perm.allow_l2.is_some();

        let controls = h_flex()
            .flex_wrap()
            .gap(px(SPACE_XS))
            .items_center()
            .child(render_option_pill(
                ("settings-client-l1", idx),
                l1_label,
                eff_l1,
                t,
                move |this, _, _, cx| set_client_l1_override(this, c_l1.clone(), !eff_l1, cx),
                cx,
            ))
            .child(render_option_pill(
                ("settings-client-l2", idx),
                l2_label,
                eff_l2,
                t,
                move |this, _, _, cx| set_client_l2_override(this, c_l2.clone(), !eff_l2, cx),
                cx,
            ))
            .when(has_override, |el| {
                el.child(render_action_button(
                    ("settings-client-reset", idx),
                    tr(lang, StrKey::SettingsClientReset),
                    false,
                    false,
                    t,
                    move |this, _, _, cx| {
                        if let Some(svc) = this.service_arc() {
                            let mut next = svc.config().agent_policy;
                            next.clients
                                .retain(|k, _| !k.eq_ignore_ascii_case(&c_reset));
                            if let Err(err) = svc.set_agent_policy(next) {
                                this.set_error(Some(err.to_string()));
                            } else {
                                this.set_notice(Some(match this.language() {
                                    LanguagePref::ZhCn => format!("已恢复 {c_reset} 为默认权限"),
                                    LanguagePref::En => {
                                        format!("Reset {c_reset} to inherited permissions")
                                    }
                                }));
                            }
                            cx.notify();
                        }
                    },
                    cx,
                ))
            });

        client_children.push(
            render_expander_child_row(
                ("settings-client-row", idx),
                client_id.clone(),
                if has_override {
                    tr(lang, StrKey::SettingsClientHasOverride)
                } else {
                    tr(lang, StrKey::SettingsClientInherited)
                },
                controls.into_any_element(),
                should_wrap_card_control(window_width, rail_width, 260.0),
                false,
                t,
            )
            .into_any_element(),
        );
    }

    let clients_expander = render_setting_expander(
        "settings-card-agent-clients",
        "settings-header-agent-clients",
        EXPANDER_AGENT_CLIENTS,
        "◎",
        tr(lang, StrKey::SettingsClientsTitle),
        tr(lang, StrKey::SettingsClientsDesc),
        Some(
            div()
                .type_meta()
                .font_features(tnum.clone())
                .text_color(t.muted.color())
                .child(fmt_settings_clients_count(lang, clients.len()))
                .into_any_element(),
        ),
        shell.settings_state.is_expanded(EXPANDER_AGENT_CLIENTS),
        should_wrap_card_control(window_width, rail_width, 100.0),
        hi == Some("agent-clients"),
        client_children,
        t,
        cx,
    );

    // --- Card 3 (scroll_index = 4): MCP One-Click Config Snippets Expander ---
    let selected_mcp = shell.settings_state.mcp_client_tab;
    let wfm_path = resolve_wfm_exe_path();
    let snippet = generate_mcp_client_config(selected_mcp, &wfm_path);
    let snippet_copy_header = snippet.clone();
    let snippet_copy_body = snippet.clone();
    let copied_mcp = shell.settings_state.copied_feedback == Some("mcp");

    let mut mcp_tabs = h_flex().flex_wrap().gap(px(SPACE_XS)).items_center();
    for (idx, (key, label)) in MCP_CLIENTS.into_iter().enumerate() {
        mcp_tabs = mcp_tabs.child(render_option_pill(
            ("settings-mcp-tab", idx),
            label,
            selected_mcp == key,
            t,
            move |this, _, _, cx| {
                this.settings_state.mcp_client_tab = key;
                cx.notify();
            },
            cx,
        ));
    }

    let mcp_body = render_expander_body_block(
        "settings-mcp-body",
        false,
        t,
        v_flex()
            .w_full()
            .gap(px(SPACE_SM))
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_SM))
                    .child(mcp_tabs)
                    .child(render_action_button(
                        "settings-mcp-copy-body",
                        if copied_mcp {
                            tr(lang, StrKey::CommonCopied)
                        } else {
                            tr(lang, StrKey::SettingsMcpCopy)
                        },
                        true,
                        false,
                        t,
                        move |this, _, _, cx| {
                            let notice = match this.language() {
                                LanguagePref::ZhCn => "已复制 MCP 配置片段到剪贴板",
                                LanguagePref::En => "Copied MCP config snippet to clipboard",
                            };
                            copy_text_with_feedback(
                                this,
                                snippet_copy_body.clone(),
                                "mcp",
                                notice,
                                cx,
                            );
                        },
                        cx,
                    )),
            )
            .child(
                div()
                    .w_full()
                    .p(px(SPACE_MD))
                    .rounded(px(RADIUS_CONTROL))
                    .bg(t.tile_bg.color())
                    .border_1()
                    .border_color(t.border.color())
                    .type_code()
                    .text_color(t.ink.color())
                    .child(snippet),
            )
            .into_any_element(),
    );

    let mcp_expander = render_setting_expander(
        "settings-card-mcp-config",
        "settings-header-mcp-config",
        EXPANDER_MCP_CONFIG,
        "⌘",
        tr(lang, StrKey::SettingsMcpTitle),
        tr(lang, StrKey::SettingsMcpDesc),
        Some(
            render_action_button(
                "settings-mcp-copy-header",
                if copied_mcp {
                    tr(lang, StrKey::CommonCopied)
                } else {
                    tr(lang, StrKey::SettingsMcpCopyCurrent)
                },
                false,
                false,
                t,
                move |this, _, _, cx| {
                    let notice = match this.language() {
                        LanguagePref::ZhCn => "已复制 MCP 配置片段到剪贴板",
                        LanguagePref::En => "Copied MCP config snippet to clipboard",
                    };
                    copy_text_with_feedback(this, snippet_copy_header.clone(), "mcp", notice, cx);
                },
                cx,
            )
            .into_any_element(),
        ),
        shell.settings_state.is_expanded(EXPANDER_MCP_CONFIG),
        should_wrap_card_control(window_width, rail_width, 130.0),
        hi == Some("agent-mcp-config"),
        vec![mcp_body.into_any_element()],
        t,
        cx,
    );

    // --- Card 4 (scroll_index = 5): Audit Log Viewer Expander ---
    let audit_total = shell.settings_state.audit_total;
    let audit_offset = shell.settings_state.audit_offset;
    let total_pages = audit_total.div_ceil(AUDIT_PAGE_SIZE).max(1);
    let current_page = (audit_offset / AUDIT_PAGE_SIZE) + 1;
    let has_prev = audit_offset > 0;
    let has_next = audit_offset + AUDIT_PAGE_SIZE < audit_total;

    let mut audit_children: Vec<AnyElement> = Vec::new();
    audit_children.push(
        render_expander_body_block(
            "settings-audit-filter-bar",
            false,
            t,
            h_flex()
                .w_full()
                .flex_wrap()
                .gap(px(SPACE_SM))
                .items_center()
                .child(
                    div().flex_1().min_w(px(140.)).child(
                        Input::new(&shell.settings_state.audit_action_input).cleanable(true),
                    ),
                )
                .child(
                    div().flex_1().min_w(px(140.)).child(
                        Input::new(&shell.settings_state.audit_client_input).cleanable(true),
                    ),
                )
                .child(render_action_button(
                    "settings-audit-filter-apply",
                    tr(lang, StrKey::ToolbarFilter),
                    false,
                    false,
                    t,
                    |this, _, _, cx| {
                        this.settings_state.audit_offset = 0;
                        refresh_audit_log(this, cx);
                    },
                    cx,
                ))
                .child(render_action_button(
                    "settings-audit-filter-clear",
                    tr(lang, StrKey::CommonReset),
                    false,
                    false,
                    t,
                    |this, _, window, cx| clear_audit_filters(this, window, cx),
                    cx,
                ))
                .into_any_element(),
        )
        .into_any_element(),
    );

    if shell.settings_state.audit_entries.is_empty() {
        audit_children.push(
            render_expander_body_block(
                "settings-audit-empty",
                false,
                t,
                div()
                    .type_meta()
                    .text_color(t.muted.color())
                    .child(tr(lang, StrKey::SettingsAuditEmpty))
                    .into_any_element(),
            )
            .into_any_element(),
        );
    } else {
        for (idx, entry) in shell.settings_state.audit_entries.iter().enumerate() {
            let status_badge = if entry.success {
                render_status_badge(tr(lang, StrKey::SettingsAuditSuccess), t.success())
            } else {
                render_status_badge(
                    entry.error_code.as_deref().unwrap_or("error").to_owned(),
                    t.danger_badge(),
                )
            };
            let client_str = entry.client_name.as_deref().unwrap_or("-").to_owned();
            let snapshot_part = entry
                .safety_snapshot
                .as_deref()
                .map(|s| format!(" · {}: {s}", tr(lang, StrKey::BadgeSafety)))
                .unwrap_or_default();

            audit_children.push(
                render_expander_child_row(
                    ("settings-audit-row", idx),
                    format!(
                        "{}  ·  {}  [{} / {}]",
                        format_audit_timestamp(&entry.timestamp),
                        entry.action,
                        entry.channel,
                        client_str
                    ),
                    format!("{}{}", entry.target_summary, snapshot_part),
                    status_badge.into_any_element(),
                    should_wrap_card_control(window_width, rail_width, 120.0),
                    false,
                    t,
                )
                .into_any_element(),
            );
        }
    }

    audit_children.push(
        render_expander_body_block(
            "settings-audit-pagination",
            false,
            t,
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(px(SPACE_SM))
                .child(
                    div()
                        .type_meta()
                        .font_features(tnum.clone())
                        .text_color(t.muted.color())
                        .child(fmt_settings_audit_page(
                            lang,
                            current_page,
                            total_pages,
                            audit_total,
                        )),
                )
                .child(
                    h_flex()
                        .gap(px(SPACE_XS))
                        .items_center()
                        .when(has_prev, |el| {
                            el.child(render_action_button(
                                "settings-audit-prev",
                                tr(lang, StrKey::SettingsAuditPrev),
                                false,
                                false,
                                t,
                                |this, _, _, cx| paginate_audit_log(this, false, cx),
                                cx,
                            ))
                        })
                        .when(has_next, |el| {
                            el.child(render_action_button(
                                "settings-audit-next",
                                tr(lang, StrKey::SettingsAuditNext),
                                false,
                                false,
                                t,
                                |this, _, _, cx| paginate_audit_log(this, true, cx),
                                cx,
                            ))
                        }),
                )
                .into_any_element(),
        )
        .into_any_element(),
    );

    let audit_header_trailing = h_flex()
        .gap(px(SPACE_SM))
        .items_center()
        .child(
            div()
                .type_meta()
                .font_features(tnum)
                .text_color(t.muted.color())
                .child(fmt_settings_audit_count(lang, audit_total)),
        )
        .child(render_action_button(
            "settings-audit-refresh",
            tr(lang, StrKey::CommonRefresh),
            false,
            false,
            t,
            |this, _, _, cx| refresh_audit_log(this, cx),
            cx,
        ));

    let audit_expander = render_setting_expander(
        "settings-card-audit-log",
        "settings-header-audit-log",
        EXPANDER_AUDIT_LOG,
        "☰",
        tr(lang, StrKey::SettingsAuditTitle),
        tr(lang, StrKey::SettingsAuditDesc),
        Some(audit_header_trailing.into_any_element()),
        shell.settings_state.is_expanded(EXPANDER_AUDIT_LOG),
        should_wrap_card_control(window_width, rail_width, 130.0),
        hi == Some("agent-audit-log"),
        audit_children,
        t,
        cx,
    );

    vec![
        http_expander.into_any_element(),
        policy_expander.into_any_element(),
        clients_expander.into_any_element(),
        mcp_expander.into_any_element(),
        audit_expander.into_any_element(),
    ]
}

// ---------------------------------------------------------------------------
// Section 4: 语言 (Language)
// ---------------------------------------------------------------------------

pub fn render_language_section(
    shell: &AppShell,
    window_width: f32,
    rail_width: f32,
    cx: &mut Context<AppShell>,
) -> Vec<AnyElement> {
    let t = cx.global::<UiTheme>().tokens;
    let hi = shell.settings_state.highlighted_entry_id;
    let current_lang = shell.language();

    let mut pills = h_flex().flex_wrap().gap(px(SPACE_XS)).items_center();
    for (idx, lang) in LanguagePref::ALL.into_iter().enumerate() {
        pills = pills.child(render_option_pill(
            ("settings-lang-opt", idx),
            language_label(lang),
            current_lang == lang,
            t,
            move |this, _, window, cx| set_language_pref(this, lang, window, cx),
            cx,
        ));
    }

    let card = render_setting_card(
        "settings-card-language",
        "文",
        tr(current_lang, StrKey::SettingsLanguageTitle),
        tr(current_lang, StrKey::SettingsLanguageDesc),
        pills.into_any_element(),
        should_wrap_card_control(window_width, rail_width, 280.0),
        hi == Some("language-pref"),
        t,
    );

    vec![card.into_any_element()]
}

// ---------------------------------------------------------------------------
// Section 5: 系统 (System)
// ---------------------------------------------------------------------------

pub fn render_system_section(
    shell: &AppShell,
    window_width: f32,
    rail_width: f32,
    cx: &mut Context<AppShell>,
) -> Vec<AnyElement> {
    let t = cx.global::<UiTheme>().tokens;
    let hi = shell.settings_state.highlighted_entry_id;
    let lang = shell.language();
    let system = shell
        .service_arc()
        .map(|svc| svc.config().system)
        .unwrap_or_default();

    let single_instance_card = render_setting_card(
        "settings-card-single-instance",
        "▣",
        tr(lang, StrKey::SettingsSingleInstanceTitle),
        tr(lang, StrKey::SettingsSingleInstanceDesc),
        render_switch(
            "switch-single-instance",
            system.single_instance,
            lang,
            t,
            |this, _, _, cx| toggle_single_instance(this, cx),
            cx,
        )
        .into_any_element(),
        should_wrap_card_control(window_width, rail_width, 72.0),
        hi == Some("system-single-instance"),
        t,
    );

    let close_to_tray_card = render_setting_card(
        "settings-card-close-to-tray",
        "⌵",
        tr(lang, StrKey::SettingsCloseToTrayTitle),
        tr(lang, StrKey::SettingsCloseToTrayDesc),
        render_switch(
            "switch-close-to-tray",
            system.close_to_tray,
            lang,
            t,
            |this, _, _, cx| toggle_close_to_tray(this, cx),
            cx,
        )
        .into_any_element(),
        should_wrap_card_control(window_width, rail_width, 72.0),
        hi == Some("system-close-to-tray"),
        t,
    );

    let autostart_card = render_setting_card(
        "settings-card-autostart",
        "↻",
        tr(lang, StrKey::SettingsAutostartTitle),
        tr(lang, StrKey::SettingsAutostartDesc),
        render_switch(
            "switch-autostart",
            system.autostart,
            lang,
            t,
            |this, _, _, cx| toggle_autostart(this, cx),
            cx,
        )
        .into_any_element(),
        should_wrap_card_control(window_width, rail_width, 72.0),
        hi == Some("system-autostart"),
        t,
    );

    let scan_sources_expander = render_setting_expander(
        "settings-card-scan-sources",
        "settings-header-scan-sources",
        EXPANDER_SCAN_SOURCES,
        "⌕",
        tr(lang, StrKey::SettingsScanSourcesTitle),
        tr(lang, StrKey::SettingsScanSourcesDesc),
        None,
        shell.settings_state.is_expanded(EXPANDER_SCAN_SOURCES),
        false,
        false,
        vec![
            render_expander_child_row(
                "settings-row-scan-system",
                tr(lang, StrKey::SettingsScanSystemTitle),
                tr(lang, StrKey::SettingsScanSystemDesc),
                render_switch(
                    "switch-scan-system-fonts",
                    system.scan_system_fonts,
                    lang,
                    t,
                    |this, _, _, cx| toggle_scan_system_fonts(this, cx),
                    cx,
                )
                .into_any_element(),
                should_wrap_card_control(window_width, rail_width, 72.0),
                hi == Some("system-scan-system-fonts"),
                t,
            )
            .into_any_element(),
            render_expander_child_row(
                "settings-row-scan-user",
                tr(lang, StrKey::SettingsScanUserTitle),
                tr(lang, StrKey::SettingsScanUserDesc),
                render_switch(
                    "switch-scan-user-fonts",
                    system.scan_user_fonts,
                    lang,
                    t,
                    |this, _, _, cx| toggle_scan_user_fonts(this, cx),
                    cx,
                )
                .into_any_element(),
                should_wrap_card_control(window_width, rail_width, 72.0),
                hi == Some("system-scan-user-fonts"),
                t,
            )
            .into_any_element(),
        ],
        t,
        cx,
    );

    vec![
        single_instance_card.into_any_element(),
        close_to_tray_card.into_any_element(),
        autostart_card.into_any_element(),
        scan_sources_expander.into_any_element(),
    ]
}
