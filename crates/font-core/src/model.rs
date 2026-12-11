//! Domain types for Windows Font Manager.
//!
//! All names follow `GLOSSARY.md` (Face, Family, Source, Library, Activate,
//! Session activation, Collection, Snapshot, Trash, License verdict).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Where a **Face** was discovered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// `%SystemRoot%\Fonts`: owned by Windows, never deactivated by us.
    System,
    /// `%LOCALAPPDATA%\Microsoft\Windows\Fonts`: per-user installed fonts.
    User,
    /// A **Library** folder managed by this app.
    Library,
}

impl Source {
    /// Whether the app may activate or deactivate faces from this source.
    pub fn is_toggleable(self) -> bool {
        !matches!(self, Source::System)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Source::System => "system",
            Source::User => "user",
            Source::Library => "library",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "system" => Some(Source::System),
            "user" => Some(Source::User),
            "library" => Some(Source::Library),
            _ => None,
        }
    }
}

/// Supported **Font file** container formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FontFormat {
    Ttf,
    Otf,
    Ttc,
    Otc,
    Woff,
}

impl FontFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            FontFormat::Ttf => "ttf",
            FontFormat::Otf => "otf",
            FontFormat::Ttc => "ttc",
            FontFormat::Otc => "otc",
            FontFormat::Woff => "woff",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            FontFormat::Ttf => "TTF",
            FontFormat::Otf => "OTF",
            FontFormat::Ttc => "TTC",
            FontFormat::Otc => "OTC",
            FontFormat::Woff => "WOFF",
        }
    }

    pub fn from_extension(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        Self::parse(&ext)
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "ttf" => Some(FontFormat::Ttf),
            "otf" => Some(FontFormat::Otf),
            "ttc" => Some(FontFormat::Ttc),
            "otc" => Some(FontFormat::Otc),
            "woff" => Some(FontFormat::Woff),
            _ => None,
        }
    }
}

/// Stable identity of a **Face**: the font file plus the face index inside it
/// (non-zero only for TrueType/OpenType collections).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FaceId {
    pub path: PathBuf,
    pub index: u32,
}

/// Usage classification of a **Family** (`GLOSSARY.md`: License verdict).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LicenseVerdict {
    FreeCommercial,
    FreePersonal,
    Paid,
    #[default]
    Unknown,
}

impl LicenseVerdict {
    pub fn as_str(self) -> &'static str {
        match self {
            LicenseVerdict::FreeCommercial => "free_commercial",
            LicenseVerdict::FreePersonal => "free_personal",
            LicenseVerdict::Paid => "paid",
            LicenseVerdict::Unknown => "unknown",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "free_commercial" => LicenseVerdict::FreeCommercial,
            "free_personal" => LicenseVerdict::FreePersonal,
            "paid" => LicenseVerdict::Paid,
            _ => LicenseVerdict::Unknown,
        }
    }
}

/// Provenance of a **License verdict**.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LicenseSource {
    #[default]
    Auto,
    Manual,
}

impl LicenseSource {
    pub fn as_str(self) -> &'static str {
        match self {
            LicenseSource::Auto => "auto",
            LicenseSource::Manual => "manual",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "manual" => LicenseSource::Manual,
            _ => LicenseSource::Auto,
        }
    }
}

/// Semantic colour token key for user **Tags** (UI resolves these via theme tokens).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TagColorKey {
    #[default]
    Blue,
    Green,
    Amber,
    Red,
    Purple,
    Gray,
}

impl TagColorKey {
    pub fn as_str(self) -> &'static str {
        match self {
            TagColorKey::Blue => "blue",
            TagColorKey::Green => "green",
            TagColorKey::Amber => "amber",
            TagColorKey::Red => "red",
            TagColorKey::Purple => "purple",
            TagColorKey::Gray => "gray",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "blue" => TagColorKey::Blue,
            "green" => TagColorKey::Green,
            "amber" => TagColorKey::Amber,
            "red" => TagColorKey::Red,
            "purple" => TagColorKey::Purple,
            _ => TagColorKey::Gray,
        }
    }
}

/// Full parsed + indexed record for one **Face** inside a **Font file**.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Face {
    pub id: FaceId,
    pub source: Source,
    pub format: FontFormat,
    pub family: String,
    pub localized_family: Option<String>,
    pub style: String,
    pub postscript_name: Option<String>,
    pub active: bool,
    pub session_only: bool,
    pub is_variable: bool,
    pub weight_class: u16,
    pub is_italic: bool,
    pub glyph_count: u32,
    pub char_count: u32,
    pub cjk_count: u32,
    pub scripts: Vec<String>,
    pub opentype_features: Vec<String>,
    pub copyright: Option<String>,
    pub license_text: Option<String>,
    pub license_url: Option<String>,
    pub version: Option<String>,
    pub designer: Option<String>,
    pub manufacturer: Option<String>,
    pub file_size: u64,
    pub file_hash: Option<String>,
    /// Sorted, merged inclusive Unicode codepoint ranges covered by this face's `cmap`.
    pub cmap_ranges: Vec<(u32, u32)>,
}

/// Compact projection of a **Face** returned by paginated listings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FaceSlim {
    pub id: FaceId,
    pub source: Source,
    pub format: FontFormat,
    pub family: String,
    pub localized_family: Option<String>,
    pub style: String,
    pub postscript_name: Option<String>,
    pub active: bool,
    pub session_only: bool,
    pub is_variable: bool,
    pub weight_class: u16,
    pub is_italic: bool,
    pub glyph_count: u32,
    pub char_count: u32,
    pub cjk_count: u32,
    pub scripts: Vec<String>,
}

/// Aggregated summary for one **Family** across all its discovered **Faces**.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FamilySummary {
    pub family: String,
    pub localized_family: Option<String>,
    pub face_count: usize,
    pub active_face_count: usize,
    pub sources: Vec<Source>,
    pub formats: Vec<FontFormat>,
    pub has_variable: bool,
    pub favorite: bool,
    pub rating: u8,
    pub license_verdict: LicenseVerdict,
    pub license_source: LicenseSource,
    pub tags: Vec<String>,
    pub sample_face_id: FaceId,
}

impl FamilySummary {
    pub fn is_system(&self) -> bool {
        self.sources.contains(&Source::System)
    }

    pub fn is_active(&self) -> bool {
        self.active_face_count > 0
    }
}

/// Configured **Library** directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryConfig {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
    pub active: bool,
}

/// Theme mode preference persisted in `config.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeModePref {
    #[default]
    System,
    Light,
    Dark,
    #[serde(alias = "black")]
    Oled,
}

impl ThemeModePref {
    pub const ALL: [Self; 4] = [Self::System, Self::Light, Self::Dark, Self::Oled];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
            Self::Oled => "oled",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "light" => Self::Light,
            "dark" => Self::Dark,
            "oled" | "black" => Self::Oled,
            _ => Self::System,
        }
    }
}

/// Backdrop material preference persisted in `config.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackdropPref {
    #[default]
    Mica,
    #[serde(alias = "mica-alt")]
    MicaAlt,
    #[serde(alias = "opaque")]
    Solid,
}

impl BackdropPref {
    pub const ALL: [Self; 3] = [Self::Mica, Self::MicaAlt, Self::Solid];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mica => "mica",
            Self::MicaAlt => "mica_alt",
            Self::Solid => "solid",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "mica_alt" | "mica-alt" => Self::MicaAlt,
            "solid" | "opaque" => Self::Solid,
            _ => Self::Mica,
        }
    }
}

/// Curated `style:native-glass` Colourway Dial accent presets persisted in `config.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AccentPreset {
    #[default]
    #[serde(alias = "fluent_blue")]
    FluentBlue,
    Terracotta,
    Emerald,
    Violet,
    Rose,
    Graphite,
}

impl AccentPreset {
    pub const ALL: [Self; 6] = [
        Self::FluentBlue,
        Self::Terracotta,
        Self::Emerald,
        Self::Violet,
        Self::Rose,
        Self::Graphite,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::FluentBlue => "fluent-blue",
            Self::Terracotta => "terracotta",
            Self::Emerald => "emerald",
            Self::Violet => "violet",
            Self::Rose => "rose",
            Self::Graphite => "graphite",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "terracotta" => Self::Terracotta,
            "emerald" => Self::Emerald,
            "violet" => Self::Violet,
            "rose" => Self::Rose,
            "graphite" => Self::Graphite,
            _ => Self::FluentBlue,
        }
    }
}

/// UI appearance and preview preferences persisted in `config.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceConfig {
    pub theme: ThemeModePref,
    #[serde(alias = "material")]
    pub backdrop: BackdropPref,
    pub accent_preset: AccentPreset,
    pub reduce_transparency: bool,
    pub preview_text: String,
    pub preview_size: u32,
}

impl Default for AppearanceConfig {
    fn default() -> Self {
        Self {
            theme: ThemeModePref::System,
            backdrop: BackdropPref::Mica,
            accent_preset: AccentPreset::FluentBlue,
            reduce_transparency: false,
            preview_text: "Sphinx of black quartz, judge my vow. 永和九年，岁在癸丑。".into(),
            preview_size: 28,
        }
    }
}

/// Per-client permission overrides for named Agent callers (e.g. `"mcp:claude"`, `"mcp:cursor"`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClientPermission {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_l1: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_l2: Option<bool>,
}

/// Permission tier defaults for **Agent clients** (`ADR-0004`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentPolicyConfig {
    pub allow_reversible_mutations: bool,
    pub allow_destructive_mutations: bool,
    pub allow_l1_http: bool,
    pub allow_l2: bool,
    pub clients: BTreeMap<String, ClientPermission>,
    pub auto_safety_snapshot: bool,
}

impl Default for AgentPolicyConfig {
    fn default() -> Self {
        Self {
            allow_reversible_mutations: true,
            allow_destructive_mutations: false,
            allow_l1_http: false,
            allow_l2: false,
            clients: BTreeMap::new(),
            auto_safety_snapshot: true,
        }
    }
}

/// Local loopback HTTP API configuration (disabled by default).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HttpApiConfig {
    pub enabled: bool,
    pub bind_addr: String,
    pub port: u16,
    pub token: Option<String>,
}

impl Default for HttpApiConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            bind_addr: "127.0.0.1".into(),
            port: 18423,
            token: None,
        }
    }
}

/// UI language preference persisted in `config.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum LanguagePref {
    #[default]
    #[serde(rename = "zh-CN", alias = "zh_cn", alias = "zh")]
    ZhCn,
    #[serde(rename = "en", alias = "en-US", alias = "en_us")]
    En,
}

impl LanguagePref {
    pub const ALL: [Self; 2] = [Self::ZhCn, Self::En];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ZhCn => "zh-CN",
            Self::En => "en",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "en" | "en-us" | "en_us" => Self::En,
            _ => Self::ZhCn,
        }
    }
}

/// Scanning scope and desktop integration toggles persisted in `config.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SystemConfig {
    pub scan_system_fonts: bool,
    pub scan_user_fonts: bool,
    pub single_instance: bool,
    pub close_to_tray: bool,
    pub autostart: bool,
}

impl Default for SystemConfig {
    fn default() -> Self {
        Self {
            scan_system_fonts: true,
            scan_user_fonts: true,
            single_instance: true,
            close_to_tray: false,
            autostart: false,
        }
    }
}

/// Root human-readable configuration persisted in `config.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    pub schema_version: u32,
    pub libraries: Vec<LibraryConfig>,
    #[serde(default)]
    pub active_library_id: Option<String>,
    pub appearance: AppearanceConfig,
    #[serde(default)]
    pub language: LanguagePref,
    pub agent_policy: AgentPolicyConfig,
    pub http_api: HttpApiConfig,
    #[serde(default)]
    pub system: SystemConfig,
}

impl Config {
    pub const CURRENT_SCHEMA_VERSION: u32 = 1;

    pub fn default_for_library_dir(library_dir: PathBuf) -> Self {
        Self {
            schema_version: Self::CURRENT_SCHEMA_VERSION,
            libraries: vec![LibraryConfig {
                id: "default".into(),
                name: "Default Library".into(),
                path: library_dir,
                active: true,
            }],
            active_library_id: Some("default".into()),
            appearance: AppearanceConfig::default(),
            language: LanguagePref::default(),
            agent_policy: AgentPolicyConfig::default(),
            http_api: HttpApiConfig::default(),
            system: SystemConfig::default(),
        }
    }

    /// Return the currently active **Library**, falling back to the first `active == true`
    /// entry or the first configured library for backward compatibility with older configs.
    pub fn active_library(&self) -> Option<&LibraryConfig> {
        if let Some(ref active_id) = self.active_library_id
            && let Some(found) = self.libraries.iter().find(|lib| lib.id == *active_id)
        {
            return Some(found);
        }
        self.libraries
            .iter()
            .find(|lib| lib.active)
            .or_else(|| self.libraries.first())
    }

    /// Return the ID of the currently active **Library**, if any.
    pub fn active_library_id(&self) -> Option<&str> {
        self.active_library().map(|lib| lib.id.as_str())
    }
}

/// Non-fatal diagnostic recorded when a single font file cannot be read or parsed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanError {
    pub path: PathBuf,
    pub reason: String,
}

/// Summary returned after an incremental directory scan.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ScanReport {
    pub total_files: usize,
    pub parsed_files: usize,
    pub cached_files: usize,
    pub removed_files: usize,
    pub total_faces: usize,
    pub total_families: usize,
    pub errors: Vec<ScanError>,
    pub duration_ms: u64,
}

/// Snapshot of workspace status and sidebar counts.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct StatusSummary {
    pub data_root: PathBuf,
    pub portable: bool,
    pub db_path: PathBuf,
    pub total_files: usize,
    pub total_faces: usize,
    pub total_families: usize,
    pub active_families: usize,
    pub inactive_families: usize,
    pub system_families: usize,
    pub favorite_families: usize,
    pub trash_count: usize,
}

/// Paginated response envelope shared across CLI, MCP, HTTP API, and GUI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub total: usize,
    pub limit: usize,
    pub offset: usize,
    pub has_more: bool,
    pub next_offset: Option<usize>,
    pub slim: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl<T> Page<T> {
    pub fn new(items: Vec<T>, total: usize, limit: usize, offset: usize, slim: bool) -> Self {
        let next = offset.saturating_add(items.len());
        let has_more = next < total;
        let next_offset = if has_more { Some(next) } else { None };
        Self {
            items,
            total,
            limit,
            offset,
            has_more,
            next_offset,
            slim,
            note: None,
        }
    }

    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.note = Some(note.into());
        self
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AccentPreset, AppearanceConfig, BackdropPref, Config, LanguagePref, SystemConfig,
        ThemeModePref,
    };
    use crate::paths::DataRoot;
    use tempfile::TempDir;

    #[test]
    fn appearance_config_round_trips_through_config_json() {
        let tmp = TempDir::new().unwrap();
        let root = DataRoot::new(tmp.path().join("data"), true);
        let mut cfg = root.ensure_initialized().unwrap();
        assert_eq!(cfg.appearance, AppearanceConfig::default());

        cfg.appearance.theme = ThemeModePref::Oled;
        cfg.appearance.backdrop = BackdropPref::MicaAlt;
        cfg.appearance.accent_preset = AccentPreset::Terracotta;
        cfg.appearance.reduce_transparency = true;
        cfg.appearance.preview_size = 36;
        root.save_config(&cfg).unwrap();

        let reloaded = root.load_config().unwrap();
        assert_eq!(reloaded.appearance, cfg.appearance);

        for preset in AccentPreset::ALL {
            assert_eq!(AccentPreset::parse(preset.as_str()), preset);
        }
        for mode in ThemeModePref::ALL {
            assert_eq!(ThemeModePref::parse(mode.as_str()), mode);
        }
        for backdrop in BackdropPref::ALL {
            assert_eq!(BackdropPref::parse(backdrop.as_str()), backdrop);
        }
    }

    #[test]
    fn appearance_config_deserializes_legacy_material_and_black_aliases() {
        let legacy = r#"{
            "theme": "black",
            "material": "mica-alt",
            "reduce_transparency": false
        }"#;
        let parsed: AppearanceConfig = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed.theme, ThemeModePref::Oled);
        assert_eq!(parsed.backdrop, BackdropPref::MicaAlt);
        assert_eq!(parsed.accent_preset, AccentPreset::FluentBlue);
        assert_eq!(parsed.preview_size, 28);

        let full_cfg = Config::default_for_library_dir(std::path::PathBuf::from("Library"));
        let json = serde_json::to_string(&full_cfg).unwrap();
        let decoded: Config = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, full_cfg);
    }

    #[test]
    fn language_and_system_config_round_trip_and_default_cleanly() {
        for lang in LanguagePref::ALL {
            assert_eq!(LanguagePref::parse(lang.as_str()), lang);
        }
        let legacy_system = r#"{"scan_system_fonts": false, "scan_user_fonts": true}"#;
        let parsed: SystemConfig = serde_json::from_str(legacy_system).unwrap();
        assert!(!parsed.scan_system_fonts);
        assert!(parsed.scan_user_fonts);
        assert!(parsed.single_instance);
        assert!(!parsed.close_to_tray);
        assert!(!parsed.autostart);
    }
}
