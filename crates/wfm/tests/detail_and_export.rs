use std::fs::{self, File};
use std::process::Command;
use std::sync::Arc;

use font_core::activator::InMemoryFontActivator;
use font_core::export::{DuplicateConflictKind, SLIM_OPENTYPE_FEATURE_LIMIT};
use font_core::model::{Config, LicenseVerdict, Source, TagColorKey};
use font_core::paths::DataRoot;
use font_core::scanner::ScanSourceDir;
use font_core::test_fixtures::{TestFontSpec, build_ttf};
use serde_json::Value;
use tempfile::TempDir;
use wfm::{FontService, MAX_LIMIT, ServiceError};
use zip::ZipArchive;

#[test]
fn service_detail_glyph_paging_and_export_respect_slim_full_and_root_boundaries() {
    let tmp = TempDir::new().unwrap();
    let sys_dir = tmp.path().join("sys");
    let lib_dir = tmp.path().join("lib");
    let sub_dir = lib_dir.join("HeroSans");
    fs::create_dir_all(&sys_dir).unwrap();
    fs::create_dir_all(&sub_dir).unwrap();

    let many_features: Vec<[u8; 4]> = vec![
        *b"aalt", *b"calt", *b"case", *b"ccmp", *b"dlig", *b"frac", *b"kern", *b"liga", *b"lnum",
        *b"onum", *b"pnum", *b"salt", *b"smcp", *b"ss01",
    ];

    // Hero Sans: Regular in dedicated Library subfolder + duplicate Regular in System + Bold in subfolder
    let hero_reg = TestFontSpec::regular("Hero Sans")
        .with_localized_family("英雄黑体")
        .with_codepoints(vec![b'A' as u16, b'B' as u16, '永' as u16, '和' as u16])
        .with_gsub_features(many_features);
    let hero_bold = TestFontSpec::regular("Hero Sans")
        .with_style("Bold", 700, false)
        .with_codepoints(vec![b'B' as u16, b'C' as u16, '九' as u16, '年' as u16])
        .with_gsub_features(vec![*b"vert"]);
    let hero_sys_dup =
        TestFontSpec::regular("Hero Sans").with_codepoints(vec![b'A' as u16, '永' as u16]);

    fs::write(sub_dir.join("HeroSans-Regular.ttf"), build_ttf(&hero_reg)).unwrap();
    fs::write(sub_dir.join("HeroSans-Bold.ttf"), build_ttf(&hero_bold)).unwrap();
    fs::write(sub_dir.join("OFL.txt"), "SIL Open Font License 1.1").unwrap();
    fs::write(sub_dir.join("README.md"), "# Hero Sans").unwrap();
    fs::write(sub_dir.join("unrelated.txt"), "ignore me").unwrap();
    fs::write(sys_dir.join("HeroSans-Sys.ttf"), build_ttf(&hero_sys_dup)).unwrap();

    // Loose Sans: sits directly at Library root alongside a root LICENSE.txt
    fs::write(
        lib_dir.join("LooseSans.ttf"),
        build_ttf(&TestFontSpec::regular("Loose Sans")),
    )
    .unwrap();
    fs::write(
        lib_dir.join("LICENSE.txt"),
        "Root license that must never be bundled for loose fonts",
    )
    .unwrap();

    let svc = FontService::open_with_activator(
        DataRoot::new(tmp.path().join("data"), true),
        Some(vec![
            ScanSourceDir {
                source: Source::System,
                path: sys_dir,
            },
            ScanSourceDir {
                source: Source::Library,
                path: lib_dir,
            },
        ]),
        Arc::new(InMemoryFontActivator::new()),
    )
    .unwrap();
    svc.scan().unwrap();

    svc.set_favorite("Hero Sans", true).unwrap();
    svc.set_rating("Hero Sans", 5).unwrap();
    svc.set_note("Hero Sans", "Heading specimen note").unwrap();
    svc.create_tag("Title", TagColorKey::Blue).unwrap();
    svc.attach_tag("Hero Sans", "Title").unwrap();

    // Slim detail
    let slim = svc.get_family_detail("hero sans", false).unwrap();
    assert!(slim.slim);
    assert_eq!(slim.family, "Hero Sans");
    assert_eq!(slim.localized_family.as_deref(), Some("英雄黑体"));
    assert_eq!(slim.face_count, 3);
    // Union: A, B, C (3) + 永, 和, 九, 年 (4) = 7 total, 4 CJK
    assert_eq!(slim.total_chars, 7);
    assert_eq!(slim.cjk_chars, 4);
    assert_eq!(slim.opentype_features.len(), SLIM_OPENTYPE_FEATURE_LIMIT);
    assert_eq!(slim.opentype_features_total, 15);
    assert_eq!(slim.license_verdict, LicenseVerdict::FreeCommercial);
    assert!(slim.curation.favorite);
    assert_eq!(slim.curation.rating, 5);
    assert!(slim.curation.note.is_none());
    assert!(slim.faces[0].copyright.is_none());
    assert!(slim.faces[0].file_path.is_none());
    assert!(
        slim.duplicate_conflicts
            .iter()
            .any(|c| c.kind == DuplicateConflictKind::DuplicateStyleFile)
    );
    assert!(
        slim.duplicate_conflicts
            .iter()
            .any(|c| c.kind == DuplicateConflictKind::CrossSourceFamily)
    );

    // Full detail
    let full = svc.get_family_detail("Hero Sans", true).unwrap();
    assert!(!full.slim);
    assert_eq!(full.opentype_features.len(), 15);
    assert_eq!(full.curation.note.as_deref(), Some("Heading specimen note"));
    assert!(full.faces[0].copyright.is_some());
    assert!(full.faces[0].file_path.is_some());
    assert!(full.faces[0].file_size.is_some());

    // Missing family -> ServiceError::NotFound
    assert!(matches!(
        svc.get_family_detail("Missing Family", false),
        Err(ServiceError::NotFound(_))
    ));

    // Glyph pagination & limit validation
    let page1 = svc.list_family_glyphs("Hero Sans", 0, 3).unwrap();
    assert_eq!(page1.total_chars, 7);
    assert_eq!(page1.glyphs.len(), 3);
    assert!(page1.has_more);
    assert_eq!(page1.glyphs[0].hex, "U+0041");

    let page2 = svc.list_family_glyphs("Hero Sans", 3, 10).unwrap();
    assert_eq!(page2.glyphs.len(), 4);
    assert!(!page2.has_more);

    assert!(matches!(
        svc.list_family_glyphs("Hero Sans", 0, 0),
        Err(ServiceError::InvalidLimit { .. })
    ));
    assert!(matches!(
        svc.list_family_glyphs("Hero Sans", 0, MAX_LIMIT + 1),
        Err(ServiceError::InvalidLimit { .. })
    ));

    // Export dedicated subfolder family to .zip
    let zip_dest = tmp.path().join("exports").join("hero.zip");
    let zip_res = svc.export_family("Hero Sans", &zip_dest).unwrap();
    assert!(zip_res.is_zip);
    assert_eq!(zip_res.exported_font_files.len(), 3);
    assert_eq!(zip_res.exported_license_files.len(), 2);
    let mut archive = ZipArchive::new(File::open(&zip_dest).unwrap()).unwrap();
    let mut entries: Vec<String> = (0..archive.len())
        .map(|i| archive.by_index(i).unwrap().name().to_owned())
        .collect();
    entries.sort();
    assert_eq!(
        entries,
        vec![
            "HeroSans-Bold.ttf",
            "HeroSans-Regular.ttf",
            "HeroSans-Sys.ttf",
            "OFL.txt",
            "README.md",
        ]
    );

    // Export loose Library-root family to directory -> ONLY LooseSans.ttf
    let dir_dest = tmp.path().join("exports").join("loose_dir");
    let dir_res = svc.export_family("Loose Sans", &dir_dest).unwrap();
    assert!(!dir_res.is_zip);
    assert_eq!(dir_res.exported_font_files.len(), 1);
    assert!(dir_res.exported_license_files.is_empty());
    let written: Vec<String> = fs::read_dir(&dir_dest)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(written, vec!["LooseSans.ttf"]);
}

#[test]
fn cli_detail_and_export_family_json_end_to_end() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("wfm-detail-cli");
    let root = DataRoot::new(data_dir.clone(), true);
    let mut cfg: Config = root.ensure_initialized().unwrap();
    cfg.system.scan_system_fonts = false;
    cfg.system.scan_user_fonts = false;
    root.save_config(&cfg).unwrap();

    let sub_dir = root.library_dir().join("StudioSans");
    fs::create_dir_all(&sub_dir).unwrap();
    let spec = TestFontSpec::regular("Studio Sans")
        .with_localized_family("工作室体")
        .with_codepoints(vec![b'A' as u16, b'B' as u16, '字' as u16, '体' as u16]);
    fs::write(sub_dir.join("StudioSans.ttf"), build_ttf(&spec)).unwrap();
    fs::write(sub_dir.join("LICENSE.txt"), "MIT License").unwrap();

    // Loose font directly at Library root + unrelated root README.md
    fs::write(
        root.library_dir().join("RootLoose.ttf"),
        build_ttf(&TestFontSpec::regular("Root Loose")),
    )
    .unwrap();
    fs::write(root.library_dir().join("README.md"), "Root readme").unwrap();

    let bin = env!("CARGO_BIN_EXE_wfm");

    let scan = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["scan", "--json"])
        .output()
        .unwrap();
    assert!(
        scan.status.success(),
        "scan stderr: {}",
        String::from_utf8_lossy(&scan.stderr)
    );

    // 1. Slim detail
    let slim_out = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["detail", "studio sans", "--json"])
        .output()
        .unwrap();
    assert!(
        slim_out.status.success(),
        "detail stderr: {}",
        String::from_utf8_lossy(&slim_out.stderr)
    );
    let slim_json: Value = serde_json::from_slice(&slim_out.stdout).unwrap();
    assert_eq!(slim_json["slim"], true);
    assert_eq!(slim_json["family"], "Studio Sans");
    assert_eq!(slim_json["total_chars"], 4);
    assert_eq!(slim_json["cjk_chars"], 2);
    assert!(slim_json["faces"][0].get("copyright").is_none());
    assert!(slim_json["faces"][0].get("file_path").is_none());

    // 2. Full detail
    let full_out = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["detail", "Studio Sans", "--full", "--json"])
        .output()
        .unwrap();
    assert!(full_out.status.success());
    let full_json: Value = serde_json::from_slice(&full_out.stdout).unwrap();
    assert_eq!(full_json["slim"], false);
    assert!(full_json["faces"][0]["copyright"].is_string());
    assert!(full_json["faces"][0]["file_path"].is_string());

    // 3. Missing family -> failure exit + JSON error envelope with code=not_found
    let missing = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["detail", "NoSuchFont", "--json"])
        .output()
        .unwrap();
    assert!(!missing.status.success());
    let err_json: Value = serde_json::from_slice(&missing.stderr).unwrap();
    assert_eq!(err_json["ok"], false);
    assert_eq!(err_json["error"]["code"], "not_found");

    // 4. export-family to .zip (subfolder includes LICENSE.txt)
    let zip_dest = tmp.path().join("studio.zip");
    let exp_zip = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args([
            "export-family",
            "Studio Sans",
            zip_dest.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        exp_zip.status.success(),
        "export zip stderr: {}",
        String::from_utf8_lossy(&exp_zip.stderr)
    );
    let exp_zip_json: Value = serde_json::from_slice(&exp_zip.stdout).unwrap();
    assert_eq!(exp_zip_json["is_zip"], true);
    assert_eq!(
        exp_zip_json["exported_font_files"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        exp_zip_json["exported_license_files"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // 5. export-family for loose Library-root font to directory -> excludes root README.md
    let dir_dest = tmp.path().join("root_loose_out");
    let exp_dir = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args([
            "export-family",
            "Root Loose",
            dir_dest.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(exp_dir.status.success());
    let exp_dir_json: Value = serde_json::from_slice(&exp_dir.stdout).unwrap();
    assert_eq!(exp_dir_json["is_zip"], false);
    assert_eq!(
        exp_dir_json["exported_license_files"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    assert!(dir_dest.join("RootLoose.ttf").is_file());
    assert!(!dir_dest.join("README.md").exists());
}
