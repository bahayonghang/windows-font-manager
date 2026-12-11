//! Shadow-free `?` Keyboard Shortcuts Modal (`#13 / T12`, `DESIGN.md`).
//!
//! Renders as an opaque (`alpha == 1.0`), 1 px bordered, `.shadow_none()` modal
//! over a pre-blended scrim grouping all keyboard shortcuts cleanly across
//! Navigation, Selection, Font Actions, Views & Tools, and Context Menu Type-to-Search.

use font_core::model::LanguagePref;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use crate::i18n::{StrKey, tr};
use crate::overlays::opaque_panel;
use crate::shell::AppShell;
use crate::theme::{
    RADIUS_CARD, RADIUS_CONTROL, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XS, Tokens, TypeScale, UiTheme,
};

struct ShortcutRow {
    keys: &'static str,
    desc: StrKey,
}

struct ShortcutGroup {
    title: StrKey,
    rows: &'static [ShortcutRow],
}

const LEFT_GROUPS: &[ShortcutGroup] = &[
    ShortcutGroup {
        title: StrKey::ShortcutsGroupNav,
        rows: &[
            ShortcutRow {
                keys: "/",
                desc: StrKey::ShortcutFocusSearch,
            },
            ShortcutRow {
                keys: "↑ ↓ ← →",
                desc: StrKey::ShortcutMoveCursor,
            },
            ShortcutRow {
                keys: "Home / End",
                desc: StrKey::ShortcutHomeEnd,
            },
            ShortcutRow {
                keys: "Esc",
                desc: StrKey::ShortcutEscLayered,
            },
        ],
    },
    ShortcutGroup {
        title: StrKey::ShortcutsGroupSelection,
        rows: &[
            ShortcutRow {
                keys: "Shift + ↑↓ / Click",
                desc: StrKey::ShortcutShiftExtend,
            },
            ShortcutRow {
                keys: "Ctrl + Click / ↑↓",
                desc: StrKey::ShortcutCtrlToggle,
            },
        ],
    },
    ShortcutGroup {
        title: StrKey::ShortcutsGroupFontActions,
        rows: &[
            ShortcutRow {
                keys: "Space",
                desc: StrKey::ShortcutSpaceActivate,
            },
            ShortcutRow {
                keys: "F",
                desc: StrKey::ShortcutFavorite,
            },
            ShortcutRow {
                keys: "C",
                desc: StrKey::ShortcutCompare,
            },
            ShortcutRow {
                keys: "Del / Shift+Del",
                desc: StrKey::ShortcutDeleteTrash,
            },
        ],
    },
];

const RIGHT_GROUPS: &[ShortcutGroup] = &[
    ShortcutGroup {
        title: StrKey::ShortcutsGroupViewsTools,
        rows: &[
            ShortcutRow {
                keys: "Ctrl + K",
                desc: StrKey::ShortcutCommandPalette,
            },
            ShortcutRow {
                keys: "?",
                desc: StrKey::ShortcutHelpModal,
            },
            ShortcutRow {
                keys: "Ctrl + Wheel",
                desc: StrKey::ShortcutZoomWheel,
            },
        ],
    },
    ShortcutGroup {
        title: StrKey::ShortcutsGroupContextSearch,
        rows: &[
            ShortcutRow {
                keys: "Right-Click",
                desc: StrKey::ShortcutContextOpen,
            },
            ShortcutRow {
                keys: "A–Z / 中文",
                desc: StrKey::ShortcutContextType,
            },
            ShortcutRow {
                keys: "Tab",
                desc: StrKey::ShortcutContextTab,
            },
            ShortcutRow {
                keys: "↑ / ↓ / Enter",
                desc: StrKey::ShortcutContextEnter,
            },
            ShortcutRow {
                keys: "Esc",
                desc: StrKey::ShortcutContextEsc,
            },
        ],
    },
];

fn render_group(group: &ShortcutGroup, lang: LanguagePref, solid: Tokens) -> Div {
    let mut section = v_flex().gap(px(SPACE_XS)).child(
        div()
            .type_meta()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(solid.accent_text.color())
            .child(tr(lang, group.title)),
    );

    for row in group.rows {
        section = section.child(
            h_flex()
                .py(px(3.))
                .gap(px(SPACE_MD))
                .items_center()
                .justify_between()
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .type_meta()
                        .text_color(solid.ink.color())
                        .child(tr(lang, row.desc)),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .px(px(SPACE_SM))
                        .py(px(2.))
                        .rounded(px(RADIUS_CONTROL))
                        .bg(solid.tile_bg.color())
                        .border_1()
                        .border_color(solid.border.color())
                        .type_code()
                        .text_color(solid.muted.color())
                        .child(row.keys),
                ),
        );
    }

    section
}

/// Render the shadow-free opaque `?` Shortcuts Modal when open.
pub fn render_shortcuts_modal(shell: &AppShell, cx: &mut Context<AppShell>) -> Option<AnyElement> {
    if !shell.shortcuts_modal_open {
        return None;
    }

    let tokens = cx.global::<UiTheme>().tokens;
    let solid = tokens.opaque();
    let scrim = tokens.scrim().color();
    let hover = solid.hover.color();
    let lang = shell.language();

    let header = h_flex()
        .items_center()
        .justify_between()
        .gap(px(SPACE_MD))
        .child(
            div()
                .type_title()
                .text_color(solid.ink.color())
                .child(tr(lang, StrKey::ShortcutsModalTitle)),
        )
        .child(
            div()
                .id("shortcuts-modal-close")
                .accessibility_id("shortcuts-modal-close")
                .aria_label(tr(lang, StrKey::CommonCancel))
                .w(px(28.))
                .h(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(RADIUS_CONTROL))
                .type_body()
                .text_color(solid.muted.color())
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.close_shortcuts_modal(window, cx);
                }))
                .child("×"),
        );

    let mut left_col = v_flex().flex_1().min_w_0().gap(px(SPACE_MD));
    for group in LEFT_GROUPS {
        left_col = left_col.child(render_group(group, lang, solid));
    }

    let mut right_col = v_flex().flex_1().min_w_0().gap(px(SPACE_MD));
    for group in RIGHT_GROUPS {
        right_col = right_col.child(render_group(group, lang, solid));
    }

    let card = opaque_panel("shortcuts-modal-card", solid)
        .accessibility_id("shortcuts-modal")
        .aria_label(tr(lang, StrKey::ShortcutsModalTitle))
        .w(px(740.))
        .max_w(px(800.))
        .p(px(SPACE_LG))
        .rounded(px(RADIUS_CARD))
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .child(
            v_flex()
                .gap(px(SPACE_MD))
                .child(header)
                .child(div().h(px(1.)).bg(solid.divider.color()))
                .child(
                    h_flex()
                        .items_start()
                        .gap(px(SPACE_LG))
                        .child(left_col)
                        .child(div().w(px(1.)).self_stretch().bg(solid.divider.color()))
                        .child(right_col),
                ),
        );

    Some(
        deferred(
            div()
                .id("shortcuts-modal-scrim")
                .absolute()
                .inset_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(scrim)
                .shadow_none()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseDownEvent, window, cx| {
                        this.close_shortcuts_modal(window, cx);
                    }),
                )
                .child(card),
        )
        .into_any_element(),
    )
}
