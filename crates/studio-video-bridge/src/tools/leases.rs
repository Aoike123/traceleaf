//! Resource lease key resolution for Video Studio tool calls.

use serde_json::Value;

use super::catalog::{ToolKind, descriptor};
use super::validation::arg_str_opt;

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
        Some(ToolKind::MediaGen) => {
            let mut keys = Vec::new();
            if let Some(path) = arg_str_opt(args, "path") {
                keys.push(format!("video:file:{path}"));
            }
            if let Some(out) = arg_str_opt(args, "output_rel_path") {
                let key = format!("video:file:{out}");
                if !keys.contains(&key) {
                    keys.push(key);
                }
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
