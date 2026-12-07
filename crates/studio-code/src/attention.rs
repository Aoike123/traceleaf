//! Outbound port for the CEO Attention Queue.
//!
//! `studio-code` must not depend on `os-db` (which owns the real queue implementation),
//! so the plugin takes an injectable, object-safe port. When no port is installed the
//! plugin degrades to a no-op and *returns* the items it would have raised, so callers
//! can still surface conflicts in the tool payload.

use std::sync::{Arc, Mutex};

use os_governance::{AttentionItem, AttentionKind};
use os_studio_sdk::StudioError;

/// Object-safe sink for governance attention items.
pub trait AttentionPort: Send + Sync {
    /// Persists one attention item.
    fn enqueue(&self, item: AttentionItem) -> Result<(), StudioError>;
}

/// Discards every item (default when the host installs no real queue).
#[derive(Clone, Copy, Debug, Default)]
pub struct NullAttention;

impl AttentionPort for NullAttention {
    fn enqueue(&self, _item: AttentionItem) -> Result<(), StudioError> {
        Ok(())
    }
}

/// In-memory port used by tests and by hosts that only need a record of raised items.
#[derive(Clone, Debug, Default)]
pub struct RecordingAttention {
    items: Arc<Mutex<Vec<AttentionItem>>>,
}

impl RecordingAttention {
    /// Creates an empty recorder.
    pub fn new() -> Self {
        Self::default()
    }

    /// Snapshot of every item recorded so far.
    pub fn items(&self) -> Vec<AttentionItem> {
        match self.items.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Number of recorded items.
    pub fn len(&self) -> usize {
        self.items().len()
    }

    /// True when nothing has been recorded.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl AttentionPort for RecordingAttention {
    fn enqueue(&self, item: AttentionItem) -> Result<(), StudioError> {
        let mut guard = self
            .items
            .lock()
            .map_err(|_| StudioError::Message("attention recorder poisoned".to_string()))?;
        guard.push(item);
        Ok(())
    }
}

/// Value-shape builder for a merge-conflict attention item.
///
/// Mirrors `os_governance::AttentionItem` (which owns the DB schema) without
/// requiring `os-db` here.
#[derive(Clone, Debug)]
pub struct MergeConflictReport {
    /// Stable id, e.g. `code:merge:wt-1`.
    pub(crate) id: String,
    /// Studio id (`code`).
    pub(crate) studio_id: String,
    /// Workspace id the worktree belongs to.
    pub(crate) workspace_id: String,
    /// Thread that owns the worktree.
    pub(crate) thread_id: String,
    /// Branch being merged into.
    pub(crate) target_branch: String,
    /// Branch carrying the work.
    pub(crate) source_branch: String,
    /// Conflicted repository-relative paths.
    pub(crate) conflicts: Vec<String>,
    /// Creation timestamp (epoch millis).
    pub(crate) created_at_ms: i64,
}

impl MergeConflictReport {
    /// Converts into the governance item shape.
    pub fn to_attention_item(&self) -> AttentionItem {
        AttentionItem {
            id: self.id.clone(),
            studio_id: self.studio_id.clone(),
            workspace_id: self.workspace_id.clone(),
            thread_id: Some(self.thread_id.clone()),
            kind: AttentionKind::MergeConflict,
            priority: 80,
            summary: format!(
                "代码部合流冲突：{} → {}（{} 个文件）",
                self.source_branch,
                self.target_branch,
                self.conflicts.len()
            ),
            payload_json: serde_json::json!({
                "target_branch": self.target_branch,
                "source_branch": self.source_branch,
                "conflicts": self.conflicts,
                "studio_id": self.studio_id,
                "workspace_id": self.workspace_id,
                "thread_id": self.thread_id,
            }),
            status: "pending".to_string(),
            created_at_ms: self.created_at_ms,
        }
    }

    /// Serializes for tool payloads.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "id": self.id,
            "kind": "merge_conflict",
            "target_branch": self.target_branch,
            "source_branch": self.source_branch,
            "conflicts": self.conflicts,
            "created_at_ms": self.created_at_ms,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> MergeConflictReport {
        MergeConflictReport {
            id: "code:merge:wt-1".into(),
            studio_id: "code".into(),
            workspace_id: "ws-1".into(),
            thread_id: "thr-1".into(),
            target_branch: "main".into(),
            source_branch: "meridian/wt/thr-1".into(),
            conflicts: vec!["src/a.rs".into()],
            created_at_ms: 42,
        }
    }

    #[test]
    fn report_maps_to_merge_conflict_attention_item() {
        let item = sample().to_attention_item();
        assert_eq!(item.kind, AttentionKind::MergeConflict);
        assert_eq!(item.priority, 80);
        assert_eq!(item.status, "pending");
        assert_eq!(item.thread_id.as_deref(), Some("thr-1"));
        assert_eq!(item.payload_json["conflicts"][0], "src/a.rs");
        assert!(item.summary.contains("meridian/wt/thr-1"));
    }

    #[test]
    fn recording_port_collects_items() {
        let port = RecordingAttention::new();
        assert!(port.is_empty());
        port.enqueue(sample().to_attention_item()).unwrap();
        assert_eq!(port.len(), 1);
        assert_eq!(port.items()[0].kind, AttentionKind::MergeConflict);
    }

    #[test]
    fn null_port_accepts_everything() {
        let port = NullAttention;
        assert!(port.enqueue(sample().to_attention_item()).is_ok());
    }
}
