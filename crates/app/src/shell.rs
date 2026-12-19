//! Main window shell: title bar, sidebar, live-preview toolbar, and virtualized font views.
//!
//! Connects directly to [`wfm::FontService`] (`ADR-0005`) and [`PreviewCache`] (`ADR-0006`):
//! reads cached SQLite state immediately on startup, runs one incremental scan on a
//! background executor thread, rasterizes visible previews off the UI thread into a
//! bounded 64 MiB LRU cache, and refreshes the UI only when background work completes
//! (zero idle timers).

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use font_core::activator::ActivationMode;
use font_core::curation::{CollectionRecord, TagRecord};
use font_core::db::{DesktopCatalogQuery, FamilyScope};
use font_core::export::FamilyDetail;
use font_core::model::{
    Config, FamilySummary, FontFormat, LanguagePref, LicenseVerdict, StatusSummary, SystemConfig,
    TagColorKey,
};
use font_core::paths::DataRoot;
use font_core::query::{LicenseCoverage, LicenseFilter, ScopeCounts, SortOrder};
use font_core::raster::{DEFAULT_CJK_PREVIEW_TEXT, DEFAULT_LATIN_PREVIEW_TEXT};

/// Stock mixed Latin+CJK string stored by default `AppearanceConfig`; treated as
/// empty in the GUI so script-aware per-family defaults avoid `.notdef` tofu boxes.
pub(crate) const STOCK_MIXED_PREVIEW_TEXT: &str =
    "Sphinx of black quartz, judge my vow. 永和九年，岁在癸丑。";
use font_core::snapshot::{SnapshotApplyMode, SnapshotSummary};
use gpui_kit::base::TestTextExt;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::component::{TitleBar, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use wfm::{FontService, HttpServerHandle, IpcServerHandle, ServiceError, generate_bearer_token};

use crate::i18n::{
    StrKey, fmt_compare_added, fmt_compare_limit, fmt_compare_removed, fmt_ctx_add_to_collection,
    fmt_error_banner, fmt_material_status, fmt_missing_family, fmt_selected_families,
    fmt_status_summary, fmt_tray_status, tr,
};
use crate::material;
use crate::overlays::{ContextMenu, ContextMenuItem, ContextSearchCandidate};
use crate::platform_win::{self, TrayEvent, TrayHandle, TrayMenuSnapshot, TrayPalette};
use crate::preview_cache::{DEFAULT_CACHE_BYTES, PreviewCache};
use crate::theme::{self, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XL, SPACE_XS, TypeScale, UiTheme};
use crate::views::collections::{
    CurationModalKind, render_collections_section, render_curation_modal, render_tags_section,
};
use crate::views::command_palette::{
    CommandPaletteState, close_command_palette, handle_command_palette_key, render_command_palette,
    toggle_command_palette,
};
use crate::views::compare::{
    CompareState, CompareToggleOutcome, MAX_COMPARE_FAMILIES, render_compare_view,
};
use crate::views::detail_panel::{
    DetailPanelState, open_detail_for_family, refresh_open_detail, render_detail_modal,
};
use crate::views::filter_popover::{FilterState, render_filter_popover, render_sort_popover};
use crate::views::settings::{
    SettingsState, close_settings, handle_settings_capture_key_down, handle_settings_key_down,
    refresh_audit_log, render_settings_confirm_dialog, render_settings_font_picker_popover,
    render_settings_view, toggle_http_api_enabled, toggle_settings,
};
use crate::views::shortcuts_modal::render_shortcuts_modal;
use crate::views::snapshots::render_snapshots_section;
use crate::views::specimen_wall::{SPECIMEN_WALL_COLS, SpecimenWallState, render_specimen_wall};
use crate::views::toolbar::{MAX_PREVIEW_SIZE, MIN_PREVIEW_SIZE, render_toolbar};
use crate::views::trash::{
    TrashAndLibraryState, TrashConfirmAction, handle_external_paths_drop, move_families_to_trash,
    render_import_button, render_library_switcher, render_trash_confirm_dialog, render_trash_view,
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

    fn label_for(self, lang: LanguagePref) -> &'static str {
        let key = match self {
            Nav::Library => StrKey::NavAllFonts,
            Nav::Favorites => StrKey::NavFavorites,
            Nav::RecentImports => StrKey::NavRecentImports,
            Nav::Active => StrKey::NavActive,
            Nav::SessionActive => StrKey::NavSessionActive,
            Nav::Inactive => StrKey::NavInactive,
            Nav::System => StrKey::NavSystemFonts,
            Nav::Trash => StrKey::NavTrash,
        };
        tr(lang, key)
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

/// Default debounce window (~120 ms) before firing async queries on live search/filter text edits.
pub(crate) const INPUT_DEBOUNCE_DELAY: Duration = Duration::from_millis(120);

/// Catalog view loaded from `FontService::query_desktop_catalog` for one UI view state.
pub(crate) struct LoadedCatalog {
    status: StatusSummary,
    scope_counts: ScopeCounts,
    families: Vec<FamilySummary>,
    jump_candidates: Vec<ContextSearchCandidate>,
    collections: Vec<CollectionRecord>,
    tags: Vec<TagRecord>,
    snapshots: Vec<SnapshotSummary>,
    trash_items: Vec<font_core::TrashItem>,
    coverage: LicenseCoverage,
}

impl LoadedCatalog {
    // Only the unfiltered catalog distinguishes removal from a filter change.
    fn contains_family(&self, name: &str) -> bool {
        self.jump_candidates.iter().any(|f| f.family == name)
    }
}

/// Load a consistent desktop UI catalog view in a single read-only connection checkout.
#[cfg_attr(not(test), allow(dead_code))]
fn load_catalog(
    service: &FontService,
    nav: Nav,
    search: &str,
    filter_state: &FilterState,
) -> Result<LoadedCatalog, ServiceError> {
    load_catalog_filtered(service, nav, search, filter_state, None, None)
}

fn load_catalog_filtered(
    service: &FontService,
    nav: Nav,
    search: &str,
    filter_state: &FilterState,
    collection_filter: Option<&str>,
    tag_filter: Option<&str>,
) -> Result<LoadedCatalog, ServiceError> {
    let family_filter = nav
        .scope()
        .map(|scope| filter_state.to_family_filter(scope, search));
    let cat = service.query_desktop_catalog(&DesktopCatalogQuery {
        family_filter,
        collection_name: collection_filter.map(str::to_owned),
        tag_name: tag_filter.map(str::to_owned),
    })?;
    let jump_candidates = cat
        .jump_candidates
        .into_iter()
        .map(|c| ContextSearchCandidate {
            family: c.family,
            localized_family: c.localized_family,
            is_active: c.is_active,
        })
        .collect();
    Ok(LoadedCatalog {
        status: cat.status,
        scope_counts: cat.scope_counts,
        families: cat.families,
        jump_candidates,
        collections: cat.collections,
        tags: cat.tags,
        snapshots: cat.snapshots,
        trash_items: cat.trash_items,
        coverage: cat.coverage,
    })
}

/// Read `config.json` directly from disk without opening or migrating SQLite on the UI thread.
fn load_initial_config_nonblocking() -> Option<Config> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(std::path::Path::to_path_buf));
    let root = DataRoot::resolve(exe_dir.as_deref()).ok()?;
    root.load_config().ok()
}

/// Reconcile single and multi-family UI selection against a newly loaded `families` slice.
pub(crate) fn reconcile_family_selection(
    families: &[FamilySummary],
    selected_family: &mut Option<String>,
    selection_anchor: &mut Option<String>,
    selected_families: &mut HashSet<String>,
) {
    // Initialize a newly populated browser, never a just-emptied selection.
    if selected_family.is_none()
        && selected_families.is_empty()
        && let Some(first) = families.first()
    {
        selected_families.insert(first.family.clone());
    }
    selected_families.retain(|sel| families.iter().any(|f| &f.family == sel));
    if !families
        .iter()
        .any(|f| Some(&f.family) == selected_family.as_ref())
    {
        *selected_family = families
            .iter()
            .find(|f| selected_families.contains(&f.family))
            .map(|f| f.family.clone());
    }
    let anchor_valid = selection_anchor
        .as_deref()
        .is_some_and(|anc| families.iter().any(|f| f.family == anc));
    if !anchor_valid {
        *selection_anchor = selected_family.clone();
    }
}

/// Generation-guarded debounce coordinator (~120 ms) for live search and filter text inputs.
///
/// Coalesces rapid typing into one background snapshot query while allowing immediate
/// navigation, clear-all, or quick-jump actions to invalidate pending debounce timers so
/// stale delayed callbacks never overwrite newer UI state.
#[derive(Debug, Clone, Default)]
pub(crate) struct InputDebounceCoordinator {
    generation: u64,
    pending: bool,
}

impl InputDebounceCoordinator {
    pub fn schedule(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.pending = true;
        self.generation
    }

    pub fn cancel_pending(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.pending = false;
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_pending(&self) -> bool {
        self.pending
    }

    pub fn should_fire(&mut self, token: u64) -> bool {
        if self.pending && self.generation == token {
            self.pending = false;
            true
        } else {
            false
        }
    }
}

/// Generation-guarded coordinator for asynchronous UI catalog queries.
///
/// Monotonically increments `generation` on every reload request so out-of-order background
/// catalog completions never overwrite newer scope, filter, sort, or mutation states.
#[derive(Debug, Clone, Default)]
pub(crate) struct CatalogLoadCoordinator {
    generation: u64,
    loading: bool,
}

impl CatalogLoadCoordinator {
    pub fn begin_request(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.loading = true;
        self.generation
    }

    pub fn is_loading(&self) -> bool {
        self.loading
    }

    pub fn take_if_current<T>(&mut self, req_gen: u64, result: T) -> Option<T> {
        if req_gen != self.generation {
            return None;
        }
        self.loading = false;
        Some(result)
    }
}

/// A preview session survives detail refreshes, but not closing and reopening.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FeedbackOwner {
    Browser,
    Preview(u64),
}

struct PreviewReadError {
    family: String,
    message: String,
}

pub(crate) struct TrashFeedback {
    pub moved_families: HashSet<String>,
    pub owner: FeedbackOwner,
    pub notice: Option<String>,
    pub error: Option<String>,
}

/// Facts available from the displayed row or comparison column. An unloaded
/// column has no target; absence is not evidence of a System font.
struct FamilyTarget<'a> {
    family: &'a str,
    system: bool,
    active: bool,
    favorite: bool,
}

impl<'a> FamilyTarget<'a> {
    fn summary(f: &'a FamilySummary) -> Self {
        Self {
            family: &f.family,
            system: f.is_system(),
            active: f.is_active(),
            favorite: f.favorite,
        }
    }

    fn detail(f: &'a FamilyDetail) -> Self {
        Self {
            family: &f.family,
            system: f.is_system(),
            active: f.is_active(),
            favorite: f.curation.favorite,
        }
    }
}

/// The unfiltered list may arrive after the user has dismissed the preview.
struct PendingJump {
    family: String,
    view: ViewMode,
    offset: Pixels,
    sort: SortOrder,
}

pub struct AppShell {
    nav: Nav,
    view_mode: ViewMode,
    language: LanguagePref,
    root_focus: FocusHandle,
    grid_scroll_handle: UniformListScrollHandle,
    list_scroll_handle: UniformListScrollHandle,
    specimen_scroll_handle: UniformListScrollHandle,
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
    selection_anchor: Option<String>,
    selected_families: HashSet<String>,
    selection_from_compare: bool,
    pending_jump: Option<PendingJump>,
    cached_search_candidates: Vec<ContextSearchCandidate>,
    catalog_coord: CatalogLoadCoordinator,
    input_debounce: InputDebounceCoordinator,
    context_menu: Option<Entity<ContextMenu>>,
    pub(crate) command_palette: CommandPaletteState,
    pub(crate) shortcuts_modal_open: bool,
    shortcuts_return_focus: Option<FocusHandle>,
    preview_cache: PreviewCache,
    initializing_service: bool,
    scanning: bool,
    scan_progress: Option<font_core::scanner::ScanProgress>,
    last_notice: Option<String>,
    last_error: Option<String>,
    preview_error: Option<PreviewReadError>,
    catalog_error: Option<String>,
    scan_error: Option<String>,
    pub(crate) trash_state: TrashAndLibraryState,
    pub(crate) pending_trash: Option<TrashFeedback>,
    pub(crate) detail_state: DetailPanelState,
    pub(crate) specimen_state: SpecimenWallState,
    pub(crate) compare_state: CompareState,
    pub(crate) settings_state: SettingsState,
    http_server: Option<HttpServerHandle>,
    _ipc_server: Option<IpcServerHandle>,
    window_hwnd: Option<isize>,
    close_to_tray_flag: Arc<AtomicBool>,
    quitting_flag: Arc<AtomicBool>,
    tray_handle: Option<TrayHandle>,
    _appearance: Subscription,
    _activation: Subscription,
    _search_sub: Subscription,
    _preview_sub: Subscription,
    _slider_sub: Subscription,
    _contains_chars_sub: Subscription,
    _opentype_feature_sub: Subscription,
}

impl AppShell {
    pub fn new(
        initial_language: LanguagePref,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // Moment 1: sync DWM immersive dark mode before the first frame paints.
        let initial_dark = cx.global::<UiTheme>().tokens.mode.is_dark();
        // GPUI's deterministic test platform has no HWND or desktop services. Its
        // scheduler must never run a blocking queue or open the user's data root.
        let desktop = !cx.is_test();
        if desktop {
            material::sync_dwm_dark_mode(window, initial_dark);
        }
        window.set_rem_size(px(cx.global::<UiTheme>().typography.rem_size_px));

        let initial_filter = FilterState::default();
        let initial_config = desktop.then(load_initial_config_nonblocking).flatten();
        let service: Option<Arc<FontService>> = None;
        let last_error: Option<String> = None;
        let initial_appearance = initial_config
            .as_ref()
            .map(|c| c.appearance.clone())
            .unwrap_or_default();
        let initial_system = initial_config
            .as_ref()
            .map(|c| c.system.clone())
            .unwrap_or_default();
        let status = StatusSummary::default();
        let scope_counts = ScopeCounts::default();
        let families: Vec<FamilySummary> = Vec::new();
        let collections: Vec<CollectionRecord> = Vec::new();
        let tags: Vec<TagRecord> = Vec::new();
        let snapshots: Vec<SnapshotSummary> = Vec::new();
        let coverage = LicenseCoverage::default();

        let initial_preview_text =
            if initial_appearance.preview_text.trim() == STOCK_MIXED_PREVIEW_TEXT {
                String::new()
            } else {
                initial_appearance.preview_text
            };
        let initial_preview_size =
            (initial_appearance.preview_size as f32).clamp(MIN_PREVIEW_SIZE, MAX_PREVIEW_SIZE);

        let root_focus = cx.focus_handle();
        window.focus(&root_focus, cx);

        let search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(tr(initial_language, StrKey::ToolbarSearchPlaceholder))
        });
        let modal_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr(
                initial_language,
                StrKey::ModalCreateCollectionPlaceholder,
            ))
        });
        let preview_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(tr(initial_language, StrKey::ToolbarPreviewPlaceholder))
                .default_value(initial_preview_text.clone())
        });
        let contains_chars_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(tr(initial_language, StrKey::FilterContainsCharsPlaceholder))
        });
        let opentype_feature_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(tr(initial_language, StrKey::FilterOpenTypePlaceholder))
        });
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
        let activation = cx.observe_window_activation(window, move |this, window, cx| {
            if !desktop {
                return;
            }
            let is_dark = cx.global::<UiTheme>().tokens.mode.is_dark();
            material::sync_dwm_dark_mode(window, is_dark);
            this.refresh_tray_snapshot(cx);
        });

        let search_sub = cx.subscribe(&search, |this, input, event: &InputEvent, cx| {
            let next = input.read(cx).value().to_string();
            this.handle_debounced_text_filter_event(event, next, |s| &mut s.search_query, cx);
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
                let next = input.read(cx).value().to_string();
                this.handle_debounced_text_filter_event(
                    event,
                    next,
                    |s| &mut s.filter_state.contains_chars,
                    cx,
                );
            },
        );

        let opentype_feature_sub = cx.subscribe(
            &opentype_feature_input,
            |this, input, event: &InputEvent, cx| {
                let next = input.read(cx).value().to_string();
                this.handle_debounced_text_filter_event(
                    event,
                    next,
                    |s| &mut s.filter_state.opentype_feature,
                    cx,
                );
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
            if !desktop {
                return;
            }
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
        let selection_anchor = selected_family.clone();
        let mut selected_families = HashSet::new();
        if let Some(ref f) = selected_family {
            selected_families.insert(f.clone());
        }

        let initial_http_port = initial_config
            .as_ref()
            .map(|cfg| cfg.http_api.port)
            .unwrap_or_else(|| font_core::model::HttpApiConfig::default().port);
        let initial_http_enabled = initial_config
            .as_ref()
            .is_some_and(|cfg| cfg.http_api.enabled);
        let trash_state = TrashAndLibraryState::new(initial_config.as_ref(), cx);
        let detail_state = DetailPanelState::new(initial_language, window, cx);
        let specimen_state = SpecimenWallState::default();
        let compare_state = CompareState::default();
        let settings_state = SettingsState::new(
            initial_http_port,
            &initial_preview_text,
            initial_preview_size.round() as u32,
            initial_language,
            window,
            cx,
        );
        let command_palette = CommandPaletteState::new(initial_language, window, cx);

        let window_hwnd = desktop.then(|| platform_win::window_hwnd(window)).flatten();
        let close_to_tray_flag = Arc::new(AtomicBool::new(initial_system.close_to_tray));
        let quitting_flag = Arc::new(AtomicBool::new(false));

        let service_close_slot: Arc<std::sync::Mutex<Option<Arc<FontService>>>> =
            Arc::new(std::sync::Mutex::new(None));

        // Close-to-tray interception: hides the window while keeping Session activations,
        // directory watcher, Named Pipe IPC, and local HTTP API alive unless explicit Quit.
        {
            let close_to_tray = Arc::clone(&close_to_tray_flag);
            let quitting = Arc::clone(&quitting_flag);
            let svc_close = Arc::clone(&service_close_slot);
            window.on_window_should_close(cx, move |_window, _cx| {
                if quitting.load(Ordering::Acquire) {
                    return true;
                }
                if close_to_tray.load(Ordering::Acquire)
                    && let Some(hwnd) = window_hwnd
                {
                    platform_win::hide_hwnd(hwnd);
                    return false;
                }
                if let Ok(guard) = svc_close.lock()
                    && let Some(ref svc) = *guard
                {
                    let _ = svc.cleanup_session_activations();
                }
                true
            });
        }

        let ipc_server: Option<IpcServerHandle> = None;

        let initial_tray_snapshot = build_tray_snapshot(
            cx.global::<UiTheme>().tokens,
            initial_language,
            scope_counts.active,
            scope_counts.session_active,
            initial_http_enabled,
        );
        let tray = desktop.then(|| TrayHandle::start(initial_tray_snapshot));
        let tray_handle = match tray {
            Some(Ok((handle, tray_rx))) => {
                let tray_rx = Arc::new(std::sync::Mutex::new(tray_rx));
                let tray_hwnd = window_hwnd;
                cx.spawn_in(window, async move |this, cx| {
                    loop {
                        let rx_clone = Arc::clone(&tray_rx);
                        let event = cx
                            .background_executor()
                            .spawn(async move {
                                let guard = rx_clone.lock().ok()?;
                                guard.recv().ok()
                            })
                            .await;
                        let Some(ev) = event else {
                            break;
                        };
                        let alive = this.update_in(cx, |shell, window, cx| match ev {
                            TrayEvent::ShowWindow => {
                                if let Some(hwnd) = tray_hwnd {
                                    platform_win::wake_hwnd(hwnd);
                                }
                                cx.activate(true);
                                window.activate_window();
                            }
                            TrayEvent::ToggleHttpApi => {
                                toggle_http_api_enabled(shell, cx);
                                shell.refresh_tray_snapshot(cx);
                            }
                            TrayEvent::Quit => {
                                shell.quit_cleanly(cx);
                            }
                        });
                        if alive.is_err() {
                            break;
                        }
                    }
                })
                .detach();
                Some(handle)
            }
            _ => None,
        };

        let shell = Self {
            nav: Nav::Library,
            view_mode: ViewMode::Grid,
            language: initial_language,
            root_focus,
            grid_scroll_handle: UniformListScrollHandle::new(),
            list_scroll_handle: UniformListScrollHandle::new(),
            specimen_scroll_handle: UniformListScrollHandle::new(),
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
            selection_anchor,
            selected_families,
            selection_from_compare: false,
            pending_jump: None,
            cached_search_candidates: Vec::new(),
            catalog_coord: CatalogLoadCoordinator::default(),
            input_debounce: InputDebounceCoordinator::default(),
            context_menu: None,
            command_palette,
            shortcuts_modal_open: false,
            shortcuts_return_focus: None,
            preview_cache,
            initializing_service: desktop,
            scanning: false,
            scan_progress: None,
            last_notice: None,
            last_error,
            preview_error: None,
            catalog_error: None,
            scan_error: None,
            trash_state,
            pending_trash: None,
            detail_state,
            specimen_state,
            compare_state,
            settings_state,
            http_server: None,
            _ipc_server: ipc_server,
            window_hwnd,
            close_to_tray_flag,
            quitting_flag,
            tray_handle,
            _appearance: appearance,
            _activation: activation,
            _search_sub: search_sub,
            _preview_sub: preview_sub,
            _slider_sub: slider_sub,
            _contains_chars_sub: contains_chars_sub,
            _opentype_feature_sub: opentype_feature_sub,
        };
        if !desktop {
            return shell;
        }
        // Open `FontService` (SQLite WAL pool + bootstrap) asynchronously off the UI thread so the
        // first window frame paints immediately with zero synchronous database lock contention.
        cx.spawn_in(window, async move |this, cx| {
            let opened = cx
                .background_executor()
                .spawn(async move { FontService::open_default() })
                .await;
            let _ = this.update_in(cx, |shell, window, cx| {
                shell.initializing_service = false;
                match opened {
                    Ok(svc) => {
                        let svc = Arc::new(svc);
                        if let Ok(mut slot) = service_close_slot.lock() {
                            *slot = Some(Arc::clone(&svc));
                        }
                        shell._ipc_server = shell.start_ipc_bridge(&svc, window, cx);
                        shell.service = Some(svc);
                        shell.reload_cached(cx);
                        shell.start_background_scan(cx);
                        if initial_http_enabled {
                            shell.sync_http_server(cx);
                        }
                    }
                    Err(err) => {
                        shell.last_error = Some(err.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();

        shell
    }

    fn start_ipc_bridge(
        &self,
        svc: &Arc<FontService>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<IpcServerHandle> {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let rx = Arc::new(std::sync::Mutex::new(rx));
        let (wake_tx, wake_rx) = std::sync::mpsc::channel::<()>();
        let wake_rx = Arc::new(std::sync::Mutex::new(wake_rx));
        let wake_hwnd = self.window_hwnd;
        match svc.start_ipc_server_with_wake(
            move || {
                let _ = tx.send(());
            },
            move || {
                if let Some(hwnd) = wake_hwnd {
                    platform_win::wake_hwnd(hwnd);
                }
                let _ = wake_tx.send(());
            },
        ) {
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
                            shell.specimen_state.invalidate_face_cache();
                            shell.compare_state.invalidate_cache();
                            shell.reload_cached(cx);
                            if shell.settings_state.open {
                                refresh_audit_log(shell, cx);
                            }
                            shell.refresh_tray_snapshot(cx);
                            shell.preview_cache.bump_generation();
                            cx.notify();
                        });
                        if updated.is_err() {
                            break;
                        }
                    }
                })
                .detach();

                cx.spawn_in(window, async move |_this, cx| {
                    loop {
                        let wake_rx_clone = Arc::clone(&wake_rx);
                        let woken = cx
                            .background_executor()
                            .spawn(async move {
                                let guard = wake_rx_clone.lock().ok()?;
                                guard.recv().ok()?;
                                while guard.try_recv().is_ok() {}
                                Some(())
                            })
                            .await;
                        if woken.is_none() {
                            break;
                        }
                        let alive = cx.update(|window, cx| {
                            if let Some(hwnd) = wake_hwnd {
                                platform_win::wake_hwnd(hwnd);
                            }
                            cx.activate(true);
                            window.activate_window();
                        });
                        if alive.is_err() {
                            break;
                        }
                    }
                })
                .detach();
                Some(handle)
            }
            Err(_) => None,
        }
    }

    fn handle_debounced_text_filter_event(
        &mut self,
        event: &InputEvent,
        next: String,
        slot: impl FnOnce(&mut Self) -> &mut String,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => {
                let target = slot(self);
                if *target != next {
                    *target = next;
                    self.schedule_debounced_reload(cx);
                    cx.notify();
                }
            }
            InputEvent::PressEnter { .. } => {
                *slot(self) = next;
                self.reload_for_filter(cx);
                cx.notify();
            }
            _ => {}
        }
    }

    pub fn language(&self) -> LanguagePref {
        self.language
    }

    pub fn snapshots(&self) -> &[SnapshotSummary] {
        &self.snapshots
    }

    pub(crate) fn browser_or_preview_focus(&self) -> &FocusHandle {
        if self.detail_state.is_open() {
            &self.detail_state.focus
        } else {
            &self.root_focus
        }
    }

    pub fn focus_root(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.root_focus, cx);
    }

    pub fn sync_system_runtime_flags(&self, sys: &SystemConfig) {
        self.close_to_tray_flag
            .store(sys.close_to_tray, Ordering::Release);
    }

    pub fn refresh_tray_snapshot(&self, cx: &App) {
        if let Some(ref tray) = self.tray_handle {
            let snap = build_tray_snapshot(
                cx.global::<UiTheme>().tokens,
                self.language,
                self.scope_counts.active,
                self.scope_counts.session_active,
                self.http_server.is_some(),
            );
            tray.update_snapshot(snap);
        }
    }

    /// Persist and immediately apply a new display language across all views, inputs,
    /// native window title, GPUI Kit component locale, and system tray menu.
    pub fn apply_language(
        &mut self,
        lang: LanguagePref,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ref svc) = self.service {
            match svc.update_language(lang) {
                Ok(saved) => {
                    self.language = saved;
                    self.last_notice = Some(match saved {
                        LanguagePref::ZhCn => format!("已切换界面语言：{}", saved.as_str()),
                        LanguagePref::En => {
                            format!("Switched display language to {}", saved.as_str())
                        }
                    });
                    self.last_error = None;
                }
                Err(err) => {
                    self.last_error = Some(err.to_string());
                    cx.notify();
                    return;
                }
            }
        } else {
            self.language = lang;
        }

        crate::i18n::apply_window_language(self.language, |title| window.set_window_title(title));
        self.search.update(cx, |s, cx| {
            s.set_placeholder(
                tr(self.language, StrKey::ToolbarSearchPlaceholder),
                window,
                cx,
            )
        });
        self.preview_input.update(cx, |s, cx| {
            s.set_placeholder(
                tr(self.language, StrKey::ToolbarPreviewPlaceholder),
                window,
                cx,
            )
        });
        self.contains_chars_input.update(cx, |s, cx| {
            s.set_placeholder(
                tr(self.language, StrKey::FilterContainsCharsPlaceholder),
                window,
                cx,
            )
        });
        self.opentype_feature_input.update(cx, |s, cx| {
            s.set_placeholder(
                tr(self.language, StrKey::FilterOpenTypePlaceholder),
                window,
                cx,
            )
        });
        self.detail_state
            .update_placeholder(self.language, window, cx);
        self.settings_state
            .update_placeholders(self.language, window, cx);
        self.command_palette
            .update_placeholder(self.language, window, cx);
        self.refresh_tray_snapshot(cx);
        cx.notify();
    }

    /// Explicit clean shutdown: unloads all Session activations, stops local HTTP API
    /// (deleting `api.json`), removes the system tray icon, and exits the app cleanly.
    pub fn quit_cleanly(&mut self, cx: &mut Context<Self>) {
        self.quitting_flag.store(true, Ordering::Release);
        if let Some(ref svc) = self.service {
            let _ = svc.cleanup_session_activations();
        }
        self.http_server.take();
        self.tray_handle.take();
        if let Some(hwnd) = self.window_hwnd {
            platform_win::hide_hwnd(hwnd);
        }
        cx.quit();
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

    /// Synchronize the main toolbar preview text input and specimen cache without
    /// writing to `config.json` (Settings callers persist separately).
    pub fn apply_toolbar_preview_text(
        &mut self,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.preview_text = text.clone();
        self.preview_input
            .update(cx, |input, cx| input.set_value(text, window, cx));
        self.preview_cache.bump_generation();
        cx.notify();
    }

    /// Synchronize the main toolbar preview size slider and specimen cache without
    /// writing to `config.json` (Settings callers persist separately).
    pub fn apply_toolbar_preview_size(
        &mut self,
        size_px: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next = (size_px as f32).clamp(MIN_PREVIEW_SIZE, MAX_PREVIEW_SIZE);
        self.preview_size = next;
        self.size_slider
            .update(cx, |slider, cx| slider.set_value(next, window, cx));
        self.preview_cache.bump_generation();
        cx.notify();
    }

    pub fn preview_cache_mut(&mut self) -> &mut PreviewCache {
        &mut self.preview_cache
    }

    fn has_current_selection(&self) -> bool {
        if self.compare_state.active {
            return self.selection_from_compare
                && (self.detail_state.is_open()
                    || self
                        .compare_state
                        .cached_details()
                        .any(|d| self.selected_families.contains(&d.family)));
        }
        !self.selected_families.is_empty()
            && (self.pending_jump.is_none() || self.detail_state.is_open())
    }

    pub fn is_family_selected(&self, family: &str) -> bool {
        self.has_current_selection() && self.selected_families.contains(family)
    }

    fn select_only(&mut self, family: &str) {
        self.pending_jump = None;
        self.selected_families.clear();
        self.selected_families.insert(family.to_owned());
        self.selected_family = Some(family.to_owned());
        self.selection_anchor = Some(family.to_owned());
        self.selection_from_compare = self.compare_state.active;
    }

    fn owns_preview_target(&self, name: &str) -> bool {
        self.detail_state.open_family.as_deref() == Some(name)
            || (self.selection_from_compare && self.is_in_compare(name))
    }

    fn clear_selection(&mut self) {
        self.selected_families.clear();
        self.selected_family = None;
        self.selection_anchor = None;
        self.selection_from_compare = false;
    }

    // A removed column cannot fall back to a matching card behind Compare.
    fn release_hidden_selection(&mut self) {
        if self.selected_families.len() == 1
            && let Some(name) = self.selected_families.iter().next()
            && !self.owns_preview_target(name)
            && (self.selection_from_compare || !self.families.iter().any(|f| &f.family == name))
        {
            self.clear_selection();
        }
    }

    // A new selection starts in the list the user actually sees. Ctrl/Shift
    // must not extend it with a pending jump outside that list.
    fn cancel_pending_jump(&mut self) {
        if self.pending_jump.take().is_some() {
            self.release_hidden_selection();
        }
    }

    pub fn handle_family_click(
        &mut self,
        family: String,
        modifiers: Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_context_menu(cx);
        self.cancel_pending_jump();
        if modifiers.shift {
            let anchor_name = self
                .selection_anchor
                .as_deref()
                .or(self.selected_family.as_deref());
            if let (Some(anchor), Some(target_idx)) = (
                anchor_name.and_then(|a| self.families.iter().position(|f| f.family == a)),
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
                self.selected_family = Some(family);
            } else {
                self.selected_families.insert(family.clone());
                self.selected_family = Some(family.clone());
                self.selection_anchor = Some(family);
            }
            window.focus(&self.root_focus, cx);
            cx.notify();
        } else if modifiers.control {
            if !self.selected_families.remove(&family) {
                self.selected_families.insert(family.clone());
                self.selected_family = Some(family.clone());
                self.selection_anchor = Some(family);
            }
            window.focus(&self.root_focus, cx);
            cx.notify();
        } else {
            self.open_detail_panel(family, window, cx);
        }
    }

    pub fn select_nav(&mut self, nav: Nav, cx: &mut Context<Self>) {
        if self.nav != nav
            || self.active_collection_filter.is_some()
            || self.active_tag_filter.is_some()
            || self.compare_state.active
        {
            self.nav = nav;
            self.leave_compare();
            self.active_collection_filter = None;
            self.active_tag_filter = None;
            self.reload_for_filter(cx);
            self.preview_cache.bump_generation();
            cx.notify();
        }
    }

    pub fn open_shortcuts_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_context_menu(cx);
        self.close_popovers(cx);
        close_command_palette(self, window, cx);
        self.shortcuts_return_focus = window.focused(cx);
        self.shortcuts_modal_open = true;
        window.focus(&self.root_focus, cx);
        cx.notify();
    }

    pub fn close_shortcuts_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.shortcuts_modal_open {
            return;
        }
        self.shortcuts_modal_open = false;
        let ret = self.shortcuts_return_focus.take();
        if let Some(handle) = ret {
            window.focus(&handle, cx);
        } else {
            window.focus(&self.root_focus, cx);
        }
        cx.notify();
    }

    pub fn toggle_shortcuts_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shortcuts_modal_open {
            self.close_shortcuts_modal(window, cx);
        } else {
            self.open_shortcuts_modal(window, cx);
        }
    }

    pub fn close_context_menu(&mut self, cx: &mut Context<Self>) {
        if self.context_menu.take().is_some() {
            cx.notify();
        }
    }

    fn collect_context_search_candidates(&self) -> Vec<ContextSearchCandidate> {
        if !self.cached_search_candidates.is_empty() {
            return self.cached_search_candidates.clone();
        }
        self.families
            .iter()
            .map(|f| ContextSearchCandidate {
                family: f.family.clone(),
                localized_family: f.localized_family.clone(),
                is_active: f.is_active(),
            })
            .collect()
    }

    pub fn open_family_context_menu(
        &mut self,
        family: String,
        anchor: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_popovers(cx);
        if !self.selected_families.contains(&family) {
            self.select_only(&family);
        }

        // Compare can pin a Family outside the current search/filter. Prefer
        // its full preview and keep font mutations disabled until known.
        let target = self
            .detail_state
            .detail
            .as_ref()
            .filter(|d| d.family == family)
            .map(FamilyTarget::detail)
            .or_else(|| {
                self.families
                    .iter()
                    .find(|f| f.family == family)
                    .map(FamilyTarget::summary)
            });
        let read_only = target.as_ref().is_none_or(|f| f.system);
        let is_active = target.as_ref().is_some_and(|f| f.active);
        let is_fav = target.map(|f| f.favorite);
        let in_compare = self.is_in_compare(&family);
        let lang = self.language;

        let mut items = vec![
            ContextMenuItem::action(
                "ctx-toggle-activate",
                if is_active {
                    tr(lang, StrKey::CtxDeactivate)
                } else {
                    tr(lang, StrKey::CtxActivate)
                },
            )
            .shortcut("Space")
            .disabled(read_only),
            ContextMenuItem::action("ctx-session-activate", tr(lang, StrKey::CtxSessionActivate))
                .disabled(read_only || is_active),
            ContextMenuItem::divider(),
        ];
        if let Some(favorite) = is_fav {
            let key = if favorite {
                StrKey::CtxFavoriteRemove
            } else {
                StrKey::CtxFavoriteAdd
            };
            items.push(ContextMenuItem::action("ctx-favorite", tr(lang, key)).shortcut("F"));
        }
        items.extend([
            ContextMenuItem::action(
                "ctx-compare",
                if in_compare {
                    tr(lang, StrKey::CtxCompareRemove)
                } else {
                    tr(lang, StrKey::CtxCompareAdd)
                },
            )
            .shortcut("C"),
            ContextMenuItem::action("ctx-open-detail", tr(lang, StrKey::CtxOpenDetail)),
        ]);

        if !self.collections.is_empty() {
            items.push(ContextMenuItem::divider());
            for col in self.collections.iter().take(6) {
                items.push(ContextMenuItem::action(
                    format!("ctx-add-col:{}", col.name),
                    fmt_ctx_add_to_collection(lang, &col.name),
                ));
            }
        }

        items.push(ContextMenuItem::divider());
        items.push(
            ContextMenuItem::danger("ctx-trash", tr(lang, StrKey::CtxMoveToTrash))
                .shortcut("Del")
                .disabled(read_only),
        );

        let candidates = self.collect_context_search_candidates();
        let target_family = family;
        let weak_select = cx.entity().downgrade();
        let weak_jump = cx.entity().downgrade();
        let weak_dismiss = cx.entity().downgrade();
        let return_focus = Some(self.browser_or_preview_focus().clone());

        let menu = cx.new(|cx| {
            ContextMenu::new("family-context-menu", anchor, items, window, cx)
                .language(lang)
                .search_candidates(candidates)
                .return_focus(return_focus)
                .on_select(move |action_id, window, cx| {
                    let action_str = action_id.to_string();
                    let fam = target_family.clone();
                    let _ = weak_select.update(cx, |this, cx| {
                        this.execute_context_menu_action(&action_str, &fam, is_active, window, cx);
                    });
                })
                .on_jump_family(move |jump_fam, window, cx| {
                    let jump_owned = jump_fam.to_owned();
                    let _ = weak_jump.update(cx, |this, cx| {
                        this.jump_to_family(jump_owned, window, cx);
                    });
                })
                .on_dismiss(move |_, cx| {
                    let _ = weak_dismiss.update(cx, |this, cx| {
                        this.context_menu = None;
                        cx.notify();
                    });
                })
        });

        self.context_menu = Some(menu);
        cx.notify();
    }

    fn execute_context_menu_action(
        &mut self,
        action_id: &str,
        family: &str,
        currently_active: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(col_name) = action_id.strip_prefix("ctx-add-col:") {
            self.add_family_to_collection(col_name.to_owned(), family.to_owned(), cx);
            return;
        }
        match action_id {
            "ctx-toggle-activate" => {
                self.toggle_family_activation(
                    family.to_owned(),
                    currently_active,
                    ActivationMode::Persistent,
                    cx,
                );
            }
            "ctx-session-activate" => {
                self.toggle_family_activation(
                    family.to_owned(),
                    false,
                    ActivationMode::Session,
                    cx,
                );
            }
            "ctx-favorite" => {
                self.toggle_family_favorite(family.to_owned(), cx);
            }
            "ctx-compare" => {
                self.toggle_compare_family(family.to_owned(), cx);
            }
            "ctx-open-detail" => {
                self.open_detail_panel(family.to_owned(), window, cx);
            }
            "ctx-trash" => {
                move_families_to_trash(self, vec![family.to_owned()], cx);
            }
            _ => {}
        }
    }

    pub fn jump_to_family(&mut self, family: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_state.open {
            close_settings(self, window, cx);
        }
        self.leave_compare();
        if let Some(idx) = self
            .families
            .iter()
            .position(|f| f.family.eq_ignore_ascii_case(&family))
        {
            let exact = self.families[idx].family.clone();
            self.scroll_to_family_index(idx);
            self.open_detail_panel(exact, window, cx);
        } else {
            self.nav = Nav::Library;
            self.active_collection_filter = None;
            self.active_tag_filter = None;
            self.search_query.clear();
            self.filter_state.clear_filters();
            self.search.update(cx, |s, cx| s.set_value("", window, cx));
            self.contains_chars_input
                .update(cx, |s, cx| s.set_value("", window, cx));
            self.opentype_feature_input
                .update(cx, |s, cx| s.set_value("", window, cx));
            self.reload_cached(cx);
            self.preview_cache.bump_generation();
            self.open_detail_panel(family.clone(), window, cx);
            self.pending_jump = Some(PendingJump {
                family,
                view: self.view_mode,
                offset: self.browser_offset(),
                sort: self.filter_state.sort,
            });
        }
    }

    fn browser_rows(&self) -> (&UniformListScrollHandle, usize) {
        match self.view_mode {
            ViewMode::Grid => (&self.grid_scroll_handle, font_grid::CARDS_PER_ROW),
            ViewMode::List => (&self.list_scroll_handle, 1),
            ViewMode::Specimen => (&self.specimen_scroll_handle, SPECIMEN_WALL_COLS),
        }
    }

    fn browser_offset(&self) -> Pixels {
        use gpui_kit::base::ScrollbarHandle;
        self.browser_rows().0.offset().y
    }

    fn reveal_pending_jump(&mut self) {
        if let Some(jump) = self.pending_jump.take()
            && self.selected_families.len() == 1
            && self.is_family_selected(&jump.family)
            && self.nav == Nav::Library
            && self.view_mode == jump.view
            && self.search_query.is_empty()
            && !self.filter_state.has_active_filters()
            && self.filter_state.sort == jump.sort
            && self.active_collection_filter.is_none()
            && self.active_tag_filter.is_none()
            && self.browser_offset() == jump.offset
            && let Some(idx) = self.families.iter().position(|f| f.family == jump.family)
        {
            self.scroll_to_family_index(idx);
        }
    }

    fn scroll_to_family_index(&self, idx: usize) {
        let (handle, cols) = self.browser_rows();
        handle.scroll_to_item(idx / cols, ScrollStrategy::Nearest);
    }

    fn is_text_input_focused(&self, window: &Window, cx: &App) -> bool {
        [
            &self.search,
            &self.preview_input,
            &self.contains_chars_input,
            &self.opentype_feature_input,
            &self.modal_input,
            &self.detail_state.note_input,
            &self.command_palette.input,
            &self.settings_state.search_input,
            &self.settings_state.port_input,
            &self.settings_state.add_client_input,
            &self.settings_state.audit_action_input,
            &self.settings_state.audit_client_input,
        ]
        .iter()
        .any(|input| input.focus_handle(cx).is_focused(window))
    }

    fn selected_target_families(&self) -> Vec<String> {
        self.selected_targets()
            .into_iter()
            .map(|f| f.family.to_owned())
            .collect()
    }

    // Ctrl can deselect the cursor without moving the Shift range anchor.
    fn primary_selection(&self) -> Option<&String> {
        self.selected_family
            .as_ref()
            .filter(|name| self.is_family_selected(name))
            .or_else(|| {
                self.families
                    .iter()
                    .map(|f| &f.family)
                    .find(|name| self.is_family_selected(name))
            })
    }

    pub fn activate_selected_families(&mut self, mode: ActivationMode, cx: &mut Context<Self>) {
        let targets = self.selected_target_families();
        if targets.len() <= 1 {
            if let Some(fam) = targets.into_iter().next() {
                self.toggle_family_activation(fam, false, mode, cx);
            }
        } else {
            self.batch_set_activation(true, mode, cx);
        }
    }

    pub fn deactivate_selected_families(&mut self, cx: &mut Context<Self>) {
        let targets = self.selected_target_families();
        if targets.len() <= 1 {
            if let Some(fam) = targets.into_iter().next() {
                self.toggle_family_activation(fam, true, ActivationMode::Persistent, cx);
            }
        } else {
            self.batch_set_activation(false, ActivationMode::Persistent, cx);
        }
    }

    fn selected_targets(&self) -> Vec<FamilyTarget<'_>> {
        if self.compare_state.active {
            // Use exactly the columns Compare can draw, never the filtered
            // summaries behind it or an unresolved pin.
            return self
                .compare_state
                .cached_details()
                .filter(|d| {
                    self.selection_from_compare && self.selected_families.contains(&d.family)
                })
                .map(FamilyTarget::detail)
                .collect();
        }
        self.families
            .iter()
            .filter(|f| self.is_family_selected(&f.family))
            .map(FamilyTarget::summary)
            .collect()
    }

    pub(crate) fn is_filtered_compare_selection(&self, family: &str) -> bool {
        self.compare_state.active
            && !self.detail_state.is_open()
            && self.is_family_selected(family)
            && !self.families.iter().any(|f| f.family == family)
    }

    pub fn toggle_activation_for_selection(&mut self, cx: &mut Context<Self>) {
        let non_sys: Vec<_> = self
            .selected_targets()
            .into_iter()
            .filter(|f| !f.system)
            .collect();
        if non_sys.is_empty() {
            return;
        }
        let any_inactive = non_sys.iter().any(|f| !f.active);
        if let [fam] = non_sys.as_slice() {
            self.toggle_family_activation(
                fam.family.to_owned(),
                fam.active,
                ActivationMode::Persistent,
                cx,
            );
        } else {
            self.batch_set_activation(any_inactive, ActivationMode::Persistent, cx);
        }
    }

    pub fn toggle_favorite_for_selection(&mut self, cx: &mut Context<Self>) {
        let targets = self.selected_target_families();
        if targets.is_empty() {
            return;
        }
        if targets.len() == 1 {
            self.toggle_family_favorite(targets[0].clone(), cx);
            return;
        }
        let lang = self.language;
        self.spawn_service_mutation(
            cx,
            move |svc| {
                let mut toggled = 0usize;
                for fam in &targets {
                    if svc.toggle_favorite(fam).is_ok() {
                        toggled += 1;
                    }
                }
                Ok(Some(match lang {
                    LanguagePref::ZhCn => format!("已切换 {toggled} 个字族的收藏状态"),
                    LanguagePref::En => format!("Toggled Favorite on {toggled} families"),
                }))
            },
            false,
        );
    }

    fn handle_compare_shortcut(&mut self, cx: &mut Context<Self>) {
        let Some(family) = self.primary_selection().cloned() else {
            if self.compare_state.count() >= 2 {
                self.toggle_compare_view(cx);
            }
            return;
        };
        if self.compare_state.contains(&family) && self.compare_state.count() >= 2 {
            self.toggle_compare_view(cx);
        } else {
            self.toggle_compare_family(family, cx);
        }
    }

    pub(crate) fn selected_trash_targets(&self) -> Vec<String> {
        self.selected_targets()
            .into_iter()
            .filter(|f| !f.system)
            .map(|f| f.family.to_owned())
            .collect()
    }

    fn handle_delete_shortcut(&mut self, shift: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.nav == Nav::Trash {
            if let Some(item) = self.trash_state.trash_items.first() {
                self.trash_state.pending_confirm = Some(TrashConfirmAction::PermanentDelete {
                    id: item.id.clone(),
                    family_name: item.family_name.clone(),
                });
                window.focus(&self.trash_state.dialog_focus, cx);
                cx.notify();
            }
            return;
        }
        let non_sys_targets = self.selected_trash_targets();
        if non_sys_targets.is_empty() {
            return;
        }
        if shift {
            self.trash_state.pending_confirm = Some(TrashConfirmAction::MoveFamiliesToTrash {
                families: non_sys_targets,
            });
            window.focus(&self.trash_state.dialog_focus, cx);
            cx.notify();
        } else {
            move_families_to_trash(self, non_sys_targets, cx);
        }
    }

    fn move_cursor_by_key(&mut self, key: &str, mods: Modifiers, cx: &mut Context<Self>) -> bool {
        if self.families.is_empty() || self.nav == Nav::Trash || self.compare_state.active {
            return false;
        }
        self.cancel_pending_jump();
        let current = self
            .selected_family
            .as_deref()
            .and_then(|sel| self.families.iter().position(|f| f.family == sel));
        let (_, cols) = self.browser_rows();
        let Some(next_idx) = compute_next_cursor_index(current, self.families.len(), cols, key)
        else {
            return false;
        };
        let next_family = self.families[next_idx].family.clone();

        if mods.shift {
            let anchor_idx = self
                .selection_anchor
                .as_deref()
                .and_then(|a| self.families.iter().position(|f| f.family == a))
                .unwrap_or_else(|| {
                    let start = current.unwrap_or(0);
                    self.selection_anchor = Some(self.families[start].family.clone());
                    start
                });
            let (lo, hi) = if anchor_idx <= next_idx {
                (anchor_idx, next_idx)
            } else {
                (next_idx, anchor_idx)
            };
            if !mods.control {
                self.selected_families.clear();
            }
            for fam in &self.families[lo..=hi] {
                self.selected_families.insert(fam.family.clone());
            }
            self.selected_family = Some(next_family);
        } else if mods.control {
            self.selected_families.insert(next_family.clone());
            self.selected_family = Some(next_family);
        } else {
            self.select_only(&next_family);
        }

        self.scroll_to_family_index(next_idx);
        cx.notify();
        true
    }

    /// Layered `Esc` dismissal order (`#13 / T12`):
    /// Context Menu (clears search first, then closes) -> Command Palette ->
    /// Shortcuts Modal -> Confirm Dialog / Curation Modal -> Popovers ->
    /// Detail Panel -> Settings / Compare -> clear multi-selection -> blur input.
    fn handle_escape_layered(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.command_palette.open {
            close_command_palette(self, window, cx);
            return true;
        }
        if self.shortcuts_modal_open {
            self.close_shortcuts_modal(window, cx);
            return true;
        }
        if self.trash_state.pending_confirm.is_some() {
            self.trash_state.pending_confirm = None;
            window.focus(self.browser_or_preview_focus(), cx);
            cx.notify();
            return true;
        }
        if self.settings_state.repair_confirm_open {
            self.settings_state.repair_confirm_open = false;
            cx.notify();
            return true;
        }
        if self.modal_kind.is_some() {
            self.close_curation_modal(cx);
            window.focus(&self.root_focus, cx);
            return true;
        }
        if self.filter_popover_anchor.is_some()
            || self.sort_popover_anchor.is_some()
            || self.trash_state.library_picker_open
        {
            self.close_popovers(cx);
            self.trash_state.library_picker_open = false;
            window.focus(&self.root_focus, cx);
            cx.notify();
            return true;
        }
        if self.detail_state.is_open() {
            self.close_detail_panel(window, cx);
            return true;
        }
        if self.settings_state.open {
            close_settings(self, window, cx);
            window.focus(&self.root_focus, cx);
            return true;
        }
        if self.compare_state.active {
            self.exit_compare_view(cx);
            window.focus(&self.root_focus, cx);
            return true;
        }
        if self.selected_families.len() > 1 {
            self.clear_multi_selection(cx);
            return true;
        }
        if self.is_text_input_focused(window, cx) {
            window.focus(&self.root_focus, cx);
            return true;
        }
        false
    }

    /// Capture-phase key handler on `app-shell-root`: runs BEFORE focused child `InputState`s
    /// so `Ctrl+K`, Command Palette navigation, Context Menu type-to-search, and layered `Esc`
    /// always behave deterministically.
    fn handle_root_capture_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;

        // Global palette shortcuts must not steal focus from the Family preview.
        if !self.detail_state.is_open()
            && mods.control
            && !mods.alt
            && key.eq_ignore_ascii_case("k")
        {
            toggle_command_palette(self, window, cx);
            return true;
        }

        // Command Palette owns Up/Down/Enter/Esc while open.
        if self.command_palette.open && handle_command_palette_key(self, event, window, cx) {
            return true;
        }

        // The focused menu captures its own keys. Its actions update this shell,
        // so dispatching them here would recursively borrow the same entity.
        if self.context_menu.is_some() {
            return false;
        }

        // Shortcuts Modal closes on Esc or `?`.
        if self.shortcuts_modal_open {
            let is_question = key == "?"
                || (key == "/" && mods.shift)
                || event.keystroke.key_char.as_deref() == Some("?");
            if key == "escape" || is_question {
                self.close_shortcuts_modal(window, cx);
                return true;
            }
            return false;
        }

        // Settings capture shortcuts (Ctrl+F, search navigation, clear search on Esc).
        if self.settings_state.open && handle_settings_capture_key_down(self, event, window, cx) {
            return true;
        }

        // Layered Esc works even if a toolbar Input currently holds focus.
        if key == "escape" && self.handle_escape_layered(window, cx) {
            return true;
        }

        false
    }

    /// Bubble-phase global keyboard shortcuts (skipped while typing in any `InputState`).
    fn handle_root_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.settings_state.open {
            return handle_settings_key_down(self, event, window, cx);
        }
        if self.detail_state.is_open()
            || self.command_palette.open
            || self.shortcuts_modal_open
            || self.context_menu.is_some()
            || self.modal_kind.is_some()
            || self.trash_state.pending_confirm.is_some()
        {
            return false;
        }
        if self.is_text_input_focused(window, cx) {
            return false;
        }

        let key = event.keystroke.key.as_str();
        let key_char = event.keystroke.key_char.as_deref();
        let mods = event.keystroke.modifiers;

        let is_question = key == "?" || (key == "/" && mods.shift) || key_char == Some("?");
        if is_question && !mods.control && !mods.alt {
            self.toggle_shortcuts_modal(window, cx);
            return true;
        }

        if key == "/" && !mods.control && !mods.alt && !mods.shift {
            let handle = self.search.focus_handle(cx);
            window.focus(&handle, cx);
            return true;
        }

        if matches!(key, "up" | "down" | "left" | "right" | "home" | "end")
            && self.move_cursor_by_key(key, mods, cx)
        {
            return true;
        }

        if !mods.control && !mods.alt {
            match key {
                "space" if self.has_current_selection() => {
                    self.toggle_activation_for_selection(cx);
                    return true;
                }
                k if k.eq_ignore_ascii_case("f") => {
                    self.toggle_favorite_for_selection(cx);
                    return true;
                }
                k if k.eq_ignore_ascii_case("c") => {
                    self.handle_compare_shortcut(cx);
                    return true;
                }
                "delete" => {
                    self.handle_delete_shortcut(mods.shift, window, cx);
                    return true;
                }
                _ => {}
            }
        }

        false
    }

    pub fn open_detail_panel(
        &mut self,
        family: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_popovers(cx);
        self.trash_state.library_picker_open = false;
        self.select_only(&family);
        open_detail_for_family(self, &family, window, cx);
    }

    pub fn close_detail_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.detail_state.is_open() {
            self.close_context_menu(cx);
            self.detail_state.close();
            // A cross-filter jump selected a Family not in the old list yet.
            if self.pending_jump.is_none() {
                self.release_hidden_selection();
            }
            self.focus_root(window, cx);
            cx.notify();
        }
    }

    pub(crate) fn dismiss_unavailable_preview(
        &mut self,
        load_error: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A forced dismissal must not replace the operation's file paths with
        // a secondary read failure. Keep any partial success with its error.
        if let Some(error) = self.detail_state.error.take() {
            self.last_notice = self.detail_state.notice.take();
            self.last_error = Some(error);
        }
        // A concurrent move may finish after dismissal. Only a move of this
        // Family can explain the failure; keep file errors separate.
        if let Some(message) = load_error
            && let Some(family) = self.detail_state.open_family.clone()
        {
            self.preview_error = Some(PreviewReadError { family, message });
        }
        self.pending_jump = None;
        self.close_detail_panel(window, cx);
    }

    pub fn set_family_license_override(
        &mut self,
        family: String,
        verdict: Option<LicenseVerdict>,
        cx: &mut Context<Self>,
    ) {
        let lang = self.language;
        let reason =
            verdict.map(|_| crate::i18n::pick(lang, "用户手动设置", "Manual override").to_owned());
        self.spawn_service_mutation(
            cx,
            move |svc| {
                let assessment = svc.set_license_override(&family, verdict, reason)?;
                let msg = if verdict.is_some() {
                    match lang {
                        LanguagePref::ZhCn => format!(
                            "已手动更新「{family}」授权为：{}",
                            assessment.verdict.as_str()
                        ),
                        LanguagePref::En => format!(
                            "Updated \"{family}\" license verdict to: {}",
                            assessment.verdict.as_str()
                        ),
                    }
                } else {
                    match lang {
                        LanguagePref::ZhCn => format!("已恢复「{family}」自动授权判定"),
                        LanguagePref::En => {
                            format!("Restored automatic license verdict for \"{family}\"")
                        }
                    }
                };
                Ok(Some(msg))
            },
            false,
        );
    }

    pub fn toggle_family_tag(
        &mut self,
        family: String,
        tag_name: String,
        currently_attached: bool,
        cx: &mut Context<Self>,
    ) {
        self.spawn_service_mutation(
            cx,
            move |svc| {
                if currently_attached {
                    svc.detach_tag(&family, &tag_name)?;
                } else {
                    svc.attach_tag(&family, &tag_name)?;
                }
                Ok(None)
            },
            false,
        );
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

    fn compare_notice(&self, family: &str, outcome: CompareToggleOutcome) -> String {
        let lang = self.language;
        match outcome {
            CompareToggleOutcome::Added => fmt_compare_added(
                lang,
                family,
                self.compare_state.count(),
                MAX_COMPARE_FAMILIES,
            ),
            CompareToggleOutcome::Removed => fmt_compare_removed(lang, family),
            CompareToggleOutcome::LimitReached => fmt_compare_limit(lang, MAX_COMPARE_FAMILIES),
        }
    }

    pub fn toggle_compare_family(&mut self, family: String, cx: &mut Context<Self>) {
        let outcome = self.compare_state.toggle_family(family.clone());
        let mut message = self.compare_notice(&family, outcome);
        if outcome == CompareToggleOutcome::Removed {
            self.release_hidden_selection();
        } else if outcome == CompareToggleOutcome::LimitReached {
            message.push_str(tr(self.language, StrKey::CompareRemoveFirst));
        }
        self.report_feedback(self.feedback_owner(), Some(message), None);
        cx.notify();
    }

    pub fn add_compare_family(&mut self, family: String, cx: &mut Context<Self>) {
        let outcome = self.compare_state.add_family(family.clone());
        self.last_notice = Some(self.compare_notice(&family, outcome));
        if outcome == CompareToggleOutcome::Added {
            self.last_error = None;
        }
        cx.notify();
    }

    pub fn remove_compare_family(&mut self, family: String, cx: &mut Context<Self>) {
        if self.compare_state.remove_family(&family) {
            self.release_hidden_selection();
            self.last_notice = Some(self.compare_notice(&family, CompareToggleOutcome::Removed));
            cx.notify();
        }
    }

    pub fn clear_compare_families(&mut self, cx: &mut Context<Self>) {
        self.compare_state.clear();
        self.release_hidden_selection();
        self.last_notice = Some(tr(self.language, StrKey::CompareCleared).to_owned());
        cx.notify();
    }

    fn leave_compare(&mut self) {
        if self.compare_state.active {
            self.compare_state.active = false;
            self.selection_from_compare = false;
            self.release_hidden_selection();
        }
    }

    pub fn toggle_compare_view(&mut self, cx: &mut Context<Self>) {
        if self.compare_state.active {
            return self.exit_compare_view(cx);
        }
        self.compare_state.active = true;
        if self.nav == Nav::Trash {
            self.nav = Nav::Library;
        }
        self.preview_cache.bump_generation();
        cx.notify();
    }

    pub fn exit_compare_view(&mut self, cx: &mut Context<Self>) {
        if self.compare_state.active {
            self.leave_compare();
            self.preview_cache.bump_generation();
            cx.notify();
        }
    }

    fn spawn_service_mutation(
        &mut self,
        cx: &mut Context<Self>,
        op: impl FnOnce(&FontService) -> Result<Option<String>, ServiceError> + Send + 'static,
        refresh_tray: bool,
    ) {
        let Some(svc) = self.service.clone() else {
            return;
        };
        let owner = self.feedback_owner();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { op(&svc) })
                .await;
            let _ = this.update(cx, |shell, cx| {
                match res {
                    Ok(notice) => {
                        if notice.is_some() {
                            shell.report_feedback(owner, notice, None);
                        }
                        shell.compare_state.invalidate_cache();
                        shell.reload_cached(cx);
                        if refresh_tray {
                            shell.refresh_tray_snapshot(cx);
                        }
                    }
                    Err(err) => shell.report_feedback(owner, None, Some(err.to_string())),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn toggle_family_activation(
        &mut self,
        family: String,
        currently_active: bool,
        mode: ActivationMode,
        cx: &mut Context<Self>,
    ) {
        let lang = self.language;
        let check_name = self.is_filtered_compare_selection(&family);
        self.spawn_service_mutation(
            cx,
            move |svc| {
                if check_name {
                    crate::views::compare::check_compare_name(svc, &family, lang)?;
                }
                let targets = [family];
                if currently_active {
                    svc.deactivate_fonts(&targets).map(|r| {
                        if !r.skipped_system.is_empty() {
                            Some(match lang {
                                LanguagePref::ZhCn => format!(
                                    "已跳过 {} 个系统字体（只读保护）",
                                    r.skipped_system.len()
                                ),
                                LanguagePref::En => format!(
                                    "Skipped {} System font(s) (read-only)",
                                    r.skipped_system.len()
                                ),
                            })
                        } else {
                            None
                        }
                    })
                } else {
                    svc.activate_fonts(&targets, mode).map(|r| {
                        if !r.skipped_system.is_empty() {
                            Some(match lang {
                                LanguagePref::ZhCn => format!(
                                    "已跳过 {} 个系统字体（只读保护）",
                                    r.skipped_system.len()
                                ),
                                LanguagePref::En => format!(
                                    "Skipped {} System font(s) (read-only)",
                                    r.skipped_system.len()
                                ),
                            })
                        } else if matches!(mode, ActivationMode::Session) && r.changed {
                            Some(
                                crate::i18n::pick(
                                    lang,
                                    "已启用会话激活（退出应用自动卸载）",
                                    "Session activation enabled (unloads on exit)",
                                )
                                .to_owned(),
                            )
                        } else {
                            None
                        }
                    })
                }
            },
            true,
        );
    }

    pub fn batch_set_activation(
        &mut self,
        activate: bool,
        mode: ActivationMode,
        cx: &mut Context<Self>,
    ) {
        let targets = self.selected_target_families();
        if targets.is_empty() {
            return;
        }
        let lang = self.language;
        self.spawn_service_mutation(
            cx,
            move |svc| {
                let msg = if activate {
                    svc.activate_fonts(&targets, mode).map(|r| match lang {
                        LanguagePref::ZhCn => format!(
                            "批量激活完成：{} 项生效，{} 项已激活，{} 项系统跳过",
                            r.activated.len(),
                            r.already_active.len(),
                            r.skipped_system.len()
                        ),
                        LanguagePref::En => format!(
                            "Batch activate: {} activated, {} already active, {} System skipped",
                            r.activated.len(),
                            r.already_active.len(),
                            r.skipped_system.len()
                        ),
                    })?
                } else {
                    svc.deactivate_fonts(&targets).map(|r| match lang {
                        LanguagePref::ZhCn => format!(
                            "批量停用完成：{} 项停用，{} 项已停用，{} 项系统跳过",
                            r.deactivated.len(),
                            r.already_inactive.len(),
                            r.skipped_system.len()
                        ),
                        LanguagePref::En => format!(
                            "Batch deactivate: {} deactivated, {} already inactive, {} System skipped",
                            r.deactivated.len(),
                            r.already_inactive.len(),
                            r.skipped_system.len()
                        ),
                    })?
                };
                Ok(Some(msg))
            },
            true,
        );
    }

    pub fn clear_multi_selection(&mut self, cx: &mut Context<Self>) {
        let primary = self.primary_selection().cloned();
        self.selected_families
            .retain(|f| Some(f) == primary.as_ref());
        cx.notify();
    }

    pub fn toggle_family_favorite(&mut self, family: String, cx: &mut Context<Self>) {
        let lang = self.language;
        self.spawn_service_mutation(
            cx,
            move |svc| {
                let updated = svc.toggle_favorite(&family)?;
                Ok(Some(match (lang, updated.favorite) {
                    (LanguagePref::ZhCn, true) => format!("已收藏字族「{}」", updated.family),
                    (LanguagePref::ZhCn, false) => format!("已取消收藏「{}」", updated.family),
                    (LanguagePref::En, true) => format!("Favorited \"{}\"", updated.family),
                    (LanguagePref::En, false) => format!("Unfavorited \"{}\"", updated.family),
                }))
            },
            false,
        );
    }

    #[allow(dead_code)]
    pub fn set_family_rating(&mut self, family: String, rating: u8, cx: &mut Context<Self>) {
        self.spawn_service_mutation(
            cx,
            move |svc| {
                svc.set_rating(&family, rating)?;
                Ok(None)
            },
            false,
        );
    }

    #[allow(dead_code)]
    pub fn set_family_note(&mut self, family: String, note: String, cx: &mut Context<Self>) {
        let lang = self.language;
        self.spawn_service_mutation(
            cx,
            move |svc| {
                svc.set_note(&family, &note)?;
                Ok(Some(
                    crate::i18n::pick(lang, "已更新字族备注", "Updated family note").to_owned(),
                ))
            },
            false,
        );
    }

    pub fn open_curation_modal(
        &mut self,
        kind: CurationModalKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let lang = self.language;
        self.modal_kind = Some(kind);
        self.modal_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(kind.placeholder(lang)));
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
        let lang = self.language;
        let name = self.modal_input.read(cx).value().trim().to_owned();
        if name.is_empty() {
            self.last_error =
                Some(crate::i18n::pick(lang, "名称不能为空", "Name cannot be empty").to_owned());
            cx.notify();
            return;
        }
        let Some(ref svc) = self.service else {
            return;
        };
        let res = match kind {
            CurationModalKind::CreateCollection => {
                svc.create_collection(&name, None).map(|c| match lang {
                    LanguagePref::ZhCn => format!("已创建分组「{}」", c.name),
                    LanguagePref::En => format!("Created Collection \"{}\"", c.name),
                })
            }
            CurationModalKind::CreateTag => {
                svc.create_tag(&name, self.modal_tag_color)
                    .map(|t| match lang {
                        LanguagePref::ZhCn => format!("已创建标签「{}」", t.name),
                        LanguagePref::En => format!("Created Tag \"{}\"", t.name),
                    })
            }
            CurationModalKind::TakeSnapshot => {
                svc.take_snapshot(&name, None, None)
                    .map(|r| match (lang, r.overwritten) {
                        (LanguagePref::ZhCn, true) => format!(
                            "已覆盖快照「{}」（{} 个字重）",
                            r.snapshot.name, r.snapshot.face_count
                        ),
                        (LanguagePref::ZhCn, false) => format!(
                            "已保存快照「{}」（{} 个字重）",
                            r.snapshot.name, r.snapshot.face_count
                        ),
                        (LanguagePref::En, true) => format!(
                            "Overwrote Snapshot \"{}\" ({} face(s))",
                            r.snapshot.name, r.snapshot.face_count
                        ),
                        (LanguagePref::En, false) => format!(
                            "Saved Snapshot \"{}\" ({} face(s))",
                            r.snapshot.name, r.snapshot.face_count
                        ),
                    })
            }
            CurationModalKind::TakePartialSnapshot => {
                let selected = self.selected_target_families();
                if selected.is_empty() {
                    self.close_curation_modal(cx);
                    return;
                }
                let check_name = self.is_filtered_compare_selection(&selected[0]);
                let save = move |svc: &FontService| {
                    if check_name {
                        crate::views::compare::check_compare_name(svc, &selected[0], lang)?;
                    }
                    let r = svc.take_snapshot(&name, Some(&selected), None)?;
                    Ok(match (lang, r.overwritten) {
                        (LanguagePref::ZhCn, true) => format!(
                            "已覆盖部分快照「{}」（{} 个字重）",
                            r.snapshot.name, r.snapshot.face_count
                        ),
                        (LanguagePref::ZhCn, false) => format!(
                            "已保存部分快照「{}」（{} 个字重）",
                            r.snapshot.name, r.snapshot.face_count
                        ),
                        (LanguagePref::En, true) => format!(
                            "Overwrote partial Snapshot \"{}\" ({} face(s))",
                            r.snapshot.name, r.snapshot.face_count
                        ),
                        (LanguagePref::En, false) => format!(
                            "Saved partial Snapshot \"{}\" ({} face(s))",
                            r.snapshot.name, r.snapshot.face_count
                        ),
                    })
                };
                if check_name {
                    self.close_curation_modal(cx);
                    self.spawn_service_mutation(cx, move |svc| save(svc).map(Some), false);
                    return;
                }
                save(svc)
            }
        };
        match res {
            Ok(msg) => {
                self.modal_kind = None;
                self.last_notice = Some(msg);
                self.last_error = None;
                self.reload_cached(cx);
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
        let lang = self.language;
        self.spawn_service_mutation(
            cx,
            move |svc| {
                let col = svc.add_to_collection(&collection_name, &family)?;
                Ok(Some(match lang {
                    LanguagePref::ZhCn => format!("已将「{family}」加入分组「{}」", col.name),
                    LanguagePref::En => {
                        format!("Added \"{family}\" to Collection \"{}\"", col.name)
                    }
                }))
            },
            false,
        );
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
        self.reload_for_filter(cx);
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
        self.reload_for_filter(cx);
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
        let lang = self.language;
        let res = match mode {
            SnapshotApplyMode::Switch => svc.switch_collection(&collection_name),
            SnapshotApplyMode::Merge => svc.merge_collection(&collection_name),
        };
        match res {
            Ok(r) => {
                let msg = match lang {
                    LanguagePref::ZhCn => {
                        let safety_suffix = r
                            .safety_snapshot
                            .as_deref()
                            .map(|s| format!("（已自动保存安全快照：{s}）"))
                            .unwrap_or_default();
                        format!(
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
                        )
                    }
                    LanguagePref::En => {
                        let safety_suffix = r
                            .safety_snapshot
                            .as_deref()
                            .map(|s| format!(" (Safety snapshot: {s})"))
                            .unwrap_or_default();
                        format!(
                            "Collection \"{}\" {}: {} activated, {} deactivated{}",
                            r.collection,
                            if mode == SnapshotApplyMode::Switch {
                                "switched"
                            } else {
                                "merged"
                            },
                            r.activated.len(),
                            r.deactivated.len(),
                            safety_suffix
                        )
                    }
                };
                self.last_notice = Some(msg);
                self.last_error = None;
                self.compare_state.invalidate_cache();
                self.reload_cached(cx);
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
                self.last_notice = Some(match self.language {
                    LanguagePref::ZhCn => format!("已删除分组「{collection_name}」"),
                    LanguagePref::En => format!("Deleted Collection \"{collection_name}\""),
                });
                self.last_error = None;
                self.reload_cached(cx);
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
        let lang = self.language;
        match svc.apply_snapshot(&snapshot_name, mode) {
            Ok(r) => {
                let msg = match lang {
                    LanguagePref::ZhCn => {
                        let safety_suffix = r
                            .safety_snapshot
                            .as_deref()
                            .map(|s| format!("（已自动保存安全快照：{s}）"))
                            .unwrap_or_default();
                        format!(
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
                        )
                    }
                    LanguagePref::En => {
                        let safety_suffix = r
                            .safety_snapshot
                            .as_deref()
                            .map(|s| format!(" (Safety snapshot: {s})"))
                            .unwrap_or_default();
                        format!(
                            "Snapshot \"{}\" {}: {} activated, {} deactivated, {} missing{}",
                            r.snapshot,
                            if mode == SnapshotApplyMode::Switch {
                                "switched"
                            } else {
                                "merged"
                            },
                            r.activated.len(),
                            r.deactivated.len(),
                            r.missing_files.len(),
                            safety_suffix
                        )
                    }
                };
                self.last_notice = Some(msg);
                self.last_error = None;
                self.compare_state.invalidate_cache();
                self.reload_cached(cx);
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
                self.last_notice = Some(match self.language {
                    LanguagePref::ZhCn => format!("已删除快照「{}」", deleted.name),
                    LanguagePref::En => format!("Deleted Snapshot \"{}\"", deleted.name),
                });
                self.last_error = None;
                self.reload_cached(cx);
            }
            Err(err) => {
                self.last_error = Some(err.to_string());
            }
        }
        cx.notify();
    }

    pub fn trigger_import_snapshot_json(&mut self, cx: &mut Context<Self>) {
        let Some(svc) = self.service.clone() else {
            return;
        };
        let lang = self.language;
        let title = crate::i18n::pick(lang, "导入快照 JSON 文件", "Import Snapshot JSON");
        let filter_label = crate::i18n::pick(lang, "JSON 快照文件", "JSON Snapshot");
        cx.spawn(async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    rfd::FileDialog::new()
                        .set_title(title)
                        .add_filter(filter_label, &["json"])
                        .pick_file()
                })
                .await;
            let Some(path) = picked else {
                return;
            };
            let res = cx
                .background_executor()
                .spawn(async move { svc.import_snapshot_json(&path) })
                .await;
            let _ = this.update(cx, |shell, cx| {
                match res {
                    Ok(imported) => {
                        let msg = match shell.language() {
                            LanguagePref::ZhCn => format!(
                                "已导入快照「{}」（{} 个字重）",
                                imported.snapshot.name, imported.snapshot.face_count
                            ),
                            LanguagePref::En => format!(
                                "Imported Snapshot \"{}\" ({} face(s))",
                                imported.snapshot.name, imported.snapshot.face_count
                            ),
                        };
                        shell.last_notice = Some(msg);
                        shell.last_error = None;
                        shell.reload_cached(cx);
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

    pub fn trigger_export_snapshot_json(&mut self, snapshot_name: String, cx: &mut Context<Self>) {
        let Some(svc) = self.service.clone() else {
            return;
        };
        let lang = self.language;
        let title = crate::i18n::pick(lang, "导出快照为 JSON 文件", "Export Snapshot as JSON");
        let filter_label = crate::i18n::pick(lang, "JSON 快照文件", "JSON Snapshot");
        let default_file = format!(
            "{}.json",
            snapshot_name
                .chars()
                .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                })
                .collect::<String>()
        );
        cx.spawn(async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    rfd::FileDialog::new()
                        .set_title(title)
                        .set_file_name(&default_file)
                        .add_filter(filter_label, &["json"])
                        .save_file()
                })
                .await;
            let Some(path) = picked else {
                return;
            };
            let name_for_task = snapshot_name.clone();
            let res = cx
                .background_executor()
                .spawn(async move { svc.export_snapshot_json(&name_for_task, &path) })
                .await;
            let _ = this.update(cx, |shell, cx| {
                match res {
                    Ok(exported) => {
                        let msg = match shell.language() {
                            LanguagePref::ZhCn => format!(
                                "已导出快照「{}」（{} 个字重）",
                                exported.name, exported.face_count
                            ),
                            LanguagePref::En => format!(
                                "Exported Snapshot \"{}\" ({} face(s))",
                                exported.name, exported.face_count
                            ),
                        };
                        shell.last_notice = Some(msg);
                        shell.last_error = None;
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

    pub fn set_view_mode(&mut self, mode: ViewMode, cx: &mut Context<Self>) {
        if self.view_mode != mode || self.compare_state.active {
            self.view_mode = mode;
            self.leave_compare();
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
        let mut changed = false;
        if self.filter_popover_anchor.is_some() || self.sort_popover_anchor.is_some() {
            self.filter_popover_anchor = None;
            self.sort_popover_anchor = None;
            changed = true;
        }
        if self.settings_state.dismiss_font_picker_state() {
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    pub fn toggle_format_filter(&mut self, fmt: FontFormat, cx: &mut Context<Self>) {
        self.filter_state.format = if self.filter_state.format == Some(fmt) {
            None
        } else {
            Some(fmt)
        };
        self.reload_for_filter(cx);
        self.preview_cache.bump_generation();
        cx.notify();
    }

    pub fn toggle_variable_filter(&mut self, cx: &mut Context<Self>) {
        self.filter_state.variable_only = !self.filter_state.variable_only;
        self.reload_for_filter(cx);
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
        self.reload_for_filter(cx);
        self.preview_cache.bump_generation();
        cx.notify();
    }

    pub fn toggle_license_filter(&mut self, license: LicenseFilter, cx: &mut Context<Self>) {
        self.filter_state.license = if self.filter_state.license == Some(license) {
            None
        } else {
            Some(license)
        };
        self.reload_for_filter(cx);
        self.preview_cache.bump_generation();
        cx.notify();
    }

    pub fn set_sort_order(&mut self, order: SortOrder, cx: &mut Context<Self>) {
        self.filter_state.sort = order;
        self.sort_popover_anchor = None;
        self.reload_cached(cx);
        self.preview_cache.bump_generation();
        cx.notify();
    }

    pub fn clear_all_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter_state.clear_filters();
        self.contains_chars_input
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.opentype_feature_input
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.reload_for_filter(cx);
        self.preview_cache.bump_generation();
        cx.notify();
    }

    /// Resolve effective Preview text: user input if non-empty, otherwise script-aware default.
    pub fn effective_preview_text(&self, family: &FamilySummary) -> String {
        let trimmed = self.preview_text.trim();
        if !trimmed.is_empty() && trimmed != STOCK_MIXED_PREVIEW_TEXT {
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

    pub(crate) fn feedback_owner(&self) -> FeedbackOwner {
        if self.detail_state.is_open() {
            FeedbackOwner::Preview(self.detail_state.session)
        } else {
            FeedbackOwner::Browser
        }
    }

    // A completed operation still matters after dismissal, but belongs to
    // the browser then, never to a later preview (even of the same Family).
    pub(crate) fn report_feedback(
        &mut self,
        owner: FeedbackOwner,
        notice: Option<String>,
        error: Option<String>,
    ) {
        if owner != FeedbackOwner::Browser && owner == self.feedback_owner() {
            self.detail_state.notice = notice;
            self.detail_state.error = error;
        } else {
            self.last_notice = notice;
            self.last_error = error;
        }
    }

    // Browser-only actions (Settings, Library, Trash view) never target a preview.
    pub(crate) fn set_notice(&mut self, msg: Option<String>) {
        self.last_notice = msg;
    }

    pub(crate) fn set_error(&mut self, msg: Option<String>) {
        self.last_error = msg;
    }

    pub(crate) fn last_notice(&self) -> Option<&str> {
        if self.detail_state.is_open() {
            self.detail_state.notice.as_deref()
        } else {
            self.last_notice.as_deref()
        }
    }

    fn browser_errors(&self) -> impl Iterator<Item = &str> {
        self.last_error
            .iter()
            .chain(self.preview_error.iter().map(|error| &error.message))
            .chain(&self.catalog_error)
            .chain(&self.scan_error)
            .map(String::as_str)
    }

    pub(crate) fn last_error(&self) -> Option<&str> {
        if self.detail_state.is_open() {
            self.detail_state.error.as_deref()
        } else {
            self.browser_errors().next()
        }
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
                self.last_notice = Some(
                    crate::i18n::pick(
                        self.language,
                        "已停止本地 127.0.0.1 HTTP API 服务",
                        "Stopped local 127.0.0.1 HTTP API server",
                    )
                    .to_owned(),
                );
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
                self.last_notice = Some(match self.language {
                    LanguagePref::ZhCn => {
                        format!("本地 HTTP API 与 Streamable MCP 已监听 127.0.0.1:{bound_port}")
                    }
                    LanguagePref::En => {
                        format!(
                            "Local HTTP API & Streamable MCP listening on 127.0.0.1:{bound_port}"
                        )
                    }
                });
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
                            shell.specimen_state.invalidate_face_cache();
                            shell.compare_state.invalidate_cache();
                            shell.reload_cached(cx);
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
                self.last_error = Some(match self.language {
                    LanguagePref::ZhCn => format!("启动本地 HTTP API 失败：{err}"),
                    LanguagePref::En => format!("Failed to start local HTTP API: {err}"),
                });
            }
        }
        self.refresh_tray_snapshot(cx);
        cx.notify();
    }

    pub(crate) fn bump_preview_generation(&mut self) {
        self.preview_cache.bump_generation();
    }

    pub(crate) fn evict_preview_path(&mut self, path: &std::path::Path) {
        self.preview_cache.evict_path(path);
    }

    fn schedule_debounced_reload(&mut self, cx: &mut Context<Self>) {
        let token = self.input_debounce.schedule();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(INPUT_DEBOUNCE_DELAY).await;
            let _ = this.update(cx, |shell, cx| {
                if shell.input_debounce.should_fire(token) {
                    shell.reload_for_filter(cx);
                }
            });
        })
        .detach();
    }

    // One Trash item names only the primary Family of a file. Capture other
    // Faces of a shared TTC before invalidating the old comparison columns.
    pub(crate) fn families_in_moved_files(
        &self,
        moved: &[font_core::TrashItem],
    ) -> HashSet<String> {
        let paths: HashSet<_> = moved.iter().map(|item| &item.original_path).collect();
        let mut names: HashSet<_> = moved.iter().map(|item| item.family_name.clone()).collect();
        for detail in self
            .detail_state
            .detail
            .iter()
            .chain(self.compare_state.cached_details())
        {
            if detail
                .faces
                .iter()
                .any(|face| paths.contains(&face.id.path))
            {
                names.insert(detail.family.clone());
            }
        }
        // A still-loading preview can have only its old browser row.
        for row in &self.families {
            if paths.contains(&row.sample_face_id.path) {
                names.insert(row.family.clone());
            }
        }
        names
    }

    fn reconcile_preview(
        &mut self,
        catalog: Option<&LoadedCatalog>,
        trash: Option<&TrashFeedback>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.detail_state.open_family.clone() else {
            return;
        };
        let moved = trash.is_some_and(|t| t.moved_families.contains(&open));
        let missing = match catalog {
            Some(cat) if cat.contains_family(&open) => return refresh_open_detail(self, cx),
            Some(_) if !moved => Some(fmt_missing_family(self.language, &open)),
            // A failed catalog read leaves the old rows in place. A confirmed
            // move still invalidates the preview and its shortcut target.
            None if moved => {
                self.clear_selection();
                None
            }
            None if trash.is_some() && self.detail_state.detail.is_some() => {
                self.detail_state.loading = false;
                return;
            }
            None if !self.detail_state.loading => return,
            _ => None,
        };
        self.dismiss_unavailable_preview(missing, window, cx);
    }

    fn reconcile_catalog_targets(&mut self, cat: &LoadedCatalog, filtered: Option<&str>) {
        // Removing a pin also drops its cached detail.
        for name in self.compare_state.families.clone() {
            if !cat.contains_family(&name) {
                self.compare_state.remove_family(&name);
            }
        }
        if self.selected_families.len() == 1
            && let Some(name) = self.selected_families.iter().next()
            && self.owns_preview_target(name)
        {
            if !cat.contains_family(name) {
                self.clear_selection();
            }
            return;
        }
        // Only a user filter can transfer a still-existing, unchanged single
        // selection. A mutation, removed column or dismissed jump never can.
        if let Some(name) = filtered
            && self.filter_selection() == Some(name)
            && cat.contains_family(name)
            && !cat.families.iter().any(|f| f.family == name)
            && let Some(first) = cat.families.first()
        {
            self.select_only(&first.family);
            return;
        }
        // An empty filtered view is not a cold start.
        let initialize = self.cached_search_candidates.is_empty() && !self.compare_state.active;
        if initialize || self.selected_family.is_some() || !self.selected_families.is_empty() {
            reconcile_family_selection(
                &cat.families,
                &mut self.selected_family,
                &mut self.selection_anchor,
                &mut self.selected_families,
            );
        }
    }

    fn filter_selection(&self) -> Option<&str> {
        if self.compare_state.active
            || self.selection_from_compare
            || self.detail_state.is_open()
            || self.pending_jump.is_some()
            || self.trash_state.moving_to_trash
            || self.pending_trash.is_some()
            || self.selected_families.len() != 1
        {
            return None;
        }
        self.primary_selection().map(String::as_str)
    }

    fn reload_for_filter(&mut self, cx: &mut Context<Self>) {
        self.reload_catalog(self.filter_selection().map(str::to_owned), cx);
    }

    pub(crate) fn reload_cached(&mut self, cx: &mut Context<Self>) {
        self.reload_catalog(None, cx);
    }

    fn reload_catalog(&mut self, filtered: Option<String>, cx: &mut Context<Self>) {
        self.input_debounce.cancel_pending();
        let Some(svc) = self.service.clone() else {
            return;
        };
        let req_gen = self.catalog_coord.begin_request();
        let nav = self.nav;
        let search_query = self.search_query.clone();
        let filter_state = self.filter_state.clone();
        let col_filter = self.active_collection_filter.clone();
        let tag_filter = self.active_tag_filter.clone();

        let requested_by = self.feedback_owner();
        let session = self.detail_state.session;
        self.detail_state.invalidate_load();

        cx.spawn(async move |this, cx| {
            let (cat_res, libraries) = cx
                .background_executor()
                .spawn(async move {
                    let libraries = svc.list_libraries().ok();
                    let cat_res = load_catalog_filtered(
                        &svc,
                        nav,
                        &search_query,
                        &filter_state,
                        col_filter.as_deref(),
                        tag_filter.as_deref(),
                    )
                    .map_err(|e| e.to_string());
                    (cat_res, libraries)
                })
                .await;

            let _ = this.update_in(cx, |shell, window, cx| {
                let Some(outcome) = shell.catalog_coord.take_if_current(req_gen, cat_res) else {
                    return;
                };

                // A jump starts its catalog read before opening the preview.
                // Its success cannot clear a newer detail failure, even when
                // forced dismissal has already returned focus to the browser.
                let same_session = shell.detail_state.session == session;
                let trash = shell.pending_trash.take();
                shell.catalog_error = None;
                if let Some(error) = &shell.preview_error
                    && match &trash {
                        Some(t) => t.moved_families.contains(&error.family),
                        None => same_session && outcome.is_ok(),
                    }
                {
                    shell.preview_error = None;
                }
                if trash.is_some() || requested_by == shell.feedback_owner() {
                    shell.reconcile_preview(outcome.as_ref().ok(), trash.as_ref(), window, cx);
                }
                if let Some(result) = trash {
                    shell.report_feedback(result.owner, result.notice, result.error);
                }
                match outcome {
                    Ok(cat) => {
                        let filtered = filtered.as_deref().filter(|_| same_session);
                        shell.reconcile_catalog_targets(&cat, filtered);
                        shell
                            .trash_state
                            .apply_loaded(Some(cat.trash_items), libraries);
                        shell.cached_search_candidates = cat.jump_candidates;
                        shell.status = cat.status;
                        shell.scope_counts = cat.scope_counts;
                        shell.families = cat.families;
                        shell.collections = cat.collections;
                        shell.tags = cat.tags;
                        shell.snapshots = cat.snapshots;
                        shell.coverage = cat.coverage;
                        shell.reveal_pending_jump();
                    }
                    Err(err) => {
                        shell.cancel_pending_jump();
                        shell.trash_state.apply_loaded(None, libraries);
                        shell.catalog_error = Some(err);
                    }
                }
                shell.refresh_tray_snapshot(cx);
                shell.preview_cache.bump_generation();
                cx.notify();
            });
        })
        .detach();
    }

    pub fn start_background_scan(&mut self, cx: &mut Context<Self>) {
        if self.scanning {
            return;
        }
        let Some(svc) = self.service.clone() else {
            return;
        };
        let ui_had_families = !self.families.is_empty() || self.status.total_families > 0;
        self.scanning = true;
        self.scan_progress = None;
        cx.notify();

        let channel = Arc::new(ScanEventChannel::new());
        let channel_prod = Arc::clone(&channel);

        cx.background_executor()
            .spawn(async move {
                let _close_guard = ScanChannelCloseGuard(Arc::clone(&channel_prod));
                let db_was_empty = svc
                    .status()
                    .map(|s| s.total_families == 0 && s.total_files == 0)
                    .unwrap_or(false);
                channel_prod.record_initial_db_empty(db_was_empty);
                let _ = svc.reconcile_startup();
                let res = svc
                    .scan_with_progress(|prog| {
                        channel_prod.push_progress(prog);
                    })
                    .map_err(|e| e.to_string());
                channel_prod.finish(res);
            })
            .detach();

        cx.spawn(async move |this, cx| {
            let mut coord = ScanRefreshCoordinator::new(false, COLD_START_PROGRESS_RELOAD_THROTTLE);
            loop {
                let ch = Arc::clone(&channel);
                let batch = cx
                    .background_executor()
                    .spawn(async move { ch.wait_next_blocking() })
                    .await;
                let Some(batch) = batch else {
                    let _ = this.update(cx, |shell, cx| {
                        if shell.scanning {
                            shell.scanning = false;
                            shell.scan_progress = None;
                            cx.notify();
                        }
                    });
                    break;
                };

                let is_finished = batch.finished.is_some();
                let updated = this.update(cx, |shell, cx| {
                    if let Some(db_was_empty) = batch.db_was_empty {
                        coord.set_cold_start(!ui_had_families && db_was_empty);
                    }
                    if let Some(prog) = batch.progress {
                        shell.scan_progress = Some(prog);
                        if batch.finished.is_none()
                            && coord.on_progress(prog, std::time::Instant::now())
                                == ScanProgressAction::ReloadSnapshot
                        {
                            shell.reload_cached(cx);
                        }
                    }
                    if let Some(scan_res) = batch.finished {
                        shell.scanning = false;
                        shell.scan_progress = None;
                        match scan_res {
                            Ok(report) => {
                                shell.scan_error = None;
                                let action = coord.on_finish(&report);
                                if action.invalidate_preview_bitmaps {
                                    shell.preview_cache.clear();
                                    shell.specimen_state.invalidate_face_cache();
                                    shell.compare_state.invalidate_cache();
                                }
                                if action.reload_snapshot {
                                    shell.reload_cached(cx);
                                }
                                shell.refresh_tray_snapshot(cx);
                            }
                            Err(err) => shell.scan_error = Some(err),
                        }
                    }
                    cx.notify();
                });

                if updated.is_err() || is_finished {
                    break;
                }
            }
        })
        .detach();
    }

    fn nav_item(&self, nav: Nav, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.global::<UiTheme>().tokens;
        let selected = self.nav == nav;
        let hover = t.hover.color();
        let count = nav.count(&self.scope_counts);
        let label = nav.label_for(self.language);
        div()
            .id(nav.id())
            .accessibility_id(nav.id())
            .aria_label(label)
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
                        .top(px(8.))
                        .bottom(px(8.))
                        .w(px(theme::SELECTION_PILL))
                        .rounded_full()
                        .bg(t.accent.color()),
                )
            })
            .when(!selected, |el| el.hover(move |s| s.bg(hover)))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.select_nav(nav, cx);
            }))
            .child(div().child(label))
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
        let lang = self.language;
        let material = ui.material.label_for(lang);
        let status_line = if self.scanning {
            let (processed, total) = self
                .scan_progress
                .map(|p| (p.processed_files, p.total_files))
                .unwrap_or((0, 0));
            crate::i18n::fmt_scan_progress(lang, processed, total)
        } else {
            fmt_status_summary(lang, self.status.total_families, self.status.total_faces)
        };

        let mut browse = v_flex().gap(px(2.));
        for nav in Nav::BROWSE {
            browse = browse.child(self.nav_item(nav, cx));
        }
        // A bottom bar changes the virtual lists' maximum scroll offset.
        // While batch actions are pinned, keep navigation reachable in the
        // sidebar scroller even at minimum height and large UI scale.
        let (pinned, scrolling_nav) = match self.render_batch_bar(cx) {
            Some(bar) => (bar, Some(browse)),
            None => (browse, None),
        };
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
            .child(pinned)
            .child(
                v_flex()
                    .id("sidebar-curation-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .gap(px(SPACE_LG))
                    .when_some(scrolling_nav, |el, nav| el.child(nav.flex_shrink_0()))
                    .child(render_collections_section(
                        &self.collections,
                        self.active_collection_filter.as_deref(),
                        lang,
                        cx,
                    ))
                    .child(render_tags_section(
                        &self.tags,
                        self.active_tag_filter.as_deref(),
                        lang,
                        cx,
                    ))
                    .child(render_snapshots_section(
                        &self.snapshots,
                        self.has_current_selection(),
                        lang,
                        cx,
                    )),
            )
            .child(self.nav_item(Nav::Trash, cx))
            .child(
                v_flex()
                    .px(px(SPACE_MD))
                    .gap(px(2.))
                    .child(
                        div()
                            .type_meta()
                            .font_features(theme::tnum_features())
                            .text_color(t.muted.color())
                            .child(status_line),
                    )
                    .child(
                        div()
                            .type_meta()
                            .text_color(t.muted.color())
                            .child(fmt_material_status(lang, material)),
                    ),
            )
    }

    fn empty_state(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.global::<UiTheme>().tokens;
        let lang = self.language;
        let (title, body) = if self.nav == Nav::Trash {
            (
                tr(lang, StrKey::EmptyTrashTitle),
                tr(lang, StrKey::EmptyTrashBody),
            )
        } else if self.initializing_service || self.scanning || self.catalog_coord.is_loading() {
            (
                tr(lang, StrKey::EmptyScanningTitle),
                tr(lang, StrKey::EmptyScanningBody),
            )
        } else if !self.search_query.trim().is_empty() || self.filter_state.has_active_filters() {
            (
                tr(lang, StrKey::EmptyNoMatchTitle),
                tr(lang, StrKey::EmptyNoMatchBody),
            )
        } else {
            (
                tr(lang, StrKey::EmptyLibraryTitle),
                tr(lang, StrKey::EmptyLibraryBody),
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
            ViewMode::Grid => font_grid::render_font_grid(count, &self.grid_scroll_handle, cx),
            ViewMode::List => font_list::render_font_list(count, &self.list_scroll_handle, cx),
            ViewMode::Specimen => render_specimen_wall(count, &self.specimen_scroll_handle, cx),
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
        if !self.has_current_selection() || self.selected_families.len() <= 1 {
            return None;
        }
        let t = cx.global::<UiTheme>().tokens;
        let hover = t.hover.color();
        let lang = self.language;
        let count = self.selected_families.len();
        Some(
            h_flex()
                .flex_shrink_0()
                .flex_wrap()
                .p(px(SPACE_XS))
                .gap(px(SPACE_XS))
                .items_center()
                .bg(t.bar_bg.color())
                .border_t_1()
                .border_color(t.divider.color())
                .child(
                    div()
                        .w_full()
                        .type_body()
                        .font_features(theme::tnum_features())
                        .text_color(t.ink.color())
                        .child(fmt_selected_families(lang, count)),
                )
                .child(
                    div()
                        .id("batch-activate")
                        .accessibility_id("batch-activate")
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
                        .child(tr(lang, StrKey::BatchActivate)),
                )
                .child(
                    div()
                        .id("batch-session-activate")
                        .accessibility_id("batch-session-activate")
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
                        .child(tr(lang, StrKey::BatchSessionActivate)),
                )
                .child(
                    div()
                        .id("batch-deactivate")
                        .accessibility_id("batch-deactivate")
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
                        .child(tr(lang, StrKey::BatchDeactivate)),
                )
                .child(
                    div()
                        .id("batch-trash")
                        .accessibility_id("batch-trash")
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
                            let targets = this.selected_target_families();
                            move_families_to_trash(this, targets, cx);
                        }))
                        .child(tr(lang, StrKey::BatchMoveToTrash)),
                )
                .child(
                    div()
                        .id("batch-clear")
                        .test_support()
                        .accessibility_id("batch-clear")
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
                        .child(tr(lang, StrKey::BatchClear)),
                ),
        )
    }
}

/// Build an up-to-date [`TrayMenuSnapshot`] from the active opaque theme tokens & live counts.
fn build_tray_snapshot(
    tokens: theme::Tokens,
    lang: LanguagePref,
    active_count: usize,
    session_count: usize,
    http_running: bool,
) -> TrayMenuSnapshot {
    let solid = tokens.opaque();
    TrayMenuSnapshot {
        tooltip: tr(lang, StrKey::AppTitle).to_owned(),
        show_window_label: tr(lang, StrKey::TrayShowWindow).to_owned(),
        status_line: fmt_tray_status(lang, active_count, session_count),
        http_toggle_label: if http_running {
            tr(lang, StrKey::TrayPauseHttp).to_owned()
        } else {
            tr(lang, StrKey::TrayResumeHttp).to_owned()
        },
        quit_label: tr(lang, StrKey::TrayQuit).to_owned(),
        palette: TrayPalette {
            card_bg: solid.card_bg.rgb,
            border: solid.border.rgb,
            divider: solid.divider.rgb,
            hover: solid.hover.rgb,
            ink: solid.ink.rgb,
            muted: solid.muted.rgb,
            danger: solid.danger.rgb,
        },
    }
}

/// Pure cursor movement calculator for Grid (`cols=3`), Specimen (`cols=2`), and List (`cols=1`).
pub fn compute_next_cursor_index(
    current: Option<usize>,
    total: usize,
    cols: usize,
    key: &str,
) -> Option<usize> {
    if total == 0 {
        return None;
    }
    let step = cols.max(1);
    let last = total - 1;
    let cur = current.map(|i| i.min(last));
    match key {
        "home" => Some(0),
        "end" => Some(last),
        "right" => Some(cur.map_or(0, |i| (i + 1).min(last))),
        "left" => Some(cur.map_or(0, |i| i.saturating_sub(1))),
        "down" => Some(cur.map_or(0, |i| (i + step).min(last))),
        "up" => Some(cur.map_or(0, |i| i.saturating_sub(step))),
        _ => None,
    }
}

impl Drop for AppShell {
    fn drop(&mut self) {
        if let Some(ref svc) = self.service {
            let _ = svc.cleanup_session_activations();
        }
        self.http_server.take();
        self.tray_handle.take();
    }
}

impl Render for AppShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Release GPU textures for any LRU-evicted preview bitmaps before painting this frame.
        self.preview_cache.drain_evicted(window);

        let t = cx.global::<UiTheme>().tokens;
        let hover = t.hover.color();
        let lang = self.language;
        let settings_open = self.settings_state.open;
        let palette_open = self.command_palette.open;
        let shortcuts_open = self.shortcuts_modal_open;

        let title_row = h_flex()
            .items_center()
            .gap(px(SPACE_SM))
            .when_some(crate::brand_icon::titlebar_icon_image(), |el, icon| {
                el.child(
                    img(icon)
                        .w(px(18.))
                        .h(px(18.))
                        .flex_shrink_0()
                        .object_fit(ObjectFit::Contain),
                )
            })
            .child(
                div()
                    .type_body()
                    .text_color(t.ink.color())
                    .child(tr(lang, StrKey::AppTitle)),
            )
            .child(
                div()
                    .id("titlebar-settings-toggle")
                    .accessibility_id("titlebar-settings-toggle")
                    .aria_label(if settings_open {
                        tr(lang, StrKey::TitleBackToLibrary)
                    } else {
                        tr(lang, StrKey::TitleSettings)
                    })
                    .h(px(24.))
                    .px(px(SPACE_SM))
                    .flex()
                    .items_center()
                    .rounded(px(theme::RADIUS_CONTROL))
                    .border_1()
                    .shadow_none()
                    .type_meta()
                    .cursor_pointer()
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                    })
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
                        tr(lang, StrKey::TitleBackToLibrary)
                    } else {
                        tr(lang, StrKey::TitleSettings)
                    }),
            )
            .child(
                div()
                    .id("titlebar-command-palette")
                    .accessibility_id("titlebar-command-palette")
                    .aria_label(tr(lang, StrKey::TitleCommandPalette))
                    .h(px(24.))
                    .px(px(SPACE_SM))
                    .flex()
                    .items_center()
                    .rounded(px(theme::RADIUS_CONTROL))
                    .border_1()
                    .shadow_none()
                    .type_meta()
                    .cursor_pointer()
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .when(palette_open, |el| {
                        el.bg(t.selection.color())
                            .border_color(t.accent.color())
                            .text_color(t.accent_text.color())
                    })
                    .when(!palette_open, |el| {
                        el.bg(t.tile_bg.color())
                            .border_color(t.border.color())
                            .text_color(t.muted.color())
                            .hover(move |s| s.bg(hover))
                    })
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        toggle_command_palette(this, window, cx);
                    }))
                    .child(format!(
                        "{} (Ctrl+K)",
                        tr(lang, StrKey::TitleCommandPalette)
                    )),
            )
            .child(
                div()
                    .id("titlebar-shortcuts-help")
                    .accessibility_id("titlebar-shortcuts-help")
                    .aria_label(tr(lang, StrKey::TitleShortcuts))
                    .h(px(24.))
                    .px(px(SPACE_SM))
                    .flex()
                    .items_center()
                    .rounded(px(theme::RADIUS_CONTROL))
                    .border_1()
                    .shadow_none()
                    .type_meta()
                    .cursor_pointer()
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .when(shortcuts_open, |el| {
                        el.bg(t.selection.color())
                            .border_color(t.accent.color())
                            .text_color(t.accent_text.color())
                    })
                    .when(!shortcuts_open, |el| {
                        el.bg(t.tile_bg.color())
                            .border_color(t.border.color())
                            .text_color(t.muted.color())
                            .hover(move |s| s.bg(hover))
                    })
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.toggle_shortcuts_modal(window, cx);
                    }))
                    .child("?"),
            );

        let command_palette_overlay = render_command_palette(self, cx);
        let shortcuts_overlay = render_shortcuts_modal(self, cx);

        if settings_open {
            let settings_body = render_settings_view(self, window, cx);
            let font_picker_popover = render_settings_font_picker_popover(self, cx);
            let repair_confirm = render_settings_confirm_dialog(self, cx);

            return v_flex()
                .id("app-shell-root")
                .track_focus(&self.root_focus)
                .size_full()
                .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if this.handle_root_capture_key_down(event, window, cx) {
                        cx.stop_propagation();
                    }
                }))
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if this.handle_root_key_down(event, window, cx) {
                        cx.stop_propagation();
                    }
                }))
                .child(TitleBar::new().child(title_row))
                .child(settings_body)
                .when_some(font_picker_popover, |el, pop| el.child(pop))
                .when_some(repair_confirm, |el, dlg| el.child(dlg))
                .when_some(command_palette_overlay, |el, pal| el.child(pal))
                .when_some(shortcuts_overlay, |el, dlg| el.child(dlg));
        }

        let toolbar = render_toolbar(
            &self.search,
            &self.preview_input,
            &self.size_slider,
            self.preview_size,
            self.view_mode,
            self.scanning,
            self.scan_progress,
            self.filter_state.active_filter_count(),
            self.filter_popover_anchor.is_some(),
            self.filter_state.sort,
            self.sort_popover_anchor.is_some(),
            self.compare_state.count(),
            self.compare_state.active,
            &self.filter_trigger_focus,
            &self.sort_trigger_focus,
            lang,
            cx,
        );
        let content = self.content_area(window, cx);
        let detail_modal = render_detail_modal(self, window, cx);
        let filter_popover = self.filter_popover_anchor.map(|anchor| {
            render_filter_popover(
                anchor,
                self.filter_popover_focus.clone(),
                self.filter_trigger_focus.clone(),
                &self.filter_state,
                self.coverage,
                &self.contains_chars_input,
                &self.opentype_feature_input,
                lang,
                cx,
            )
        });
        let sort_popover = self.sort_popover_anchor.map(|anchor| {
            render_sort_popover(
                anchor,
                self.sort_popover_focus.clone(),
                self.sort_trigger_focus.clone(),
                self.filter_state.sort,
                lang,
                cx,
            )
        });

        let confirm_dialog = render_trash_confirm_dialog(self, cx);
        let modal = self.modal_kind.map(|kind| {
            render_curation_modal(kind, &self.modal_input, self.modal_tag_color, lang, cx)
        });
        let context_menu = self.context_menu.clone();

        v_flex()
            .id("app-shell-root")
            .track_focus(&self.root_focus)
            .size_full()
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if this.handle_root_capture_key_down(event, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if this.handle_root_key_down(event, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                if !this.detail_state.is_open() {
                    handle_external_paths_drop(this, paths, cx);
                }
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
                            .when_some(self.last_notice.clone(), |el, note| {
                                let message = SharedString::from(note);
                                el.child(
                                    div()
                                        .px(px(SPACE_XL))
                                        .pb(px(SPACE_SM))
                                        .type_meta()
                                        .font_features(theme::tnum_features())
                                        .text_color(t.accent_text.color())
                                        .child(message.clone().test_text(message)),
                                )
                            })
                            .children(self.browser_errors().map(|err| {
                                let message = SharedString::from(fmt_error_banner(lang, err));
                                div()
                                    .px(px(SPACE_XL))
                                    .pb(px(SPACE_SM))
                                    .type_meta()
                                    .font_features(theme::tnum_features())
                                    .text_color(t.danger.color())
                                    .child(message.clone().test_text(message))
                            }))
                            .child(div().h(px(1.)).bg(t.divider.color()))
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_h_0()
                                    .w_full()
                                    .items_start()
                                    .child(content),
                            ),
                    ),
            )
            .when_some(detail_modal, |el, dlg| el.child(dlg))
            .when_some(confirm_dialog, |el, dlg| el.child(dlg))
            .when_some(modal, |el, dialog| el.child(dialog))
            .when_some(filter_popover, |el, pop| el.child(pop))
            .when_some(sort_popover, |el, pop| el.child(pop))
            .when_some(context_menu, |el, menu| el.child(menu))
            .when_some(command_palette_overlay, |el, pal| el.child(pal))
            .when_some(shortcuts_overlay, |el, dlg| el.child(dlg))
    }
}

const COLD_START_PROGRESS_RELOAD_THROTTLE: std::time::Duration =
    std::time::Duration::from_millis(180);

/// UI action emitted for an in-flight [`font_core::scanner::ScanProgress`] event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScanProgressAction {
    /// Refresh only the `扫描中 X/Y` / `Scanning X/Y` progress readout without reloading lists.
    UpdateReadoutOnly,
    /// Refresh readout and trigger an asynchronous progressive snapshot reload (`reload_cached`).
    ReloadSnapshot,
}

/// UI action emitted when a background scan completes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ScanFinishAction {
    pub reload_snapshot: bool,
    pub invalidate_preview_bitmaps: bool,
}

/// Dual-mode state machine coordinating cold-start progressive list display vs. warm-start
/// non-jittering background refresh.
#[derive(Debug, Clone)]
pub(crate) struct ScanRefreshCoordinator {
    cold_start: bool,
    throttle: std::time::Duration,
    last_progressive_reload: Option<std::time::Instant>,
}

impl ScanRefreshCoordinator {
    pub fn new(cold_start: bool, throttle: std::time::Duration) -> Self {
        Self {
            cold_start,
            throttle,
            last_progressive_reload: None,
        }
    }

    pub fn set_cold_start(&mut self, cold_start: bool) {
        self.cold_start = cold_start;
    }

    pub fn on_progress(
        &mut self,
        progress: font_core::scanner::ScanProgress,
        now: std::time::Instant,
    ) -> ScanProgressAction {
        if !self.cold_start || !progress.batch_committed {
            return ScanProgressAction::UpdateReadoutOnly;
        }
        match self.last_progressive_reload {
            None => {
                self.last_progressive_reload = Some(now);
                ScanProgressAction::ReloadSnapshot
            }
            Some(prev) if now.saturating_duration_since(prev) >= self.throttle => {
                self.last_progressive_reload = Some(now);
                ScanProgressAction::ReloadSnapshot
            }
            Some(_) => ScanProgressAction::UpdateReadoutOnly,
        }
    }

    pub fn on_finish(&mut self, report: &font_core::model::ScanReport) -> ScanFinishAction {
        ScanFinishAction {
            reload_snapshot: true,
            invalidate_preview_bitmaps: !self.cold_start
                && (report.parsed_files > 0 || report.removed_files > 0),
        }
    }
}

#[derive(Debug)]
pub(crate) struct ScanEventBatch {
    pub db_was_empty: Option<bool>,
    pub progress: Option<font_core::scanner::ScanProgress>,
    pub finished: Option<Result<font_core::model::ScanReport, String>>,
}

struct ScanEventInner {
    db_was_empty: Option<bool>,
    latest_progress: Option<font_core::scanner::ScanProgress>,
    pending_batch_committed: bool,
    finished: Option<Result<font_core::model::ScanReport, String>>,
    closed: bool,
}

/// Zero-polling event-driven channel bridging background `scan_with_progress` events to GPUI,
/// coalescing intermediate file ticks without ever dropping `batch_committed`.
pub(crate) struct ScanEventChannel {
    state: std::sync::Mutex<ScanEventInner>,
    ready: std::sync::Condvar,
}

impl ScanEventChannel {
    pub fn new() -> Self {
        Self {
            state: std::sync::Mutex::new(ScanEventInner {
                db_was_empty: None,
                latest_progress: None,
                pending_batch_committed: false,
                finished: None,
                closed: false,
            }),
            ready: std::sync::Condvar::new(),
        }
    }

    pub fn record_initial_db_empty(&self, empty: bool) {
        if let Ok(mut guard) = self.state.lock() {
            guard.db_was_empty = Some(empty);
        }
    }

    pub fn push_progress(&self, progress: font_core::scanner::ScanProgress) {
        if let Ok(mut guard) = self.state.lock() {
            if guard.closed {
                return;
            }
            guard.pending_batch_committed |= progress.batch_committed;
            guard.latest_progress = Some(progress);
            self.ready.notify_one();
        }
    }

    pub fn finish(&self, result: Result<font_core::model::ScanReport, String>) {
        if let Ok(mut guard) = self.state.lock() {
            guard.finished = Some(result);
            guard.closed = true;
            self.ready.notify_all();
        }
    }

    pub fn close(&self) {
        if let Ok(mut guard) = self.state.lock()
            && !guard.closed
        {
            guard.closed = true;
            self.ready.notify_all();
        }
    }

    pub fn wait_next_blocking(&self) -> Option<ScanEventBatch> {
        let mut guard = self.state.lock().ok()?;
        loop {
            if guard.latest_progress.is_some() || guard.finished.is_some() {
                let db_was_empty = guard.db_was_empty.take();
                let mut progress = guard.latest_progress.take();
                let committed = std::mem::replace(&mut guard.pending_batch_committed, false);
                if let Some(ref mut p) = progress
                    && committed
                {
                    p.batch_committed = true;
                }
                let finished = guard.finished.take();
                return Some(ScanEventBatch {
                    db_was_empty,
                    progress,
                    finished,
                });
            }
            if guard.closed {
                return None;
            }
            guard = self.ready.wait(guard).ok()?;
        }
    }
}

struct ScanChannelCloseGuard(Arc<ScanEventChannel>);

impl Drop for ScanChannelCloseGuard {
    fn drop(&mut self) {
        self.0.close();
    }
}

#[cfg(test)]
mod preview_tests;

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

    use super::{
        CatalogLoadCoordinator, INPUT_DEBOUNCE_DELAY, InputDebounceCoordinator, Nav,
        compute_next_cursor_index, load_catalog, load_catalog_filtered, reconcile_family_selection,
    };
    use crate::views::filter_popover::FilterState;

    #[test]
    fn keyboard_cursor_navigation_handles_grid_list_specimen_and_bounds() {
        assert_eq!(compute_next_cursor_index(None, 0, 3, "down"), None);
        assert_eq!(compute_next_cursor_index(None, 7, 3, "down"), Some(0));
        assert_eq!(compute_next_cursor_index(Some(0), 7, 3, "right"), Some(1));
        assert_eq!(compute_next_cursor_index(Some(1), 7, 3, "down"), Some(4));
        assert_eq!(compute_next_cursor_index(Some(4), 7, 3, "down"), Some(6));
        assert_eq!(compute_next_cursor_index(Some(4), 7, 3, "up"), Some(1));
        assert_eq!(compute_next_cursor_index(Some(1), 7, 3, "up"), Some(0));
        assert_eq!(compute_next_cursor_index(Some(5), 7, 1, "left"), Some(4));
        assert_eq!(compute_next_cursor_index(Some(0), 7, 2, "end"), Some(6));
        assert_eq!(compute_next_cursor_index(Some(6), 7, 2, "home"), Some(0));
    }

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
        let all = load_catalog(&svc, Nav::Library, "", &default_filter).unwrap();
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
        let session = load_catalog(&svc, Nav::SessionActive, "", &default_filter).unwrap();
        assert_eq!(Nav::SessionActive.count(&session.scope_counts), 1);
        assert_eq!(session.families.len(), 1);
        assert_eq!(session.families[0].family, "CustomFont");

        let searched = load_catalog(&svc, Nav::Library, "定制", &default_filter).unwrap();
        assert_eq!(searched.families.len(), 1);
        assert_eq!(searched.families[0].family, "CustomFont");
        assert!(searched.families[0].has_variable);

        // Filtering by Collection and Tag works cleanly through load_catalog_filtered.
        svc.create_collection("Poster", None).unwrap();
        svc.add_to_collection("Poster", "CustomFont").unwrap();
        svc.create_tag("Display", TagColorKey::Amber).unwrap();
        svc.attach_tag("CustomFont", "Display").unwrap();

        let by_col = load_catalog_filtered(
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

        let by_tag = load_catalog_filtered(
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
        let filtered = load_catalog(&svc, Nav::Library, "", &free_desc).unwrap();
        assert_eq!(filtered.families.len(), 2);
        assert_eq!(filtered.families[0].family, "SysFont");
    }

    #[test]
    fn snapshot_generation_discards_stale_responses_and_preserves_valid_selection() {
        let tmp = TempDir::new().unwrap();
        let lib_dir = tmp.path().join("lib");
        fs::create_dir_all(&lib_dir).unwrap();
        fs::write(
            lib_dir.join("Alpha.ttf"),
            build_ttf(&TestFontSpec::regular("Alpha Sans")),
        )
        .unwrap();
        fs::write(
            lib_dir.join("Beta.ttf"),
            build_ttf(&TestFontSpec::regular("Beta Serif")),
        )
        .unwrap();

        let svc = FontService::open_with_activator(
            DataRoot::new(tmp.path().join("data"), true),
            Some(vec![ScanSourceDir {
                source: Source::Library,
                path: lib_dir,
            }]),
            Arc::new(InMemoryFontActivator::new()),
        )
        .unwrap();
        svc.scan().unwrap();
        svc.set_favorite("Beta Serif", true).unwrap();

        let default_filter = FilterState::default();
        let all_snap = load_catalog(&svc, Nav::Library, "", &default_filter).unwrap();
        let fav_snap = load_catalog(&svc, Nav::Favorites, "", &default_filter).unwrap();

        let mut coord = CatalogLoadCoordinator::default();
        let gen_all = coord.begin_request();
        let gen_fav = coord.begin_request();
        assert!(gen_fav > gen_all);
        assert!(coord.is_loading());

        let mut selected_family: Option<String> = None;
        let mut selection_anchor: Option<String> = None;
        let mut selected_families = std::collections::HashSet::new();

        // Newer Favorites query arrives first: must apply cleanly.
        let applied_fav = coord
            .take_if_current(gen_fav, Ok::<_, String>(all_snap_clone_like(&fav_snap)))
            .expect("latest generation must apply")
            .expect("catalog ok");
        reconcile_family_selection(
            &applied_fav.families,
            &mut selected_family,
            &mut selection_anchor,
            &mut selected_families,
        );
        assert!(!coord.is_loading());
        assert_eq!(applied_fav.families.len(), 1);
        assert_eq!(applied_fav.families[0].family, "Beta Serif");
        assert_eq!(selected_family.as_deref(), Some("Beta Serif"));
        assert!(selected_families.contains("Beta Serif"));

        // Older Library query finishes later out-of-order: MUST be discarded!
        let stale = coord.take_if_current(gen_all, Ok::<_, String>(all_snap));
        assert!(stale.is_none(), "stale generation must be discarded");
        assert_eq!(selected_family.as_deref(), Some("Beta Serif"));

        // Subsequent Library reload preserves existing "Beta Serif" selection instead of resetting to index 0.
        let gen_all_2 = coord.begin_request();
        let all_snap_2 = load_catalog(&svc, Nav::Library, "", &default_filter).unwrap();
        let applied_all_2 = coord
            .take_if_current(gen_all_2, Ok::<_, String>(all_snap_2))
            .expect("gen_all_2 must apply")
            .expect("catalog ok");
        reconcile_family_selection(
            &applied_all_2.families,
            &mut selected_family,
            &mut selection_anchor,
            &mut selected_families,
        );
        assert_eq!(applied_all_2.families.len(), 2);
        assert_eq!(selected_family.as_deref(), Some("Beta Serif"));
    }

    fn all_snap_clone_like(src: &super::LoadedCatalog) -> super::LoadedCatalog {
        super::LoadedCatalog {
            status: src.status.clone(),
            scope_counts: src.scope_counts,
            families: src.families.clone(),
            jump_candidates: src.jump_candidates.clone(),
            collections: src.collections.clone(),
            tags: src.tags.clone(),
            snapshots: src.snapshots.clone(),
            trash_items: src.trash_items.clone(),
            coverage: src.coverage,
        }
    }

    #[test]
    fn cold_and_warm_scan_refresh_state_machine_throttles_cold_batches_and_protects_warm_view() {
        use super::{ScanEventChannel, ScanProgressAction, ScanRefreshCoordinator};
        use font_core::model::ScanReport;
        use font_core::scanner::ScanProgress;
        use std::time::{Duration, Instant};

        let t0 = Instant::now();
        let throttle = Duration::from_millis(180);

        // 1. Empty-cache cold start: progressively reloads on `batch_committed` throttled to >= 180 ms.
        let mut cold = ScanRefreshCoordinator::new(true, throttle);
        assert_eq!(
            cold.on_progress(
                ScanProgress {
                    processed_files: 0,
                    total_files: 120,
                    parsed_files: 0,
                    cached_files: 0,
                    batch_committed: false,
                },
                t0,
            ),
            ScanProgressAction::UpdateReadoutOnly
        );
        // First committed batch triggers immediate progressive reload.
        assert_eq!(
            cold.on_progress(
                ScanProgress {
                    processed_files: 32,
                    total_files: 120,
                    parsed_files: 32,
                    cached_files: 0,
                    batch_committed: true,
                },
                t0 + Duration::from_millis(40),
            ),
            ScanProgressAction::ReloadSnapshot
        );
        // Committed batch within < 180 ms window is throttled to readout-only.
        assert_eq!(
            cold.on_progress(
                ScanProgress {
                    processed_files: 64,
                    total_files: 120,
                    parsed_files: 64,
                    cached_files: 0,
                    batch_committed: true,
                },
                t0 + Duration::from_millis(219),
            ),
            ScanProgressAction::UpdateReadoutOnly
        );
        // Committed batch at >= 180 ms since last reload triggers progressive reload again.
        assert_eq!(
            cold.on_progress(
                ScanProgress {
                    processed_files: 96,
                    total_files: 120,
                    parsed_files: 96,
                    cached_files: 0,
                    batch_committed: true,
                },
                t0 + Duration::from_millis(220),
            ),
            ScanProgressAction::ReloadSnapshot
        );
        let cold_finish = cold.on_finish(&ScanReport {
            total_files: 120,
            parsed_files: 120,
            cached_files: 0,
            removed_files: 0,
            total_faces: 120,
            total_families: 120,
            errors: Vec::new(),
            duration_ms: 300,
        });
        assert!(cold_finish.reload_snapshot);
        assert!(
            !cold_finish.invalidate_preview_bitmaps,
            "cold start completion must keep progressively rendered preview bitmaps"
        );

        // 2. Warm start / manual rescan: never reloads mid-scan (preserving scroll/selection stability),
        //    and avoids clearing PreviewCache bitmaps when parsed_files == 0 && removed_files == 0.
        let mut warm = ScanRefreshCoordinator::new(false, throttle);
        assert_eq!(
            warm.on_progress(
                ScanProgress {
                    processed_files: 32,
                    total_files: 500,
                    parsed_files: 32,
                    cached_files: 400,
                    batch_committed: true,
                },
                t0 + Duration::from_millis(50),
            ),
            ScanProgressAction::UpdateReadoutOnly
        );
        let warm_unchanged_finish = warm.on_finish(&ScanReport {
            total_files: 500,
            parsed_files: 0,
            cached_files: 500,
            removed_files: 0,
            total_faces: 620,
            total_families: 500,
            errors: Vec::new(),
            duration_ms: 12,
        });
        assert!(warm_unchanged_finish.reload_snapshot);
        assert!(!warm_unchanged_finish.invalidate_preview_bitmaps);

        let warm_mutated_finish = warm.on_finish(&ScanReport {
            total_files: 499,
            parsed_files: 0,
            cached_files: 499,
            removed_files: 1,
            total_faces: 618,
            total_families: 499,
            errors: Vec::new(),
            duration_ms: 15,
        });
        assert!(warm_mutated_finish.reload_snapshot);
        assert!(warm_mutated_finish.invalidate_preview_bitmaps);

        // 3. Coalescing event channel preserves `batch_committed = true` across rapid progress updates.
        let channel = ScanEventChannel::new();
        channel.record_initial_db_empty(true);
        channel.push_progress(ScanProgress {
            processed_files: 32,
            total_files: 64,
            parsed_files: 32,
            cached_files: 0,
            batch_committed: true,
        });
        channel.push_progress(ScanProgress {
            processed_files: 35,
            total_files: 64,
            parsed_files: 35,
            cached_files: 0,
            batch_committed: false,
        });
        let batch = channel
            .wait_next_blocking()
            .expect("coalesced progress event");
        assert_eq!(batch.db_was_empty, Some(true));
        let p = batch.progress.expect("progress present");
        assert_eq!(p.processed_files, 35);
        assert!(
            p.batch_committed,
            "coalescing a non-commit tick after a committed batch must not drop batch_committed"
        );
        assert!(batch.finished.is_none());

        channel.finish(Err("synthetic failure".into()));
        let end_batch = channel.wait_next_blocking().expect("finish event");
        assert_eq!(end_batch.finished, Some(Err("synthetic failure".into())));
        assert!(channel.wait_next_blocking().is_none());
    }

    #[test]
    fn input_debounce_coalesces_rapid_edits_and_cancels_on_immediate_reload() {
        assert_eq!(INPUT_DEBOUNCE_DELAY, std::time::Duration::from_millis(120));

        let mut debounce = InputDebounceCoordinator::default();
        assert!(!debounce.is_pending());

        let t1 = debounce.schedule();
        let t2 = debounce.schedule();
        let t3 = debounce.schedule();
        assert!(t1 < t2 && t2 < t3);
        assert!(debounce.is_pending());

        // Superseded keystrokes MUST NOT fire.
        assert!(!debounce.should_fire(t1));
        assert!(!debounce.should_fire(t2));
        assert!(debounce.is_pending());

        // Latest keystroke fires exactly once.
        assert!(debounce.should_fire(t3));
        assert!(!debounce.is_pending());
        assert!(!debounce.should_fire(t3));

        // Immediate reload (Nav switch / Clear All / Quick Jump) synchronously invalidates
        // any in-flight debounce timer so a delayed wakeup never overwrites the newer state.
        let t4 = debounce.schedule();
        assert!(debounce.is_pending());
        debounce.cancel_pending();
        assert!(!debounce.is_pending());
        assert!(!debounce.should_fire(t4));
    }

    #[test]
    fn load_snapshot_filtered_populates_full_jump_candidates_across_scopes_and_over_200_families() {
        use font_core::db::{ScannedFileRecord, StateDb};
        use font_core::model::{Face, FaceId, FontFormat};
        use font_core::paths::normalize_path_key;

        let tmp = TempDir::new().unwrap();
        let data_root = DataRoot::new(tmp.path().join("data"), true);
        let lib_dir = tmp.path().join("lib");
        fs::create_dir_all(&lib_dir).unwrap();

        let svc = FontService::open_with_activator(
            data_root.clone(),
            Some(vec![ScanSourceDir {
                source: Source::Library,
                path: lib_dir.clone(),
            }]),
            Arc::new(InMemoryFontActivator::new()),
        )
        .unwrap();

        {
            let mut db = StateDb::open(&data_root.db_path()).unwrap();
            let now_secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs() as i64;
            for idx in 0..215usize {
                let p = lib_dir.join(format!("fam_{idx:03}.ttf"));
                let face = Face {
                    id: FaceId {
                        path: p.clone(),
                        index: 0,
                    },
                    source: Source::Library,
                    format: FontFormat::Ttf,
                    family: format!("Shell Fam {idx:03}"),
                    localized_family: Some(format!("桌面字族{idx:03}")),
                    style: "Regular".into(),
                    postscript_name: None,
                    active: idx == 0,
                    session_only: false,
                    is_variable: false,
                    weight_class: 400,
                    is_italic: false,
                    glyph_count: 16,
                    char_count: 16,
                    cjk_count: 0,
                    scripts: vec!["Latin".into()],
                    opentype_features: Vec::new(),
                    copyright: None,
                    license_text: None,
                    license_url: None,
                    version: None,
                    designer: None,
                    manufacturer: None,
                    file_size: 512,
                    file_hash: None,
                    cmap_ranges: vec![(0x41, 0x5A)],
                };
                db.upsert_file_and_faces(
                    &ScannedFileRecord {
                        normalized_path: normalize_path_key(&p),
                        original_path: p,
                        source: Source::Library,
                        format: FontFormat::Ttf,
                        mtime_secs: now_secs,
                        mtime_nanos: 0,
                        file_size: 512,
                        file_hash: None,
                    },
                    &[face],
                )
                .unwrap();
            }
        }
        svc.set_favorite("Shell Fam 007", true).unwrap();

        let default_filter = FilterState::default();
        let all = load_catalog(&svc, Nav::Library, "", &default_filter).unwrap();
        assert_eq!(all.families.len(), 215);
        assert_eq!(all.jump_candidates.len(), 215);

        // Even while viewing Favorites (1 family) or Trash (0 families), jump_candidates
        // retains all 215 families in memory for zero-DB context-menu quick search.
        let fav =
            load_catalog_filtered(&svc, Nav::Favorites, "", &default_filter, None, None).unwrap();
        assert_eq!(fav.families.len(), 1);
        assert_eq!(fav.jump_candidates.len(), 215);
        assert!(
            fav.jump_candidates
                .iter()
                .any(|c| c.family == "Shell Fam 000" && c.is_active)
        );

        let trash = load_catalog(&svc, Nav::Trash, "", &default_filter).unwrap();
        assert!(trash.families.is_empty());
        assert_eq!(trash.jump_candidates.len(), 215);
    }
}
