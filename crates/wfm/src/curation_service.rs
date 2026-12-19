//! Service-level curation, Collection switching/merging, and exact-`FaceId`
//! Snapshot orchestration (`ADR-0004` / `ADR-0005`, Issue #9 / T08).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use font_core::activator::{
    ActivationMode, ActivationTarget, FontActivator, ResolvedDbFace, is_protected_target,
    is_system_font_path,
};
use font_core::curation::{
    CollectionRecord, CurationError, CurationList, FamilyCuration, TagRecord,
};
use font_core::db::{FaceFilter, StateDbPool};
use font_core::model::{FaceId, FontFormat, Source, TagColorKey};
use font_core::paths::normalize_path_key;
use font_core::snapshot::{
    ApplySnapshotResult, CollectionApplyResult, SAFETY_DEACTIVATE_THRESHOLD, SnapshotApplyMode,
    SnapshotFaceEntry, SnapshotList, SnapshotSummary, TakeSnapshotResult,
    read_snapshot_export_file, write_snapshot_export_file,
};
use serde::{Deserialize, Serialize};

use crate::activation::{Targets, resolve_targets};
use crate::service::ServiceError;

/// Batched curation update payload shared by CLI (`wfm curation set`) and Agent surfaces.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CurationSetRequest {
    pub family: Option<String>,
    pub favorite: Option<bool>,
    pub rating: Option<u8>,
    pub note: Option<String>,
    pub create_tags: Vec<(String, TagColorKey)>,
    pub add_tags: Vec<String>,
    pub remove_tags: Vec<String>,
    pub create_collections: Vec<String>,
    pub add_collections: Vec<String>,
    pub remove_collections: Vec<String>,
}

/// Result returned by [`apply_curation_set`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CurationSetResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub family: Option<FamilyCuration>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub created_tags: Vec<TagRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub created_collections: Vec<CollectionRecord>,
}

#[derive(Debug, Clone)]
struct LiveActiveFace {
    target: ActivationTarget,
    mode: ActivationMode,
    norm_path: String,
}

impl LiveActiveFace {
    fn to_snapshot_entry(&self) -> SnapshotFaceEntry {
        SnapshotFaceEntry {
            face_id: self.target.face_id.clone(),
            family: self.target.family.clone(),
            style: self.target.style.clone(),
        }
    }
}

/// Inspect live activator paths + DB `faces` to enumerate all currently active non-system faces.
fn collect_live_active_non_system_faces(
    db_pool: &StateDbPool,
    activator: &dyn FontActivator,
) -> Result<Vec<LiveActiveFace>, ServiceError> {
    let persistent_paths = activator.list_active_persistent_paths()?;
    let session_paths = activator.list_session_active_paths()?;

    let mut persistent_by_norm: HashMap<String, PathBuf> = HashMap::new();
    for p in persistent_paths {
        if !is_system_font_path(&p) {
            persistent_by_norm.insert(normalize_path_key(&p), p);
        }
    }
    let mut session_by_norm: HashMap<String, PathBuf> = HashMap::new();
    for p in session_paths {
        if !is_system_font_path(&p) {
            let norm = normalize_path_key(&p);
            if !persistent_by_norm.contains_key(&norm) {
                session_by_norm.insert(norm, p);
            }
        }
    }

    let (all_faces, _) = db_pool.with_read(|db| {
        Ok::<_, ServiceError>(db.list_faces(&FaceFilter::default(), usize::MAX, 0)?)
    })?;
    let mut active_faces = Vec::new();
    let mut matched_paths: HashSet<String> = HashSet::new();

    for face in all_faces {
        if !face.source.is_toggleable() || is_system_font_path(&face.id.path) {
            continue;
        }
        let norm = normalize_path_key(&face.id.path);
        let mode = if persistent_by_norm.contains_key(&norm) {
            Some(ActivationMode::Persistent)
        } else if session_by_norm.contains_key(&norm) {
            Some(ActivationMode::Session)
        } else {
            None
        };
        if let Some(mode) = mode {
            matched_paths.insert(norm.clone());
            active_faces.push(LiveActiveFace {
                target: ActivationTarget {
                    face_id: face.id,
                    family: face.family,
                    style: face.style,
                    format: face.format,
                    source: face.source,
                },
                mode,
                norm_path: norm,
            });
        }
    }

    // Preserve any active non-system path not currently indexed in `faces`.
    for (norm, path) in persistent_by_norm
        .into_iter()
        .map(|(k, p)| (k, (p, ActivationMode::Persistent)))
        .chain(
            session_by_norm
                .into_iter()
                .map(|(k, p)| (k, (p, ActivationMode::Session))),
        )
    {
        if matched_paths.contains(&norm) {
            continue;
        }
        let (path, mode) = path;
        let format = FontFormat::from_extension(&path).unwrap_or(FontFormat::Ttf);
        let family = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Font")
            .to_owned();
        active_faces.push(LiveActiveFace {
            target: ActivationTarget {
                face_id: FaceId { path, index: 0 },
                family,
                style: "Regular".into(),
                format,
                source: Source::Library,
            },
            mode,
            norm_path: norm,
        });
    }

    Ok(active_faces)
}

/// Apply a batched [`CurationSetRequest`] atomically across tags, collections, and family curation.
pub(crate) fn apply_curation_set(
    db_pool: &StateDbPool,
    req: &CurationSetRequest,
) -> Result<CurationSetResult, ServiceError> {
    let needs_family = req.favorite.is_some()
        || req.rating.is_some()
        || req.note.is_some()
        || !req.add_tags.is_empty()
        || !req.remove_tags.is_empty()
        || !req.add_collections.is_empty()
        || !req.remove_collections.is_empty();

    if needs_family
        && req
            .family
            .as_deref()
            .map(str::trim)
            .is_none_or(str::is_empty)
    {
        return Err(ServiceError::Curation(CurationError::InvalidFamily(
            "--family is required when updating favorite, rating, note, tags, or collections"
                .into(),
        )));
    }

    db_pool.with_write(|db| {
        let mut created_tags = Vec::new();
        for (tag_name, color_key) in &req.create_tags {
            created_tags.push(db.create_tag(tag_name, *color_key)?);
        }

        let mut created_collections = Vec::new();
        for col_name in &req.create_collections {
            created_collections.push(db.create_collection(col_name, None)?);
        }

        let family_result = if let Some(ref fam) = req.family {
            if let Some(fav) = req.favorite {
                db.set_favorite(fam, fav)?;
            }
            if let Some(rating) = req.rating {
                db.set_rating(fam, rating)?;
            }
            if let Some(ref note) = req.note {
                db.set_note(fam, note)?;
            }
            for tag in &req.add_tags {
                db.attach_tag(fam, tag)?;
            }
            for tag in &req.remove_tags {
                db.detach_tag(fam, tag)?;
            }
            for col in &req.add_collections {
                db.add_to_collection(col, fam)?;
            }
            for col in &req.remove_collections {
                db.remove_from_collection(col, fam)?;
            }
            Some(db.get_family_curation(fam)?)
        } else {
            None
        };

        Ok(CurationSetResult {
            family: family_result,
            created_tags,
            created_collections,
        })
    })
}

/// Read slim (`full == false`) or expanded (`full == true`) curation overview.
pub(crate) fn list_curation(
    db_pool: &StateDbPool,
    full: bool,
) -> Result<CurationList, ServiceError> {
    db_pool.with_read(|db| Ok(db.list_curation(full)?))
}

/// Take a full (live active non-system faces) or partial (`families == Some(list)`) **Snapshot**.
pub(crate) fn take_snapshot(
    db_pool: &StateDbPool,
    activator: &dyn FontActivator,
    name: &str,
    families: Option<Targets<'_>>,
    description: Option<&str>,
) -> Result<TakeSnapshotResult, ServiceError> {
    let entries: Vec<SnapshotFaceEntry> = match families {
        Some(Targets::Lookup(list)) => db_pool.with_read(|db| {
            Ok::<_, ServiceError>(db.collect_non_system_faces_for_families(list)?)
        })?,
        Some(selected) => resolve_targets(db_pool, selected)?
            .into_iter()
            .map(|face| face.target)
            .filter(|target| !is_protected_target(target))
            .map(|target| SnapshotFaceEntry {
                face_id: target.face_id,
                family: target.family,
                style: target.style,
            })
            .collect(),
        None => collect_live_active_non_system_faces(db_pool, activator)?
            .into_iter()
            .map(|f| f.to_snapshot_entry())
            .collect(),
    };
    db_pool.with_write(|db| Ok(db.save_snapshot_entries(name, &entries, description, false)?))
}

/// List stored **Snapshots** (`full == false` omits `faces`; `full == true` includes exact `FaceId`s).
pub(crate) fn list_snapshots(
    db_pool: &StateDbPool,
    full: bool,
) -> Result<SnapshotList, ServiceError> {
    db_pool.with_read(|db| Ok(db.list_snapshots(full)?))
}

/// Delete a **Snapshot** by name.
pub(crate) fn delete_snapshot(
    db_pool: &StateDbPool,
    name: &str,
) -> Result<SnapshotSummary, ServiceError> {
    db_pool.with_write(|db| Ok(db.delete_snapshot(name)?))
}

/// Export a **Snapshot** to a JSON file without holding any DB lock during disk I/O.
pub(crate) fn export_snapshot_json(
    db_pool: &StateDbPool,
    name: &str,
    path: &Path,
) -> Result<SnapshotSummary, ServiceError> {
    let snap = db_pool.with_read(|db| Ok::<_, ServiceError>(db.get_snapshot(name)?))?;
    write_snapshot_export_file(&snap, path)?;
    Ok(snap)
}

/// Import a **Snapshot** from a JSON file, parsing disk JSON outside the writer lock.
pub(crate) fn import_snapshot_json(
    db_pool: &StateDbPool,
    path: &Path,
) -> Result<TakeSnapshotResult, ServiceError> {
    let parsed = read_snapshot_export_file(path)?;
    db_pool.with_write(|db| {
        Ok(db.save_snapshot_entries(
            &parsed.name,
            &parsed.faces,
            parsed.description.as_deref(),
            parsed.is_safety,
        )?)
    })
}

/// Estimate how many currently active non-system faces a Snapshot application would deactivate.
///
/// Used for L2 bulk-deactivation gating (`>= 5` faces in `Switch` mode) prior to mutating state.
pub(crate) fn estimate_snapshot_deactivation_count(
    db_pool: &StateDbPool,
    activator: &dyn FontActivator,
    name: &str,
    mode: SnapshotApplyMode,
) -> Result<usize, ServiceError> {
    if mode != SnapshotApplyMode::Switch {
        return Ok(0);
    }
    let snapshot = db_pool.with_read(|db| Ok::<_, ServiceError>(db.get_snapshot(name)?))?;
    let live_active = collect_live_active_non_system_faces(db_pool, activator)?;
    let snap_faces = snapshot.faces.unwrap_or_default();
    let mut target_face_keys: HashSet<(String, u32)> = HashSet::new();
    let mut target_path_keys: HashSet<String> = HashSet::new();
    for entry in &snap_faces {
        let norm = normalize_path_key(&entry.face_id.path);
        target_face_keys.insert((norm.clone(), entry.face_id.index));
        target_path_keys.insert(norm);
    }
    let count = live_active
        .iter()
        .filter(|live| {
            let exact_in_target =
                target_face_keys.contains(&(live.norm_path.clone(), live.target.face_id.index));
            let path_in_target = target_path_keys.contains(&live.norm_path);
            !exact_in_target && !path_in_target
        })
        .count();
    Ok(count)
}

/// Apply an exact-`FaceId` **Snapshot** in `Switch` or `Merge` mode.
///
/// - Never activates another file merely because it shares the same **Family** name.
/// - In `Switch` mode, captures an automatic **Safety snapshot** BEFORE mutating whenever
///   any currently active non-system face will be deactivated.
/// - Records missing files on disk under `missing_files` without aborting the rest.
pub(crate) fn apply_snapshot(
    db_pool: &StateDbPool,
    activator: &dyn FontActivator,
    name: &str,
    mode: SnapshotApplyMode,
    auto_safety_snapshot: bool,
) -> Result<ApplySnapshotResult, ServiceError> {
    let live_active = collect_live_active_non_system_faces(db_pool, activator)?;
    let (snapshot, indexed_by_key) = db_pool.with_read(|db| {
        let snapshot = db.get_snapshot(name)?;
        let (all_faces, _) = db.list_faces(&FaceFilter::default(), usize::MAX, 0)?;
        let mut by_key: HashMap<(String, u32), (FontFormat, Source)> = HashMap::new();
        for f in all_faces {
            by_key.insert(
                (normalize_path_key(&f.id.path), f.id.index),
                (f.format, f.source),
            );
        }
        Ok::<_, ServiceError>((snapshot, by_key))
    })?;

    let snap_faces = snapshot.faces.unwrap_or_default();
    let live_path_keys: HashSet<String> = live_active.iter().map(|f| f.norm_path.clone()).collect();

    let mut target_face_keys: HashSet<(String, u32)> = HashSet::new();
    let mut target_path_keys: HashSet<String> = HashSet::new();
    let mut to_activate: Vec<ActivationTarget> = Vec::new();
    let mut already_active: Vec<FaceId> = Vec::new();
    let mut missing_files: Vec<FaceId> = Vec::new();

    for entry in &snap_faces {
        let norm = normalize_path_key(&entry.face_id.path);
        target_face_keys.insert((norm.clone(), entry.face_id.index));
        target_path_keys.insert(norm.clone());

        if is_system_font_path(&entry.face_id.path) {
            continue;
        }
        if !entry.face_id.path.is_file() {
            missing_files.push(entry.face_id.clone());
            continue;
        }

        let (format, source) = indexed_by_key
            .get(&(norm.clone(), entry.face_id.index))
            .copied()
            .unwrap_or_else(|| {
                (
                    FontFormat::from_extension(&entry.face_id.path).unwrap_or(FontFormat::Ttf),
                    Source::Library,
                )
            });

        let target = ActivationTarget {
            face_id: entry.face_id.clone(),
            family: entry.family.clone(),
            style: entry.style.clone(),
            format,
            source,
        };
        if is_protected_target(&target) {
            continue;
        }

        if live_path_keys.contains(&norm) {
            already_active.push(entry.face_id.clone());
        } else {
            to_activate.push(target);
        }
    }

    let mut to_deactivate_persistent: Vec<ActivationTarget> = Vec::new();
    let mut to_deactivate_session: Vec<ActivationTarget> = Vec::new();

    if mode == SnapshotApplyMode::Switch {
        for live in &live_active {
            let exact_in_target =
                target_face_keys.contains(&(live.norm_path.clone(), live.target.face_id.index));
            let path_in_target = target_path_keys.contains(&live.norm_path);
            if !exact_in_target && !path_in_target {
                match live.mode {
                    ActivationMode::Persistent => {
                        to_deactivate_persistent.push(live.target.clone())
                    }
                    ActivationMode::Session => to_deactivate_session.push(live.target.clone()),
                }
            }
        }
    }

    let mut safety_snapshot = None;
    if auto_safety_snapshot
        && (!to_deactivate_persistent.is_empty() || !to_deactivate_session.is_empty())
    {
        let prior_entries: Vec<SnapshotFaceEntry> = live_active
            .iter()
            .map(LiveActiveFace::to_snapshot_entry)
            .collect();
        let safety = db_pool.with_write(|db| {
            Ok::<_, ServiceError>(db.take_safety_snapshot(
                &prior_entries,
                Some(&format!(
                    "Automatic safety snapshot before switching to snapshot '{}'",
                    snapshot.name
                )),
            )?)
        })?;
        safety_snapshot = Some(safety.name);
    }

    let mut result = ApplySnapshotResult {
        snapshot: snapshot.name,
        mode,
        changed: false,
        activated: Vec::new(),
        deactivated: Vec::new(),
        already_active,
        missing_files,
        safety_snapshot,
        errors: Vec::new(),
    };

    if !to_deactivate_persistent.is_empty() {
        let r = activator.deactivate_persistent(&to_deactivate_persistent)?;
        result.changed |= r.changed;
        result.deactivated.extend(r.deactivated);
        result.errors.extend(r.errors);
    }
    if !to_deactivate_session.is_empty() {
        let r = activator.deactivate_session(&to_deactivate_session)?;
        result.changed |= r.changed;
        result.deactivated.extend(r.deactivated);
        result.errors.extend(r.errors);
    }
    if !result.deactivated.is_empty() {
        db_pool.with_write(|db| {
            db.mark_faces_inactive(&result.deactivated)?;
            Ok::<_, ServiceError>(())
        })?;
    }

    if !to_activate.is_empty() {
        let r = activator.activate_persistent(&to_activate)?;
        result.changed |= r.changed;
        result.activated.extend(r.activated);
        result.already_active.extend(r.already_active);
        result.errors.extend(r.errors);
        if !result.activated.is_empty() {
            db_pool.with_write(|db| {
                db.mark_faces_active(&result.activated, ActivationMode::Persistent)?;
                Ok::<_, ServiceError>(())
            })?;
        }
    }

    Ok(result)
}

/// Apply a **Collection** in `Switch` or `Merge` mode.
///
/// - `Switch`: activates non-system library faces in the collection and deactivates other
///   currently active non-system faces (capturing an automatic Safety snapshot FIRST if any
///   currently active non-system face will be deactivated).
/// - `Merge`: activates non-system library faces in the collection without deactivating others.
pub(crate) fn apply_collection(
    db_pool: &StateDbPool,
    activator: &dyn FontActivator,
    collection_name: &str,
    mode: SnapshotApplyMode,
    auto_safety_snapshot: bool,
) -> Result<CollectionApplyResult, ServiceError> {
    let live_active = collect_live_active_non_system_faces(db_pool, activator)?;
    let (collection, resolved_targets, missing_families) = db_pool.with_read(|db| {
        let collection = db.get_collection(collection_name)?;

        let mut seen_faces: HashSet<(String, u32)> = HashSet::new();
        let mut resolved_targets = Vec::new();
        let mut missing_families = Vec::new();

        for fam in &collection.families {
            let matches = db.find_faces_for_target(fam)?;
            if matches.is_empty() {
                missing_families.push(fam.clone());
                continue;
            }
            for item in matches {
                let key = (
                    normalize_path_key(&item.target.face_id.path),
                    item.target.face_id.index,
                );
                if seen_faces.insert(key) {
                    resolved_targets.push(item.target);
                }
            }
        }
        Ok::<_, ServiceError>((collection, resolved_targets, missing_families))
    })?;

    let live_path_keys: HashSet<String> = live_active.iter().map(|f| f.norm_path.clone()).collect();
    let mut target_path_keys: HashSet<String> = HashSet::new();
    let mut skipped_system: Vec<FaceId> = Vec::new();
    let mut already_active: Vec<FaceId> = Vec::new();
    let mut to_activate: Vec<ActivationTarget> = Vec::new();

    for target in resolved_targets {
        if is_protected_target(&target) {
            skipped_system.push(target.face_id);
            continue;
        }
        let norm = normalize_path_key(&target.face_id.path);
        target_path_keys.insert(norm.clone());
        if live_path_keys.contains(&norm) {
            already_active.push(target.face_id);
        } else {
            to_activate.push(target);
        }
    }

    let mut to_deactivate_persistent: Vec<ActivationTarget> = Vec::new();
    let mut to_deactivate_session: Vec<ActivationTarget> = Vec::new();
    if mode == SnapshotApplyMode::Switch {
        for live in &live_active {
            if !target_path_keys.contains(&live.norm_path) {
                match live.mode {
                    ActivationMode::Persistent => {
                        to_deactivate_persistent.push(live.target.clone())
                    }
                    ActivationMode::Session => to_deactivate_session.push(live.target.clone()),
                }
            }
        }
    }

    let mut safety_snapshot = None;
    if auto_safety_snapshot
        && (!to_deactivate_persistent.is_empty() || !to_deactivate_session.is_empty())
    {
        let prior_entries: Vec<SnapshotFaceEntry> = live_active
            .iter()
            .map(LiveActiveFace::to_snapshot_entry)
            .collect();
        let safety = db_pool.with_write(|db| {
            Ok::<_, ServiceError>(db.take_safety_snapshot(
                &prior_entries,
                Some(&format!(
                    "Automatic safety snapshot before switching to collection '{}'",
                    collection.name
                )),
            )?)
        })?;
        safety_snapshot = Some(safety.name);
    }

    let mut result = CollectionApplyResult {
        collection: collection.name,
        mode,
        changed: false,
        activated: Vec::new(),
        deactivated: Vec::new(),
        already_active,
        skipped_system,
        missing_families,
        safety_snapshot,
        errors: Vec::new(),
    };

    if !to_deactivate_persistent.is_empty() {
        let r = activator.deactivate_persistent(&to_deactivate_persistent)?;
        result.changed |= r.changed;
        result.deactivated.extend(r.deactivated);
        result.errors.extend(r.errors);
    }
    if !to_deactivate_session.is_empty() {
        let r = activator.deactivate_session(&to_deactivate_session)?;
        result.changed |= r.changed;
        result.deactivated.extend(r.deactivated);
        result.errors.extend(r.errors);
    }
    if !result.deactivated.is_empty() {
        db_pool.with_write(|db| {
            db.mark_faces_inactive(&result.deactivated)?;
            Ok::<_, ServiceError>(())
        })?;
    }

    if !to_activate.is_empty() {
        let r = activator.activate_persistent(&to_activate)?;
        result.changed |= r.changed;
        result.activated.extend(r.activated);
        result.already_active.extend(r.already_active);
        result.skipped_system.extend(r.skipped_system);
        result.errors.extend(r.errors);
        if !result.activated.is_empty() {
            db_pool.with_write(|db| {
                db.mark_faces_active(&result.activated, ActivationMode::Persistent)?;
                Ok::<_, ServiceError>(())
            })?;
        }
    }

    Ok(result)
}

/// Capture an automatic **Safety snapshot** before a bulk deactivation of
/// `>= SAFETY_DEACTIVATE_THRESHOLD` (5) currently-active non-system faces.
pub(crate) fn maybe_capture_bulk_deactivate_safety_snapshot(
    db_pool: &StateDbPool,
    activator: &dyn FontActivator,
    resolved: &[ResolvedDbFace],
) -> Result<Option<String>, ServiceError> {
    let live_active = collect_live_active_non_system_faces(db_pool, activator)?;

    let live_path_keys: HashSet<&str> = live_active.iter().map(|f| f.norm_path.as_str()).collect();
    let active_target_count = resolved
        .iter()
        .filter(|item| {
            !is_protected_target(&item.target)
                && live_path_keys.contains(normalize_path_key(&item.target.face_id.path).as_str())
        })
        .count();

    if active_target_count < SAFETY_DEACTIVATE_THRESHOLD {
        return Ok(None);
    }

    let prior_entries: Vec<SnapshotFaceEntry> = live_active
        .iter()
        .map(LiveActiveFace::to_snapshot_entry)
        .collect();
    let safety = db_pool.with_write(|db| {
        Ok::<_, ServiceError>(db.take_safety_snapshot(
            &prior_entries,
            Some(&format!(
                "Automatic safety snapshot before bulk deactivating {active_target_count} faces"
            )),
        )?)
    })?;
    Ok(Some(safety.name))
}
