//! Active turn state, queued jobs, worker handoff payloads, and telemetry/event helpers.

use super::{thread_cache::Node, workspace::WorkspaceBinding};
use crate::{
    CanonicalMessage, CanonicalTranscript, ExecutionTrack, RuntimeError, RuntimeEvent,
    SteerMessage, TurnInput, context::ContextSections, error, id, now_ms, redaction::Redactor,
    wire,
};
use os_studio_sdk::{StudioSessionCtx, ToolCall, ToolResult};
use os_telemetry::{CallPurpose, CostSource, LlmCallTelemetry, TelemetryStore};
use std::{collections::HashSet, time::Instant};
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;

pub(crate) struct Turn {
    pub(crate) workspace: Option<WorkspaceBinding>,
    pub(crate) ctx: StudioSessionCtx,
    pub(crate) redactor: Redactor,
    pub(crate) id: String,
    pub(crate) parent: Option<String>,
    pub(crate) events: broadcast::Sender<RuntimeEvent>,
    pub(crate) cancel: CancellationToken,
    // A user cancellation can drain an already dispatched write up to the turn deadline.
    pub(super) deadline_expired: CancellationToken,
    pub(crate) steers: mpsc::Receiver<SteerMessage>,
    pub(crate) allowlist: Option<HashSet<String>>,
    pub(crate) last_endpoint_id: Option<String>,
    pub(super) system_prompt: String,
    pub(super) skills_sop: String,
    pub(super) subagents: String,
}

impl Turn {
    pub(crate) fn sections<'a>(&'a self, guide: &'a str, state: &'a str) -> ContextSections<'a> {
        ContextSections {
            system_prompt: &self.system_prompt,
            studio_guide: guide,
            studio_state: state,
            skills_sop: &self.skills_sop,
            subagents: &self.subagents,
        }
    }

    pub(crate) fn emit(&self, event: RuntimeEvent) {
        let _ = self.events.send(event);
    }

    pub(crate) fn usage_call(
        &self,
        key: String,
        track: &str,
        pool: &str,
        endpoint: &str,
        model: &str,
        usage: &wire::Usage,
    ) -> LlmCallTelemetry {
        LlmCallTelemetry {
            id: key.clone(),
            dedupe_key: key,
            workspace_id: self.ctx.workspace_id.clone(),
            studio_id: self.ctx.studio_id.clone(),
            thread_id: self.ctx.thread_id.clone(),
            parent_thread_id: self.parent.clone(),
            deliverable_id: None,
            workflow_phase: None,
            purpose: CallPurpose::Main,
            track_kind: track.into(),
            pool_id: pool.into(),
            endpoint_id: endpoint.into(),
            model: model.into(),
            input_tokens: usage.input,
            cache_read_tokens: usage.cache_read,
            cache_write_tokens: usage.cache_write,
            output_tokens: usage.output,
            reasoning_tokens: usage.reasoning,
            ttft_ms: None,
            stream_duration_ms: None,
            stream_tok_per_sec: None,
            context: None,
            cost_usd: None,
            cost_source: CostSource::Unknown,
            created_at_ms: now_ms(),
        }
    }

    pub(crate) async fn record_usage(
        &self,
        store: &dyn TelemetryStore,
        call: LlmCallTelemetry,
    ) -> Result<(), RuntimeError> {
        store.record_llm_call(call.clone()).await.map_err(error)?;
        self.emit(RuntimeEvent::UsageRecorded {
            call: Box::new(call),
        });
        Ok(())
    }

    pub(crate) fn failover(&self, from_endpoint: String, to_endpoint: String, reason: String) {
        self.emit(RuntimeEvent::PoolFailover {
            thread_id: self.ctx.thread_id.clone(),
            from_endpoint,
            to_endpoint,
            reason: self.redactor.text(&reason),
        });
    }

    pub(crate) fn allowed(&self, name: &str) -> bool {
        self.allowlist.as_ref().is_some_and(|a| a.contains(name))
    }

    pub(crate) fn drain_steers(&mut self, history: &mut CanonicalTranscript) -> bool {
        let mut any = false;
        while let Ok(message) = self.steers.try_recv() {
            history.user(self.redactor.text(&message.text));
            any = true;
        }
        any
    }

    pub(crate) fn tool_started(&self, call: &ToolCall) {
        let safe_call = self.redactor.call(call);
        self.emit(RuntimeEvent::ToolCallStarted {
            thread_id: self.ctx.thread_id.clone(),
            turn_id: self.id.clone(),
            call_id: safe_call.call_id.clone(),
            tool: safe_call.name.clone(),
            args_preview: safe_call.arguments.to_string().chars().take(256).collect(),
        });
    }

    pub(crate) fn tool_finished(&self, call: &ToolCall, result: &ToolResult, start: Instant) {
        let safe_call = self.redactor.call(call);
        self.emit(RuntimeEvent::ToolCallFinished {
            thread_id: self.ctx.thread_id.clone(),
            turn_id: self.id.clone(),
            call_id: safe_call.call_id,
            tool: safe_call.name,
            wrote_targets: result
                .wrote_targets
                .iter()
                .map(|s| self.redactor.text(s))
                .collect(),
            duration_ms: u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX),
            ok: result.ok,
        });
    }
}

pub(super) struct Job {
    pub(super) id: String,
    pub(super) user_node_id: String,
    pub(super) input: TurnInput,
}

impl Job {
    pub(super) fn new(input: TurnInput) -> Self {
        Self {
            id: id("turn"),
            user_node_id: id("node"),
            input,
        }
    }

    pub(super) fn user_node(&self) -> Node {
        Node {
            id: self.user_node_id.clone(),
            messages: vec![CanonicalMessage::User {
                text: self.input.text.clone(),
                images: vec![],
            }],
        }
    }
}

pub(super) struct Active {
    pub(super) turn_id: String,
    pub(super) cancel: CancellationToken,
    pub(super) steer: mpsc::Sender<SteerMessage>,
}

pub(super) struct Work {
    pub(super) turn: Turn,
    pub(super) input: TurnInput,
    pub(super) track: ExecutionTrack,
    pub(super) history: CanonicalTranscript,
    pub(super) parent_node_id: Option<String>,
    pub(super) user_node_index: usize,
    pub(super) user_node_id: String,
    pub(super) depth: u8,
}
