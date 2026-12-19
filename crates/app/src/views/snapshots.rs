//! Sidebar **Snapshots** view: Take Snapshot action, Safety snapshot badges,
//! and quick Switch / Merge / Delete controls.

use font_core::model::{LanguagePref, TagColorKey};
use font_core::snapshot::{SnapshotApplyMode, SnapshotSummary};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use crate::i18n::{StrKey, tr};
use crate::shell::AppShell;
use crate::theme::{RADIUS_CONTROL, SPACE_MD, SPACE_SM, SPACE_XS, TypeScale, UiTheme};
use crate::views::collections::CurationModalKind;

/// Render the sidebar **Snapshots** section with Take / Partial Snapshot, Import JSON,
/// and per-item Switch / Merge / Export JSON / Delete actions.
pub fn render_snapshots_section(
    snapshots: &[SnapshotSummary],
    has_selection: bool,
    lang: LanguagePref,
    cx: &mut Context<AppShell>,
) -> impl IntoElement {
    let t = cx.global::<UiTheme>().tokens;
    let hover = t.hover.color();
    let safety_tint = t.tag_tint(TagColorKey::Amber);

    let mut header_actions = h_flex().items_center().gap(px(2.));
    if has_selection {
        header_actions = header_actions.child(
            div()
                .id("btn-take-partial-snapshot")
                .test_support()
                .accessibility_id("btn-take-partial-snapshot")
                .px(px(4.))
                .py(px(2.))
                .rounded(px(RADIUS_CONTROL))
                .type_meta()
                .text_color(t.muted.color())
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.open_curation_modal(CurationModalKind::TakePartialSnapshot, window, cx);
                }))
                .child(tr(lang, StrKey::SidebarSnapPartial)),
        );
    }
    header_actions = header_actions
        .child(
            div()
                .id("btn-import-snapshot-json")
                .accessibility_id("btn-import-snapshot-json")
                .px(px(4.))
                .py(px(2.))
                .rounded(px(RADIUS_CONTROL))
                .type_meta()
                .text_color(t.muted.color())
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.trigger_import_snapshot_json(cx);
                }))
                .child(tr(lang, StrKey::SidebarSnapImport)),
        )
        .child(
            div()
                .id("btn-take-snapshot")
                .accessibility_id("btn-take-snapshot")
                .px(px(SPACE_SM))
                .py(px(2.))
                .rounded(px(RADIUS_CONTROL))
                .type_meta()
                .text_color(t.accent_text.color())
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.open_curation_modal(CurationModalKind::TakeSnapshot, window, cx);
                }))
                .child(tr(lang, StrKey::SidebarSnapButton)),
        );

    let header = h_flex()
        .px(px(SPACE_MD))
        .items_center()
        .justify_between()
        .child(
            div()
                .type_meta()
                .text_color(t.muted.color())
                .child(tr(lang, StrKey::SidebarSnapshots)),
        )
        .child(header_actions);

    let mut section = v_flex().gap(px(SPACE_XS)).child(header);

    if snapshots.is_empty() {
        section = section.child(
            div()
                .px(px(SPACE_MD))
                .type_meta()
                .text_color(t.muted.color())
                .child(tr(lang, StrKey::SidebarSnapshotsEmpty)),
        );
        return section;
    }

    for (idx, snap) in snapshots.iter().enumerate() {
        let snap_switch = snap.name.clone();
        let snap_merge = snap.name.clone();
        let snap_export = snap.name.clone();
        let snap_del = snap.name.clone();

        let mut title_row = h_flex().items_center().justify_between().gap(px(4.)).child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .type_body()
                .text_color(t.ink.color())
                .child(snap.name.clone()),
        );

        if snap.is_safety {
            title_row = title_row.child(
                div()
                    .flex_shrink_0()
                    .px(px(4.))
                    .py(px(1.))
                    .rounded(px(4.))
                    .bg(safety_tint.bg.color())
                    .border_1()
                    .border_color(safety_tint.border.color())
                    .type_meta()
                    .text_color(safety_tint.fg.color())
                    .child(tr(lang, StrKey::BadgeSafety)),
            );
        }

        title_row = title_row.child(
            div()
                .flex_shrink_0()
                .type_meta()
                .text_color(t.muted.color())
                .child(snap.face_count.to_string()),
        );

        let item = v_flex()
            .id(("sidebar-snapshot", idx))
            .px(px(SPACE_MD))
            .py(px(SPACE_XS))
            .gap(px(4.))
            .rounded(px(RADIUS_CONTROL))
            .hover(move |s| s.bg(hover))
            .child(title_row)
            .child(
                h_flex()
                    .gap(px(4.))
                    .items_center()
                    .child(
                        div()
                            .id(("snap-switch", idx))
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
                                this.apply_snapshot(
                                    snap_switch.clone(),
                                    SnapshotApplyMode::Switch,
                                    cx,
                                );
                            }))
                            .child(tr(lang, StrKey::ActionSwitch)),
                    )
                    .child(
                        div()
                            .id(("snap-merge", idx))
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
                                this.apply_snapshot(
                                    snap_merge.clone(),
                                    SnapshotApplyMode::Merge,
                                    cx,
                                );
                            }))
                            .child(tr(lang, StrKey::ActionMerge)),
                    )
                    .child(
                        div()
                            .id(("snap-export", idx))
                            .px(px(SPACE_XS))
                            .py(px(1.))
                            .rounded(px(4.))
                            .type_meta()
                            .text_color(t.muted.color())
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                this.trigger_export_snapshot_json(snap_export.clone(), cx);
                            }))
                            .child(tr(lang, StrKey::ActionExportShort)),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .id(("snap-del", idx))
                            .px(px(SPACE_XS))
                            .py(px(1.))
                            .rounded(px(4.))
                            .type_meta()
                            .text_color(t.muted.color())
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                this.delete_snapshot(snap_del.clone(), cx);
                            }))
                            .child(tr(lang, StrKey::ActionDeleteShort)),
                    ),
            );

        section = section.child(item);
    }

    section
}
