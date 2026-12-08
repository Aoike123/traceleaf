//! Turn execution, adaptive multi-engine rotation, and strict no-retry-after-write enforcement.

// Rust guideline compliant 2026-10-09

use crate::runtime::{
    AgentRuntimeImpl, attachments::user_message, turn::Turn, workspace::WorkspaceBinding,
};
use crate::{
    CanonicalMessage, CanonicalTranscript, DriverFailure, ExecutionTrack, RuntimeError, TurnInput,
    cli_orchestrator::CliRunRequest, error, guardrails::SubagentPolicy, guardrails::TurnGuardrails,
    native_loop, native_loop::NativeRunRequest,
};
use os_pool::EndpointKind;
use os_studio_sdk::{ConcurrencyMode, StudioPlugin};
use std::{
    collections::HashSet,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// Bounded cleanup window after turn deadline cancellation for drivers and tools to unwind.
const POST_TIMEOUT_CLEANUP_GRACE: Duration = Duration::from_secs(10);
/// Upper bound on cross-endpoint failover hops within a single adaptive turn.
const MAX_ADAPTIVE_ROTATIONS: usize = 64;

impl AgentRuntimeImpl {
    pub(super) async fn execute(
        &self,
        turn: &mut Turn,
        input: TurnInput,
        track: &ExecutionTrack,
        history: &mut CanonicalTranscript,
        depth: u8,
    ) -> Result<(), RuntimeError> {
        // Queued turns, late steers and delegated turns each read the settings when they start.
        let guardrails = TurnGuardrails::load(&self.inner.db)
            .await
            .map_err(RuntimeError::from)?;
        let timeout = Duration::from_secs(guardrails.timeout_seconds.into());
        let deadline_expired = turn.deadline_expired.clone();
        let execution = self.run_turn(turn, input, track, history, depth, guardrails);
        tokio::pin!(execution);
        match tokio::time::timeout(timeout, &mut execution).await {
            Ok(result) => result,
            Err(_) => {
                deadline_expired.cancel();
                // Allow drivers a finite grace window to interrupt child processes and release leases.
                let _ = tokio::time::timeout(POST_TIMEOUT_CLEANUP_GRACE, &mut execution).await;
                Err(error(format!(
                    "turn timed out after {} seconds",
                    guardrails.timeout_seconds
                )))
            }
        }
    }

    async fn run_turn(
        &self,
        turn: &mut Turn,
        input: TurnInput,
        track: &ExecutionTrack,
        history: &mut CanonicalTranscript,
        depth: u8,
        guardrails: TurnGuardrails,
    ) -> Result<(), RuntimeError> {
        let cfg = &self.inner.config;
        let baseline = crate::guardrails::load_execution_baseline(&self.inner.db)
            .await
            .map_err(RuntimeError::from)?;
        if !baseline.trim().is_empty() {
            if !turn.system_prompt.is_empty() {
                turn.system_prompt.push('\n');
            }
            turn.system_prompt.push_str(&baseline);
        }
        let base = cfg
            .studios
            .get(&turn.ctx.studio_id)
            .ok_or_else(|| error(format!("unknown studio {}", turn.ctx.studio_id)))?;
        let project = self.workspace_root(&turn.ctx.workspace_id).await?;
        turn.ctx.root_path = project.clone();
        if base.manifest().concurrency_mode == ConcurrencyMode::GitWorktree {
            let mut t = self.thread(&turn.ctx.thread_id).await?;
            if t.workspace.as_ref().is_none_or(|b| b.project != project) {
                t.workspace = Some(WorkspaceBinding::new(project.clone()));
            }
            turn.workspace = t.workspace.clone();
        }
        let studio: Arc<dyn StudioPlugin> = match &cfg.delegation_resolver {
            Some(resolver)
                if guardrails.subagent_policy != SubagentPolicy::Off
                    && depth < cfg.delegation_policy.max_depth
                    && cfg.delegation_policy.role_allowed(&turn.ctx.role_id) =>
            {
                if guardrails.subagent_policy == SubagentPolicy::Always {
                    turn.subagents
                        .push_str("\nUse the available delegation tools for this turn.");
                }
                Arc::new(crate::delegation::OrchestratedStudioPlugin::new(
                    base.clone(),
                    self.weak(),
                    resolver.clone(),
                    cfg.delegation_policy.clone(),
                    depth,
                    turn.cancel.clone(),
                ))
            }
            _ => {
                if guardrails.subagent_policy == SubagentPolicy::Off {
                    turn.subagents.clear();
                }
                base.clone()
            }
        };
        if let Some(binding) = &turn.workspace {
            let defs =
                native_loop::interruptible(&turn.cancel, studio.list_tools(&turn.ctx)).await?;
            crate::scoped_mcp::validate_and_compile_tool_schemas(&defs)?;
            if defs.iter().any(|t| t.is_write && turn.allowed(&t.name)) {
                native_loop::interruptible(&turn.cancel, binding.bind(&mut turn.ctx, &*studio))
                    .await?;
            }
        }
        let mut msg = native_loop::interruptible(
            &turn.cancel,
            user_message(&project, &turn.ctx.root_path, input),
        )
        .await?;
        turn.redactor.message(&mut msg);
        let last = history
            .messages
            .last_mut()
            .ok_or_else(|| error("missing admitted user message"))?;
        *last = msg;

        match track {
            ExecutionTrack::Native {
                pool_id,
                model,
                reasoning_effort,
            } => {
                let has_written = Arc::new(AtomicBool::new(false));
                self.inner
                    .native
                    .run_classified(NativeRunRequest {
                        turn,
                        studio,
                        lease_manager: &self.inner.cli.leases,
                        history,
                        pool_id,
                        model,
                        effort: reasoning_effort.as_deref(),
                        auto_substitute: guardrails.auto_substitute,
                        preferred_endpoint_id: None,
                        initial_excluded: None,
                        has_written,
                        quota_guards: cfg.quota_guards.as_deref(),
                        adaptive_single_pool: false,
                        wire_protocols: Some(&self.inner.wire_protocols),
                    })
                    .await
                    .map_err(DriverFailure::into_runtime_error)
            }
            ExecutionTrack::ExternalCli {
                backend,
                pool_id,
                model,
                reasoning_effort,
            } => {
                let has_written = Arc::new(AtomicBool::new(false));
                self.inner
                    .cli
                    .run_classified(CliRunRequest {
                        turn,
                        studio,
                        drivers: &cfg.cli_drivers,
                        history,
                        telemetry: &*self.inner.native.telemetry,
                        backend: Some(backend),
                        pool: pool_id,
                        model: model.as_deref(),
                        effort: reasoning_effort.as_deref(),
                        guardrails,
                        data_dir: cfg.data_dir.as_deref(),
                        preferred_endpoint_id: None,
                        initial_excluded: None,
                        has_written,
                        quota_guards: cfg.quota_guards.as_deref(),
                        adaptive_single_pool: false,
                    })
                    .await
                    .map_err(DriverFailure::into_runtime_error)
            }
            ExecutionTrack::Adaptive {
                pool_chain,
                model,
                reasoning_effort,
                preferred_cli_backend,
            } => {
                self.run_adaptive(
                    turn,
                    studio,
                    history,
                    guardrails,
                    pool_chain,
                    model.as_deref(),
                    reasoning_effort.as_deref(),
                    preferred_cli_backend.as_ref(),
                )
                .await
            }
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "dispatches adaptive rotation across tracks"
    )]
    async fn run_adaptive(
        &self,
        turn: &mut Turn,
        studio: Arc<dyn StudioPlugin>,
        history: &mut CanonicalTranscript,
        guardrails: TurnGuardrails,
        pool_chain: &[String],
        model: Option<&str>,
        effort: Option<&str>,
        preferred_cli_backend: Option<&os_pool::CliBackend>,
    ) -> Result<(), RuntimeError> {
        if pool_chain.is_empty() {
            return Err(error(
                "adaptive execution track requires a non-empty pool_chain",
            ));
        }
        let cfg = &self.inner.config;
        if pool_chain.len() >= 2
            && let Some(guards) = cfg.quota_guards.as_deref()
        {
            guards.sync_pool_chain(pool_chain);
        }
        let has_written = Arc::new(AtomicBool::new(false));
        let transcript_checkpoint = history.messages.len();
        let vision = history
            .messages
            .iter()
            .any(|m| matches!(m, CanonicalMessage::User { images, .. } if !images.is_empty()));
        let mut excluded = HashSet::new();
        let mut prev_endpoint: Option<(String, String)> = None;

        for _ in 0..MAX_ADAPTIVE_ROTATIONS {
            if turn.cancel.is_cancelled() {
                return Err(error("turn cancelled"));
            }
            let candidate = self
                .inner
                .native
                .pool
                .resolve_adaptive_candidate_for_thread_async(
                    pool_chain,
                    cfg.quota_guards.as_deref(),
                    model,
                    &excluded,
                    preferred_cli_backend,
                    None,
                    Some(&turn.ctx.thread_id),
                    vision,
                )
                .await
                .map_err(error)?;

            if let Some((from_ep, reason)) = prev_endpoint.take() {
                if from_ep != candidate.endpoint_id {
                    history.strip_native_blocks();
                }
                turn.failover(from_ep, candidate.endpoint_id.clone(), reason);
            }

            // Never hold a PoolLease across driver.run() so max_concurrency=1 endpoints cannot self-deadlock.
            let attempt = match &candidate.endpoint_kind {
                EndpointKind::LlmApi { .. } => {
                    self.inner
                        .native
                        .run_classified(NativeRunRequest {
                            turn,
                            studio: studio.clone(),
                            lease_manager: &self.inner.cli.leases,
                            history,
                            pool_id: &candidate.pool_id,
                            model: model.unwrap_or(""),
                            effort,
                            auto_substitute: guardrails.auto_substitute,
                            preferred_endpoint_id: Some(&candidate.endpoint_id),
                            initial_excluded: Some(&excluded),
                            has_written: has_written.clone(),
                            quota_guards: cfg.quota_guards.as_deref(),
                            adaptive_single_pool: true,
                            wire_protocols: Some(&self.inner.wire_protocols),
                        })
                        .await
                }
                EndpointKind::CliOAuth { .. } | EndpointKind::CliDriver { .. } => {
                    self.inner
                        .cli
                        .run_classified(CliRunRequest {
                            turn,
                            studio: studio.clone(),
                            drivers: &cfg.cli_drivers,
                            history,
                            telemetry: &*self.inner.native.telemetry,
                            backend: None,
                            pool: &candidate.pool_id,
                            model,
                            effort,
                            guardrails,
                            data_dir: cfg.data_dir.as_deref(),
                            preferred_endpoint_id: Some(&candidate.endpoint_id),
                            initial_excluded: Some(&excluded),
                            has_written: has_written.clone(),
                            quota_guards: cfg.quota_guards.as_deref(),
                            adaptive_single_pool: true,
                        })
                        .await
                }
                EndpointKind::MediaDriver { .. } => {
                    return Err(error(
                        "adaptive dialogue track cannot dispatch to media driver",
                    ));
                }
            };

            match attempt {
                Ok(()) => return Ok(()),
                Err(DriverFailure::Terminal(err)) => return Err(err),
                Err(DriverFailure::ClaimFailed { reason, error: err }) => {
                    if has_written.load(Ordering::Acquire)
                        || !guardrails.auto_substitute
                        || turn.cancel.is_cancelled()
                    {
                        return Err(err);
                    }
                    let preserved_steers: Vec<CanonicalMessage> = history
                        .messages
                        .drain(transcript_checkpoint..)
                        .filter(|msg| matches!(msg, CanonicalMessage::User { .. }))
                        .collect();
                    history.messages.extend(preserved_steers);
                    // Pre-claim failure never touched any endpoint; exclude only the rejected
                    // candidate and never exclude a healthy endpoint from a prior turn.
                    excluded.insert(candidate.endpoint_id.clone());
                    prev_endpoint = Some((candidate.endpoint_id, reason));
                }
                Err(DriverFailure::Attempted {
                    endpoint_id,
                    reason,
                    error: err,
                }) => {
                    if has_written.load(Ordering::Acquire)
                        || !guardrails.auto_substitute
                        || turn.cancel.is_cancelled()
                    {
                        return Err(err);
                    }
                    let preserved_steers: Vec<CanonicalMessage> = history
                        .messages
                        .drain(transcript_checkpoint..)
                        .filter(|msg| matches!(msg, CanonicalMessage::User { .. }))
                        .collect();
                    history.messages.extend(preserved_steers);
                    excluded.insert(endpoint_id.clone());
                    prev_endpoint = Some((endpoint_id, reason));
                }
            }
        }

        Err(error("adaptive rotation limit reached"))
    }
}
