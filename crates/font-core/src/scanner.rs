//! Incremental font directory scanner backed by `StateDb`.
//!
//! Walks System, User, and active Library directories in two phases:
//! 1. In-memory cache reconciliation against `(normalized_path, mtime_secs, mtime_nanos, file_size, source, active)`
//!    with zero SQLite writes for unchanged warm files.
//! 2. Controlled multi-core parallel parsing (`2..=8` workers, skipping whole-file SHA-256)
//!    outside the writer lock, committing parsed faces in short batches and incrementally
//!    evaluating automatic **License verdicts** only for affected **Families**.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Instant, UNIX_EPOCH};

use thiserror::Error;
use walkdir::WalkDir;

use crate::db::{CachedScanFile, DbCounts, DbError, ScannedFileRecord, StateDb, StateDbPool};
use crate::license::{LicenseAssessment, LicenseFaceInput, assess_family_license};
use crate::model::{Config, Face, FaceId, FontFormat, ScanError, ScanReport, Source};
use crate::parser::parse_font_bytes;
use crate::paths::normalize_path_key;

/// Number of newly parsed **Font files** committed per short SQLite write transaction.
pub const SCAN_WRITE_BATCH_SIZE: usize = 32;

/// Live progress snapshot emitted during a two-phase incremental scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ScanProgress {
    pub processed_files: usize,
    pub total_files: usize,
    pub parsed_files: usize,
    pub cached_files: usize,
    pub batch_committed: bool,
}

/// One directory to scan, tagged with its **Source**.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanSourceDir {
    pub source: Source,
    pub path: PathBuf,
}

#[derive(Debug, Error)]
pub enum ScanFailure {
    #[error("database error during scan: {0}")]
    Db(#[from] DbError),
}

/// Build default scan directories from `Config` and OS environment variables.
pub fn default_scan_sources(config: &Config) -> Vec<ScanSourceDir> {
    let mut dirs = Vec::new();
    if config.system.scan_system_fonts
        && let Some(sys) = system_fonts_dir()
    {
        dirs.push(ScanSourceDir {
            source: Source::System,
            path: sys,
        });
    }
    if config.system.scan_user_fonts
        && let Some(user) = user_fonts_dir()
    {
        dirs.push(ScanSourceDir {
            source: Source::User,
            path: user,
        });
    }
    for lib in &config.libraries {
        if lib.active {
            dirs.push(ScanSourceDir {
                source: Source::Library,
                path: lib.path.clone(),
            });
        }
    }
    dirs
}

fn system_fonts_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        let root = std::env::var_os("SystemRoot")
            .or_else(|| std::env::var_os("WINDIR"))
            .map(PathBuf::from)?;
        Some(root.join("Fonts"))
    } else {
        None
    }
}

fn user_fonts_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
        Some(local.join("Microsoft").join("Windows").join("Fonts"))
    } else {
        None
    }
}

trait ScanStorage {
    fn read_cached_scan_files(&self) -> Result<HashMap<String, CachedScanFile>, DbError>;
    fn commit_parsed_batch(
        &mut self,
        batch: &[(ScannedFileRecord, Vec<Face>)],
    ) -> Result<(), DbError>;
    fn reconcile_cached_and_missing(
        &mut self,
        updates: &[(String, Source, bool)],
        missing_keys: &[String],
    ) -> Result<usize, DbError>;
    fn load_license_inputs(
        &self,
        families: &BTreeSet<String>,
    ) -> Result<HashMap<String, Vec<LicenseFaceInput>>, DbError>;
    fn save_license_verdicts(
        &mut self,
        assessments: &[(String, LicenseAssessment)],
    ) -> Result<(), DbError>;
    fn read_status_counts(&self) -> Result<DbCounts, DbError>;
}

impl ScanStorage for StateDb {
    fn read_cached_scan_files(&self) -> Result<HashMap<String, CachedScanFile>, DbError> {
        self.get_cached_scan_files()
    }

    fn commit_parsed_batch(
        &mut self,
        batch: &[(ScannedFileRecord, Vec<Face>)],
    ) -> Result<(), DbError> {
        self.batch_upsert_files_and_faces(batch)
    }

    fn reconcile_cached_and_missing(
        &mut self,
        updates: &[(String, Source, bool)],
        missing_keys: &[String],
    ) -> Result<usize, DbError> {
        self.batch_update_file_active_states(updates)?;
        self.remove_files_by_keys(missing_keys)
    }

    fn load_license_inputs(
        &self,
        families: &BTreeSet<String>,
    ) -> Result<HashMap<String, Vec<LicenseFaceInput>>, DbError> {
        self.load_family_license_inputs_for_families(families)
    }

    fn save_license_verdicts(
        &mut self,
        assessments: &[(String, LicenseAssessment)],
    ) -> Result<(), DbError> {
        self.upsert_auto_license_verdicts(assessments)
    }

    fn read_status_counts(&self) -> Result<DbCounts, DbError> {
        self.status_counts()
    }
}

impl ScanStorage for &StateDbPool {
    fn read_cached_scan_files(&self) -> Result<HashMap<String, CachedScanFile>, DbError> {
        self.with_read(|db| db.get_cached_scan_files())
    }

    fn commit_parsed_batch(
        &mut self,
        batch: &[(ScannedFileRecord, Vec<Face>)],
    ) -> Result<(), DbError> {
        self.with_write(|db| db.batch_upsert_files_and_faces(batch))
    }

    fn reconcile_cached_and_missing(
        &mut self,
        updates: &[(String, Source, bool)],
        missing_keys: &[String],
    ) -> Result<usize, DbError> {
        self.with_write(|db| {
            db.batch_update_file_active_states(updates)?;
            db.remove_files_by_keys(missing_keys)
        })
    }

    fn load_license_inputs(
        &self,
        families: &BTreeSet<String>,
    ) -> Result<HashMap<String, Vec<LicenseFaceInput>>, DbError> {
        self.with_read(|db| db.load_family_license_inputs_for_families(families))
    }

    fn save_license_verdicts(
        &mut self,
        assessments: &[(String, LicenseAssessment)],
    ) -> Result<(), DbError> {
        self.with_write(|db| db.upsert_auto_license_verdicts(assessments))
    }

    fn read_status_counts(&self) -> Result<DbCounts, DbError> {
        self.with_read(|db| db.status_counts())
    }
}

/// Incrementally scan all configured source directories and persist into `StateDb`.
pub fn scan_sources(
    db: &mut StateDb,
    sources: &[ScanSourceDir],
    active_library_keys: &HashSet<String>,
) -> Result<ScanReport, ScanFailure> {
    execute_two_phase_scan(db, sources, active_library_keys, |_| {})
}

/// Incrementally scan all configured source directories against a [`StateDbPool`], performing
/// directory walks, font file reads, table parsing, and sibling license file inspection completely
/// outside the writer mutex so concurrent WAL readers never block.
pub fn scan_sources_pooled(
    pool: &StateDbPool,
    sources: &[ScanSourceDir],
    active_library_keys: &HashSet<String>,
) -> Result<ScanReport, ScanFailure> {
    scan_sources_pooled_with_progress(pool, sources, active_library_keys, |_| {})
}

/// Incrementally scan all configured source directories against a [`StateDbPool`] with real-time
/// [`ScanProgress`] notifications (`processed_files` monotonically non-decreasing to `total_files`).
pub fn scan_sources_pooled_with_progress(
    pool: &StateDbPool,
    sources: &[ScanSourceDir],
    active_library_keys: &HashSet<String>,
    on_progress: impl FnMut(ScanProgress),
) -> Result<ScanReport, ScanFailure> {
    let mut storage = pool;
    execute_two_phase_scan(&mut storage, sources, active_library_keys, on_progress)
}

struct PendingParseJob {
    seq: usize,
    normalized_path: String,
    path: PathBuf,
    source: Source,
    format_hint: FontFormat,
    mtime_secs: i64,
    mtime_nanos: u32,
    file_size: u64,
    active: bool,
}

struct WalkPlan {
    total_files: usize,
    cached_files: usize,
    metadata_failed_files: usize,
    cached_updates: Vec<(String, Source, bool)>,
    missing_keys: Vec<String>,
    to_parse: Vec<PendingParseJob>,
    affected_families: BTreeSet<String>,
    errors: Vec<ScanError>,
}

fn build_walk_plan(
    cached: HashMap<String, CachedScanFile>,
    sources: &[ScanSourceDir],
    active_library_keys: &HashSet<String>,
) -> WalkPlan {
    let mut seen_keys: HashSet<String> = HashSet::with_capacity(cached.len());
    let mut cached_updates: Vec<(String, Source, bool)> = Vec::new();
    let mut to_parse: Vec<PendingParseJob> = Vec::new();
    let mut affected_families: BTreeSet<String> = BTreeSet::new();
    let mut errors: Vec<ScanError> = Vec::new();

    let mut total_files = 0usize;
    let mut cached_files = 0usize;
    let mut metadata_failed_files = 0usize;

    for src_dir in sources {
        if !src_dir.path.exists() {
            continue;
        }
        for entry in WalkDir::new(&src_dir.path).follow_links(false) {
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    errors.push(ScanError {
                        path: e.path().unwrap_or(&src_dir.path).to_path_buf(),
                        reason: e.to_string(),
                    });
                    continue;
                }
            };

            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path();
            let Some(format_hint) = FontFormat::from_extension(path) else {
                continue;
            };

            let key = normalize_path_key(path);
            if !seen_keys.insert(key.clone()) {
                continue;
            }
            total_files += 1;

            let meta = match entry.metadata() {
                Ok(m) => m,
                Err(e) => {
                    metadata_failed_files += 1;
                    errors.push(ScanError {
                        path: path.to_path_buf(),
                        reason: format!("metadata error: {e}"),
                    });
                    continue;
                }
            };

            let file_size = meta.len();
            let (mtime_secs, mtime_nanos) = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| (d.as_secs() as i64, d.subsec_nanos()))
                .unwrap_or((0, 0));

            let active = match src_dir.source {
                Source::System | Source::User => true,
                Source::Library => active_library_keys.contains(&key),
            };

            if let Some(prev) = cached.get(&key) {
                if prev.mtime_secs == mtime_secs
                    && prev.mtime_nanos == mtime_nanos
                    && prev.file_size == file_size
                {
                    if !prev.matches_source_and_active(src_dir.source, active) {
                        cached_updates.push((key, src_dir.source, active));
                    }
                    cached_files += 1;
                    continue;
                }
                affected_families.extend(prev.families.iter().cloned());
            }

            let seq = to_parse.len();
            to_parse.push(PendingParseJob {
                seq,
                normalized_path: key,
                path: path.to_path_buf(),
                source: src_dir.source,
                format_hint,
                mtime_secs,
                mtime_nanos,
                file_size,
                active,
            });
        }
    }

    let missing_keys: Vec<String> = cached
        .into_iter()
        .filter(|(k, _)| !seen_keys.contains(k))
        .map(|(k, prev)| {
            affected_families.extend(prev.families);
            k
        })
        .collect();

    WalkPlan {
        total_files,
        cached_files,
        metadata_failed_files,
        cached_updates,
        missing_keys,
        to_parse,
        affected_families,
        errors,
    }
}

fn execute_two_phase_scan<S: ScanStorage>(
    storage: &mut S,
    sources: &[ScanSourceDir],
    active_library_keys: &HashSet<String>,
    mut on_progress: impl FnMut(ScanProgress),
) -> Result<ScanReport, ScanFailure> {
    let started = Instant::now();
    let cached = storage.read_cached_scan_files()?;
    let mut plan = build_walk_plan(cached, sources, active_library_keys);
    let total_files = plan.total_files;
    let cached_files = plan.cached_files;
    let base_processed = cached_files + plan.metadata_failed_files;
    let mut parsed_files = 0usize;

    // Emit initial post-reconciliation snapshot so UI immediately knows exact `total_files`.
    on_progress(ScanProgress {
        processed_files: base_processed,
        total_files,
        parsed_files: 0,
        cached_files,
        batch_committed: false,
    });

    if !plan.to_parse.is_empty() {
        let jobs = &plan.to_parse;
        let total_jobs = jobs.len();
        let avail = std::thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(4);
        let worker_count = avail.clamp(2, 8).min(total_jobs);
        let chan_cap = (worker_count * 2).max(4);
        let (tx, rx) = mpsc::sync_channel::<(
            usize,
            Result<(ScannedFileRecord, Vec<Face>), ScanError>,
        )>(chan_cap);
        let next_idx = AtomicUsize::new(0);
        let mut parse_errors: Vec<(usize, ScanError)> = Vec::new();

        std::thread::scope(|scope| -> Result<(), DbError> {
            for _ in 0..worker_count {
                let worker_tx = tx.clone();
                let next_idx_ref = &next_idx;
                scope.spawn(move || {
                    loop {
                        let idx = next_idx_ref.fetch_add(1, Ordering::Relaxed);
                        if idx >= total_jobs {
                            break;
                        }
                        let job = &jobs[idx];
                        let outcome = parse_font_job(job);
                        if worker_tx.send((job.seq, outcome)).is_err() {
                            break;
                        }
                    }
                });
            }
            drop(tx);

            let mut batch: Vec<(ScannedFileRecord, Vec<Face>)> =
                Vec::with_capacity(SCAN_WRITE_BATCH_SIZE);
            let mut completed_jobs = 0usize;

            for (seq, outcome) in rx {
                completed_jobs += 1;
                let current_processed = base_processed + completed_jobs;
                let is_last_job = completed_jobs == total_jobs;

                match outcome {
                    Ok((file_rec, faces)) => {
                        parsed_files += 1;
                        for face in &faces {
                            plan.affected_families.insert(face.family.clone());
                        }
                        batch.push((file_rec, faces));
                    }
                    Err(err) => {
                        parse_errors.push((seq, err));
                    }
                }

                let should_flush =
                    batch.len() >= SCAN_WRITE_BATCH_SIZE || (is_last_job && !batch.is_empty());
                if should_flush {
                    storage.commit_parsed_batch(&batch)?;
                    batch.clear();
                    on_progress(ScanProgress {
                        processed_files: current_processed,
                        total_files,
                        parsed_files,
                        cached_files,
                        batch_committed: true,
                    });
                } else {
                    on_progress(ScanProgress {
                        processed_files: current_processed,
                        total_files,
                        parsed_files,
                        cached_files,
                        batch_committed: false,
                    });
                }
            }

            if !batch.is_empty() {
                storage.commit_parsed_batch(&batch)?;
                on_progress(ScanProgress {
                    processed_files: total_files,
                    total_files,
                    parsed_files,
                    cached_files,
                    batch_committed: true,
                });
            }
            Ok(())
        })?;

        parse_errors.sort_by_key(|(seq, _)| *seq);
        plan.errors
            .extend(parse_errors.into_iter().map(|(_, err)| err));
    }

    let mut tail_mutated = false;
    let removed_files = if !plan.cached_updates.is_empty() || !plan.missing_keys.is_empty() {
        tail_mutated = true;
        storage.reconcile_cached_and_missing(&plan.cached_updates, &plan.missing_keys)?
    } else {
        0
    };

    if !plan.affected_families.is_empty() {
        let excluded_roots: Vec<PathBuf> = sources.iter().map(|s| s.path.clone()).collect();
        let family_inputs = storage.load_license_inputs(&plan.affected_families)?;
        if !family_inputs.is_empty() {
            let mut assessments = Vec::with_capacity(family_inputs.len());
            for (family, inputs) in family_inputs {
                let assessment = assess_family_license(&inputs, &excluded_roots);
                assessments.push((family, assessment));
            }
            storage.save_license_verdicts(&assessments)?;
            tail_mutated = true;
        }
    }

    if plan.to_parse.is_empty() && tail_mutated {
        on_progress(ScanProgress {
            processed_files: total_files,
            total_files,
            parsed_files,
            cached_files,
            batch_committed: true,
        });
    }

    let counts = storage.read_status_counts()?;
    Ok(ScanReport {
        total_files,
        parsed_files,
        cached_files,
        removed_files,
        total_faces: counts.total_faces,
        total_families: counts.total_families,
        errors: plan.errors,
        duration_ms: started.elapsed().as_millis() as u64,
    })
}

fn parse_font_job(job: &PendingParseJob) -> Result<(ScannedFileRecord, Vec<Face>), ScanError> {
    // Read file into memory and release the OS file handle immediately upon return.
    let bytes = fs::read(&job.path).map_err(|e| ScanError {
        path: job.path.clone(),
        reason: format!("read error: {e}"),
    })?;

    let parsed_faces = parse_font_bytes(&bytes, Some(job.format_hint)).map_err(|e| ScanError {
        path: job.path.clone(),
        reason: e.to_string(),
    })?;

    // Explicitly free potentially multi-megabyte raw font bytes before sending parsed structs.
    drop(bytes);

    Ok(build_scanned_file_and_faces(
        job.normalized_path.clone(),
        &job.path,
        job.source,
        job.format_hint,
        job.active,
        job.mtime_secs,
        job.mtime_nanos,
        job.file_size,
        parsed_faces,
    ))
}

/// Assemble a [`ScannedFileRecord`] and its indexed [`Face`] records from parsed font tables.
#[allow(clippy::too_many_arguments)]
pub fn build_scanned_file_and_faces(
    normalized_path: String,
    original_path: &std::path::Path,
    source: Source,
    format: FontFormat,
    active: bool,
    mtime_secs: i64,
    mtime_nanos: u32,
    file_size: u64,
    parsed_faces: Vec<crate::parser::ParsedFace>,
) -> (ScannedFileRecord, Vec<Face>) {
    let faces: Vec<Face> = parsed_faces
        .into_iter()
        .map(|pf| Face {
            id: FaceId {
                path: original_path.to_path_buf(),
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
            file_hash: None,
            cmap_ranges: pf.cmap_ranges,
        })
        .collect();

    let file_rec = ScannedFileRecord {
        normalized_path,
        original_path: original_path.to_path_buf(),
        source,
        format,
        mtime_secs,
        mtime_nanos,
        file_size,
        file_hash: None,
    };

    (file_rec, faces)
}
