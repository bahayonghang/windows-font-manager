//! Activation boundary between the domain service and OS-specific font plumbing.
//!
//! Concrete Win32 activation (`AddFontResourceW`, HKCU `Fonts`, `WM_FONTCHANGE`)
//! lives exclusively in `crates/win-fonts` (`ADR-0003` / `ADR-0005`).
//!
//! Pure-Rust HKCU naming, collision suffixing, orphan `(2)`/`(3)` compaction,
//! system-font protection, and registry repair planning live here so they are
//! shared between [`InMemoryFontActivator`] and `win-fonts` and 100% unit-testable
//! without touching Win32.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use rusqlite::params;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::db::{DbError, StateDb};
use crate::model::{FaceId, FontFormat, Source};
use crate::paths::normalize_path_key;

/// Registry key (under `HKEY_CURRENT_USER`) that lists per-user fonts.
pub const HKCU_FONTS_REGISTRY_PATH: &str =
    r"HKCU\Software\Microsoft\Windows NT\CurrentVersion\Fonts";

/// Whether an activation survives restarts or is reverted on app exit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivationMode {
    /// Persistent activation across reboots (`Activate`).
    Persistent,
    /// Temporary activation reverted on exit (`Session activation`).
    Session,
}

impl ActivationMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ActivationMode::Persistent => "persistent",
            ActivationMode::Session => "session",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "session" => ActivationMode::Session,
            _ => ActivationMode::Persistent,
        }
    }
}

#[derive(Debug, Error)]
pub enum ActivatorError {
    #[error("system fonts are read-only and cannot be activated or deactivated")]
    SystemFontProtected,
    #[error("invalid activation target: {0}")]
    InvalidTarget(String),
    #[error("I/O error during activation: {0}")]
    Io(String),
    #[error("font activation failed: {0}")]
    Failed(String),
}

/// One resolved **Face** target passed into activation or deactivation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivationTarget {
    pub face_id: FaceId,
    pub family: String,
    pub style: String,
    pub format: FontFormat,
    pub source: Source,
}

/// Outcome of a persistent or session activation batch.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ActivationResult {
    pub changed: bool,
    pub activated: Vec<FaceId>,
    pub already_active: Vec<FaceId>,
    pub skipped_system: Vec<FaceId>,
    pub errors: Vec<String>,
}

/// Outcome of a persistent or session deactivation batch.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DeactivationResult {
    pub changed: bool,
    pub deactivated: Vec<FaceId>,
    pub already_inactive: Vec<FaceId>,
    pub skipped_system: Vec<FaceId>,
    pub compacted_entries: Vec<String>,
    pub errors: Vec<String>,
}

/// One `REG_SZ` value under `HKCU\Software\Microsoft\Windows NT\CurrentVersion\Fonts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryValue {
    pub name: String,
    pub path: String,
}

/// Category of one planned HKCU font registry repair operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepairActionKind {
    RemoveDuplicate,
    CompactOrphanNumber,
    RemoveBrokenTarget,
}

/// One planned or executed repair action on an HKCU font registry entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepairPlanItem {
    pub kind: RepairActionKind,
    pub value_name: String,
    pub new_value_name: Option<String>,
    pub target_path: String,
    pub reason: String,
}

/// Summary of an HKCU font registry inspection or repair run.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RepairRegistryReport {
    pub dry_run: bool,
    pub actions: Vec<RepairPlanItem>,
    pub backup_path: Option<PathBuf>,
    pub applied_count: usize,
}

/// Platform-agnostic font activation seam implemented by `win-fonts` and fakes.
pub trait FontActivator: Send + Sync {
    /// Activate targets persistently (`AddFontResourceW` + HKCU `REG_SZ` + single `WM_FONTCHANGE`).
    fn activate_persistent(
        &self,
        targets: &[ActivationTarget],
    ) -> Result<ActivationResult, ActivatorError>;

    /// Deactivate targets persistently (delete HKCU value(s), compact orphan `(2)`/`(3)`,
    /// loop `RemoveFontResourceW` until 0, single `WM_FONTCHANGE`).
    fn deactivate_persistent(
        &self,
        targets: &[ActivationTarget],
    ) -> Result<DeactivationResult, ActivatorError>;

    /// Activate targets for the current session only (`AddFontResourceW`, zero HKCU writes).
    fn activate_session(
        &self,
        targets: &[ActivationTarget],
    ) -> Result<ActivationResult, ActivatorError>;

    /// Deactivate session-activated targets (`RemoveFontResourceW` until 0, zero HKCU writes).
    fn deactivate_session(
        &self,
        targets: &[ActivationTarget],
    ) -> Result<DeactivationResult, ActivatorError>;

    /// Unload all session-activated fonts tracked by this activator and return how many were unloaded.
    fn cleanup_session_activations(&self) -> Result<usize, ActivatorError>;

    /// Re-load persistent non-system HKCU font files into the current GDI session and return them.
    fn reconcile_startup(&self) -> Result<Vec<PathBuf>, ActivatorError>;

    /// Inspect (and, when `dry_run == false`, back up and repair) HKCU font registry anomalies.
    fn repair_registry(
        &self,
        dry_run: bool,
        backups_dir: &Path,
    ) -> Result<RepairRegistryReport, ActivatorError>;

    /// Return currently active persistent non-system font paths from HKCU.
    fn list_active_persistent_paths(&self) -> Result<Vec<PathBuf>, ActivatorError>;

    /// Return currently active session-only font paths.
    fn list_session_active_paths(&self) -> Result<Vec<PathBuf>, ActivatorError>;

    /// Convenience single-face activation helper delegating to batch methods.
    fn activate(&self, face: &FaceId, mode: ActivationMode) -> Result<(), ActivatorError> {
        let target = target_from_face_id(face);
        let res = match mode {
            ActivationMode::Persistent => self.activate_persistent(&[target])?,
            ActivationMode::Session => self.activate_session(&[target])?,
        };
        if !res.skipped_system.is_empty() {
            return Err(ActivatorError::SystemFontProtected);
        }
        if let Some(err) = res.errors.into_iter().next() {
            return Err(ActivatorError::Failed(err));
        }
        Ok(())
    }

    /// Convenience single-face deactivation helper delegating to persistent/session batch methods.
    fn deactivate(&self, face: &FaceId) -> Result<(), ActivatorError> {
        let target = target_from_face_id(face);
        let res = self.deactivate_persistent(std::slice::from_ref(&target))?;
        if !res.skipped_system.is_empty() {
            return Err(ActivatorError::SystemFontProtected);
        }
        if !res.deactivated.is_empty() {
            return Ok(());
        }
        let sres = self.deactivate_session(&[target])?;
        if !sres.skipped_system.is_empty() {
            return Err(ActivatorError::SystemFontProtected);
        }
        if let Some(err) = sres.errors.into_iter().next() {
            return Err(ActivatorError::Failed(err));
        }
        Ok(())
    }

    /// Returns normalized path keys for currently active non-system font files (persistent + session).
    fn active_face_keys(&self) -> Result<HashSet<String>, ActivatorError> {
        let mut keys = HashSet::new();
        for p in self.list_active_persistent_paths()? {
            keys.insert(normalize_path_key(&p));
        }
        for p in self.list_session_active_paths()? {
            keys.insert(normalize_path_key(&p));
        }
        Ok(keys)
    }
}

fn target_from_face_id(face: &FaceId) -> ActivationTarget {
    let format = FontFormat::from_extension(&face.path).unwrap_or(FontFormat::Ttf);
    let family = face
        .path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Font")
        .to_owned();
    let source = if is_system_font_path(&face.path) {
        Source::System
    } else {
        Source::Library
    };
    ActivationTarget {
        face_id: face.clone(),
        family,
        style: "Regular".into(),
        format,
        source,
    }
}

// ---------------------------------------------------------------------------
// Pure-Rust OS directory protection helpers
// ---------------------------------------------------------------------------

/// Return `%SystemRoot%\Fonts` (or `%WINDIR%\Fonts`) on Windows.
pub fn system_fonts_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        let root = std::env::var_os("SystemRoot")
            .or_else(|| std::env::var_os("WINDIR"))
            .map(PathBuf::from)?;
        Some(root.join("Fonts"))
    } else {
        None
    }
}

/// Return `%LOCALAPPDATA%\Microsoft\Windows\Fonts` on Windows.
pub fn user_fonts_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
        Some(local.join("Microsoft").join("Windows").join("Fonts"))
    } else {
        None
    }
}

fn is_normalized_key_under(p: &str, d: &str) -> bool {
    let d_trimmed = d.trim_end_matches('/');
    if d_trimmed.is_empty() {
        return false;
    }
    p == d_trimmed
        || p.strip_prefix(d_trimmed)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Return true if `path` is equal to or nested inside `dir` (respecting directory boundaries).
///
/// Handles lexical `.`/`..` traversal, relative paths (resolved against `current_dir`),
/// and symlinks/junctions when both paths exist on disk.
pub fn is_path_under_dir(path: &Path, dir: &Path) -> bool {
    let d_norm = normalize_path_key(dir);
    let p_norm = normalize_path_key(path);
    if is_normalized_key_under(&p_norm, &d_norm) {
        return true;
    }
    if path.is_relative()
        && let Ok(cwd) = std::env::current_dir()
    {
        let abs = cwd.join(path);
        if is_normalized_key_under(&normalize_path_key(&abs), &d_norm) {
            return true;
        }
    }
    if let (Ok(canon_p), Ok(canon_d)) = (std::fs::canonicalize(path), std::fs::canonicalize(dir))
        && is_normalized_key_under(&normalize_path_key(&canon_p), &normalize_path_key(&canon_d))
    {
        return true;
    }
    false
}

/// Return true if `path` resides under `%SystemRoot%\Fonts`.
pub fn is_system_font_path(path: &Path) -> bool {
    is_system_font_path_with(path, system_fonts_dir().as_deref())
}

/// Deterministic helper checking whether `path` resides under an explicit `system_dir`.
pub fn is_system_font_path_with(path: &Path, system_dir: Option<&Path>) -> bool {
    system_dir.is_some_and(|dir| is_path_under_dir(path, dir))
}

/// Return true if `path` resides under either `%SystemRoot%\Fonts` or `%LOCALAPPDATA%\Microsoft\Windows\Fonts`.
pub fn is_windows_managed_font_path(path: &Path) -> bool {
    is_windows_managed_font_path_with(
        path,
        system_fonts_dir().as_deref(),
        user_fonts_dir().as_deref(),
    )
}

/// Deterministic helper checking whether `path` resides under `system_dir` or `user_dir`.
pub fn is_windows_managed_font_path_with(
    path: &Path,
    system_dir: Option<&Path>,
    user_dir: Option<&Path>,
) -> bool {
    system_dir.is_some_and(|dir| is_path_under_dir(path, dir))
        || user_dir.is_some_and(|dir| is_path_under_dir(path, dir))
}

/// Return true if a raw registry path string contains a path separator (`\` or `/`).
/// Bare filenames (e.g. `"arial.ttf"`) are resolved by Windows inside its system/user font folders.
pub fn has_path_separator(raw_path: &str) -> bool {
    raw_path.contains('\\') || raw_path.contains('/')
}

/// Hard invariant: System fonts (`Source::System` or `%SystemRoot%\Fonts`) are NEVER mutated.
pub fn is_protected_target(target: &ActivationTarget) -> bool {
    is_protected_target_with(target, system_fonts_dir().as_deref())
}

/// Deterministic helper for checking system-font protection with an explicit `system_dir`.
pub fn is_protected_target_with(target: &ActivationTarget, system_dir: Option<&Path>) -> bool {
    target.source == Source::System || is_system_font_path_with(&target.face_id.path, system_dir)
}

// ---------------------------------------------------------------------------
// Pure-Rust HKCU naming, collision suffixing, compaction, and repair planning
// ---------------------------------------------------------------------------

/// Return the standard Windows registry format suffix for a font container format.
pub fn format_registry_suffix(format: FontFormat) -> &'static str {
    match format {
        FontFormat::Otf | FontFormat::Otc => "(OpenType)",
        FontFormat::Ttf | FontFormat::Ttc | FontFormat::Woff => "(TrueType)",
    }
}

/// Build the canonical unnumbered HKCU value name for a **Face**:
/// `"<FaceName> (TrueType)"` or `"<FaceName> (OpenType)"`.
pub fn registry_base_name(family: &str, style: &str, format: FontFormat) -> String {
    let family = family.trim();
    let style = style.trim();
    let face_name = if style.is_empty() || style.eq_ignore_ascii_case("Regular") {
        family.to_owned()
    } else {
        format!("{family} {style}")
    };
    format!("{face_name} {}", format_registry_suffix(format))
}

/// Parsed structure of a Windows `Fonts` registry value name.
///
/// Recognizes both `"Family (2) (TrueType)"` and `"Family (TrueType) (2)"` as well as
/// unnumbered `"Family (TrueType)"` and plain `"Family (2)"`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedRegistryName {
    pub base_name: String,
    pub number: Option<u32>,
    pub format_suffix: Option<String>,
}

fn split_known_format_suffix(s: &str) -> Option<(&str, &str)> {
    for suffix in [" (TrueType)", " (OpenType)"] {
        if s.len() > suffix.len() {
            let split_at = s.len() - suffix.len();
            if s.is_char_boundary(split_at) && s[split_at..].eq_ignore_ascii_case(suffix) {
                return Some((s[..split_at].trim_end(), s[split_at..].trim_start()));
            }
        }
    }
    None
}

fn split_trailing_number_paren(s: &str) -> Option<(&str, u32)> {
    let trimmed = s.trim_end();
    if !trimmed.ends_with(')') {
        return None;
    }
    let open = trimmed.rfind(" (")?;
    let digits = &trimmed[open + 2..trimmed.len() - 1];
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let num: u32 = digits.parse().ok()?;
    if num < 2 {
        return None;
    }
    Some((trimmed[..open].trim_end(), num))
}

/// Parse an HKCU `Fonts` registry value name into its unnumbered base name and optional `(n)` suffix.
pub fn parse_registry_name(name: &str) -> ParsedRegistryName {
    let trimmed = name.trim();
    // Form 1: "<Stem> (TrueType)" or "<Stem> (2) (TrueType)"
    if let Some((head, fmt_suffix)) = split_known_format_suffix(trimmed) {
        if let Some((stem, num)) = split_trailing_number_paren(head) {
            return ParsedRegistryName {
                base_name: format!("{stem} {fmt_suffix}"),
                number: Some(num),
                format_suffix: Some(fmt_suffix.to_owned()),
            };
        }
        return ParsedRegistryName {
            base_name: format!("{head} {fmt_suffix}"),
            number: None,
            format_suffix: Some(fmt_suffix.to_owned()),
        };
    }

    // Form 2: "<Stem> (TrueType) (2)" or "<Stem> (2)"
    if let Some((head, num)) = split_trailing_number_paren(trimmed) {
        if let Some((stem, fmt_suffix)) = split_known_format_suffix(head) {
            return ParsedRegistryName {
                base_name: format!("{stem} {fmt_suffix}"),
                number: Some(num),
                format_suffix: Some(fmt_suffix.to_owned()),
            };
        }
        return ParsedRegistryName {
            base_name: head.to_owned(),
            number: Some(num),
            format_suffix: None,
        };
    }

    ParsedRegistryName {
        base_name: trimmed.to_owned(),
        number: None,
        format_suffix: None,
    }
}

/// Format a base registry name with an optional collision number (`None` -> base, `Some(2)` -> `(2)`).
pub fn format_numbered_registry_name(base_name: &str, number: Option<u32>) -> String {
    match number {
        None | Some(0 | 1) => base_name.to_owned(),
        Some(n) => {
            if let Some((stem, fmt_suffix)) = split_known_format_suffix(base_name) {
                format!("{stem} ({n}) {fmt_suffix}")
            } else {
                format!("{base_name} ({n})")
            }
        }
    }
}

/// Allocate a collision-free HKCU value name for `(base_name, target_path)`.
///
/// - If `existing` already has an entry pointing to the same normalized `target_path`, reuses its name.
/// - Otherwise picks `base_name`, or `base_name` with `(2)`, `(3)`, ... until unused (case-insensitive).
pub fn allocate_registry_value_name(
    existing: &[RegistryValue],
    base_name: &str,
    target_path: &Path,
) -> String {
    let target_key = normalize_path_key(target_path);
    if let Some(found) = existing
        .iter()
        .find(|e| normalize_path_key(Path::new(&e.path)) == target_key)
    {
        return found.name.clone();
    }

    let used_names: HashSet<String> = existing
        .iter()
        .map(|e| e.name.to_ascii_lowercase())
        .collect();

    if !used_names.contains(&base_name.to_ascii_lowercase()) {
        return base_name.to_owned();
    }

    for n in 2u32..10_000 {
        let candidate = format_numbered_registry_name(base_name, Some(n));
        if !used_names.contains(&candidate.to_ascii_lowercase()) {
            return candidate;
        }
    }
    format_numbered_registry_name(base_name, Some(10_000))
}

/// One planned rename `(old_name, new_name, target_path)` produced by orphan compaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionRename {
    pub old_name: String,
    pub new_name: String,
    pub target_path: String,
}

/// Plan orphan `(2)`/`(3)` compaction across `entries` (excluding protected/system entries).
///
/// If `filter_base_names` is `Some(set)`, only groups whose lowercase `base_name` is in `set`
/// are compacted (used immediately after deactivating specific fonts). When `None`, all groups
/// in `entries` are inspected (used by `repair_registry`).
///
/// Output order is ascending by current number (`(2)` -> base before `(3)` -> `(2)`), so executing
/// `set(new_name, path)` then `delete(old_name)` in order never clobbers a live entry.
pub fn plan_orphan_compaction(
    entries: &[RegistryValue],
    protected_names: &HashSet<String>,
    filter_base_names: Option<&HashSet<String>>,
) -> Vec<CompactionRename> {
    let mut groups: BTreeMap<String, Vec<(ParsedRegistryName, &RegistryValue)>> = BTreeMap::new();
    for entry in entries {
        if protected_names.contains(&entry.name.to_ascii_lowercase()) {
            continue;
        }
        let parsed = parse_registry_name(&entry.name);
        let key = parsed.base_name.to_ascii_lowercase();
        if let Some(filter) = filter_base_names
            && !filter.contains(&key)
        {
            continue;
        }
        groups.entry(key).or_default().push((parsed, entry));
    }

    let mut renames = Vec::new();
    for (_key, mut group) in groups {
        // Only compact groups that contain at least one numbered `(2)`/`(3)` entry.
        if !group.iter().any(|(p, _)| p.number.is_some()) {
            continue;
        }

        // Sort ascending: unnumbered (1) first, then (2), (3), ...
        group.sort_by(|(pa, ea), (pb, eb)| {
            pa.number
                .unwrap_or(1)
                .cmp(&pb.number.unwrap_or(1))
                .then_with(|| {
                    ea.name
                        .to_ascii_lowercase()
                        .cmp(&eb.name.to_ascii_lowercase())
                })
        });

        let canonical_base = group
            .iter()
            .find(|(p, _)| p.number.is_none())
            .map(|(p, _)| p.base_name.clone())
            .unwrap_or_else(|| group[0].0.base_name.clone());

        let mut next_slot: u32 = 1;
        for (_parsed, entry) in group {
            let mut desired_name;
            loop {
                let desired_num = if next_slot == 1 {
                    None
                } else {
                    Some(next_slot)
                };
                desired_name = format_numbered_registry_name(&canonical_base, desired_num);
                next_slot += 1;
                if !protected_names.contains(&desired_name.to_ascii_lowercase()) {
                    break;
                }
            }
            if !entry.name.eq_ignore_ascii_case(&desired_name) {
                renames.push(CompactionRename {
                    old_name: entry.name.clone(),
                    new_name: desired_name,
                    target_path: entry.path.clone(),
                });
            }
        }
    }

    renames
}

/// Pure HKCU registry repair planner shared between `InMemoryFontActivator` and `WinFontsActivator`.
///
/// Inspects only non-system HKCU entries:
/// 1. `RemoveBrokenTarget`: entries with full paths outside Windows fonts dirs whose file is missing.
/// 2. `RemoveDuplicate`: duplicate entries pointing to the same normalized file path.
/// 3. `CompactOrphanNumber`: orphan `(2)`/`(3)` entries missing their unnumbered base or with gaps.
///
/// System font entries (`%SystemRoot%\Fonts`) are NEVER touched.
pub fn plan_registry_repair(
    entries: &[RegistryValue],
    system_dir: Option<&Path>,
    user_dir: Option<&Path>,
    path_exists: impl Fn(&Path) -> bool,
) -> Vec<RepairPlanItem> {
    let mut actions = Vec::new();
    let mut protected_names: HashSet<String> = HashSet::new();
    let mut candidate_entries: Vec<RegistryValue> = Vec::new();

    // 0. Identify protected system entries (never modified or removed).
    for entry in entries {
        let p = Path::new(&entry.path);
        if is_system_font_path_with(p, system_dir) {
            protected_names.insert(entry.name.to_ascii_lowercase());
            continue;
        }
        candidate_entries.push(entry.clone());
    }

    // 1. RemoveBrokenTarget: library paths outside Windows managed dirs whose target is missing.
    let mut after_broken: Vec<RegistryValue> = Vec::new();
    for entry in candidate_entries {
        let p = Path::new(&entry.path);
        if has_path_separator(&entry.path)
            && !is_windows_managed_font_path_with(p, system_dir, user_dir)
            && !path_exists(p)
        {
            actions.push(RepairPlanItem {
                kind: RepairActionKind::RemoveBrokenTarget,
                value_name: entry.name,
                new_value_name: None,
                target_path: entry.path,
                reason: "target library font file does not exist on disk".into(),
            });
            continue;
        }
        after_broken.push(entry);
    }

    // 2. RemoveDuplicate: multiple HKCU entries pointing to the same normalized path.
    let mut by_path: BTreeMap<String, Vec<RegistryValue>> = BTreeMap::new();
    for entry in after_broken {
        let key = if has_path_separator(&entry.path) {
            normalize_path_key(Path::new(&entry.path))
        } else {
            entry.path.to_ascii_lowercase()
        };
        by_path.entry(key).or_default().push(entry);
    }

    let mut surviving: Vec<RegistryValue> = Vec::new();
    for (_path_key, mut group) in by_path {
        if group.len() == 1 {
            surviving.push(group.remove(0));
            continue;
        }
        // Prefer unnumbered entry, then lowest collision number, then lexicographically smallest name.
        group.sort_by(|a, b| {
            let pa = parse_registry_name(&a.name);
            let pb = parse_registry_name(&b.name);
            pa.number
                .unwrap_or(1)
                .cmp(&pb.number.unwrap_or(1))
                .then_with(|| {
                    a.name
                        .to_ascii_lowercase()
                        .cmp(&b.name.to_ascii_lowercase())
                })
        });
        let keep = group.remove(0);
        for dup in group {
            actions.push(RepairPlanItem {
                kind: RepairActionKind::RemoveDuplicate,
                value_name: dup.name,
                new_value_name: None,
                target_path: dup.path,
                reason: format!("duplicate HKCU entry for same font file as '{}'", keep.name),
            });
        }
        surviving.push(keep);
    }

    // 3. CompactOrphanNumber: compact remaining orphan (2)/(3) entries.
    let compactions = plan_orphan_compaction(&surviving, &protected_names, None);
    for c in compactions {
        actions.push(RepairPlanItem {
            kind: RepairActionKind::CompactOrphanNumber,
            value_name: c.old_name,
            new_value_name: Some(c.new_name.clone()),
            target_path: c.target_path,
            reason: format!("compact orphan numbered HKCU entry to '{}'", c.new_name),
        });
    }

    actions
}

#[derive(Debug, Serialize, Deserialize)]
struct RegistryBackupFile {
    created_at: String,
    registry_key: String,
    values: Vec<RegistryValue>,
}

/// Write a timestamped JSON backup of affected HKCU registry values before applying repairs.
///
/// File pattern: `<backups_dir>/hkcu-fonts-backup-<YYYYMMDD-HHMMSS>.json`
/// (with `-<n>` suffix only if another backup was written in the exact same second).
pub fn write_registry_backup(
    backups_dir: &Path,
    affected: &[RegistryValue],
) -> Result<PathBuf, ActivatorError> {
    fs::create_dir_all(backups_dir)
        .map_err(|e| ActivatorError::Io(format!("create backups dir: {e}")))?;

    let now = chrono::Utc::now();
    let stamp = now.format("%Y%m%d-%H%M%S");
    let mut candidate = backups_dir.join(format!("hkcu-fonts-backup-{stamp}.json"));
    let mut counter = 1u32;
    while candidate.exists() {
        candidate = backups_dir.join(format!("hkcu-fonts-backup-{stamp}-{counter}.json"));
        counter += 1;
    }

    let payload = RegistryBackupFile {
        created_at: now.to_rfc3339(),
        registry_key: HKCU_FONTS_REGISTRY_PATH.to_owned(),
        values: affected.to_vec(),
    };
    let json = serde_json::to_string_pretty(&payload)
        .map_err(|e| ActivatorError::Failed(format!("serialize registry backup: {e}")))?;
    fs::write(&candidate, json)
        .map_err(|e| ActivatorError::Io(format!("write registry backup: {e}")))?;
    Ok(candidate)
}

// ---------------------------------------------------------------------------
// InMemoryFontActivator (pure-Rust fake sharing full HKCU & GDI semantics)
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct InMemoryState {
    hkcu_values: Vec<RegistryValue>,
    gdi_persistent: HashMap<String, PathBuf>,
    gdi_session: HashMap<String, PathBuf>,
    activate_persistent_calls: usize,
    deactivate_persistent_calls: usize,
    activate_session_calls: usize,
    deactivate_session_calls: usize,
    broadcast_count: usize,
}

/// Pure in-memory activator for isolated tests and dry runs without touching Win32.
///
/// Uses the exact same HKCU naming, collision suffixing, orphan `(2)`/`(3)` compaction,
/// system-font protection, and repair planner as `WinFontsActivator`.
#[derive(Debug)]
pub struct InMemoryFontActivator {
    state: Mutex<InMemoryState>,
    system_dir: Option<PathBuf>,
    user_dir: Option<PathBuf>,
}

impl Default for InMemoryFontActivator {
    fn default() -> Self {
        Self::new()
    }
}

impl InMemoryFontActivator {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(InMemoryState::default()),
            system_dir: system_fonts_dir(),
            user_dir: user_fonts_dir(),
        }
    }

    /// Create an activator pre-seeded with active persistent normalized path keys.
    pub fn with_active_paths(paths: impl IntoIterator<Item = String>) -> Self {
        let mut st = InMemoryState::default();
        for (idx, p) in paths.into_iter().enumerate() {
            let pb = PathBuf::from(&p);
            let norm = normalize_path_key(&pb);
            let name = format!("Preseeded Font {idx} (TrueType)");
            st.hkcu_values.push(RegistryValue { name, path: p });
            st.gdi_persistent.insert(norm, pb);
        }
        Self {
            state: Mutex::new(st),
            system_dir: system_fonts_dir(),
            user_dir: user_fonts_dir(),
        }
    }

    /// Create an activator pre-seeded with explicit HKCU values and optional OS font dirs.
    pub fn with_hkcu_values(
        values: Vec<RegistryValue>,
        system_dir: Option<PathBuf>,
        user_dir: Option<PathBuf>,
    ) -> Self {
        let mut st = InMemoryState::default();
        for v in &values {
            if has_path_separator(&v.path) {
                let pb = PathBuf::from(&v.path);
                if !is_system_font_path_with(&pb, system_dir.as_deref()) {
                    st.gdi_persistent.insert(normalize_path_key(&pb), pb);
                }
            }
        }
        st.hkcu_values = values;
        Self {
            state: Mutex::new(st),
            system_dir,
            user_dir,
        }
    }

    /// Override OS system/user font directories for deterministic unit testing.
    pub fn with_os_dirs(mut self, system_dir: Option<PathBuf>, user_dir: Option<PathBuf>) -> Self {
        self.system_dir = system_dir;
        self.user_dir = user_dir;
        self
    }

    /// Snapshot of simulated HKCU `Fonts` registry entries.
    pub fn hkcu_values(&self) -> Vec<RegistryValue> {
        self.state
            .lock()
            .expect("in-memory activator lock")
            .hkcu_values
            .clone()
    }

    /// Number of simulated `WM_FONTCHANGE` broadcasts emitted so far.
    pub fn broadcast_count(&self) -> usize {
        self.state
            .lock()
            .expect("in-memory activator lock")
            .broadcast_count
    }

    /// Total calls made to `activate_persistent` + `activate_session`.
    pub fn activate_call_count(&self) -> usize {
        let st = self.state.lock().expect("in-memory activator lock");
        st.activate_persistent_calls + st.activate_session_calls
    }

    /// Total calls made to `deactivate_persistent` + `deactivate_session`.
    pub fn deactivate_call_count(&self) -> usize {
        let st = self.state.lock().expect("in-memory activator lock");
        st.deactivate_persistent_calls + st.deactivate_session_calls
    }

    /// Simulate process restart where GDI session & persistent loads clear but HKCU remains.
    pub fn simulate_reboot(&self) {
        let mut st = self.state.lock().expect("in-memory activator lock");
        st.gdi_persistent.clear();
        st.gdi_session.clear();
    }
}

impl FontActivator for InMemoryFontActivator {
    fn activate_persistent(
        &self,
        targets: &[ActivationTarget],
    ) -> Result<ActivationResult, ActivatorError> {
        let mut st = self
            .state
            .lock()
            .map_err(|_| ActivatorError::Failed("activator lock poisoned".into()))?;
        st.activate_persistent_calls += 1;

        let mut res = ActivationResult::default();
        let existing_keys: HashSet<String> = st
            .hkcu_values
            .iter()
            .map(|v| normalize_path_key(Path::new(&v.path)))
            .collect();
        let mut just_activated_keys: HashSet<String> = HashSet::new();

        for target in targets {
            if is_protected_target_with(target, self.system_dir.as_deref()) {
                res.skipped_system.push(target.face_id.clone());
                continue;
            }
            let norm = normalize_path_key(&target.face_id.path);
            if existing_keys.contains(&norm) {
                res.already_active.push(target.face_id.clone());
                continue;
            }
            if just_activated_keys.contains(&norm) {
                res.activated.push(target.face_id.clone());
                continue;
            }

            let base_name = registry_base_name(&target.family, &target.style, target.format);
            let value_name =
                allocate_registry_value_name(&st.hkcu_values, &base_name, &target.face_id.path);
            let path_str = target.face_id.path.to_string_lossy().into_owned();
            st.hkcu_values.push(RegistryValue {
                name: value_name,
                path: path_str,
            });
            st.gdi_persistent
                .insert(norm.clone(), target.face_id.path.clone());
            // Upgrading a session-activated font to persistent removes it from session set.
            st.gdi_session.remove(&norm);
            just_activated_keys.insert(norm);
            res.activated.push(target.face_id.clone());
        }

        if !res.activated.is_empty() {
            res.changed = true;
            st.broadcast_count += 1;
        }
        Ok(res)
    }

    fn deactivate_persistent(
        &self,
        targets: &[ActivationTarget],
    ) -> Result<DeactivationResult, ActivatorError> {
        let mut st = self
            .state
            .lock()
            .map_err(|_| ActivatorError::Failed("activator lock poisoned".into()))?;
        st.deactivate_persistent_calls += 1;

        let mut res = DeactivationResult::default();
        let mut deactivated_keys: HashSet<String> = HashSet::new();
        let mut affected_bases: HashSet<String> = HashSet::new();

        for target in targets {
            if is_protected_target_with(target, self.system_dir.as_deref()) {
                res.skipped_system.push(target.face_id.clone());
                continue;
            }
            let norm = normalize_path_key(&target.face_id.path);
            if deactivated_keys.contains(&norm) {
                res.deactivated.push(target.face_id.clone());
                continue;
            }

            let mut matched = false;
            st.hkcu_values.retain(|entry| {
                if normalize_path_key(Path::new(&entry.path)) == norm
                    && !is_system_font_path_with(Path::new(&entry.path), self.system_dir.as_deref())
                {
                    let parsed = parse_registry_name(&entry.name);
                    affected_bases.insert(parsed.base_name.to_ascii_lowercase());
                    matched = true;
                    false
                } else {
                    true
                }
            });

            if !matched {
                res.already_inactive.push(target.face_id.clone());
                continue;
            }

            st.gdi_persistent.remove(&norm);
            deactivated_keys.insert(norm);
            res.deactivated.push(target.face_id.clone());
        }

        if !affected_bases.is_empty() {
            let protected: HashSet<String> = st
                .hkcu_values
                .iter()
                .filter(|e| {
                    is_system_font_path_with(Path::new(&e.path), self.system_dir.as_deref())
                })
                .map(|e| e.name.to_ascii_lowercase())
                .collect();
            let compactions =
                plan_orphan_compaction(&st.hkcu_values, &protected, Some(&affected_bases));
            for c in compactions {
                if let Some(entry) = st
                    .hkcu_values
                    .iter_mut()
                    .find(|e| e.name.eq_ignore_ascii_case(&c.old_name))
                {
                    entry.name = c.new_name.clone();
                }
                res.compacted_entries
                    .push(format!("{} -> {}", c.old_name, c.new_name));
            }
        }

        if !res.deactivated.is_empty() || !res.compacted_entries.is_empty() {
            res.changed = true;
            st.broadcast_count += 1;
        }
        Ok(res)
    }

    fn activate_session(
        &self,
        targets: &[ActivationTarget],
    ) -> Result<ActivationResult, ActivatorError> {
        let mut st = self
            .state
            .lock()
            .map_err(|_| ActivatorError::Failed("activator lock poisoned".into()))?;
        st.activate_session_calls += 1;

        let mut res = ActivationResult::default();
        let persistent_keys: HashSet<String> = st
            .hkcu_values
            .iter()
            .map(|v| normalize_path_key(Path::new(&v.path)))
            .collect();
        let mut just_activated_keys: HashSet<String> = HashSet::new();

        for target in targets {
            if is_protected_target_with(target, self.system_dir.as_deref()) {
                res.skipped_system.push(target.face_id.clone());
                continue;
            }
            let norm = normalize_path_key(&target.face_id.path);
            if persistent_keys.contains(&norm) || st.gdi_session.contains_key(&norm) {
                res.already_active.push(target.face_id.clone());
                continue;
            }
            if just_activated_keys.contains(&norm) {
                res.activated.push(target.face_id.clone());
                continue;
            }

            st.gdi_session
                .insert(norm.clone(), target.face_id.path.clone());
            just_activated_keys.insert(norm);
            res.activated.push(target.face_id.clone());
        }

        if !res.activated.is_empty() {
            res.changed = true;
            st.broadcast_count += 1;
        }
        Ok(res)
    }

    fn deactivate_session(
        &self,
        targets: &[ActivationTarget],
    ) -> Result<DeactivationResult, ActivatorError> {
        let mut st = self
            .state
            .lock()
            .map_err(|_| ActivatorError::Failed("activator lock poisoned".into()))?;
        st.deactivate_session_calls += 1;

        let mut res = DeactivationResult::default();
        let mut deactivated_keys: HashSet<String> = HashSet::new();

        for target in targets {
            if is_protected_target_with(target, self.system_dir.as_deref()) {
                res.skipped_system.push(target.face_id.clone());
                continue;
            }
            let norm = normalize_path_key(&target.face_id.path);
            if deactivated_keys.contains(&norm) {
                res.deactivated.push(target.face_id.clone());
                continue;
            }
            if st.gdi_session.remove(&norm).is_none() {
                res.already_inactive.push(target.face_id.clone());
                continue;
            }
            deactivated_keys.insert(norm);
            res.deactivated.push(target.face_id.clone());
        }

        if !res.deactivated.is_empty() {
            res.changed = true;
            st.broadcast_count += 1;
        }
        Ok(res)
    }

    fn cleanup_session_activations(&self) -> Result<usize, ActivatorError> {
        let mut st = self
            .state
            .lock()
            .map_err(|_| ActivatorError::Failed("activator lock poisoned".into()))?;
        let count = st.gdi_session.len();
        if count > 0 {
            st.gdi_session.clear();
            st.broadcast_count += 1;
        }
        Ok(count)
    }

    fn reconcile_startup(&self) -> Result<Vec<PathBuf>, ActivatorError> {
        let mut st = self
            .state
            .lock()
            .map_err(|_| ActivatorError::Failed("activator lock poisoned".into()))?;
        let mut seen = HashSet::new();
        let mut reloaded = Vec::new();
        let entries = st.hkcu_values.clone();

        for entry in entries {
            if !has_path_separator(&entry.path) {
                continue;
            }
            let p = PathBuf::from(&entry.path);
            if is_windows_managed_font_path_with(
                &p,
                self.system_dir.as_deref(),
                self.user_dir.as_deref(),
            ) {
                continue;
            }
            if !p.is_file() {
                continue;
            }
            let norm = normalize_path_key(&p);
            if seen.insert(norm.clone()) {
                st.gdi_persistent.insert(norm, p.clone());
                reloaded.push(p);
            }
        }

        if !reloaded.is_empty() {
            st.broadcast_count += 1;
        }
        Ok(reloaded)
    }

    fn repair_registry(
        &self,
        dry_run: bool,
        backups_dir: &Path,
    ) -> Result<RepairRegistryReport, ActivatorError> {
        let mut st = self
            .state
            .lock()
            .map_err(|_| ActivatorError::Failed("activator lock poisoned".into()))?;
        let actions = plan_registry_repair(
            &st.hkcu_values,
            self.system_dir.as_deref(),
            self.user_dir.as_deref(),
            |p| p.exists(),
        );
        if dry_run || actions.is_empty() {
            return Ok(RepairRegistryReport {
                dry_run,
                actions,
                backup_path: None,
                applied_count: 0,
            });
        }

        let affected_names: HashSet<String> = actions
            .iter()
            .map(|a| a.value_name.to_ascii_lowercase())
            .collect();
        let affected: Vec<RegistryValue> = st
            .hkcu_values
            .iter()
            .filter(|v| affected_names.contains(&v.name.to_ascii_lowercase()))
            .cloned()
            .collect();
        let backup_path = write_registry_backup(backups_dir, &affected)?;

        let mut applied_count = 0usize;
        for action in &actions {
            match action.kind {
                RepairActionKind::RemoveDuplicate | RepairActionKind::RemoveBrokenTarget => {
                    let before = st.hkcu_values.len();
                    st.hkcu_values
                        .retain(|v| !v.name.eq_ignore_ascii_case(&action.value_name));
                    if st.hkcu_values.len() < before {
                        applied_count += 1;
                    }
                    if action.kind == RepairActionKind::RemoveBrokenTarget {
                        st.gdi_persistent
                            .remove(&normalize_path_key(Path::new(&action.target_path)));
                    }
                }
                RepairActionKind::CompactOrphanNumber => {
                    if let Some(ref new_name) = action.new_value_name
                        && let Some(entry) = st
                            .hkcu_values
                            .iter_mut()
                            .find(|v| v.name.eq_ignore_ascii_case(&action.value_name))
                    {
                        entry.name = new_name.clone();
                        applied_count += 1;
                    }
                }
            }
        }

        if applied_count > 0 {
            st.broadcast_count += 1;
        }

        Ok(RepairRegistryReport {
            dry_run: false,
            actions,
            backup_path: Some(backup_path),
            applied_count,
        })
    }

    fn list_active_persistent_paths(&self) -> Result<Vec<PathBuf>, ActivatorError> {
        let st = self
            .state
            .lock()
            .map_err(|_| ActivatorError::Failed("activator lock poisoned".into()))?;
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for entry in &st.hkcu_values {
            let p = PathBuf::from(&entry.path);
            if is_system_font_path_with(&p, self.system_dir.as_deref()) {
                continue;
            }
            let norm = normalize_path_key(&p);
            if seen.insert(norm) {
                out.push(p);
            }
        }
        Ok(out)
    }

    fn list_session_active_paths(&self) -> Result<Vec<PathBuf>, ActivatorError> {
        let st = self
            .state
            .lock()
            .map_err(|_| ActivatorError::Failed("activator lock poisoned".into()))?;
        Ok(st.gdi_session.values().cloned().collect())
    }
}

// ---------------------------------------------------------------------------
// StateDb activation persistence helpers (active_faces + faces sync)
// ---------------------------------------------------------------------------

/// Persisted row in SQLite `active_faces`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveFaceRecord {
    pub face_id: FaceId,
    pub mode: ActivationMode,
    pub registry_value: Option<String>,
    pub activated_at: String,
}

/// Indexed face row resolved for activation/deactivation precheck.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedDbFace {
    pub target: ActivationTarget,
    pub active: bool,
    pub session_only: bool,
}

impl StateDb {
    /// Return all persisted rows from `active_faces`.
    pub fn list_active_face_records(&self) -> Result<Vec<ActiveFaceRecord>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT af.normalized_path, af.face_index, af.mode, af.registry_value, af.activated_at,
                    COALESCE(f.original_path, af.normalized_path)
             FROM active_faces af
             LEFT JOIN faces f
               ON f.normalized_path = af.normalized_path AND f.face_index = af.face_index
             ORDER BY af.normalized_path ASC, af.face_index ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            let face_index: i64 = row.get(1)?;
            let mode_str: String = row.get(2)?;
            let registry_value: Option<String> = row.get(3)?;
            let activated_at: String = row.get(4)?;
            let original_path: String = row.get(5)?;
            Ok(ActiveFaceRecord {
                face_id: FaceId {
                    path: PathBuf::from(original_path),
                    index: face_index.max(0) as u32,
                },
                mode: ActivationMode::parse(&mode_str),
                registry_value,
                activated_at,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Resolve indexed faces matching a Family name, localized Family name, or font file path.
    pub fn find_faces_for_target(&self, raw_target: &str) -> Result<Vec<ResolvedDbFace>, DbError> {
        let trimmed = raw_target.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }

        let path_key = normalize_path_key(Path::new(trimmed));
        let canonical_key = fs::canonicalize(trimmed)
            .ok()
            .map(|p| normalize_path_key(&p));

        let mut matched = Vec::new();
        self.visit_indexed_faces(|face, norm, localized| {
            let path_matches =
                norm == path_key || canonical_key.as_deref().is_some_and(|canon| canon == norm);
            let family_matches = face.target.family.eq_ignore_ascii_case(trimmed)
                || localized.is_some_and(|loc| loc.eq_ignore_ascii_case(trimmed));
            if path_matches || family_matches {
                matched.push(face);
            }
        })?;
        Ok(matched)
    }

    /// Resolve all selected Family names in one pass. Keep results per input
    /// so callers can reject aliases even when both Families are selected.
    pub fn find_faces_for_families(
        &self,
        names: &[&str],
    ) -> Result<Vec<Vec<ResolvedDbFace>>, DbError> {
        let mut positions: HashMap<String, Vec<usize>> = HashMap::new();
        for (index, name) in names.iter().enumerate() {
            positions
                .entry(name.trim().to_ascii_lowercase())
                .or_default()
                .push(index);
        }
        let mut matched = vec![Vec::new(); names.len()];
        self.visit_indexed_faces(|face, _, localized| {
            let family = face.target.family.as_str();
            let alias = localized.filter(|name| !name.eq_ignore_ascii_case(family));
            for name in std::iter::once(family).chain(alias) {
                if let Some(indices) = positions.get(&name.to_ascii_lowercase()) {
                    for &index in indices {
                        matched[index].push(face.clone());
                    }
                }
            }
        })?;
        Ok(matched)
    }

    fn visit_indexed_faces(
        &self,
        mut visit: impl FnMut(ResolvedDbFace, &str, Option<&str>),
    ) -> Result<(), DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT original_path, face_index, family, style, format, source, active, session_only,
                    normalized_path, localized_family
             FROM faces
             ORDER BY family COLLATE NOCASE ASC, weight_class ASC, face_index ASC",
        )?;

        let rows = stmt.query_map([], |row| {
            let original_path: String = row.get(0)?;
            let face_index: i64 = row.get(1)?;
            let family: String = row.get(2)?;
            let style: String = row.get(3)?;
            let format_s: String = row.get(4)?;
            let source_s: String = row.get(5)?;
            let active: i32 = row.get(6)?;
            let session_only: i32 = row.get(7)?;
            let norm: String = row.get(8)?;
            let localized_family: Option<String> = row.get(9)?;
            Ok((
                ResolvedDbFace {
                    target: ActivationTarget {
                        face_id: FaceId {
                            path: PathBuf::from(original_path),
                            index: face_index.max(0) as u32,
                        },
                        family,
                        style,
                        format: FontFormat::parse(&format_s).unwrap_or(FontFormat::Ttf),
                        source: Source::parse(&source_s).unwrap_or(Source::Library),
                    },
                    active: active != 0,
                    session_only: session_only != 0,
                },
                norm,
                localized_family,
            ))
        })?;

        for item in rows {
            let (face, norm, localized) = item?;
            visit(face, &norm, localized.as_deref());
        }
        Ok(())
    }

    /// Record faces as active (persistent or session) in both `active_faces` and `faces`.
    pub fn mark_faces_active(
        &mut self,
        face_ids: &[FaceId],
        mode: ActivationMode,
    ) -> Result<(), DbError> {
        if face_ids.is_empty() {
            return Ok(());
        }
        let now = chrono::Utc::now().to_rfc3339();
        let mode_str = mode.as_str();
        let session_only = i32::from(mode == ActivationMode::Session);
        let tx = self.conn.transaction()?;
        {
            let mut upsert_af = tx.prepare(
                "INSERT INTO active_faces (normalized_path, face_index, mode, registry_value, activated_at)
                 VALUES (?1, ?2, ?3, NULL, ?4)
                 ON CONFLICT(normalized_path, face_index) DO UPDATE SET
                    mode = excluded.mode,
                    activated_at = excluded.activated_at",
            )?;
            let mut update_faces = tx.prepare(
                "UPDATE faces
                 SET active = 1, session_only = ?1
                 WHERE normalized_path = ?2 AND source != 'system'",
            )?;
            for face_id in face_ids {
                let norm = normalize_path_key(&face_id.path);
                upsert_af.execute(params![norm, i64::from(face_id.index), mode_str, now])?;
                update_faces.execute(params![session_only, norm])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Record faces as inactive in both `active_faces` and `faces` (never modifying System faces).
    pub fn mark_faces_inactive(&mut self, face_ids: &[FaceId]) -> Result<(), DbError> {
        if face_ids.is_empty() {
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        {
            let mut delete_af =
                tx.prepare("DELETE FROM active_faces WHERE normalized_path = ?1")?;
            let mut update_faces = tx.prepare(
                "UPDATE faces
                 SET active = 0, session_only = 0
                 WHERE normalized_path = ?1 AND source != 'system'",
            )?;
            for face_id in face_ids {
                let norm = normalize_path_key(&face_id.path);
                delete_af.execute(params![norm])?;
                update_faces.execute(params![norm])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Remove all session-only activation records from SQLite and mark those faces inactive.
    pub fn clear_session_activations_db(&mut self) -> Result<usize, DbError> {
        let tx = self.conn.transaction()?;
        let session_paths: Vec<String> = {
            let mut stmt = tx.prepare(
                "SELECT DISTINCT normalized_path FROM active_faces WHERE mode = 'session'",
            )?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            out
        };

        let deleted = tx.execute("DELETE FROM active_faces WHERE mode = 'session'", [])?;
        {
            let mut update_faces = tx.prepare(
                "UPDATE faces
                 SET active = 0, session_only = 0
                 WHERE normalized_path = ?1
                   AND source != 'system'
                   AND NOT EXISTS (
                       SELECT 1 FROM active_faces af
                       WHERE af.normalized_path = faces.normalized_path
                   )",
            )?;
            for norm in &session_paths {
                update_faces.execute(params![norm])?;
            }
        }
        // Also clear any faces marked session_only = 1 that lacked an active_faces row.
        tx.execute(
            "UPDATE faces SET active = 0, session_only = 0
             WHERE session_only = 1 AND source != 'system'",
            [],
        )?;
        tx.commit()?;
        Ok(deleted)
    }

    /// Reconcile `active_faces` (persistent mode) and `faces` against live persistent HKCU paths.
    pub fn sync_reconciled_persistent_paths(
        &mut self,
        active_paths: &[PathBuf],
    ) -> Result<(), DbError> {
        let active_keys: HashSet<String> =
            active_paths.iter().map(|p| normalize_path_key(p)).collect();
        let now = chrono::Utc::now().to_rfc3339();
        let tx = self.conn.transaction()?;

        // Clear persistent rows from active_faces whose path is no longer active.
        let existing_persistent: Vec<(String, i64)> = {
            let mut stmt = tx.prepare(
                "SELECT normalized_path, face_index FROM active_faces WHERE mode = 'persistent'",
            )?;
            let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            out
        };
        {
            let mut del = tx.prepare(
                "DELETE FROM active_faces WHERE normalized_path = ?1 AND face_index = ?2",
            )?;
            for (norm, idx) in existing_persistent {
                if !active_keys.contains(&norm) {
                    del.execute(params![norm, idx])?;
                }
            }
        }

        // Sync indexed Library faces against reconciled active keys.
        let library_faces: Vec<(String, i64, i32)> = {
            let mut stmt = tx.prepare(
                "SELECT normalized_path, face_index, session_only
                 FROM faces
                 WHERE source = 'library'",
            )?;
            let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            out
        };

        {
            let mut set_active = tx.prepare(
                "UPDATE faces SET active = 1, session_only = 0
                 WHERE normalized_path = ?1 AND face_index = ?2",
            )?;
            let mut set_inactive = tx.prepare(
                "UPDATE faces SET active = 0, session_only = 0
                 WHERE normalized_path = ?1 AND face_index = ?2",
            )?;
            let mut upsert_af = tx.prepare(
                "INSERT INTO active_faces (normalized_path, face_index, mode, registry_value, activated_at)
                 VALUES (?1, ?2, 'persistent', NULL, ?3)
                 ON CONFLICT(normalized_path, face_index) DO UPDATE SET
                    mode = 'persistent',
                    activated_at = excluded.activated_at",
            )?;
            for (norm, idx, session_only) in library_faces {
                if active_keys.contains(&norm) {
                    set_active.execute(params![norm, idx])?;
                    upsert_af.execute(params![norm, idx, now])?;
                } else if session_only == 0 {
                    set_inactive.execute(params![norm, idx])?;
                }
            }
        }

        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use tempfile::TempDir;

    use super::*;

    fn target(
        path: &str,
        family: &str,
        style: &str,
        format: FontFormat,
        source: Source,
    ) -> ActivationTarget {
        ActivationTarget {
            face_id: FaceId {
                path: PathBuf::from(path),
                index: 0,
            },
            family: family.into(),
            style: style.into(),
            format,
            source,
        }
    }

    #[test]
    fn registry_naming_formats_and_parses_both_number_conventions() {
        assert_eq!(
            registry_base_name("Noto Sans SC", "Regular", FontFormat::Ttf),
            "Noto Sans SC (TrueType)"
        );
        assert_eq!(
            registry_base_name("Noto Sans SC", "Bold", FontFormat::Otf),
            "Noto Sans SC Bold (OpenType)"
        );

        let p1 = parse_registry_name("Noto Sans SC (2) (TrueType)");
        assert_eq!(p1.base_name, "Noto Sans SC (TrueType)");
        assert_eq!(p1.number, Some(2));
        assert_eq!(
            format_numbered_registry_name(&p1.base_name, p1.number),
            "Noto Sans SC (2) (TrueType)"
        );

        let p2 = parse_registry_name("Noto Sans SC (TrueType) (3)");
        assert_eq!(p2.base_name, "Noto Sans SC (TrueType)");
        assert_eq!(p2.number, Some(3));
        assert_eq!(
            format_numbered_registry_name(&p2.base_name, None),
            "Noto Sans SC (TrueType)"
        );
    }

    #[test]
    fn allocate_name_adds_collision_suffixes_and_reuses_same_path() {
        let existing = vec![
            RegistryValue {
                name: "Demo Sans (TrueType)".into(),
                path: r"D:\Library\a\Demo.ttf".into(),
            },
            RegistryValue {
                name: "Demo Sans (2) (TrueType)".into(),
                path: r"D:\Library\b\Demo.ttf".into(),
            },
        ];

        // Same path reuses its own existing value name.
        assert_eq!(
            allocate_registry_value_name(
                &existing,
                "Demo Sans (TrueType)",
                Path::new(r"D:\Library\b\Demo.ttf")
            ),
            "Demo Sans (2) (TrueType)"
        );

        // Distinct path gets next free collision suffix (3).
        assert_eq!(
            allocate_registry_value_name(
                &existing,
                "Demo Sans (TrueType)",
                Path::new(r"D:\Library\c\Demo.ttf")
            ),
            "Demo Sans (3) (TrueType)"
        );
    }

    #[test]
    fn system_font_protection_blocks_source_system_and_systemroot_dir() {
        let sys_dir = PathBuf::from(r"C:\Windows\Fonts");
        let activator = InMemoryFontActivator::new().with_os_dirs(Some(sys_dir.clone()), None);

        let sys_by_source = target(
            r"D:\Library\FakeSys.ttf",
            "FakeSys",
            "Regular",
            FontFormat::Ttf,
            Source::System,
        );
        let sys_by_path = target(
            r"C:\Windows\Fonts\arial.ttf",
            "Arial",
            "Regular",
            FontFormat::Ttf,
            Source::Library,
        );
        // Directory boundary check: C:\Windows\FontsExtra is NOT system.
        let non_sys_neighbor = target(
            r"C:\Windows\FontsExtra\Safe.ttf",
            "Safe",
            "Regular",
            FontFormat::Ttf,
            Source::Library,
        );
        assert!(is_system_font_path_with(
            Path::new(r"C:\Windows\Fonts\arial.ttf"),
            Some(&sys_dir)
        ));
        assert!(!is_system_font_path_with(
            Path::new(r"C:\Windows\FontsExtra\Safe.ttf"),
            Some(&sys_dir)
        ));

        let act = activator
            .activate_persistent(&[
                sys_by_source.clone(),
                sys_by_path.clone(),
                non_sys_neighbor.clone(),
            ])
            .unwrap();
        assert!(act.changed);
        assert_eq!(act.skipped_system.len(), 2);
        assert_eq!(act.activated, vec![non_sys_neighbor.face_id.clone()]);

        let deact = activator
            .deactivate_persistent(&[sys_by_source.clone(), sys_by_path.clone()])
            .unwrap();
        assert!(!deact.changed);
        assert_eq!(deact.skipped_system.len(), 2);
        assert!(deact.deactivated.is_empty());

        let sess = activator
            .activate_session(&[sys_by_source, sys_by_path])
            .unwrap();
        assert!(!sess.changed);
        assert_eq!(sess.skipped_system.len(), 2);
    }

    #[test]
    fn deactivate_persistent_compacts_orphan_numbered_entries() {
        let activator = InMemoryFontActivator::new().with_os_dirs(None, None);
        let t1 = target(
            r"D:\Lib\v1\Inter.ttf",
            "Inter",
            "Regular",
            FontFormat::Ttf,
            Source::Library,
        );
        let t2 = target(
            r"D:\Lib\v2\Inter.ttf",
            "Inter",
            "Regular",
            FontFormat::Ttf,
            Source::Library,
        );
        let t3 = target(
            r"D:\Lib\v3\Inter.ttf",
            "Inter",
            "Regular",
            FontFormat::Ttf,
            Source::Library,
        );

        let res = activator
            .activate_persistent(&[t1.clone(), t2.clone(), t3.clone()])
            .unwrap();
        assert!(res.changed);
        assert_eq!(res.activated.len(), 3);
        assert_eq!(activator.broadcast_count(), 1);

        let names: Vec<String> = activator
            .hkcu_values()
            .into_iter()
            .map(|v| v.name)
            .collect();
        assert_eq!(
            names,
            vec![
                "Inter (TrueType)",
                "Inter (2) (TrueType)",
                "Inter (3) (TrueType)",
            ]
        );

        // Deactivate base (t1): (2) -> base, (3) -> (2).
        let deact = activator.deactivate_persistent(&[t1]).unwrap();
        assert!(deact.changed);
        assert_eq!(deact.deactivated.len(), 1);
        assert_eq!(deact.compacted_entries.len(), 2);
        assert_eq!(activator.broadcast_count(), 2);

        let after = activator.hkcu_values();
        assert_eq!(after.len(), 2);
        assert_eq!(after[0].name, "Inter (TrueType)");
        assert_eq!(after[0].path, r"D:\Lib\v2\Inter.ttf");
        assert_eq!(after[1].name, "Inter (2) (TrueType)");
        assert_eq!(after[1].path, r"D:\Lib\v3\Inter.ttf");
    }

    #[test]
    fn session_activation_never_writes_hkcu_and_cleans_up() {
        let activator = InMemoryFontActivator::new().with_os_dirs(None, None);
        let t = target(
            r"D:\Lib\Temp.ttf",
            "Temp Sans",
            "Regular",
            FontFormat::Ttf,
            Source::Library,
        );

        let res = activator
            .activate_session(std::slice::from_ref(&t))
            .unwrap();
        assert!(res.changed);
        assert_eq!(res.activated, vec![t.face_id.clone()]);
        assert!(activator.hkcu_values().is_empty());
        assert_eq!(activator.list_session_active_paths().unwrap().len(), 1);
        assert_eq!(activator.broadcast_count(), 1);

        // Repeat session activate -> already_active, changed=false, no extra broadcast.
        let repeat = activator
            .activate_session(std::slice::from_ref(&t))
            .unwrap();
        assert!(!repeat.changed);
        assert_eq!(repeat.already_active, vec![t.face_id.clone()]);
        assert_eq!(activator.broadcast_count(), 1);

        // Cleanup unloads all session fonts.
        let cleaned = activator.cleanup_session_activations().unwrap();
        assert_eq!(cleaned, 1);
        assert!(activator.list_session_active_paths().unwrap().is_empty());
        assert_eq!(activator.broadcast_count(), 2);
    }

    #[test]
    fn reconcile_startup_ignores_windows_dirs_and_missing_files() {
        let tmp = TempDir::new().unwrap();
        let sys_dir = tmp.path().join("WinFonts");
        let user_dir = tmp.path().join("UserFonts");
        let lib_dir = tmp.path().join("Library");
        fs::create_dir_all(&sys_dir).unwrap();
        fs::create_dir_all(&user_dir).unwrap();
        fs::create_dir_all(&lib_dir).unwrap();

        let sys_file = sys_dir.join("sys.ttf");
        let user_file = user_dir.join("user.ttf");
        let lib_existing = lib_dir.join("live.ttf");
        let lib_missing = lib_dir.join("gone.ttf");
        fs::write(&sys_file, b"x").unwrap();
        fs::write(&user_file, b"x").unwrap();
        fs::write(&lib_existing, b"x").unwrap();

        let activator = InMemoryFontActivator::with_hkcu_values(
            vec![
                RegistryValue {
                    name: "Sys (TrueType)".into(),
                    path: sys_file.to_string_lossy().into_owned(),
                },
                RegistryValue {
                    name: "User (TrueType)".into(),
                    path: user_file.to_string_lossy().into_owned(),
                },
                RegistryValue {
                    name: "Bare (TrueType)".into(),
                    path: "arial.ttf".into(),
                },
                RegistryValue {
                    name: "Live (TrueType)".into(),
                    path: lib_existing.to_string_lossy().into_owned(),
                },
                RegistryValue {
                    name: "Gone (TrueType)".into(),
                    path: lib_missing.to_string_lossy().into_owned(),
                },
            ],
            Some(sys_dir),
            Some(user_dir),
        );
        activator.simulate_reboot();

        let reloaded = activator.reconcile_startup().unwrap();
        assert_eq!(reloaded, vec![lib_existing]);
    }

    #[test]
    fn repair_registry_dry_run_vs_apply_writes_backup_and_fixes_all_three_classes() {
        let tmp = TempDir::new().unwrap();
        let sys_dir = tmp.path().join("SysFonts");
        let user_dir = tmp.path().join("UserFonts");
        let lib_dir = tmp.path().join("Lib");
        let backups_dir = tmp.path().join("backups");
        fs::create_dir_all(&sys_dir).unwrap();
        fs::create_dir_all(&user_dir).unwrap();
        fs::create_dir_all(&lib_dir).unwrap();

        let live_a = lib_dir.join("LiveA.ttf");
        let live_b = lib_dir.join("LiveB.ttf");
        let broken = lib_dir.join("Missing.ttf");
        let sys_font = sys_dir.join("Protected.ttf");
        fs::write(&live_a, b"a").unwrap();
        fs::write(&live_b, b"b").unwrap();

        let activator = InMemoryFontActivator::with_hkcu_values(
            vec![
                // System font (even if missing, must NEVER be touched)
                RegistryValue {
                    name: "Protected (2) (TrueType)".into(),
                    path: sys_font.to_string_lossy().into_owned(),
                },
                // Duplicate pointing to same LiveA.ttf
                RegistryValue {
                    name: "LiveA (TrueType)".into(),
                    path: live_a.to_string_lossy().into_owned(),
                },
                RegistryValue {
                    name: "LiveA (2) (TrueType)".into(),
                    path: live_a.to_string_lossy().into_owned(),
                },
                // Orphan numbered LiveB (2) without base
                RegistryValue {
                    name: "LiveB (2) (TrueType)".into(),
                    path: live_b.to_string_lossy().into_owned(),
                },
                // Broken library target
                RegistryValue {
                    name: "Broken (TrueType)".into(),
                    path: broken.to_string_lossy().into_owned(),
                },
            ],
            Some(sys_dir),
            Some(user_dir),
        );

        // 1. Dry-run: plans all 3 actions, writes NO backup, mutates ZERO entries.
        let dry = activator.repair_registry(true, &backups_dir).unwrap();
        assert!(dry.dry_run);
        assert_eq!(dry.applied_count, 0);
        assert!(dry.backup_path.is_none());
        assert_eq!(dry.actions.len(), 3);
        assert!(
            dry.actions
                .iter()
                .any(|a| a.kind == RepairActionKind::RemoveBrokenTarget)
        );
        assert!(
            dry.actions
                .iter()
                .any(|a| a.kind == RepairActionKind::RemoveDuplicate)
        );
        assert!(
            dry.actions
                .iter()
                .any(|a| a.kind == RepairActionKind::CompactOrphanNumber)
        );
        assert_eq!(activator.hkcu_values().len(), 5);
        assert!(!backups_dir.exists());

        // 2. Apply: writes timestamped JSON backup FIRST, then repairs HKCU.
        let applied = activator.repair_registry(false, &backups_dir).unwrap();
        assert!(!applied.dry_run);
        assert_eq!(applied.applied_count, 3);
        let bp = applied.backup_path.expect("backup path must be created");
        assert!(bp.is_file());
        let fname = bp.file_name().unwrap().to_string_lossy();
        assert!(fname.starts_with("hkcu-fonts-backup-"));
        assert!(fname.ends_with(".json"));
        let backup_json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&bp).unwrap()).unwrap();
        assert_eq!(backup_json["values"].as_array().unwrap().len(), 3);

        // Verify post-repair HKCU state: Protected untouched, LiveA deduplicated, LiveB compacted, Broken removed.
        let final_vals = activator.hkcu_values();
        let names: Vec<String> = final_vals.iter().map(|v| v.name.clone()).collect();
        assert!(names.contains(&"Protected (2) (TrueType)".to_string()));
        assert!(names.contains(&"LiveA (TrueType)".to_string()));
        assert!(!names.contains(&"LiveA (2) (TrueType)".to_string()));
        assert!(names.contains(&"LiveB (TrueType)".to_string()));
        assert!(!names.contains(&"LiveB (2) (TrueType)".to_string()));
        assert!(!names.contains(&"Broken (TrueType)".to_string()));
    }
}
