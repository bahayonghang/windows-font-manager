//! Independent **Trash** view, **Import** trigger + drag-and-drop `ExternalPaths` handler,
//! and active **Library** switcher widget (`GLOSSARY.md`, `DESIGN.md`).
//!
//! Designed as a self-contained module so `shell.rs` only needs minimal hookup lines.

use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};

use font_core::model::{Config, LanguagePref, LibraryConfig};
use font_core::trash::TrashItem;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use wfm::{DEFAULT_WATCH_DEBOUNCE, ImportFontsResult, LibraryListResult, LibraryWatchManager};

use crate::i18n::{
    StrKey, fmt_trash_confirm_delete_body, fmt_trash_confirm_empty_body,
    fmt_trash_confirm_move_body, fmt_trash_summary, tr,
};
use crate::overlays::ConfirmDialog;
use crate::shell::{AppShell, FeedbackOwner, TrashFeedback};
use crate::theme::{self, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XL, SPACE_XS, TypeScale, UiTheme};

/// Confirmation state for destructive **Trash** actions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrashConfirmAction {
    MoveFamiliesToTrash { families: Vec<String> },
    PermanentDelete { id: String, family_name: String },
    EmptyAll { count: usize },
}

/// Zero-polling Condvar wakeup channel bridged from [`LibraryWatchManager`] to GPUI.
#[derive(Default)]
struct WatchSignal {
    pending: Mutex<bool>,
    closed: Mutex<bool>,
    cv: Condvar,
}

impl WatchSignal {
    fn notify(&self) {
        if let Ok(mut pending) = self.pending.lock() {
            *pending = true;
            self.cv.notify_one();
        }
    }

    fn close(&self) {
        if let Ok(mut closed) = self.closed.lock() {
            *closed = true;
        }
        self.cv.notify_all();
    }

    fn wait_blocking(&self) -> bool {
        let Ok(mut pending) = self.pending.lock() else {
            return false;
        };
        while !*pending {
            if self.closed.lock().is_ok_and(|c| *c) {
                return false;
            }
            pending = match self.cv.wait(pending) {
                Ok(g) => g,
                Err(_) => return false,
            };
        }
        *pending = false;
        true
    }
}

/// Self-contained UI state for **Trash**, **Import**, and multi-**Library** management.
pub struct TrashAndLibraryState {
    pub trash_items: Vec<TrashItem>,
    pub libraries: Vec<LibraryConfig>,
    pub active_library_id: Option<String>,
    pub library_picker_open: bool,
    pub pending_confirm: Option<TrashConfirmAction>,
    pub dialog_focus: FocusHandle,
    pub importing: bool,
    pub(crate) moving_to_trash: bool,
    watch_manager: LibraryWatchManager,
    watch_signal: Arc<WatchSignal>,
}

impl TrashAndLibraryState {
    pub fn new(initial_config: Option<&Config>, cx: &mut Context<AppShell>) -> Self {
        let watch_signal = Arc::new(WatchSignal::default());

        // Event-driven watcher bridge: parks on Condvar when idle (zero polling timers).
        let bridge = cx.spawn({
            let signal = watch_signal.clone();
            async move |this, cx| {
                loop {
                    let fired = cx
                        .background_executor()
                        .spawn({
                            let sig = signal.clone();
                            async move { sig.wait_blocking() }
                        })
                        .await;
                    if !fired {
                        break;
                    }
                    let alive = this.update(cx, |shell, cx| {
                        shell.start_background_scan(cx);
                    });
                    if alive.is_err() {
                        break;
                    }
                }
            }
        });
        // The deterministic GPUI test scheduler cannot park on a Condvar.
        if !cx.is_test() {
            bridge.detach();
        }

        let (libraries, active_library_id) = match initial_config {
            Some(cfg) => (
                cfg.libraries.clone(),
                cfg.active_library_id().map(ToOwned::to_owned),
            ),
            None => (Vec::new(), None),
        };

        let mut state = Self {
            trash_items: Vec::new(),
            libraries,
            active_library_id,
            library_picker_open: false,
            pending_confirm: None,
            dialog_focus: cx.focus_handle(),
            importing: false,
            moving_to_trash: false,
            watch_manager: LibraryWatchManager::new(),
            watch_signal,
        };
        state.sync_active_watcher();
        state
    }

    /// Apply asynchronously loaded Trash entries and Library configuration, syncing the live
    /// recursive directory watcher whenever the active Library directory changes.
    pub fn apply_loaded(
        &mut self,
        trash_items: Option<Vec<TrashItem>>,
        libraries: Option<LibraryListResult>,
    ) {
        if let Some(items) = trash_items {
            self.trash_items = items;
        }
        if let Some(libs) = libraries {
            self.active_library_id = libs.active_library_id;
            self.libraries = libs.libraries;
            self.sync_active_watcher();
        }
    }

    pub fn active_library(&self) -> Option<&LibraryConfig> {
        if let Some(ref active_id) = self.active_library_id
            && let Some(found) = self.libraries.iter().find(|l| l.id == *active_id)
        {
            return Some(found);
        }
        self.libraries
            .iter()
            .find(|l| l.active)
            .or_else(|| self.libraries.first())
    }

    fn sync_active_watcher(&mut self) {
        let desired_path = self.active_library().map(|lib| lib.path.clone());
        if self.watch_manager.watched_path() == desired_path.as_deref() {
            return;
        }
        let Some(path) = desired_path else {
            self.watch_manager.stop();
            return;
        };
        if !path.exists() {
            self.watch_manager.stop();
            return;
        }
        let signal = self.watch_signal.clone();
        let _ = self
            .watch_manager
            .watch_library(path, DEFAULT_WATCH_DEBOUNCE, move |_batch| {
                signal.notify();
            });
    }
}

impl Drop for TrashAndLibraryState {
    fn drop(&mut self) {
        self.watch_manager.stop();
        self.watch_signal.close();
    }
}

// ---------------------------------------------------------------------------
// Actions: Import, Drag-and-Drop, Multi-Library, and Trash
// ---------------------------------------------------------------------------

/// Extract dropped OS paths from GPUI's [`ExternalPaths`] event and run background **Import**.
pub fn handle_external_paths_drop(
    shell: &mut AppShell,
    paths: &ExternalPaths,
    cx: &mut Context<AppShell>,
) {
    let dropped = extract_external_paths(paths);
    if dropped.is_empty() {
        return;
    }
    start_import_paths(shell, dropped, cx);
}

/// Open the native Windows file picker (`rfd`) on a background thread and import chosen files.
pub fn trigger_import_file_picker(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    if shell.trash_state.importing {
        return;
    }
    let lang = shell.language();
    let title = crate::i18n::pick(
        lang,
        "选择要导入的字体文件或压缩包",
        "Select font files or ZIP archives to import",
    );
    let filter_name = crate::i18n::pick(lang, "字体文件与压缩包", "Fonts and ZIP archives");
    cx.spawn(async move |this, cx| {
        let picked = cx
            .background_executor()
            .spawn(async move {
                rfd::FileDialog::new()
                    .set_title(title)
                    .add_filter(filter_name, &["ttf", "otf", "ttc", "otc", "woff", "zip"])
                    .pick_files()
            })
            .await;

        if let Some(paths) = picked
            && !paths.is_empty()
        {
            let _ = this.update(cx, |shell, cx| {
                start_import_paths(shell, paths, cx);
            });
        }
    })
    .detach();
}

/// Run [`FontService::import_fonts`] (which validates magic bytes, rejects zip-slip, never
/// auto-activates, and rescans) on a background thread and refresh the shell.
pub fn start_import_paths(shell: &mut AppShell, paths: Vec<PathBuf>, cx: &mut Context<AppShell>) {
    let Some(svc) = shell.service_arc() else {
        return;
    };
    if paths.is_empty() || shell.trash_state.importing {
        return;
    }

    let lang = shell.language();
    shell.trash_state.importing = true;
    let progress = crate::i18n::pick(lang, "正在导入字体文件…", "Importing font files…");
    shell.report_feedback(FeedbackOwner::Browser, Some(progress.to_owned()), None);
    cx.notify();

    cx.spawn(async move |this, cx| {
        let res = cx
            .background_executor()
            .spawn(async move { svc.import_fonts(&paths) })
            .await;

        let _ = this.update(cx, |shell, cx| {
            shell.trash_state.importing = false;
            match res {
                Ok(outcome) => {
                    let msg = summarize_import_result_for_lang(&outcome, shell.language());
                    shell.report_feedback(FeedbackOwner::Browser, Some(msg), None);
                    shell.reload_cached(cx);
                    shell.bump_preview_generation();
                }
                Err(err) => {
                    shell.report_feedback(FeedbackOwner::Browser, None, Some(err.to_string()))
                }
            }
            cx.notify();
        });
    })
    .detach();
}

/// Open the native folder picker (`rfd`) on a background thread to register & switch to a new Library.
pub fn trigger_add_library_picker(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    let Some(svc) = shell.service_arc() else {
        return;
    };
    let lang = shell.language();
    let title = crate::i18n::pick(lang, "选择新的字体库目录", "Select a new Library folder");
    let default_name = crate::i18n::pick(lang, "自定义字体库", "Custom Library");
    shell.trash_state.library_picker_open = false;
    cx.notify();

    cx.spawn(async move |this, cx| {
        let picked = cx
            .background_executor()
            .spawn(async move { rfd::FileDialog::new().set_title(title).pick_folder() })
            .await;

        let Some(folder) = picked else {
            return;
        };

        let name = folder
            .file_name()
            .and_then(|s| s.to_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(default_name)
            .to_owned();

        let res = cx
            .background_executor()
            .spawn(async move {
                let added = svc.add_library(&name, folder)?;
                svc.set_active_library(&added.id)
            })
            .await;

        let _ = this.update(cx, |shell, cx| {
            match res {
                Ok(switched) => {
                    let msg = match shell.language() {
                        LanguagePref::ZhCn => {
                            format!("已添加并切换至字体库「{}」", switched.active_library.name)
                        }
                        LanguagePref::En => {
                            format!(
                                "Added and switched to Library \"{}\"",
                                switched.active_library.name
                            )
                        }
                    };
                    shell.set_notice(Some(msg));
                    shell.set_error(None);
                    shell.reload_cached(cx);
                    shell.bump_preview_generation();
                }
                Err(err) => {
                    shell.set_error(Some(err.to_string()));
                }
            }
            cx.notify();
        });
    })
    .detach();
}

/// Switch the active **Library** by ID on a background thread, rescan, and re-bind the watcher.
pub fn switch_active_library(shell: &mut AppShell, id: String, cx: &mut Context<AppShell>) {
    let Some(svc) = shell.service_arc() else {
        return;
    };
    let lang = shell.language();
    shell.trash_state.library_picker_open = false;
    shell.set_notice(Some(
        crate::i18n::pick(
            lang,
            "正在切换字体库并重新扫描…",
            "Switching Library and rescanning…",
        )
        .to_owned(),
    ));
    cx.notify();

    cx.spawn(async move |this, cx| {
        let res = cx
            .background_executor()
            .spawn(async move { svc.set_active_library(&id) })
            .await;

        let _ = this.update(cx, |shell, cx| {
            match res {
                Ok(switched) => {
                    let msg = match shell.language() {
                        LanguagePref::ZhCn => {
                            format!("已切换字体库：{}", switched.active_library.name)
                        }
                        LanguagePref::En => {
                            format!("Switched Library to: {}", switched.active_library.name)
                        }
                    };
                    shell.set_notice(Some(msg));
                    shell.set_error(None);
                    shell.reload_cached(cx);
                    shell.bump_preview_generation();
                }
                Err(err) => {
                    shell.set_error(Some(err.to_string()));
                }
            }
            cx.notify();
        });
    })
    .detach();
}

/// Detach a non-default **Library** from config (never deleting disk files).
pub fn detach_library(shell: &mut AppShell, id: String, cx: &mut Context<AppShell>) {
    let Some(svc) = shell.service_arc() else {
        return;
    };
    let lang = shell.language();
    shell.trash_state.library_picker_open = false;
    match svc.remove_library(&id) {
        Ok(res) => {
            let msg = match lang {
                LanguagePref::ZhCn => {
                    format!("已移除字体库「{}」（磁盘文件未删除）", res.removed.name)
                }
                LanguagePref::En => {
                    format!(
                        "Detached Library \"{}\" (disk files untouched)",
                        res.removed.name
                    )
                }
            };
            shell.set_notice(Some(msg));
            shell.set_error(None);
            shell.reload_cached(cx);
            shell.bump_preview_generation();
        }
        Err(err) => {
            shell.set_error(Some(err.to_string()));
        }
    }
    cx.notify();
}

/// Move target Family names into **Trash** off the UI thread (deactivates first; refuses System fonts)
/// and evicts cached preview bitmaps + raw font bytes for every moved file path.
pub fn move_families_to_trash(
    shell: &mut AppShell,
    targets: Vec<String>,
    cx: &mut Context<AppShell>,
) {
    let Some(svc) = shell.service_arc() else {
        return;
    };
    if targets.is_empty() {
        return;
    }
    let owner = shell.feedback_owner();
    // Keep the first move's file errors intact through its catalog refresh.
    // Report a rejected repeat in the surface that requested it, not behind it.
    if shell.trash_state.moving_to_trash || shell.pending_trash.is_some() {
        let busy = Some(tr(shell.language(), StrKey::TrashMoveBusy).to_owned());
        match owner {
            FeedbackOwner::Preview(_) => shell.detail_state.notice = busy,
            FeedbackOwner::Browser => shell.set_notice(busy),
        }
        cx.notify();
        return;
    }
    shell.trash_state.moving_to_trash = true;
    let check_name = targets.len() == 1 && shell.is_filtered_compare_selection(&targets[0]);
    let lang = shell.language();
    cx.spawn(async move |this, cx| {
        let res = cx
            .background_executor()
            .spawn(async move {
                if check_name {
                    super::compare::check_compare_name(&svc, &targets[0], lang)?;
                }
                svc.move_to_trash(&targets)
            })
            .await;
        let _ = this.update_in(cx, |shell, window, cx| {
            shell.trash_state.moving_to_trash = false;
            let lang = shell.language();
            match res {
                Ok(res) => {
                    for item in &res.moved {
                        shell.evict_preview_path(&item.original_path);
                    }
                    let msg = match lang {
                        LanguagePref::ZhCn => {
                            let mut m = format!("已将 {} 个字体文件移入回收站", res.moved.len());
                            if !res.skipped_system.is_empty() {
                                m.push_str(&format!(
                                    "，跳过 {} 个系统字体（只读保护）",
                                    res.skipped_system.len()
                                ));
                            }
                            m
                        }
                        LanguagePref::En => {
                            let mut m = format!("Moved {} font file(s) to Trash", res.moved.len());
                            if !res.skipped_system.is_empty() {
                                m.push_str(&format!(
                                    ", skipped {} System font(s) (read-only)",
                                    res.skipped_system.len()
                                ));
                            }
                            m
                        }
                    };
                    let moved_families = shell.families_in_moved_files(&res.moved);
                    if shell
                        .detail_state
                        .open_family
                        .as_ref()
                        .is_some_and(|name| moved_families.contains(name))
                    {
                        shell.detail_state.moved_file = true;
                        shell.close_context_menu(cx);
                        window.focus(&shell.detail_state.focus, cx);
                    }
                    shell.pending_trash = Some(TrashFeedback {
                        moved_families,
                        owner,
                        notice: (!res.moved.is_empty() || res.errors.is_empty()).then_some(msg),
                        error: (!res.errors.is_empty()).then(|| res.errors.join("\n")),
                    });
                    shell.specimen_state.invalidate_face_cache();
                    shell.compare_state.invalidate_cache();
                    shell.reload_cached(cx);
                    shell.bump_preview_generation();
                }
                Err(err) => shell.report_feedback(owner, None, Some(err.to_string())),
            }
            cx.notify();
        });
    })
    .detach();
}

/// 1-click restore one **Trash** item back to its original path (or collision-safe renamed path)
/// off the UI thread, evicting any stale preview cache entry at the destination path.
pub fn restore_trash_item(shell: &mut AppShell, id: String, cx: &mut Context<AppShell>) {
    let Some(svc) = shell.service_arc() else {
        return;
    };
    cx.spawn(async move |this, cx| {
        let res = cx
            .background_executor()
            .spawn(async move { svc.restore_from_trash(&[id]) })
            .await;
        let _ = this.update(cx, |shell, cx| {
            let lang = shell.language();
            match res {
                Ok(res) => {
                    for item in &res.restored {
                        shell.evict_preview_path(&item.restored_path);
                    }
                    if let Some(item) = res.restored.first() {
                        let msg = if item.renamed {
                            let fallback = crate::i18n::pick(lang, "新文件", "renamed file");
                            let name = item
                                .restored_path
                                .file_name()
                                .and_then(|s| s.to_str())
                                .unwrap_or(fallback);
                            match lang {
                                LanguagePref::ZhCn => {
                                    format!("已恢复「{}」并重命名为 {name}", item.family_name)
                                }
                                LanguagePref::En => {
                                    format!("Restored \"{}\" as {name}", item.family_name)
                                }
                            }
                        } else {
                            match lang {
                                LanguagePref::ZhCn => {
                                    format!("已恢复「{}」至原目录", item.family_name)
                                }
                                LanguagePref::En => format!(
                                    "Restored \"{}\" to its original folder",
                                    item.family_name
                                ),
                            }
                        };
                        shell.set_notice(Some(msg));
                    }
                    shell.set_error(None);
                    shell.specimen_state.invalidate_face_cache();
                    shell.compare_state.invalidate_cache();
                    shell.reload_cached(cx);
                    shell.bump_preview_generation();
                }
                Err(err) => {
                    shell.set_error(Some(err.to_string()));
                }
            }
            cx.notify();
        });
    })
    .detach();
}

/// Execute the pending permanent delete, move-to-trash, or empty-trash action confirmed in [`ConfirmDialog`].
fn execute_confirmed_trash_action(
    shell: &mut AppShell,
    action: TrashConfirmAction,
    cx: &mut Context<AppShell>,
) {
    if let TrashConfirmAction::MoveFamiliesToTrash { families } = action {
        // A refresh can remove a column while the confirmation is open.
        // Never apply consent to an unresolved or changed selection.
        if shell.selected_trash_targets() == families {
            move_families_to_trash(shell, families, cx);
        }
        cx.notify();
        return;
    }
    let Some(svc) = shell.service_arc() else {
        return;
    };
    cx.spawn(async move |this, cx| {
        let result = cx
            .background_executor()
            .spawn(async move {
                match action {
                    TrashConfirmAction::PermanentDelete { id, .. } => {
                        svc.delete_from_trash_permanently(&[id])
                    }
                    TrashConfirmAction::EmptyAll { .. } => svc.empty_trash(),
                    TrashConfirmAction::MoveFamiliesToTrash { .. } => unreachable!(),
                }
            })
            .await;
        let _ = this.update(cx, |shell, cx| {
            let lang = shell.language();
            match result {
                Ok(res) => {
                    let freed = format_bytes(res.freed_bytes);
                    let msg = match lang {
                        LanguagePref::ZhCn => {
                            format!("已永久删除 {} 个文件，释放 {freed}", res.removed_count)
                        }
                        LanguagePref::En => format!(
                            "Permanently deleted {} file(s), freed {freed}",
                            res.removed_count
                        ),
                    };
                    shell.set_notice(Some(msg));
                    shell.set_error(None);
                    shell.reload_cached(cx);
                }
                Err(err) => {
                    shell.set_error(Some(err.to_string()));
                }
            }
            cx.notify();
        });
    })
    .detach();
}

// ---------------------------------------------------------------------------
// UI Widgets: Active Library Switcher, Import Button, Trash View, ConfirmDialog
// ---------------------------------------------------------------------------

/// Compact active **Library** switcher pill + inline opaque list for the sidebar header.
pub fn render_library_switcher(shell: &AppShell, cx: &mut Context<AppShell>) -> impl IntoElement {
    let t = cx.global::<UiTheme>().tokens;
    let solid = t.opaque();
    let hover = t.hover.color();
    let solid_hover = solid.hover.color();
    let lang = shell.language();

    let active_name = shell
        .trash_state
        .active_library()
        .map(|l| l.name.clone())
        .unwrap_or_else(|| tr(lang, StrKey::SidebarDefaultLibrary).to_owned());
    let open = shell.trash_state.library_picker_open;
    let indicator = if open { "▴" } else { "▾" };

    let mut container = v_flex().gap(px(SPACE_XS)).child(
        h_flex()
            .id("library-switcher-pill")
            .test_support()
            .accessibility_id("library-switcher-pill")
            .aria_label(tr(lang, StrKey::SidebarLibraryLabel))
            .h(px(34.))
            .px(px(SPACE_MD))
            .items_center()
            .justify_between()
            .gap(px(SPACE_SM))
            .rounded(px(theme::RADIUS_CONTROL))
            .bg(t.tile_bg.color())
            .border_1()
            .border_color(t.border.color())
            .shadow_none()
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.trash_state.library_picker_open = !this.trash_state.library_picker_open;
                cx.notify();
            }))
            .child(
                h_flex()
                    .min_w_0()
                    .flex_1()
                    .gap(px(SPACE_XS))
                    .items_center()
                    .child(
                        div()
                            .flex_shrink_0()
                            .type_meta()
                            .text_color(t.muted.color())
                            .child(tr(lang, StrKey::SidebarLibraryLabel)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .overflow_hidden()
                            .text_ellipsis()
                            .type_body()
                            .text_color(t.ink.color())
                            .child(active_name),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .type_meta()
                    .text_color(t.muted.color())
                    .child(indicator),
            ),
    );

    if open {
        let active_id = shell.trash_state.active_library_id.clone();
        let mut list = v_flex()
            .p(px(SPACE_XS))
            .gap(px(2.))
            .rounded(px(theme::RADIUS_CARD))
            .bg(solid.card_bg.color())
            .border_1()
            .border_color(solid.border.color())
            .shadow_none();

        for (idx, lib) in shell.trash_state.libraries.iter().enumerate() {
            let is_active = active_id.as_deref() == Some(lib.id.as_str()) || lib.active;
            let switch_id = lib.id.clone();
            let remove_id = lib.id.clone();
            let can_remove = lib.id != "default" && shell.trash_state.libraries.len() > 1;

            list = list.child(
                h_flex()
                    .id(("lib-opt", idx))
                    .h(px(30.))
                    .px(px(SPACE_SM))
                    .gap(px(SPACE_XS))
                    .items_center()
                    .justify_between()
                    .rounded(px(theme::RADIUS_CONTROL))
                    .when(is_active, |el| el.bg(solid.selection.color()))
                    .when(!is_active, |el| {
                        el.cursor_pointer()
                            .hover(move |s| s.bg(solid_hover))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                switch_active_library(this, switch_id.clone(), cx);
                            }))
                    })
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .overflow_hidden()
                            .text_ellipsis()
                            .type_meta()
                            .text_color(if is_active {
                                solid.accent_text.color()
                            } else {
                                solid.ink.color()
                            })
                            .child(lib.name.clone()),
                    )
                    .when(can_remove, |el| {
                        el.child(
                            div()
                                .id(("lib-detach", idx))
                                .px(px(SPACE_XS))
                                .rounded(px(4.))
                                .type_meta()
                                .text_color(solid.muted.color())
                                .cursor_pointer()
                                .hover(move |s| s.bg(solid_hover))
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    cx.stop_propagation();
                                    detach_library(this, remove_id.clone(), cx);
                                }))
                                .child(tr(lang, StrKey::SidebarDetachLibrary)),
                        )
                    }),
            );
        }

        list = list
            .child(div().my(px(SPACE_XS)).h(px(1.)).bg(solid.divider.color()))
            .child(
                div()
                    .id("lib-add-btn")
                    .h(px(28.))
                    .px(px(SPACE_SM))
                    .flex()
                    .items_center()
                    .rounded(px(theme::RADIUS_CONTROL))
                    .type_meta()
                    .text_color(solid.accent_text.color())
                    .cursor_pointer()
                    .hover(move |s| s.bg(solid_hover))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        trigger_add_library_picker(this, cx);
                    }))
                    .child(tr(lang, StrKey::SidebarAddLibrary)),
            );

        container = container.child(list);
    }

    container
}

/// Primary **Import** button placed in the sidebar for choosing font files or `.zip` archives.
pub fn render_import_button(shell: &AppShell, cx: &mut Context<AppShell>) -> impl IntoElement {
    let t = cx.global::<UiTheme>().tokens;
    let lang = shell.language();
    let importing = shell.trash_state.importing;
    let label = if importing {
        tr(lang, StrKey::SidebarImporting)
    } else {
        tr(lang, StrKey::SidebarImportFonts)
    };

    div()
        .id("btn-import-fonts")
        .accessibility_id("btn-import-fonts")
        .aria_label(label)
        .h(px(34.))
        .px(px(SPACE_MD))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(theme::RADIUS_CONTROL))
        .bg(t.accent.color())
        .shadow_none()
        .type_body()
        .text_color(t.on_accent.color())
        .when(!importing, |el| {
            el.cursor_pointer()
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    trigger_import_file_picker(this, cx);
                }))
        })
        .child(label)
}

/// Complete self-contained **Trash** view listing trashed items with 1-click Restore,
/// Permanent Delete (via [`ConfirmDialog`]), and Empty Trash (via [`ConfirmDialog`]).
pub fn render_trash_view(shell: &AppShell, cx: &mut Context<AppShell>) -> AnyElement {
    let t = cx.global::<UiTheme>().tokens;
    let hover = t.hover.color();
    let lang = shell.language();
    let items = &shell.trash_state.trash_items;
    let total_bytes: u64 = items.iter().map(|i| i.file_size).sum();
    let count = items.len();
    let tnum = FontFeatures(Arc::new(vec![("tnum".into(), 1)]));

    let header = h_flex()
        .px(px(SPACE_XL))
        .py(px(SPACE_MD))
        .items_center()
        .justify_between()
        .border_b_1()
        .border_color(t.divider.color())
        .child(
            h_flex()
                .gap(px(SPACE_MD))
                .items_baseline()
                .child(
                    div()
                        .type_title()
                        .text_color(t.ink.color())
                        .child(tr(lang, StrKey::NavTrash)),
                )
                .child(
                    div()
                        .type_meta()
                        .font_features(tnum.clone())
                        .text_color(t.muted.color())
                        .child(fmt_trash_summary(lang, count, &format_bytes(total_bytes))),
                ),
        )
        .when(count > 0, |el| {
            el.child(
                div()
                    .id("btn-empty-trash")
                    .accessibility_id("btn-empty-trash")
                    .h(px(30.))
                    .px(px(SPACE_MD))
                    .flex()
                    .items_center()
                    .rounded(px(theme::RADIUS_CONTROL))
                    .bg(t.tile_bg.color())
                    .border_1()
                    .border_color(t.danger.color())
                    .shadow_none()
                    .type_body()
                    .text_color(t.danger.color())
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.trash_state.pending_confirm = Some(TrashConfirmAction::EmptyAll {
                            count: this.trash_state.trash_items.len(),
                        });
                        window.focus(&this.trash_state.dialog_focus, cx);
                        cx.notify();
                    }))
                    .child(tr(lang, StrKey::TrashEmptyButton)),
            )
        });

    if items.is_empty() {
        return v_flex()
            .flex_1()
            .min_h_0()
            .child(header)
            .child(
                v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap(px(SPACE_SM))
                    .child(
                        div()
                            .type_title()
                            .text_color(t.ink.color())
                            .child(tr(lang, StrKey::EmptyTrashTitle)),
                    )
                    .child(
                        div()
                            .max_w(px(380.))
                            .type_body()
                            .text_color(t.muted.color())
                            .text_center()
                            .child(tr(lang, StrKey::EmptyTrashBody)),
                    ),
            )
            .into_any_element();
    }

    let mut list = v_flex()
        .id("trash-items-list")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .px(px(SPACE_XL))
        .py(px(SPACE_MD))
        .gap(px(SPACE_SM));

    for (idx, item) in items.iter().enumerate() {
        let restore_id = item.id.clone();
        let delete_id = item.id.clone();
        let delete_family = item.family_name.clone();
        let orig_path = item.original_path.display().to_string();
        let size_label = format_bytes(item.file_size);
        let date_label = format_trashed_date(&item.trashed_at);

        let card = h_flex()
            .id(("trash-row", idx))
            .px(px(SPACE_LG))
            .py(px(SPACE_MD))
            .gap(px(SPACE_MD))
            .items_center()
            .justify_between()
            .rounded(px(theme::RADIUS_CARD))
            .bg(t.card_bg.color())
            .border_1()
            .border_color(t.border.color())
            .shadow_none()
            .child(
                v_flex()
                    .min_w_0()
                    .flex_1()
                    .gap(px(SPACE_XS))
                    .child(
                        h_flex()
                            .gap(px(SPACE_SM))
                            .items_center()
                            .child(
                                div()
                                    .type_body()
                                    .text_color(t.ink.color())
                                    .child(item.family_name.clone()),
                            )
                            .when(!item.style_name.is_empty(), |el| {
                                el.child(
                                    div()
                                        .px(px(SPACE_SM))
                                        .py(px(2.))
                                        .rounded(px(theme::RADIUS_CONTROL))
                                        .bg(t.tile_bg.color())
                                        .border_1()
                                        .border_color(t.border.color())
                                        .type_meta()
                                        .text_color(t.muted.color())
                                        .child(item.style_name.clone()),
                                )
                            }),
                    )
                    .child(
                        div()
                            .overflow_hidden()
                            .text_ellipsis()
                            .type_meta()
                            .text_color(t.muted.color())
                            .child(orig_path),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .gap(px(SPACE_MD))
                    .items_center()
                    .child(
                        v_flex()
                            .items_end()
                            .gap(px(2.))
                            .child(
                                div()
                                    .type_meta()
                                    .font_features(tnum.clone())
                                    .text_color(t.ink.color())
                                    .child(size_label),
                            )
                            .child(
                                div()
                                    .type_meta()
                                    .font_features(tnum.clone())
                                    .text_color(t.muted.color())
                                    .child(date_label),
                            ),
                    )
                    .child(
                        div()
                            .id(("trash-restore", idx))
                            .h(px(30.))
                            .px(px(SPACE_MD))
                            .flex()
                            .items_center()
                            .rounded(px(theme::RADIUS_CONTROL))
                            .bg(t.selection.color())
                            .border_1()
                            .border_color(t.accent.color())
                            .shadow_none()
                            .type_meta()
                            .text_color(t.accent_text.color())
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                restore_trash_item(this, restore_id.clone(), cx);
                            }))
                            .child(tr(lang, StrKey::TrashRestore)),
                    )
                    .child(
                        div()
                            .id(("trash-purge", idx))
                            .h(px(30.))
                            .px(px(SPACE_MD))
                            .flex()
                            .items_center()
                            .rounded(px(theme::RADIUS_CONTROL))
                            .bg(t.tile_bg.color())
                            .border_1()
                            .border_color(t.border.color())
                            .shadow_none()
                            .type_meta()
                            .text_color(t.danger.color())
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover))
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.trash_state.pending_confirm =
                                    Some(TrashConfirmAction::PermanentDelete {
                                        id: delete_id.clone(),
                                        family_name: delete_family.clone(),
                                    });
                                window.focus(&this.trash_state.dialog_focus, cx);
                                cx.notify();
                            }))
                            .child(tr(lang, StrKey::TrashPurge)),
                    ),
            );

        list = list.child(card);
    }

    v_flex()
        .flex_1()
        .min_h_0()
        .child(header)
        .child(list)
        .into_any_element()
}

/// Render the opaque, shadow-free [`ConfirmDialog`] when a destructive Trash action awaits confirmation.
pub fn render_trash_confirm_dialog(
    shell: &AppShell,
    cx: &mut Context<AppShell>,
) -> Option<AnyElement> {
    let pending = shell.trash_state.pending_confirm.clone()?;
    let lang = shell.language();
    let (title, body, confirm_label) = match &pending {
        TrashConfirmAction::MoveFamiliesToTrash { families } => (
            tr(lang, StrKey::TrashConfirmMoveTitle).to_owned(),
            fmt_trash_confirm_move_body(lang, families.len()),
            tr(lang, StrKey::TrashConfirmMoveButton).to_owned(),
        ),
        TrashConfirmAction::PermanentDelete { family_name, .. } => (
            tr(lang, StrKey::TrashConfirmDeleteTitle).to_owned(),
            fmt_trash_confirm_delete_body(lang, family_name),
            tr(lang, StrKey::TrashPurge).to_owned(),
        ),
        TrashConfirmAction::EmptyAll { count } => (
            tr(lang, StrKey::TrashConfirmEmptyTitle).to_owned(),
            fmt_trash_confirm_empty_body(lang, *count),
            tr(lang, StrKey::TrashEmptyButton).to_owned(),
        ),
    };

    let confirm_entity = cx.entity().clone();
    let cancel_entity = cx.entity().clone();
    let action_for_confirm = pending;

    Some(
        ConfirmDialog::new(
            "trash-confirm-dialog",
            title,
            body,
            shell.trash_state.dialog_focus.clone(),
        )
        .confirm_label(confirm_label)
        .cancel_label(tr(lang, StrKey::CommonCancel))
        .return_focus(Some(shell.browser_or_preview_focus().clone()))
        .danger(true)
        .on_confirm(move |_, cx| {
            let action = action_for_confirm.clone();
            confirm_entity.update(cx, |this, cx| {
                this.trash_state.pending_confirm = None;
                execute_confirmed_trash_action(this, action, cx);
            });
        })
        .on_cancel(move |_, cx| {
            cancel_entity.update(cx, |this, cx| {
                this.trash_state.pending_confirm = None;
                cx.notify();
            });
        })
        .into_any_element(),
    )
}

// ---------------------------------------------------------------------------
// Pure formatting & summary helpers
// ---------------------------------------------------------------------------

pub fn extract_external_paths(paths: &ExternalPaths) -> Vec<PathBuf> {
    paths.paths().to_vec()
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / MB)
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / KB)
    } else {
        format!("{bytes} B")
    }
}

pub fn format_trashed_date(rfc3339: &str) -> String {
    let trimmed = rfc3339.trim();
    if trimmed.len() >= 16 && trimmed.as_bytes()[10] == b'T' {
        format!("{} {}", &trimmed[0..10], &trimmed[11..16])
    } else {
        trimmed.to_owned()
    }
}

#[cfg(test)]
pub fn summarize_import_result(res: &ImportFontsResult) -> String {
    summarize_import_result_for_lang(res, LanguagePref::ZhCn)
}

pub fn summarize_import_result_for_lang(res: &ImportFontsResult, lang: LanguagePref) -> String {
    let imported = res.report.imported.len();
    let duplicates = res.report.duplicates.len();
    let skipped = res.report.skipped.len();
    let errors = res.report.errors.len();
    match lang {
        LanguagePref::ZhCn => {
            format!(
                "已导入 {imported} 个字体文件（重复 {duplicates}，跳过 {skipped}，错误 {errors}）"
            )
        }
        LanguagePref::En => {
            format!(
                "Imported {imported} font file(s) ({duplicates} duplicates, {skipped} skipped, {errors} errors)"
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use font_core::importer::{DuplicateEntry, ImportReport, ImportedFile, SkippedEntry};
    use font_core::model::FontFormat;
    use gpui_kit::ExternalPaths;
    use smallvec::smallvec;
    use wfm::ImportFontsResult;

    use super::{
        extract_external_paths, format_bytes, format_trashed_date, summarize_import_result,
    };

    #[test]
    fn format_bytes_and_date_produce_clean_display_strings() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2.0 KB");
        assert_eq!(format_bytes(3 * 1024 * 1024), "3.0 MB");
        assert_eq!(
            format_trashed_date("2026-12-10T14:25:33.123456+00:00"),
            "2026-12-10 14:25"
        );
    }

    #[test]
    fn summarize_import_result_and_extract_external_paths() {
        let paths = ExternalPaths(smallvec![
            PathBuf::from("Alpha.ttf"),
            PathBuf::from("Pack.zip")
        ]);
        assert_eq!(
            extract_external_paths(&paths),
            vec![PathBuf::from("Alpha.ttf"), PathBuf::from("Pack.zip")]
        );

        let res = ImportFontsResult {
            library_id: "default".into(),
            library_path: PathBuf::from("Library"),
            report: ImportReport {
                imported: vec![ImportedFile {
                    source_path: PathBuf::from("Alpha.ttf"),
                    destination_path: PathBuf::from("Library/Alpha.ttf"),
                    format: FontFormat::Ttf,
                    families: vec!["Alpha".into()],
                    face_count: 1,
                    file_size: 1024,
                }],
                skipped: vec![SkippedEntry {
                    source: "README.txt".into(),
                    reason: "not a font".into(),
                }],
                duplicates: vec![DuplicateEntry {
                    source: "Dup.ttf".into(),
                    existing_path: PathBuf::from("Library/Dup.ttf"),
                }],
                errors: vec![],
            },
            scan: None,
        };
        assert_eq!(
            summarize_import_result(&res),
            "已导入 1 个字体文件（重复 1，跳过 1，错误 0）"
        );
    }
}
