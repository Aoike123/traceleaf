//! The six Video Studio tools plus lease-key resolution.

use os_studio_sdk::{StudioSessionCtx, ToolDef};
use serde_json::{Value, json};

use crate::protocol::{
    METHOD_LIST_DRIVERS, METHOD_NODE_READ, METHOD_NODE_WRITE, METHOD_RENDER_EXPORT,
    METHOD_SCAN_WORKSPACE, METHOD_VOICE_UPDATE, RenderExportParams, WorkerSessionCtx,
    WorkerToolCall,
};

/// Tool names in the order `list_tools` returns them.
pub const TOOL_NAMES: [&str; 6] = [
    "vw_scan_workspace",
    "vw_list_drivers",
    "vw_node_read",
    "vw_node_write",
    "vw_voice_update",
    "vw_render_export",
];

/// Tools that mutate the workspace.
pub const WRITE_TOOLS: [&str; 3] = ["vw_node_write", "vw_voice_update", "vw_render_export"];

/// Tools that must acquire a slot from the isolated render gate.
pub const RENDER_TOOLS: [&str; 1] = ["vw_render_export"];

/// Bridge method backing each tool.
pub fn tool_method(tool: &str) -> Option<&'static str> {
    match tool {
        "vw_scan_workspace" => Some(METHOD_SCAN_WORKSPACE),
        "vw_list_drivers" => Some(METHOD_LIST_DRIVERS),
        "vw_node_read" => Some(METHOD_NODE_READ),
        "vw_node_write" => Some(METHOD_NODE_WRITE),
        "vw_voice_update" => Some(METHOD_VOICE_UPDATE),
        "vw_render_export" => Some(METHOD_RENDER_EXPORT),
        _ => None,
    }
}

/// The six Video Studio tool definitions.
pub fn tool_defs() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "vw_scan_workspace".to_string(),
            description: "Read-only scan of the Video Studio workspace files and state hash (never writes hidden state into the project dir).".to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
            is_write: false,
            is_concurrency_safe: true,
        },
        ToolDef {
            name: "vw_list_drivers".to_string(),
            description: "List built-in media protocol drivers migrated into Meridian video-node.".to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
            is_write: false,
            is_concurrency_safe: true,
        },
        ToolDef {
            name: "vw_node_read".to_string(),
            description: "Read a single canvas node (media / composition / generation / voice) by id.".to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "node": { "type": "string", "description": "Canvas node id." }
                },
                "required": ["node"],
                "additionalProperties": false
            }),
            is_write: false,
            is_concurrency_safe: true,
        },
        ToolDef {
            name: "vw_node_write".to_string(),
            description: "Write a single canvas node; sibling nodes stay concurrently editable via ResourceLease.".to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "node": { "type": "string", "description": "Canvas node id." },
                    "payload": { "type": "object", "description": "Node payload." },
                    "path": { "type": "string", "description": "Optional workspace-relative asset path this node owns." },
                    "expected_state_hash": { "type": "string", "description": "Optional compare-and-set guard." }
                },
                "required": ["node", "payload"],
                "additionalProperties": false
            }),
            is_write: true,
            is_concurrency_safe: false,
        },
        ToolDef {
            name: "vw_voice_update".to_string(),
            description: "Update a voice track / voice settings; isolated from sibling node writes by its own lease key.".to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "node": { "type": "string", "description": "Owning canvas node id." },
                    "voice": { "type": "string", "description": "Voice track id." },
                    "settings": { "type": "object", "description": "Voice settings payload." },
                    "path": { "type": "string", "description": "Optional workspace-relative voice asset path." }
                },
                "required": ["node", "voice", "settings"],
                "additionalProperties": false
            }),
            is_write: true,
            is_concurrency_safe: false,
        },
        ToolDef {
            name: "vw_render_export".to_string(),
            description: "Enqueue an isolated Remotion MP4 export; the render semaphore is clamped to 1..=2 so exports never block the control plane or preview.".to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "output_rel_path": { "type": "string", "description": "Workspace-relative MP4 output path." },
                    "composition_id": { "type": "string", "default": "Main" },
                    "deliverable_id": { "type": "string" },
                    "job_id": { "type": "string" }
                },
                "required": ["output_rel_path"],
                "additionalProperties": false
            }),
            is_write: true,
            is_concurrency_safe: false,
        },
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
/// Mirrors `resolveVideoLeaseKeys` in `workers/video-node/src/rpc.ts`:
/// - any call carrying a `node` argument locks that node (`video:node:<id>`);
/// - `vw_node_write` / `vw_voice_update` without a node lock the file they write
///   (`video:file:<path>`);
/// - `vw_render_export` locks the output artifact;
/// - everything else is read-only and needs no lease.
pub fn lease_keys(tool: &str, args: &Value) -> Vec<String> {
    if let Some(node) = arg_str_opt(args, "node") {
        return vec![format!("video:node:{node}")];
    }
    match tool {
        "vw_node_write" | "vw_voice_update" => match arg_str_opt(args, "path") {
            Some(path) => vec![format!("video:file:{path}")],
            None => Vec::new(),
        },
        "vw_render_export" => match arg_str_opt(args, "output_rel_path") {
            Some(path) => vec![format!("video:file:{path}")],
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
    let method = tool_method(tool).ok_or_else(|| format!("unknown video tool: {tool}"))?;
    let worker_tool = match method {
        METHOD_SCAN_WORKSPACE => "vw_workspace_scan",
        METHOD_LIST_DRIVERS => return Ok(json!({})),
        METHOD_NODE_READ => {
            arg_str(args, "node")?;
            "vw_canvas_read"
        }
        METHOD_NODE_WRITE => {
            arg_str(args, "node")?;
            arg_object(args, "payload")?;
            tool
        }
        METHOD_VOICE_UPDATE => {
            arg_str(args, "node")?;
            arg_str(args, "voice")?;
            arg_object(args, "settings")?;
            tool
        }
        METHOD_RENDER_EXPORT => {
            let params = RenderExportParams {
                workspace_id: ctx.workspace_id.clone(),
                root_path: ctx.root_path.to_string_lossy().into_owned(),
                composition_id: arg_str_opt(args, "composition_id"),
                output_rel_path: arg_str(args, "output_rel_path")?,
                deliverable_id: arg_str_opt(args, "deliverable_id"),
                job_id: arg_str_opt(args, "job_id"),
            };
            return serde_json::to_value(params).map_err(|e| e.to_string());
        }
        other => return Err(format!("unroutable video method: {other}")),
    };
    Ok(studio_call_params(ctx, call_id, worker_tool, args.clone()))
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
    fn list_tools_returns_the_six_expected_tools() {
        let defs = tool_defs();
        let names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, TOOL_NAMES.to_vec());
        assert_eq!(defs.len(), 6);
        for def in &defs {
            assert_eq!(def.parameters_schema["type"], "object");
            assert!(is_known_tool(&def.name));
        }
    }

    #[test]
    fn write_and_render_classification() {
        assert!(is_write_tool("vw_node_write"));
        assert!(is_write_tool("vw_voice_update"));
        assert!(is_write_tool("vw_render_export"));
        assert!(!is_write_tool("vw_scan_workspace"));
        assert!(!is_write_tool("vw_list_drivers"));
        assert!(!is_write_tool("vw_node_read"));

        assert!(is_render_tool("vw_render_export"));
        assert!(!is_render_tool("vw_node_write"));
    }

    #[test]
    fn tool_methods_are_mapped() {
        assert_eq!(
            tool_method("vw_scan_workspace"),
            Some(METHOD_SCAN_WORKSPACE)
        );
        assert_eq!(tool_method("vw_list_drivers"), Some(METHOD_LIST_DRIVERS));
        assert_eq!(tool_method("vw_node_read"), Some(METHOD_NODE_READ));
        assert_eq!(tool_method("vw_node_write"), Some(METHOD_NODE_WRITE));
        assert_eq!(tool_method("vw_voice_update"), Some(METHOD_VOICE_UPDATE));
        assert_eq!(tool_method("vw_render_export"), Some(METHOD_RENDER_EXPORT));
        assert_eq!(tool_method("nope"), None);
    }

    #[test]
    fn lease_keys_lock_a_node_when_present() {
        assert_eq!(
            lease_keys("vw_node_write", &json!({ "node": "n1", "payload": {} })),
            vec!["video:node:n1"]
        );
        assert_eq!(
            lease_keys("vw_node_read", &json!({ "node": "n1" })),
            vec!["video:node:n1"]
        );
        // A node lock wins over a file lock.
        assert_eq!(
            lease_keys("vw_node_write", &json!({ "node": "n1", "path": "a.json" })),
            vec!["video:node:n1"]
        );
    }

    #[test]
    fn lease_keys_fall_back_to_file_and_output_isolation() {
        assert_eq!(
            lease_keys("vw_node_write", &json!({ "path": "canvas.json" })),
            vec!["video:file:canvas.json"]
        );
        assert_eq!(
            lease_keys("vw_voice_update", &json!({ "path": "audio/v1.wav" })),
            vec!["video:file:audio/v1.wav"]
        );
        assert_eq!(
            lease_keys(
                "vw_render_export",
                &json!({ "output_rel_path": "out/final.mp4" })
            ),
            vec!["video:file:out/final.mp4"]
        );
    }

    #[test]
    fn read_only_tools_need_no_lease() {
        assert!(lease_keys("vw_scan_workspace", &json!({})).is_empty());
        assert!(lease_keys("vw_list_drivers", &json!({})).is_empty());
        assert!(lease_keys("vw_node_write", &json!({ "payload": {} })).is_empty());
        assert!(lease_keys("vw_render_export", &json!({})).is_empty());
    }

    #[test]
    fn sibling_nodes_get_distinct_lease_keys() {
        let a = lease_keys("vw_node_write", &json!({ "node": "scene-01" }));
        let b = lease_keys("vw_node_write", &json!({ "node": "scene-02" }));
        assert_ne!(a, b);
        let voice = lease_keys(
            "vw_voice_update",
            &json!({ "node": "scene-01", "voice": "v1" }),
        );
        assert_eq!(
            voice, a,
            "a voice update on the same node shares the node lease"
        );
    }

    #[test]
    fn argument_helpers_validate() {
        let args = json!({ "node": "n1", "payload": { "a": 1 }, "empty": "  " });
        assert_eq!(arg_str(&args, "node").unwrap(), "n1");
        assert!(arg_str(&args, "missing").is_err());
        assert!(arg_str(&args, "empty").is_err());
        assert_eq!(arg_str_opt(&args, "node").as_deref(), Some("n1"));
        assert_eq!(arg_str_opt(&args, "empty"), None);
        assert!(arg_object(&args, "payload").is_ok());
        assert!(arg_object(&args, "node").is_err());
    }

    #[test]
    fn tool_params_build_worker_payloads() {
        let c = ctx();
        let scan = tool_params("vw_scan_workspace", &c, &json!({})).unwrap();
        assert_eq!(scan["call"]["name"], "vw_workspace_scan");

        let read = tool_params("vw_node_read", &c, &json!({ "node": "n1" })).unwrap();
        assert_eq!(read["call"]["name"], "vw_canvas_read");
        assert_eq!(read["call"]["arguments"]["node"], "n1");
        assert_eq!(read["ctx"]["root_path"], "/proj");

        let write = tool_params(
            "vw_node_write",
            &c,
            &json!({ "node": "n1", "payload": { "kind": "generation" } }),
        )
        .unwrap();
        assert_eq!(write["call"]["arguments"]["payload"]["kind"], "generation");

        let voice = tool_params(
            "vw_voice_update",
            &c,
            &json!({ "node": "n2", "voice": "v1", "settings": { "speed": 1.2 } }),
        )
        .unwrap();
        assert_eq!(voice["call"]["arguments"]["voice"], "v1");
        assert_eq!(voice["call"]["arguments"]["settings"]["speed"], 1.2);

        let render = tool_params(
            "vw_render_export",
            &c,
            &json!({ "output_rel_path": "out/final.mp4", "composition_id": "Main" }),
        )
        .unwrap();
        assert_eq!(render["workspace_id"], "ws-1");
        assert_eq!(render["output_rel_path"], "out/final.mp4");
        assert_eq!(render["composition_id"], "Main");
    }

    #[test]
    fn tool_params_reject_bad_input() {
        let c = ctx();
        assert!(tool_params("vw_node_read", &c, &json!({})).is_err());
        assert!(tool_params("vw_node_write", &c, &json!({ "node": "n1" })).is_err());
        assert!(tool_params("vw_render_export", &c, &json!({})).is_err());
        assert!(tool_params("vw_unknown", &c, &json!({})).is_err());
    }

    #[test]
    fn worker_ctx_carries_the_session_fields() {
        let wire = worker_ctx(&ctx());
        assert_eq!(wire.studio_id, "video");
        assert_eq!(wire.workspace_id, "ws-1");
        assert_eq!(wire.root_path, "/proj");
        assert_eq!(wire.thread_id, "thr-1");
        assert_eq!(wire.role_id, "director");
        assert!(wire.focus_json.is_none());
    }

    #[test]
    fn studio_call_params_match_the_worker_envelope() {
        let params = studio_call_params(&ctx(), "c1", "vw_workspace_scan", json!({}));
        assert_eq!(params["ctx"]["root_path"], "/proj");
        assert_eq!(params["call"]["call_id"], "c1");
        assert_eq!(params["call"]["name"], "vw_workspace_scan");
    }
}
