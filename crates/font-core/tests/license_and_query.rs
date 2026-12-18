use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;

use font_core::db::{FaceFilter, FamilyFilter, ScannedFileRecord, StateDb};
use font_core::license::{
    LicenseFaceInput, LicenseSource as DetailLicenseSource, assess_family_license,
    classify_license_text,
};
use font_core::model::{Face, FaceId, FontFormat, LicenseSource, LicenseVerdict, Source};
use font_core::paths::normalize_path_key;
use font_core::query::{
    FamilyScope, LicenseFilter, QueryParseError, SortOrder, parse_format_strict,
    parse_license_verdict_strict,
};
use font_core::scanner::{ScanSourceDir, scan_sources};
use font_core::test_fixtures::{TestFontSpec, build_ttc, build_ttf, build_woff1};
use tempfile::TempDir;

fn make_neutral_spec(family: &str) -> TestFontSpec {
    let mut spec = TestFontSpec::regular(family);
    spec.copyright = None;
    spec.license_text = None;
    spec.license_url = None;
    spec.manufacturer = None;
    spec
}

#[test]
fn sibling_license_detection_covers_ofl_mit_personal_paid_and_never_writes_files() {
    let tmp = TempDir::new().unwrap();
    let lib_root = tmp.path().join("library");
    let ofl_dir = lib_root.join("NotoTest");
    let mit_dir = lib_root.join("MitMono");
    let personal_dir = lib_root.join("HandScript");
    let paid_dir = lib_root.join("FoundryPro");
    for d in [&ofl_dir, &mit_dir, &personal_dir, &paid_dir] {
        fs::create_dir_all(d).unwrap();
    }

    let ofl_font = ofl_dir.join("NotoTest-Regular.ttf");
    fs::write(&ofl_font, build_ttf(&make_neutral_spec("NotoTest"))).unwrap();
    fs::write(
        ofl_dir.join("OFL.txt"),
        "SIL Open Font License Version 1.1 - Free for commercial use.",
    )
    .unwrap();

    let mit_font = mit_dir.join("MitMono.ttf");
    fs::write(&mit_font, build_ttf(&make_neutral_spec("MitMono"))).unwrap();
    fs::write(
        mit_dir.join("LICENSE.md"),
        "MIT License\nPermission is hereby granted, free of charge...",
    )
    .unwrap();

    let personal_font = personal_dir.join("HandScript.ttf");
    fs::write(&personal_font, build_ttf(&make_neutral_spec("HandScript"))).unwrap();
    fs::write(
        personal_dir.join("授权说明.txt"),
        "本字体仅限个人免费使用，商业使用需授权。",
    )
    .unwrap();

    let paid_font = paid_dir.join("FoundryPro.ttf");
    fs::write(&paid_font, build_ttf(&make_neutral_spec("FoundryPro"))).unwrap();
    fs::write(
        paid_dir.join("README.txt"),
        "Commercial License Required. Purchase a license from FoundryPro.",
    )
    .unwrap();

    // Snapshot directory entries before scanning to guarantee ZERO file writes.
    let snapshot_entries = |dir: &std::path::Path| -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    };
    let before_ofl = snapshot_entries(&ofl_dir);
    let before_personal = snapshot_entries(&personal_dir);

    let db_path = tmp.path().join("state.db");
    let mut db = StateDb::open(&db_path).unwrap();
    let sources = vec![ScanSourceDir {
        source: Source::Library,
        path: lib_root.clone(),
    }];
    scan_sources(&mut db, &sources, &HashSet::new()).unwrap();

    // Verify ZERO files were written into user/library directories.
    assert_eq!(snapshot_entries(&ofl_dir), before_ofl);
    assert_eq!(snapshot_entries(&personal_dir), before_personal);

    let ofl = db.get_family_license_assessment("NotoTest").unwrap();
    assert_eq!(ofl.verdict, LicenseVerdict::FreeCommercial);
    assert_eq!(ofl.source, DetailLicenseSource::SiblingFile);
    assert!(ofl.evidence.contains("OFL.txt"));

    let mit = db.get_family_license_assessment("MitMono").unwrap();
    assert_eq!(mit.verdict, LicenseVerdict::FreeCommercial);
    assert_eq!(mit.source, DetailLicenseSource::SiblingFile);
    assert!(mit.evidence.contains("LICENSE.md"));

    let personal = db.get_family_license_assessment("HandScript").unwrap();
    assert_eq!(personal.verdict, LicenseVerdict::FreePersonal);
    assert_eq!(personal.source, DetailLicenseSource::SiblingFile);
    assert!(personal.evidence.contains("授权说明.txt"));

    let paid = db.get_family_license_assessment("FoundryPro").unwrap();
    assert_eq!(paid.verdict, LicenseVerdict::Paid);
    assert_eq!(paid.source, DetailLicenseSource::SiblingFile);
    assert!(paid.evidence.contains("README.txt"));
}

#[test]
fn root_directory_sibling_files_are_skipped_to_prevent_cross_family_bleed() {
    let tmp = TempDir::new().unwrap();
    let lib_root = tmp.path().join("library");
    fs::create_dir_all(&lib_root).unwrap();

    // Stray LICENSE.txt sitting directly in the library root MUST NOT bleed onto fonts.
    fs::write(lib_root.join("LICENSE.txt"), "MIT License").unwrap();
    let root_font = lib_root.join("LooseFont.ttf");
    fs::write(&root_font, build_ttf(&make_neutral_spec("LooseFont"))).unwrap();

    let assessment = assess_family_license(
        &[LicenseFaceInput {
            path: root_font,
            copyright: None,
            license_text: None,
            license_url: None,
            manufacturer: None,
        }],
        &[lib_root],
    );
    assert_eq!(assessment.verdict, LicenseVerdict::Unknown);
    assert_eq!(assessment.source, DetailLicenseSource::None);
}

#[test]
fn conflicting_sibling_license_files_return_unknown_with_conflict_evidence() {
    let tmp = TempDir::new().unwrap();
    let lib_root = tmp.path().join("library");
    let conflict_dir = lib_root.join("AmbiguousFont");
    fs::create_dir_all(&conflict_dir).unwrap();

    let font_path = conflict_dir.join("Ambiguous.ttf");
    fs::write(&font_path, build_ttf(&make_neutral_spec("AmbiguousFont"))).unwrap();
    fs::write(conflict_dir.join("OFL.txt"), "SIL Open Font License 1.1").unwrap();
    fs::write(
        conflict_dir.join("README_LICENSE.txt"),
        "Personal Use Only - Non-Commercial.",
    )
    .unwrap();

    let assessment = assess_family_license(
        &[LicenseFaceInput {
            path: font_path,
            copyright: None,
            license_text: None,
            license_url: None,
            manufacturer: None,
        }],
        &[lib_root],
    );
    assert_eq!(assessment.verdict, LicenseVerdict::Unknown);
    assert_eq!(assessment.source, DetailLicenseSource::Conflict);
    assert!(
        assessment.evidence.contains("OFL.txt"),
        "expected OFL.txt in conflict evidence: {}",
        assessment.evidence
    );
    assert!(
        assessment.evidence.contains("README_LICENSE.txt"),
        "expected README_LICENSE.txt in conflict evidence: {}",
        assessment.evidence
    );
}

#[test]
fn embedded_metadata_fallback_and_classification_rules() {
    // 1. Apache-2.0, BSD, CC0, GPL+Font Exception, Chinese free-commercial
    assert_eq!(
        classify_license_text("Licensed under Apache-2.0").map(|(v, _)| v),
        Some(LicenseVerdict::FreeCommercial)
    );
    assert_eq!(
        classify_license_text("BSD-3-Clause License").map(|(v, _)| v),
        Some(LicenseVerdict::FreeCommercial)
    );
    assert_eq!(
        classify_license_text("CC0 1.0 Universal").map(|(v, _)| v),
        Some(LicenseVerdict::FreeCommercial)
    );
    assert_eq!(
        classify_license_text("GNU General Public License v3 with Font Exception").map(|(v, _)| v),
        Some(LicenseVerdict::FreeCommercial)
    );
    assert_eq!(
        classify_license_text("全社会免费商用字体").map(|(v, _)| v),
        Some(LicenseVerdict::FreeCommercial)
    );
    assert_eq!(
        classify_license_text("Free for Personal Use Only; Commercial License Required")
            .map(|(v, _)| v),
        Some(LicenseVerdict::FreePersonal)
    );
    assert_eq!(
        classify_license_text("Copyright (c) 2024 Monotype Imaging Inc. All Rights Reserved.")
            .map(|(v, _)| v),
        Some(LicenseVerdict::Paid)
    );
    assert_eq!(
        classify_license_text("Copyright (c) 2024 Unknown Author. All Rights Reserved.")
            .map(|(v, _)| v),
        None
    );

    // 2. Embedded fallback in assess_family_license when no sibling files exist
    let tmp = TempDir::new().unwrap();
    let lib_root = tmp.path().join("library");
    let font_dir = lib_root.join("EmbeddedPaid");
    fs::create_dir_all(&font_dir).unwrap();
    let font_path = font_dir.join("EmbeddedPaid.ttf");
    fs::write(&font_path, b"dummy").unwrap();

    let paid = assess_family_license(
        &[LicenseFaceInput {
            path: font_path,
            copyright: Some("Copyright (c) 2025 Founder 方正. 版权所有".into()),
            license_text: None,
            license_url: None,
            manufacturer: Some("Founder Electronics".into()),
        }],
        &[lib_root],
    );
    assert_eq!(paid.verdict, LicenseVerdict::Paid);
    assert_eq!(paid.source, DetailLicenseSource::EmbeddedMetadata);
}

#[test]
fn manual_override_persists_beats_auto_verdict_and_reverts_on_clear() {
    let tmp = TempDir::new().unwrap();
    let lib_root = tmp.path().join("library");
    let sub = lib_root.join("OverrideFam");
    fs::create_dir_all(&sub).unwrap();

    let mut spec = make_neutral_spec("OverrideFam");
    spec.license_text = Some("SIL Open Font License 1.1".into());
    fs::write(sub.join("OverrideFam.ttf"), build_ttf(&spec)).unwrap();

    let mut db = StateDb::open(&tmp.path().join("state.db")).unwrap();
    let sources = vec![ScanSourceDir {
        source: Source::Library,
        path: lib_root,
    }];
    scan_sources(&mut db, &sources, &HashSet::new()).unwrap();

    // Auto verdict is FreeCommercial via EmbeddedMetadata.
    let auto = db.get_family_license_assessment("OverrideFam").unwrap();
    assert_eq!(auto.verdict, LicenseVerdict::FreeCommercial);
    assert_eq!(auto.source, DetailLicenseSource::EmbeddedMetadata);

    // Set manual override to Paid with explicit reason.
    let overridden = db
        .set_license_override(
            "OverrideFam",
            Some(LicenseVerdict::Paid),
            Some("Enterprise license invoice #42"),
        )
        .unwrap();
    assert_eq!(overridden.verdict, LicenseVerdict::Paid);
    assert_eq!(overridden.source, DetailLicenseSource::ManualOverride);
    assert_eq!(overridden.evidence, "Enterprise license invoice #42");

    // Re-scan MUST NOT overwrite the manual override!
    scan_sources(&mut db, &sources, &HashSet::new()).unwrap();
    let after_rescan = db.get_family_license_assessment("OverrideFam").unwrap();
    assert_eq!(after_rescan.verdict, LicenseVerdict::Paid);
    assert_eq!(after_rescan.source, DetailLicenseSource::ManualOverride);

    let fam = db.query_families(&FamilyFilter::default(), 50, 0).unwrap();
    assert_eq!(fam.items[0].license_verdict, LicenseVerdict::Paid);
    assert_eq!(fam.items[0].license_source, LicenseSource::Manual);

    // Clearing the override (None) MUST revert to the auto verdict!
    let reverted = db.set_license_override("OverrideFam", None, None).unwrap();
    assert_eq!(reverted.verdict, LicenseVerdict::FreeCommercial);
    assert_eq!(reverted.source, DetailLicenseSource::EmbeddedMetadata);

    let fam_after = db.query_families(&FamilyFilter::default(), 50, 0).unwrap();
    assert_eq!(
        fam_after.items[0].license_verdict,
        LicenseVerdict::FreeCommercial
    );
    assert_eq!(fam_after.items[0].license_source, LicenseSource::Auto);
}

#[test]
fn query_search_filters_contains_chars_sorts_scopes_and_coverage_invariant() {
    let tmp = TempDir::new().unwrap();
    let lib_root = tmp.path().join("library");
    let sys_root = tmp.path().join("system");
    let dir_a = lib_root.join("AlphaCjk");
    let dir_b = lib_root.join("BetaVar");
    let dir_c = lib_root.join("GammaPaid");
    let dir_d = lib_root.join("DeltaUnknown");
    for d in [&sys_root, &dir_a, &dir_b, &dir_c, &dir_d] {
        fs::create_dir_all(d).unwrap();
    }

    // 1. AlphaCjk (.ttc, 2 faces, rare CJK chars 永和九年 + 𠀀 U+20000 via DB test below, Han + Latin, liga + vert, FreeCommercial)
    let rare_cjk: Vec<u16> = vec![
        b'A' as u16,
        b'B' as u16,
        '永' as u16,
        '和' as u16,
        '九' as u16,
        '年' as u16,
        '龘' as u16, // U+9F98 rare BMP CJK
    ];
    let mut alpha_reg = make_neutral_spec("Alpha Sans")
        .with_localized_family("阿尔法黑体")
        .with_codepoints(rare_cjk.clone())
        .with_gsub_features(vec![*b"liga", *b"vert"]);
    alpha_reg.postscript_name = Some("AlphaCJK-RegularPS".into());
    alpha_reg.license_text = Some("SIL Open Font License 1.1".into());
    let mut alpha_bold = make_neutral_spec("Alpha Sans")
        .with_style("Bold", 700, false)
        .with_codepoints(vec![b'A' as u16, '永' as u16, '龖' as u16]) // U+9F96 only in Bold!
        .with_gsub_features(vec![*b"tnum"]);
    alpha_bold.postscript_name = Some("AlphaCJK-BoldPS".into());
    alpha_bold.license_text = Some("SIL Open Font License 1.1".into());
    fs::write(dir_a.join("Alpha.ttc"), build_ttc(&[alpha_reg, alpha_bold])).unwrap();

    // 2. BetaVar (.woff, 1 variable face, Latin + Cyrillic, smcp, FreePersonal via sibling file)
    let mut beta_codepoints: Vec<u16> = (b'A' as u16..=b'Z' as u16).collect();
    beta_codepoints.extend(0x0410u16..=0x042Fu16); // Cyrillic
    let mut beta = make_neutral_spec("Beta Mono")
        .with_variable(true)
        .with_codepoints(beta_codepoints)
        .with_gsub_features(vec![*b"smcp", *b"ss01"]);
    beta.postscript_name = Some("BetaMonoVF-Regular".into());
    fs::write(dir_b.join("Beta.woff"), build_woff1(&beta)).unwrap();
    fs::write(dir_b.join("LICENSE.txt"), "Personal Use Only").unwrap();

    // 3. GammaPaid (.ttf, 1 face, Latin, kern, Paid via embedded metadata)
    let mut gamma = make_neutral_spec("Gamma Serif").with_gsub_features(vec![*b"kern"]);
    gamma.copyright = Some("Copyright (c) Monotype Imaging. All Rights Reserved.".into());
    fs::write(dir_c.join("Gamma.ttf"), build_ttf(&gamma)).unwrap();

    // 4. DeltaUnknown (.ttf, 1 face, Unknown license)
    let delta = make_neutral_spec("Delta Neutral");
    fs::write(dir_d.join("Delta.ttf"), build_ttf(&delta)).unwrap();

    // 5. System font (.ttf, 1 face, System source -> always active)
    let sys_font = make_neutral_spec("WinSystemUI");
    fs::write(sys_root.join("WinSystemUI.ttf"), build_ttf(&sys_font)).unwrap();

    let mut db = StateDb::open(&tmp.path().join("state.db")).unwrap();
    let sources = vec![
        ScanSourceDir {
            source: Source::System,
            path: sys_root,
        },
        ScanSourceDir {
            source: Source::Library,
            path: lib_root,
        },
    ];
    let mut active_keys = HashSet::new();
    active_keys.insert(normalize_path_key(&dir_c.join("Gamma.ttf")));
    scan_sources(&mut db, &sources, &active_keys).unwrap();

    // Mark Beta Mono as favorite & Alpha Sans as session-active via direct SQLite update to test scopes.
    db.set_family_curation(
        "Beta Mono",
        true,
        5,
        None,
        LicenseVerdict::FreePersonal,
        LicenseSource::Auto,
    )
    .unwrap();

    // Verify search across English family, localized_family, and postscript_name (case-insensitive).
    let by_eng = db
        .query_families(
            &FamilyFilter {
                search: Some("beta mono".into()),
                ..Default::default()
            },
            50,
            0,
        )
        .unwrap();
    assert_eq!(by_eng.total, 1);
    assert_eq!(by_eng.items[0].family, "Beta Mono");

    let by_loc = db
        .query_families(
            &FamilyFilter {
                search: Some("阿尔法".into()),
                ..Default::default()
            },
            50,
            0,
        )
        .unwrap();
    assert_eq!(by_loc.total, 1);
    assert_eq!(by_loc.items[0].family, "Alpha Sans");

    let by_ps = db
        .query_families(
            &FamilyFilter {
                search: Some("betamonovf".into()),
                ..Default::default()
            },
            50,
            0,
        )
        .unwrap();
    assert_eq!(by_ps.total, 1);
    assert_eq!(by_ps.items[0].family, "Beta Mono");

    // Verify contains_chars uses Family union cmap_ranges across faces (龘 in Regular + 龖 in Bold)!
    let hit_union = db
        .query_families(
            &FamilyFilter {
                contains_chars: Some("永 和 九 年 龘 龖".into()),
                ..Default::default()
            },
            50,
            0,
        )
        .unwrap();
    assert_eq!(hit_union.total, 1);
    assert_eq!(hit_union.items[0].family, "Alpha Sans");

    // Missing even one rare character -> zero hits!
    let miss_rare = db
        .query_families(
            &FamilyFilter {
                contains_chars: Some("永和九年饕".into()),
                ..Default::default()
            },
            50,
            0,
        )
        .unwrap();
    assert_eq!(miss_rare.total, 0);

    // Verify script filter (Han, CJK alias, Cyrillic, case-insensitive).
    let cjk = db
        .query_families(
            &FamilyFilter {
                script: Some("cjk".into()),
                ..Default::default()
            },
            50,
            0,
        )
        .unwrap();
    assert_eq!(cjk.total, 1);
    assert_eq!(cjk.items[0].family, "Alpha Sans");

    let cyr = db
        .query_families(
            &FamilyFilter {
                script: Some("CYRILLIC".into()),
                ..Default::default()
            },
            50,
            0,
        )
        .unwrap();
    assert_eq!(cyr.total, 1);
    assert_eq!(cyr.items[0].family, "Beta Mono");

    // Verify OpenType feature filter (case-insensitive).
    let ss01 = db
        .query_families(
            &FamilyFilter {
                opentype_feature: Some("SS01".into()),
                ..Default::default()
            },
            50,
            0,
        )
        .unwrap();
    assert_eq!(ss01.total, 1);
    assert_eq!(ss01.items[0].family, "Beta Mono");

    // Verify format + variable_only filters.
    let woff_var = db
        .query_families(
            &FamilyFilter {
                format: Some(FontFormat::Woff),
                variable_only: true,
                ..Default::default()
            },
            50,
            0,
        )
        .unwrap();
    assert_eq!(woff_var.total, 1);
    assert_eq!(woff_var.items[0].family, "Beta Mono");

    // Verify license=free aggregate alias (= FreeCommercial OR FreePersonal).
    let free = db
        .query_families(
            &FamilyFilter {
                license: Some(LicenseFilter::Free),
                ..Default::default()
            },
            50,
            0,
        )
        .unwrap();
    let free_names: Vec<&str> = free.items.iter().map(|f| f.family.as_str()).collect();
    assert_eq!(free_names, vec!["Alpha Sans", "Beta Mono"]);

    // Verify LicenseCoverage invariant: classified + unclassified == faces ALWAYS!
    let all = db.query_families(&FamilyFilter::default(), 50, 0).unwrap();
    // Faces: Alpha(2, FreeCommercial) + Beta(1, FreePersonal) + Gamma(1, Paid) + Delta(1, Unknown) + WinSystemUI(1, Unknown) = 6 faces
    assert_eq!(all.coverage.faces, 6);
    assert_eq!(all.coverage.classified, 4);
    assert_eq!(all.coverage.unclassified, 2);
    assert_eq!(
        all.coverage.classified + all.coverage.unclassified,
        all.coverage.faces
    );

    let all_faces = db.query_faces(&FaceFilter::default(), 50, 0).unwrap();
    assert_eq!(all_faces.coverage.faces, 6);
    assert_eq!(all_faces.coverage.classified, 4);
    assert_eq!(all_faces.coverage.unclassified, 2);
    assert_eq!(
        all_faces.coverage.classified + all_faces.coverage.unclassified,
        all_faces.coverage.faces
    );

    // Verify scopes & scope_counts.
    let counts = db.scope_counts().unwrap();
    assert_eq!(counts.all, 5);
    assert_eq!(counts.favorites, 1);
    assert_eq!(counts.recent_imports, 4); // 4 Library families, System excluded
    assert_eq!(counts.active, 2); // Gamma + WinSystemUI
    assert_eq!(counts.inactive, 3);
    assert_eq!(counts.system, 1);
    assert_eq!(counts.session_active, 0);

    // Verify sort orders: NameAsc, NameDesc, FacesDesc, ActiveFirst.
    let asc: Vec<String> = all.items.iter().map(|f| f.family.clone()).collect();
    assert_eq!(
        asc,
        vec![
            "Alpha Sans",
            "Beta Mono",
            "Delta Neutral",
            "Gamma Serif",
            "WinSystemUI"
        ]
    );

    let desc = db
        .query_families(
            &FamilyFilter {
                sort: SortOrder::NameDesc,
                ..Default::default()
            },
            50,
            0,
        )
        .unwrap();
    let desc_names: Vec<String> = desc.items.iter().map(|f| f.family.clone()).collect();
    assert_eq!(
        desc_names,
        vec![
            "WinSystemUI",
            "Gamma Serif",
            "Delta Neutral",
            "Beta Mono",
            "Alpha Sans"
        ]
    );

    let faces_desc = db
        .query_families(
            &FamilyFilter {
                sort: SortOrder::FacesDesc,
                ..Default::default()
            },
            50,
            0,
        )
        .unwrap();
    assert_eq!(faces_desc.items[0].family, "Alpha Sans"); // 2 faces

    let active_first = db
        .query_families(
            &FamilyFilter {
                sort: SortOrder::ActiveFirst,
                ..Default::default()
            },
            50,
            0,
        )
        .unwrap();
    assert!(active_first.items[0].is_active());
    assert!(active_first.items[1].is_active());
    assert!(!active_first.items[2].is_active());
}

#[test]
fn recent_desc_sort_orders_by_newest_mtime_and_unknown_enums_list_valid_values() {
    let tmp = TempDir::new().unwrap();
    let mut db = StateDb::open(&tmp.path().join("state.db")).unwrap();

    let insert_with_mtime = |db: &mut StateDb, family: &str, mtime_secs: i64| {
        let p = PathBuf::from(format!("library/{family}.ttf"));
        let key = normalize_path_key(&p);
        let face = Face {
            id: FaceId {
                path: p.clone(),
                index: 0,
            },
            source: Source::Library,
            format: FontFormat::Ttf,
            family: family.into(),
            localized_family: None,
            style: "Regular".into(),
            postscript_name: Some(format!("{family}-Regular")),
            active: false,
            session_only: false,
            is_variable: false,
            weight_class: 400,
            is_italic: false,
            glyph_count: 10,
            char_count: 10,
            cjk_count: 0,
            scripts: vec!["Latin".into()],
            opentype_features: vec![],
            copyright: None,
            license_text: None,
            license_url: None,
            version: None,
            designer: None,
            manufacturer: None,
            file_size: 1024,
            file_hash: None,
            cmap_ranges: vec![(0x41, 0x5A)],
        };
        db.upsert_file_and_faces(
            &ScannedFileRecord {
                normalized_path: key,
                original_path: p,
                source: Source::Library,
                format: FontFormat::Ttf,
                mtime_secs,
                mtime_nanos: 0,
                file_size: 1024,
                file_hash: None,
            },
            &[face],
        )
        .unwrap();
    };

    insert_with_mtime(&mut db, "OldestFam", 1_000);
    insert_with_mtime(&mut db, "NewestFam", 9_000);
    insert_with_mtime(&mut db, "MiddleFam", 5_000);

    let recent = db
        .query_families(
            &FamilyFilter {
                sort: SortOrder::RecentDesc,
                ..Default::default()
            },
            50,
            0,
        )
        .unwrap();
    let names: Vec<&str> = recent.items.iter().map(|f| f.family.as_str()).collect();
    assert_eq!(names, vec!["NewestFam", "MiddleFam", "OldestFam"]);

    // Unknown enum errors MUST list all valid values.
    let fmt_err = parse_format_strict("woff2").unwrap_err();
    assert!(matches!(fmt_err, QueryParseError::UnknownFormat { .. }));
    let fmt_msg = fmt_err.to_string();
    for v in ["ttf", "otf", "ttc", "otc", "woff"] {
        assert!(fmt_msg.contains(v), "missing {v} in {fmt_msg}");
    }

    let lic_err = LicenseFilter::parse_strict("bogus").unwrap_err();
    assert!(matches!(lic_err, QueryParseError::UnknownLicense { .. }));
    let lic_msg = lic_err.to_string();
    for v in [
        "free",
        "free_commercial",
        "free_personal",
        "paid",
        "unknown",
    ] {
        assert!(lic_msg.contains(v), "missing {v} in {lic_msg}");
    }

    let sort_err = SortOrder::parse_strict("random").unwrap_err();
    assert!(matches!(sort_err, QueryParseError::UnknownSort { .. }));
    let sort_msg = sort_err.to_string();
    for v in [
        "name_asc",
        "name_desc",
        "faces_desc",
        "recent_desc",
        "active_first",
    ] {
        assert!(sort_msg.contains(v), "missing {v} in {sort_msg}");
    }

    let scope_err = FamilyScope::parse_strict("mystery").unwrap_err();
    assert!(matches!(scope_err, QueryParseError::UnknownScope { .. }));
    let scope_msg = scope_err.to_string();
    for v in [
        "all",
        "favorites",
        "recent_imports",
        "active",
        "session_active",
        "inactive",
        "system",
    ] {
        assert!(scope_msg.contains(v), "missing {v} in {scope_msg}");
    }

    let verdict_err = parse_license_verdict_strict("free").unwrap_err();
    assert!(matches!(
        verdict_err,
        QueryParseError::UnknownLicenseVerdict { .. }
    ));
    let verdict_msg = verdict_err.to_string();
    for v in ["free_commercial", "free_personal", "paid", "unknown"] {
        assert!(verdict_msg.contains(v), "missing {v} in {verdict_msg}");
    }
}

#[test]
fn status_and_scope_counts_aggregate_via_sql_without_reading_json_columns() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("state.db");
    let mut db = StateDb::open(&db_path).unwrap();

    let make_face = |path: &PathBuf,
                     index: u32,
                     family: &str,
                     source: Source,
                     active: bool,
                     session_only: bool| Face {
        id: FaceId {
            path: path.clone(),
            index,
        },
        source,
        format: FontFormat::Ttf,
        family: family.into(),
        localized_family: None,
        style: if index == 0 {
            "Regular".into()
        } else {
            "Bold".into()
        },
        postscript_name: None,
        active,
        session_only,
        is_variable: false,
        weight_class: if index == 0 { 400 } else { 700 },
        is_italic: false,
        glyph_count: 16,
        char_count: 16,
        cjk_count: 0,
        scripts: vec!["Latin".into()],
        opentype_features: vec!["liga".into()],
        copyright: None,
        license_text: None,
        license_url: None,
        version: None,
        designer: None,
        manufacturer: None,
        file_size: 1024,
        file_hash: None,
        cmap_ranges: vec![(0x41, 0x5A)],
    };

    let upsert =
        |db: &mut StateDb, rel: &str, source: Source, mtime_secs: i64, faces: Vec<Face>| {
            let p = PathBuf::from(rel);
            let key = normalize_path_key(&p);
            db.upsert_file_and_faces(
                &ScannedFileRecord {
                    normalized_path: key,
                    original_path: p,
                    source,
                    format: FontFormat::Ttf,
                    mtime_secs,
                    mtime_nanos: 0,
                    file_size: 1024,
                    file_hash: None,
                },
                &faces,
            )
            .unwrap();
        };

    let now_secs = chrono::Utc::now().timestamp();

    // 1. Library family recent ONLY via RFC3339 updated_at (old mtime_secs = 1_000), inactive.
    let p1 = PathBuf::from("library/recent_updated_at.ttf");
    upsert(
        &mut db,
        "library/recent_updated_at.ttf",
        Source::Library,
        1_000,
        vec![make_face(
            &p1,
            0,
            "Lib Recent By UpdatedAt",
            Source::Library,
            false,
            false,
        )],
    );

    // 2. Library family recent ONLY via mtime_secs (updated_at backdated to 2000), active persistent.
    let p2 = PathBuf::from("library/recent_mtime.ttf");
    let k2 = normalize_path_key(&p2);
    upsert(
        &mut db,
        "library/recent_mtime.ttf",
        Source::Library,
        now_secs,
        vec![make_face(
            &p2,
            0,
            "Lib Recent By Mtime",
            Source::Library,
            true,
            false,
        )],
    );

    // 3. Library family stale on both updated_at & mtime_secs, 2 faces (1 session-active, 1 inactive).
    let p3 = PathBuf::from("library/stale_session.ttc");
    let k3 = normalize_path_key(&p3);
    upsert(
        &mut db,
        "library/stale_session.ttc",
        Source::Library,
        1_000,
        vec![
            make_face(&p3, 0, "Lib Stale Session", Source::Library, true, true),
            make_face(&p3, 1, "Lib Stale Session", Source::Library, false, false),
        ],
    );

    // 4. Library family stale, inactive even though session_only bit is 1 (must NOT count as session_active).
    let p4 = PathBuf::from("library/inactive_session_flag.ttf");
    let k4 = normalize_path_key(&p4);
    upsert(
        &mut db,
        "library/inactive_session_flag.ttf",
        Source::Library,
        1_000,
        vec![make_face(
            &p4,
            0,
            "Lib Inactive SessionFlagOnly",
            Source::Library,
            false,
            true,
        )],
    );

    // 5. User family marked favorite (with case/whitespace variation), inactive (must NOT count as recent_imports).
    let p5 = PathBuf::from("user/user_fav.ttf");
    upsert(
        &mut db,
        "user/user_fav.ttf",
        Source::User,
        now_secs,
        vec![make_face(
            &p5,
            0,
            "User Favorite",
            Source::User,
            false,
            false,
        )],
    );
    db.set_favorite("  user favorite  ", true).unwrap();
    // Orphan favorite without any indexed face MUST NOT inflate favorite counts.
    db.set_favorite("Deleted Ghost Family", true).unwrap();

    // 6. System family, active (must count in system & active, NEVER in recent_imports).
    let p6 = PathBuf::from("system/sys_core.ttf");
    upsert(
        &mut db,
        "system/sys_core.ttf",
        Source::System,
        now_secs,
        vec![make_face(
            &p6,
            0,
            "System Core",
            Source::System,
            true,
            false,
        )],
    );

    // 7. Two trash items.
    for idx in 1..=2 {
        let trash_item = font_core::TrashItem {
            id: format!("trash-{idx}"),
            trash_filename: format!("trashed_{idx}.ttf"),
            original_path: PathBuf::from(format!("library/trashed_{idx}.ttf")),
            library_id: Some("default".into()),
            family_name: format!("Trashed Fam {idx}"),
            style_name: "Regular".into(),
            trashed_at: "2026-01-01T00:00:00Z".into(),
            file_size: 512,
        };
        db.insert_trash_item(
            &trash_item,
            &tmp.path().join(format!("Trash/trashed_{idx}.ttf")),
        )
        .unwrap();
    }

    // Backdate updated_at on files 2, 3, 4 and replace all JSON text columns in `faces` with raw
    // non-text BLOBs (`X'FFFE'`). Any SQL query that projects or reads `cmap_ranges_json`,
    // `scripts_json`, or `opentype_features_json` as String/JSON will fail immediately!
    {
        let raw = rusqlite::Connection::open(&db_path).unwrap();
        for key in [&k2, &k3, &k4] {
            raw.execute(
                "UPDATE font_files SET updated_at = '2000-01-01T00:00:00Z' WHERE normalized_path = ?1",
                rusqlite::params![key],
            )
            .unwrap();
        }
        raw.execute(
            "UPDATE faces SET
                cmap_ranges_json = X'FFFE',
                scripts_json = X'FFFE',
                opentype_features_json = X'FFFE'",
            [],
        )
        .unwrap();
    }

    let scopes = db
        .scope_counts()
        .expect("scope_counts must aggregate via scalar SQL without reading JSON columns");
    assert_eq!(scopes.all, 6);
    assert_eq!(scopes.favorites, 1);
    assert_eq!(scopes.recent_imports, 2);
    assert_eq!(scopes.active, 3);
    assert_eq!(scopes.session_active, 1);
    assert_eq!(scopes.inactive, 3);
    assert_eq!(scopes.system, 1);
    assert_eq!(scopes.trash, 2);

    let status = db
        .status_counts()
        .expect("status_counts must aggregate via scalar SQL without reading JSON columns");
    assert_eq!(status.total_files, 6);
    assert_eq!(status.total_faces, 7);
    assert_eq!(status.total_families, 6);
    assert_eq!(status.active_families, 3);
    assert_eq!(status.inactive_families, 3);
    assert_eq!(status.system_families, 1);
    assert_eq!(status.favorite_families, 1);
    assert_eq!(status.trash_count, 2);
}

#[test]
fn lazy_projection_skips_json_columns_until_filtered_and_matches_cjk_ext_aliases_and_sorts() {
    use font_core::model::TagColorKey;

    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("state.db");
    let mut db = StateDb::open(&db_path).unwrap();

    // 1. ExtCjk Sans (.ttc, 2 faces, CJK Ext-B U+20000 in Regular + Ext-G U+30EDE in Bold)
    let p_ext = PathBuf::from("library/ext_cjk.ttc");
    let ext_reg = Face {
        id: FaceId {
            path: p_ext.clone(),
            index: 0,
        },
        source: Source::Library,
        format: FontFormat::Ttc,
        family: "ExtCjk Sans".into(),
        localized_family: Some("扩展汉字测试体".into()),
        style: "Regular".into(),
        postscript_name: Some("ExtCjkSans-Regular".into()),
        active: false,
        session_only: false,
        is_variable: false,
        weight_class: 400,
        is_italic: false,
        glyph_count: 100,
        char_count: 50,
        cjk_count: 10,
        scripts: vec!["Han".into(), "Latin".into()],
        opentype_features: vec!["liga".into(), "vert".into()],
        copyright: None,
        license_text: None,
        license_url: None,
        version: None,
        designer: None,
        manufacturer: None,
        file_size: 4096,
        file_hash: None,
        cmap_ranges: vec![(0x41, 0x5A), (0x4E00, 0x4E05), (0x20000, 0x20002)],
    };
    let ext_bold = Face {
        id: FaceId {
            path: p_ext.clone(),
            index: 1,
        },
        style: "Bold".into(),
        postscript_name: Some("ExtCjkSans-Bold".into()),
        weight_class: 700,
        opentype_features: vec!["tnum".into()],
        cmap_ranges: vec![(0x41, 0x5A), (0x30EDE, 0x30EDF)],
        ..ext_reg.clone()
    };
    db.upsert_file_and_faces(
        &ScannedFileRecord {
            normalized_path: normalize_path_key(&p_ext),
            original_path: p_ext,
            source: Source::Library,
            format: FontFormat::Ttc,
            mtime_secs: 3_000,
            mtime_nanos: 0,
            file_size: 4096,
            file_hash: None,
        },
        &[ext_reg, ext_bold],
    )
    .unwrap();
    db.set_family_curation(
        "ExtCjk Sans",
        false,
        4,
        None,
        LicenseVerdict::FreeCommercial,
        LicenseSource::Auto,
    )
    .unwrap();

    // 2. Flex Mono (.woff, variable, Cyrillic + Latin, smcp, FreePersonal, Favorite + Tag + Collection)
    let p_flex = PathBuf::from("library/flex_mono.woff");
    let flex_face = Face {
        id: FaceId {
            path: p_flex.clone(),
            index: 0,
        },
        source: Source::Library,
        format: FontFormat::Woff,
        family: "Flex Mono".into(),
        localized_family: None,
        style: "Regular".into(),
        postscript_name: Some("FlexMonoVF-Regular".into()),
        active: true,
        session_only: true,
        is_variable: true,
        weight_class: 400,
        is_italic: false,
        glyph_count: 80,
        char_count: 60,
        cjk_count: 0,
        scripts: vec!["Cyrillic".into(), "Latin".into()],
        opentype_features: vec!["smcp".into()],
        copyright: None,
        license_text: None,
        license_url: None,
        version: None,
        designer: None,
        manufacturer: None,
        file_size: 2048,
        file_hash: None,
        cmap_ranges: vec![(0x41, 0x5A), (0x0410, 0x042F)],
    };
    db.upsert_file_and_faces(
        &ScannedFileRecord {
            normalized_path: normalize_path_key(&p_flex),
            original_path: p_flex,
            source: Source::Library,
            format: FontFormat::Woff,
            mtime_secs: 9_000,
            mtime_nanos: 0,
            file_size: 2048,
            file_hash: None,
        },
        &[flex_face],
    )
    .unwrap();
    db.set_family_curation(
        "Flex Mono",
        true,
        5,
        None,
        LicenseVerdict::FreePersonal,
        LicenseSource::Auto,
    )
    .unwrap();
    let tag = db.create_tag("Code", TagColorKey::Blue).unwrap();
    db.attach_tag("Flex Mono", "Code").unwrap();
    let col = db.create_collection("Dev Pack", None).unwrap();
    db.add_to_collection("Dev Pack", "Flex Mono").unwrap();

    // 3. System Core (.ttf, active, System, Unknown license)
    let p_sys = PathBuf::from("system/sys_ui.ttf");
    let sys_face = Face {
        id: FaceId {
            path: p_sys.clone(),
            index: 0,
        },
        source: Source::System,
        format: FontFormat::Ttf,
        family: "System UI".into(),
        localized_family: None,
        style: "Regular".into(),
        postscript_name: Some("SystemUI-Regular".into()),
        active: true,
        session_only: false,
        is_variable: false,
        weight_class: 400,
        is_italic: false,
        glyph_count: 40,
        char_count: 26,
        cjk_count: 0,
        scripts: vec!["Latin".into()],
        opentype_features: vec!["kern".into()],
        copyright: None,
        license_text: None,
        license_url: None,
        version: None,
        designer: None,
        manufacturer: None,
        file_size: 1024,
        file_hash: None,
        cmap_ranges: vec![(0x41, 0x5A)],
    };
    db.upsert_file_and_faces(
        &ScannedFileRecord {
            normalized_path: normalize_path_key(&p_sys),
            original_path: p_sys,
            source: Source::System,
            format: FontFormat::Ttf,
            mtime_secs: 1_000,
            mtime_nanos: 0,
            file_size: 1024,
            file_hash: None,
        },
        &[sys_face],
    )
    .unwrap();

    // --- Part A: Supplementary-plane CJK (U+20000 & U+30EDE), script aliases, features & sorts ---
    let ext_fam = db
        .query_families(
            &FamilyFilter {
                contains_chars: Some("𠀀 𰻞".into()),
                ..Default::default()
            },
            50,
            0,
        )
        .unwrap();
    assert_eq!(ext_fam.total, 1);
    assert_eq!(ext_fam.items[0].family, "ExtCjk Sans");
    assert_eq!(ext_fam.coverage.faces, 2);
    assert_eq!(ext_fam.coverage.classified, 2);
    assert_eq!(ext_fam.coverage.unclassified, 0);

    let ext_face = db
        .query_faces(
            &FaceFilter {
                contains_chars: Some("𰻞".into()),
                ..Default::default()
            },
            50,
            0,
        )
        .unwrap();
    assert_eq!(ext_face.total, 1);
    assert_eq!(ext_face.items[0].family, "ExtCjk Sans");
    assert_eq!(ext_face.items[0].style, "Bold");

    for alias in ["cjk", "Chinese", "HAN"] {
        let hit_fam = db
            .query_families(
                &FamilyFilter {
                    script: Some(alias.into()),
                    ..Default::default()
                },
                50,
                0,
            )
            .unwrap();
        assert_eq!(
            hit_fam.total, 1,
            "family script alias {alias} must match Han"
        );
        assert_eq!(hit_fam.items[0].family, "ExtCjk Sans");

        let hit_faces = db
            .query_faces(
                &FaceFilter {
                    script: Some(alias.into()),
                    ..Default::default()
                },
                50,
                0,
            )
            .unwrap();
        assert_eq!(
            hit_faces.total, 2,
            "face script alias {alias} must match Han"
        );
    }

    // --- Part B: Poison `cmap_ranges_json` -> routine & script/feature queries NEVER read it ---
    let raw = rusqlite::Connection::open(&db_path).unwrap();
    raw.execute("UPDATE faces SET cmap_ranges_json = X'FFFE'", [])
        .unwrap();

    for sort in SortOrder::ALL {
        let fam_res = db
            .query_families(
                &FamilyFilter {
                    sort,
                    ..Default::default()
                },
                50,
                0,
            )
            .expect("query_families without contains_chars must never read cmap_ranges_json");
        assert_eq!(fam_res.total, 3);
        assert_eq!(
            fam_res.coverage.classified + fam_res.coverage.unclassified,
            fam_res.coverage.faces
        );

        let face_res = db
            .query_faces(
                &FaceFilter {
                    sort,
                    ..Default::default()
                },
                50,
                0,
            )
            .expect("query_faces without contains_chars must never read cmap_ranges_json");
        assert_eq!(face_res.total, 4);
        assert!(!face_res.items[0].scripts.is_empty());
    }

    // Script & OpenType feature filters still work while cmap_ranges_json is poisoned!
    let script_only = db
        .query_families(
            &FamilyFilter {
                script: Some("chinese".into()),
                opentype_feature: Some("liga".into()),
                ..Default::default()
            },
            50,
            0,
        )
        .expect("script+feature filter must not read cmap_ranges_json");
    assert_eq!(script_only.total, 1);
    assert_eq!(script_only.items[0].family, "ExtCjk Sans");

    // Collection & Tag scopes also work without reading cmap_ranges_json.
    assert_eq!(
        db.query_families(
            &FamilyFilter {
                scope: FamilyScope::Collection(col.id),
                ..Default::default()
            },
            50,
            0
        )
        .unwrap()
        .total,
        1
    );
    assert_eq!(
        db.query_faces(
            &FaceFilter {
                scope: FamilyScope::Tag(tag.id),
                ..Default::default()
            },
            50,
            0
        )
        .unwrap()
        .total,
        1
    );

    // Passing non-empty contains_chars MUST read cmap_ranges_json (and fail on poisoned BLOB).
    assert!(
        db.query_families(
            &FamilyFilter {
                contains_chars: Some("A".into()),
                ..Default::default()
            },
            50,
            0
        )
        .is_err()
    );
    assert!(
        db.query_faces(
            &FaceFilter {
                contains_chars: Some("A".into()),
                ..Default::default()
            },
            50,
            0
        )
        .is_err()
    );

    // --- Part C: Poison `opentype_features_json` -> skipped unless opentype_feature is passed ---
    raw.execute("UPDATE faces SET opentype_features_json = X'FFFE'", [])
        .unwrap();
    assert_eq!(
        db.query_families(
            &FamilyFilter {
                search: Some("flexmonovf".into()),
                ..Default::default()
            },
            50,
            0
        )
        .expect("query_families without opentype_feature must never read opentype_features_json")
        .total,
        1
    );
    assert_eq!(
        db.query_faces(&FaceFilter::default(), 50, 0)
            .expect("query_faces without opentype_feature must never read opentype_features_json")
            .total,
        4
    );
    assert!(
        db.query_families(
            &FamilyFilter {
                opentype_feature: Some("smcp".into()),
                ..Default::default()
            },
            50,
            0
        )
        .is_err()
    );

    // --- Part D: Poison `scripts_json` on non-page rows -> query_families skips all, query_faces decodes page only ---
    raw.execute(
        "UPDATE faces SET scripts_json = X'FFFE' WHERE NOT (family = 'ExtCjk Sans' AND face_index = 0)",
        [],
    )
    .unwrap();
    let page_one_face = db.query_faces(&FaceFilter::default(), 1, 0).expect(
        "query_faces without script filter must only decode scripts_json for the returned page",
    );
    assert_eq!(page_one_face.total, 4);
    assert_eq!(page_one_face.items.len(), 1);
    assert_eq!(
        page_one_face.items[0].scripts,
        vec!["Han".to_string(), "Latin".to_string()]
    );

    raw.execute("UPDATE faces SET scripts_json = X'FFFE'", [])
        .unwrap();
    assert_eq!(
        db.query_families(&FamilyFilter::default(), 50, 0)
            .expect("query_families without script filter must never read scripts_json")
            .total,
        3
    );
    // Read-only connection desktop catalog query ALSO succeeds with all three JSON columns poisoned!
    let ro_db = StateDb::open_readonly(&db_path).unwrap();
    let ro_snap = ro_db
        .query_desktop_catalog(&font_core::DesktopCatalogQuery {
            family_filter: Some(FamilyFilter::default()),
            collection_name: None,
            tag_name: None,
        })
        .expect(
            "query_desktop_catalog on read-only connection must never read poisoned JSON columns",
        );
    assert_eq!(ro_snap.families.len(), 3);
    assert_eq!(ro_snap.jump_candidates.len(), 3);
    assert_eq!(ro_snap.scope_counts.all, 3);
    assert!(
        db.query_families(
            &FamilyFilter {
                script: Some("han".into()),
                ..Default::default()
            },
            50,
            0
        )
        .is_err()
    );
}
