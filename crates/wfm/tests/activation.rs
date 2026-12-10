use std::fs;
use std::process::Command;
use std::sync::Arc;

use font_core::activator::{
    ActivationMode, InMemoryFontActivator, RegistryValue, RepairActionKind,
};
use font_core::db::{FaceFilter, StateDb};
use font_core::model::{Config, Source};
use font_core::paths::DataRoot;
use font_core::scanner::ScanSourceDir;
use font_core::test_fixtures::{TestFontSpec, build_ttf};
use serde_json::Value;
use tempfile::TempDir;
use wfm::{FontService, PageParams, ServiceError};

#[test]
fn service_persistent_activate_deactivate_precheck_zero_calls_and_sqlite_sync() {
    let tmp = TempDir::new().unwrap();
    let data_root = DataRoot::new(tmp.path().join("data"), true);
    let sys_dir = tmp.path().join("sys");
    let lib_dir = tmp.path().join("lib");
    fs::create_dir_all(&sys_dir).unwrap();
    fs::create_dir_all(&lib_dir).unwrap();

    let sys_font = sys_dir.join("WinSys.ttf");
    let lib_alpha = lib_dir.join("Alpha.ttf");
    let lib_beta = lib_dir.join("Beta.ttf");
    fs::write(&sys_font, build_ttf(&TestFontSpec::regular("WinSys"))).unwrap();
    fs::write(&lib_alpha, build_ttf(&TestFontSpec::regular("Alpha Sans"))).unwrap();
    fs::write(&lib_beta, build_ttf(&TestFontSpec::regular("Beta Serif"))).unwrap();

    let activator =
        Arc::new(InMemoryFontActivator::new().with_os_dirs(Some(sys_dir.clone()), None));
    let svc = FontService::open_with_activator(
        data_root.clone(),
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

    // 1. Persistent activate by Family name.
    let res = svc
        .activate_fonts(&["Alpha Sans".into()], ActivationMode::Persistent)
        .unwrap();
    assert!(res.changed);
    assert_eq!(res.activated.len(), 1);
    assert!(res.already_active.is_empty());
    assert!(res.skipped_system.is_empty());
    assert_eq!(activator.activate_call_count(), 1);
    assert_eq!(activator.broadcast_count(), 1);

    // SQLite `faces` and `active_faces` reflect persistent activation.
    let faces = svc
        .list_faces(
            &FaceFilter {
                family: Some("Alpha Sans".into()),
                ..Default::default()
            },
            PageParams::default(),
        )
        .unwrap();
    assert_eq!(faces.total, 1);
    assert!(faces.items[0].active);
    assert!(!faces.items[0].session_only);

    let db = StateDb::open(&data_root.db_path()).unwrap();
    let active_records = db.list_active_face_records().unwrap();
    assert_eq!(active_records.len(), 1);
    assert_eq!(active_records[0].mode, ActivationMode::Persistent);

    // 2. Precheck: activating an already-active font returns changed=false with ZERO activator calls.
    let repeat = svc
        .activate_fonts(&["Alpha Sans".into()], ActivationMode::Persistent)
        .unwrap();
    assert!(!repeat.changed);
    assert!(repeat.activated.is_empty());
    assert_eq!(repeat.already_active.len(), 1);
    assert_eq!(
        activator.activate_call_count(),
        1,
        "precheck must short-circuit with zero activator calls"
    );
    assert_eq!(activator.broadcast_count(), 1);

    // 3. System font protection: never activated or deactivated, zero activator calls.
    let sys_act = svc
        .activate_fonts(&["WinSys".into()], ActivationMode::Persistent)
        .unwrap();
    assert!(!sys_act.changed);
    assert_eq!(sys_act.skipped_system.len(), 1);
    assert_eq!(activator.activate_call_count(), 1);

    let sys_deact = svc.deactivate_fonts(&["WinSys".into()]).unwrap();
    assert!(!sys_deact.changed);
    assert_eq!(sys_deact.skipped_system.len(), 1);
    assert_eq!(activator.deactivate_call_count(), 0);

    // 4. Deactivate by full file path -> updates SQLite and drains active_faces.
    let deact = svc
        .deactivate_fonts(&[lib_alpha.to_string_lossy().into_owned()])
        .unwrap();
    assert!(deact.changed);
    assert_eq!(deact.deactivated.len(), 1);
    assert_eq!(activator.deactivate_call_count(), 1);
    assert_eq!(activator.broadcast_count(), 2);

    let faces_after = svc
        .list_faces(
            &FaceFilter {
                family: Some("Alpha Sans".into()),
                ..Default::default()
            },
            PageParams::default(),
        )
        .unwrap();
    assert!(!faces_after.items[0].active);
    assert!(!faces_after.items[0].session_only);
    assert!(db.list_active_face_records().unwrap().is_empty());

    // 5. Precheck on deactivate: already inactive returns changed=false with ZERO activator calls.
    let repeat_deact = svc.deactivate_fonts(&["Alpha Sans".into()]).unwrap();
    assert!(!repeat_deact.changed);
    assert_eq!(repeat_deact.already_inactive.len(), 1);
    assert_eq!(
        activator.deactivate_call_count(),
        1,
        "deactivate precheck must short-circuit with zero activator calls"
    );

    // 6. Unknown target returns explicit TargetNotFound error.
    let err = svc
        .activate_fonts(&["DoesNotExist".into()], ActivationMode::Persistent)
        .unwrap_err();
    assert!(matches!(err, ServiceError::TargetNotFound(_)));
}

#[test]
fn service_session_activation_and_cleanup_updates_sqlite_without_hkcu() {
    let tmp = TempDir::new().unwrap();
    let data_root = DataRoot::new(tmp.path().join("data"), true);
    let lib_dir = tmp.path().join("lib");
    fs::create_dir_all(&lib_dir).unwrap();

    fs::write(
        lib_dir.join("SessionSans.ttf"),
        build_ttf(&TestFontSpec::regular("Session Sans")),
    )
    .unwrap();

    let activator = Arc::new(InMemoryFontActivator::new().with_os_dirs(None, None));
    let svc = FontService::open_with_activator(
        data_root.clone(),
        Some(vec![ScanSourceDir {
            source: Source::Library,
            path: lib_dir,
        }]),
        activator.clone(),
    )
    .unwrap();
    svc.scan().unwrap();

    // Session activate writes zero HKCU values and marks SQLite session_only=true.
    let res = svc
        .activate_fonts(&["Session Sans".into()], ActivationMode::Session)
        .unwrap();
    assert!(res.changed);
    assert_eq!(res.activated.len(), 1);
    assert!(activator.hkcu_values().is_empty());

    let faces = svc
        .list_faces(&FaceFilter::default(), PageParams::default())
        .unwrap();
    assert!(faces.items[0].active);
    assert!(faces.items[0].session_only);

    let db = StateDb::open(&data_root.db_path()).unwrap();
    let records = db.list_active_face_records().unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].mode, ActivationMode::Session);

    // Repeat session activate -> precheck zero calls.
    let repeat = svc
        .activate_fonts(&["Session Sans".into()], ActivationMode::Session)
        .unwrap();
    assert!(!repeat.changed);
    assert_eq!(activator.activate_call_count(), 1);

    // Cleanup unloads session fonts and clears SQLite active_faces + session_only.
    let cleaned = svc.cleanup_session_activations().unwrap();
    assert_eq!(cleaned, 1);

    let faces_after = svc
        .list_faces(&FaceFilter::default(), PageParams::default())
        .unwrap();
    assert!(!faces_after.items[0].active);
    assert!(!faces_after.items[0].session_only);
    assert!(db.list_active_face_records().unwrap().is_empty());
}

#[test]
fn service_orphan_compaction_on_colliding_family_deactivation() {
    let tmp = TempDir::new().unwrap();
    let data_root = DataRoot::new(tmp.path().join("data"), true);
    let lib_dir = tmp.path().join("lib");
    let v1 = lib_dir.join("v1");
    let v2 = lib_dir.join("v2");
    fs::create_dir_all(&v1).unwrap();
    fs::create_dir_all(&v2).unwrap();

    let p1 = v1.join("Dup.ttf");
    let p2 = v2.join("Dup.ttf");
    let bytes = build_ttf(&TestFontSpec::regular("Dup Family"));
    fs::write(&p1, &bytes).unwrap();
    fs::write(&p2, &bytes).unwrap();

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

    let act = svc
        .activate_fonts(
            &[
                p1.to_string_lossy().into_owned(),
                p2.to_string_lossy().into_owned(),
            ],
            ActivationMode::Persistent,
        )
        .unwrap();
    assert!(act.changed);
    assert_eq!(act.activated.len(), 2);
    assert_eq!(activator.hkcu_values().len(), 2);

    let deact = svc
        .deactivate_fonts(&[p1.to_string_lossy().into_owned()])
        .unwrap();
    assert!(deact.changed);
    assert_eq!(deact.compacted_entries.len(), 1);
    let remaining = activator.hkcu_values();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].name, "Dup Family (TrueType)");
}

#[test]
fn service_reconcile_startup_and_repair_registry_dry_run_vs_apply() {
    let tmp = TempDir::new().unwrap();
    let data_root = DataRoot::new(tmp.path().join("data"), true);
    let sys_dir = tmp.path().join("sys");
    let lib_dir = tmp.path().join("lib");
    fs::create_dir_all(&sys_dir).unwrap();
    fs::create_dir_all(&lib_dir).unwrap();

    let live_font = lib_dir.join("Live.ttf");
    let missing_font = lib_dir.join("Missing.ttf");
    fs::write(&live_font, build_ttf(&TestFontSpec::regular("Live Sans"))).unwrap();

    let activator = Arc::new(InMemoryFontActivator::with_hkcu_values(
        vec![
            RegistryValue {
                name: "Live Sans (2) (TrueType)".into(),
                path: live_font.to_string_lossy().into_owned(),
            },
            RegistryValue {
                name: "Live Sans (3) (TrueType)".into(),
                path: live_font.to_string_lossy().into_owned(),
            },
            RegistryValue {
                name: "Gone Sans (TrueType)".into(),
                path: missing_font.to_string_lossy().into_owned(),
            },
        ],
        Some(sys_dir),
        None,
    ));
    activator.simulate_reboot();

    let svc = FontService::open_with_activator(
        data_root.clone(),
        Some(vec![ScanSourceDir {
            source: Source::Library,
            path: lib_dir,
        }]),
        activator.clone(),
    )
    .unwrap();
    svc.scan().unwrap();

    // 1. Reconcile startup reloads live HKCU font and syncs SQLite active_faces.
    let reloaded = svc.reconcile_startup().unwrap();
    assert_eq!(reloaded, vec![live_font.clone()]);
    let faces = svc
        .list_faces(&FaceFilter::default(), PageParams::default())
        .unwrap();
    assert!(faces.items[0].active);

    // 2. Dry-run repair plans all 3 anomalies with zero writes and no backup file.
    let dry = svc.repair_registry(true).unwrap();
    assert!(dry.dry_run);
    assert_eq!(dry.applied_count, 0);
    assert!(dry.backup_path.is_none());
    assert!(
        dry.actions
            .iter()
            .any(|a| a.kind == RepairActionKind::RemoveBrokenTarget)
    );
    assert!(
        dry.actions
            .iter()
            .any(|a| a.kind == RepairActionKind::RemoveDuplicate)
    );
    assert!(
        dry.actions
            .iter()
            .any(|a| a.kind == RepairActionKind::CompactOrphanNumber)
    );

    // 3. Apply repair writes timestamped JSON backup in data_root/backups/ and fixes HKCU.
    let applied = svc.repair_registry(false).unwrap();
    assert!(!applied.dry_run);
    assert_eq!(applied.applied_count, 3);
    let backup = applied.backup_path.expect("backup path expected");
    assert!(backup.starts_with(data_root.backups_dir()));
    assert!(backup.is_file());

    let final_vals = activator.hkcu_values();
    assert_eq!(final_vals.len(), 1);
    assert_eq!(final_vals[0].name, "Live Sans (TrueType)");
}

#[test]
fn cli_repair_registry_dry_run_and_activate_deactivate_json_contracts() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("wfm-cli-act");
    let root = DataRoot::new(data_dir.clone(), true);
    let mut cfg: Config = root.ensure_initialized().unwrap();
    cfg.system.scan_system_fonts = false;
    cfg.system.scan_user_fonts = false;
    root.save_config(&cfg).unwrap();

    let bin = env!("CARGO_BIN_EXE_wfm");

    // 1. `wfm repair-registry --json` defaults to dry_run: true (zero real HKCU writes).
    let repair_out = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["repair-registry", "--json"])
        .output()
        .unwrap();
    assert!(
        repair_out.status.success(),
        "repair-registry stderr: {}",
        String::from_utf8_lossy(&repair_out.stderr)
    );
    let repair_json: Value = serde_json::from_slice(&repair_out.stdout).unwrap();
    assert_eq!(repair_json["dry_run"], true);
    assert_eq!(repair_json["applied_count"], 0);
    assert!(repair_json["backup_path"].is_null());
    assert!(repair_json["actions"].is_array());

    // 2. `wfm activate <missing> --json` returns structured error envelope with target_not_found.
    let act_err = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["activate", "NonExistentFamilyXYZ", "--json"])
        .output()
        .unwrap();
    assert!(!act_err.status.success());
    let act_err_json: Value = serde_json::from_slice(&act_err.stderr).unwrap();
    assert_eq!(act_err_json["ok"], false);
    assert_eq!(act_err_json["error"]["code"], "target_not_found");

    // 3. `wfm deactivate <missing> --json` returns structured error envelope with target_not_found.
    let deact_err = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["deactivate", "NonExistentFamilyXYZ", "--json"])
        .output()
        .unwrap();
    assert!(!deact_err.status.success());
    let deact_err_json: Value = serde_json::from_slice(&deact_err.stderr).unwrap();
    assert_eq!(deact_err_json["ok"], false);
    assert_eq!(deact_err_json["error"]["code"], "target_not_found");
}
