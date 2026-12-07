//! Video Studio runs local tools in Rust and starts one Remotion child per export.
//! The bridge is native + one-shot `remotion-runner.ts`; there is no long-lived
//! control worker transport.

mod media_gen;
mod native;
pub mod plugin;
pub mod protocol;
pub mod render_gate;
mod render_jobs;
mod runner;
pub mod tools;

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::Duration;

pub use media_gen::{VoiceAssetResolver, VoiceAssetSample};
pub use plugin::{ExecutionMode, VideoStudioBridge};
pub use protocol::{
    CodecError, JsonRpcErrorObject, JsonRpcId, JsonRpcRequest, JsonRpcResponse,
    RENDER_PROTOCOL_VERSION, RenderJobRecord, RenderJobSpec, RenderJobStatus, RenderQueueStats,
    WorkerManifest,
};
pub use render_gate::{RenderGate, RenderGateStats, clamp_render_limit};
pub use render_jobs::{MAX_HISTORY, MAX_QUEUED, MediaJobRecorder};
pub use runner::{ProcessRenderRunner, RenderRunner};

/// Default per-job render timeout.
pub const DEFAULT_RENDER_TIMEOUT: Duration = Duration::from_secs(15 * 60);

fn default_render_timeout() -> Duration {
    DEFAULT_RENDER_TIMEOUT
}

/// Storage, concurrency and executable locations supplied by the host.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VideoWorkerConfig {
    /// `node` executable (name or absolute path).
    pub node_bin: String,
    /// One-shot worker entry point. Legacy `index.ts` settings resolve to its sibling runner.
    pub worker_entry: String,
    /// Host-owned storage for imports, render staging, and the per-workspace trash ledger.
    #[serde(default = "default_data_dir")]
    pub data_dir: PathBuf,
    /// Requested Remotion render concurrency; clamped into `1..=2` by the gate.
    pub render_concurrency_limit: usize,
    /// Per-job timeout. The whole child process tree is reaped on expiry.
    #[serde(default = "default_render_timeout")]
    pub render_timeout: Duration,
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
            worker_entry: "workers/video-node/src/remotion-runner.ts".to_string(),
            data_dir: default_data_dir(),
            render_concurrency_limit: 2,
            render_timeout: DEFAULT_RENDER_TIMEOUT,
        }
    }
}

#[cfg(test)]
mod verification;

#[cfg(test)]
mod tests {
    use super::*;
    use os_studio_sdk::{
        ConcurrencyMode, PrepareWorkspaceReq, StudioContextBlock, StudioPlugin, StudioSessionCtx,
        ToolCall, ToolDef, ToolResult, WorkspaceHandle,
    };
    use serde_json::Value;

    #[test]
    fn default_config_matches_the_one_shot_runner() {
        let cfg = VideoWorkerConfig::default();
        assert_eq!(cfg.node_bin, "node");
        assert_eq!(
            cfg.worker_entry,
            "workers/video-node/src/remotion-runner.ts"
        );
        assert_eq!(cfg.render_concurrency_limit, 2);
        assert_eq!(cfg.render_timeout, DEFAULT_RENDER_TIMEOUT);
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
        assert_eq!(back.render_timeout, cfg.render_timeout);
        assert_eq!(back.data_dir, cfg.data_dir);
        let mut old = serde_json::to_value(&cfg).unwrap();
        old.as_object_mut().unwrap().remove("data_dir");
        old.as_object_mut().unwrap().remove("render_timeout");
        let back = serde_json::from_value::<VideoWorkerConfig>(old).unwrap();
        assert_eq!(back.data_dir, cfg.data_dir);
        assert_eq!(back.render_timeout, DEFAULT_RENDER_TIMEOUT);
    }

    #[test]
    fn manifest_cost_unit_label_is_valid_utf8() {
        let manifest = VideoStudioBridge::new(VideoWorkerConfig::default()).manifest();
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
        let bridge = VideoStudioBridge::new(VideoWorkerConfig::default());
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
            workspace_released: false,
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
