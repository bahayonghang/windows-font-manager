//! Built-in zero-dependency stdio MCP server and shared JSON-RPC 2.0 MCP handler
//! (`ADR-0004` / `ADR-0005`, Issue #11).
//!
//! - Reads newline-delimited JSON-RPC 2.0 frames from `stdin` and writes JSON-RPC 2.0
//!   responses strictly to `stdout` (diagnostic output goes exclusively to `stderr`).
//! - Shares [`handle_mcp_jsonrpc`] identically with the Streamable HTTP `POST /mcp` endpoint.
//! - Works completely standalone without requiring the desktop GUI to be open.

use std::io::{self, BufRead, Write};
use std::path::Path;
use std::sync::Arc;

use font_core::paths::DataRoot;
use serde_json::{Map, Value, json};

use crate::policy::CallerContext;
use crate::service::{FontService, ServiceError};
use crate::tools::{dispatch_tool_with_on_change, tool_registry};

/// Default MCP protocol version echoed when the client does not specify one.
pub const DEFAULT_MCP_PROTOCOL_VERSION: &str = "2024-11-05";
/// Environment variable used to identify stdio MCP callers in `audit_log` and `agent_policy.clients`.
pub const ENV_CLIENT_NAME: &str = "WFM_CLIENT_NAME";

const JSONRPC_PARSE_ERROR: i64 = -32700;
const JSONRPC_INVALID_REQUEST: i64 = -32600;
const JSONRPC_METHOD_NOT_FOUND: i64 = -32601;
const JSONRPC_INVALID_PARAMS: i64 = -32602;

/// Handle a single parsed JSON-RPC 2.0 MCP request object.
///
/// Returns `None` for notifications (no response frame should be emitted) and `Some(Value)`
/// for standard requests. Shared by both `wfm mcp` (stdio) and `POST /mcp` (Streamable HTTP).
pub fn handle_mcp_jsonrpc(
    req: &Value,
    data_root: &DataRoot,
    local_service: Option<&Arc<FontService>>,
    caller: &CallerContext,
    on_change: Option<&(dyn Fn() + Send + Sync)>,
) -> Option<Value> {
    let Some(obj) = req.as_object() else {
        return Some(jsonrpc_error(
            Value::Null,
            JSONRPC_INVALID_REQUEST,
            "JSON-RPC request must be a JSON object",
        ));
    };

    let id = obj.get("id").cloned();
    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        return Some(jsonrpc_error(
            id.unwrap_or(Value::Null),
            JSONRPC_INVALID_REQUEST,
            "missing string 'method' field",
        ));
    };

    // Notifications (either `notifications/*` or requests omitting `id`) produce no response.
    if method.starts_with("notifications/") || id.is_none() {
        return None;
    }
    let id = id.unwrap_or(Value::Null);
    let params = obj.get("params");

    match method {
        "initialize" => {
            let requested_version = params
                .and_then(Value::as_object)
                .and_then(|p| p.get("protocolVersion"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(DEFAULT_MCP_PROTOCOL_VERSION);

            Some(jsonrpc_result(
                id,
                json!({
                    "protocolVersion": requested_version,
                    "capabilities": {
                        "tools": {}
                    },
                    "serverInfo": {
                        "name": "windows-font-manager",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
            ))
        }
        "ping" => Some(jsonrpc_result(id, json!({}))),
        "tools/list" => {
            let tools: Vec<Value> = tool_registry()
                .into_iter()
                .map(|spec| {
                    json!({
                        "name": spec.name,
                        "description": spec.description,
                        "inputSchema": spec.input_schema
                    })
                })
                .collect();
            Some(jsonrpc_result(id, json!({ "tools": tools })))
        }
        "tools/call" => {
            let Some(params_obj) = params.and_then(Value::as_object) else {
                return Some(jsonrpc_error(
                    id,
                    JSONRPC_INVALID_PARAMS,
                    "tools/call requires an object 'params' with 'name'",
                ));
            };
            let Some(tool_name) = params_obj.get("name").and_then(Value::as_str) else {
                return Some(jsonrpc_error(
                    id,
                    JSONRPC_INVALID_PARAMS,
                    "tools/call params.name must be a string",
                ));
            };
            let arguments = match params_obj.get("arguments") {
                None | Some(Value::Null) => Value::Object(Map::new()),
                Some(Value::Object(m)) => Value::Object(m.clone()),
                Some(_) => {
                    return Some(jsonrpc_error(
                        id,
                        JSONRPC_INVALID_PARAMS,
                        "tools/call params.arguments must be a JSON object",
                    ));
                }
            };

            match dispatch_tool_with_on_change(
                data_root,
                local_service,
                caller,
                tool_name,
                arguments,
                on_change,
            ) {
                Ok(payload) => {
                    let text = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".into());
                    Some(jsonrpc_result(
                        id,
                        json!({
                            "content": [{ "type": "text", "text": text }],
                            "structuredContent": payload,
                            "isError": false
                        }),
                    ))
                }
                Err(err) => {
                    let err_payload = json!({
                        "ok": false,
                        "error": {
                            "code": err.code(),
                            "message": err.to_string()
                        }
                    });
                    let text = serde_json::to_string(&err_payload).unwrap_or_else(|_| "{}".into());
                    Some(jsonrpc_result(
                        id,
                        json!({
                            "content": [{ "type": "text", "text": text }],
                            "structuredContent": err_payload,
                            "isError": true
                        }),
                    ))
                }
            }
        }
        other => Some(jsonrpc_error(
            id,
            JSONRPC_METHOD_NOT_FOUND,
            format!("method not found: {other}"),
        )),
    }
}

/// Build a JSON-RPC 2.0 parse error response (`-32700`).
pub fn jsonrpc_parse_error(detail: &str) -> Value {
    jsonrpc_error(
        Value::Null,
        JSONRPC_PARSE_ERROR,
        format!("parse error: {detail}"),
    )
}

fn jsonrpc_result(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

fn jsonrpc_error(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message.into()
        }
    })
}

/// Run the stdio MCP server loop on process `stdin` / `stdout`.
///
/// Resolves caller identity from `client_name_override` or the `WFM_CLIENT_NAME`
/// environment variable. All responses go to `stdout`; diagnostics stay on `stderr`.
pub fn run_stdio_mcp(
    data_root: &DataRoot,
    client_name_override: Option<String>,
) -> Result<(), ServiceError> {
    let client_name = client_name_override
        .or_else(|| std::env::var(ENV_CLIENT_NAME).ok())
        .unwrap_or_default();
    let caller = CallerContext::stdio_mcp(client_name);

    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = stdin.lock();
    let mut writer = stdout.lock();
    run_stdio_mcp_with_io(&mut reader, &mut writer, data_root, None, &caller, None)
}

/// Generic stdio MCP loop over arbitrary `BufRead` / `Write` streams (used by `wfm mcp` and tests).
pub fn run_stdio_mcp_with_io<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
    data_root: &DataRoot,
    local_service: Option<&Arc<FontService>>,
    caller: &CallerContext,
    on_change: Option<&(dyn Fn() + Send + Sync)>,
) -> Result<(), ServiceError> {
    let mut line = String::new();
    loop {
        line.clear();
        let read = reader
            .read_line(&mut line)
            .map_err(|source| ServiceError::Io {
                path: std::path::PathBuf::from("<stdin>"),
                source,
            })?;
        if read == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let response = match serde_json::from_str::<Value>(trimmed) {
            Ok(req) => handle_mcp_jsonrpc(&req, data_root, local_service, caller, on_change),
            Err(err) => Some(jsonrpc_parse_error(&err.to_string())),
        };

        if let Some(resp) = response {
            let encoded = serde_json::to_string(&resp)
                .map_err(|e| ServiceError::Ipc(format!("serialize MCP response: {e}")))?;
            writer
                .write_all(encoded.as_bytes())
                .and_then(|()| writer.write_all(b"\n"))
                .and_then(|()| writer.flush())
                .map_err(|source| ServiceError::Io {
                    path: std::path::PathBuf::from("<stdout>"),
                    source,
                })?;
        }
    }
    Ok(())
}

/// Generate a ready-to-paste MCP client configuration snippet using the resolved `wfm.exe` path.
///
/// Supported targets: `"claude"` (or `"claude-desktop"` / `"claude-code"`), `"cursor"`,
/// `"codex"`, and `"antigravity"`. Unknown targets fall back to a standard `mcpServers` JSON block.
pub fn generate_mcp_client_config(client: &str, wfm_exe_path: &Path) -> String {
    let exe_str = wfm_exe_path.to_string_lossy().into_owned();
    let normalized = client.trim().to_ascii_lowercase();
    let client_id = match normalized.as_str() {
        "claude" | "claude-desktop" | "claude-code" => "mcp:claude",
        "cursor" => "mcp:cursor",
        "codex" => "mcp:codex",
        "antigravity" | "agy" => "mcp:antigravity",
        other if !other.is_empty() => {
            let clean: String = other
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_' || *c == ':')
                .collect();
            let id = if clean.starts_with("mcp:") {
                clean
            } else {
                format!("mcp:{clean}")
            };
            let snippet = json!({
                "mcpServers": {
                    "windows-font-manager": {
                        "command": exe_str,
                        "args": ["mcp"],
                        "env": {
                            "WFM_CLIENT_NAME": id
                        }
                    }
                }
            });
            return serde_json::to_string_pretty(&snippet).unwrap_or_default();
        }
        _ => "mcp:agent",
    };

    if normalized == "codex" {
        let escaped_cmd = serde_json::to_string(&exe_str).unwrap_or_else(|_| "\"wfm.exe\"".into());
        return format!(
            "[mcp_servers.windows-font-manager]\ncommand = {escaped_cmd}\nargs = [\"mcp\"]\n\n[mcp_servers.windows-font-manager.env]\nWFM_CLIENT_NAME = \"{client_id}\"\n"
        );
    }

    let snippet = json!({
        "mcpServers": {
            "windows-font-manager": {
                "command": exe_str,
                "args": ["mcp"],
                "env": {
                    "WFM_CLIENT_NAME": client_id
                }
            }
        }
    });
    serde_json::to_string_pretty(&snippet).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::Value;

    use super::generate_mcp_client_config;

    #[test]
    fn generates_valid_mcp_configs_for_claude_cursor_codex_and_antigravity() {
        let exe = Path::new(r"D:\Apps\WindowsFontManager\wfm.exe");

        for (client, expected_id) in [
            ("claude", "mcp:claude"),
            ("cursor", "mcp:cursor"),
            ("antigravity", "mcp:antigravity"),
        ] {
            let cfg = generate_mcp_client_config(client, exe);
            let parsed: Value = serde_json::from_str(&cfg).unwrap();
            let server = &parsed["mcpServers"]["windows-font-manager"];
            assert_eq!(server["command"], r"D:\Apps\WindowsFontManager\wfm.exe");
            assert_eq!(server["args"][0], "mcp");
            assert_eq!(server["env"]["WFM_CLIENT_NAME"], expected_id);
        }

        let codex = generate_mcp_client_config("codex", exe);
        assert!(codex.contains("[mcp_servers.windows-font-manager]"));
        assert!(codex.contains(r#"command = "D:\\Apps\\WindowsFontManager\\wfm.exe""#));
        assert!(codex.contains(r#"WFM_CLIENT_NAME = "mcp:codex""#));
    }
}
