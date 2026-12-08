//! Typed wire payloads shared with the video worker.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Version of the Rust bridge <-> one-shot Remotion runner contract.
pub const RENDER_PROTOCOL_VERSION: u32 = 1;

fn default_protocol_version() -> u32 {
    RENDER_PROTOCOL_VERSION
}

/// `RenderJobStatus`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RenderJobStatus {
    /// Waiting for a semaphore slot.
    Queued,
    /// Currently rendering.
    Running,
    /// Finished successfully.
    Completed,
    /// Finished with an error.
    Failed,
    /// Cancelled by the host or by shutdown.
    Cancelled,
}

impl RenderJobStatus {
    /// Wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    /// True when no further transition is possible.
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }
}

/// `RenderJobSpec` — enqueue payload.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct RenderJobSpec {
    /// Contract version sent to `remotion-runner.ts`.
    #[serde(default = "default_protocol_version")]
    pub protocol_version: u32,
    /// Optional caller-supplied job id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    /// Owning workspace id.
    pub workspace_id: String,
    /// Absolute workspace root.
    pub root_path: String,
    /// Remotion composition id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composition_id: Option<String>,
    /// Workspace-relative output path.
    pub output_rel_path: String,
    /// Optional export width in pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u64>,
    /// Optional export height in pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u64>,
    /// Optional export frame rate in frames per second.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fps: Option<f64>,
    /// Requested container (`mp4`, `mov`, or `webm`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    /// Requested video codec for this container.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codec: Option<String>,
    /// Optional deliverable id for cost attribution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deliverable_id: Option<String>,
    /// Host-owned staging file with the container's extension.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staging_output_path: Option<String>,
}

/// `RenderJobRecord`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RenderJobRecord {
    /// Job id.
    pub job_id: String,
    /// Workspace id.
    pub workspace_id: String,
    /// Workspace root.
    pub root_path: String,
    /// Resolved composition id.
    pub composition_id: String,
    /// Workspace-relative output path.
    pub output_rel_path: String,
    /// Optional deliverable id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deliverable_id: Option<String>,
    /// Current status.
    pub status: RenderJobStatus,
    /// Creation timestamp (epoch millis).
    pub created_at_ms: i64,
    /// Start timestamp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at_ms: Option<i64>,
    /// Finish timestamp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at_ms: Option<i64>,
    /// Failure reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Absolute output path once completed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_path: Option<String>,
}

/// `RenderQueueStats`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RenderQueueStats {
    /// Clamped concurrency limit (`1..=2`).
    pub limit: u32,
    /// Currently rendering jobs.
    pub active: u32,
    /// Jobs waiting for a slot.
    pub queued: u32,
    /// Successfully completed jobs.
    pub completed: u32,
    /// Failed jobs.
    pub failed: u32,
    /// Highest observed `active`.
    pub peak_active: u32,
}

/// `WorkspaceScanSummary` — mirrors `workspace-scanner.ts`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspaceScanSummary {
    /// Resolved root path.
    pub root_path: String,
    /// Whether `canvas.json` exists.
    pub has_canvas: bool,
    /// Number of scanned files.
    pub total_files: u64,
    /// Whether the scan hit `MAX_SCAN_ENTRIES`.
    pub truncated: bool,
    /// Extension histogram.
    #[serde(default)]
    pub by_extension: Map<String, Value>,
    /// First N relative paths.
    #[serde(default)]
    pub sample_files: Vec<String>,
    /// 16-char state hash.
    pub state_hash: String,
}

/// Envelope returned by `render/enqueue` and `render/status`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RenderStatusEnvelope {
    /// Single job (when `job_id` was supplied).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<RenderJobRecord>,
    /// All jobs (when no `job_id` was supplied).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jobs: Option<Vec<RenderJobRecord>>,
    /// Queue stats.
    pub stats: RenderQueueStats,
}

/// `worker/health` result.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkerHealth {
    /// Always `true` on a healthy worker.
    pub ok: bool,
    /// Missing or unusable export runtime artifacts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<String>,
    /// Worker package name.
    pub worker: String,
    /// Worker version.
    pub version: String,
    /// `process.version`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    /// Built-in driver ids.
    #[serde(default)]
    pub driver_ids: Vec<String>,
    /// Render queue stats.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub render: Option<RenderQueueStats>,
}
