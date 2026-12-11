//! Clean-room programmatic OpenType/TrueType/TTC/WOFF1 fixture builder (MIT).
//!
//! Produces minimal spec-compliant binary font files in memory for unit and
//! integration tests without bundling any third-party or GPL font assets.

use std::io::Write;

use flate2::Compression;
use flate2::write::ZlibEncoder;

/// Specification for generating one minimal TrueType face.
#[derive(Debug, Clone)]
pub struct TestFontSpec {
    pub family: String,
    pub localized_family: Option<String>,
    pub localized_lang_id: u16,
    pub gbk_win_family: Option<Vec<u8>>,
    pub gbk_mac_mislabelled_family: Option<Vec<u8>>,
    pub style: String,
    pub postscript_name: Option<String>,
    pub copyright: Option<String>,
    pub license_text: Option<String>,
    pub license_url: Option<String>,
    pub version: Option<String>,
    pub designer: Option<String>,
    pub manufacturer: Option<String>,
    pub weight_class: u16,
    pub is_italic: bool,
    pub is_variable: bool,
    pub codepoints: Vec<u16>,
    pub gsub_features: Vec<[u8; 4]>,
    /// Visual outline variant so synthetic faces (e.g. TTC index 0 vs 1) rasterize distinctly.
    pub glyph_variant: u8,
}

impl TestFontSpec {
    pub fn regular(family: impl Into<String>) -> Self {
        let family = family.into();
        let ps = format!("{}-Regular", family.replace(' ', ""));
        Self {
            family,
            localized_family: None,
            localized_lang_id: 0x0804, // zh-CN
            gbk_win_family: None,
            gbk_mac_mislabelled_family: None,
            style: "Regular".into(),
            postscript_name: Some(ps),
            copyright: Some("Copyright (c) Test Foundry".into()),
            license_text: Some("SIL Open Font License 1.1".into()),
            license_url: Some("https://openfontlicense.org".into()),
            version: Some("Version 1.000".into()),
            designer: Some("Test Designer".into()),
            manufacturer: Some("Test Foundry".into()),
            weight_class: 400,
            is_italic: false,
            is_variable: false,
            codepoints: (b'A' as u16..=b'Z' as u16)
                .chain(b'a' as u16..=b'z' as u16)
                .collect(),
            gsub_features: vec![*b"liga"],
            glyph_variant: 0,
        }
    }

    pub fn with_style(mut self, style: impl Into<String>, weight: u16, italic: bool) -> Self {
        self.style = style.into();
        self.weight_class = weight;
        self.is_italic = italic;
        self
    }

    pub fn with_localized_family(mut self, localized: impl Into<String>) -> Self {
        self.localized_family = Some(localized.into());
        self
    }

    pub fn with_variable(mut self, variable: bool) -> Self {
        self.is_variable = variable;
        self
    }

    pub fn with_codepoints(mut self, codepoints: Vec<u16>) -> Self {
        self.codepoints = codepoints;
        self
    }

    pub fn with_gsub_features(mut self, features: Vec<[u8; 4]>) -> Self {
        self.gsub_features = features;
        self
    }

    pub fn with_gbk_win_family(mut self, gbk_bytes: Vec<u8>) -> Self {
        self.gbk_win_family = Some(gbk_bytes);
        self
    }

    pub fn with_gbk_mac_mislabelled_family(mut self, gbk_bytes: Vec<u8>) -> Self {
        self.gbk_mac_mislabelled_family = Some(gbk_bytes);
        self
    }

    pub fn with_glyph_variant(mut self, variant: u8) -> Self {
        self.glyph_variant = variant;
        self
    }
}

/// Build a single-face `.ttf` SFNT byte vector.
pub fn build_ttf(spec: &TestFontSpec) -> Vec<u8> {
    let tables = build_tables(spec);
    assemble_sfnt(&tables)
}

type SfntTableRecord = ([u8; 4], u32, u32, u32);

/// Build a multi-face `.ttc` TrueType Collection byte vector.
pub fn build_ttc(specs: &[TestFontSpec]) -> Vec<u8> {
    assert!(!specs.is_empty(), "TTC requires at least one face");
    let face_tables: Vec<Vec<([u8; 4], Vec<u8>)>> = specs.iter().map(build_tables).collect();
    let num_fonts = face_tables.len() as u32;
    let header_len = 12 + (num_fonts as usize) * 4;

    // Each face has its own SFNT table directory right after the TTC header.
    let mut dir_offsets = Vec::with_capacity(face_tables.len());
    let mut cursor = header_len;
    for tables in &face_tables {
        dir_offsets.push(cursor as u32);
        cursor += 12 + tables.len() * 16;
    }

    let mut payload = Vec::new();
    let mut face_records: Vec<Vec<SfntTableRecord>> = Vec::with_capacity(face_tables.len());
    let data_base = cursor;

    for tables in &face_tables {
        let mut records = Vec::with_capacity(tables.len());
        for (tag, data) in tables {
            let offset = (data_base + payload.len()) as u32;
            let len = data.len() as u32;
            let csum = sfnt_checksum(data);
            payload.extend_from_slice(data);
            while payload.len() % 4 != 0 {
                payload.push(0);
            }
            records.push((*tag, csum, offset, len));
        }
        face_records.push(records);
    }

    let mut out = Vec::with_capacity(data_base + payload.len());
    out.extend_from_slice(b"ttcf");
    push_u32(&mut out, 0x0001_0000);
    push_u32(&mut out, num_fonts);
    for off in dir_offsets {
        push_u32(&mut out, off);
    }

    for records in &face_records {
        write_sfnt_directory(&mut out, records);
    }
    out.extend_from_slice(&payload);
    out
}

/// Build a WOFF 1.0 (`.woff`) container wrapping a zlib-compressed SFNT face.
pub fn build_woff1(spec: &TestFontSpec) -> Vec<u8> {
    let tables = build_tables(spec);
    let num_tables = tables.len() as u16;
    let sfnt = assemble_sfnt(&tables);
    let total_sfnt_size = sfnt.len() as u32;

    let mut compressed_tables: Vec<([u8; 4], Vec<u8>, u32, u32)> = Vec::with_capacity(tables.len());
    for (tag, raw) in &tables {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(raw).expect("zlib write");
        let zipped = encoder.finish().expect("zlib finish");
        let chosen = if zipped.len() < raw.len() {
            zipped
        } else {
            raw.clone()
        };
        compressed_tables.push((*tag, chosen, raw.len() as u32, sfnt_checksum(raw)));
    }

    let dir_end = 44 + (num_tables as usize) * 20;
    let mut data_buf = Vec::new();
    let mut entries = Vec::with_capacity(tables.len());
    for (tag, comp, orig_len, orig_csum) in compressed_tables {
        let offset = (dir_end + data_buf.len()) as u32;
        let comp_len = comp.len() as u32;
        data_buf.extend_from_slice(&comp);
        while data_buf.len() % 4 != 0 {
            data_buf.push(0);
        }
        entries.push((tag, offset, comp_len, orig_len, orig_csum));
    }

    let total_len = (dir_end + data_buf.len()) as u32;
    let mut out = Vec::with_capacity(total_len as usize);
    out.extend_from_slice(b"wOFF");
    push_u32(&mut out, 0x0001_0000); // TrueType flavor
    push_u32(&mut out, total_len);
    push_u16(&mut out, num_tables);
    push_u16(&mut out, 0); // reserved
    push_u32(&mut out, total_sfnt_size);
    push_u16(&mut out, 1); // majorVersion
    push_u16(&mut out, 0); // minorVersion
    push_u32(&mut out, 0); // metaOffset
    push_u32(&mut out, 0); // metaLength
    push_u32(&mut out, 0); // metaOrigLength
    push_u32(&mut out, 0); // privOffset
    push_u32(&mut out, 0); // privLength

    for (tag, offset, comp_len, orig_len, orig_csum) in entries {
        out.extend_from_slice(&tag);
        push_u32(&mut out, offset);
        push_u32(&mut out, comp_len);
        push_u32(&mut out, orig_len);
        push_u32(&mut out, orig_csum);
    }
    out.extend_from_slice(&data_buf);
    out
}

fn build_tables(spec: &TestFontSpec) -> Vec<([u8; 4], Vec<u8>)> {
    let mut codepoints = spec.codepoints.clone();
    codepoints.sort_unstable();
    codepoints.dedup();
    let num_glyphs = (codepoints.len() + 1).max(2) as u16;
    let (hmtx, loca, glyf) = build_hmtx_loca_glyf(spec, &codepoints, num_glyphs);

    let mut tables: Vec<([u8; 4], Vec<u8>)> = vec![
        (*b"OS/2", build_os2(spec.weight_class, spec.is_italic)),
        (*b"cmap", build_cmap_format4(&codepoints)),
        (*b"glyf", glyf),
        (*b"head", build_head(spec.is_italic)),
        (*b"hhea", build_hhea(num_glyphs)),
        (*b"hmtx", hmtx),
        (*b"loca", loca),
        (*b"maxp", build_maxp(num_glyphs)),
        (*b"name", build_name(spec)),
        (*b"post", build_post()),
    ];

    if spec.is_variable {
        tables.push((*b"fvar", build_fvar()));
    }
    if !spec.gsub_features.is_empty() {
        tables.push((*b"GSUB", build_gsub(&spec.gsub_features)));
    }

    tables.sort_by_key(|(tag, _)| *tag);
    tables
}

fn assemble_sfnt(tables: &[([u8; 4], Vec<u8>)]) -> Vec<u8> {
    let dir_size = 12 + tables.len() * 16;
    let mut payload = Vec::new();
    let mut records = Vec::with_capacity(tables.len());

    for (tag, data) in tables {
        let offset = (dir_size + payload.len()) as u32;
        let len = data.len() as u32;
        let csum = sfnt_checksum(data);
        payload.extend_from_slice(data);
        while payload.len() % 4 != 0 {
            payload.push(0);
        }
        records.push((*tag, csum, offset, len));
    }

    let mut out = Vec::with_capacity(dir_size + payload.len());
    write_sfnt_directory(&mut out, &records);
    out.extend_from_slice(&payload);
    out
}

fn write_sfnt_directory(out: &mut Vec<u8>, records: &[([u8; 4], u32, u32, u32)]) {
    let num_tables = records.len() as u16;
    let max_pow2 = if num_tables == 0 {
        0
    } else {
        1u16 << (15 - num_tables.leading_zeros())
    };
    let search_range = max_pow2 * 16;
    let entry_selector = if num_tables == 0 {
        0
    } else {
        (15 - num_tables.leading_zeros()) as u16
    };
    let range_shift = num_tables * 16 - search_range;

    push_u32(out, 0x0001_0000);
    push_u16(out, num_tables);
    push_u16(out, search_range);
    push_u16(out, entry_selector);
    push_u16(out, range_shift);

    for (tag, csum, offset, len) in records {
        out.extend_from_slice(tag);
        push_u32(out, *csum);
        push_u32(out, *offset);
        push_u32(out, *len);
    }
}

fn build_head(is_italic: bool) -> Vec<u8> {
    let mut buf = vec![0u8; 54];
    write_u32_at(&mut buf, 0, 0x0001_0000); // major 1, minor 0
    write_u32_at(&mut buf, 4, 0x0001_0000); // fontRevision
    write_u32_at(&mut buf, 12, 0x5F0F_3CF5); // magicNumber
    write_u16_at(&mut buf, 18, 1000); // unitsPerEm
    write_u16_at(&mut buf, 36, 0); // xMin
    write_u16_at(&mut buf, 38, (-200i16) as u16); // yMin
    write_u16_at(&mut buf, 40, 1000); // xMax
    write_u16_at(&mut buf, 42, 800); // yMax
    let mac_style: u16 = if is_italic { 0x0002 } else { 0 };
    write_u16_at(&mut buf, 44, mac_style);
    write_u16_at(&mut buf, 46, 8); // lowestRecPPEM
    write_u16_at(&mut buf, 48, 2); // fontDirectionHint
    write_u16_at(&mut buf, 50, 1); // indexToLocFormat = 1 (32-bit offsets)
    buf
}

fn build_hhea(num_glyphs: u16) -> Vec<u8> {
    let mut buf = vec![0u8; 36];
    write_u32_at(&mut buf, 0, 0x0001_0000);
    write_u16_at(&mut buf, 4, 800); // ascender
    write_u16_at(&mut buf, 6, (-200i16) as u16); // descender
    write_u16_at(&mut buf, 8, 200); // lineGap
    write_u16_at(&mut buf, 10, 1000); // advanceWidthMax
    write_u16_at(&mut buf, 34, num_glyphs); // numberOfHMetrics
    buf
}

fn build_maxp(num_glyphs: u16) -> Vec<u8> {
    let mut buf = vec![0u8; 32];
    write_u32_at(&mut buf, 0, 0x0001_0000);
    write_u16_at(&mut buf, 4, num_glyphs);
    write_u16_at(&mut buf, 6, 16); // maxPoints
    write_u16_at(&mut buf, 8, 4); // maxContours
    buf
}

fn build_os2(weight_class: u16, is_italic: bool) -> Vec<u8> {
    let mut buf = vec![0u8; 78];
    write_u16_at(&mut buf, 0, 1); // version 1
    write_u16_at(&mut buf, 4, weight_class);
    write_u16_at(&mut buf, 6, 5); // usWidthClass = Medium
    let fs_selection: u16 = if is_italic { 0x0001 } else { 0x0040 };
    write_u16_at(&mut buf, 62, fs_selection);
    write_u16_at(&mut buf, 68, 800); // sTypoAscender
    write_u16_at(&mut buf, 70, (-200i16) as u16); // sTypoDescender
    write_u16_at(&mut buf, 72, 200); // sTypoLineGap
    write_u16_at(&mut buf, 74, 800); // usWinAscent
    write_u16_at(&mut buf, 76, 200); // usWinDescent
    buf
}

fn build_post() -> Vec<u8> {
    let mut buf = vec![0u8; 32];
    write_u32_at(&mut buf, 0, 0x0003_0000); // format 3.0 (no glyph names)
    write_u16_at(&mut buf, 8, (-100i16) as u16); // underlinePosition
    write_u16_at(&mut buf, 10, 50); // underlineThickness
    buf
}

fn build_hmtx_loca_glyf(
    spec: &TestFontSpec,
    codepoints: &[u16],
    num_glyphs: u16,
) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let mut hmtx = Vec::with_capacity(num_glyphs as usize * 4);
    let mut loca = Vec::with_capacity((num_glyphs as usize + 1) * 4);
    let mut glyf = Vec::new();

    // Glyph 0: .notdef hollow box (outer CW + inner CCW contour).
    push_u32(&mut loca, glyf.len() as u32);
    let notdef = build_simple_glyph(&[
        vec![(60, 0), (60, 700), (460, 700), (460, 0)],
        vec![(140, 80), (380, 80), (380, 620), (140, 620)],
    ]);
    glyf.extend_from_slice(&notdef);
    while glyf.len() % 4 != 0 {
        glyf.push(0);
    }
    push_u16(&mut hmtx, 540);
    push_u16(&mut hmtx, 60);

    // Subtle geometric differences per weight/italic/variant so TTC sub-faces
    // always produce measurably distinct raster bitmaps.
    let weight_extra = ((spec.weight_class.saturating_sub(400)) / 3).min(220) as i16;
    let slant = if spec.is_italic { 140i16 } else { 0i16 };
    let variant = spec.glyph_variant % 4;

    for gid in 1..num_glyphs {
        push_u32(&mut loca, glyf.len() as u32);
        let cp = codepoints.get(gid as usize - 1).copied().unwrap_or(0);

        if cp == 0x0020 {
            // Space has no outline.
            push_u16(&mut hmtx, 340);
            push_u16(&mut hmtx, 0);
            continue;
        }

        let is_wide = cp >= 0x3000;
        let base_w: i16 = if is_wide { 700 } else { 320 };
        let glyph_w = (base_w + weight_extra).min(860);
        let advance = (glyph_w + 140) as u16;
        let lsb: i16 = 60;

        let contours = match variant {
            0 => {
                // Solid vertical/rectangular glyph scaled by weight + optional italic slant.
                let y_top: i16 = if is_wide {
                    740
                } else {
                    680 - ((gid % 3) as i16) * 40
                };
                vec![vec![
                    (lsb, 0),
                    (lsb + slant, y_top),
                    (lsb + glyph_w + slant, y_top),
                    (lsb + glyph_w, 0),
                ]]
            }
            1 => {
                // Distinct thick horizontal crossbar + upper bar (e.g. second TTC face).
                vec![
                    vec![
                        (lsb, 420),
                        (lsb + slant, 720),
                        (lsb + glyph_w + slant, 720),
                        (lsb + glyph_w, 420),
                    ],
                    vec![
                        (lsb + 40, 0),
                        (lsb + 40, 260),
                        (lsb + glyph_w - 40, 260),
                        (lsb + glyph_w - 40, 0),
                    ],
                ]
            }
            2 => {
                // Diamond/chevron silhouette.
                let mid_x = lsb + glyph_w / 2;
                vec![vec![
                    (mid_x + slant, 740),
                    (lsb + glyph_w, 360),
                    (mid_x, 0),
                    (lsb, 360),
                ]]
            }
            _ => {
                // Hollow tall frame.
                vec![
                    vec![
                        (lsb, 0),
                        (lsb, 720),
                        (lsb + glyph_w, 720),
                        (lsb + glyph_w, 0),
                    ],
                    vec![
                        (lsb + 70, 90),
                        (lsb + glyph_w - 70, 90),
                        (lsb + glyph_w - 70, 630),
                        (lsb + 70, 630),
                    ],
                ]
            }
        };

        let glyph_bytes = build_simple_glyph(&contours);
        glyf.extend_from_slice(&glyph_bytes);
        while glyf.len() % 4 != 0 {
            glyf.push(0);
        }
        push_u16(&mut hmtx, advance);
        push_u16(&mut hmtx, lsb as u16);
    }

    // Final sentinel offset in `loca`.
    push_u32(&mut loca, glyf.len() as u32);
    (hmtx, loca, glyf)
}

fn build_simple_glyph(contours: &[Vec<(i16, i16)>]) -> Vec<u8> {
    let mut all_pts: Vec<(i16, i16)> = Vec::new();
    let mut end_pts: Vec<u16> = Vec::new();
    for contour in contours {
        if contour.is_empty() {
            continue;
        }
        all_pts.extend_from_slice(contour);
        end_pts.push((all_pts.len() - 1) as u16);
    }
    if all_pts.is_empty() {
        return Vec::new();
    }

    let x_min = all_pts.iter().map(|p| p.0).min().unwrap_or(0);
    let y_min = all_pts.iter().map(|p| p.1).min().unwrap_or(0);
    let x_max = all_pts.iter().map(|p| p.0).max().unwrap_or(0);
    let y_max = all_pts.iter().map(|p| p.1).max().unwrap_or(0);

    let mut out = Vec::new();
    push_u16(&mut out, end_pts.len() as u16); // numberOfContours
    push_u16(&mut out, x_min as u16);
    push_u16(&mut out, y_min as u16);
    push_u16(&mut out, x_max as u16);
    push_u16(&mut out, y_max as u16);
    for end in end_pts {
        push_u16(&mut out, end);
    }
    push_u16(&mut out, 0); // instructionLength

    // Every point is on-curve (0x01) with explicit 16-bit signed dx and dy.
    out.extend(std::iter::repeat_n(0x01, all_pts.len()));
    let mut prev_x = 0i16;
    for &(x, _) in &all_pts {
        push_u16(&mut out, x.wrapping_sub(prev_x) as u16);
        prev_x = x;
    }
    let mut prev_y = 0i16;
    for &(_, y) in &all_pts {
        push_u16(&mut out, y.wrapping_sub(prev_y) as u16);
        prev_y = y;
    }
    out
}

fn build_fvar() -> Vec<u8> {
    let mut buf = Vec::with_capacity(36);
    push_u16(&mut buf, 1); // majorVersion
    push_u16(&mut buf, 0); // minorVersion
    push_u16(&mut buf, 16); // axesArrayOffset
    push_u16(&mut buf, 2); // reserved
    push_u16(&mut buf, 1); // axisCount
    push_u16(&mut buf, 20); // axisSize
    push_u16(&mut buf, 0); // instanceCount
    push_u16(&mut buf, 4); // instanceSize
    // VariationAxisRecord: wght 100..400..900
    buf.extend_from_slice(b"wght");
    push_u32(&mut buf, 100 << 16);
    push_u32(&mut buf, 400 << 16);
    push_u32(&mut buf, 900 << 16);
    push_u16(&mut buf, 0);
    push_u16(&mut buf, 256);
    buf
}

fn build_gsub(features: &[[u8; 4]]) -> Vec<u8> {
    // GSUB v1.0 header = 10 bytes
    // ScriptList at 10 (2 bytes: scriptCount = 0)
    // FeatureList at 12:
    //   featureCount (2 bytes) + N * FeatureRecord(tag:4 + offset:2) + dummy FeatureTable(4 bytes)
    // LookupList right after FeatureList (2 bytes: lookupCount = 0)
    let mut feature_list = Vec::new();
    push_u16(&mut feature_list, features.len() as u16);
    let feature_table_off = (2 + features.len() * 6) as u16;
    for tag in features {
        feature_list.extend_from_slice(tag);
        push_u16(&mut feature_list, feature_table_off);
    }
    // Minimal FeatureTable: featureParamsOffset=0, lookupIndexCount=0
    push_u16(&mut feature_list, 0);
    push_u16(&mut feature_list, 0);

    let script_list_off = 10u16;
    let feature_list_off = 12u16;
    let lookup_list_off = feature_list_off + feature_list.len() as u16;

    let mut out = Vec::new();
    push_u16(&mut out, 1); // major
    push_u16(&mut out, 0); // minor
    push_u16(&mut out, script_list_off);
    push_u16(&mut out, feature_list_off);
    push_u16(&mut out, lookup_list_off);
    push_u16(&mut out, 0); // ScriptList: scriptCount = 0
    out.extend_from_slice(&feature_list);
    push_u16(&mut out, 0); // LookupList: lookupCount = 0
    out
}

fn build_cmap_format4(codepoints: &[u16]) -> Vec<u8> {
    // Group sorted codepoints into contiguous runs, excluding 0xFFFF.
    let mut runs: Vec<(u16, u16, u16)> = Vec::new(); // (start, end, first_gid)
    let mut next_gid: u16 = 1;
    for &cp in codepoints {
        if cp == 0xFFFF {
            continue;
        }
        if let Some(last) = runs.last_mut()
            && cp == last.1.saturating_add(1)
        {
            last.1 = cp;
            next_gid = next_gid.saturating_add(1);
            continue;
        }
        runs.push((cp, cp, next_gid));
        next_gid = next_gid.saturating_add(1);
    }
    // Mandatory sentinel segment 0xFFFF..0xFFFF -> gid 0.
    runs.push((0xFFFF, 0xFFFF, 0));

    let seg_count = runs.len() as u16;
    let seg_count_x2 = seg_count * 2;
    let max_pow2 = 1u16 << (15 - seg_count.leading_zeros());
    let search_range = 2 * max_pow2;
    let entry_selector = (15 - seg_count.leading_zeros()) as u16;
    let range_shift = seg_count_x2 - search_range;

    let subtable_len = 16 + (seg_count as usize) * 8;
    let mut sub = Vec::with_capacity(subtable_len);
    push_u16(&mut sub, 4); // format 4
    push_u16(&mut sub, subtable_len as u16);
    push_u16(&mut sub, 0); // language
    push_u16(&mut sub, seg_count_x2);
    push_u16(&mut sub, search_range);
    push_u16(&mut sub, entry_selector);
    push_u16(&mut sub, range_shift);

    for &(_, end, _) in &runs {
        push_u16(&mut sub, end);
    }
    push_u16(&mut sub, 0); // reservedPad
    for &(start, _, _) in &runs {
        push_u16(&mut sub, start);
    }
    for &(start, _, first_gid) in &runs {
        let delta = if start == 0xFFFF {
            1u16
        } else {
            first_gid.wrapping_sub(start)
        };
        push_u16(&mut sub, delta);
    }
    for _ in &runs {
        push_u16(&mut sub, 0); // idRangeOffset = 0
    }

    let mut cmap = Vec::with_capacity(12 + sub.len());
    push_u16(&mut cmap, 0); // version
    push_u16(&mut cmap, 1); // numTables
    push_u16(&mut cmap, 3); // platformID = Windows
    push_u16(&mut cmap, 1); // encodingID = Unicode BMP
    push_u32(&mut cmap, 12); // subtable offset
    cmap.extend_from_slice(&sub);
    cmap
}

fn build_name(spec: &TestFontSpec) -> Vec<u8> {
    // (platform_id, encoding_id, language_id, name_id, raw_bytes)
    let mut records: Vec<(u16, u16, u16, u16, Vec<u8>)> = Vec::new();
    let utf16 = |s: &str| -> Vec<u8> {
        let mut out = Vec::with_capacity(s.len() * 2);
        for unit in s.encode_utf16() {
            out.extend_from_slice(&unit.to_be_bytes());
        }
        out
    };

    // Windows Unicode BMP English (0x0409)
    records.push((3, 1, 0x0409, 1, utf16(&spec.family)));
    records.push((3, 1, 0x0409, 2, utf16(&spec.style)));
    if let Some(ref ps) = spec.postscript_name {
        records.push((3, 1, 0x0409, 6, utf16(ps)));
    }
    if let Some(ref c) = spec.copyright {
        records.push((3, 1, 0x0409, 0, utf16(c)));
    }
    if let Some(ref v) = spec.version {
        records.push((3, 1, 0x0409, 5, utf16(v)));
    }
    if let Some(ref m) = spec.manufacturer {
        records.push((3, 1, 0x0409, 8, utf16(m)));
    }
    if let Some(ref d) = spec.designer {
        records.push((3, 1, 0x0409, 9, utf16(d)));
    }
    if let Some(ref l) = spec.license_text {
        records.push((3, 1, 0x0409, 13, utf16(l)));
    }
    if let Some(ref u) = spec.license_url {
        records.push((3, 1, 0x0409, 14, utf16(u)));
    }

    if let Some(ref loc) = spec.localized_family {
        records.push((3, 1, spec.localized_lang_id, 1, utf16(loc)));
    }
    if let Some(ref gbk) = spec.gbk_win_family {
        // Platform 3 (Windows), encoding 3 (PRC/GBK), language 0x0804 (zh-CN)
        records.push((3, 3, 0x0804, 1, gbk.clone()));
    }
    if let Some(ref gbk_mac) = spec.gbk_mac_mislabelled_family {
        // Mislabelled Mac Roman (platform 1, encoding 0, lang 0) containing raw GBK bytes
        records.push((1, 0, 0, 1, gbk_mac.clone()));
    }

    records.sort_by_key(|(p, e, l, n, _)| (*p, *e, *l, *n));

    let count = records.len() as u16;
    let string_offset = 6 + count * 12;
    let mut storage = Vec::new();
    let mut out = Vec::new();
    push_u16(&mut out, 0); // format 0
    push_u16(&mut out, count);
    push_u16(&mut out, string_offset);

    for (p, e, l, n, bytes) in records {
        let off = storage.len() as u16;
        let len = bytes.len() as u16;
        storage.extend_from_slice(&bytes);
        push_u16(&mut out, p);
        push_u16(&mut out, e);
        push_u16(&mut out, l);
        push_u16(&mut out, n);
        push_u16(&mut out, len);
        push_u16(&mut out, off);
    }
    out.extend_from_slice(&storage);
    out
}

fn sfnt_checksum(data: &[u8]) -> u32 {
    let mut sum = 0u32;
    let (chunks, rem) = data.as_chunks::<4>();
    for &c in chunks {
        sum = sum.wrapping_add(u32::from_be_bytes(c));
    }
    if !rem.is_empty() {
        let mut tail = [0u8; 4];
        tail[..rem.len()].copy_from_slice(rem);
        sum = sum.wrapping_add(u32::from_be_bytes(tail));
    }
    sum
}

fn push_u16(buf: &mut Vec<u8>, v: u16) {
    buf.extend_from_slice(&v.to_be_bytes());
}

fn push_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_be_bytes());
}

fn write_u16_at(buf: &mut [u8], off: usize, v: u16) {
    buf[off..off + 2].copy_from_slice(&v.to_be_bytes());
}

fn write_u32_at(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_be_bytes());
}
