//! Child thread spawning, status inspection, and cancellation for delegation tools.

// Rust guideline compliant 2026-10-09

use super::{
    DelegationResolveReq, OrchestratedStudioPlugin,
    await_turn::{
        await_turn_result, build_turn_outcome, ensure_child_ownership, optional_timeout_ms,
    },
    optional_trimmed_str, required_nonempty_str, required_trimmed_str,
};
use crate::{AgentRuntime, AgentRuntimeImpl, CreateThreadSpec, TurnInput};
use os_studio_sdk::{StudioError, StudioSessionCtx, ToolResult};
use serde_json::{Value, json};

impl OrchestratedStudioPlugin {
    pub(super) async fn spawn_child_turn(
        &self,
        runtime: &AgentRuntimeImpl,
        ctx: &StudioSessionCtx,
        args: &Value,
    ) -> Result<(String, String), StudioError> {
        let role_id = required_trimmed_str(args, "role_id")?;
        let prompt = required_nonempty_str(args, "prompt")?;
        let studio_id = optional_trimmed_str(args, "studio_id")?;
        let workspace_id = optional_trimmed_str(args, "workspace_id")?;
        let pool_id = optional_trimmed_str(args, "pool_id")?;
        let model = optional_trimmed_str(args, "model")?;
        let reasoning_effort = optional_trimmed_str(args, "reasoning_effort")?;
        let title = optional_trimmed_str(args, "title")?;
        let employee_id = optional_trimmed_str(args, "employee_id")?;

        let req = DelegationResolveReq {
            role_id,
            studio_id: studio_id.unwrap_or_else(|| ctx.studio_id.clone()),
            workspace_id: workspace_id.unwrap_or_else(|| ctx.workspace_id.clone()),
            pool_id,
            model,
            reasoning_effort,
            parent_thread_id: (!ctx.thread_id.trim().is_empty()).then(|| ctx.thread_id.clone()),
            employee_id,
        };
        let target = crate::native_loop::interruptible(&self.cancel, self.resolver.resolve(&req))
            .await
            .map_err(|e| StudioError::Message(e.to_string()))?;

        let child = runtime
            .create_thread(CreateThreadSpec {
                workspace_id: target.workspace_id,
                studio_id: target.studio_id,
                role_id: target.role_id.clone(),
                title: title.unwrap_or_else(|| format!("Delegate: {}", target.role_id)),
                track: target.track,
                parent_thread_id: Some(ctx.thread_id.clone()),
                employee_id: target.employee_id,
                combo_hub_id: None,
                usage_priority: None,
                usage_priority_explicit: None,
                pinned_pool_id: None,
            })
            .await
            .map_err(|e| StudioError::Message(e.to_string()))?;

        let turn_id = runtime
            .send_turn(
                &child.thread_id,
                TurnInput {
                    text: prompt,
                    image_paths: vec![],
                    focus_json: None,
                },
            )
            .await
            .map_err(|e| StudioError::Message(e.to_string()))?;

        Ok((child.thread_id, turn_id))
    }

    pub(super) async fn delegate_sync(
        &self,
        runtime: &AgentRuntimeImpl,
        ctx: &StudioSessionCtx,
        args: &Value,
    ) -> Result<ToolResult, StudioError> {
        let timeout_ms = optional_timeout_ms(args)?;
        let mut rx = runtime.subscribe();
        let (child_thread_id, turn_id) = self.spawn_child_turn(runtime, ctx, args).await?;
        await_turn_result(
            runtime,
            &mut rx,
            &child_thread_id,
            &turn_id,
            timeout_ms,
            &self.cancel,
        )
        .await
    }

    pub(super) async fn delegate_start(
        &self,
        runtime: &AgentRuntimeImpl,
        ctx: &StudioSessionCtx,
        args: &Value,
    ) -> Result<ToolResult, StudioError> {
        let (child_thread_id, turn_id) = self.spawn_child_turn(runtime, ctx, args).await?;
        Ok(ToolResult {
            ok: true,
            content: vec![json!({
                "child_thread_id": child_thread_id,
                "turn_id": turn_id,
                "status": "running",
            })],
            wrote_targets: vec![],
            workspace_released: false,
        })
    }

    pub(super) async fn delegate_status(
        &self,
        runtime: &AgentRuntimeImpl,
        ctx: &StudioSessionCtx,
        args: &Value,
    ) -> Result<ToolResult, StudioError> {
        let child_thread_id = required_trimmed_str(args, "child_thread_id")?;
        let snap = runtime
            .thread_snapshot(&child_thread_id)
            .await
            .map_err(|e| StudioError::Message(e.to_string()))?;
        ensure_child_ownership(&snap, &ctx.thread_id, &child_thread_id)?;

        let (turn_id, status) = if let Some(tid) = snap.active_turn_id {
            (Some(tid), "running")
        } else if let Some(tid) = snap.queued_turn_ids.first().cloned() {
            (Some(tid), "queued")
        } else if let Some((tid, finish)) = snap.last_turn {
            (Some(tid), finish.as_str())
        } else {
            (None, "idle")
        };
        build_turn_outcome(runtime, &child_thread_id, turn_id.as_deref(), status, true).await
    }

    pub(super) async fn delegate_cancel(
        &self,
        runtime: &AgentRuntimeImpl,
        ctx: &StudioSessionCtx,
        args: &Value,
    ) -> Result<ToolResult, StudioError> {
        let child_thread_id = required_trimmed_str(args, "child_thread_id")?;
        let snap = runtime
            .thread_snapshot(&child_thread_id)
            .await
            .map_err(|e| StudioError::Message(e.to_string()))?;
        ensure_child_ownership(&snap, &ctx.thread_id, &child_thread_id)?;
        runtime
            .cancel(&child_thread_id)
            .await
            .map_err(|e| StudioError::Message(e.to_string()))?;
        Ok(ToolResult {
            ok: true,
            content: vec![json!({
                "child_thread_id": child_thread_id,
                "turn_id": snap.active_turn_id,
                "cancelled": true,
            })],
            wrote_targets: vec![],
            workspace_released: false,
        })
    }
}
