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

#[test]
fn desktop_catalog_aggregates_unbounded_families_and_jump_candidates_in_one_read_while_agent_limits_hold()
 {
    use font_core::DesktopCatalogQuery;
    use font_core::activator::ActivationMode;
    use font_core::db::ScannedFileRecord;
    use font_core::model::{Face, FaceId, FontFormat, LicenseSource, LicenseVerdict, TagColorKey};
    use font_core::paths::normalize_path_key;
    use serde_json::json;
    use wfm::{CallerContext, dispatch_tool};

    let tmp = TempDir::new().unwrap();
    let data_root = DataRoot::new(tmp.path().join("data"), true);
    let sys_dir = tmp.path().join("sys");
    let lib_dir = tmp.path().join("library");
    fs::create_dir_all(&sys_dir).unwrap();
    fs::create_dir_all(&lib_dir).unwrap();

    // Create 1 real Library font file on disk so we can exercise move_to_trash cleanly,
    // plus seed 240 additional families directly into state.db (> MAX_LIMIT = 200).
    let trashable_path = lib_dir.join("TrashMe.ttf");
    fs::write(
        &trashable_path,
        build_ttf(&TestFontSpec::regular("TrashMe Sans")),
    )
    .unwrap();

    let svc = FontService::open_with_activator(
        data_root.clone(),
        Some(vec![
            ScanSourceDir {
                source: Source::System,
                path: sys_dir.clone(),
            },
            ScanSourceDir {
                source: Source::Library,
                path: lib_dir.clone(),
            },
        ]),
        Arc::new(InMemoryFontActivator::new()),
    )
    .unwrap();
    svc.scan().unwrap();
    svc.move_to_trash(&["TrashMe Sans".into()]).unwrap();

    {
        let mut db = font_core::db::StateDb::open(&data_root.db_path()).unwrap();
        let now_secs = chrono::Utc::now().timestamp();
        for idx in 0..240usize {
            let source = if idx < 5 {
                Source::System
            } else {
                Source::Library
            };
            let fam = format!("Bulk Family {idx:03}");
            let loc = (idx % 2 == 0).then(|| format!("批量字族{idx:03}"));
            let p = if source == Source::System {
                sys_dir.join(format!("bulk_{idx:03}.ttf"))
            } else {
                lib_dir.join(format!("bulk_{idx:03}.ttf"))
            };
            let key = normalize_path_key(&p);
            let active = source == Source::System || idx < 20;
            let face = Face {
                id: FaceId {
                    path: p.clone(),
                    index: 0,
                },
                source,
                format: FontFormat::Ttf,
                family: fam.clone(),
                localized_family: loc,
                style: "Regular".into(),
                postscript_name: Some(format!("BulkFamily{idx:03}-Regular")),
                active,
                session_only: false,
                is_variable: idx % 10 == 0,
                weight_class: 400,
                is_italic: false,
                glyph_count: 32,
                char_count: 26,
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
            db.upsert_file_and_faces(
                &ScannedFileRecord {
                    normalized_path: key,
                    original_path: p,
                    source,
                    format: FontFormat::Ttf,
                    mtime_secs: now_secs,
                    mtime_nanos: 0,
                    file_size: 1024,
                    file_hash: None,
                },
                &[face],
            )
            .unwrap();
            if idx < 100 {
                db.set_family_curation(
                    &fam,
                    idx < 8,
                    0,
                    None,
                    LicenseVerdict::FreeCommercial,
                    LicenseSource::Auto,
                )
                .unwrap();
            }
        }
    }

    // Session-activate one Library family, create a Collection, Tag, and Snapshot.
    fs::write(
        lib_dir.join("bulk_050.ttf"),
        build_ttf(&TestFontSpec::regular("Bulk Family 050")),
    )
    .unwrap();
    svc.activate_fonts(&["Bulk Family 050".into()], ActivationMode::Session)
        .unwrap();
    svc.create_collection("Hero Set", None).unwrap();
    svc.add_to_collection("Hero Set", "Bulk Family 010")
        .unwrap();
    svc.add_to_collection("Hero Set", "Bulk Family 050")
        .unwrap();
    svc.create_tag("SansTag", TagColorKey::Green).unwrap();
    svc.attach_tag("Bulk Family 050", "SansTag").unwrap();
    svc.take_snapshot("Baseline", None, None).unwrap();

    // 1. Unfiltered desktop catalog returns all 240 families (> MAX_LIMIT = 200) in one consistent read!
    let snap = svc
        .query_desktop_catalog(&DesktopCatalogQuery {
            family_filter: Some(FamilyFilter::default()),
            collection_name: None,
            tag_name: None,
        })
        .expect(
            "query_desktop_catalog must succeed on read-only pool without reading cmap_ranges_json",
        );
    assert_eq!(snap.families.len(), 240);
    assert_eq!(snap.jump_candidates.len(), 240);
    assert_eq!(snap.status.total_families, 240);
    assert_eq!(snap.status.total_faces, 240);
    assert_eq!(snap.scope_counts.all, 240);
    assert_eq!(snap.scope_counts.favorites, 8);
    assert_eq!(snap.scope_counts.system, 5);
    assert_eq!(snap.scope_counts.active, 21); // 0..20 (20) + 050 session (1)
    assert_eq!(snap.scope_counts.session_active, 1);
    assert_eq!(snap.scope_counts.inactive, 219);
    assert_eq!(snap.scope_counts.trash, 1);
    assert_eq!(snap.trash_items.len(), 1);
    assert_eq!(snap.collections.len(), 1);
    assert_eq!(snap.tags.len(), 1);
    assert_eq!(snap.snapshots.len(), 1);
    assert_eq!(snap.coverage.faces, 240);
    assert_eq!(snap.coverage.classified, 100);
    assert_eq!(snap.coverage.unclassified, 140);

    // 2. Filtered desktop catalog (Collection / Tag) narrows `families` & `coverage` while keeping
    //    ALL 240 `jump_candidates` in memory for zero-DB context-menu quick search!
    let col_snap = svc
        .query_desktop_catalog(&DesktopCatalogQuery {
            family_filter: Some(FamilyFilter::default()),
            collection_name: Some("hero set".into()),
            tag_name: None,
        })
        .unwrap();
    assert_eq!(col_snap.families.len(), 2);
    assert_eq!(col_snap.coverage.faces, 2);
    assert_eq!(col_snap.jump_candidates.len(), 240);
    assert!(
        col_snap
            .jump_candidates
            .iter()
            .any(|c| c.family == "Bulk Family 050" && c.is_active)
    );

    let trash_view_snap = svc
        .query_desktop_catalog(&DesktopCatalogQuery {
            family_filter: None,
            collection_name: None,
            tag_name: None,
        })
        .unwrap();
    assert!(trash_view_snap.families.is_empty());
    assert_eq!(trash_view_snap.jump_candidates.len(), 240);

    // 3. External Agent client interfaces still strictly enforce DEFAULT_LIMIT = 50 & MAX_LIMIT = 200!
    let agent_default = svc
        .list_families(&FamilyFilter::default(), PageParams::default())
        .unwrap();
    assert_eq!(agent_default.limit, DEFAULT_LIMIT);
    assert_eq!(agent_default.items.len(), DEFAULT_LIMIT);
    assert_eq!(agent_default.total, 240);
    assert!(agent_default.has_more);

    let over_fam = svc
        .list_families(&FamilyFilter::default(), PageParams::new(Some(201), None))
        .unwrap_err();
    assert!(matches!(
        over_fam,
        ServiceError::InvalidLimit {
            requested: 201,
            max: 200
        }
    ));

    let svc_arc = Arc::new(svc);
    let over_tool = dispatch_tool(
        &data_root,
        Some(&svc_arc),
        &CallerContext::stdio_mcp("test-agent"),
        "list_families",
        json!({ "limit": 201 }),
    )
    .unwrap_err();
    assert_eq!(over_tool.code(), "invalid_limit");
}
