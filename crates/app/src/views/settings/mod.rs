//! Two-pane searchable Settings page (`DESIGN.md` `style:native-glass`, Issue #12 / T11):
//! - Left navigation rail (`232 px`, collapsing automatically to a `56 px` icon strip at `<= 760 px`)
//! - Live search indexing across all 4 categories and child rows inside closed expanders
//! - Jump-to-setting: switches category, auto-expands owning expander, scrolls into view,
//!   and applies a one-shot `1.8 s` accent highlight (zero idle polling timers)
//! - Adaptive right detail canvas (`>= 1280 px` centered two-column with sticky companion panel;
//!   `< 1280 px` single-column with compact summary strip) and zero nested cards

mod companion;
pub mod index;
mod sections;
mod widgets;

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use font_core::audit::{AuditEntry, AuditFilter};
use font_core::model::{
    AccentPreset, BackdropPref, ClientPermission, DEFAULT_PREVIEW_SIZE_PX, LanguagePref,
    MAX_PREVIEW_SIZE_PX, MIN_PREVIEW_SIZE_PX, TagColorKey, ThemeModePref, UiScalePref,
    normalize_font_family,
};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use wfm::{CallerContext, PageParams, generate_bearer_token};

use crate::i18n::{StrKey, fmt_error_banner, fmt_settings_repair_confirm_body, tr};
use crate::icons::{AppIcon, render_icon};
use crate::overlays::{self, AnchoredPopover, ConfirmDialog};
use crate::platform_win;
use crate::shell::AppShell;
use crate::theme::{
    self, RADIUS_CARD, RADIUS_CONTROL, SELECTION_PILL, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XL,
    SPACE_XS, TypeScale, UiTheme,
};
use crate::views::settings::companion::{
    has_companion_panel, render_compact_summary_strip, render_companion_panel,
};
use crate::views::settings::index::{
    DEFAULT_EXPANDED_EXPANDERS, DetailScrollItem, EXPANDER_REGISTRY_REPAIR, FontPickerTarget,
    GlobalAuditTotalState, NavRailKeyOutcome, PreviewPresetKind, RegistryRepairAttemptState,
    SettingIndexEntry, SettingsCategory, SettingsEscapeAction, SettingsNavRailKeyState,
    SettingsSearchIndex, build_font_picker_options, category_detail_items, clamp_preview_size_px,
    compute_settings_layout, display_default_preview_text, fetch_audit_page_and_global_total,
    is_narrow_rail, resolve_scroll_index, resolve_settings_escape, sanitize_system_font_families,
};
use crate::views::settings::sections::{
    render_agent_section, render_appearance_section, render_libraries_section,
    render_system_section,
};
use crate::views::settings::widgets::render_status_badge;

pub const AUDIT_PAGE_SIZE: usize = 20;

pub const MCP_CLIENTS: [(&str, &str); 4] = [
    ("claude", "Claude"),
    ("cursor", "Cursor"),
    ("codex", "Codex"),
    ("antigravity", "Antigravity"),
];

/// Self-contained UI state for the two-pane searchable Settings view.
pub struct SettingsState {
    pub open: bool,
    pub active_category: SettingsCategory,
    pub nav_rail_focus: FocusHandle,
    pub nav_rail_key: SettingsNavRailKeyState,
    pub search_input: Entity<InputState>,
    pub search_query: String,
    pub search_selected_idx: usize,
    pub narrow_search_expanded: bool,
    pub expanded: HashSet<&'static str>,
    pub highlighted_entry_id: Option<&'static str>,
    pub highlight_seq: u64,
    pub detail_scroll: ScrollHandle,
    pub port_input: Entity<InputState>,
    pub add_client_input: Entity<InputState>,
    pub audit_action_input: Entity<InputState>,
    pub audit_client_input: Entity<InputState>,
    pub token_revealed: bool,
    pub copied_feedback: Option<&'static str>,
    pub copy_seq: u64,
    pub mcp_client_tab: &'static str,
    pub repair_attempt: RegistryRepairAttemptState,
    pub repair_confirm_open: bool,
    pub repair_dialog_focus: FocusHandle,
    pub audit_entries: Vec<AuditEntry>,
    pub audit_total: usize,
    pub audit_global_total: GlobalAuditTotalState,
    pub audit_offset: usize,
    pub audit_gen: u64,
    pub font_picker_target: Option<FontPickerTarget>,
    pub font_picker_anchor: Option<Point<Pixels>>,
    font_picker_anchor_corner: Anchor,
    pub font_picker_search_input: Entity<InputState>,
    pub font_picker_query: String,
    pub font_picker_selected_idx: usize,
    pub font_picker_scroll: ScrollHandle,
    pub font_picker_focus: FocusHandle,
    pub ui_font_trigger_focus: FocusHandle,
    pub code_font_trigger_focus: FocusHandle,
    pub ui_font_trigger_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub code_font_trigger_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub system_font_families: Vec<String>,
    pub default_preview_text_input: Entity<InputState>,
    pub default_preview_text_draft: String,
    pub default_preview_size_slider: Entity<SliderState>,
    pub default_preview_size_draft: u32,
    _search_sub: Subscription,
    _font_picker_search_sub: Subscription,
    _default_preview_text_sub: Subscription,
    _default_preview_slider_sub: Subscription,
}

impl SettingsState {
    pub fn new(
        initial_port: u16,
        initial_preview_text: &str,
        initial_preview_size: u32,
        lang: LanguagePref,
        window: &mut Window,
        cx: &mut Context<AppShell>,
    ) -> Self {
        let search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr(lang, StrKey::SettingsSearchPlaceholder))
        });
        let port_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(tr(lang, StrKey::SettingsPortPlaceholder))
                .default_value(initial_port.to_string())
        });
        let add_client_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr(lang, StrKey::SettingsAddClientPlaceholder))
        });
        let audit_action_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(tr(lang, StrKey::SettingsAuditActionPlaceholder))
        });
        let audit_client_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(tr(lang, StrKey::SettingsAuditClientPlaceholder))
        });
        let font_picker_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr(lang, StrKey::SettingsFontPickerPlaceholder))
        });
        let clamped_preview_size = clamp_preview_size_px(initial_preview_size);
        let initial_display_preview = display_default_preview_text(initial_preview_text).to_owned();
        let default_preview_text_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(tr(lang, StrKey::SettingsPreviewTextPlaceholder))
                .default_value(initial_display_preview.clone())
        });
        let default_preview_size_slider = cx.new(|_| {
            SliderState::new()
                .min(MIN_PREVIEW_SIZE_PX as f32)
                .max(MAX_PREVIEW_SIZE_PX as f32)
                .step(1.0)
                .default_value(clamped_preview_size as f32)
        });

        let search_sub = cx.subscribe_in(
            &search_input,
            window,
            |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.settings_state.search_query = input.read(cx).value().to_string();
                    this.settings_state.search_selected_idx = 0;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    let hits = SettingsSearchIndex::search(&this.settings_state.search_query);
                    if !hits.is_empty() {
                        let idx = this
                            .settings_state
                            .search_selected_idx
                            .min(hits.len().saturating_sub(1));
                        let entry = hits[idx];
                        jump_to_setting_entry(this, entry, window, cx);
                    }
                }
                _ => {}
            },
        );

        let font_picker_search_sub = cx.subscribe_in(
            &font_picker_search_input,
            window,
            |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.settings_state.font_picker_query = input.read(cx).value().to_string();
                    this.settings_state.font_picker_selected_idx = 0;
                    this.settings_state.font_picker_scroll.scroll_to_item(0);
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    if let Some(target) = this.settings_state.font_picker_target {
                        commit_font_picker_selection(this, target, window, cx);
                    }
                }
                _ => {}
            },
        );

        let default_preview_text_sub = cx.subscribe_in(
            &default_preview_text_input,
            window,
            |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.settings_state.default_preview_text_draft =
                        input.read(cx).value().to_string();
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    save_default_preview_text_from_input(this, window, cx);
                }
                _ => {}
            },
        );

        let default_preview_slider_sub = cx.subscribe_in(
            &default_preview_size_slider,
            window,
            |this, _slider, event: &SliderEvent, window, cx| match event {
                SliderEvent::Change(val) => {
                    let size = clamp_preview_size_px(val.end().max(0.0).round() as u32);
                    if this.settings_state.default_preview_size_draft != size {
                        this.settings_state.default_preview_size_draft = size;
                        this.apply_toolbar_preview_size(size, window, cx);
                    }
                }
                SliderEvent::Release(val) => {
                    let size = clamp_preview_size_px(val.end().max(0.0).round() as u32);
                    set_default_preview_size(this, size, window, cx);
                }
            },
        );

        let mut expanded = HashSet::new();
        for expander in DEFAULT_EXPANDED_EXPANDERS {
            expanded.insert(expander);
        }

        Self {
            open: false,
            active_category: SettingsCategory::Appearance,
            nav_rail_focus: cx.focus_handle(),
            nav_rail_key: SettingsNavRailKeyState::default(),
            search_input,
            search_query: String::new(),
            search_selected_idx: 0,
            narrow_search_expanded: false,
            expanded,
            highlighted_entry_id: None,
            highlight_seq: 0,
            detail_scroll: ScrollHandle::new(),
            port_input,
            add_client_input,
            audit_action_input,
            audit_client_input,
            token_revealed: false,
            copied_feedback: None,
            copy_seq: 0,
            mcp_client_tab: "claude",
            repair_attempt: RegistryRepairAttemptState::default(),
            repair_confirm_open: false,
            repair_dialog_focus: cx.focus_handle(),
            audit_entries: Vec::new(),
            audit_total: 0,
            audit_global_total: GlobalAuditTotalState::Loading,
            audit_offset: 0,
            audit_gen: 0,
            font_picker_target: None,
            font_picker_anchor: None,
            font_picker_anchor_corner: Anchor::TopRight,
            font_picker_search_input,
            font_picker_query: String::new(),
            font_picker_selected_idx: 0,
            font_picker_scroll: ScrollHandle::new(),
            font_picker_focus: cx.focus_handle(),
            ui_font_trigger_focus: cx.focus_handle(),
            code_font_trigger_focus: cx.focus_handle(),
            ui_font_trigger_bounds: Rc::new(Cell::new(None)),
            code_font_trigger_bounds: Rc::new(Cell::new(None)),
            system_font_families: Vec::new(),
            default_preview_text_input,
            default_preview_text_draft: initial_display_preview,
            default_preview_size_slider,
            default_preview_size_draft: clamped_preview_size,
            _search_sub: search_sub,
            _font_picker_search_sub: font_picker_search_sub,
            _default_preview_text_sub: default_preview_text_sub,
            _default_preview_slider_sub: default_preview_slider_sub,
        }
    }

    /// Clear open font picker popover state without requiring a `Window` handle.
    pub fn dismiss_font_picker_state(&mut self) -> bool {
        let was_open = self.font_picker_target.is_some() || self.font_picker_anchor.is_some();
        self.font_picker_target = None;
        self.font_picker_anchor = None;
        self.font_picker_query.clear();
        self.font_picker_selected_idx = 0;
        was_open
    }

    pub fn is_expanded(&self, expander_id: &'static str) -> bool {
        self.expanded.contains(expander_id)
    }

    pub fn toggle_expander(&mut self, expander_id: &'static str) {
        if !self.expanded.remove(expander_id) {
            self.expanded.insert(expander_id);
        }
    }

    pub fn update_placeholders(
        &self,
        lang: LanguagePref,
        window: &mut Window,
        cx: &mut Context<AppShell>,
    ) {
        self.search_input.update(cx, |s, cx| {
            s.set_placeholder(tr(lang, StrKey::SettingsSearchPlaceholder), window, cx)
        });
        self.port_input.update(cx, |s, cx| {
            s.set_placeholder(tr(lang, StrKey::SettingsPortPlaceholder), window, cx)
        });
        self.add_client_input.update(cx, |s, cx| {
            s.set_placeholder(tr(lang, StrKey::SettingsAddClientPlaceholder), window, cx)
        });
        self.audit_action_input.update(cx, |s, cx| {
            s.set_placeholder(tr(lang, StrKey::SettingsAuditActionPlaceholder), window, cx)
        });
        self.audit_client_input.update(cx, |s, cx| {
            s.set_placeholder(tr(lang, StrKey::SettingsAuditClientPlaceholder), window, cx)
        });
        self.font_picker_search_input.update(cx, |s, cx| {
            s.set_placeholder(tr(lang, StrKey::SettingsFontPickerPlaceholder), window, cx)
        });
        self.default_preview_text_input.update(cx, |s, cx| {
            s.set_placeholder(tr(lang, StrKey::SettingsPreviewTextPlaceholder), window, cx)
        });
    }
}

// ---------------------------------------------------------------------------
// Navigation, Search Jump & Keyboard Helpers
// ---------------------------------------------------------------------------

pub fn open_settings(shell: &mut AppShell, window: &mut Window, cx: &mut Context<AppShell>) {
    shell.close_popovers(cx);
    shell.settings_state.open = true;
    shell.settings_state.nav_rail_key.focused = shell.settings_state.active_category;
    if let Some(svc) = shell.service_arc() {
        let port = svc.config().http_api.port;
        shell.settings_state.port_input.update(cx, |state, cx| {
            state.set_value(port.to_string(), window, cx)
        });
    }
    let (preview_text, preview_size) = {
        let appearance = &cx.global::<UiTheme>().appearance;
        (
            display_default_preview_text(&appearance.preview_text).to_owned(),
            clamp_preview_size_px(appearance.preview_size),
        )
    };
    shell.settings_state.default_preview_text_draft = preview_text.clone();
    shell
        .settings_state
        .default_preview_text_input
        .update(cx, |state, cx| state.set_value(preview_text, window, cx));
    shell.settings_state.default_preview_size_draft = preview_size;
    shell
        .settings_state
        .default_preview_size_slider
        .update(cx, |state, cx| {
            state.set_value(preview_size as f32, window, cx)
        });
    refresh_audit_log(shell, cx);
    cx.notify();
}

pub fn close_settings(shell: &mut AppShell, window: &mut Window, cx: &mut Context<AppShell>) {
    shell.settings_state.open = false;
    shell.settings_state.narrow_search_expanded = false;
    shell.settings_state.repair_confirm_open = false;
    shell.settings_state.dismiss_font_picker_state();
    clear_settings_search(shell, window, cx);
    cx.notify();
}

pub fn focus_settings_search(
    shell: &mut AppShell,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) {
    let width = f32::from(window.viewport_size().width);
    if is_narrow_rail(width) {
        shell.settings_state.narrow_search_expanded = true;
    }
    let handle = shell.settings_state.search_input.focus_handle(cx);
    window.focus(&handle, cx);
    cx.notify();
}

pub fn clear_settings_search(
    shell: &mut AppShell,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) {
    shell.settings_state.search_query.clear();
    shell.settings_state.search_selected_idx = 0;
    shell.settings_state.narrow_search_expanded = false;
    shell
        .settings_state
        .search_input
        .update(cx, |state, cx| state.set_value("", window, cx));
}

/// Execute a search-result jump:
/// 1. Switch right pane to owning category.
/// 2. Automatically expand owning collapsed expander.
/// 3. Scroll the matched setting card into view.
/// 4. Apply a temporary `1.8 s` accent highlight via a single one-shot async timer.
pub fn jump_to_setting_entry(
    shell: &mut AppShell,
    entry: &'static SettingIndexEntry,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) {
    shell.settings_state.active_category = entry.category;
    shell.settings_state.nav_rail_key.focused = entry.category;
    if let Some(expander) = entry.expander_id {
        shell.settings_state.expanded.insert(expander);
    }
    if entry.category == SettingsCategory::Agent {
        refresh_audit_log(shell, cx);
    }
    let window_width = f32::from(window.viewport_size().width);
    let include_strip =
        !compute_settings_layout(window_width).two_column && has_companion_panel(entry.category);
    if let Some(scroll_idx) = resolve_scroll_index(entry, include_strip) {
        shell
            .settings_state
            .detail_scroll
            .scroll_to_item(scroll_idx);
    }

    shell.settings_state.highlighted_entry_id = Some(entry.id);
    shell.settings_state.highlight_seq = shell.settings_state.highlight_seq.wrapping_add(1);
    let seq = shell.settings_state.highlight_seq;

    clear_settings_search(shell, window, cx);

    // Single one-shot timer; does NOT repeat when idle.
    cx.spawn(async move |this, cx| {
        cx.background_executor()
            .timer(Duration::from_millis(1800))
            .await;
        let _ = this.update(cx, |shell, cx| {
            if shell.settings_state.highlight_seq == seq {
                shell.settings_state.highlighted_entry_id = None;
                cx.notify();
            }
        });
    })
    .detach();

    cx.notify();
}

/// Handle capture-phase shortcuts while Settings is open so `Ctrl+F`, `ArrowDown`/`ArrowUp`
/// navigation across search results, and `Esc` work even while a text `Input` holds focus.
pub fn handle_settings_capture_key_down(
    shell: &mut AppShell,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) -> bool {
    if !shell.settings_state.open || shell.settings_state.repair_confirm_open {
        return false;
    }

    let key = event.keystroke.key.as_str();
    let mods = event.keystroke.modifiers;

    if let Some(target) = shell.settings_state.font_picker_target {
        if mods.control && key.eq_ignore_ascii_case("f") {
            let handle = shell
                .settings_state
                .font_picker_search_input
                .focus_handle(cx);
            window.focus(&handle, cx);
            return true;
        }
        let options = build_font_picker_options(
            &shell.settings_state.system_font_families,
            &shell.settings_state.font_picker_query,
            target == FontPickerTarget::Code,
        );
        match key {
            "down" => {
                if !options.is_empty() {
                    let next = (shell.settings_state.font_picker_selected_idx + 1) % options.len();
                    shell.settings_state.font_picker_selected_idx = next;
                    shell.settings_state.font_picker_scroll.scroll_to_item(next);
                    cx.notify();
                }
                return true;
            }
            "up" => {
                if !options.is_empty() {
                    let next = if shell.settings_state.font_picker_selected_idx == 0 {
                        options.len() - 1
                    } else {
                        shell.settings_state.font_picker_selected_idx - 1
                    };
                    shell.settings_state.font_picker_selected_idx = next;
                    shell.settings_state.font_picker_scroll.scroll_to_item(next);
                    cx.notify();
                }
                return true;
            }
            "escape" => {
                close_font_picker(shell, window, cx);
                return true;
            }
            _ => return false,
        }
    }

    if mods.control && key.eq_ignore_ascii_case("f") {
        focus_settings_search(shell, window, cx);
        return true;
    }

    if !shell.settings_state.search_query.trim().is_empty() {
        let hits = SettingsSearchIndex::search(&shell.settings_state.search_query);
        if !hits.is_empty() {
            match key {
                "down" => {
                    shell.settings_state.search_selected_idx =
                        (shell.settings_state.search_selected_idx + 1) % hits.len();
                    cx.notify();
                    return true;
                }
                "up" => {
                    shell.settings_state.search_selected_idx =
                        if shell.settings_state.search_selected_idx == 0 {
                            hits.len() - 1
                        } else {
                            shell.settings_state.search_selected_idx - 1
                        };
                    cx.notify();
                    return true;
                }
                _ => {}
            }
        }
    }

    if key == "escape"
        && (!shell.settings_state.search_query.is_empty()
            || shell.settings_state.narrow_search_expanded)
    {
        clear_settings_search(shell, window, cx);
        cx.notify();
        return true;
    }

    false
}

/// Handle bubble-phase keyboard shortcuts while the Settings view is open (`/` and `Esc`).
/// Returns `true` if the key event was handled.
pub fn handle_settings_key_down(
    shell: &mut AppShell,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) -> bool {
    if !shell.settings_state.open {
        return false;
    }

    let key = event.keystroke.key.as_str();
    let mods = event.keystroke.modifiers;

    if let Some(target) = shell.settings_state.font_picker_target {
        if key == "escape" {
            close_font_picker(shell, window, cx);
            return true;
        }
        if key == "enter"
            && !shell
                .settings_state
                .font_picker_search_input
                .focus_handle(cx)
                .is_focused(window)
        {
            commit_font_picker_selection(shell, target, window, cx);
            return true;
        }
        return false;
    }

    // `Ctrl+F` or bare `/` focuses Settings search.
    if (mods.control && key.eq_ignore_ascii_case("f")) || (!mods.control && !mods.alt && key == "/")
    {
        focus_settings_search(shell, window, cx);
        return true;
    }

    if !shell.settings_state.search_query.trim().is_empty() {
        let hits = SettingsSearchIndex::search(&shell.settings_state.search_query);
        if !hits.is_empty() {
            match key {
                "down" => {
                    shell.settings_state.search_selected_idx =
                        (shell.settings_state.search_selected_idx + 1) % hits.len();
                    cx.notify();
                    return true;
                }
                "up" => {
                    shell.settings_state.search_selected_idx =
                        if shell.settings_state.search_selected_idx == 0 {
                            hits.len() - 1
                        } else {
                            shell.settings_state.search_selected_idx - 1
                        };
                    cx.notify();
                    return true;
                }
                "enter" => {
                    let idx = shell
                        .settings_state
                        .search_selected_idx
                        .min(hits.len().saturating_sub(1));
                    let entry = hits[idx];
                    jump_to_setting_entry(shell, entry, window, cx);
                    return true;
                }
                _ => {}
            }
        }
    }

    if key == "escape" {
        match resolve_settings_escape(
            shell.settings_state.repair_confirm_open,
            shell.settings_state.font_picker_target.is_some(),
            !shell.settings_state.search_query.is_empty()
                || shell.settings_state.narrow_search_expanded,
        ) {
            SettingsEscapeAction::CloseRepairConfirm => {
                shell.settings_state.repair_confirm_open = false;
                cx.notify();
                return true;
            }
            SettingsEscapeAction::CloseFontPicker => {
                close_font_picker(shell, window, cx);
                return true;
            }
            SettingsEscapeAction::ClearSearch => {
                clear_settings_search(shell, window, cx);
                cx.notify();
                return true;
            }
            SettingsEscapeAction::CloseSettings => {
                close_settings(shell, window, cx);
                return true;
            }
        }
    }

    false
}

// ---------------------------------------------------------------------------
// Live-Wired Actions: Appearance, Libraries, Registry Repair, Agent, Language, System
// ---------------------------------------------------------------------------

fn persist_and_apply_appearance(
    shell: &mut AppShell,
    mutate: impl FnOnce(&mut font_core::model::AppearanceConfig),
    window: &mut Window,
    cx: &mut Context<AppShell>,
) -> bool {
    let (mut next, facts) = {
        let ui = cx.global::<UiTheme>();
        (ui.appearance.clone(), ui.facts)
    };
    mutate(&mut next);
    let mut persisted_ok = true;
    let applied = if let Some(svc) = shell.service_arc() {
        match svc.update_appearance(next.clone()) {
            Ok(normalized) => {
                shell.set_error(None);
                normalized
            }
            Err(err) => {
                persisted_ok = false;
                shell.set_error(Some(err.to_string()));
                next.normalized()
            }
        }
    } else {
        next.normalized()
    };
    if persisted_ok {
        theme::apply_appearance(window, cx, &applied, &facts);
        shell.refresh_tray_snapshot(cx);
    }
    cx.notify();
    persisted_ok
}

pub fn set_theme_mode_pref(
    shell: &mut AppShell,
    mode: ThemeModePref,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) {
    persist_and_apply_appearance(shell, |a| a.theme = mode, window, cx);
}

pub fn set_backdrop_pref(
    shell: &mut AppShell,
    backdrop: BackdropPref,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) {
    persist_and_apply_appearance(shell, |a| a.backdrop = backdrop, window, cx);
}

pub fn set_accent_preset(
    shell: &mut AppShell,
    preset: AccentPreset,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) {
    persist_and_apply_appearance(shell, |a| a.accent_preset = preset, window, cx);
}

pub fn toggle_reduce_transparency(
    shell: &mut AppShell,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) {
    persist_and_apply_appearance(
        shell,
        |a| a.reduce_transparency = !a.reduce_transparency,
        window,
        cx,
    );
}

pub fn set_ui_font_family(
    shell: &mut AppShell,
    family: Option<String>,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) {
    persist_and_apply_appearance(
        shell,
        |a| a.ui_font_family = normalize_font_family(family),
        window,
        cx,
    );
}

pub fn set_code_font_family(
    shell: &mut AppShell,
    family: Option<String>,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) {
    persist_and_apply_appearance(
        shell,
        |a| a.code_font_family = normalize_font_family(family),
        window,
        cx,
    );
}

pub fn set_ui_scale_pref(
    shell: &mut AppShell,
    scale: UiScalePref,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) {
    persist_and_apply_appearance(shell, |a| a.ui_scale = scale, window, cx);
}

pub fn reset_typography_defaults(
    shell: &mut AppShell,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) {
    let lang = shell.language();
    if !persist_and_apply_appearance(
        shell,
        |a| {
            a.ui_font_family = None;
            a.code_font_family = None;
            a.ui_scale = UiScalePref::Standard;
        },
        window,
        cx,
    ) {
        return;
    }
    shell.set_notice(Some(
        tr(lang, StrKey::SettingsTypographyResetNotice).to_owned(),
    ));
    cx.notify();
}

pub fn save_default_preview_text(
    shell: &mut AppShell,
    text: String,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) {
    let lang = shell.language();
    if !persist_and_apply_appearance(shell, |a| a.preview_text = text.clone(), window, cx) {
        return;
    }
    let display_text = display_default_preview_text(&text).to_owned();
    shell.settings_state.default_preview_text_draft = display_text.clone();
    shell
        .settings_state
        .default_preview_text_input
        .update(cx, |state, cx| state.set_value(display_text, window, cx));
    shell.apply_toolbar_preview_text(text, window, cx);
    shell.set_notice(Some(
        tr(lang, StrKey::SettingsPreviewSavedNotice).to_owned(),
    ));
    cx.notify();
}

pub fn save_default_preview_text_from_input(
    shell: &mut AppShell,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) {
    let text = shell
        .settings_state
        .default_preview_text_input
        .read(cx)
        .value()
        .to_string();
    save_default_preview_text(shell, text, window, cx);
}

pub fn apply_default_preview_preset(
    shell: &mut AppShell,
    preset: PreviewPresetKind,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) {
    save_default_preview_text(shell, preset.text().to_owned(), window, cx);
}

pub fn set_default_preview_size(
    shell: &mut AppShell,
    size_px: u32,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) {
    let clamped = clamp_preview_size_px(size_px);
    if !persist_and_apply_appearance(shell, |a| a.preview_size = clamped, window, cx) {
        return;
    }
    shell.settings_state.default_preview_size_draft = clamped;
    shell
        .settings_state
        .default_preview_size_slider
        .update(cx, |state, cx| state.set_value(clamped as f32, window, cx));
    shell.apply_toolbar_preview_size(clamped, window, cx);
}

pub fn step_default_preview_size(
    shell: &mut AppShell,
    delta: i32,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) {
    let cur = shell.settings_state.default_preview_size_draft as i32;
    let next = (cur + delta).clamp(MIN_PREVIEW_SIZE_PX as i32, MAX_PREVIEW_SIZE_PX as i32) as u32;
    set_default_preview_size(shell, next, window, cx);
}

pub fn adopt_toolbar_as_default_preview(
    shell: &mut AppShell,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) {
    let lang = shell.language();
    let text = shell.raw_preview_text().to_owned();
    let size = clamp_preview_size_px(shell.preview_size().max(0.0).round() as u32);
    if !persist_and_apply_appearance(
        shell,
        |a| {
            a.preview_text = text.clone();
            a.preview_size = size;
        },
        window,
        cx,
    ) {
        return;
    }
    let normalized_text = display_default_preview_text(&text).to_owned();
    shell.settings_state.default_preview_text_draft = normalized_text.clone();
    shell
        .settings_state
        .default_preview_text_input
        .update(cx, |state, cx| state.set_value(normalized_text, window, cx));
    shell.settings_state.default_preview_size_draft = size;
    shell
        .settings_state
        .default_preview_size_slider
        .update(cx, |state, cx| state.set_value(size as f32, window, cx));
    shell.set_notice(Some(
        tr(lang, StrKey::SettingsPreviewAdoptedNotice).to_owned(),
    ));
    cx.notify();
}

pub fn reset_default_preview(
    shell: &mut AppShell,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) {
    let lang = shell.language();
    if !persist_and_apply_appearance(
        shell,
        |a| {
            a.preview_text.clear();
            a.preview_size = DEFAULT_PREVIEW_SIZE_PX;
        },
        window,
        cx,
    ) {
        return;
    }
    shell.settings_state.default_preview_text_draft.clear();
    shell
        .settings_state
        .default_preview_text_input
        .update(cx, |state, cx| state.set_value("", window, cx));
    shell.settings_state.default_preview_size_draft = DEFAULT_PREVIEW_SIZE_PX;
    shell
        .settings_state
        .default_preview_size_slider
        .update(cx, |state, cx| {
            state.set_value(DEFAULT_PREVIEW_SIZE_PX as f32, window, cx)
        });
    shell.apply_toolbar_preview_text(String::new(), window, cx);
    shell.apply_toolbar_preview_size(DEFAULT_PREVIEW_SIZE_PX, window, cx);
    shell.set_notice(Some(
        tr(lang, StrKey::SettingsPreviewResetNotice).to_owned(),
    ));
    cx.notify();
}

pub fn open_font_picker(
    shell: &mut AppShell,
    target: FontPickerTarget,
    anchor: Point<Pixels>,
    corner: Anchor,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) {
    let families = sanitize_system_font_families(cx.text_system().all_font_names());
    let configured = {
        let appearance = &cx.global::<UiTheme>().appearance;
        match target {
            FontPickerTarget::Ui => appearance.ui_font_family.clone(),
            FontPickerTarget::Code => appearance.code_font_family.clone(),
        }
    };

    shell.settings_state.system_font_families = families;
    shell.settings_state.font_picker_query.clear();
    shell
        .settings_state
        .font_picker_search_input
        .update(cx, |state, cx| state.set_value("", window, cx));

    let options = build_font_picker_options(
        &shell.settings_state.system_font_families,
        "",
        target == FontPickerTarget::Code,
    );
    let selected_idx = match configured.as_deref() {
        None => 0,
        Some(active) => options
            .iter()
            .position(|opt| {
                opt.family
                    .as_deref()
                    .is_some_and(|name| name.eq_ignore_ascii_case(active))
            })
            .unwrap_or(0),
    };

    shell.settings_state.font_picker_target = Some(target);
    shell.settings_state.font_picker_anchor = Some(anchor);
    shell.settings_state.font_picker_anchor_corner = corner;
    shell.settings_state.font_picker_selected_idx = selected_idx;
    shell
        .settings_state
        .font_picker_scroll
        .scroll_to_item(selected_idx);

    let handle = shell
        .settings_state
        .font_picker_search_input
        .focus_handle(cx);
    window.focus(&handle, cx);
    cx.notify();
}

pub fn close_font_picker(shell: &mut AppShell, window: &mut Window, cx: &mut Context<AppShell>) {
    let Some(target) = shell.settings_state.font_picker_target else {
        return;
    };
    shell.settings_state.dismiss_font_picker_state();
    let return_handle = match target {
        FontPickerTarget::Ui => shell.settings_state.ui_font_trigger_focus.clone(),
        FontPickerTarget::Code => shell.settings_state.code_font_trigger_focus.clone(),
    };
    window.focus(&return_handle, cx);
    cx.notify();
}

fn apply_font_picker_selection(
    shell: &mut AppShell,
    target: FontPickerTarget,
    family: Option<String>,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) {
    match target {
        FontPickerTarget::Ui => set_ui_font_family(shell, family, window, cx),
        FontPickerTarget::Code => set_code_font_family(shell, family, window, cx),
    }
    close_font_picker(shell, window, cx);
}

fn commit_font_picker_selection(
    shell: &mut AppShell,
    target: FontPickerTarget,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) {
    let options = build_font_picker_options(
        &shell.settings_state.system_font_families,
        &shell.settings_state.font_picker_query,
        target == FontPickerTarget::Code,
    );
    if !options.is_empty() {
        let idx = shell
            .settings_state
            .font_picker_selected_idx
            .min(options.len().saturating_sub(1));
        let chosen = options[idx].family.clone();
        apply_font_picker_selection(shell, target, chosen, window, cx);
    }
}

pub fn open_folder_in_explorer(shell: &mut AppShell, path: &Path, cx: &mut Context<AppShell>) {
    #[cfg(windows)]
    {
        if let Err(err) = std::process::Command::new("explorer.exe").arg(path).spawn() {
            let msg = match shell.language() {
                LanguagePref::ZhCn => format!("无法打开资源管理器：{err}"),
                LanguagePref::En => format!("Failed to open File Explorer: {err}"),
            };
            shell.set_error(Some(msg));
            cx.notify();
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (shell, path, cx);
    }
}

pub fn run_registry_repair_dry_run(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    let Some(svc) = shell.service_arc() else {
        return;
    };
    shell
        .settings_state
        .expanded
        .insert(EXPANDER_REGISTRY_REPAIR);
    shell.settings_state.repair_attempt.begin_dry_run();
    shell.set_notice(Some(
        crate::i18n::pick(
            shell.language(),
            "正在预检 HKCU 字体注册表…",
            "Inspecting HKCU font registry…",
        )
        .to_owned(),
    ));
    cx.notify();

    cx.spawn(async move |this, cx| {
        let res = cx
            .background_executor()
            .spawn(async move { svc.repair_registry(true) })
            .await;
        let _ = this.update(cx, |shell, cx| {
            match res {
                Ok(report) => {
                    let msg = match (shell.language(), report.actions.is_empty()) {
                        (LanguagePref::ZhCn, true) => {
                            "预检完成：未发现 HKCU 字体注册表异常".to_owned()
                        }
                        (LanguagePref::ZhCn, false) => format!(
                            "预检完成：发现 {} 项异常，可点击“备份并执行修复”处理",
                            report.actions.len()
                        ),
                        (LanguagePref::En, true) => {
                            "Dry run complete: no HKCU font registry issues found".to_owned()
                        }
                        (LanguagePref::En, false) => format!(
                            "Dry run complete: found {} issue(s); click Backup & Repair to fix",
                            report.actions.len()
                        ),
                    };
                    shell.settings_state.repair_attempt.finish_ok(report);
                    shell.set_notice(Some(msg));
                    shell.set_error(None);
                }
                Err(err) => {
                    shell
                        .settings_state
                        .repair_attempt
                        .finish_err(true, err.to_string());
                    shell.set_error(Some(err.to_string()));
                }
            }
            cx.notify();
        });
    })
    .detach();
}

pub fn execute_registry_repair_apply(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    let Some(svc) = shell.service_arc() else {
        return;
    };
    shell.settings_state.repair_confirm_open = false;
    shell.settings_state.repair_attempt.begin_apply();
    shell.set_notice(Some(
        crate::i18n::pick(
            shell.language(),
            "正在备份并修复 HKCU 字体注册表…",
            "Backing up and repairing HKCU font registry…",
        )
        .to_owned(),
    ));
    cx.notify();

    cx.spawn(async move |this, cx| {
        let res = cx
            .background_executor()
            .spawn(async move { svc.repair_registry_for_caller(&CallerContext::gui(), false) })
            .await;
        let _ = this.update(cx, |shell, cx| {
            match res {
                Ok(report) => {
                    let msg = match shell.language() {
                        LanguagePref::ZhCn => {
                            let backup_msg = report
                                .backup_path
                                .as_deref()
                                .map(|p| format!("，备份已保存至 {}", p.display()))
                                .unwrap_or_default();
                            format!(
                                "注册表修复完成：共应用 {} 项变更{}",
                                report.applied_count, backup_msg
                            )
                        }
                        LanguagePref::En => {
                            let backup_msg = report
                                .backup_path
                                .as_deref()
                                .map(|p| format!("; backup saved to {}", p.display()))
                                .unwrap_or_default();
                            format!(
                                "Registry repair complete: applied {} change(s){}",
                                report.applied_count, backup_msg
                            )
                        }
                    };
                    shell.set_notice(Some(msg));
                    shell.settings_state.repair_attempt.finish_ok(report);
                    shell.set_error(None);
                    shell.reload_cached(cx);
                    refresh_audit_log(shell, cx);
                }
                Err(err) => {
                    shell
                        .settings_state
                        .repair_attempt
                        .finish_err(false, err.to_string());
                    shell.set_error(Some(err.to_string()));
                }
            }
            cx.notify();
        });
    })
    .detach();
}

pub fn toggle_http_api_enabled(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    let Some(svc) = shell.service_arc() else {
        return;
    };
    let mut cfg = svc.config().http_api;
    let target_enabled = !(cfg.enabled && shell.http_running_port().is_some());
    cfg.enabled = target_enabled;
    if target_enabled && cfg.token.as_deref().is_none_or(|t| t.trim().is_empty()) {
        cfg.token = Some(generate_bearer_token());
    }
    match svc.update_http_api_config(cfg) {
        Ok(_) => {
            shell.sync_http_server(cx);
        }
        Err(err) => {
            shell.set_error(Some(err.to_string()));
            cx.notify();
        }
    }
}

pub fn apply_http_port_delta(
    shell: &mut AppShell,
    delta: i32,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) {
    let Some(svc) = shell.service_arc() else {
        return;
    };
    let mut cfg = svc.config().http_api;
    let next_port = (i32::from(cfg.port) + delta).clamp(1024, 65535) as u16;
    cfg.port = next_port;
    shell
        .settings_state
        .port_input
        .update(cx, |s, cx| s.set_value(next_port.to_string(), window, cx));
    match svc.update_http_api_config(cfg) {
        Ok(_) => {
            let msg = match shell.language() {
                LanguagePref::ZhCn => format!("已更新 HTTP 端口为 {next_port}"),
                LanguagePref::En => format!("Updated HTTP port to {next_port}"),
            };
            shell.set_notice(Some(msg));
            shell.set_error(None);
            shell.sync_http_server(cx);
        }
        Err(err) => {
            shell.set_error(Some(err.to_string()));
            cx.notify();
        }
    }
}

pub fn apply_http_port_from_input(
    shell: &mut AppShell,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) {
    let Some(svc) = shell.service_arc() else {
        return;
    };
    let raw = shell
        .settings_state
        .port_input
        .read(cx)
        .value()
        .trim()
        .to_owned();
    let Ok(port) = raw.parse::<u16>() else {
        let msg = match shell.language() {
            LanguagePref::ZhCn => format!("端口格式无效：{raw}（请输入 1024–65535）"),
            LanguagePref::En => format!("Invalid port: {raw} (enter 1024–65535)"),
        };
        shell.set_error(Some(msg));
        cx.notify();
        return;
    };
    if port < 1024 {
        shell.set_error(Some(
            crate::i18n::pick(
                shell.language(),
                "建议使用 1024–65535 范围内的非特权本地端口",
                "Use an unprivileged local port in the 1024–65535 range",
            )
            .to_owned(),
        ));
        cx.notify();
        return;
    }
    let mut cfg = svc.config().http_api;
    cfg.port = port;
    shell
        .settings_state
        .port_input
        .update(cx, |s, cx| s.set_value(port.to_string(), window, cx));
    match svc.update_http_api_config(cfg) {
        Ok(_) => {
            let msg = match shell.language() {
                LanguagePref::ZhCn => format!("已保存 HTTP 端口：{port}"),
                LanguagePref::En => format!("Saved HTTP port: {port}"),
            };
            shell.set_notice(Some(msg));
            shell.set_error(None);
            shell.sync_http_server(cx);
        }
        Err(err) => {
            shell.set_error(Some(err.to_string()));
            cx.notify();
        }
    }
}

pub fn reset_http_token(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    let Some(svc) = shell.service_arc() else {
        return;
    };
    let mut cfg = svc.config().http_api;
    cfg.token = Some(generate_bearer_token());
    match svc.update_http_api_config(cfg) {
        Ok(_) => {
            shell.set_notice(Some(
                crate::i18n::pick(
                    shell.language(),
                    "已生成新的 256 位随机 Bearer 令牌",
                    "Generated a new 256-bit random Bearer token",
                )
                .to_owned(),
            ));
            shell.set_error(None);
            shell.sync_http_server(cx);
        }
        Err(err) => {
            shell.set_error(Some(err.to_string()));
            cx.notify();
        }
    }
}

pub fn copy_text_with_feedback(
    shell: &mut AppShell,
    text: String,
    key: &'static str,
    notice: &'static str,
    cx: &mut Context<AppShell>,
) {
    cx.write_to_clipboard(ClipboardItem::new_string(text));
    shell.settings_state.copied_feedback = Some(key);
    shell.settings_state.copy_seq = shell.settings_state.copy_seq.wrapping_add(1);
    let seq = shell.settings_state.copy_seq;
    shell.set_notice(Some(notice.into()));
    shell.set_error(None);

    // Single one-shot timer to clear "已复制" badge.
    cx.spawn(async move |this, cx| {
        cx.background_executor()
            .timer(Duration::from_millis(1800))
            .await;
        let _ = this.update(cx, |shell, cx| {
            if shell.settings_state.copy_seq == seq {
                shell.settings_state.copied_feedback = None;
                cx.notify();
            }
        });
    })
    .detach();

    cx.notify();
}

fn mutate_agent_policy(
    shell: &mut AppShell,
    mutate: impl FnOnce(&mut font_core::model::AgentPolicyConfig),
    cx: &mut Context<AppShell>,
) {
    let Some(svc) = shell.service_arc() else {
        return;
    };
    let mut policy = svc.config().agent_policy;
    mutate(&mut policy);
    match svc.set_agent_policy(policy) {
        Ok(()) => shell.set_error(None),
        Err(err) => shell.set_error(Some(err.to_string())),
    }
    cx.notify();
}

pub fn toggle_allow_l1_http(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    mutate_agent_policy(shell, |p| p.allow_l1_http = !p.allow_l1_http, cx);
}

pub fn toggle_allow_l2(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    mutate_agent_policy(
        shell,
        |p| {
            let next = !p.allow_l2;
            p.allow_l2 = next;
            p.allow_destructive_mutations = next;
        },
        cx,
    );
}

pub fn toggle_auto_safety_snapshot(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    mutate_agent_policy(
        shell,
        |p| p.auto_safety_snapshot = !p.auto_safety_snapshot,
        cx,
    );
}

pub fn set_client_l1_override(
    shell: &mut AppShell,
    client_id: String,
    allow: bool,
    cx: &mut Context<AppShell>,
) {
    mutate_agent_policy(
        shell,
        |p| {
            let entry = p
                .clients
                .entry(client_id)
                .or_insert_with(ClientPermission::default);
            entry.allow_l1 = Some(allow);
        },
        cx,
    );
}

pub fn set_client_l2_override(
    shell: &mut AppShell,
    client_id: String,
    allow: bool,
    cx: &mut Context<AppShell>,
) {
    mutate_agent_policy(
        shell,
        |p| {
            let entry = p
                .clients
                .entry(client_id)
                .or_insert_with(ClientPermission::default);
            entry.allow_l2 = Some(allow);
        },
        cx,
    );
}

pub fn refresh_audit_log(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    let Some(svc) = shell.service_arc() else {
        return;
    };
    let action_val = shell
        .settings_state
        .audit_action_input
        .read(cx)
        .value()
        .trim()
        .to_owned();
    let client_val = shell
        .settings_state
        .audit_client_input
        .read(cx)
        .value()
        .trim()
        .to_owned();

    let filter = AuditFilter {
        action: (!action_val.is_empty()).then_some(action_val),
        client_name: (!client_val.is_empty()).then_some(client_val),
        channel: None,
        success: None,
    };
    let offset = shell.settings_state.audit_offset;
    shell.settings_state.audit_gen = shell.settings_state.audit_gen.wrapping_add(1);
    let req_gen = shell.settings_state.audit_gen;
    shell.settings_state.audit_global_total = GlobalAuditTotalState::Loading;

    cx.spawn(async move |this, cx| {
        let (res, global_total) = cx
            .background_executor()
            .spawn(async move {
                fetch_audit_page_and_global_total(
                    &svc,
                    &filter,
                    PageParams::new(Some(AUDIT_PAGE_SIZE), Some(offset)),
                )
            })
            .await;

        let _ = this.update(cx, |shell, cx| {
            if shell.settings_state.audit_gen != req_gen {
                return;
            }
            shell.settings_state.audit_global_total = global_total;
            match res {
                Ok(page) => {
                    shell.settings_state.audit_entries = page.items;
                    shell.settings_state.audit_total = page.total;
                    shell.set_error(None);
                }
                Err(err) => {
                    shell.set_error(Some(err));
                }
            }
            cx.notify();
        });
    })
    .detach();
}

pub fn paginate_audit_log(shell: &mut AppShell, next_page: bool, cx: &mut Context<AppShell>) {
    if next_page {
        if shell.settings_state.audit_offset + AUDIT_PAGE_SIZE < shell.settings_state.audit_total {
            shell.settings_state.audit_offset += AUDIT_PAGE_SIZE;
        }
    } else {
        shell.settings_state.audit_offset = shell
            .settings_state
            .audit_offset
            .saturating_sub(AUDIT_PAGE_SIZE);
    }
    refresh_audit_log(shell, cx);
}

pub fn clear_audit_filters(shell: &mut AppShell, window: &mut Window, cx: &mut Context<AppShell>) {
    shell
        .settings_state
        .audit_action_input
        .update(cx, |s, cx| s.set_value("", window, cx));
    shell
        .settings_state
        .audit_client_input
        .update(cx, |s, cx| s.set_value("", window, cx));
    shell.settings_state.audit_offset = 0;
    refresh_audit_log(shell, cx);
}

pub fn set_language_pref(
    shell: &mut AppShell,
    lang: LanguagePref,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) {
    shell.apply_language(lang, window, cx);
}

fn mutate_system_config(
    shell: &mut AppShell,
    mutate: impl FnOnce(&mut font_core::model::SystemConfig),
    rescan: bool,
    cx: &mut Context<AppShell>,
) {
    let Some(svc) = shell.service_arc() else {
        return;
    };
    let mut sys = svc.config().system;
    mutate(&mut sys);
    match svc.update_system_config(sys.clone()) {
        Ok(_) => {
            shell.sync_system_runtime_flags(&sys);
            shell.set_error(None);
            if rescan {
                shell.start_background_scan(cx);
            }
        }
        Err(err) => shell.set_error(Some(err.to_string())),
    }
    cx.notify();
}

pub fn toggle_single_instance(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    mutate_system_config(shell, |s| s.single_instance = !s.single_instance, false, cx);
}

pub fn toggle_close_to_tray(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    mutate_system_config(shell, |s| s.close_to_tray = !s.close_to_tray, false, cx);
}

pub fn toggle_autostart(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    let Some(svc) = shell.service_arc() else {
        return;
    };
    let next_enabled = !svc.config().system.autostart;
    if let Err(err) = platform_win::sync_autostart(next_enabled) {
        shell.set_error(Some(err));
        cx.notify();
        return;
    }
    mutate_system_config(shell, |s| s.autostart = next_enabled, false, cx);
}

pub fn toggle_scan_system_fonts(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    mutate_system_config(
        shell,
        |s| s.scan_system_fonts = !s.scan_system_fonts,
        true,
        cx,
    );
}

pub fn toggle_scan_user_fonts(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    mutate_system_config(shell, |s| s.scan_user_fonts = !s.scan_user_fonts, true, cx);
}

// ---------------------------------------------------------------------------
// Two-Pane Searchable Settings Shell & Registry Repair ConfirmDialog
// ---------------------------------------------------------------------------

fn render_search_results_list(
    shell: &AppShell,
    hits: &[&'static SettingIndexEntry],
    cx: &mut Context<AppShell>,
) -> Div {
    let t = cx.global::<UiTheme>().tokens;
    let hover = t.hover.color();
    let pressed = t.pressed.color();
    let lang = shell.language();

    let mut list = v_flex().w_full().gap(px(2.));
    if hits.is_empty() {
        return list.child(
            div()
                .px(px(SPACE_SM))
                .py(px(SPACE_MD))
                .type_meta()
                .text_color(t.muted.color())
                .child(tr(lang, StrKey::SettingsSearchEmpty)),
        );
    }

    let active_idx = shell
        .settings_state
        .search_selected_idx
        .min(hits.len().saturating_sub(1));
    for (idx, entry) in hits.iter().copied().enumerate() {
        let selected = idx == active_idx;
        let sub_label = if entry.expander_id.is_some() {
            format!(
                "{} · {}",
                entry.category.label_for(lang),
                tr(lang, StrKey::SettingsAutoExpandSuffix)
            )
        } else {
            entry.category.label_for(lang).to_owned()
        };

        list = list.child(
            v_flex()
                .id(("settings-search-hit", idx))
                .w_full()
                .px(px(SPACE_SM))
                .py(px(6.))
                .gap(px(2.))
                .rounded(px(RADIUS_CONTROL))
                .cursor_pointer()
                .when(selected, |el| {
                    el.bg(t.selection.color())
                        .border_1()
                        .border_color(t.accent.color())
                })
                .when(!selected, |el| {
                    el.hover(move |s| s.bg(hover))
                        .active(move |s| s.bg(pressed))
                })
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    jump_to_setting_entry(this, entry, window, cx);
                }))
                .child(
                    div()
                        .type_body()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if selected {
                            t.accent_text.color()
                        } else {
                            t.ink.color()
                        })
                        .child(entry.title_for(lang)),
                )
                .child(
                    div()
                        .type_meta()
                        .text_color(t.muted.color())
                        .child(sub_label),
                ),
        );
    }

    list
}

fn render_nav_rail(
    shell: &AppShell,
    narrow: bool,
    rail_width: f32,
    hits: &[&'static SettingIndexEntry],
    window: &Window,
    cx: &mut Context<AppShell>,
) -> Div {
    let ui = cx.global::<UiTheme>();
    let t = ui.tokens;
    let nav_sel = t.settings_nav_selected();
    let material_label = ui.material.label_for(shell.language());
    let hover = t.hover.color();
    let pressed = t.pressed.color();
    let lang = shell.language();
    let nav_focused = shell.settings_state.nav_rail_focus.is_focused(window);
    let nav_focus_cat = shell.settings_state.nav_rail_key.focused;
    let focus_ring = t.accent.color();
    let is_portable = shell
        .service_arc()
        .is_some_and(|svc| svc.data_root().is_portable());

    let handle_rail_key = cx.listener(|this, event: &KeyDownEvent, window, cx| {
        if !this.settings_state.nav_rail_focus.is_focused(window)
            || !this.settings_state.search_query.trim().is_empty()
            || this.is_text_input_focused(window, cx)
        {
            return;
        }
        let mods = event.keystroke.modifiers;
        if mods.control || mods.alt {
            return;
        }
        match this
            .settings_state
            .nav_rail_key
            .handle_key(event.keystroke.key.as_str())
        {
            NavRailKeyOutcome::MovedFocus(_) => {
                cx.stop_propagation();
                cx.notify();
            }
            NavRailKeyOutcome::Activate(cat) => {
                this.settings_state.active_category = cat;
                this.settings_state.nav_rail_key.focused = cat;
                this.settings_state.detail_scroll.scroll_to_item(0);
                if cat == SettingsCategory::Agent {
                    refresh_audit_log(this, cx);
                }
                cx.stop_propagation();
                cx.notify();
            }
            NavRailKeyOutcome::Ignored => {}
        }
    });

    let mut rail = v_flex()
        .w(px(rail_width))
        .h_full()
        .flex_shrink_0()
        .px(px(SPACE_SM))
        .pb(px(SPACE_MD))
        .gap(px(SPACE_SM));

    if narrow {
        let search_tip = tr(lang, StrKey::SettingsSearchTooltip);
        // Compact 56 px icon-only rail with flat opaque tooltips (back lives in the title bar).
        rail = rail
            .items_center()
            .pt(px(SPACE_XS))
            .child(
                div()
                    .id("settings-search-compact")
                    .accessibility_id("settings-search-compact")
                    .aria_label(search_tip)
                    .w(px(40.))
                    .h(px(36.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(RADIUS_CONTROL))
                    .when(shell.settings_state.narrow_search_expanded, |el| {
                        el.bg(nav_sel.bg.color())
                    })
                    .when(!shell.settings_state.narrow_search_expanded, |el| {
                        el.hover(move |s| s.bg(hover))
                            .active(move |s| s.bg(pressed))
                    })
                    .cursor_pointer()
                    .tooltip(move |_, cx| overlays::flat_tooltip_view(search_tip, cx))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        if this.settings_state.narrow_search_expanded {
                            clear_settings_search(this, window, cx);
                            cx.notify();
                        } else {
                            focus_settings_search(this, window, cx);
                        }
                    }))
                    .child(render_icon(
                        AppIcon::Search,
                        16.0,
                        if shell.settings_state.narrow_search_expanded {
                            nav_sel.icon.color()
                        } else {
                            t.ink.color()
                        },
                    )),
            )
            .child(div().w(px(32.)).h(px(1.)).bg(t.divider.color()));

        let mut compact_nav = v_flex()
            .id("settings-nav-rail-list")
            .tab_index(0)
            .track_focus(&shell.settings_state.nav_rail_focus)
            .items_center()
            .gap(px(2.))
            .on_key_down(handle_rail_key);

        for cat in SettingsCategory::ALL {
            let selected = shell.settings_state.active_category == cat;
            let show_focus = nav_focused && nav_focus_cat == cat;
            let label = cat.label_for(lang);
            compact_nav = compact_nav.child(
                div()
                    .id(cat.id())
                    .accessibility_id(cat.id())
                    .aria_label(label)
                    .relative()
                    .w(px(40.))
                    .h(px(36.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(RADIUS_CONTROL))
                    .border_1()
                    .border_color(if show_focus {
                        focus_ring
                    } else {
                        theme::clear()
                    })
                    .cursor_pointer()
                    .tooltip(move |_, cx| overlays::flat_tooltip_view(label, cx))
                    .when(selected, |el| {
                        el.bg(nav_sel.bg.color()).child(
                            div()
                                .absolute()
                                .left_0()
                                .top(px(8.))
                                .bottom(px(8.))
                                .w(px(SELECTION_PILL))
                                .rounded_full()
                                .bg(nav_sel.pill.color()),
                        )
                    })
                    .when(!selected, |el| {
                        el.hover(move |s| s.bg(hover))
                            .active(move |s| s.bg(pressed))
                    })
                    .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                        this.settings_state.active_category = cat;
                        this.settings_state.nav_rail_key.focused = cat;
                        if cat == SettingsCategory::Agent {
                            refresh_audit_log(this, cx);
                        }
                        cx.notify();
                    }))
                    .child(render_icon(
                        cat.icon(),
                        16.0,
                        if selected {
                            nav_sel.icon.color()
                        } else {
                            t.ink.color()
                        },
                    )),
            );
        }

        return rail.child(compact_nav);
    }

    // Standard 232 px navigation rail (single back entry lives in the title bar).
    rail = rail
        .child(
            div()
                .w_full()
                .px(px(SPACE_XS))
                .pt(px(SPACE_XS))
                .type_title()
                .text_color(t.ink.color())
                .child(tr(lang, StrKey::TitleSettings)),
        )
        .child(
            div().w_full().child(
                Input::new(&shell.settings_state.search_input)
                    .accessibility_id("settings-search-input")
                    .cleanable(true),
            ),
        );

    if !shell.settings_state.search_query.trim().is_empty() {
        rail = rail.child(
            v_flex()
                .id("settings-search-results-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(render_search_results_list(shell, hits, cx)),
        );
    } else {
        let mut nav_list = v_flex()
            .id("settings-nav-rail-list")
            .tab_index(0)
            .track_focus(&shell.settings_state.nav_rail_focus)
            .w_full()
            .flex_1()
            .min_h_0()
            .gap(px(2.))
            .on_key_down(handle_rail_key);
        for cat in SettingsCategory::ALL {
            let selected = shell.settings_state.active_category == cat;
            let show_focus = nav_focused && nav_focus_cat == cat;
            let label = cat.label_for(lang);
            nav_list = nav_list.child(
                h_flex()
                    .id(cat.id())
                    .accessibility_id(cat.id())
                    .aria_label(label)
                    .relative()
                    .w_full()
                    .h(px(36.))
                    .px(px(SPACE_MD))
                    .gap(px(SPACE_SM))
                    .items_center()
                    .rounded(px(RADIUS_CONTROL))
                    .border_1()
                    .border_color(if show_focus {
                        focus_ring
                    } else {
                        theme::clear()
                    })
                    .type_body()
                    .text_color(if selected {
                        nav_sel.fg.color()
                    } else {
                        t.ink.color()
                    })
                    .when(selected, |el| el.font_weight(FontWeight::SEMIBOLD))
                    .cursor_pointer()
                    .when(selected, |el| {
                        el.bg(nav_sel.bg.color()).child(
                            div()
                                .absolute()
                                .left_0()
                                .top(px(8.))
                                .bottom(px(8.))
                                .w(px(SELECTION_PILL))
                                .rounded_full()
                                .bg(nav_sel.pill.color()),
                        )
                    })
                    .when(!selected, |el| {
                        el.hover(move |s| s.bg(hover))
                            .active(move |s| s.bg(pressed))
                    })
                    .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                        this.settings_state.active_category = cat;
                        this.settings_state.nav_rail_key.focused = cat;
                        if cat == SettingsCategory::Agent {
                            refresh_audit_log(this, cx);
                        }
                        cx.notify();
                    }))
                    .child(
                        div()
                            .w(px(18.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(render_icon(
                                cat.icon(),
                                16.0,
                                if selected {
                                    nav_sel.icon.color()
                                } else {
                                    t.ink.color()
                                },
                            )),
                    )
                    .child(div().min_w_0().flex_1().child(label)),
            );
        }
        rail = rail.child(nav_list);
    }

    let mode_label = if is_portable {
        tr(lang, StrKey::SettingsModePortable)
    } else {
        tr(lang, StrKey::SettingsModeStandard)
    };
    let footer = v_flex()
        .id("settings-rail-status-footer")
        .w_full()
        .flex_shrink_0()
        .pt(px(SPACE_SM))
        .px(px(SPACE_MD))
        .gap(px(2.))
        .border_t_1()
        .border_color(t.border.color())
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(px(SPACE_XS))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .type_meta()
                        .font_features(theme::tnum_features())
                        .text_color(t.muted.color())
                        .child(material_label),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .type_meta()
                        .text_color(t.muted.color())
                        .child(mode_label),
                ),
        )
        .child(
            div()
                .type_meta()
                .font_features(theme::tnum_features())
                .text_color(t.muted.color())
                .child(format!("v{}", env!("CARGO_PKG_VERSION"))),
        );

    rail.child(footer)
}

/// Render the full searchable Settings surface (centered single column `< 1280 px`,
/// or horizontally centered primary column + sticky companion pane `>= 1280 px`).
pub fn render_settings_view(
    shell: &AppShell,
    window: &Window,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let t = cx.global::<UiTheme>().tokens;
    let lang = shell.language();
    let window_width = f32::from(window.viewport_size().width);
    let layout = compute_settings_layout(window_width);
    let narrow = layout.narrow_rail;
    let rail_width = layout.rail_width;
    let hits = if shell.settings_state.search_query.trim().is_empty() {
        Vec::new()
    } else {
        SettingsSearchIndex::search(&shell.settings_state.search_query)
    };

    let rail = render_nav_rail(shell, narrow, rail_width, &hits, window, cx);
    let active_cat = shell.settings_state.active_category;
    let show_companion = has_companion_panel(active_cat);
    let use_two_col = layout.two_column && show_companion;
    let compact_strip = if !use_two_col && show_companion {
        render_compact_summary_strip(active_cat, shell, cx)
    } else {
        None
    };
    let include_strip = compact_strip.is_some();

    let category_header = v_flex()
        .w_full()
        .flex_shrink_0()
        .pb(px(SPACE_SM))
        .gap(px(SPACE_XS))
        .child(
            div()
                .type_display()
                .text_color(t.ink.color())
                .child(active_cat.label_for(lang)),
        )
        .child(
            div()
                .type_meta()
                .text_color(t.muted.color())
                .child(active_cat.description_for(lang)),
        );

    let section_cards = match active_cat {
        SettingsCategory::Appearance => {
            render_appearance_section(shell, window_width, rail_width, cx)
        }
        SettingsCategory::Libraries => {
            render_libraries_section(shell, window_width, rail_width, cx)
        }
        SettingsCategory::Agent => render_agent_section(shell, window_width, rail_width, cx),
        SettingsCategory::System => render_system_section(shell, window_width, rail_width, cx),
    };
    let mut card_map: HashMap<&'static str, AnyElement> = section_cards.into_iter().collect();

    let descriptor_items = category_detail_items(active_cat, include_strip);
    let mut category_header_slot = Some(category_header);
    let mut compact_strip_slot = compact_strip;
    let mut seen_sections = 0usize;

    let mut detail_scroll = v_flex()
        .id("settings-detail-scroll")
        .flex_shrink_0()
        .w(px(layout.primary_width))
        .min_w_0()
        .min_h_0()
        .h_full()
        .overflow_y_scroll()
        .track_scroll(&shell.settings_state.detail_scroll)
        .py(px(SPACE_LG))
        .gap(px(SPACE_SM));

    for item in descriptor_items {
        match item {
            DetailScrollItem::CategoryHeader => {
                if let Some(header) = category_header_slot.take() {
                    detail_scroll = detail_scroll.child(header);
                }
            }
            DetailScrollItem::CompactSummaryStrip => {
                if let Some(strip) = compact_strip_slot.take() {
                    detail_scroll = detail_scroll.child(strip);
                }
            }
            DetailScrollItem::SectionHeading(key) => {
                // `detail_scroll` has 8 px (`SPACE_SM`) gap, so adding 16 px top padding yields
                // an exact 24 px (`SPACE_XL`) Gestalt separation between sibling sections.
                let top_pad = if seen_sections == 0 {
                    SPACE_XS
                } else {
                    SPACE_LG
                };
                seen_sections += 1;
                detail_scroll = detail_scroll.child(
                    div()
                        .w_full()
                        .flex_shrink_0()
                        .pt(px(top_pad))
                        .type_title()
                        .text_color(t.ink.color())
                        .child(tr(lang, key)),
                );
            }
            DetailScrollItem::Card(card_id) => {
                if let Some(card) = card_map.remove(card_id) {
                    detail_scroll = detail_scroll.child(card);
                }
            }
        }
    }

    let body_row: AnyElement = if use_two_col {
        let companion_el = render_companion_panel(active_cat, shell, cx);
        h_flex()
            .flex_1()
            .w_full()
            .min_w_0()
            .min_h_0()
            .h_full()
            .items_start()
            .justify_center()
            .px(px(layout.horizontal_inset))
            .gap(px(layout.column_gap))
            .child(detail_scroll)
            .when_some(companion_el, |el, panel| {
                el.child(
                    v_flex()
                        .id("settings-companion-scroll")
                        .flex_shrink_0()
                        .w(px(layout.companion_width))
                        .min_w_0()
                        .max_h_full()
                        .overflow_y_scroll()
                        .py(px(SPACE_LG))
                        .child(panel),
                )
            })
            .into_any_element()
    } else {
        h_flex()
            .flex_1()
            .w_full()
            .min_w_0()
            .min_h_0()
            .h_full()
            .items_start()
            .justify_center()
            .px(px(layout.horizontal_inset))
            .child(detail_scroll)
            .into_any_element()
    };

    let narrow_search_drawer = (narrow && shell.settings_state.narrow_search_expanded).then(|| {
        let solid = t.opaque();
        v_flex()
            .w_full()
            .px(px(SPACE_XL))
            .py(px(SPACE_SM))
            .gap(px(SPACE_SM))
            .bg(solid.bar_bg.color())
            .border_b_1()
            .border_color(solid.divider.color())
            .child(Input::new(&shell.settings_state.search_input).cleanable(true))
            .when(!shell.settings_state.search_query.trim().is_empty(), |el| {
                el.child(render_search_results_list(shell, &hits, cx))
            })
    });

    h_flex()
        .flex_1()
        .min_h_0()
        .w_full()
        .items_start()
        .child(rail)
        .child(
            v_flex()
                .flex_1()
                .h_full()
                .min_w_0()
                .min_h_0()
                .bg(t.content_bg.color())
                .border_t_1()
                .border_l_1()
                .border_color(t.border.color())
                .rounded_tl(px(RADIUS_CARD))
                .when_some(narrow_search_drawer, |el, drawer| el.child(drawer))
                .when_some(shell.last_notice().map(str::to_owned), |el, note| {
                    el.child(
                        div()
                            .px(px(SPACE_XL))
                            .pt(px(SPACE_SM))
                            .type_meta()
                            .text_color(t.accent_text.color())
                            .child(note),
                    )
                })
                .when_some(shell.last_error().map(str::to_owned), |el, err| {
                    el.child(
                        div()
                            .px(px(SPACE_XL))
                            .pt(px(SPACE_SM))
                            .type_meta()
                            .text_color(t.danger.color())
                            .child(fmt_error_banner(lang, &err)),
                    )
                })
                .child(body_row),
        )
        .into_any_element()
}

/// Render the opaque, shadow-free, searchable font picker popover when editing UI or code font.
pub fn render_settings_font_picker_popover(
    shell: &AppShell,
    cx: &mut Context<AppShell>,
) -> Option<AnyElement> {
    let target = shell.settings_state.font_picker_target?;
    let anchor = shell.settings_state.font_picker_anchor?;
    let corner = shell.settings_state.font_picker_anchor_corner;
    let lang = shell.language();

    let (solid, active_configured) = {
        let ui = cx.global::<UiTheme>();
        let configured = match target {
            FontPickerTarget::Ui => ui.appearance.ui_font_family.clone(),
            FontPickerTarget::Code => ui.appearance.code_font_family.clone(),
        };
        (ui.tokens.opaque(), configured)
    };
    let hover = solid.hover.color();
    let return_focus = match target {
        FontPickerTarget::Ui => shell.settings_state.ui_font_trigger_focus.clone(),
        FontPickerTarget::Code => shell.settings_state.code_font_trigger_focus.clone(),
    };
    let heading = match target {
        FontPickerTarget::Ui => tr(lang, StrKey::SettingsUiFontTitle),
        FontPickerTarget::Code => tr(lang, StrKey::SettingsCodeFontTitle),
    };
    let default_family_name = match target {
        FontPickerTarget::Ui => theme::UI_FONT,
        FontPickerTarget::Code => theme::CODE_FONT,
    };

    let options = build_font_picker_options(
        &shell.settings_state.system_font_families,
        &shell.settings_state.font_picker_query,
        target == FontPickerTarget::Code,
    );
    let selected_idx = shell
        .settings_state
        .font_picker_selected_idx
        .min(options.len().saturating_sub(1));
    let show_empty =
        !shell.settings_state.font_picker_query.trim().is_empty() && options.len() == 1;

    let mut list = v_flex()
        .id("settings-font-picker-scroll")
        .accessibility_id("settings-font-picker-list")
        .w_full()
        .max_h(px(220.))
        .overflow_y_scroll()
        .track_scroll(&shell.settings_state.font_picker_scroll)
        .gap(px(2.));

    for (idx, opt) in options.iter().enumerate() {
        let is_cursor = idx == selected_idx;
        let is_active = match (active_configured.as_deref(), opt.family.as_deref()) {
            (None, None) => true,
            (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
            _ => false,
        };
        let choice_family = opt.family.clone();
        let show_mono_tag = target == FontPickerTarget::Code && opt.is_likely_mono;

        let label_content: AnyElement = match &opt.family {
            None => h_flex()
                .min_w_0()
                .flex_1()
                .items_center()
                .gap(px(SPACE_XS))
                .child(
                    div()
                        .type_body()
                        .when(is_active, |el| el.font_weight(FontWeight::SEMIBOLD))
                        .text_color(if is_active {
                            solid.accent_text.color()
                        } else {
                            solid.ink.color()
                        })
                        .child(tr(lang, StrKey::SettingsFontFollowSystem)),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .type_meta()
                        .text_color(solid.muted.color())
                        .child(default_family_name),
                )
                .into_any_element(),
            Some(name) => div()
                .min_w_0()
                .flex_1()
                .truncate()
                .type_body()
                .when(is_active, |el| el.font_weight(FontWeight::SEMIBOLD))
                .text_color(if is_active {
                    solid.accent_text.color()
                } else {
                    solid.ink.color()
                })
                .child(name.clone())
                .into_any_element(),
        };

        list = list.child(
            h_flex()
                .id(("settings-font-opt", idx))
                .w_full()
                .min_h(px(30.))
                .px(px(SPACE_SM))
                .py(px(SPACE_XS))
                .gap(px(SPACE_XS))
                .items_center()
                .justify_between()
                .rounded(px(RADIUS_CONTROL))
                .border_1()
                .shadow_none()
                .cursor_pointer()
                .when(is_cursor, |el| {
                    el.bg(solid.selection.color())
                        .border_color(solid.accent.color())
                })
                .when(!is_cursor && is_active, |el| {
                    el.bg(solid.tile_bg.color())
                        .border_color(solid.border.color())
                        .hover(move |s| s.bg(hover))
                })
                .when(!is_cursor && !is_active, |el| {
                    el.border_color(theme::clear()).hover(move |s| s.bg(hover))
                })
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    apply_font_picker_selection(this, target, choice_family.clone(), window, cx);
                }))
                .child(label_content)
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(SPACE_XS))
                        .when(show_mono_tag, |el| {
                            el.child(render_status_badge(
                                tr(lang, StrKey::SettingsFontPickerMonoTag),
                                solid.tag_tint(TagColorKey::Gray),
                            ))
                        })
                        .when(is_active, |el| {
                            el.child(render_icon(AppIcon::Check, 14.0, solid.accent_text.color()))
                        }),
                ),
        );
    }

    if show_empty {
        list = list.child(
            div()
                .px(px(SPACE_SM))
                .py(px(SPACE_MD))
                .type_meta()
                .text_color(solid.muted.color())
                .child(tr(lang, StrKey::SettingsFontPickerEmpty)),
        );
    }

    let weak_shell = cx.entity().downgrade();
    let body = v_flex()
        .w_full()
        .gap(px(SPACE_SM))
        .child(
            div()
                .type_meta()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(solid.ink.color())
                .child(heading),
        )
        .child(Input::new(&shell.settings_state.font_picker_search_input).cleanable(true))
        .child(list);

    Some(
        AnchoredPopover::new(
            "settings-font-picker-popover",
            anchor,
            shell.settings_state.font_picker_focus.clone(),
        )
        .anchor_corner(corner)
        .width(px(320.))
        .return_focus(Some(return_focus))
        .on_dismiss(move |window, cx| {
            let _ = weak_shell.update(cx, |this, cx| {
                close_font_picker(this, window, cx);
            });
        })
        .child(body)
        .into_any_element(),
    )
}

/// Render the `ConfirmDialog` for executing HKCU Registry Repair after a Dry Run finds actions.
pub fn render_settings_confirm_dialog(
    shell: &AppShell,
    cx: &mut Context<AppShell>,
) -> Option<AnyElement> {
    if !shell.settings_state.repair_confirm_open {
        return None;
    }
    let lang = shell.language();
    let count = shell
        .settings_state
        .repair_attempt
        .latest_report()
        .map_or(0, |r| r.actions.len());
    let entity = cx.entity().downgrade();
    let entity_cancel = entity.clone();

    Some(
        ConfirmDialog::new(
            "settings-repair-confirm-dialog",
            tr(lang, StrKey::SettingsRepairConfirmTitle),
            fmt_settings_repair_confirm_body(lang, count),
            shell.settings_state.repair_dialog_focus.clone(),
        )
        .confirm_label(tr(lang, StrKey::SettingsRepairApplyBtn))
        .cancel_label(tr(lang, StrKey::CommonCancel))
        .danger(true)
        .on_confirm(move |_window, cx| {
            let _ = entity.update(cx, |this, cx| {
                execute_registry_repair_apply(this, cx);
            });
        })
        .on_cancel(move |_window, cx| {
            let _ = entity_cancel.update(cx, |this, cx| {
                this.settings_state.repair_confirm_open = false;
                cx.notify();
            });
        })
        .into_any_element(),
    )
}
