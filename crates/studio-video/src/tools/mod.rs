//! Synchronous Tier-1 tools. The session and the list of project roots come from the host.

pub mod audio;
mod collation;
pub mod composition;
pub mod file_ops;
pub mod hash;
mod json_order;
pub mod legacy_importer;
mod legacy_text;
pub mod node_io;
pub mod path_guard;
pub mod qa_probe;
mod rename_references;
pub mod scanner;
mod storage;
pub mod voice;

use os_core::Id;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use thiserror::Error;

#[doc(inline)]
pub use audio::{
    MAX_AUDIO_FILE_BYTES, SUPPORTED_VOICE_AUDIO_FORMATS, VoiceSentenceGuard, VoiceSentenceSnapshot,
    VoiceSynthesisCommit, atomic_write_workspace_bytes, commit_voice_synthesis_bytes,
    commit_voice_synthesis_update, ensure_distinct_voice_audio_paths, inspect_audio_duration,
    inspect_audio_sample_rate, is_supported_voice_audio_format, read_voice_sentence_snapshot,
    resume_pending_voice_commit, write_voice_synthesis_update,
};
pub use composition::{composition_write, validate_composition};
pub use file_ops::file_ops;
pub use legacy_importer::{import_legacy_item, scan_legacy_library};
#[doc(inline)]
pub use node_io::{MAX_JSON_DOC_BYTES, node_read, node_write};
pub use path_guard::{is_within_normalized, resolve_canonical_path, resolve_safe_workspace_path};
pub use qa_probe::{
    ProbeCommandOutput, ProbeCommandRunner, QaProbeMetrics, QaProbeOptions, probe_qa_metrics,
};
pub use scanner::{WorkspaceScanSummary, list_dir, read_canvas, scan_legacy_home, scan_workspace};
pub use voice::{edit_voice, timing, validate_voice, voice_update};

#[derive(Debug, Error)]
pub enum ToolError {
    #[error("{0}")]
    Invalid(String),
    #[error("conflict (409): {0}")]
    Conflict(String),
    #[error(transparent)]
    Path(#[from] os_core::OsError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, ToolError>;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct VideoSessionCtx {
    #[serde(default)]
    pub studio_id: Id,
    #[serde(default)]
    pub workspace_id: Id,
    pub root_path: PathBuf,
    #[serde(default)]
    pub thread_id: Id,
    #[serde(default)]
    pub role_id: Id,
    #[serde(default)]
    pub focus_json: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NativeToolOutput {
    pub ok: bool,
    pub content: Vec<Value>,
    pub wrote_targets: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VideoContextBlock {
    pub guide: String,
    pub state: String,
    pub state_hash: String,
}

pub fn verify_edits(ctx: &VideoSessionCtx, targets: &[String]) -> Vec<String> {
    targets
        .iter()
        .filter_map(|target| {
            path_guard::resolve_safe_workspace_path(&ctx.root_path, target)
                .err()
                .map(|e| e.to_string())
        })
        .collect()
}

pub fn render_context(ctx: &VideoSessionCtx) -> Result<VideoContextBlock> {
    let scan = scan_workspace(&ctx.root_path)?;
    Ok(VideoContextBlock {
        guide: "Video Studio: pure project files only; coordinate node edits via ResourceLease."
            .into(),
        state: format!(
            "workspace={} files={} has_canvas={}",
            scan.root_path.display(),
            scan.total_files,
            scan.has_canvas
        ),
        state_hash: scan.state_hash,
    })
}

pub(crate) fn string_arg<'a>(args: &'a Value, field: &str) -> Result<&'a str> {
    args[field]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| ToolError::Invalid(format!("expected non-empty string for {field}")))
}

fn opt_string<'a>(args: &'a Value, fields: &[&str]) -> Result<Option<&'a str>> {
    fields
        .iter()
        .find(|k| args.get(**k).is_some())
        .map(|k| string_arg(args, k))
        .transpose()
}

fn opt_bool(args: &Value, fields: &[&str]) -> Result<Option<bool>> {
    fields
        .iter()
        .find_map(|k| args.get(*k).map(|v| (*k, v)))
        .map(|(k, v)| {
            v.as_bool()
                .ok_or_else(|| ToolError::Invalid(format!("expected boolean for {k}")))
        })
        .transpose()
}

pub fn dispatch_local_tool(
    data_dir: &Path,
    registered_roots: &[PathBuf],
    ctx: &VideoSessionCtx,
    tool_name: &str,
    args: &Value,
) -> Result<NativeToolOutput> {
    if !args.is_object() {
        return Err(ToolError::Invalid("expected tool arguments object".into()));
    }
    let root = &ctx.root_path;
    let mut wrote_targets = Vec::new();
    let payload = match tool_name {
        "vw_workspace_scan" => json!({"scan": scan_workspace(root)?}),
        "vw_list_dir" => list_dir(root, args)?,
        "vw_canvas_read" => json!({"snapshot": read_canvas(root)?}),
        "vw_legacy_scan" => {
            json!({"legacy": scan_legacy_home(args["home_dir"].as_str().map(Path::new))?})
        }
        "vw_node_read" => node_read(root, args)?,
        "vw_node_write" | "vw_voice_update" | "vw_composition_write" => {
            let result = match tool_name {
                "vw_node_write" => node_write(root, args)?,
                "vw_voice_update" => voice_update(root, args)?,
                _ => composition_write(root, args)?,
            };
            wrote_targets.push(string_arg(&result, "path")?.into());
            result
        }
        "vw_file_ops" => {
            let (result, targets) = file_ops(data_dir, registered_roots, ctx, args)?;
            wrote_targets.extend(targets);
            result
        }
        "vw_scan_legacy_library" => serde_json::to_value(scan_legacy_library(
            opt_string(args, &["legacy_root_dir", "legacyRootDir", "home_dir"])?.map(Path::new),
            opt_bool(args, &["dedupe_by_hash", "dedupeByHash"])?.unwrap_or(true),
        )?)?,
        "vw_import_legacy_item" => import_legacy_item(data_dir, registered_roots, ctx, args)?,
        "vw_probe_qa_metrics" => qa_probe::dispatch(root, args)?,
        _ => {
            return Err(ToolError::Invalid(format!(
                "unknown video tool: {tool_name}"
            )));
        }
    };
    Ok(NativeToolOutput {
        ok: true,
        content: vec![payload],
        wrote_targets,
    })
}

#[cfg(test)]
mod tests;
