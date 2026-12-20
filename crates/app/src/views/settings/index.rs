//! Pure Settings search index, category metadata, OS material stratification,
//! and responsive geometry helpers (`DESIGN.md` `style:native-glass`).
//!
//! Kept free of GPUI rendering so every indexing, jump-expansion, OS-stratification,
//! and responsive wrap rule is unit-tested deterministically.

use std::collections::BTreeSet;
use std::path::PathBuf;

use font_core::activator::RepairRegistryReport;
use font_core::audit::{AuditEntry, AuditFilter};
use font_core::model::{
    AgentPolicyConfig, AppearanceConfig, BackdropPref, LanguagePref, Page, StatusSummary,
    ThemeModePref,
};
use wfm::{FontService, PageParams};

use crate::i18n::{StrKey, tr};
use crate::icons::AppIcon;
use crate::material::{MICA_MIN_BUILD, OsFacts};
use crate::theme::{
    SETTINGS_COMPACT_RAIL_WIDTH, SETTINGS_COMPANION_MAX_WIDTH, SETTINGS_COMPANION_MIN_WIDTH,
    SETTINGS_MAX_CONTENT_WIDTH, SETTINGS_MIN_LABEL_WIDTH, SETTINGS_NARROW_BREAKPOINT,
    SETTINGS_PRIMARY_COL_MAX_WIDTH, SETTINGS_TWO_COL_BREAKPOINT, SETTINGS_TWO_COL_GAP,
    SIDEBAR_WIDTH, SPACE_LG, SPACE_MD, SPACE_XL, SPACE_XS,
};

/// Canonical known Agent clients surfaced by default in the per-client permission table.
pub const DEFAULT_AGENT_CLIENTS: [&str; 4] =
    ["mcp:claude", "mcp:cursor", "mcp:codex", "mcp:antigravity"];

/// Four top-level Settings navigation categories.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SettingsCategory {
    Appearance,
    Libraries,
    Agent,
    System,
}

impl SettingsCategory {
    pub const ALL: [Self; 4] = [Self::Appearance, Self::Libraries, Self::Agent, Self::System];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Appearance => "settings-cat-appearance",
            Self::Libraries => "settings-cat-libraries",
            Self::Agent => "settings-cat-agent",
            Self::System => "settings-cat-system",
        }
    }

    pub const fn label(self) -> &'static str {
        self.label_for(LanguagePref::ZhCn)
    }

    pub const fn label_for(self, lang: LanguagePref) -> &'static str {
        let key = match self {
            Self::Appearance => StrKey::SettingsCatAppearance,
            Self::Libraries => StrKey::SettingsCatLibraries,
            Self::Agent => StrKey::SettingsCatAgent,
            Self::System => StrKey::SettingsCatSystem,
        };
        tr(lang, key)
    }

    #[allow(dead_code)]
    pub const fn description(self) -> &'static str {
        self.description_for(LanguagePref::ZhCn)
    }

    pub const fn description_for(self, lang: LanguagePref) -> &'static str {
        let key = match self {
            Self::Appearance => StrKey::SettingsDescAppearance,
            Self::Libraries => StrKey::SettingsDescLibraries,
            Self::Agent => StrKey::SettingsDescAgent,
            Self::System => StrKey::SettingsDescSystem,
        };
        tr(lang, key)
    }

    /// Monochrome Lucide SVG icon shown in the navigation rail and compact 56 px strip.
    pub const fn icon(self) -> AppIcon {
        match self {
            Self::Appearance => AppIcon::Palette,
            Self::Libraries => AppIcon::Folder,
            Self::Agent => AppIcon::Bot,
            Self::System => AppIcon::SlidersHorizontal,
        }
    }
}

/// Outcome of handling a keystroke inside the focused Settings navigation rail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavRailKeyOutcome {
    MovedFocus(SettingsCategory),
    Activate(SettingsCategory),
    Ignored,
}

/// Pure keyboard-navigation state machine for the Settings left rail (wide and compact).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingsNavRailKeyState {
    pub focused: SettingsCategory,
}

impl Default for SettingsNavRailKeyState {
    fn default() -> Self {
        Self {
            focused: SettingsCategory::Appearance,
        }
    }
}

impl SettingsNavRailKeyState {
    pub fn handle_key(&mut self, key: &str) -> NavRailKeyOutcome {
        let all = SettingsCategory::ALL;
        let idx = all.iter().position(|&c| c == self.focused).unwrap_or(0);
        match key {
            "down" => {
                self.focused = all[(idx + 1) % all.len()];
                NavRailKeyOutcome::MovedFocus(self.focused)
            }
            "up" => {
                self.focused = all[(idx + all.len() - 1) % all.len()];
                NavRailKeyOutcome::MovedFocus(self.focused)
            }
            "home" => {
                self.focused = all[0];
                NavRailKeyOutcome::MovedFocus(self.focused)
            }
            "end" => {
                self.focused = all[all.len() - 1];
                NavRailKeyOutcome::MovedFocus(self.focused)
            }
            "enter" | "space" => NavRailKeyOutcome::Activate(self.focused),
            _ => NavRailKeyOutcome::Ignored,
        }
    }
}

/// Stable expander identifiers for whole-row clickable expanders.
pub const EXPANDER_BACKDROP: &str = "backdrop-expander";
pub const EXPANDER_TYPOGRAPHY: &str = "typography-expander";
pub const EXPANDER_DEFAULT_PREVIEW: &str = "default-preview-expander";
pub const EXPANDER_LIBRARIES: &str = "libraries-expander";
pub const EXPANDER_REGISTRY_REPAIR: &str = "registry-repair-expander";
pub const EXPANDER_HTTP_API: &str = "http-api-expander";
pub const EXPANDER_AGENT_POLICY: &str = "agent-policy-expander";
pub const EXPANDER_AGENT_CLIENTS: &str = "agent-clients-expander";
pub const EXPANDER_MCP_CONFIG: &str = "mcp-config-expander";
pub const EXPANDER_AUDIT_LOG: &str = "audit-log-expander";
pub const EXPANDER_SCAN_SOURCES: &str = "scan-sources-expander";

/// Four high-frequency expanders expanded by default on first open.
pub const DEFAULT_EXPANDED_EXPANDERS: [&str; 4] = [
    EXPANDER_TYPOGRAPHY,
    EXPANDER_LIBRARIES,
    EXPANDER_HTTP_API,
    EXPANDER_SCAN_SOURCES,
];

/// Canonical descriptor for one direct child item in a category's scrolling detail column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailScrollItem {
    CategoryHeader,
    CompactSummaryStrip,
    SectionHeading(StrKey),
    Card(&'static str),
}

/// One logical section inside a Settings category (single source of truth for rendering & jump indices).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingsSectionSpec {
    pub heading: StrKey,
    pub card_ids: &'static [&'static str],
}

const APPEARANCE_SECTIONS: &[SettingsSectionSpec] = &[
    SettingsSectionSpec {
        heading: StrKey::SettingsSectionThemeMaterial,
        card_ids: &["card-theme", "card-backdrop", "card-accent"],
    },
    SettingsSectionSpec {
        heading: StrKey::SettingsSectionTypographyPreview,
        card_ids: &["card-typography", "card-default-preview"],
    },
];

const LIBRARIES_SECTIONS: &[SettingsSectionSpec] = &[
    SettingsSectionSpec {
        heading: StrKey::SettingsSectionLibraryMgmt,
        card_ids: &["card-libraries", "card-data-root"],
    },
    SettingsSectionSpec {
        heading: StrKey::SettingsSectionMaintenance,
        card_ids: &["card-repair-registry"],
    },
];

const AGENT_SECTIONS: &[SettingsSectionSpec] = &[
    SettingsSectionSpec {
        heading: StrKey::SettingsSectionLocalService,
        card_ids: &["card-http-api", "card-mcp-config"],
    },
    SettingsSectionSpec {
        heading: StrKey::SettingsSectionPolicyAudit,
        card_ids: &["card-agent-policy", "card-agent-clients", "card-audit-log"],
    },
];

const SYSTEM_SECTIONS: &[SettingsSectionSpec] = &[
    SettingsSectionSpec {
        heading: StrKey::SettingsSectionLanguageRegion,
        card_ids: &["card-language"],
    },
    SettingsSectionSpec {
        heading: StrKey::SettingsSectionWindowStartup,
        card_ids: &[
            "card-single-instance",
            "card-close-to-tray",
            "card-autostart",
        ],
    },
    SettingsSectionSpec {
        heading: StrKey::SettingsSectionFontSources,
        card_ids: &["card-scan-sources"],
    },
];

/// Return the ordered section specs for `category`.
pub const fn category_sections(category: SettingsCategory) -> &'static [SettingsSectionSpec] {
    match category {
        SettingsCategory::Appearance => APPEARANCE_SECTIONS,
        SettingsCategory::Libraries => LIBRARIES_SECTIONS,
        SettingsCategory::Agent => AGENT_SECTIONS,
        SettingsCategory::System => SYSTEM_SECTIONS,
    }
}

/// Build the exact ordered list of direct children rendered in `settings-detail-scroll`.
pub fn category_detail_items(
    category: SettingsCategory,
    include_compact_strip: bool,
) -> Vec<DetailScrollItem> {
    let mut items = vec![DetailScrollItem::CategoryHeader];
    if include_compact_strip {
        items.push(DetailScrollItem::CompactSummaryStrip);
    }
    for section in category_sections(category) {
        items.push(DetailScrollItem::SectionHeading(section.heading));
        for &card_id in section.card_ids {
            items.push(DetailScrollItem::Card(card_id));
        }
    }
    items
}

/// Resolve the owning card's scroll child index inside `settings-detail-scroll` (many-to-one for expander children).
pub fn resolve_scroll_index(
    entry: &SettingIndexEntry,
    include_compact_strip: bool,
) -> Option<usize> {
    category_detail_items(entry.category, include_compact_strip)
        .iter()
        .position(|item| *item == DetailScrollItem::Card(entry.card_id))
}

/// One searchable Settings entry, covering both top-level cards and child rows
/// inside collapsed expanders.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingIndexEntry {
    pub id: &'static str,
    pub category: SettingsCategory,
    /// Owning expander ID if this entry is an expander header or child row inside it.
    pub expander_id: Option<&'static str>,
    /// Canonical owning card ID within `category_sections(category)` (many-to-one for expander children).
    pub card_id: &'static str,
    pub title: &'static str,
    pub title_en: &'static str,
    pub description: &'static str,
    pub config_keys: &'static [&'static str],
}

impl SettingIndexEntry {
    pub const fn title_for(self, lang: LanguagePref) -> &'static str {
        match lang {
            LanguagePref::ZhCn => self.title,
            LanguagePref::En => self.title_en,
        }
    }
}

/// Pure, statically indexed registry of every setting card and child row.
pub struct SettingsSearchIndex;

const ENTRIES: &[SettingIndexEntry] = &[
    // --- Section 1: Appearance ---
    SettingIndexEntry {
        id: "appearance-theme",
        category: SettingsCategory::Appearance,
        expander_id: None,
        card_id: "card-theme",
        title: "主题模式",
        title_en: "Theme Mode",
        description: "选择跟随系统、浅色、深色或 OLED 纯黑界面外观",
        config_keys: &["theme", "appearance", "oled", "dark", "light", "system"],
    },
    SettingIndexEntry {
        id: "appearance-backdrop",
        category: SettingsCategory::Appearance,
        expander_id: Some(EXPANDER_BACKDROP),
        card_id: "card-backdrop",
        title: "窗口材质",
        title_en: "Window Material",
        description: "按 Windows 版本分层提供 Mica、Mica Alt 或不透明纯色背景",
        config_keys: &[
            "backdrop", "material", "mica", "mica_alt", "solid", "opaque",
        ],
    },
    SettingIndexEntry {
        id: "appearance-reduce-transparency",
        category: SettingsCategory::Appearance,
        expander_id: Some(EXPANDER_BACKDROP),
        card_id: "card-backdrop",
        title: "应用内减弱透明",
        title_en: "Reduce Transparency",
        description: "强制全部界面表面使用不透明配色，关闭半透明玻璃透视",
        config_keys: &["reduce_transparency", "transparency", "opaque"],
    },
    SettingIndexEntry {
        id: "appearance-reduce-motion",
        category: SettingsCategory::Appearance,
        expander_id: Some(EXPANDER_BACKDROP),
        card_id: "card-backdrop",
        title: "系统减弱动态效果状态",
        title_en: "System Reduce Motion",
        description: "只读同步 Windows 客户端动画设置（SPI_GETCLIENTAREAANIMATION）",
        config_keys: &["reduce_motion", "motion", "animation"],
    },
    SettingIndexEntry {
        id: "appearance-accent-preset",
        category: SettingsCategory::Appearance,
        expander_id: None,
        card_id: "card-accent",
        title: "强调色（Colourway Dial）",
        title_en: "Accent Color (Colourway Dial)",
        description: "在 6 套通过 WCAG 2.2 AA 对比度门禁的精选强调色间即时切换",
        config_keys: &[
            "accent_preset",
            "accent",
            "colourway",
            "fluent-blue",
            "terracotta",
            "emerald",
            "violet",
            "rose",
            "graphite",
        ],
    },
    SettingIndexEntry {
        id: "appearance-typography",
        category: SettingsCategory::Appearance,
        expander_id: Some(EXPANDER_TYPOGRAPHY),
        card_id: "card-typography",
        title: "字体与排版",
        title_en: "Typography & Layout",
        description: "自定义界面字体、等宽/代码字体与全局界面缩放，并实时预览排版效果",
        config_keys: &["typography", "font", "fonts", "排版", "字体"],
    },
    SettingIndexEntry {
        id: "appearance-ui-font",
        category: SettingsCategory::Appearance,
        expander_id: Some(EXPANDER_TYPOGRAPHY),
        card_id: "card-typography",
        title: "界面字体",
        title_en: "UI Font",
        description: "选择界面标题、正文与控件使用的字体家族（缺失时自动回退）",
        config_keys: &["ui_font_family", "ui_font", "font_family", "界面字体"],
    },
    SettingIndexEntry {
        id: "appearance-code-font",
        category: SettingsCategory::Appearance,
        expander_id: Some(EXPANDER_TYPOGRAPHY),
        card_id: "card-typography",
        title: "等宽/代码字体",
        title_en: "Monospace / Code Font",
        description: "选择路径、OpenType 标签与 MCP 配置片段使用的等宽字体家族",
        config_keys: &[
            "code_font_family",
            "code_font",
            "mono_font",
            "monospace",
            "等宽",
            "代码字体",
        ],
    },
    SettingIndexEntry {
        id: "appearance-ui-scale",
        category: SettingsCategory::Appearance,
        expander_id: Some(EXPANDER_TYPOGRAPHY),
        card_id: "card-typography",
        title: "界面缩放",
        title_en: "Interface Scale",
        description: "按比例切换根 rem 字号预设（紧凑 90% / 标准 100% / 舒适 110% / 大号 125%）",
        config_keys: &[
            "ui_scale",
            "scale",
            "zoom",
            "compact",
            "standard",
            "comfortable",
            "large",
            "缩放",
        ],
    },
    SettingIndexEntry {
        id: "appearance-typography-reset",
        category: SettingsCategory::Appearance,
        expander_id: Some(EXPANDER_TYPOGRAPHY),
        card_id: "card-typography",
        title: "恢复默认排版",
        title_en: "Reset Typography",
        description: "仅将界面字体、等宽字体与界面缩放恢复为默认值",
        config_keys: &["reset_typography", "恢复默认", "reset"],
    },
    SettingIndexEntry {
        id: "appearance-default-preview",
        category: SettingsCategory::Appearance,
        expander_id: Some(EXPANDER_DEFAULT_PREVIEW),
        card_id: "card-default-preview",
        title: "默认预览",
        title_en: "Default Preview",
        description: "配置默认预览文本与字号，与主工具栏临时调整分离持久化",
        config_keys: &["default_preview", "preview", "默认预览"],
    },
    SettingIndexEntry {
        id: "appearance-preview-text",
        category: SettingsCategory::Appearance,
        expander_id: Some(EXPANDER_DEFAULT_PREVIEW),
        card_id: "card-default-preview",
        title: "默认预览文本",
        title_en: "Default Preview Text",
        description: "留空则按字族文种自动选择样张，或一键填入预设文本",
        config_keys: &[
            "preview_text",
            "default_preview_text",
            "预览文本",
            "默认预览文本",
        ],
    },
    SettingIndexEntry {
        id: "appearance-preview-size",
        category: SettingsCategory::Appearance,
        expander_id: Some(EXPANDER_DEFAULT_PREVIEW),
        card_id: "card-default-preview",
        title: "默认预览字号",
        title_en: "Default Preview Size",
        description: "设置默认预览字号（8–96 px），保存时同步至主工具栏",
        config_keys: &[
            "preview_size",
            "default_preview_size",
            "预览字号",
            "默认预览字号",
            "字号",
        ],
    },
    SettingIndexEntry {
        id: "appearance-preview-sync",
        category: SettingsCategory::Appearance,
        expander_id: Some(EXPANDER_DEFAULT_PREVIEW),
        card_id: "card-default-preview",
        title: "工具栏联动与恢复",
        title_en: "Toolbar Sync & Reset",
        description: "将当前工具栏内容保存为默认值，或恢复默认预览文本与字号",
        config_keys: &["adopt_toolbar", "reset_preview", "工具栏", "恢复默认预览"],
    },
    // --- Section 2: Libraries & Registry Repair ---
    SettingIndexEntry {
        id: "libraries-list",
        category: SettingsCategory::Libraries,
        expander_id: Some(EXPANDER_LIBRARIES),
        card_id: "card-libraries",
        title: "多字体库管理",
        title_en: "Font Libraries",
        description: "查看、添加、切换或移除本地字体库目录（移除不删除磁盘文件）",
        config_keys: &["libraries", "library", "active_library_id", "add_library"],
    },
    SettingIndexEntry {
        id: "libraries-data-root",
        category: SettingsCategory::Libraries,
        expander_id: None,
        card_id: "card-data-root",
        title: "数据目录与运行模式",
        title_en: "Data Directory & Mode",
        description: "显示当前配置、索引数据库存放路径及便携 / 标准运行模式",
        config_keys: &["data_root", "portable", "config.json", "state.db"],
    },
    SettingIndexEntry {
        id: "libraries-repair-registry",
        category: SettingsCategory::Libraries,
        expander_id: Some(EXPANDER_REGISTRY_REPAIR),
        card_id: "card-repair-registry",
        title: "修复重复字体名",
        title_en: "Repair Duplicate Font Names",
        description: "预检扫描并备份修复 HKCU 字体注册表中的重复项、孤立编号与断链",
        config_keys: &[
            "repair_registry",
            "registry",
            "hkcu",
            "duplicate",
            "dry_run",
        ],
    },
    // --- Section 3: AI Agent & Local Service ---
    SettingIndexEntry {
        id: "agent-http-api",
        category: SettingsCategory::Agent,
        expander_id: Some(EXPANDER_HTTP_API),
        card_id: "card-http-api",
        title: "本地 HTTP API 服务",
        title_en: "Local HTTP API Service",
        description: "在 127.0.0.1 启动或停止 Bearer 鉴权 REST 与 Streamable HTTP MCP 服务",
        config_keys: &["http_api", "http", "127.0.0.1", "loopback", "api"],
    },
    SettingIndexEntry {
        id: "agent-http-port",
        category: SettingsCategory::Agent,
        expander_id: Some(EXPANDER_HTTP_API),
        card_id: "card-http-api",
        title: "HTTP 监听端口",
        title_en: "HTTP Listen Port",
        description: "配置本地 127.0.0.1 HTTP API 监听端口并立即应用",
        config_keys: &["port", "http_api.port", "17890", "18423"],
    },
    SettingIndexEntry {
        id: "agent-http-token",
        category: SettingsCategory::Agent,
        expander_id: Some(EXPANDER_HTTP_API),
        card_id: "card-http-api",
        title: "Bearer 认证令牌",
        title_en: "Bearer Auth Token",
        description: "查看、复制或重置 256 位随机 HTTP Bearer Token",
        config_keys: &["token", "bearer", "http_api.token", "secret"],
    },
    SettingIndexEntry {
        id: "agent-mcp-config",
        category: SettingsCategory::Agent,
        expander_id: Some(EXPANDER_MCP_CONFIG),
        card_id: "card-mcp-config",
        title: "MCP 客户端一键配置",
        title_en: "MCP Client Snippets",
        description: "生成 Claude、Cursor、Codex、Antigravity 可直接粘贴的 MCP 配置片段",
        config_keys: &[
            "mcp",
            "mcpServers",
            "claude",
            "cursor",
            "codex",
            "antigravity",
        ],
    },
    SettingIndexEntry {
        id: "agent-allow-l1-http",
        category: SettingsCategory::Agent,
        expander_id: Some(EXPANDER_AGENT_POLICY),
        card_id: "card-agent-policy",
        title: "HTTP 默认允许 L1 变更",
        title_en: "Allow HTTP L1 Mutations",
        description: "允许通过本地 HTTP API 执行激活、停用、导入与分组等可逆操作",
        config_keys: &["allow_l1_http", "l1", "agent_policy"],
    },
    SettingIndexEntry {
        id: "agent-allow-l2",
        category: SettingsCategory::Agent,
        expander_id: Some(EXPANDER_AGENT_POLICY),
        card_id: "card-agent-policy",
        title: "L2 危险操作总开关",
        title_en: "Allow L2 Destructive Actions",
        description: "允许 Agent 在提供严格布尔 confirm=true 时执行彻底删除与注册表修复",
        config_keys: &["allow_l2", "l2", "dangerous", "destructive"],
    },
    SettingIndexEntry {
        id: "agent-auto-safety-snapshot",
        category: SettingsCategory::Agent,
        expander_id: Some(EXPANDER_AGENT_POLICY),
        card_id: "card-agent-policy",
        title: "自动拍摄安全快照",
        title_en: "Auto Safety Snapshot",
        description: "批量停用或切换分组/快照前自动保存当前激活状态以便一键回滚",
        config_keys: &["auto_safety_snapshot", "safety_snapshot", "snapshot"],
    },
    SettingIndexEntry {
        id: "agent-clients",
        category: SettingsCategory::Agent,
        expander_id: Some(EXPANDER_AGENT_CLIENTS),
        card_id: "card-agent-clients",
        title: "客户端独立权限",
        title_en: "Per-Client Permissions",
        description: "为 Claude、Cursor、Codex、Antigravity 等客户端单独配置 L1 / L2 权限",
        config_keys: &[
            "clients",
            "agent_policy.clients",
            "mcp:claude",
            "mcp:cursor",
            "mcp:codex",
            "mcp:antigravity",
        ],
    },
    SettingIndexEntry {
        id: "agent-audit-log",
        category: SettingsCategory::Agent,
        expander_id: Some(EXPANDER_AUDIT_LOG),
        card_id: "card-audit-log",
        title: "操作审计日志",
        title_en: "Audit Log",
        description: "按动作或客户端筛选并分页查阅不可篡改的操作审计记录",
        config_keys: &["audit_log", "audit", "history", "log"],
    },
    // --- Section 4: General & System (includes Display Language at top) ---
    SettingIndexEntry {
        id: "language-pref",
        category: SettingsCategory::System,
        expander_id: None,
        card_id: "card-language",
        title: "界面语言",
        title_en: "Display Language",
        description: "在简体中文（zh-CN）与 English（en）间切换并持久化至 config.json",
        config_keys: &["language", "zh-CN", "en", "i18n", "locale", "语言"],
    },
    SettingIndexEntry {
        id: "system-single-instance",
        category: SettingsCategory::System,
        expander_id: None,
        card_id: "card-single-instance",
        title: "单实例运行",
        title_en: "Single Instance",
        description: "重复启动应用时唤醒已有窗口，避免多实例争用写入锁",
        config_keys: &["single_instance", "instance", "system"],
    },
    SettingIndexEntry {
        id: "system-close-to-tray",
        category: SettingsCategory::System,
        expander_id: None,
        card_id: "card-close-to-tray",
        title: "关闭窗口最小化到托盘",
        title_en: "Minimize to Tray on Close",
        description: "关闭主窗口时保持后台会话激活与本地服务在系统托盘常驻",
        config_keys: &["close_to_tray", "tray", "minimize"],
    },
    SettingIndexEntry {
        id: "system-autostart",
        category: SettingsCategory::System,
        expander_id: None,
        card_id: "card-autostart",
        title: "开机自动启动",
        title_en: "Start with Windows",
        description: "登录 Windows 后自动在后台启动字体管理器",
        config_keys: &["autostart", "startup", "boot"],
    },
    SettingIndexEntry {
        id: "system-scan-system-fonts",
        category: SettingsCategory::System,
        expander_id: Some(EXPANDER_SCAN_SOURCES),
        card_id: "card-scan-sources",
        title: "扫描系统字体目录",
        title_en: "Scan System Fonts",
        description: "索引 Windows 系统字体目录（始终保持只读保护）",
        config_keys: &["scan_system_fonts", "system_fonts"],
    },
    SettingIndexEntry {
        id: "system-scan-user-fonts",
        category: SettingsCategory::System,
        expander_id: Some(EXPANDER_SCAN_SOURCES),
        card_id: "card-scan-sources",
        title: "扫描用户字体目录",
        title_en: "Scan User Fonts",
        description: "索引当前用户的本地已安装字体目录",
        config_keys: &["scan_user_fonts", "user_fonts"],
    },
];

impl SettingsSearchIndex {
    /// Return every indexed setting entry across all 4 categories and closed expanders.
    pub fn all_entries() -> &'static [SettingIndexEntry] {
        ENTRIES
    }

    /// Search all settings (including child rows inside closed expanders) by Chinese/English title,
    /// description, category name, or canonical config key.
    pub fn search(query: &str) -> Vec<&'static SettingIndexEntry> {
        let tokens: Vec<String> = query
            .split_whitespace()
            .map(|t| t.trim().to_ascii_lowercase())
            .filter(|t| !t.is_empty())
            .collect();
        if tokens.is_empty() {
            return Vec::new();
        }

        let mut scored: Vec<(u8, usize, &'static SettingIndexEntry)> = Vec::new();
        for (idx, entry) in Self::all_entries().iter().enumerate() {
            let title_lc = entry.title.to_ascii_lowercase();
            let title_en_lc = entry.title_en.to_ascii_lowercase();
            let desc_lc = entry.description.to_ascii_lowercase();
            let cat_lc = entry.category.label().to_ascii_lowercase();
            let cat_en_lc = entry
                .category
                .label_for(LanguagePref::En)
                .to_ascii_lowercase();
            let id_lc = entry.id.to_ascii_lowercase();

            let mut best_rank = 3u8;
            let mut matched_all = true;
            for tok in &tokens {
                let exact_key = entry
                    .config_keys
                    .iter()
                    .any(|k| k.eq_ignore_ascii_case(tok));
                let prefix_key = entry
                    .config_keys
                    .iter()
                    .any(|k| k.to_ascii_lowercase().starts_with(tok));
                let sub_key = entry
                    .config_keys
                    .iter()
                    .any(|k| k.to_ascii_lowercase().contains(tok));
                let in_title = title_lc.contains(tok) || title_en_lc.contains(tok);
                let in_desc = desc_lc.contains(tok)
                    || cat_lc.contains(tok)
                    || cat_en_lc.contains(tok)
                    || id_lc.contains(tok);

                if exact_key {
                    best_rank = 0;
                } else if prefix_key || in_title {
                    best_rank = best_rank.min(1);
                } else if sub_key || in_desc {
                    best_rank = best_rank.min(2);
                } else {
                    matched_all = false;
                    break;
                }
            }

            if matched_all {
                scored.push((best_rank, idx, entry));
            }
        }

        scored.sort_by_key(|(rank, idx, _)| (*rank, *idx));
        scored.into_iter().map(|(_, _, e)| e).collect()
    }
}

/// Whether the left navigation rail should automatically collapse to a `56 px` icon strip.
pub fn is_narrow_rail(window_width: f32) -> bool {
    window_width <= SETTINGS_NARROW_BREAKPOINT
}

/// Resolved left navigation rail width (`232 px` normal, `56 px` compact when `<= 760 px`).
pub fn effective_rail_width(window_width: f32) -> f32 {
    if is_narrow_rail(window_width) {
        SETTINGS_COMPACT_RAIL_WIDTH
    } else {
        SIDEBAR_WIDTH
    }
}

/// Pure responsive geometry for the Settings detail pane (single vs centered two-column).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SettingsDetailLayout {
    pub narrow_rail: bool,
    pub rail_width: f32,
    pub two_column: bool,
    pub primary_width: f32,
    pub companion_width: f32,
    pub column_gap: f32,
    pub horizontal_inset: f32,
    pub primary_left_x: f32,
}

/// Deterministically resolve Settings rail width, centered single/two-column geometry, and inset.
pub fn compute_settings_layout(window_width: f32) -> SettingsDetailLayout {
    let narrow_rail = is_narrow_rail(window_width);
    let rail_width = effective_rail_width(window_width);
    let right_pane = (window_width - rail_width).max(0.0);
    let available_inner = (right_pane - 2.0 * SPACE_XL).max(0.0);
    let two_column = window_width >= SETTINGS_TWO_COL_BREAKPOINT;
    let (primary_width, companion_width, column_gap) = if two_column {
        let gap = SETTINGS_TWO_COL_GAP;
        let companion = if available_inner
            >= SETTINGS_PRIMARY_COL_MAX_WIDTH + gap + SETTINGS_COMPANION_MAX_WIDTH
        {
            SETTINGS_COMPANION_MAX_WIDTH
        } else {
            SETTINGS_COMPANION_MIN_WIDTH
        };
        let primary =
            (available_inner - gap - companion).clamp(320.0, SETTINGS_PRIMARY_COL_MAX_WIDTH);
        (primary, companion, gap)
    } else {
        (
            available_inner.clamp(0.0, SETTINGS_MAX_CONTENT_WIDTH),
            0.0,
            0.0,
        )
    };
    let assembly_width = primary_width + column_gap + companion_width;
    let horizontal_inset = ((right_pane - assembly_width) * 0.5).max(SPACE_XL);
    SettingsDetailLayout {
        narrow_rail,
        rail_width,
        two_column,
        primary_width,
        companion_width,
        column_gap,
        horizontal_inset,
        primary_left_x: rail_width + horizontal_inset,
    }
}

/// Pure wrapping predicate for a setting card whose outer width is `column_width`.
pub fn should_wrap_for_column(column_width: f32, trailing_control_width: f32) -> bool {
    let inner_card_width = (column_width - 2.0 * SPACE_LG).max(0.0);
    let leading_and_gaps = 28.0 + SPACE_MD + SPACE_MD;
    let remaining_label = inner_card_width - leading_and_gaps - trailing_control_width;
    remaining_label < SETTINGS_MIN_LABEL_WIDTH
}

/// Responsive wrapping predicate (`DESIGN.md`): returns `true` whenever available card content
/// width minus trailing control width leaves `< 120 px` for the label stack, so the trailing
/// control wraps cleanly onto its own row underneath the label instead of crushing the title.
pub fn should_wrap_card_control(
    window_width: f32,
    rail_width: f32,
    trailing_control_width: f32,
) -> bool {
    let layout = compute_settings_layout(window_width);
    let column_width = if (layout.rail_width - rail_width).abs() < 0.5 {
        layout.primary_width
    } else {
        let right_pane = (window_width - rail_width).max(0.0);
        (right_pane - 2.0 * SPACE_XL).clamp(0.0, SETTINGS_MAX_CONTENT_WIDTH)
    };
    should_wrap_for_column(column_width, trailing_control_width)
}

/// Trigger rectangle in window logical coordinates for stable popover anchoring.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RectBounds {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

/// Resolved anchor point and corner alignment for the font picker popover.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PopoverAnchorSpec {
    pub x: f32,
    pub y: f32,
    pub align_right: bool,
}

/// Compute a stable anchor for the font picker popover that ignores intra-button click Y jitter
/// and accounts for centering, wrapping, scrolling, and leading missing-font badges.
pub fn resolve_font_picker_anchor(
    trigger_bounds: Option<RectBounds>,
    fallback_bottom_y: f32,
    layout: SettingsDetailLayout,
    wrap_control: bool,
    _has_missing_badge: bool,
) -> PopoverAnchorSpec {
    if let Some(b) = trigger_bounds {
        let x = if wrap_control {
            b.left
        } else {
            b.left + b.width
        };
        PopoverAnchorSpec {
            x,
            y: b.top + b.height + SPACE_XS,
            align_right: !wrap_control,
        }
    } else {
        let x = if wrap_control {
            layout.primary_left_x + 56.0
        } else {
            layout.primary_left_x + layout.primary_width - SPACE_LG
        };
        PopoverAnchorSpec {
            x,
            y: fallback_bottom_y + SPACE_XS,
            align_right: !wrap_control,
        }
    }
}

/// Pure viewport-edge clamping mirror matching `AnchoredPopover`'s `snap_to_window_with_margin`.
#[allow(dead_code)]
pub fn clamp_popover_origin_to_viewport(
    anchor: PopoverAnchorSpec,
    popover_width: f32,
    popover_height: f32,
    viewport_width: f32,
    viewport_height: f32,
    margin: f32,
) -> (f32, f32) {
    let raw_x = if anchor.align_right {
        anchor.x - popover_width
    } else {
        anchor.x
    };
    let max_x = (viewport_width - margin - popover_width).max(margin);
    let max_y = (viewport_height - margin - popover_height).max(margin);
    (raw_x.clamp(margin, max_x), anchor.y.clamp(margin, max_y))
}

/// Resolved live specimen shown inside the Appearance companion preview panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedAppearancePreviewSpecimen {
    pub text: String,
    pub is_auto: bool,
    pub size_px: u32,
}

/// Resolve the Appearance companion preview specimen directly from unsaved text/size drafts.
///
/// Empty string or `STOCK_MIXED_PREVIEW_TEXT` maps to a non-empty localized bilingual specimen
/// tagged with `is_auto = true`.
pub fn resolve_appearance_preview_specimen(
    draft_text: &str,
    draft_size_px: u32,
    lang: LanguagePref,
) -> ResolvedAppearancePreviewSpecimen {
    let normalized = display_default_preview_text(draft_text).trim();
    let size_px = clamp_preview_size_px(draft_size_px);
    if normalized.is_empty() {
        let sample = match lang {
            LanguagePref::ZhCn => format!(
                "{} {}",
                font_core::raster::DEFAULT_CJK_PREVIEW_TEXT,
                "AaBbCc 0123"
            ),
            LanguagePref::En => format!(
                "{} · 永和九年",
                font_core::raster::DEFAULT_LATIN_PREVIEW_TEXT
            ),
        };
        ResolvedAppearancePreviewSpecimen {
            text: sample,
            is_auto: true,
            size_px,
        }
    } else {
        ResolvedAppearancePreviewSpecimen {
            text: normalized.to_owned(),
            is_auto: false,
            size_px,
        }
    }
}

/// Stratify backdrop material options honestly by host OS build (`DESIGN.md`).
///
/// - Windows 11 (`>= 22621`): `Mica`, `Mica Alt`, `Solid`.
/// - Windows 10 (`< 22621`) or unknown: `Solid` only.
pub fn available_backdrop_options(os_build: Option<u32>) -> &'static [BackdropPref] {
    match os_build {
        Some(build) if build >= MICA_MIN_BUILD => &[
            BackdropPref::Mica,
            BackdropPref::MicaAlt,
            BackdropPref::Solid,
        ],
        _ => &[BackdropPref::Solid],
    }
}

/// Explain why the active window material is currently forced to `Opaque` (`Solid`), if any
/// R1 precedence override is active.
#[allow(dead_code)]
pub fn backdrop_override_reason(
    facts: &OsFacts,
    appearance: &AppearanceConfig,
) -> Option<&'static str> {
    backdrop_override_reason_for(facts, appearance, LanguagePref::ZhCn)
}

pub fn backdrop_override_reason_for(
    facts: &OsFacts,
    appearance: &AppearanceConfig,
    lang: LanguagePref,
) -> Option<&'static str> {
    if facts.high_contrast {
        return Some(tr(lang, StrKey::OverrideHighContrast));
    }
    if appearance.theme == ThemeModePref::Oled {
        return Some(tr(lang, StrKey::OverrideOled));
    }
    if facts.reduce_transparency || appearance.reduce_transparency {
        return Some(tr(lang, StrKey::OverrideReduceTransparency));
    }
    if !facts.transparency_effects {
        return Some(tr(lang, StrKey::OverrideOsTransparency));
    }
    if !matches!(facts.os_build, Some(build) if build >= MICA_MIN_BUILD) {
        return Some(tr(lang, StrKey::OverrideOsBuild));
    }
    None
}

/// Resolve the sibling `wfm` CLI binary dynamically at runtime without hardcoding any host path.
pub fn resolve_wfm_exe_path() -> PathBuf {
    let bin_name = if cfg!(windows) { "wfm.exe" } else { "wfm" };
    if let Ok(current) = std::env::current_exe()
        && let Some(dir) = current.parent()
    {
        let sibling = dir.join(bin_name);
        if sibling.exists() {
            return sibling;
        }
    }
    PathBuf::from(bin_name)
}

/// Explicitly configured Agent client entries in `agent_policy.clients`.
///
/// Unlike `merged_agent_clients`, this never folds in built-in defaults or audit-only callers.
pub fn configured_agent_client_count(policy: &AgentPolicyConfig) -> usize {
    policy.clients.len()
}

/// Independent unfiltered global Audit log total state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GlobalAuditTotalState {
    Loading,
    Ready(usize),
    Failed(String),
}

/// Fetch both the filtered paginated audit slice and an independent unfiltered global total.
pub fn fetch_audit_page_and_global_total(
    svc: &FontService,
    filter: &AuditFilter,
    page: PageParams,
) -> (Result<Page<AuditEntry>, String>, GlobalAuditTotalState) {
    let page_res = svc
        .list_audit_log(filter, page)
        .map_err(|err| err.to_string());
    let global_total =
        match svc.list_audit_log(&AuditFilter::default(), PageParams::new(Some(1), Some(0))) {
            Ok(unfiltered) => GlobalAuditTotalState::Ready(unfiltered.total),
            Err(err) => GlobalAuditTotalState::Failed(err.to_string()),
        };
    (page_res, global_total)
}

/// Current-session state machine for the latest HKCU registry dry-run / repair attempt.
///
/// Explicitly clears any prior `Succeeded` report when a new attempt fails so stale success
/// data is never surfaced as the latest outcome.
#[derive(Debug, Clone, Default)]
pub enum RegistryRepairAttemptState {
    #[default]
    Idle,
    Running {
        dry_run: bool,
    },
    Succeeded(RepairRegistryReport),
    Failed {
        dry_run: bool,
        error: String,
    },
}

impl RegistryRepairAttemptState {
    pub fn begin_dry_run(&mut self) {
        *self = Self::Running { dry_run: true };
    }

    pub fn begin_apply(&mut self) {
        *self = Self::Running { dry_run: false };
    }

    pub fn finish_ok(&mut self, report: RepairRegistryReport) {
        *self = Self::Succeeded(report);
    }

    pub fn finish_err(&mut self, dry_run: bool, error: String) {
        *self = Self::Failed { dry_run, error };
    }

    pub fn latest_report(&self) -> Option<&RepairRegistryReport> {
        match self {
            Self::Succeeded(report) => Some(report),
            _ => None,
        }
    }
}

/// Pure telemetry projection for the Libraries companion panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibrariesTelemetrySummary {
    pub active_library_name: String,
    pub library_count: usize,
    pub total_families: usize,
    pub total_faces: usize,
    pub active_families: usize,
    pub is_portable: bool,
}

impl LibrariesTelemetrySummary {
    pub fn from_status(
        status: &StatusSummary,
        active_library_name: impl Into<String>,
        library_count: usize,
        is_portable: bool,
    ) -> Self {
        Self {
            active_library_name: active_library_name.into(),
            library_count,
            total_families: status.total_families,
            total_faces: status.total_faces,
            active_families: status.active_families,
            is_portable,
        }
    }
}

/// Build the deduplicated ordered list of Agent clients for the per-client permission table:
/// the 4 built-in defaults plus any configured in `agent_policy.clients` or observed in `audit_log`.
pub fn merged_agent_clients(
    policy: &AgentPolicyConfig,
    audit_entries: &[AuditEntry],
) -> Vec<String> {
    let mut ordered = Vec::new();
    let mut seen_lower = BTreeSet::new();

    for builtin in DEFAULT_AGENT_CLIENTS {
        seen_lower.insert(builtin.to_ascii_lowercase());
        ordered.push(builtin.to_owned());
    }
    for key in policy.clients.keys() {
        let trimmed = key.trim();
        if !trimmed.is_empty() && seen_lower.insert(trimmed.to_ascii_lowercase()) {
            ordered.push(trimmed.to_owned());
        }
    }
    for entry in audit_entries {
        if let Some(ref client) = entry.client_name {
            let trimmed = client.trim();
            if !trimmed.is_empty() && seen_lower.insert(trimmed.to_ascii_lowercase()) {
                ordered.push(trimmed.to_owned());
            }
        }
    }
    ordered
}

/// Which typography font slot the searchable opaque font picker popover is editing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontPickerTarget {
    Ui,
    Code,
}

/// One selectable option in the searchable font picker (`None` = follow system default).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontPickerOption {
    pub family: Option<String>,
    pub is_likely_mono: bool,
}

const LIKELY_MONO_KEYWORDS: [&str; 14] = [
    "mono",
    "code",
    "consolas",
    "courier",
    "cascadia",
    "jetbrains",
    "fira",
    "hack",
    "inconsolata",
    "iosevka",
    "sarasa",
    "menlo",
    "fixed",
    "terminal",
];

/// Trim, drop empty and `@`-prefixed vertical GDI font names, deduplicate case-insensitively,
/// and sort case-insensitively (tie-breaking lexicographically).
pub fn sanitize_system_font_families(raw: Vec<String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut cleaned = Vec::with_capacity(raw.len());
    for name in raw {
        let trimmed = name.trim();
        if trimmed.is_empty() || trimmed.starts_with('@') {
            continue;
        }
        if seen.insert(trimmed.to_ascii_lowercase()) {
            cleaned.push(trimmed.to_owned());
        }
    }
    cleaned.sort_by(|a, b| {
        a.to_ascii_lowercase()
            .cmp(&b.to_ascii_lowercase())
            .then_with(|| a.cmp(b))
    });
    cleaned
}

/// Heuristic match for monospace font families (used for ordering and optional `Mono` tags).
pub fn is_likely_monospace_family(name: &str) -> bool {
    let lc = name.to_ascii_lowercase();
    LIKELY_MONO_KEYWORDS.iter().any(|kw| lc.contains(kw))
}

/// Build the ordered option list for the font picker popover:
/// - Always pins `FontPickerOption { family: None, is_likely_mono: false }` at index `0`.
/// - Filters `families` by all whitespace-separated case-insensitive tokens in `query`.
/// - When `prefer_mono` is `true`, lists likely monospace matches before proportional matches
///   while preserving the incoming sorted order within each group.
pub fn build_font_picker_options(
    families: &[String],
    query: &str,
    prefer_mono: bool,
) -> Vec<FontPickerOption> {
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(|t| t.trim().to_ascii_lowercase())
        .filter(|t| !t.is_empty())
        .collect();

    let mut mono_group = Vec::new();
    let mut other_group = Vec::new();

    for family in families {
        if !tokens.is_empty() {
            let lc = family.to_ascii_lowercase();
            if !tokens.iter().all(|tok| lc.contains(tok.as_str())) {
                continue;
            }
        }
        let is_likely_mono = is_likely_monospace_family(family);
        let opt = FontPickerOption {
            family: Some(family.clone()),
            is_likely_mono,
        };
        if prefer_mono && is_likely_mono {
            mono_group.push(opt);
        } else {
            other_group.push(opt);
        }
    }

    let mut options = Vec::with_capacity(1 + mono_group.len() + other_group.len());
    options.push(FontPickerOption {
        family: None,
        is_likely_mono: false,
    });
    options.extend(mono_group);
    options.extend(other_group);
    options
}

/// Built-in specimen presets for the Settings Default Preview card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewPresetKind {
    Auto,
    English,
    Chinese,
    Mixed,
    NumbersSymbols,
}

impl PreviewPresetKind {
    pub const ALL: [Self; 5] = [
        Self::Auto,
        Self::English,
        Self::Chinese,
        Self::Mixed,
        Self::NumbersSymbols,
    ];

    /// Preset text saved into `AppearanceConfig::preview_text`.
    /// `Mixed` intentionally differs from `STOCK_MIXED_PREVIEW_TEXT` so the GUI
    /// treats it as an explicit custom mixed specimen rather than auto-empty.
    pub const fn text(self) -> &'static str {
        match self {
            Self::Auto => "",
            Self::English => font_core::raster::DEFAULT_LATIN_PREVIEW_TEXT,
            Self::Chinese => font_core::raster::DEFAULT_CJK_PREVIEW_TEXT,
            Self::Mixed => "Hello 世界 · 字体排版 Font 2026",
            Self::NumbersSymbols => "0123456789 !@#$%^&*() +-= []{}",
        }
    }

    pub const fn label_for(self, lang: LanguagePref) -> &'static str {
        let key = match self {
            Self::Auto => StrKey::PreviewPresetAuto,
            Self::English => StrKey::PreviewPresetEnglish,
            Self::Chinese => StrKey::PreviewPresetChinese,
            Self::Mixed => StrKey::PreviewPresetMixed,
            Self::NumbersSymbols => StrKey::PreviewPresetNumbersSymbols,
        };
        tr(lang, key)
    }
}

/// Normalize the persisted default preview text for display inside Settings:
/// maps `STOCK_MIXED_PREVIEW_TEXT` (trimmed) to `""` so auto mode shows empty.
pub fn display_default_preview_text(persisted: &str) -> &str {
    if persisted.trim() == crate::shell::STOCK_MIXED_PREVIEW_TEXT {
        ""
    } else {
        persisted
    }
}

/// Clamp preview size in pixels to the canonical `MIN_PREVIEW_SIZE_PX..=MAX_PREVIEW_SIZE_PX` (`8..=96`).
pub fn clamp_preview_size_px(size: u32) -> u32 {
    size.clamp(
        font_core::model::MIN_PREVIEW_SIZE_PX,
        font_core::model::MAX_PREVIEW_SIZE_PX,
    )
}

/// Outcome of pressing `Esc` while Settings is open (strict layered dismissal).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsEscapeAction {
    CloseRepairConfirm,
    CloseFontPicker,
    ClearSearch,
    CloseSettings,
}

/// Resolve the single highest-priority local state cancelled by `Esc` while Settings is open.
pub const fn resolve_settings_escape(
    repair_confirm_open: bool,
    font_picker_open: bool,
    search_active_or_drawer_open: bool,
) -> SettingsEscapeAction {
    if repair_confirm_open {
        SettingsEscapeAction::CloseRepairConfirm
    } else if font_picker_open {
        SettingsEscapeAction::CloseFontPicker
    } else if search_active_or_drawer_open {
        SettingsEscapeAction::ClearSearch
    } else {
        SettingsEscapeAction::CloseSettings
    }
}

/// Pure model verifying decoupled persistence between session-only toolbar edits
/// and explicit Settings default-preview saves / adoption / reset.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewSyncState {
    pub persisted_text: String,
    pub persisted_size: u32,
    pub toolbar_text: String,
    pub toolbar_size: u32,
}

#[allow(dead_code)]
impl PreviewSyncState {
    pub fn edit_toolbar_temp(&mut self, text: String, size: u32) {
        self.toolbar_text = text;
        self.toolbar_size = clamp_preview_size_px(size);
    }

    pub fn save_default_text(&mut self, text: String) {
        self.persisted_text = text.clone();
        self.toolbar_text = text;
    }

    pub fn save_default_size(&mut self, size: u32) {
        let clamped = clamp_preview_size_px(size);
        self.persisted_size = clamped;
        self.toolbar_size = clamped;
    }

    pub fn apply_preset(&mut self, preset: PreviewPresetKind) {
        self.save_default_text(preset.text().to_owned());
    }

    pub fn adopt_toolbar_as_default(&mut self) {
        let clamped = clamp_preview_size_px(self.toolbar_size);
        self.persisted_text = self.toolbar_text.clone();
        self.persisted_size = clamped;
        self.toolbar_size = clamped;
    }

    pub fn reset_defaults(&mut self) {
        self.persisted_text.clear();
        self.persisted_size = font_core::model::DEFAULT_PREVIEW_SIZE_PX;
        self.toolbar_text.clear();
        self.toolbar_size = font_core::model::DEFAULT_PREVIEW_SIZE_PX;
    }
}

#[cfg(test)]
mod tests {
    use font_core::audit::AuditEntry;
    use font_core::model::{
        AgentPolicyConfig, AppearanceConfig, BackdropPref, ClientPermission, ThemeModePref,
    };

    use super::{
        EXPANDER_AGENT_POLICY, EXPANDER_AUDIT_LOG, EXPANDER_BACKDROP, EXPANDER_DEFAULT_PREVIEW,
        EXPANDER_HTTP_API, EXPANDER_REGISTRY_REPAIR, EXPANDER_TYPOGRAPHY, FontPickerOption,
        PreviewPresetKind, PreviewSyncState, SettingsCategory, SettingsSearchIndex,
        available_backdrop_options, backdrop_override_reason, build_font_picker_options,
        clamp_preview_size_px, display_default_preview_text, effective_rail_width,
        is_likely_monospace_family, is_narrow_rail, merged_agent_clients,
        sanitize_system_font_families, should_wrap_card_control,
    };
    use crate::material::{MICA_MIN_BUILD, OsFacts};

    fn win11_facts() -> OsFacts {
        OsFacts {
            high_contrast: false,
            transparency_effects: true,
            os_build: Some(26100),
            reduce_transparency: false,
            reduce_motion: false,
        }
    }

    #[test]
    fn search_index_matches_chinese_titles_and_canonical_config_keys() {
        let by_zh = SettingsSearchIndex::search("强调色");
        assert!(!by_zh.is_empty());
        assert_eq!(by_zh[0].id, "appearance-accent-preset");
        assert_eq!(by_zh[0].category, SettingsCategory::Appearance);

        for (key, expected_id, expected_cat) in [
            ("theme", "appearance-theme", SettingsCategory::Appearance),
            (
                "backdrop",
                "appearance-backdrop",
                SettingsCategory::Appearance,
            ),
            (
                "accent_preset",
                "appearance-accent-preset",
                SettingsCategory::Appearance,
            ),
            (
                "reduce_transparency",
                "appearance-reduce-transparency",
                SettingsCategory::Appearance,
            ),
            ("libraries", "libraries-list", SettingsCategory::Libraries),
            (
                "repair_registry",
                "libraries-repair-registry",
                SettingsCategory::Libraries,
            ),
            ("http_api", "agent-http-api", SettingsCategory::Agent),
            ("port", "agent-http-port", SettingsCategory::Agent),
            ("token", "agent-http-token", SettingsCategory::Agent),
            (
                "allow_l1_http",
                "agent-allow-l1-http",
                SettingsCategory::Agent,
            ),
            ("allow_l2", "agent-allow-l2", SettingsCategory::Agent),
            ("clients", "agent-clients", SettingsCategory::Agent),
            ("mcp", "agent-mcp-config", SettingsCategory::Agent),
            ("audit_log", "agent-audit-log", SettingsCategory::Agent),
            ("language", "language-pref", SettingsCategory::System),
            (
                "single_instance",
                "system-single-instance",
                SettingsCategory::System,
            ),
            (
                "close_to_tray",
                "system-close-to-tray",
                SettingsCategory::System,
            ),
            ("autostart", "system-autostart", SettingsCategory::System),
        ] {
            let hits = SettingsSearchIndex::search(key);
            assert!(
                hits.iter()
                    .any(|e| e.id == expected_id && e.category == expected_cat),
                "expected config key `{key}` to match `{expected_id}` in {expected_cat:?}, got {hits:?}"
            );
        }
    }

    #[test]
    fn search_index_finds_children_inside_closed_expanders_and_reports_owner() {
        let rt = SettingsSearchIndex::search("reduce_transparency");
        assert_eq!(rt[0].id, "appearance-reduce-transparency");
        assert_eq!(rt[0].expander_id, Some(EXPANDER_BACKDROP));

        let l2 = SettingsSearchIndex::search("allow_l2");
        assert_eq!(l2[0].id, "agent-allow-l2");
        assert_eq!(l2[0].expander_id, Some(EXPANDER_AGENT_POLICY));

        let port = SettingsSearchIndex::search("port");
        assert_eq!(port[0].id, "agent-http-port");
        assert_eq!(port[0].expander_id, Some(EXPANDER_HTTP_API));

        let repair = SettingsSearchIndex::search("repair_registry");
        assert_eq!(repair[0].id, "libraries-repair-registry");
        assert_eq!(repair[0].expander_id, Some(EXPANDER_REGISTRY_REPAIR));

        let audit = SettingsSearchIndex::search("audit_log");
        assert_eq!(audit[0].id, "agent-audit-log");
        assert_eq!(audit[0].expander_id, Some(EXPANDER_AUDIT_LOG));
    }

    #[test]
    fn narrow_rail_collapse_threshold_is_760_px() {
        assert!(is_narrow_rail(760.0));
        assert!(is_narrow_rail(640.0));
        assert!(!is_narrow_rail(761.0));
        assert!(!is_narrow_rail(1280.0));
        assert_eq!(effective_rail_width(760.0), 56.0);
        assert_eq!(effective_rail_width(900.0), 232.0);
    }

    #[test]
    fn responsive_card_wrap_triggers_when_remaining_label_below_120_px() {
        // Two-column 1280 px window (232 px rail -> 676 px primary column -> 592 px after pad/icon/gaps):
        // With 44 px switch or 320 px segmented control -> stays inline; 480 px -> wraps.
        assert!(!should_wrap_card_control(1280.0, 232.0, 44.0));
        assert!(!should_wrap_card_control(1280.0, 232.0, 320.0));
        assert!(should_wrap_card_control(1280.0, 232.0, 480.0));
        // Narrow window (640 px, 56 px rail -> 584 px right pane -> 536 column -> 504 inner -> 452 after icon/gaps):
        // With 340 px segmented control -> 112 px < 120 px -> MUST wrap!
        assert!(should_wrap_card_control(640.0, 56.0, 340.0));
        // Same narrow window with 44 px switch -> 408 px >= 120 px -> stays inline.
        assert!(!should_wrap_card_control(640.0, 56.0, 44.0));
    }

    #[test]
    fn adaptive_layout_handles_two_column_single_column_and_narrow_rail_thresholds() {
        use super::compute_settings_layout;

        let w1920 = compute_settings_layout(1920.0);
        assert!(!w1920.narrow_rail);
        assert_eq!(w1920.rail_width, 232.0);
        assert!(w1920.two_column);
        assert_eq!(w1920.primary_width, 740.0);
        assert_eq!(w1920.companion_width, 320.0);
        assert_eq!(w1920.column_gap, 24.0);
        assert!(w1920.horizontal_inset > 24.0);

        let w1280 = compute_settings_layout(1280.0);
        assert!(!w1280.narrow_rail);
        assert!(w1280.two_column);
        assert_eq!(w1280.primary_width, 676.0);
        assert_eq!(w1280.companion_width, 300.0);
        assert_eq!(w1280.column_gap, 24.0);

        let w1279 = compute_settings_layout(1279.0);
        assert!(!w1279.narrow_rail);
        assert!(!w1279.two_column);
        assert_eq!(w1279.companion_width, 0.0);
        assert!(w1279.primary_width <= 980.0);

        let w761 = compute_settings_layout(761.0);
        assert!(!w761.narrow_rail);
        assert_eq!(w761.rail_width, 232.0);
        assert!(!w761.two_column);
        assert_eq!(w761.primary_width, 481.0);

        let w760 = compute_settings_layout(760.0);
        assert!(w760.narrow_rail);
        assert_eq!(w760.rail_width, 56.0);
        assert!(!w760.two_column);
        assert_eq!(w760.primary_width, 656.0);
    }

    #[test]
    fn font_picker_anchor_is_stable_across_click_jitter_scroll_wrap_and_clamping() {
        use super::{
            RectBounds, clamp_popover_origin_to_viewport, compute_settings_layout,
            resolve_font_picker_anchor,
        };

        let layout = compute_settings_layout(1920.0);
        let bounds = RectBounds {
            left: 1020.0,
            top: 310.0,
            width: 220.0,
            height: 30.0,
        };
        let a_inline = resolve_font_picker_anchor(Some(bounds), 0.0, layout, false, false);
        let a_badge = resolve_font_picker_anchor(Some(bounds), 0.0, layout, false, true);
        assert_eq!(a_inline, a_badge);
        assert_eq!(a_inline.x, 1240.0);
        assert_eq!(a_inline.y, 344.0);
        assert!(a_inline.align_right);

        // Wrapped trigger aligns popover left edge directly with trigger left edge.
        let a_wrap = resolve_font_picker_anchor(Some(bounds), 0.0, layout, true, true);
        assert_eq!(a_wrap.x, 1020.0);
        assert_eq!(a_wrap.y, 344.0);
        assert!(!a_wrap.align_right);

        // Viewport clamping prevents right/bottom clipping.
        let edge_anchor = resolve_font_picker_anchor(
            Some(RectBounds {
                left: 680.0,
                top: 720.0,
                width: 200.0,
                height: 30.0,
            }),
            0.0,
            compute_settings_layout(760.0),
            false,
            false,
        );
        let (cx, cy) =
            clamp_popover_origin_to_viewport(edge_anchor, 320.0, 260.0, 760.0, 760.0, 8.0);
        assert!(cx >= 8.0 && cx + 320.0 <= 752.0);
        assert!(cy >= 8.0 && cy + 260.0 <= 752.0);
    }

    #[test]
    fn appearance_preview_specimen_handles_auto_sentinel_and_unsaved_drafts() {
        use super::resolve_appearance_preview_specimen;
        use font_core::model::LanguagePref;

        let auto_zh = resolve_appearance_preview_specimen("", 200, LanguagePref::ZhCn);
        assert!(auto_zh.is_auto);
        assert!(auto_zh.text.contains("永和九年") && auto_zh.text.contains("AaBbCc"));
        assert_eq!(auto_zh.size_px, 96);

        let sentinel_en = resolve_appearance_preview_specimen(
            crate::shell::STOCK_MIXED_PREVIEW_TEXT,
            4,
            LanguagePref::En,
        );
        assert!(sentinel_en.is_auto);
        assert!(
            sentinel_en
                .text
                .contains(font_core::raster::DEFAULT_LATIN_PREVIEW_TEXT)
                && sentinel_en.text.contains("永和九年")
        );
        assert_eq!(sentinel_en.size_px, 8);

        let custom = resolve_appearance_preview_specimen("Draft 样张 2026", 32, LanguagePref::ZhCn);
        assert!(!custom.is_auto);
        assert_eq!(custom.text, "Draft 样张 2026");
        assert_eq!(custom.size_px, 32);
    }

    #[test]
    fn os_material_stratification_hides_mica_on_windows_10() {
        assert_eq!(
            available_backdrop_options(Some(MICA_MIN_BUILD)),
            &[
                BackdropPref::Mica,
                BackdropPref::MicaAlt,
                BackdropPref::Solid
            ]
        );
        assert_eq!(
            available_backdrop_options(Some(26100)),
            &[
                BackdropPref::Mica,
                BackdropPref::MicaAlt,
                BackdropPref::Solid
            ]
        );
        assert_eq!(
            available_backdrop_options(Some(19045)),
            &[BackdropPref::Solid]
        );
        assert_eq!(available_backdrop_options(None), &[BackdropPref::Solid]);

        let base_app = AppearanceConfig::default();
        assert!(backdrop_override_reason(&win11_facts(), &base_app).is_none());
        assert!(
            backdrop_override_reason(
                &OsFacts {
                    high_contrast: true,
                    ..win11_facts()
                },
                &base_app
            )
            .is_some()
        );
        assert!(
            backdrop_override_reason(
                &win11_facts(),
                &AppearanceConfig {
                    theme: ThemeModePref::Oled,
                    ..base_app.clone()
                }
            )
            .is_some()
        );
        assert!(
            backdrop_override_reason(
                &win11_facts(),
                &AppearanceConfig {
                    reduce_transparency: true,
                    ..base_app.clone()
                }
            )
            .is_some()
        );
        assert!(
            backdrop_override_reason(
                &OsFacts {
                    os_build: Some(19045),
                    ..win11_facts()
                },
                &base_app
            )
            .is_some()
        );
    }

    #[test]
    fn merged_agent_clients_combines_defaults_configured_and_audited_without_duplicates() {
        let mut policy = AgentPolicyConfig::default();
        policy
            .clients
            .insert("mcp:custom-bot".into(), ClientPermission::default());
        policy
            .clients
            .insert("MCP:Claude".into(), ClientPermission::default());

        let audit = vec![AuditEntry {
            id: 1,
            timestamp: "2026-01-01T00:00:00Z".into(),
            channel: "http_api".into(),
            client_name: Some("http:design-script".into()),
            action: "activate_fonts".into(),
            target_summary: "Alpha".into(),
            safety_snapshot: None,
            success: true,
            error_code: None,
            error_message: None,
        }];

        let merged = merged_agent_clients(&policy, &audit);
        assert_eq!(
            merged,
            vec![
                "mcp:claude",
                "mcp:cursor",
                "mcp:codex",
                "mcp:antigravity",
                "mcp:custom-bot",
                "http:design-script",
            ]
        );
    }

    #[test]
    fn search_index_entries_have_unique_ids_and_valid_scroll_targets() {
        use super::{
            DEFAULT_EXPANDED_EXPANDERS, DetailScrollItem, EXPANDER_HTTP_API, EXPANDER_LIBRARIES,
            EXPANDER_SCAN_SOURCES, EXPANDER_TYPOGRAPHY, resolve_scroll_index,
        };

        assert_eq!(
            DEFAULT_EXPANDED_EXPANDERS,
            [
                EXPANDER_TYPOGRAPHY,
                EXPANDER_LIBRARIES,
                EXPANDER_HTTP_API,
                EXPANDER_SCAN_SOURCES,
            ]
        );

        let mut ids = std::collections::HashSet::new();
        for entry in SettingsSearchIndex::all_entries() {
            assert!(ids.insert(entry.id), "duplicate setting id: {}", entry.id);
            assert!(!entry.title.trim().is_empty());
            assert!(!entry.description.trim().is_empty());
            assert!(!entry.config_keys.is_empty());
            for include_strip in [false, true] {
                let idx = resolve_scroll_index(entry, include_strip).unwrap_or_else(|| {
                    panic!("missing card `{}` in {:?}", entry.card_id, entry.category)
                });
                let items = super::category_detail_items(entry.category, include_strip);
                assert_eq!(items[idx], DetailScrollItem::Card(entry.card_id));
            }
        }
    }

    #[test]
    fn search_index_finds_typography_entries_sharing_same_owning_card_target() {
        use super::resolve_scroll_index;

        let mut shared_wide = None;
        let mut shared_narrow = None;
        for (query, expected_id) in [
            ("界面字体", "appearance-ui-font"),
            ("等宽", "appearance-code-font"),
            ("缩放", "appearance-ui-scale"),
            ("ui_font_family", "appearance-ui-font"),
            ("code_font_family", "appearance-code-font"),
            ("ui_scale", "appearance-ui-scale"),
            ("typography", "appearance-typography"),
            ("reset_typography", "appearance-typography-reset"),
        ] {
            let hits = SettingsSearchIndex::search(query);
            assert!(
                !hits.is_empty(),
                "expected hits for typography query `{query}`"
            );
            assert_eq!(
                hits[0].id,
                expected_id,
                "expected top hit `{expected_id}` for `{query}`, got {:?}",
                hits.iter().map(|e| e.id).collect::<Vec<_>>()
            );
            assert_eq!(hits[0].category, SettingsCategory::Appearance);
            assert_eq!(hits[0].expander_id, Some(EXPANDER_TYPOGRAPHY));
            let wide_idx = resolve_scroll_index(hits[0], false).unwrap();
            let narrow_idx = resolve_scroll_index(hits[0], true).unwrap();
            assert_eq!(narrow_idx, wide_idx + 1);
            assert_eq!(*shared_wide.get_or_insert(wide_idx), wide_idx);
            assert_eq!(*shared_narrow.get_or_insert(narrow_idx), narrow_idx);
        }
    }

    #[test]
    fn sanitize_system_font_families_trims_filters_dedups_and_sorts() {
        let cleaned = sanitize_system_font_families(vec![
            "  Segoe UI  ".into(),
            "".into(),
            "   ".into(),
            "@Microsoft YaHei".into(),
            " @SimSun ".into(),
            "arial".into(),
            "Arial".into(),
            "Cascadia Mono".into(),
            "segoe ui".into(),
            "Consolas".into(),
        ]);
        assert_eq!(
            cleaned,
            vec!["arial", "Cascadia Mono", "Consolas", "Segoe UI"]
        );
    }

    #[test]
    fn build_font_picker_options_pins_default_filters_tokens_and_prioritizes_mono() {
        let families = vec![
            "Arial".into(),
            "Cascadia Mono".into(),
            "Inter".into(),
            "JetBrains Mono".into(),
            "Noto Sans SC".into(),
            "Source Code Pro".into(),
        ];

        assert!(is_likely_monospace_family("Cascadia Mono"));
        assert!(is_likely_monospace_family("Source Code Pro"));
        assert!(!is_likely_monospace_family("Inter"));

        // Prefer mono keeps non-mono families after mono matches, with None pinned first.
        let mono_all = build_font_picker_options(&families, "", true);
        assert_eq!(
            mono_all,
            vec![
                FontPickerOption {
                    family: None,
                    is_likely_mono: false,
                },
                FontPickerOption {
                    family: Some("Cascadia Mono".into()),
                    is_likely_mono: true,
                },
                FontPickerOption {
                    family: Some("JetBrains Mono".into()),
                    is_likely_mono: true,
                },
                FontPickerOption {
                    family: Some("Source Code Pro".into()),
                    is_likely_mono: true,
                },
                FontPickerOption {
                    family: Some("Arial".into()),
                    is_likely_mono: false,
                },
                FontPickerOption {
                    family: Some("Inter".into()),
                    is_likely_mono: false,
                },
                FontPickerOption {
                    family: Some("Noto Sans SC".into()),
                    is_likely_mono: false,
                },
            ]
        );

        // Multi-token case-insensitive filtering still pins None at index 0.
        let filtered = build_font_picker_options(&families, "noto sc", false);
        assert_eq!(
            filtered,
            vec![
                FontPickerOption {
                    family: None,
                    is_likely_mono: false,
                },
                FontPickerOption {
                    family: Some("Noto Sans SC".into()),
                    is_likely_mono: false,
                },
            ]
        );

        // Non-matching query still keeps None pinned at index 0.
        let none_matched = build_font_picker_options(&families, "zzz-no-such-font", true);
        assert_eq!(
            none_matched,
            vec![FontPickerOption {
                family: None,
                is_likely_mono: false,
            }]
        );
    }

    #[test]
    fn narrow_window_wraps_typography_font_trigger_and_scale_pills() {
        // On a 640 px window (56 px rail), remaining label space is 452 px - control width.
        assert!(should_wrap_card_control(640.0, 56.0, 340.0));
        assert!(should_wrap_card_control(640.0, 56.0, 400.0));
        assert!(should_wrap_card_control(640.0, 56.0, 420.0));
        // On a 1280 px window (232 px rail), there is ample room inline.
        assert!(!should_wrap_card_control(1280.0, 232.0, 260.0));
        assert!(!should_wrap_card_control(1280.0, 232.0, 420.0));
    }

    #[test]
    fn clamp_preview_size_px_enforces_8_to_96_bounds() {
        assert_eq!(clamp_preview_size_px(0), 8);
        assert_eq!(clamp_preview_size_px(7), 8);
        assert_eq!(clamp_preview_size_px(28), 28);
        assert_eq!(clamp_preview_size_px(96), 96);
        assert_eq!(clamp_preview_size_px(250), 96);
    }

    #[test]
    fn preview_preset_kind_covers_five_distinct_values_and_mixed_avoids_stock_sentinel() {
        assert_eq!(PreviewPresetKind::ALL.len(), 5);
        assert_eq!(PreviewPresetKind::Auto.text(), "");
        assert_eq!(
            PreviewPresetKind::English.text(),
            font_core::raster::DEFAULT_LATIN_PREVIEW_TEXT
        );
        assert_eq!(
            PreviewPresetKind::Chinese.text(),
            font_core::raster::DEFAULT_CJK_PREVIEW_TEXT
        );
        let mixed = PreviewPresetKind::Mixed.text();
        assert!(!mixed.trim().is_empty());
        assert_ne!(mixed, crate::shell::STOCK_MIXED_PREVIEW_TEXT);
        let nums = PreviewPresetKind::NumbersSymbols.text();
        assert!(!nums.trim().is_empty());
        assert!(nums.contains("0123456789"));
        for preset in PreviewPresetKind::ALL {
            let zh = preset.label_for(font_core::model::LanguagePref::ZhCn);
            let en = preset.label_for(font_core::model::LanguagePref::En);
            assert!(!zh.trim().is_empty());
            assert!(!en.trim().is_empty());
            assert_ne!(zh, en);
        }
    }

    #[test]
    fn display_default_preview_text_maps_stock_sentinel_to_empty() {
        assert_eq!(
            display_default_preview_text(crate::shell::STOCK_MIXED_PREVIEW_TEXT),
            ""
        );
        assert_eq!(
            display_default_preview_text(&format!(
                "  {}  ",
                crate::shell::STOCK_MIXED_PREVIEW_TEXT
            )),
            ""
        );
        assert_eq!(
            display_default_preview_text("Custom Specimen"),
            "Custom Specimen"
        );
        assert_eq!(display_default_preview_text(""), "");
    }

    #[test]
    fn preview_sync_state_decouples_toolbar_edits_from_persisted_defaults() {
        let mut state = PreviewSyncState {
            persisted_text: "Saved".into(),
            persisted_size: 28,
            toolbar_text: "Saved".into(),
            toolbar_size: 28,
        };

        // Temporary toolbar edit must NOT mutate persisted defaults.
        state.edit_toolbar_temp("Session Only".into(), 120);
        assert_eq!(state.persisted_text, "Saved");
        assert_eq!(state.persisted_size, 28);
        assert_eq!(state.toolbar_text, "Session Only");
        assert_eq!(state.toolbar_size, 96);

        // Settings save / preset / size update BOTH persisted and toolbar.
        state.save_default_text("From Settings".into());
        assert_eq!(state.persisted_text, "From Settings");
        assert_eq!(state.toolbar_text, "From Settings");

        state.save_default_size(4);
        assert_eq!(state.persisted_size, 8);
        assert_eq!(state.toolbar_size, 8);

        state.apply_preset(PreviewPresetKind::Chinese);
        assert_eq!(
            state.persisted_text,
            font_core::raster::DEFAULT_CJK_PREVIEW_TEXT
        );
        assert_eq!(
            state.toolbar_text,
            font_core::raster::DEFAULT_CJK_PREVIEW_TEXT
        );

        // Adopting current toolbar copies temp toolbar state into persisted defaults.
        state.edit_toolbar_temp("Picked".into(), 42);
        state.adopt_toolbar_as_default();
        assert_eq!(state.persisted_text, "Picked");
        assert_eq!(state.persisted_size, 42);
        assert_eq!(state.toolbar_text, "Picked");
        assert_eq!(state.toolbar_size, 42);

        // Reset clears text and restores DEFAULT_PREVIEW_SIZE_PX on both sides.
        state.reset_defaults();
        assert_eq!(state.persisted_text, "");
        assert_eq!(state.toolbar_text, "");
        assert_eq!(
            state.persisted_size,
            font_core::model::DEFAULT_PREVIEW_SIZE_PX
        );
        assert_eq!(
            state.toolbar_size,
            font_core::model::DEFAULT_PREVIEW_SIZE_PX
        );
    }

    #[test]
    fn resolve_settings_escape_follows_strict_layered_precedence() {
        use super::{SettingsEscapeAction, resolve_settings_escape};
        assert_eq!(
            resolve_settings_escape(true, true, true),
            SettingsEscapeAction::CloseRepairConfirm
        );
        assert_eq!(
            resolve_settings_escape(false, true, true),
            SettingsEscapeAction::CloseFontPicker
        );
        assert_eq!(
            resolve_settings_escape(false, false, true),
            SettingsEscapeAction::ClearSearch
        );
        assert_eq!(
            resolve_settings_escape(false, false, false),
            SettingsEscapeAction::CloseSettings
        );
    }

    #[test]
    fn categories_consolidate_to_four_and_language_aliases_top_hit_in_system() {
        use font_core::model::LanguagePref;

        assert_eq!(
            SettingsCategory::ALL,
            [
                SettingsCategory::Appearance,
                SettingsCategory::Libraries,
                SettingsCategory::Agent,
                SettingsCategory::System,
            ]
        );
        assert_eq!(
            SettingsCategory::System.label_for(LanguagePref::ZhCn),
            "常规与系统"
        );
        assert_eq!(
            SettingsCategory::System.label_for(LanguagePref::En),
            "General & System"
        );
        for cat in SettingsCategory::ALL {
            assert!(!cat.label_for(LanguagePref::ZhCn).trim().is_empty());
            assert!(!cat.label_for(LanguagePref::En).trim().is_empty());
            assert!(!cat.description_for(LanguagePref::ZhCn).trim().is_empty());
            assert!(!cat.description_for(LanguagePref::En).trim().is_empty());
        }

        for query in ["语言", "language", "zh-CN", "en", "i18n", "locale"] {
            let hits = SettingsSearchIndex::search(query);
            assert!(!hits.is_empty(), "expected hits for `{query}`");
            assert_eq!(hits[0].id, "language-pref", "top hit for `{query}`");
            assert_eq!(hits[0].category, SettingsCategory::System);
            assert_eq!(super::resolve_scroll_index(hits[0], false), Some(2));
            assert_eq!(super::resolve_scroll_index(hits[0], true), Some(3));
        }

        let mut owner_by_scroll = std::collections::HashMap::new();
        for entry in SettingsSearchIndex::all_entries()
            .iter()
            .filter(|e| e.category == SettingsCategory::System)
        {
            let owner = entry.expander_id.unwrap_or(entry.id);
            let idx = super::resolve_scroll_index(entry, false).unwrap();
            if let Some(prev_owner) = owner_by_scroll.insert(idx, owner) {
                assert_eq!(
                    prev_owner, owner,
                    "scroll index {idx} collision in System between {prev_owner} and {owner}"
                );
            }
        }

        // Verify Agent MCP card was promoted into section 1 before Policy/Clients/Audit.
        let mcp_idx =
            super::resolve_scroll_index(SettingsSearchIndex::search("mcp")[0], false).unwrap();
        let policy_idx =
            super::resolve_scroll_index(SettingsSearchIndex::search("allow_l1_http")[0], false)
                .unwrap();
        let clients_idx =
            super::resolve_scroll_index(SettingsSearchIndex::search("clients")[0], false).unwrap();
        let audit_idx =
            super::resolve_scroll_index(SettingsSearchIndex::search("audit_log")[0], false)
                .unwrap();
        assert!(mcp_idx < policy_idx && policy_idx < clients_idx && clients_idx < audit_idx);
    }

    #[test]
    fn nav_rail_keyboard_state_machine_traverses_wraps_and_activates() {
        use super::{NavRailKeyOutcome, SettingsNavRailKeyState};

        let mut nav = SettingsNavRailKeyState::default();
        assert_eq!(nav.focused, SettingsCategory::Appearance);
        assert_eq!(
            nav.handle_key("up"),
            NavRailKeyOutcome::MovedFocus(SettingsCategory::System)
        );
        assert_eq!(
            nav.handle_key("down"),
            NavRailKeyOutcome::MovedFocus(SettingsCategory::Appearance)
        );
        assert_eq!(
            nav.handle_key("end"),
            NavRailKeyOutcome::MovedFocus(SettingsCategory::System)
        );
        assert_eq!(
            nav.handle_key("enter"),
            NavRailKeyOutcome::Activate(SettingsCategory::System)
        );
        assert_eq!(
            nav.handle_key("home"),
            NavRailKeyOutcome::MovedFocus(SettingsCategory::Appearance)
        );
        assert_eq!(
            nav.handle_key("space"),
            NavRailKeyOutcome::Activate(SettingsCategory::Appearance)
        );
        assert_eq!(nav.handle_key("tab"), NavRailKeyOutcome::Ignored);
        assert_eq!(nav.handle_key("escape"), NavRailKeyOutcome::Ignored);
        assert_eq!(nav.handle_key("a"), NavRailKeyOutcome::Ignored);
    }

    #[test]
    fn configured_agent_client_count_excludes_builtins_and_audit_only_callers() {
        use super::configured_agent_client_count;

        let mut policy = AgentPolicyConfig::default();
        let audit = vec![AuditEntry {
            id: 1,
            timestamp: "2026-01-01T00:00:00Z".into(),
            channel: "http_api".into(),
            client_name: Some("http:audit-only".into()),
            action: "activate_fonts".into(),
            target_summary: "Alpha".into(),
            safety_snapshot: None,
            success: true,
            error_code: None,
            error_message: None,
        }];
        assert_eq!(configured_agent_client_count(&policy), 0);
        assert!(merged_agent_clients(&policy, &audit).len() >= 5);

        policy
            .clients
            .insert("mcp:custom-a".into(), ClientPermission::default());
        policy
            .clients
            .insert("http:custom-b".into(), ClientPermission::default());
        assert_eq!(configured_agent_client_count(&policy), 2);
    }

    #[test]
    fn global_audit_total_stays_unfiltered_and_distinguishes_loading_zero_and_error() {
        use super::{GlobalAuditTotalState, fetch_audit_page_and_global_total};
        use font_core::activator::InMemoryFontActivator;
        use font_core::audit::AuditFilter;
        use font_core::model::AgentPolicyConfig;
        use font_core::paths::DataRoot;
        use wfm::{CallerContext, FontService, PageParams};

        assert_ne!(
            GlobalAuditTotalState::Loading,
            GlobalAuditTotalState::Ready(0)
        );
        assert_ne!(
            GlobalAuditTotalState::Ready(0),
            GlobalAuditTotalState::Failed("boom".into())
        );

        let dir = tempfile::tempdir().unwrap();
        let root = DataRoot::new(dir.path().to_owned(), true);
        let svc = FontService::open_with_activator(
            root,
            None,
            std::sync::Arc::new(InMemoryFontActivator::default()),
        )
        .unwrap();

        // Empty DB yields Ready(0), not Loading or Failed.
        let (empty_page, empty_global) = fetch_audit_page_and_global_total(
            &svc,
            &AuditFilter::default(),
            PageParams::new(Some(10), Some(0)),
        );
        assert_eq!(empty_page.unwrap().total, 0);
        assert_eq!(empty_global, GlobalAuditTotalState::Ready(0));

        // Seed 3 real audit entries via service policy changes / registry dry-run caller.
        let caller = CallerContext::gui();
        let _ = svc.repair_registry_for_caller(&caller, false);
        let p1 = AgentPolicyConfig {
            allow_l1_http: true,
            ..Default::default()
        };
        let _ = svc.set_agent_policy(p1.clone());
        let _ = svc.set_agent_policy(p1);
        let _ = svc.repair_registry_for_caller(&caller, false);

        let unfiltered = svc
            .list_audit_log(&AuditFilter::default(), PageParams::new(Some(20), Some(0)))
            .unwrap();
        let expected_total = unfiltered.total;
        assert!(
            expected_total >= 2,
            "expected seeded audit rows, got {expected_total}"
        );

        // Applying a non-matching action filter and offset > 0 changes page total to 0,
        // while the independent global total stays equal to expected_total.
        let filter = AuditFilter {
            action: Some("nonexistent_action_xyz".into()),
            client_name: None,
            channel: None,
            success: None,
        };
        let (filtered_page, global_state) =
            fetch_audit_page_and_global_total(&svc, &filter, PageParams::new(Some(1), Some(1)));
        assert_eq!(filtered_page.unwrap().total, 0);
        assert_eq!(global_state, GlobalAuditTotalState::Ready(expected_total));
    }

    #[test]
    fn registry_repair_attempt_clears_stale_success_after_failure() {
        use super::RegistryRepairAttemptState;
        use font_core::activator::RepairRegistryReport;

        let mut attempt = RegistryRepairAttemptState::default();
        assert!(matches!(attempt, RegistryRepairAttemptState::Idle));
        assert!(attempt.latest_report().is_none());

        attempt.begin_dry_run();
        assert!(matches!(
            attempt,
            RegistryRepairAttemptState::Running { dry_run: true }
        ));
        assert!(attempt.latest_report().is_none());

        attempt.finish_ok(RepairRegistryReport {
            dry_run: true,
            backup_path: None,
            actions: Vec::new(),
            applied_count: 0,
        });
        assert!(attempt.latest_report().is_some());

        attempt.begin_apply();
        assert!(matches!(
            attempt,
            RegistryRepairAttemptState::Running { dry_run: false }
        ));
        assert!(attempt.latest_report().is_none());

        attempt.finish_err(false, "access denied".into());
        assert!(matches!(
            attempt,
            RegistryRepairAttemptState::Failed { dry_run: false, .. }
        ));
        assert!(
            attempt.latest_report().is_none(),
            "stale prior success report must never remain visible after a failed attempt"
        );
    }

    #[test]
    fn libraries_telemetry_summary_maps_active_families_distinct_from_faces() {
        use super::LibrariesTelemetrySummary;
        use font_core::model::StatusSummary;

        let status = StatusSummary {
            total_files: 12,
            total_faces: 48,
            total_families: 20,
            active_families: 7,
            inactive_families: 13,
            system_families: 5,
            favorite_families: 2,
            trash_count: 1,
            ..StatusSummary::default()
        };
        let summary = LibrariesTelemetrySummary::from_status(&status, "Studio Library", 3, true);
        assert_eq!(summary.active_library_name, "Studio Library");
        assert_eq!(summary.library_count, 3);
        assert_eq!(summary.total_families, 20);
        assert_eq!(summary.total_faces, 48);
        assert_eq!(summary.active_families, 7);
        assert!(summary.is_portable);
    }

    #[test]
    fn search_index_finds_default_preview_entries_sharing_same_owning_card_target() {
        use super::resolve_scroll_index;

        let mut shared_wide = None;
        let mut shared_narrow = None;
        for (query, expected_id) in [
            ("preview_text", "appearance-preview-text"),
            ("preview_size", "appearance-preview-size"),
            ("默认预览", "appearance-default-preview"),
            ("Default Preview", "appearance-default-preview"),
            ("adopt_toolbar", "appearance-preview-sync"),
        ] {
            let hits = SettingsSearchIndex::search(query);
            assert!(
                !hits.is_empty(),
                "expected hits for default preview query `{query}`"
            );
            assert_eq!(
                hits[0].id,
                expected_id,
                "expected top hit `{expected_id}` for `{query}`, got {:?}",
                hits.iter().map(|e| e.id).collect::<Vec<_>>()
            );
            assert_eq!(hits[0].category, SettingsCategory::Appearance);
            assert_eq!(hits[0].expander_id, Some(EXPANDER_DEFAULT_PREVIEW));
            let wide_idx = resolve_scroll_index(hits[0], false).unwrap();
            let narrow_idx = resolve_scroll_index(hits[0], true).unwrap();
            assert_eq!(narrow_idx, wide_idx + 1);
            assert_eq!(*shared_wide.get_or_insert(wide_idx), wide_idx);
            assert_eq!(*shared_narrow.get_or_insert(narrow_idx), narrow_idx);
        }
    }
}
