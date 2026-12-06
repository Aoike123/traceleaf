//! Self-contained CFO telemetry engine: 100-dot context breakdown, streaming tok/s,
//! multi-tier pricing, Ridge WLS + LOOCV quota cycle calibration, and 4-level cost attribution.

use async_trait::async_trait;
use os_core::OsError;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ContextBreakdown {
    pub context_window: u64,
    pub total_tokens: u64,
    pub system_prompt: u64,
    pub studio_guide: u64,
    pub studio_state: u64,
    pub tools_schema: u64,
    pub skills_sop: u64,
    pub subagents: u64,
    pub chat_history: u64,
    pub tool_results: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CostSource {
    PoolOverride,
    ListPrice,
    ProviderHeader,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallPurpose {
    Main,
    Subagent,
    Prefill,
    Compaction,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LlmCallTelemetry {
    pub id: String,
    pub dedupe_key: String,
    pub workspace_id: String,
    pub studio_id: String,
    pub thread_id: String,
    pub parent_thread_id: Option<String>,
    pub deliverable_id: Option<String>,
    pub workflow_phase: Option<String>,
    pub purpose: CallPurpose,
    pub track_kind: String,
    pub pool_id: String,
    pub endpoint_id: String,
    pub model: String,
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    /// Follows agy-lens invariant: reasoning_tokens are tracked separately and never double-added into total.
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub ttft_ms: Option<u64>,
    pub stream_duration_ms: Option<u64>,
    pub stream_tok_per_sec: Option<f64>,
    pub context: Option<ContextBreakdown>,
    pub cost_usd: Option<f64>,
    pub cost_source: CostSource,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MediaJobTelemetry {
    pub job_id: String,
    pub workspace_id: String,
    pub studio_id: String,
    pub thread_id: Option<String>,
    pub deliverable_id: Option<String>,
    pub node_id: Option<String>,
    pub pack: String,
    pub operation: String,
    pub pool_id: String,
    pub endpoint_id: String,
    pub driver_id: String,
    pub model: Option<String>,
    pub status: String,
    pub duration_ms: Option<u64>,
    pub cost_usd: Option<f64>,
    pub output_rel_path: Option<String>,
    pub created_at_ms: i64,
    pub finished_at_ms: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct QuotaWindow {
    pub pool_id: String,
    pub endpoint_id: String,
    pub window_kind: String,
    pub remaining_fraction: f64,
    pub resets_at_ms: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct QuotaCycleSnapshot {
    pub id: String,
    pub pool_id: String,
    pub endpoint_id: String,
    pub window_kind: String,
    pub cycle_start_ms: Option<i64>,
    pub resets_at_ms: i64,
    pub ended_at_ms: Option<i64>,
    pub peak_used_fraction: f64,
    pub external_used_fraction: f64,
    pub implied_value_usd: Option<f64>,
    pub frozen: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CalibrationResult {
    pub hypothesis: String,
    pub loocv_improvement: f64,
    pub weights_json: serde_json::Value,
}

#[async_trait]
pub trait TelemetryStore: Send + Sync {
    async fn record_llm_call(&self, call: LlmCallTelemetry) -> Result<(), OsError>;
    async fn record_media_job(&self, job: MediaJobTelemetry) -> Result<(), OsError>;
    async fn record_quota_observation(&self, window: QuotaWindow, observed_at_ms: i64) -> Result<(), OsError>;
}
