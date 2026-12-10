//! Main window shell: title bar, sidebar, toolbar and content area.
//!
//! No font data is wired yet; the content area shows an honest empty state.
//! Layout follows `DESIGN.md` (232 px sidebar, 3 px joined selection pill,
//! neutral washes over Mica, no card shadows).

use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{TitleBar, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::material::Material;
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

pub struct AppShell {
    nav: Nav,
    view_mode: ViewMode,
    search: Entity<InputState>,
    _appearance: Subscription,
}

impl AppShell {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("搜索字体名称"));
        // Follow the system light/dark switch; the material stays as resolved.
        let appearance = window.observe_window_appearance(|window, cx| {
            let material = cx.global::<UiTheme>().material;
            theme::install(cx, window.appearance(), material);
            window.refresh();
        });
        Self {
            nav: Nav::Library,
            view_mode: ViewMode::Grid,
            search,
            _appearance: appearance,
        }
    }

    fn nav_item(&self, nav: Nav, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.global::<UiTheme>().tokens;
        let selected = self.nav == nav;
        let hover = t.hover.color();
        div()
            .id(nav.id())
            .relative()
            .h(px(36.))
            .px(px(SPACE_MD))
            .flex()
            .items_center()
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
                this.nav = nav;
                cx.notify();
            }))
            .child(nav.label())
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = cx.global::<UiTheme>();
        let t = ui.tokens;
        let material = match ui.material {
            Material::Mica => "Mica",
            Material::Opaque => "不透明",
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
                div()
                    .px(px(SPACE_MD))
                    .type_meta()
                    .text_color(t.muted.color())
                    .child(format!("材质：{material}")),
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

    fn empty_state(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.global::<UiTheme>().tokens;
        let (title, body) = match self.nav {
            Nav::Trash => (
                "回收站是空的",
                "移入回收站的字体会显示在这里，可以恢复或彻底删除。",
            ),
            _ => (
                "还没有字体",
                "扫描系统、用户和字体库目录的功能还在开发中，完成后字体会出现在这里。",
            ),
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
                                    .child(self.view_switch(cx)),
                            )
                            .child(div().h(px(1.)).bg(t.divider.color()))
                            .child(self.empty_state(cx)),
                    ),
            )
    }
}
