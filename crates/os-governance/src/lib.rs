//! Personal company governance: ResourceLease, WorkerRegistry, workflow phase gates,
//! distilled SOP methods, role routing fallback chains, and the CEO Attention Queue.

use async_trait::async_trait;
use os_core::OsError;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LeaseHandle {
    #[serde(default)]
    pub lease_generation: u64,
    pub lease_key: String,
    pub holder_thread: String,
    pub studio_id: String,
    pub acquired_at_ms: i64,
    pub heartbeat_at_ms: i64,
    pub expires_at_ms: i64,
}

pub type ResourceLease = LeaseHandle;

impl From<&LeaseHandle> for os_db::ResourceLease {
    fn from(handle: &LeaseHandle) -> Self {
        Self {
            lease_key: handle.lease_key.clone(),
            holder_thread: handle.holder_thread.clone(),
            studio_id: handle.studio_id.clone(),
            acquired_at_ms: handle.acquired_at_ms,
            heartbeat_at_ms: handle.heartbeat_at_ms,
            expires_at_ms: handle.expires_at_ms,
        }
    }
}

impl LeaseHandle {
    /// Returns `true` when the lease has reached or passed `now_ms`.
    #[must_use]
    pub fn is_expired_at(&self, now_ms: i64) -> bool {
        self.expires_at_ms <= now_ms
    }
}

#[async_trait]
pub trait LeaseManager: Send + Sync {
    async fn acquire(
        &self,
        lease_key: &str,
        holder_thread: &str,
        studio_id: &str,
        ttl_ms: i64,
    ) -> Result<LeaseHandle, OsError>;
    async fn renew(&self, lease: &LeaseHandle, ttl_ms: i64) -> Result<(), OsError>;
    async fn release_handle(&self, lease: &LeaseHandle) -> Result<(), OsError>;
    async fn release_all_for_thread(&self, holder_thread: &str) -> Result<usize, OsError>;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttentionKind {
    Approval,
    AskUser,
    PhaseGate,
    AmbiguousAlert,
    MergeConflict,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AttentionItem {
    pub id: String,
    pub studio_id: String,
    pub workspace_id: String,
    pub thread_id: Option<String>,
    pub kind: AttentionKind,
    pub priority: i32,
    pub summary: String,
    pub payload_json: Value,
    pub status: String,
    pub created_at_ms: i64,
}

#[async_trait]
pub trait AttentionQueue: Send + Sync {
    async fn enqueue(&self, item: AttentionItem) -> Result<(), OsError>;
    async fn resolve(&self, id: &str, resolution: Value) -> Result<(), OsError>;
    async fn list_pending(&self) -> Result<Vec<AttentionItem>, OsError>;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowGateDecision {
    Allow,
    AwaitHumanConfirm { reason: String },
    Blocked { reason: String },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RoleRoute {
    pub role_id: String,
    pub studio_id: String,
    pub primary_pool_id: String,
    pub fallback_pool_ids: Vec<String>,
}

pub mod attention;
pub mod budget;
pub mod lease;
pub mod playbooks;
pub mod roles;
pub mod route;
pub mod sop;
pub mod util;
pub mod workflow;

pub use attention::{
    ATTENTION_STATUS_PENDING, ATTENTION_STATUS_RESOLVED, SqliteAttentionQueue,
    resolve_attention_and_apply,
};
pub use budget::{
    account_budget_at, account_budgets_at, check_account_budget, check_account_budget_at,
    record_account_spend, set_account_circuit_breaker,
};
pub use lease::{
    DEFAULT_LEASE_HEARTBEAT_MS, DEFAULT_LEASE_TTL_MS, LEASE_DEFAULT_TTL_MS,
    LEASE_HEARTBEAT_INTERVAL_MS, SqliteLeaseManager, scoped_lease_key,
};
pub use playbooks::{
    MethodStepDiff, StepChange, diff_method_versions, publish_method_version,
    rollback_method_version, seed_playbook_defaults,
};
pub use roles::{
    ResolvedRoleBinding, RoleBindingLevel, RoleBindingRequest, RoleOverride, resolve_role_binding,
};
pub use route::SqliteRoleRouteTable;
pub use sop::{
    RedactedText, SopCommitPreview, SopCommitResult, SopDiffSummary, SopDistiller, SopDraft,
    SopLineChange, SopLineDiff, SopMethod, SopMethodRecord,
};
pub use util::{current_time_ms, now_ms};
pub use workflow::{
    GateEvaluationRequest, GateEvaluator, GateSpec, LivePlan, MAX_LIVE_PLAN_STEPS,
    MIN_LIVE_PLAN_STEPS, WORKFLOW_STEP_BLOCKED, WORKFLOW_STEP_DONE, WORKFLOW_STEP_IN_PROGRESS,
    WORKFLOW_STEP_PENDING, WorkflowEngine, WorkflowRecord, WorkflowState, WorkflowStep,
    evaluate_gate_decision, validate_live_plan, validate_workflow_record,
};

#[cfg(test)]
mod tests;
