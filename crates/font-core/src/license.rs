//! Automatic **License verdict** classifier (`GLOSSARY.md`: License verdict).
//!
//! Pure read-only inspection of sibling license/README files and embedded OpenType
//! `name` table metadata (`copyright`, `license_text`, `license_url`). Never writes
//! or modifies any file in user, system, or library directories.

use std::collections::{BTreeSet, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::model::{LicenseSource as ModelLicenseSource, LicenseVerdict};
use crate::paths::normalize_path_key;

/// Hard read cap per sibling license/README text file (256 KiB).
const MAX_SIBLING_FILE_BYTES: u64 = 256 * 1024;

/// Detailed provenance of a **License verdict**.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LicenseSource {
    ManualOverride,
    SiblingFile,
    EmbeddedMetadata,
    Conflict,
    #[default]
    None,
}

impl LicenseSource {
    pub fn as_str(self) -> &'static str {
        match self {
            LicenseSource::ManualOverride => "manual_override",
            LicenseSource::SiblingFile => "sibling_file",
            LicenseSource::EmbeddedMetadata => "embedded_metadata",
            LicenseSource::Conflict => "conflict",
            LicenseSource::None => "none",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "manual_override" | "manual" => LicenseSource::ManualOverride,
            "sibling_file" => LicenseSource::SiblingFile,
            "embedded_metadata" => LicenseSource::EmbeddedMetadata,
            "conflict" => LicenseSource::Conflict,
            _ => LicenseSource::None,
        }
    }

    /// Project detailed provenance onto the coarse `Auto | Manual` summary enum.
    pub fn to_model_source(self) -> ModelLicenseSource {
        match self {
            LicenseSource::ManualOverride => ModelLicenseSource::Manual,
            LicenseSource::SiblingFile
            | LicenseSource::EmbeddedMetadata
            | LicenseSource::Conflict
            | LicenseSource::None => ModelLicenseSource::Auto,
        }
    }
}

/// Complete **License verdict** outcome with provenance and human-readable evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LicenseAssessment {
    pub verdict: LicenseVerdict,
    pub source: LicenseSource,
    pub evidence: String,
}

impl Default for LicenseAssessment {
    fn default() -> Self {
        Self {
            verdict: LicenseVerdict::Unknown,
            source: LicenseSource::None,
            evidence: "No sibling license file or recognized embedded license metadata".into(),
        }
    }
}

/// Minimal per-face input required to evaluate a **Family**'s automatic license verdict.
#[derive(Debug, Clone)]
pub struct LicenseFaceInput {
    pub path: PathBuf,
    pub copyright: Option<String>,
    pub license_text: Option<String>,
    pub license_url: Option<String>,
    pub manufacturer: Option<String>,
}

/// Evaluate the automatic **License verdict** for one **Family**.
///
/// 1. Scans sibling license/README files in each face's parent directory, skipping any
///    directory present in `excluded_root_dirs` (system/user/library root folders) to
///    prevent cross-family bleed.
/// 2. If 2+ sibling files produce conflicting verdicts, conservatively returns
///    `LicenseVerdict::Unknown` with `LicenseSource::Conflict` naming the conflicting files.
/// 3. When sibling files do not decide a verdict, falls back to embedded OpenType
///    `name` table metadata (`license_text`, `license_url`, `copyright`, `manufacturer`).
pub fn assess_family_license(
    faces: &[LicenseFaceInput],
    excluded_root_dirs: &[PathBuf],
) -> LicenseAssessment {
    let excluded_keys: HashSet<String> = excluded_root_dirs
        .iter()
        .map(|p| normalize_path_key(p))
        .collect();

    // Collect eligible unique parent directories deterministically.
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut seen_dirs: HashSet<String> = HashSet::new();
    for face in faces {
        let Some(parent) = face.path.parent() else {
            continue;
        };
        if parent.as_os_str().is_empty() {
            continue;
        }
        let key = normalize_path_key(parent);
        if excluded_keys.contains(&key) {
            continue;
        }
        if seen_dirs.insert(key) {
            dirs.push(parent.to_path_buf());
        }
    }
    dirs.sort();

    // Step 1: inspect sibling license/README files (strictly read-only).
    let mut sibling_hits: Vec<(String, LicenseVerdict, &'static str)> = Vec::new();
    let mut seen_files: HashSet<String> = HashSet::new();

    for dir in &dirs {
        for path in find_sibling_license_files(dir) {
            let file_key = normalize_path_key(&path);
            if !seen_files.insert(file_key) {
                continue;
            }
            let Some(text) = read_text_file_bounded(&path) else {
                continue;
            };
            if let Some((verdict, cue)) = classify_license_text(&text) {
                let file_name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "license".into());
                sibling_hits.push((file_name, verdict, cue));
            }
        }
    }

    if !sibling_hits.is_empty() {
        let distinct_verdicts: BTreeSet<&'static str> =
            sibling_hits.iter().map(|(_, v, _)| v.as_str()).collect();
        if distinct_verdicts.len() > 1 {
            let details: Vec<String> = sibling_hits
                .iter()
                .map(|(name, verdict, _)| format!("{name} ({})", verdict.as_str()))
                .collect();
            return LicenseAssessment {
                verdict: LicenseVerdict::Unknown,
                source: LicenseSource::Conflict,
                evidence: format!(
                    "Conflicting sibling license files: {}",
                    details.join(" vs ")
                ),
            };
        }
        let (ref name, verdict, cue) = sibling_hits[0];
        return LicenseAssessment {
            verdict,
            source: LicenseSource::SiblingFile,
            evidence: format!("Sibling file {name}: {cue}"),
        };
    }

    // Step 2: fall back to embedded OpenType `name` table metadata.
    let mut embedded_hits: Vec<(&'static str, LicenseVerdict, &'static str)> = Vec::new();
    for face in faces {
        if let Some(hit) = classify_embedded_face(face) {
            embedded_hits.push(hit);
        }
    }

    if !embedded_hits.is_empty() {
        let distinct_verdicts: BTreeSet<&'static str> =
            embedded_hits.iter().map(|(_, v, _)| v.as_str()).collect();
        if distinct_verdicts.len() > 1 {
            let details: Vec<String> = embedded_hits
                .iter()
                .map(|(field, verdict, _)| format!("{field} ({})", verdict.as_str()))
                .collect();
            return LicenseAssessment {
                verdict: LicenseVerdict::Unknown,
                source: LicenseSource::Conflict,
                evidence: format!(
                    "Conflicting embedded license metadata across faces: {}",
                    details.join(" vs ")
                ),
            };
        }
        let (field, verdict, cue) = embedded_hits[0];
        return LicenseAssessment {
            verdict,
            source: LicenseSource::EmbeddedMetadata,
            evidence: format!("Embedded metadata ({field}): {cue}"),
        };
    }

    LicenseAssessment::default()
}

/// Return sorted sibling license/README file paths inside `dir` (read-only).
pub fn find_sibling_license_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut matches = Vec::new();
    for entry in read_dir.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_file() {
            continue;
        }
        let path = entry.path();
        if let Some(name) = path.file_name().and_then(|n| n.to_str())
            && is_sibling_license_filename(name)
        {
            matches.push(path);
        }
    }
    matches.sort_by(|a, b| {
        let an = a
            .file_name()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let bn = b
            .file_name()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        an.cmp(&bn).then_with(|| a.cmp(b))
    });
    matches
}

/// Check whether a filename matches the sibling license/README pattern while
/// excluding font binaries and non-text binary assets.
pub fn is_sibling_license_filename(name: &str) -> bool {
    let lower = name.to_lowercase();
    if let Some(ext) = Path::new(&lower).extension().and_then(|e| e.to_str())
        && matches!(
            ext,
            "ttf"
                | "otf"
                | "ttc"
                | "otc"
                | "woff"
                | "woff2"
                | "png"
                | "jpg"
                | "jpeg"
                | "gif"
                | "bmp"
                | "webp"
                | "pdf"
                | "zip"
                | "7z"
                | "rar"
                | "exe"
                | "dll"
                | "db"
                | "sqlite"
        )
    {
        return false;
    }

    lower.starts_with("license")
        || lower.starts_with("ofl")
        || lower.starts_with("copying")
        || lower.starts_with("readme")
        || lower.contains("license")
        || name.contains("授权")
        || name.contains("许可")
}

fn read_text_file_bounded(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut buf = Vec::new();
    file.take(MAX_SIBLING_FILE_BYTES)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.is_empty() {
        return None;
    }
    Some(decode_license_bytes(&buf))
}

fn decode_license_bytes(bytes: &[u8]) -> String {
    // Handle UTF-16LE / UTF-16BE BOMs common on Windows.
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let units: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&[lo, hi]| u16::from_le_bytes([lo, hi]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let units: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&[hi, lo]| u16::from_be_bytes([hi, lo]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    // Strip UTF-8 BOM if present.
    let utf8_slice = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    if let Ok(s) = std::str::from_utf8(utf8_slice) {
        return s.to_owned();
    }
    // Fallback to GBK for legacy Chinese Windows license text files.
    let (cow, _, _) = encoding_rs::GBK.decode(bytes);
    cow.into_owned()
}

fn classify_embedded_face(
    face: &LicenseFaceInput,
) -> Option<(&'static str, LicenseVerdict, &'static str)> {
    // Prefer dedicated license fields (`license_text`, `license_url`) before `copyright`.
    let mut primary_parts = Vec::new();
    let mut primary_field: Option<&'static str> = None;
    if let Some(ref txt) = face.license_text
        && !txt.trim().is_empty()
    {
        primary_parts.push(txt.as_str());
        primary_field = Some("license_text");
    }
    if let Some(ref url) = face.license_url
        && !url.trim().is_empty()
    {
        primary_parts.push(url.as_str());
        if primary_field.is_none() {
            primary_field = Some("license_url");
        }
    }
    if !primary_parts.is_empty() {
        let joined = primary_parts.join("\n");
        if let Some((verdict, cue)) = classify_license_text(&joined) {
            return Some((primary_field.unwrap_or("license_text"), verdict, cue));
        }
    }

    // Fallback to copyright (+ manufacturer context for paid foundry detection).
    let mut secondary_parts = Vec::new();
    if let Some(ref cp) = face.copyright
        && !cp.trim().is_empty()
    {
        secondary_parts.push(cp.as_str());
    }
    if let Some(ref mfg) = face.manufacturer
        && !mfg.trim().is_empty()
    {
        secondary_parts.push(mfg.as_str());
    }
    if !secondary_parts.is_empty() {
        let joined = secondary_parts.join("\n");
        if let Some((verdict, cue)) = classify_license_text(&joined) {
            return Some(("copyright", verdict, cue));
        }
    }

    None
}

/// Classify a license/copyright text snippet into a [`LicenseVerdict`] and matched cue.
pub fn classify_license_text(raw: &str) -> Option<(LicenseVerdict, &'static str)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_lowercase();

    // 1. Check explicit personal-use / non-commercial restrictions first so phrases like
    //    "free for personal use, commercial license required" or "个人免费、不可商用"
    //    never false-positive as FreeCommercial or Paid.
    const FREE_PERSONAL_CUES: [(&str, &str); 18] = [
        ("personal use only", "Personal Use Only"),
        ("for personal use only", "Personal Use Only"),
        ("free for personal use", "Free for Personal Use"),
        ("personal and non-commercial", "Personal / Non-Commercial"),
        ("non-commercial", "Non-Commercial"),
        ("noncommercial", "Non-Commercial"),
        ("cc by-nc", "CC BY-NC (Non-Commercial)"),
        ("by-nc", "CC BY-NC (Non-Commercial)"),
        ("个人免费", "个人免费"),
        ("仅限个人", "仅限个人使用"),
        ("个人非商用", "个人非商用"),
        ("个人使用免费", "个人使用免费"),
        ("非商用", "非商用"),
        ("不可商用", "不可商用"),
        ("禁止商用", "禁止商用"),
        ("不得商用", "不得商用"),
        ("商用需授权", "商用需授权"),
        ("商业使用需授权", "商业使用需授权"),
    ];
    for (needle, label) in FREE_PERSONAL_CUES {
        if lower.contains(needle) {
            return Some((LicenseVerdict::FreePersonal, label));
        }
    }

    // 2. Recognized permissive / open-source font licenses and explicit free-commercial cues.
    const FREE_COMMERCIAL_CUES: [(&str, &str); 32] = [
        ("sil open font license", "SIL Open Font License"),
        ("open font license", "SIL Open Font License"),
        ("ofl-1.1", "SIL OFL 1.1"),
        ("ofl 1.1", "SIL OFL 1.1"),
        ("ofl-1.0", "SIL OFL 1.0"),
        ("ofl 1.0", "SIL OFL 1.0"),
        ("scripts.sil.org/ofl", "SIL OFL URL"),
        ("openfontlicense.org", "SIL OFL URL"),
        ("apache license", "Apache-2.0"),
        ("apache-2.0", "Apache-2.0"),
        ("apache 2.0", "Apache-2.0"),
        ("apache.org/licenses/license-2.0", "Apache-2.0 URL"),
        ("mit license", "MIT License"),
        (
            "permission is hereby granted, free of charge",
            "MIT License",
        ),
        ("opensource.org/licenses/mit", "MIT License URL"),
        ("bsd-3-clause", "BSD License"),
        ("bsd-2-clause", "BSD License"),
        ("bsd license", "BSD License"),
        (
            "redistribution and use in source and binary forms",
            "BSD License",
        ),
        ("cc0", "CC0 Public Domain"),
        ("creative commons zero", "CC0 Public Domain"),
        ("creativecommons.org/publicdomain/zero", "CC0 URL"),
        ("public domain", "Public Domain"),
        ("free for commercial use", "Free for Commercial Use"),
        (
            "free for commercial and personal",
            "Free for Commercial Use",
        ),
        ("commercial use allowed", "Commercial Use Allowed"),
        ("免费商用", "免费商用"),
        ("可免费商用", "免费商用"),
        ("免费可商用", "免费商用"),
        ("可商用", "可商用"),
        ("商业免费", "商业免费"),
        ("商用免费", "商用免费"),
    ];
    let has_commercial_negation = lower.contains("not free for commercial")
        || lower.contains("no commercial use")
        || lower.contains("非免费商用")
        || lower.contains("不可免费商用");
    if !has_commercial_negation {
        for (needle, label) in FREE_COMMERCIAL_CUES {
            if lower.contains(needle) {
                return Some((LicenseVerdict::FreeCommercial, label));
            }
        }
        // GPL with explicit Font Exception.
        let has_gpl = lower.contains("gnu general public license") || lower.contains("gpl");
        let has_font_exception = lower.contains("font exception")
            || lower
                .contains("as a special exception, if you create a document which uses this font");
        if has_gpl && has_font_exception {
            return Some((LicenseVerdict::FreeCommercial, "GPL + Font Exception"));
        }
    }

    // 3. Explicit Paid / Commercial License Required cues.
    const EXPLICIT_PAID_CUES: [(&str, &str); 10] = [
        ("commercial license required", "Commercial License Required"),
        (
            "requires a commercial license",
            "Commercial License Required",
        ),
        ("commercial font license", "Commercial Font License"),
        ("purchase a license", "Purchase a License"),
        ("buy a license", "Buy a License"),
        ("paid license", "Paid License"),
        ("付费商用", "付费商用"),
        ("付费授权", "付费授权"),
        ("购买授权", "需购买授权"),
        ("商业授权字体", "商业授权字体"),
    ];
    for (needle, label) in EXPLICIT_PAID_CUES {
        if lower.contains(needle) {
            return Some((LicenseVerdict::Paid, label));
        }
    }

    // 4. "All Rights Reserved" / "版权所有" paired with known paid foundry cues.
    let has_all_rights = lower.contains("all rights reserved") || lower.contains("版权所有");
    if has_all_rights {
        const PAID_FOUNDRY_CUES: [(&str, &str); 25] = [
            ("monotype", "All Rights Reserved (Monotype)"),
            ("linotype", "All Rights Reserved (Linotype)"),
            ("adobe", "All Rights Reserved (Adobe)"),
            ("founder", "All Rights Reserved (Founder)"),
            ("方正", "版权所有 (方正)"),
            ("hanyi", "All Rights Reserved (Hanyi)"),
            ("汉仪", "版权所有 (汉仪)"),
            ("dynacomware", "All Rights Reserved (DynaComware)"),
            ("华康", "版权所有 (华康)"),
            ("morisawa", "All Rights Reserved (Morisawa)"),
            ("森泽", "版权所有 (森泽)"),
            ("fontworks", "All Rights Reserved (Fontworks)"),
            ("hoefler", "All Rights Reserved (Hoefler)"),
            ("commercial type", "All Rights Reserved (Commercial Type)"),
            ("dalton maag", "All Rights Reserved (Dalton Maag)"),
            ("klim type", "All Rights Reserved (Klim Type)"),
            ("bitstream", "All Rights Reserved (Bitstream)"),
            ("urw", "All Rights Reserved (URW)"),
            ("berthold", "All Rights Reserved (Berthold)"),
            ("microsoft corporation", "All Rights Reserved (Microsoft)"),
            ("apple inc", "All Rights Reserved (Apple)"),
            ("造字工房", "版权所有 (造字工房)"),
            ("文鼎", "版权所有 (文鼎)"),
            ("华文", "版权所有 (华文)"),
            (
                "commercial foundry",
                "All Rights Reserved (Commercial Foundry)",
            ),
        ];
        for (needle, label) in PAID_FOUNDRY_CUES {
            if lower.contains(needle) {
                return Some((LicenseVerdict::Paid, label));
            }
        }
    }

    None
}
