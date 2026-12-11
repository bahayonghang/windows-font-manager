//! Live-wired rendering for all 5 Settings sections:
//! 1. 外观 (Appearance)
//! 2. 字体库与注册表修复 (Libraries & Registry Repair)
//! 3. AI Agent 与本地服务 (AI Agent, HTTP API, Per-Client Policy, MCP Snippets, Audit Log)
//! 4. 语言 (Language)
//! 5. 系统 (System)

use std::path::Path;

use font_core::activator::RepairActionKind;
use font_core::model::{AccentPreset, BackdropPref, ClientPermission, LanguagePref, ThemeModePref};
use gpui_kit::component::input::Input;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use wfm::generate_mcp_client_config;

use crate::shell::AppShell;
use crate::theme::{self, RADIUS_CONTROL, SPACE_MD, SPACE_SM, SPACE_XS, TypeScale, UiTheme};
use crate::views::settings::index::{
    EXPANDER_AGENT_CLIENTS, EXPANDER_AGENT_POLICY, EXPANDER_AUDIT_LOG, EXPANDER_BACKDROP,
    EXPANDER_HTTP_API, EXPANDER_LIBRARIES, EXPANDER_MCP_CONFIG, EXPANDER_REGISTRY_REPAIR,
    EXPANDER_SCAN_SOURCES, available_backdrop_options, backdrop_override_reason,
    merged_agent_clients, resolve_wfm_exe_path, should_wrap_card_control,
};
use crate::views::settings::widgets::{
    render_action_button, render_expander_body_block, render_expander_child_row,
    render_option_pill, render_setting_card, render_setting_expander, render_status_badge,
    render_switch,
};
use crate::views::settings::{
    AUDIT_PAGE_SIZE, MCP_CLIENTS, apply_http_port_delta, apply_http_port_from_input,
    clear_audit_filters, copy_text_with_feedback, open_folder_in_explorer, paginate_audit_log,
    refresh_audit_log, reset_http_token, run_registry_repair_dry_run, set_accent_preset,
    set_backdrop_pref, set_client_l1_override, set_client_l2_override, set_language_pref,
    set_theme_mode_pref, toggle_allow_l1_http, toggle_allow_l2, toggle_auto_safety_snapshot,
    toggle_autostart, toggle_close_to_tray, toggle_http_api_enabled, toggle_reduce_transparency,
    toggle_scan_system_fonts, toggle_scan_user_fonts, toggle_single_instance,
};
use crate::views::trash::{detach_library, switch_active_library, trigger_add_library_picker};

fn theme_label(mode: ThemeModePref) -> &'static str {
    match mode {
        ThemeModePref::System => "跟随系统",
        ThemeModePref::Light => "浅色",
        ThemeModePref::Dark => "深色",
        ThemeModePref::Oled => "OLED 纯黑",
    }
}

fn backdrop_label(pref: BackdropPref) -> &'static str {
    match pref {
        BackdropPref::Mica => "Mica",
        BackdropPref::MicaAlt => "Mica Alt",
        BackdropPref::Solid => "纯色",
    }
}

fn accent_label(preset: AccentPreset) -> &'static str {
    match preset {
        AccentPreset::FluentBlue => "流光蓝",
        AccentPreset::Terracotta => "赤陶橙",
        AccentPreset::Emerald => "祖母绿",
        AccentPreset::Violet => "紫罗兰",
        AccentPreset::Rose => "玫瑰红",
        AccentPreset::Graphite => "石墨灰",
    }
}

fn language_label(lang: LanguagePref) -> &'static str {
    match lang {
        LanguagePref::ZhCn => "简体中文 (zh-CN)",
        LanguagePref::En => "English (en)",
    }
}

fn repair_kind_label(kind: RepairActionKind) -> &'static str {
    match kind {
        RepairActionKind::RemoveDuplicate => "删除重复项",
        RepairActionKind::CompactOrphanNumber => "压缩孤立编号",
        RepairActionKind::RemoveBrokenTarget => "清理失效路径",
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
    let hi = shell.settings_state.highlighted_entry_id;

    // Card 0 (scroll_index = 1): Theme mode
    let mut theme_pills = h_flex().flex_wrap().gap(px(SPACE_XS)).items_center();
    for (idx, mode) in ThemeModePref::ALL.into_iter().enumerate() {
        let selected = appearance.theme == mode;
        theme_pills = theme_pills.child(render_option_pill(
            ("settings-theme-mode", idx),
            theme_label(mode),
            selected,
            t,
            move |this, _, window, cx| set_theme_mode_pref(this, mode, window, cx),
            cx,
        ));
    }
    let theme_card = render_setting_card(
        "settings-card-theme",
        "◐",
        "主题模式",
        "实时应用浅色、深色、跟随系统或 OLED 纯黑配色并写入 config.json",
        theme_pills.into_any_element(),
        should_wrap_card_control(window_width, rail_width, 320.0),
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
            backdrop_label(pref),
            selected,
            t,
            move |this, _, window, cx| set_backdrop_pref(this, pref, window, cx),
            cx,
        ));
    }

    let backdrop_desc = if win10_only {
        format!(
            "当前系统（Build {}）仅支持不透明分层表面，已隐藏 Mica / Mica Alt",
            facts
                .os_build
                .map(|b| b.to_string())
                .unwrap_or_else(|| "未知".into())
        )
    } else {
        format!(
            "当前生效材质：{}（点击展开查看减弱透明与系统动态效果状态）",
            active_material.label()
        )
    };

    let mut backdrop_children: Vec<AnyElement> = Vec::new();
    if let Some(reason) = backdrop_override_reason(&facts, &appearance) {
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
                            .child("不透明覆盖生效"),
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
            "应用内减弱透明 (reduce_transparency)",
            "关闭半透明玻璃表面，全部区域改用预合成的不透明配色（alpha = 1.0）",
            render_switch(
                "switch-reduce-transparency",
                appearance.reduce_transparency,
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
        render_status_badge("已开启（跟随系统）", t.info())
    } else {
        render_status_badge(
            "未开启（正常动态）",
            t.tag_tint(font_core::model::TagColorKey::Gray),
        )
    };
    backdrop_children.push(
        render_expander_child_row(
            "settings-row-reduce-motion",
            "系统减弱动态效果 (reduce_motion)",
            "读取 Windows 客户端动画开关，界面自动尊重系统辅助功能设置",
            motion_badge.into_any_element(),
            should_wrap_card_control(window_width, rail_width, 140.0),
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
        "窗口材质 (backdrop)",
        backdrop_desc,
        Some(backdrop_pills.into_any_element()),
        shell.settings_state.is_expanded(EXPANDER_BACKDROP),
        should_wrap_card_control(window_width, rail_width, 220.0),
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
                        .child(accent_label(preset)),
                ),
        );
    }
    let accent_card = render_setting_card(
        "settings-card-accent",
        "◈",
        "强调色（Colourway Dial）",
        "6 套预校准强调色，全模式满足 WCAG 2.2 AA 对比度标准",
        swatches.into_any_element(),
        should_wrap_card_control(window_width, rail_width, 460.0),
        hi == Some("appearance-accent-preset"),
        t,
    );

    vec![
        theme_card.into_any_element(),
        backdrop_expander.into_any_element(),
        accent_card.into_any_element(),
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
    let libraries = &shell.trash_state.libraries;
    let active_id = shell.trash_state.active_library_id.as_deref();

    // Card 0 (scroll_index = 1): Multi-Library expander
    let add_btn = render_action_button(
        "settings-add-library",
        "+ 添加字体库",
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
            actions = actions.child(render_status_badge("当前活动", t.success()));
        } else {
            actions = actions.child(render_action_button(
                ("settings-lib-switch", idx),
                "切换",
                false,
                false,
                t,
                move |this, _, _, cx| switch_active_library(this, switch_id.clone(), cx),
                cx,
            ));
        }
        actions = actions.child(render_action_button(
            ("settings-lib-open", idx),
            "打开目录",
            false,
            false,
            t,
            move |this, _, _, cx| open_folder_in_explorer(this, &open_path, cx),
            cx,
        ));
        if can_detach {
            actions = actions.child(render_action_button(
                ("settings-lib-detach", idx),
                "移除",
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
        "多字体库目录 (libraries)",
        format!(
            "已配置 {} 个字体库；移除仅从列表解绑，绝不删除磁盘字体文件",
            libraries.len()
        ),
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
        render_status_badge("便携模式", t.info())
    } else {
        render_status_badge("标准模式", t.tag_tint(font_core::model::TagColorKey::Gray))
    };
    let open_data_root = data_root_path.clone();
    let data_root_trailing = h_flex()
        .flex_wrap()
        .gap(px(SPACE_SM))
        .items_center()
        .child(mode_badge)
        .child(render_action_button(
            "settings-open-data-root",
            "打开数据目录",
            false,
            false,
            t,
            move |this, _, _, cx| open_folder_in_explorer(this, &open_data_root, cx),
            cx,
        ));
    let data_root_card = render_setting_card(
        "settings-card-data-root",
        "⌂",
        "数据目录与运行模式",
        data_root_path.display().to_string(),
        data_root_trailing.into_any_element(),
        should_wrap_card_control(window_width, rail_width, 210.0),
        hi == Some("libraries-data-root"),
        t,
    );

    // Card 2 (scroll_index = 3): Registry Repair workflow expander
    let dry_run_btn = render_action_button(
        "settings-repair-dry-run",
        "预检扫描 (Dry Run)",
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
                        .child("点击上方“预检扫描 (Dry Run)”检查 HKCU\\Software\\Microsoft\\Windows NT\\CurrentVersion\\Fonts 中的重复项、孤立编号（如 (2)/(3)）及失效文件路径；预检不会写入注册表。")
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
                                    .child("未发现异常"),
                            )
                            .child(
                                div()
                                    .type_meta()
                                    .text_color(ok.fg.color())
                                    .child("当前 HKCU 字体注册表整洁，无需修复。"),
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
                    .unwrap_or_else(|| "无备份文件".into());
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
                                                    .child(format!(
                                                        "已完成修复：共应用 {} 项变更",
                                                        report.applied_count
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .type_code()
                                                    .text_color(ok.fg.color())
                                                    .child(format!("备份路径：{backup_str}")),
                                            ),
                                    )
                                    .when_some(backup_dir, |el, dir| {
                                        el.child(render_action_button(
                                            "settings-repair-open-backup",
                                            "打开备份目录",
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
                // Dry run found planned actions: list each action + show "备份并执行修复" button.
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
                            render_status_badge(repair_kind_label(act.kind), t.warning())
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
                                    .child(format!(
                                        "发现 {} 项可修复异常，执行前将自动在 backups/ 生成带时间戳的 JSON 备份。",
                                        report.actions.len()
                                    )),
                            )
                            .child(render_action_button(
                                "settings-repair-apply-btn",
                                "备份并执行修复",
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
        "修复重复字体名 (repair_registry)",
        "预检扫描并备份修复 HKCU 字体注册表中的重复名、孤立编号与失效路径",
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
        render_status_badge(format!("运行中 127.0.0.1:{port}"), t.success())
    } else {
        render_status_badge("已停止", t.tag_tint(font_core::model::TagColorKey::Gray))
    };
    let http_header_trailing = h_flex()
        .gap(px(SPACE_SM))
        .items_center()
        .child(http_status_badge)
        .child(render_switch(
            "switch-http-api",
            http_cfg.enabled && running_port.is_some(),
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
            "应用端口",
            false,
            false,
            t,
            |this, _, window, cx| apply_http_port_from_input(this, window, cx),
            cx,
        ));

    let port_row = render_expander_child_row(
        "settings-row-http-port",
        "监听端口 (port)",
        format!(
            "仅绑定 127.0.0.1 回环地址（当前配置：{}；修改后若服务已开启将自动重启）",
            http_cfg.port
        ),
        port_controls.into_any_element(),
        should_wrap_card_control(window_width, rail_width, 260.0),
        hi == Some("agent-http-port"),
        t,
    );

    // Bearer Token child row
    let raw_token = http_cfg.token.clone().unwrap_or_default();
    let token_display = if raw_token.is_empty() {
        "尚未生成（开启服务或点击“重置令牌”生成）".to_owned()
    } else if shell.settings_state.token_revealed {
        raw_token.clone()
    } else {
        let tail = raw_token
            .get(raw_token.len().saturating_sub(6)..)
            .unwrap_or("");
        format!("••••••••••••••••••••••••{tail}")
    };
    let copy_token_label = if shell.settings_state.copied_feedback == Some("token") {
        "已复制"
    } else {
        "复制"
    };
    let token_to_copy = raw_token.clone();
    let token_controls = h_flex()
        .flex_wrap()
        .gap(px(SPACE_XS))
        .items_center()
        .child(render_action_button(
            "settings-token-reveal",
            if shell.settings_state.token_revealed {
                "隐藏"
            } else {
                "显示"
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
                    this.set_error(Some("当前没有可复制的令牌，请先生成".into()));
                    cx.notify();
                } else {
                    copy_text_with_feedback(
                        this,
                        token_to_copy.clone(),
                        "token",
                        "已复制 Bearer 令牌",
                        cx,
                    );
                }
            },
            cx,
        ))
        .child(render_action_button(
            "settings-token-reset",
            "重置令牌",
            false,
            true,
            t,
            |this, _, _, cx| reset_http_token(this, cx),
            cx,
        ));

    let token_row = render_expander_child_row(
        "settings-row-http-token",
        "Bearer 认证令牌 (token)",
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
        "本地 HTTP API 与 Streamable MCP (http_api)",
        "在 127.0.0.1 暴露带 Bearer 鉴权的 REST 与 /mcp 端点；外部变更自动刷新界面",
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
        if policy.allow_l1_http { "开" } else { "关" },
        if policy.allow_l2 { "开" } else { "关" }
    );
    let policy_expander = render_setting_expander(
        "settings-card-agent-policy",
        "settings-header-agent-policy",
        EXPANDER_AGENT_POLICY,
        "⛨",
        "Agent 分级授权策略",
        "系统字体只读保护位于权限网关之下，任何等级均不可绕过",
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
                "HTTP 默认允许 L1 变更 (allow_l1_http)",
                "关闭时 HTTP API 仅允许 L0 只读查询，除非在下方为单个客户端单独放行",
                render_switch(
                    "switch-allow-l1-http",
                    policy.allow_l1_http,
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
                "L2 危险操作总开关 (allow_l2)",
                "允许 Agent 在传入严格布尔 confirm=true 时执行彻底删除回收站与注册表修复",
                render_switch(
                    "switch-allow-l2",
                    policy.allow_l2,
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
                "自动拍摄安全快照 (auto_safety_snapshot)",
                "批量停用（≥5 个字重）或切换分组/快照前自动备份当前激活状态",
                render_switch(
                    "switch-auto-safety-snapshot",
                    policy.auto_safety_snapshot,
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
                    "+ 添加客户端",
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
                                    this.set_notice(Some(format!("已添加客户端权限条目：{name}")));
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
            Some(true) => "L1 允许",
            Some(false) => "L1 拒绝",
            None => {
                if default_l1 {
                    "L1 默认(开)"
                } else {
                    "L1 默认(关)"
                }
            }
        };
        let l2_label = match override_perm.allow_l2 {
            Some(true) => "L2 允许",
            Some(false) => "L2 拒绝",
            None => {
                if eff_l2 {
                    "L2 默认(开)"
                } else {
                    "L2 默认(关)"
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
                    "恢复默认",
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
                                this.set_notice(Some(format!("已恢复 {c_reset} 为默认权限")));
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
                    "已配置独立权限覆盖"
                } else {
                    "继承全局策略"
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
        "客户端独立权限 (clients)",
        "为每个 Agent 客户端（MCP / HTTP）独立控制 L1 可逆变更与 L2 危险操作权限",
        Some(
            div()
                .type_meta()
                .font_features(tnum.clone())
                .text_color(t.muted.color())
                .child(format!("{} 个客户端", clients.len()))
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
                            "已复制"
                        } else {
                            "复制配置"
                        },
                        true,
                        false,
                        t,
                        move |this, _, _, cx| {
                            copy_text_with_feedback(
                                this,
                                snippet_copy_body.clone(),
                                "mcp",
                                "已复制 MCP 配置片段到剪贴板",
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
        "MCP 客户端一键配置 (mcp)",
        "自动定位当前 wfm 可执行文件，为 Claude / Cursor / Codex / Antigravity 生成标准配置",
        Some(
            render_action_button(
                "settings-mcp-copy-header",
                if copied_mcp {
                    "已复制"
                } else {
                    "复制当前配置"
                },
                false,
                false,
                t,
                move |this, _, _, cx| {
                    copy_text_with_feedback(
                        this,
                        snippet_copy_header.clone(),
                        "mcp",
                        "已复制 MCP 配置片段到剪贴板",
                        cx,
                    );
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
                    "筛选",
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
                    "重置",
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
                    .child("暂无匹配的审计日志记录。")
                    .into_any_element(),
            )
            .into_any_element(),
        );
    } else {
        for (idx, entry) in shell.settings_state.audit_entries.iter().enumerate() {
            let status_badge = if entry.success {
                render_status_badge("成功", t.success())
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
                .map(|s| format!(" · 安全快照: {s}"))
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
                        .child(format!(
                            "第 {current_page} / {total_pages} 页 · 共 {audit_total} 条"
                        )),
                )
                .child(
                    h_flex()
                        .gap(px(SPACE_XS))
                        .items_center()
                        .when(has_prev, |el| {
                            el.child(render_action_button(
                                "settings-audit-prev",
                                "上一页",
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
                                "下一页",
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
                .child(format!("{audit_total} 条")),
        )
        .child(render_action_button(
            "settings-audit-refresh",
            "刷新",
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
        "操作审计日志 (audit_log)",
        "不可篡改的追加式操作记录，覆盖 GUI / CLI / MCP / HTTP 通道与权限拦截事件",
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
    let current_lang = shell
        .service_arc()
        .map(|svc| svc.config().language)
        .unwrap_or_default();

    let mut pills = h_flex().flex_wrap().gap(px(SPACE_XS)).items_center();
    for (idx, lang) in LanguagePref::ALL.into_iter().enumerate() {
        pills = pills.child(render_option_pill(
            ("settings-lang-opt", idx),
            language_label(lang),
            current_lang == lang,
            t,
            move |this, _, _, cx| set_language_pref(this, lang, cx),
            cx,
        ));
    }

    let card = render_setting_card(
        "settings-card-language",
        "文",
        "界面语言 (language)",
        "默认使用简体中文（zh-CN）；切换后将立即持久化至 config.json",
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
    let system = shell
        .service_arc()
        .map(|svc| svc.config().system)
        .unwrap_or_default();

    let single_instance_card = render_setting_card(
        "settings-card-single-instance",
        "▣",
        "单实例运行 (single_instance)",
        "重复打开应用时自动唤醒现有窗口，避免多实例并发写入冲突",
        render_switch(
            "switch-single-instance",
            system.single_instance,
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
        "关闭窗口最小化到托盘 (close_to_tray)",
        "关闭窗口时隐藏至系统托盘，保持会话激活与本地 Agent 服务在线",
        render_switch(
            "switch-close-to-tray",
            system.close_to_tray,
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
        "开机自动启动 (autostart)",
        "登录 Windows 时自动在后台启动字体管理器",
        render_switch(
            "switch-autostart",
            system.autostart,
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
        "扫描目录范围",
        "控制增量扫描是否索引 Windows 系统字体目录与当前用户已安装字体目录",
        None,
        shell.settings_state.is_expanded(EXPANDER_SCAN_SOURCES),
        false,
        false,
        vec![
            render_expander_child_row(
                "settings-row-scan-system",
                "扫描系统字体目录 (scan_system_fonts)",
                "索引 %SystemRoot%\\Fonts 中的系统字体（始终保持只读保护）",
                render_switch(
                    "switch-scan-system-fonts",
                    system.scan_system_fonts,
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
                "扫描用户字体目录 (scan_user_fonts)",
                "索引当前用户的本地已安装字体目录",
                render_switch(
                    "switch-scan-user-fonts",
                    system.scan_user_fonts,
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
