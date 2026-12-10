//! Shadow-free opaque overlay primitives for `style:native-glass` on Windows 11 Mica
//! and opaque fallback surfaces (`DESIGN.md`).
//!
//! Every overlay surface in this module:
//! - Uses `ui.tokens.opaque()` (`alpha == 1.0`) so translucent backdrop artifacts never bleed through.
//! - Uses a 1 px hairline border (`border_1().border_color(solid.border.color())`) and `.shadow_none()`.
//! - Renders a `>= 3.0:1` keyboard focus ring (`solid.accent.color()`).
//! - Supports `Esc` dismissal with deterministic focus return to the trigger element.
//! - Honours `cx.reduce_motion()`.

#![allow(dead_code)]

use std::rc::Rc;

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::theme::{
    RADIUS_CARD, RADIUS_CONTROL, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XS, Tokens, TypeScale, UiTheme,
};

type DismissCallback = Rc<dyn Fn(&mut Window, &mut App)>;
type SelectCallback = Rc<dyn Fn(&SharedString, &mut Window, &mut App)>;

/// Restore keyboard focus to the triggering element after an overlay closes.
pub fn restore_focus(return_focus: Option<&FocusHandle>, window: &mut Window, cx: &mut App) {
    if let Some(handle) = return_focus {
        window.focus(handle, cx);
    }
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

/// Outcome of handling one keystroke in [`ContextMenuState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuKeyOutcome {
    Moved,
    Activate(SharedString),
    Dismiss,
    Ignored,
}

/// Pure keyboard-navigation state machine for [`ContextMenu`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextMenuState {
    pub items: Vec<ContextMenuItem>,
    pub active_index: Option<usize>,
}

impl ContextMenuState {
    pub fn new(items: Vec<ContextMenuItem>) -> Self {
        let active_index = items.iter().position(ContextMenuItem::is_selectable);
        Self {
            items,
            active_index,
        }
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
            "escape" => MenuKeyOutcome::Dismiss,
            _ => MenuKeyOutcome::Ignored,
        }
    }
}

/// Anchored, opaque, shadow-free context menu with full keyboard navigation
/// (`↑`/`↓`/`Home`/`End`/`Enter`/`Esc`), dividers, disabled items, and danger items.
pub struct ContextMenu {
    id: ElementId,
    state: ContextMenuState,
    anchor: Point<Pixels>,
    min_width: Pixels,
    focus_handle: FocusHandle,
    return_focus: Option<FocusHandle>,
    on_select: Option<SelectCallback>,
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
            anchor,
            min_width: px(196.),
            focus_handle,
            return_focus: None,
            on_select: None,
            on_dismiss: None,
        }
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

    pub fn on_dismiss(mut self, callback: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_dismiss = Some(Rc::new(callback));
        self
    }

    fn dismiss(&self, window: &mut Window, cx: &mut App) {
        if let Some(ref cb) = self.on_dismiss {
            cb(window, cx);
        }
        restore_focus(self.return_focus.as_ref(), window, cx);
    }

    fn activate(&self, id: &SharedString, window: &mut Window, cx: &mut App) {
        if let Some(ref cb) = self.on_select {
            cb(id, window, cx);
        }
        self.dismiss(window, cx);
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

        let mut list = v_flex().gap(px(2.));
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
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    this.activate(&action_id, window, cx);
                                }))
                        })
                        .child(div().type_body().text_color(text_color).child(label))
                        .when_some(shortcut, |el, sc| {
                            el.child(div().type_meta().text_color(solid.muted.color()).child(sc))
                        });

                    list = list.child(row);
                }
            }
        }

        let panel = opaque_panel(self.id.clone(), solid)
            .min_w(self.min_width)
            .p(px(SPACE_XS))
            .track_focus(&self.focus_handle)
            .focus_visible(move |s| s.border_color(focus_ring))
            .on_mouse_down_out(cx.listener(|this, _: &MouseDownEvent, window, cx| {
                this.dismiss(window, cx);
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let key = event.keystroke.key.as_str();
                match this.state.handle_key(key) {
                    MenuKeyOutcome::Moved => {
                        cx.stop_propagation();
                        cx.notify();
                    }
                    MenuKeyOutcome::Activate(id) => {
                        cx.stop_propagation();
                        this.activate(&id, window, cx);
                    }
                    MenuKeyOutcome::Dismiss => {
                        cx.stop_propagation();
                        this.dismiss(window, cx);
                    }
                    MenuKeyOutcome::Ignored => {}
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
            confirm_label: "确认".into(),
            cancel_label: "取消".into(),
            danger: false,
            focus_handle,
            return_focus: None,
            on_confirm: None,
            on_cancel: None,
        }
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
}
