//! Video Studio's worker tool catalog and resource lease keys.

use os_studio_sdk::{StudioSessionCtx, ToolDef};
use serde_json::{Value, json};

use crate::protocol::{METHOD_STUDIO_CALL_TOOL, WorkerSessionCtx, WorkerToolCall};

#[derive(Clone, Copy)]
pub(crate) enum ToolKind {
    Read,
    Drivers,
    Status,
    FileWrite,
    FileOps,
    Import,
    Render,
    Cancel,
}

impl ToolKind {
    const fn is_write(self) -> bool {
        !matches!(self, Self::Read | Self::Drivers | Self::Status)
    }
}

struct Descriptor {
    name: &'static str,
    kind: ToolKind,
    description: &'static str,
    properties: fn() -> Value,
    required: &'static [&'static str],
    validate: fn(&Value) -> Result<(), String>,
}

macro_rules! tool {
    ($name:literal, $kind:ident, $description:literal, $properties:expr, $required:expr, $validator:expr,) => {
        Descriptor {
            name: $name,
            kind: ToolKind::$kind,
            description: $description,
            properties: || $properties,
            required: &$required,
            validate: $validator,
        }
    };
    ($name:literal, $kind:ident, $description:literal, $properties:expr, $required:expr,) => {
        tool!(
            $name,
            $kind,
            $description,
            $properties,
            $required,
            accept_args,
        )
    };
}

fn accept_args(_: &Value) -> Result<(), String> {
    Ok(())
}

const ENCODINGS: [(&str, [&str; 2]); 3] = [
    ("mp4", ["h264", "h265"]),
    ("mov", ["prores", "h264"]),
    ("webm", ["vp9", "vp8"]),
];

fn string() -> Value {
    json!({"type":"string"})
}
fn boolean() -> Value {
    json!({"type":"boolean"})
}
fn number() -> Value {
    json!({"type":"number"})
}
fn line() -> Value {
    json!({"type":"integer","minimum":1})
}
fn dimension() -> Value {
    json!({"type":"integer","minimum":16})
}
fn text_patch() -> Value {
    json!({"type":"array","items":{
        "type":"object","properties":{"oldText":string(),"newText":string()},
        "required":["oldText","newText"],"additionalProperties":false
    }})
}

const TOOLS: &[Descriptor] = &[
    tool!(
        "vw_drivers_list",
        Drivers,
        "List built-in media protocol drivers.",
        json!({}),
        [],
    ),
    tool!(
        "vw_workspace_scan",
        Read,
        "Scan workspace files and their state hash.",
        json!({}),
        [],
    ),
    tool!(
        "vw_list_dir",
        Read,
        "List workspace files and directories without the 40-file sample cap.",
        json!({
            "path": string(),
            "recursive": boolean(),
            "max_entries": {"type": "integer", "minimum": 1, "maximum": 50000}
        }),
        [],
        validate_list_dir,
    ),
    tool!(
        "vw_canvas_read",
        Read,
        "Read the workspace canvas.json.",
        json!({}),
        [],
    ),
    tool!(
        "vw_legacy_scan",
        Read,
        "Scan legacy Video Workbench assets and methods.",
        json!({"home_dir": string()}),
        [],
    ),
    tool!(
        "vw_export_status",
        Status,
        "Inspect the render queue or a single job.",
        json!({"job_id": string()}),
        [],
    ),
    tool!(
        "vw_node_read",
        Read,
        "Read a project file with its hash, mtime and node type.",
        json!({"path": string(), "start": line(), "end": line()}),
        ["path"],
    ),
    tool!(
        "vw_node_write",
        FileWrite,
        "Create or update a project file with text or a patch.",
        json!({
            "path": string(), "text": string(), "expected_hash": string(), "revision": string(),
            "base_mtime": {"type": "number"}, "create_if_missing": {"type": "boolean"},
            "patch": text_patch()
        }),
        ["path"],
    ),
    tool!(
        "vw_composition_write",
        FileWrite,
        "Validate and atomically write a .composition.json timeline document.",
        json!({
            "path": string(),
            "text": string(),
            "composition": {"type": "object"},
            "expected_hash": string(),
            "revision": string(),
            "base_mtime": {"type": "number"},
            "create_if_missing": {"type": "boolean"}
        }),
        ["path"],
        validate_composition_write,
    ),
    tool!(
        "vw_voice_update",
        FileWrite,
        "Update a voice script with optional revision checking.",
        json!({
            "path": string(), "text": string(), "revision": string(), "expected_hash": string(),
            "base_mtime": {"type": "number"}, "create_if_missing": {"type": "boolean"},
            "patch": {"oneOf": [{
                "type": "object", "additionalProperties": false, "properties": {
                    "title": string(), "voice": {"type": ["string", "null"]},
                    "sentences": {"type": "array", "items": {
                        "type": "object", "additionalProperties": false,
                        "properties": {"id": string(), "text": string(), "voice": string(), "gapAfter": {"type": "number"}},
                        "required": ["id", "text"]
                    }}
                }
            }, text_patch()]}
        }),
        ["path"],
    ),
    tool!(
        "vw_file_ops",
        FileOps,
        "Create directories, rename, move, soft-delete, or restore workspace entries via ManagedTrashStore.",
        json!({
            "action": {"type": "string", "enum": ["mkdir", "rename", "move", "delete", "restore"]},
            "path": string(),
            "target_path": string(),
            "trash_id": string(),
            "overwrite": boolean()
        }),
        ["action"],
        validate_file_ops,
    ),
    tool!(
        "vw_export_render",
        Render,
        "Enqueue a bounded render and optionally wait for completion.",
        json!({"composition_id": string(), "output_rel_path": string(), "deliverable_id": string(),
            "job_id": string(), "wait": boolean(),
            "width": dimension(), "height": dimension(), "fps": {"type":"number", "exclusiveMinimum":0},
            "format": {"type":"string", "enum": ENCODINGS.map(|(format, _)| format)},
            "codec": {"type":"string", "enum": ENCODINGS.iter().flat_map(|(_, codecs)| codecs).collect::<std::collections::BTreeSet<_>>() }}),
        ["output_rel_path"],
        validate_render,
    ),
    tool!(
        "vw_export_cancel",
        Cancel,
        "Cancel a queued or running render job in this workspace.",
        json!({"job_id": string()}),
        ["job_id"],
    ),
    tool!(
        "vw_scan_legacy_library",
        Read,
        "Strictly read-only scan of ~/.video-workbench/assets and methods with SHA-256 deduplication and DSH metadata stripping.",
        json!({
            "legacy_root_dir": string(),
            "legacyRootDir": string(),
            "home_dir": string(),
            "dedupe_by_hash": boolean(),
            "dedupeByHash": boolean(),
        }),
        [],
    ),
    tool!(
        "vw_import_legacy_item",
        Import,
        "Safely copy a validated, metadata-stripped legacy asset or method into Meridian dedicated import storage (never inside project directories), skipping SHA-256 duplicates.",
        json!({
            "legacy_root_dir": string(),
            "legacyRootDir": string(),
            "home_dir": string(),
            "item_id": string(),
            "itemId": string(),
            "rel_path": string(),
            "relPath": string(),
            "sha256": string(),
            "target_dir": string(),
            "targetDir": string(),
            "project_root_dir": string(),
            "projectRootDir": string(),
            "dedupe_by_hash": boolean(),
            "dedupeByHash": boolean(),
        }),
        [],
    ),
    tool!(
        "vw_probe_qa_metrics",
        Read,
        "Probe rendered or source media file for Auto-QA metrics (duration, resolution, fps, loudness, black frames, subtitle coverage) with offline fallback.",
        json!({
            "media_path": string(),
            "mediaPath": string(),
            "root_path": string(),
            "rootPath": string(),
            "min_width": number(),
            "minWidth": number(),
            "min_height": number(),
            "minHeight": number(),
            "expected_width": number(),
            "expectedWidth": number(),
            "expected_height": number(),
            "expectedHeight": number(),
            "sidecar_path": string(),
            "sidecarPath": string(),
            "use_ffprobe": boolean(),
            "useFfprobe": boolean(),
        }),
        [],
    ),
];

#[derive(Clone, Copy)]
enum ToolSet {
    All,
    Write,
    Render,
}

impl ToolSet {
    const fn includes(self, kind: ToolKind) -> bool {
        match self {
            Self::All => true,
            Self::Write => kind.is_write(),
            Self::Render => matches!(kind, ToolKind::Render),
        }
    }

    const fn count(self) -> usize {
        let mut count = 0;
        let mut i = 0;
        while i < TOOLS.len() {
            count += self.includes(TOOLS[i].kind) as usize;
            i += 1;
        }
        count
    }

    const fn names<const N: usize>(self) -> [&'static str; N] {
        let mut names = [""; N];
        let (mut i, mut next) = (0, 0);
        while i < TOOLS.len() {
            if self.includes(TOOLS[i].kind) {
                names[next] = TOOLS[i].name;
                next += 1;
            }
            i += 1;
        }
        names
    }
}

/// Tool names in disclosure order, including the historical fixed-size array types.
pub const TOOL_NAMES: [&str; TOOLS.len()] = ToolSet::All.names();
pub const WRITE_TOOLS: [&str; ToolSet::Write.count()] = ToolSet::Write.names();
pub const RENDER_TOOLS: [&str; ToolSet::Render.count()] = ToolSet::Render.names();

fn descriptor(name: &str) -> Option<&'static Descriptor> {
    TOOLS.iter().find(|tool| tool.name == name)
}

pub fn tool_method(tool: &str) -> Option<&'static str> {
    is_known_tool(tool).then_some(METHOD_STUDIO_CALL_TOOL)
}

pub fn tool_defs() -> Vec<ToolDef> {
    TOOLS.iter().map(|tool| {
        let mut schema = json!({"type":"object", "properties":(tool.properties)(), "additionalProperties":false});
        if !tool.required.is_empty() {
            schema["required"] = json!(tool.required);
        }
        ToolDef {
            name: tool.name.into(),
            description: tool.description.into(),
            parameters_schema: schema,
            is_write: tool.kind.is_write(),
            is_concurrency_safe: !tool.kind.is_write(),
        }
    }).collect()
}

pub fn is_known_tool(name: &str) -> bool {
    descriptor(name).is_some()
}
pub fn is_write_tool(name: &str) -> bool {
    WRITE_TOOLS.contains(&name)
}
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
    let kind = descriptor(tool).map(|d| d.kind);
    if let Some(node) = arg_str_opt(args, "node") {
        return vec![format!("video:node:{node}")];
    }
    match kind {
        Some(ToolKind::FileWrite) => match arg_str_opt(args, "path") {
            Some(path) => vec![format!("video:file:{path}")],
            None => Vec::new(),
        },
        Some(ToolKind::FileOps) => {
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
        Some(ToolKind::Render) => match arg_str_opt(args, "output_rel_path") {
            Some(path) => vec![format!("video:export:{path}")],
            None => Vec::new(),
        },
        Some(ToolKind::Cancel) => match arg_str_opt(args, "job_id") {
            Some(job_id) => vec![format!("video:export-cancel:{job_id}")],
            None => Vec::new(),
        },
        _ => Vec::new(),
    }
}

/// The native host also serializes publication into its shared import library.
pub(crate) fn host_lease_keys(tool: &str, args: &Value) -> Vec<String> {
    if matches!(descriptor(tool).map(|d| d.kind), Some(ToolKind::Import)) {
        vec!["video:legacy-imports".into()]
    } else {
        lease_keys(tool, args)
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

/// Validates the tool's required arguments and tool-specific constraints.
pub fn validate_call(tool: &str, args: &Value) -> Result<(), String> {
    validated_kind(tool, args).map(|_| ())
}

pub(crate) fn validated_kind(name: &str, args: &Value) -> Result<ToolKind, String> {
    let tool = descriptor(name).ok_or_else(|| format!("unknown video tool: {name}"))?;
    if !args.is_object() {
        return Err("expected a tool arguments object".into());
    }
    for key in tool.required {
        arg_str(args, key)?;
    }
    (tool.validate)(args)?;
    Ok(tool.kind)
}

fn validate_composition_write(args: &Value) -> Result<(), String> {
    if args.get("text").is_some() == args.get("composition").is_some() {
        return Err("provide exactly one of `text` and `composition`".into());
    }
    Ok(())
}

fn validate_list_dir(args: &Value) -> Result<(), String> {
    if let Some(path) = args.get("path")
        && !path.is_null()
        && !path.is_string()
    {
        return Err("expected string for `path`".into());
    }
    Ok(())
}

fn validate_file_ops(args: &Value) -> Result<(), String> {
    match args["action"].as_str().unwrap_or_default() {
        "mkdir" | "delete" => {
            arg_str(args, "path")?;
        }
        "move" | "rename" => {
            arg_str(args, "path")?;
            arg_str(args, "target_path")?;
        }
        "restore" => {
            if arg_str_opt(args, "trash_id").is_none() && arg_str_opt(args, "path").is_none() {
                return Err("expected `trash_id` or `path` for restore".into());
            }
        }
        action => return Err(format!("unsupported vw_file_ops action: {action}")),
    }
    Ok(())
}

/// The renderer selects its muxer from the extension of its staging file.
pub(crate) fn export_format(args: &Value) -> Result<&'static str, String> {
    let codec = args
        .get("codec")
        .map(|v| v.as_str().ok_or("expected string for `codec`"))
        .transpose()?;
    let extension = std::path::Path::new(args["output_rel_path"].as_str().unwrap_or_default())
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default();
    let encoding = if let Some(format) = args.get("format") {
        ENCODINGS
            .iter()
            .find(|(name, _)| Some(*name) == format.as_str())
            .ok_or_else(|| format!("unsupported render format: {format}"))?
    } else {
        ENCODINGS
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(extension))
            .or_else(|| {
                ENCODINGS
                    .iter()
                    .find(|(_, codecs)| codec.is_some_and(|c| codecs.contains(&c)))
            })
            .unwrap_or(&ENCODINGS[0])
    };
    if let Some(codec) = codec
        && !encoding.1.contains(&codec)
    {
        return Err(format!("unsupported codec `{codec}` for {}", encoding.0));
    }
    Ok(encoding.0)
}

pub(crate) fn render_dimension(value: &Value) -> Option<u64> {
    let n = value.as_f64()?;
    ((16.0..=9_007_199_254_740_991.0).contains(&n) && n.fract() == 0.0).then_some(n as u64)
}

fn validate_render(args: &Value) -> Result<(), String> {
    for key in ["width", "height"] {
        if args.get(key).is_some_and(|v| render_dimension(v).is_none()) {
            return Err(format!("expected integer >= 16 for `{key}`"));
        }
    }
    if let Some(fps) = args.get("fps")
        && !fps.as_f64().is_some_and(|n| n > 0.0)
    {
        return Err("expected positive number for `fps`".into());
    }
    export_format(args)?;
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
            lease_keys(
                "vw_composition_write",
                &json!({"path":"main.composition.json"})
            ),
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
        assert_eq!(
            lease_keys("vw_import_legacy_item", &json!({"node":"n"})),
            ["video:node:n"]
        );
        assert_eq!(
            host_lease_keys("vw_import_legacy_item", &json!({"node":"n"})),
            ["video:legacy-imports"]
        );
    }

    #[test]
    fn export_schema_and_validation_accept_supported_parameters() {
        let schema = tool_defs()
            .into_iter()
            .find(|tool| tool.name == "vw_export_render")
            .unwrap()
            .parameters_schema;
        let props = &schema["properties"];
        assert_eq!(props["width"]["minimum"], 16);
        assert_eq!(props["height"]["type"], "integer");
        assert_eq!(props["fps"]["exclusiveMinimum"], 0);
        assert_eq!(props["format"]["enum"], json!(["mp4", "mov", "webm"]));
        assert_eq!(props["codec"]["enum"].as_array().unwrap().len(), 5);
        let mut args = json!({"output_rel_path":"film.mov", "width":16.0, "height":32, "fps":23.976, "codec":"h264"});
        validate_call("vw_export_render", &args).unwrap();
        for (key, invalid) in [
            ("width", json!(15)),
            ("height", json!(16.5)),
            ("fps", json!(0)),
            ("fps", Value::Null),
            ("format", json!("avi")),
            ("codec", json!("vp9")),
        ] {
            let old = args[key].take();
            args[key] = invalid;
            assert!(validate_call("vw_export_render", &args).is_err());
            if old.is_null() {
                args.as_object_mut().unwrap().remove(key);
            } else {
                args[key] = old;
            }
        }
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
            ("vw_file_ops", json!({"action":"mkdir","path":"clips"})),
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
        assert!(
            tool_params(
                "vw_composition_write",
                &ctx,
                &json!({"path":"a.composition.json"})
            )
            .is_err()
        );
        assert!(
            tool_params(
                "vw_file_ops",
                &ctx,
                &json!({"action":"rename","path":"a.txt"})
            )
            .is_err()
        );
        assert!(tool_params("vw_file_ops", &ctx, &json!({"action":"restore"})).is_err());
        assert!(tool_params("vw_render_export", &ctx, &json!({})).is_err());
    }
}
