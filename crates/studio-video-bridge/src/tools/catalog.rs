//! Video Studio tool descriptors, schemas, and category lookups.

use os_studio_sdk::ToolDef;
use serde_json::{Value, json};

use crate::protocol::METHOD_STUDIO_CALL_TOOL;

use super::validation::{
    validate_composition_write, validate_file_ops, validate_list_dir, validate_media_gen,
    validate_render,
};

#[derive(Clone, Copy)]
pub(crate) enum ToolKind {
    Read,
    Drivers,
    Status,
    FileWrite,
    FileOps,
    Import,
    MediaGen,
    Render,
    Cancel,
}

impl ToolKind {
    const fn is_write(self) -> bool {
        !matches!(self, Self::Read | Self::Drivers | Self::Status)
    }
}

pub(super) struct Descriptor {
    pub(super) name: &'static str,
    pub(super) kind: ToolKind,
    pub(super) description: &'static str,
    pub(super) properties: fn() -> Value,
    pub(super) required: &'static [&'static str],
    pub(super) validate: fn(&Value) -> Result<(), String>,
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

pub(super) const ENCODINGS: [(&str, [&str; 2]); 3] = [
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
fn object() -> Value {
    json!({"type":"object"})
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
            "width": dimension(), "height": dimension(), "fps": {"type":"number", "minimum":0.001},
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
    tool!(
        "vw_generate_image",
        MediaGen,
        "Generate an image asset via the configured MediaDriver pool and save it atomically to workspace storage.",
        json!({
            "prompt": string(),
            "output_rel_path": string(),
            "driver_id": string(),
            "pool_id": string(),
            "model": string(),
            "size": string(),
            "aspect_ratio": string(),
            "negative_prompt": string(),
            "seed": number(),
            "idempotency_key": string(),
            "provider_options": object(),
        }),
        ["prompt", "output_rel_path"],
        validate_media_gen,
    ),
    tool!(
        "vw_generate_video",
        MediaGen,
        "Generate a video clip via the configured MediaDriver pool and save it atomically to workspace storage.",
        json!({
            "prompt": string(),
            "output_rel_path": string(),
            "driver_id": string(),
            "pool_id": string(),
            "model": string(),
            "duration_sec": number(),
            "duration_seconds": number(),
            "fps": number(),
            "resolution": string(),
            "size": string(),
            "aspect_ratio": string(),
            "seed": number(),
            "source_image_rel_path": string(),
            "idempotency_key": string(),
            "provider_options": object(),
        }),
        ["prompt", "output_rel_path"],
        validate_media_gen,
    ),
    tool!(
        "vw_synthesize_voice",
        MediaGen,
        "Synthesize a sentence voice track via managed VoiceTimbreId, measure real duration/SHA-256, and atomically update the target .voice.json.",
        json!({
            "path": string(),
            "sentence_id": string(),
            "text": string(),
            "voice_timbre_id": string(),
            "output_rel_path": string(),
            "driver_id": string(),
            "pool_id": string(),
            "model": string(),
            "speed": number(),
            "format": string(),
            "language": string(),
            "idempotency_key": string(),
            "provider_options": object(),
        }),
        ["path", "sentence_id", "text"],
        validate_media_gen,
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

pub(super) fn descriptor(name: &str) -> Option<&'static Descriptor> {
    TOOLS.iter().find(|tool| tool.name == name)
}

pub fn tool_method(tool: &str) -> Option<&'static str> {
    is_known_tool(tool).then_some(METHOD_STUDIO_CALL_TOOL)
}

pub fn tool_defs() -> Vec<ToolDef> {
    TOOLS
        .iter()
        .map(|tool| {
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
        })
        .collect()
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
