use std::fs;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use font_core::activator::{ActivationMode, FontActivator, InMemoryFontActivator};
use font_core::audit::AuditFilter;
use font_core::db::FaceFilter;
use font_core::model::{AgentPolicyConfig, ClientPermission, Config, Source};
use font_core::paths::DataRoot;
use font_core::scanner::ScanSourceDir;
use font_core::snapshot::SAFETY_DEACTIVATE_THRESHOLD;
use font_core::test_fixtures::{TestFontSpec, build_ttf};
use serde_json::{Value, json};
use tempfile::TempDir;
use wfm::{
    CallerChannel, CallerContext, FontService, IpcAction, IpcClient, IpcRequest, MAX_LIMIT,
    PageParams, PermissionError, PermissionTier, ServiceError, StrictConfirm, check_permission,
};

#[test]
fn permission_gate_enforces_l0_l1_l2_per_client_and_strict_confirm() {
    let mut policy = AgentPolicyConfig::default();
    assert!(!policy.allow_l1_http);
    assert!(!policy.allow_l2);
    assert!(policy.auto_safety_snapshot);

    // 1. L0 is open on every channel.
    for caller in [
        CallerContext::gui(),
        CallerContext::cli(),
        CallerContext::stdio_mcp("mcp:claude"),
        CallerContext::http("http:agent"),
        CallerContext::named_pipe(None),
    ] {
        assert!(
            check_permission(&policy, &caller, PermissionTier::L0ReadOnly, "list_faces").is_ok()
        );
    }

    // 2. L1 allowed for GUI, CLI, and stdio MCP by default; denied for HTTP API by default.
    assert!(
        check_permission(
            &policy,
            &CallerContext::gui(),
            PermissionTier::L1Reversible,
            "activate_fonts"
        )
        .is_ok()
    );
    assert!(
        check_permission(
            &policy,
            &CallerContext::cli(),
            PermissionTier::L1Reversible,
            "activate_fonts"
        )
        .is_ok()
    );
    assert!(
        check_permission(
            &policy,
            &CallerContext::stdio_mcp("mcp:claude"),
            PermissionTier::L1Reversible,
            "activate_fonts"
        )
        .is_ok()
    );
    let http_denied = check_permission(
        &policy,
        &CallerContext::http("http:agent"),
        PermissionTier::L1Reversible,
        "activate_fonts",
    )
    .unwrap_err();
    assert_eq!(http_denied.code(), "permission_denied");

    // Per-client allow_l1=true whitelists a specific HTTP client even when allow_l1_http=false.
    policy.clients.insert(
        "http:trusted".into(),
        ClientPermission {
            allow_l1: Some(true),
            allow_l2: None,
        },
    );
    assert!(
        check_permission(
            &policy,
            &CallerContext::http("http:trusted"),
            PermissionTier::L1Reversible,
            "activate_fonts"
        )
        .is_ok()
    );
    assert!(
        check_permission(
            &policy,
            &CallerContext::http("http:other"),
            PermissionTier::L1Reversible,
            "activate_fonts"
        )
        .is_err()
    );

    // Enabling global allow_l1_http allows unnamed/non-overridden HTTP clients,
    // while explicit per-client allow_l1=false overrides default allow on both HTTP and stdio MCP.
    policy.allow_l1_http = true;
    policy.clients.insert(
        "mcp:readonly".into(),
        ClientPermission {
            allow_l1: Some(false),
            allow_l2: None,
        },
    );
    policy.clients.insert(
        "http:blocked".into(),
        ClientPermission {
            allow_l1: Some(false),
            allow_l2: None,
        },
    );
    assert!(
        check_permission(
            &policy,
            &CallerContext::http("http:other"),
            PermissionTier::L1Reversible,
            "activate_fonts"
        )
        .is_ok()
    );
    assert_eq!(
        check_permission(
            &policy,
            &CallerContext::stdio_mcp("mcp:readonly"),
            PermissionTier::L1Reversible,
            "activate_fonts"
        )
        .unwrap_err()
        .code(),
        "permission_denied"
    );
    assert_eq!(
        check_permission(
            &policy,
            &CallerContext::http("http:blocked"),
            PermissionTier::L1Reversible,
            "activate_fonts"
        )
        .unwrap_err()
        .code(),
        "permission_denied"
    );

    // 3. L2: GUI allowed; all Agent/CLI channels denied by default even with confirm=true.
    assert!(
        check_permission(
            &policy,
            &CallerContext::gui(),
            PermissionTier::L2Dangerous,
            "empty_trash"
        )
        .is_ok()
    );
    for caller in [
        CallerContext::cli().with_confirm(true),
        CallerContext::stdio_mcp("mcp:claude").with_confirm(true),
        CallerContext::http("http:trusted").with_confirm(true),
    ] {
        let err = check_permission(&policy, &caller, PermissionTier::L2Dangerous, "empty_trash")
            .unwrap_err();
        assert_eq!(err.code(), "permission_denied");
    }

    // 4. With allow_l2 = true, L2 STILL rejects every non-bool-true confirm value!
    policy.allow_l2 = true;
    let invalid_non_bools = [
        json!("true"),
        json!("yes"),
        json!("1"),
        json!(1),
        json!(0),
        json!(null),
        json!([]),
        json!({ "confirm": true }),
    ];
    for raw in invalid_non_bools {
        let caller = CallerContext::stdio_mcp("mcp:claude").with_confirm_raw(raw.clone());
        let err = check_permission(&policy, &caller, PermissionTier::L2Dangerous, "empty_trash")
            .unwrap_err();
        assert_eq!(
            err.code(),
            "invalid_confirm",
            "expected invalid_confirm for {raw}"
        );
        assert!(matches!(err, PermissionError::InvalidConfirm { .. }));
    }

    // Missing confirm or confirm=false returns confirm_required.
    for caller in [
        CallerContext::cli(),
        CallerContext::cli().with_confirm(false),
    ] {
        let err = check_permission(&policy, &caller, PermissionTier::L2Dangerous, "empty_trash")
            .unwrap_err();
        assert_eq!(err.code(), "confirm_required");
        assert!(matches!(err, PermissionError::ConfirmRequired { .. }));
    }

    // ONLY strict JSON boolean `true` succeeds!
    assert!(
        check_permission(
            &policy,
            &CallerContext::cli().with_confirm(true),
            PermissionTier::L2Dangerous,
            "empty_trash"
        )
        .is_ok()
    );

    // Per-client allow_l2=false overrides global allow_l2=true.
    policy.clients.insert(
        "mcp:cautious".into(),
        ClientPermission {
            allow_l1: Some(true),
            allow_l2: Some(false),
        },
    );
    assert_eq!(
        check_permission(
            &policy,
            &CallerContext::stdio_mcp("mcp:cautious").with_confirm(true),
            PermissionTier::L2Dangerous,
            "empty_trash"
        )
        .unwrap_err()
        .code(),
        "permission_denied"
    );

    // Direct serde StrictConfirm checks.
    assert_eq!(
        serde_json::from_str::<StrictConfirm>("true").unwrap(),
        StrictConfirm(true)
    );
    for bad in ["\"true\"", "\"yes\"", "\"1\"", "1", "0", "false", "null"] {
        assert!(
            serde_json::from_str::<StrictConfirm>(bad).is_err(),
            "StrictConfirm serde must reject {bad}"
        );
    }

    // Backward-compatible deserialization of legacy AgentPolicyConfig JSON.
    let legacy_json = r#"{
        "allow_reversible_mutations": true,
        "allow_destructive_mutations": false,
        "auto_safety_snapshot": true
    }"#;
    let decoded: AgentPolicyConfig = serde_json::from_str(legacy_json).unwrap();
    assert!(!decoded.allow_l1_http);
    assert!(!decoded.allow_l2);
    assert!(decoded.clients.is_empty());
    assert!(decoded.auto_safety_snapshot);
}

#[test]
fn system_font_protection_cannot_be_bypassed_even_at_l2_with_confirm_true() {
    let tmp = TempDir::new().unwrap();
    let data_root = DataRoot::new(tmp.path().join("data"), true);
    let sys_dir = tmp.path().join("sys");
    fs::create_dir_all(&sys_dir).unwrap();

    let sys_font = sys_dir.join("ProtectedSys.ttf");
    fs::write(
        &sys_font,
        build_ttf(&TestFontSpec::regular("Protected Sys")),
    )
    .unwrap();

    let activator =
        Arc::new(InMemoryFontActivator::new().with_os_dirs(Some(sys_dir.clone()), None));
    let svc = FontService::open_with_activator(
        data_root,
        Some(vec![ScanSourceDir {
            source: Source::System,
            path: sys_dir,
        }]),
        activator.clone(),
    )
    .unwrap();
    svc.scan().unwrap();

    // Grant full L2 permissions + strict confirm: true.
    let policy = AgentPolicyConfig {
        allow_l2: true,
        allow_l1_http: true,
        ..Default::default()
    };
    svc.set_agent_policy(policy).unwrap();

    let caller = CallerContext::stdio_mcp("mcp:admin").with_confirm(true);

    let act = svc
        .activate_fonts_for_caller(
            &caller,
            &["Protected Sys".into()],
            ActivationMode::Persistent,
        )
        .unwrap();
    assert!(!act.changed);
    assert_eq!(act.skipped_system.len(), 1);
    assert_eq!(activator.activate_call_count(), 0);

    let deact = svc
        .deactivate_fonts_for_caller(&caller, &["Protected Sys".into()])
        .unwrap();
    assert!(!deact.changed);
    assert_eq!(deact.skipped_system.len(), 1);
    assert_eq!(activator.deactivate_call_count(), 0);

    let trashed = svc
        .move_to_trash_for_caller(&caller, &["Protected Sys".into()])
        .unwrap();
    assert!(trashed.moved.is_empty());
    assert_eq!(trashed.skipped_system.len(), 1);
    assert!(
        sys_font.is_file(),
        "System font must NEVER be moved or deleted"
    );
}

#[test]
fn audit_log_records_success_safety_snapshot_denials_and_validates_pagination() {
    let tmp = TempDir::new().unwrap();
    let data_root = DataRoot::new(tmp.path().join("data"), true);
    let lib_dir = tmp.path().join("lib");
    fs::create_dir_all(&lib_dir).unwrap();

    let mut names = Vec::new();
    for i in 0..SAFETY_DEACTIVATE_THRESHOLD {
        let fam = format!("AuditFont{i}");
        fs::write(
            lib_dir.join(format!("audit_{i}.ttf")),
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

    let claude = CallerContext::stdio_mcp("mcp:claude");
    let http_anon = CallerContext::http("http:bot");

    // 1. Succeeded L1 activate via stdio_mcp.
    svc.activate_fonts_for_caller(&claude, &names, ActivationMode::Persistent)
        .unwrap();

    // 2. Bulk deactivate (>= 5 faces) captures Safety snapshot AND logs safety_snapshot in audit_log!
    let (_deact, safety_name) = svc
        .deactivate_fonts_with_safety_for_caller(&claude, &names)
        .unwrap();
    let safety_name = safety_name.expect("expected automatic safety snapshot");

    // 3. Denied L1 over HTTP API logs failure with error_code = permission_denied.
    let err_http = svc
        .activate_fonts_for_caller(
            &http_anon,
            &["AuditFont0".into()],
            ActivationMode::Persistent,
        )
        .unwrap_err();
    assert_eq!(err_http.code(), "permission_denied");

    // 4. Denied L2 empty_trash via stdio_mcp logs failure with permission_denied.
    let err_l2 = svc.empty_trash_for_caller(&claude).unwrap_err();
    assert_eq!(err_l2.code(), "permission_denied");

    // 5. Invalid confirm when allow_l2 = true logs invalid_confirm.
    let policy = AgentPolicyConfig {
        allow_l2: true,
        ..Default::default()
    };
    svc.set_agent_policy(policy).unwrap();
    let bad_confirm_caller = CallerContext::stdio_mcp("mcp:claude").with_confirm_raw(json!("true"));
    let err_confirm = svc.empty_trash_for_caller(&bad_confirm_caller).unwrap_err();
    assert_eq!(err_confirm.code(), "invalid_confirm");

    // Verify full audit trail (5 entries, newest first).
    let page = svc
        .list_audit_log(&AuditFilter::default(), PageParams::new(Some(2), Some(0)))
        .unwrap();
    assert_eq!(page.total, 5);
    assert_eq!(page.items.len(), 2);
    assert!(page.has_more);
    assert_eq!(page.next_offset, Some(2));
    assert_eq!(page.items[0].action, "empty_trash");
    assert!(!page.items[0].success);
    assert_eq!(page.items[0].error_code.as_deref(), Some("invalid_confirm"));
    assert_eq!(
        page.items[1].error_code.as_deref(),
        Some("permission_denied")
    );

    // Filter by action = deactivate_fonts -> verify safety_snapshot is recorded!
    let deact_logs = svc
        .list_audit_log(
            &AuditFilter {
                action: Some("deactivate_fonts".into()),
                client_name: Some("mcp:claude".into()),
                ..Default::default()
            },
            PageParams::default(),
        )
        .unwrap();
    assert_eq!(deact_logs.total, 1);
    assert!(deact_logs.items[0].success);
    assert_eq!(deact_logs.items[0].channel, "stdio_mcp");
    assert_eq!(
        deact_logs.items[0].safety_snapshot.as_deref(),
        Some(safety_name.as_str())
    );

    // Filter by client_name = http:bot.
    let http_logs = svc
        .list_audit_log(
            &AuditFilter {
                client_name: Some("http:bot".into()),
                ..Default::default()
            },
            PageParams::default(),
        )
        .unwrap();
    assert_eq!(http_logs.total, 1);
    assert_eq!(http_logs.items[0].channel, "http_api");
    assert!(!http_logs.items[0].success);

    // limit > 200 MUST return InvalidLimit (never silently truncate).
    let limit_err = svc
        .list_audit_log(
            &AuditFilter::default(),
            PageParams::new(Some(MAX_LIMIT + 1), None),
        )
        .unwrap_err();
    assert!(matches!(
        limit_err,
        ServiceError::InvalidLimit {
            requested: 201,
            max: 200
        }
    ));
}

#[test]
fn named_pipe_ipc_forwards_client_and_child_cli_mutations_and_triggers_on_change() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("ipc-host-data");
    let data_root = DataRoot::new(data_dir.clone(), true);
    let mut cfg: Config = data_root.ensure_initialized().unwrap();
    cfg.system.scan_system_fonts = false;
    cfg.system.scan_user_fonts = false;
    data_root.save_config(&cfg).unwrap();

    let lib_font = data_root.library_dir().join("PipeSans.ttf");
    fs::write(&lib_font, build_ttf(&TestFontSpec::regular("Pipe Sans"))).unwrap();

    // Host owns an InMemoryFontActivator -> guarantees ZERO real Win32 GDI/HKCU side effects
    // even when a real child `wfm.exe` forwards `activate` over the Named Pipe!
    let activator = Arc::new(InMemoryFontActivator::new().with_os_dirs(None, None));
    let host_svc = Arc::new(
        FontService::open_with_activator(data_root.clone(), None, activator.clone())
            .unwrap()
            .with_os_font_dirs(None, None),
    );
    host_svc.scan().unwrap();

    let change_hits = Arc::new(AtomicUsize::new(0));
    let wake_hits = Arc::new(AtomicUsize::new(0));
    let c_clone = Arc::clone(&change_hits);
    let w_clone = Arc::clone(&wake_hits);

    let handle = host_svc
        .start_ipc_server_with_wake(
            move || {
                c_clone.fetch_add(1, Ordering::SeqCst);
            },
            move || {
                w_clone.fetch_add(1, Ordering::SeqCst);
            },
        )
        .unwrap();

    assert!(IpcClient::ping(&data_root));
    assert!(IpcClient::wake_window(&data_root).unwrap());
    assert_eq!(wake_hits.load(Ordering::SeqCst), 1);
    assert_eq!(change_hits.load(Ordering::SeqCst), 0);

    // 1. Direct IpcClient forwarding from StdioMcp caller -> activates font & fires on_change.
    let mcp_req = IpcRequest::new(
        CallerContext::stdio_mcp("mcp:claude"),
        IpcAction::ActivateFonts {
            targets: vec!["Pipe Sans".into()],
            mode: ActivationMode::Persistent,
        },
    );
    let mcp_resp = IpcClient::send(&data_root, &mcp_req)
        .unwrap()
        .expect("host should answer");
    assert!(mcp_resp.ok, "unexpected error: {mcp_resp:?}");
    assert_eq!(change_hits.load(Ordering::SeqCst), 1);

    // Host DB & activator immediately reflect active=true with zero stale state.
    let faces = host_svc
        .list_faces(&FaceFilter::default(), PageParams::default())
        .unwrap();
    assert!(faces.items[0].active);
    assert_eq!(activator.list_active_persistent_paths().unwrap().len(), 1);

    // 2. Denied HTTP L1 over Named Pipe returns structured error and does NOT fire on_change.
    let http_req = IpcRequest::new(
        CallerContext::http("http:untrusted"),
        IpcAction::DeactivateFonts {
            targets: vec!["Pipe Sans".into()],
        },
    );
    let http_resp = IpcClient::send(&data_root, &http_req)
        .unwrap()
        .expect("host should answer");
    assert!(!http_resp.ok);
    assert_eq!(http_resp.error_code.as_deref(), Some("permission_denied"));
    assert_eq!(change_hits.load(Ordering::SeqCst), 1);

    // 3. Real spawned child `wfm.exe` forwards `deactivate` AND `activate --session` over Named Pipe!
    let bin = env!("CARGO_BIN_EXE_wfm");

    let deact_out = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args([
            "--client-name",
            "cli:child-agent",
            "deactivate",
            "Pipe Sans",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        deact_out.status.success(),
        "child deactivate stderr: {}",
        String::from_utf8_lossy(&deact_out.stderr)
    );
    let deact_json: Value = serde_json::from_slice(&deact_out.stdout).unwrap();
    assert_eq!(deact_json["changed"], true);
    assert_eq!(change_hits.load(Ordering::SeqCst), 2);
    assert!(activator.list_active_persistent_paths().unwrap().is_empty());

    // With an active GUI/IPC host running, child `wfm activate --session` SUCCEEDS by forwarding!
    let sess_out = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args([
            "--client-name",
            "cli:session-child",
            "activate",
            "Pipe Sans",
            "--session",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        sess_out.status.success(),
        "child session activate stderr: {}",
        String::from_utf8_lossy(&sess_out.stderr)
    );
    assert_eq!(change_hits.load(Ordering::SeqCst), 3);
    assert_eq!(activator.list_session_active_paths().unwrap().len(), 1);
    let faces_after = host_svc
        .list_faces(&FaceFilter::default(), PageParams::default())
        .unwrap();
    assert!(faces_after.items[0].active);
    assert!(faces_after.items[0].session_only);

    // Audit log recorded every forwarded caller cleanly (including channel + client_name).
    let audit_out = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["audit-log", "--json"])
        .output()
        .unwrap();
    assert!(audit_out.status.success());
    let audit_json: Value = serde_json::from_slice(&audit_out.stdout).unwrap();
    assert_eq!(audit_json["total"], 4);
    let items = audit_json["items"].as_array().unwrap();
    assert_eq!(items[0]["channel"], "cli");
    assert_eq!(items[0]["client_name"], "cli:session-child");
    assert_eq!(items[1]["client_name"], "cli:child-agent");
    assert_eq!(items[2]["channel"], "http_api");
    assert_eq!(items[2]["error_code"], "permission_denied");
    assert_eq!(items[3]["channel"], "stdio_mcp");
    assert_eq!(items[3]["client_name"], "mcp:claude");

    // Clean RAII shutdown must complete quickly without hanging.
    let t0 = Instant::now();
    handle.shutdown();
    assert!(
        t0.elapsed().as_secs() < 2,
        "IPC server shutdown took too long: {:?}",
        t0.elapsed()
    );
    assert!(!IpcClient::ping(&data_root));
}

#[test]
fn headless_file_lock_fallback_serializes_four_concurrent_wfm_processes() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("concurrent-wfm-data");
    let root = DataRoot::new(data_dir.clone(), true);
    let mut cfg: Config = root.ensure_initialized().unwrap();
    cfg.system.scan_system_fonts = false;
    cfg.system.scan_user_fonts = false;
    data_root_seed_fonts(&root, 4);
    root.save_config(&cfg).unwrap();

    let bin = env!("CARGO_BIN_EXE_wfm");

    // Initial scan so all 4 families are indexed.
    let scan = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["scan", "--json"])
        .output()
        .unwrap();
    assert!(scan.status.success());

    // Confirm no IPC server is running -> forces exclusive .wfm.lock fallback.
    assert!(!IpcClient::ping(&root));

    // Spawn 4 concurrent processes mutating curation + taking distinct snapshots simultaneously.
    let mut children = Vec::new();
    for idx in 0..4usize {
        let fam = format!("WorkerFont{idx}");
        let tag = format!("Tag{idx}");
        let col = format!("Col{idx}");
        let child = Command::new(bin)
            .env("WFM_DATA_DIR", &data_dir)
            .args([
                "--client-name",
                &format!("cli:worker-{idx}"),
                "curation",
                "set",
                "--family",
                &fam,
                "--favorite",
                "true",
                "--rating",
                "5",
                "--create-tag",
                &tag,
                "--color",
                "blue",
                "--add-tag",
                &tag,
                "--create-collection",
                &col,
                "--add-collection",
                &col,
                "--json",
            ])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        children.push((idx, child));
    }

    for (idx, child) in children {
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "curation worker {idx} failed: stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // Second wave: 4 concurrent snapshot creations against the exact same SQLite DB.
    let mut snap_children = Vec::new();
    for idx in 0..4usize {
        let fam = format!("WorkerFont{idx}");
        let snap = format!("snap-worker-{idx}");
        let child = Command::new(bin)
            .env("WFM_DATA_DIR", &data_dir)
            .args([
                "--client-name",
                &format!("cli:snap-{idx}"),
                "snapshot",
                "take",
                &snap,
                "--families",
                &fam,
                "--json",
            ])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        snap_children.push((idx, child));
    }

    for (idx, child) in snap_children {
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "snapshot worker {idx} failed: stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // Verify ZERO lost updates and ALL 8 mutation audit entries present!
    let svc = FontService::open_with_activator(
        root.clone(),
        None,
        Arc::new(InMemoryFontActivator::new()),
    )
    .unwrap();
    let curation = svc.list_curation(true).unwrap();
    assert_eq!(curation.favorites_count, 4);
    assert_eq!(curation.tags_count, 4);
    assert_eq!(curation.collections_count, 4);

    let snaps = svc.list_snapshots(false).unwrap();
    assert_eq!(snaps.total, 4);

    let audit = svc
        .list_audit_log(&AuditFilter::default(), PageParams::new(Some(50), None))
        .unwrap();
    assert_eq!(audit.total, 8);
    assert!(audit.items.iter().all(|e| e.success));
    assert!(root.root().join(".wfm.lock").exists());
}

#[test]
fn headless_session_activation_and_cli_l2_strict_confirm_reject_cleanly() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("headless-session-data");
    let root = DataRoot::new(data_dir.clone(), true);
    let mut cfg: Config = root.ensure_initialized().unwrap();
    cfg.system.scan_system_fonts = false;
    cfg.system.scan_user_fonts = false;
    root.save_config(&cfg).unwrap();

    fs::write(
        root.library_dir().join("Headless.ttf"),
        build_ttf(&TestFontSpec::regular("Headless Sans")),
    )
    .unwrap();

    let bin = env!("CARGO_BIN_EXE_wfm");

    let scan = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["scan", "--json"])
        .output()
        .unwrap();
    assert!(scan.status.success());

    // 1. Headless `wfm activate <font> --session --json` with NO GUI host ->
    //    non-zero exit + `session_requires_gui_host` + ZERO activation changes!
    assert!(!IpcClient::ping(&root));
    let sess = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["activate", "Headless Sans", "--session", "--json"])
        .output()
        .unwrap();
    assert!(!sess.status.success());
    let sess_err: Value = serde_json::from_slice(&sess.stderr).unwrap();
    assert_eq!(sess_err["ok"], false);
    assert_eq!(sess_err["error"]["code"], "session_requires_gui_host");

    let svc = FontService::open_with_activator(
        root.clone(),
        None,
        Arc::new(InMemoryFontActivator::new()),
    )
    .unwrap();
    let faces = svc
        .list_faces(&FaceFilter::default(), PageParams::default())
        .unwrap();
    assert_eq!(faces.total, 1);
    assert!(!faces.items[0].active);
    assert!(!faces.items[0].session_only);

    // 2. CLI L2 `empty-trash` denied by default (`permission_denied`).
    let empty_denied = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["empty-trash", "--confirm", "--json"])
        .output()
        .unwrap();
    assert!(!empty_denied.status.success());
    let empty_denied_json: Value = serde_json::from_slice(&empty_denied.stderr).unwrap();
    assert_eq!(empty_denied_json["error"]["code"], "permission_denied");

    // 3. With allow_l2 = true, `--confirm-raw "\"true\""` and `--confirm-raw 1` are REJECTED,
    //    and missing `--confirm` returns `confirm_required`.
    cfg.agent_policy.allow_l2 = true;
    root.save_config(&cfg).unwrap();

    let bad_str = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["empty-trash", "--confirm-raw", "\"true\"", "--json"])
        .output()
        .unwrap();
    assert!(!bad_str.status.success());
    let bad_str_json: Value = serde_json::from_slice(&bad_str.stderr).unwrap();
    assert_eq!(bad_str_json["error"]["code"], "invalid_confirm");

    let bad_num = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["repair-registry", "--apply", "--confirm-raw", "1", "--json"])
        .output()
        .unwrap();
    assert!(!bad_num.status.success());
    let bad_num_json: Value = serde_json::from_slice(&bad_num.stderr).unwrap();
    assert_eq!(bad_num_json["error"]["code"], "invalid_confirm");

    let missing_confirm = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["empty-trash", "--json"])
        .output()
        .unwrap();
    assert!(!missing_confirm.status.success());
    let missing_json: Value = serde_json::from_slice(&missing_confirm.stderr).unwrap();
    assert_eq!(missing_json["error"]["code"], "confirm_required");

    // 4. Strict `--confirm` (or `--confirm-raw true`) succeeds!
    let ok_empty = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["empty-trash", "--confirm-raw", "true", "--json"])
        .output()
        .unwrap();
    assert!(
        ok_empty.status.success(),
        "empty-trash stderr: {}",
        String::from_utf8_lossy(&ok_empty.stderr)
    );

    // 5. CLI `wfm audit-log --action empty_trash --json` shows all 4 empty-trash attempts!
    let audit_cli = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["audit-log", "--action", "empty_trash", "--json"])
        .output()
        .unwrap();
    assert!(audit_cli.status.success());
    let audit_json: Value = serde_json::from_slice(&audit_cli.stdout).unwrap();
    assert_eq!(audit_json["total"], 4);
    assert_eq!(audit_json["items"][0]["success"], true);
    assert_eq!(audit_json["items"][1]["error_code"], "confirm_required");
    assert_eq!(audit_json["items"][2]["error_code"], "invalid_confirm");
    assert_eq!(audit_json["items"][3]["error_code"], "permission_denied");
}

#[test]
fn caller_channel_as_str_values_are_stable() {
    assert_eq!(CallerChannel::Gui.as_str(), "gui");
    assert_eq!(CallerChannel::Cli.as_str(), "cli");
    assert_eq!(CallerChannel::StdioMcp.as_str(), "stdio_mcp");
    assert_eq!(CallerChannel::HttpApi.as_str(), "http_api");
    assert_eq!(CallerChannel::NamedPipe.as_str(), "named_pipe");
}

fn data_root_seed_fonts(root: &DataRoot, count: usize) {
    for idx in 0..count {
        let fam = format!("WorkerFont{idx}");
        fs::write(
            root.library_dir().join(format!("worker_{idx}.ttf")),
            build_ttf(&TestFontSpec::regular(&fam)),
        )
        .unwrap();
    }
}
