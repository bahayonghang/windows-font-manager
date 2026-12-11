use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use font_core::activator::InMemoryFontActivator;
use font_core::model::{ClientPermission, Config, Source};
use font_core::paths::DataRoot;
use font_core::scanner::ScanSourceDir;
use font_core::test_fixtures::{TestFontSpec, build_ttf};
use serde_json::{Value, json};
use tempfile::TempDir;
use wfm::{
    ApiDiscoveryInfo, FontService, HttpServerHandle, generate_bearer_token, read_live_api_discovery,
};

fn seed_isolated_root(tmp: &TempDir, name: &str) -> DataRoot {
    let data_dir = tmp.path().join(name);
    let root = DataRoot::new(data_dir, true);
    let mut cfg: Config = root.ensure_initialized().unwrap();
    cfg.system.scan_system_fonts = false;
    cfg.system.scan_user_fonts = false;
    root.save_config(&cfg).unwrap();

    let alpha_dir = root.library_dir().join("Alpha");
    let beta_dir = root.library_dir().join("Beta");
    let gamma_dir = root.library_dir().join("Gamma");
    for d in [&alpha_dir, &beta_dir, &gamma_dir] {
        fs::create_dir_all(d).unwrap();
    }

    fs::write(
        alpha_dir.join("AlphaSans.ttf"),
        build_ttf(&TestFontSpec::regular("Alpha Sans")),
    )
    .unwrap();
    fs::write(alpha_dir.join("OFL.txt"), "SIL Open Font License 1.1").unwrap();

    fs::write(
        beta_dir.join("BetaSerif.ttf"),
        build_ttf(&TestFontSpec::regular("Beta Serif")),
    )
    .unwrap();
    fs::write(
        gamma_dir.join("GammaMono.ttf"),
        build_ttf(&TestFontSpec::regular("Gamma Mono")),
    )
    .unwrap();

    root
}

fn open_test_service(root: &DataRoot) -> Arc<FontService> {
    let svc = FontService::open_with_activator(
        root.clone(),
        Some(vec![ScanSourceDir {
            source: Source::Library,
            path: root.library_dir(),
        }]),
        Arc::new(InMemoryFontActivator::new()),
    )
    .unwrap();
    svc.scan().unwrap();
    Arc::new(svc)
}

struct HttpResp {
    status: u16,
    body: String,
}

impl HttpResp {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|e| {
            panic!(
                "failed to parse HTTP JSON ({}): {e}\nbody: {}",
                self.status, self.body
            )
        })
    }
}

fn send_http(
    port: u16,
    method: &str,
    path: &str,
    bearer: Option<&str>,
    client_header: Option<&str>,
    body: Option<&str>,
) -> HttpResp {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(10)))
        .unwrap();

    let payload = body.unwrap_or("");
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Length: {}\r\n",
        payload.len()
    );
    if !payload.is_empty() {
        req.push_str("Content-Type: application/json\r\n");
    }
    if let Some(tok) = bearer {
        req.push_str(&format!("Authorization: Bearer {tok}\r\n"));
    }
    if let Some(client) = client_header {
        req.push_str(&format!("x-wfm-client: {client}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(payload);

    stream.write_all(req.as_bytes()).unwrap();
    stream.flush().unwrap();

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).unwrap();
    let header_end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("valid HTTP response with header separator");
    let header_str = std::str::from_utf8(&raw[..header_end]).unwrap();
    let mut lines = header_str.lines();
    let status_line = lines.next().expect("HTTP status line");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .expect("HTTP status code")
        .parse()
        .unwrap();
    let is_chunked = lines.any(|l| {
        let lower = l.to_ascii_lowercase();
        lower.starts_with("transfer-encoding:") && lower.contains("chunked")
    });

    let body_bytes = &raw[header_end + 4..];
    let body = if is_chunked {
        decode_chunked(body_bytes)
    } else {
        String::from_utf8_lossy(body_bytes).into_owned()
    };

    HttpResp { status, body }
}

fn decode_chunked(mut data: &[u8]) -> String {
    let mut out = Vec::new();
    while let Some(pos) = data.windows(2).position(|w| w == b"\r\n") {
        let size_str = std::str::from_utf8(&data[..pos])
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .trim();
        let size = usize::from_str_radix(size_str, 16).unwrap_or(0);
        data = &data[pos + 2..];
        if size == 0 {
            break;
        }
        let take = size.min(data.len());
        out.extend_from_slice(&data[..take]);
        data = &data[take..];
        if data.starts_with(b"\r\n") {
            data = &data[2..];
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[test]
fn cli_call_and_json_protocol_hygiene_end_to_end() {
    let tmp = TempDir::new().unwrap();
    let root = seed_isolated_root(&tmp, "cli-proto");
    let bin = env!("CARGO_BIN_EXE_wfm");

    // 1. Scan first.
    let scan = Command::new(bin)
        .env("WFM_DATA_DIR", root.root())
        .args(["scan", "--json"])
        .output()
        .unwrap();
    assert!(
        scan.status.success(),
        "scan stderr: {}",
        String::from_utf8_lossy(&scan.stderr)
    );

    // 2. Unified `wfm call status --json`.
    let status_out = Command::new(bin)
        .env("WFM_DATA_DIR", root.root())
        .args(["call", "status", "--json"])
        .output()
        .unwrap();
    assert!(status_out.status.success());
    let status_json: Value = serde_json::from_slice(&status_out.stdout).unwrap();
    assert_eq!(status_json["total_families"], 3);

    // 3. Lenient integer strings + slim/note/has_more/next_offset/total.
    let page_out = Command::new(bin)
        .env("WFM_DATA_DIR", root.root())
        .args([
            "call",
            "list_families",
            "--args",
            r#"{"limit":"2","offset":"0"}"#,
            "--json",
        ])
        .output()
        .unwrap();
    assert!(page_out.status.success());
    let page_json: Value = serde_json::from_slice(&page_out.stdout).unwrap();
    assert_eq!(page_json["slim"], true);
    assert!(
        page_json["note"]
            .as_str()
            .is_some_and(|n| n.contains("full: true"))
    );
    assert_eq!(page_json["total"], 3);
    assert_eq!(page_json["has_more"], true);
    assert_eq!(page_json["next_offset"], 2);
    assert_eq!(page_json["items"].as_array().unwrap().len(), 2);

    // 4. Explicit `invalid_limit` for limit > 200 (never silently clamped).
    let bad_limit = Command::new(bin)
        .env("WFM_DATA_DIR", root.root())
        .args([
            "call",
            "list_families",
            "--args",
            r#"{"limit":201}"#,
            "--json",
        ])
        .output()
        .unwrap();
    assert!(!bad_limit.status.success());
    let bad_limit_err: Value = serde_json::from_slice(&bad_limit.stderr).unwrap();
    assert_eq!(bad_limit_err["error"]["code"], "invalid_limit");

    // 5. Reject float strings on integer fields.
    let bad_float = Command::new(bin)
        .env("WFM_DATA_DIR", root.root())
        .args([
            "call",
            "list_families",
            "--args",
            r#"{"limit":"50.5"}"#,
            "--json",
        ])
        .output()
        .unwrap();
    assert!(!bad_float.status.success());
    let bad_float_err: Value = serde_json::from_slice(&bad_float.stderr).unwrap();
    assert_eq!(bad_float_err["error"]["code"], "invalid_argument");

    // 6. Lenient booleans for regular toggles (`full: "yes"` vs `full: "0"`).
    let cur_full = Command::new(bin)
        .env("WFM_DATA_DIR", root.root())
        .args([
            "call",
            "list_curation",
            "--args",
            r#"{"full":"yes"}"#,
            "--json",
        ])
        .output()
        .unwrap();
    assert!(cur_full.status.success());
    let cur_full_json: Value = serde_json::from_slice(&cur_full.stdout).unwrap();
    assert_eq!(cur_full_json["slim"], false);

    let cur_slim = Command::new(bin)
        .env("WFM_DATA_DIR", root.root())
        .args([
            "call",
            "list_curation",
            "--args",
            r#"{"full":"0"}"#,
            "--json",
        ])
        .output()
        .unwrap();
    assert!(cur_slim.status.success());
    let cur_slim_json: Value = serde_json::from_slice(&cur_slim.stdout).unwrap();
    assert_eq!(cur_slim_json["slim"], true);
    assert!(cur_slim_json["note"].is_string());

    // 7. Unknown tool name lists all 18 valid tools.
    let unknown = Command::new(bin)
        .env("WFM_DATA_DIR", root.root())
        .args(["call", "does_not_exist", "--json"])
        .output()
        .unwrap();
    assert!(!unknown.status.success());
    let unknown_err: Value = serde_json::from_slice(&unknown.stderr).unwrap();
    assert_eq!(unknown_err["error"]["code"], "unknown_tool");
    let msg = unknown_err["error"]["message"].as_str().unwrap();
    assert!(msg.contains("list_families"));
    assert!(msg.contains("empty_trash"));
    assert!(msg.contains("repair_registry"));

    // 8. Strict confirm rejection vs acceptance when allow_l2 = true.
    let mut cfg = root.load_config().unwrap();
    cfg.agent_policy.allow_l2 = true;
    root.save_config(&cfg).unwrap();

    let bad_confirm = Command::new(bin)
        .env("WFM_DATA_DIR", root.root())
        .args([
            "call",
            "empty_trash",
            "--args",
            r#"{"confirm":"true"}"#,
            "--json",
        ])
        .output()
        .unwrap();
    assert!(!bad_confirm.status.success());
    let bad_confirm_err: Value = serde_json::from_slice(&bad_confirm.stderr).unwrap();
    assert_eq!(bad_confirm_err["error"]["code"], "invalid_confirm");

    let ok_confirm = Command::new(bin)
        .env("WFM_DATA_DIR", root.root())
        .args([
            "call",
            "empty_trash",
            "--args",
            r#"{"confirm":true}"#,
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        ok_confirm.status.success(),
        "empty_trash stderr: {}",
        String::from_utf8_lossy(&ok_confirm.stderr)
    );
    let ok_confirm_json: Value = serde_json::from_slice(&ok_confirm.stdout).unwrap();
    assert_eq!(ok_confirm_json["removed_count"], 0);
}

#[test]
fn stdio_mcp_process_end_to_end_strict_stdout_framing() {
    let tmp = TempDir::new().unwrap();
    let root = seed_isolated_root(&tmp, "mcp-stdio");
    let bin = env!("CARGO_BIN_EXE_wfm");

    // Pre-scan so families are indexed (standalone — no GUI host running!).
    let scan = Command::new(bin)
        .env("WFM_DATA_DIR", root.root())
        .args(["scan", "--json"])
        .output()
        .unwrap();
    assert!(scan.status.success());

    let mut child = Command::new(bin)
        .env("WFM_DATA_DIR", root.root())
        .env("WFM_CLIENT_NAME", "mcp:claude")
        .args(["mcp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let requests = [
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": { "name": "test-client", "version": "1.0" }
            }
        }),
        // Notification — MUST NOT emit any response frame!
        json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "ping"
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/list"
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": { "name": "status", "arguments": {} }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "list_families",
                "arguments": { "limit": "2", "offset": "0" }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": {
                "name": "manage_curation",
                "arguments": {
                    "family": "Alpha Sans",
                    "favorite": "yes",
                    "rating": "5",
                    "note": "Primary UI sans",
                    "create_tag": "Brand",
                    "color": "blue",
                    "add_tags": ["Brand"],
                    "license_override": "free_commercial",
                    "license_override_reason": "Verified OFL"
                }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": "empty_trash",
                "arguments": { "confirm": true }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "tools/call",
            "params": {
                "name": "list_audit_log",
                "arguments": { "client_name": "mcp:claude", "limit": 10 }
            }
        }),
    ];

    {
        let mut stdin = child.stdin.take().unwrap();
        for req in &requests {
            writeln!(stdin, "{}", serde_json::to_string(req).unwrap()).unwrap();
        }
        stdin.flush().unwrap();
    }

    let stdout = child.stdout.take().unwrap();
    let reader = BufReader::new(stdout);
    let mut frames: Vec<Value> = Vec::new();
    for line in reader.lines() {
        let line = line.unwrap();
        assert!(
            !line.trim().is_empty(),
            "stdout should only contain compact JSON-RPC frames"
        );
        let parsed: Value = serde_json::from_str(&line)
            .unwrap_or_else(|e| panic!("non-JSON line leaked to stdout: {line} ({e})"));
        assert_eq!(parsed["jsonrpc"], "2.0");
        frames.push(parsed);
    }

    let status = child.wait().unwrap();
    assert!(status.success());

    // 9 sent messages minus 1 notification = 8 response frames!
    assert_eq!(frames.len(), 8);

    // 1. initialize
    assert_eq!(frames[0]["id"], 1);
    assert_eq!(frames[0]["result"]["protocolVersion"], "2024-11-05");
    assert_eq!(
        frames[0]["result"]["serverInfo"]["name"],
        "windows-font-manager"
    );

    // 2. ping
    assert_eq!(frames[1]["id"], 2);
    assert_eq!(frames[1]["result"], json!({}));

    // 3. tools/list (>= 18 tools)
    assert_eq!(frames[2]["id"], 3);
    let tools = frames[2]["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 18);

    // 4. status
    assert_eq!(frames[3]["id"], 4);
    assert_eq!(frames[3]["result"]["isError"], false);
    assert_eq!(
        frames[3]["result"]["structuredContent"]["total_families"],
        3
    );

    // 5. list_families (slim + note + pagination)
    assert_eq!(frames[4]["id"], 5);
    assert_eq!(frames[4]["result"]["isError"], false);
    let list_sc = &frames[4]["result"]["structuredContent"];
    assert_eq!(list_sc["slim"], true);
    assert!(list_sc["note"].is_string());
    assert_eq!(list_sc["has_more"], true);
    assert_eq!(list_sc["next_offset"], 2);
    assert_eq!(list_sc["total"], 3);

    // 6. manage_curation
    assert_eq!(frames[5]["id"], 6);
    assert_eq!(frames[5]["result"]["isError"], false);
    let cur_sc = &frames[5]["result"]["structuredContent"];
    assert_eq!(cur_sc["family"]["favorite"], true);
    assert_eq!(cur_sc["family"]["rating"], 5);
    assert_eq!(cur_sc["license"]["verdict"], "free_commercial");

    // 7. empty_trash denied without allow_l2
    assert_eq!(frames[6]["id"], 7);
    assert_eq!(frames[6]["result"]["isError"], true);
    assert_eq!(
        frames[6]["result"]["structuredContent"]["error"]["code"],
        "permission_denied"
    );

    // 8. list_audit_log recorded mcp:claude via stdio_mcp
    assert_eq!(frames[7]["id"], 8);
    assert_eq!(frames[7]["result"]["isError"], false);
    let audit_items = frames[7]["result"]["structuredContent"]["items"]
        .as_array()
        .unwrap();
    assert!(!audit_items.is_empty());
    assert!(audit_items.iter().all(|e| e["channel"] == "stdio_mcp"));
    assert!(audit_items.iter().all(|e| e["client_name"] == "mcp:claude"));
}

#[test]
fn http_api_streamable_mcp_auth_permissions_and_api_json_lifecycle() {
    let tmp = TempDir::new().unwrap();
    let root = seed_isolated_root(&tmp, "http-proto");
    let svc = open_test_service(&root);
    let token = generate_bearer_token();
    let changes = Arc::new(AtomicUsize::new(0));
    let on_change_counter = Arc::clone(&changes);

    let handle = HttpServerHandle::start(
        Arc::clone(&svc),
        0,
        token.clone(),
        Arc::new(move || {
            on_change_counter.fetch_add(1, Ordering::SeqCst);
        }),
    )
    .unwrap();
    let port = handle.port();

    // 1. api.json exists with live PID and exact port/token.
    let live = read_live_api_discovery(&root).expect("live api.json");
    assert_eq!(live.host, "127.0.0.1");
    assert_eq!(live.port, port);
    assert_eq!(live.token, token);
    assert_eq!(live.pid, std::process::id());

    // 2. Missing / wrong Bearer token -> 401 Unauthorized.
    let unauth = send_http(port, "GET", "/api/v1/status", None, None, None);
    assert_eq!(unauth.status, 401);
    assert_eq!(unauth.json()["error"]["code"], "unauthorized");

    let wrong_tok = send_http(
        port,
        "GET",
        "/api/v1/status",
        Some("wrong-token"),
        None,
        None,
    );
    assert_eq!(wrong_tok.status, 401);

    // 3. Valid Bearer token -> 200 L0 status, tools, families, limit error.
    let status = send_http(port, "GET", "/api/v1/status", Some(&token), None, None);
    assert_eq!(status.status, 200);
    assert_eq!(status.json()["total_families"], 3);

    let tools = send_http(port, "GET", "/api/v1/tools", Some(&token), None, None);
    assert_eq!(tools.status, 200);
    assert_eq!(tools.json()["tools"].as_array().unwrap().len(), 18);

    let fams = send_http(
        port,
        "GET",
        "/api/v1/families?limit=2&offset=0",
        Some(&token),
        None,
        None,
    );
    assert_eq!(fams.status, 200);
    let fams_json = fams.json();
    assert_eq!(fams_json["slim"], true);
    assert!(fams_json["note"].is_string());
    assert_eq!(fams_json["has_more"], true);
    assert_eq!(fams_json["next_offset"], 2);

    let bad_lim = send_http(
        port,
        "GET",
        "/api/v1/families?limit=201",
        Some(&token),
        None,
        None,
    );
    assert_eq!(bad_lim.status, 400);
    assert_eq!(bad_lim.json()["error"]["code"], "invalid_limit");

    let detail = send_http(
        port,
        "GET",
        "/api/v1/families/Alpha%20Sans?full=yes",
        Some(&token),
        None,
        None,
    );
    assert_eq!(detail.status, 200);
    assert_eq!(detail.json()["slim"], false);

    // 4. HTTP L1 denied for unknown client; allowed for whitelisted x-wfm-client: mcp:cursor.
    let cur_body = r#"{"family":"Alpha Sans","favorite":"yes","create_tag":"Display","color":"green","add_tags":["Display"]}"#;
    let denied_l1 = send_http(
        port,
        "POST",
        "/api/v1/curation",
        Some(&token),
        Some("mcp:unknown"),
        Some(cur_body),
    );
    assert_eq!(denied_l1.status, 403);
    assert_eq!(denied_l1.json()["error"]["code"], "permission_denied");

    let mut cfg = root.load_config().unwrap();
    let mut clients = BTreeMap::new();
    clients.insert(
        "mcp:cursor".into(),
        ClientPermission {
            allow_l1: Some(true),
            allow_l2: None,
        },
    );
    cfg.agent_policy.clients = clients;
    root.save_config(&cfg).unwrap();

    let allowed_l1 = send_http(
        port,
        "POST",
        "/api/v1/curation",
        Some(&token),
        Some("mcp:cursor"),
        Some(cur_body),
    );
    assert_eq!(allowed_l1.status, 200);
    assert_eq!(allowed_l1.json()["family"]["favorite"], true);
    assert!(changes.load(Ordering::SeqCst) >= 1);

    // 5. Snapshots REST cycle.
    let take_snap = send_http(
        port,
        "POST",
        "/api/v1/snapshots",
        Some(&token),
        Some("mcp:cursor"),
        Some(r#"{"name":"http-snap","families":["Alpha Sans"]}"#),
    );
    assert_eq!(take_snap.status, 200);

    let list_snaps = send_http(port, "GET", "/api/v1/snapshots", Some(&token), None, None);
    assert_eq!(list_snaps.status, 200);
    assert_eq!(list_snaps.json()["slim"], true);
    assert!(list_snaps.json()["note"].is_string());

    let apply_snap = send_http(
        port,
        "POST",
        "/api/v1/snapshots/http-snap/apply",
        Some(&token),
        Some("mcp:cursor"),
        Some(r#"{"mode":"merge"}"#),
    );
    assert_eq!(apply_snap.status, 200);

    let del_snap = send_http(
        port,
        "DELETE",
        "/api/v1/snapshots/http-snap",
        Some(&token),
        Some("mcp:cursor"),
        None,
    );
    assert_eq!(del_snap.status, 200);

    // 5b. Generic `/api/v1/tools/{name}`, faces, audit-log, specimen, activate/deactivate, trash list, repair dry-run.
    let generic_faces = send_http(
        port,
        "POST",
        "/api/v1/tools/list_faces",
        Some(&token),
        None,
        Some(r#"{"family":"Alpha Sans","limit":"10"}"#),
    );
    assert_eq!(generic_faces.status, 200);
    assert_eq!(generic_faces.json()["total"], 1);
    assert_eq!(generic_faces.json()["slim"], true);

    let faces_get = send_http(
        port,
        "GET",
        "/api/v1/faces?family=Alpha%20Sans&limit=10",
        Some(&token),
        None,
        None,
    );
    assert_eq!(faces_get.status, 200);
    assert_eq!(faces_get.json()["total"], 1);

    let act = send_http(
        port,
        "POST",
        "/api/v1/activate",
        Some(&token),
        Some("mcp:cursor"),
        Some(r#"{"targets":["Beta Serif"]}"#),
    );
    assert_eq!(act.status, 200);
    assert_eq!(act.json()["changed"], true);

    let deact = send_http(
        port,
        "POST",
        "/api/v1/deactivate",
        Some(&token),
        Some("mcp:cursor"),
        Some(r#"{"targets":["Beta Serif"]}"#),
    );
    assert_eq!(deact.status, 200);
    assert_eq!(deact.json()["changed"], true);

    let spec = send_http(
        port,
        "POST",
        "/api/v1/specimen",
        Some(&token),
        None,
        Some(r#"{"family":"Alpha Sans","text":"Hello","size_px":"32","include_base64":"false"}"#),
    );
    assert_eq!(spec.status, 200);
    assert!(spec.json()["width"].as_u64().unwrap() > 0);

    let trash_list = send_http(
        port,
        "POST",
        "/api/v1/trash",
        Some(&token),
        None,
        Some(r#"{"action":"list"}"#),
    );
    assert_eq!(trash_list.status, 200);
    assert_eq!(trash_list.json()["total"], 0);

    let repair_dry = send_http(
        port,
        "POST",
        "/api/v1/repair-registry",
        Some(&token),
        None,
        Some(r#"{"dry_run":"yes"}"#),
    );
    assert_eq!(repair_dry.status, 200);
    assert_eq!(repair_dry.json()["dry_run"], true);

    let audit = send_http(
        port,
        "GET",
        "/api/v1/audit-log?client_name=mcp:cursor&limit=20",
        Some(&token),
        None,
        None,
    );
    assert_eq!(audit.status, 200);
    assert!(!audit.json()["items"].as_array().unwrap().is_empty());

    // 5c. Extended manage_curation actions: delete_tag, create/rename/delete collection, clear_license_override.
    let cur_ops = send_http(
        port,
        "POST",
        "/api/v1/curation",
        Some(&token),
        Some("mcp:cursor"),
        Some(
            r#"{"family":"Alpha Sans","create_collection":"DraftSet","add_collections":["DraftSet"],"license_override":"paid","delete_tag":"Display"}"#,
        ),
    );
    assert_eq!(cur_ops.status, 200);
    assert_eq!(cur_ops.json()["license"]["verdict"], "paid");

    let cur_rename_del = send_http(
        port,
        "POST",
        "/api/v1/curation",
        Some(&token),
        Some("mcp:cursor"),
        Some(
            r#"{"family":"Alpha Sans","rename_collection":{"name":"DraftSet","new_name":"FinalSet"},"clear_license_override":"yes"}"#,
        ),
    );
    assert_eq!(cur_rename_del.status, 200);
    assert_eq!(
        cur_rename_del.json()["renamed_collection"]["name"],
        "FinalSet"
    );

    let cur_del_col = send_http(
        port,
        "POST",
        "/api/v1/curation",
        Some(&token),
        Some("mcp:cursor"),
        Some(r#"{"delete_collection":"FinalSet"}"#),
    );
    assert_eq!(cur_del_col.status, 200);

    // 6. L2 empty-trash: denied without allow_l2, denied with string "true", allowed with bool true.
    let l2_denied = send_http(
        port,
        "POST",
        "/api/v1/empty-trash",
        Some(&token),
        Some("mcp:cursor"),
        Some(r#"{"confirm":true}"#),
    );
    assert_eq!(l2_denied.status, 403);
    assert_eq!(l2_denied.json()["error"]["code"], "permission_denied");

    cfg.agent_policy.allow_l2 = true;
    root.save_config(&cfg).unwrap();

    let l2_str_confirm = send_http(
        port,
        "POST",
        "/api/v1/empty-trash",
        Some(&token),
        Some("mcp:cursor"),
        Some(r#"{"confirm":"true"}"#),
    );
    assert_eq!(l2_str_confirm.status, 400);
    assert_eq!(l2_str_confirm.json()["error"]["code"], "invalid_confirm");

    let l2_bool_confirm = send_http(
        port,
        "POST",
        "/api/v1/empty-trash",
        Some(&token),
        Some("mcp:cursor"),
        Some(r#"{"confirm":true}"#),
    );
    assert_eq!(l2_bool_confirm.status, 200);
    assert_eq!(l2_bool_confirm.json()["removed_count"], 0);

    // 7. Streamable HTTP MCP (`POST /mcp`).
    let mcp_unauth = send_http(
        port,
        "POST",
        "/mcp",
        None,
        None,
        Some(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#),
    );
    assert_eq!(mcp_unauth.status, 401);

    let mcp_init = send_http(
        port,
        "POST",
        "/mcp",
        Some(&token),
        Some("mcp:cursor"),
        Some(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#,
        ),
    );
    assert_eq!(mcp_init.status, 200);
    assert_eq!(
        mcp_init.json()["result"]["serverInfo"]["name"],
        "windows-font-manager"
    );

    let mcp_notif = send_http(
        port,
        "POST",
        "/mcp",
        Some(&token),
        Some("mcp:cursor"),
        Some(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#),
    );
    assert_eq!(mcp_notif.status, 202);

    let mcp_denied = send_http(
        port,
        "POST",
        "/mcp",
        Some(&token),
        Some("mcp:stranger"),
        Some(
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"manage_curation","arguments":{"family":"Beta Serif","favorite":true}}}"#,
        ),
    );
    assert_eq!(mcp_denied.status, 200);
    assert_eq!(mcp_denied.json()["result"]["isError"], true);
    assert_eq!(
        mcp_denied.json()["result"]["structuredContent"]["error"]["code"],
        "permission_denied"
    );

    let before_changes = changes.load(Ordering::SeqCst);
    let mcp_ok = send_http(
        port,
        "POST",
        "/mcp",
        Some(&token),
        Some("mcp:cursor"),
        Some(
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"manage_curation","arguments":{"family":"Beta Serif","favorite":true,"rating":4}}}"#,
        ),
    );
    assert_eq!(mcp_ok.status, 200);
    assert_eq!(mcp_ok.json()["result"]["isError"], false);
    assert_eq!(
        mcp_ok.json()["result"]["structuredContent"]["family"]["rating"],
        4
    );
    assert!(changes.load(Ordering::SeqCst) > before_changes);

    // 8. Shutdown removes api.json cleanly.
    handle.shutdown();
    assert!(!root.api_json_path().exists());
    assert!(read_live_api_discovery(&root).is_none());

    // 9. Stale-PID api.json (dead PID 999999) is ignored and evicted automatically.
    let stale = ApiDiscoveryInfo {
        host: "127.0.0.1".into(),
        port: 18423,
        token: "stale-token".into(),
        pid: 999_999,
        started_at: "2026-01-01T00:00:00Z".into(),
    };
    fs::write(
        root.api_json_path(),
        serde_json::to_string_pretty(&stale).unwrap(),
    )
    .unwrap();
    assert!(root.api_json_path().exists());
    assert!(read_live_api_discovery(&root).is_none());
    assert!(!root.api_json_path().exists());
}

#[test]
fn host_forwarding_mutates_and_reads_back_consistently() {
    let tmp = TempDir::new().unwrap();
    let root = seed_isolated_root(&tmp, "host-forward");
    let svc = open_test_service(&root);
    let token = generate_bearer_token();
    let changes = Arc::new(AtomicUsize::new(0));

    let ipc_counter = Arc::clone(&changes);
    let ipc_handle = svc
        .start_ipc_server(move || {
            ipc_counter.fetch_add(1, Ordering::SeqCst);
        })
        .unwrap();

    let http_counter = Arc::clone(&changes);
    let http_handle = HttpServerHandle::start(
        Arc::clone(&svc),
        0,
        token.clone(),
        Arc::new(move || {
            http_counter.fetch_add(1, Ordering::SeqCst);
        }),
    )
    .unwrap();
    let port = http_handle.port();
    let bin = env!("CARGO_BIN_EXE_wfm");

    // 1. External headless CLI call forwards mutation to running Named Pipe host.
    let mutate = Command::new(bin)
        .env("WFM_DATA_DIR", root.root())
        .args([
            "--client-name",
            "cli:tester",
            "call",
            "manage_curation",
            "--args",
            r#"{"family":"Alpha Sans","favorite":"yes","rating":"4","note":"forwarded-note"}"#,
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        mutate.status.success(),
        "cli mutate stderr: {}",
        String::from_utf8_lossy(&mutate.stderr)
    );
    assert!(
        changes.load(Ordering::SeqCst) >= 1,
        "running host must receive Named Pipe mutation and fire on_change"
    );

    // 2. Immediate read-back over HTTP, external CLI, and host FontService ALL agree.
    let http_read = send_http(
        port,
        "GET",
        "/api/v1/families/Alpha%20Sans?full=true",
        Some(&token),
        None,
        None,
    );
    assert_eq!(http_read.status, 200);
    let http_detail = http_read.json();
    assert_eq!(http_detail["curation"]["favorite"], true);
    assert_eq!(http_detail["curation"]["rating"], 4);
    assert_eq!(http_detail["curation"]["note"], "forwarded-note");

    let cli_read = Command::new(bin)
        .env("WFM_DATA_DIR", root.root())
        .args([
            "call",
            "get_family_detail",
            "--args",
            r#"{"family":"Alpha Sans","full":true}"#,
            "--json",
        ])
        .output()
        .unwrap();
    assert!(cli_read.status.success());
    let cli_detail: Value = serde_json::from_slice(&cli_read.stdout).unwrap();
    assert_eq!(cli_detail["curation"]["favorite"], true);
    assert_eq!(cli_detail["curation"]["rating"], 4);
    assert_eq!(cli_detail["curation"]["note"], "forwarded-note");

    let host_cur = svc.get_family_curation("Alpha Sans").unwrap();
    assert!(host_cur.favorite);
    assert_eq!(host_cur.rating, 4);
    assert_eq!(host_cur.note.as_deref(), Some("forwarded-note"));

    // 3. Attempting to start a second `wfm serve` host on the same data root fails cleanly.
    let clash = Command::new(bin)
        .env("WFM_DATA_DIR", root.root())
        .args(["serve", "--port", "0", "--json"])
        .output()
        .unwrap();
    assert!(!clash.status.success());
    let clash_err: Value = serde_json::from_slice(&clash.stderr).unwrap();
    assert_eq!(clash_err["error"]["code"], "host_already_running");

    http_handle.shutdown();
    ipc_handle.shutdown();
}
