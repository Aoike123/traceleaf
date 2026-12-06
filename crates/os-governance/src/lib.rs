//! Personal company governance: ResourceLease, WorkerRegistry, workflow phase gates,
//! distilled SOP methods, role routing fallback chains, and the CEO Attention Queue.

use async_trait::async_trait;
use os_core::OsError;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResourceLease {
    pub lease_key: String,
    pub holder_thread: String,
    pub studio_id: String,
    pub acquired_at_ms: i64,
    pub heartbeat_at_ms: i64,
    pub expires_at_ms: i64,
}

#[async_trait]
pub trait LeaseManager: Send + Sync {
    async fn acquire(
        &self,
        lease_key: &str,
        holder_thread: &str,
        studio_id: &str,
        ttl_ms: i64,
    ) -> Result<ResourceLease, OsError>;
    async fn heartbeat(&self, lease_key: &str, holder_thread: &str, ttl_ms: i64) -> Result<(), OsError>;
    async fn release(&self, lease_key: &str, holder_thread: &str) -> Result<(), OsError>;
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
    pub thread_id: String,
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
