//! Service-level **Import**, multi-**Library**, and **Trash** orchestration (`ADR-0004` / `ADR-0005`).
//!
//! Shared by the desktop GUI (`crates/app`), the console CLI (`wfm`), and future MCP/HTTP hosts.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use font_core::activator::{
    ActivationTarget, FontActivator, is_path_under_dir, is_protected_target_with,
    is_system_font_path_with,
};
use font_core::db::ScannedFileRecord;
use font_core::importer::{ImportReport, import_paths};
use font_core::model::{Config, Face, FaceId, FontFormat, LibraryConfig, ScanReport, Source};
use font_core::parser::parse_font_bytes;
use font_core::paths::{DataRoot, normalize_path_key};
use font_core::raster::global_font_bytes_cache;
use font_core::trash::{
    MoveToTrashResult, PurgeTrashResult, RestoreFromTrashResult, RestoredTrashItem, TrashItem,
    generate_trash_id, move_file_safely, resolve_restore_destination, unique_trash_filename,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::activation::resolve_targets;
use crate::service::{FontService, ServiceError};

/// Result returned by [`FontService::import_fonts`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportFontsResult {
    pub library_id: String,
    pub library_path: PathBuf,
    pub report: ImportReport,
    pub scan: Option<ScanReport>,
}

/// Snapshot of configured **Libraries** and the active selection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryListResult {
    pub active_library_id: Option<String>,
    pub libraries: Vec<LibraryConfig>,
}

/// Result returned after switching the active **Library** and immediately rescanning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwitchLibraryResult {
    pub active_library: LibraryConfig,
    pub scan: ScanReport,
}

/// Result returned after detaching a **Library** from config (never deleting disk files).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoveLibraryResult {
    pub removed: LibraryConfig,
    pub active_library_id: Option<String>,
    pub disk_files_deleted: bool,
}

/// Import one or more files, folders, or `.zip` archives into the active **Library**.
///
/// Validates magic bytes, guards against zip-slip, reports duplicates without overwriting,
/// NEVER auto-activates imported fonts, and runs an incremental rescan when files were imported.
pub(crate) fn import_fonts(
    service: &FontService,
    paths: &[PathBuf],
) -> Result<ImportFontsResult, ServiceError> {
    if paths.is_empty() {
        return Err(ServiceError::InvalidTarget(
            "at least one file, folder, or .zip archive path is required".into(),
        ));
    }

    let active_lib = {
        let cfg = service.config_snapshot()?;
        cfg.active_library().cloned().ok_or_else(|| {
            ServiceError::NotFound("no active Library configured in config.json".into())
        })?
    };

    let report = import_paths(paths, &active_lib.path)?;
    let scan = if !report.imported.is_empty() {
        Some(service.scan()?)
    } else {
        None
    };

    Ok(ImportFontsResult {
        library_id: active_lib.id,
        library_path: active_lib.path,
        report,
        scan,
    })
}

/// List all configured **Libraries** along with `active_library_id`.
pub(crate) fn list_libraries(service: &FontService) -> Result<LibraryListResult, ServiceError> {
    let cfg = service.config_snapshot()?;
    let active_library_id = cfg.active_library_id().map(ToOwned::to_owned);
    Ok(LibraryListResult {
        active_library_id,
        libraries: cfg.libraries,
    })
}

/// Register a new local **Library** folder in `config.json`.
pub(crate) fn add_library(
    service: &FontService,
    name: &str,
    path: PathBuf,
) -> Result<LibraryConfig, ServiceError> {
    let trimmed_name = name.trim();
    if trimmed_name.is_empty() {
        return Err(ServiceError::InvalidTarget(
            "library name cannot be empty".into(),
        ));
    }
    if path.as_os_str().is_empty() {
        return Err(ServiceError::InvalidTarget(
            "library path cannot be empty".into(),
        ));
    }
    if path.is_file() {
        return Err(ServiceError::InvalidTarget(format!(
            "library path is a file, expected a directory: {}",
            path.display()
        )));
    }
    fs::create_dir_all(&path).map_err(|source| ServiceError::Io {
        path: path.clone(),
        source,
    })?;

    let norm_new = normalize_path_key(&path);
    service.update_config(|cfg, data_root| {
        if cfg
            .libraries
            .iter()
            .any(|lib| normalize_path_key(&lib.path) == norm_new)
        {
            return Err(ServiceError::InvalidTarget(format!(
                "a Library already exists for directory {}",
                path.display()
            )));
        }

        let id = allocate_library_id(trimmed_name, &cfg.libraries);
        let added = LibraryConfig {
            id,
            name: trimmed_name.to_owned(),
            path: path.clone(),
            active: false,
        };
        cfg.libraries.push(added.clone());
        data_root.save_config(cfg)?;
        Ok(added)
    })
}

/// Switch the active **Library** by ID, persist `config.json`, and immediately rescan
/// so the newly active Library is indexed while keeping `System` and `User` fonts visible.
pub(crate) fn set_active_library(
    service: &FontService,
    id: &str,
) -> Result<SwitchLibraryResult, ServiceError> {
    let target_id = id.trim();
    if target_id.is_empty() {
        return Err(ServiceError::InvalidTarget(
            "library id cannot be empty".into(),
        ));
    }

    let active_library = service.update_config(|cfg, data_root| {
        if !cfg.libraries.iter().any(|lib| lib.id == target_id) {
            return Err(ServiceError::NotFound(format!(
                "library '{target_id}' not found"
            )));
        }

        let mut selected = None;
        for lib in &mut cfg.libraries {
            let is_target = lib.id == target_id;
            lib.active = is_target;
            if is_target {
                selected = Some(lib.clone());
            }
        }
        cfg.active_library_id = Some(target_id.to_owned());
        data_root.save_config(cfg)?;
        Ok(selected.expect("verified library exists"))
    })?;

    let scan = service.scan()?;
    Ok(SwitchLibraryResult {
        active_library,
        scan,
    })
}

/// Detach a **Library** from `config.json` ONLY — NEVER deletes any files on disk.
///
/// Rejects removing the default library (`id == "default"`) or the last remaining library.
pub(crate) fn remove_library(
    service: &FontService,
    id: &str,
) -> Result<RemoveLibraryResult, ServiceError> {
    let target_id = id.trim();
    if target_id.is_empty() {
        return Err(ServiceError::InvalidTarget(
            "library id cannot be empty".into(),
        ));
    }
    if target_id == "default" {
        return Err(ServiceError::InvalidTarget(
            "cannot remove the default Library".into(),
        ));
    }

    let (removed, was_active, next_active_id) = service.update_config(|cfg, data_root| {
        if cfg.libraries.len() <= 1 {
            return Err(ServiceError::InvalidTarget(
                "cannot remove the last remaining Library".into(),
            ));
        }

        let Some(pos) = cfg.libraries.iter().position(|lib| lib.id == target_id) else {
            return Err(ServiceError::NotFound(format!(
                "library '{target_id}' not found"
            )));
        };

        let removed = cfg.libraries.remove(pos);
        let was_active =
            removed.active || cfg.active_library_id.as_deref() == Some(removed.id.as_str());

        if was_active {
            let fallback_idx = cfg
                .libraries
                .iter()
                .position(|lib| lib.id == "default")
                .unwrap_or(0);
            let fallback_id = cfg.libraries[fallback_idx].id.clone();
            for (idx, lib) in cfg.libraries.iter_mut().enumerate() {
                lib.active = idx == fallback_idx;
            }
            cfg.active_library_id = Some(fallback_id);
        }

        let next_active_id = cfg.active_library_id().map(ToOwned::to_owned);
        data_root.save_config(cfg)?;
        Ok((removed, was_active, next_active_id))
    })?;

    if was_active {
        let _ = service.scan()?;
    }

    Ok(RemoveLibraryResult {
        removed,
        active_library_id: next_active_id,
        disk_files_deleted: false,
    })
}

/// List all items currently in `<data_root>/Trash/`.
pub(crate) fn list_trash(service: &FontService) -> Result<Vec<TrashItem>, ServiceError> {
    service.with_read_db(|db| Ok(db.list_trash_items()?))
}

/// Move one or more font targets (Family names or font file paths) into `<data_root>/Trash/`.
///
/// Hard invariants:
/// 1. `Source::System` (and files under the system fonts directory) are strictly rejected and
///    reported in `skipped_system` without deactivating or moving anything.
/// 2. All eligible faces are deactivated via `activator.deactivate_persistent` AND
///    `activator.deactivate_session` **BEFORE** any file is moved on disk.
/// 3. Removing `font_files` cascades to `faces` while keeping `family_curation` intact.
pub(crate) fn move_to_trash(
    service: &FontService,
    targets: &[String],
) -> Result<MoveToTrashResult, ServiceError> {
    let resolved = resolve_targets(service.db_pool(), targets)?;
    let system_dir = service.effective_system_dir();
    let cfg = service.config_snapshot()?;

    let mut skipped_system: Vec<FaceId> = Vec::new();
    let mut eligible_targets: Vec<ActivationTarget> = Vec::new();

    for item in resolved {
        if is_protected_target_with(&item.target, system_dir.as_deref()) {
            skipped_system.push(item.target.face_id);
        } else {
            eligible_targets.push(item.target);
        }
    }

    if eligible_targets.is_empty() {
        return Ok(MoveToTrashResult {
            moved: Vec::new(),
            skipped_system,
            deactivated_count: 0,
            errors: Vec::new(),
        });
    }

    // HARD INVARIANT: Deactivate BEFORE moving any font file on disk so GDI releases file locks
    // and HKCU never retains dangling paths pointing to removed files.
    let activator: &dyn FontActivator = service.activator_ref();
    let persist_res = activator.deactivate_persistent(&eligible_targets)?;
    let session_res = activator.deactivate_session(&eligible_targets)?;

    let mut deactivated_count = 0usize;
    let mut errors = Vec::new();
    deactivated_count += persist_res.deactivated.len();
    deactivated_count += session_res.deactivated.len();
    errors.extend(persist_res.errors);
    errors.extend(session_res.errors);

    // Sync inactive state to SQLite immediately after deactivation.
    let all_eligible_ids: Vec<FaceId> =
        eligible_targets.iter().map(|t| t.face_id.clone()).collect();
    service.with_write_db(|db| {
        db.mark_faces_inactive(&all_eligible_ids)?;
        Ok(())
    })?;

    // Group eligible faces by unique font file path (TTC files contain multiple faces).
    let mut files_to_move: BTreeMap<String, Vec<ActivationTarget>> = BTreeMap::new();
    for target in eligible_targets {
        let norm = normalize_path_key(&target.face_id.path);
        files_to_move.entry(norm).or_default().push(target);
    }

    let trash_dir = service.data_root().trash_dir();
    fs::create_dir_all(&trash_dir).map_err(|source| ServiceError::Io {
        path: trash_dir.clone(),
        source,
    })?;

    let mut moved: Vec<TrashItem> = Vec::new();

    for (norm_path, faces) in files_to_move {
        let primary = &faces[0];
        let original_path = primary.face_id.path.clone();

        if !original_path.is_file() {
            errors.push(format!(
                "font file missing on disk, cannot move to Trash: {}",
                original_path.display()
            ));
            continue;
        }

        let file_size = fs::metadata(&original_path).map(|m| m.len()).unwrap_or(0);
        let id = generate_trash_id();
        let trash_filename = unique_trash_filename(&trash_dir, &id, &original_path);
        let trash_full_path = trash_dir.join(&trash_filename);

        // Actively evict any cached preview bytes for this path before moving the file on disk.
        global_font_bytes_cache().evict_path(&original_path);

        if let Err(err) = move_file_safely(&original_path, &trash_full_path) {
            errors.push(format!(
                "failed to move {} to Trash: {err}",
                original_path.display()
            ));
            continue;
        }

        let library_id = match_library_id(&original_path, &cfg);
        let family_name = primary.family.clone();
        let style_name = if faces.len() == 1 {
            primary.style.clone()
        } else {
            let styles: Vec<&str> = faces.iter().map(|f| f.style.as_str()).collect();
            styles.join(", ")
        };

        let item = TrashItem {
            id,
            trash_filename,
            original_path,
            library_id,
            family_name,
            style_name,
            trashed_at: chrono::Utc::now().to_rfc3339(),
            file_size,
        };

        service.with_write_db(|db| {
            db.insert_trash_item(&item, &trash_full_path)?;
            db.remove_indexed_file(&norm_path)?;
            Ok(())
        })?;

        moved.push(item);
    }

    Ok(MoveToTrashResult {
        moved,
        skipped_system,
        deactivated_count,
        errors,
    })
}

/// Restore one or more **Trash** items by ID back to their original paths (using collision-safe
/// renaming like `Name (restored 1).ttf` if the destination already exists) and re-index them.
pub(crate) fn restore_from_trash(
    service: &FontService,
    ids: &[String],
) -> Result<RestoreFromTrashResult, ServiceError> {
    if ids.is_empty() {
        return Err(ServiceError::InvalidTarget(
            "at least one Trash item ID is required".into(),
        ));
    }

    let items: Vec<TrashItem> = service.with_read_db(|db| {
        let mut loaded = Vec::with_capacity(ids.len());
        for raw_id in ids {
            let id = raw_id.trim();
            if id.is_empty() {
                return Err(ServiceError::InvalidTarget(
                    "Trash item ID cannot be empty".into(),
                ));
            }
            let item = db
                .get_trash_item(id)?
                .ok_or_else(|| ServiceError::NotFound(format!("trash item '{id}' not found")))?;
            loaded.push(item);
        }
        Ok(loaded)
    })?;

    let trash_dir = service.data_root().trash_dir();
    let system_dir = service.effective_system_dir();
    let user_dir = service.effective_user_dir();
    let mut result = RestoreFromTrashResult::default();

    for item in items {
        let trash_file = trash_dir.join(&item.trash_filename);
        if !trash_file.is_file() {
            result.errors.push(format!(
                "trash file missing for item '{}': {}",
                item.id,
                trash_file.display()
            ));
            continue;
        }

        let (restored_path, renamed) = resolve_restore_destination(&item.original_path);
        global_font_bytes_cache().evict_path(&trash_file);
        global_font_bytes_cache().evict_path(&restored_path);
        if let Err(err) = move_file_safely(&trash_file, &restored_path) {
            result.errors.push(format!(
                "failed to restore '{}' to {}: {err}",
                item.id,
                restored_path.display()
            ));
            continue;
        }

        let source = if is_system_font_path_with(&restored_path, system_dir.as_deref()) {
            Source::System
        } else if user_dir
            .as_deref()
            .is_some_and(|u| is_path_under_dir(&restored_path, u))
        {
            Source::User
        } else {
            Source::Library
        };

        // Read, hash, and parse the restored font file outside the writer lock; hold the writer
        // lock ONLY for deleting the trash row and upserting the parsed metadata.
        let prepared = prepare_reindexed_file(&restored_path, source);
        let index_err = service.with_write_db(|db| {
            db.delete_trash_item(&item.id)?;
            match prepared {
                Ok((file_rec, faces)) => match db.upsert_file_and_faces(&file_rec, &faces) {
                    Ok(()) => Ok(None),
                    Err(e) => Ok(Some(format!("re-index db error: {e}"))),
                },
                Err(msg) => Ok(Some(msg)),
            }
        })?;
        if let Some(msg) = index_err {
            result.errors.push(msg);
        }

        result.restored.push(RestoredTrashItem {
            id: item.id,
            family_name: item.family_name,
            style_name: item.style_name,
            original_path: item.original_path,
            restored_path,
            renamed,
        });
    }

    Ok(result)
}

/// Permanently delete selected items from `<data_root>/Trash/` and SQLite `trash_items`.
pub(crate) fn delete_from_trash_permanently(
    service: &FontService,
    ids: &[String],
) -> Result<PurgeTrashResult, ServiceError> {
    if ids.is_empty() {
        return Err(ServiceError::InvalidTarget(
            "at least one Trash item ID is required".into(),
        ));
    }

    let items: Vec<TrashItem> = service.with_read_db(|db| {
        let mut loaded = Vec::with_capacity(ids.len());
        for raw_id in ids {
            let id = raw_id.trim();
            if id.is_empty() {
                return Err(ServiceError::InvalidTarget(
                    "Trash item ID cannot be empty".into(),
                ));
            }
            let item = db
                .get_trash_item(id)?
                .ok_or_else(|| ServiceError::NotFound(format!("trash item '{id}' not found")))?;
            loaded.push(item);
        }
        Ok(loaded)
    })?;

    purge_trash_items(service, items)
}

/// Permanently delete all files from `<data_root>/Trash/` and clear `trash_items`.
pub(crate) fn empty_trash(service: &FontService) -> Result<PurgeTrashResult, ServiceError> {
    let items = list_trash(service)?;
    purge_trash_items(service, items)
}

fn purge_trash_items(
    service: &FontService,
    items: Vec<TrashItem>,
) -> Result<PurgeTrashResult, ServiceError> {
    let trash_dir = service.data_root().trash_dir();
    let mut result = PurgeTrashResult::default();

    for item in items {
        let trash_file = trash_dir.join(&item.trash_filename);
        let disk_size = fs::metadata(&trash_file)
            .map(|m| m.len())
            .unwrap_or(item.file_size);

        global_font_bytes_cache().evict_path(&trash_file);
        if trash_file.exists()
            && let Err(err) = fs::remove_file(&trash_file)
        {
            result.errors.push(format!(
                "failed to delete trash file {}: {err}",
                trash_file.display()
            ));
            continue;
        }

        service.with_write_db(|db| {
            db.delete_trash_item(&item.id)?;
            Ok(())
        })?;

        result.removed_count += 1;
        result.freed_bytes = result.freed_bytes.saturating_add(disk_size);
        result.removed_ids.push(item.id);
    }

    Ok(result)
}

fn prepare_reindexed_file(
    path: &Path,
    source: Source,
) -> Result<(ScannedFileRecord, Vec<Face>), String> {
    let bytes = fs::read(path).map_err(|e| format!("re-index read {}: {e}", path.display()))?;
    let format_hint = FontFormat::from_extension(path);
    let format = font_core::importer::detect_font_magic(&bytes, format_hint)
        .or(format_hint)
        .ok_or_else(|| format!("re-index unsupported format: {}", path.display()))?;
    let parsed_faces = parse_font_bytes(&bytes, Some(format))
        .map_err(|e| format!("re-index parse {}: {e}", path.display()))?;

    let meta = fs::metadata(path).map_err(|e| format!("re-index meta {}: {e}", path.display()))?;
    let file_size = meta.len();
    let (mtime_secs, mtime_nanos) = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| (d.as_secs() as i64, d.subsec_nanos()))
        .unwrap_or((0, 0));

    let file_hash = sha256_hex(&bytes);
    let key = normalize_path_key(path);
    let active = matches!(source, Source::System | Source::User);

    let faces: Vec<Face> = parsed_faces
        .into_iter()
        .map(|pf| Face {
            id: FaceId {
                path: path.to_path_buf(),
                index: pf.index,
            },
            source,
            format,
            family: pf.family,
            localized_family: pf.localized_family,
            style: pf.style,
            postscript_name: pf.postscript_name,
            active,
            session_only: false,
            is_variable: pf.is_variable,
            weight_class: pf.weight_class,
            is_italic: pf.is_italic,
            glyph_count: pf.glyph_count,
            char_count: pf.char_count,
            cjk_count: pf.cjk_count,
            scripts: pf.scripts,
            opentype_features: pf.opentype_features,
            copyright: pf.copyright,
            license_text: pf.license_text,
            license_url: pf.license_url,
            version: pf.version,
            designer: pf.designer,
            manufacturer: pf.manufacturer,
            file_size,
            file_hash: Some(file_hash.clone()),
            cmap_ranges: pf.cmap_ranges,
        })
        .collect();

    let file_rec = ScannedFileRecord {
        normalized_path: key,
        original_path: path.to_path_buf(),
        source,
        format,
        mtime_secs,
        mtime_nanos,
        file_size,
        file_hash: Some(file_hash),
    };
    Ok((file_rec, faces))
}

fn allocate_library_id(name: &str, existing: &[LibraryConfig]) -> String {
    let mut slug: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    while slug.contains("--") {
        slug = slug.replace("--", "-");
    }
    let slug = slug.trim_matches('-');
    let base = if slug.is_empty() {
        "library".to_owned()
    } else if slug == "default" {
        "library-default".to_owned()
    } else {
        slug.to_owned()
    };

    if !existing.iter().any(|lib| lib.id == base) {
        return base;
    }
    for n in 2u32..10_000 {
        let candidate = format!("{base}-{n}");
        if !existing.iter().any(|lib| lib.id == candidate) {
            return candidate;
        }
    }
    format!("{base}-{}", chrono::Utc::now().timestamp_millis())
}

fn match_library_id(path: &Path, config: &Config) -> Option<String> {
    config
        .libraries
        .iter()
        .find(|lib| is_path_under_dir(path, &lib.path))
        .map(|lib| lib.id.clone())
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

/// Helper to build scan sources combining explicit OS dirs (if overridden for tests) with
/// the active Library from `Config`.
pub(crate) fn resolve_scan_sources(
    config: &Config,
    custom_os_dirs: Option<&(Option<PathBuf>, Option<PathBuf>)>,
) -> Vec<font_core::scanner::ScanSourceDir> {
    if let Some((sys_dir, user_dir)) = custom_os_dirs {
        let mut dirs = Vec::new();
        if config.system.scan_system_fonts
            && let Some(sys) = sys_dir
        {
            dirs.push(font_core::scanner::ScanSourceDir {
                source: Source::System,
                path: sys.clone(),
            });
        }
        if config.system.scan_user_fonts
            && let Some(user) = user_dir
        {
            dirs.push(font_core::scanner::ScanSourceDir {
                source: Source::User,
                path: user.clone(),
            });
        }
        if let Some(active) = config.active_library() {
            dirs.push(font_core::scanner::ScanSourceDir {
                source: Source::Library,
                path: active.path.clone(),
            });
        }
        dirs
    } else {
        font_core::scanner::default_scan_sources(config)
    }
}

/// Ensure the DataRoot config always has its `active_library_id` synchronized with `lib.active`.
pub(crate) fn normalize_config_active_library(config: &mut Config, data_root: &DataRoot) {
    if config.libraries.is_empty() {
        config.libraries.push(LibraryConfig {
            id: "default".into(),
            name: "Default Library".into(),
            path: data_root.library_dir(),
            active: true,
        });
    }
    let active_id = config
        .active_library()
        .map(|l| l.id.clone())
        .unwrap_or_else(|| config.libraries[0].id.clone());
    config.active_library_id = Some(active_id.clone());
    for lib in &mut config.libraries {
        lib.active = lib.id == active_id;
    }
}
