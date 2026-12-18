use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use font_core::activator::{
    ActivationMode, ActivationResult, ActivationTarget, ActivatorError, DeactivationResult,
    FontActivator, InMemoryFontActivator, RepairRegistryReport,
};
use font_core::db::{FaceFilter, FamilyFilter, StateDb};
use font_core::model::{Config, FaceId, LicenseSource, LicenseVerdict};
use font_core::paths::DataRoot;
use font_core::raster::{RasterOptions, global_font_bytes_cache, rasterize_face_file};
use font_core::test_fixtures::{TestFontSpec, build_ttc, build_ttf, build_woff1};
use serde_json::Value;
use tempfile::TempDir;
use wfm::{FontService, PageParams, RenderSpecimenRequest, ServiceError};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

fn make_zip(path: &Path, entries: &[(&str, &[u8])]) {
    let file = fs::File::create(path).unwrap();
    let mut writer = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, data) in entries {
        writer.start_file(*name, opts).unwrap();
        writer.write_all(data).unwrap();
    }
    writer.finish().unwrap();
}

/// Wrapper around [`InMemoryFontActivator`] that asserts target font files still exist on disk
/// at the exact moment `deactivate_persistent` / `deactivate_session` are invoked.
struct OrderingSpyActivator {
    inner: InMemoryFontActivator,
    saw_file_present_on_persistent_deact: AtomicBool,
    saw_file_present_on_session_deact: AtomicBool,
}

impl OrderingSpyActivator {
    fn new(system_dir: Option<PathBuf>) -> Self {
        Self {
            inner: InMemoryFontActivator::new().with_os_dirs(system_dir, None),
            saw_file_present_on_persistent_deact: AtomicBool::new(false),
            saw_file_present_on_session_deact: AtomicBool::new(false),
        }
    }
}

impl FontActivator for OrderingSpyActivator {
    fn activate_persistent(
        &self,
        targets: &[ActivationTarget],
    ) -> Result<ActivationResult, ActivatorError> {
        self.inner.activate_persistent(targets)
    }

    fn deactivate_persistent(
        &self,
        targets: &[ActivationTarget],
    ) -> Result<DeactivationResult, ActivatorError> {
        for t in targets {
            assert!(
                t.face_id.path.exists(),
                "deactivate_persistent MUST be called BEFORE moving font file to Trash: {}",
                t.face_id.path.display()
            );
        }
        if !targets.is_empty() {
            self.saw_file_present_on_persistent_deact
                .store(true, Ordering::SeqCst);
        }
        self.inner.deactivate_persistent(targets)
    }

    fn activate_session(
        &self,
        targets: &[ActivationTarget],
    ) -> Result<ActivationResult, ActivatorError> {
        self.inner.activate_session(targets)
    }

    fn deactivate_session(
        &self,
        targets: &[ActivationTarget],
    ) -> Result<DeactivationResult, ActivatorError> {
        for t in targets {
            assert!(
                t.face_id.path.exists(),
                "deactivate_session MUST be called BEFORE moving font file to Trash: {}",
                t.face_id.path.display()
            );
        }
        if !targets.is_empty() {
            self.saw_file_present_on_session_deact
                .store(true, Ordering::SeqCst);
        }
        self.inner.deactivate_session(targets)
    }

    fn cleanup_session_activations(&self) -> Result<usize, ActivatorError> {
        self.inner.cleanup_session_activations()
    }

    fn reconcile_startup(&self) -> Result<Vec<PathBuf>, ActivatorError> {
        self.inner.reconcile_startup()
    }

    fn repair_registry(
        &self,
        dry_run: bool,
        backups_dir: &Path,
    ) -> Result<RepairRegistryReport, ActivatorError> {
        self.inner.repair_registry(dry_run, backups_dir)
    }

    fn list_active_persistent_paths(&self) -> Result<Vec<PathBuf>, ActivatorError> {
        self.inner.list_active_persistent_paths()
    }

    fn list_session_active_paths(&self) -> Result<Vec<PathBuf>, ActivatorError> {
        self.inner.list_session_active_paths()
    }
}

#[test]
fn service_import_never_auto_activates_and_handles_zip_folder_duplicates_and_zip_slip() {
    let tmp = TempDir::new().unwrap();
    let data_root = DataRoot::new(tmp.path().join("data"), true);
    let activator = Arc::new(InMemoryFontActivator::new().with_os_dirs(None, None));
    let svc = FontService::open_with_activator(data_root.clone(), None, activator.clone())
        .unwrap()
        .with_os_font_dirs(None, None);

    let incoming = tmp.path().join("incoming");
    fs::create_dir_all(incoming.join("sub")).unwrap();

    // Real font in folder + renamed .txt pretending to be .ttf
    fs::write(
        incoming.join("sub").join("FolderSans.ttf"),
        build_ttf(&TestFontSpec::regular("Folder Sans")),
    )
    .unwrap();
    fs::write(incoming.join("Spoofed.ttf"), b"not actually a font file").unwrap();

    // Mixed multi-family ZIP with zip-slip payload
    let zip_path = tmp.path().join("pack.zip");
    make_zip(
        &zip_path,
        &[
            (
                "ZipA/ZipAlpha.woff",
                &build_woff1(&TestFontSpec::regular("Zip Alpha")),
            ),
            (
                "ZipB/ZipBeta.ttc",
                &build_ttc(&[
                    TestFontSpec::regular("Zip Beta").with_style("Regular", 400, false),
                    TestFontSpec::regular("Zip Beta").with_style("Bold", 700, false),
                ]),
            ),
            (
                "../../escaped.ttf",
                &build_ttf(&TestFontSpec::regular("Escaped")),
            ),
        ],
    );

    let first = svc
        .import_fonts(&[incoming.clone(), zip_path.clone()])
        .unwrap();
    assert_eq!(first.report.imported.len(), 3);
    assert_eq!(first.report.skipped.len(), 1);
    assert_eq!(first.report.errors.len(), 1);
    assert!(!tmp.path().join("escaped.ttf").exists());
    assert!(first.scan.is_some());

    // HARD RULE: Import NEVER auto-activates anything!
    assert_eq!(activator.activate_call_count(), 0);
    assert!(activator.hkcu_values().is_empty());
    let faces = svc
        .list_faces(&FaceFilter::default(), PageParams::default())
        .unwrap();
    assert_eq!(faces.total, 4); // FolderSans (1) + ZipAlpha (1) + ZipBeta (2)
    assert!(
        faces.items.iter().all(|f| !f.active),
        "imported faces must remain inactive until explicitly activated"
    );

    // Re-importing the exact same paths must detect duplicates and never overwrite.
    let second = svc.import_fonts(&[incoming, zip_path]).unwrap();
    assert!(second.report.imported.is_empty());
    assert_eq!(second.report.duplicates.len(), 3);
    assert_eq!(activator.activate_call_count(), 0);
}

#[test]
fn service_multi_library_add_switch_preserves_system_and_user_and_detach_never_deletes_disk() {
    let tmp = TempDir::new().unwrap();
    let data_root = DataRoot::new(tmp.path().join("data"), true);
    let sys_dir = tmp.path().join("sys");
    let user_dir = tmp.path().join("user");
    let lib2_dir = tmp.path().join("design_lib");
    fs::create_dir_all(&sys_dir).unwrap();
    fs::create_dir_all(&user_dir).unwrap();
    fs::create_dir_all(&lib2_dir).unwrap();

    fs::write(
        sys_dir.join("SysFont.ttf"),
        build_ttf(&TestFontSpec::regular("Sys Font")),
    )
    .unwrap();
    fs::write(
        user_dir.join("UserFont.ttf"),
        build_ttf(&TestFontSpec::regular("User Font")),
    )
    .unwrap();

    let activator = Arc::new(
        InMemoryFontActivator::new().with_os_dirs(Some(sys_dir.clone()), Some(user_dir.clone())),
    );
    let svc = FontService::open_with_activator(data_root.clone(), None, activator)
        .unwrap()
        .with_os_font_dirs(Some(sys_dir), Some(user_dir));

    // Seed default library with LibOne font, and second library with LibTwo font.
    let lib1_font = data_root.library_dir().join("LibOne.ttf");
    let lib2_font = lib2_dir.join("LibTwo.ttf");
    fs::write(&lib1_font, build_ttf(&TestFontSpec::regular("Lib One"))).unwrap();
    fs::write(&lib2_font, build_ttf(&TestFontSpec::regular("Lib Two"))).unwrap();

    svc.scan().unwrap();
    let initial_fams = svc
        .list_families(&FamilyFilter::default(), PageParams::default())
        .unwrap();
    let initial_names: Vec<&str> = initial_fams
        .items
        .iter()
        .map(|f| f.family.as_str())
        .collect();
    assert!(initial_names.contains(&"Sys Font"));
    assert!(initial_names.contains(&"User Font"));
    assert!(initial_names.contains(&"Lib One"));
    assert!(!initial_names.contains(&"Lib Two"));

    // Add second Library and switch to it.
    let added = svc.add_library("Design Studio", lib2_dir.clone()).unwrap();
    assert_eq!(added.name, "Design Studio");
    assert_eq!(svc.list_libraries().unwrap().libraries.len(), 2);

    let switched = svc.set_active_library(&added.id).unwrap();
    assert_eq!(switched.active_library.id, added.id);
    assert!(switched.active_library.active);

    // Newly active library is scanned immediately while System & User stay visible.
    let after_switch = svc
        .list_families(&FamilyFilter::default(), PageParams::default())
        .unwrap();
    let switch_names: Vec<&str> = after_switch
        .items
        .iter()
        .map(|f| f.family.as_str())
        .collect();
    assert!(switch_names.contains(&"Sys Font"));
    assert!(switch_names.contains(&"User Font"));
    assert!(switch_names.contains(&"Lib Two"));
    assert!(!switch_names.contains(&"Lib One"));

    // Reject removing the default library cleanly.
    let default_err = svc.remove_library("default").unwrap_err();
    assert!(matches!(default_err, ServiceError::InvalidTarget(_)));

    // Detaching the second library MUST NOT delete disk files and falls back to default.
    let removed = svc.remove_library(&added.id).unwrap();
    assert!(!removed.disk_files_deleted);
    assert_eq!(removed.active_library_id.as_deref(), Some("default"));
    assert!(
        lib2_font.is_file(),
        "detaching a Library must NEVER delete font files on disk"
    );
    assert_eq!(svc.list_libraries().unwrap().libraries.len(), 1);
}

#[test]
fn service_trash_deactivates_before_move_refuses_system_restores_with_collision_and_purges() {
    let tmp = TempDir::new().unwrap();
    let data_root = DataRoot::new(tmp.path().join("data"), true);
    let sys_dir = tmp.path().join("sys");
    fs::create_dir_all(&sys_dir).unwrap();

    let sys_font = sys_dir.join("WinProtected.ttf");
    fs::write(
        &sys_font,
        build_ttf(&TestFontSpec::regular("Win Protected")),
    )
    .unwrap();

    let spy = Arc::new(OrderingSpyActivator::new(Some(sys_dir.clone())));
    let svc = FontService::open_with_activator(data_root.clone(), None, spy.clone())
        .unwrap()
        .with_os_font_dirs(Some(sys_dir), None);

    let alpha_path = data_root.library_dir().join("Alpha.ttf");
    let beta_path = data_root.library_dir().join("Beta.ttf");
    let gamma_path = data_root.library_dir().join("Gamma.ttf");
    fs::write(&alpha_path, build_ttf(&TestFontSpec::regular("Alpha Sans"))).unwrap();
    fs::write(&beta_path, build_ttf(&TestFontSpec::regular("Beta Mono"))).unwrap();
    fs::write(
        &gamma_path,
        build_ttf(&TestFontSpec::regular("Gamma Serif")),
    )
    .unwrap();
    svc.scan().unwrap();

    // Save curation for Alpha Sans to confirm Trash preserves family_curation.
    {
        let mut db = StateDb::open(&data_root.db_path()).unwrap();
        db.set_family_curation(
            "Alpha Sans",
            true,
            5,
            Some("favorite"),
            LicenseVerdict::FreeCommercial,
            LicenseSource::Manual,
        )
        .unwrap();
    }

    // Activate Alpha persistently and Beta for session only.
    svc.activate_fonts(&["Alpha Sans".into()], ActivationMode::Persistent)
        .unwrap();
    svc.activate_fonts(&["Beta Mono".into()], ActivationMode::Session)
        .unwrap();
    assert_eq!(spy.inner.list_active_persistent_paths().unwrap().len(), 1);
    assert_eq!(spy.inner.list_session_active_paths().unwrap().len(), 1);

    // Move System + Alpha + Beta + Gamma to Trash in one batch.
    let trashed = svc
        .move_to_trash(&[
            "Win Protected".into(),
            "Alpha Sans".into(),
            "Beta Mono".into(),
            "Gamma Serif".into(),
        ])
        .unwrap();

    // System font refused and untouched on disk.
    assert_eq!(trashed.skipped_system.len(), 1);
    assert!(sys_font.is_file());

    // Both persistent and session deactivation ran BEFORE files were moved!
    assert!(
        spy.saw_file_present_on_persistent_deact
            .load(Ordering::SeqCst)
    );
    assert!(spy.saw_file_present_on_session_deact.load(Ordering::SeqCst));
    assert_eq!(trashed.deactivated_count, 2);
    assert!(spy.inner.list_active_persistent_paths().unwrap().is_empty());
    assert!(spy.inner.list_session_active_paths().unwrap().is_empty());

    // All 3 non-system files moved into <data_root>/Trash/ and removed from Library.
    assert_eq!(trashed.moved.len(), 3);
    assert!(!alpha_path.exists());
    assert!(!beta_path.exists());
    assert!(!gamma_path.exists());
    assert_eq!(svc.list_trash().unwrap().len(), 3);

    // Curation survived trashing!
    {
        let db = StateDb::open(&data_root.db_path()).unwrap();
        assert!(db.has_family_curation("Alpha Sans").unwrap());
    }

    // Create a colliding file at Alpha's original path to test collision-safe restore rename.
    let alpha_item = trashed
        .moved
        .iter()
        .find(|i| i.family_name == "Alpha Sans")
        .unwrap();
    let beta_item = trashed
        .moved
        .iter()
        .find(|i| i.family_name == "Beta Mono")
        .unwrap();
    let gamma_item = trashed
        .moved
        .iter()
        .find(|i| i.family_name == "Gamma Serif")
        .unwrap();

    fs::write(
        &alpha_path,
        build_ttf(&TestFontSpec::regular("Replacement Alpha")),
    )
    .unwrap();

    let restored = svc
        .restore_from_trash(std::slice::from_ref(&alpha_item.id))
        .unwrap();
    assert_eq!(restored.restored.len(), 1);
    assert!(restored.restored[0].renamed);
    assert_eq!(
        restored.restored[0].restored_path,
        data_root.library_dir().join("Alpha (restored 1).ttf")
    );
    assert!(restored.restored[0].restored_path.is_file());

    // Restored font is immediately re-indexed in SQLite with its preserved favorite curation.
    let fam_page = svc
        .list_families(
            &FamilyFilter {
                search: Some("Alpha Sans".into()),
                ..Default::default()
            },
            PageParams::default(),
        )
        .unwrap();
    assert_eq!(fam_page.total, 1);
    assert!(fam_page.items[0].favorite);

    // Permanently delete Beta from Trash.
    let purged_one = svc
        .delete_from_trash_permanently(std::slice::from_ref(&beta_item.id))
        .unwrap();
    assert_eq!(purged_one.removed_count, 1);
    assert!(purged_one.freed_bytes > 0);
    assert!(
        !data_root
            .trash_dir()
            .join(&beta_item.trash_filename)
            .exists()
    );
    assert_eq!(svc.list_trash().unwrap().len(), 1);

    // Empty Trash clears Gamma and leaves Trash empty.
    let emptied = svc.empty_trash().unwrap();
    assert_eq!(emptied.removed_count, 1);
    assert_eq!(emptied.removed_ids, vec![gamma_item.id.clone()]);
    assert!(emptied.freed_bytes > 0);
    assert!(
        !data_root
            .trash_dir()
            .join(&gamma_item.trash_filename)
            .exists()
    );
    assert!(svc.list_trash().unwrap().is_empty());
}

#[test]
fn cli_end_to_end_import_library_trash_and_empty_trash_json() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("wfm-cli-t07");
    let root = DataRoot::new(data_dir.clone(), true);
    let mut cfg: Config = root.ensure_initialized().unwrap();
    cfg.system.scan_system_fonts = false;
    cfg.system.scan_user_fonts = false;
    root.save_config(&cfg).unwrap();

    let incoming = tmp.path().join("incoming");
    fs::create_dir_all(&incoming).unwrap();
    let font_a = incoming.join("CliAlpha.ttf");
    let font_b = incoming.join("CliBeta.ttf");
    fs::write(&font_a, build_ttf(&TestFontSpec::regular("Cli Alpha"))).unwrap();
    fs::write(&font_b, build_ttf(&TestFontSpec::regular("Cli Beta"))).unwrap();

    let bin = env!("CARGO_BIN_EXE_wfm");

    // 1. wfm import <paths...> --json
    let imp_out = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args([
            "import",
            font_a.to_str().unwrap(),
            font_b.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        imp_out.status.success(),
        "import stderr: {}",
        String::from_utf8_lossy(&imp_out.stderr)
    );
    let imp_json: Value = serde_json::from_slice(&imp_out.stdout).unwrap();
    assert_eq!(imp_json["report"]["imported"].as_array().unwrap().len(), 2);
    assert_eq!(imp_json["scan"]["total_families"], 2);

    // 2. wfm trash --move "Cli Alpha" "Cli Beta" --json
    let move_out = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["trash", "--move", "Cli Alpha", "Cli Beta", "--json"])
        .output()
        .unwrap();
    assert!(
        move_out.status.success(),
        "trash move stderr: {}",
        String::from_utf8_lossy(&move_out.stderr)
    );
    let move_json: Value = serde_json::from_slice(&move_out.stdout).unwrap();
    assert_eq!(move_json["moved"].as_array().unwrap().len(), 2);

    // 3. wfm trash --list --json
    let list_out = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["trash", "--list", "--json"])
        .output()
        .unwrap();
    assert!(list_out.status.success());
    let list_json: Value = serde_json::from_slice(&list_out.stdout).unwrap();
    let trash_items = list_json.as_array().unwrap();
    assert_eq!(trash_items.len(), 2);
    let first_id = trash_items[0]["id"].as_str().unwrap().to_owned();

    // 4. wfm trash --restore <id> --json
    let restore_out = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["trash", "--restore", &first_id, "--json"])
        .output()
        .unwrap();
    assert!(
        restore_out.status.success(),
        "trash restore stderr: {}",
        String::from_utf8_lossy(&restore_out.stderr)
    );
    let restore_json: Value = serde_json::from_slice(&restore_out.stdout).unwrap();
    assert_eq!(restore_json["restored"].as_array().unwrap().len(), 1);
    assert_eq!(restore_json["restored"][0]["renamed"], false);

    // 5. wfm empty-trash --confirm --json (L2 requires explicit allow_l2 + strict --confirm)
    let mut cfg = root.load_config().unwrap();
    cfg.agent_policy.allow_l2 = true;
    root.save_config(&cfg).unwrap();

    let empty_out = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["empty-trash", "--confirm", "--json"])
        .output()
        .unwrap();
    assert!(
        empty_out.status.success(),
        "empty-trash stderr: {}",
        String::from_utf8_lossy(&empty_out.stderr)
    );
    let empty_json: Value = serde_json::from_slice(&empty_out.stdout).unwrap();
    assert_eq!(empty_json["removed_count"], 1);

    // 6. wfm library add / list / switch / remove --json
    let extra_lib = tmp.path().join("extra_cli_lib");
    let add_out = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args([
            "library",
            "add",
            "Brand Kit",
            extra_lib.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        add_out.status.success(),
        "library add stderr: {}",
        String::from_utf8_lossy(&add_out.stderr)
    );
    let add_json: Value = serde_json::from_slice(&add_out.stdout).unwrap();
    let new_lib_id = add_json["id"].as_str().unwrap().to_owned();

    let lib_list_out = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["library", "list", "--json"])
        .output()
        .unwrap();
    assert!(lib_list_out.status.success());
    let lib_list_json: Value = serde_json::from_slice(&lib_list_out.stdout).unwrap();
    assert_eq!(lib_list_json["libraries"].as_array().unwrap().len(), 2);

    let switch_out = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["library", "switch", &new_lib_id, "--json"])
        .output()
        .unwrap();
    assert!(switch_out.status.success());
    let switch_json: Value = serde_json::from_slice(&switch_out.stdout).unwrap();
    assert_eq!(switch_json["active_library"]["id"], new_lib_id);

    let remove_out = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["library", "remove", &new_lib_id, "--json"])
        .output()
        .unwrap();
    assert!(remove_out.status.success());
    let remove_json: Value = serde_json::from_slice(&remove_out.stdout).unwrap();
    assert_eq!(remove_json["disk_files_deleted"], false);
    assert_eq!(remove_json["active_library_id"], "default");
}

#[test]
fn previewed_library_font_moves_to_trash_evicts_byte_cache_and_restores_without_file_lock() {
    let tmp = TempDir::new().unwrap();
    let data_root = DataRoot::new(tmp.path().join("data"), true);
    let activator = Arc::new(InMemoryFontActivator::new().with_os_dirs(None, None));
    let svc = FontService::open_with_activator(data_root.clone(), None, activator)
        .unwrap()
        .with_os_font_dirs(None, None);

    let ttf_path = data_root.library_dir().join("PreviewSans.ttf");
    let ttc_path = data_root.library_dir().join("PreviewSuite.ttc");
    fs::write(
        &ttf_path,
        build_ttf(&TestFontSpec::regular("Preview Sans").with_glyph_variant(0)),
    )
    .unwrap();
    fs::write(
        &ttc_path,
        build_ttc(&[
            TestFontSpec::regular("Preview Suite")
                .with_style("Regular", 400, false)
                .with_glyph_variant(0),
            TestFontSpec::regular("Preview Suite")
                .with_style("Bold", 700, false)
                .with_glyph_variant(1),
        ]),
    )
    .unwrap();

    svc.scan().unwrap();
    svc.activate_fonts(&["Preview Sans".into()], ActivationMode::Persistent)
        .unwrap();
    svc.activate_fonts(&["Preview Suite".into()], ActivationMode::Session)
        .unwrap();

    let opts = RasterOptions {
        size_px: 32.0,
        fg_rgba: [16, 16, 16, 255],
        bg_rgba: [255, 255, 255, 255],
        ..Default::default()
    };

    // Rasterize both Library fonts through the shared global FontBytesCache (direct + specimen).
    let bm_ttf = rasterize_face_file(
        &FaceId {
            path: ttf_path.clone(),
            index: 0,
        },
        "Preview Before Trash",
        &opts,
    )
    .unwrap();
    assert!(bm_ttf.non_background_pixel_count(opts.bg_rgba) > 50);

    let specimen_before = svc
        .render_specimen(&RenderSpecimenRequest {
            family: Some("Preview Suite".into()),
            text: Some("Suite Specimen".into()),
            size_px: 36.0,
            output_path: Some(tmp.path().join("specimen_before.png")),
            ..Default::default()
        })
        .unwrap();
    assert!(specimen_before.path.is_file());

    let bm_ttc_bold = rasterize_face_file(
        &FaceId {
            path: ttc_path.clone(),
            index: 1,
        },
        "Suite Bold",
        &opts,
    )
    .unwrap();
    assert!(bm_ttc_bold.non_background_pixel_count(opts.bg_rgba) > 50);

    // Confirm both Library font files are resident in global_font_bytes_cache().
    let byte_cache = global_font_bytes_cache();
    assert!(byte_cache.contains_path(&ttf_path));
    assert!(byte_cache.contains_path(&ttc_path));

    // Immediately move both previewed Families to Trash: must succeed with zero Win32 file lock
    // errors AND actively evict both original paths from global_font_bytes_cache().
    let trashed = svc
        .move_to_trash(&["Preview Sans".into(), "Preview Suite".into()])
        .unwrap();
    assert!(
        trashed.errors.is_empty(),
        "expected zero file-lock errors moving previewed Library fonts to Trash, got: {:?}",
        trashed.errors
    );
    assert_eq!(trashed.moved.len(), 2);
    assert!(!ttf_path.exists());
    assert!(!ttc_path.exists());
    assert!(
        !byte_cache.contains_path(&ttf_path),
        "move_to_trash must actively evict previewed TTF bytes from global_font_bytes_cache"
    );
    assert!(
        !byte_cache.contains_path(&ttc_path),
        "move_to_trash must actively evict previewed TTC bytes from global_font_bytes_cache"
    );

    // Restore both items from Trash back to the Library and rasterize them a second time.
    let trash_ids: Vec<String> = trashed.moved.iter().map(|item| item.id.clone()).collect();
    let restored = svc.restore_from_trash(&trash_ids).unwrap();
    assert!(
        restored.errors.is_empty(),
        "expected zero errors restoring previewed fonts from Trash, got: {:?}",
        restored.errors
    );
    assert_eq!(restored.restored.len(), 2);
    assert!(ttf_path.is_file());
    assert!(ttc_path.is_file());

    let bm_ttf_after = rasterize_face_file(
        &FaceId {
            path: ttf_path.clone(),
            index: 0,
        },
        "Preview After Restore",
        &opts,
    )
    .unwrap();
    assert!(bm_ttf_after.non_background_pixel_count(opts.bg_rgba) > 50);

    let specimen_after = svc
        .render_specimen(&RenderSpecimenRequest {
            family: Some("Preview Suite".into()),
            face_index: Some(1),
            text: Some("Restored Bold".into()),
            size_px: 36.0,
            output_path: Some(tmp.path().join("specimen_after.png")),
            ..Default::default()
        })
        .unwrap();
    assert!(specimen_after.path.is_file());
    assert!(byte_cache.contains_path(&ttf_path));
    assert!(byte_cache.contains_path(&ttc_path));

    byte_cache.evict_path(&ttf_path);
    byte_cache.evict_path(&ttc_path);
}
