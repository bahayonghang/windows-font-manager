//! Service-level font activation orchestration (`ADR-0004` / `ADR-0005`).
//!
//! Performs target resolution, DB + activator prechecks (guaranteeing `changed: false`
//! and zero Win32 calls when targets are already in the requested state), System-font
//! protection, and SQLite `active_faces` / `faces` synchronization.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use font_core::activator::{
    ActivationMode, ActivationResult, ActivationTarget, DeactivationResult, FontActivator,
    RepairRegistryReport, ResolvedDbFace, is_protected_target, is_system_font_path,
};
use font_core::db::StateDbPool;
use font_core::model::{FaceId, FontFormat, Source};
use font_core::parser::parse_font_bytes;
use font_core::paths::normalize_path_key;

use crate::service::ServiceError;

/// A catalog selection carries primary Family names. Free-form lookups also
/// accept localized names and file paths, including files outside the index.
#[derive(Clone, Copy)]
pub(crate) enum Targets<'a> {
    Lookup(&'a [String]),
    SelectedFamilies(&'a [String]),
}

impl<'a> Targets<'a> {
    pub(crate) fn names(self) -> &'a [String] {
        match self {
            Self::Lookup(names) | Self::SelectedFamilies(names) => names,
        }
    }
}

/// Resolve user/CLI/Agent target strings (Family names, localized Family names, or file paths)
/// into deduplicated [`ResolvedDbFace`] records using a read-only pool checkout, falling back
/// to disk parsing for unindexed file paths outside any DB connection.
pub(crate) fn resolve_targets(
    db: &StateDbPool,
    targets: Targets<'_>,
) -> Result<Vec<ResolvedDbFace>, ServiceError> {
    let raw_targets = targets.names();
    if raw_targets.is_empty() {
        return Err(ServiceError::InvalidTarget(
            "at least one Family name or font file path is required".into(),
        ));
    }

    let mut trimmed_targets = Vec::with_capacity(raw_targets.len());
    for raw in raw_targets {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(ServiceError::InvalidTarget(
                "target name or path cannot be empty".into(),
            ));
        }
        trimmed_targets.push(trimmed);
    }

    let db_matches: Vec<Vec<ResolvedDbFace>> = db.with_read(|conn| {
        if let Targets::SelectedFamilies(_) = targets {
            return Ok(conn.find_faces_for_families(&trimmed_targets)?);
        }
        let mut out = Vec::with_capacity(trimmed_targets.len());
        for trimmed in &trimmed_targets {
            out.push(conn.find_faces_for_target(trimmed)?);
        }
        Ok::<_, ServiceError>(out)
    })?;

    let mut seen: HashSet<(String, u32)> = HashSet::new();
    let mut resolved = Vec::new();

    for (trimmed, mut matches) in trimmed_targets.into_iter().zip(db_matches) {
        // Check before deduplication, against the same rows that will be mutated.
        // A vanished primary name must never fall through to a file path or alias.
        if let Targets::SelectedFamilies(_) = targets {
            if !matches.iter().any(|item| item.target.family == trimmed) {
                return Err(ServiceError::TargetNotFound(trimmed.to_owned()));
            }
            if matches.iter().any(|item| item.target.family != trimmed) {
                return Err(ServiceError::AmbiguousFamily(trimmed.to_owned()));
            }
        } else if matches.is_empty() {
            matches = resolve_unindexed_file_target(Path::new(trimmed))?;
        }
        if matches.is_empty() {
            return Err(ServiceError::TargetNotFound(trimmed.to_owned()));
        }

        for item in matches {
            let key = (
                normalize_path_key(&item.target.face_id.path),
                item.target.face_id.index,
            );
            if seen.insert(key) {
                resolved.push(item);
            }
        }
    }

    Ok(resolved)
}

fn resolve_unindexed_file_target(path: &Path) -> Result<Vec<ResolvedDbFace>, ServiceError> {
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let Some(format) = FontFormat::from_extension(path) else {
        return Err(ServiceError::InvalidTarget(format!(
            "unsupported font file extension: {}",
            path.display()
        )));
    };
    let bytes = fs::read(path).map_err(|e| {
        ServiceError::InvalidTarget(format!("failed to read {}: {e}", path.display()))
    })?;
    let parsed = parse_font_bytes(&bytes, Some(format)).map_err(|e| {
        ServiceError::InvalidTarget(format!("failed to parse {}: {e}", path.display()))
    })?;
    let source = if is_system_font_path(path) {
        Source::System
    } else {
        Source::Library
    };

    Ok(parsed
        .into_iter()
        .map(|pf| ResolvedDbFace {
            target: ActivationTarget {
                face_id: FaceId {
                    path: path.to_path_buf(),
                    index: pf.index,
                },
                family: pf.family,
                style: pf.style,
                format,
                source,
            },
            active: source == Source::System,
            session_only: false,
        })
        .collect())
}

/// Activate target Families or font files (persistent or session) with strict prechecking.
///
/// When all non-system targets are already in the requested active state, returns
/// `changed: false` and makes ZERO calls to `activator.activate_*`.
pub(crate) fn activate_fonts(
    db_pool: &StateDbPool,
    activator: &dyn FontActivator,
    targets: Targets<'_>,
    mode: ActivationMode,
) -> Result<ActivationResult, ServiceError> {
    let resolved = resolve_targets(db_pool, targets)?;

    let persistent_keys: HashSet<String> = activator
        .list_active_persistent_paths()?
        .into_iter()
        .map(|p| normalize_path_key(&p))
        .collect();
    let session_keys: HashSet<String> = activator
        .list_session_active_paths()?
        .into_iter()
        .map(|p| normalize_path_key(&p))
        .collect();

    let mut skipped_system: Vec<FaceId> = Vec::new();
    let mut already_active: Vec<FaceId> = Vec::new();
    let mut sync_db_persistent: Vec<FaceId> = Vec::new();
    let mut sync_db_session: Vec<FaceId> = Vec::new();
    let mut to_activate: Vec<ActivationTarget> = Vec::new();

    for item in resolved {
        if is_protected_target(&item.target) {
            skipped_system.push(item.target.face_id);
            continue;
        }
        let norm = normalize_path_key(&item.target.face_id.path);
        let in_persistent = persistent_keys.contains(&norm);
        let in_session = session_keys.contains(&norm);
        let is_already_in_target_state = match mode {
            ActivationMode::Persistent => in_persistent,
            ActivationMode::Session => in_persistent || in_session,
        };

        if is_already_in_target_state {
            // Keep DB reconciled with the activator's true activation mode.
            if in_persistent {
                if !(item.active && !item.session_only) {
                    sync_db_persistent.push(item.target.face_id.clone());
                }
            } else if !item.active {
                sync_db_session.push(item.target.face_id.clone());
            }
            already_active.push(item.target.face_id);
        } else {
            to_activate.push(item.target);
        }
    }

    if !sync_db_persistent.is_empty() || !sync_db_session.is_empty() {
        db_pool.with_write(|db| {
            if !sync_db_persistent.is_empty() {
                db.mark_faces_active(&sync_db_persistent, ActivationMode::Persistent)?;
            }
            if !sync_db_session.is_empty() {
                db.mark_faces_active(&sync_db_session, ActivationMode::Session)?;
            }
            Ok::<_, ServiceError>(())
        })?;
    }

    // Precheck short-circuit: ZERO Win32 activation calls when nothing needs changing.
    if to_activate.is_empty() {
        return Ok(ActivationResult {
            changed: false,
            activated: Vec::new(),
            already_active,
            skipped_system,
            errors: Vec::new(),
        });
    }

    let mut result = match mode {
        ActivationMode::Persistent => activator.activate_persistent(&to_activate)?,
        ActivationMode::Session => activator.activate_session(&to_activate)?,
    };

    if !result.activated.is_empty() {
        db_pool.with_write(|db| {
            db.mark_faces_active(&result.activated, mode)?;
            Ok::<_, ServiceError>(())
        })?;
    }

    // Merge prechecked already_active and skipped_system into the returned result.
    let mut merged_already = already_active;
    merged_already.extend(result.already_active);
    result.already_active = merged_already;

    let mut merged_skipped = skipped_system;
    merged_skipped.extend(result.skipped_system);
    result.skipped_system = merged_skipped;

    Ok(result)
}

/// Deactivate target Families or font files (persistent or session) with strict prechecking.
///
/// When all non-system targets are already inactive, returns `changed: false` and makes
/// ZERO calls to `activator.deactivate_*`.
pub(crate) fn deactivate_fonts(
    db_pool: &StateDbPool,
    activator: &dyn FontActivator,
    resolved: Vec<ResolvedDbFace>,
) -> Result<DeactivationResult, ServiceError> {
    let persistent_keys: HashSet<String> = activator
        .list_active_persistent_paths()?
        .into_iter()
        .map(|p| normalize_path_key(&p))
        .collect();
    let session_keys: HashSet<String> = activator
        .list_session_active_paths()?
        .into_iter()
        .map(|p| normalize_path_key(&p))
        .collect();

    let mut skipped_system: Vec<FaceId> = Vec::new();
    let mut already_inactive: Vec<FaceId> = Vec::new();
    let mut sync_db_inactive: Vec<FaceId> = Vec::new();
    let mut to_deactivate_persistent: Vec<ActivationTarget> = Vec::new();
    let mut to_deactivate_session: Vec<ActivationTarget> = Vec::new();

    for item in resolved {
        if is_protected_target(&item.target) {
            skipped_system.push(item.target.face_id);
            continue;
        }
        let norm = normalize_path_key(&item.target.face_id.path);
        if persistent_keys.contains(&norm) {
            to_deactivate_persistent.push(item.target);
        } else if session_keys.contains(&norm) {
            to_deactivate_session.push(item.target);
        } else {
            if item.active {
                sync_db_inactive.push(item.target.face_id.clone());
            }
            already_inactive.push(item.target.face_id);
        }
    }

    if !sync_db_inactive.is_empty() {
        db_pool.with_write(|db| {
            db.mark_faces_inactive(&sync_db_inactive)?;
            Ok::<_, ServiceError>(())
        })?;
    }

    // Precheck short-circuit: ZERO Win32 deactivation calls when nothing is active.
    if to_deactivate_persistent.is_empty() && to_deactivate_session.is_empty() {
        return Ok(DeactivationResult {
            changed: false,
            deactivated: Vec::new(),
            already_inactive,
            skipped_system,
            compacted_entries: Vec::new(),
            errors: Vec::new(),
        });
    }

    let mut combined = DeactivationResult {
        changed: false,
        deactivated: Vec::new(),
        already_inactive,
        skipped_system,
        compacted_entries: Vec::new(),
        errors: Vec::new(),
    };

    if !to_deactivate_persistent.is_empty() {
        let r = activator.deactivate_persistent(&to_deactivate_persistent)?;
        combined.changed |= r.changed;
        combined.deactivated.extend(r.deactivated);
        combined.already_inactive.extend(r.already_inactive);
        combined.skipped_system.extend(r.skipped_system);
        combined.compacted_entries.extend(r.compacted_entries);
        combined.errors.extend(r.errors);
    }

    if !to_deactivate_session.is_empty() {
        let r = activator.deactivate_session(&to_deactivate_session)?;
        combined.changed |= r.changed;
        combined.deactivated.extend(r.deactivated);
        combined.already_inactive.extend(r.already_inactive);
        combined.skipped_system.extend(r.skipped_system);
        combined.compacted_entries.extend(r.compacted_entries);
        combined.errors.extend(r.errors);
    }

    if !combined.deactivated.is_empty() {
        db_pool.with_write(|db| {
            db.mark_faces_inactive(&combined.deactivated)?;
            Ok::<_, ServiceError>(())
        })?;
    }

    Ok(combined)
}

/// Re-load persistent non-system HKCU fonts into GDI on startup and sync SQLite `active_faces`.
pub(crate) fn reconcile_startup(
    db_pool: &StateDbPool,
    activator: &dyn FontActivator,
) -> Result<Vec<PathBuf>, ServiceError> {
    let active_paths = activator.reconcile_startup()?;
    db_pool.with_write(|db| {
        db.sync_reconciled_persistent_paths(&active_paths)?;
        Ok::<_, ServiceError>(())
    })?;
    Ok(active_paths)
}

/// Inspect or repair HKCU font registry entries, writing a backup into `backups_dir` on apply.
pub(crate) fn repair_registry(
    db_pool: &StateDbPool,
    activator: &dyn FontActivator,
    backups_dir: &Path,
    dry_run: bool,
) -> Result<RepairRegistryReport, ServiceError> {
    let report = activator.repair_registry(dry_run, backups_dir)?;
    if !dry_run && report.applied_count > 0 {
        let live_persistent = activator.list_active_persistent_paths()?;
        db_pool.with_write(|db| {
            db.sync_reconciled_persistent_paths(&live_persistent)?;
            Ok::<_, ServiceError>(())
        })?;
    }
    Ok(report)
}

/// Unload all session-activated fonts and clear session activation rows in SQLite.
pub(crate) fn cleanup_session_activations(
    db_pool: &StateDbPool,
    activator: &dyn FontActivator,
) -> Result<usize, ServiceError> {
    let count = activator.cleanup_session_activations()?;
    db_pool.with_write(|db| {
        let _ = db.clear_session_activations_db()?;
        Ok::<_, ServiceError>(())
    })?;
    Ok(count)
}
