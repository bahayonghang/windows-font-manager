//! Shadow-free opaque overlay primitives for `style:native-glass` on Windows 11 Mica
//! and opaque fallback surfaces (`DESIGN.md`).
//!
//! Every overlay surface in this module:
//! - Uses `ui.tokens.opaque()` (`alpha == 1.0`) so translucent backdrop artifacts never bleed through.
//! - Uses a 1 px hairline border (`border_1().border_color(solid.border.color())`) and `.shadow_none()`.
//! - Renders a `>= 3.0:1` keyboard focus ring.
//! - Supports `Esc` dismissal with deterministic focus return to the trigger element.
//! - Honours `cx.reduce_motion()`.

#![allow(dead_code)]

use std::rc::Rc;

use font_core::model::LanguagePref;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::i18n::{StrKey, tr};
use crate::theme::{
    RADIUS_CARD, RADIUS_CONTROL, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XS, Tokens, TypeScale, UiTheme,
};
use crate::views::command_palette::fuzzy_match_score;

type DismissCallback = Rc<dyn Fn(&mut Window, &mut App)>;
type SelectCallback = Rc<dyn Fn(&SharedString, &mut Window, &mut App)>;
type JumpFamilyCallback = Rc<dyn Fn(&str, &mut Window, &mut App)>;

/// Restore keyboard focus to the triggering element after an overlay closes.
pub fn restore_focus(return_focus: Option<&FocusHandle>, window: &mut Window, cx: &mut App) {
    if let Some(handle) = return_focus {
        window.focus(handle, cx);
    }
}

/// GPUI synthesizes clicks for Enter/Space on a focused action. Reserve the
/// focus border up front so traversing a dialog never shifts its content.
pub fn dialog_action(id: impl Into<ElementId>, tokens: Tokens) -> Stateful<Div> {
    // Selected actions already have a solid accent edge. Change both
    // pattern and colour for keyboard focus without changing the box.
    let ring = tokens.ink.color();
    div()
        .id(id)
        .role(Role::Button)
        .tab_index(0)
        .border_1()
        .border_color(crate::theme::clear())
        .focus_visible(move |s| s.border_dashed().border_color(ring))
}

/// Base opaque, 1 px bordered, shadow-free surface shared by popovers, menus, and dialogs.
pub fn opaque_panel(id: impl Into<ElementId>, tokens: Tokens) -> Stateful<Div> {
    let solid = tokens.opaque();
    div()
        .id(id)
        .bg(solid.card_bg.color())
        .border_1()
        .border_color(solid.border.color())
        .rounded(px(RADIUS_CARD))
        .shadow_none()
}

// ---------------------------------------------------------------------------
// 1. Flat Tooltip (pure div(), no Tooltip::new())
// ---------------------------------------------------------------------------

/// Shadow-free opaque flat tooltip element (`alpha == 1.0`, 1 px hairline border).
pub fn flat_tooltip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    tokens: Tokens,
) -> Stateful<Div> {
    let solid = tokens.opaque();
    div()
        .id(id)
        .px(px(SPACE_SM))
        .py(px(SPACE_XS))
        .rounded(px(RADIUS_CONTROL))
        .bg(solid.card_bg.color())
        .border_1()
        .border_color(solid.border.color())
        .shadow_none()
        .type_meta()
        .text_color(solid.ink.color())
        .child(label.into())
}

/// Reusable GPUI view wrapper for attaching [`flat_tooltip`] via `.tooltip(...)`.
pub struct FlatTooltipView {
    label: SharedString,
}

impl Render for FlatTooltipView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = cx.global::<UiTheme>().tokens;
        flat_tooltip("flat-tooltip", self.label.clone(), tokens)
    }
}

/// Construct an `AnyView` flat tooltip for GPUI's `.tooltip(|_, cx| ...)` hook.
pub fn flat_tooltip_view(label: impl Into<SharedString>, cx: &mut App) -> AnyView {
    let label = label.into();
    cx.new(|_| FlatTooltipView { label }).into()
}

// ---------------------------------------------------------------------------
// 2. ContextMenuItem & ContextMenu (anchored opaque menu + keyboard nav)
// ---------------------------------------------------------------------------

/// Entry inside a [`ContextMenu`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextMenuItem {
    Action {
        id: SharedString,
        label: SharedString,
        shortcut: Option<SharedString>,
        disabled: bool,
        danger: bool,
    },
    Divider,
}

impl ContextMenuItem {
    pub fn action(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self::Action {
            id: id.into(),
            label: label.into(),
            shortcut: None,
            disabled: false,
            danger: false,
        }
    }

    pub fn danger(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self::Action {
            id: id.into(),
            label: label.into(),
            shortcut: None,
            disabled: false,
            danger: true,
        }
    }

    pub fn divider() -> Self {
        Self::Divider
    }

    pub fn shortcut(mut self, shortcut: impl Into<SharedString>) -> Self {
        if let Self::Action {
            shortcut: ref mut slot,
            ..
        } = self
        {
            *slot = Some(shortcut.into());
        }
        self
    }

    pub fn disabled(mut self, is_disabled: bool) -> Self {
        if let Self::Action {
            disabled: ref mut slot,
            ..
        } = self
        {
            *slot = is_disabled;
        }
        self
    }

    pub fn is_selectable(&self) -> bool {
        matches!(
            self,
            Self::Action {
                disabled: false,
                ..
            }
        )
    }
}

/// Search scope for Right-Click Context Menu type-to-search (`Tab` toggles).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ContextSearchScope {
    #[default]
    All,
    Active,
}

impl ContextSearchScope {
    pub const fn toggle(self) -> Self {
        match self {
            Self::All => Self::Active,
            Self::Active => Self::All,
        }
    }
}

/// Candidate Family searchable via Context Menu type-to-search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextSearchCandidate {
    pub family: String,
    pub localized_family: Option<String>,
    pub is_active: bool,
}

/// Outcome of handling one keystroke in [`ContextMenuState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuKeyOutcome {
    Moved,
    Activate(SharedString),
    JumpToFamily(String),
    SearchUpdated,
    Dismiss,
    Ignored,
}

/// Pure keyboard-navigation & type-to-search state machine for [`ContextMenu`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextMenuState {
    pub items: Vec<ContextMenuItem>,
    pub active_index: Option<usize>,
    pub search_candidates: Vec<ContextSearchCandidate>,
    pub type_search_query: String,
    pub search_scope: ContextSearchScope,
    pub search_matches: Vec<ContextSearchCandidate>,
    pub search_active_index: Option<usize>,
}

const MAX_CONTEXT_SEARCH_MATCHES: usize = 8;

impl ContextMenuState {
    pub fn new(items: Vec<ContextMenuItem>) -> Self {
        let active_index = items.iter().position(ContextMenuItem::is_selectable);
        Self {
            items,
            active_index,
            search_candidates: Vec::new(),
            type_search_query: String::new(),
            search_scope: ContextSearchScope::All,
            search_matches: Vec::new(),
            search_active_index: None,
        }
    }

    pub fn with_search_candidates(mut self, candidates: Vec<ContextSearchCandidate>) -> Self {
        self.search_candidates = candidates;
        self
    }

    pub fn is_searching(&self) -> bool {
        !self.type_search_query.is_empty()
    }

    pub fn toggle_search_scope(&mut self) {
        self.search_scope = self.search_scope.toggle();
        self.recompute_search_matches();
    }

    pub fn recompute_search_matches(&mut self) {
        if self.type_search_query.is_empty() {
            self.search_matches.clear();
            self.search_active_index = None;
            return;
        }
        let mut scored: Vec<(i32, usize, ContextSearchCandidate)> = Vec::new();
        for (idx, cand) in self.search_candidates.iter().enumerate() {
            if self.search_scope == ContextSearchScope::Active && !cand.is_active {
                continue;
            }
            let best = [
                fuzzy_match_score(&self.type_search_query, &cand.family),
                cand.localized_family
                    .as_deref()
                    .and_then(|loc| fuzzy_match_score(&self.type_search_query, loc)),
            ]
            .into_iter()
            .flatten()
            .max();
            if let Some(score) = best {
                scored.push((score, idx, cand.clone()));
            }
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        self.search_matches = scored
            .into_iter()
            .take(MAX_CONTEXT_SEARCH_MATCHES)
            .map(|(_, _, c)| c)
            .collect();
        self.search_active_index = if self.search_matches.is_empty() {
            None
        } else {
            Some(0)
        };
    }

    pub fn active_search_family(&self) -> Option<&str> {
        let idx = self.search_active_index?;
        self.search_matches.get(idx).map(|c| c.family.as_str())
    }

    pub fn set_search_active(&mut self, index: usize) {
        if index < self.search_matches.len() {
            self.search_active_index = Some(index);
        }
    }

    fn move_search_next(&mut self) -> bool {
        let len = self.search_matches.len();
        if len == 0 {
            return false;
        }
        self.search_active_index = Some(self.search_active_index.map_or(0, |i| (i + 1) % len));
        true
    }

    fn move_search_prev(&mut self) -> bool {
        let len = self.search_matches.len();
        if len == 0 {
            return false;
        }
        self.search_active_index = Some(
            self.search_active_index
                .map_or(len - 1, |i| if i == 0 { len - 1 } else { i - 1 }),
        );
        true
    }

    pub fn move_next(&mut self) -> bool {
        let len = self.items.len();
        if len == 0 {
            return false;
        }
        let start = self.active_index.map_or(0, |i| (i + 1) % len);
        for step in 0..len {
            let idx = (start + step) % len;
            if self.items[idx].is_selectable() {
                self.active_index = Some(idx);
                return true;
            }
        }
        false
    }

    pub fn move_prev(&mut self) -> bool {
        let len = self.items.len();
        if len == 0 {
            return false;
        }
        let start = self
            .active_index
            .map_or(len - 1, |i| if i == 0 { len - 1 } else { i - 1 });
        for step in 0..len {
            let idx = (start + len - step) % len;
            if self.items[idx].is_selectable() {
                self.active_index = Some(idx);
                return true;
            }
        }
        false
    }

    pub fn move_first(&mut self) -> bool {
        if let Some(idx) = self.items.iter().position(ContextMenuItem::is_selectable) {
            self.active_index = Some(idx);
            true
        } else {
            false
        }
    }

    pub fn move_last(&mut self) -> bool {
        if let Some(idx) = self.items.iter().rposition(ContextMenuItem::is_selectable) {
            self.active_index = Some(idx);
            true
        } else {
            false
        }
    }

    pub fn set_active(&mut self, index: usize) {
        if self
            .items
            .get(index)
            .is_some_and(ContextMenuItem::is_selectable)
        {
            self.active_index = Some(index);
        }
    }

    pub fn active_action_id(&self) -> Option<&SharedString> {
        let idx = self.active_index?;
        match self.items.get(idx)? {
            ContextMenuItem::Action {
                id,
                disabled: false,
                ..
            } => Some(id),
            _ => None,
        }
    }

    pub fn handle_key(&mut self, key: &str) -> MenuKeyOutcome {
        self.handle_key_event(key, None, false, false)
    }

    /// Handle a full keyboard event including printable characters for live
    /// type-to-search, `Tab` scope toggling (`Active`/`All`), `Backspace`,
    /// `↑`/`↓`/`Enter`, and two-stage `Esc` (clears search first, then closes).
    pub fn handle_key_event(
        &mut self,
        key: &str,
        key_char: Option<&str>,
        ctrl: bool,
        alt: bool,
    ) -> MenuKeyOutcome {
        if key == "tab" && !self.search_candidates.is_empty() {
            self.toggle_search_scope();
            return MenuKeyOutcome::SearchUpdated;
        }

        if key == "backspace" {
            if !self.type_search_query.is_empty() {
                self.type_search_query.pop();
                self.recompute_search_matches();
                return MenuKeyOutcome::SearchUpdated;
            }
            return MenuKeyOutcome::Ignored;
        }

        if key == "escape" {
            if !self.type_search_query.is_empty() {
                self.type_search_query.clear();
                self.recompute_search_matches();
                return MenuKeyOutcome::SearchUpdated;
            }
            return MenuKeyOutcome::Dismiss;
        }

        if self.is_searching() {
            match key {
                "down" => {
                    return if self.move_search_next() {
                        MenuKeyOutcome::Moved
                    } else {
                        MenuKeyOutcome::Ignored
                    };
                }
                "up" => {
                    return if self.move_search_prev() {
                        MenuKeyOutcome::Moved
                    } else {
                        MenuKeyOutcome::Ignored
                    };
                }
                "home" => {
                    if !self.search_matches.is_empty() {
                        self.search_active_index = Some(0);
                        return MenuKeyOutcome::Moved;
                    }
                    return MenuKeyOutcome::Ignored;
                }
                "end" => {
                    if !self.search_matches.is_empty() {
                        self.search_active_index = Some(self.search_matches.len() - 1);
                        return MenuKeyOutcome::Moved;
                    }
                    return MenuKeyOutcome::Ignored;
                }
                "enter" => {
                    return self
                        .active_search_family()
                        .map(|f| MenuKeyOutcome::JumpToFamily(f.to_owned()))
                        .unwrap_or(MenuKeyOutcome::Ignored);
                }
                "space" if !ctrl && !alt => {
                    self.type_search_query.push(' ');
                    self.recompute_search_matches();
                    return MenuKeyOutcome::SearchUpdated;
                }
                _ => {}
            }
        }

        // Printable character appends to live type-to-search when candidates exist.
        if !ctrl && !alt && !self.search_candidates.is_empty() {
            let typed = key_char
                .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
                .or_else(|| {
                    (key.chars().count() == 1 && !key.chars().any(char::is_control) && key != " ")
                        .then_some(key)
                });
            if let Some(text) = typed {
                // Keep Space activating highlighted action when not searching.
                if self.is_searching() || text != " " {
                    self.type_search_query.push_str(text);
                    self.recompute_search_matches();
                    return MenuKeyOutcome::SearchUpdated;
                }
            }
        }

        match key {
            "down" => {
                if self.move_next() {
                    MenuKeyOutcome::Moved
                } else {
                    MenuKeyOutcome::Ignored
                }
            }
            "up" => {
                if self.move_prev() {
                    MenuKeyOutcome::Moved
                } else {
                    MenuKeyOutcome::Ignored
                }
            }
            "home" => {
                if self.move_first() {
                    MenuKeyOutcome::Moved
                } else {
                    MenuKeyOutcome::Ignored
                }
            }
            "end" => {
                if self.move_last() {
                    MenuKeyOutcome::Moved
                } else {
                    MenuKeyOutcome::Ignored
                }
            }
            "enter" | "space" => self
                .active_action_id()
                .cloned()
                .map_or(MenuKeyOutcome::Ignored, MenuKeyOutcome::Activate),
            _ => MenuKeyOutcome::Ignored,
        }
    }
}

/// Anchored, opaque, shadow-free context menu with full keyboard navigation
/// (`↑`/`↓`/`Home`/`End`/`Enter`/`Esc`), live type-to-search (`Tab` Active/All toggle),
/// dividers, disabled items, and danger items.
pub struct ContextMenu {
    id: ElementId,
    state: ContextMenuState,
    language: LanguagePref,
    anchor: Point<Pixels>,
    min_width: Pixels,
    focus_handle: FocusHandle,
    return_focus: Option<FocusHandle>,
    on_select: Option<SelectCallback>,
    on_jump_family: Option<JumpFamilyCallback>,
    on_dismiss: Option<DismissCallback>,
}

impl ContextMenu {
    pub fn new(
        id: impl Into<ElementId>,
        anchor: Point<Pixels>,
        items: Vec<ContextMenuItem>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        Self {
            id: id.into(),
            state: ContextMenuState::new(items),
            language: LanguagePref::ZhCn,
            anchor,
            min_width: px(244.),
            focus_handle,
            return_focus: None,
            on_select: None,
            on_jump_family: None,
            on_dismiss: None,
        }
    }

    pub fn language(mut self, lang: LanguagePref) -> Self {
        self.language = lang;
        self
    }

    pub fn search_candidates(mut self, candidates: Vec<ContextSearchCandidate>) -> Self {
        self.state = self.state.with_search_candidates(candidates);
        self
    }

    pub fn min_width(mut self, width: Pixels) -> Self {
        self.min_width = width;
        self
    }

    pub fn return_focus(mut self, handle: Option<FocusHandle>) -> Self {
        self.return_focus = handle;
        self
    }

    pub fn on_select(
        mut self,
        callback: impl Fn(&SharedString, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_select = Some(Rc::new(callback));
        self
    }

    pub fn on_jump_family(
        mut self,
        callback: impl Fn(&str, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_jump_family = Some(Rc::new(callback));
        self
    }

    pub fn on_dismiss(mut self, callback: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_dismiss = Some(Rc::new(callback));
        self
    }

    /// Handle a key event forwarded from the shell's capture phase (e.g. `Esc` layered close).
    fn handle_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = event.keystroke.key.as_str();
        let key_char = event.keystroke.key_char.as_deref();
        let mods = event.keystroke.modifiers;
        match self
            .state
            .handle_key_event(key, key_char, mods.control, mods.alt)
        {
            MenuKeyOutcome::Moved | MenuKeyOutcome::SearchUpdated => {
                cx.notify();
                true
            }
            MenuKeyOutcome::Activate(id) => {
                self.activate(&id, window, cx);
                true
            }
            MenuKeyOutcome::JumpToFamily(family) => {
                self.jump_family(&family, window, cx);
                true
            }
            MenuKeyOutcome::Dismiss => {
                self.dismiss(window, cx);
                true
            }
            MenuKeyOutcome::Ignored => false,
        }
    }

    fn dismiss(&self, window: &mut Window, cx: &mut App) {
        if let Some(ref cb) = self.on_dismiss {
            cb(window, cx);
        }
        restore_focus(self.return_focus.as_ref(), window, cx);
    }

    fn activate(&self, id: &SharedString, window: &mut Window, cx: &mut App) {
        // Return focus before dispatch: an action can open a new focus scope.
        self.dismiss(window, cx);
        if let Some(ref cb) = self.on_select {
            cb(id, window, cx);
        }
    }

    fn jump_family(&self, family: &str, window: &mut Window, cx: &mut App) {
        self.dismiss(window, cx);
        if let Some(ref cb) = self.on_jump_family {
            cb(family, window, cx);
        }
    }
}

impl Focusable for ContextMenu {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ContextMenu {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let solid = cx.global::<UiTheme>().tokens.opaque();
        let _reduce_motion = cx.reduce_motion();
        let hover_bg = solid.hover.color();
        let selection_bg = solid.selection.color();
        let focus_ring = solid.accent.color();
        let lang = self.language;

        let mut list = v_flex().gap(px(2.));

        // Inline type-to-search strip whenever search candidates are attached.
        if !self.state.search_candidates.is_empty() {
            let scope_label = match self.state.search_scope {
                ContextSearchScope::All => tr(lang, StrKey::CtxScopeAll),
                ContextSearchScope::Active => tr(lang, StrKey::CtxScopeActive),
            };
            let is_active_scope = self.state.search_scope == ContextSearchScope::Active;
            let searching = self.state.is_searching();

            let search_strip = h_flex()
                .id("ctx-search-strip")
                .accessibility_id("ctx-search-strip")
                .px(px(SPACE_SM))
                .py(px(SPACE_XS))
                .gap(px(SPACE_SM))
                .items_center()
                .justify_between()
                .rounded(px(RADIUS_CONTROL))
                .bg(solid.tile_bg.color())
                .border_1()
                .border_color(if searching {
                    solid.accent.color()
                } else {
                    solid.border.color()
                })
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .type_meta()
                        .text_color(if searching {
                            solid.ink.color()
                        } else {
                            solid.muted.color()
                        })
                        .child(if searching {
                            self.state.type_search_query.clone()
                        } else {
                            tr(lang, StrKey::CtxSearchHint).to_owned()
                        }),
                )
                .child(
                    div()
                        .id("ctx-search-scope-toggle")
                        .accessibility_id("ctx-search-scope-toggle")
                        .aria_label(scope_label)
                        .flex_shrink_0()
                        .px(px(6.))
                        .py(px(1.))
                        .rounded(px(4.))
                        .bg(if is_active_scope {
                            solid.selection.color()
                        } else {
                            solid.card_bg.color()
                        })
                        .border_1()
                        .border_color(if is_active_scope {
                            solid.accent.color()
                        } else {
                            solid.border.color()
                        })
                        .type_meta()
                        .text_color(if is_active_scope {
                            solid.accent_text.color()
                        } else {
                            solid.muted.color()
                        })
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            this.state.toggle_search_scope();
                            cx.notify();
                        }))
                        .child(scope_label),
                );

            list = list
                .child(search_strip)
                .child(div().my(px(2.)).h(px(1.)).bg(solid.divider.color()));
        }

        if self.state.is_searching() {
            if self.state.search_matches.is_empty() {
                list = list.child(
                    div()
                        .px(px(SPACE_MD))
                        .py(px(SPACE_SM))
                        .type_meta()
                        .text_color(solid.muted.color())
                        .child(tr(lang, StrKey::CtxNoFamilyMatches)),
                );
            } else {
                for (idx, cand) in self.state.search_matches.iter().enumerate() {
                    let active = self.state.search_active_index == Some(idx);
                    let fam_jump = cand.family.clone();
                    let label = match &cand.localized_family {
                        Some(loc) => format!("{} · {}", cand.family, loc),
                        None => cand.family.clone(),
                    };
                    let active_badge = cand.is_active.then(|| tr(lang, StrKey::BadgeActive));

                    list = list.child(
                        h_flex()
                            .id(("ctx-search-match", idx))
                            .h(px(30.))
                            .px(px(SPACE_MD))
                            .gap(px(SPACE_SM))
                            .items_center()
                            .justify_between()
                            .rounded(px(RADIUS_CONTROL))
                            .border_1()
                            .border_color(if active {
                                focus_ring
                            } else {
                                crate::theme::clear()
                            })
                            .when(active, |el| el.bg(selection_bg))
                            .when(!active, |el| el.hover(move |s| s.bg(hover_bg)))
                            .cursor_pointer()
                            .on_mouse_move(cx.listener(move |this, _: &MouseMoveEvent, _, cx| {
                                if this.state.search_active_index != Some(idx) {
                                    this.state.set_search_active(idx);
                                    cx.notify();
                                }
                            }))
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.jump_family(&fam_jump, window, cx);
                            }))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .type_body()
                                    .text_color(solid.ink.color())
                                    .child(label),
                            )
                            .when_some(active_badge, |el, text| {
                                el.child(
                                    div()
                                        .flex_shrink_0()
                                        .type_meta()
                                        .text_color(solid.accent_text.color())
                                        .child(text),
                                )
                            }),
                    );
                }
            }
        } else {
            for (idx, item) in self.state.items.iter().enumerate() {
                match item {
                    ContextMenuItem::Divider => {
                        list = list.child(
                            div()
                                .my(px(SPACE_XS))
                                .mx(px(SPACE_SM))
                                .h(px(1.))
                                .bg(solid.divider.color()),
                        );
                    }
                    ContextMenuItem::Action {
                        id,
                        label,
                        shortcut,
                        disabled,
                        danger,
                    } => {
                        let active = self.state.active_index == Some(idx);
                        let action_id = id.clone();
                        let label = label.clone();
                        let shortcut = shortcut.clone();
                        let disabled = *disabled;
                        let text_color = if disabled {
                            solid.muted.color()
                        } else if *danger {
                            solid.danger.color()
                        } else {
                            solid.ink.color()
                        };

                        let row = h_flex()
                            .id(("ctx-menu-item", idx))
                            .test_support()
                            .accessibility_id(id.clone())
                            .aria_label(label.clone())
                            .h(px(30.))
                            .px(px(SPACE_MD))
                            .gap(px(SPACE_LG))
                            .items_center()
                            .justify_between()
                            .rounded(px(RADIUS_CONTROL))
                            .border_1()
                            .border_color(if active && !disabled {
                                focus_ring
                            } else {
                                crate::theme::clear()
                            })
                            .when(active && !disabled, |el| el.bg(selection_bg))
                            .when(!disabled, |el| {
                                el.cursor_pointer()
                                    .when(!active, |el| el.hover(move |s| s.bg(hover_bg)))
                                    .on_mouse_move(cx.listener(
                                        move |this, _: &MouseMoveEvent, _, cx| {
                                            if this.state.active_index != Some(idx) {
                                                this.state.set_active(idx);
                                                cx.notify();
                                            }
                                        },
                                    ))
                                    .on_click(cx.listener(
                                        move |this, _: &ClickEvent, window, cx| {
                                            this.activate(&action_id, window, cx);
                                        },
                                    ))
                            })
                            .child(div().type_body().text_color(text_color).child(label))
                            .when_some(shortcut, |el, sc| {
                                el.child(
                                    div().type_meta().text_color(solid.muted.color()).child(sc),
                                )
                            });

                        list = list.child(row);
                    }
                }
            }
        }

        let panel = opaque_panel(self.id.clone(), solid)
            .accessibility_id("context-menu")
            .occlude()
            .min_w(self.min_width)
            .max_w(px(340.))
            .p(px(SPACE_XS))
            .track_focus(&self.focus_handle)
            .focus_visible(move |s| s.border_color(focus_ring))
            .on_mouse_down_out(cx.listener(|this, _: &MouseDownEvent, window, cx| {
                this.dismiss(window, cx);
            }))
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if this.handle_key(event, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .child(list);

        deferred(
            anchored()
                .position(self.anchor)
                .anchor(Anchor::TopLeft)
                .snap_to_window_with_margin(px(SPACE_SM))
                .child(panel),
        )
    }
}

// ---------------------------------------------------------------------------
// 3. AnchoredPopover (opaque, 1 px border, shadow-free, Esc + click-outside)
// ---------------------------------------------------------------------------

/// Anchored, opaque, 1 px-bordered, shadow-free popover container with click-outside
/// dismissal, `Esc` close, and focus return.
pub struct AnchoredPopover {
    id: ElementId,
    anchor: Point<Pixels>,
    corner: Anchor,
    width: Option<Pixels>,
    focus_handle: FocusHandle,
    return_focus: Option<FocusHandle>,
    on_dismiss: Option<DismissCallback>,
    children: Vec<AnyElement>,
}

impl AnchoredPopover {
    pub fn new(id: impl Into<ElementId>, anchor: Point<Pixels>, focus_handle: FocusHandle) -> Self {
        Self {
            id: id.into(),
            anchor,
            corner: Anchor::TopLeft,
            width: None,
            focus_handle,
            return_focus: None,
            on_dismiss: None,
            children: Vec::new(),
        }
    }

    pub fn anchor_corner(mut self, corner: Anchor) -> Self {
        self.corner = corner;
        self
    }

    pub fn width(mut self, width: Pixels) -> Self {
        self.width = Some(width);
        self
    }

    pub fn return_focus(mut self, handle: Option<FocusHandle>) -> Self {
        self.return_focus = handle;
        self
    }

    pub fn on_dismiss(mut self, callback: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_dismiss = Some(Rc::new(callback));
        self
    }

    pub fn child(mut self, child: impl IntoElement) -> Self {
        self.children.push(child.into_any_element());
        self
    }
}

impl RenderOnce for AnchoredPopover {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let solid = cx.global::<UiTheme>().tokens.opaque();
        let _reduce_motion = cx.reduce_motion();
        let focus_ring = solid.accent.color();

        let dismiss_out = self.on_dismiss.clone();
        let return_out = self.return_focus.clone();
        let dismiss_esc = self.on_dismiss;
        let return_esc = self.return_focus;

        let panel = opaque_panel(self.id, solid)
            .when_some(self.width, |el, w| el.w(w))
            .p(px(SPACE_MD))
            .track_focus(&self.focus_handle)
            .focus_visible(move |s| s.border_color(focus_ring))
            .on_mouse_down_out(move |_: &MouseDownEvent, window, cx| {
                if let Some(ref cb) = dismiss_out {
                    cb(window, cx);
                }
                restore_focus(return_out.as_ref(), window, cx);
            })
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                if event.keystroke.key.as_str() == "escape" {
                    cx.stop_propagation();
                    if let Some(ref cb) = dismiss_esc {
                        cb(window, cx);
                    }
                    restore_focus(return_esc.as_ref(), window, cx);
                }
            })
            .children(self.children);

        deferred(
            anchored()
                .position(self.anchor)
                .anchor(self.corner)
                .snap_to_window_with_margin(px(SPACE_SM))
                .child(panel),
        )
    }
}

impl IntoElement for AnchoredPopover {
    type Element = ViewElement<Self>;

    fn into_element(self) -> Self::Element {
        ViewElement::new(self)
    }
}

// ---------------------------------------------------------------------------
// 4. ConfirmDialog (modal confirmation over opaque/pre-blended scrim)
// ---------------------------------------------------------------------------

/// Pure keystroke outcome for [`ConfirmDialog`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogKeyOutcome {
    Confirm,
    Cancel,
    Ignored,
}

/// Map a modal dialog keystroke (`Enter` / `Esc`) into a deterministic outcome.
pub fn handle_dialog_key(key: &str) -> DialogKeyOutcome {
    match key {
        "enter" => DialogKeyOutcome::Confirm,
        "escape" => DialogKeyOutcome::Cancel,
        _ => DialogKeyOutcome::Ignored,
    }
}

/// Shadow-free opaque modal confirmation dialog over a pre-blended scrim,
/// supporting primary or danger confirmation, `Enter`/`Esc` keyboard handling,
/// `>= 3.0:1` focus rings, and focus return.
pub struct ConfirmDialog {
    id: ElementId,
    title: SharedString,
    body: SharedString,
    confirm_label: SharedString,
    cancel_label: SharedString,
    danger: bool,
    focus_handle: FocusHandle,
    return_focus: Option<FocusHandle>,
    on_confirm: Option<DismissCallback>,
    on_cancel: Option<DismissCallback>,
}

impl ConfirmDialog {
    pub fn new(
        id: impl Into<ElementId>,
        title: impl Into<SharedString>,
        body: impl Into<SharedString>,
        focus_handle: FocusHandle,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            body: body.into(),
            confirm_label: crate::i18n::tr(
                font_core::model::LanguagePref::ZhCn,
                crate::i18n::StrKey::ActionConfirm,
            )
            .into(),
            cancel_label: crate::i18n::tr(
                font_core::model::LanguagePref::ZhCn,
                crate::i18n::StrKey::CommonCancel,
            )
            .into(),
            danger: false,
            focus_handle,
            return_focus: None,
            on_confirm: None,
            on_cancel: None,
        }
    }

    pub fn language(mut self, lang: font_core::model::LanguagePref) -> Self {
        self.confirm_label = crate::i18n::tr(lang, crate::i18n::StrKey::ActionConfirm).into();
        self.cancel_label = crate::i18n::tr(lang, crate::i18n::StrKey::CommonCancel).into();
        self
    }

    pub fn confirm_label(mut self, label: impl Into<SharedString>) -> Self {
        self.confirm_label = label.into();
        self
    }

    pub fn cancel_label(mut self, label: impl Into<SharedString>) -> Self {
        self.cancel_label = label.into();
        self
    }

    pub fn danger(mut self, danger: bool) -> Self {
        self.danger = danger;
        self
    }

    pub fn return_focus(mut self, handle: Option<FocusHandle>) -> Self {
        self.return_focus = handle;
        self
    }

    pub fn on_confirm(mut self, callback: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_confirm = Some(Rc::new(callback));
        self
    }

    pub fn on_cancel(mut self, callback: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_cancel = Some(Rc::new(callback));
        self
    }
}

impl RenderOnce for ConfirmDialog {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = cx.global::<UiTheme>().tokens;
        let solid = tokens.opaque();
        let _reduce_motion = cx.reduce_motion();
        let focus_ring = solid.accent.color();
        let scrim = tokens.scrim().color();

        let confirm_bg = if self.danger {
            solid.danger_fill().color()
        } else {
            solid.accent.color()
        };
        let confirm_fg = if self.danger {
            solid.on_danger().color()
        } else {
            solid.on_accent.color()
        };

        let on_confirm_key = self.on_confirm.clone();
        let on_cancel_key = self.on_cancel.clone();
        let return_key = self.return_focus.clone();

        let on_cancel_scrim = self.on_cancel.clone();
        let return_scrim = self.return_focus.clone();

        let on_cancel_btn = self.on_cancel;
        let return_cancel = self.return_focus.clone();

        let on_confirm_btn = self.on_confirm;
        let return_confirm = self.return_focus;

        let hover_bg = solid.hover.color();
        let cancel_btn = div()
            .id("confirm-dialog-cancel")
            .h(px(32.))
            .px(px(SPACE_LG))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(RADIUS_CONTROL))
            .bg(solid.tile_bg.color())
            .border_1()
            .border_color(solid.control_edge.color())
            .shadow_none()
            .type_body()
            .text_color(solid.ink.color())
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .focus_visible(move |s| s.border_2().border_color(focus_ring))
            .on_click(move |_: &ClickEvent, window, cx| {
                if let Some(ref cb) = on_cancel_btn {
                    cb(window, cx);
                }
                restore_focus(return_cancel.as_ref(), window, cx);
            })
            .child(self.cancel_label);

        let confirm_btn = div()
            .id("confirm-dialog-confirm")
            .h(px(32.))
            .px(px(SPACE_LG))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(RADIUS_CONTROL))
            .bg(confirm_bg)
            .border_1()
            .border_color(confirm_bg)
            .shadow_none()
            .type_body()
            .text_color(confirm_fg)
            .cursor_pointer()
            .focus_visible(move |s| s.border_2().border_color(focus_ring))
            .on_click(move |_: &ClickEvent, window, cx| {
                if let Some(ref cb) = on_confirm_btn {
                    cb(window, cx);
                }
                restore_focus(return_confirm.as_ref(), window, cx);
            })
            .child(self.confirm_label);

        let card = opaque_panel(self.id, solid)
            .w(px(420.))
            .max_w(px(480.))
            .p(px(SPACE_LG))
            .track_focus(&self.focus_handle)
            .focus_visible(move |s| s.border_color(focus_ring))
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                match handle_dialog_key(event.keystroke.key.as_str()) {
                    DialogKeyOutcome::Confirm => {
                        cx.stop_propagation();
                        if let Some(ref cb) = on_confirm_key {
                            cb(window, cx);
                        }
                        restore_focus(return_key.as_ref(), window, cx);
                    }
                    DialogKeyOutcome::Cancel => {
                        cx.stop_propagation();
                        if let Some(ref cb) = on_cancel_key {
                            cb(window, cx);
                        }
                        restore_focus(return_key.as_ref(), window, cx);
                    }
                    DialogKeyOutcome::Ignored => {}
                }
            })
            .child(
                v_flex()
                    .gap(px(SPACE_MD))
                    .child(
                        div()
                            .type_title()
                            .text_color(solid.ink.color())
                            .child(self.title),
                    )
                    .child(
                        div()
                            .type_body()
                            .text_color(solid.muted.color())
                            .child(self.body),
                    )
                    .child(
                        h_flex()
                            .pt(px(SPACE_XS))
                            .gap(px(SPACE_SM))
                            .justify_end()
                            .child(cancel_btn)
                            .child(confirm_btn),
                    ),
            );

        deferred(
            div()
                .id("confirm-dialog-scrim")
                .absolute()
                .inset_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(scrim)
                .shadow_none()
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    if let Some(ref cb) = on_cancel_scrim {
                        cb(window, cx);
                    }
                    restore_focus(return_scrim.as_ref(), window, cx);
                })
                .child(card),
        )
    }
}

impl IntoElement for ConfirmDialog {
    type Element = ViewElement<Self>;

    fn into_element(self) -> Self::Element {
        ViewElement::new(self)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ContextMenuItem, ContextMenuState, DialogKeyOutcome, MenuKeyOutcome, handle_dialog_key,
    };

    #[test]
    fn context_menu_keyboard_nav_skips_dividers_and_disabled_items_and_wraps() {
        let mut state = ContextMenuState::new(vec![
            ContextMenuItem::divider(),
            ContextMenuItem::action("activate", "激活").shortcut("Space"),
            ContextMenuItem::action("disabled", "已禁用").disabled(true),
            ContextMenuItem::divider(),
            ContextMenuItem::danger("trash", "移入回收站").shortcut("Del"),
        ]);

        // Initial active index skips the leading divider.
        assert_eq!(state.active_index, Some(1));
        assert_eq!(
            state.active_action_id().map(|s| s.as_ref()),
            Some("activate")
        );

        // Down skips disabled item and divider to reach danger item.
        assert_eq!(state.handle_key("down"), MenuKeyOutcome::Moved);
        assert_eq!(state.active_index, Some(4));

        // Down wraps around to first selectable action.
        assert_eq!(state.handle_key("down"), MenuKeyOutcome::Moved);
        assert_eq!(state.active_index, Some(1));

        // Up wraps backwards to last selectable action.
        assert_eq!(state.handle_key("up"), MenuKeyOutcome::Moved);
        assert_eq!(state.active_index, Some(4));

        // Enter activates the current danger action.
        assert_eq!(
            state.handle_key("enter"),
            MenuKeyOutcome::Activate("trash".into())
        );

        // Home/End jump cleanly.
        assert_eq!(state.handle_key("home"), MenuKeyOutcome::Moved);
        assert_eq!(state.active_index, Some(1));
        assert_eq!(state.handle_key("end"), MenuKeyOutcome::Moved);
        assert_eq!(state.active_index, Some(4));

        // Escape dismisses.
        assert_eq!(state.handle_key("escape"), MenuKeyOutcome::Dismiss);

        // Hovering a disabled item does not move active_index.
        state.set_active(2);
        assert_eq!(state.active_index, Some(4));
    }

    #[test]
    fn context_menu_with_no_selectable_items_handles_keys_gracefully() {
        let mut state = ContextMenuState::new(vec![
            ContextMenuItem::divider(),
            ContextMenuItem::action("locked", "系统字体").disabled(true),
        ]);
        assert_eq!(state.active_index, None);
        assert_eq!(state.handle_key("down"), MenuKeyOutcome::Ignored);
        assert_eq!(state.handle_key("up"), MenuKeyOutcome::Ignored);
        assert_eq!(state.handle_key("enter"), MenuKeyOutcome::Ignored);
        assert_eq!(state.handle_key("escape"), MenuKeyOutcome::Dismiss);
    }

    #[test]
    fn confirm_dialog_key_handler_maps_enter_and_escape() {
        assert_eq!(handle_dialog_key("enter"), DialogKeyOutcome::Confirm);
        assert_eq!(handle_dialog_key("escape"), DialogKeyOutcome::Cancel);
        assert_eq!(handle_dialog_key("tab"), DialogKeyOutcome::Ignored);
    }

    #[test]
    fn context_menu_type_to_search_state_machine_full_flow() {
        use super::{ContextSearchCandidate, ContextSearchScope};

        let candidates = vec![
            ContextSearchCandidate {
                family: "Noto Sans".into(),
                localized_family: Some("思源黑体".into()),
                is_active: true,
            },
            ContextSearchCandidate {
                family: "Noto Serif".into(),
                localized_family: Some("思源宋体".into()),
                is_active: false,
            },
            ContextSearchCandidate {
                family: "Inter".into(),
                localized_family: None,
                is_active: true,
            },
        ];

        let mut state = ContextMenuState::new(vec![
            ContextMenuItem::action("activate", "激活"),
            ContextMenuItem::danger("trash", "移入回收站"),
        ])
        .with_search_candidates(candidates);

        assert_eq!(state.search_scope, ContextSearchScope::All);
        assert!(!state.is_searching());

        // 1) Typing "no" filters to both Noto Sans and Noto Serif under All scope.
        assert_eq!(
            state.handle_key_event("n", Some("n"), false, false),
            MenuKeyOutcome::SearchUpdated
        );
        assert_eq!(
            state.handle_key_event("o", Some("o"), false, false),
            MenuKeyOutcome::SearchUpdated
        );
        assert_eq!(state.type_search_query, "no");
        assert_eq!(state.search_matches.len(), 2);
        assert_eq!(state.active_search_family(), Some("Noto Sans"));

        // 2) Down arrow moves highlight to second match, Up wraps back.
        assert_eq!(
            state.handle_key_event("down", None, false, false),
            MenuKeyOutcome::Moved
        );
        assert_eq!(state.active_search_family(), Some("Noto Serif"));
        assert_eq!(
            state.handle_key_event("up", None, false, false),
            MenuKeyOutcome::Moved
        );
        assert_eq!(state.active_search_family(), Some("Noto Sans"));

        // 3) Tab toggles scope from All -> Active, filtering out inactive Noto Serif.
        assert_eq!(
            state.handle_key_event("tab", None, false, false),
            MenuKeyOutcome::SearchUpdated
        );
        assert_eq!(state.search_scope, ContextSearchScope::Active);
        assert_eq!(state.search_matches.len(), 1);
        assert_eq!(state.active_search_family(), Some("Noto Sans"));

        // 4) Enter jumps directly to the highlighted family.
        assert_eq!(
            state.handle_key_event("enter", None, false, false),
            MenuKeyOutcome::JumpToFamily("Noto Sans".into())
        );

        // 5) Tab toggles back to All; Backspace trims last char.
        assert_eq!(
            state.handle_key_event("tab", None, false, false),
            MenuKeyOutcome::SearchUpdated
        );
        assert_eq!(state.search_scope, ContextSearchScope::All);
        assert_eq!(
            state.handle_key_event("backspace", None, false, false),
            MenuKeyOutcome::SearchUpdated
        );
        assert_eq!(state.type_search_query, "n");

        // 6) First Esc clears query without closing; second Esc dismisses menu.
        assert_eq!(
            state.handle_key_event("escape", None, false, false),
            MenuKeyOutcome::SearchUpdated
        );
        assert!(!state.is_searching());
        assert_eq!(
            state.handle_key_event("escape", None, false, false),
            MenuKeyOutcome::Dismiss
        );
    }
}
