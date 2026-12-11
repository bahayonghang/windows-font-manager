//! Pure-Rust font **Import** engine (`GLOSSARY.md`: Import).
//!
//! Copies validated **Font files** from single/multiple paths, recursive folders,
//! or `.zip` archives into a target **Library** directory:
//! - Validates content by **magic bytes** (`0x00010000`, `OTTO`, `ttcf`, `true`, `wOFF`)
//!   and SFNT/WOFF header parsing — NEVER trusts file extensions alone.
//! - Enforces strict **zip-slip** protection against `..`, absolute paths, Windows
//!   drive prefixes, and target-directory escape before writing anything.
//! - Detects filename collisions and reports them in `duplicates` without overwriting.
//! - NEVER auto-activates imported fonts.

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use walkdir::WalkDir;
use zip::ZipArchive;

use crate::activator::is_path_under_dir;
use crate::model::FontFormat;
use crate::parser::parse_font_bytes;
use crate::paths::normalize_path_key;

/// Hard upper bound per extracted ZIP entry (128 MiB) to guard against zip bombs
/// while comfortably allowing large Pan-CJK `.ttc` collections.
const MAX_ZIP_ENTRY_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum ImportError {
    #[error("target library directory error at {path}: {source}")]
    TargetDir {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// One **Font file** successfully copied into the active **Library**.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedFile {
    pub source_path: PathBuf,
    pub destination_path: PathBuf,
    pub format: FontFormat,
    pub families: Vec<String>,
    pub face_count: usize,
    pub file_size: u64,
}

/// One non-font or ignored input entry skipped during **Import**.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedEntry {
    pub source: String,
    pub reason: String,
}

/// One filename collision detected during **Import** without overwriting existing files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuplicateEntry {
    pub source: String,
    pub existing_path: PathBuf,
}

/// Structured outcome of importing files, folders, and `.zip` archives into a **Library**.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ImportReport {
    pub imported: Vec<ImportedFile>,
    pub skipped: Vec<SkippedEntry>,
    pub duplicates: Vec<DuplicateEntry>,
    pub errors: Vec<String>,
}

/// Detect a supported font container purely from its leading magic bytes.
///
/// Recognized magic bytes:
/// - `0x00010000` / `true`: TrueType (`TTF`)
/// - `OTTO`: OpenType CFF (`OTF`)
/// - `ttcf`: TrueType/OpenType Collection (`TTC`, or `OTC` if hinted)
/// - `wOFF`: WOFF 1.0 (`WOFF`)
pub fn detect_font_magic(bytes: &[u8], ext_hint: Option<FontFormat>) -> Option<FontFormat> {
    if bytes.len() < 4 {
        return None;
    }
    match &bytes[0..4] {
        [0x00, 0x01, 0x00, 0x00] | b"true" => Some(FontFormat::Ttf),
        b"OTTO" => Some(FontFormat::Otf),
        b"ttcf" => Some(match ext_hint {
            Some(FontFormat::Otc) => FontFormat::Otc,
            _ => FontFormat::Ttc,
        }),
        b"wOFF" => Some(FontFormat::Woff),
        _ => None,
    }
}

/// Return true if leading bytes match a ZIP local file header, empty archive, or spanned header.
pub fn has_zip_magic(bytes: &[u8]) -> bool {
    bytes.len() >= 4
        && matches!(
            &bytes[0..4],
            [0x50, 0x4B, 0x03, 0x04] | [0x50, 0x4B, 0x05, 0x06] | [0x50, 0x4B, 0x07, 0x08]
        )
}

/// Strictly validate a raw ZIP entry path against zip-slip attacks.
///
/// Rejects:
/// - empty names or embedded NUL bytes
/// - leading `/` or `\` (absolute paths)
/// - Windows drive prefixes (`C:\...`, `C:...`) or colons in segments
/// - any `..` traversal component (with either `/` or `\` separators)
/// - any `enclosed_name` that is `None` or contains non-normal components
/// - any destination path whose resolved location escapes `target_dir`
pub fn validate_zip_entry_destination(
    raw_name: &str,
    enclosed_name: Option<&Path>,
    target_dir: &Path,
) -> Result<PathBuf, String> {
    if raw_name.is_empty() || raw_name.contains('\0') {
        return Err(format!(
            "zip-slip rejected: invalid entry name '{raw_name}'"
        ));
    }
    if raw_name.starts_with('/') || raw_name.starts_with('\\') {
        return Err(format!(
            "zip-slip rejected: absolute path entry '{raw_name}'"
        ));
    }
    let raw_bytes = raw_name.as_bytes();
    if raw_bytes.len() >= 2 && raw_bytes[0].is_ascii_alphabetic() && raw_bytes[1] == b':' {
        return Err(format!(
            "zip-slip rejected: drive-prefixed entry '{raw_name}'"
        ));
    }
    for segment in raw_name.split(['/', '\\']) {
        if segment == ".." {
            return Err(format!(
                "zip-slip rejected: parent traversal '..' in entry '{raw_name}'"
            ));
        }
        if segment.contains(':') {
            return Err(format!(
                "zip-slip rejected: invalid drive/stream prefix ':' in entry '{raw_name}'"
            ));
        }
    }

    let Some(safe_rel) = enclosed_name else {
        return Err(format!(
            "zip-slip rejected: zip enclosed_name() rejected entry '{raw_name}'"
        ));
    };

    let mut clean_rel = PathBuf::new();
    for comp in safe_rel.components() {
        match comp {
            Component::Normal(part) => clean_rel.push(part),
            _ => {
                return Err(format!(
                    "zip-slip rejected: non-normal path component in entry '{raw_name}'"
                ));
            }
        }
    }
    if clean_rel.as_os_str().is_empty() {
        return Err(format!("zip-slip rejected: empty entry path '{raw_name}'"));
    }

    let dest = target_dir.join(&clean_rel);
    if !is_path_under_dir(&dest, target_dir) {
        return Err(format!(
            "zip-slip rejected: resolved destination escapes target library for '{raw_name}'"
        ));
    }

    // Also guard against any pre-existing symlink inside the target directory along the path.
    let mut probe = target_dir.to_path_buf();
    for comp in clean_rel.components() {
        probe.push(comp.as_os_str());
        if let Ok(meta) = fs::symlink_metadata(&probe)
            && meta.file_type().is_symlink()
        {
            return Err(format!(
                "zip-slip rejected: symlink component encountered for '{raw_name}'"
            ));
        }
    }

    Ok(dest)
}

/// Import one or more files, folders, or `.zip` archives into `target_library_dir`.
///
/// This function ONLY copies valid font files into `target_library_dir`; it never
/// modifies Windows activation state or auto-activates imported faces.
pub fn import_paths(
    inputs: &[PathBuf],
    target_library_dir: &Path,
) -> Result<ImportReport, ImportError> {
    fs::create_dir_all(target_library_dir).map_err(|source| ImportError::TargetDir {
        path: target_library_dir.to_path_buf(),
        source,
    })?;
    let canonical_target =
        fs::canonicalize(target_library_dir).unwrap_or_else(|_| target_library_dir.to_path_buf());

    let mut report = ImportReport::default();
    let mut written_keys: HashSet<String> = HashSet::new();

    for input in inputs {
        if !input.exists() {
            report
                .errors
                .push(format!("input path does not exist: {}", input.display()));
            continue;
        }

        if input.is_dir() {
            import_directory(input, &canonical_target, &mut written_keys, &mut report);
        } else if input.is_file() {
            import_single_input_file(
                input,
                None,
                &canonical_target,
                &mut written_keys,
                &mut report,
            );
        } else {
            report.skipped.push(SkippedEntry {
                source: input.display().to_string(),
                reason: "not a regular file or directory".into(),
            });
        }
    }

    Ok(report)
}

fn import_directory(
    root_dir: &Path,
    target_dir: &Path,
    written_keys: &mut HashSet<String>,
    report: &mut ImportReport,
) {
    for entry in WalkDir::new(root_dir).follow_links(false) {
        let entry = match entry {
            Ok(e) => e,
            Err(err) => {
                report.errors.push(format!(
                    "failed to walk {}: {err}",
                    err.path().unwrap_or(root_dir).display()
                ));
                continue;
            }
        };
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let rel_path = path.strip_prefix(root_dir).ok().map(Path::to_path_buf);
        import_single_input_file(path, rel_path.as_deref(), target_dir, written_keys, report);
    }
}

fn import_single_input_file(
    file_path: &Path,
    relative_under_folder: Option<&Path>,
    target_dir: &Path,
    written_keys: &mut HashSet<String>,
    report: &mut ImportReport,
) {
    if is_ignored_metadata_path(file_path) {
        report.skipped.push(SkippedEntry {
            source: file_path.display().to_string(),
            reason: "ignored system metadata file".into(),
        });
        return;
    }

    let bytes = match fs::read(file_path) {
        Ok(b) => b,
        Err(err) => {
            report
                .errors
                .push(format!("failed to read {}: {err}", file_path.display()));
            return;
        }
    };

    let is_zip_ext = file_path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("zip"));

    if is_zip_ext || has_zip_magic(&bytes) {
        import_zip_bytes(file_path, &bytes, target_dir, written_keys, report);
        return;
    }

    let ext_hint = FontFormat::from_extension(file_path);
    let Some(format) = detect_font_magic(&bytes, ext_hint) else {
        report.skipped.push(SkippedEntry {
            source: file_path.display().to_string(),
            reason: "invalid font magic bytes (not a TTF/OTF/TTC/OTC/WOFF font)".into(),
        });
        return;
    };

    let parsed = match parse_font_bytes(&bytes, Some(format)) {
        Ok(faces) => faces,
        Err(err) => {
            report.skipped.push(SkippedEntry {
                source: file_path.display().to_string(),
                reason: format!("corrupt or unsupported font data: {err}"),
            });
            return;
        }
    };

    let rel_dest = match relative_under_folder {
        Some(rel) if !rel.as_os_str().is_empty() => ensure_font_extension(rel, format),
        _ => {
            let Some(name) = file_path.file_name() else {
                report.errors.push(format!(
                    "input path has no filename: {}",
                    file_path.display()
                ));
                return;
            };
            ensure_font_extension(Path::new(name), format)
        }
    };

    let dest = target_dir.join(&rel_dest);
    if !is_path_under_dir(&dest, target_dir) {
        report.errors.push(format!(
            "destination escapes target library for {}",
            file_path.display()
        ));
        return;
    }

    write_validated_font(
        file_path.to_path_buf(),
        file_path.display().to_string(),
        dest,
        format,
        &bytes,
        &parsed,
        written_keys,
        report,
    );
}

fn import_zip_bytes(
    zip_path: &Path,
    zip_bytes: &[u8],
    target_dir: &Path,
    written_keys: &mut HashSet<String>,
    report: &mut ImportReport,
) {
    let mut archive = match ZipArchive::new(Cursor::new(zip_bytes)) {
        Ok(a) => a,
        Err(err) => {
            report.errors.push(format!(
                "failed to open zip archive {}: {err}",
                zip_path.display()
            ));
            return;
        }
    };

    for idx in 0..archive.len() {
        let mut entry = match archive.by_index(idx) {
            Ok(e) => e,
            Err(err) => {
                report.errors.push(format!(
                    "failed to read zip entry #{idx} in {}: {err}",
                    zip_path.display()
                ));
                continue;
            }
        };

        let raw_name = entry.name().to_owned();
        let source_label = format!("{}!{raw_name}", zip_path.display());

        // Check zip-slip BEFORE directory check so even malicious directory entries are flagged.
        let enclosed = entry.enclosed_name();
        let validated_dest =
            match validate_zip_entry_destination(&raw_name, enclosed.as_deref(), target_dir) {
                Ok(dest) => dest,
                Err(reason) => {
                    report.errors.push(format!("{source_label}: {reason}"));
                    continue;
                }
            };

        if entry.is_dir() {
            continue;
        }

        if is_ignored_metadata_path(&validated_dest) {
            report.skipped.push(SkippedEntry {
                source: source_label,
                reason: "ignored archive metadata entry".into(),
            });
            continue;
        }

        if entry.size() > MAX_ZIP_ENTRY_BYTES {
            report.errors.push(format!(
                "{source_label}: entry exceeds maximum allowed size ({} bytes)",
                MAX_ZIP_ENTRY_BYTES
            ));
            continue;
        }

        let mut buf = Vec::new();
        let mut limited = (&mut entry).take(MAX_ZIP_ENTRY_BYTES + 1);
        if let Err(err) = limited.read_to_end(&mut buf) {
            report
                .errors
                .push(format!("{source_label}: failed to decompress entry: {err}"));
            continue;
        }
        if buf.len() as u64 > MAX_ZIP_ENTRY_BYTES {
            report.errors.push(format!(
                "{source_label}: decompressed size exceeds limit ({MAX_ZIP_ENTRY_BYTES} bytes)"
            ));
            continue;
        }

        let ext_hint = FontFormat::from_extension(&validated_dest);
        let Some(format) = detect_font_magic(&buf, ext_hint) else {
            report.skipped.push(SkippedEntry {
                source: source_label,
                reason: "invalid font magic bytes (not a TTF/OTF/TTC/OTC/WOFF font)".into(),
            });
            continue;
        };

        let parsed = match parse_font_bytes(&buf, Some(format)) {
            Ok(faces) => faces,
            Err(err) => {
                report.skipped.push(SkippedEntry {
                    source: source_label,
                    reason: format!("corrupt or unsupported font data: {err}"),
                });
                continue;
            }
        };

        let dest = ensure_font_extension(&validated_dest, format);
        if !is_path_under_dir(&dest, target_dir) {
            report.errors.push(format!(
                "{source_label}: zip-slip rejected after extension normalization"
            ));
            continue;
        }

        write_validated_font(
            zip_path.to_path_buf(),
            source_label,
            dest,
            format,
            &buf,
            &parsed,
            written_keys,
            report,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn write_validated_font(
    source_path: PathBuf,
    source_label: String,
    dest: PathBuf,
    format: FontFormat,
    bytes: &[u8],
    parsed: &[crate::parser::ParsedFace],
    written_keys: &mut HashSet<String>,
    report: &mut ImportReport,
) {
    let dest_key = normalize_path_key(&dest);
    if dest.exists() || written_keys.contains(&dest_key) {
        report.duplicates.push(DuplicateEntry {
            source: source_label,
            existing_path: dest,
        });
        return;
    }

    if let Some(parent) = dest.parent()
        && let Err(err) = fs::create_dir_all(parent)
    {
        report.errors.push(format!(
            "failed to create directory {}: {err}",
            parent.display()
        ));
        return;
    }

    if let Err(err) = fs::write(&dest, bytes) {
        report.errors.push(format!(
            "failed to write imported font {}: {err}",
            dest.display()
        ));
        return;
    }

    written_keys.insert(dest_key);
    let families: Vec<String> = parsed
        .iter()
        .map(|f| f.family.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    report.imported.push(ImportedFile {
        source_path,
        destination_path: dest,
        format,
        families,
        face_count: parsed.len(),
        file_size: bytes.len() as u64,
    });
}

fn ensure_font_extension(path: &Path, format: FontFormat) -> PathBuf {
    if FontFormat::from_extension(path).is_some() {
        return path.to_path_buf();
    }
    let mut os = path.as_os_str().to_os_string();
    os.push(".");
    os.push(format.as_str());
    PathBuf::from(os)
}

fn is_ignored_metadata_path(path: &Path) -> bool {
    for comp in path.components() {
        if let Component::Normal(part) = comp {
            let s = part.to_string_lossy();
            if s.eq_ignore_ascii_case("__MACOSX") || s.eq_ignore_ascii_case(".DS_Store") {
                return true;
            }
        }
    }
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with("._") || n.eq_ignore_ascii_case("Thumbs.db"))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Write;
    use std::path::Path;

    use tempfile::TempDir;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    use super::{detect_font_magic, import_paths, validate_zip_entry_destination};
    use crate::model::FontFormat;
    use crate::test_fixtures::{TestFontSpec, build_ttc, build_ttf, build_woff1};

    fn make_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let file = fs::File::create(path).unwrap();
        let mut writer = ZipWriter::new(file);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, data) in entries {
            writer.start_file(*name, opts).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap();
    }

    #[test]
    fn magic_bytes_validation_recognizes_all_five_headers_and_rejects_text() {
        assert_eq!(
            detect_font_magic(&[0x00, 0x01, 0x00, 0x00, 0x00], None),
            Some(FontFormat::Ttf)
        );
        assert_eq!(
            detect_font_magic(b"true\x00\x00", None),
            Some(FontFormat::Ttf)
        );
        assert_eq!(
            detect_font_magic(b"OTTO\x00\x00", None),
            Some(FontFormat::Otf)
        );
        assert_eq!(
            detect_font_magic(b"ttcf\x00\x00", None),
            Some(FontFormat::Ttc)
        );
        assert_eq!(
            detect_font_magic(b"ttcf\x00\x00", Some(FontFormat::Otc)),
            Some(FontFormat::Otc)
        );
        assert_eq!(
            detect_font_magic(b"wOFF\x00\x00", None),
            Some(FontFormat::Woff)
        );
        assert_eq!(
            detect_font_magic(b"Hello plain text!", Some(FontFormat::Ttf)),
            None
        );
        assert_eq!(
            detect_font_magic(b"PK\x03\x04", Some(FontFormat::Ttf)),
            None
        );
        assert_eq!(detect_font_magic(b"123", None), None);
    }

    #[test]
    fn import_rejects_renamed_txt_as_ttf_and_skips_non_fonts() {
        let tmp = TempDir::new().unwrap();
        let src_dir = tmp.path().join("incoming");
        let lib_dir = tmp.path().join("library");
        fs::create_dir_all(&src_dir).unwrap();

        let fake_ttf = src_dir.join("FakeFont.ttf");
        fs::write(&fake_ttf, b"This is a plain text file renamed to .ttf!").unwrap();

        let readme = src_dir.join("README.txt");
        fs::write(&readme, b"Readme contents").unwrap();

        let real_ttf = src_dir.join("RealSans.ttf");
        fs::write(&real_ttf, build_ttf(&TestFontSpec::regular("Real Sans"))).unwrap();

        let report = import_paths(&[src_dir], &lib_dir).unwrap();
        assert_eq!(report.imported.len(), 1);
        assert_eq!(report.imported[0].families, vec!["Real Sans"]);
        assert!(lib_dir.join("RealSans.ttf").is_file());
        assert!(!lib_dir.join("FakeFont.ttf").exists());
        assert!(!lib_dir.join("README.txt").exists());
        assert_eq!(report.skipped.len(), 2);
        assert!(report.errors.is_empty());
    }

    #[test]
    fn import_handles_recursive_folders_and_multi_family_mixed_zip() {
        let tmp = TempDir::new().unwrap();
        let src_dir = tmp.path().join("drop");
        let nested_dir = src_dir.join("nested");
        let lib_dir = tmp.path().join("library");
        fs::create_dir_all(&nested_dir).unwrap();

        let alpha_bytes = build_ttf(&TestFontSpec::regular("Alpha Sans"));
        let beta_bytes = build_woff1(&TestFontSpec::regular("Beta Mono"));
        let gamma_bytes = build_ttc(&[
            TestFontSpec::regular("Gamma Serif").with_style("Regular", 400, false),
            TestFontSpec::regular("Gamma Serif").with_style("Bold", 700, false),
        ]);

        // Recursive folder file
        fs::write(nested_dir.join("Alpha.ttf"), &alpha_bytes).unwrap();

        // Multi-family mixed ZIP with nested subdirs + non-font license + __MACOSX noise
        let zip_path = tmp.path().join("mixed_pack.zip");
        make_zip(
            &zip_path,
            &[
                ("BetaFamily/Beta.woff", &beta_bytes),
                ("GammaFamily/Gamma.ttc", &gamma_bytes),
                ("OFL.txt", b"SIL Open Font License"),
                ("__MACOSX/._Beta.woff", b"appledouble garbage"),
            ],
        );

        let report = import_paths(&[src_dir, zip_path], &lib_dir).unwrap();
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        assert_eq!(report.imported.len(), 3);
        assert_eq!(report.skipped.len(), 2);

        assert!(lib_dir.join("nested").join("Alpha.ttf").is_file());
        assert!(lib_dir.join("BetaFamily").join("Beta.woff").is_file());
        assert!(lib_dir.join("GammaFamily").join("Gamma.ttc").is_file());
    }

    #[test]
    fn import_detects_duplicates_without_silently_overwriting() {
        let tmp = TempDir::new().unwrap();
        let src1 = tmp.path().join("v1");
        let src2 = tmp.path().join("v2");
        let lib_dir = tmp.path().join("library");
        fs::create_dir_all(&src1).unwrap();
        fs::create_dir_all(&src2).unwrap();

        let v1_bytes = build_ttf(&TestFontSpec::regular("Original Name"));
        let v2_bytes = build_ttf(&TestFontSpec::regular("Replacement Name"));
        let p1 = src1.join("SameFile.ttf");
        let p2 = src2.join("SameFile.ttf");
        fs::write(&p1, &v1_bytes).unwrap();
        fs::write(&p2, &v2_bytes).unwrap();

        let r1 = import_paths(&[p1], &lib_dir).unwrap();
        assert_eq!(r1.imported.len(), 1);
        assert!(r1.duplicates.is_empty());

        // Second import with colliding filename must report duplicate and keep v1 bytes intact.
        let r2 = import_paths(&[p2], &lib_dir).unwrap();
        assert!(r2.imported.is_empty());
        assert_eq!(r2.duplicates.len(), 1);
        assert_eq!(
            r2.duplicates[0].existing_path,
            fs::canonicalize(&lib_dir).unwrap().join("SameFile.ttf")
        );
        let on_disk = fs::read(lib_dir.join("SameFile.ttf")).unwrap();
        assert_eq!(on_disk, v1_bytes, "existing file must never be overwritten");
    }

    #[test]
    fn import_zip_slip_attack_is_strictly_rejected_without_writing_outside_target() {
        let tmp = TempDir::new().unwrap();
        let lib_dir = tmp.path().join("isolated_library");
        fs::create_dir_all(&lib_dir).unwrap();

        let font_bytes = build_ttf(&TestFontSpec::regular("Safe Sans"));
        let evil_bytes = build_ttf(&TestFontSpec::regular("Evil Sans"));

        let zip_path = tmp.path().join("attack.zip");
        make_zip(
            &zip_path,
            &[
                ("../../evil.ttf", &evil_bytes),
                ("../sibling_evil.ttf", &evil_bytes),
                ("sub/../../escape.ttf", &evil_bytes),
                ("/abs/evil.ttf", &evil_bytes),
                ("C:/Windows/evil_drive.ttf", &evil_bytes),
                ("legit/Safe.ttf", &font_bytes),
            ],
        );

        let report = import_paths(&[zip_path], &lib_dir).unwrap();
        assert_eq!(report.imported.len(), 1);
        assert_eq!(report.imported[0].families, vec!["Safe Sans"]);
        assert_eq!(
            report.errors.len(),
            5,
            "all 5 zip-slip payloads must be recorded as errors: {:?}",
            report.errors
        );
        assert!(!tmp.path().join("evil.ttf").exists());
        assert!(!tmp.path().join("sibling_evil.ttf").exists());
        assert!(!tmp.path().join("escape.ttf").exists());
        assert!(lib_dir.join("legit").join("Safe.ttf").is_file());

        // Direct unit check on validate_zip_entry_destination as well.
        assert!(validate_zip_entry_destination("../../evil.ttf", None, &lib_dir).is_err());
        assert!(
            validate_zip_entry_destination(
                "D:\\evil.ttf",
                Some(Path::new("D:\\evil.ttf")),
                &lib_dir
            )
            .is_err()
        );
    }
}
