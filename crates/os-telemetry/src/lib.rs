//! Self-contained CFO telemetry engine: 100-dot context breakdown, streaming tok/s,
//! multi-tier pricing, Ridge WLS + LOOCV quota cycle calibration, and 4-level cost attribution.

use async_trait::async_trait;
use os_core::OsError;
use serde::{Deserialize, Serialize};

pub mod calibration;
pub mod context;
pub mod pricing;
pub mod quota;
pub mod store;

pub use calibration::{
    CalibrationMode, CalibrationSegment, ComponentWeights, ExternalFilterResult, ModelCostParts,
    ModelWeight, PoolCalibration, RidgeFit, RidgeSample, calibrate_pool_weights,
    calibrate_pool_weights_with_names, external_used_fraction, filter_external_segments,
    fit_ridge_wls, invert_matrix, solve_linear_system,
};
pub use context::{
    ContextDotAllocation, ContextDotKey, ContextDotKind, ContextDotSegment, ContextWindowMode,
    allocate_context, allocate_context_dots, dynamic_dots, static_dots, total_dots,
};
pub use pricing::{
    CallCostBreakdown, CostRequest, DEFAULT_CACHE_READ_MULTIPLIER, DEFAULT_CACHE_WRITE_MULTIPLIER,
    EffectiveRates, LONG_CONTEXT_THRESHOLD, LongContextTier, ModelPricing, PricingCatalog,
    PricingError, TokenRates, builtin_models,
};
pub use quota::{
    ActivityBucket, ActivityBuckets, ActivityRange, ActivityTotals, CycleDrill, CycleDrillFixture,
    QuotaCycle, QuotaCycleFreezer, QuotaObservation, QuotaObservationSegment, QuotaSegmentKind,
    SegmentKind, TimeRange, activity_bucket, activity_buckets, classify,
    classify_observation_segment, classify_segment, freeze_quota_cycle, segment_observations,
};
pub use store::{
    AttributionBucket, AttributionSummary, CostAttributionBucket, CostAttributionSummary,
    SqliteTelemetryStore,
};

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

impl ContextBreakdown {
    /// Saturating sum of all eight mutually exclusive context buckets.
    pub fn used_tokens(&self) -> u64 {
        u64::try_from(
            u128::from(self.static_tokens()).saturating_add(u128::from(self.dynamic_tokens())),
        )
        .unwrap_or(u64::MAX)
    }

    /// Saturating sum of the six static system/studio/SOP buckets.
    pub fn static_tokens(&self) -> u64 {
        let sum = u128::from(self.system_prompt)
            + u128::from(self.studio_guide)
            + u128::from(self.studio_state)
            + u128::from(self.tools_schema)
            + u128::from(self.skills_sop)
            + u128::from(self.subagents);
        u64::try_from(sum).unwrap_or(u64::MAX)
    }

    /// Saturating sum of conversation history and tool results.
    pub fn dynamic_tokens(&self) -> u64 {
        let sum = u128::from(self.chat_history) + u128::from(self.tool_results);
        u64::try_from(sum).unwrap_or(u64::MAX)
    }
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
    async fn record_quota_observation(
        &self,
        window: QuotaWindow,
        observed_at_ms: i64,
    ) -> Result<(), OsError>;
}

pub(crate) fn finite_non_negative(value: f64) -> f64 {
    if value.is_finite() && value >= 0.0 {
        value
    } else {
        0.0
    }
}

pub(crate) fn clamp_unit_fraction(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

pub(crate) fn round_n(value: f64, digits: i32) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    let factor = 10f64.powi(digits);
    (value * factor).round() / factor
}
