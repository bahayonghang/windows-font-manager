use std::fs;
use std::process::Command;
use std::sync::Arc;

use font_core::activator::InMemoryFontActivator;
use font_core::db::{FaceFilter, FamilyFilter};
use font_core::model::{Config, Source};
use font_core::paths::DataRoot;
use font_core::scanner::ScanSourceDir;
use font_core::test_fixtures::{TestFontSpec, build_ttc, build_ttf, build_woff1};
use serde_json::Value;
use tempfile::TempDir;
use wfm::{DEFAULT_LIMIT, FontService, MAX_LIMIT, PageParams, ServiceError, pipe_name_for_root};

#[test]
fn font_service_scans_paginates_and_rejects_oversized_limits() {
    let tmp = TempDir::new().unwrap();
    let data_root = DataRoot::new(tmp.path().join("data"), true);
    let lib_dir = tmp.path().join("library");
    fs::create_dir_all(&lib_dir).unwrap();

    for idx in 0..5 {
        let name = format!("Sample Family {idx:02}");
        fs::write(
            lib_dir.join(format!("sample_{idx:02}.ttf")),
            build_ttf(&TestFontSpec::regular(name)),
        )
        .unwrap();
    }

    let svc = FontService::open_with_activator(
        data_root.clone(),
        Some(vec![ScanSourceDir {
            source: Source::Library,
            path: lib_dir,
        }]),
        Arc::new(InMemoryFontActivator::new()),
    )
    .unwrap();

    let report = svc.scan().unwrap();
    assert_eq!(report.parsed_files, 5);
    assert_eq!(report.total_families, 5);

    // Default limit is 50 and slim projection is true.
    let default_page = svc
        .list_families(&FamilyFilter::default(), PageParams::default())
        .unwrap();
    assert_eq!(default_page.limit, DEFAULT_LIMIT);
    assert_eq!(default_page.total, 5);
    assert_eq!(default_page.items.len(), 5);
    assert!(!default_page.has_more);
    assert_eq!(default_page.next_offset, None);
    assert!(default_page.slim);

    // Explicit pagination windowing.
    let page1 = svc
        .list_families(&FamilyFilter::default(), PageParams::new(Some(2), Some(0)))
        .unwrap();
    assert_eq!(page1.items.len(), 2);
    assert!(page1.has_more);
    assert_eq!(page1.next_offset, Some(2));

    let page2 = svc
        .list_families(&FamilyFilter::default(), PageParams::new(Some(2), Some(4)))
        .unwrap();
    assert_eq!(page2.items.len(), 1);
    assert!(!page2.has_more);
    assert_eq!(page2.next_offset, None);

    // Limit > MAX_LIMIT (200) MUST return an explicit error (never silently truncate).
    let err = svc
        .list_families(
            &FamilyFilter::default(),
            PageParams::new(Some(MAX_LIMIT + 1), None),
        )
        .unwrap_err();
    assert!(matches!(
        err,
        ServiceError::InvalidLimit {
            requested: 201,
            max: 200
        }
    ));

    let err_zero = svc
        .list_faces(&FaceFilter::default(), PageParams::new(Some(0), None))
        .unwrap_err();
    assert!(matches!(
        err_zero,
        ServiceError::InvalidLimit { requested: 0, .. }
    ));

    // Deterministic Named Pipe name derived from data root.
    let pipe = pipe_name_for_root(&data_root);
    assert!(pipe.starts_with(r"\\.\pipe\wfm-"));
    assert_eq!(pipe.len(), r"\\.\pipe\wfm-".len() + 16);
}

#[test]
fn cli_json_end_to_end_status_scan_list_and_error_handling() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("wfm-cli-data");
    let root = DataRoot::new(data_dir.clone(), true);
    let mut cfg: Config = root.ensure_initialized().unwrap();
    // Disable real OS font folders so the CLI test stays 100% isolated.
    cfg.system.scan_system_fonts = false;
    cfg.system.scan_user_fonts = false;
    root.save_config(&cfg).unwrap();

    // Seed synthetic fonts inside the isolated default Library/.
    fs::write(
        root.library_dir().join("Solo.woff"),
        build_woff1(
            &TestFontSpec::regular("Solo Mono")
                .with_localized_family("独奏等宽")
                .with_variable(true),
        ),
    )
    .unwrap();
    fs::write(
        root.library_dir().join("Pair.ttc"),
        build_ttc(&[
            TestFontSpec::regular("Pair Sans").with_style("Regular", 400, false),
            TestFontSpec::regular("Pair Sans").with_style("Bold", 700, false),
        ]),
    )
    .unwrap();

    let bin = env!("CARGO_BIN_EXE_wfm");

    // 1. wfm scan --json
    let scan_out = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["scan", "--json"])
        .output()
        .unwrap();
    assert!(
        scan_out.status.success(),
        "scan stderr: {}",
        String::from_utf8_lossy(&scan_out.stderr)
    );
    let scan_json: Value = serde_json::from_slice(&scan_out.stdout).unwrap();
    assert_eq!(scan_json["parsed_files"], 2);
    assert_eq!(scan_json["total_faces"], 3);
    assert_eq!(scan_json["total_families"], 2);

    // 2. wfm status --json
    let status_out = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["status", "--json"])
        .output()
        .unwrap();
    assert!(status_out.status.success());
    let status_json: Value = serde_json::from_slice(&status_out.stdout).unwrap();
    assert_eq!(status_json["portable"], true);
    assert_eq!(status_json["total_families"], 2);
    assert_eq!(status_json["total_faces"], 3);

    // 3. wfm list-families --json --limit 1 --offset 0
    let fam_out = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["list-families", "--json", "--limit", "1", "--offset", "0"])
        .output()
        .unwrap();
    assert!(fam_out.status.success());
    let fam_json: Value = serde_json::from_slice(&fam_out.stdout).unwrap();
    assert_eq!(fam_json["total"], 2);
    assert_eq!(fam_json["limit"], 1);
    assert_eq!(fam_json["offset"], 0);
    assert_eq!(fam_json["has_more"], true);
    assert_eq!(fam_json["next_offset"], 1);
    assert_eq!(fam_json["slim"], true);
    assert_eq!(fam_json["items"].as_array().unwrap().len(), 1);

    // 4. wfm list-faces --json
    let faces_out = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["list-faces", "--json"])
        .output()
        .unwrap();
    assert!(faces_out.status.success());
    let faces_json: Value = serde_json::from_slice(&faces_out.stdout).unwrap();
    assert_eq!(faces_json["total"], 3);
    assert_eq!(faces_json["slim"], true);
    assert_eq!(faces_json["items"].as_array().unwrap().len(), 3);

    // 5. wfm list-families --json --limit 201 -> non-zero exit + structured JSON error
    let err_out = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["list-families", "--json", "--limit", "201"])
        .output()
        .unwrap();
    assert!(!err_out.status.success());
    let err_json: Value = serde_json::from_slice(&err_out.stderr).unwrap();
    assert_eq!(err_json["ok"], false);
    assert_eq!(err_json["error"]["code"], "invalid_limit");
}

#[test]
fn service_scan_with_progress_streams_batches_and_preserves_headless_scan_report_contract() {
    let tmp = TempDir::new().unwrap();
    let data_root = DataRoot::new(tmp.path().join("data"), true);
    let lib_dir = tmp.path().join("library");
    let sub_dir = lib_dir.join("ofl-pack");
    fs::create_dir_all(&sub_dir).unwrap();

    fs::write(
        sub_dir.join("OFL.txt"),
        "SIL Open Font License Version 1.1 - Free for commercial use.",
    )
    .unwrap();
    for idx in 0..36 {
        fs::write(
            sub_dir.join(format!("pack_{idx:02}.ttf")),
            build_ttf(&TestFontSpec::regular(format!("Pack Family {idx:02}"))),
        )
        .unwrap();
    }

    let svc = FontService::open_with_activator(
        data_root,
        Some(vec![ScanSourceDir {
            source: Source::Library,
            path: lib_dir,
        }]),
        Arc::new(InMemoryFontActivator::new()),
    )
    .unwrap();

    let mut events = Vec::new();
    let cold_report = svc.scan_with_progress(|prog| events.push(prog)).unwrap();
    assert_eq!(cold_report.total_files, 36);
    assert_eq!(cold_report.parsed_files, 36);
    assert_eq!(cold_report.cached_files, 0);
    assert_eq!(cold_report.removed_files, 0);
    assert_eq!(cold_report.total_families, 36);
    assert_eq!(cold_report.total_faces, 36);
    assert!(cold_report.errors.is_empty());

    assert!(!events.is_empty());
    for pair in events.windows(2) {
        assert!(pair[0].processed_files <= pair[1].processed_files);
    }
    assert_eq!(events.last().unwrap().processed_files, 36);
    assert!(events.iter().filter(|e| e.batch_committed).count() >= 2);

    // Detail schema and sibling license classification remain 100% compatible without file_hash.
    let detail = svc.get_family_detail("Pack Family 00", true).unwrap();
    assert_eq!(detail.family, "Pack Family 00");
    assert_eq!(
        detail.license_verdict,
        font_core::model::LicenseVerdict::FreeCommercial
    );

    // Headless `svc.scan()` delegates to the same pipeline and hits 100% warm cache.
    let warm_report = svc.scan().unwrap();
    assert_eq!(warm_report.total_files, 36);
    assert_eq!(warm_report.parsed_files, 0);
    assert_eq!(warm_report.cached_files, 36);
    assert_eq!(warm_report.removed_files, 0);
    assert_eq!(warm_report.total_families, 36);
}
