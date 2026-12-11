use std::fs;
use std::process::Command;
use std::sync::Arc;

use font_core::activator::{ActivationMode, FontActivator, InMemoryFontActivator};
use font_core::curation::CurationError;
use font_core::db::FamilyFilter;
use font_core::model::{Config, Source, TagColorKey};
use font_core::paths::{DataRoot, normalize_path_key};
use font_core::scanner::ScanSourceDir;
use font_core::snapshot::{
    MAX_LISTED_SNAPSHOTS_IN_ERROR, SAFETY_DEACTIVATE_THRESHOLD, SnapshotApplyMode, SnapshotError,
};
use font_core::test_fixtures::{TestFontSpec, build_ttf};
use serde_json::Value;
use tempfile::TempDir;
use wfm::{FontService, PageParams, ServiceError};

#[test]
fn curation_survives_file_delete_and_reimport_and_rating_zero_preserves_favorite() {
    let tmp = TempDir::new().unwrap();
    let data_root = DataRoot::new(tmp.path().join("data"), true);
    let lib_dir = tmp.path().join("lib");
    fs::create_dir_all(&lib_dir).unwrap();

    let orig_path = lib_dir.join("Hero.ttf");
    fs::write(&orig_path, build_ttf(&TestFontSpec::regular("Hero Sans"))).unwrap();

    let svc = FontService::open_with_activator(
        data_root,
        Some(vec![ScanSourceDir {
            source: Source::Library,
            path: lib_dir.clone(),
        }]),
        Arc::new(InMemoryFontActivator::new()),
    )
    .unwrap();
    svc.scan().unwrap();

    svc.set_favorite("Hero Sans", true).unwrap();
    svc.set_rating("hero sans", 5).unwrap();
    svc.set_note("Hero Sans", "Great for posters").unwrap();
    svc.create_tag("Poster", TagColorKey::Amber).unwrap();
    svc.attach_tag("Hero Sans", "Poster").unwrap();
    svc.create_collection("Campaign", None).unwrap();
    svc.add_to_collection("Campaign", "Hero Sans").unwrap();

    // Out-of-range rating > 5 errors explicitly.
    let bad = svc.set_rating("Hero Sans", 6).unwrap_err();
    assert_eq!(bad.code(), "invalid_rating");
    assert!(matches!(
        bad,
        ServiceError::Curation(CurationError::InvalidRating { rating: 6 })
    ));

    // Rating 0 clears rating WITHOUT clearing favorite!
    let cleared = svc.set_rating("Hero Sans", 0).unwrap();
    assert_eq!(cleared.rating, 0);
    assert!(cleared.favorite);

    // Re-rate to 4, then delete the font file from disk and rescan.
    svc.set_rating("Hero Sans", 4).unwrap();
    fs::remove_file(&orig_path).unwrap();
    let rep = svc.scan().unwrap();
    assert_eq!(rep.removed_files, 1);

    // Re-import at a new filename under Library and rescan.
    let new_path = lib_dir.join("Hero-Reimported.ttf");
    fs::write(&new_path, build_ttf(&TestFontSpec::regular("Hero Sans"))).unwrap();
    svc.scan().unwrap();

    let page = svc
        .list_families(&FamilyFilter::default(), PageParams::default())
        .unwrap();
    assert_eq!(page.total, 1);
    assert!(page.items[0].favorite);
    assert_eq!(page.items[0].rating, 4);
    assert_eq!(page.items[0].tags, vec!["Poster".to_string()]);

    let detail = svc.get_family_curation("Hero Sans").unwrap();
    assert_eq!(detail.note.as_deref(), Some("Great for posters"));
    assert_eq!(detail.collections, vec!["Campaign".to_string()]);
}

#[test]
fn collection_switch_captures_safety_snapshot_and_merge_preserves_existing_active() {
    let tmp = TempDir::new().unwrap();
    let data_root = DataRoot::new(tmp.path().join("data"), true);
    let sys_dir = tmp.path().join("sys");
    let lib_dir = tmp.path().join("lib");
    fs::create_dir_all(&sys_dir).unwrap();
    fs::create_dir_all(&lib_dir).unwrap();

    fs::write(
        sys_dir.join("WinSys.ttf"),
        build_ttf(&TestFontSpec::regular("WinSys")),
    )
    .unwrap();
    let alpha_path = lib_dir.join("Alpha.ttf");
    let beta_path = lib_dir.join("Beta.ttf");
    let gamma_path = lib_dir.join("Gamma.ttf");
    fs::write(&alpha_path, build_ttf(&TestFontSpec::regular("Alpha"))).unwrap();
    fs::write(&beta_path, build_ttf(&TestFontSpec::regular("Beta"))).unwrap();
    fs::write(&gamma_path, build_ttf(&TestFontSpec::regular("Gamma"))).unwrap();

    let activator =
        Arc::new(InMemoryFontActivator::new().with_os_dirs(Some(sys_dir.clone()), None));
    let svc = FontService::open_with_activator(
        data_root,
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
        activator.clone(),
    )
    .unwrap();
    svc.scan().unwrap();

    // Activate Alpha initially.
    svc.activate_fonts(&["Alpha".into()], ActivationMode::Persistent)
        .unwrap();

    // Collection "Poster" has Beta + WinSys (system font must be skipped!).
    svc.create_collection("Poster", None).unwrap();
    svc.add_to_collection("Poster", "Beta").unwrap();
    svc.add_to_collection("Poster", "WinSys").unwrap();

    // Collection "Accent" has Gamma.
    svc.create_collection("Accent", None).unwrap();
    svc.add_to_collection("Accent", "Gamma").unwrap();

    // 1. Merge "Accent": activates Gamma WITHOUT deactivating Alpha, no safety snapshot needed.
    let merged = svc.merge_collection("Accent").unwrap();
    assert!(merged.changed);
    assert_eq!(merged.activated.len(), 1);
    assert!(merged.deactivated.is_empty());
    assert!(merged.safety_snapshot.is_none());

    // 2. Switch to "Poster": must capture automatic Safety snapshot (recording Alpha + Gamma),
    //    deactivate Alpha + Gamma, activate Beta, and skip WinSys.
    let switched = svc.switch_collection("Poster").unwrap();
    assert!(switched.changed);
    assert_eq!(switched.activated.len(), 1);
    assert_eq!(switched.deactivated.len(), 2);
    assert_eq!(switched.skipped_system.len(), 1);
    let safety_name = switched
        .safety_snapshot
        .expect("switching collection must capture safety snapshot before deactivating");
    assert!(safety_name.starts_with("safety-"));

    // Active set is now ONLY Beta.
    let active_paths: Vec<String> = activator
        .list_active_persistent_paths()
        .unwrap()
        .iter()
        .map(|p| normalize_path_key(p))
        .collect();
    assert_eq!(active_paths, vec![normalize_path_key(&beta_path)]);

    // Restoring the Safety snapshot brings back Alpha + Gamma and deactivates Beta!
    let restored = svc
        .apply_snapshot(&safety_name, SnapshotApplyMode::Switch)
        .unwrap();
    assert_eq!(restored.activated.len(), 2);
    assert_eq!(restored.deactivated.len(), 1);
    let restored_paths: std::collections::HashSet<String> = activator
        .list_active_persistent_paths()
        .unwrap()
        .iter()
        .map(|p| normalize_path_key(p))
        .collect();
    assert!(restored_paths.contains(&normalize_path_key(&alpha_path)));
    assert!(restored_paths.contains(&normalize_path_key(&gamma_path)));
    assert!(!restored_paths.contains(&normalize_path_key(&beta_path)));
}

#[test]
fn exact_face_id_snapshot_never_activates_duplicate_family_copy() {
    let tmp = TempDir::new().unwrap();
    let data_root = DataRoot::new(tmp.path().join("data"), true);
    let lib_dir = tmp.path().join("lib");
    let dir_a = lib_dir.join("copy_a");
    let dir_b = lib_dir.join("copy_b");
    fs::create_dir_all(&dir_a).unwrap();
    fs::create_dir_all(&dir_b).unwrap();

    // Two distinct files sharing the EXACT same Family name "Dup Sans".
    let file_a = dir_a.join("DupSans.ttf");
    let file_b = dir_b.join("DupSans.ttf");
    let bytes = build_ttf(&TestFontSpec::regular("Dup Sans"));
    fs::write(&file_a, &bytes).unwrap();
    fs::write(&file_b, &bytes).unwrap();

    let activator = Arc::new(InMemoryFontActivator::new().with_os_dirs(None, None));
    let svc = FontService::open_with_activator(
        data_root,
        Some(vec![ScanSourceDir {
            source: Source::Library,
            path: lib_dir,
        }]),
        activator.clone(),
    )
    .unwrap();
    svc.scan().unwrap();

    // Activate ONLY file_a by exact path, then take snapshot "exact-a".
    svc.activate_fonts(
        &[file_a.to_string_lossy().into_owned()],
        ActivationMode::Persistent,
    )
    .unwrap();
    let taken = svc.take_snapshot("exact-a", None, Some("Only A")).unwrap();
    assert!(!taken.overwritten);
    assert_eq!(taken.snapshot.face_count, 1);
    assert_eq!(
        normalize_path_key(&taken.snapshot.faces.as_ref().unwrap()[0].face_id.path),
        normalize_path_key(&file_a)
    );

    // Now deactivate file_a and activate file_b.
    svc.deactivate_fonts(&[file_a.to_string_lossy().into_owned()])
        .unwrap();
    svc.activate_fonts(
        &[file_b.to_string_lossy().into_owned()],
        ActivationMode::Persistent,
    )
    .unwrap();

    // Apply "exact-a" in Switch mode: must deactivate file_b, capture Safety snapshot of file_b,
    // and activate ONLY file_a (NEVER file_b!).
    let applied = svc
        .apply_snapshot("exact-a", SnapshotApplyMode::Switch)
        .unwrap();
    assert!(applied.changed);
    assert_eq!(applied.activated.len(), 1);
    assert_eq!(
        normalize_path_key(&applied.activated[0].path),
        normalize_path_key(&file_a)
    );
    assert_eq!(applied.deactivated.len(), 1);
    assert_eq!(
        normalize_path_key(&applied.deactivated[0].path),
        normalize_path_key(&file_b)
    );
    assert!(applied.safety_snapshot.is_some());

    let live_paths: Vec<String> = activator
        .list_active_persistent_paths()
        .unwrap()
        .iter()
        .map(|p| normalize_path_key(p))
        .collect();
    assert_eq!(live_paths, vec![normalize_path_key(&file_a)]);

    // Delete file_a from disk, deactivate, and re-apply snapshot -> reported in missing_files!
    svc.deactivate_fonts(&[file_a.to_string_lossy().into_owned()])
        .unwrap();
    fs::remove_file(&file_a).unwrap();
    let missing_res = svc
        .apply_snapshot("exact-a", SnapshotApplyMode::Merge)
        .unwrap();
    assert_eq!(missing_res.missing_files.len(), 1);
    assert_eq!(
        normalize_path_key(&missing_res.missing_files[0].path),
        normalize_path_key(&file_a)
    );
}

#[test]
fn bulk_deactivating_five_or_more_faces_auto_captures_safety_snapshot() {
    let tmp = TempDir::new().unwrap();
    let data_root = DataRoot::new(tmp.path().join("data"), true);
    let lib_dir = tmp.path().join("lib");
    fs::create_dir_all(&lib_dir).unwrap();

    let mut names = Vec::new();
    for idx in 0..SAFETY_DEACTIVATE_THRESHOLD {
        let fam = format!("BulkFont{idx}");
        fs::write(
            lib_dir.join(format!("bulk_{idx}.ttf")),
            build_ttf(&TestFontSpec::regular(&fam)),
        )
        .unwrap();
        names.push(fam);
    }

    let activator = Arc::new(InMemoryFontActivator::new().with_os_dirs(None, None));
    let svc = FontService::open_with_activator(
        data_root,
        Some(vec![ScanSourceDir {
            source: Source::Library,
            path: lib_dir,
        }]),
        activator,
    )
    .unwrap();
    svc.scan().unwrap();

    svc.activate_fonts(&names, ActivationMode::Persistent)
        .unwrap();
    assert_eq!(svc.list_snapshots(false).unwrap().total, 0);

    // Deactivating >= 5 active library faces automatically captures a Safety snapshot first!
    let (res, safety) = svc.deactivate_fonts_with_safety(&names).unwrap();
    assert!(res.changed);
    assert_eq!(res.deactivated.len(), SAFETY_DEACTIVATE_THRESHOLD);
    let safety_name = safety.expect("bulk deactivation of >= 5 faces must create safety snapshot");
    assert!(safety_name.starts_with("safety-"));

    let snaps = svc.list_snapshots(true).unwrap();
    assert_eq!(snaps.total, 1);
    assert!(snaps.snapshots[0].is_safety);
    assert_eq!(snaps.snapshots[0].face_count, SAFETY_DEACTIVATE_THRESHOLD);
}

#[test]
fn snapshot_overwrite_missing_error_listing_and_json_roundtrip() {
    let tmp = TempDir::new().unwrap();
    let data_root = DataRoot::new(tmp.path().join("data"), true);
    let lib_dir = tmp.path().join("lib");
    fs::create_dir_all(&lib_dir).unwrap();

    fs::write(
        lib_dir.join("One.ttf"),
        build_ttf(&TestFontSpec::regular("One")),
    )
    .unwrap();
    fs::write(
        lib_dir.join("Two.ttf"),
        build_ttf(&TestFontSpec::regular("Two")),
    )
    .unwrap();

    let svc = FontService::open_with_activator(
        data_root,
        Some(vec![ScanSourceDir {
            source: Source::Library,
            path: lib_dir,
        }]),
        Arc::new(InMemoryFontActivator::new().with_os_dirs(None, None)),
    )
    .unwrap();
    svc.scan().unwrap();

    // Partial snapshot take + overwrite detection.
    let t1 = svc
        .take_snapshot("work", Some(&["One".into()]), Some("v1"))
        .unwrap();
    assert!(!t1.overwritten);
    assert!(t1.previous_summary.is_none());
    assert_eq!(t1.snapshot.face_count, 1);

    let t2 = svc
        .take_snapshot("work", Some(&["One".into(), "Two".into()]), Some("v2"))
        .unwrap();
    assert!(t2.overwritten);
    let prev = t2.previous_summary.expect("expected previous_summary");
    assert_eq!(prev.name, "work");
    assert_eq!(prev.face_count, 1);
    assert_eq!(t2.snapshot.face_count, 2);

    // Export and re-import round-trip.
    let export_path = tmp.path().join("work-snapshot.json");
    svc.export_snapshot_json("work", &export_path).unwrap();
    svc.delete_snapshot("work").unwrap();
    let imported = svc.import_snapshot_json(&export_path).unwrap();
    assert!(!imported.overwritten);
    assert_eq!(imported.snapshot.face_count, 2);

    // Create 11 additional snapshots (12 total) and verify missing snapshot error caps at 10 + total.
    for i in 1..=11 {
        svc.take_snapshot(&format!("extra-{i:02}"), Some(&["One".into()]), None)
            .unwrap();
    }
    let err = svc
        .apply_snapshot("no-such-snap", SnapshotApplyMode::Switch)
        .unwrap_err();
    assert_eq!(err.code(), "snapshot_not_found");
    match err {
        ServiceError::Snapshot(SnapshotError::NotFound {
            existing_total,
            existing_sample,
            message,
            ..
        }) => {
            assert_eq!(existing_total, 12);
            assert_eq!(existing_sample.len(), MAX_LISTED_SNAPSHOTS_IN_ERROR);
            assert!(message.contains("12 total"));
        }
        other => panic!("expected SnapshotError::NotFound, got {other:?}"),
    }
}

#[test]
fn cli_curation_and_snapshot_json_end_to_end() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("wfm-cli-curation");
    let root = DataRoot::new(data_dir.clone(), true);
    let mut cfg: Config = root.ensure_initialized().unwrap();
    cfg.system.scan_system_fonts = false;
    cfg.system.scan_user_fonts = false;
    root.save_config(&cfg).unwrap();

    fs::write(
        root.library_dir().join("Studio.ttf"),
        build_ttf(&TestFontSpec::regular("Studio Sans")),
    )
    .unwrap();

    let bin = env!("CARGO_BIN_EXE_wfm");

    // Scan first.
    let scan = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["scan", "--json"])
        .output()
        .unwrap();
    assert!(scan.status.success());

    // 1. wfm curation set: favorite + rating + note + create tag + add tag + create collection + add collection
    let set_out = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args([
            "curation",
            "set",
            "--family",
            "Studio Sans",
            "--favorite",
            "true",
            "--rating",
            "5",
            "--note",
            "Brand primary",
            "--create-tag",
            "Display",
            "--color",
            "amber",
            "--add-tag",
            "Display",
            "--create-collection",
            "Brand",
            "--add-collection",
            "Brand",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        set_out.status.success(),
        "curation set stderr: {}",
        String::from_utf8_lossy(&set_out.stderr)
    );
    let set_json: Value = serde_json::from_slice(&set_out.stdout).unwrap();
    assert_eq!(set_json["family"]["favorite"], true);
    assert_eq!(set_json["family"]["rating"], 5);
    assert_eq!(set_json["family"]["note"], "Brand primary");
    assert_eq!(set_json["family"]["tags"][0], "Display");
    assert_eq!(set_json["family"]["collections"][0], "Brand");

    // 2. Rating 0 clears rating while preserving favorite!
    let clear_rat = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args([
            "curation",
            "set",
            "--family",
            "Studio Sans",
            "--rating",
            "0",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(clear_rat.status.success());
    let clear_json: Value = serde_json::from_slice(&clear_rat.stdout).unwrap();
    assert_eq!(clear_json["family"]["rating"], 0);
    assert_eq!(clear_json["family"]["favorite"], true);

    // 3. Invalid rating > 5 -> non-zero + structured JSON error.
    let bad_rat = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args([
            "curation",
            "set",
            "--family",
            "Studio Sans",
            "--rating",
            "9",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(!bad_rat.status.success());
    let bad_rat_json: Value = serde_json::from_slice(&bad_rat.stderr).unwrap();
    assert_eq!(bad_rat_json["ok"], false);
    assert_eq!(bad_rat_json["error"]["code"], "invalid_rating");

    // 4. Raw hex color key rejected.
    let bad_color = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args([
            "curation",
            "set",
            "--create-tag",
            "HexTag",
            "--color",
            "#ff0000",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(!bad_color.status.success());
    let bad_color_json: Value = serde_json::from_slice(&bad_color.stderr).unwrap();
    assert_eq!(bad_color_json["error"]["code"], "invalid_argument");

    // 5. wfm curation list --json (slim) vs --full --json
    let slim_out = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["curation", "list", "--json"])
        .output()
        .unwrap();
    assert!(slim_out.status.success());
    let slim_json: Value = serde_json::from_slice(&slim_out.stdout).unwrap();
    assert_eq!(slim_json["slim"], true);
    assert_eq!(slim_json["favorites_count"], 1);
    assert_eq!(slim_json["tags_count"], 1);
    assert_eq!(slim_json["collections_count"], 1);
    assert_eq!(slim_json["notes_count"], 1);
    assert!(slim_json.get("tags").is_none());
    assert!(slim_json["note"].as_str().unwrap().contains("full"));

    let full_out = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["curation", "list", "--full", "--json"])
        .output()
        .unwrap();
    assert!(full_out.status.success());
    let full_json: Value = serde_json::from_slice(&full_out.stdout).unwrap();
    assert_eq!(full_json["slim"], false);
    assert_eq!(full_json["tags"][0]["color_key"], "amber");
    assert_eq!(full_json["collections"][0]["name"], "Brand");
    assert_eq!(full_json["notes"]["Studio Sans"], "Brand primary");

    // 6. wfm snapshot take / overwrite / list / export / delete / import / missing-error
    let take1 = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args([
            "snapshot",
            "take",
            "brand-snap",
            "--families",
            "Studio Sans",
            "--description",
            "First capture",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        take1.status.success(),
        "snapshot take stderr: {}",
        String::from_utf8_lossy(&take1.stderr)
    );
    let take1_json: Value = serde_json::from_slice(&take1.stdout).unwrap();
    assert_eq!(take1_json["overwritten"], false);
    assert_eq!(take1_json["snapshot"]["face_count"], 1);

    // Overwriting an existing snapshot escalates to L2 and is denied until allow_l2 + --confirm.
    let take2_denied = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args([
            "snapshot",
            "take",
            "brand-snap",
            "--families",
            "Studio Sans",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(!take2_denied.status.success());

    let cfg_path = data_dir.join("config.json");
    let mut cfg: font_core::model::Config =
        serde_json::from_str(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap();
    cfg.agent_policy.allow_l2 = true;
    std::fs::write(&cfg_path, serde_json::to_string_pretty(&cfg).unwrap()).unwrap();

    let take2 = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args([
            "snapshot",
            "take",
            "brand-snap",
            "--families",
            "Studio Sans",
            "--confirm",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        take2.status.success(),
        "snapshot overwrite stderr: {}",
        String::from_utf8_lossy(&take2.stderr)
    );
    let take2_json: Value = serde_json::from_slice(&take2.stdout).unwrap();
    assert_eq!(take2_json["overwritten"], true);
    assert_eq!(take2_json["previous_summary"]["name"], "brand-snap");

    let snap_list = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["snapshot", "list", "--full", "--json"])
        .output()
        .unwrap();
    assert!(snap_list.status.success());
    let snap_list_json: Value = serde_json::from_slice(&snap_list.stdout).unwrap();
    assert_eq!(snap_list_json["total"], 1);
    assert_eq!(
        snap_list_json["snapshots"][0]["faces"][0]["family"],
        "Studio Sans"
    );

    let export_file = tmp.path().join("exported.json");
    let exp = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args([
            "snapshot",
            "export",
            "brand-snap",
            export_file.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(exp.status.success());
    assert!(export_file.is_file());

    // Missing snapshot error lists existing snapshots.
    let miss = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["snapshot", "delete", "missing-name", "--json"])
        .output()
        .unwrap();
    assert!(!miss.status.success());
    let miss_json: Value = serde_json::from_slice(&miss.stderr).unwrap();
    assert_eq!(miss_json["error"]["code"], "snapshot_not_found");
    assert!(
        miss_json["error"]["message"]
            .as_str()
            .unwrap()
            .contains("brand-snap")
    );

    let del = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["snapshot", "delete", "brand-snap", "--json"])
        .output()
        .unwrap();
    assert!(del.status.success());

    let imp = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args([
            "snapshot",
            "import",
            export_file.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(imp.status.success());
    let imp_json: Value = serde_json::from_slice(&imp.stdout).unwrap();
    assert_eq!(imp_json["snapshot"]["name"], "brand-snap");
    assert_eq!(imp_json["snapshot"]["face_count"], 1);
}
