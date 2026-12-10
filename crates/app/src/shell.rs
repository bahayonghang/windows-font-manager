//! Main window shell: title bar, sidebar, toolbar and real scanned font list.
//!
//! Connects directly to [`wfm::FontService`] (`ADR-0005`): reads cached SQLite
//! state immediately on startup, runs one incremental scan on a background
//! executor thread, and refreshes the UI once when complete (zero idle timers).
//! Layout follows `DESIGN.md` (232 px sidebar, 3 px joined selection pill,
//! neutral washes over Mica, no card shadows).

use std::ops::Range;
use std::sync::Arc;

use font_core::db::{FamilyFilter, FamilyScope};
use font_core::model::{FamilySummary, StatusSummary};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{TitleBar, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use wfm::{FontService, MAX_LIMIT, PageParams, ServiceError};

use crate::material;
use crate::theme::{self, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XL, SPACE_XS, TypeScale, UiTheme};

/// Sidebar destinations. Mirrors the browse scopes in `GLOSSARY.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nav {
    Library,
    Favorites,
    Active,
    Inactive,
    System,
    Trash,
}

impl Nav {
    const BROWSE: [Nav; 5] = [
        Nav::Library,
        Nav::Favorites,
        Nav::Active,
        Nav::Inactive,
        Nav::System,
    ];

    fn label(self) -> &'static str {
        match self {
            Nav::Library => "全部字体",
            Nav::Favorites => "收藏",
            Nav::Active => "已激活",
            Nav::Inactive => "已停用",
            Nav::System => "系统字体",
            Nav::Trash => "回收站",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Nav::Library => "nav-library",
            Nav::Favorites => "nav-favorites",
            Nav::Active => "nav-active",
            Nav::Inactive => "nav-inactive",
            Nav::System => "nav-system",
            Nav::Trash => "nav-trash",
        }
    }

    fn scope(self) -> Option<FamilyScope> {
        match self {
            Nav::Library => Some(FamilyScope::All),
            Nav::Favorites => Some(FamilyScope::Favorites),
            Nav::Active => Some(FamilyScope::Active),
            Nav::Inactive => Some(FamilyScope::Inactive),
            Nav::System => Some(FamilyScope::System),
            Nav::Trash => None,
        }
    }

    fn count(self, status: &StatusSummary) -> usize {
        match self {
            Nav::Library => status.total_families,
            Nav::Favorites => status.favorite_families,
            Nav::Active => status.active_families,
            Nav::Inactive => status.inactive_families,
            Nav::System => status.system_families,
            Nav::Trash => status.trash_count,
        }
    }
}

/// How the font list is laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    Grid,
    List,
    Specimen,
}

impl ViewMode {
    const ALL: [ViewMode; 3] = [ViewMode::Grid, ViewMode::List, ViewMode::Specimen];

    fn label(self) -> &'static str {
        match self {
            ViewMode::Grid => "卡片",
            ViewMode::List => "列表",
            ViewMode::Specimen => "样张",
        }
    }

    fn id(self) -> &'static str {
        match self {
            ViewMode::Grid => "view-grid",
            ViewMode::List => "view-list",
            ViewMode::Specimen => "view-specimen",
        }
    }
}

/// Snapshot loaded from `FontService` for one UI view state.
struct LoadedSnapshot {
    status: StatusSummary,
    families: Vec<FamilySummary>,
}

/// Page through `FontService::list_families` without bypassing service limits.
fn load_snapshot(
    service: &FontService,
    nav: Nav,
    search: &str,
) -> Result<LoadedSnapshot, ServiceError> {
    let status = service.status()?;
    let Some(scope) = nav.scope() else {
        return Ok(LoadedSnapshot {
            status,
            families: Vec::new(),
        });
    };

    let filter = FamilyFilter {
        scope,
        search: if search.trim().is_empty() {
            None
        } else {
            Some(search.trim().to_owned())
        },
    };

    let mut families = Vec::new();
    let mut offset = 0usize;
    loop {
        let page =
            service.list_families(&filter, PageParams::new(Some(MAX_LIMIT), Some(offset)))?;
        families.extend(page.items);
        match page.next_offset {
            Some(next) if page.has_more => offset = next,
            _ => break,
        }
    }
    Ok(LoadedSnapshot { status, families })
}

pub struct AppShell {
    nav: Nav,
    view_mode: ViewMode,
    search: Entity<InputState>,
    search_query: String,
    service: Option<Arc<FontService>>,
    status: StatusSummary,
    families: Vec<FamilySummary>,
    scanning: bool,
    last_error: Option<String>,
    _appearance: Subscription,
    _activation: Subscription,
    _search_sub: Subscription,
}

impl AppShell {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Moment 1: sync DWM immersive dark mode before the first frame paints.
        let initial_dark = cx.global::<UiTheme>().tokens.mode.is_dark();
        material::sync_dwm_dark_mode(window, initial_dark);

        let search = cx.new(|cx| InputState::new(window, cx).placeholder("搜索字体名称"));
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
                cx.notify();
            }
        });

        let (service, status, families, last_error) = match FontService::open_default() {
            Ok(svc) => {
                let svc = Arc::new(svc);
                match load_snapshot(&svc, Nav::Library, "") {
                    Ok(snap) => (Some(svc), snap.status, snap.families, None),
                    Err(err) => (
                        Some(svc),
                        StatusSummary::default(),
                        Vec::new(),
                        Some(err.to_string()),
                    ),
                }
            }
            Err(err) => (
                None,
                StatusSummary::default(),
                Vec::new(),
                Some(err.to_string()),
            ),
        };

        let mut shell = Self {
            nav: Nav::Library,
            view_mode: ViewMode::List,
            search,
            search_query: String::new(),
            service,
            status,
            families,
            scanning: false,
            last_error,
            _appearance: appearance,
            _activation: activation,
            _search_sub: search_sub,
        };
        shell.start_background_scan(cx);
        shell
    }

    fn reload_cached(&mut self) {
        let Some(ref svc) = self.service else {
            return;
        };
        match load_snapshot(svc, self.nav, &self.search_query) {
            Ok(snap) => {
                self.status = snap.status;
                self.families = snap.families;
                self.last_error = None;
            }
            Err(err) => {
                self.last_error = Some(err.to_string());
            }
        }
    }

    fn start_background_scan(&mut self, cx: &mut Context<Self>) {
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
                .spawn(async move { svc.scan() })
                .await;

            let _ = this.update(cx, |shell, cx| {
                shell.scanning = false;
                match scan_res {
                    Ok(_) => {
                        shell.reload_cached();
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
        let count = nav.count(&self.status);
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
                if this.nav != nav {
                    this.nav = nav;
                    this.reload_cached();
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
            .gap(px(SPACE_LG))
            .child(browse)
            .child(
                v_flex()
                    .gap(px(SPACE_XS))
                    .child(
                        div()
                            .px(px(SPACE_MD))
                            .type_meta()
                            .text_color(t.muted.color())
                            .child("分组"),
                    )
                    .child(
                        div()
                            .px(px(SPACE_MD))
                            .type_meta()
                            .text_color(t.muted.color())
                            .child("还没有分组"),
                    ),
            )
            .child(div().flex_1())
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

    fn view_switch(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.global::<UiTheme>().tokens;
        let mut track = h_flex()
            .p(px(2.))
            .gap(px(2.))
            .rounded(px(theme::RADIUS_CONTROL))
            .bg(t.tile_bg.color())
            .border_1()
            .border_color(t.border.color());
        for mode in ViewMode::ALL {
            let selected = self.view_mode == mode;
            let hover = t.hover.color();
            track = track.child(
                div()
                    .id(mode.id())
                    .h(px(26.))
                    .px(px(SPACE_MD))
                    .flex()
                    .items_center()
                    .rounded(px(4.))
                    .type_body()
                    .cursor_pointer()
                    .text_color(if selected {
                        t.ink.color()
                    } else {
                        t.muted.color()
                    })
                    .when(selected, |el| {
                        el.bg(t.card_bg.color())
                            .border_1()
                            .border_color(t.border.color())
                    })
                    .when(!selected, |el| el.hover(move |s| s.bg(hover)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.view_mode = mode;
                        cx.notify();
                    }))
                    .child(mode.label()),
            );
        }
        track
    }

    fn rescan_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.global::<UiTheme>().tokens;
        let hover = t.hover.color();
        let label = if self.scanning {
            "扫描中…"
        } else {
            "重新扫描"
        };
        div()
            .id("btn-rescan")
            .h(px(30.))
            .px(px(SPACE_MD))
            .flex()
            .items_center()
            .rounded(px(theme::RADIUS_CONTROL))
            .bg(t.tile_bg.color())
            .border_1()
            .border_color(t.border.color())
            .type_body()
            .text_color(if self.scanning {
                t.muted.color()
            } else {
                t.ink.color()
            })
            .when(!self.scanning, |el| {
                el.cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.start_background_scan(cx);
                    }))
            })
            .child(label)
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
        } else if !self.search_query.trim().is_empty() {
            ("没有匹配的字体", "尝试更换搜索词或切换左侧筛选分组。")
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

    fn render_family_row(&self, family: &FamilySummary, idx: usize, cx: &App) -> Div {
        let t = cx.global::<UiTheme>().tokens;
        let hover = t.hover.color();
        let (status_label, status_accent) = if family.is_system() {
            ("系统", false)
        } else if family.is_active() {
            ("已激活", true)
        } else {
            ("已停用", false)
        };

        let mut badges = h_flex().gap(px(SPACE_XS)).items_center().flex_shrink_0();
        for fmt in &family.formats {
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
                    .child(fmt.label()),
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
                    .px(px(SPACE_SM))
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

        let mut title_row = h_flex().gap(px(SPACE_SM)).items_baseline().min_w_0().child(
            div()
                .type_title()
                .text_color(t.ink.color())
                .child(family.family.clone()),
        );
        if let Some(ref localized) = family.localized_family {
            title_row = title_row.child(
                div()
                    .type_body()
                    .text_color(t.muted.color())
                    .child(localized.clone()),
            );
        }

        div().px(px(SPACE_XL)).py(px(SPACE_XS)).child(
            h_flex()
                .id(("family-row", idx))
                .h(px(52.))
                .px(px(SPACE_LG))
                .gap(px(SPACE_MD))
                .items_center()
                .justify_between()
                .rounded(px(theme::RADIUS_CARD))
                .bg(t.card_bg.color())
                .border_1()
                .border_color(t.border.color())
                .hover(move |s| s.bg(hover))
                .child(title_row)
                .child(badges),
        )
    }

    fn content_area(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.families.is_empty() {
            return self.empty_state(cx).into_any_element();
        }
        let count = self.families.len();
        uniform_list(
            "family-list",
            count,
            cx.processor(|this, range: Range<usize>, _window, cx| {
                range
                    .filter_map(|ix| {
                        this.families
                            .get(ix)
                            .map(|f| this.render_family_row(f, ix, cx))
                    })
                    .collect()
            }),
        )
        .flex_1()
        .py(px(SPACE_SM))
        .into_any_element()
    }
}

impl Render for AppShell {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.global::<UiTheme>().tokens;
        let title = div()
            .type_body()
            .text_color(t.ink.color())
            .child("字体管理器");

        v_flex()
            .size_full()
            .child(TitleBar::new().child(title))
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
                            .child(
                                h_flex()
                                    .px(px(SPACE_XL))
                                    .py(px(SPACE_MD))
                                    .gap(px(SPACE_MD))
                                    .items_center()
                                    .child(
                                        div()
                                            .w(px(280.))
                                            .child(Input::new(&self.search).cleanable(true)),
                                    )
                                    .child(div().flex_1())
                                    .child(self.rescan_button(cx))
                                    .child(self.view_switch(cx)),
                            )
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
                            .child(self.content_area(cx)),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Arc;

    use font_core::activator::InMemoryFontActivator;
    use font_core::model::Source;
    use font_core::paths::DataRoot;
    use font_core::scanner::ScanSourceDir;
    use font_core::test_fixtures::{TestFontSpec, build_ttf};
    use tempfile::TempDir;
    use wfm::FontService;

    use super::{Nav, load_snapshot};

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

        let all = load_snapshot(&svc, Nav::Library, "").unwrap();
        assert_eq!(Nav::Library.count(&all.status), 2);
        assert_eq!(Nav::System.count(&all.status), 1);
        assert_eq!(Nav::Active.count(&all.status), 1);
        assert_eq!(Nav::Inactive.count(&all.status), 1);
        assert_eq!(all.families.len(), 2);

        let searched = load_snapshot(&svc, Nav::Library, "定制").unwrap();
        assert_eq!(searched.families.len(), 1);
        assert_eq!(searched.families[0].family, "CustomFont");
        assert!(searched.families[0].has_variable);
    }
}
