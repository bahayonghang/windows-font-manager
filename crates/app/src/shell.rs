//! Main window shell: title bar, sidebar, live-preview toolbar, and virtualized font views.
//!
//! Connects directly to [`wfm::FontService`] (`ADR-0005`) and [`PreviewCache`] (`ADR-0006`):
//! reads cached SQLite state immediately on startup, runs one incremental scan on a
//! background executor thread, rasterizes visible previews off the UI thread into a
//! bounded 64 MiB LRU cache, and refreshes the UI only when background work completes
//! (zero idle timers).

use std::collections::HashSet;
use std::sync::Arc;

use font_core::activator::ActivationMode;
use font_core::curation::{CollectionRecord, TagRecord, normalize_family_key};
use font_core::db::FamilyScope;
use font_core::model::{
    AppearanceConfig, FamilySummary, FontFormat, LicenseVerdict, StatusSummary, TagColorKey,
};
use font_core::query::{LicenseCoverage, LicenseFilter, ScopeCounts, SortOrder};
use font_core::raster::{DEFAULT_CJK_PREVIEW_TEXT, DEFAULT_LATIN_PREVIEW_TEXT};
use font_core::snapshot::{SnapshotApplyMode, SnapshotSummary};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::component::{TitleBar, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use wfm::{
    FontService, HttpServerHandle, IpcServerHandle, MAX_LIMIT, PageParams, ServiceError,
    generate_bearer_token,
};

use crate::material;
use crate::preview_cache::{DEFAULT_CACHE_BYTES, PreviewCache};
use crate::theme::{self, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XL, SPACE_XS, TypeScale, UiTheme};
use crate::views::collections::{
    CurationModalKind, render_collections_section, render_curation_modal, render_tags_section,
};
use crate::views::compare::{
    CompareState, CompareToggleOutcome, MAX_COMPARE_FAMILIES, render_compare_view,
};
use crate::views::detail_panel::{
    DEFAULT_DETAIL_WIDTH, DetailPanelState, open_detail_for_family, refresh_open_detail,
    render_detail_panel, resized_detail_width,
};
use crate::views::filter_popover::{FilterState, render_filter_popover, render_sort_popover};
use crate::views::settings::{
    SettingsState, handle_settings_capture_key_down, handle_settings_key_down, refresh_audit_log,
    render_settings_confirm_dialog, render_settings_view, toggle_settings,
};
use crate::views::snapshots::render_snapshots_section;
use crate::views::specimen_wall::{SpecimenWallState, render_specimen_wall};
use crate::views::toolbar::{MAX_PREVIEW_SIZE, MIN_PREVIEW_SIZE, render_toolbar};
use crate::views::trash::{
    TrashAndLibraryState, handle_external_paths_drop, move_families_to_trash, render_import_button,
    render_library_switcher, render_trash_confirm_dialog, render_trash_view,
};
use crate::views::{ViewMode, font_grid, font_list};

/// Sidebar destinations. Mirrors the browse scopes in `GLOSSARY.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nav {
    Library,
    Favorites,
    RecentImports,
    Active,
    SessionActive,
    Inactive,
    System,
    Trash,
}

impl Nav {
    const BROWSE: [Nav; 7] = [
        Nav::Library,
        Nav::Favorites,
        Nav::RecentImports,
        Nav::Active,
        Nav::SessionActive,
        Nav::Inactive,
        Nav::System,
    ];

    fn label(self) -> &'static str {
        match self {
            Nav::Library => "全部字体",
            Nav::Favorites => "收藏",
            Nav::RecentImports => "最近导入",
            Nav::Active => "已激活",
            Nav::SessionActive => "会话激活",
            Nav::Inactive => "已停用",
            Nav::System => "系统字体",
            Nav::Trash => "回收站",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Nav::Library => "nav-library",
            Nav::Favorites => "nav-favorites",
            Nav::RecentImports => "nav-recent-imports",
            Nav::Active => "nav-active",
            Nav::SessionActive => "nav-session-active",
            Nav::Inactive => "nav-inactive",
            Nav::System => "nav-system",
            Nav::Trash => "nav-trash",
        }
    }

    fn scope(self) -> Option<FamilyScope> {
        match self {
            Nav::Library => Some(FamilyScope::All),
            Nav::Favorites => Some(FamilyScope::Favorites),
            Nav::RecentImports => Some(FamilyScope::RecentImports),
            Nav::Active => Some(FamilyScope::Active),
            Nav::SessionActive => Some(FamilyScope::SessionActive),
            Nav::Inactive => Some(FamilyScope::Inactive),
            Nav::System => Some(FamilyScope::System),
            Nav::Trash => None,
        }
    }

    fn count(self, counts: &ScopeCounts) -> usize {
        match self {
            Nav::Library => counts.all,
            Nav::Favorites => counts.favorites,
            Nav::RecentImports => counts.recent_imports,
            Nav::Active => counts.active,
            Nav::SessionActive => counts.session_active,
            Nav::Inactive => counts.inactive,
            Nav::System => counts.system,
            Nav::Trash => counts.trash,
        }
    }
}

/// Snapshot loaded from `FontService` for one UI view state.
struct LoadedSnapshot {
    status: StatusSummary,
    scope_counts: ScopeCounts,
    families: Vec<FamilySummary>,
    collections: Vec<CollectionRecord>,
    tags: Vec<TagRecord>,
    snapshots: Vec<SnapshotSummary>,
    coverage: LicenseCoverage,
}

/// Page through `FontService::list_families` without bypassing service limits.
fn load_snapshot(
    service: &FontService,
    nav: Nav,
    search: &str,
    filter_state: &FilterState,
) -> Result<LoadedSnapshot, ServiceError> {
    load_snapshot_filtered(service, nav, search, filter_state, None, None)
}

fn load_snapshot_filtered(
    service: &FontService,
    nav: Nav,
    search: &str,
    filter_state: &FilterState,
    collection_filter: Option<&str>,
    tag_filter: Option<&str>,
) -> Result<LoadedSnapshot, ServiceError> {
    let status = service.status()?;
    let scope_counts = service.scope_counts()?;
    let collections = service.list_collections().unwrap_or_default();
    let tags = service.list_tags().unwrap_or_default();
    let snapshots = service
        .list_snapshots(false)
        .map(|s| s.snapshots)
        .unwrap_or_default();

    let Some(scope) = nav.scope() else {
        return Ok(LoadedSnapshot {
            status,
            scope_counts,
            families: Vec::new(),
            collections,
            tags,
            snapshots,
            coverage: LicenseCoverage::default(),
        });
    };

    let filter = filter_state.to_family_filter(scope, search);

    let mut families = Vec::new();
    let mut offset = 0usize;
    let coverage = loop {
        let page =
            service.list_families(&filter, PageParams::new(Some(MAX_LIMIT), Some(offset)))?;
        let cov = page.coverage;
        let has_more = page.has_more;
        let next_offset = page.next_offset;
        families.extend(page.into_items());
        match next_offset {
            Some(next) if has_more => offset = next,
            _ => break cov,
        }
    };

    if let Some(col_name) = collection_filter
        && let Some(col) = collections
            .iter()
            .find(|c| c.name.eq_ignore_ascii_case(col_name))
    {
        let allowed: HashSet<String> = col
            .families
            .iter()
            .map(|f| normalize_family_key(f))
            .collect();
        families.retain(|f| allowed.contains(&normalize_family_key(&f.family)));
    }

    if let Some(tag_name) = tag_filter {
        families.retain(|f| f.tags.iter().any(|t| t.eq_ignore_ascii_case(tag_name)));
    }

    Ok(LoadedSnapshot {
        status,
        scope_counts,
        families,
        collections,
        tags,
        snapshots,
        coverage,
    })
}

pub struct AppShell {
    nav: Nav,
    view_mode: ViewMode,
    search: Entity<InputState>,
    search_query: String,
    preview_input: Entity<InputState>,
    preview_text: String,
    size_slider: Entity<SliderState>,
    preview_size: f32,
    filter_state: FilterState,
    contains_chars_input: Entity<InputState>,
    opentype_feature_input: Entity<InputState>,
    filter_popover_anchor: Option<Point<Pixels>>,
    sort_popover_anchor: Option<Point<Pixels>>,
    filter_popover_focus: FocusHandle,
    sort_popover_focus: FocusHandle,
    filter_trigger_focus: FocusHandle,
    sort_trigger_focus: FocusHandle,
    service: Option<Arc<FontService>>,
    status: StatusSummary,
    scope_counts: ScopeCounts,
    coverage: LicenseCoverage,
    families: Vec<FamilySummary>,
    collections: Vec<CollectionRecord>,
    tags: Vec<TagRecord>,
    snapshots: Vec<SnapshotSummary>,
    active_collection_filter: Option<String>,
    active_tag_filter: Option<String>,
    modal_kind: Option<CurationModalKind>,
    modal_input: Entity<InputState>,
    modal_tag_color: TagColorKey,
    selected_family: Option<String>,
    selected_families: HashSet<String>,
    preview_cache: PreviewCache,
    scanning: bool,
    last_notice: Option<String>,
    last_error: Option<String>,
    pub(crate) trash_state: TrashAndLibraryState,
    pub(crate) detail_state: DetailPanelState,
    pub(crate) specimen_state: SpecimenWallState,
    pub(crate) compare_state: CompareState,
    pub(crate) settings_state: SettingsState,
    http_server: Option<HttpServerHandle>,
    _ipc_server: Option<IpcServerHandle>,
    _appearance: Subscription,
    _activation: Subscription,
    _search_sub: Subscription,
    _preview_sub: Subscription,
    _slider_sub: Subscription,
    _contains_chars_sub: Subscription,
    _opentype_feature_sub: Subscription,
}

impl AppShell {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Moment 1: sync DWM immersive dark mode before the first frame paints.
        let initial_dark = cx.global::<UiTheme>().tokens.mode.is_dark();
        material::sync_dwm_dark_mode(window, initial_dark);

        let initial_filter = FilterState::default();
        let (
            service,
            status,
            scope_counts,
            families,
            collections,
            tags,
            snapshots,
            coverage,
            last_error,
            initial_appearance,
        ) = match FontService::open_default() {
            Ok(svc) => {
                let appearance_cfg = svc.config().appearance.clone();
                let svc = Arc::new(svc);
                match load_snapshot(&svc, Nav::Library, "", &initial_filter) {
                    Ok(snap) => (
                        Some(svc),
                        snap.status,
                        snap.scope_counts,
                        snap.families,
                        snap.collections,
                        snap.tags,
                        snap.snapshots,
                        snap.coverage,
                        None,
                        appearance_cfg,
                    ),
                    Err(err) => (
                        Some(svc),
                        StatusSummary::default(),
                        ScopeCounts::default(),
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                        LicenseCoverage::default(),
                        Some(err.to_string()),
                        appearance_cfg,
                    ),
                }
            }
            Err(err) => (
                None,
                StatusSummary::default(),
                ScopeCounts::default(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                LicenseCoverage::default(),
                Some(err.to_string()),
                AppearanceConfig::default(),
            ),
        };

        let initial_preview_text = initial_appearance.preview_text;
        let initial_preview_size =
            (initial_appearance.preview_size as f32).clamp(MIN_PREVIEW_SIZE, MAX_PREVIEW_SIZE);

        let search = cx.new(|cx| InputState::new(window, cx).placeholder("搜索字体 / PostScript"));
        let modal_input = cx.new(|cx| InputState::new(window, cx).placeholder("输入名称…"));
        let preview_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("输入预览文本…")
                .default_value(initial_preview_text.clone())
        });
        let contains_chars_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("例如：永和九年"));
        let opentype_feature_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("例如：liga, tnum, smcp"));
        let size_slider = cx.new(|_| {
            SliderState::new()
                .min(MIN_PREVIEW_SIZE)
                .max(MAX_PREVIEW_SIZE)
                .step(1.0)
                .default_value(initial_preview_size)
        });

        // Moment 2: follow system light/dark switches and re-sync DWM dark mode.
        let appearance = window.observe_window_appearance(|window, cx| {
            let ui = cx.global::<UiTheme>();
            let config = ui.appearance.clone();
            let facts = ui.facts;
            theme::apply_appearance(window, cx, &config, &facts);
        });
        // Moment 3: re-sync DWM dark mode whenever window activation changes.
        let activation = cx.observe_window_activation(window, |_this, window, cx| {
            let is_dark = cx.global::<UiTheme>().tokens.mode.is_dark();
            material::sync_dwm_dark_mode(window, is_dark);
        });

        let search_sub = cx.subscribe(&search, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.search_query = input.read(cx).value().to_string();
                this.reload_cached();
                this.preview_cache.bump_generation();
                cx.notify();
            }
        });

        let preview_sub = cx.subscribe(&preview_input, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.preview_text = input.read(cx).value().to_string();
                this.preview_cache.bump_generation();
                cx.notify();
            }
        });

        let contains_chars_sub = cx.subscribe(
            &contains_chars_input,
            |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.filter_state.contains_chars = input.read(cx).value().to_string();
                    this.reload_cached();
                    this.preview_cache.bump_generation();
                    cx.notify();
                }
            },
        );

        let opentype_feature_sub = cx.subscribe(
            &opentype_feature_input,
            |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.filter_state.opentype_feature = input.read(cx).value().to_string();
                    this.reload_cached();
                    this.preview_cache.bump_generation();
                    cx.notify();
                }
            },
        );

        let slider_sub = cx.subscribe(&size_slider, |this, _, event: &SliderEvent, cx| {
            let next_val = match event {
                SliderEvent::Change(val) | SliderEvent::Release(val) => {
                    val.end().round().clamp(MIN_PREVIEW_SIZE, MAX_PREVIEW_SIZE)
                }
            };
            if (this.preview_size - next_val).abs() >= 0.5 {
                this.preview_size = next_val;
                this.preview_cache.bump_generation();
                cx.notify();
            }
        });

        let (preview_cache, completed_queue) = PreviewCache::new(DEFAULT_CACHE_BYTES);

        // Single event-driven completion bridge: parks on Condvar when idle (zero polling timers).
        cx.spawn(async move |this, cx| {
            loop {
                let batch = cx
                    .background_executor()
                    .spawn({
                        let q = completed_queue.clone();
                        async move { q.wait_drain_blocking() }
                    })
                    .await;
                let Some(batch) = batch else {
                    break;
                };
                let updated = this.update(cx, |shell, cx| {
                    shell.preview_cache.ingest_completed(batch);
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();

        let selected_family = families.first().map(|f| f.family.clone());
        let mut selected_families = HashSet::new();
        if let Some(ref f) = selected_family {
            selected_families.insert(f.clone());
        }

        let initial_http_port = service
            .as_deref()
            .map(|svc| svc.config().http_api.port)
            .unwrap_or_else(|| font_core::model::HttpApiConfig::default().port);
        let initial_http_enabled = service
            .as_deref()
            .is_some_and(|svc| svc.config().http_api.enabled);
        let trash_state = TrashAndLibraryState::new(service.as_deref(), cx);
        let detail_state = DetailPanelState::new(window, cx);
        let specimen_state = SpecimenWallState::default();
        let compare_state = CompareState::default();
        let settings_state = SettingsState::new(initial_http_port, window, cx);

        let ipc_server = service.as_ref().and_then(|svc| {
            let (tx, rx) = std::sync::mpsc::channel::<()>();
            let rx = Arc::new(std::sync::Mutex::new(rx));
            match svc.start_ipc_server(move || {
                let _ = tx.send(());
            }) {
                Ok(handle) => {
                    cx.spawn(async move |this, cx| {
                        loop {
                            let rx_clone = Arc::clone(&rx);
                            let got_event = cx
                                .background_executor()
                                .spawn(async move {
                                    let guard = rx_clone.lock().ok()?;
                                    guard.recv().ok()?;
                                    while guard.try_recv().is_ok() {}
                                    Some(())
                                })
                                .await;
                            if got_event.is_none() {
                                break;
                            }
                            let updated = this.update(cx, |shell, cx| {
                                shell.reload_cached();
                                if shell.settings_state.open {
                                    refresh_audit_log(shell, cx);
                                }
                                shell.preview_cache.bump_generation();
                                cx.notify();
                            });
                            if updated.is_err() {
                                break;
                            }
                        }
                    })
                    .detach();
                    Some(handle)
                }
                Err(_) => None,
            }
        });

        let mut shell = Self {
            nav: Nav::Library,
            view_mode: ViewMode::Grid,
            search,
            search_query: String::new(),
            preview_input,
            preview_text: initial_preview_text,
            size_slider,
            preview_size: initial_preview_size,
            filter_state: initial_filter,
            contains_chars_input,
            opentype_feature_input,
            filter_popover_anchor: None,
            sort_popover_anchor: None,
            filter_popover_focus: cx.focus_handle(),
            sort_popover_focus: cx.focus_handle(),
            filter_trigger_focus: cx.focus_handle(),
            sort_trigger_focus: cx.focus_handle(),
            service,
            status,
            scope_counts,
            coverage,
            families,
            collections,
            tags,
            snapshots,
            active_collection_filter: None,
            active_tag_filter: None,
            modal_kind: None,
            modal_input,
            modal_tag_color: TagColorKey::Blue,
            selected_family,
            selected_families,
            preview_cache,
            scanning: false,
            last_notice: None,
            last_error,
            trash_state,
            detail_state,
            specimen_state,
            compare_state,
            settings_state,
            http_server: None,
            _ipc_server: ipc_server,
            _appearance: appearance,
            _activation: activation,
            _search_sub: search_sub,
            _preview_sub: preview_sub,
            _slider_sub: slider_sub,
            _contains_chars_sub: contains_chars_sub,
            _opentype_feature_sub: opentype_feature_sub,
        };
        shell.start_background_scan(cx);
        if initial_http_enabled {
            shell.sync_http_server(cx);
        }
        shell
    }

    pub fn families(&self) -> &[FamilySummary] {
        &self.families
    }

    pub fn all_tags(&self) -> &[TagRecord] {
        &self.tags
    }

    pub fn raw_preview_text(&self) -> &str {
        &self.preview_text
    }

    pub fn preview_size(&self) -> f32 {
        self.preview_size
    }

    pub fn preview_cache_mut(&mut self) -> &mut PreviewCache {
        &mut self.preview_cache
    }

    pub fn is_family_selected(&self, family: &str) -> bool {
        self.selected_families.contains(family)
    }

    pub fn handle_family_click(
        &mut self,
        family: String,
        modifiers: Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if modifiers.shift {
            if let (Some(anchor), Some(target_idx)) = (
                self.selected_family
                    .as_deref()
                    .and_then(|a| self.families.iter().position(|f| f.family == a)),
                self.families.iter().position(|f| f.family == family),
            ) {
                let (lo, hi) = if anchor <= target_idx {
                    (anchor, target_idx)
                } else {
                    (target_idx, anchor)
                };
                if !modifiers.control {
                    self.selected_families.clear();
                }
                for fam in &self.families[lo..=hi] {
                    self.selected_families.insert(fam.family.clone());
                }
            } else {
                self.selected_families.insert(family.clone());
                self.selected_family = Some(family);
            }
            cx.notify();
        } else if modifiers.control {
            if !self.selected_families.remove(&family) {
                self.selected_families.insert(family.clone());
                self.selected_family = Some(family);
            }
            cx.notify();
        } else {
            self.selected_families.clear();
            self.selected_families.insert(family.clone());
            self.selected_family = Some(family.clone());
            open_detail_for_family(self, &family, window, cx);
        }
    }

    pub fn open_detail_panel(
        &mut self,
        family: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_families.clear();
        self.selected_families.insert(family.clone());
        self.selected_family = Some(family.clone());
        open_detail_for_family(self, &family, window, cx);
    }

    pub fn close_detail_panel(&mut self, cx: &mut Context<Self>) {
        if self.detail_state.open_family.is_some() || self.detail_state.detail.is_some() {
            self.detail_state.open_family = None;
            self.detail_state.detail = None;
            self.detail_state.resize_drag = None;
            cx.notify();
        }
    }

    pub fn begin_detail_resize(&mut self, start_x: f32, cx: &mut Context<Self>) {
        self.detail_state.resize_drag = Some((start_x, self.detail_state.width));
        cx.notify();
    }

    pub fn reset_detail_width(&mut self, cx: &mut Context<Self>) {
        self.detail_state.resize_drag = None;
        self.detail_state.width = DEFAULT_DETAIL_WIDTH;
        cx.notify();
    }

    pub fn set_family_license_override(
        &mut self,
        family: String,
        verdict: Option<LicenseVerdict>,
        cx: &mut Context<Self>,
    ) {
        let Some(ref svc) = self.service else {
            return;
        };
        let reason = verdict.map(|_| "用户手动设置".to_owned());
        match svc.set_license_override(&family, verdict, reason) {
            Ok(assessment) => {
                self.last_notice = Some(if verdict.is_some() {
                    format!(
                        "已手动更新「{family}」授权为：{}",
                        assessment.verdict.as_str()
                    )
                } else {
                    format!("已恢复「{family}」自动授权判定")
                });
                self.last_error = None;
                self.reload_cached();
            }
            Err(err) => {
                self.last_error = Some(err.to_string());
            }
        }
        cx.notify();
    }

    pub fn toggle_family_tag(
        &mut self,
        family: String,
        tag_name: String,
        currently_attached: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(ref svc) = self.service else {
            return;
        };
        let res = if currently_attached {
            svc.detach_tag(&family, &tag_name)
        } else {
            svc.attach_tag(&family, &tag_name)
        };
        match res {
            Ok(_) => {
                self.last_error = None;
                self.reload_cached();
            }
            Err(err) => {
                self.last_error = Some(err.to_string());
            }
        }
        cx.notify();
    }

    pub fn cycle_specimen_face(
        &mut self,
        family: String,
        face_count: usize,
        step: isize,
        cx: &mut Context<Self>,
    ) {
        self.specimen_state.cycle_face(&family, face_count, step);
        self.preview_cache.bump_generation();
        cx.notify();
    }

    pub fn adjust_specimen_card_size(
        &mut self,
        family: String,
        delta_px: f32,
        cx: &mut Context<Self>,
    ) {
        self.specimen_state
            .adjust_font_size(&family, self.preview_size, delta_px);
        self.preview_cache.bump_generation();
        cx.notify();
    }

    pub fn reset_specimen_card_size(&mut self, family: String, cx: &mut Context<Self>) {
        self.specimen_state.reset_font_size(&family);
        self.preview_cache.bump_generation();
        cx.notify();
    }

    pub fn is_in_compare(&self, family: &str) -> bool {
        self.compare_state.contains(family)
    }

    pub fn toggle_compare_family(&mut self, family: String, cx: &mut Context<Self>) {
        match self.compare_state.toggle_family(family.clone()) {
            CompareToggleOutcome::Added => {
                self.last_notice = Some(format!(
                    "已将「{family}」加入对比（{}/{}）",
                    self.compare_state.count(),
                    MAX_COMPARE_FAMILIES
                ));
                self.last_error = None;
            }
            CompareToggleOutcome::Removed => {
                self.last_notice = Some(format!("已将「{family}」移出对比"));
                self.last_error = None;
            }
            CompareToggleOutcome::LimitReached => {
                self.last_notice = Some(format!(
                    "最多同时对比 {MAX_COMPARE_FAMILIES} 个字族，请先移除一个后再添加"
                ));
            }
        }
        cx.notify();
    }

    pub fn add_compare_family(&mut self, family: String, cx: &mut Context<Self>) {
        match self.compare_state.add_family(family.clone()) {
            CompareToggleOutcome::Added => {
                self.last_notice = Some(format!(
                    "已将「{family}」加入对比（{}/{}）",
                    self.compare_state.count(),
                    MAX_COMPARE_FAMILIES
                ));
                self.last_error = None;
            }
            CompareToggleOutcome::LimitReached => {
                self.last_notice = Some(format!("最多同时对比 {MAX_COMPARE_FAMILIES} 个字族"));
            }
            CompareToggleOutcome::Removed => {}
        }
        cx.notify();
    }

    pub fn remove_compare_family(&mut self, family: String, cx: &mut Context<Self>) {
        if self.compare_state.remove_family(&family) {
            self.last_notice = Some(format!("已将「{family}」移出对比"));
            cx.notify();
        }
    }

    pub fn clear_compare_families(&mut self, cx: &mut Context<Self>) {
        self.compare_state.clear();
        self.last_notice = Some("已清空对比列表".into());
        cx.notify();
    }

    pub fn toggle_compare_view(&mut self, cx: &mut Context<Self>) {
        self.compare_state.active = !self.compare_state.active;
        if self.compare_state.active && self.nav == Nav::Trash {
            self.nav = Nav::Library;
        }
        self.preview_cache.bump_generation();
        cx.notify();
    }

    pub fn exit_compare_view(&mut self, cx: &mut Context<Self>) {
        if self.compare_state.active {
            self.compare_state.active = false;
            self.preview_cache.bump_generation();
            cx.notify();
        }
    }

    pub fn toggle_family_activation(
        &mut self,
        family: String,
        currently_active: bool,
        mode: ActivationMode,
        cx: &mut Context<Self>,
    ) {
        let Some(ref svc) = self.service else {
            return;
        };
        let targets = [family];
        let res = if currently_active {
            svc.deactivate_fonts(&targets).map(|r| {
                if !r.skipped_system.is_empty() {
                    Some(format!(
                        "已跳过 {} 个系统字体（只读保护）",
                        r.skipped_system.len()
                    ))
                } else {
                    None
                }
            })
        } else {
            svc.activate_fonts(&targets, mode).map(|r| {
                if !r.skipped_system.is_empty() {
                    Some(format!(
                        "已跳过 {} 个系统字体（只读保护）",
                        r.skipped_system.len()
                    ))
                } else if matches!(mode, ActivationMode::Session) && r.changed {
                    Some("已启用会话激活（退出应用自动卸载）".to_string())
                } else {
                    None
                }
            })
        };
        match res {
            Ok(notice) => {
                self.last_notice = notice;
                self.last_error = None;
                self.reload_cached();
            }
            Err(err) => {
                self.last_error = Some(err.to_string());
            }
        }
        cx.notify();
    }

    pub fn batch_set_activation(
        &mut self,
        activate: bool,
        mode: ActivationMode,
        cx: &mut Context<Self>,
    ) {
        let Some(ref svc) = self.service else {
            return;
        };
        let targets: Vec<String> = self
            .families
            .iter()
            .filter(|f| self.selected_families.contains(&f.family))
            .map(|f| f.family.clone())
            .collect();
        if targets.is_empty() {
            return;
        }
        let res = if activate {
            svc.activate_fonts(&targets, mode).map(|r| {
                format!(
                    "批量激活完成：{} 项生效，{} 项已激活，{} 项系统跳过",
                    r.activated.len(),
                    r.already_active.len(),
                    r.skipped_system.len()
                )
            })
        } else {
            svc.deactivate_fonts(&targets).map(|r| {
                format!(
                    "批量停用完成：{} 项停用，{} 项已停用，{} 项系统跳过",
                    r.deactivated.len(),
                    r.already_inactive.len(),
                    r.skipped_system.len()
                )
            })
        };
        match res {
            Ok(msg) => {
                self.last_notice = Some(msg);
                self.last_error = None;
                self.reload_cached();
            }
            Err(err) => {
                self.last_error = Some(err.to_string());
            }
        }
        cx.notify();
    }

    pub fn clear_multi_selection(&mut self, cx: &mut Context<Self>) {
        self.selected_families.clear();
        if let Some(ref f) = self.selected_family {
            self.selected_families.insert(f.clone());
        }
        cx.notify();
    }

    pub fn toggle_family_favorite(&mut self, family: String, cx: &mut Context<Self>) {
        let Some(ref svc) = self.service else {
            return;
        };
        match svc.toggle_favorite(&family) {
            Ok(updated) => {
                self.last_notice = Some(if updated.favorite {
                    format!("已收藏字族「{}」", updated.family)
                } else {
                    format!("已取消收藏「{}」", updated.family)
                });
                self.last_error = None;
                self.reload_cached();
            }
            Err(err) => {
                self.last_error = Some(err.to_string());
            }
        }
        cx.notify();
    }

    #[allow(dead_code)]
    pub fn set_family_rating(&mut self, family: String, rating: u8, cx: &mut Context<Self>) {
        let Some(ref svc) = self.service else {
            return;
        };
        match svc.set_rating(&family, rating) {
            Ok(_) => {
                self.last_error = None;
                self.reload_cached();
            }
            Err(err) => {
                self.last_error = Some(err.to_string());
            }
        }
        cx.notify();
    }

    #[allow(dead_code)]
    pub fn set_family_note(&mut self, family: String, note: String, cx: &mut Context<Self>) {
        let Some(ref svc) = self.service else {
            return;
        };
        match svc.set_note(&family, &note) {
            Ok(_) => {
                self.last_notice = Some("已更新字族备注".into());
                self.last_error = None;
                self.reload_cached();
            }
            Err(err) => {
                self.last_error = Some(err.to_string());
            }
        }
        cx.notify();
    }

    pub fn open_curation_modal(
        &mut self,
        kind: CurationModalKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.modal_kind = Some(kind);
        self.modal_input = cx.new(|cx| InputState::new(window, cx).placeholder(kind.placeholder()));
        cx.notify();
    }

    pub fn close_curation_modal(&mut self, cx: &mut Context<Self>) {
        self.modal_kind = None;
        cx.notify();
    }

    pub fn set_modal_tag_color(&mut self, color: TagColorKey, cx: &mut Context<Self>) {
        self.modal_tag_color = color;
        cx.notify();
    }

    pub fn confirm_curation_modal(&mut self, cx: &mut Context<Self>) {
        let Some(kind) = self.modal_kind else {
            return;
        };
        let name = self.modal_input.read(cx).value().trim().to_owned();
        if name.is_empty() {
            self.last_error = Some("名称不能为空".into());
            cx.notify();
            return;
        }
        let Some(ref svc) = self.service else {
            return;
        };
        let res = match kind {
            CurationModalKind::CreateCollection => svc
                .create_collection(&name, None)
                .map(|c| format!("已创建分组「{}」", c.name)),
            CurationModalKind::CreateTag => svc
                .create_tag(&name, self.modal_tag_color)
                .map(|t| format!("已创建标签「{}」", t.name)),
            CurationModalKind::TakeSnapshot => svc.take_snapshot(&name, None, None).map(|r| {
                if r.overwritten {
                    format!(
                        "已覆盖快照「{}」（{} 个字重）",
                        r.snapshot.name, r.snapshot.face_count
                    )
                } else {
                    format!(
                        "已保存快照「{}」（{} 个字重）",
                        r.snapshot.name, r.snapshot.face_count
                    )
                }
            }),
        };
        match res {
            Ok(msg) => {
                self.modal_kind = None;
                self.last_notice = Some(msg);
                self.last_error = None;
                self.reload_cached();
            }
            Err(err) => {
                self.last_error = Some(err.to_string());
            }
        }
        cx.notify();
    }

    pub fn add_family_to_collection(
        &mut self,
        collection_name: String,
        family: String,
        cx: &mut Context<Self>,
    ) {
        let Some(ref svc) = self.service else {
            return;
        };
        match svc.add_to_collection(&collection_name, &family) {
            Ok(col) => {
                self.last_notice = Some(format!("已将「{family}」加入分组「{}」", col.name));
                self.last_error = None;
                self.reload_cached();
            }
            Err(err) => {
                self.last_error = Some(err.to_string());
            }
        }
        cx.notify();
    }

    pub fn toggle_collection_filter(&mut self, collection_name: String, cx: &mut Context<Self>) {
        if self
            .active_collection_filter
            .as_deref()
            .is_some_and(|c| c.eq_ignore_ascii_case(&collection_name))
        {
            self.active_collection_filter = None;
        } else {
            self.active_collection_filter = Some(collection_name);
            self.nav = Nav::Library;
        }
        self.reload_cached();
        self.preview_cache.bump_generation();
        cx.notify();
    }

    pub fn toggle_tag_filter(&mut self, tag_name: String, cx: &mut Context<Self>) {
        if self
            .active_tag_filter
            .as_deref()
            .is_some_and(|t| t.eq_ignore_ascii_case(&tag_name))
        {
            self.active_tag_filter = None;
        } else {
            self.active_tag_filter = Some(tag_name);
            self.nav = Nav::Library;
        }
        self.reload_cached();
        self.preview_cache.bump_generation();
        cx.notify();
    }

    pub fn apply_collection(
        &mut self,
        collection_name: String,
        mode: SnapshotApplyMode,
        cx: &mut Context<Self>,
    ) {
        let Some(ref svc) = self.service else {
            return;
        };
        let res = match mode {
            SnapshotApplyMode::Switch => svc.switch_collection(&collection_name),
            SnapshotApplyMode::Merge => svc.merge_collection(&collection_name),
        };
        match res {
            Ok(r) => {
                let safety_suffix = r
                    .safety_snapshot
                    .as_deref()
                    .map(|s| format!("（已自动保存安全快照：{s}）"))
                    .unwrap_or_default();
                self.last_notice = Some(format!(
                    "分组「{}」已{}：激活 {}、停用 {}{}",
                    r.collection,
                    if mode == SnapshotApplyMode::Switch {
                        "切换"
                    } else {
                        "合并"
                    },
                    r.activated.len(),
                    r.deactivated.len(),
                    safety_suffix
                ));
                self.last_error = None;
                self.reload_cached();
            }
            Err(err) => {
                self.last_error = Some(err.to_string());
            }
        }
        cx.notify();
    }

    pub fn delete_collection(&mut self, collection_name: String, cx: &mut Context<Self>) {
        let Some(ref svc) = self.service else {
            return;
        };
        match svc.delete_collection(&collection_name) {
            Ok(()) => {
                if self
                    .active_collection_filter
                    .as_deref()
                    .is_some_and(|c| c.eq_ignore_ascii_case(&collection_name))
                {
                    self.active_collection_filter = None;
                }
                self.last_notice = Some(format!("已删除分组「{collection_name}」"));
                self.last_error = None;
                self.reload_cached();
            }
            Err(err) => {
                self.last_error = Some(err.to_string());
            }
        }
        cx.notify();
    }

    pub fn apply_snapshot(
        &mut self,
        snapshot_name: String,
        mode: SnapshotApplyMode,
        cx: &mut Context<Self>,
    ) {
        let Some(ref svc) = self.service else {
            return;
        };
        match svc.apply_snapshot(&snapshot_name, mode) {
            Ok(r) => {
                let safety_suffix = r
                    .safety_snapshot
                    .as_deref()
                    .map(|s| format!("（已自动保存安全快照：{s}）"))
                    .unwrap_or_default();
                self.last_notice = Some(format!(
                    "快照「{}」已{}：激活 {}、停用 {}、缺失 {}{}",
                    r.snapshot,
                    if mode == SnapshotApplyMode::Switch {
                        "切换"
                    } else {
                        "合并"
                    },
                    r.activated.len(),
                    r.deactivated.len(),
                    r.missing_files.len(),
                    safety_suffix
                ));
                self.last_error = None;
                self.reload_cached();
            }
            Err(err) => {
                self.last_error = Some(err.to_string());
            }
        }
        cx.notify();
    }

    pub fn delete_snapshot(&mut self, snapshot_name: String, cx: &mut Context<Self>) {
        let Some(ref svc) = self.service else {
            return;
        };
        match svc.delete_snapshot(&snapshot_name) {
            Ok(deleted) => {
                self.last_notice = Some(format!("已删除快照「{}」", deleted.name));
                self.last_error = None;
                self.reload_cached();
            }
            Err(err) => {
                self.last_error = Some(err.to_string());
            }
        }
        cx.notify();
    }

    pub fn set_view_mode(&mut self, mode: ViewMode, cx: &mut Context<Self>) {
        if self.view_mode != mode || self.compare_state.active {
            self.view_mode = mode;
            self.compare_state.active = false;
            self.preview_cache.bump_generation();
            cx.notify();
        }
    }

    pub fn toggle_filter_popover(
        &mut self,
        click_pos: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sort_popover_anchor = None;
        if self.filter_popover_anchor.is_some() {
            self.filter_popover_anchor = None;
        } else {
            self.filter_popover_anchor = Some(Point::new(click_pos.x, click_pos.y + px(16.)));
            window.focus(&self.filter_popover_focus, cx);
        }
        cx.notify();
    }

    pub fn toggle_sort_popover(
        &mut self,
        click_pos: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.filter_popover_anchor = None;
        if self.sort_popover_anchor.is_some() {
            self.sort_popover_anchor = None;
        } else {
            self.sort_popover_anchor = Some(Point::new(click_pos.x, click_pos.y + px(16.)));
            window.focus(&self.sort_popover_focus, cx);
        }
        cx.notify();
    }

    pub fn close_popovers(&mut self, cx: &mut Context<Self>) {
        if self.filter_popover_anchor.is_some() || self.sort_popover_anchor.is_some() {
            self.filter_popover_anchor = None;
            self.sort_popover_anchor = None;
            cx.notify();
        }
    }

    pub fn toggle_format_filter(&mut self, fmt: FontFormat, cx: &mut Context<Self>) {
        self.filter_state.format = if self.filter_state.format == Some(fmt) {
            None
        } else {
            Some(fmt)
        };
        self.reload_cached();
        self.preview_cache.bump_generation();
        cx.notify();
    }

    pub fn toggle_variable_filter(&mut self, cx: &mut Context<Self>) {
        self.filter_state.variable_only = !self.filter_state.variable_only;
        self.reload_cached();
        self.preview_cache.bump_generation();
        cx.notify();
    }

    pub fn toggle_script_filter(&mut self, script: &'static str, cx: &mut Context<Self>) {
        let already = self
            .filter_state
            .script
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case(script));
        self.filter_state.script = if already {
            None
        } else {
            Some(script.to_owned())
        };
        self.reload_cached();
        self.preview_cache.bump_generation();
        cx.notify();
    }

    pub fn toggle_license_filter(&mut self, license: LicenseFilter, cx: &mut Context<Self>) {
        self.filter_state.license = if self.filter_state.license == Some(license) {
            None
        } else {
            Some(license)
        };
        self.reload_cached();
        self.preview_cache.bump_generation();
        cx.notify();
    }

    pub fn set_sort_order(&mut self, order: SortOrder, cx: &mut Context<Self>) {
        self.filter_state.sort = order;
        self.sort_popover_anchor = None;
        self.reload_cached();
        self.preview_cache.bump_generation();
        cx.notify();
    }

    pub fn clear_all_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter_state.clear_filters();
        self.contains_chars_input
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.opentype_feature_input
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.reload_cached();
        self.preview_cache.bump_generation();
        cx.notify();
    }

    /// Resolve effective Preview text: user input if non-empty, otherwise script-aware default.
    pub fn effective_preview_text(&self, family: &FamilySummary) -> String {
        let trimmed = self.preview_text.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
        if family.localized_family.is_some() {
            DEFAULT_CJK_PREVIEW_TEXT.to_owned()
        } else {
            DEFAULT_LATIN_PREVIEW_TEXT.to_owned()
        }
    }

    fn apply_zoom_delta(&mut self, delta_px: f32, window: &mut Window, cx: &mut Context<Self>) {
        let next = (self.preview_size + delta_px)
            .round()
            .clamp(MIN_PREVIEW_SIZE, MAX_PREVIEW_SIZE);
        if (next - self.preview_size).abs() >= 0.5 {
            self.preview_size = next;
            self.size_slider
                .update(cx, |slider, cx| slider.set_value(next, window, cx));
            self.preview_cache.bump_generation();
            cx.notify();
        }
    }

    pub(crate) fn service_arc(&self) -> Option<Arc<FontService>> {
        self.service.clone()
    }

    pub(crate) fn set_notice(&mut self, msg: Option<String>) {
        self.last_notice = msg;
    }

    pub(crate) fn set_error(&mut self, msg: Option<String>) {
        self.last_error = msg;
    }

    pub(crate) fn last_notice(&self) -> Option<&str> {
        self.last_notice.as_deref()
    }

    pub(crate) fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub(crate) fn http_running_port(&self) -> Option<u16> {
        self.http_server.as_ref().map(|h| h.port())
    }

    /// Synchronize the live `127.0.0.1` [`HttpServerHandle`] against persisted `config.json`.
    ///
    /// Starts, stops, or restarts the server immediately, bridging external mutations back to
    /// GPUI via a single event-driven channel (zero idle polling timers).
    pub(crate) fn sync_http_server(&mut self, cx: &mut Context<Self>) {
        let was_running = self.http_server.take().is_some();
        let Some(svc) = self.service.clone() else {
            cx.notify();
            return;
        };
        let mut http_cfg = svc.config().http_api;
        if !http_cfg.enabled {
            if was_running {
                self.last_notice = Some("已停止本地 127.0.0.1 HTTP API 服务".into());
                self.last_error = None;
            }
            cx.notify();
            return;
        }

        let token = match http_cfg
            .token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(existing) => existing.to_owned(),
            None => {
                let generated = generate_bearer_token();
                http_cfg.token = Some(generated.clone());
                let _ = svc.update_http_api_config(http_cfg.clone());
                generated
            }
        };

        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let rx = Arc::new(std::sync::Mutex::new(rx));
        match HttpServerHandle::start(
            Arc::clone(&svc),
            http_cfg.port,
            token,
            Arc::new(move || {
                let _ = tx.send(());
            }),
        ) {
            Ok(handle) => {
                let bound_port = handle.port();
                self.http_server = Some(handle);
                self.last_notice = Some(format!(
                    "本地 HTTP API 与 Streamable MCP 已监听 127.0.0.1:{bound_port}"
                ));
                self.last_error = None;

                cx.spawn(async move |this, cx| {
                    loop {
                        let rx_clone = Arc::clone(&rx);
                        let got_event = cx
                            .background_executor()
                            .spawn(async move {
                                let guard = rx_clone.lock().ok()?;
                                guard.recv().ok()?;
                                while guard.try_recv().is_ok() {}
                                Some(())
                            })
                            .await;
                        if got_event.is_none() {
                            break;
                        }
                        let updated = this.update(cx, |shell, cx| {
                            shell.reload_cached();
                            if shell.settings_state.open {
                                refresh_audit_log(shell, cx);
                            }
                            shell.preview_cache.bump_generation();
                            cx.notify();
                        });
                        if updated.is_err() {
                            break;
                        }
                    }
                })
                .detach();
            }
            Err(err) => {
                http_cfg.enabled = false;
                let _ = svc.update_http_api_config(http_cfg);
                self.last_error = Some(format!("启动本地 HTTP API 失败：{err}"));
            }
        }
        cx.notify();
    }

    pub(crate) fn bump_preview_generation(&mut self) {
        self.preview_cache.bump_generation();
    }

    pub(crate) fn reload_cached(&mut self) {
        let Some(ref svc) = self.service else {
            return;
        };
        self.trash_state.refresh_from_service(svc);
        match load_snapshot_filtered(
            svc,
            self.nav,
            &self.search_query,
            &self.filter_state,
            self.active_collection_filter.as_deref(),
            self.active_tag_filter.as_deref(),
        ) {
            Ok(snap) => {
                self.status = snap.status;
                self.scope_counts = snap.scope_counts;
                self.families = snap.families;
                self.collections = snap.collections;
                self.tags = snap.tags;
                self.snapshots = snap.snapshots;
                self.coverage = snap.coverage;
                if self
                    .selected_family
                    .as_deref()
                    .is_none_or(|sel| !self.families.iter().any(|f| f.family == sel))
                {
                    self.selected_family = self.families.first().map(|f| f.family.clone());
                }
                self.last_error = None;
            }
            Err(err) => {
                self.last_error = Some(err.to_string());
            }
        }
        self.specimen_state.invalidate_face_cache();
        self.compare_state.invalidate_cache();
        refresh_open_detail(self);
    }

    pub fn start_background_scan(&mut self, cx: &mut Context<Self>) {
        if self.scanning {
            return;
        }
        let Some(svc) = self.service.clone() else {
            return;
        };
        self.scanning = true;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let scan_res = cx
                .background_executor()
                .spawn(async move {
                    let _ = svc.reconcile_startup();
                    svc.scan()
                })
                .await;

            let _ = this.update(cx, |shell, cx| {
                shell.scanning = false;
                match scan_res {
                    Ok(_) => {
                        shell.reload_cached();
                        shell.preview_cache.bump_generation();
                    }
                    Err(err) => {
                        shell.last_error = Some(err.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn nav_item(&self, nav: Nav, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.global::<UiTheme>().tokens;
        let selected = self.nav == nav;
        let hover = t.hover.color();
        let count = nav.count(&self.scope_counts);
        div()
            .id(nav.id())
            .relative()
            .h(px(36.))
            .px(px(SPACE_MD))
            .flex()
            .items_center()
            .justify_between()
            .rounded(px(theme::RADIUS_CONTROL))
            .type_body()
            .text_color(t.ink.color())
            .cursor_pointer()
            .when(selected, |el| {
                el.bg(t.selection.color()).child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(10.))
                        .bottom(px(10.))
                        .w(px(theme::SELECTION_PILL))
                        .rounded_full()
                        .bg(t.accent.color()),
                )
            })
            .when(!selected, |el| el.hover(move |s| s.bg(hover)))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if this.nav != nav
                    || this.active_collection_filter.is_some()
                    || this.active_tag_filter.is_some()
                    || this.compare_state.active
                {
                    this.nav = nav;
                    this.compare_state.active = false;
                    this.active_collection_filter = None;
                    this.active_tag_filter = None;
                    this.reload_cached();
                    this.preview_cache.bump_generation();
                    cx.notify();
                }
            }))
            .child(div().child(nav.label()))
            .child(
                div()
                    .type_meta()
                    .text_color(t.muted.color())
                    .child(count.to_string()),
            )
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = cx.global::<UiTheme>();
        let t = ui.tokens;
        let material = ui.material.label();
        let status_line = if self.scanning {
            "正在扫描字体…".to_string()
        } else {
            format!(
                "{} 字族 · {} 字重",
                self.status.total_families, self.status.total_faces
            )
        };

        let mut browse = v_flex().gap(px(2.));
        for nav in Nav::BROWSE {
            browse = browse.child(self.nav_item(nav, cx));
        }
        v_flex()
            .w(px(theme::SIDEBAR_WIDTH))
            .h_full()
            .flex_shrink_0()
            .px(px(SPACE_SM))
            .pb(px(SPACE_MD))
            .gap(px(SPACE_MD))
            .child(
                v_flex()
                    .gap(px(SPACE_SM))
                    .child(render_library_switcher(self, cx))
                    .child(render_import_button(self, cx)),
            )
            .child(browse)
            .child(
                v_flex()
                    .id("sidebar-curation-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .gap(px(SPACE_LG))
                    .child(render_collections_section(
                        &self.collections,
                        self.active_collection_filter.as_deref(),
                        cx,
                    ))
                    .child(render_tags_section(
                        &self.tags,
                        self.active_tag_filter.as_deref(),
                        cx,
                    ))
                    .child(render_snapshots_section(&self.snapshots, cx)),
            )
            .child(self.nav_item(Nav::Trash, cx))
            .child(
                v_flex()
                    .px(px(SPACE_MD))
                    .gap(px(2.))
                    .child(
                        div()
                            .type_meta()
                            .text_color(t.muted.color())
                            .child(status_line),
                    )
                    .child(
                        div()
                            .type_meta()
                            .text_color(t.muted.color())
                            .child(format!("材质：{material}")),
                    ),
            )
    }

    fn empty_state(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.global::<UiTheme>().tokens;
        let (title, body) = if self.nav == Nav::Trash {
            (
                "回收站是空的",
                "移入回收站的字体会显示在这里，可以恢复或彻底删除。",
            )
        } else if self.scanning {
            ("正在扫描字体", "正在索引系统、用户与字体库目录，请稍候…")
        } else if !self.search_query.trim().is_empty() || self.filter_state.has_active_filters() {
            (
                "没有匹配的字体",
                "尝试更换搜索词、放宽多维筛选条件或切换左侧浏览分组。",
            )
        } else {
            (
                "还没有字体",
                "当前筛选范围内没有已索引的字体，点击上方“重新扫描”以检查目录。",
            )
        };
        v_flex()
            .flex_1()
            .items_center()
            .justify_center()
            .gap(px(SPACE_SM))
            .child(div().type_title().text_color(t.ink.color()).child(title))
            .child(
                div()
                    .max_w(px(360.))
                    .type_body()
                    .text_color(t.muted.color())
                    .text_center()
                    .child(body),
            )
    }

    fn content_area(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        if self.compare_state.active {
            let inner = render_compare_view(self, window, cx);
            return self.wrap_zoom_host(inner, cx);
        }
        if self.nav == Nav::Trash {
            return render_trash_view(self, cx);
        }
        if self.families.is_empty() {
            return self.empty_state(cx).into_any_element();
        }
        let count = self.families.len();
        let inner = match self.view_mode {
            ViewMode::Grid => font_grid::render_font_grid(count, cx),
            ViewMode::List => font_list::render_font_list(count, cx),
            ViewMode::Specimen => render_specimen_wall(count, cx),
        };
        self.wrap_zoom_host(inner, cx)
    }

    fn wrap_zoom_host(&self, inner: AnyElement, cx: &mut Context<Self>) -> AnyElement {
        // Ctrl + ScrollWheel adjusts live preview size smoothly within 8..=96 px.
        div()
            .id("content-zoom-host")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .flex()
            .flex_col()
            .on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
                if !event.modifiers.control {
                    return;
                }
                let delta_px = match event.delta {
                    ScrollDelta::Lines(pt) => pt.y * 4.0,
                    ScrollDelta::Pixels(pt) => f32::from(pt.y) / 16.0,
                };
                if delta_px.abs() > 0.01 {
                    this.apply_zoom_delta(delta_px, window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(inner)
            .into_any_element()
    }
    fn render_batch_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.selected_families.len() <= 1 {
            return None;
        }
        let t = cx.global::<UiTheme>().tokens;
        let hover = t.hover.color();
        let count = self.selected_families.len();
        Some(
            h_flex()
                .px(px(SPACE_XL))
                .py(px(SPACE_SM))
                .gap(px(SPACE_SM))
                .items_center()
                .bg(t.bar_bg.color())
                .border_b_1()
                .border_color(t.divider.color())
                .child(
                    div()
                        .type_body()
                        .text_color(t.ink.color())
                        .child(format!("已选中 {count} 个字族")),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .id("batch-activate")
                        .px(px(SPACE_MD))
                        .py(px(SPACE_XS))
                        .rounded(px(theme::RADIUS_CONTROL))
                        .bg(t.accent.color())
                        .type_meta()
                        .text_color(t.on_accent.color())
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.batch_set_activation(true, ActivationMode::Persistent, cx);
                        }))
                        .child("批量激活"),
                )
                .child(
                    div()
                        .id("batch-session-activate")
                        .px(px(SPACE_MD))
                        .py(px(SPACE_XS))
                        .rounded(px(theme::RADIUS_CONTROL))
                        .bg(t.tile_bg.color())
                        .border_1()
                        .border_color(t.border.color())
                        .type_meta()
                        .text_color(t.ink.color())
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.batch_set_activation(true, ActivationMode::Session, cx);
                        }))
                        .child("会话激活"),
                )
                .child(
                    div()
                        .id("batch-deactivate")
                        .px(px(SPACE_MD))
                        .py(px(SPACE_XS))
                        .rounded(px(theme::RADIUS_CONTROL))
                        .bg(t.tile_bg.color())
                        .border_1()
                        .border_color(t.border.color())
                        .type_meta()
                        .text_color(t.ink.color())
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.batch_set_activation(false, ActivationMode::Persistent, cx);
                        }))
                        .child("批量停用"),
                )
                .child(
                    div()
                        .id("batch-trash")
                        .px(px(SPACE_MD))
                        .py(px(SPACE_XS))
                        .rounded(px(theme::RADIUS_CONTROL))
                        .bg(t.tile_bg.color())
                        .border_1()
                        .border_color(t.border.color())
                        .type_meta()
                        .text_color(t.danger.color())
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            let targets: Vec<String> = this
                                .families
                                .iter()
                                .filter(|f| this.selected_families.contains(&f.family))
                                .map(|f| f.family.clone())
                                .collect();
                            move_families_to_trash(this, targets, cx);
                        }))
                        .child("移入回收站"),
                )
                .child(
                    div()
                        .id("batch-clear")
                        .px(px(SPACE_SM))
                        .py(px(SPACE_XS))
                        .rounded(px(theme::RADIUS_CONTROL))
                        .type_meta()
                        .text_color(t.muted.color())
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.clear_multi_selection(cx);
                        }))
                        .child("取消"),
                ),
        )
    }
}

impl Drop for AppShell {
    fn drop(&mut self) {
        if let Some(ref svc) = self.service {
            let _ = svc.cleanup_session_activations();
        }
    }
}

impl Render for AppShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Release GPU textures for any LRU-evicted preview bitmaps before painting this frame.
        self.preview_cache.drain_evicted(window);

        let t = cx.global::<UiTheme>().tokens;
        let hover = t.hover.color();
        let settings_open = self.settings_state.open;
        let title_row = h_flex()
            .items_center()
            .gap(px(SPACE_MD))
            .child(
                div()
                    .type_body()
                    .text_color(t.ink.color())
                    .child("字体管理器"),
            )
            .child(
                div()
                    .id("titlebar-settings-toggle")
                    .h(px(24.))
                    .px(px(SPACE_SM))
                    .flex()
                    .items_center()
                    .rounded(px(theme::RADIUS_CONTROL))
                    .border_1()
                    .shadow_none()
                    .type_meta()
                    .cursor_pointer()
                    .when(settings_open, |el| {
                        el.bg(t.selection.color())
                            .border_color(t.accent.color())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.accent_text.color())
                    })
                    .when(!settings_open, |el| {
                        el.bg(t.tile_bg.color())
                            .border_color(t.border.color())
                            .text_color(t.ink.color())
                            .hover(move |s| s.bg(hover))
                    })
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        toggle_settings(this, window, cx);
                    }))
                    .child(if settings_open {
                        "返回字体库"
                    } else {
                        "设置"
                    }),
            );

        if settings_open {
            let settings_body = render_settings_view(self, window, cx);
            let repair_confirm = render_settings_confirm_dialog(self, cx);

            return v_flex()
                .id("app-shell-root")
                .size_full()
                .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if handle_settings_capture_key_down(this, event, window, cx) {
                        cx.stop_propagation();
                    }
                }))
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if handle_settings_key_down(this, event, window, cx) {
                        cx.stop_propagation();
                    }
                }))
                .child(TitleBar::new().child(title_row))
                .child(settings_body)
                .when_some(repair_confirm, |el, dlg| el.child(dlg));
        }

        let toolbar = render_toolbar(
            &self.search,
            &self.preview_input,
            &self.size_slider,
            self.preview_size,
            self.view_mode,
            self.scanning,
            self.filter_state.active_filter_count(),
            self.filter_popover_anchor.is_some(),
            self.filter_state.sort,
            self.sort_popover_anchor.is_some(),
            self.compare_state.count(),
            self.compare_state.active,
            &self.filter_trigger_focus,
            &self.sort_trigger_focus,
            cx,
        );
        let content = self.content_area(window, cx);
        let detail_panel = render_detail_panel(self, window, cx);
        let filter_popover = self.filter_popover_anchor.map(|anchor| {
            render_filter_popover(
                anchor,
                self.filter_popover_focus.clone(),
                self.filter_trigger_focus.clone(),
                &self.filter_state,
                self.coverage,
                &self.contains_chars_input,
                &self.opentype_feature_input,
                cx,
            )
        });
        let sort_popover = self.sort_popover_anchor.map(|anchor| {
            render_sort_popover(
                anchor,
                self.sort_popover_focus.clone(),
                self.sort_trigger_focus.clone(),
                self.filter_state.sort,
                cx,
            )
        });

        let confirm_dialog = render_trash_confirm_dialog(self, cx);
        let modal = self
            .modal_kind
            .map(|kind| render_curation_modal(kind, &self.modal_input, self.modal_tag_color, cx));

        v_flex()
            .id("app-shell-root")
            .size_full()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key.as_str() == "escape" {
                    if this.modal_kind.is_some() {
                        this.close_curation_modal(cx);
                    } else if this.filter_popover_anchor.is_some()
                        || this.sort_popover_anchor.is_some()
                    {
                        this.close_popovers(cx);
                    } else if this.detail_state.is_open() {
                        this.close_detail_panel(cx);
                    } else if this.compare_state.active {
                        this.exit_compare_view(cx);
                    }
                }
            }))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if let Some((start_x, start_width)) = this.detail_state.resize_drag {
                    if !event.dragging() {
                        this.detail_state.resize_drag = None;
                        cx.notify();
                    } else {
                        let next =
                            resized_detail_width(start_x, start_width, f32::from(event.position.x));
                        if (next - this.detail_state.width).abs() >= 0.5 {
                            this.detail_state.width = next;
                            cx.notify();
                        }
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    if this.detail_state.resize_drag.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    if this.detail_state.resize_drag.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                handle_external_paths_drop(this, paths, cx);
            }))
            .child(TitleBar::new().child(title_row))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_start()
                    .child(self.sidebar(cx))
                    .child(
                        v_flex()
                            .flex_1()
                            .h_full()
                            .min_w_0()
                            .bg(t.content_bg.color())
                            .border_t_1()
                            .border_l_1()
                            .border_color(t.border.color())
                            .rounded_tl(px(theme::RADIUS_CARD))
                            .child(toolbar)
                            .when_some(self.render_batch_bar(cx), |el, bar| el.child(bar))
                            .when_some(self.last_notice.clone(), |el, note| {
                                el.child(
                                    div()
                                        .px(px(SPACE_XL))
                                        .pb(px(SPACE_SM))
                                        .type_meta()
                                        .text_color(t.accent_text.color())
                                        .child(note),
                                )
                            })
                            .when_some(self.last_error.clone(), |el, err| {
                                el.child(
                                    div()
                                        .px(px(SPACE_XL))
                                        .pb(px(SPACE_SM))
                                        .type_meta()
                                        .text_color(t.danger.color())
                                        .child(format!("错误：{err}")),
                                )
                            })
                            .child(div().h(px(1.)).bg(t.divider.color()))
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_h_0()
                                    .w_full()
                                    .items_start()
                                    .child(content)
                                    .when_some(detail_panel, |el, panel| el.child(panel)),
                            ),
                    ),
            )
            .when_some(confirm_dialog, |el, dlg| el.child(dlg))
            .when_some(modal, |el, dialog| el.child(dialog))
            .when_some(filter_popover, |el, pop| el.child(pop))
            .when_some(sort_popover, |el, pop| el.child(pop))
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Arc;

    use font_core::activator::{ActivationMode, InMemoryFontActivator};
    use font_core::model::{Source, TagColorKey};
    use font_core::paths::DataRoot;
    use font_core::query::{LicenseFilter, SortOrder};
    use font_core::scanner::ScanSourceDir;
    use font_core::test_fixtures::{TestFontSpec, build_ttf};
    use tempfile::TempDir;
    use wfm::FontService;

    use super::{Nav, load_snapshot, load_snapshot_filtered};
    use crate::views::filter_popover::FilterState;

    #[test]
    fn load_snapshot_reads_real_scanned_families_and_sidebar_counts() {
        let tmp = TempDir::new().unwrap();
        let sys_dir = tmp.path().join("sys");
        let lib_dir = tmp.path().join("lib");
        fs::create_dir_all(&sys_dir).unwrap();
        fs::create_dir_all(&lib_dir).unwrap();

        fs::write(
            sys_dir.join("SysFont.ttf"),
            build_ttf(&TestFontSpec::regular("SysFont")),
        )
        .unwrap();
        fs::write(
            lib_dir.join("CustomFont.ttf"),
            build_ttf(
                &TestFontSpec::regular("CustomFont")
                    .with_localized_family("定制测试体")
                    .with_variable(true),
            ),
        )
        .unwrap();

        let svc = FontService::open_with_activator(
            DataRoot::new(tmp.path().join("data"), true),
            Some(vec![
                ScanSourceDir {
                    source: Source::System,
                    path: sys_dir,
                },
                ScanSourceDir {
                    source: Source::Library,
                    path: lib_dir,
                },
            ]),
            Arc::new(InMemoryFontActivator::new()),
        )
        .unwrap();
        svc.scan().unwrap();

        let default_filter = FilterState::default();
        let all = load_snapshot(&svc, Nav::Library, "", &default_filter).unwrap();
        assert_eq!(Nav::Library.count(&all.scope_counts), 2);
        assert_eq!(Nav::RecentImports.count(&all.scope_counts), 1);
        assert_eq!(Nav::System.count(&all.scope_counts), 1);
        assert_eq!(Nav::Active.count(&all.scope_counts), 1);
        assert_eq!(Nav::SessionActive.count(&all.scope_counts), 0);
        assert_eq!(Nav::Inactive.count(&all.scope_counts), 1);
        assert_eq!(all.families.len(), 2);
        assert_eq!(
            all.coverage.classified + all.coverage.unclassified,
            all.coverage.faces
        );

        // Session activate CustomFont and verify live SessionActive scope count.
        svc.activate_fonts(&["CustomFont".into()], ActivationMode::Session)
            .unwrap();
        let session = load_snapshot(&svc, Nav::SessionActive, "", &default_filter).unwrap();
        assert_eq!(Nav::SessionActive.count(&session.scope_counts), 1);
        assert_eq!(session.families.len(), 1);
        assert_eq!(session.families[0].family, "CustomFont");

        let searched = load_snapshot(&svc, Nav::Library, "定制", &default_filter).unwrap();
        assert_eq!(searched.families.len(), 1);
        assert_eq!(searched.families[0].family, "CustomFont");
        assert!(searched.families[0].has_variable);

        // Filtering by Collection and Tag works cleanly through load_snapshot_filtered.
        svc.create_collection("Poster", None).unwrap();
        svc.add_to_collection("Poster", "CustomFont").unwrap();
        svc.create_tag("Display", TagColorKey::Amber).unwrap();
        svc.attach_tag("CustomFont", "Display").unwrap();

        let by_col = load_snapshot_filtered(
            &svc,
            Nav::Library,
            "",
            &default_filter,
            Some("Poster"),
            None,
        )
        .unwrap();
        assert_eq!(by_col.families.len(), 1);
        assert_eq!(by_col.families[0].family, "CustomFont");
        assert_eq!(by_col.collections.len(), 1);

        let by_tag = load_snapshot_filtered(
            &svc,
            Nav::Library,
            "",
            &default_filter,
            None,
            Some("Display"),
        )
        .unwrap();
        assert_eq!(by_tag.families.len(), 1);
        assert_eq!(by_tag.families[0].family, "CustomFont");
        assert_eq!(by_tag.tags.len(), 1);

        let free_desc = FilterState {
            license: Some(LicenseFilter::Free),
            sort: SortOrder::NameDesc,
            ..Default::default()
        };
        assert_eq!(free_desc.active_filter_count(), 1);
        let filtered = load_snapshot(&svc, Nav::Library, "", &free_desc).unwrap();
        assert_eq!(filtered.families.len(), 2);
        assert_eq!(filtered.families[0].family, "SysFont");
    }
}
