//! Composite Lucide SVG icon asset pipeline (`gpui-kit-assets`).
//!
//! Combines a compact compile-time embedded subset of Lucide icons needed by
//! the title bar and Settings surfaces (`SelectedAppIcons`) with `gpui-kit`'s
//! default component bundle (`gpui_kit::assets::Assets`), avoiding bundling
//! the entire 1,800+ icon catalog while guaranteeing zero blank icons.

use std::borrow::Cow;
use std::collections::BTreeSet;

use gpui_kit::assets::{Assets as ComponentAssets, IconName, icon_assets};
use gpui_kit::component::Icon;
use gpui_kit::{AssetSource, Hsla, Result, SharedString, Styled, px};

icon_assets!(
    SelectedAppIcons,
    [
        ArrowLeft,
        Settings,
        Command,
        CircleQuestionMark,
        Palette,
        Folder,
        FolderOpen,
        Bot,
        SlidersHorizontal,
        Search,
        ChevronRight,
        ChevronDown,
        Check,
        SunMoon,
        Layers,
        SwatchBook,
        Type,
        Eye,
        HardDrive,
        Wrench,
        Server,
        Shield,
        Users,
        Code,
        ScrollText,
        Languages,
        AppWindow,
        PanelBottom,
        Power,
        ScanSearch,
        RefreshCw,
    ]
);

/// Every monochrome Lucide SVG icon referenced by the title bar and Settings UI.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppIcon {
    ArrowLeft,
    Settings,
    Command,
    CircleQuestionMark,
    Palette,
    Folder,
    FolderOpen,
    Bot,
    SlidersHorizontal,
    Search,
    ChevronRight,
    ChevronDown,
    Check,
    SunMoon,
    Layers,
    SwatchBook,
    Type,
    Eye,
    HardDrive,
    Wrench,
    Server,
    Shield,
    Users,
    Code,
    ScrollText,
    Languages,
    AppWindow,
    PanelBottom,
    Power,
    ScanSearch,
    RefreshCw,
}

impl AppIcon {
    #[allow(dead_code)]
    pub const ALL: &'static [Self] = &[
        Self::ArrowLeft,
        Self::Settings,
        Self::Command,
        Self::CircleQuestionMark,
        Self::Palette,
        Self::Folder,
        Self::FolderOpen,
        Self::Bot,
        Self::SlidersHorizontal,
        Self::Search,
        Self::ChevronRight,
        Self::ChevronDown,
        Self::Check,
        Self::SunMoon,
        Self::Layers,
        Self::SwatchBook,
        Self::Type,
        Self::Eye,
        Self::HardDrive,
        Self::Wrench,
        Self::Server,
        Self::Shield,
        Self::Users,
        Self::Code,
        Self::ScrollText,
        Self::Languages,
        Self::AppWindow,
        Self::PanelBottom,
        Self::Power,
        Self::ScanSearch,
        Self::RefreshCw,
    ];

    pub const fn icon_name(self) -> IconName {
        match self {
            Self::ArrowLeft => IconName::ArrowLeft,
            Self::Settings => IconName::Settings,
            Self::Command => IconName::Command,
            Self::CircleQuestionMark => IconName::CircleQuestionMark,
            Self::Palette => IconName::Palette,
            Self::Folder => IconName::Folder,
            Self::FolderOpen => IconName::FolderOpen,
            Self::Bot => IconName::Bot,
            Self::SlidersHorizontal => IconName::SlidersHorizontal,
            Self::Search => IconName::Search,
            Self::ChevronRight => IconName::ChevronRight,
            Self::ChevronDown => IconName::ChevronDown,
            Self::Check => IconName::Check,
            Self::SunMoon => IconName::SunMoon,
            Self::Layers => IconName::Layers,
            Self::SwatchBook => IconName::SwatchBook,
            Self::Type => IconName::Type,
            Self::Eye => IconName::Eye,
            Self::HardDrive => IconName::HardDrive,
            Self::Wrench => IconName::Wrench,
            Self::Server => IconName::Server,
            Self::Shield => IconName::Shield,
            Self::Users => IconName::Users,
            Self::Code => IconName::Code,
            Self::ScrollText => IconName::ScrollText,
            Self::Languages => IconName::Languages,
            Self::AppWindow => IconName::AppWindow,
            Self::PanelBottom => IconName::PanelBottom,
            Self::Power => IconName::Power,
            Self::ScanSearch => IconName::ScanSearch,
            Self::RefreshCw => IconName::RefreshCw,
        }
    }
}

/// Render a monochrome Lucide SVG icon at an explicit pixel size and foreground color.
pub fn render_icon(icon: AppIcon, size_px: f32, color: Hsla) -> Icon {
    Icon::new(icon.icon_name())
        .size(px(size_px))
        .text_color(color)
}

/// Composite asset source serving app-selected Lucide icons and default `gpui-kit` component icons.
#[derive(Clone, Copy, Debug, Default)]
pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = SelectedAppIcons.load(path)? {
            return Ok(Some(bytes));
        }
        ComponentAssets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut merged = BTreeSet::new();
        for name in SelectedAppIcons.list(path)? {
            merged.insert(name);
        }
        for name in ComponentAssets.list(path)? {
            merged.insert(name);
        }
        Ok(merged.into_iter().collect())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use gpui_kit::AssetSource;
    use gpui_kit::assets::IconName;

    use super::{AppAssets, AppIcon};

    #[test]
    fn every_app_icon_resolves_to_non_empty_svg_bytes() {
        let assets = AppAssets;
        let listed: Vec<String> = assets
            .list("icons/")
            .expect("list icons")
            .into_iter()
            .map(|s| s.to_string())
            .collect();
        let unique: HashSet<&str> = listed.iter().map(String::as_str).collect();
        assert_eq!(
            unique.len(),
            listed.len(),
            "AppAssets::list must not return duplicate icon paths"
        );

        for icon in AppIcon::ALL {
            let path = icon.icon_name().path();
            let loaded = assets
                .load(&path)
                .unwrap_or_else(|e| panic!("failed to load {icon:?} ({path}): {e}"));
            let bytes = loaded.unwrap_or_else(|| panic!("missing SVG bytes for {icon:?} ({path})"));
            let text = std::str::from_utf8(&bytes)
                .unwrap_or_else(|e| panic!("non-UTF8 SVG for {icon:?} ({path}): {e}"));
            assert!(
                !text.trim().is_empty() && text.contains("<svg"),
                "{icon:?} ({path}) did not resolve to valid SVG content"
            );
            assert!(
                unique.contains(path.as_ref()),
                "AppAssets::list omitted {icon:?} ({path})"
            );
        }
    }

    #[test]
    fn default_component_window_icons_remain_available() {
        let assets = AppAssets;
        for name in [
            IconName::WindowMinimize,
            IconName::WindowMaximize,
            IconName::WindowRestore,
            IconName::WindowClose,
            IconName::Close,
        ] {
            let path = name.path();
            let bytes = assets
                .load(&path)
                .unwrap_or_else(|e| panic!("failed to load component icon {name:?}: {e}"))
                .unwrap_or_else(|| panic!("missing component icon {name:?}"));
            assert!(
                bytes.windows(4).any(|w| w == b"<svg"),
                "component icon {name:?} ({path}) missing <svg tag"
            );
        }
    }
}
