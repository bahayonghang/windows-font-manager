use std::fs;
use std::path::Path;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use font_core::activator::{
    ActivationMode, ActivationResult, ActivationTarget, ActivatorError, DeactivationResult,
    FontActivator, InMemoryFontActivator, RepairRegistryReport,
};
use font_core::audit::AuditFilter;
use font_core::db::{FaceFilter, FamilyFilter, StateDb};
use font_core::model::{Source, TagColorKey};
use font_core::paths::DataRoot;
use font_core::scanner::ScanSourceDir;
use font_core::test_fixtures::{TestFontSpec, build_ttf};
use tempfile::TempDir;
use wfm::{FontService, PageParams, RenderSpecimenRequest};

#[test]
fn read_queries_never_block_while_writer_holds_uncommitted_wal_transaction() {
    let tmp = TempDir::new().unwrap();
    let data_root = DataRoot::new(tmp.path().join("data"), true);
    let lib_dir = tmp.path().join("library");
    fs::create_dir_all(&lib_dir).unwrap();

    fs::write(
        lib_dir.join("AlphaSans.ttf"),
        build_ttf(&TestFontSpec::regular("Alpha Sans").with_localized_family("阿尔法黑体")),
    )
    .unwrap();
    fs::write(
        lib_dir.join("BetaSerif.ttf"),
        build_ttf(&TestFontSpec::regular("Beta Serif")),
    )
    .unwrap();
    fs::write(
        lib_dir.join("TrashableMono.ttf"),
        build_ttf(&TestFontSpec::regular("Trashable Mono")),
    )
    .unwrap();

    let svc = Arc::new(
        FontService::open_with_activator(
            data_root.clone(),
            Some(vec![ScanSourceDir {
                source: Source::Library,
                path: lib_dir,
            }]),
            Arc::new(InMemoryFontActivator::new()),
        )
        .unwrap(),
    );

    let scan_report = svc.scan().unwrap();
    assert_eq!(scan_report.total_families, 3);

    svc.set_favorite("Alpha Sans", true).unwrap();
    svc.create_tag("Headline", TagColorKey::Blue).unwrap();
    svc.attach_tag("Alpha Sans", "Headline").unwrap();
    svc.create_collection("Poster", Some("Display set"))
        .unwrap();
    svc.add_to_collection("Poster", "Alpha Sans").unwrap();
    svc.activate_fonts(&["Alpha Sans".into()], ActivationMode::Persistent)
        .unwrap();
    svc.take_snapshot("baseline", None, Some("Baseline active set"))
        .unwrap();
    let trashed = svc.move_to_trash(&["Trashable Mono".into()]).unwrap();
    assert_eq!(trashed.moved.len(), 1);

    // Hold an external SQLite WAL `BEGIN IMMEDIATE` write lock on `state.db`, then trigger an
    // in-process `FontService` mutation on a background thread so `FontService`'s own writer
    // connection is parked inside SQLite `busy_timeout` holding its writer lock.
    let db_path = data_root.db_path();
    let (wal_locked_tx, wal_locked_rx) = mpsc::channel::<()>();
    let (release_wal_tx, release_wal_rx) = mpsc::channel::<()>();

    let external_writer = thread::spawn(move || {
        let mut ext_db = StateDb::open(&db_path).unwrap();
        let mut tx = ext_db.begin_immediate().unwrap();
        tx.create_tag("ExternalUncommitted", TagColorKey::Red)
            .unwrap();
        wal_locked_tx.send(()).unwrap();
        let _ = release_wal_rx.recv_timeout(Duration::from_millis(1200));
        drop(tx); // explicit rollback
    });

    wal_locked_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("external writer should hold BEGIN IMMEDIATE");

    let (writer_entering_tx, writer_entering_rx) = mpsc::channel::<()>();
    let contending_svc = Arc::clone(&svc);
    let contending_writer = thread::spawn(move || {
        writer_entering_tx.send(()).unwrap();
        contending_svc
            .create_tag("ContendingServiceWriter", TagColorKey::Amber)
            .expect("contending writer should succeed via busy_timeout once WAL lock releases")
    });

    writer_entering_rx
        .recv_timeout(Duration::from_secs(1))
        .unwrap();
    // Allow contending_writer to acquire FontService's writer mutex and block in SQLite busy_timeout.
    thread::sleep(Duration::from_millis(50));

    let export_dir = tmp.path().join("export-alpha");
    let snap_json_path = tmp.path().join("baseline-export.json");
    let specimen_out = tmp.path().join("alpha-specimen.png");

    let started = Instant::now();

    let svc_a = Arc::clone(&svc);
    let reader_a = thread::spawn(move || {
        let status = svc_a.status().unwrap();
        assert_eq!(status.total_families, 2);
        assert_eq!(status.active_families, 1);
        assert_eq!(status.favorite_families, 1);
        assert_eq!(status.trash_count, 1);

        let scopes = svc_a.scope_counts().unwrap();
        assert_eq!(scopes.all, 2);
        assert_eq!(scopes.active, 1);
        assert_eq!(scopes.favorites, 1);
        assert_eq!(scopes.trash, 1);
    });

    let svc_b = Arc::clone(&svc);
    let reader_b = thread::spawn(move || {
        let fams = svc_b
            .list_families(&FamilyFilter::default(), PageParams::default())
            .unwrap();
        assert_eq!(fams.total, 2);

        let faces = svc_b
            .list_faces(&FaceFilter::default(), PageParams::default())
            .unwrap();
        assert_eq!(faces.total, 2);

        let lic = svc_b.get_family_license("Alpha Sans").unwrap();
        assert!(!lic.evidence.is_empty());
    });

    let svc_c = Arc::clone(&svc);
    let reader_c = thread::spawn(move || {
        let detail = svc_c.get_family_detail("Alpha Sans", true).unwrap();
        assert_eq!(detail.family, "Alpha Sans");
        assert_eq!(detail.face_count, 1);
        assert!(detail.curation.favorite);

        let glyphs = svc_c.list_family_glyphs("Alpha Sans", 0, 16).unwrap();
        assert!(!glyphs.glyphs.is_empty());

        let exported = svc_c.export_family("Alpha Sans", &export_dir).unwrap();
        assert_eq!(exported.exported_font_files.len(), 1);
    });

    let svc_d = Arc::clone(&svc);
    let reader_d = thread::spawn(move || {
        let curation = svc_d.list_curation(true).unwrap();
        assert_eq!(curation.favorites_count, 1);

        let fam_cur = svc_d.get_family_curation("Alpha Sans").unwrap();
        assert!(fam_cur.favorite);
        assert_eq!(fam_cur.tags, vec!["Headline".to_string()]);

        let tags = svc_d.list_tags().unwrap();
        assert_eq!(tags.len(), 1);
        assert_eq!(tags[0].name, "Headline");

        let cols = svc_d.list_collections().unwrap();
        assert_eq!(cols.len(), 1);
        assert_eq!(cols[0].name, "Poster");

        let snaps = svc_d.list_snapshots(false).unwrap();
        assert_eq!(snaps.total, 1);

        let exported_snap = svc_d
            .export_snapshot_json("baseline", &snap_json_path)
            .unwrap();
        assert_eq!(exported_snap.face_count, 1);

        let trash = svc_d.list_trash().unwrap();
        assert_eq!(trash.len(), 1);
        assert_eq!(trash[0].family_name, "Trashable Mono");

        let audit = svc_d
            .list_audit_log(&AuditFilter::default(), PageParams::default())
            .unwrap();
        assert!(audit.total >= 5);

        let spec = svc_d
            .render_specimen(&RenderSpecimenRequest {
                family: Some("Alpha Sans".into()),
                text: Some("AB".into()),
                output_path: Some(specimen_out),
                ..RenderSpecimenRequest::default()
            })
            .unwrap();
        assert!(spec.width > 0 && spec.height > 0);
    });

    reader_a.join().expect("reader_a panicked");
    reader_b.join().expect("reader_b panicked");
    reader_c.join().expect("reader_c panicked");
    reader_d.join().expect("reader_d panicked");

    let elapsed = started.elapsed();

    // Release external BEGIN IMMEDIATE lock so threads join cleanly even on assertion failure.
    let _ = release_wal_tx.send(());
    external_writer.join().expect("external_writer panicked");
    let created_tag = contending_writer
        .join()
        .expect("contending_writer panicked");
    assert_eq!(created_tag.name, "ContendingServiceWriter");

    assert!(
        elapsed < Duration::from_millis(200),
        "concurrent read-only FontService calls blocked for {elapsed:?} (expected < 200ms while writer lock was held)"
    );

    let final_tags: Vec<String> = svc
        .list_tags()
        .unwrap()
        .into_iter()
        .map(|t| t.name)
        .collect();
    assert_eq!(
        final_tags,
        vec![
            "ContendingServiceWriter".to_string(),
            "Headline".to_string()
        ]
    );
}

struct GateActivator {
    inner: InMemoryFontActivator,
    entered_tx: mpsc::SyncSender<()>,
    release_rx: std::sync::Mutex<mpsc::Receiver<()>>,
}

impl FontActivator for GateActivator {
    fn list_active_persistent_paths(&self) -> Result<Vec<std::path::PathBuf>, ActivatorError> {
        self.inner.list_active_persistent_paths()
    }

    fn list_session_active_paths(&self) -> Result<Vec<std::path::PathBuf>, ActivatorError> {
        self.inner.list_session_active_paths()
    }

    fn activate_persistent(
        &self,
        targets: &[ActivationTarget],
    ) -> Result<ActivationResult, ActivatorError> {
        let _ = self.entered_tx.try_send(());
        if let Ok(rx) = self.release_rx.lock() {
            let _ = rx.recv_timeout(Duration::from_millis(1200));
        }
        self.inner.activate_persistent(targets)
    }

    fn activate_session(
        &self,
        targets: &[ActivationTarget],
    ) -> Result<ActivationResult, ActivatorError> {
        self.inner.activate_session(targets)
    }

    fn deactivate_persistent(
        &self,
        targets: &[ActivationTarget],
    ) -> Result<DeactivationResult, ActivatorError> {
        self.inner.deactivate_persistent(targets)
    }

    fn deactivate_session(
        &self,
        targets: &[ActivationTarget],
    ) -> Result<DeactivationResult, ActivatorError> {
        self.inner.deactivate_session(targets)
    }

    fn reconcile_startup(&self) -> Result<Vec<std::path::PathBuf>, ActivatorError> {
        self.inner.reconcile_startup()
    }

    fn cleanup_session_activations(&self) -> Result<usize, ActivatorError> {
        self.inner.cleanup_session_activations()
    }

    fn repair_registry(
        &self,
        dry_run: bool,
        backup_dir: &Path,
    ) -> Result<RepairRegistryReport, ActivatorError> {
        self.inner.repair_registry(dry_run, backup_dir)
    }
}

#[test]
fn activation_does_not_hold_db_write_lock_across_activator_call() {
    let tmp = TempDir::new().unwrap();
    let data_root = DataRoot::new(tmp.path().join("data"), true);
    let lib_dir = tmp.path().join("library");
    fs::create_dir_all(&lib_dir).unwrap();

    fs::write(
        lib_dir.join("GateA.ttf"),
        build_ttf(&TestFontSpec::regular("Gate Alpha")),
    )
    .unwrap();
    fs::write(
        lib_dir.join("GateB.ttf"),
        build_ttf(&TestFontSpec::regular("Gate Beta")),
    )
    .unwrap();

    let (entered_tx, entered_rx) = mpsc::sync_channel::<()>(1);
    let (release_tx, release_rx) = mpsc::channel::<()>();

    let svc = Arc::new(
        FontService::open_with_activator(
            data_root,
            Some(vec![ScanSourceDir {
                source: Source::Library,
                path: lib_dir,
            }]),
            Arc::new(GateActivator {
                inner: InMemoryFontActivator::new(),
                entered_tx,
                release_rx: std::sync::Mutex::new(release_rx),
            }),
        )
        .unwrap(),
    );

    svc.scan().unwrap();

    let svc_act = Arc::clone(&svc);
    let act_thread = thread::spawn(move || {
        svc_act
            .activate_fonts(&["Gate Alpha".into()], ActivationMode::Persistent)
            .unwrap()
    });

    entered_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("should enter activator");

    // While `activate_persistent` is paused outside the DB write lock, both read queries AND
    // short independent DB writes must complete immediately (< 200ms).
    let started = Instant::now();
    let status = svc.status().unwrap();
    assert_eq!(status.total_families, 2);
    let updated_cur = svc.set_favorite("Gate Beta", true).unwrap();
    assert!(updated_cur.favorite);
    let elapsed = started.elapsed();

    let _ = release_tx.send(());
    let act_res = act_thread.join().unwrap();
    assert!(act_res.changed);

    assert!(
        elapsed < Duration::from_millis(200),
        "queries/short-writes took {elapsed:?} while activator was running"
    );
}

#[test]
fn scan_narrows_write_lock_and_never_blocks_concurrent_read_queries() {
    let tmp = TempDir::new().unwrap();
    let data_root = DataRoot::new(tmp.path().join("data"), true);
    let lib_dir = tmp.path().join("library");
    fs::create_dir_all(&lib_dir).unwrap();

    fs::write(
        lib_dir.join("Seeded.ttf"),
        build_ttf(&TestFontSpec::regular("Seeded Sans")),
    )
    .unwrap();

    let svc = Arc::new(
        FontService::open_with_activator(
            data_root.clone(),
            Some(vec![ScanSourceDir {
                source: Source::Library,
                path: lib_dir.clone(),
            }]),
            Arc::new(InMemoryFontActivator::new()),
        )
        .unwrap(),
    );

    assert_eq!(svc.scan().unwrap().total_families, 1);

    // Add a new subfolder with a font + sibling OFL license file to trigger cold parse + license assessment.
    let sub_dir = lib_dir.join("new-ofl-family");
    fs::create_dir_all(&sub_dir).unwrap();
    fs::write(
        sub_dir.join("Incoming.ttf"),
        build_ttf(&TestFontSpec::regular("Incoming Sans")),
    )
    .unwrap();
    fs::write(
        sub_dir.join("OFL.txt"),
        "SIL OPEN FONT LICENSE Version 1.1 - free commercial use permitted",
    )
    .unwrap();

    let db_path = data_root.db_path();
    let (wal_locked_tx, wal_locked_rx) = mpsc::channel::<()>();
    let (release_wal_tx, release_wal_rx) = mpsc::channel::<()>();

    let ext_writer = thread::spawn(move || {
        let mut ext_db = StateDb::open(&db_path).unwrap();
        let mut tx = ext_db.begin_immediate().unwrap();
        tx.create_tag("TempHold", TagColorKey::Gray).unwrap();
        wal_locked_tx.send(()).unwrap();
        let _ = release_wal_rx.recv_timeout(Duration::from_millis(1200));
        drop(tx);
    });

    wal_locked_rx.recv_timeout(Duration::from_secs(2)).unwrap();

    let svc_scan = Arc::clone(&svc);
    let scan_thread = thread::spawn(move || svc_scan.scan().unwrap());

    // Give `scan()` 60ms to traverse/parse and park on its short SQLite write transaction.
    thread::sleep(Duration::from_millis(60));

    let started = Instant::now();
    let status = svc.status().unwrap();
    assert_eq!(status.total_families, 1);
    let scopes = svc.scope_counts().unwrap();
    assert_eq!(scopes.all, 1);
    let fams = svc
        .list_families(&FamilyFilter::default(), PageParams::default())
        .unwrap();
    assert_eq!(fams.total, 1);
    let detail = svc.get_family_detail("Seeded Sans", true).unwrap();
    assert_eq!(detail.family, "Seeded Sans");
    let elapsed = started.elapsed();

    let _ = release_wal_tx.send(());
    ext_writer.join().unwrap();
    let report = scan_thread.join().unwrap();
    assert_eq!(report.parsed_files, 1);
    assert_eq!(report.total_families, 2);

    assert!(
        elapsed < Duration::from_millis(200),
        "concurrent read calls during active scan blocked for {elapsed:?} (expected < 200ms)"
    );
}

#[test]
fn cross_process_cli_and_mcp_readonly_open_never_block_on_active_wal_writer() {
    use serde_json::{Value, json};
    use std::process::Command;
    use wfm::{CallerContext, dispatch_tool};

    let tmp = TempDir::new().unwrap();
    let data_root = DataRoot::new(tmp.path().join("data"), true);
    let lib_dir = tmp.path().join("library");
    fs::create_dir_all(&lib_dir).unwrap();
    fs::write(
        lib_dir.join("CrossProc.ttf"),
        build_ttf(&TestFontSpec::regular("CrossProc Sans")),
    )
    .unwrap();

    let host_svc = FontService::open_with_activator(
        data_root.clone(),
        Some(vec![ScanSourceDir {
            source: Source::Library,
            path: lib_dir,
        }]),
        Arc::new(InMemoryFontActivator::new()),
    )
    .unwrap();
    host_svc.scan().unwrap();

    let db_path = data_root.db_path();
    let (wal_locked_tx, wal_locked_rx) = mpsc::channel::<()>();
    let (release_wal_tx, release_wal_rx) = mpsc::channel::<()>();

    // Hold an uncommitted `BEGIN IMMEDIATE` WAL write lock for up to 2.5 seconds.
    let writer_holder = thread::spawn(move || {
        let mut ext_db = StateDb::open(&db_path).unwrap();
        let mut tx = ext_db.begin_immediate().unwrap();
        tx.create_tag("WriterHoldTag", TagColorKey::Amber).unwrap();
        wal_locked_tx.send(()).unwrap();
        let _ = release_wal_rx.recv_timeout(Duration::from_millis(2500));
        drop(tx);
    });
    wal_locked_rx.recv_timeout(Duration::from_secs(2)).unwrap();

    // 1. Brand-new headless stdio MCP `dispatch_tool(..., local_service: None, ...)` opens via
    //    `with_read_service` (`open_readonly_with_activator`) and returns immediately (< 300ms).
    let t_mcp = Instant::now();
    let mcp_val = dispatch_tool(
        &data_root,
        None,
        &CallerContext::stdio_mcp("cross-proc-agent"),
        "list_families",
        json!({ "limit": 20 }),
    )
    .unwrap();
    let mcp_elapsed = t_mcp.elapsed();
    assert_eq!(mcp_val["total"], 1);
    assert!(
        mcp_elapsed < Duration::from_millis(300),
        "headless MCP read tool blocked on active WAL writer for {mcp_elapsed:?}"
    );

    // 2. Real external `wfm status --json` & `wfm list-families --json` subprocesses open via
    //    `open_readonly_service` and return immediately while the WAL write lock is still held!
    let bin = env!("CARGO_BIN_EXE_wfm");
    let t_cli = Instant::now();
    let out = Command::new(bin)
        .env("WFM_DATA_DIR", data_root.root())
        .args(["list-families", "--json", "--limit", "20"])
        .output()
        .unwrap();
    let cli_elapsed = t_cli.elapsed();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let parsed: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(parsed["total"], 1);
    assert!(
        cli_elapsed < Duration::from_millis(800),
        "cross-process CLI read blocked on active WAL writer for {cli_elapsed:?}"
    );

    let _ = release_wal_tx.send(());
    writer_holder.join().unwrap();
}
