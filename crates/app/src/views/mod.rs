//! Font browser views: toolbar, virtualized List view, virtualized Grid view,
//! and shared preview/badge building blocks.

pub mod font_grid;
pub mod font_list;
pub mod toolbar;

use font_core::model::FamilySummary;
use gpui_kit::component::h_flex;
use gpui_kit::*;

use crate::preview_cache::PreviewLookup;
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

    pub fn label(self) -> &'static str {
        match self {
            ViewMode::Grid => "卡片",
            ViewMode::List => "列表",
            ViewMode::Specimen => "样张",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            ViewMode::Grid => "view-grid",
            ViewMode::List => "view-list",
            ViewMode::Specimen => "view-specimen",
        }
    }
}

/// Format, Variable, face-count, and activation/source badges shared across List and Grid views.
pub fn render_family_badges(family: &FamilySummary, cx: &App) -> Div {
    let t = cx.global::<UiTheme>().tokens;
    let (status_label, status_accent) = if family.is_system() {
        ("系统", false)
    } else if family.is_active() {
        ("已激活", true)
    } else {
        ("已停用", false)
    };

    let mut badges = h_flex().gap(px(SPACE_XS)).items_center().flex_shrink_0();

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
                .child("可变"),
        );
    }

    badges = badges
        .child(
            div()
                .px(px(SPACE_XS))
                .type_meta()
                .text_color(t.muted.color())
                .child(format!("{} 字重", family.face_count)),
        )
        .child(
            div()
                .px(px(SPACE_SM))
                .py(px(2.))
                .rounded(px(theme::RADIUS_CONTROL))
                .bg(if status_accent {
                    t.selection.color()
                } else {
                    t.tile_bg.color()
                })
                .border_1()
                .border_color(t.border.color())
                .type_meta()
                .text_color(if status_accent {
                    t.accent_text.color()
                } else {
                    t.muted.color()
                })
                .child(status_label),
        );

    badges
}

/// Render a rasterized preview bitmap or crisp loading/error placeholder inside a bounded slot.
pub fn render_preview_slot(lookup: PreviewLookup, slot_height: f32, cx: &App) -> AnyElement {
    let t = cx.global::<UiTheme>().tokens;
    match lookup {
        PreviewLookup::Ready(cached) => {
            let mut slot = h_flex()
                .w_full()
                .h(px(slot_height))
                .gap(px(SPACE_SM))
                .overflow_hidden()
                .items_center()
                .child(
                    img(ImageSource::Render(cached.image))
                        .w(px(cached.logical_width))
                        .h(px(cached.logical_height))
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
                        .child(format!("缺 {} 字", cached.missing_count)),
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
            .child("预览不可用")
            .into_any_element(),
    }
}
