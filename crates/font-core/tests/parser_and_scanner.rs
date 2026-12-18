use std::collections::HashSet;
use std::fs;

use font_core::db::{DbError, FamilyFilter, StateDb, StateDbPool};
use font_core::license::LicenseSource as DetailLicenseSource;
use font_core::model::{FontFormat, LicenseSource, LicenseVerdict, Source};
use font_core::parser::{ParseError, parse_font_bytes, parse_font_file};
use font_core::paths::normalize_path_key;
use font_core::scanner::{
    ScanProgress, ScanSourceDir, scan_sources, scan_sources_pooled,
    scan_sources_pooled_with_progress,
};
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

#[test]
fn warm_scan_performs_zero_sqlite_writes_and_incrementally_reconciles_active_removed_and_licenses()
{
    let tmp = TempDir::new().unwrap();
    let lib_dir = tmp.path().join("lib");
    let alpha_dir = lib_dir.join("alpha");
    let beta_dir = lib_dir.join("beta");
    let gamma_dir = lib_dir.join("gamma");
    for d in [&alpha_dir, &beta_dir, &gamma_dir] {
        fs::create_dir_all(d).unwrap();
    }

    let neutral = |family: &str, style: &str, weight: u16| {
        let mut s = TestFontSpec::regular(family).with_style(style, weight, false);
        s.copyright = None;
        s.license_text = None;
        s.license_url = None;
        s.manufacturer = None;
        s
    };

    let alpha_reg = alpha_dir.join("Alpha-Regular.ttf");
    fs::write(
        &alpha_reg,
        build_ttf(&neutral("FamilyAlpha", "Regular", 400)),
    )
    .unwrap();
    fs::write(
        alpha_dir.join("OFL.txt"),
        "SIL Open Font License Version 1.1 - Free for commercial use.",
    )
    .unwrap();

    let beta_reg = beta_dir.join("Beta-Regular.ttf");
    let beta_bold = beta_dir.join("Beta-Bold.ttf");
    fs::write(&beta_reg, build_ttf(&neutral("FamilyBeta", "Regular", 400))).unwrap();
    fs::write(&beta_bold, build_ttf(&neutral("FamilyBeta", "Bold", 700))).unwrap();

    let gamma_reg = gamma_dir.join("Gamma-Regular.ttf");
    fs::write(
        &gamma_reg,
        build_ttf(&neutral("FamilyGamma", "Regular", 400)),
    )
    .unwrap();

    let pool = StateDbPool::open(&tmp.path().join("state.db")).unwrap();
    let sources = vec![ScanSourceDir {
        source: Source::Library,
        path: lib_dir.clone(),
    }];

    // 1. Cold scan parses 4 files across 3 families and assesses automatic licenses.
    let cold = scan_sources_pooled(&pool, &sources, &HashSet::new()).unwrap();
    assert_eq!(cold.total_files, 4);
    assert_eq!(cold.parsed_files, 4);
    assert_eq!(cold.cached_files, 0);
    assert_eq!(cold.total_families, 3);

    let alpha_lic = pool
        .with_read(|db| db.get_family_license_assessment("FamilyAlpha"))
        .unwrap();
    assert_eq!(alpha_lic.verdict, LicenseVerdict::FreeCommercial);
    assert_eq!(alpha_lic.source, DetailLicenseSource::SiblingFile);

    // Apply manual license override & curation on FamilyBeta and FamilyGamma.
    pool.with_write(|db| {
        db.set_family_curation(
            "FamilyBeta",
            true,
            5,
            Some("Brand serif"),
            LicenseVerdict::Paid,
            LicenseSource::Manual,
        )?;
        db.set_license_override(
            "FamilyBeta",
            Some(LicenseVerdict::Paid),
            Some("Enterprise license"),
        )?;
        db.set_family_curation(
            "FamilyGamma",
            true,
            4,
            Some("Keep curation after delete"),
            LicenseVerdict::FreePersonal,
            LicenseSource::Manual,
        )?;
        Ok::<_, DbError>(())
    })
    .unwrap();

    // 2. 100% warm cache scan (zero disk or activation changes): MUST execute ZERO SQLite writes!
    let warm_before = pool
        .with_write(|db| Ok::<_, DbError>(db.total_changes()))
        .unwrap();
    let warm = scan_sources_pooled(&pool, &sources, &HashSet::new()).unwrap();
    let warm_after = pool
        .with_write(|db| Ok::<_, DbError>(db.total_changes()))
        .unwrap();
    assert_eq!(warm.parsed_files, 0);
    assert_eq!(warm.cached_files, 4);
    assert_eq!(warm.removed_files, 0);
    assert_eq!(
        warm_after - warm_before,
        0,
        "100% warm scan with unchanged mtime/size/source/active must perform zero SQLite writes"
    );

    // 3. Toggle active state ONLY for Gamma-Regular.ttf: updates only that 1 file (1 faces row + 1 font_files row)
    //    and performs ZERO family_curation rewrites.
    let mut active_keys = HashSet::new();
    active_keys.insert(normalize_path_key(&gamma_reg));
    let act_before = pool
        .with_write(|db| Ok::<_, DbError>(db.total_changes()))
        .unwrap();
    let act_scan = scan_sources_pooled(&pool, &sources, &active_keys).unwrap();
    let act_after = pool
        .with_write(|db| Ok::<_, DbError>(db.total_changes()))
        .unwrap();
    assert_eq!(act_scan.parsed_files, 0);
    assert_eq!(act_scan.cached_files, 4);
    assert_eq!(act_scan.removed_files, 0);
    assert_eq!(
        act_after - act_before,
        2,
        "only Gamma-Regular.ttf (1 faces row + 1 font_files row) should be updated; untouched files and family_curation must not be rewritten"
    );
    let (fams, _) = pool
        .with_read(|db| db.list_families(&FamilyFilter::default(), 50, 0))
        .unwrap();
    let gamma_summary = fams.iter().find(|f| f.family == "FamilyGamma").unwrap();
    assert!(gamma_summary.is_active());

    // 4. Delete Gamma-Regular.ttf (all faces of FamilyGamma removed) and Beta-Bold.ttf (FamilyBeta retains Beta-Regular.ttf),
    //    and drop a new MIT LICENSE.txt into beta_dir.
    fs::remove_file(&gamma_reg).unwrap();
    fs::remove_file(&beta_bold).unwrap();
    fs::write(
        beta_dir.join("LICENSE.txt"),
        "MIT License\nPermission is hereby granted, free of charge...",
    )
    .unwrap();

    let del_before = pool
        .with_write(|db| Ok::<_, DbError>(db.total_changes()))
        .unwrap();
    let del_scan = scan_sources_pooled(&pool, &sources, &HashSet::new()).unwrap();
    let del_after = pool
        .with_write(|db| Ok::<_, DbError>(db.total_changes()))
        .unwrap();
    assert_eq!(del_scan.parsed_files, 0);
    assert_eq!(del_scan.cached_files, 2);
    assert_eq!(del_scan.removed_files, 2);
    assert_eq!(del_scan.total_families, 2);
    // 2 deleted font_files + 2 cascaded faces + 1 affected remaining family (FamilyBeta) license upsert = 5 changes.
    // Untouched FamilyAlpha and deleted-all-faces FamilyGamma must NOT have family_curation rewritten!
    assert_eq!(
        del_after - del_before,
        5,
        "only removed files/faces (4 rows) and affected remaining FamilyBeta (1 row) should be written; untouched FamilyAlpha must not be re-assessed"
    );

    // FamilyGamma curation survived deletion of all its files.
    assert!(
        pool.with_read(|db| db.has_family_curation("FamilyGamma"))
            .unwrap()
    );

    // FamilyBeta manual override (Paid) was NOT clobbered by incremental auto-license assessment,
    // while its underlying auto verdict was updated to FreeCommercial from LICENSE.txt.
    let beta_effective = pool
        .with_read(|db| db.get_family_license_assessment("FamilyBeta"))
        .unwrap();
    assert_eq!(beta_effective.verdict, LicenseVerdict::Paid);
    assert_eq!(beta_effective.source, DetailLicenseSource::ManualOverride);
    assert_eq!(beta_effective.evidence, "Enterprise license");

    let beta_reverted = pool
        .with_write(|db| db.set_license_override("FamilyBeta", None, None))
        .unwrap();
    assert_eq!(beta_reverted.verdict, LicenseVerdict::FreeCommercial);
    assert_eq!(beta_reverted.source, DetailLicenseSource::SiblingFile);
    assert!(beta_reverted.evidence.contains("LICENSE.txt"));

    // 5. Single-file modification + single-file addition: modify Beta-Regular.ttf in place with a new style/family
    //    and embedded license metadata, and add Delta.ttf; untouched FamilyAlpha must NOT have family_curation rewritten.
    let mut delta_spec = neutral("FamilyDelta", "Regular", 400);
    delta_spec.license_text = Some("Free for personal use only, non-commercial.".into());
    fs::write(lib_dir.join("Delta.ttf"), build_ttf(&delta_spec)).unwrap();

    let mut beta_mod = neutral("FamilyBeta", "Medium", 500).with_variable(true);
    beta_mod.version = Some("2.100".into());
    fs::write(&beta_reg, build_ttf(&beta_mod)).unwrap();

    let mod_scan = scan_sources_pooled(&pool, &sources, &HashSet::new()).unwrap();
    assert_eq!(mod_scan.total_files, 3);
    assert_eq!(mod_scan.cached_files, 1); // Alpha-Regular.ttf hit warm cache
    assert_eq!(mod_scan.parsed_files, 2); // Beta-Regular.ttf modified + Delta.ttf added
    assert_eq!(mod_scan.removed_files, 0);
    assert_eq!(mod_scan.total_families, 3);

    let delta_lic = pool
        .with_read(|db| db.get_family_license_assessment("FamilyDelta"))
        .unwrap();
    assert_eq!(delta_lic.verdict, LicenseVerdict::FreePersonal);
    assert_eq!(delta_lic.source, DetailLicenseSource::EmbeddedMetadata);
}

#[test]
fn parallel_batched_scanner_skips_sha256_parses_diverse_formats_and_emits_monotonic_progress() {
    let tmp = TempDir::new().unwrap();
    let lib_dir = tmp.path().join("lib");
    fs::create_dir_all(&lib_dir).unwrap();

    // Seed 38 valid font files (> 32 batch threshold so >= 2 batch commits occur) across TTF, TTC, WOFF1, and GBK,
    // plus 2 corrupt files = 40 total candidate font files.
    for idx in 0..34 {
        let mut cps: Vec<u16> = (b'A' as u16..=b'Z' as u16).collect();
        cps.extend([0x4E2D, 0x6587]);
        let spec = TestFontSpec::regular(format!("Batch Sans {idx:02}"))
            .with_variable(idx % 2 == 0)
            .with_codepoints(cps)
            .with_gsub_features(vec![*b"liga", *b"tnum"]);
        fs::write(
            lib_dir.join(format!("batch_{idx:02}.ttf")),
            build_ttf(&spec),
        )
        .unwrap();
    }

    // Multi-face TTC (2 faces)
    fs::write(
        lib_dir.join("multi_collection.ttc"),
        build_ttc(&[
            TestFontSpec::regular("Parallel TTC").with_style("Regular", 400, false),
            TestFontSpec::regular("Parallel TTC").with_style("Bold", 700, false),
        ]),
    )
    .unwrap();

    // WOFF1 compressed font
    fs::write(
        lib_dir.join("compressed_web.woff"),
        build_woff1(&TestFontSpec::regular("Parallel WOFF")),
    )
    .unwrap();

    // Legacy Windows GBK + mislabelled Mac Roman GBK fonts
    let (gbk_win_bytes, _, _) = encoding_rs::GBK.encode("并行方正体");
    fs::write(
        lib_dir.join("legacy_win_gbk.ttf"),
        build_ttf(
            &TestFontSpec::regular("Parallel Win GBK").with_gbk_win_family(gbk_win_bytes.to_vec()),
        ),
    )
    .unwrap();

    let (gbk_mac_bytes, _, _) = encoding_rs::GBK.encode("并行思源黑");
    fs::write(
        lib_dir.join("legacy_mac_gbk.ttf"),
        build_ttf(
            &TestFontSpec::regular("Parallel Mac GBK")
                .with_gbk_mac_mislabelled_family(gbk_mac_bytes.to_vec()),
        ),
    )
    .unwrap();

    // 2 corrupt files
    fs::write(lib_dir.join("corrupt_a.ttf"), b"not-a-font-a").unwrap();
    fs::write(lib_dir.join("corrupt_b.otf"), b"not-a-font-b").unwrap();

    let pool = StateDbPool::open(&tmp.path().join("state.db")).unwrap();
    let sources = vec![ScanSourceDir {
        source: Source::Library,
        path: lib_dir.clone(),
    }];

    let mut progress_events: Vec<ScanProgress> = Vec::new();
    let report = scan_sources_pooled_with_progress(&pool, &sources, &HashSet::new(), |prog| {
        progress_events.push(prog);
    })
    .unwrap();

    assert_eq!(report.total_files, 40);
    assert_eq!(report.parsed_files, 38);
    assert_eq!(report.cached_files, 0);
    assert_eq!(report.removed_files, 0);
    assert_eq!(report.total_families, 38);
    assert_eq!(report.total_faces, 39); // 37 single-face + 1 two-face TTC
    assert_eq!(report.errors.len(), 2);

    // Progress contract: non-empty, constant total_files == 40, monotonically non-decreasing processed_files,
    // final processed_files == total_files, and >= 2 batch_committed notifications for 38 parsed files.
    assert!(!progress_events.is_empty());
    for ev in &progress_events {
        assert_eq!(ev.total_files, 40);
        assert!(ev.processed_files <= ev.total_files);
    }
    for pair in progress_events.windows(2) {
        assert!(
            pair[0].processed_files <= pair[1].processed_files,
            "processed_files must be monotonically non-decreasing: {:?} -> {:?}",
            pair[0],
            pair[1]
        );
        assert!(pair[0].parsed_files <= pair[1].parsed_files);
    }
    assert_eq!(progress_events.last().unwrap().processed_files, 40);
    let committed_batches = progress_events.iter().filter(|p| p.batch_committed).count();
    assert!(
        committed_batches >= 2,
        "expected >= 2 batch commits for 38 parsed files, got {committed_batches}"
    );

    // Whole-file SHA-256 must be skipped during scan (`file_hash` is None on all scanned files).
    let cached_map = pool.with_read(|db| db.get_cached_scan_files()).unwrap();
    assert_eq!(cached_map.len(), 38);
    for meta in cached_map.values() {
        assert!(
            meta.file_hash.is_none(),
            "scanner must skip whole-file SHA-256 computation for {}",
            meta.normalized_path
        );
    }

    // Verify TTC, WOFF1, GBK localized names, OpenType features, and CJK cmap_ranges all parsed accurately.
    let (all_fams, total) = pool
        .with_read(|db| db.list_families(&FamilyFilter::default(), 200, 0))
        .unwrap();
    assert_eq!(total, 38);
    let ttc_fam = all_fams
        .iter()
        .find(|f| f.family == "Parallel TTC")
        .unwrap();
    assert_eq!(ttc_fam.face_count, 2);

    let win_gbk = all_fams
        .iter()
        .find(|f| f.family == "Parallel Win GBK")
        .unwrap();
    assert_eq!(win_gbk.localized_family.as_deref(), Some("并行方正体"));

    let mac_gbk = all_fams
        .iter()
        .find(|f| f.family == "Parallel Mac GBK")
        .unwrap();
    assert_eq!(mac_gbk.localized_family.as_deref(), Some("并行思源黑"));

    let feat_filter = FamilyFilter {
        contains_chars: Some("中文".into()),
        opentype_feature: Some("tnum".into()),
        ..Default::default()
    };
    let (_, feat_total) = pool
        .with_read(|db| db.list_families(&feat_filter, 200, 0))
        .unwrap();
    assert_eq!(feat_total, 34);
}
