//! Pure-Rust font metadata, `name` table (Unicode + legacy CJK), `cmap`, and WOFF1 parser.
//!
//! Uses `read-fonts` and `skrifa` for SFNT/TTC parsing, `flate2` for WOFF1
//! zlib decompression, and `encoding_rs` for legacy GBK/Big5/Shift_JIS/EUC-KR
//! `name` records.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::path::Path;

use flate2::read::ZlibDecoder;
use read_fonts::tables::head::MacStyle;
use read_fonts::tables::name::{Name, NameId, NameRecord};
use read_fonts::tables::os2::SelectionFlags;
use read_fonts::{FileRef, FontRef, Offset, TableProvider};
use skrifa::charmap::Charmap;
use thiserror::Error;

use crate::model::FontFormat;

const WOFF1_MAGIC: &[u8; 4] = b"wOFF";

#[derive(Debug, Error)]
pub enum ParseError {
    #[error("failed to read font file: {0}")]
    Io(#[from] std::io::Error),
    #[error("unsupported or unrecognized font format")]
    UnsupportedFormat,
    #[error("invalid WOFF1 container: {0}")]
    InvalidWoff1(String),
    #[error("invalid SFNT/OpenType data: {0}")]
    InvalidFont(String),
    #[error("font container contains no valid faces")]
    EmptyCollection,
}

/// Pure metadata extracted from one **Face** inside a **Font file**.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedFace {
    pub index: u32,
    pub family: String,
    pub localized_family: Option<String>,
    pub style: String,
    pub postscript_name: Option<String>,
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
    pub cmap_ranges: Vec<(u32, u32)>,
}

/// Parse a font file on disk, detecting container format and extracting every face.
pub fn parse_font_file(path: &Path) -> Result<(FontFormat, Vec<ParsedFace>), ParseError> {
    let format_hint = FontFormat::from_extension(path);
    let bytes = fs::read(path)?;
    let format = detect_format(&bytes, format_hint)?;
    let faces = parse_font_bytes(&bytes, Some(format))?;
    Ok((format, faces))
}

/// Parse raw font bytes (`.ttf`, `.otf`, `.ttc`, `.otc`, or `.woff`).
pub fn parse_font_bytes(
    bytes: &[u8],
    format_hint: Option<FontFormat>,
) -> Result<Vec<ParsedFace>, ParseError> {
    if bytes.len() < 12 {
        return Err(ParseError::InvalidFont(
            "file too small (< 12 bytes)".into(),
        ));
    }

    let sfnt_bytes = unwrap_sfnt_bytes(bytes)?;

    let _format = detect_format(bytes, format_hint)?;
    let file_ref = FileRef::new(&sfnt_bytes).map_err(|e| ParseError::InvalidFont(e.to_string()))?;

    let mut out = Vec::new();
    match file_ref {
        FileRef::Font(font) => {
            out.push(extract_face(&font, 0)?);
        }
        FileRef::Collection(collection) => {
            let count = collection.len();
            if count == 0 {
                return Err(ParseError::EmptyCollection);
            }
            for idx in 0..count {
                let font = collection
                    .get(idx)
                    .map_err(|e| ParseError::InvalidFont(format!("face {idx}: {e}")))?;
                out.push(extract_face(&font, idx)?);
            }
        }
    }

    if out.is_empty() {
        return Err(ParseError::EmptyCollection);
    }
    Ok(out)
}

fn detect_format(bytes: &[u8], hint: Option<FontFormat>) -> Result<FontFormat, ParseError> {
    if bytes.len() < 4 {
        return Err(ParseError::UnsupportedFormat);
    }
    match &bytes[0..4] {
        b"wOFF" => Ok(FontFormat::Woff),
        b"OTTO" => Ok(FontFormat::Otf),
        b"ttcf" => Ok(match hint {
            Some(FontFormat::Otc) => FontFormat::Otc,
            _ => FontFormat::Ttc,
        }),
        [0x00, 0x01, 0x00, 0x00] | b"true" => Ok(FontFormat::Ttf),
        _ => Err(ParseError::UnsupportedFormat),
    }
}

/// Unwrap a font container into raw SFNT/TTC bytes, decompressing WOFF 1.0 when needed.
pub(crate) fn unwrap_sfnt_bytes(bytes: &[u8]) -> Result<Cow<'_, [u8]>, ParseError> {
    if bytes.len() < 12 {
        return Err(ParseError::InvalidFont(
            "file too small (< 12 bytes)".into(),
        ));
    }
    if &bytes[0..4] == WOFF1_MAGIC {
        Ok(Cow::Owned(decompress_woff1(bytes)?))
    } else {
        Ok(Cow::Borrowed(bytes))
    }
}

/// Reconstruct valid SFNT bytes in memory from a WOFF 1.0 stream.
pub(crate) fn decompress_woff1(data: &[u8]) -> Result<Vec<u8>, ParseError> {
    if data.len() < 44 {
        return Err(ParseError::InvalidWoff1("header truncated".into()));
    }
    if &data[0..4] != WOFF1_MAGIC {
        return Err(ParseError::InvalidWoff1("bad magic".into()));
    }
    let flavor = read_be_u32(data, 4);
    let declared_len = read_be_u32(data, 8) as usize;
    let num_tables = read_be_u16(data, 12) as usize;
    let total_sfnt_size = read_be_u32(data, 16) as usize;

    if num_tables == 0 {
        return Err(ParseError::InvalidWoff1("zero tables".into()));
    }
    if declared_len > data.len() {
        return Err(ParseError::InvalidWoff1(
            "declared length exceeds file".into(),
        ));
    }
    // Guard against zip bombs (cap single font at 128 MiB).
    const MAX_SFNT_BYTES: usize = 128 * 1024 * 1024;
    if total_sfnt_size > MAX_SFNT_BYTES {
        return Err(ParseError::InvalidWoff1(
            "totalSfntSize exceeds safety cap".into(),
        ));
    }

    let dir_end = 44usize
        .checked_add(
            num_tables
                .checked_mul(20)
                .ok_or_else(|| ParseError::InvalidWoff1("table directory overflow".into()))?,
        )
        .ok_or_else(|| ParseError::InvalidWoff1("table directory overflow".into()))?;
    if dir_end > data.len() {
        return Err(ParseError::InvalidWoff1("table directory truncated".into()));
    }

    let mut tables: Vec<([u8; 4], u32, Vec<u8>)> = Vec::with_capacity(num_tables);
    let mut total_unpacked = 12usize + num_tables * 16;

    for i in 0..num_tables {
        let base = 44 + i * 20;
        let tag: [u8; 4] = [data[base], data[base + 1], data[base + 2], data[base + 3]];
        let offset = read_be_u32(data, base + 4) as usize;
        let comp_len = read_be_u32(data, base + 8) as usize;
        let orig_len = read_be_u32(data, base + 12) as usize;
        let orig_checksum = read_be_u32(data, base + 16);

        if comp_len > orig_len {
            return Err(ParseError::InvalidWoff1(
                "compLength exceeds origLength".into(),
            ));
        }
        let end = offset
            .checked_add(comp_len)
            .ok_or_else(|| ParseError::InvalidWoff1("table offset overflow".into()))?;
        if end > data.len() {
            return Err(ParseError::InvalidWoff1("table slice out of bounds".into()));
        }

        total_unpacked = total_unpacked
            .checked_add(orig_len)
            .ok_or_else(|| ParseError::InvalidWoff1("decompressed size overflow".into()))?;
        if total_unpacked > MAX_SFNT_BYTES {
            return Err(ParseError::InvalidWoff1(
                "decompressed payload exceeds safety cap".into(),
            ));
        }

        let slice = &data[offset..end];
        let unpacked = if comp_len < orig_len {
            let mut decoder = ZlibDecoder::new(slice);
            let mut out = Vec::with_capacity(orig_len);
            decoder
                .read_to_end(&mut out)
                .map_err(|e| ParseError::InvalidWoff1(format!("zlib error: {e}")))?;
            if out.len() != orig_len {
                return Err(ParseError::InvalidWoff1(format!(
                    "decompressed length mismatch: expected {orig_len}, got {}",
                    out.len()
                )));
            }
            out
        } else {
            slice.to_vec()
        };

        tables.push((tag, orig_checksum, unpacked));
    }

    // Reconstruct SFNT header + sorted table records + 4-byte padded payloads.
    tables.sort_by_key(|(tag, _, _)| *tag);
    let n = tables.len() as u16;
    let max_pow2 = 1u16 << (15 - n.leading_zeros());
    let search_range = max_pow2 * 16;
    let entry_selector = (15 - n.leading_zeros()) as u16;
    let range_shift = n * 16 - search_range;

    let sfnt_dir_len = 12 + tables.len() * 16;
    let mut payload = Vec::with_capacity(total_sfnt_size.saturating_sub(sfnt_dir_len));
    let mut out = Vec::with_capacity(total_sfnt_size.max(sfnt_dir_len));
    out.extend_from_slice(&flavor.to_be_bytes());
    out.extend_from_slice(&n.to_be_bytes());
    out.extend_from_slice(&search_range.to_be_bytes());
    out.extend_from_slice(&entry_selector.to_be_bytes());
    out.extend_from_slice(&range_shift.to_be_bytes());

    for (tag, checksum, bytes) in tables {
        let off = (sfnt_dir_len + payload.len()) as u32;
        let len = bytes.len() as u32;
        out.extend_from_slice(&tag);
        out.extend_from_slice(&checksum.to_be_bytes());
        out.extend_from_slice(&off.to_be_bytes());
        out.extend_from_slice(&len.to_be_bytes());
        payload.extend_from_slice(&bytes);
        while payload.len() % 4 != 0 {
            payload.push(0);
        }
    }
    out.extend_from_slice(&payload);
    Ok(out)
}

fn extract_face(font: &FontRef<'_>, index: u32) -> Result<ParsedFace, ParseError> {
    let name_table = font.name().ok();
    let names = name_table.as_ref().map(extract_names).unwrap_or_default();

    let family = names
        .english_family
        .or_else(|| names.localized_family.clone())
        .or_else(|| names.postscript_name.clone())
        .unwrap_or_else(|| format!("Unnamed Face #{index}"));

    let localized_family = names.localized_family.filter(|loc| loc != &family);
    let style = names.style.unwrap_or_else(|| "Regular".into());

    let is_variable = font.fvar().is_ok();
    let os2 = font.os2().ok();
    let head = font.head().ok();

    let weight_class = os2.as_ref().map(|t| t.us_weight_class()).unwrap_or(400);
    let is_italic = os2
        .as_ref()
        .is_some_and(|t| t.fs_selection().contains(SelectionFlags::ITALIC))
        || head
            .as_ref()
            .is_some_and(|h| h.mac_style().contains(MacStyle::ITALIC));

    let glyph_count = font.maxp().map(|m| u32::from(m.num_glyphs())).unwrap_or(0);

    // Extract codepoints via skrifa::Charmap.
    let mut codepoints: Vec<u32> = Charmap::new(font).mappings().map(|(cp, _)| cp).collect();
    codepoints.sort_unstable();
    codepoints.dedup();

    let char_count = codepoints.len() as u32;
    let mut cjk_count = 0u32;
    let mut script_set: BTreeSet<&'static str> = BTreeSet::new();
    for &cp in &codepoints {
        if is_cjk_ideograph(cp) {
            cjk_count += 1;
        }
        if let Some(script) = classify_script(cp) {
            script_set.insert(script);
        }
    }
    let cmap_ranges = compress_codepoints_to_ranges(&codepoints);
    let scripts: Vec<String> = script_set.into_iter().map(String::from).collect();

    let opentype_features = extract_opentype_features(font);

    Ok(ParsedFace {
        index,
        family,
        localized_family,
        style,
        postscript_name: names.postscript_name,
        is_variable,
        weight_class,
        is_italic,
        glyph_count,
        char_count,
        cjk_count,
        scripts,
        opentype_features,
        copyright: names.copyright,
        license_text: names.license_text,
        license_url: names.license_url,
        version: names.version,
        designer: names.designer,
        manufacturer: names.manufacturer,
        cmap_ranges,
    })
}

#[derive(Default)]
struct ExtractedNames {
    english_family: Option<String>,
    localized_family: Option<String>,
    style: Option<String>,
    postscript_name: Option<String>,
    copyright: Option<String>,
    license_text: Option<String>,
    license_url: Option<String>,
    version: Option<String>,
    designer: Option<String>,
    manufacturer: Option<String>,
}

fn extract_names(name: &Name<'_>) -> ExtractedNames {
    let string_data = name.string_data();
    let records = name.name_record();

    let pick_english = |preferred_ids: &[NameId]| -> Option<String> {
        let mut best: Option<(u8, String)> = None;
        for rec in records {
            let Some(id_rank) = preferred_ids.iter().position(|id| *id == rec.name_id()) else {
                continue;
            };
            let Some(text) = decode_name_record(rec, string_data.as_bytes()) else {
                continue;
            };
            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }
            let lang_rank = english_language_rank(rec);
            let score = (id_rank as u8) * 10 + lang_rank;
            if best
                .as_ref()
                .is_none_or(|(best_score, _)| score < *best_score)
            {
                best = Some((score, trimmed.to_owned()));
            }
        }
        best.map(|(_, s)| s)
    };

    let pick_localized_cjk = |preferred_ids: &[NameId]| -> Option<String> {
        let mut best: Option<(u8, String)> = None;
        for rec in records {
            let Some(id_rank) = preferred_ids.iter().position(|id| *id == rec.name_id()) else {
                continue;
            };
            let Some(text) = decode_name_record(rec, string_data.as_bytes()) else {
                continue;
            };
            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Some(lang_rank) = cjk_language_rank(rec, trimmed) else {
                continue;
            };
            let score = (id_rank as u8) * 10 + lang_rank;
            if best
                .as_ref()
                .is_none_or(|(best_score, _)| score < *best_score)
            {
                best = Some((score, trimmed.to_owned()));
            }
        }
        best.map(|(_, s)| s)
    };

    let family_ids = [NameId::TYPOGRAPHIC_FAMILY_NAME, NameId::FAMILY_NAME];
    let style_ids = [NameId::TYPOGRAPHIC_SUBFAMILY_NAME, NameId::SUBFAMILY_NAME];

    ExtractedNames {
        english_family: pick_english(&family_ids),
        localized_family: pick_localized_cjk(&family_ids),
        style: pick_english(&style_ids),
        postscript_name: pick_english(&[NameId::POSTSCRIPT_NAME]),
        copyright: pick_english(&[NameId::COPYRIGHT_NOTICE]),
        license_text: pick_english(&[NameId::LICENSE_DESCRIPTION]),
        license_url: pick_english(&[NameId::LICENSE_URL]),
        version: pick_english(&[NameId::VERSION_STRING]),
        designer: pick_english(&[NameId::DESIGNER]),
        manufacturer: pick_english(&[NameId::MANUFACTURER]),
    }
}

fn english_language_rank(rec: &NameRecord) -> u8 {
    match (rec.platform_id(), rec.language_id()) {
        (3, 0x0409) => 0, // Windows en-US
        (0, _) => 1,      // Unicode platform
        (1, 0) => 2,      // Mac English
        (3, lang) if (lang & 0x00FF) == 0x09 => 3,
        _ => 6,
    }
}

/// Priority for localized CJK display names: zh-CN > zh-TW > zh-HK > ja > ko > mislabelled CJK.
fn cjk_language_rank(rec: &NameRecord, decoded: &str) -> Option<u8> {
    match (rec.platform_id(), rec.language_id()) {
        (3, 0x0804) | (1, 33) => Some(0), // zh-CN / Simplified Chinese
        (3, 0x0404) | (1, 19) => Some(1), // zh-TW / Traditional Chinese
        (3, 0x0C04) | (3, 0x1004) | (3, 0x1404) => Some(2), // zh-HK / zh-SG / zh-MO
        (3, 0x0411) | (1, 11) => Some(3), // ja
        (3, 0x0412) | (1, 23) => Some(4), // ko
        _ => {
            if decoded.chars().any(is_cjk_char) {
                Some(5)
            } else {
                None
            }
        }
    }
}

/// Decode a `NameRecord` string supporting UTF-16BE, Windows/Mac CJK encodings,
/// and legacy GBK/Big5/Shift_JIS bytes mislabelled as Mac Roman.
fn decode_name_record(rec: &NameRecord, storage: &[u8]) -> Option<String> {
    let start = rec.string_offset().non_null().unwrap_or(0);
    let end = start.checked_add(rec.length() as usize)?;
    let raw = storage.get(start..end)?;
    if raw.is_empty() {
        return None;
    }

    let decoded = match (rec.platform_id(), rec.encoding_id()) {
        // Unicode platform or Windows UTF-16BE encodings (Symbol/BMP/Full)
        (0, _) | (3, 0) | (3, 1) | (3, 10) => decode_utf16be(raw),
        // Windows legacy CJK encodings
        (3, 2) => decode_with_encoding(raw, encoding_rs::SHIFT_JIS),
        (3, 3) => decode_with_encoding(raw, encoding_rs::GBK),
        (3, 4) => decode_with_encoding(raw, encoding_rs::BIG5),
        (3, 5) => decode_with_encoding(raw, encoding_rs::EUC_KR),
        // Macintosh explicit CJK encodings
        (1, 1) => decode_with_encoding(raw, encoding_rs::SHIFT_JIS),
        (1, 2) => decode_with_encoding(raw, encoding_rs::BIG5),
        (1, 3) => decode_with_encoding(raw, encoding_rs::EUC_KR),
        (1, 25) => decode_with_encoding(raw, encoding_rs::GBK),
        // Macintosh Roman (encoding 0): handle mislabelled CJK bytes in legacy fonts!
        (1, 0) => decode_mac_roman_or_legacy_cjk(raw, rec.language_id()),
        _ => {
            if raw.is_ascii() {
                String::from_utf8(raw.to_vec()).ok()
            } else {
                decode_mac_roman_or_legacy_cjk(raw, rec.language_id())
            }
        }
    }?;

    let cleaned = decoded.trim_matches('\0').trim().to_owned();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

fn decode_utf16be(raw: &[u8]) -> Option<String> {
    if raw.len() < 2 {
        return None;
    }
    let units: Vec<u16> = raw
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&[hi, lo]| u16::from_be_bytes([hi, lo]))
        .collect();
    Some(String::from_utf16_lossy(&units))
}

fn decode_with_encoding(raw: &[u8], enc: &'static encoding_rs::Encoding) -> Option<String> {
    let (cow, _, _) = enc.decode(raw);
    Some(cow.into_owned())
}

fn decode_mac_roman_or_legacy_cjk(raw: &[u8], mac_lang_id: u16) -> Option<String> {
    if raw.is_ascii() {
        return String::from_utf8(raw.to_vec()).ok();
    }

    // If explicitly tagged with a Mac CJK language ID, use that encoding directly.
    let explicit_enc = match mac_lang_id {
        33 => Some(encoding_rs::GBK),
        19 => Some(encoding_rs::BIG5),
        11 => Some(encoding_rs::SHIFT_JIS),
        23 => Some(encoding_rs::EUC_KR),
        _ => None,
    };
    if let Some(enc) = explicit_enc {
        return decode_with_encoding(raw, enc);
    }

    // Valid UTF-8 takes precedence.
    if let Ok(utf8) = std::str::from_utf8(raw) {
        return Some(utf8.to_owned());
    }

    // Legacy CJK fonts frequently store raw GBK/Big5/Shift_JIS bytes under Mac Roman (1, 0, 0).
    for enc in [
        encoding_rs::GBK,
        encoding_rs::BIG5,
        encoding_rs::SHIFT_JIS,
        encoding_rs::EUC_KR,
    ] {
        let (cow, _, had_errors) = enc.decode(raw);
        if !had_errors && cow.chars().any(is_cjk_char) {
            return Some(cow.into_owned());
        }
    }

    // Fallback: Windows-1252 / Latin-1 single-byte mapping.
    let (cow, _, _) = encoding_rs::WINDOWS_1252.decode(raw);
    Some(cow.into_owned())
}

fn extract_opentype_features(font: &FontRef<'_>) -> Vec<String> {
    let mut tags: BTreeSet<String> = BTreeSet::new();
    if let Ok(gsub) = font.gsub()
        && let Ok(list) = gsub.feature_list()
    {
        for rec in list.feature_records() {
            tags.insert(rec.feature_tag().to_string());
        }
    }
    if let Ok(gpos) = font.gpos()
        && let Ok(list) = gpos.feature_list()
    {
        for rec in list.feature_records() {
            tags.insert(rec.feature_tag().to_string());
        }
    }
    tags.into_iter().collect()
}

fn compress_codepoints_to_ranges(sorted_unique: &[u32]) -> Vec<(u32, u32)> {
    let mut ranges: Vec<(u32, u32)> = Vec::new();
    for &cp in sorted_unique {
        if let Some(last) = ranges.last_mut()
            && cp == last.1.saturating_add(1)
        {
            last.1 = cp;
            continue;
        }
        ranges.push((cp, cp));
    }
    ranges
}

fn is_cjk_ideograph(cp: u32) -> bool {
    matches!(
        cp,
        0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2A6DF
            | 0x2A700..=0x2B73F
            | 0x2B740..=0x2B81F
            | 0x2B820..=0x2CEAF
            | 0x2CEB0..=0x2EBEF
            | 0x30000..=0x3134F
    )
}

fn is_cjk_char(ch: char) -> bool {
    let cp = ch as u32;
    is_cjk_ideograph(cp) || matches!(cp, 0x3040..=0x30FF | 0xAC00..=0xD7AF | 0x31F0..=0x31FF)
}

fn classify_script(cp: u32) -> Option<&'static str> {
    match cp {
        0x0041..=0x005A | 0x0061..=0x007A | 0x00C0..=0x024F => Some("Latin"),
        0x0370..=0x03FF => Some("Greek"),
        0x0400..=0x04FF => Some("Cyrillic"),
        0x0590..=0x05FF => Some("Hebrew"),
        0x0600..=0x06FF => Some("Arabic"),
        0x0900..=0x097F => Some("Devanagari"),
        0x0E00..=0x0E7F => Some("Thai"),
        0x3040..=0x309F => Some("Hiragana"),
        0x30A0..=0x30FF => Some("Katakana"),
        0xAC00..=0xD7AF => Some("Hangul"),
        _ if is_cjk_ideograph(cp) => Some("Han"),
        _ => None,
    }
}

fn read_be_u16(data: &[u8], off: usize) -> u16 {
    u16::from_be_bytes([data[off], data[off + 1]])
}

fn read_be_u32(data: &[u8], off: usize) -> u32 {
    u32::from_be_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
}
