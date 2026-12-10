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
