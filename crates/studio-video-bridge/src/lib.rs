//! Video Studio runs local tools in Rust and starts one Remotion child per export.
//! The SDK and the optional JSON-RPC transport share the same tool contract.

mod native;
pub mod plugin;
pub mod protocol;
pub mod render_gate;
mod render_jobs;
mod runner;
pub mod tools;
pub mod transport;

use os_studio_sdk::{StudioError, StudioPlugin};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub use plugin::{ExecutionMode, VideoStudioBridge};
pub use protocol::{
    CodecError, JsonRpcErrorObject, JsonRpcId, JsonRpcRequest, JsonRpcResponse, RenderJobRecord,
    RenderJobSpec, RenderJobStatus, RenderQueueStats, WorkerManifest,
};
pub use render_gate::{RenderGate, RenderGateStats, clamp_render_limit};
pub use transport::{MockTransport, RpcCall, TransportError, WorkerTransport};

/// Storage, concurrency and executable locations supplied by the host.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VideoWorkerConfig {
    /// `node` executable (name or absolute path).
    pub node_bin: String,
    /// Worker entry point, e.g. `workers/video-node/src/index.ts`.
    pub worker_entry: String,
    /// Host-owned storage for imports and the per-workspace trash ledger.
    #[serde(default = "default_data_dir")]
    pub data_dir: PathBuf,
    /// Requested Remotion render concurrency; clamped into `1..=2` by the gate.
    pub render_concurrency_limit: usize,
}

fn default_data_dir() -> PathBuf {
    std::env::home_dir()
        .filter(|dir| dir.is_absolute())
        .unwrap_or_else(std::env::temp_dir)
        .join(".meridian")
}

impl Default for VideoWorkerConfig {
    fn default() -> Self {
        Self {
            node_bin: "node".to_string(),
            worker_entry: "workers/video-node/src/index.ts".to_string(),
            data_dir: default_data_dir(),
            render_concurrency_limit: 2,
        }
    }
}

/// Maps a transport failure onto the SDK error surface.
///
/// A JSON-RPC `-32602` becomes `StudioError::Validation` so the caller can
/// distinguish "the tool arguments were wrong" from "the worker is down".
pub(crate) fn bridge_error(err: TransportError) -> StudioError {
    match &err {
        TransportError::Rpc { code, .. } if *code == protocol::RPC_ERR_INVALID_PARAMS => {
            StudioError::Validation(err.to_string())
        }
        _ => StudioError::Message(err.to_string()),
    }
}

/// Compile-time guard: `VideoStudioBridge` keeps implementing `StudioPlugin`
/// exactly as the SDK declares it (no signature drift between crates).
#[allow(dead_code)]
fn _assert_plugin_impl(bridge: &VideoStudioBridge) -> &dyn StudioPlugin {
    bridge
}

#[cfg(test)]
mod verification;

#[cfg(test)]
mod tests {
    use super::*;
    use os_studio_sdk::{
        ConcurrencyMode, PrepareWorkspaceReq, StudioContextBlock, StudioSessionCtx, ToolCall,
        ToolDef, ToolResult, WorkspaceHandle,
    };
    use serde_json::Value;

    #[test]
    fn default_config_matches_the_worker_entry() {
        let cfg = VideoWorkerConfig::default();
        assert_eq!(cfg.node_bin, "node");
        assert_eq!(cfg.worker_entry, "workers/video-node/src/index.ts");
        assert_eq!(cfg.render_concurrency_limit, 2);
        assert_eq!(clamp_render_limit(cfg.render_concurrency_limit), 2);
    }

    #[test]
    fn config_roundtrips_through_json() {
        let cfg = VideoWorkerConfig::default();
        let json = serde_json::to_string(&cfg).expect("serialize");
        let back: VideoWorkerConfig = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back.node_bin, cfg.node_bin);
        assert_eq!(back.worker_entry, cfg.worker_entry);
        assert_eq!(back.render_concurrency_limit, cfg.render_concurrency_limit);
        assert_eq!(back.data_dir, cfg.data_dir);
        let mut old = serde_json::to_value(&cfg).unwrap();
        old.as_object_mut().unwrap().remove("data_dir");
        assert_eq!(
            serde_json::from_value::<VideoWorkerConfig>(old)
                .unwrap()
                .data_dir,
            cfg.data_dir
        );
    }

    #[test]
    fn invalid_params_map_to_validation_errors() {
        let err = bridge_error(TransportError::Rpc {
            code: protocol::RPC_ERR_INVALID_PARAMS,
            message: "expected non-empty string for `node`".into(),
        });
        assert!(matches!(err, StudioError::Validation(_)));

        let err = bridge_error(TransportError::Rpc {
            code: protocol::RPC_ERR_METHOD_NOT_FOUND,
            message: "method not found".into(),
        });
        assert!(matches!(err, StudioError::Message(_)));

        let err = bridge_error(TransportError::Timeout("slow".into()));
        assert!(matches!(err, StudioError::Message(_)));
    }

    #[test]
    fn manifest_cost_unit_label_is_valid_utf8() {
        let manifest =
            VideoStudioBridge::unavailable(VideoWorkerConfig::default(), "test").manifest();
        let label = manifest.cost_unit_label.expect("label");
        assert_eq!(label, "成片导出");
        assert_eq!(label.chars().count(), 4);
        // Round-trip through JSON to prove the bytes are well-formed UTF-8.
        let encoded = serde_json::to_string(&label).expect("encode");
        let decoded: String = serde_json::from_str(&encoded).expect("decode");
        assert_eq!(decoded, label);
        assert!(!decoded.contains('\u{FFFD}'), "mojibake replacement char");
    }

    #[test]
    fn plugin_trait_object_is_usable() {
        let bridge = VideoStudioBridge::unavailable(VideoWorkerConfig::default(), "test");
        let plugin: &dyn StudioPlugin = &bridge;
        assert_eq!(plugin.manifest().id, "video");
        assert_eq!(
            plugin.manifest().concurrency_mode,
            ConcurrencyMode::ResourceLease
        );
    }

    #[test]
    fn session_context_helpers_are_available() {
        // Guards against accidental removal of the SDK types used by hosts.
        let ctx = StudioSessionCtx {
            studio_id: "video".into(),
            workspace_id: "ws".into(),
            root_path: std::path::PathBuf::from("/p"),
            thread_id: "t".into(),
            role_id: "r".into(),
            focus_json: Some(Value::Null),
        };
        assert_eq!(ctx.studio_id, "video");
        assert!(ctx.focus_json.is_some());

        let block = StudioContextBlock {
            guide: "g".into(),
            state: "s".into(),
            state_hash: "h".into(),
        };
        assert_eq!(block.state_hash, "h");

        let def = ToolDef {
            name: "vw_workspace_scan".into(),
            description: "d".into(),
            parameters_schema: Value::Null,
            is_write: false,
            is_concurrency_safe: true,
        };
        assert!(!def.is_write);

        let call = ToolCall {
            call_id: "c".into(),
            name: "vw_workspace_scan".into(),
            arguments: Value::Null,
        };
        assert_eq!(call.call_id, "c");

        let result = ToolResult {
            ok: true,
            content: vec![],
            wrote_targets: vec![],
        };
        assert!(result.ok);

        let handle = WorkspaceHandle {
            handle_id: "video:ws".into(),
            effective_cwd: std::path::PathBuf::from("/p"),
            isolation_ref: "ws".into(),
        };
        assert_eq!(handle.isolation_ref, "ws");

        let req = PrepareWorkspaceReq {
            workspace_id: "ws".into(),
            root_path: std::path::PathBuf::from("/p"),
            thread_id: "t".into(),
            role_id: "r".into(),
        };
        assert_eq!(req.thread_id, "t");
    }
}
