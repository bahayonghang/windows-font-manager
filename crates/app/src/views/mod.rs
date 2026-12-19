//! Font browser views: toolbar, virtualized List view, virtualized Grid view,
//! and shared preview/badge building blocks.

pub mod collections;
pub mod command_palette;
pub mod compare;
pub mod detail_panel;
pub mod filter_popover;
pub mod font_grid;
pub mod font_list;
pub mod settings;
pub mod shortcuts_modal;
pub mod snapshots;
pub mod specimen_wall;
pub mod toolbar;
pub mod trash;

use font_core::activator::ActivationMode;
use font_core::model::{FamilySummary, LanguagePref, LicenseVerdict, TagColorKey};
use gpui_kit::component::h_flex;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::i18n::{StrKey, fmt_faces_count, fmt_missing_chars, license_verdict_label, tr};
use crate::preview_cache::PreviewLookup;
use crate::shell::AppShell;
use crate::theme::{self, SPACE_SM, SPACE_XS, TypeScale, UiTheme};

/// Supported font browser layout modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    Grid,
    List,
    Specimen,
}

impl ViewMode {
    pub const ALL: [ViewMode; 3] = [ViewMode::Grid, ViewMode::List, ViewMode::Specimen];

    pub fn label_for(self, lang: LanguagePref) -> &'static str {
        let key = match self {
            ViewMode::Grid => StrKey::ViewGrid,
            ViewMode::List => StrKey::ViewList,
            ViewMode::Specimen => StrKey::ViewSpecimen,
        };
        tr(lang, key)
    }

    pub fn id(self) -> &'static str {
        match self {
            ViewMode::Grid => "view-grid",
            ViewMode::List => "view-list",
            ViewMode::Specimen => "view-specimen",
        }
    }
}

/// Format, Variable, face-count, and interactive activation / OS lock controls
/// shared across List and Grid views.
pub fn render_family_badges(
    family: &FamilySummary,
    idx: usize,
    lang: LanguagePref,
    cx: &mut Context<AppShell>,
) -> Div {
    let t = cx.global::<UiTheme>().tokens;
    let hover = t.hover.color();

    let mut badges = h_flex()
        .flex_wrap()
        .gap(px(SPACE_XS))
        .items_center()
        .flex_shrink_0();
    badges = badges.child(collections::render_favorite_star_button(family, idx, cx));
    badges = badges.child(render_license_chip(family.license_verdict, lang, t));

    if let Some(first_fmt) = family.formats.first() {
        badges = badges.child(
            div()
                .px(px(SPACE_SM))
                .py(px(2.))
                .rounded(px(theme::RADIUS_CONTROL))
                .bg(t.tile_bg.color())
                .border_1()
                .border_color(t.border.color())
                .type_meta()
                .text_color(t.muted.color())
                .child(first_fmt.label()),
        );
    }

    if family.has_variable {
        badges = badges.child(
            div()
                .px(px(SPACE_SM))
                .py(px(2.))
                .rounded(px(theme::RADIUS_CONTROL))
                .bg(t.selection.color())
                .type_meta()
                .text_color(t.accent_text.color())
                .child(tr(lang, StrKey::BadgeVariable)),
        );
    }

    badges = badges.child(
        div()
            .px(px(SPACE_XS))
            .type_meta()
            .text_color(t.muted.color())
            .child(fmt_faces_count(lang, family.face_count)),
    );

    if family.is_system() {
        badges = badges.child(
            div()
                .id(("sys-lock", idx))
                .block_mouse_except_scroll()
                .px(px(SPACE_SM))
                .py(px(2.))
                .rounded(px(theme::RADIUS_CONTROL))
                .bg(t.tile_bg.color())
                .border_1()
                .border_color(t.border.color())
                .type_meta()
                .text_color(t.muted.color())
                .cursor_not_allowed()
                .child(tr(lang, StrKey::BadgeOsLocked)),
        );
    } else {
        let active = family.is_active();
        let family_name = family.family.clone();
        let toggle_label = if active {
            tr(lang, StrKey::BadgeActive)
        } else {
            tr(lang, StrKey::BadgeInactive)
        };

        badges = badges.child(
            div()
                .id(("act-toggle", idx))
                .test_support()
                .aria_label(toggle_label)
                .px(px(SPACE_SM))
                .py(px(2.))
                .rounded(px(theme::RADIUS_CONTROL))
                .bg(if active {
                    t.selection.color()
                } else {
                    t.tile_bg.color()
                })
                .border_1()
                .border_color(if active {
                    t.accent.color()
                } else {
                    t.control_edge.color()
                })
                .type_meta()
                .text_color(if active {
                    t.accent_text.color()
                } else {
                    t.ink.color()
                })
                .cursor_pointer()
                .when(!active, |el| el.hover(move |s| s.bg(hover)))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.toggle_family_activation(
                        family_name.clone(),
                        active,
                        ActivationMode::Persistent,
                        cx,
                    );
                }))
                .child(toggle_label),
        );

        if !active {
            let session_family = family.family.clone();
            let sess_label = tr(lang, StrKey::BadgeSession);
            badges = badges.child(
                div()
                    .id(("act-session", idx))
                    .aria_label(sess_label)
                    .px(px(SPACE_SM))
                    .py(px(2.))
                    .rounded(px(theme::RADIUS_CONTROL))
                    .bg(t.tile_bg.color())
                    .border_1()
                    .border_color(t.border.color())
                    .type_meta()
                    .text_color(t.muted.color())
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        this.toggle_family_activation(
                            session_family.clone(),
                            false,
                            ActivationMode::Session,
                            cx,
                        );
                    }))
                    .child(sess_label),
            );
        }
    }

    badges
}

/// Color-coded **License verdict** chip using only WCAG-verified `theme.rs` tokens.
pub fn render_license_chip(verdict: LicenseVerdict, lang: LanguagePref, t: theme::Tokens) -> Div {
    let badge = match verdict {
        LicenseVerdict::FreeCommercial => t.success(),
        LicenseVerdict::FreePersonal => t.warning(),
        LicenseVerdict::Paid => t.danger_badge(),
        LicenseVerdict::Unknown => t.tag_tint(TagColorKey::Gray),
    };
    let label = license_verdict_label(lang, verdict);
    div()
        .px(px(SPACE_SM))
        .py(px(2.))
        .rounded(px(theme::RADIUS_CONTROL))
        .bg(badge.bg.color())
        .border_1()
        .border_color(badge.border.color())
        .shadow_none()
        .type_meta()
        .text_color(badge.fg.color())
        .child(label)
}

/// Render a rasterized preview bitmap or crisp loading/error placeholder inside a bounded slot.
pub fn render_preview_slot(
    lookup: PreviewLookup,
    slot_height: f32,
    lang: LanguagePref,
    cx: &App,
) -> AnyElement {
    let t = cx.global::<UiTheme>().tokens;
    match lookup {
        PreviewLookup::Ready(cached) => {
            // Fit bitmap height proportionally so ObjectFit::Contain never horizontally
            // centers a downscaled specimen away from the left edge.
            let height_scale = if cached.logical_height > slot_height && cached.logical_height > 0.0
            {
                slot_height / cached.logical_height
            } else {
                1.0
            };
            let draw_w = (cached.logical_width * height_scale).max(1.0);
            let draw_h = (cached.logical_height * height_scale).max(1.0);
            let mut slot = h_flex()
                .w_full()
                .h(px(slot_height))
                .gap(px(SPACE_SM))
                .overflow_hidden()
                .justify_start()
                .items_center()
                .child(
                    img(ImageSource::Render(cached.image))
                        .w(px(draw_w))
                        .h(px(draw_h))
                        .max_w_full()
                        .max_h(px(slot_height))
                        .object_fit(ObjectFit::Contain),
                );
            if cached.missing_count > 0 {
                slot = slot.child(
                    div()
                        .flex_shrink_0()
                        .type_meta()
                        .text_color(t.muted.color())
                        .child(fmt_missing_chars(lang, cached.missing_count)),
                );
            }
            slot.into_any_element()
        }
        PreviewLookup::Loading => div()
            .w_full()
            .h(px(slot_height))
            .flex()
            .items_center()
            .child(
                div()
                    .w(px(180.))
                    .h(px(12.))
                    .rounded(px(theme::RADIUS_CONTROL))
                    .bg(t.tile_bg.color()),
            )
            .into_any_element(),
        PreviewLookup::Failed => div()
            .w_full()
            .h(px(slot_height))
            .flex()
            .items_center()
            .type_meta()
            .text_color(t.muted.color())
            .child(tr(lang, StrKey::PreviewUnavailable))
            .into_any_element(),
    }
}
