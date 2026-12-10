//! Reusable curation views: sidebar Collections (with card drop targets and quick
//! Switch/Merge), semantic Tags (`theme::tag_tint`), card/row Favorite star toggle,
//! Detail Panel rating/note helpers, and opaque shadow-free creation modal.

use font_core::curation::{CollectionRecord, TagRecord};
use font_core::model::{FamilySummary, TagColorKey};
use font_core::snapshot::SnapshotApplyMode;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::overlays::opaque_panel;
use crate::shell::AppShell;
use crate::theme::{
    self, RADIUS_CARD, RADIUS_CONTROL, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XS, TypeScale, UiTheme,
};

/// All six semantic tag colour keys in presentation order.
pub const ALL_TAG_COLORS: [TagColorKey; 6] = [
    TagColorKey::Blue,
    TagColorKey::Green,
    TagColorKey::Amber,
    TagColorKey::Red,
    TagColorKey::Purple,
    TagColorKey::Gray,
];

/// Display label for a semantic [`TagColorKey`].
pub fn tag_color_label(key: TagColorKey) -> &'static str {
    match key {
        TagColorKey::Blue => "蓝",
        TagColorKey::Green => "绿",
        TagColorKey::Amber => "琥珀",
        TagColorKey::Red => "红",
        TagColorKey::Purple => "紫",
        TagColorKey::Gray => "灰",
    }
}

/// Active modal prompt for creating a Collection, Tag, or Snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CurationModalKind {
    CreateCollection,
    CreateTag,
    TakeSnapshot,
}

impl CurationModalKind {
    pub fn title(self) -> &'static str {
        match self {
            CurationModalKind::CreateCollection => "新建分组",
            CurationModalKind::CreateTag => "新建标签",
            CurationModalKind::TakeSnapshot => "保存快照",
        }
    }

    pub fn confirm_label(self) -> &'static str {
        match self {
            CurationModalKind::CreateCollection => "创建分组",
            CurationModalKind::CreateTag => "创建标签",
            CurationModalKind::TakeSnapshot => "保存快照",
        }
    }

    pub fn placeholder(self) -> &'static str {
        match self {
            CurationModalKind::CreateCollection => "输入分组名称，如：海报标题",
            CurationModalKind::CreateTag => "输入标签名称，如：标题字",
            CurationModalKind::TakeSnapshot => "输入快照名称，如：work-2026",
        }
    }
}

/// Drag-and-drop payload carrying a **Family** name from a Grid card or List row
/// onto a sidebar **Collection**.
#[derive(Debug, Clone)]
pub struct DraggedFamily {
    pub family: String,
}

/// Compact shadow-free drag preview rendered while dragging a Family onto a Collection.
pub struct DraggedFamilyBadge {
    pub family: String,
}

impl Render for DraggedFamilyBadge {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let solid = cx.global::<UiTheme>().tokens.opaque();
        div()
            .px(px(SPACE_MD))
            .py(px(SPACE_XS))
            .rounded(px(RADIUS_CONTROL))
            .bg(solid.card_bg.color())
            .border_1()
            .border_color(solid.accent.color())
            .shadow_none()
            .type_meta()
            .text_color(solid.ink.color())
            .child(format!("拖入分组：{}", self.family))
    }
}

/// Render the sidebar **Collections** section with create button, drop targets,
/// click-to-filter selection, and quick Switch / Merge / Delete controls.
pub fn render_collections_section(
    collections: &[CollectionRecord],
    active_filter: Option<&str>,
    cx: &mut Context<AppShell>,
) -> impl IntoElement {
    let t = cx.global::<UiTheme>().tokens;
    let hover = t.hover.color();
    let sel_bg = t.selection.color();
    let accent = t.accent.color();

    let header = h_flex()
        .px(px(SPACE_MD))
        .items_center()
        .justify_between()
        .child(div().type_meta().text_color(t.muted.color()).child("分组"))
        .child(
            div()
                .id("btn-create-collection")
                .px(px(SPACE_SM))
                .py(px(2.))
                .rounded(px(RADIUS_CONTROL))
                .type_meta()
                .text_color(t.accent_text.color())
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.open_curation_modal(CurationModalKind::CreateCollection, window, cx);
                }))
                .child("+ 新建"),
        );

    let mut section = v_flex().gap(px(SPACE_XS)).child(header);

    if collections.is_empty() {
        section = section.child(
            div()
                .px(px(SPACE_MD))
                .type_meta()
                .text_color(t.muted.color())
                .child("还没有分组，可将字族拖入"),
        );
        return section;
    }

    for (idx, col) in collections.iter().enumerate() {
        let selected = active_filter.is_some_and(|f| f.eq_ignore_ascii_case(&col.name));
        let col_name_click = col.name.clone();
        let col_name_drop = col.name.clone();
        let col_name_switch = col.name.clone();
        let col_name_merge = col.name.clone();
        let col_name_del = col.name.clone();

        let item = v_flex()
            .id(("sidebar-collection", idx))
            .relative()
            .px(px(SPACE_MD))
            .py(px(SPACE_XS))
            .gap(px(4.))
            .rounded(px(RADIUS_CONTROL))
            .border_1()
            .border_color(if selected { accent } else { theme::clear() })
            .when(selected, |el| {
                el.bg(sel_bg).child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(8.))
                        .bottom(px(8.))
                        .w(px(theme::SELECTION_PILL))
                        .rounded_full()
                        .bg(accent),
                )
            })
            .when(!selected, |el| el.hover(move |s| s.bg(hover)))
            .drag_over::<DraggedFamily>(move |style, _, _, _| style.bg(sel_bg).border_color(accent))
            .on_drop(cx.listener(move |this, dragged: &DraggedFamily, _, cx| {
                this.add_family_to_collection(col_name_drop.clone(), dragged.family.clone(), cx);
            }))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.toggle_collection_filter(col_name_click.clone(), cx);
            }))
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_XS))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .type_body()
                            .text_color(t.ink.color())
                            .child(col.name.clone()),
                    )
                    .child(
                        div()
                            .type_meta()
                            .text_color(t.muted.color())
                            .child(col.families.len().to_string()),
                    ),
            )
            .child(
                h_flex()
                    .gap(px(4.))
                    .items_center()
                    .child(
                        div()
                            .id(("col-switch", idx))
                            .px(px(SPACE_XS))
                            .py(px(1.))
                            .rounded(px(4.))
                            .bg(t.tile_bg.color())
                            .border_1()
                            .border_color(t.border.color())
                            .type_meta()
                            .text_color(t.accent_text.color())
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                this.apply_collection(
                                    col_name_switch.clone(),
                                    SnapshotApplyMode::Switch,
                                    cx,
                                );
                            }))
                            .child("切换"),
                    )
                    .child(
                        div()
                            .id(("col-merge", idx))
                            .px(px(SPACE_XS))
                            .py(px(1.))
                            .rounded(px(4.))
                            .bg(t.tile_bg.color())
                            .border_1()
                            .border_color(t.border.color())
                            .type_meta()
                            .text_color(t.ink.color())
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                this.apply_collection(
                                    col_name_merge.clone(),
                                    SnapshotApplyMode::Merge,
                                    cx,
                                );
                            }))
                            .child("合并"),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .id(("col-del", idx))
                            .px(px(SPACE_XS))
                            .py(px(1.))
                            .rounded(px(4.))
                            .type_meta()
                            .text_color(t.muted.color())
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                this.delete_collection(col_name_del.clone(), cx);
                            }))
                            .child("删"),
                    ),
            );

        section = section.child(item);
    }

    section
}

/// Render the sidebar **Tags** section using semantic [`theme::Tokens::tag_tint`] tokens.
pub fn render_tags_section(
    tags: &[TagRecord],
    active_filter: Option<&str>,
    cx: &mut Context<AppShell>,
) -> impl IntoElement {
    let t = cx.global::<UiTheme>().tokens;
    let hover = t.hover.color();

    let header = h_flex()
        .px(px(SPACE_MD))
        .items_center()
        .justify_between()
        .child(div().type_meta().text_color(t.muted.color()).child("标签"))
        .child(
            div()
                .id("btn-create-tag")
                .px(px(SPACE_SM))
                .py(px(2.))
                .rounded(px(RADIUS_CONTROL))
                .type_meta()
                .text_color(t.accent_text.color())
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.open_curation_modal(CurationModalKind::CreateTag, window, cx);
                }))
                .child("+ 新建"),
        );

    let mut section = v_flex().gap(px(SPACE_XS)).child(header);

    if tags.is_empty() {
        section = section.child(
            div()
                .px(px(SPACE_MD))
                .type_meta()
                .text_color(t.muted.color())
                .child("还没有标签"),
        );
        return section;
    }

    let mut pills = h_flex().px(px(SPACE_MD)).gap(px(SPACE_XS)).flex_wrap();
    for (idx, tag) in tags.iter().enumerate() {
        let tint = t.tag_tint(tag.color_key);
        let selected = active_filter.is_some_and(|f| f.eq_ignore_ascii_case(&tag.name));
        let tag_name = tag.name.clone();
        let label = if tag.family_count > 0 {
            format!("{} ({})", tag.name, tag.family_count)
        } else {
            tag.name.clone()
        };

        pills = pills.child(
            div()
                .id(("sidebar-tag", idx))
                .px(px(SPACE_SM))
                .py(px(2.))
                .rounded_full()
                .bg(tint.bg.color())
                .border_1()
                .border_color(if selected {
                    t.accent.color()
                } else {
                    tint.border.color()
                })
                .type_meta()
                .text_color(tint.fg.color())
                .cursor_pointer()
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.toggle_tag_filter(tag_name.clone(), cx);
                }))
                .child(label),
        );
    }

    section.child(pills)
}

/// Interactive Favorite star toggle (`★` / `☆`) mounted on font Grid cards and List rows.
pub fn render_favorite_star_button(
    family: &FamilySummary,
    idx: usize,
    cx: &mut Context<AppShell>,
) -> Stateful<Div> {
    let t = cx.global::<UiTheme>().tokens;
    let hover = t.hover.color();
    let star_tint = t.tag_tint(TagColorKey::Amber);
    let family_name = family.family.clone();
    let favored = family.favorite;

    div()
        .id(("fav-star", idx))
        .px(px(SPACE_XS))
        .py(px(2.))
        .rounded(px(RADIUS_CONTROL))
        .type_meta()
        .text_color(if favored {
            star_tint.fg.color()
        } else {
            t.muted.color()
        })
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            cx.stop_propagation();
            this.toggle_family_favorite(family_name.clone(), cx);
        }))
        .child(if favored { "★" } else { "☆" })
}

/// Reusable 1–5 star rating control ready for the Detail Panel.
///
/// Clicking the currently active star level clears the rating to `0` without touching Favorite.
#[allow(dead_code)]
pub fn render_rating_stars(family: &str, rating: u8, cx: &mut Context<AppShell>) -> Div {
    let t = cx.global::<UiTheme>().tokens;
    let hover = t.hover.color();
    let active_fg = t.tag_tint(TagColorKey::Amber).fg.color();
    let muted_fg = t.muted.color();

    let mut row = h_flex().gap(px(2.)).items_center();
    for star in 1u8..=5 {
        let fam = family.to_owned();
        let next_rating = if rating == star { 0 } else { star };
        let filled = star <= rating;
        row = row.child(
            div()
                .id(("detail-star", usize::from(star)))
                .px(px(3.))
                .py(px(1.))
                .rounded(px(4.))
                .type_body()
                .text_color(if filled { active_fg } else { muted_fg })
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.set_family_rating(fam.clone(), next_rating, cx);
                }))
                .child(if filled { "★" } else { "☆" }),
        );
    }
    row
}

/// Reusable Family note editor row ready for the Detail Panel.
#[allow(dead_code)]
pub fn render_note_editor_row(
    family: &str,
    note_input: &Entity<InputState>,
    cx: &mut Context<AppShell>,
) -> Div {
    let t = cx.global::<UiTheme>().tokens;
    let hover = t.hover.color();
    let fam_save = family.to_owned();
    let input_save = note_input.clone();

    h_flex()
        .gap(px(SPACE_SM))
        .items_center()
        .child(div().flex_1().child(Input::new(note_input).cleanable(true)))
        .child(
            div()
                .id("detail-note-save")
                .px(px(SPACE_MD))
                .py(px(SPACE_XS))
                .rounded(px(RADIUS_CONTROL))
                .bg(t.tile_bg.color())
                .border_1()
                .border_color(t.border.color())
                .type_meta()
                .text_color(t.ink.color())
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let text = input_save.read(cx).value().to_string();
                    this.set_family_note(fam_save.clone(), text, cx);
                }))
                .child("保存备注"),
        )
}

/// Render semantic tag pills attached to a single Family (resolving each colour via `theme::tag_tint`).
#[allow(dead_code)]
pub fn render_family_tag_pills(family_tags: &[String], all_tags: &[TagRecord], cx: &App) -> Div {
    let t = cx.global::<UiTheme>().tokens;
    let mut row = h_flex().gap(px(4.)).flex_wrap().items_center();
    for tag_name in family_tags {
        let color_key = all_tags
            .iter()
            .find(|tr| tr.name.eq_ignore_ascii_case(tag_name))
            .map(|tr| tr.color_key)
            .unwrap_or(TagColorKey::Gray);
        let tint = t.tag_tint(color_key);
        row = row.child(
            div()
                .px(px(SPACE_XS))
                .py(px(1.))
                .rounded_full()
                .bg(tint.bg.color())
                .border_1()
                .border_color(tint.border.color())
                .type_meta()
                .text_color(tint.fg.color())
                .child(tag_name.clone()),
        );
    }
    row
}

/// Opaque, shadow-free modal dialog for creating a Collection, Tag, or Snapshot.
pub fn render_curation_modal(
    kind: CurationModalKind,
    input: &Entity<InputState>,
    selected_color: TagColorKey,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let tokens = cx.global::<UiTheme>().tokens;
    let solid = tokens.opaque();
    let scrim = tokens.scrim().color();
    let hover = solid.hover.color();

    let mut body = v_flex()
        .gap(px(SPACE_MD))
        .child(
            div()
                .type_title()
                .text_color(solid.ink.color())
                .child(kind.title()),
        )
        .child(Input::new(input).cleanable(true));

    if kind == CurationModalKind::CreateTag {
        let mut swatches = h_flex().gap(px(SPACE_XS)).flex_wrap().items_center();
        for (ix, key) in ALL_TAG_COLORS.iter().copied().enumerate() {
            let tint = solid.tag_tint(key);
            let active = key == selected_color;
            swatches = swatches.child(
                div()
                    .id(("modal-tag-color", ix))
                    .px(px(SPACE_SM))
                    .py(px(2.))
                    .rounded_full()
                    .bg(tint.bg.color())
                    .border_1()
                    .border_color(if active {
                        solid.accent.color()
                    } else {
                        tint.border.color()
                    })
                    .type_meta()
                    .text_color(tint.fg.color())
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.set_modal_tag_color(key, cx);
                    }))
                    .child(tag_color_label(key)),
            );
        }
        body = body.child(
            v_flex()
                .gap(px(SPACE_XS))
                .child(
                    div()
                        .type_meta()
                        .text_color(solid.muted.color())
                        .child("语义色标"),
                )
                .child(swatches),
        );
    }

    let footer = h_flex()
        .justify_end()
        .gap(px(SPACE_SM))
        .child(
            div()
                .id("curation-modal-cancel")
                .h(px(30.))
                .px(px(SPACE_MD))
                .flex()
                .items_center()
                .rounded(px(RADIUS_CONTROL))
                .bg(solid.tile_bg.color())
                .border_1()
                .border_color(solid.control_edge.color())
                .type_body()
                .text_color(solid.ink.color())
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.close_curation_modal(cx);
                }))
                .child("取消"),
        )
        .child(
            div()
                .id("curation-modal-confirm")
                .h(px(30.))
                .px(px(SPACE_MD))
                .flex()
                .items_center()
                .rounded(px(RADIUS_CONTROL))
                .bg(solid.accent.color())
                .type_body()
                .text_color(solid.on_accent.color())
                .cursor_pointer()
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.confirm_curation_modal(cx);
                }))
                .child(kind.confirm_label()),
        );

    let card = opaque_panel("curation-modal-card", solid)
        .w(px(360.))
        .p(px(SPACE_LG))
        .rounded(px(RADIUS_CARD))
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
            match event.keystroke.key.as_str() {
                "escape" => {
                    cx.stop_propagation();
                    this.close_curation_modal(cx);
                }
                "enter" => {
                    cx.stop_propagation();
                    this.confirm_curation_modal(cx);
                }
                _ => {}
            }
        }))
        .child(body.child(footer));

    deferred(
        div()
            .id("curation-modal-scrim")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(scrim)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, _, cx| {
                    this.close_curation_modal(cx);
                }),
            )
            .child(card),
    )
    .into_any_element()
}
