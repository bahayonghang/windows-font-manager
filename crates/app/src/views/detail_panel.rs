//! In-window **Family** preview above the unchanged browser.
//!
//! Multi-size **Specimen**, exact union `total_chars` / `cjk_chars`,
//! duplicate-name conflict danger banner, full **License verdict** evidence + manual override,
//! expandable **Face** list, virtualized 6-column glyph grid (`uniform_list` + `enumerate_codepoints`),
//! Family export (`.zip` / directory via `rfd`), and Tags / Note editing.

use std::ops::{Deref, DerefMut, Range};
use std::path::PathBuf;

use font_core::activator::ActivationMode;
use font_core::curation::TagRecord;
use font_core::export::{FaceDetail, FamilyDetail, enumerate_codepoints};
use font_core::license::LicenseSource;
use font_core::model::{FaceId, LanguagePref, LicenseVerdict, TagColorKey};
use font_core::raster::{DEFAULT_CJK_PREVIEW_TEXT, DEFAULT_LATIN_PREVIEW_TEXT};
use gpui_kit::base::FocusTrapElement;
use gpui_kit::component::input::InputState;
use gpui_kit::component::label::Label;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::i18n::{
    StrKey, fmt_detail_active_style, fmt_detail_conflicts_banner, fmt_detail_face_chars,
    fmt_detail_faces_heading, fmt_detail_glyphs_heading, fmt_detail_opentype_heading,
    fmt_error_banner, license_verdict_label, tr,
};
use crate::overlays::{dialog_action, opaque_panel};
use crate::preview_cache::{PreviewLookup, PreviewRequest, ink_channels_from_tint};
use crate::shell::AppShell;
use crate::theme::{
    self, RADIUS_CARD, RADIUS_CONTROL, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XS, TypeScale, UiTheme,
};
use crate::views::collections::{render_note_editor_row, render_rating_stars};
use crate::views::{render_license_chip, render_preview_slot};

/// Fixed waterfall Specimen sizes rendered inside the Detail Panel.
pub const WATERFALL_SIZES: [f32; 5] = [14.0, 20.0, 28.0, 40.0, 56.0];
/// Columns per virtualized row in the on-demand glyph grid.
pub const GLYPHS_PER_ROW: usize = 6;

/// Outcome of applying an asynchronous `get_family_detail` response against [`DetailLoadCoordinator`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DetailApplyOutcome {
    StaleDiscarded,
    Applied { note_to_sync: Option<String> },
    Failed(String),
}

/// Pure, generation-guarded state machine for asynchronous Detail Panel queries.
///
/// Monotonically increments `generation` on every open, refresh, or close so out-of-order
/// background results for stale or cancelled queries never overwrite newer UI state.
#[derive(Debug, Clone, Default)]
pub struct DetailLoadCoordinator {
    pub open_family: Option<String>,
    pub detail: Option<FamilyDetail>,
    // Retain Face identity and the draft for a partial move, never its controls.
    pub moved_file: bool,
    pub loading: bool,
    pub generation: u64,
    pub selected_face_idx: usize,
}

impl DetailLoadCoordinator {
    pub fn is_open(&self) -> bool {
        self.open_family.is_some() || self.detail.is_some()
    }

    /// Start opening (or re-opening) `family`, returning `(request_generation, switching_family)`.
    pub fn begin_open(&mut self, family: &str) -> (u64, bool) {
        let switching_family = self
            .open_family
            .as_deref()
            .is_none_or(|cur| !cur.eq_ignore_ascii_case(family));
        self.generation = self.generation.wrapping_add(1);
        self.open_family = Some(family.to_owned());
        self.loading = true;
        if switching_family {
            self.moved_file = false;
            self.detail = None;
            self.selected_face_idx = 0;
        }
        (self.generation, switching_family)
    }

    /// The next catalog decides whether to refresh or dismiss this preview.
    pub fn invalidate_load(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    /// Cancel any in-flight load and close the preview.
    pub fn close(&mut self) {
        self.invalidate_load();
        self.open_family = None;
        self.moved_file = false;
        self.detail = None;
        self.loading = false;
    }

    /// Apply an arriving `open_detail_for_family` result if and only if `req_gen == self.generation`.
    pub fn apply_open_result(
        &mut self,
        req_gen: u64,
        res: Result<FamilyDetail, String>,
    ) -> DetailApplyOutcome {
        if req_gen != self.generation {
            return DetailApplyOutcome::StaleDiscarded;
        }
        self.loading = false;
        match res {
            Ok(detail) => {
                // A catalog refresh can supersede the initial request before
                // the first detail arrives. Initialize the editor once, then
                // leave the user's draft alone on subsequent refreshes.
                let note_to_sync = self
                    .detail
                    .is_none()
                    .then(|| detail.curation.note.clone().unwrap_or_default());
                // A rescan can insert another weight ahead of the selected Face.
                let position = |id: &FaceId| detail.faces.iter().position(|face| &face.id == id);
                self.selected_face_idx = self
                    .detail
                    .as_ref()
                    .and_then(|old| old.faces.get(self.selected_face_idx))
                    .and_then(|face| position(&face.id))
                    .or_else(|| detail.sample_face_id().and_then(position))
                    .unwrap_or(0);
                self.moved_file = false;
                self.open_family = Some(detail.family.clone());
                self.detail = Some(detail);
                DetailApplyOutcome::Applied { note_to_sync }
            }
            // The shell must still see the open session to release its shortcuts and focus.
            Err(err) => DetailApplyOutcome::Failed(err),
        }
    }
}

/// UI state shared by the loading and loaded preview.
pub struct DetailPanelState {
    pub load: DetailLoadCoordinator,
    pub session: u64,
    pub focus: FocusHandle,
    scroll: ScrollHandle,
    actions_focus: FocusHandle,
    note_focus: FocusHandle,
    pub faces_expanded: bool,
    pub glyphs_expanded: bool,
    pub note_input: Entity<InputState>,
    pub exporting: bool,
    pub notice: Option<String>,
    pub error: Option<String>,
}

impl Deref for DetailPanelState {
    type Target = DetailLoadCoordinator;

    fn deref(&self) -> &Self::Target {
        &self.load
    }
}

impl DerefMut for DetailPanelState {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.load
    }
}

impl DetailPanelState {
    pub fn new(lang: LanguagePref, window: &mut Window, cx: &mut Context<AppShell>) -> Self {
        let note_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr(lang, StrKey::DetailNotePlaceholder))
        });
        // Session activation and catalog refreshes can remove a focused control.
        // Restore focus only when its surviving ancestor belongs to this preview.
        cx.on_focus_lost(window, |shell, window, cx| {
            if let Some(target) = window.focus_lost_restore_target(cx)
                && shell.detail_state.focus.contains(&target, window)
            {
                window.focus(&target, cx);
                // Focus changes in this listener do not schedule a repaint.
                window.defer(cx, |window, _| window.refresh());
            }
        })
        .detach();
        // The editable row and the action strip are at opposite ends of the
        // scroll area. Keep them in view when Tab wraps past the pinned header.
        let actions_focus = cx.focus_handle();
        let note_focus = cx.focus_handle();
        cx.on_focus_in(&actions_focus, window, |shell, window, cx| {
            if window.last_input_was_keyboard() {
                shell.detail_state.scroll.set_offset(Point::default());
                cx.notify();
            }
        })
        .detach();
        cx.on_focus_in(&note_focus, window, |shell, window, cx| {
            if window.last_input_was_keyboard() {
                shell.detail_state.scroll.scroll_to_bottom();
                cx.notify();
            }
        })
        .detach();
        Self {
            load: DetailLoadCoordinator::default(),
            session: 0,
            actions_focus,
            note_focus,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            faces_expanded: true,
            glyphs_expanded: true,
            note_input,
            exporting: false,
            notice: None,
            error: None,
        }
    }

    pub fn update_placeholder(
        &self,
        lang: LanguagePref,
        window: &mut Window,
        cx: &mut Context<AppShell>,
    ) {
        self.note_input.update(cx, |input, cx| {
            input.set_placeholder(tr(lang, StrKey::DetailNotePlaceholder), window, cx)
        });
    }

    pub fn active_face_id(&self, detail: &FamilyDetail) -> FaceId {
        if let Some(face) = detail.faces.get(self.selected_face_idx) {
            return face.id.clone();
        }
        detail
            .sample_face_id()
            .cloned()
            .or_else(|| detail.faces.first().map(|f| f.id.clone()))
            .unwrap_or_else(|| FaceId {
                path: PathBuf::new(),
                index: 0,
            })
    }
}

/// Open (or refresh) the preview for `family` asynchronously off the UI thread.
pub fn open_detail_for_family(
    shell: &mut AppShell,
    family: &str,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) {
    load_detail(shell, family, cx);
    if shell.detail_state.is_open() {
        window.focus(&shell.detail_state.focus, cx);
    }
}

/// Reload the open Family without taking focus from an editor or higher overlay.
pub fn refresh_open_detail(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    if let Some(family) = shell.detail_state.open_family.clone() {
        load_detail(shell, &family, cx);
    }
}

fn load_detail(shell: &mut AppShell, family: &str, cx: &mut Context<AppShell>) {
    let Some(svc) = shell.service_arc() else {
        return;
    };
    let (req_gen, switching_family) = shell.detail_state.begin_open(family);
    if switching_family {
        shell.detail_state.session = req_gen;
        shell.detail_state.scroll = ScrollHandle::new();
        shell.detail_state.notice = None;
        shell.detail_state.error = None;
    }
    cx.notify();
    // A still-visible card may have lost its last Face in a just-moved TTC.
    // The pending catalog will resume or dismiss this preview.
    if let Some(trash) = &shell.pending_trash {
        shell.detail_state.moved_file = trash.moved_families.contains(family);
        return;
    }
    let target_family = family.to_owned();
    cx.spawn(async move |this, cx| {
        let res = cx
            .background_executor()
            .spawn(async move {
                svc.get_family_detail(&target_family, true)
                    .map_err(|e| e.to_string())
            })
            .await;

        let _ = this.update_in(cx, |shell, window, cx| {
            match shell.detail_state.apply_open_result(req_gen, res) {
                DetailApplyOutcome::StaleDiscarded => {}
                DetailApplyOutcome::Applied { note_to_sync } => {
                    if let Some(note_val) = note_to_sync {
                        shell
                            .detail_state
                            .note_input
                            .update(cx, |input, cx| input.set_value(note_val, window, cx));
                    }
                    cx.notify();
                }
                DetailApplyOutcome::Failed(err) => {
                    shell.dismiss_unavailable_preview(Some(err), window, cx);
                }
            }
        });
    })
    .detach();
}

/// Trigger background Family export via native `rfd` dialog (`.zip` archive or target folder).
pub fn trigger_export_family_dialog(
    shell: &mut AppShell,
    family: String,
    as_zip: bool,
    cx: &mut Context<AppShell>,
) {
    // Keyboard regression tests must never open an OS picker, even if the
    // tab order changes and Enter lands on Export instead of a Face.
    if cx.is_test() || shell.detail_state.exporting {
        return;
    }
    let Some(svc) = shell.service_arc() else {
        return;
    };
    let owner = shell.feedback_owner();
    shell.detail_state.exporting = true;
    cx.notify();

    let lang = shell.language();
    let zip_title = crate::i18n::pick(lang, "导出字族为 ZIP 压缩包", "Export Family as ZIP");
    let zip_filter = crate::i18n::pick(lang, "ZIP 压缩包", "ZIP archive");
    let dir_title = crate::i18n::pick(
        lang,
        "选择导出字族的目标文件夹",
        "Select destination folder for Family export",
    );
    let default_zip_name = format!("{}.zip", sanitize_export_stem(&family));
    cx.spawn(async move |this, cx| {
        let picked = cx
            .background_executor()
            .spawn(async move {
                if as_zip {
                    rfd::FileDialog::new()
                        .set_title(zip_title)
                        .set_file_name(&default_zip_name)
                        .add_filter(zip_filter, &["zip"])
                        .save_file()
                } else {
                    rfd::FileDialog::new().set_title(dir_title).pick_folder()
                }
            })
            .await;

        let Some(dest) = picked else {
            let _ = this.update(cx, |shell, cx| {
                shell.detail_state.exporting = false;
                cx.notify();
            });
            return;
        };

        let fam_for_task = family.clone();
        let export_res = cx
            .background_executor()
            .spawn(async move { svc.export_family(&fam_for_task, &dest) })
            .await;

        let _ = this.update(cx, |shell, cx| {
            shell.detail_state.exporting = false;
            match export_res {
                Ok(res) => {
                    let msg = match shell.language() {
                        LanguagePref::ZhCn => {
                            let kind = if res.is_zip { "ZIP" } else { "目录" };
                            let lic_note = if res.exported_license_files.is_empty() {
                                String::new()
                            } else {
                                format!("，附带 {} 份协议文件", res.exported_license_files.len())
                            };
                            format!(
                                "已导出字族「{family}」到 {kind}（{} 个字体文件{lic_note}）",
                                res.exported_font_files.len()
                            )
                        }
                        LanguagePref::En => {
                            let kind = if res.is_zip { "ZIP" } else { "folder" };
                            let lic_note = if res.exported_license_files.is_empty() {
                                String::new()
                            } else {
                                format!(", {} license file(s)", res.exported_license_files.len())
                            };
                            format!(
                                "Exported \"{family}\" to {kind} ({} font file(s){lic_note})",
                                res.exported_font_files.len()
                            )
                        }
                    };
                    shell.report_feedback(owner, Some(msg), None);
                }
                Err(err) => shell.report_feedback(owner, None, Some(err.to_string())),
            }
            cx.notify();
        });
    })
    .detach();
}

fn sanitize_export_stem(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            _ => c,
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        "font-family".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn license_source_label(lang: LanguagePref, source: LicenseSource) -> &'static str {
    let key = match source {
        LicenseSource::ManualOverride => StrKey::LicenseSourceManual,
        LicenseSource::SiblingFile => StrKey::LicenseSourceSibling,
        LicenseSource::EmbeddedMetadata => StrKey::LicenseSourceEmbedded,
        LicenseSource::Conflict => StrKey::LicenseSourceConflict,
        LicenseSource::None => StrKey::LicenseSourceNone,
    };
    tr(lang, key)
}

fn format_file_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

/// Keep one fixed header and the same footprint through loading and display.
pub fn render_detail_modal(
    shell: &mut AppShell,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) -> Option<AnyElement> {
    let family = shell.detail_state.open_family.clone()?;
    let t = cx.global::<UiTheme>().tokens;
    let viewport = window.viewport_size();
    let width = (f32::from(viewport.width) - 2.0 * theme::SPACE_XL).min(theme::PREVIEW_MAX_WIDTH);
    let height =
        (f32::from(viewport.height) - 2.0 * theme::SPACE_XL).min(theme::PREVIEW_MAX_HEIGHT);
    let detail = shell
        .detail_state
        .detail
        .as_ref()
        .filter(|_| !shell.detail_state.moved_file)
        .cloned();
    let title = render_title(
        family.clone(),
        detail.as_ref().and_then(|d| d.localized_family.clone()),
        shell.language(),
        cx,
    );
    let body = if let Some(detail) = detail {
        render_detail_body(shell, &detail, width, window, cx)
    } else {
        v_flex()
            .flex_1()
            .items_center()
            .justify_center()
            .type_body()
            .text_color(t.muted.color())
            .child(tr(shell.language(), StrKey::DetailLoading))
            .into_any_element()
    };
    let error = shell.last_error();
    let notice = shell.last_notice();
    let role = if error.is_some() {
        Role::Alert
    } else {
        Role::Status
    };
    let panel = opaque_panel("family-preview", t)
        .occlude()
        .role(Role::Dialog)
        .aria_label(family)
        .flex()
        .flex_col()
        .w(px(width))
        .h(px(height))
        .overflow_hidden()
        .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
            let state = &this.detail_state;
            if state.note_input.focus_handle(cx).is_focused(window) {
                return;
            }
            let page = state.scroll.bounds().size.height;
            let y = state.scroll.offset().y;
            let bottom = -state.scroll.max_offset().y;
            let target = match event.keystroke.key.as_str() {
                "home" => px(0.),
                "end" => bottom,
                "pageup" => y + page,
                "pagedown" => y - page,
                "up" => y + px(theme::SPACE_XL),
                "down" => y - px(theme::SPACE_XL),
                _ => return,
            };
            state
                .scroll
                .set_offset(point(px(0.), target.clamp(bottom, px(0.))));
            cx.stop_propagation();
            cx.notify();
        }))
        .child(title)
        .when(error.is_some() || notice.is_some(), |panel| {
            // Keep failures in sight even when the specimen is scrolled to
            // the note editor. A long path cannot push the body off screen.
            panel.child(
                v_flex()
                    .id("preview-feedback")
                    .font_features(theme::tnum_features())
                    .role(role)
                    .flex_shrink_0()
                    .max_h(px(height / 4.))
                    .overflow_y_scroll()
                    .px(px(SPACE_LG))
                    .pb(px(SPACE_SM))
                    .when_some(error, |el, err| {
                        el.child(
                            Label::new(fmt_error_banner(shell.language(), err))
                                .flex_shrink_0()
                                .type_meta()
                                .text_color(t.danger.color()),
                        )
                    })
                    .when_some(notice, |el, msg| {
                        el.child(
                            Label::new(msg.to_owned())
                                .flex_shrink_0()
                                .type_meta()
                                .text_color(t.accent_text.color()),
                        )
                    }),
            )
        })
        .child(div().h(px(1.)).flex_shrink_0().bg(t.divider.color()))
        .child(body)
        .test_support()
        .tab_group()
        .focus_trap("preview-scope", &shell.detail_state.focus);
    Some(
        div()
            .id("preview-backdrop")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .occlude()
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        window.paint_quad(fill(bounds, theme::dimming_mask(t.mode).color()));
                    },
                )
                .absolute()
                .inset_0(),
            )
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.close_detail_panel(window, cx);
            }))
            .child(panel)
            .into_any_element(),
    )
}

fn render_detail_body(
    shell: &mut AppShell,
    detail: &FamilyDetail,
    width: f32,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let selected_face_idx = shell.detail_state.selected_face_idx;
    let faces_expanded = shell.detail_state.faces_expanded;
    let glyphs_expanded = shell.detail_state.glyphs_expanded;
    let note_input = shell.detail_state.note_input.clone();
    let exporting = shell.detail_state.exporting;
    let all_tags = shell.all_tags().to_vec();
    let in_compare = shell.is_in_compare(&detail.family);
    let preview_text = resolve_detail_preview_text(shell, detail);
    let lang = shell.language();

    let t = cx.global::<UiTheme>().tokens;
    let dpi = window.scale_factor();
    let ink_channels = ink_channels_from_tint(t.ink);
    let max_preview_w =
        (width - 2.0 * SPACE_LG - SPACE_SM - theme::PREVIEW_SIZE_LABEL_WIDTH - 2.0).max(1.0) as u32;

    // Pre-fetch waterfall previews from PreviewCache (needs &mut shell).
    let active_face_id = shell.detail_state.active_face_id(detail);
    let mut waterfall_rows = Vec::with_capacity(WATERFALL_SIZES.len());
    for size_px in WATERFALL_SIZES {
        let slot_height = (size_px * 1.45 + 10.0).clamp(28.0, 96.0);
        let lookup = shell.preview_cache_mut().request_or_get(PreviewRequest {
            face_id: active_face_id.clone(),
            text: preview_text.clone(),
            size_px,
            dpi_scale: dpi,
            ink_channels,
            max_width_px: max_preview_w,
            max_lines: 2,
        });
        waterfall_rows.push((size_px, slot_height, lookup));
    }

    let mut body = v_flex()
        .flex_shrink_0()
        .child(
            div()
                .id("preview-actions")
                .track_focus(&shell.detail_state.actions_focus)
                .child(render_actions(detail, in_compare, exporting, lang, cx)),
        )
        .px(px(SPACE_LG))
        .py(px(SPACE_MD))
        .gap(px(SPACE_LG));

    if !detail.duplicate_conflicts.is_empty() {
        body = body.child(render_duplicate_conflict_banner(detail, lang, cx));
    }

    body = body
        .child(render_waterfall_section(
            detail,
            selected_face_idx,
            waterfall_rows,
            lang,
            cx,
        ))
        .child(div().h(px(1.)).bg(t.divider.color()))
        .child(render_metadata_section(detail, selected_face_idx, lang, cx))
        .child(div().h(px(1.)).bg(t.divider.color()))
        .child(render_license_section(
            detail,
            selected_face_idx,
            lang,
            window,
            cx,
        ))
        .child(div().h(px(1.)).bg(t.divider.color()))
        .child(render_faces_section(
            detail,
            selected_face_idx,
            faces_expanded,
            lang,
            window,
            cx,
        ))
        .child(div().h(px(1.)).bg(t.divider.color()))
        .child(render_glyph_grid_section(
            detail,
            glyphs_expanded,
            lang,
            window,
            cx,
        ))
        .child(div().h(px(1.)).bg(t.divider.color()))
        .child(render_curation_section(
            detail,
            &all_tags,
            &note_input,
            &shell.detail_state.note_focus,
            lang,
            window,
            cx,
        ));

    div()
        .id("detail-panel-scroll")
        .track_scroll(&shell.detail_state.scroll)
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .child(body)
        .into_any_element()
}

fn resolve_detail_preview_text(shell: &AppShell, detail: &FamilyDetail) -> String {
    let custom = shell.raw_preview_text().trim();
    if !custom.is_empty() && custom != crate::shell::STOCK_MIXED_PREVIEW_TEXT {
        return custom.to_owned();
    }
    if detail.localized_family.is_some() || detail.cjk_chars > 0 {
        DEFAULT_CJK_PREVIEW_TEXT.to_owned()
    } else {
        DEFAULT_LATIN_PREVIEW_TEXT.to_owned()
    }
}

fn render_title(
    family: String,
    localized: Option<String>,
    lang: LanguagePref,
    cx: &mut Context<AppShell>,
) -> impl IntoElement + use<> {
    let t = cx.global::<UiTheme>().tokens.opaque();
    let hover = t.hover.color();
    let ctx_family = family.clone();
    h_flex()
        .id("detail-panel-header")
        .test_support()
        .flex_shrink_0()
        .px(px(SPACE_LG))
        .py(px(SPACE_MD))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                if !this.detail_state.moved_file {
                    this.open_family_context_menu(ctx_family.clone(), ev.position, window, cx);
                }
            }),
        )
        .items_center()
        .justify_between()
        .gap(px(SPACE_SM))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    div()
                        .w_full()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .type_title()
                        .text_color(t.ink.color())
                        .child(family),
                )
                .when_some(localized, |el, loc| {
                    el.child(
                        div()
                            .w_full()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .type_meta()
                            .text_color(t.muted.color())
                            .child(loc),
                    )
                }),
        )
        .child(
            dialog_action("detail-close-btn", t)
                .aria_label(tr(lang, StrKey::DetailClose))
                .test_support()
                .w(px(26.))
                .h(px(26.))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .rounded(px(RADIUS_CONTROL))
                .type_body()
                .text_color(t.muted.color())
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.close_detail_panel(window, cx);
                }))
                .child("×"),
        )
}

fn render_actions(
    detail: &FamilyDetail,
    in_compare: bool,
    exporting: bool,
    lang: LanguagePref,
    cx: &mut Context<AppShell>,
) -> impl IntoElement + use<> {
    let t = cx.global::<UiTheme>().tokens;
    let hover = t.hover.color();
    let star_fg = t.tag_tint(TagColorKey::Amber).fg.color();
    let fav_family = detail.family.clone();
    let fav_on = detail.curation.favorite;
    let cmp_family = detail.family.clone();
    let mut actions = h_flex()
        .flex_wrap()
        .gap(px(SPACE_XS))
        .items_center()
        .child(
            dialog_action("detail-fav-btn", t)
                .test_support()
                .px(px(SPACE_SM))
                .py(px(2.))
                .rounded(px(RADIUS_CONTROL))
                .bg(t.tile_bg.color())
                .border_1()
                .border_color(t.border.color())
                .type_meta()
                .text_color(if fav_on { star_fg } else { t.muted.color() })
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.toggle_family_favorite(fav_family.clone(), cx);
                }))
                .child(if fav_on {
                    tr(lang, StrKey::DetailFavActive)
                } else {
                    tr(lang, StrKey::DetailFavAdd)
                }),
        )
        .child(render_rating_stars(
            &detail.family,
            detail.curation.rating,
            cx,
        ));

    if detail.is_system() {
        actions = actions.child(
            div()
                .px(px(SPACE_SM))
                .py(px(2.))
                .rounded(px(RADIUS_CONTROL))
                .bg(t.tile_bg.color())
                .border_1()
                .border_color(t.border.color())
                .type_meta()
                .text_color(t.muted.color())
                .cursor_not_allowed()
                .child(tr(lang, StrKey::BadgeOsLocked)),
        );
    } else {
        let active = detail.is_active();
        let act_family = detail.family.clone();
        actions = actions.child(
            dialog_action("detail-act-toggle", t)
                .test_support()
                .px(px(SPACE_SM))
                .py(px(2.))
                .rounded(px(RADIUS_CONTROL))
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
                    this.toggle_family_activation(
                        act_family.clone(),
                        active,
                        ActivationMode::Persistent,
                        cx,
                    );
                }))
                .child(if active {
                    tr(lang, StrKey::BadgeActive)
                } else {
                    tr(lang, StrKey::BadgeActivate)
                }),
        );
        if !active {
            let sess_family = detail.family.clone();
            actions = actions.child(
                dialog_action("detail-session-toggle", t)
                    .test_support()
                    .px(px(SPACE_SM))
                    .py(px(2.))
                    .rounded(px(RADIUS_CONTROL))
                    .bg(t.tile_bg.color())
                    .border_1()
                    .border_color(t.border.color())
                    .type_meta()
                    .text_color(t.muted.color())
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.toggle_family_activation(
                            sess_family.clone(),
                            false,
                            ActivationMode::Session,
                            cx,
                        );
                    }))
                    .child(tr(lang, StrKey::BadgeSession)),
            );
        }
    }

    let export_action = |id: &'static str, label, as_zip| {
        let family = detail.family.clone();
        dialog_action(id, t)
            .test_support()
            .tab_stop(!exporting)
            .px(px(SPACE_SM))
            .py(px(SPACE_XS / 2.))
            .rounded(px(RADIUS_CONTROL))
            .bg(t.tile_bg.color())
            .border_1()
            .border_color(t.border.color())
            .type_meta()
            .text_color(if exporting {
                t.muted.color()
            } else {
                t.ink.color()
            })
            .when(!exporting, |el| {
                el.cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        trigger_export_family_dialog(this, family.clone(), as_zip, cx);
                    }))
            })
            .child(tr(lang, label))
    };
    actions
        .child(
            dialog_action("detail-compare-toggle", t)
                .test_support()
                .px(px(SPACE_SM))
                .py(px(2.))
                .rounded(px(RADIUS_CONTROL))
                .bg(if in_compare {
                    t.selection.color()
                } else {
                    t.tile_bg.color()
                })
                .border_1()
                .border_color(if in_compare {
                    t.accent.color()
                } else {
                    t.border.color()
                })
                .type_meta()
                .text_color(if in_compare {
                    t.accent_text.color()
                } else {
                    t.ink.color()
                })
                .cursor_pointer()
                .when(!in_compare, |el| el.hover(move |s| s.bg(hover)))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.toggle_compare_family(cmp_family.clone(), cx);
                }))
                .child(if in_compare {
                    tr(lang, StrKey::DetailCompareAdded)
                } else {
                    tr(lang, StrKey::DetailCompareAdd)
                }),
        )
        .child(export_action(
            "detail-export-zip",
            if exporting {
                StrKey::DetailExporting
            } else {
                StrKey::DetailExportZip
            },
            true,
        ))
        .child(export_action(
            "detail-export-dir",
            StrKey::DetailExportDir,
            false,
        ))
}

fn render_duplicate_conflict_banner(
    detail: &FamilyDetail,
    lang: LanguagePref,
    cx: &App,
) -> impl IntoElement {
    let t = cx.global::<UiTheme>().tokens.opaque();
    let danger = t.danger_badge();

    let mut banner = v_flex()
        .id("detail-conflicts")
        .test_support()
        .p(px(SPACE_MD))
        .gap(px(SPACE_XS))
        .rounded(px(RADIUS_CARD))
        .bg(danger.bg.color())
        .border_1()
        .border_color(danger.border.color())
        .shadow_none()
        .child(
            div()
                .type_body()
                .font_weight(FontWeight::SEMIBOLD)
                .font_features(theme::tnum_features())
                .text_color(danger.fg.color())
                .child(fmt_detail_conflicts_banner(
                    lang,
                    detail.duplicate_conflicts.len(),
                )),
        );

    for conflict in &detail.duplicate_conflicts {
        banner = banner.child(
            div()
                .type_meta()
                .text_color(danger.fg.color())
                .child(conflict.summary.clone()),
        );
        for p in &conflict.paths {
            banner = banner.child(
                div()
                    .w_full()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .type_code()
                    .text_color(t.muted.color())
                    .child(p.display().to_string()),
            );
        }
    }

    banner
}

fn render_waterfall_section(
    detail: &FamilyDetail,
    selected_face_idx: usize,
    rows: Vec<(f32, f32, PreviewLookup)>,
    lang: LanguagePref,
    cx: &App,
) -> impl IntoElement {
    let t = cx.global::<UiTheme>().tokens;
    let tnum = theme::tnum_features();
    let active_style = detail
        .faces
        .get(selected_face_idx)
        .map(|f| f.style.as_str())
        .unwrap_or("Regular");

    let mut section = v_flex().gap(px(SPACE_SM)).child(
        h_flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .type_meta()
                    .text_color(t.muted.color())
                    .child(tr(lang, StrKey::DetailWaterfall)),
            )
            .child(
                div()
                    .type_meta()
                    .text_color(t.muted.color())
                    .child(fmt_detail_active_style(lang, active_style)),
            ),
    );

    for (size_px, slot_height, lookup) in rows {
        section = section.child(
            h_flex()
                .gap(px(SPACE_SM))
                .items_center()
                .child(
                    div()
                        .w(px(theme::PREVIEW_SIZE_LABEL_WIDTH))
                        .flex_shrink_0()
                        .type_meta()
                        .font_features(tnum.clone())
                        .text_color(t.muted.color())
                        .child(format!("{} px", size_px.round() as u32)),
                )
                .child(
                    div()
                        .id(("specimen-line", size_px as usize))
                        .test_support()
                        .flex_1()
                        .min_w_0()
                        .child(render_preview_slot(lookup, slot_height, lang, cx)),
                ),
        );
    }

    section
}

fn render_metadata_section(
    detail: &FamilyDetail,
    selected_face_idx: usize,
    lang: LanguagePref,
    cx: &App,
) -> impl IntoElement {
    let t = cx.global::<UiTheme>().tokens;
    let tnum = theme::tnum_features();
    let formats_text = detail
        .formats
        .iter()
        .map(|f| f.label())
        .collect::<Vec<_>>()
        .join(" / ");
    let scripts_text = if detail.scripts.is_empty() {
        "—".to_owned()
    } else {
        detail.scripts.join(" · ")
    };

    let active_face = detail
        .faces
        .get(selected_face_idx)
        .or_else(|| detail.faces.first());

    let mut meta = v_flex()
        .gap(px(SPACE_SM))
        .child(
            div()
                .type_meta()
                .text_color(t.muted.color())
                .child(tr(lang, StrKey::DetailMetadata)),
        )
        .child(
            h_flex()
                .gap(px(SPACE_MD))
                .flex_wrap()
                .child(metric_pill(
                    tr(lang, StrKey::DetailTotalChars),
                    &detail.total_chars.to_string(),
                    t,
                    tnum.clone(),
                ))
                .child(metric_pill(
                    tr(lang, StrKey::DetailCjkChars),
                    &detail.cjk_chars.to_string(),
                    t,
                    tnum.clone(),
                ))
                .child(metric_pill(
                    tr(lang, StrKey::DetailFacesMetric),
                    &format!("{}/{}", detail.active_face_count, detail.face_count),
                    t,
                    tnum.clone(),
                )),
        )
        .child(kv_row(
            tr(lang, StrKey::DetailFormat),
            &formats_text,
            false,
            t,
        ))
        .child(kv_row(
            tr(lang, StrKey::DetailVariable),
            if detail.has_variable {
                tr(lang, StrKey::CommonYes)
            } else {
                tr(lang, StrKey::CommonNo)
            },
            false,
            t,
        ))
        .child(kv_row(
            tr(lang, StrKey::DetailScripts),
            &scripts_text,
            false,
            t,
        ));

    if let Some(face) = active_face {
        if let Some(ref ver) = face.version {
            meta = meta.child(kv_row(tr(lang, StrKey::DetailVersion), ver, true, t));
        }
        if let Some(ref designer) = face.designer {
            meta = meta.child(kv_row(tr(lang, StrKey::DetailDesigner), designer, false, t));
        }
        if let Some(ref mfg) = face.manufacturer {
            meta = meta.child(kv_row(tr(lang, StrKey::DetailManufacturer), mfg, false, t));
        }
    }

    // OpenType features
    let mut feat_row = h_flex().gap(px(4.)).flex_wrap().items_center();
    if detail.opentype_features.is_empty() {
        feat_row = feat_row.child(
            div()
                .type_meta()
                .text_color(t.muted.color())
                .child(tr(lang, StrKey::CommonNone)),
        );
    } else {
        for tag in &detail.opentype_features {
            feat_row = feat_row.child(
                div()
                    .px(px(SPACE_XS))
                    .py(px(1.))
                    .rounded(px(4.))
                    .bg(t.tile_bg.color())
                    .border_1()
                    .border_color(t.border.color())
                    .type_code()
                    .text_color(t.ink.color())
                    .child(tag.clone()),
            );
        }
    }
    meta = meta.child(
        v_flex()
            .gap(px(SPACE_XS))
            .child(
                div()
                    .type_meta()
                    .font_features(tnum)
                    .text_color(t.muted.color())
                    .child(fmt_detail_opentype_heading(
                        lang,
                        detail.opentype_features_total,
                    )),
            )
            .child(feat_row),
    );

    // Unique file paths
    let mut paths_box = v_flex().gap(px(2.)).child(
        div()
            .type_meta()
            .text_color(t.muted.color())
            .child(tr(lang, StrKey::DetailFilePaths)),
    );
    let mut seen_paths = Vec::new();
    for face in &detail.faces {
        let p = face.id.path.display().to_string();
        if !seen_paths.contains(&p) {
            seen_paths.push(p.clone());
            paths_box = paths_box.child(
                div()
                    .w_full()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .type_code()
                    .text_color(t.muted.color())
                    .child(p),
            );
        }
    }

    meta.child(paths_box)
}

fn metric_pill(label: &str, value: &str, t: theme::Tokens, tnum: FontFeatures) -> Div {
    v_flex()
        .px(px(SPACE_SM))
        .py(px(SPACE_XS))
        .rounded(px(RADIUS_CONTROL))
        .bg(t.tile_bg.color())
        .border_1()
        .border_color(t.border.color())
        .child(
            div()
                .type_meta()
                .text_color(t.muted.color())
                .child(label.to_owned()),
        )
        .child(
            div()
                .type_body()
                .font_weight(FontWeight::SEMIBOLD)
                .font_features(tnum)
                .text_color(t.ink.color())
                .child(value.to_owned()),
        )
}

fn kv_row(label: &str, value: &str, mono: bool, t: theme::Tokens) -> Div {
    let val_el = if mono {
        div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .type_code()
            .text_color(t.ink.color())
            .child(value.to_owned())
    } else {
        div()
            .flex_1()
            .min_w_0()
            .type_meta()
            .text_color(t.ink.color())
            .child(value.to_owned())
    };
    h_flex()
        .gap(px(SPACE_SM))
        .items_baseline()
        .child(
            div()
                .w(px(64.))
                .flex_shrink_0()
                .type_meta()
                .text_color(t.muted.color())
                .child(label.to_owned()),
        )
        .child(val_el)
}

/// Reveal a keyboard-focused action inside the long preview, including individual
/// rows in Families too large to fit on one page. The keyed subscription expires
/// with its row; mouse clicks and subsequent manual scrolling never snap back.
fn scrollable_action(
    id: impl Into<ElementId>,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) -> Stateful<Div> {
    let id = id.into();
    let shell = cx.weak_entity();
    let state = window.use_keyed_state(id.clone(), cx, |window, cx| {
        let focus = cx.focus_handle().tab_stop(true);
        let row = ScrollHandle::new();
        let tracked = row.clone();
        let subscription = cx.on_focus_in(&focus, window, move |_, window, cx| {
            if !window.last_input_was_keyboard() {
                return;
            }
            let Ok(scroll) = shell.read_with(cx, |shell, _| shell.detail_state.scroll.clone())
            else {
                return;
            };
            let viewport = scroll.bounds();
            let bounds = tracked.bounds();
            let dy = if bounds.top() < viewport.top() {
                viewport.top() - bounds.top()
            } else if bounds.bottom() > viewport.bottom() {
                viewport.bottom() - bounds.bottom()
            } else {
                return;
            };
            scroll.set_offset(scroll.offset() + point(px(0.), dy));
            cx.notify();
        });
        (focus, row, subscription)
    });
    let (focus, row, _) = state.read(cx);
    dialog_action(id, cx.global::<UiTheme>().tokens)
        .track_focus(focus)
        .track_scroll(row)
}

fn render_license_section(
    detail: &FamilyDetail,
    selected_face_idx: usize,
    lang: LanguagePref,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) -> impl IntoElement {
    let t = cx.global::<UiTheme>().tokens;
    let hover = t.hover.color();
    let is_manual = detail.license_source == LicenseSource::ManualOverride;
    let active_face = detail
        .faces
        .get(selected_face_idx)
        .or_else(|| detail.faces.first());

    let mut overrides = h_flex().gap(px(4.)).flex_wrap().items_center();
    let options: [(Option<LicenseVerdict>, &str); 5] = [
        (None, tr(lang, StrKey::LicenseAuto)),
        (
            Some(LicenseVerdict::FreeCommercial),
            license_verdict_label(lang, LicenseVerdict::FreeCommercial),
        ),
        (
            Some(LicenseVerdict::FreePersonal),
            license_verdict_label(lang, LicenseVerdict::FreePersonal),
        ),
        (
            Some(LicenseVerdict::Paid),
            license_verdict_label(lang, LicenseVerdict::Paid),
        ),
        (
            Some(LicenseVerdict::Unknown),
            license_verdict_label(lang, LicenseVerdict::Unknown),
        ),
    ];
    for (ix, (verdict_opt, label)) in options.into_iter().enumerate() {
        let selected = match verdict_opt {
            None => !is_manual,
            Some(v) => is_manual && detail.license_verdict == v,
        };
        let fam = detail.family.clone();
        overrides = overrides.child(
            scrollable_action(("detail-lic-override", ix), window, cx)
                .px(px(SPACE_SM))
                .py(px(2.))
                .rounded(px(RADIUS_CONTROL))
                .bg(if selected {
                    t.selection.color()
                } else {
                    t.tile_bg.color()
                })
                .border_1()
                .border_color(if selected {
                    t.accent.color()
                } else {
                    t.border.color()
                })
                .type_meta()
                .text_color(if selected {
                    t.accent_text.color()
                } else {
                    t.ink.color()
                })
                .cursor_pointer()
                .when(!selected, |el| el.hover(move |s| s.bg(hover)))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.set_family_license_override(fam.clone(), verdict_opt, cx);
                }))
                .child(label),
        );
    }

    let mut section = v_flex()
        .gap(px(SPACE_SM))
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .gap(px(SPACE_SM))
                .child(
                    div()
                        .type_meta()
                        .text_color(t.muted.color())
                        .child(tr(lang, StrKey::DetailCommercialLicense)),
                )
                .child(render_license_chip(detail.license_verdict, lang, t)),
        )
        .child(kv_row(
            tr(lang, StrKey::DetailLicenseSource),
            license_source_label(lang, detail.license_source),
            false,
            t,
        ))
        .child(
            div()
                .type_meta()
                .text_color(t.ink.color())
                .child(detail.license_evidence.clone()),
        );

    if let Some(face) = active_face {
        if let Some(ref cp) = face.copyright {
            section = section.child(kv_row(tr(lang, StrKey::DetailCopyright), cp, false, t));
        }
        if let Some(ref url) = face.license_url {
            section = section.child(kv_row(tr(lang, StrKey::DetailLicenseUrl), url, true, t));
        }
    }

    section
        .child(
            div()
                .type_meta()
                .text_color(t.muted.color())
                .child(tr(lang, StrKey::DetailManualOverride)),
        )
        .child(overrides)
}

fn render_faces_section(
    detail: &FamilyDetail,
    selected_face_idx: usize,
    expanded: bool,
    lang: LanguagePref,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) -> impl IntoElement {
    let t = cx.global::<UiTheme>().tokens;
    let hover = t.hover.color();
    let tnum = theme::tnum_features();
    let chevron = if expanded { "▾" } else { "▸" };

    let mut section = v_flex().gap(px(SPACE_XS)).child(
        scrollable_action("detail-faces-toggle", window, cx)
            .flex()
            .aria_expanded(expanded)
            .py(px(2.))
            .items_center()
            .justify_between()
            .cursor_pointer()
            .rounded(px(RADIUS_CONTROL))
            .hover(move |s| s.bg(hover))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.detail_state.faces_expanded = !this.detail_state.faces_expanded;
                cx.notify();
            }))
            .child(
                div()
                    .type_meta()
                    .font_features(tnum.clone())
                    .text_color(t.muted.color())
                    .child(fmt_detail_faces_heading(lang, detail.faces.len())),
            )
            .child(div().type_meta().text_color(t.muted.color()).child(chevron)),
    );

    if !expanded {
        return section;
    }

    for (ix, face) in detail.faces.iter().enumerate() {
        section = section.child(render_face_row(
            face,
            ix,
            ix == selected_face_idx,
            tnum.clone(),
            lang,
            window,
            cx,
        ));
    }

    section
}

fn render_face_row(
    face: &FaceDetail,
    idx: usize,
    selected: bool,
    tnum: FontFeatures,
    lang: LanguagePref,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) -> impl IntoElement {
    // The preview sits on an opaque card, not the Mica window ground used
    // to calibrate the translucent selection wash.
    let t = cx.global::<UiTheme>().tokens.opaque();
    let hover = t.hover.color();
    let status_text = if face.session_only {
        tr(lang, StrKey::BadgeSessionActive)
    } else if face.active {
        tr(lang, StrKey::BadgeActive)
    } else {
        tr(lang, StrKey::BadgeInactive)
    };
    let size_label = face
        .file_size
        .map(format_file_size)
        .unwrap_or_else(|| "—".to_owned());

    // The focus handle and the row must follow the file and TTC index,
    // not the position occupied by this Face before a catalog refresh.
    let row_id = (
        ElementId::Path(face.id.path.clone().into()),
        format!("detail-face-row-{}", face.id.index),
    );
    scrollable_action(row_id, window, cx)
        .test_support()
        .aria_label(face.style.clone())
        .flex()
        .flex_col()
        .aria_selected(selected)
        .px(px(SPACE_SM))
        .py(px(SPACE_XS))
        .gap(px(2.))
        .rounded(px(RADIUS_CONTROL))
        .bg(if selected {
            t.selection.color()
        } else {
            t.tile_bg.color()
        })
        .border_1()
        .border_color(if selected {
            t.accent_text.color()
        } else {
            t.border.color()
        })
        .cursor_pointer()
        .when(!selected, |el| el.hover(move |s| s.bg(hover)))
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.detail_state.selected_face_idx = idx;
            this.bump_preview_generation();
            cx.notify();
        }))
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .gap(px(SPACE_XS))
                .child(
                    div()
                        .type_body()
                        .text_color(t.ink.color())
                        .child(face.style.clone()),
                )
                .child(
                    div()
                        .type_meta()
                        .font_features(tnum.clone())
                        .text_color(if face.active {
                            t.accent_text.color()
                        } else {
                            t.muted.color()
                        })
                        .child(format!(
                            "w{} · {} · {status_text}",
                            face.weight_class,
                            face.format.label()
                        )),
                ),
        )
        .child(
            div()
                .type_meta()
                .font_features(tnum)
                .text_color(t.muted.color())
                .child(fmt_detail_face_chars(
                    lang,
                    face.char_count,
                    face.cjk_count,
                    &size_label,
                )),
        )
        .when_some(face.file_path.as_ref(), |el, path| {
            el.child(
                div()
                    .w_full()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .type_code()
                    .text_color(t.muted.color())
                    .child(path.display().to_string()),
            )
        })
}

fn render_glyph_grid_section(
    detail: &FamilyDetail,
    expanded: bool,
    lang: LanguagePref,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) -> impl IntoElement {
    let t = cx.global::<UiTheme>().tokens;
    let hover = t.hover.color();
    let tnum = theme::tnum_features();
    let chevron = if expanded { "▾" } else { "▸" };
    let total_chars = detail.total_chars as usize;
    let row_count = total_chars.div_ceil(GLYPHS_PER_ROW);

    let mut section = v_flex().gap(px(SPACE_XS)).child(
        scrollable_action("detail-glyphs-toggle", window, cx)
            .flex()
            .aria_expanded(expanded)
            .py(px(2.))
            .items_center()
            .justify_between()
            .cursor_pointer()
            .rounded(px(RADIUS_CONTROL))
            .hover(move |s| s.bg(hover))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.detail_state.glyphs_expanded = !this.detail_state.glyphs_expanded;
                cx.notify();
            }))
            .child(
                div()
                    .type_meta()
                    .font_features(tnum)
                    .text_color(t.muted.color())
                    .child(fmt_detail_glyphs_heading(lang, total_chars)),
            )
            .child(div().type_meta().text_color(t.muted.color()).child(chevron)),
    );

    if !expanded {
        return section;
    }

    if row_count == 0 {
        return section.child(
            div()
                .type_meta()
                .text_color(t.muted.color())
                .child(tr(lang, StrKey::DetailGlyphEmpty)),
        );
    }

    let grid = uniform_list(
        "detail-glyph-grid",
        row_count,
        cx.processor(|this, range: Range<usize>, window, cx| {
            let dpi = window.scale_factor();
            let t = cx.global::<UiTheme>().tokens;
            let ink_channels = ink_channels_from_tint(t.ink);

            let Some((face_id, visible_rows)) = this.detail_state.detail.as_ref().map(|d| {
                let fid = this.detail_state.active_face_id(d);
                let rows: Vec<(usize, Vec<char>)> = range
                    .map(|row_ix| {
                        (
                            row_ix,
                            enumerate_codepoints(
                                &d.union_cmap_ranges,
                                row_ix * GLYPHS_PER_ROW,
                                GLYPHS_PER_ROW,
                            ),
                        )
                    })
                    .collect();
                (fid, rows)
            }) else {
                return Vec::new();
            };

            visible_rows
                .into_iter()
                .map(|(_row_ix, chars)| {
                    let mut row = h_flex().w_full().pb(px(4.)).gap(px(4.));
                    for col in 0..GLYPHS_PER_ROW {
                        if let Some(&ch) = chars.get(col) {
                            let cp = ch as u32;
                            let lookup = this.preview_cache_mut().request_or_get(PreviewRequest {
                                face_id: face_id.clone(),
                                text: ch.to_string(),
                                size_px: 22.0,
                                dpi_scale: dpi,
                                ink_channels,
                                max_width_px: 64,
                                max_lines: 1,
                            });
                            row = row.child(render_glyph_cell(cp, lookup, t));
                        } else {
                            row = row.child(div().flex_1().min_w_0());
                        }
                    }
                    row
                })
                .collect()
        }),
    )
    .w_full()
    .h(px(260.));

    section = section.child(grid);
    section
}

fn render_glyph_cell(codepoint: u32, lookup: PreviewLookup, t: theme::Tokens) -> Div {
    let glyph_el = match lookup {
        PreviewLookup::Ready(cached) => img(ImageSource::Render(cached.image))
            .w(px(cached.logical_width))
            .h(px(cached.logical_height))
            .max_w(px(44.))
            .max_h(px(28.))
            .object_fit(ObjectFit::Contain)
            .into_any_element(),
        PreviewLookup::Loading => div()
            .w(px(16.))
            .h(px(16.))
            .rounded(px(4.))
            .bg(t.border.color())
            .into_any_element(),
        PreviewLookup::Failed => div()
            .type_meta()
            .text_color(t.muted.color())
            .child("?")
            .into_any_element(),
    };

    v_flex()
        .flex_1()
        .min_w_0()
        .h(px(52.))
        .px(px(2.))
        .py(px(3.))
        .items_center()
        .justify_between()
        .rounded(px(RADIUS_CONTROL))
        .bg(t.tile_bg.color())
        .border_1()
        .border_color(t.border.color())
        .child(
            div()
                .h(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .child(glyph_el),
        )
        .child(
            div()
                .type_code()
                .text_color(t.muted.color())
                .child(format!("U+{codepoint:04X}")),
        )
}

fn render_curation_section(
    detail: &FamilyDetail,
    all_tags: &[TagRecord],
    note_input: &Entity<InputState>,
    note_focus: &FocusHandle,
    lang: LanguagePref,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) -> impl IntoElement {
    let t = cx.global::<UiTheme>().tokens;

    let mut tag_row = h_flex().gap(px(4.)).flex_wrap().items_center();
    if all_tags.is_empty() {
        tag_row = tag_row.child(
            div()
                .type_meta()
                .text_color(t.muted.color())
                .child(tr(lang, StrKey::DetailTagsHint)),
        );
    } else {
        for (ix, tag) in all_tags.iter().enumerate() {
            let attached = detail
                .curation
                .tags
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(&tag.name));
            let tint = t.tag_tint(tag.color_key);
            let fam = detail.family.clone();
            let tag_name = tag.name.clone();
            let label = if attached {
                format!("✓ {}", tag.name)
            } else {
                tag.name.clone()
            };
            tag_row = tag_row.child(
                scrollable_action(("detail-tag-toggle", ix), window, cx)
                    .px(px(SPACE_SM))
                    .py(px(2.))
                    .rounded_full()
                    .bg(if attached {
                        tint.bg.color()
                    } else {
                        t.tile_bg.color()
                    })
                    .border_1()
                    .border_color(if attached {
                        t.accent.color()
                    } else {
                        t.border.color()
                    })
                    .type_meta()
                    .text_color(if attached {
                        tint.fg.color()
                    } else {
                        t.muted.color()
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.toggle_family_tag(fam.clone(), tag_name.clone(), attached, cx);
                    }))
                    .child(label),
            );
        }
    }

    let mut section = v_flex()
        .gap(px(SPACE_SM))
        .child(
            div()
                .type_meta()
                .text_color(t.muted.color())
                .child(tr(lang, StrKey::SidebarTags)),
        )
        .child(tag_row);

    if !detail.curation.collections.is_empty() {
        section = section.child(kv_row(
            tr(lang, StrKey::DetailCollections),
            &detail.curation.collections.join(" · "),
            false,
            t,
        ));
    }

    section
        .child(
            div()
                .type_meta()
                .text_color(t.muted.color())
                .child(tr(lang, StrKey::DetailNote)),
        )
        .child(
            render_note_editor_row(&detail.family, note_input, lang, cx)
                .id("preview-note-row")
                .track_focus(note_focus),
        )
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use font_core::export::{FaceDetail, FamilyCurationDetail, FamilyDetail};
    use font_core::license::LicenseSource;
    use font_core::model::{FaceId, FontFormat, LicenseVerdict, Source};

    use super::{DetailApplyOutcome, DetailLoadCoordinator, sanitize_export_stem};

    fn sample_detail(family: &str, note: Option<&str>) -> FamilyDetail {
        FamilyDetail {
            slim: false,
            family: family.into(),
            localized_family: None,
            face_count: 1,
            active_face_count: 0,
            sources: vec![Source::Library],
            formats: vec![FontFormat::Ttf],
            has_variable: false,
            scripts: vec!["Latin".into()],
            total_chars: 26,
            cjk_chars: 0,
            opentype_features: Vec::new(),
            opentype_features_total: 0,
            license_verdict: LicenseVerdict::FreeCommercial,
            license_source: LicenseSource::EmbeddedMetadata,
            license_evidence: "OFL".into(),
            duplicate_conflicts: Vec::new(),
            curation: FamilyCurationDetail {
                favorite: false,
                rating: 0,
                tags: Vec::new(),
                collections: Vec::new(),
                note: note.map(ToOwned::to_owned),
            },
            faces: vec![FaceDetail {
                id: FaceId {
                    path: PathBuf::from(format!("{family}.ttf")),
                    index: 0,
                },
                source: Source::Library,
                style: "Regular".into(),
                weight_class: 400,
                is_italic: false,
                is_variable: false,
                active: false,
                session_only: false,
                format: FontFormat::Ttf,
                char_count: 26,
                cjk_count: 0,
                postscript_name: None,
                glyph_count: Some(30),
                copyright: None,
                license_text: None,
                license_url: None,
                version: None,
                designer: None,
                manufacturer: None,
                opentype_features: None,
                file_size: Some(1024),
                file_path: None,
            }],
            note: None,
            union_cmap_ranges: vec![(0x41, 0x5A)],
        }
    }

    #[test]
    fn sanitize_export_stem_strips_windows_illegal_chars() {
        assert_eq!(
            sanitize_export_stem("Source Han: Sans/CN"),
            "Source Han_ Sans_CN"
        );
        assert_eq!(sanitize_export_stem("..."), "font-family");
    }

    #[test]
    fn detail_generation_discards_stale_family_and_cancelled_close_results() {
        let mut coord = DetailLoadCoordinator::default();
        assert!(!coord.is_open());

        // User clicks slow Family A, then immediately clicks fast Family B.
        let (gen_a, switch_a) = coord.begin_open("Slow CJK Family");
        assert!(switch_a);
        assert!(coord.is_open());
        assert!(coord.loading);

        let (gen_b, switch_b) = coord.begin_open("Fast Latin Family");
        assert!(switch_b);
        assert!(gen_b > gen_a);

        // Fast Family B finishes first.
        let outcome_b = coord.apply_open_result(
            gen_b,
            Ok(sample_detail("Fast Latin Family", Some("fast note"))),
        );
        assert_eq!(
            outcome_b,
            DetailApplyOutcome::Applied {
                note_to_sync: Some("fast note".into())
            }
        );
        assert!(!coord.loading);
        assert_eq!(
            coord.detail.as_ref().map(|d| d.family.as_str()),
            Some("Fast Latin Family")
        );

        // Slow Family A finishes afterwards out-of-order: MUST be discarded!
        let outcome_a = coord.apply_open_result(
            gen_a,
            Ok(sample_detail("Slow CJK Family", Some("stale note"))),
        );
        assert_eq!(outcome_a, DetailApplyOutcome::StaleDiscarded);
        assert_eq!(
            coord.detail.as_ref().map(|d| d.family.as_str()),
            Some("Fast Latin Family")
        );

        // User clicks Family C and closes the preview before Family C finishes loading.
        let (gen_c, _) = coord.begin_open("Cancelled Family");
        coord.close();
        assert!(!coord.is_open());

        let outcome_c = coord.apply_open_result(gen_c, Ok(sample_detail("Cancelled Family", None)));
        assert_eq!(outcome_c, DetailApplyOutcome::StaleDiscarded);
        assert!(!coord.is_open());
        assert!(coord.detail.is_none());
    }
}
