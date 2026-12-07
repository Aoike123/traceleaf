//! Video Studio's worker tool catalog and resource lease keys.

use os_studio_sdk::{StudioSessionCtx, ToolDef};
use serde_json::{Value, json};

use crate::protocol::{METHOD_STUDIO_CALL_TOOL, WorkerSessionCtx, WorkerToolCall};

/// Tool names in the worker's disclosure order.
pub const TOOL_NAMES: [&str; 16] = [
    "vw_drivers_list",
    "vw_workspace_scan",
    "vw_list_dir",
    "vw_canvas_read",
    "vw_legacy_scan",
    "vw_export_status",
    "vw_node_read",
    "vw_node_write",
    "vw_composition_write",
    "vw_voice_update",
    "vw_file_ops",
    "vw_export_render",
    "vw_export_cancel",
    "vw_scan_legacy_library",
    "vw_import_legacy_item",
    "vw_probe_qa_metrics",
];

pub const WRITE_TOOLS: [&str; 7] = [
    "vw_node_write",
    "vw_composition_write",
    "vw_voice_update",
    "vw_file_ops",
    "vw_export_render",
    "vw_export_cancel",
    "vw_import_legacy_item",
];
pub const RENDER_TOOLS: [&str; 1] = ["vw_export_render"];

pub fn tool_method(tool: &str) -> Option<&'static str> {
    is_known_tool(tool).then_some(METHOD_STUDIO_CALL_TOOL)
}

fn definition(name: &str, description: &str, properties: Value, required: &[&str]) -> ToolDef {
    let mut schema =
        json!({"type": "object", "properties": properties, "additionalProperties": false});
    if !required.is_empty() {
        schema["required"] = json!(required);
    }
    ToolDef {
        name: name.into(),
        description: description.into(),
        parameters_schema: schema,
        is_write: is_write_tool(name),
        is_concurrency_safe: !is_write_tool(name),
    }
}

pub fn tool_defs() -> Vec<ToolDef> {
    let string = json!({"type": "string"});
    let boolean = json!({"type": "boolean"});
    let number = json!({"type": "number"});
    let line = json!({"type": "integer", "minimum": 1});
    let text_patch = json!({"type": "array", "items": {
        "type": "object", "properties": {"oldText": string, "newText": string},
        "required": ["oldText", "newText"], "additionalProperties": false
    }});
    vec![
        definition(
            "vw_drivers_list",
            "List built-in media protocol drivers.",
            json!({}),
            &[],
        ),
        definition(
            "vw_workspace_scan",
            "Scan workspace files and their state hash.",
            json!({}),
            &[],
        ),
        definition(
            "vw_list_dir",
            "List workspace files and directories without the 40-file sample cap.",
            json!({
                "path": string,
                "recursive": boolean,
                "max_entries": {"type": "integer", "minimum": 1, "maximum": 50000}
            }),
            &[],
        ),
        definition(
            "vw_canvas_read",
            "Read the workspace canvas.json.",
            json!({}),
            &[],
        ),
        definition(
            "vw_legacy_scan",
            "Scan legacy Video Workbench assets and methods.",
            json!({"home_dir": string}),
            &[],
        ),
        definition(
            "vw_export_status",
            "Inspect the render queue or a single job.",
            json!({"job_id": string}),
            &[],
        ),
        definition(
            "vw_node_read",
            "Read a project file with its hash, mtime and node type.",
            json!({"path": string, "start": line, "end": line}),
            &["path"],
        ),
        definition(
            "vw_node_write",
            "Create or update a project file with text or a patch.",
            json!({
                "path": string, "text": string, "expected_hash": string, "revision": string,
                "base_mtime": {"type": "number"}, "create_if_missing": {"type": "boolean"},
                "patch": text_patch
            }),
            &["path"],
        ),
        definition(
            "vw_composition_write",
            "Validate and atomically write a .composition.json timeline document.",
            json!({
                "path": string,
                "text": string,
                "composition": {"type": "object"},
                "expected_hash": string,
                "revision": string,
                "base_mtime": {"type": "number"},
                "create_if_missing": {"type": "boolean"}
            }),
            &["path"],
        ),
        definition(
            "vw_voice_update",
            "Update a voice script with optional revision checking.",
            json!({
                "path": string, "text": string, "revision": string, "expected_hash": string,
                "base_mtime": {"type": "number"}, "create_if_missing": {"type": "boolean"},
                "patch": {"oneOf": [{
                    "type": "object", "additionalProperties": false, "properties": {
                        "title": string, "voice": {"type": ["string", "null"]},
                        "sentences": {"type": "array", "items": {
                            "type": "object", "additionalProperties": false,
                            "properties": {"id": string, "text": string, "voice": string, "gapAfter": {"type": "number"}},
                            "required": ["id", "text"]
                        }}
                    }
                }, text_patch]}
            }),
            &["path"],
        ),
        definition(
            "vw_file_ops",
            "Create directories, rename, move, soft-delete, or restore workspace entries via ManagedTrashStore.",
            json!({
                "action": {"type": "string", "enum": ["mkdir", "rename", "move", "delete", "restore"]},
                "path": string,
                "target_path": string,
                "trash_id": string,
                "overwrite": boolean
            }),
            &["action"],
        ),
        definition(
            "vw_export_render",
            "Enqueue a bounded render and optionally wait for completion.",
            json!({"composition_id": string, "output_rel_path": string, "deliverable_id": string,
                "job_id": string, "wait": boolean}),
            &["output_rel_path"],
        ),
        definition(
            "vw_export_cancel",
            "Cancel a queued or running render job in this workspace.",
            json!({"job_id": string}),
            &["job_id"],
        ),
        definition(
            "vw_scan_legacy_library",
            "Strictly read-only scan of ~/.video-workbench/assets and methods with SHA-256 deduplication and DSH metadata stripping.",
            json!({
                "legacy_root_dir": string,
                "legacyRootDir": string,
                "home_dir": string,
                "dedupe_by_hash": boolean,
                "dedupeByHash": boolean,
            }),
            &[],
        ),
        definition(
            "vw_import_legacy_item",
            "Safely copy a validated, metadata-stripped legacy asset or method into Meridian dedicated import storage (never inside project directories), skipping SHA-256 duplicates.",
            json!({
                "legacy_root_dir": string,
                "legacyRootDir": string,
                "home_dir": string,
                "item_id": string,
                "itemId": string,
                "rel_path": string,
                "relPath": string,
                "sha256": string,
                "target_dir": string,
                "targetDir": string,
                "project_root_dir": string,
                "projectRootDir": string,
                "dedupe_by_hash": boolean,
                "dedupeByHash": boolean,
            }),
            &[],
        ),
        definition(
            "vw_probe_qa_metrics",
            "Probe rendered or source media file for Auto-QA metrics (duration, resolution, fps, loudness, black frames, subtitle coverage) with offline fallback.",
            json!({
                "media_path": string,
                "mediaPath": string,
                "root_path": string,
                "rootPath": string,
                "min_width": number,
                "minWidth": number,
                "min_height": number,
                "minHeight": number,
                "expected_width": number,
                "expectedWidth": number,
                "expected_height": number,
                "expectedHeight": number,
                "sidecar_path": string,
                "sidecarPath": string,
                "use_ffprobe": boolean,
                "useFfprobe": boolean,
            }),
            &[],
        ),
    ]
}

/// True when `name` is a known Video Studio tool.
pub fn is_known_tool(name: &str) -> bool {
    TOOL_NAMES.contains(&name)
}

/// True when `name` mutates the workspace.
pub fn is_write_tool(name: &str) -> bool {
    WRITE_TOOLS.contains(&name)
}

/// True when `name` must acquire a render slot.
pub fn is_render_tool(name: &str) -> bool {
    RENDER_TOOLS.contains(&name)
}

/// Reads a required non-empty string argument.
pub fn arg_str(args: &Value, key: &str) -> Result<String, String> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .ok_or_else(|| format!("expected non-empty string for `{key}`"))
}

/// Reads an optional string argument.
pub fn arg_str_opt(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
}

/// Reads a required object argument.
pub fn arg_object(args: &Value, key: &str) -> Result<Value, String> {
    match args.get(key) {
        Some(value) if value.is_object() => Ok(value.clone()),
        _ => Err(format!("expected object for `{key}`")),
    }
}

/// Lease keys for a tool call.
///
/// Lease keys owned by the native bridge:
/// - any call carrying a `node` argument locks that node (`video:node:<id>`);
/// - `vw_node_write` / `vw_voice_update` without a node lock the file they write
///   (`video:file:<path>`);
/// - `vw_export_render` locks the output artifact;
/// - everything else is read-only and needs no lease.
pub fn lease_keys(tool: &str, args: &Value) -> Vec<String> {
    if let Some(node) = arg_str_opt(args, "node") {
        return vec![format!("video:node:{node}")];
    }
    match tool {
        "vw_node_write" | "vw_voice_update" | "vw_composition_write" => {
            match arg_str_opt(args, "path") {
                Some(path) => vec![format!("video:file:{path}")],
                None => Vec::new(),
            }
        }
        "vw_file_ops" => {
            let mut keys = Vec::new();
            if let Some(path) = arg_str_opt(args, "path") {
                keys.push(format!("video:file:{path}"));
            }
            if let Some(target_path) = arg_str_opt(args, "target_path") {
                let key = format!("video:file:{target_path}");
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
            if keys.is_empty()
                && let Some(trash_id) = arg_str_opt(args, "trash_id")
            {
                keys.push(format!("video:trash:{trash_id}"));
            }
            keys
        }
        "vw_export_render" => match arg_str_opt(args, "output_rel_path") {
            Some(path) => vec![format!("video:export:{path}")],
            None => Vec::new(),
        },
        "vw_export_cancel" => match arg_str_opt(args, "job_id") {
            Some(job_id) => vec![format!("video:export-cancel:{job_id}")],
            None => Vec::new(),
        },
        _ => Vec::new(),
    }
}

/// Converts an SDK session context into the worker wire shape.
pub fn worker_ctx(ctx: &StudioSessionCtx) -> WorkerSessionCtx {
    WorkerSessionCtx {
        studio_id: ctx.studio_id.clone(),
        workspace_id: ctx.workspace_id.clone(),
        root_path: ctx.root_path.to_string_lossy().to_string(),
        thread_id: ctx.thread_id.clone(),
        role_id: ctx.role_id.clone(),
        focus_json: ctx.focus_json.clone(),
    }
}

/// Builds the worker params for a tool call.
pub fn tool_params(tool: &str, ctx: &StudioSessionCtx, args: &Value) -> Result<Value, String> {
    tool_call_params(tool, ctx, tool, args)
}

pub(crate) fn tool_call_params(
    tool: &str,
    ctx: &StudioSessionCtx,
    call_id: &str,
    args: &Value,
) -> Result<Value, String> {
    validate_call(tool, args)?;
    Ok(studio_call_params(ctx, call_id, tool, args.clone()))
}

pub(crate) fn validate_call(tool: &str, args: &Value) -> Result<(), String> {
    if !is_known_tool(tool) {
        return Err(format!("unknown video tool: {tool}"));
    }
    if !args.is_object() {
        return Err("expected a tool arguments object".into());
    }
    match tool {
        "vw_node_read" | "vw_node_write" | "vw_voice_update" => {
            arg_str(args, "path")?;
        }
        "vw_composition_write" => {
            arg_str(args, "path")?;
            if args.get("text").is_some() == args.get("composition").is_some() {
                return Err("provide exactly one of `text` and `composition`".into());
            }
        }
        "vw_list_dir" => {
            if let Some(path) = args.get("path")
                && !path.is_null()
                && !path.is_string()
            {
                return Err("expected string for `path`".into());
            }
        }
        "vw_file_ops" => {
            let action = arg_str(args, "action")?;
            match action.as_str() {
                "mkdir" | "delete" => {
                    arg_str(args, "path")?;
                }
                "rename" | "move" => {
                    arg_str(args, "path")?;
                    arg_str(args, "target_path")?;
                }
                "restore" => {
                    if arg_str_opt(args, "trash_id").is_none() && arg_str_opt(args, "path").is_none()
                    {
                        return Err("expected `trash_id` or `path` for restore".into());
                    }
                }
                _ => {
                    return Err(format!("unsupported vw_file_ops action: {action}"));
                }
            }
        }
        "vw_export_render" => {
            arg_str(args, "output_rel_path")?;
        }
        "vw_export_cancel" => {
            arg_str(args, "job_id")?;
        }
        _ => {}
    }
    Ok(())
}

/// Wraps a studio tool call in the worker's session envelope.
pub fn studio_call_params(
    ctx: &StudioSessionCtx,
    call_id: &str,
    worker_tool: &str,
    arguments: Value,
) -> Value {
    let call = WorkerToolCall {
        call_id: call_id.to_string(),
        name: worker_tool.to_string(),
        arguments,
    };
    crate::protocol::JsonRpcRequest::studio_call_tool_params(&worker_ctx(ctx), &call)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn ctx() -> StudioSessionCtx {
        StudioSessionCtx {
            studio_id: "video".into(),
            workspace_id: "ws-1".into(),
            root_path: PathBuf::from("/proj"),
            thread_id: "thr-1".into(),
            role_id: "director".into(),
            focus_json: None,
        }
    }

    #[test]
    fn catalog_and_lease_keys_follow_the_worker_contract() {
        let defs = tool_defs();
        assert_eq!(
            defs.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(),
            TOOL_NAMES
        );
        for def in defs {
            assert_eq!(def.is_write, is_write_tool(&def.name));
            assert_eq!(tool_method(&def.name), Some(METHOD_STUDIO_CALL_TOOL));
        }
        assert_eq!(
            lease_keys("vw_node_write", &json!({"path":"a.txt"})),
            ["video:file:a.txt"]
        );
        assert_eq!(
            lease_keys("vw_voice_update", &json!({"path":"b.voice.json"})),
            ["video:file:b.voice.json"]
        );
        assert_eq!(
            lease_keys("vw_composition_write", &json!({"path":"main.composition.json"})),
            ["video:file:main.composition.json"]
        );
        assert_eq!(
            lease_keys(
                "vw_file_ops",
                &json!({"action":"move","path":"a.txt","target_path":"b.txt"})
            ),
            ["video:file:a.txt", "video:file:b.txt"]
        );
        assert_eq!(
            lease_keys("vw_export_render", &json!({"output_rel_path":"out.mp4"})),
            ["video:export:out.mp4"]
        );
        assert!(lease_keys("vw_node_read", &json!({"path":"a.txt"})).is_empty());
        assert!(lease_keys("vw_list_dir", &json!({})).is_empty());
    }

    #[test]
    fn every_tool_preserves_its_name_context_call_id_and_arguments() {
        let mut ctx = ctx();
        ctx.focus_json = Some(json!({"scene": 2}));
        for (name, args) in [
            ("vw_drivers_list", json!({})),
            ("vw_workspace_scan", json!({})),
            ("vw_list_dir", json!({"recursive": true})),
            ("vw_canvas_read", json!({})),
            ("vw_legacy_scan", json!({"home_dir":"old"})),
            ("vw_export_status", json!({"job_id":"j1"})),
            ("vw_node_read", json!({"path":"a.txt","start":2,"end":3})),
            (
                "vw_node_write",
                json!({"path":"a.txt","text":"a","create_if_missing":true}),
            ),
            (
                "vw_node_write",
                json!({"path":"a.txt","patch":[{"oldText":"a","newText":"b"}],
                "expected_hash":"abc","base_mtime":7}),
            ),
            (
                "vw_composition_write",
                json!({"path":"main.composition.json","composition":{"version":1,"width":1920,"height":1080,"fps":30,"duration":10,"layers":[]}}),
            ),
            (
                "vw_voice_update",
                json!({"path":"a.voice.json","revision":"r","patch":{"voice":null}}),
            ),
            (
                "vw_file_ops",
                json!({"action":"mkdir","path":"clips"}),
            ),
            (
                "vw_file_ops",
                json!({"action":"restore","trash_id":"t_00000000000000000000000000000001"}),
            ),
            (
                "vw_export_render",
                json!({"output_rel_path":"out.mp4","job_id":"j1","wait":true,
                "composition_id":"main","deliverable_id":"d1"}),
            ),
        ] {
            assert_eq!(
                tool_call_params(name, &ctx, "c1", &args).unwrap(),
                json!({"ctx":ctx, "call":{"call_id":"c1", "name":name, "arguments":args}})
            );
        }
        assert!(tool_params("vw_node_read", &ctx, &json!({})).is_err());
        assert!(tool_params("vw_composition_write", &ctx, &json!({"path":"a.composition.json"})).is_err());
        assert!(tool_params("vw_file_ops", &ctx, &json!({"action":"rename","path":"a.txt"})).is_err());
        assert!(tool_params("vw_file_ops", &ctx, &json!({"action":"restore"})).is_err());
        assert!(tool_params("vw_render_export", &ctx, &json!({})).is_err());
    }
}
