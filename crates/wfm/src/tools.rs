//! Unified 18-tool Agent registry and dispatcher (`ADR-0004` / `ADR-0005`, Issue #11).
//!
//! Shared identically across:
//! - Console CLI (`wfm call <tool> --args '<json>' --json` + ergonomic subcommands)
//! - Built-in zero-dependency stdio MCP (`wfm mcp`)
//! - Optional `127.0.0.1` HTTP REST API (`/api/v1/*`)
//! - Optional `127.0.0.1` Streamable HTTP MCP (`POST /mcp`)

use std::path::PathBuf;
use std::sync::Arc;

use font_core::activator::ActivationMode;
use font_core::audit::AuditFilter;
use font_core::curation::parse_tag_color_key;
use font_core::model::TagColorKey;
use font_core::paths::DataRoot;
use font_core::query::parse_license_verdict_strict;
use font_core::snapshot::SnapshotApplyMode;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use win_fonts::WinFontsActivator;

use crate::curation_service::CurationSetRequest;
use crate::ipc::{IpcAction, execute_or_forward_at};
use crate::params::{
    as_args_object, opt_lenient_bool, opt_lenient_f32, opt_lenient_u8, opt_lenient_u32, opt_string,
    opt_string_vec, parse_page_params, req_string, req_string_vec,
};
use crate::policy::{CallerContext, PermissionTier};
use crate::query_service::QueryArgs;
use crate::service::{FontService, ServiceError};
use crate::specimen::{DEFAULT_SPECIMEN_SIZE_PX, DEFAULT_SPECIMEN_THEME, RenderSpecimenRequest};

/// Canonical ordered list of all 18 unified Agent tools (8 L0 + 8 L1 + 2 L2).
pub const TOOL_NAMES: [&str; 18] = [
    // L0 Read-Only (8)
    "status",
    "list_families",
    "list_faces",
    "get_family_detail",
    "list_curation",
    "list_snapshots",
    "list_audit_log",
    "render_specimen",
    // L1 Reversible Write (8)
    "activate_fonts",
    "deactivate_fonts",
    "import_fonts",
    "manage_curation",
    "take_snapshot",
    "apply_snapshot",
    "delete_snapshot",
    "trash_fonts",
    // L2 Dangerous (2)
    "empty_trash",
    "repair_registry",
];

/// Machine-readable descriptor for a unified Agent tool.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub tier: PermissionTier,
    pub input_schema: Value,
}

/// Return all 18 unified tool specifications with full JSON Schemas.
pub fn tool_registry() -> Vec<ToolSpec> {
    let query_props = json!({
        "scope": {
            "type": "string",
            "enum": ["all", "favorites", "recent_imports", "active", "session_active", "inactive", "system"],
            "description": "Browse scope filter."
        },
        "search": {
            "type": "string",
            "description": "Case-insensitive substring search across family, localized family, and PostScript name."
        },
        "format": {
            "type": "string",
            "enum": ["ttf", "otf", "ttc", "otc", "woff"],
            "description": "Font file container format."
        },
        "variable": {
            "type": ["boolean", "string", "integer"],
            "description": "Keep only variable fonts (lenient boolean)."
        },
        "contains_chars": {
            "type": "string",
            "description": "Keep only fonts covering every non-whitespace character in this string."
        },
        "script": {
            "type": "string",
            "description": "Case-insensitive script filter (e.g. Latin, Han, CJK, Cyrillic, Greek, Arabic)."
        },
        "opentype_feature": {
            "type": "string",
            "description": "Case-insensitive OpenType feature tag (e.g. liga, kern, tnum, smcp, ss01, vert)."
        },
        "license": {
            "type": "string",
            "enum": ["free", "free_commercial", "free_personal", "paid", "unknown"],
            "description": "License verdict filter ('free' matches both free_commercial and free_personal)."
        },
        "sort": {
            "type": "string",
            "enum": ["name_asc", "name_desc", "faces_desc", "recent_desc", "active_first"],
            "description": "Sort order."
        },
        "limit": {
            "type": ["integer", "string"],
            "minimum": 1,
            "maximum": 200,
            "default": 50,
            "description": "Page size (default 50, max 200; values >200 or 0 return invalid_limit)."
        },
        "offset": {
            "type": ["integer", "string"],
            "minimum": 0,
            "default": 0,
            "description": "Zero-based pagination offset."
        }
    });

    let mut list_faces_props = query_props.as_object().cloned().unwrap_or_default();
    list_faces_props.insert(
        "family".into(),
        json!({
            "type": "string",
            "description": "Filter faces belonging to a specific Family name."
        }),
    );

    vec![
        ToolSpec {
            name: "status".into(),
            description: "Return data root paths and live font family/face/trash counts (L0 read-only).".into(),
            tier: PermissionTier::L0ReadOnly,
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "list_families".into(),
            description: "List indexed font Families with filters, sorting, pagination (default 50, max 200), slim projection, and license coverage (L0 read-only).".into(),
            tier: PermissionTier::L0ReadOnly,
            input_schema: json!({
                "type": "object",
                "properties": query_props,
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "list_faces".into(),
            description: "List indexed font Faces with filters, sorting, pagination (default 50, max 200), slim projection, and license coverage (L0 read-only).".into(),
            tier: PermissionTier::L0ReadOnly,
            input_schema: json!({
                "type": "object",
                "properties": Value::Object(list_faces_props),
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "get_family_detail".into(),
            description: "Inspect a single Family's union character/CJK counts, duplicate conflicts, license evidence, curation, and faces. Slim by default; pass full: true for complete metadata (L0 read-only).".into(),
            tier: PermissionTier::L0ReadOnly,
            input_schema: json!({
                "type": "object",
                "required": ["family"],
                "properties": {
                    "family": { "type": "string", "description": "Target Family name (case-insensitive)." },
                    "full": { "type": ["boolean", "string", "integer"], "default": false, "description": "Expand full per-face metadata." }
                },
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "list_curation".into(),
            description: "List curation overview (favorites, ratings, tags, collections, notes). Slim by default; pass full: true to expand tags, collections, and notes (L0 read-only).".into(),
            tier: PermissionTier::L0ReadOnly,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "full": { "type": ["boolean", "string", "integer"], "default": false, "description": "Expand tags, collections, and notes." }
                },
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "list_snapshots".into(),
            description: "List stored exact-FaceId Snapshots and Safety snapshots. Slim by default; pass full: true to include every recorded FaceId (L0 read-only).".into(),
            tier: PermissionTier::L0ReadOnly,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "full": { "type": ["boolean", "string", "integer"], "default": false, "description": "Include exact FaceId entries." }
                },
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "list_audit_log".into(),
            description: "Query the immutable append-only audit log (newest first, paginated default 50, max 200) (L0 read-only).".into(),
            tier: PermissionTier::L0ReadOnly,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "limit": { "type": ["integer", "string"], "minimum": 1, "maximum": 200, "default": 50 },
                    "offset": { "type": ["integer", "string"], "minimum": 0, "default": 0 },
                    "action": { "type": "string", "description": "Filter by action name." },
                    "client_name": { "type": "string", "description": "Filter by caller client_name." },
                    "channel": { "type": "string", "enum": ["gui", "cli", "stdio_mcp", "http_api", "named_pipe"] },
                    "success": { "type": ["boolean", "string", "integer"], "description": "Filter by outcome success." }
                },
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "render_specimen".into(),
            description: "Render a headless PNG Specimen image for a Face by family name or direct font file path (L0 read-only).".into(),
            tier: PermissionTier::L0ReadOnly,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "family": { "type": "string", "description": "Target indexed Family name." },
                    "face_path": { "type": "string", "description": "Direct path to a font file (.ttf/.otf/.ttc/.otc/.woff)." },
                    "face_index": { "type": ["integer", "string"], "minimum": 0, "description": "Sub-face index inside a collection (default 0)." },
                    "text": { "type": "string", "description": "Preview text to render (defaults to script-appropriate pangram)." },
                    "size_px": { "type": ["number", "string"], "minimum": 8, "maximum": 256, "default": 36, "description": "Font size in pixels." },
                    "theme": { "type": "string", "enum": ["light", "dark", "oled"], "default": "light" },
                    "output_path": { "type": "string", "description": "Optional output PNG file path." },
                    "include_base64": { "type": ["boolean", "string", "integer"], "default": false, "description": "Embed base64-encoded PNG bytes in response." }
                },
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "activate_fonts".into(),
            description: "Activate one or more non-system Families or font file paths in place (persistent or session-only when GUI host is active). System fonts are always skipped (L1 reversible).".into(),
            tier: PermissionTier::L1Reversible,
            input_schema: json!({
                "type": "object",
                "required": ["targets"],
                "properties": {
                    "targets": { "type": "array", "items": { "type": "string" }, "minItems": 1, "description": "Family names or font file paths." },
                    "session": { "type": ["boolean", "string", "integer"], "default": false, "description": "Session-only activation (requires running GUI host)." }
                },
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "deactivate_fonts".into(),
            description: "Deactivate one or more non-system Families or font file paths without deleting files. Captures an automatic Safety snapshot before deactivating >=5 active faces. System fonts are always skipped (L1 reversible).".into(),
            tier: PermissionTier::L1Reversible,
            input_schema: json!({
                "type": "object",
                "required": ["targets"],
                "properties": {
                    "targets": { "type": "array", "items": { "type": "string" }, "minItems": 1, "description": "Family names or font file paths." }
                },
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "import_fonts".into(),
            description: "Import font files, recursive folders, or .zip archives into the active Library without auto-activating (L1 reversible).".into(),
            tier: PermissionTier::L1Reversible,
            input_schema: json!({
                "type": "object",
                "required": ["paths"],
                "properties": {
                    "paths": { "type": "array", "items": { "type": "string" }, "minItems": 1, "description": "Source file, folder, or .zip paths." }
                },
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "manage_curation".into(),
            description: "Unified curation mutation: favorites, 0-5 ratings, notes, manual license overrides, tags (create/delete/attach/detach), and collections (create/rename/delete/add/remove/switch/merge) (L1 reversible).".into(),
            tier: PermissionTier::L1Reversible,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "family": { "type": "string", "description": "Target Family name." },
                    "favorite": { "type": ["boolean", "string", "integer"], "description": "Set favorite flag." },
                    "rating": { "type": ["integer", "string"], "minimum": 0, "maximum": 5, "description": "Set star rating 1..=5 or 0 to clear." },
                    "note": { "type": "string", "description": "Set family note (empty string clears)." },
                    "license_override": { "type": "string", "enum": ["free_commercial", "free_personal", "paid", "unknown"], "description": "Set manual License verdict override for family." },
                    "license_override_reason": { "type": "string", "description": "Optional reason for manual license override." },
                    "clear_license_override": { "type": ["boolean", "string", "integer"], "default": false, "description": "Clear manual license override for family." },
                    "create_tag": { "type": "string", "description": "Create a new semantic Tag." },
                    "color": { "type": "string", "enum": ["blue", "green", "amber", "red", "purple", "gray"], "default": "blue", "description": "Semantic Tag color key for create_tag." },
                    "delete_tag": { "type": "string", "description": "Delete an existing Tag by name." },
                    "add_tags": { "type": "array", "items": { "type": "string" }, "description": "Attach existing Tags to family." },
                    "remove_tags": { "type": "array", "items": { "type": "string" }, "description": "Detach Tags from family." },
                    "create_collection": { "type": "string", "description": "Create a new Collection." },
                    "description": { "type": "string", "description": "Optional description for create_collection." },
                    "rename_collection": {
                        "oneOf": [
                            { "type": "string" },
                            {
                                "type": "object",
                                "required": ["name", "new_name"],
                                "properties": {
                                    "name": { "type": "string" },
                                    "new_name": { "type": "string" }
                                }
                            }
                        ],
                        "description": "Collection to rename (pass string + new_name, or {name, new_name})."
                    },
                    "new_name": { "type": "string", "description": "New name when rename_collection is a string." },
                    "delete_collection": { "type": "string", "description": "Delete a Collection by name." },
                    "add_collections": { "type": "array", "items": { "type": "string" }, "description": "Add family to Collections." },
                    "remove_collections": { "type": "array", "items": { "type": "string" }, "description": "Remove family from Collections." },
                    "switch_collection": { "type": "string", "description": "Switch active fonts to match this Collection (auto Safety snapshot)." },
                    "merge_collection": { "type": "string", "description": "Merge this Collection's fonts into currently active fonts." }
                },
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "take_snapshot".into(),
            description: "Capture an exact-FaceId Snapshot of currently active non-system faces, or of specific families (L1 reversible; overwriting an existing snapshot requires L2 + strict boolean confirm: true).".into(),
            tier: PermissionTier::L1Reversible,
            input_schema: json!({
                "type": "object",
                "required": ["name"],
                "properties": {
                    "name": { "type": "string", "description": "Snapshot name (overwriting an existing snapshot requires L2 + confirm: true)." },
                    "families": { "type": "array", "items": { "type": "string" }, "description": "Optional Family names for a partial snapshot." },
                    "description": { "type": "string", "description": "Optional human-readable description." },
                    "confirm": { "type": "boolean", "description": "Strict JSON boolean true required when overwriting an existing snapshot (L2)." }
                },
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "apply_snapshot".into(),
            description: "Apply a saved exact-FaceId Snapshot in switch (auto Safety snapshot) or merge mode (L1 reversible; switch deactivating >=5 active faces requires L2 + strict boolean confirm: true).".into(),
            tier: PermissionTier::L1Reversible,
            input_schema: json!({
                "type": "object",
                "required": ["name"],
                "properties": {
                    "name": { "type": "string", "description": "Snapshot name." },
                    "mode": { "type": "string", "enum": ["switch", "merge"], "default": "switch", "description": "Apply mode: switch or merge." },
                    "confirm": { "type": "boolean", "description": "Strict JSON boolean true required when switch mode deactivates >=5 active faces (L2)." }
                },
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "delete_snapshot".into(),
            description: "Delete a saved Snapshot by name (L1 reversible).".into(),
            tier: PermissionTier::L1Reversible,
            input_schema: json!({
                "type": "object",
                "required": ["name"],
                "properties": {
                    "name": { "type": "string", "description": "Snapshot name to delete." }
                },
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "trash_fonts".into(),
            description: "Manage the application's independent Trash: list items, move non-system targets into Trash (deactivating first), or restore items by ID (L1 reversible).".into(),
            tier: PermissionTier::L1Reversible,
            input_schema: json!({
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["move", "restore", "list"], "description": "Trash operation: move, restore, or list." },
                    "targets": { "type": "array", "items": { "type": "string" }, "description": "Family names or file paths (required for action='move')." },
                    "ids": { "type": "array", "items": { "type": "string" }, "description": "Trash item IDs (required for action='restore')." }
                },
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "empty_trash".into(),
            description: "Permanently delete all files from the application's Trash. Requires L2 permission AND strict JSON boolean confirm: true (L2 dangerous).".into(),
            tier: PermissionTier::L2Dangerous,
            input_schema: json!({
                "type": "object",
                "required": ["confirm"],
                "properties": {
                    "confirm": { "type": "boolean", "const": true, "description": "Strict JSON boolean true required to confirm permanent deletion." }
                },
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "repair_registry".into(),
            description: "Inspect (dry_run: true, L0 read-only) or back up and repair (dry_run: false, L2 dangerous requiring strict JSON boolean confirm: true) HKCU font registry anomalies.".into(),
            tier: PermissionTier::L2Dangerous,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "dry_run": { "type": ["boolean", "string", "integer"], "default": true, "description": "When true (default), inspects without modifying registry (L0). When false, applies repairs (L2 + confirm: true)." },
                    "confirm": { "type": "boolean", "const": true, "description": "Strict JSON boolean true required when dry_run is false." }
                },
                "additionalProperties": false
            }),
        },
    ]
}

/// Dispatch any of the 18 unified tools across CLI, stdio MCP, HTTP REST, and Streamable HTTP MCP.
///
/// - When `local_service` is `None` (headless CLI / stdio MCP), mutations route through
///   [`execute_or_forward_at`] so a running GUI or `wfm serve` host executes the write and
///   refreshes immediately.
/// - When `local_service` is `Some(svc)` (hosted inside GUI / `wfm serve`), operations execute
///   directly on `svc`.
pub fn dispatch_tool(
    data_root: &DataRoot,
    local_service: Option<&Arc<FontService>>,
    caller: &CallerContext,
    tool_name: &str,
    args: Value,
) -> Result<Value, ServiceError> {
    dispatch_tool_with_on_change(data_root, local_service, caller, tool_name, args, None)
}

/// Like [`dispatch_tool`], invoking `on_change` immediately after any mutating tool executes
/// directly against `local_service`.
pub fn dispatch_tool_with_on_change(
    data_root: &DataRoot,
    local_service: Option<&Arc<FontService>>,
    caller: &CallerContext,
    tool_name: &str,
    args: Value,
    on_change: Option<&(dyn Fn() + Send + Sync)>,
) -> Result<Value, ServiceError> {
    let empty = Map::new();
    let obj = as_args_object(&args, &empty)?;

    match tool_name {
        // -------------------------------------------------------------------
        // L0 Read-Only (8)
        // -------------------------------------------------------------------
        "status" => with_read_service(data_root, local_service, |svc| to_json(svc.status()?)),
        "list_families" => {
            let page = parse_page_params(obj)?;
            let filter = parse_query_args(obj)?.into_family_filter()?;
            with_read_service(data_root, local_service, |svc| {
                to_json(svc.list_families(&filter, page)?)
            })
        }
        "list_faces" => {
            let page = parse_page_params(obj)?;
            let family = opt_string(obj, "family")?;
            let filter = parse_query_args(obj)?.into_face_filter(family)?;
            with_read_service(data_root, local_service, |svc| {
                to_json(svc.list_faces(&filter, page)?)
            })
        }
        "get_family_detail" => {
            let family = req_string(obj, "family")?;
            let full = opt_lenient_bool(obj, "full")?.unwrap_or(false);
            with_read_service(data_root, local_service, |svc| {
                to_json(svc.get_family_detail(&family, full)?)
            })
        }
        "list_curation" => {
            let full = opt_lenient_bool(obj, "full")?.unwrap_or(false);
            with_read_service(data_root, local_service, |svc| {
                to_json(svc.list_curation(full)?)
            })
        }
        "list_snapshots" => {
            let full = opt_lenient_bool(obj, "full")?.unwrap_or(false);
            with_read_service(data_root, local_service, |svc| {
                to_json(svc.list_snapshots(full)?)
            })
        }
        "list_audit_log" => {
            let page = parse_page_params(obj)?;
            let action = opt_string(obj, "action")?;
            let client_name = match opt_string(obj, "client_name")? {
                Some(c) => Some(c),
                None => opt_string(obj, "client")?,
            };
            let channel = opt_string(obj, "channel")?;
            if let Some(ref ch) = channel {
                validate_channel_name(ch)?;
            }
            let success = opt_lenient_bool(obj, "success")?;
            let filter = AuditFilter {
                action,
                client_name,
                channel,
                success,
            };
            with_read_service(data_root, local_service, |svc| {
                to_json(svc.list_audit_log(&filter, page)?)
            })
        }
        "render_specimen" => {
            let family = opt_string(obj, "family")?;
            let face_path = opt_string(obj, "face_path")?.map(PathBuf::from);
            let face_index = opt_lenient_u32(obj, "face_index")?;
            let text = opt_string(obj, "text")?;
            let size_px = match opt_lenient_f32(obj, "size_px")? {
                Some(v) => v,
                None => opt_lenient_f32(obj, "size")?.unwrap_or(DEFAULT_SPECIMEN_SIZE_PX),
            };
            let theme = opt_string(obj, "theme")?.unwrap_or_else(|| DEFAULT_SPECIMEN_THEME.into());
            let raw_output_path = match opt_string(obj, "output_path")? {
                Some(p) => Some(PathBuf::from(p)),
                None => opt_string(obj, "output")?.map(PathBuf::from),
            };
            let output_path = if let Some(path) = raw_output_path {
                if matches!(
                    caller.channel,
                    crate::policy::CallerChannel::HttpApi
                        | crate::policy::CallerChannel::StdioMcp
                        | crate::policy::CallerChannel::NamedPipe
                ) {
                    let previews_dir = data_root.root().join("previews");
                    let resolved = if path.is_absolute() {
                        path
                    } else {
                        previews_dir.join(&path)
                    };
                    if !font_core::activator::is_path_under_dir(&resolved, &previews_dir) {
                        return Err(ServiceError::InvalidArgument(
                            "render_specimen output_path must stay inside <data_root>/previews for Agent channels"
                                .into(),
                        ));
                    }
                    Some(resolved)
                } else {
                    Some(path)
                }
            } else {
                None
            };
            let include_base64 = opt_lenient_bool(obj, "include_base64")?.unwrap_or(false);
            let req = RenderSpecimenRequest {
                family,
                face_path,
                face_index,
                text,
                size_px,
                theme,
                output_path,
                include_base64,
            };
            with_read_service(data_root, local_service, |svc| {
                to_json(svc.render_specimen(&req)?)
            })
        }

        // -------------------------------------------------------------------
        // L1 Reversible Write (8)
        // -------------------------------------------------------------------
        "activate_fonts" => {
            let targets = req_string_vec(obj, "targets")?;
            let session = opt_lenient_bool(obj, "session")?.unwrap_or(false);
            let mode = if session {
                ActivationMode::Session
            } else {
                ActivationMode::Persistent
            };
            run_mutation(
                data_root,
                local_service,
                caller,
                IpcAction::ActivateFonts { targets, mode },
                on_change,
            )
        }
        "deactivate_fonts" => {
            let targets = req_string_vec(obj, "targets")?;
            run_mutation(
                data_root,
                local_service,
                caller,
                IpcAction::DeactivateFonts { targets },
                on_change,
            )
        }
        "import_fonts" => {
            let paths = req_string_vec(obj, "paths")?
                .into_iter()
                .map(PathBuf::from)
                .collect();
            run_mutation(
                data_root,
                local_service,
                caller,
                IpcAction::ImportFonts { paths },
                on_change,
            )
        }
        "manage_curation" => {
            dispatch_manage_curation(data_root, local_service, caller, obj, on_change)
        }
        "take_snapshot" => {
            let name = req_string(obj, "name")?;
            let families = opt_string_vec(obj, "families")?;
            let description = opt_string(obj, "description")?;
            let effective_caller = attach_confirm_arg(caller, obj);
            run_mutation(
                data_root,
                local_service,
                &effective_caller,
                IpcAction::TakeSnapshot {
                    name,
                    families,
                    description,
                },
                on_change,
            )
        }
        "apply_snapshot" => {
            let name = req_string(obj, "name")?;
            let mode_raw = opt_string(obj, "mode")?.unwrap_or_else(|| "switch".into());
            let mode = SnapshotApplyMode::parse(&mode_raw).ok_or_else(|| {
                ServiceError::InvalidArgument(format!(
                    "invalid apply_snapshot mode '{mode_raw}': expected one of switch, merge"
                ))
            })?;
            let effective_caller = attach_confirm_arg(caller, obj);
            run_mutation(
                data_root,
                local_service,
                &effective_caller,
                IpcAction::ApplySnapshot { name, mode },
                on_change,
            )
        }
        "delete_snapshot" => {
            let name = req_string(obj, "name")?;
            run_mutation(
                data_root,
                local_service,
                caller,
                IpcAction::DeleteSnapshot { name },
                on_change,
            )
        }
        "trash_fonts" => {
            let action = req_string(obj, "action")?;
            match action.trim().to_ascii_lowercase().as_str() {
                "list" => with_read_service(data_root, local_service, |svc| {
                    let items = svc.list_trash()?;
                    Ok(json!({
                        "action": "list",
                        "total": items.len(),
                        "items": items,
                    }))
                }),
                "move" => {
                    let targets = req_string_vec(obj, "targets")?;
                    run_mutation(
                        data_root,
                        local_service,
                        caller,
                        IpcAction::MoveToTrash { targets },
                        on_change,
                    )
                }
                "restore" => {
                    let ids = req_string_vec(obj, "ids")?;
                    run_mutation(
                        data_root,
                        local_service,
                        caller,
                        IpcAction::RestoreFromTrash { ids },
                        on_change,
                    )
                }
                other => Err(ServiceError::InvalidArgument(format!(
                    "invalid trash_fonts action '{other}': expected one of move, restore, list"
                ))),
            }
        }

        // -------------------------------------------------------------------
        // L2 Dangerous (2)
        // -------------------------------------------------------------------
        "empty_trash" => {
            let effective_caller = attach_confirm_arg(caller, obj);
            run_mutation(
                data_root,
                local_service,
                &effective_caller,
                IpcAction::EmptyTrash,
                on_change,
            )
        }
        "repair_registry" => {
            let dry_run = opt_lenient_bool(obj, "dry_run")?.unwrap_or(true);
            if dry_run {
                with_read_service(data_root, local_service, |svc| {
                    to_json(svc.repair_registry(true)?)
                })
            } else {
                let effective_caller = attach_confirm_arg(caller, obj);
                run_mutation(
                    data_root,
                    local_service,
                    &effective_caller,
                    IpcAction::RepairRegistry { dry_run: false },
                    on_change,
                )
            }
        }

        other => Err(ServiceError::UnknownTool(format!(
            "unknown tool '{other}'; valid tools ({}): {}",
            TOOL_NAMES.len(),
            TOOL_NAMES.join(", ")
        ))),
    }
}

fn dispatch_manage_curation(
    data_root: &DataRoot,
    local_service: Option<&Arc<FontService>>,
    caller: &CallerContext,
    obj: &Map<String, Value>,
    on_change: Option<&(dyn Fn() + Send + Sync)>,
) -> Result<Value, ServiceError> {
    let family = opt_string(obj, "family")?;
    let favorite = opt_lenient_bool(obj, "favorite")?;
    let rating = opt_lenient_u8(obj, "rating")?;
    let note = opt_string(obj, "note")?;

    let license_override_raw = opt_string(obj, "license_override")?;
    let license_override_reason = opt_string(obj, "license_override_reason")?;
    let clear_license_override = opt_lenient_bool(obj, "clear_license_override")?.unwrap_or(false);

    if clear_license_override && license_override_raw.is_some() {
        return Err(ServiceError::InvalidArgument(
            "cannot specify both 'license_override' and 'clear_license_override: true'".into(),
        ));
    }
    let parsed_license_verdict = match license_override_raw.as_deref() {
        Some(raw) => Some(parse_license_verdict_strict(raw)?),
        None => None,
    };
    let wants_license_mutation = clear_license_override || parsed_license_verdict.is_some();
    if wants_license_mutation && family.as_deref().map(str::trim).is_none_or(str::is_empty) {
        return Err(ServiceError::InvalidArgument(
            "'family' is required when setting or clearing 'license_override'".into(),
        ));
    }

    let create_tag = opt_string(obj, "create_tag")?;
    let color = opt_string(obj, "color")?;
    let mut create_tags = Vec::new();
    if let Some(tag_name) = create_tag {
        let color_key = match color {
            Some(raw) => parse_tag_color_key(&raw)?,
            None => TagColorKey::Blue,
        };
        create_tags.push((tag_name, color_key));
    } else if let Some(raw_color) = color {
        // Still validate if caller passed color without create_tag so bad color keys fail early.
        let _ = parse_tag_color_key(&raw_color)?;
    }

    let delete_tag = opt_string(obj, "delete_tag")?;
    let add_tags = opt_string_vec(obj, "add_tags")?.unwrap_or_default();
    let remove_tags = opt_string_vec(obj, "remove_tags")?.unwrap_or_default();

    let create_collection = opt_string(obj, "create_collection")?;
    let description = opt_string(obj, "description")?;
    let rename_collection = parse_rename_collection(obj)?;
    let delete_collection = opt_string(obj, "delete_collection")?;
    let add_collections = opt_string_vec(obj, "add_collections")?.unwrap_or_default();
    let remove_collections = opt_string_vec(obj, "remove_collections")?.unwrap_or_default();
    let switch_collection = opt_string(obj, "switch_collection")?;
    let merge_collection = opt_string(obj, "merge_collection")?;

    let has_curation_set = !create_tags.is_empty()
        || (create_collection.is_some() && description.is_none())
        || favorite.is_some()
        || rating.is_some()
        || note.is_some()
        || !add_tags.is_empty()
        || !remove_tags.is_empty()
        || !add_collections.is_empty()
        || !remove_collections.is_empty();

    let has_any = has_curation_set
        || (create_collection.is_some() && description.is_some())
        || delete_tag.is_some()
        || rename_collection.is_some()
        || delete_collection.is_some()
        || wants_license_mutation
        || switch_collection.is_some()
        || merge_collection.is_some();

    if !has_any {
        return Err(ServiceError::InvalidArgument(
            "manage_curation requires at least one mutation field (favorite, rating, note, license_override, clear_license_override, create_tag, delete_tag, add_tags, remove_tags, create_collection, rename_collection, delete_collection, add_collections, remove_collections, switch_collection, or merge_collection)".into(),
        ));
    }

    let mut out = Map::new();

    // If create_collection carries a description, create it first so subsequent add_collections can attach to it.
    let mut create_collections_for_set = Vec::new();
    if let Some(col_name) = create_collection {
        if description.is_some() {
            let created = run_mutation(
                data_root,
                local_service,
                caller,
                IpcAction::CreateCollection {
                    name: col_name,
                    description,
                },
                on_change,
            )?;
            out.insert("created_collection".into(), created);
        } else {
            create_collections_for_set.push(col_name);
        }
    }

    if has_curation_set {
        let req = CurationSetRequest {
            family: family.clone(),
            favorite,
            rating,
            note,
            create_tags,
            add_tags,
            remove_tags,
            create_collections: create_collections_for_set,
            add_collections,
            remove_collections,
        };
        let res = run_mutation(
            data_root,
            local_service,
            caller,
            IpcAction::SetCuration { request: req },
            on_change,
        )?;
        if let Value::Object(map) = res {
            for (k, v) in map {
                out.insert(k, v);
            }
        }
    }

    if let Some(tag_name) = delete_tag {
        let deleted = run_mutation(
            data_root,
            local_service,
            caller,
            IpcAction::DeleteTag { name: tag_name },
            on_change,
        )?;
        out.insert("deleted_tag".into(), deleted);
    }

    if let Some((name, new_name)) = rename_collection {
        let renamed = run_mutation(
            data_root,
            local_service,
            caller,
            IpcAction::RenameCollection { name, new_name },
            on_change,
        )?;
        out.insert("renamed_collection".into(), renamed);
    }

    if let Some(col_name) = delete_collection {
        let deleted = run_mutation(
            data_root,
            local_service,
            caller,
            IpcAction::DeleteCollection { name: col_name },
            on_change,
        )?;
        out.insert("deleted_collection".into(), deleted);
    }

    if wants_license_mutation {
        let fam = family.expect("validated non-empty family for license override");
        let verdict = if clear_license_override {
            None
        } else {
            parsed_license_verdict
        };
        let lic = run_mutation(
            data_root,
            local_service,
            caller,
            IpcAction::SetLicenseOverride {
                family: fam,
                verdict,
                reason: license_override_reason,
            },
            on_change,
        )?;
        out.insert("license".into(), lic);
    }

    if let Some(col_name) = switch_collection {
        let applied = run_mutation(
            data_root,
            local_service,
            caller,
            IpcAction::SwitchCollection { name: col_name },
            on_change,
        )?;
        out.insert("collection_apply".into(), applied);
    }

    if let Some(col_name) = merge_collection {
        let applied = run_mutation(
            data_root,
            local_service,
            caller,
            IpcAction::MergeCollection { name: col_name },
            on_change,
        )?;
        out.insert("collection_apply".into(), applied);
    }

    Ok(Value::Object(out))
}

fn parse_rename_collection(
    obj: &Map<String, Value>,
) -> Result<Option<(String, String)>, ServiceError> {
    match obj.get("rename_collection") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(name)) => {
            if name.trim().is_empty() {
                return Err(ServiceError::InvalidArgument(
                    "field 'rename_collection' must not be empty".into(),
                ));
            }
            let new_name = match opt_string(obj, "new_name")? {
                Some(n) if !n.trim().is_empty() => n,
                _ => match opt_string(obj, "rename_collection_to")? {
                    Some(n) if !n.trim().is_empty() => n,
                    _ => {
                        return Err(ServiceError::InvalidArgument(
                            "'new_name' is required when 'rename_collection' is a string".into(),
                        ));
                    }
                },
            };
            Ok(Some((name.clone(), new_name)))
        }
        Some(Value::Object(inner)) => {
            let name = match opt_string(inner, "name")? {
                Some(n) if !n.trim().is_empty() => n,
                _ => opt_string(inner, "from")?
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| {
                        ServiceError::InvalidArgument(
                            "'rename_collection.name' must be a non-empty string".into(),
                        )
                    })?,
            };
            let new_name = match opt_string(inner, "new_name")? {
                Some(n) if !n.trim().is_empty() => n,
                _ => opt_string(inner, "to")?
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| {
                        ServiceError::InvalidArgument(
                            "'rename_collection.new_name' must be a non-empty string".into(),
                        )
                    })?,
            };
            Ok(Some((name, new_name)))
        }
        Some(other) => Err(ServiceError::InvalidArgument(format!(
            "field 'rename_collection' must be a string (with 'new_name') or object {{name, new_name}}, got {other}"
        ))),
    }
}

fn parse_query_args(obj: &Map<String, Value>) -> Result<QueryArgs, ServiceError> {
    let variable = match opt_lenient_bool(obj, "variable")? {
        Some(v) => v,
        None => opt_lenient_bool(obj, "variable_only")?.unwrap_or(false),
    };
    Ok(QueryArgs {
        scope: opt_string(obj, "scope")?,
        search: opt_string(obj, "search")?,
        format: opt_string(obj, "format")?,
        variable,
        contains_chars: opt_string(obj, "contains_chars")?,
        script: opt_string(obj, "script")?,
        opentype_feature: opt_string(obj, "opentype_feature")?,
        license: opt_string(obj, "license")?,
        sort: opt_string(obj, "sort")?,
    })
}

fn validate_channel_name(channel: &str) -> Result<(), ServiceError> {
    match channel.trim().to_ascii_lowercase().as_str() {
        "gui" | "cli" | "stdio_mcp" | "http_api" | "named_pipe" => Ok(()),
        other => Err(ServiceError::InvalidArgument(format!(
            "invalid audit channel '{other}': expected one of gui, cli, stdio_mcp, http_api, named_pipe"
        ))),
    }
}

fn attach_confirm_arg(caller: &CallerContext, obj: &Map<String, Value>) -> CallerContext {
    let mut out = caller.clone();
    if let Some(raw_confirm) = obj.get("confirm") {
        out = out.with_confirm_raw(raw_confirm.clone());
    }
    out
}

fn with_read_service<T>(
    data_root: &DataRoot,
    local_service: Option<&Arc<FontService>>,
    f: impl FnOnce(&FontService) -> Result<T, ServiceError>,
) -> Result<T, ServiceError> {
    if let Some(svc) = local_service {
        return f(svc);
    }
    let svc = FontService::open_with_activator(
        data_root.clone(),
        None,
        Arc::new(WinFontsActivator::new()),
    )?;
    f(&svc)
}

fn run_mutation(
    data_root: &DataRoot,
    local_service: Option<&Arc<FontService>>,
    caller: &CallerContext,
    action: IpcAction,
    on_change: Option<&(dyn Fn() + Send + Sync)>,
) -> Result<Value, ServiceError> {
    if let Some(svc) = local_service {
        let was_mutating = action.is_mutating();
        let res = svc.execute_ipc_action(caller, action)?;
        if was_mutating && let Some(cb) = on_change {
            cb();
        }
        return Ok(res);
    }
    execute_or_forward_at(data_root, caller, action)
}

fn to_json<T: Serialize>(value: T) -> Result<Value, ServiceError> {
    serde_json::to_value(value)
        .map_err(|e| ServiceError::Ipc(format!("serialize tool result: {e}")))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::{TOOL_NAMES, tool_registry};
    use crate::policy::PermissionTier;

    #[test]
    fn registry_contains_all_18_unique_tools_with_valid_schemas() {
        let specs = tool_registry();
        assert_eq!(specs.len(), 18);
        assert_eq!(TOOL_NAMES.len(), 18);

        let mut seen = HashSet::new();
        let mut l0 = 0;
        let mut l1 = 0;
        let mut l2 = 0;
        for (spec, expected_name) in specs.iter().zip(TOOL_NAMES.iter()) {
            assert_eq!(spec.name, *expected_name);
            assert!(seen.insert(spec.name.clone()));
            assert!(!spec.description.trim().is_empty());
            assert_eq!(spec.input_schema["type"], "object");
            match spec.tier {
                PermissionTier::L0ReadOnly => l0 += 1,
                PermissionTier::L1Reversible => l1 += 1,
                PermissionTier::L2Dangerous => l2 += 1,
            }
        }
        assert_eq!((l0, l1, l2), (8, 8, 2));
    }

    #[test]
    fn system_font_path_blocks_parent_dir_traversal() {
        let sys_dir = std::path::Path::new(r"C:\Windows\Fonts");
        let sneaky = std::path::Path::new(r"C:\Windows\System32\..\Fonts\arial.ttf");
        assert!(font_core::activator::is_system_font_path_with(
            sneaky,
            Some(sys_dir)
        ));
    }

    #[test]
    fn render_specimen_blocks_external_output_path_on_agent_channels() {
        let dir = tempfile::tempdir().unwrap();
        let data_root = font_core::paths::DataRoot::new(dir.path().to_path_buf(), false);
        let caller = crate::policy::CallerContext {
            channel: crate::policy::CallerChannel::HttpApi,
            client_name: Some("test-agent".into()),
            confirm_raw: None,
        };
        let outside = dir.path().join("config.json");
        let err = super::dispatch_tool(
            &data_root,
            None,
            &caller,
            "render_specimen",
            serde_json::json!({
                "family": "Anything",
                "output_path": outside.to_string_lossy(),
            }),
        )
        .unwrap_err();
        assert_eq!(err.code(), "invalid_argument");
    }

    #[test]
    fn named_pipe_forged_gui_caller_cannot_bypass_l2_gate() {
        let dir = tempfile::tempdir().unwrap();
        let data_root = font_core::paths::DataRoot::new(dir.path().to_path_buf(), false);
        let svc = std::sync::Arc::new(
            crate::FontService::open_with_activator(
                data_root.clone(),
                None,
                std::sync::Arc::new(font_core::activator::InMemoryFontActivator::new()),
            )
            .unwrap(),
        );
        let server = svc.start_ipc_server(|| {}).unwrap();
        let req = crate::ipc::IpcRequest::new(
            crate::policy::CallerContext::gui(),
            crate::IpcAction::EmptyTrash,
        );
        let res = crate::IpcClient::send(&data_root, &req)
            .unwrap()
            .expect("IPC server must respond");
        server.shutdown();
        assert!(!res.ok);
        assert_eq!(res.error_code.as_deref(), Some("permission_denied"));
    }

    #[test]
    fn snapshot_overwrite_escalates_to_l2_and_requires_strict_confirm() {
        let dir = tempfile::tempdir().unwrap();
        let data_root = font_core::paths::DataRoot::new(dir.path().to_path_buf(), false);
        let svc = std::sync::Arc::new(
            crate::FontService::open_with_activator(
                data_root.clone(),
                None,
                std::sync::Arc::new(font_core::activator::InMemoryFontActivator::new()),
            )
            .unwrap(),
        );
        let cli_caller = crate::policy::CallerContext {
            channel: crate::policy::CallerChannel::Cli,
            client_name: Some("agent".into()),
            confirm_raw: None,
        };
        // First capture succeeds at L1.
        svc.take_snapshot_for_caller(&cli_caller, "release-set", None, None)
            .unwrap();
        // Overwriting existing snapshot without L2 enabled fails.
        let err = svc
            .take_snapshot_for_caller(&cli_caller, "release-set", None, None)
            .unwrap_err();
        assert_eq!(err.code(), "permission_denied");

        // Enable L2 in config; still requires strict boolean confirm: true.
        let mut policy = svc.effective_agent_policy().unwrap();
        policy.allow_l2 = true;
        svc.set_agent_policy(policy).unwrap();

        let err_confirm = svc
            .take_snapshot_for_caller(&cli_caller, "release-set", None, None)
            .unwrap_err();
        assert_eq!(err_confirm.code(), "confirm_required");

        let confirmed_caller = crate::policy::CallerContext {
            channel: crate::policy::CallerChannel::Cli,
            client_name: Some("agent".into()),
            confirm_raw: Some(serde_json::Value::Bool(true)),
        };
        let res = svc
            .take_snapshot_for_caller(&confirmed_caller, "release-set", None, None)
            .unwrap();
        assert!(res.overwritten);
    }

    #[test]
    fn snapshot_switch_deactivating_five_or_more_faces_escalates_to_l2() {
        let dir = tempfile::tempdir().unwrap();
        let data_root = font_core::paths::DataRoot::new(dir.path().to_path_buf(), false);
        let lib_dir = data_root.library_dir();
        std::fs::create_dir_all(&lib_dir).unwrap();
        let font_bytes = font_core::test_fixtures::build_ttf(
            &font_core::test_fixtures::TestFontSpec::regular("BulkFamily"),
        );
        let mut paths = Vec::new();
        for idx in 0..5 {
            let p = lib_dir.join(format!("bulk_{idx}.ttf"));
            std::fs::write(&p, &font_bytes).unwrap();
            paths.push(p.to_string_lossy().to_string());
        }
        let svc = std::sync::Arc::new(
            crate::FontService::open_with_activator(
                data_root.clone(),
                Some(vec![font_core::scanner::ScanSourceDir {
                    path: lib_dir,
                    source: font_core::model::Source::Library,
                }]),
                std::sync::Arc::new(font_core::activator::InMemoryFontActivator::new()),
            )
            .unwrap(),
        );
        svc.scan().unwrap();

        let cli_caller = crate::policy::CallerContext {
            channel: crate::policy::CallerChannel::Cli,
            client_name: Some("agent".into()),
            confirm_raw: None,
        };
        // Capture empty snapshot while 0 faces are active.
        svc.take_snapshot_for_caller(&cli_caller, "empty-state", None, None)
            .unwrap();
        // Activate all 5 faces.
        svc.activate_fonts(&paths, font_core::activator::ActivationMode::Persistent)
            .unwrap();

        // Switching to empty-state deactivates 5 faces -> escalates to L2 (denied by default).
        let err = svc
            .apply_snapshot_for_caller(
                &cli_caller,
                "empty-state",
                font_core::snapshot::SnapshotApplyMode::Switch,
            )
            .unwrap_err();
        assert_eq!(err.code(), "permission_denied");

        let mut policy = svc.effective_agent_policy().unwrap();
        policy.allow_l2 = true;
        svc.set_agent_policy(policy).unwrap();

        let err_confirm = svc
            .apply_snapshot_for_caller(
                &cli_caller,
                "empty-state",
                font_core::snapshot::SnapshotApplyMode::Switch,
            )
            .unwrap_err();
        assert_eq!(err_confirm.code(), "confirm_required");

        let confirmed = crate::policy::CallerContext {
            channel: crate::policy::CallerChannel::Cli,
            client_name: Some("agent".into()),
            confirm_raw: Some(serde_json::Value::Bool(true)),
        };
        let applied = svc
            .apply_snapshot_for_caller(
                &confirmed,
                "empty-state",
                font_core::snapshot::SnapshotApplyMode::Switch,
            )
            .unwrap();
        assert_eq!(applied.deactivated.len(), 5);
    }
}
