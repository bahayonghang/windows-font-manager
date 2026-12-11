use std::collections::HashSet;
use std::fs;

use font_core::db::{FamilyFilter, StateDb};
use font_core::model::{FontFormat, LicenseSource, LicenseVerdict, Source};
use font_core::parser::{ParseError, parse_font_bytes, parse_font_file};
use font_core::scanner::{ScanSourceDir, scan_sources};
use font_core::test_fixtures::{TestFontSpec, build_ttc, build_ttf, build_woff1};
use tempfile::TempDir;

#[test]
fn parser_extracts_ttf_metadata_variable_flag_scripts_and_features() {
    let mut cps: Vec<u16> = (b'A' as u16..=b'Z' as u16).collect();
    // Add 3 CJK Unified Ideographs + 1 Hiragana char
    cps.extend([0x4E2D, 0x6587, 0x5B57, 0x3042]);

    let spec = TestFontSpec::regular("Aurora Sans")
        .with_localized_family("极光黑体")
        .with_style("Bold Italic", 700, true)
        .with_variable(true)
        .with_codepoints(cps)
        .with_gsub_features(vec![*b"liga", *b"smcp"]);

    let bytes = build_ttf(&spec);
    let faces = parse_font_bytes(&bytes, Some(FontFormat::Ttf)).unwrap();
    assert_eq!(faces.len(), 1);
    let f = &faces[0];
    assert_eq!(f.index, 0);
    assert_eq!(f.family, "Aurora Sans");
    assert_eq!(f.localized_family.as_deref(), Some("极光黑体"));
    assert_eq!(f.style, "Bold Italic");
    assert_eq!(f.weight_class, 700);
    assert!(f.is_italic);
    assert!(f.is_variable);
    assert_eq!(f.char_count, 30);
    assert_eq!(f.cjk_count, 3);
    assert!(f.scripts.contains(&"Latin".to_string()));
    assert!(f.scripts.contains(&"Han".to_string()));
    assert!(f.scripts.contains(&"Hiragana".to_string()));
    assert_eq!(f.opentype_features, vec!["liga", "smcp"]);
    assert_eq!(
        f.cmap_ranges,
        vec![
            (0x0041, 0x005A),
            (0x3042, 0x3042),
            (0x4E2D, 0x4E2D),
            (0x5B57, 0x5B57),
            (0x6587, 0x6587),
        ]
    );
}

#[test]
fn parser_handles_multi_face_ttc_and_woff1_compression() {
    let regular = TestFontSpec::regular("Harbor Serif").with_style("Regular", 400, false);
    let bold = TestFontSpec::regular("Harbor Serif").with_style("Bold", 700, false);

    let ttc_bytes = build_ttc(&[regular.clone(), bold]);
    let ttc_faces = parse_font_bytes(&ttc_bytes, Some(FontFormat::Ttc)).unwrap();
    assert_eq!(ttc_faces.len(), 2);
    assert_eq!(ttc_faces[0].index, 0);
    assert_eq!(ttc_faces[0].style, "Regular");
    assert_eq!(ttc_faces[1].index, 1);
    assert_eq!(ttc_faces[1].style, "Bold");

    let woff_bytes = build_woff1(&regular);
    assert_eq!(&woff_bytes[0..4], b"wOFF");
    let woff_faces = parse_font_bytes(&woff_bytes, Some(FontFormat::Woff)).unwrap();
    assert_eq!(woff_faces.len(), 1);
    assert_eq!(woff_faces[0].family, "Harbor Serif");
    assert_eq!(woff_faces[0].char_count, regular.codepoints.len() as u32);
}

#[test]
fn parser_decodes_legacy_gbk_names_including_mislabelled_mac_roman() {
    let (gbk_bytes, _, _) = encoding_rs::GBK.encode("方正测试体");
    // 1. Platform 3 encoding 3 (Windows PRC GBK)
    let win_gbk = TestFontSpec::regular("Legacy Win GBK").with_gbk_win_family(gbk_bytes.to_vec());
    let faces = parse_font_bytes(&build_ttf(&win_gbk), Some(FontFormat::Ttf)).unwrap();
    assert_eq!(faces[0].family, "Legacy Win GBK");
    assert_eq!(faces[0].localized_family.as_deref(), Some("方正测试体"));

    // 2. Mislabelled Mac Roman (platform 1, encoding 0, lang 0) containing raw GBK bytes
    let (gbk_mac_bytes, _, _) = encoding_rs::GBK.encode("思源测试黑");
    let mac_gbk = TestFontSpec::regular("Legacy Mac GBK")
        .with_gbk_mac_mislabelled_family(gbk_mac_bytes.to_vec());
    let faces = parse_font_bytes(&build_ttf(&mac_gbk), Some(FontFormat::Ttf)).unwrap();
    assert_eq!(faces[0].localized_family.as_deref(), Some("思源测试黑"));
}

#[test]
fn parser_rejects_corrupt_font_files_cleanly() {
    let tmp = TempDir::new().unwrap();
    let bad = tmp.path().join("broken.ttf");
    fs::write(&bad, b"not a valid font file at all").unwrap();
    let err = parse_font_file(&bad).unwrap_err();
    assert!(matches!(
        err,
        ParseError::UnsupportedFormat | ParseError::InvalidFont(_)
    ));
}

#[test]
fn incremental_scanner_caches_hits_handles_corrupt_files_and_prunes_deleted() {
    let tmp = TempDir::new().unwrap();
    let sys_dir = tmp.path().join("sys");
    let lib_dir = tmp.path().join("lib");
    fs::create_dir_all(&sys_dir).unwrap();
    fs::create_dir_all(&lib_dir).unwrap();

    let sys_font = sys_dir.join("SysUI.ttf");
    fs::write(&sys_font, build_ttf(&TestFontSpec::regular("SysUI"))).unwrap();

    let lib_ttc = lib_dir.join("Dual.ttc");
    fs::write(
        &lib_ttc,
        build_ttc(&[
            TestFontSpec::regular("Dual Family").with_style("Regular", 400, false),
            TestFontSpec::regular("Dual Family").with_style("Bold", 700, false),
        ]),
    )
    .unwrap();

    let corrupt = lib_dir.join("Corrupt.ttf");
    fs::write(&corrupt, b"corrupt-bytes-1234567890").unwrap();

    let mut db = StateDb::open(&tmp.path().join("state.db")).unwrap();
    let sources = vec![
        ScanSourceDir {
            source: Source::System,
            path: sys_dir.clone(),
        },
        ScanSourceDir {
            source: Source::Library,
            path: lib_dir.clone(),
        },
    ];

    // First scan: parses 2 valid files (3 faces), records 1 corrupt file error.
    let first = scan_sources(&mut db, &sources, &HashSet::new()).unwrap();
    assert_eq!(first.total_files, 3);
    assert_eq!(first.parsed_files, 2);
    assert_eq!(first.cached_files, 0);
    assert_eq!(first.total_faces, 3);
    assert_eq!(first.total_families, 2);
    assert_eq!(first.errors.len(), 1);
    assert_eq!(first.errors[0].path, corrupt);

    // Add curation on "Dual Family" so we verify deletion preserves curation.
    db.set_family_curation(
        "Dual Family",
        true,
        4,
        None,
        LicenseVerdict::FreeCommercial,
        LicenseSource::Manual,
    )
    .unwrap();

    // Second scan without changes: both valid files hit incremental cache!
    let second = scan_sources(&mut db, &sources, &HashSet::new()).unwrap();
    assert_eq!(second.parsed_files, 0);
    assert_eq!(second.cached_files, 2);
    assert_eq!(second.removed_files, 0);
    assert_eq!(second.errors.len(), 1);

    // Delete lib_ttc and corrupt; add a new WOFF1 file.
    fs::remove_file(&lib_ttc).unwrap();
    fs::remove_file(&corrupt).unwrap();
    fs::write(
        lib_dir.join("WebFace.woff"),
        build_woff1(&TestFontSpec::regular("WebFace")),
    )
    .unwrap();

    let third = scan_sources(&mut db, &sources, &HashSet::new()).unwrap();
    assert_eq!(third.cached_files, 1); // SysUI stayed cached
    assert_eq!(third.parsed_files, 1); // WebFace parsed
    assert_eq!(third.removed_files, 1); // Dual.ttc pruned
    assert_eq!(third.errors.len(), 0);
    assert_eq!(third.total_families, 2);
    assert!(db.has_family_curation("Dual Family").unwrap());

    let (families, total) = db.list_families(&FamilyFilter::default(), 50, 0).unwrap();
    assert_eq!(total, 2);
    let names: Vec<&str> = families.iter().map(|f| f.family.as_str()).collect();
    assert_eq!(names, vec!["SysUI", "WebFace"]);

    // Modify WebFace.woff with a different family & size: scanner must re-parse it.
    let modified_spec = TestFontSpec::regular("WebFace Renamed")
        .with_localized_family("网页重命名体")
        .with_variable(true);
    fs::write(lib_dir.join("WebFace.woff"), build_woff1(&modified_spec)).unwrap();
    let fourth = scan_sources(&mut db, &sources, &HashSet::new()).unwrap();
    assert_eq!(fourth.cached_files, 1); // SysUI stayed cached
    assert_eq!(fourth.parsed_files, 1); // WebFace.woff re-parsed
    let (families, _) = db.list_families(&FamilyFilter::default(), 50, 0).unwrap();
    let names: Vec<&str> = families.iter().map(|f| f.family.as_str()).collect();
    assert_eq!(names, vec!["SysUI", "WebFace Renamed"]);
}
