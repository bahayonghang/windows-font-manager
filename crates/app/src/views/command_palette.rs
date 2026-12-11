//! Shadow-free `Ctrl+K` Command Palette (`#13 / T12`, `DESIGN.md`).
//!
//! Renders as an opaque (`alpha == 1.0`), 1 px bordered, `.shadow_none()` modal
//! over a pre-blended scrim with bilingual fuzzy search across Chinese and English
//! titles/aliases, dynamic snapshot actions, and full keyboard navigation
//! (`↑` / `↓` / `Enter` / `Esc`).

use font_core::model::{LanguagePref, ThemeModePref};
use font_core::snapshot::{SnapshotApplyMode, SnapshotSummary};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::i18n::{StrKey, fmt_apply_snapshot_cmd, tr};
use crate::overlays::{opaque_panel, restore_focus};
use crate::shell::{AppShell, Nav};
use crate::theme::{
    RADIUS_CARD, RADIUS_CONTROL, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XS, TypeScale, UiTheme,
};
use crate::views::ViewMode;
use crate::views::collections::CurationModalKind;
use crate::views::settings::{open_settings, set_language_pref, set_theme_mode_pref};
use crate::views::trash::trigger_import_file_picker;

/// Executable action dispatched by selecting a Command Palette entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandAction {
    SetViewMode(ViewMode),
    ToggleCompare,
    SelectNav(Nav),
    ActivateSelected,
    DeactivateSelected,
    SessionActivateSelected,
    ToggleFavoriteSelected,
    TakeSnapshot,
    ApplySnapshot {
        name: String,
        mode: SnapshotApplyMode,
    },
    Rescan,
    ImportFonts,
    OpenSettings,
    SetThemeMode(ThemeModePref),
    ToggleLanguage,
    OpenShortcutsModal,
    QuitApp,
}

/// Logical section label for a command item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandCategory {
    View,
    Scope,
    Font,
    Snapshot,
    App,
}

impl CommandCategory {
    pub const fn label(self, lang: LanguagePref) -> &'static str {
        let key = match self {
            Self::View => StrKey::PaletteCatView,
            Self::Scope => StrKey::PaletteCatScope,
            Self::Font => StrKey::PaletteCatFont,
            Self::Snapshot => StrKey::PaletteCatSnapshot,
            Self::App => StrKey::PaletteCatApp,
        };
        tr(lang, key)
    }
}

/// One searchable command entry shown in the Command Palette.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandItem {
    pub id: String,
    pub title_zh: String,
    pub title_en: String,
    pub aliases: String,
    pub category: CommandCategory,
    pub shortcut: Option<&'static str>,
    pub action: CommandAction,
}

impl CommandItem {
    pub fn display_title(&self, lang: LanguagePref) -> &str {
        match lang {
            LanguagePref::ZhCn => &self.title_zh,
            LanguagePref::En => &self.title_en,
        }
    }
}

/// Fuzzy-match `query` against `candidate` (Unicode / CJK + ASCII case-insensitive).
///
/// Returns `Some(score)` (higher is better) when every non-whitespace character of
/// `query` matches in order, or `None` otherwise:
/// - Empty query -> `Some(0)`
/// - Exact match -> highest score
/// - Prefix match -> very high score
/// - Contiguous substring match (with word-boundary bonus) -> high score
/// - Ordered subsequence -> positive score with consecutive-run & boundary bonuses
pub fn fuzzy_match_score(query: &str, candidate: &str) -> Option<i32> {
    let q_trimmed = query.trim();
    if q_trimmed.is_empty() {
        return Some(0);
    }

    let q_lower = q_trimmed.to_lowercase();
    let c_lower = candidate.to_lowercase();

    if c_lower == q_lower {
        return Some(10_000);
    }
    if c_lower.starts_with(&q_lower) {
        return Some(8_000 - (c_lower.chars().count() as i32));
    }
    if let Some(byte_pos) = c_lower.find(&q_lower) {
        let char_pos = c_lower[..byte_pos].chars().count() as i32;
        let boundary_bonus = if byte_pos == 0 {
            400
        } else {
            let prev = c_lower[..byte_pos].chars().next_back();
            if prev.is_some_and(|ch| !ch.is_alphanumeric()) {
                350
            } else {
                0
            }
        };
        return Some(5_000 + boundary_bonus - char_pos * 4);
    }

    // Subsequence match over characters (ignoring whitespace inside query).
    let q_chars: Vec<char> = q_lower.chars().filter(|c| !c.is_whitespace()).collect();
    if q_chars.is_empty() {
        return Some(0);
    }
    let c_chars: Vec<char> = c_lower.chars().collect();

    let mut qi = 0usize;
    let mut score = 1_000i32;
    let mut last_match: Option<usize> = None;
    let mut consecutive = 0i32;

    for (ci, &ch) in c_chars.iter().enumerate() {
        if qi < q_chars.len() && ch == q_chars[qi] {
            if let Some(prev_idx) = last_match {
                if ci == prev_idx + 1 {
                    consecutive += 1;
                    score += 45 + consecutive * 15;
                } else {
                    consecutive = 0;
                    score -= ((ci - prev_idx) as i32).min(20);
                }
            } else {
                score -= (ci as i32).min(40);
            }
            if ci == 0 || !c_chars[ci - 1].is_alphanumeric() {
                score += 60;
            }
            last_match = Some(ci);
            qi += 1;
        }
    }

    if qi == q_chars.len() {
        Some(score.max(1))
    } else {
        None
    }
}

/// Build the complete command catalog including dynamic entries for existing Snapshots.
pub fn build_commands(snapshots: &[SnapshotSummary]) -> Vec<CommandItem> {
    let mut cmds = vec![
        // Views & Tools
        CommandItem {
            id: "cmd-view-grid".into(),
            title_zh: "切换到卡片视图".into(),
            title_en: "Switch to Grid View".into(),
            aliases: "grid cards 网格 卡片 视图".into(),
            category: CommandCategory::View,
            shortcut: None,
            action: CommandAction::SetViewMode(ViewMode::Grid),
        },
        CommandItem {
            id: "cmd-view-list".into(),
            title_zh: "切换到列表视图".into(),
            title_en: "Switch to List View".into(),
            aliases: "list rows 列表 视图".into(),
            category: CommandCategory::View,
            shortcut: None,
            action: CommandAction::SetViewMode(ViewMode::List),
        },
        CommandItem {
            id: "cmd-view-specimen".into(),
            title_zh: "切换到样张墙视图".into(),
            title_en: "Switch to Specimen Wall".into(),
            aliases: "specimen wall waterfall 样张墙 样张".into(),
            category: CommandCategory::View,
            shortcut: None,
            action: CommandAction::SetViewMode(ViewMode::Specimen),
        },
        CommandItem {
            id: "cmd-toggle-compare".into(),
            title_zh: "打开 / 关闭字族对比".into(),
            title_en: "Toggle Compare View".into(),
            aliases: "compare side by side 对比 比较".into(),
            category: CommandCategory::View,
            shortcut: Some("C"),
            action: CommandAction::ToggleCompare,
        },
        // Browse Scopes
        CommandItem {
            id: "cmd-scope-all".into(),
            title_zh: "浏览：全部字体".into(),
            title_en: "Scope: All Fonts".into(),
            aliases: "scope all library 全部 字体库".into(),
            category: CommandCategory::Scope,
            shortcut: None,
            action: CommandAction::SelectNav(Nav::Library),
        },
        CommandItem {
            id: "cmd-scope-favorites".into(),
            title_zh: "浏览：收藏".into(),
            title_en: "Scope: Favorites".into(),
            aliases: "scope favorites star 收藏 星标".into(),
            category: CommandCategory::Scope,
            shortcut: None,
            action: CommandAction::SelectNav(Nav::Favorites),
        },
        CommandItem {
            id: "cmd-scope-recent".into(),
            title_zh: "浏览：最近导入".into(),
            title_en: "Scope: Recent Imports".into(),
            aliases: "scope recent imports 最近 导入".into(),
            category: CommandCategory::Scope,
            shortcut: None,
            action: CommandAction::SelectNav(Nav::RecentImports),
        },
        CommandItem {
            id: "cmd-scope-active".into(),
            title_zh: "浏览：已激活".into(),
            title_en: "Scope: Active Fonts".into(),
            aliases: "scope active enabled 已激活 激活".into(),
            category: CommandCategory::Scope,
            shortcut: None,
            action: CommandAction::SelectNav(Nav::Active),
        },
        CommandItem {
            id: "cmd-scope-session".into(),
            title_zh: "浏览：会话激活".into(),
            title_en: "Scope: Session Active".into(),
            aliases: "scope session temporary 会话 临时".into(),
            category: CommandCategory::Scope,
            shortcut: None,
            action: CommandAction::SelectNav(Nav::SessionActive),
        },
        CommandItem {
            id: "cmd-scope-inactive".into(),
            title_zh: "浏览：已停用".into(),
            title_en: "Scope: Inactive Fonts".into(),
            aliases: "scope inactive disabled 已停用 未激活".into(),
            category: CommandCategory::Scope,
            shortcut: None,
            action: CommandAction::SelectNav(Nav::Inactive),
        },
        CommandItem {
            id: "cmd-scope-system".into(),
            title_zh: "浏览：系统字体".into(),
            title_en: "Scope: System Fonts".into(),
            aliases: "scope system os locked 系统字体".into(),
            category: CommandCategory::Scope,
            shortcut: None,
            action: CommandAction::SelectNav(Nav::System),
        },
        CommandItem {
            id: "cmd-scope-trash".into(),
            title_zh: "浏览：回收站".into(),
            title_en: "Scope: Trash".into(),
            aliases: "scope trash deleted 回收站 废纸篓".into(),
            category: CommandCategory::Scope,
            shortcut: None,
            action: CommandAction::SelectNav(Nav::Trash),
        },
        // Selected Font Actions
        CommandItem {
            id: "cmd-font-activate".into(),
            title_zh: "激活所选字族（持久）".into(),
            title_en: "Activate Selected Families".into(),
            aliases: "activate persistent enable 激活 启用".into(),
            category: CommandCategory::Font,
            shortcut: Some("Space"),
            action: CommandAction::ActivateSelected,
        },
        CommandItem {
            id: "cmd-font-deactivate".into(),
            title_zh: "停用所选字族".into(),
            title_en: "Deactivate Selected Families".into(),
            aliases: "deactivate disable 停用 取消激活".into(),
            category: CommandCategory::Font,
            shortcut: Some("Space"),
            action: CommandAction::DeactivateSelected,
        },
        CommandItem {
            id: "cmd-font-session".into(),
            title_zh: "会话激活所选字族（退出自动卸载）".into(),
            title_en: "Session-Activate Selected Families".into(),
            aliases: "session activate temp 会话 激活".into(),
            category: CommandCategory::Font,
            shortcut: None,
            action: CommandAction::SessionActivateSelected,
        },
        CommandItem {
            id: "cmd-font-favorite".into(),
            title_zh: "切换所选字族收藏状态".into(),
            title_en: "Toggle Favorite for Selection".into(),
            aliases: "favorite star 收藏 星标".into(),
            category: CommandCategory::Font,
            shortcut: Some("F"),
            action: CommandAction::ToggleFavoriteSelected,
        },
        // Snapshots
        CommandItem {
            id: "cmd-snapshot-take".into(),
            title_zh: "拍摄当前激活快照".into(),
            title_en: "Take Snapshot".into(),
            aliases: "snapshot capture save 拍照 快照 保存".into(),
            category: CommandCategory::Snapshot,
            shortcut: None,
            action: CommandAction::TakeSnapshot,
        },
        // Library & App
        CommandItem {
            id: "cmd-rescan".into(),
            title_zh: "重新扫描字体目录".into(),
            title_en: "Rescan Font Directories".into(),
            aliases: "rescan scan refresh 扫描 刷新".into(),
            category: CommandCategory::App,
            shortcut: None,
            action: CommandAction::Rescan,
        },
        CommandItem {
            id: "cmd-import".into(),
            title_zh: "导入字体文件或压缩包…".into(),
            title_en: "Import Fonts…".into(),
            aliases: "import add fonts zip 导入 字体".into(),
            category: CommandCategory::App,
            shortcut: None,
            action: CommandAction::ImportFonts,
        },
        CommandItem {
            id: "cmd-settings".into(),
            title_zh: "打开设置".into(),
            title_en: "Open Settings".into(),
            aliases: "settings preferences config 设置 偏好".into(),
            category: CommandCategory::App,
            shortcut: None,
            action: CommandAction::OpenSettings,
        },
        CommandItem {
            id: "cmd-theme-system".into(),
            title_zh: "主题：跟随系统".into(),
            title_en: "Theme: System".into(),
            aliases: "theme system appearance 主题 跟随系统".into(),
            category: CommandCategory::App,
            shortcut: None,
            action: CommandAction::SetThemeMode(ThemeModePref::System),
        },
        CommandItem {
            id: "cmd-theme-light".into(),
            title_zh: "主题：浅色".into(),
            title_en: "Theme: Light".into(),
            aliases: "theme light appearance 主题 浅色 明亮".into(),
            category: CommandCategory::App,
            shortcut: None,
            action: CommandAction::SetThemeMode(ThemeModePref::Light),
        },
        CommandItem {
            id: "cmd-theme-dark".into(),
            title_zh: "主题：深色".into(),
            title_en: "Theme: Dark".into(),
            aliases: "theme dark appearance 主题 深色 暗黑".into(),
            category: CommandCategory::App,
            shortcut: None,
            action: CommandAction::SetThemeMode(ThemeModePref::Dark),
        },
        CommandItem {
            id: "cmd-theme-oled".into(),
            title_zh: "主题：OLED 纯黑".into(),
            title_en: "Theme: OLED Black".into(),
            aliases: "theme oled black appearance 主题 纯黑".into(),
            category: CommandCategory::App,
            shortcut: None,
            action: CommandAction::SetThemeMode(ThemeModePref::Oled),
        },
        CommandItem {
            id: "cmd-toggle-language".into(),
            title_zh: "切换语言（简体中文 / English）".into(),
            title_en: "Toggle Language (zh-CN / en)".into(),
            aliases: "language locale i18n zh-cn en 中文 英文 语言".into(),
            category: CommandCategory::App,
            shortcut: None,
            action: CommandAction::ToggleLanguage,
        },
        CommandItem {
            id: "cmd-shortcuts".into(),
            title_zh: "打开快捷键说明".into(),
            title_en: "Open Keyboard Shortcuts".into(),
            aliases: "shortcuts help keys keymap 快捷键 帮助".into(),
            category: CommandCategory::App,
            shortcut: Some("?"),
            action: CommandAction::OpenShortcutsModal,
        },
        CommandItem {
            id: "cmd-quit".into(),
            title_zh: "退出字体管理器".into(),
            title_en: "Quit Font Manager".into(),
            aliases: "quit exit close 退出 关闭".into(),
            category: CommandCategory::App,
            shortcut: None,
            action: CommandAction::QuitApp,
        },
    ];

    for snap in snapshots {
        cmds.push(CommandItem {
            id: format!("cmd-snap-switch-{}", snap.name),
            title_zh: fmt_apply_snapshot_cmd(
                LanguagePref::ZhCn,
                &snap.name,
                SnapshotApplyMode::Switch,
            ),
            title_en: fmt_apply_snapshot_cmd(
                LanguagePref::En,
                &snap.name,
                SnapshotApplyMode::Switch,
            ),
            aliases: format!("apply snapshot switch 快照 切换 {}", snap.name),
            category: CommandCategory::Snapshot,
            shortcut: None,
            action: CommandAction::ApplySnapshot {
                name: snap.name.clone(),
                mode: SnapshotApplyMode::Switch,
            },
        });
        cmds.push(CommandItem {
            id: format!("cmd-snap-merge-{}", snap.name),
            title_zh: fmt_apply_snapshot_cmd(
                LanguagePref::ZhCn,
                &snap.name,
                SnapshotApplyMode::Merge,
            ),
            title_en: fmt_apply_snapshot_cmd(
                LanguagePref::En,
                &snap.name,
                SnapshotApplyMode::Merge,
            ),
            aliases: format!("apply snapshot merge 快照 合并 {}", snap.name),
            category: CommandCategory::Snapshot,
            shortcut: None,
            action: CommandAction::ApplySnapshot {
                name: snap.name.clone(),
                mode: SnapshotApplyMode::Merge,
            },
        });
    }

    cmds
}

/// Filter and rank commands by bilingual fuzzy match across Chinese title, English title, and aliases.
pub fn filter_commands(query: &str, snapshots: &[SnapshotSummary]) -> Vec<CommandItem> {
    let all = build_commands(snapshots);
    if query.trim().is_empty() {
        return all;
    }

    let mut scored: Vec<(i32, usize, CommandItem)> = Vec::new();
    for (idx, item) in all.into_iter().enumerate() {
        let best = [
            fuzzy_match_score(query, &item.title_zh),
            fuzzy_match_score(query, &item.title_en),
            fuzzy_match_score(query, &item.aliases),
        ]
        .into_iter()
        .flatten()
        .max();
        if let Some(score) = best {
            scored.push((score, idx, item));
        }
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, item)| item).collect()
}

/// Self-contained UI state for the `Ctrl+K` Command Palette owned by [`AppShell`].
pub struct CommandPaletteState {
    pub open: bool,
    pub query: String,
    pub selected_idx: usize,
    pub input: Entity<InputState>,
    pub return_focus: Option<FocusHandle>,
    _sub: Subscription,
}

impl CommandPaletteState {
    pub fn new(lang: LanguagePref, window: &mut Window, cx: &mut Context<AppShell>) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr(lang, StrKey::PalettePlaceholder))
        });
        let sub = cx.subscribe_in(
            &input,
            window,
            |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.command_palette.query = input.read(cx).value().to_string();
                    this.command_palette.selected_idx = 0;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    execute_selected_command(this, window, cx);
                }
                _ => {}
            },
        );
        Self {
            open: false,
            query: String::new(),
            selected_idx: 0,
            input,
            return_focus: None,
            _sub: sub,
        }
    }

    pub fn update_placeholder(
        &self,
        lang: LanguagePref,
        window: &mut Window,
        cx: &mut Context<AppShell>,
    ) {
        let text = tr(lang, StrKey::PalettePlaceholder);
        self.input
            .update(cx, |input, cx| input.set_placeholder(text, window, cx));
    }
}

pub fn open_command_palette(shell: &mut AppShell, window: &mut Window, cx: &mut Context<AppShell>) {
    shell.close_context_menu(cx);
    shell.close_popovers(cx);
    shell.shortcuts_modal_open = false;
    shell.command_palette.return_focus = window.focused(cx);
    shell.command_palette.open = true;
    shell.command_palette.query.clear();
    shell.command_palette.selected_idx = 0;
    shell
        .command_palette
        .input
        .update(cx, |state, cx| state.set_value("", window, cx));
    let handle = shell.command_palette.input.focus_handle(cx);
    window.focus(&handle, cx);
    cx.notify();
}

pub fn close_command_palette(
    shell: &mut AppShell,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) {
    if !shell.command_palette.open {
        return;
    }
    shell.command_palette.open = false;
    shell.command_palette.query.clear();
    shell.command_palette.selected_idx = 0;
    let return_focus = shell.command_palette.return_focus.take();
    if return_focus.is_some() {
        restore_focus(return_focus.as_ref(), window, cx);
    } else {
        shell.focus_root(window, cx);
    }
    cx.notify();
}

pub fn toggle_command_palette(
    shell: &mut AppShell,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) {
    if shell.command_palette.open {
        close_command_palette(shell, window, cx);
    } else {
        open_command_palette(shell, window, cx);
    }
}

pub fn handle_command_palette_key(
    shell: &mut AppShell,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) -> bool {
    if !shell.command_palette.open {
        return false;
    }
    let key = event.keystroke.key.as_str();
    let mods = event.keystroke.modifiers;

    if mods.control && key.eq_ignore_ascii_case("k") {
        close_command_palette(shell, window, cx);
        return true;
    }

    match key {
        "escape" => {
            close_command_palette(shell, window, cx);
            true
        }
        "down" => {
            let count = filter_commands(&shell.command_palette.query, shell.snapshots()).len();
            if count > 0 {
                shell.command_palette.selected_idx =
                    (shell.command_palette.selected_idx + 1) % count;
                cx.notify();
            }
            true
        }
        "up" => {
            let count = filter_commands(&shell.command_palette.query, shell.snapshots()).len();
            if count > 0 {
                shell.command_palette.selected_idx = if shell.command_palette.selected_idx == 0 {
                    count - 1
                } else {
                    shell.command_palette.selected_idx - 1
                };
                cx.notify();
            }
            true
        }
        "enter" => {
            execute_selected_command(shell, window, cx);
            true
        }
        _ => false,
    }
}

pub fn execute_selected_command(
    shell: &mut AppShell,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) {
    let matches = filter_commands(&shell.command_palette.query, shell.snapshots());
    if matches.is_empty() {
        return;
    }
    let idx = shell
        .command_palette
        .selected_idx
        .min(matches.len().saturating_sub(1));
    let action = matches[idx].action.clone();
    execute_command_action(shell, action, window, cx);
}

pub fn execute_command_action(
    shell: &mut AppShell,
    action: CommandAction,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) {
    close_command_palette(shell, window, cx);
    match action {
        CommandAction::SetViewMode(mode) => {
            if shell.settings_state.open {
                crate::views::settings::close_settings(shell, window, cx);
            }
            shell.set_view_mode(mode, cx);
        }
        CommandAction::ToggleCompare => {
            if shell.settings_state.open {
                crate::views::settings::close_settings(shell, window, cx);
            }
            shell.toggle_compare_view(cx);
        }
        CommandAction::SelectNav(nav) => {
            if shell.settings_state.open {
                crate::views::settings::close_settings(shell, window, cx);
            }
            shell.select_nav(nav, cx);
        }
        CommandAction::ActivateSelected => {
            shell.activate_selected_families(font_core::activator::ActivationMode::Persistent, cx);
        }
        CommandAction::DeactivateSelected => {
            shell.deactivate_selected_families(cx);
        }
        CommandAction::SessionActivateSelected => {
            shell.activate_selected_families(font_core::activator::ActivationMode::Session, cx);
        }
        CommandAction::ToggleFavoriteSelected => {
            shell.toggle_favorite_for_selection(cx);
        }
        CommandAction::TakeSnapshot => {
            if shell.settings_state.open {
                crate::views::settings::close_settings(shell, window, cx);
            }
            shell.open_curation_modal(CurationModalKind::TakeSnapshot, window, cx);
        }
        CommandAction::ApplySnapshot { name, mode } => {
            shell.apply_snapshot(name, mode, cx);
        }
        CommandAction::Rescan => {
            shell.start_background_scan(cx);
        }
        CommandAction::ImportFonts => {
            trigger_import_file_picker(shell, cx);
        }
        CommandAction::OpenSettings => {
            open_settings(shell, window, cx);
        }
        CommandAction::SetThemeMode(mode) => {
            set_theme_mode_pref(shell, mode, window, cx);
        }
        CommandAction::ToggleLanguage => {
            let next = match shell.language() {
                LanguagePref::ZhCn => LanguagePref::En,
                LanguagePref::En => LanguagePref::ZhCn,
            };
            set_language_pref(shell, next, window, cx);
        }
        CommandAction::OpenShortcutsModal => {
            shell.open_shortcuts_modal(window, cx);
        }
        CommandAction::QuitApp => {
            shell.quit_cleanly(cx);
        }
    }
}

/// Render the shadow-free opaque `Ctrl+K` Command Palette overlay when open.
pub fn render_command_palette(shell: &AppShell, cx: &mut Context<AppShell>) -> Option<AnyElement> {
    if !shell.command_palette.open {
        return None;
    }

    let tokens = cx.global::<UiTheme>().tokens;
    let solid = tokens.opaque();
    let scrim = tokens.scrim().color();
    let hover = solid.hover.color();
    let lang = shell.language();

    let matches = filter_commands(&shell.command_palette.query, shell.snapshots());
    let active_idx = shell
        .command_palette
        .selected_idx
        .min(matches.len().saturating_sub(1));

    let mut list = v_flex()
        .id("command-palette-list")
        .max_h(px(360.))
        .overflow_y_scroll()
        .gap(px(2.));

    if matches.is_empty() {
        list = list.child(
            div()
                .px(px(SPACE_MD))
                .py(px(SPACE_LG))
                .text_center()
                .type_body()
                .text_color(solid.muted.color())
                .child(tr(lang, StrKey::PaletteEmpty)),
        );
    } else {
        for (idx, item) in matches.into_iter().enumerate() {
            let selected = idx == active_idx;
            let action = item.action.clone();
            let title = item.display_title(lang).to_owned();
            let cat_label = item.category.label(lang);
            let shortcut = item.shortcut;

            list = list.child(
                h_flex()
                    .id(("command-palette-item", idx))
                    .accessibility_id(item.id.clone())
                    .aria_label(title.clone())
                    .h(px(34.))
                    .px(px(SPACE_MD))
                    .gap(px(SPACE_MD))
                    .items_center()
                    .justify_between()
                    .rounded(px(RADIUS_CONTROL))
                    .border_1()
                    .border_color(if selected {
                        solid.accent.color()
                    } else {
                        crate::theme::clear()
                    })
                    .when(selected, |el| el.bg(solid.selection.color()))
                    .when(!selected, |el| el.hover(move |s| s.bg(hover)))
                    .cursor_pointer()
                    .on_mouse_move(cx.listener(move |this, _: &MouseMoveEvent, _, cx| {
                        if this.command_palette.selected_idx != idx {
                            this.command_palette.selected_idx = idx;
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        execute_command_action(this, action.clone(), window, cx);
                    }))
                    .child(
                        h_flex()
                            .min_w_0()
                            .flex_1()
                            .gap(px(SPACE_SM))
                            .items_center()
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded(px(4.))
                                    .bg(solid.tile_bg.color())
                                    .border_1()
                                    .border_color(solid.border.color())
                                    .type_meta()
                                    .text_color(solid.muted.color())
                                    .child(cat_label),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .type_body()
                                    .when(selected, |el| el.font_weight(FontWeight::SEMIBOLD))
                                    .text_color(if selected {
                                        solid.accent_text.color()
                                    } else {
                                        solid.ink.color()
                                    })
                                    .child(title),
                            ),
                    )
                    .when_some(shortcut, |el, sc| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .px(px(6.))
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(solid.tile_bg.color())
                                .border_1()
                                .border_color(solid.border.color())
                                .type_code()
                                .text_color(solid.muted.color())
                                .child(sc),
                        )
                    }),
            );
        }
    }

    let card = opaque_panel("command-palette-card", solid)
        .accessibility_id("command-palette")
        .aria_label(tr(lang, StrKey::TitleCommandPalette))
        .w(px(560.))
        .max_w(px(620.))
        .p(px(SPACE_MD))
        .rounded(px(RADIUS_CARD))
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .child(
            v_flex()
                .gap(px(SPACE_SM))
                .child(
                    Input::new(&shell.command_palette.input)
                        .accessibility_id("command-palette-input")
                        .cleanable(true),
                )
                .child(div().h(px(1.)).bg(solid.divider.color()))
                .child(list)
                .child(div().h(px(1.)).bg(solid.divider.color()))
                .child(
                    h_flex()
                        .px(px(SPACE_XS))
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .type_meta()
                                .text_color(solid.muted.color())
                                .child(tr(lang, StrKey::PaletteFooterHint)),
                        ),
                ),
        );

    Some(
        deferred(
            div()
                .id("command-palette-scrim")
                .absolute()
                .inset_0()
                .size_full()
                .pt(px(84.))
                .flex()
                .items_start()
                .justify_center()
                .bg(scrim)
                .shadow_none()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseDownEvent, window, cx| {
                        close_command_palette(this, window, cx);
                    }),
                )
                .child(card),
        )
        .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use font_core::model::ThemeModePref;
    use font_core::snapshot::{SnapshotApplyMode, SnapshotSummary};

    use super::{CommandAction, filter_commands, fuzzy_match_score};
    use crate::views::ViewMode;

    #[test]
    fn fuzzy_match_ranks_exact_prefix_substring_and_subsequence_cleanly() {
        assert_eq!(fuzzy_match_score("", "Anything"), Some(0));
        let exact = fuzzy_match_score("dark", "dark").unwrap();
        let prefix = fuzzy_match_score("dark", "dark mode").unwrap();
        let substr = fuzzy_match_score("dark", "theme: dark").unwrap();
        let subseq = fuzzy_match_score("drk", "theme: dark").unwrap();

        assert!(exact > prefix);
        assert!(prefix > substr);
        assert!(substr > subseq);
        assert!(fuzzy_match_score("zzz", "theme: dark").is_none());

        // Unicode / Chinese fuzzy matching works cleanly without byte-boundary panics.
        assert!(fuzzy_match_score("深色", "主题：深色").is_some());
        assert!(fuzzy_match_score("样墙", "切换到样张墙视图").is_some());
        assert!(fuzzy_match_score("语言", "切换语言（简体中文 / English）").is_some());
    }

    #[test]
    fn command_palette_matches_bilingual_queries_and_lists_dynamic_snapshots() {
        let snaps = vec![SnapshotSummary {
            name: "poster-2026".into(),
            description: None,
            created_at: "2026-12-11T00:00:00Z".into(),
            face_count: 14,
            is_safety: false,
            faces: None,
        }];

        let zh_theme = filter_commands("深色", &snaps);
        assert!(
            zh_theme
                .iter()
                .any(|c| c.action == CommandAction::SetThemeMode(ThemeModePref::Dark))
        );

        let en_grid = filter_commands("grid", &snaps);
        assert!(
            en_grid
                .iter()
                .any(|c| c.action == CommandAction::SetViewMode(ViewMode::Grid))
        );

        let lang = filter_commands("language", &snaps);
        assert!(
            lang.iter()
                .any(|c| c.action == CommandAction::ToggleLanguage)
        );

        let snap_hits = filter_commands("poster-2026", &snaps);
        assert!(snap_hits.iter().any(|c| {
            c.action
                == CommandAction::ApplySnapshot {
                    name: "poster-2026".into(),
                    mode: SnapshotApplyMode::Switch,
                }
        }));
        assert!(snap_hits.iter().any(|c| {
            c.action
                == CommandAction::ApplySnapshot {
                    name: "poster-2026".into(),
                    mode: SnapshotApplyMode::Merge,
                }
        }));
    }
}
