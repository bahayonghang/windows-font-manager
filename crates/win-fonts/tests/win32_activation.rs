#![cfg(windows)]

use std::fs;
use std::path::{Path, PathBuf};

use font_core::activator::{ActivationTarget, FontActivator, is_system_font_path};
use font_core::model::{FaceId, FontFormat, Source};
use font_core::paths::normalize_path_key;
use font_core::test_fixtures::{TestFontSpec, build_ttf};
use tempfile::TempDir;
use win_fonts::{WinFontsActivator, win32_font_path};

/// RAII cleanup guard that ALWAYS removes any test HKCU values matching our unique prefix
/// and drains GDI `RemoveFontResourceW` reference counts, even if a test assertion panics.
struct Win32TestGuard {
    family_prefix: String,
    paths: Vec<PathBuf>,
}

impl Win32TestGuard {
    fn new(family_prefix: String, paths: Vec<PathBuf>) -> Self {
        Self {
            family_prefix,
            paths,
        }
    }
}

impl Drop for Win32TestGuard {
    fn drop(&mut self) {
        let activator = WinFontsActivator::new();
        if let Ok(values) = activator.read_hkcu_values() {
            let prefix_lc = self.family_prefix.to_ascii_lowercase();
            for v in values {
                if v.name.to_ascii_lowercase().starts_with(&prefix_lc) {
                    let _ = WinFontsActivator::delete_hkcu_value_if_present(&v.name);
                }
            }
        }
        for path in &self.paths {
            let _ = WinFontsActivator::unload_gdi_resource(path);
        }
    }
}

/// Augment a clean-room `font_core::test_fixtures::build_ttf` SFNT with minimal
/// spec-compliant `glyf`, `loca`, `hmtx`, `post`, and SFNT checksums so Windows GDI
/// (`AddFontResourceW`) accepts it as a valid TrueType font.
fn build_gdi_loadable_ttf(spec: &TestFontSpec) -> Vec<u8> {
    let base_sfnt = build_ttf(spec);
    let num_tables = u16::from_be_bytes([base_sfnt[4], base_sfnt[5]]) as usize;
    let mut tables: Vec<([u8; 4], Vec<u8>)> = Vec::with_capacity(num_tables + 4);

    for i in 0..num_tables {
        let rec = 12 + i * 16;
        let tag: [u8; 4] = base_sfnt[rec..rec + 4].try_into().unwrap();
        let offset = u32::from_be_bytes(base_sfnt[rec + 8..rec + 12].try_into().unwrap()) as usize;
        let len = u32::from_be_bytes(base_sfnt[rec + 12..rec + 16].try_into().unwrap()) as usize;
        tables.push((tag, base_sfnt[offset..offset + len].to_vec()));
    }

    // Read numGlyphs from maxp.
    let num_glyphs = tables
        .iter()
        .find(|(t, _)| t == b"maxp")
        .map(|(_, d)| u16::from_be_bytes([d[4], d[5]]))
        .unwrap_or(2)
        .max(2);

    // Update head: bounding box + indexToLocFormat = 0 (short offsets), zero checkSumAdjustment.
    if let Some((_, head)) = tables.iter_mut().find(|(t, _)| t == b"head") {
        head[8..12].copy_from_slice(&0u32.to_be_bytes()); // checkSumAdjustment
        head[36..38].copy_from_slice(&0i16.to_be_bytes()); // xMin
        head[38..40].copy_from_slice(&0i16.to_be_bytes()); // yMin
        head[40..42].copy_from_slice(&500i16.to_be_bytes()); // xMax
        head[42..44].copy_from_slice(&700i16.to_be_bytes()); // yMax
        head[50..52].copy_from_slice(&0i16.to_be_bytes()); // indexToLocFormat = 0 (short)
    }

    // Update hhea: advanceWidthMax & numberOfHMetrics = num_glyphs.
    if let Some((_, hhea)) = tables.iter_mut().find(|(t, _)| t == b"hhea") {
        hhea[10..12].copy_from_slice(&600u16.to_be_bytes()); // advanceWidthMax
        hhea[34..36].copy_from_slice(&num_glyphs.to_be_bytes());
    }

    // Update maxp: maxPoints = 4, maxContours = 1, maxZones = 2.
    if let Some((_, maxp)) = tables.iter_mut().find(|(t, _)| t == b"maxp") {
        maxp[6..8].copy_from_slice(&4u16.to_be_bytes());
        maxp[8..10].copy_from_slice(&1u16.to_be_bytes());
        maxp[14..16].copy_from_slice(&2u16.to_be_bytes()); // maxZones
    }

    // Update OS/2: version 1 MUST be 86 bytes (version 0 is 78 bytes); set valid metrics + codepage.
    if let Some((_, os2)) = tables.iter_mut().find(|(t, _)| t == b"OS/2") {
        os2.resize(86, 0);
        os2[0..2].copy_from_slice(&1u16.to_be_bytes()); // version 1 (86 bytes)
        os2[2..4].copy_from_slice(&600i16.to_be_bytes()); // xAvgCharWidth
        os2[64..66].copy_from_slice(&0x0041u16.to_be_bytes()); // usFirstCharIndex ('A')
        os2[66..68].copy_from_slice(&0x007Au16.to_be_bytes()); // usLastCharIndex ('z')
        os2[68..70].copy_from_slice(&800i16.to_be_bytes()); // sTypoAscender
        os2[70..72].copy_from_slice(&(-200i16).to_be_bytes()); // sTypoDescender
        os2[74..76].copy_from_slice(&800u16.to_be_bytes()); // usWinAscent
        os2[76..78].copy_from_slice(&200u16.to_be_bytes()); // usWinDescent
        os2[78..82].copy_from_slice(&1u32.to_be_bytes()); // ulCodePageRange1 = Latin 1
    }

    // Ensure `name` table includes Windows nameID 3 (Unique ID) and nameID 4 (Full font name)
    // required by Windows GDI AddFontResourceW.
    if let Some((_, name_tbl)) = tables.iter_mut().find(|(t, _)| t == b"name") {
        *name_tbl = build_gdi_name_table(&spec.family, &spec.style);
    }

    // Minimal valid .notdef simple glyph (4-point square contour, padded to 4 bytes).
    let mut glyf: Vec<u8> = Vec::new();
    glyf.extend_from_slice(&1i16.to_be_bytes()); // numberOfContours = 1
    glyf.extend_from_slice(&50i16.to_be_bytes()); // xMin
    glyf.extend_from_slice(&0i16.to_be_bytes()); // yMin
    glyf.extend_from_slice(&450i16.to_be_bytes()); // xMax
    glyf.extend_from_slice(&700i16.to_be_bytes()); // yMax
    glyf.extend_from_slice(&3u16.to_be_bytes()); // endPtsOfContours[0] = 3
    glyf.extend_from_slice(&0u16.to_be_bytes()); // instructionLength = 0
    // 4 flags: on-curve (0x01) for all 4 points, 2-byte signed deltas (flags = 0x01).
    glyf.extend_from_slice(&[0x01, 0x01, 0x01, 0x01]);
    // x-coordinates (deltas): 50, +400, 0, -400
    for dx in [50i16, 400, 0, -400] {
        glyf.extend_from_slice(&dx.to_be_bytes());
    }
    // y-coordinates (deltas): 0, 0, +700, 0
    for dy in [0i16, 0, 700, 0] {
        glyf.extend_from_slice(&dy.to_be_bytes());
    }
    while !glyf.len().is_multiple_of(4) {
        glyf.push(0);
    }

    // Short loca table: glyph 0 occupies [0, glyf.len()), all others are empty at glyf.len().
    let glyf_words = (glyf.len() / 2) as u16;
    let mut loca = Vec::with_capacity((num_glyphs as usize + 1) * 2);
    loca.extend_from_slice(&0u16.to_be_bytes());
    for _ in 0..num_glyphs {
        loca.extend_from_slice(&glyf_words.to_be_bytes());
    }

    // hmtx table: advanceWidth = 600, lsb = 0 for every glyph.
    let mut hmtx = Vec::with_capacity(num_glyphs as usize * 4);
    for _ in 0..num_glyphs {
        hmtx.extend_from_slice(&600u16.to_be_bytes());
        hmtx.extend_from_slice(&0i16.to_be_bytes());
    }

    // post table v3.0 (32 bytes, no glyph names).
    let mut post = vec![0u8; 32];
    post[0..4].copy_from_slice(&0x0003_0000u32.to_be_bytes());

    tables.push((*b"glyf", glyf));
    tables.push((*b"hmtx", hmtx));
    tables.push((*b"loca", loca));
    tables.push((*b"post", post));
    tables.sort_by_key(|(tag, _)| *tag);

    let dir_size = 12 + tables.len() * 16;
    let mut payload = Vec::new();
    let mut records: Vec<([u8; 4], u32, u32, u32)> = Vec::with_capacity(tables.len());
    let mut head_offset = 0usize;

    for (tag, data) in &tables {
        let offset = (dir_size + payload.len()) as u32;
        if tag == b"head" {
            head_offset = offset as usize;
        }
        let len = data.len() as u32;
        let csum = sfnt_checksum(data);
        payload.extend_from_slice(data);
        while !payload.len().is_multiple_of(4) {
            payload.push(0);
        }
        records.push((*tag, csum, offset, len));
    }

    let n = records.len() as u16;
    let max_pow2 = 1u16 << (15 - n.leading_zeros());
    let search_range = max_pow2 * 16;
    let entry_selector = (15 - n.leading_zeros()) as u16;
    let range_shift = n * 16 - search_range;

    let mut out = Vec::with_capacity(dir_size + payload.len());
    out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    out.extend_from_slice(&n.to_be_bytes());
    out.extend_from_slice(&search_range.to_be_bytes());
    out.extend_from_slice(&entry_selector.to_be_bytes());
    out.extend_from_slice(&range_shift.to_be_bytes());

    for (tag, csum, offset, len) in records {
        out.extend_from_slice(&tag);
        out.extend_from_slice(&csum.to_be_bytes());
        out.extend_from_slice(&offset.to_be_bytes());
        out.extend_from_slice(&len.to_be_bytes());
    }
    out.extend_from_slice(&payload);

    let total_csum = sfnt_checksum(&out);
    let adj = 0xB1B0_AFBAu32.wrapping_sub(total_csum);
    out[head_offset + 8..head_offset + 12].copy_from_slice(&adj.to_be_bytes());
    out
}

fn build_gdi_name_table(family: &str, style: &str) -> Vec<u8> {
    let utf16 = |s: &str| -> Vec<u8> {
        let mut out = Vec::with_capacity(s.len() * 2);
        for u in s.encode_utf16() {
            out.extend_from_slice(&u.to_be_bytes());
        }
        out
    };
    let full = if style.eq_ignore_ascii_case("Regular") {
        family.to_owned()
    } else {
        format!("{family} {style}")
    };
    let ps = format!("{}-{}", family.replace(' ', ""), style.replace(' ', ""));
    let unique = format!("1.000;WFM;{ps}");
    let entries: &[(u16, Vec<u8>)] = &[
        (1, utf16(family)),
        (2, utf16(style)),
        (3, utf16(&unique)),
        (4, utf16(&full)),
        (5, utf16("Version 1.000")),
        (6, utf16(&ps)),
    ];
    let count = entries.len() as u16;
    let string_offset = 6 + count * 12;
    let mut storage = Vec::new();
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_be_bytes()); // format 0
    out.extend_from_slice(&count.to_be_bytes());
    out.extend_from_slice(&string_offset.to_be_bytes());
    for (name_id, bytes) in entries {
        let off = storage.len() as u16;
        let len = bytes.len() as u16;
        storage.extend_from_slice(bytes);
        out.extend_from_slice(&3u16.to_be_bytes()); // platformID = Windows
        out.extend_from_slice(&1u16.to_be_bytes()); // encodingID = Unicode BMP
        out.extend_from_slice(&0x0409u16.to_be_bytes()); // languageID = en-US
        out.extend_from_slice(&name_id.to_be_bytes());
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(&off.to_be_bytes());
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

fn make_target(path: &Path, family: &str, source: Source) -> ActivationTarget {
    ActivationTarget {
        face_id: FaceId {
            path: path.to_path_buf(),
            index: 0,
        },
        family: family.to_owned(),
        style: "Regular".into(),
        format: FontFormat::Ttf,
        source,
    }
}

#[test]
fn win32_persistent_activation_duplicate_compaction_removal_and_session_lifecycle() {
    let pid = std::process::id();
    let family = format!("WfmTestWin32Act_{pid}");
    let tmp = TempDir::new().unwrap();
    let dir_v1 = tmp.path().join("v1");
    let dir_v2 = tmp.path().join("v2");
    fs::create_dir_all(&dir_v1).unwrap();
    fs::create_dir_all(&dir_v2).unwrap();

    let path_v1 = dir_v1.join("TestAct.ttf");
    let path_v2 = dir_v2.join("TestAct.ttf");
    let font_bytes = build_gdi_loadable_ttf(&TestFontSpec::regular(&family));
    fs::write(&path_v1, &font_bytes).unwrap();
    fs::write(&path_v2, &font_bytes).unwrap();

    // RAII guard ensures HKCU values and GDI handles are always cleaned up even on panic.
    let _guard = Win32TestGuard::new(family.clone(), vec![path_v1.clone(), path_v2.clone()]);

    let activator = WinFontsActivator::new();
    let target_v1 = make_target(&path_v1, &family, Source::Library);
    let target_v2 = make_target(&path_v2, &family, Source::Library);
    let expected_base = format!("{family} (TrueType)");
    let expected_dup = format!("{family} (2) (TrueType)");

    // 1. System font protection invariant: Source::System is NEVER activated.
    let sys_target = make_target(&path_v1, &family, Source::System);
    let sys_res = activator.activate_persistent(&[sys_target]).unwrap();
    assert!(!sys_res.changed);
    assert_eq!(sys_res.skipped_system.len(), 1);
    assert!(sys_res.activated.is_empty());

    // 2. Persistent activate v1 -> real AddFontResourceW + HKCU REG_SZ write.
    let act1 = activator
        .activate_persistent(std::slice::from_ref(&target_v1))
        .unwrap();
    assert!(
        act1.errors.is_empty(),
        "activate v1 errors: {:?}",
        act1.errors
    );
    assert!(act1.changed);
    assert_eq!(act1.activated, vec![target_v1.face_id.clone()]);

    let vals = activator.read_hkcu_values().unwrap();
    let v1_norm = normalize_path_key(&win32_font_path(&path_v1));
    assert!(
        vals.iter()
            .any(|v| v.name == expected_base && normalize_path_key(Path::new(&v.path)) == v1_norm),
        "expected HKCU entry '{expected_base}' -> {}, got matching: {:?}",
        path_v1.display(),
        vals.iter()
            .filter(|v| v.name.starts_with(&family))
            .collect::<Vec<_>>()
    );

    // 3. Re-activating v1 is idempotent (already_active, changed == false).
    let repeat = activator
        .activate_persistent(std::slice::from_ref(&target_v1))
        .unwrap();
    assert!(!repeat.changed);
    assert_eq!(repeat.already_active, vec![target_v1.face_id.clone()]);

    // 4. Persistent activate v2 (same family name, different file) -> gets "(2)" suffix.
    let act2 = activator
        .activate_persistent(std::slice::from_ref(&target_v2))
        .unwrap();
    assert!(
        act2.errors.is_empty(),
        "activate v2 errors: {:?}",
        act2.errors
    );
    assert!(act2.changed);
    let vals2 = activator.read_hkcu_values().unwrap();
    let v2_norm = normalize_path_key(&win32_font_path(&path_v2));
    assert!(
        vals2
            .iter()
            .any(|v| v.name == expected_dup && normalize_path_key(Path::new(&v.path)) == v2_norm)
    );

    // 5. Deactivate v1 -> removes base entry, compacts "(2)" down to base, drains RemoveFontResourceW to 0.
    let deact1 = activator
        .deactivate_persistent(std::slice::from_ref(&target_v1))
        .unwrap();
    assert!(
        deact1.errors.is_empty(),
        "deactivate v1 errors: {:?}",
        deact1.errors
    );
    assert!(deact1.changed);
    assert_eq!(deact1.deactivated, vec![target_v1.face_id.clone()]);
    assert_eq!(deact1.compacted_entries.len(), 1);
    assert_eq!(
        WinFontsActivator::unload_gdi_resource(&path_v1),
        0,
        "RemoveFontResourceW should already be drained to 0 for v1"
    );

    let vals3 = activator.read_hkcu_values().unwrap();
    assert!(
        vals3
            .iter()
            .any(|v| v.name == expected_base && normalize_path_key(Path::new(&v.path)) == v2_norm),
        "v2 should have compacted from '{expected_dup}' to '{expected_base}'"
    );
    assert!(!vals3.iter().any(|v| v.name == expected_dup));

    // 6. Deactivate v2 -> removes compacted base entry, drains GDI to 0, font files stay intact on disk.
    let deact2 = activator
        .deactivate_persistent(std::slice::from_ref(&target_v2))
        .unwrap();
    assert!(deact2.changed);
    assert!(deact2.errors.is_empty());
    assert_eq!(WinFontsActivator::unload_gdi_resource(&path_v2), 0);
    assert!(path_v1.is_file());
    assert!(path_v2.is_file());

    let vals4 = activator.read_hkcu_values().unwrap();
    assert!(!vals4.iter().any(|v| v.name.starts_with(&family)));

    // 7. Session activation: loads into GDI with ZERO HKCU writes, and cleans up cleanly.
    let sess = activator
        .activate_session(std::slice::from_ref(&target_v1))
        .unwrap();
    assert!(sess.errors.is_empty(), "session errors: {:?}", sess.errors);
    assert!(sess.changed);
    assert_eq!(sess.activated, vec![target_v1.face_id.clone()]);
    assert_eq!(activator.list_session_active_paths().unwrap().len(), 1);

    let vals_sess = activator.read_hkcu_values().unwrap();
    assert!(
        !vals_sess.iter().any(|v| v.name.starts_with(&family)),
        "session activation must NEVER write to HKCU"
    );

    let cleaned = activator.cleanup_session_activations().unwrap();
    assert_eq!(cleaned, 1);
    assert!(activator.list_session_active_paths().unwrap().is_empty());
    assert_eq!(
        WinFontsActivator::unload_gdi_resource(&path_v1),
        0,
        "cleanup_session_activations must drain GDI refcount to 0"
    );

    // Sanity check: system fonts dir helper resolves on Windows.
    if let Ok(sys_root) = std::env::var("SystemRoot") {
        assert!(is_system_font_path(
            &PathBuf::from(sys_root).join("Fonts").join("arial.ttf")
        ));
    }
}

#[test]
fn win32_drop_unloads_session_activations_automatically() {
    let pid = std::process::id();
    let family = format!("WfmTestWin32Drop_{pid}");
    let tmp = TempDir::new().unwrap();
    let font_path = tmp.path().join("DropSession.ttf");
    fs::write(
        &font_path,
        build_gdi_loadable_ttf(&TestFontSpec::regular(&family)),
    )
    .unwrap();

    let _guard = Win32TestGuard::new(family.clone(), vec![font_path.clone()]);
    let target = make_target(&font_path, &family, Source::Library);

    {
        let activator = WinFontsActivator::new();
        let res = activator.activate_session(&[target]).unwrap();
        assert!(res.changed);
        assert!(res.errors.is_empty());
        assert_eq!(activator.list_session_active_paths().unwrap().len(), 1);
    }

    // After activator is dropped, GDI refcount must already be drained to 0.
    assert_eq!(
        WinFontsActivator::unload_gdi_resource(&font_path),
        0,
        "Drop must unload all tracked session activations"
    );
}
