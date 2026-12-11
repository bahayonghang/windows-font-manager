use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;

use font_core::activator::{ActivationMode, FontActivator, InMemoryFontActivator};
use font_core::db::{FamilyFilter, ScannedFileRecord, StateDb};
use font_core::model::{Face, FaceId, FontFormat, LicenseSource, LicenseVerdict, Source};
use font_core::paths::{DataRoot, normalize_path_key};
use tempfile::TempDir;

#[test]
fn data_root_precedence_env_beats_portable_flag_and_local_appdata() {
    let tmp = TempDir::new().unwrap();
    let env_dir = tmp.path().join("env-root");
    let exe_dir = tmp.path().join("exe");
    let appdata_dir = tmp.path().join("appdata");
    fs::create_dir_all(&exe_dir).unwrap();
    fs::write(exe_dir.join("portable.flag"), b"").unwrap();

    // 1. WFM_DATA_DIR wins over portable.flag and LOCALAPPDATA.
    let resolved = DataRoot::resolve_from(
        Some(env_dir.as_os_str()),
        Some(&exe_dir),
        Some(&appdata_dir),
    )
    .unwrap();
    assert_eq!(resolved.root(), env_dir.as_path());
    assert!(resolved.is_portable());

    // 2. Empty WFM_DATA_DIR is ignored; portable.flag wins over LOCALAPPDATA.
    let resolved = DataRoot::resolve_from(
        Some(std::ffi::OsStr::new("   ")),
        Some(&exe_dir),
        Some(&appdata_dir),
    )
    .unwrap();
    assert_eq!(resolved.root(), exe_dir.join("data").as_path());
    assert!(resolved.is_portable());

    // 3. Without env or portable.flag, LOCALAPPDATA\WindowsFontManager is used.
    fs::remove_file(exe_dir.join("portable.flag")).unwrap();
    let resolved = DataRoot::resolve_from(None, Some(&exe_dir), Some(&appdata_dir)).unwrap();
    assert_eq!(
        resolved.root(),
        appdata_dir.join("WindowsFontManager").as_path()
    );
    assert!(!resolved.is_portable());
}

#[test]
fn ensure_initialized_creates_layout_config_and_wal_sqlite() {
    let tmp = TempDir::new().unwrap();
    let root_path = tmp.path().join("wfm-data");
    let root = DataRoot::new(root_path.clone(), true);

    let cfg = root.ensure_initialized().unwrap();
    assert!(root.root().is_dir());
    assert!(root.library_dir().is_dir());
    assert!(root.trash_dir().is_dir());
    assert!(root.backups_dir().is_dir());
    assert!(root.config_path().is_file());
    assert!(root.db_path().is_file());
    assert_eq!(cfg.libraries.len(), 1);
    assert_eq!(cfg.libraries[0].path, root.library_dir());
    assert!(cfg.libraries[0].active);

    let db = StateDb::open(&root.db_path()).unwrap();
    assert_eq!(db.journal_mode().unwrap().to_lowercase(), "wal");
    let tables = db.list_tables().unwrap();
    for required in [
        "font_files",
        "faces",
        "active_faces",
        "family_curation",
        "tags",
        "family_tags",
        "collections",
        "collection_families",
        "snapshots",
        "snapshot_faces",
        "trash_items",
        "audit_log",
    ] {
        assert!(
            tables.contains(required),
            "missing schema v1 table {required}; found: {tables:?}"
        );
    }
}

#[test]
fn removing_missing_files_preserves_family_curation() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("state.db");
    let mut db = StateDb::open(&db_path).unwrap();

    let file_path = tmp.path().join("Alpha-Regular.ttf");
    let key = normalize_path_key(&file_path);
    let face = Face {
        id: FaceId {
            path: file_path.clone(),
            index: 0,
        },
        source: Source::Library,
        format: FontFormat::Ttf,
        family: "Alpha Sans".into(),
        localized_family: Some("阿尔法黑".into()),
        style: "Regular".into(),
        postscript_name: Some("AlphaSans-Regular".into()),
        active: false,
        session_only: false,
        is_variable: false,
        weight_class: 400,
        is_italic: false,
        glyph_count: 120,
        char_count: 95,
        cjk_count: 0,
        scripts: vec!["Latin".into()],
        opentype_features: vec!["liga".into()],
        copyright: None,
        license_text: None,
        license_url: None,
        version: Some("1.0".into()),
        designer: None,
        manufacturer: None,
        file_size: 4096,
        file_hash: Some("abc123".into()),
        cmap_ranges: vec![(0x0041, 0x005A)],
    };

    db.upsert_file_and_faces(
        &ScannedFileRecord {
            normalized_path: key.clone(),
            original_path: file_path.clone(),
            source: Source::Library,
            format: FontFormat::Ttf,
            mtime_secs: 100,
            mtime_nanos: 0,
            file_size: 4096,
            file_hash: Some("abc123".into()),
        },
        std::slice::from_ref(&face),
    )
    .unwrap();

    // Curate the family (favorite + rating + manual license verdict).
    db.set_family_curation(
        "Alpha Sans",
        true,
        5,
        Some("Great display face"),
        LicenseVerdict::FreeCommercial,
        LicenseSource::Manual,
    )
    .unwrap();

    // Remove the file as if deleted from disk.
    let removed = db.remove_missing_files(&HashSet::new()).unwrap();
    assert_eq!(removed, 1);

    // Re-add the file: curation must still attach to "Alpha Sans".
    db.upsert_file_and_faces(
        &ScannedFileRecord {
            normalized_path: key,
            original_path: file_path,
            source: Source::Library,
            format: FontFormat::Ttf,
            mtime_secs: 200,
            mtime_nanos: 0,
            file_size: 4096,
            file_hash: Some("abc123".into()),
        },
        &[face],
    )
    .unwrap();

    let (families, total) = db.list_families(&FamilyFilter::default(), 50, 0).unwrap();
    assert_eq!(total, 1);
    assert_eq!(families[0].family, "Alpha Sans");
    assert!(families[0].favorite);
    assert_eq!(families[0].rating, 5);
    assert_eq!(families[0].license_verdict, LicenseVerdict::FreeCommercial);
    assert_eq!(families[0].license_source, LicenseSource::Manual);
}

#[test]
fn in_memory_activator_tracks_activation_and_protects_state() {
    let activator = InMemoryFontActivator::new();
    let face = FaceId {
        path: PathBuf::from("library/demo.ttf"),
        index: 0,
    };
    assert!(activator.active_face_keys().unwrap().is_empty());

    activator
        .activate(&face, ActivationMode::Persistent)
        .unwrap();
    assert!(
        activator
            .active_face_keys()
            .unwrap()
            .contains(&normalize_path_key(&face.path))
    );

    activator.deactivate(&face).unwrap();
    assert!(activator.active_face_keys().unwrap().is_empty());
}
