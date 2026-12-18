//! Incremental font directory scanner backed by `StateDb`.
//!
//! Walks System, User, and active Library directories, skipping unchanged files
//! whose `(normalized_path, mtime_secs, mtime_nanos, file_size)` match the cache,
//! skipping corrupt files with diagnostics, and pruning deleted files without
//! losing `family_curation`.

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::time::{Instant, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use thiserror::Error;
use walkdir::WalkDir;

use crate::db::{DbError, ScannedFileRecord, StateDb, StateDbPool};
use crate::license::assess_family_license;
use crate::model::{Config, Face, FaceId, FontFormat, ScanError, ScanReport, Source};
use crate::parser::parse_font_bytes;
use crate::paths::normalize_path_key;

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

/// Incrementally scan all configured source directories and persist into `StateDb`.
pub fn scan_sources(
    db: &mut StateDb,
    sources: &[ScanSourceDir],
    active_library_keys: &HashSet<String>,
) -> Result<ScanReport, ScanFailure> {
    let started = Instant::now();
    let cached = db.get_cached_files()?;
    let mut seen_keys: HashSet<String> = HashSet::new();

    let mut total_files = 0usize;
    let mut parsed_files = 0usize;
    let mut cached_files = 0usize;
    let mut errors: Vec<ScanError> = Vec::new();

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

            if let Some(prev) = cached.get(&key)
                && prev.mtime_secs == mtime_secs
                && prev.mtime_nanos == mtime_nanos
                && prev.file_size == file_size
            {
                db.update_file_active_state(&key, src_dir.source, active)?;
                cached_files += 1;
                continue;
            }

            let bytes = match fs::read(path) {
                Ok(b) => b,
                Err(e) => {
                    errors.push(ScanError {
                        path: path.to_path_buf(),
                        reason: format!("read error: {e}"),
                    });
                    continue;
                }
            };

            let parsed_faces = match parse_font_bytes(&bytes, Some(format_hint)) {
                Ok(f) => f,
                Err(e) => {
                    errors.push(ScanError {
                        path: path.to_path_buf(),
                        reason: e.to_string(),
                    });
                    continue;
                }
            };

            let file_hash = sha256_hex(&bytes);
            let faces: Vec<Face> = parsed_faces
                .into_iter()
                .map(|pf| Face {
                    id: FaceId {
                        path: path.to_path_buf(),
                        index: pf.index,
                    },
                    source: src_dir.source,
                    format: format_hint,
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
                source: src_dir.source,
                format: format_hint,
                mtime_secs,
                mtime_nanos,
                file_size,
                file_hash: Some(file_hash),
            };
            db.upsert_file_and_faces(&file_rec, &faces)?;
            parsed_files += 1;
        }
    }

    let removed_files = db.remove_missing_files(&seen_keys)?;
    let excluded_roots: Vec<PathBuf> = sources.iter().map(|s| s.path.clone()).collect();
    let family_inputs = db.load_family_license_inputs()?;
    let mut assessments = Vec::with_capacity(family_inputs.len());
    for (family, inputs) in family_inputs {
        let assessment = assess_family_license(&inputs, &excluded_roots);
        assessments.push((family, assessment));
    }
    db.upsert_auto_license_verdicts(&assessments)?;
    let counts = db.status_counts()?;
    Ok(ScanReport {
        total_files,
        parsed_files,
        cached_files,
        removed_files,
        total_faces: counts.total_faces,
        total_families: counts.total_families,
        errors,
        duration_ms: started.elapsed().as_millis() as u64,
    })
}

/// Incrementally scan all configured source directories against a [`StateDbPool`], performing
/// directory walks, font file reads, table parsing, and sibling license file inspection completely
/// outside the writer mutex so concurrent WAL readers never block.
pub fn scan_sources_pooled(
    pool: &StateDbPool,
    sources: &[ScanSourceDir],
    active_library_keys: &HashSet<String>,
) -> Result<ScanReport, ScanFailure> {
    let started = Instant::now();
    let cached = pool.with_read(|db| db.get_cached_files())?;
    let mut seen_keys: HashSet<String> = HashSet::new();
    let mut cached_updates: Vec<(String, Source, bool)> = Vec::new();

    let mut total_files = 0usize;
    let mut parsed_files = 0usize;
    let mut cached_files = 0usize;
    let mut errors: Vec<ScanError> = Vec::new();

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

            if let Some(prev) = cached.get(&key)
                && prev.mtime_secs == mtime_secs
                && prev.mtime_nanos == mtime_nanos
                && prev.file_size == file_size
            {
                cached_updates.push((key, src_dir.source, active));
                cached_files += 1;
                continue;
            }

            // Disk I/O, hashing, and font parsing happen completely outside the writer lock.
            let bytes = match fs::read(path) {
                Ok(b) => b,
                Err(e) => {
                    errors.push(ScanError {
                        path: path.to_path_buf(),
                        reason: format!("read error: {e}"),
                    });
                    continue;
                }
            };

            let parsed_faces = match parse_font_bytes(&bytes, Some(format_hint)) {
                Ok(f) => f,
                Err(e) => {
                    errors.push(ScanError {
                        path: path.to_path_buf(),
                        reason: e.to_string(),
                    });
                    continue;
                }
            };

            let file_hash = sha256_hex(&bytes);
            let faces: Vec<Face> = parsed_faces
                .into_iter()
                .map(|pf| Face {
                    id: FaceId {
                        path: path.to_path_buf(),
                        index: pf.index,
                    },
                    source: src_dir.source,
                    format: format_hint,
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
                source: src_dir.source,
                format: format_hint,
                mtime_secs,
                mtime_nanos,
                file_size,
                file_hash: Some(file_hash),
            };
            pool.with_write(|db| db.upsert_file_and_faces(&file_rec, &faces))?;
            parsed_files += 1;
        }
    }

    let removed_files = pool.with_write(|db| {
        db.batch_update_file_active_states(&cached_updates)?;
        db.remove_missing_files(&seen_keys)
    })?;

    // Load inputs via read connection and assess sibling license files outside the writer lock.
    let excluded_roots: Vec<PathBuf> = sources.iter().map(|s| s.path.clone()).collect();
    let family_inputs = pool.with_read(|db| db.load_family_license_inputs())?;
    let mut assessments = Vec::with_capacity(family_inputs.len());
    for (family, inputs) in family_inputs {
        let assessment = assess_family_license(&inputs, &excluded_roots);
        assessments.push((family, assessment));
    }
    pool.with_write(|db| db.upsert_auto_license_verdicts(&assessments))?;

    let counts = pool.with_read(|db| db.status_counts())?;
    Ok(ScanReport {
        total_files,
        parsed_files,
        cached_files,
        removed_files,
        total_faces: counts.total_faces,
        total_families: counts.total_families,
        errors,
        duration_ms: started.elapsed().as_millis() as u64,
    })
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
