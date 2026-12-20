//! Static bilingual UI dictionary (`zh-CN` default, `en`) covering every visible surface
//! of Windows Font Manager (`GLOSSARY.md` terminology).
//!
//! All UI views call [`tr`] or the dynamic `fmt_*` helpers rather than hardcoding
//! user-facing copy, so toggling language in Settings or the Command Palette re-renders
//! the entire desktop window and system tray immediately.

use font_core::activator::RepairActionKind;
use font_core::model::{
    AccentPreset, BackdropPref, LanguagePref, LicenseVerdict, TagColorKey, ThemeModePref,
    UiScalePref,
};
use font_core::query::{LicenseFilter, SortOrder};
use font_core::snapshot::SnapshotApplyMode;

/// Synchronize `gpui-component`'s built-in widget locale (`zh-CN` / `en`).
pub fn apply_gpui_locale(lang: LanguagePref) {
    gpui_kit::component::set_locale(lang.as_str());
}

/// Apply the effective UI language to the existing main window.
pub fn apply_window_language(lang: LanguagePref, set_title: impl FnOnce(&str)) {
    apply_gpui_locale(lang);
    set_title(tr(lang, StrKey::AppTitle));
}

macro_rules! define_strings {
    ($( $variant:ident => ($zh:literal, $en:literal) ),* $(,)?) => {
        /// Every static localizable string key across the application.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum StrKey {
            $( $variant, )*
        }

        impl StrKey {
            /// Exhaustive list of all [`StrKey`] variants for completeness testing.
            #[allow(dead_code)]
            pub const ALL: &'static [StrKey] = &[
                $( StrKey::$variant, )*
            ];
        }

        /// Look up a static localized string for `lang`.
        pub const fn tr(lang: LanguagePref, key: StrKey) -> &'static str {
            match (lang, key) {
                $(
                    (LanguagePref::ZhCn, StrKey::$variant) => $zh,
                    (LanguagePref::En, StrKey::$variant) => $en,
                )*
            }
        }
    };
}

define_strings! {
    // --- App & TitleBar ---
    AppTitle => ("字体管理器", "Font Manager"),
    TitleSettings => ("设置", "Settings"),
    TitleCommandPalette => ("命令面板", "Commands"),
    TitleShortcuts => ("快捷键", "Shortcuts"),

    // --- Sidebar: Library switcher & Import ---
    SidebarLibraryLabel => ("字体库", "Library"),
    SidebarDefaultLibrary => ("默认字体库", "Default Library"),
    SidebarAddLibrary => ("+ 添加字体库…", "+ Add Library…"),
    SidebarDetachLibrary => ("移除", "Detach"),
    SidebarImportFonts => ("+ 导入字体", "+ Import Fonts"),
    SidebarImporting => ("正在导入…", "Importing…"),

    // --- Sidebar: Browse scopes ---
    NavAllFonts => ("全部字体", "All Fonts"),
    NavFavorites => ("收藏", "Favorites"),
    NavRecentImports => ("最近导入", "Recent Imports"),
    NavActive => ("已激活", "Active"),
    NavSessionActive => ("会话激活", "Session Active"),
    NavInactive => ("已停用", "Inactive"),
    NavSystemFonts => ("系统字体", "System Fonts"),
    NavTrash => ("回收站", "Trash"),

    // --- Sidebar: Curation & Snapshots ---
    SidebarCollections => ("分组", "Collections"),
    SidebarTags => ("标签", "Tags"),
    SidebarSnapshots => ("快照", "Snapshots"),
    SidebarNewButton => ("+ 新建", "+ New"),
    SidebarSnapButton => ("+ 拍照", "+ Snap"),
    SidebarCollectionsEmpty => ("还没有分组，可将字族拖入", "No collections yet — drag a family here"),
    SidebarTagsEmpty => ("还没有标签", "No tags yet"),
    SidebarSnapshotsEmpty => ("还没有快照", "No snapshots yet"),
    ActionSwitch => ("切换", "Switch"),
    ActionMerge => ("合并", "Merge"),
    ActionDeleteShort => ("删", "Del"),
    BadgeSafety => ("安全", "Safety"),
    SidebarScanning => ("正在扫描字体…", "Scanning fonts…"),
    MaterialOpaque => ("不透明", "Opaque"),

    // --- Toolbar ---
    ToolbarSearchPlaceholder => ("搜索字体 / PostScript (/)", "Search fonts / PostScript (/)"),
    ToolbarPreviewPlaceholder => ("输入预览文本…", "Type preview text…"),
    ToolbarPreviewSizeA11y => ("预览字号", "Preview Size"),
    ToolbarFilter => ("筛选", "Filter"),
    ToolbarCompare => ("对比", "Compare"),
    ToolbarRescan => ("重新扫描", "Rescan"),
    ToolbarScanning => ("扫描中…", "Scanning…"),
    ViewGrid => ("卡片", "Grid"),
    ViewList => ("列表", "List"),
    ViewSpecimen => ("样张墙", "Specimen"),

    // --- Filter & Sort Popovers ---
    FilterTitle => ("多维筛选", "Filters"),
    FilterClearAll => ("清除筛选", "Clear"),
    FilterFormat => ("文件格式", "Format"),
    FilterFaceAttributes => ("字重属性", "Face Attributes"),
    FilterVariableOnly => ("仅可变字体", "Variable only"),
    FilterVariableOnlyChecked => ("✓ 仅可变字体", "✓ Variable only"),
    FilterContainsChars => ("包含字符（全匹配 cmap）", "Contains Characters (cmap)"),
    FilterContainsCharsPlaceholder => ("例如：永和九年", "e.g. Quick brown fox"),
    FilterScript => ("文字系统", "Script"),
    FilterOpenType => ("OpenType 特性标签", "OpenType Feature Tag"),
    FilterOpenTypePlaceholder => ("例如：liga, tnum, smcp", "e.g. liga, tnum, smcp"),
    FilterLicense => ("授权判定", "License Verdict"),
    SortNameAsc => ("名称 A-Z", "Name A–Z"),
    SortNameDesc => ("名称 Z-A", "Name Z–A"),
    SortFacesDesc => ("字重数", "Most Faces"),
    SortRecentDesc => ("最近导入", "Recent Imports"),
    SortActiveFirst => ("激活优先", "Active First"),
    LicenseFilterFree => ("免费(聚合)", "Free (All)"),

    // --- Badges, Cards & Rows ---
    BadgeVariable => ("可变", "Variable"),
    BadgeOsLocked => ("OS 锁定", "OS Locked"),
    BadgeActive => ("已激活", "Active"),
    BadgeInactive => ("已停用", "Inactive"),
    BadgeActivate => ("激活", "Activate"),
    BadgeSession => ("会话", "Session"),
    BadgeSessionActive => ("会话激活", "Session Active"),
    BadgeCompared => ("已对比", "Compared"),
    BadgeInfo => ("详情", "Info"),
    LicenseFreeCommercial => ("商用免费", "Free Commercial"),
    LicenseFreePersonal => ("个人免费", "Free Personal"),
    LicensePaid => ("付费", "Paid"),
    LicenseUnknown => ("未知", "Unknown"),
    LicenseAuto => ("自动", "Auto"),
    PreviewUnavailable => ("预览不可用", "Preview unavailable"),

    // --- Batch Action Bar ---
    BatchActivate => ("批量激活", "Activate"),
    BatchSessionActivate => ("会话激活", "Session"),
    BatchDeactivate => ("批量停用", "Deactivate"),
    BatchMoveToTrash => ("移入回收站", "Move to Trash"),
    BatchClear => ("取消", "Clear"),

    // --- Empty States ---
    EmptyTrashTitle => ("回收站是空的", "Trash is empty"),
    EmptyTrashBody => (
        "移入回收站的字体文件会保存在这里，支持一键恢复或彻底删除。",
        "Font files moved to Trash stay here until you restore or permanently delete them."
    ),
    EmptyScanningTitle => ("正在扫描字体", "Scanning fonts"),
    EmptyScanningBody => (
        "正在索引系统、用户与字体库目录，请稍候…",
        "Indexing system, user, and Library folders…"
    ),
    EmptyNoMatchTitle => ("没有匹配的字体", "No matching fonts"),
    EmptyNoMatchBody => (
        "尝试更换搜索词、放宽多维筛选条件或切换左侧浏览分组。",
        "Try another search query, relax active filters, or switch browse scope."
    ),
    EmptyLibraryTitle => ("还没有字体", "No fonts indexed"),
    EmptyLibraryBody => (
        "当前筛选范围内没有已索引的字体，点击上方“重新扫描”以检查目录。",
        "No indexed fonts in this scope yet. Click Rescan above to scan folders."
    ),

    // --- Detail Panel ---
    DetailLoading => ("正在加载字族详情…", "Loading family details…"),
    DetailClose => ("关闭预览", "Close preview"),
    DetailFavActive => ("★ 已收藏", "★ Favorited"),
    DetailFavAdd => ("☆ 收藏", "☆ Favorite"),
    DetailCompareAdded => ("已加入对比", "In Compare"),
    DetailCompareAdd => ("+ 对比", "+ Compare"),
    DetailExporting => ("导出中…", "Exporting…"),
    DetailExportZip => ("导出 ZIP", "Export ZIP"),
    DetailExportDir => ("导出目录", "Export Folder"),
    DetailWaterfall => ("样张瀑布", "Specimen Waterfall"),
    DetailMetadata => ("元数据概览", "Metadata"),
    DetailTotalChars => ("总字符数", "Total Chars"),
    DetailCjkChars => ("汉字数 (CJK)", "CJK Chars"),
    DetailFacesMetric => ("字重", "Faces"),
    DetailFormat => ("格式", "Format"),
    DetailVariable => ("可变字体", "Variable"),
    DetailScripts => ("覆盖文字", "Scripts"),
    DetailVersion => ("版本", "Version"),
    DetailDesigner => ("设计师", "Designer"),
    DetailManufacturer => ("厂商", "Foundry"),
    DetailFilePaths => ("文件路径", "File Paths"),
    DetailCommercialLicense => ("商用授权", "License"),
    DetailLicenseSource => ("判定来源", "Source"),
    DetailCopyright => ("版权声明", "Copyright"),
    DetailLicenseUrl => ("协议链接", "License URL"),
    DetailManualOverride => ("手动覆盖", "Manual Override"),
    DetailGlyphEmpty => ("未索引到可用字符编码", "No indexed character codepoints"),
    DetailTagsHint => ("在左侧新建标签后可在此快速标记", "Create tags in the sidebar to label families here"),
    DetailCollections => ("所属分组", "Collections"),
    DetailNote => ("备注", "Note"),
    DetailNotePlaceholder => ("添加字族备注（如用途、项目）…", "Add a note for this family…"),
    DetailSaveNote => ("保存备注", "Save Note"),
    LicenseSourceManual => ("手动覆盖", "Manual Override"),
    LicenseSourceSibling => ("同目录协议文件", "Sibling License File"),
    LicenseSourceEmbedded => ("字体内置元数据", "Embedded Metadata"),
    LicenseSourceConflict => ("多协议冲突（需人工确认）", "Conflicting Licenses"),
    LicenseSourceNone => ("未检测到协议", "None Detected"),
    CommonYes => ("是", "Yes"),
    CommonNo => ("否", "No"),
    CommonNone => ("无", "None"),
    CommonOn => ("开", "On"),
    CommonOff => ("关", "Off"),
    CommonConfirm => ("确认", "Confirm"),
    CommonCancel => ("取消", "Cancel"),
    CommonErrorPrefix => ("错误", "Error"),
    CommonCopied => ("已复制", "Copied"),
    CommonCopy => ("复制", "Copy"),
    CommonRefresh => ("刷新", "Refresh"),
    CommonReset => ("重置", "Reset"),
    CommonRemove => ("移除", "Remove"),
    CommonClear => ("清空", "Clear"),

    // --- Compare View ---
    CompareBackToList => ("← 返回列表", "← Back to List"),
    CompareQuickAdd => ("快速添加：", "Quick add:"),
    CompareRemoveFirst => ("，请先移除一个后再添加", " — remove one first"),
    CompareCleared => ("已清空对比列表", "Cleared Compare list"),
    CompareEmptyTitle => ("尚未选择要对比的字族", "No families selected to compare"),
    CompareEmptyBody => (
        "可点击上方“快速添加”，或返回列表点击字体卡片上的“对比”按钮（支持 2–4 款字族并排对比）。",
        "Use Quick Add above or click Compare on font cards (2–4 families side by side)."
    ),
    CompareNeedMoreHint => ("再添加 1–3 个字族即可并排对比", "Add 1–3 more families to compare side by side"),
    CompareMetaFaces => ("字重数", "Faces"),
    CompareMetaTotalChars => ("总字符", "Total Chars"),
    CompareMetaCjkChars => ("汉字数", "CJK Chars"),
    CompareMetaConflicts => ("同名冲突", "Name Conflicts"),

    // --- Trash View & Confirm Dialogs ---
    TrashEmptyButton => ("清空回收站", "Empty Trash"),
    TrashRestore => ("恢复", "Restore"),
    TrashPurge => ("彻底删除", "Delete Forever"),
    TrashConfirmDeleteTitle => ("彻底删除字体", "Delete Font Permanently"),
    TrashConfirmEmptyTitle => ("清空回收站", "Empty Trash"),
    TrashMoveBusy => ("上次移入回收站尚未完成，本次操作未执行，请稍后重试。", "The previous move to Trash is still in progress. This request was not queued. Please try again."),
    TrashConfirmMoveTitle => ("移入回收站", "Move to Trash"),
    TrashConfirmMoveButton => ("移入回收站", "Move to Trash"),

    // --- Curation Modal & Tag Colors ---
    ModalCreateCollectionTitle => ("新建分组", "New Collection"),
    ModalCreateCollectionConfirm => ("创建分组", "Create Collection"),
    ModalCreateCollectionPlaceholder => ("输入分组名称，如：海报标题", "Collection name, e.g. Poster Display"),
    ModalCreateTagTitle => ("新建标签", "New Tag"),
    ModalCreateTagConfirm => ("创建标签", "Create Tag"),
    ModalCreateTagPlaceholder => ("输入标签名称，如：标题字", "Tag name, e.g. Headline"),
    ModalTakeSnapshotTitle => ("保存快照", "Take Snapshot"),
    ModalTakeSnapshotConfirm => ("保存快照", "Save Snapshot"),
    ModalTakeSnapshotPlaceholder => ("输入快照名称，如：work-2026", "Snapshot name, e.g. work-2026"),
    ModalSemanticColor => ("语义色标", "Color"),
    TagColorBlue => ("蓝", "Blue"),
    TagColorGreen => ("绿", "Green"),
    TagColorAmber => ("琥珀", "Amber"),
    TagColorRed => ("红", "Red"),
    TagColorPurple => ("紫", "Purple"),
    TagColorGray => ("灰", "Gray"),

    // --- Settings Categories & Chrome ---
    SettingsCatAppearance => ("外观", "Appearance"),
    SettingsCatLibraries => ("字体库", "Libraries"),
    SettingsCatAgent => ("AI Agent 与服务", "AI Agent & Service"),
    SettingsCatSystem => ("常规与系统", "General & System"),
    SettingsDescAppearance => (
        "主题模式、Windows 材质、强调色与辅助显示选项",
        "Theme mode, Windows material, accent palette, and accessibility options"
    ),
    SettingsDescLibraries => (
        "多字体库目录、数据存储模式与 HKCU 注册表修复",
        "Multi-Library folders, data storage mode, and HKCU registry repair"
    ),
    SettingsDescAgent => (
        "本地 127.0.0.1 HTTP API、Agent 分级授权、MCP 配置与审计日志",
        "Local 127.0.0.1 HTTP API, Agent permissions, MCP config, and audit log"
    ),
    SettingsDescSystem => (
        "界面语言、单实例运行、托盘行为、开机自启与字体扫描范围",
        "Display language, single-instance mode, tray behavior, autostart, and font scan sources"
    ),
    SettingsSearchPlaceholder => ("搜索设置或配置键 (/)", "Search settings (/)"),
    SettingsSearchEmpty => ("未找到匹配的设置项", "No matching settings"),
    SettingsAutoExpandSuffix => ("自动展开", "Auto-expand"),
    SettingsBackTooltip => ("返回字体库 (Esc)", "Back to Library (Esc)"),
    SettingsSearchTooltip => ("搜索设置 (/)", "Search Settings (/)"),
    SettingsSectionThemeMaterial => ("主题与材质", "Theme & Material"),
    SettingsSectionTypographyPreview => ("排版与默认预览", "Typography & Default Preview"),
    SettingsSectionLibraryMgmt => ("字体库管理", "Library Management"),
    SettingsSectionMaintenance => ("维护与修复", "Maintenance & Repair"),
    SettingsSectionLocalService => ("本地服务与接入", "Local Service & Integration"),
    SettingsSectionPolicyAudit => ("权限与审计", "Permissions & Audit"),
    SettingsSectionLanguageRegion => ("语言与区域", "Language & Region"),
    SettingsSectionWindowStartup => ("窗口与启动", "Window & Startup"),
    SettingsSectionFontSources => ("字体来源", "Font Sources"),
    SettingsCompanionLivePreview => ("实时预览", "Live Preview"),
    SettingsCompanionControlsSample => ("控件样本", "Control Samples"),
    SettingsCompanionPreviewAutoBadge => ("自动（按字族文种）", "Auto (by Script)"),
    SettingsCompanionPreviewLabel => ("默认预览样张", "Default Preview Specimen"),
    SettingsCompanionActiveNavSample => ("当前分类", "Active Item"),
    SettingsCompanionPrimaryBtnSample => ("主按钮", "Primary"),
    SettingsCompanionFallbackTag => ("已回退", "Fallback"),
    SettingsCompanionLibrariesTitle => ("字体库状态", "Library Status"),
    SettingsCompanionActiveLibrary => ("活跃字体库", "Active Library"),
    SettingsCompanionLibraryCount => ("字体库总数", "Libraries"),
    SettingsCompanionTotalFamilies => ("字族总数", "Families"),
    SettingsCompanionTotalFaces => ("字面总数", "Faces"),
    SettingsCompanionActiveFamilies => ("已激活字族", "Active Families"),
    SettingsCompanionDataMode => ("数据模式", "Data Mode"),
    SettingsCompanionRepairAttempt => ("本次会话注册表检查", "Session Registry Check"),
    SettingsCompanionRepairIdle => ("未执行", "Not run"),
    SettingsCompanionRepairRunningDry => ("预检中…", "Scanning…"),
    SettingsCompanionRepairRunningApply => ("修复中…", "Repairing…"),
    SettingsCompanionRepairFailed => ("失败", "Failed"),
    SettingsCompanionAgentTitle => ("服务与审计摘要", "Service & Audit Status"),
    SettingsCompanionHttpStatus => ("本地 HTTP 服务", "Local HTTP API"),
    SettingsCompanionPolicySummary => ("全局权限", "Global Policy"),
    SettingsCompanionConfiguredClients => ("显式配置客户端", "Explicitly Configured"),
    SettingsCompanionAuditTotal => ("全局审计日志", "Global Audit Log"),
    SettingsCompanionAuditLoading => ("加载中…", "Loading…"),
    SettingsCompanionAuditFailed => ("加载失败", "Load failed"),
    SettingsCompanionSystemTitle => ("环境与运行摘要", "Environment & Runtime"),
    SettingsCompanionDisplayLang => ("界面语言", "Display Language"),
    SettingsCompanionOsBuild => ("Windows 构建号", "Windows Build"),
    SettingsCompanionEffectiveMaterial => ("生效材质", "Effective Material"),
    SettingsCompanionRuntimeFlags => ("运行开关", "Runtime Switches"),
    SettingsCompanionAppVersion => ("应用版本", "App Version"),
    SettingsCompanionUnknownBuild => ("未知", "Unknown"),
    SettingsCompanionFlagSingle => ("单实例", "Single"),
    SettingsCompanionFlagTray => ("托盘", "Tray"),
    SettingsCompanionFlagAutostart => ("自启", "Startup"),
    SettingsCompanionFlagScanSys => ("系统扫描", "Sys scan"),
    SettingsCompanionFlagScanUser => ("用户扫描", "User scan"),
    SettingsCompanionSafetySnap => ("自动安全快照", "Auto Safety Snapshot"),
    SettingsCompanionDefaultLibrary => ("默认字体库", "Default Library"),
    SettingsCompanionRepairScanFailed => ("预检失败", "Scan failed"),
    SettingsCompanionRepairApplyFailed => ("修复失败", "Repair failed"),

    // --- Settings: Appearance ---
    ThemeSystem => ("跟随系统", "System"),
    ThemeLight => ("浅色", "Light"),
    ThemeDark => ("深色", "Dark"),
    ThemeOled => ("OLED 纯黑", "OLED Black"),
    BackdropSolid => ("纯色", "Solid"),
    AccentFluentBlue => ("流光蓝", "Fluent Blue"),
    AccentTerracotta => ("赤陶橙", "Terracotta"),
    AccentEmerald => ("祖母绿", "Emerald"),
    AccentViolet => ("紫罗兰", "Violet"),
    AccentRose => ("玫瑰红", "Rose"),
    AccentGraphite => ("石墨灰", "Graphite"),
    SettingsThemeTitle => ("主题模式", "Theme Mode"),
    SettingsThemeDesc => (
        "实时应用浅色、深色、跟随系统或 OLED 纯黑配色并写入 config.json",
        "Apply Light, Dark, System, or OLED Black immediately and persist to config.json"
    ),
    SettingsBackdropTitle => ("窗口材质 (backdrop)", "Window Material (backdrop)"),
    SettingsBackdropOverrideBadge => ("不透明覆盖生效", "Opaque Override Active"),
    SettingsReduceTransparencyTitle => (
        "应用内减弱透明 (reduce_transparency)",
        "Reduce Transparency (reduce_transparency)"
    ),
    SettingsReduceTransparencyDesc => (
        "关闭半透明玻璃表面，全部区域改用预合成的不透明配色（alpha = 1.0）",
        "Disable translucent surfaces and render all layers with pre-composited opaque fills"
    ),
    SettingsReduceMotionTitle => (
        "系统减弱动态效果 (reduce_motion)",
        "System Reduce Motion (reduce_motion)"
    ),
    SettingsReduceMotionDesc => (
        "读取 Windows 客户端动画开关，界面自动尊重系统辅助功能设置",
        "Mirrors Windows client-area animation preference automatically"
    ),
    SettingsMotionOn => ("已开启（跟随系统）", "Enabled (System)"),
    SettingsMotionOff => ("未开启（正常动态）", "Off (Standard Motion)"),
    SettingsAccentTitle => ("强调色（Colourway Dial）", "Accent Color (Colourway Dial)"),
    SettingsAccentDesc => (
        "6 套预校准强调色，全模式满足 WCAG 2.2 AA 对比度标准",
        "Six WCAG 2.2 AA calibrated accent palettes across Light, Dark, and OLED"
    ),
    SettingsTypographyTitle => ("字体与排版", "Typography & Layout"),
    SettingsUiFontTitle => ("界面字体", "UI Font"),
    SettingsUiFontDesc => (
        "用于标题、列表与按钮，缺失时自动回退系统字体并即时生效",
        "Used for titles, lists, and controls; falls back cleanly and applies immediately"
    ),
    SettingsCodeFontTitle => ("等宽 / 代码字体", "Monospace / Code Font"),
    SettingsCodeFontDesc => (
        "用于文件路径、OpenType 标签与 MCP 配置片段",
        "Used for file paths, OpenType tags, and MCP snippets"
    ),
    SettingsUiScaleTitle => ("界面缩放", "Interface Scale"),
    SettingsUiScaleDesc => (
        "按比例调整根 rem 字号，联动缩放界面排版",
        "Scales root rem size proportionally across the interface"
    ),
    SettingsTypographyPreviewTitle => ("实时排版预览", "Live Typography Preview"),
    SettingsTypographyPreviewSampleTitle => (
        "字体管理器 · Native Glass 排版预览",
        "Font Manager · Native Glass Typography Preview"
    ),
    SettingsTypographyPreviewSampleBody => (
        "清晰易读的中文与 Latin 正文层次，实时反映当前字体与缩放。",
        "Clear Chinese and Latin body hierarchy reflecting the active fonts and scale."
    ),
    SettingsTypographyResetBtn => ("恢复默认排版", "Reset Typography"),
    SettingsFontFollowSystem => ("跟随系统默认", "Follow System Default"),
    SettingsFontPickerPlaceholder => (
        "搜索已安装的字体家族…",
        "Search installed font families…"
    ),
    SettingsFontPickerEmpty => ("未找到匹配的可用字体", "No matching font families"),
    SettingsFontPickerMonoTag => ("等宽", "Mono"),
    SettingsFontMissingBadge => ("缺失 · 已回退", "Missing · Fallback"),
    SettingsTypographyResetNotice => (
        "已恢复默认字体与界面缩放",
        "Reset UI font, code font, and interface scale to defaults"
    ),
    SettingsDefaultPreviewTitle => ("默认预览", "Default Preview"),
    SettingsPreviewTextTitle => ("默认预览文本", "Default Preview Text"),
    SettingsPreviewTextDesc => (
        "留空则按字族文种自动选择默认预览文本；支持一键填入预设并同步主工具栏",
        "Leave empty for script-aware per-Family default preview text; pick a preset to save and sync the toolbar"
    ),
    SettingsPreviewTextPlaceholder => (
        "留空则按字族文种自动选择默认预览文本…",
        "Leave empty for script-aware per-Family default preview text…"
    ),
    SettingsPreviewSizeTitle => ("默认预览字号", "Default Preview Size"),
    SettingsPreviewSizeDesc => (
        "范围 8–96 px；保存后同步主工具栏，临时调整工具栏不会覆盖默认值",
        "Range 8–96 px; syncs to the toolbar on save without toolbar edits overwriting it"
    ),
    SettingsPreviewSyncTitle => ("工具栏联动与恢复", "Toolbar Sync & Reset"),
    SettingsPreviewSyncDesc => (
        "主工具栏的文本与字号修改仅当前会话有效；可主动采纳为默认值或恢复默认",
        "Toolbar text and size edits are session-only; adopt them as defaults or reset here"
    ),
    SettingsPreviewSaveBtn => ("保存", "Save"),
    SettingsPreviewAdoptToolbarBtn => ("采用当前工具栏内容", "Use Current Toolbar"),
    SettingsPreviewResetBtn => ("恢复默认预览", "Reset Default Preview"),
    PreviewPresetAuto => ("自动（留空）", "Auto (Empty)"),
    PreviewPresetEnglish => ("英文", "English"),
    PreviewPresetChinese => ("中文", "Chinese"),
    PreviewPresetMixed => ("中英混排", "Mixed"),
    PreviewPresetNumbersSymbols => ("数字与符号", "Numbers & Symbols"),
    SettingsPreviewSavedNotice => (
        "已保存默认预览并同步主工具栏",
        "Saved default preview and synced toolbar"
    ),
    SettingsPreviewAdoptedNotice => (
        "已将当前工具栏内容设为默认预览",
        "Adopted current toolbar preview as default"
    ),
    SettingsPreviewResetNotice => (
        "已恢复默认预览文本与字号",
        "Reset default preview text and size"
    ),
    ScaleCompact => ("紧凑 90%", "Compact 90%"),
    ScaleStandard => ("标准 100%", "Standard 100%"),
    ScaleComfortable => ("舒适 110%", "Comfortable 110%"),
    ScaleLarge => ("大号 125%", "Large 125%"),
    OverrideHighContrast => (
        "系统已开启高对比度模式，窗口材质已强制回退为不透明纯色。",
        "Windows High Contrast is enabled; window material is forced to opaque."
    ),
    OverrideOled => (
        "OLED 纯黑主题下，窗口材质始终为不透明纯黑（alpha = 1.0）。",
        "OLED Black mode always renders opaque surfaces (alpha = 1.0)."
    ),
    OverrideReduceTransparency => (
        "已启用减弱透明效果，窗口材质已强制回退为不透明纯色。",
        "Reduce Transparency is enabled; window material is forced to opaque."
    ),
    OverrideOsTransparency => (
        "Windows 设置中的“透明效果”已关闭，窗口材质已回退为不透明纯色。",
        "Windows Transparency Effects are turned off; falling back to opaque."
    ),
    OverrideOsBuild => (
        "当前系统版本不支持 Mica / Mica Alt 系统材质，已回退为不透明分层表面。",
        "This Windows build does not support Mica / Mica Alt; falling back to opaque."
    ),

    // --- Settings: Libraries & Registry Repair ---
    SettingsAddLibraryBtn => ("+ 添加字体库", "+ Add Library"),
    SettingsLibActiveBadge => ("当前活动", "Active"),
    SettingsOpenFolder => ("打开目录", "Open Folder"),
    SettingsMultiLibTitle => ("多字体库目录 (libraries)", "Font Libraries (libraries)"),
    SettingsDataRootTitle => ("数据目录与运行模式", "Data Directory & Mode"),
    SettingsOpenDataRoot => ("打开数据目录", "Open Data Folder"),
    SettingsModePortable => ("便携模式", "Portable Mode"),
    SettingsModeStandard => ("标准模式", "Standard Mode"),
    SettingsRepairTitle => (
        "修复重复字体名 (repair_registry)",
        "Repair Duplicate Font Names (repair_registry)"
    ),
    SettingsRepairDesc => (
        "预检扫描并备份修复 HKCU 字体注册表中的重复名、孤立编号与失效路径",
        "Dry-run scan and backup-protected repair of duplicate names, orphan numbers, and broken HKCU font entries"
    ),
    SettingsRepairDryRun => ("预检扫描 (Dry Run)", "Scan (Dry Run)"),
    SettingsRepairIdleHint => (
        "点击上方“预检扫描 (Dry Run)”检查 HKCU\\Software\\Microsoft\\Windows NT\\CurrentVersion\\Fonts 中的重复项、孤立编号（如 (2)/(3)）及失效文件路径；预检不会写入注册表。",
        "Click Scan (Dry Run) to inspect HKCU\\Software\\Microsoft\\Windows NT\\CurrentVersion\\Fonts for duplicates, orphan numbers, and broken paths without modifying the registry."
    ),
    SettingsRepairCleanTitle => ("未发现异常", "No Issues Found"),
    SettingsRepairCleanDesc => (
        "当前 HKCU 字体注册表整洁，无需修复。",
        "Your HKCU font registry is clean and needs no repair."
    ),
    SettingsRepairApplyBtn => ("备份并执行修复", "Backup & Repair"),
    SettingsRepairOpenBackup => ("打开备份目录", "Open Backups"),
    SettingsRepairConfirmTitle => (
        "确认备份并修复 HKCU 字体注册表",
        "Confirm Backup & HKCU Registry Repair"
    ),
    RepairRemoveDuplicate => ("删除重复项", "Remove Duplicate"),
    RepairCompactOrphan => ("压缩孤立编号", "Compact Orphan Number"),
    RepairRemoveBroken => ("清理失效路径", "Remove Broken Path"),

    // --- Settings: Agent & Local Service ---
    SettingsHttpStopped => ("已停止", "Stopped"),
    SettingsPortPlaceholder => ("端口", "Port"),
    SettingsPortApply => ("应用端口", "Apply Port"),
    SettingsPortTitle => ("监听端口 (port)", "Listen Port (port)"),
    SettingsTokenTitle => ("Bearer 认证令牌 (token)", "Bearer Auth Token (token)"),
    SettingsTokenEmpty => (
        "尚未生成（开启服务或点击“重置令牌”生成）",
        "Not generated yet (enable service or click Reset Token)"
    ),
    SettingsTokenShow => ("显示", "Show"),
    SettingsTokenHide => ("隐藏", "Hide"),
    SettingsTokenReset => ("重置令牌", "Reset Token"),
    SettingsHttpTitle => (
        "本地 HTTP API 与 Streamable MCP (http_api)",
        "Local HTTP API & Streamable MCP (http_api)"
    ),
    SettingsHttpDesc => (
        "在 127.0.0.1 暴露带 Bearer 鉴权的 REST 与 /mcp 端点；外部变更自动刷新界面",
        "Expose Bearer-authenticated REST and /mcp endpoints on 127.0.0.1 with instant UI hot-refresh"
    ),
    SettingsPolicyTitle => ("Agent 分级授权策略", "Agent Permission Policy"),
    SettingsPolicyDesc => (
        "系统字体只读保护位于权限网关之下，任何等级均不可绕过",
        "System-font read-only protection sits beneath the policy gate and can never be overridden"
    ),
    SettingsAllowL1Title => (
        "HTTP 默认允许 L1 变更 (allow_l1_http)",
        "Allow HTTP L1 Mutations (allow_l1_http)"
    ),
    SettingsAllowL1Desc => (
        "关闭时 HTTP API 仅允许 L0 只读查询，除非在下方为单个客户端单独放行",
        "When off, HTTP API allows only L0 read-only queries unless overridden per client below"
    ),
    SettingsAllowL2Title => (
        "L2 危险操作总开关 (allow_l2)",
        "Allow L2 Destructive Actions (allow_l2)"
    ),
    SettingsAllowL2Desc => (
        "允许 Agent 在传入严格布尔 confirm=true 时执行彻底删除回收站与注册表修复",
        "Allow Agents with explicit boolean confirm=true to purge Trash or repair HKCU registry"
    ),
    SettingsAutoSafetyTitle => (
        "自动拍摄安全快照 (auto_safety_snapshot)",
        "Auto Safety Snapshot (auto_safety_snapshot)"
    ),
    SettingsAutoSafetyDesc => (
        "批量停用（≥5 个字重）或切换分组/快照前自动备份当前激活状态",
        "Capture a Safety snapshot automatically before broad deactivations or collection/snapshot switches"
    ),
    SettingsAddClientPlaceholder => (
        "客户端标识，例如 mcp:windsurf 或 http:bot",
        "Client ID, e.g. mcp:windsurf or http:bot"
    ),
    SettingsAddClientBtn => ("+ 添加客户端", "+ Add Client"),
    SettingsClientsTitle => ("客户端独立权限 (clients)", "Per-Client Permissions (clients)"),
    SettingsClientsDesc => (
        "为每个 Agent 客户端（MCP / HTTP）独立控制 L1 可逆变更与 L2 危险操作权限",
        "Configure L1 reversible and L2 destructive permission overrides per Agent client"
    ),
    SettingsClientHasOverride => ("已配置独立权限覆盖", "Custom permission override"),
    SettingsClientInherited => ("继承全局策略", "Inherits global policy"),
    SettingsClientReset => ("恢复默认", "Reset"),
    SettingsL1Allow => ("L1 允许", "L1 Allow"),
    SettingsL1Deny => ("L1 拒绝", "L1 Deny"),
    SettingsL1DefaultOn => ("L1 默认(开)", "L1 Default (On)"),
    SettingsL1DefaultOff => ("L1 默认(关)", "L1 Default (Off)"),
    SettingsL2Allow => ("L2 允许", "L2 Allow"),
    SettingsL2Deny => ("L2 拒绝", "L2 Deny"),
    SettingsL2DefaultOn => ("L2 默认(开)", "L2 Default (On)"),
    SettingsL2DefaultOff => ("L2 默认(关)", "L2 Default (Off)"),
    SettingsMcpTitle => ("MCP 客户端一键配置 (mcp)", "MCP Client Snippets (mcp)"),
    SettingsMcpDesc => (
        "自动定位当前 wfm 可执行文件，为 Claude / Cursor / Codex / Antigravity 生成标准配置",
        "Generate ready-to-paste MCP configuration for Claude, Cursor, Codex, and Antigravity"
    ),
    SettingsMcpCopy => ("复制配置", "Copy Config"),
    SettingsMcpCopyCurrent => ("复制当前配置", "Copy Snippet"),
    SettingsAuditTitle => ("操作审计日志 (audit_log)", "Audit Log (audit_log)"),
    SettingsAuditDesc => (
        "不可篡改的追加式操作记录，覆盖 GUI / CLI / MCP / HTTP 通道与权限拦截事件",
        "Append-only audit trail covering GUI, CLI, MCP, and HTTP actions and policy blocks"
    ),
    SettingsAuditActionPlaceholder => (
        "按动作筛选，例如 activate_fonts",
        "Filter by action, e.g. activate_fonts"
    ),
    SettingsAuditClientPlaceholder => (
        "按客户端筛选，例如 mcp:claude",
        "Filter by client, e.g. mcp:claude"
    ),
    SettingsAuditEmpty => ("暂无匹配的审计日志记录。", "No matching audit log entries."),
    SettingsAuditSuccess => ("成功", "OK"),
    SettingsAuditPrev => ("上一页", "Previous"),
    SettingsAuditNext => ("下一页", "Next"),

    // --- Settings: Language & System ---
    SettingsLanguageTitle => ("界面语言 (language)", "Display Language (language)"),
    SettingsLanguageDesc => (
        "默认使用简体中文（zh-CN）；切换后立即生效并持久化至 config.json",
        "Defaults to Simplified Chinese (zh-CN); switches immediately and persists to config.json"
    ),
    SettingsSingleInstanceTitle => (
        "单实例运行 (single_instance)",
        "Single Instance (single_instance)"
    ),
    SettingsSingleInstanceDesc => (
        "重复打开应用时自动唤醒现有窗口，避免多实例并发写入冲突",
        "Focus the existing window on relaunch to prevent concurrent write contention"
    ),
    SettingsCloseToTrayTitle => (
        "关闭窗口最小化到托盘 (close_to_tray)",
        "Minimize to Tray on Close (close_to_tray)"
    ),
    SettingsCloseToTrayDesc => (
        "关闭窗口时隐藏至系统托盘，保持会话激活与本地 Agent 服务在线",
        "Hide the window to the system tray on close so Session activations and local services stay alive"
    ),
    SettingsAutostartTitle => ("开机自动启动 (autostart)", "Start with Windows (autostart)"),
    SettingsAutostartDesc => (
        "登录 Windows 时通过 HKCU\\...\\Run 自动启动字体管理器",
        "Launch automatically when signing in to Windows via HKCU\\...\\Run"
    ),
    SettingsScanSourcesTitle => ("扫描目录范围", "Scan Sources"),
    SettingsScanSourcesDesc => (
        "控制增量扫描是否索引 Windows 系统字体目录与当前用户已安装字体目录",
        "Choose whether incremental scans index Windows system and per-user font folders"
    ),
    SettingsScanSystemTitle => (
        "扫描系统字体目录 (scan_system_fonts)",
        "Scan System Fonts (scan_system_fonts)"
    ),
    SettingsScanSystemDesc => (
        "索引 %SystemRoot%\\Fonts 中的系统字体（始终保持只读保护）",
        "Index system fonts in %SystemRoot%\\Fonts (always read-only)"
    ),
    SettingsScanUserTitle => (
        "扫描用户字体目录 (scan_user_fonts)",
        "Scan User Fonts (scan_user_fonts)"
    ),
    SettingsScanUserDesc => (
        "索引当前用户的本地已安装字体目录",
        "Index fonts installed for the current Windows user"
    ),

    // --- Command Palette ---
    PalettePlaceholder => (
        "输入命令（中英模糊搜索，如：深色 / grid / 快照 / language）…",
        "Type a command (fuzzy Chinese/English search, e.g. dark, grid, snapshot)…"
    ),
    PaletteEmpty => ("没有匹配的命令", "No matching commands"),
    PaletteFooterHint => ("↑/↓ 选择 · Enter 执行 · Esc 关闭", "↑/↓ Move · Enter Run · Esc Close"),
    PaletteCatView => ("视图与工具", "Views & Tools"),
    PaletteCatScope => ("浏览范围", "Browse Scope"),
    PaletteCatFont => ("字体操作", "Font Actions"),
    PaletteCatSnapshot => ("快照", "Snapshots"),
    PaletteCatApp => ("应用与外观", "App & Appearance"),

    // --- Shortcuts Modal ---
    ShortcutsModalTitle => ("键盘快捷键", "Keyboard Shortcuts"),
    ShortcutsGroupNav => ("导航与关闭", "Navigation & Dismissal"),
    ShortcutsGroupSelection => ("多选与范围", "Selection"),
    ShortcutsGroupFontActions => ("字体操作", "Font Actions"),
    ShortcutsGroupViewsTools => ("视图与工具", "Views & Tools"),
    ShortcutsGroupContextSearch => ("右键菜单即打即搜", "Context Menu Type-to-Search"),
    ShortcutFocusSearch => ("聚焦字体搜索框", "Focus font search"),
    ShortcutMoveCursor => ("移动字族选择光标", "Move family selection cursor"),
    ShortcutHomeEnd => ("跳转至首项 / 末项", "Jump to first / last family"),
    ShortcutEscLayered => (
        "分层关闭（右键菜单 → 命令面板 → 弹窗 → 详情 → 设置/对比 → 取消多选）",
        "Layered close (Menu → Palette → Modal → Detail → Settings/Compare → Clear selection)"
    ),
    ShortcutShiftExtend => ("扩展连续多选范围", "Extend contiguous range"),
    ShortcutCtrlToggle => ("保持已选项并切换多选", "Toggle individual selection"),
    ShortcutSpaceActivate => ("激活 / 停用所选非系统字族", "Activate / deactivate selected families"),
    ShortcutFavorite => ("收藏 / 取消收藏所选字族", "Toggle Favorite for selection"),
    ShortcutCompare => ("加入/移出对比（已有 2–4 款时打开对比）", "Add/remove Compare (or open if 2–4)"),
    ShortcutDeleteTrash => ("移入回收站（Shift+Del 弹出确认）", "Move to Trash (Shift+Del confirms)"),
    ShortcutCommandPalette => ("打开 / 关闭命令面板", "Toggle Command Palette"),
    ShortcutHelpModal => ("打开 / 关闭快捷键说明", "Toggle Shortcuts Help"),
    ShortcutZoomWheel => ("缩放实时预览字号 (8–96 px)", "Zoom live preview size (8–96 px)"),
    ShortcutContextOpen => ("打开字族右键菜单", "Open family context menu"),
    ShortcutContextType => ("直接输入字符筛选并跳转字族", "Type characters to filter families"),
    ShortcutContextTab => ("在「已激活 / 全部」范围间切换", "Toggle Active / All search scope"),
    ShortcutContextEnter => ("跳转并选中高亮字族", "Jump to highlighted family"),
    ShortcutContextEsc => ("首次清空搜索词，再次关闭菜单", "First Esc clears query, second closes"),

    // --- Context Menu & Type-to-Search ---
    CtxActivate => ("激活字族", "Activate Family"),
    CtxDeactivate => ("停用字族", "Deactivate Family"),
    CtxSessionActivate => ("会话激活", "Session Activate"),
    CtxFavoriteAdd => ("加入收藏", "Add to Favorites"),
    CtxFavoriteRemove => ("取消收藏", "Remove from Favorites"),
    CtxCompareAdd => ("加入对比", "Add to Compare"),
    CtxCompareRemove => ("移出对比", "Remove from Compare"),
    CtxOpenDetail => ("查看详情", "Open Details"),
    CtxMoveToTrash => ("移入回收站", "Move to Trash"),
    CtxSearchHint => ("直接输入字符快速跳转字族 · Tab 切换范围", "Type to jump to family · Tab scope"),
    CtxScopeAll => ("全部", "All"),
    CtxScopeActive => ("已激活", "Active"),
    CtxNoFamilyMatches => ("无匹配字族", "No matching families"),

    // --- System Tray Menu ---
    TrayShowWindow => ("显示主窗口", "Show Window"),
    TrayPauseHttp => ("暂停本地 HTTP API", "Pause Local HTTP API"),
    TrayResumeHttp => ("恢复本地 HTTP API", "Resume Local HTTP API"),
    TrayQuit => ("退出", "Quit"),

    // --- Additional Snapshot & Dialog Actions ---
    ActionConfirm => ("确认", "Confirm"),
    SidebarSnapPartial => ("部分", "Partial"),
    SidebarSnapImport => ("导入", "Import"),
    ActionExportShort => ("导出", "Export"),
    ModalTakePartialSnapshotTitle => ("保存部分快照（已选字族）", "Take Partial Snapshot (Selected)"),
    ModalTakePartialSnapshotConfirm => ("保存部分快照", "Save Partial"),
}

/// Select a bilingual string slice for `lang` (for dynamic runtime notices & file dialogs).
pub const fn pick<'a>(lang: LanguagePref, zh: &'a str, en: &'a str) -> &'a str {
    match lang {
        LanguagePref::ZhCn => zh,
        LanguagePref::En => en,
    }
}

// ---------------------------------------------------------------------------
// Enum-specific label helpers
// ---------------------------------------------------------------------------

pub const fn sort_label(lang: LanguagePref, sort: SortOrder) -> &'static str {
    let key = match sort {
        SortOrder::NameAsc => StrKey::SortNameAsc,
        SortOrder::NameDesc => StrKey::SortNameDesc,
        SortOrder::FacesDesc => StrKey::SortFacesDesc,
        SortOrder::RecentDesc => StrKey::SortRecentDesc,
        SortOrder::ActiveFirst => StrKey::SortActiveFirst,
    };
    tr(lang, key)
}

pub const fn license_verdict_label(lang: LanguagePref, verdict: LicenseVerdict) -> &'static str {
    let key = match verdict {
        LicenseVerdict::FreeCommercial => StrKey::LicenseFreeCommercial,
        LicenseVerdict::FreePersonal => StrKey::LicenseFreePersonal,
        LicenseVerdict::Paid => StrKey::LicensePaid,
        LicenseVerdict::Unknown => StrKey::LicenseUnknown,
    };
    tr(lang, key)
}

pub const fn license_filter_label(lang: LanguagePref, filter: LicenseFilter) -> &'static str {
    let key = match filter {
        LicenseFilter::Free => StrKey::LicenseFilterFree,
        LicenseFilter::FreeCommercial => StrKey::LicenseFreeCommercial,
        LicenseFilter::FreePersonal => StrKey::LicenseFreePersonal,
        LicenseFilter::Paid => StrKey::LicensePaid,
        LicenseFilter::Unknown => StrKey::LicenseUnknown,
    };
    tr(lang, key)
}

pub const fn tag_color_label(lang: LanguagePref, key: TagColorKey) -> &'static str {
    let k = match key {
        TagColorKey::Blue => StrKey::TagColorBlue,
        TagColorKey::Green => StrKey::TagColorGreen,
        TagColorKey::Amber => StrKey::TagColorAmber,
        TagColorKey::Red => StrKey::TagColorRed,
        TagColorKey::Purple => StrKey::TagColorPurple,
        TagColorKey::Gray => StrKey::TagColorGray,
    };
    tr(lang, k)
}

pub const fn theme_mode_label(lang: LanguagePref, mode: ThemeModePref) -> &'static str {
    let k = match mode {
        ThemeModePref::System => StrKey::ThemeSystem,
        ThemeModePref::Light => StrKey::ThemeLight,
        ThemeModePref::Dark => StrKey::ThemeDark,
        ThemeModePref::Oled => StrKey::ThemeOled,
    };
    tr(lang, k)
}

pub const fn backdrop_pref_label(lang: LanguagePref, pref: BackdropPref) -> &'static str {
    match pref {
        BackdropPref::Mica => "Mica",
        BackdropPref::MicaAlt => "Mica Alt",
        BackdropPref::Solid => tr(lang, StrKey::BackdropSolid),
    }
}

pub const fn accent_preset_label(lang: LanguagePref, preset: AccentPreset) -> &'static str {
    let k = match preset {
        AccentPreset::FluentBlue => StrKey::AccentFluentBlue,
        AccentPreset::Terracotta => StrKey::AccentTerracotta,
        AccentPreset::Emerald => StrKey::AccentEmerald,
        AccentPreset::Violet => StrKey::AccentViolet,
        AccentPreset::Rose => StrKey::AccentRose,
        AccentPreset::Graphite => StrKey::AccentGraphite,
    };
    tr(lang, k)
}

pub const fn ui_scale_label(lang: LanguagePref, scale: UiScalePref) -> &'static str {
    let k = match scale {
        UiScalePref::Compact => StrKey::ScaleCompact,
        UiScalePref::Standard => StrKey::ScaleStandard,
        UiScalePref::Comfortable => StrKey::ScaleComfortable,
        UiScalePref::Large => StrKey::ScaleLarge,
    };
    tr(lang, k)
}

pub const fn repair_kind_label(lang: LanguagePref, kind: RepairActionKind) -> &'static str {
    let k = match kind {
        RepairActionKind::RemoveDuplicate => StrKey::RepairRemoveDuplicate,
        RepairActionKind::CompactOrphanNumber => StrKey::RepairCompactOrphan,
        RepairActionKind::RemoveBrokenTarget => StrKey::RepairRemoveBroken,
    };
    tr(lang, k)
}

// ---------------------------------------------------------------------------
// Dynamic format helpers
// ---------------------------------------------------------------------------

pub fn fmt_faces_count(lang: LanguagePref, count: usize) -> String {
    match lang {
        LanguagePref::ZhCn => format!("{count} 字重"),
        LanguagePref::En => {
            if count == 1 {
                "1 face".to_owned()
            } else {
                format!("{count} faces")
            }
        }
    }
}

pub fn fmt_status_summary(lang: LanguagePref, families: usize, faces: usize) -> String {
    match lang {
        LanguagePref::ZhCn => format!("{families} 字族 · {faces} 字重"),
        LanguagePref::En => format!("{families} families · {faces} faces"),
    }
}

pub fn fmt_scan_progress(lang: LanguagePref, processed: usize, total: usize) -> String {
    if total == 0 {
        return tr(lang, StrKey::ToolbarScanning).to_owned();
    }
    match lang {
        LanguagePref::ZhCn => format!("扫描中 {processed}/{total}"),
        LanguagePref::En => format!("Scanning {processed}/{total}"),
    }
}

pub fn fmt_material_status(lang: LanguagePref, material: &str) -> String {
    match lang {
        LanguagePref::ZhCn => format!("材质：{material}"),
        LanguagePref::En => format!("Material: {material}"),
    }
}

pub fn fmt_missing_chars(lang: LanguagePref, count: usize) -> String {
    match lang {
        LanguagePref::ZhCn => format!("缺 {count} 字"),
        LanguagePref::En => format!("{count} missing"),
    }
}

pub fn fmt_filter_button(lang: LanguagePref, active_count: usize) -> String {
    let base = tr(lang, StrKey::ToolbarFilter);
    if active_count > 0 {
        format!("{base} ({active_count})")
    } else {
        base.to_owned()
    }
}

pub fn fmt_sort_button(lang: LanguagePref, sort: SortOrder) -> String {
    let label = sort_label(lang, sort);
    match lang {
        LanguagePref::ZhCn => format!("排序：{label} ▾"),
        LanguagePref::En => format!("Sort: {label} ▾"),
    }
}

pub fn fmt_compare_button(lang: LanguagePref, count: usize) -> String {
    let base = tr(lang, StrKey::ToolbarCompare);
    if count > 0 {
        format!("{base} ({count})")
    } else {
        base.to_owned()
    }
}

pub fn fmt_selected_families(lang: LanguagePref, count: usize) -> String {
    match lang {
        LanguagePref::ZhCn => format!("已选中 {count} 个字族"),
        LanguagePref::En => format!("{count} families selected"),
    }
}

pub fn fmt_license_coverage(
    lang: LanguagePref,
    classified: usize,
    faces: usize,
    unclassified: usize,
) -> String {
    match lang {
        LanguagePref::ZhCn => {
            format!("授权覆盖：已判定 {classified} / {faces} 字重（未知 {unclassified}）")
        }
        LanguagePref::En => {
            format!("License coverage: {classified} / {faces} faces ({unclassified} unknown)")
        }
    }
}

pub fn fmt_trash_summary(lang: LanguagePref, count: usize, size_str: &str) -> String {
    match lang {
        LanguagePref::ZhCn => format!("{count} 项 · 共 {size_str}"),
        LanguagePref::En => format!("{count} items · {size_str}"),
    }
}

pub fn fmt_trash_confirm_delete_body(lang: LanguagePref, family_name: &str) -> String {
    match lang {
        LanguagePref::ZhCn => {
            format!("将从回收站永久删除「{family_name}」对应的字体文件，此操作无法撤销。")
        }
        LanguagePref::En => {
            format!(
                "Permanently delete font files for \"{family_name}\" from Trash? This cannot be undone."
            )
        }
    }
}

pub fn fmt_trash_confirm_empty_body(lang: LanguagePref, count: usize) -> String {
    match lang {
        LanguagePref::ZhCn => {
            format!("将永久删除回收站中的全部 {count} 个字体文件，此操作无法撤销。")
        }
        LanguagePref::En => {
            format!("Permanently delete all {count} font files in Trash? This cannot be undone.")
        }
    }
}

pub fn fmt_trash_confirm_move_body(lang: LanguagePref, count: usize) -> String {
    match lang {
        LanguagePref::ZhCn => {
            format!("将所选 {count} 个非系统字族停用并移入回收站？（系统字体将自动跳过）")
        }
        LanguagePref::En => {
            format!(
                "Deactivate and move {count} selected non-system families to Trash? (System fonts are skipped.)"
            )
        }
    }
}

pub fn fmt_compare_added(lang: LanguagePref, family: &str, count: usize, max: usize) -> String {
    match lang {
        LanguagePref::ZhCn => format!("已将「{family}」加入对比（{count}/{max}）"),
        LanguagePref::En => format!("Added \"{family}\" to Compare ({count}/{max})"),
    }
}

pub fn fmt_compare_removed(lang: LanguagePref, family: &str) -> String {
    match lang {
        LanguagePref::ZhCn => format!("已将「{family}」移出对比"),
        LanguagePref::En => format!("Removed \"{family}\" from Compare"),
    }
}

pub fn fmt_compare_limit(lang: LanguagePref, max: usize) -> String {
    match lang {
        LanguagePref::ZhCn => format!("最多同时对比 {max} 个字族"),
        LanguagePref::En => format!("Compare supports up to {max} families"),
    }
}

pub fn fmt_compare_header(lang: LanguagePref, count: usize, max: usize) -> String {
    match lang {
        LanguagePref::ZhCn => format!("字族对比 ({count}/{max})"),
        LanguagePref::En => format!("Compare Families ({count}/{max})"),
    }
}

pub fn fmt_compare_subtitle(lang: LanguagePref, size_px: u32) -> String {
    match lang {
        LanguagePref::ZhCn => format!("同步字号 {size_px} px · 共享预览文本（支持 Ctrl+滚轮缩放）"),
        LanguagePref::En => {
            format!("Synced {size_px} px · Shared preview text (Ctrl+Scroll to zoom)")
        }
    }
}

pub fn fmt_compare_faces_active(lang: LanguagePref, total: usize, active: usize) -> String {
    match lang {
        LanguagePref::ZhCn => format!("{total}（已激活 {active}）"),
        LanguagePref::En => format!("{total} ({active} active)"),
    }
}

pub fn fmt_conflicts_count(lang: LanguagePref, count: usize) -> String {
    if count == 0 {
        return tr(lang, StrKey::CommonNone).to_owned();
    }
    match lang {
        LanguagePref::ZhCn => format!("{count} 处冲突"),
        LanguagePref::En => format!("{count} conflicts"),
    }
}

pub fn fmt_service_error(lang: LanguagePref, error: &wfm::ServiceError) -> String {
    match error {
        wfm::ServiceError::AmbiguousFamily(family) => match lang {
            LanguagePref::ZhCn => format!("多个字族使用名称「{family}」，未执行操作"),
            LanguagePref::En => {
                format!("Multiple families use the name \"{family}\". No changes made.")
            }
        },
        wfm::ServiceError::TargetNotFound(family) => fmt_missing_family(lang, family),
        _ => error.to_string(),
    }
}

pub fn fmt_missing_family(lang: LanguagePref, family: &str) -> String {
    match lang {
        LanguagePref::ZhCn => format!("目录中已找不到字族「{family}」"),
        LanguagePref::En => format!("Family \"{family}\" is no longer in the catalog"),
    }
}

pub fn fmt_detail_conflicts_banner(lang: LanguagePref, count: usize) -> String {
    match lang {
        LanguagePref::ZhCn => format!("检测到 {count} 处同名冲突"),
        LanguagePref::En => format!("{count} duplicate name conflict(s) detected"),
    }
}

pub fn fmt_detail_active_style(lang: LanguagePref, style: &str) -> String {
    match lang {
        LanguagePref::ZhCn => format!("当前字重：{style}"),
        LanguagePref::En => format!("Face: {style}"),
    }
}

pub fn fmt_detail_faces_heading(lang: LanguagePref, count: usize) -> String {
    match lang {
        LanguagePref::ZhCn => format!("字重列表 ({count})"),
        LanguagePref::En => format!("Faces ({count})"),
    }
}

pub fn fmt_detail_glyphs_heading(lang: LanguagePref, count: usize) -> String {
    match lang {
        LanguagePref::ZhCn => format!("字符表 ({count})"),
        LanguagePref::En => format!("Glyph Map ({count})"),
    }
}

pub fn fmt_detail_face_chars(lang: LanguagePref, chars: u32, cjk: u32, size_label: &str) -> String {
    match lang {
        LanguagePref::ZhCn => format!("{chars} 字 ({cjk} 汉字) · {size_label}"),
        LanguagePref::En => format!("{chars} chars ({cjk} CJK) · {size_label}"),
    }
}

pub fn fmt_detail_opentype_heading(lang: LanguagePref, count: usize) -> String {
    match lang {
        LanguagePref::ZhCn => format!("OpenType 特性 ({count})"),
        LanguagePref::En => format!("OpenType Features ({count})"),
    }
}

pub fn fmt_tray_status(lang: LanguagePref, active: usize, session: usize) -> String {
    match lang {
        LanguagePref::ZhCn => format!("已激活 {active} · 会话激活 {session}"),
        LanguagePref::En => format!("Active {active} · Session {session}"),
    }
}

pub fn fmt_ctx_add_to_collection(lang: LanguagePref, name: &str) -> String {
    match lang {
        LanguagePref::ZhCn => format!("加入分组：{name}"),
        LanguagePref::En => format!("Add to Collection: {name}"),
    }
}

pub fn fmt_drag_into_collection(lang: LanguagePref, family: &str) -> String {
    match lang {
        LanguagePref::ZhCn => format!("拖入分组：{family}"),
        LanguagePref::En => format!("Drop into collection: {family}"),
    }
}

pub fn fmt_apply_snapshot_cmd(lang: LanguagePref, name: &str, mode: SnapshotApplyMode) -> String {
    match (lang, mode) {
        (LanguagePref::ZhCn, SnapshotApplyMode::Switch) => format!("应用快照（切换）：{name}"),
        (LanguagePref::ZhCn, SnapshotApplyMode::Merge) => format!("应用快照（合并）：{name}"),
        (LanguagePref::En, SnapshotApplyMode::Switch) => format!("Apply Snapshot (Switch): {name}"),
        (LanguagePref::En, SnapshotApplyMode::Merge) => format!("Apply Snapshot (Merge): {name}"),
    }
}

pub fn fmt_settings_http_running(lang: LanguagePref, port: u16) -> String {
    match lang {
        LanguagePref::ZhCn => format!("运行中 127.0.0.1:{port}"),
        LanguagePref::En => format!("Running 127.0.0.1:{port}"),
    }
}

pub fn fmt_settings_clients_count(lang: LanguagePref, count: usize) -> String {
    match lang {
        LanguagePref::ZhCn => format!("{count} 个客户端"),
        LanguagePref::En => format!("{count} clients"),
    }
}

pub fn fmt_settings_audit_count(lang: LanguagePref, total: usize) -> String {
    match lang {
        LanguagePref::ZhCn => format!("{total} 条"),
        LanguagePref::En => format!("{total} entries"),
    }
}

pub fn fmt_settings_companion_repair_pending(lang: LanguagePref, count: usize) -> String {
    match lang {
        LanguagePref::ZhCn => format!("待修复 {count} 项"),
        LanguagePref::En => format!("{count} pending"),
    }
}

pub fn fmt_settings_companion_repair_applied(lang: LanguagePref, count: usize) -> String {
    match lang {
        LanguagePref::ZhCn => format!("已修复 {count} 项"),
        LanguagePref::En => format!("{count} applied"),
    }
}

pub fn fmt_settings_companion_preview_size(
    lang: LanguagePref,
    actual_px: u32,
    shown_px: u32,
) -> String {
    if actual_px == shown_px {
        format!("{actual_px} px")
    } else {
        match lang {
            LanguagePref::ZhCn => format!("{actual_px} px (预览 {shown_px} px)"),
            LanguagePref::En => format!("{actual_px} px (shown {shown_px} px)"),
        }
    }
}

pub fn fmt_settings_audit_page(
    lang: LanguagePref,
    page: usize,
    total_pages: usize,
    total: usize,
) -> String {
    match lang {
        LanguagePref::ZhCn => format!("第 {page} / {total_pages} 页 · 共 {total} 条"),
        LanguagePref::En => format!("Page {page} / {total_pages} · {total} total"),
    }
}

pub fn fmt_settings_repair_confirm_body(lang: LanguagePref, count: usize) -> String {
    match lang {
        LanguagePref::ZhCn => format!(
            "即将对当前用户的 HKCU 字体注册表执行 {count} 项修复操作。执行前将自动在数据目录 backups/ 下保存完整 JSON 备份，且绝不触碰任何系统字体（HKLM）。"
        ),
        LanguagePref::En => format!(
            "Apply {count} repair actions to your HKCU font registry? A full JSON backup is saved under backups/ first, and System fonts (HKLM) are never touched."
        ),
    }
}

pub fn fmt_settings_backdrop_desc(
    lang: LanguagePref,
    win10_only: bool,
    os_build: Option<u32>,
    active_material_label: &str,
) -> String {
    if win10_only {
        let build = os_build
            .map(|b| b.to_string())
            .unwrap_or_else(|| tr(lang, StrKey::LicenseUnknown).to_owned());
        match lang {
            LanguagePref::ZhCn => {
                format!("当前系统（Build {build}）仅支持不透明分层表面，已隐藏 Mica / Mica Alt")
            }
            LanguagePref::En => {
                format!("OS Build {build} supports opaque surfaces only; Mica / Mica Alt hidden")
            }
        }
    } else {
        match lang {
            LanguagePref::ZhCn => {
                format!(
                    "当前生效材质：{active_material_label}（点击展开查看减弱透明与系统动态效果状态）"
                )
            }
            LanguagePref::En => {
                format!(
                    "Active material: {active_material_label} (click to inspect transparency & motion)"
                )
            }
        }
    }
}

pub fn fmt_settings_libraries_desc(lang: LanguagePref, count: usize) -> String {
    match lang {
        LanguagePref::ZhCn => {
            format!("已配置 {count} 个字体库；移除仅从列表解绑，绝不删除磁盘字体文件")
        }
        LanguagePref::En => {
            format!("{count} Libraries configured; detaching never deletes disk files")
        }
    }
}

pub fn fmt_settings_port_desc(lang: LanguagePref, port: u16) -> String {
    match lang {
        LanguagePref::ZhCn => {
            format!("仅绑定 127.0.0.1 回环地址（当前配置：{port}；修改后若服务已开启将自动重启）")
        }
        LanguagePref::En => {
            format!(
                "Loopback 127.0.0.1 only (configured: {port}; restarts automatically if running)"
            )
        }
    }
}

pub fn fmt_settings_typography_desc(
    lang: LanguagePref,
    ui_font: &str,
    code_font: &str,
    scale: UiScalePref,
) -> String {
    let pct = scale.percent();
    match lang {
        LanguagePref::ZhCn => {
            format!("界面：{ui_font} · 等宽：{code_font} · 缩放 {pct}%")
        }
        LanguagePref::En => {
            format!("UI: {ui_font} · Mono: {code_font} · Scale {pct}%")
        }
    }
}

pub fn fmt_settings_font_missing(lang: LanguagePref, requested: &str) -> String {
    let badge = tr(lang, StrKey::SettingsFontMissingBadge);
    match lang {
        LanguagePref::ZhCn => format!("{badge}：{requested}"),
        LanguagePref::En => format!("{badge}: {requested}"),
    }
}

pub fn fmt_settings_default_preview_desc(lang: LanguagePref, text: &str, size_px: u32) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return match lang {
            LanguagePref::ZhCn => format!("文本：自动（按字族文种） · 字号 {size_px} px"),
            LanguagePref::En => format!("Text: Auto (per-Family script) · Size {size_px} px"),
        };
    }
    let mut chars = trimmed.chars();
    let head: String = chars.by_ref().take(24).collect();
    let ellipsis = if chars.next().is_some() { "…" } else { "" };
    match lang {
        LanguagePref::ZhCn => format!("文本：“{head}{ellipsis}” · 字号 {size_px} px"),
        LanguagePref::En => format!("Text: \"{head}{ellipsis}\" · Size {size_px} px"),
    }
}

pub fn fmt_error_banner(lang: LanguagePref, err: &str) -> String {
    format!("{}：{err}", tr(lang, StrKey::CommonErrorPrefix))
}

#[cfg(test)]
mod tests {
    use font_core::model::LanguagePref;

    use super::{
        StrKey, fmt_scan_progress, fmt_settings_default_preview_desc, fmt_settings_font_missing,
        fmt_settings_typography_desc, fmt_tray_status, tr, ui_scale_label,
    };
    use font_core::model::UiScalePref;

    #[test]
    fn native_title_follows_the_widget_locale_in_both_directions() {
        let original_locale = gpui_kit::component::locale().to_string();
        super::apply_gpui_locale(LanguagePref::ZhCn);
        let mut title = String::from("字体管理器");
        let [english, chinese] = [LanguagePref::En, LanguagePref::ZhCn].map(|lang| {
            super::apply_window_language(lang, |name| name.clone_into(&mut title));
            (gpui_kit::component::locale().to_string(), title.clone())
        });
        gpui_kit::component::set_locale(&original_locale);

        assert_eq!(english, ("en".to_owned(), "Font Manager".to_owned()));
        assert_eq!(chinese, ("zh-CN".to_owned(), "字体管理器".to_owned()));
    }

    #[test]
    fn every_string_key_has_non_empty_distinct_zh_and_en_translations() {
        assert!(!StrKey::ALL.is_empty());
        for &key in StrKey::ALL {
            let zh = tr(LanguagePref::ZhCn, key);
            let en = tr(LanguagePref::En, key);
            assert!(!zh.trim().is_empty(), "empty zh-CN for {key:?}");
            assert!(!en.trim().is_empty(), "empty en for {key:?}");
            assert_ne!(
                zh, en,
                "expected distinct zh-CN and en translations for {key:?}, both were {zh:?}"
            );
        }
    }

    #[test]
    fn dynamic_formatters_adapt_to_language() {
        assert_eq!(
            fmt_tray_status(LanguagePref::ZhCn, 12, 3),
            "已激活 12 · 会话激活 3"
        );
        assert_eq!(
            fmt_tray_status(LanguagePref::En, 12, 3),
            "Active 12 · Session 3"
        );
    }

    #[test]
    fn fmt_scan_progress_formats_bilingual_counts_and_zero_total_fallback() {
        assert_eq!(fmt_scan_progress(LanguagePref::ZhCn, 0, 0), "扫描中…");
        assert_eq!(fmt_scan_progress(LanguagePref::En, 0, 0), "Scanning…");
        assert_eq!(
            fmt_scan_progress(LanguagePref::ZhCn, 0, 842),
            "扫描中 0/842"
        );
        assert_eq!(
            fmt_scan_progress(LanguagePref::En, 0, 842),
            "Scanning 0/842"
        );
        assert_eq!(
            fmt_scan_progress(LanguagePref::ZhCn, 32, 842),
            "扫描中 32/842"
        );
        assert_eq!(
            fmt_scan_progress(LanguagePref::En, 842, 842),
            "Scanning 842/842"
        );
    }

    #[test]
    fn typography_labels_and_formatters_adapt_to_language() {
        assert_eq!(
            ui_scale_label(LanguagePref::ZhCn, UiScalePref::Compact),
            "紧凑 90%"
        );
        assert_eq!(
            ui_scale_label(LanguagePref::En, UiScalePref::Compact),
            "Compact 90%"
        );
        assert_eq!(
            ui_scale_label(LanguagePref::ZhCn, UiScalePref::Standard),
            "标准 100%"
        );
        assert_eq!(
            ui_scale_label(LanguagePref::En, UiScalePref::Standard),
            "Standard 100%"
        );
        assert_eq!(
            ui_scale_label(LanguagePref::ZhCn, UiScalePref::Comfortable),
            "舒适 110%"
        );
        assert_eq!(
            ui_scale_label(LanguagePref::En, UiScalePref::Comfortable),
            "Comfortable 110%"
        );
        assert_eq!(
            ui_scale_label(LanguagePref::ZhCn, UiScalePref::Large),
            "大号 125%"
        );
        assert_eq!(
            ui_scale_label(LanguagePref::En, UiScalePref::Large),
            "Large 125%"
        );

        let desc_zh = fmt_settings_typography_desc(
            LanguagePref::ZhCn,
            "Noto Sans SC",
            "JetBrains Mono",
            UiScalePref::Comfortable,
        );
        assert!(desc_zh.contains("Noto Sans SC"));
        assert!(desc_zh.contains("JetBrains Mono"));
        assert!(desc_zh.contains("110%"));

        let desc_en = fmt_settings_typography_desc(
            LanguagePref::En,
            "Segoe UI Variable Text",
            "Cascadia Mono",
            UiScalePref::Standard,
        );
        assert!(desc_en.contains("Segoe UI Variable Text"));
        assert!(desc_en.contains("Cascadia Mono"));
        assert!(desc_en.contains("100%"));

        let miss_zh = fmt_settings_font_missing(LanguagePref::ZhCn, "Ghost Sans");
        assert!(miss_zh.contains("Ghost Sans"));
        assert!(miss_zh.contains(tr(LanguagePref::ZhCn, StrKey::SettingsFontMissingBadge)));

        let miss_en = fmt_settings_font_missing(LanguagePref::En, "Ghost Sans");
        assert!(miss_en.contains("Ghost Sans"));
        assert!(miss_en.contains(tr(LanguagePref::En, StrKey::SettingsFontMissingBadge)));
    }

    #[test]
    fn default_preview_desc_handles_auto_and_truncates_utf8_safely() {
        let auto_zh = fmt_settings_default_preview_desc(LanguagePref::ZhCn, "", 28);
        assert!(auto_zh.contains("28 px"));
        assert!(auto_zh.contains("自动"));

        let auto_en = fmt_settings_default_preview_desc(LanguagePref::En, "   ", 32);
        assert!(auto_en.contains("32 px"));
        assert!(auto_en.contains("Auto"));

        let long_cjk = "永和九年岁在癸丑暮春之初会于会稽山阴之兰亭修禊事也群贤毕至少长咸集";
        let custom_zh = fmt_settings_default_preview_desc(LanguagePref::ZhCn, long_cjk, 40);
        assert!(custom_zh.contains("40 px"));
        assert!(custom_zh.contains('…'));
        assert!(!custom_zh.contains("群贤毕至"));

        let short_en = fmt_settings_default_preview_desc(LanguagePref::En, "Hello Font", 24);
        assert!(short_en.contains("Hello Font"));
        assert!(short_en.contains("24 px"));
        assert!(!short_en.contains('…'));
    }
}
