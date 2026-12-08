//! Studio plugin trait and ordered plugin registry.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::Value;

use crate::lifecycle::join_all_until_deadline;
use crate::{
    PrepareWorkspaceReq, StudioCapabilities, StudioContextBlock, StudioDescriptor, StudioError,
    StudioManifest, StudioSessionCtx, ToolCall, ToolDef, ToolResult, WorkspaceHandle,
};

/// A studio advertises tools for a session and verifies the targets its writes report.
/// The host resolves lease keys before dispatch and uses the workspace handle for isolation.
#[async_trait]
pub trait StudioPlugin: Send + Sync {
    fn manifest(&self) -> StudioManifest;

    fn capabilities(&self) -> StudioCapabilities {
        StudioCapabilities::default()
    }

    async fn list_tools(&self, ctx: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError>;
    async fn call_tool(
        &self,
        ctx: &StudioSessionCtx,
        call: ToolCall,
    ) -> Result<ToolResult, StudioError>;
    async fn cancel_tool(
        &self,
        _ctx: &StudioSessionCtx,
        _call_id: &str,
    ) -> Result<(), StudioError> {
        Ok(())
    }
    async fn render_context(
        &self,
        ctx: &StudioSessionCtx,
    ) -> Result<StudioContextBlock, StudioError>;

    fn resolve_lease_keys(&self, tool: &str, args: &Value) -> Vec<String>;

    /// Normalize a resource key before the host checks for lease conflicts.
    fn normalize_lease_key(&self, _root_path: &Path, key: &str) -> Result<String, StudioError> {
        Ok(key.to_owned())
    }

    /// Validate the category-specific contents of an asset before storage.
    fn validate_asset(&self, _category: &str, _payload: &Value) -> Result<(), StudioError> {
        Ok(())
    }

    async fn verify_edits(
        &self,
        ctx: &StudioSessionCtx,
        targets: &[String],
    ) -> Result<Vec<String>, StudioError>;

    async fn prepare_workspace(
        &self,
        req: PrepareWorkspaceReq,
    ) -> Result<WorkspaceHandle, StudioError>;
    async fn release_workspace(&self, handle_id: &str) -> Result<(), StudioError>;

    async fn shutdown(&self) -> Result<(), StudioError> {
        Ok(())
    }
}

/// Result of a bounded [`StudioRegistry::shutdown_all_with_timeout`] sweep.
#[derive(Debug, Default)]
pub struct ShutdownReport {
    pub completed_plugins: Vec<String>,
    pub timed_out_plugins: Vec<String>,
    pub errors: Vec<(String, StudioError)>,
}

/// Ordered registry of mounted studio plugins keyed by `manifest().id`.
#[derive(Clone, Default)]
pub struct StudioRegistry {
    order: Vec<String>,
    plugins: HashMap<String, Arc<dyn StudioPlugin>>,
}

impl StudioRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn try_register(&mut self, plugin: Arc<dyn StudioPlugin>) -> Result<(), StudioError> {
        let id = plugin.manifest().id;
        if self.plugins.contains_key(&id) {
            return Err(StudioError::Validation(format!(
                "duplicate studio ID `{id}`"
            )));
        }
        self.order.push(id.clone());
        self.plugins.insert(id, plugin);
        Ok(())
    }

    pub fn register(&mut self, plugin: Arc<dyn StudioPlugin>) {
        let id = plugin.manifest().id;
        if !self.plugins.contains_key(&id) {
            self.order.push(id.clone());
        }
        self.plugins.insert(id, plugin);
    }

    #[must_use]
    pub fn get(&self, studio_id: &str) -> Option<Arc<dyn StudioPlugin>> {
        self.plugins.get(studio_id).cloned()
    }

    #[must_use]
    pub fn manifests(&self) -> Vec<StudioManifest> {
        self.order
            .iter()
            .filter_map(|id| self.plugins.get(id).map(|p| p.manifest()))
            .collect()
    }

    #[must_use]
    pub fn descriptors(&self) -> Vec<StudioDescriptor> {
        self.order
            .iter()
            .filter_map(|id| {
                self.plugins.get(id).map(|p| StudioDescriptor {
                    manifest: p.manifest(),
                    capabilities: p.capabilities(),
                })
            })
            .collect()
    }

    #[must_use]
    pub fn as_map(&self) -> &HashMap<String, Arc<dyn StudioPlugin>> {
        &self.plugins
    }

    pub async fn shutdown_all(&self) -> Vec<(String, StudioError)> {
        let mut errors = Vec::new();
        for id in &self.order {
            if let Some(plugin) = self.plugins.get(id)
                && let Err(err) = plugin.shutdown().await
            {
                errors.push((id.clone(), err));
            }
        }
        errors
    }

    /// Shuts down all registered plugins concurrently under a single bounded timeout,
    /// ensuring one hung plugin never stalls subsequent plugins or exceeds `timeout`.
    pub async fn shutdown_all_with_timeout(&self, timeout: Duration) -> ShutdownReport {
        let deadline = Instant::now()
            .checked_add(timeout)
            .unwrap_or_else(Instant::now);
        self.shutdown_all_until(deadline).await
    }

    pub async fn shutdown_all_until(&self, deadline: Instant) -> ShutdownReport {
        let timeout = deadline.saturating_duration_since(Instant::now());
        let tasks = self
            .order
            .iter()
            .filter_map(|id| {
                self.plugins
                    .get(id)
                    .map(|plugin| (id.clone(), plugin.shutdown()))
            })
            .collect();

        let outcomes = join_all_until_deadline(deadline, tasks).await;
        let mut outcome_map: HashMap<String, Option<Result<(), StudioError>>> =
            outcomes.into_iter().collect();

        let mut report = ShutdownReport::default();
        for id in &self.order {
            let Some(entry) = outcome_map.remove(id) else {
                continue;
            };
            match entry {
                Some(Ok(())) => report.completed_plugins.push(id.clone()),
                Some(Err(err)) => report.errors.push((id.clone(), err)),
                None => {
                    report.timed_out_plugins.push(id.clone());
                    report.errors.push((
                        id.clone(),
                        StudioError::Message(format!(
                            "plugin `{id}` shutdown timed out after {}ms",
                            timeout.as_millis()
                        )),
                    ));
                }
            }
        }
        report
    }
}
