//! Turn admission, worker task lifecycle, timeout bounding, and panic/persistence recovery.

use super::{
    AgentRuntimeImpl, attachments::user_message, persistence, thread_cache::Node,
    thread_cache::Thread, turn::Active, turn::Job, turn::Turn, turn::Work,
    workspace::WorkspaceBinding,
};
use crate::{
    CanonicalMessage, CanonicalTranscript, ExecutionTrack, RuntimeError, RuntimeEvent,
    TurnFinishStatus, TurnInput, cli_orchestrator::CliRunRequest, error,
    guardrails::SubagentPolicy, guardrails::TurnGuardrails, id, native_loop,
    native_loop::NativeRunRequest, redaction::Redactor,
};
use futures_util::FutureExt;
use os_studio_sdk::{ConcurrencyMode, StudioPlugin, StudioSessionCtx};
use std::{any::Any, path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::{mpsc, oneshot};

const MAX_QUEUED_TURNS: usize = 64;
/// Bounded cleanup window after turn deadline cancellation for drivers and tools to unwind.
const POST_TIMEOUT_CLEANUP_GRACE: Duration = Duration::from_secs(10);

pub(crate) fn panic_payload_message(payload: Box<dyn Any + Send>) -> Option<String> {
    payload
        .downcast_ref::<&'static str>()
        .map(|msg| (*msg).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
}

pub(crate) fn format_panic_error(prefix: &str, payload: Box<dyn Any + Send>) -> RuntimeError {
    match panic_payload_message(payload) {
        Some(detail) if !detail.trim().is_empty() => error(format!("{prefix}: {detail}")),
        _ => error(prefix),
    }
}

impl AgentRuntimeImpl {
    fn start_job(&self, tid: &str, t: &mut Thread, job: Job) -> Result<Work, RuntimeError> {
        // The outstanding user nodes form the tail of the active ancestry, in queue order.
        let user_node_index = t
            .nodes
            .len()
            .checked_sub(t.queue.len() + 1)
            .ok_or_else(|| error("inconsistent thread node tail for admitted job"))?;
        if t.nodes.get(user_node_index).map(|n| n.id.as_str()) != Some(job.user_node_id.as_str()) {
            return Err(error("admitted job missing from thread node tail"));
        }
        let Job {
            id,
            input,
            user_node_id,
        } = job;
        let (tx, rx) = mpsc::channel(64);
        let deadline_expired = self.inner.shutdown.child_token();
        let cancel = deadline_expired.child_token();
        t.active = Some(Active {
            turn_id: id.clone(),
            cancel: cancel.clone(),
            steer: tx,
        });
        let spec = &t.spec;
        let cfg = &self.inner.config;
        let ctx = StudioSessionCtx {
            studio_id: spec.studio_id.clone(),
            workspace_id: spec.workspace_id.clone(),
            root_path: PathBuf::new(), // Resolved from the workspace catalog at execution time.
            thread_id: tid.into(),
            role_id: spec.role_id.clone(),
            focus_json: input.focus_json.clone(),
        };
        let allowlist = cfg
            .role_tools
            .get(&(spec.studio_id.clone(), spec.role_id.clone()))
            .cloned()
            .map(|mut set| {
                if set.contains("os_delegate") {
                    for name in crate::delegation::DELEGATION_TOOL_NAMES {
                        set.insert((*name).to_owned());
                    }
                }
                set
            });
        let turn = Turn {
            workspace: None,
            redactor: Redactor(cfg.redaction_secrets.clone()),
            ctx,
            id,
            parent: spec.parent_thread_id.clone(),
            events: self.inner.events.clone(),
            cancel,
            deadline_expired,
            steers: rx,
            allowlist,
            system_prompt: cfg.system_prompt.clone(),
            skills_sop: cfg.skills_sop.clone(),
            subagents: cfg.subagents.clone(),
        };
        Ok(Work {
            turn,
            input,
            track: spec.track.clone(),
            history: t.history(user_node_index + 1),
            parent_node_id: user_node_index
                .checked_sub(1)
                .and_then(|i| t.nodes.get(i))
                .map(|n| n.id.clone()),
            user_node_index,
            user_node_id,
            depth: t.depth,
        })
    }

    async fn admit(
        &self,
        tid: &str,
        mut input: TurnInput,
    ) -> Result<(String, Option<Work>), RuntimeError> {
        let mut t = self.thread(tid).await?;
        if t.queue.len() >= MAX_QUEUED_TURNS {
            return Err(error("thread turn queue is full"));
        }
        let redactor = Redactor(self.inner.config.redaction_secrets.clone());
        input.text = redactor.text(&input.text);
        let job = Job::new(input);
        let turn_id = job.id.clone();
        persistence::admit(&self.inner.db, tid, t.leaf(), &job, &redactor).await?;
        t.nodes.push(job.user_node());
        let work = if t.active.is_none() {
            Some(self.start_job(tid, &mut t, job)?)
        } else {
            t.queue.push_back(job);
            None
        };
        Ok((turn_id, work))
    }

    pub(super) async fn enqueue(
        &self,
        tid: &str,
        input: TurnInput,
    ) -> Result<String, RuntimeError> {
        let conflict = || RuntimeError::Conflict("runtime is shutting down".into());
        let (send, admitted) = oneshot::channel();
        {
            let mut workers = tokio::select! {
                biased;
                _ = self.inner.shutdown.cancelled() => return Err(conflict()),
                workers = self.inner.workers.lock() => workers,
            };
            if self.inner.shutdown.is_cancelled() {
                return Err(conflict());
            }
            workers.retain(|worker| !worker.is_finished());
            let rt = self.clone();
            let tid = tid.to_owned();
            // Once registered, admission and its worker survive loss of the requesting future.
            workers.push(tokio::spawn(async move {
                match rt.admit(&tid, input).await {
                    Ok((id, work)) => {
                        let _ = send.send(Ok(id));
                        if let Some(work) = work {
                            rt.worker(work).await;
                        }
                    }
                    Err(e) => {
                        let _ = send.send(Err(e));
                    }
                }
            }));
        }
        admitted.await.map_err(error)?
    }

    async fn execute(
        &self,
        turn: &mut Turn,
        input: TurnInput,
        track: &ExecutionTrack,
        history: &mut CanonicalTranscript,
        depth: u8,
    ) -> Result<(), RuntimeError> {
        // Queued turns, late steers and delegated turns each read the settings when they start.
        let guardrails = TurnGuardrails::load(&self.inner.db).await.map_err(error)?;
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
            .map_err(error)?;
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
                self.inner
                    .native
                    .run(NativeRunRequest {
                        turn,
                        studio: &*studio,
                        lease_manager: &self.inner.cli.leases,
                        history,
                        pool_id,
                        model,
                        effort: reasoning_effort.as_deref(),
                        auto_substitute: guardrails.auto_substitute,
                    })
                    .await
            }
            ExecutionTrack::ExternalCli {
                backend,
                pool_id,
                model,
                reasoning_effort,
            } => {
                self.inner
                    .cli
                    .run(CliRunRequest {
                        turn,
                        studio,
                        drivers: &cfg.cli_drivers,
                        history,
                        telemetry: &*self.inner.native.telemetry,
                        backend,
                        pool: pool_id,
                        model: model.as_deref(),
                        effort: reasoning_effort.as_deref(),
                        guardrails,
                        data_dir: cfg.data_dir.as_deref(),
                    })
                    .await
            }
        }
    }

    async fn worker(self, mut work: Work) {
        loop {
            let Work {
                mut turn,
                input,
                track,
                mut history,
                parent_node_id,
                user_node_index,
                user_node_id,
                depth,
            } = work;
            let tid = turn.ctx.thread_id.clone();
            let inherited = history.messages.len();
            let mut result = std::panic::AssertUnwindSafe(async {
                if self.inner.shutdown.is_cancelled() {
                    return Err(error("runtime is shutting down"));
                }
                persistence::mark_running(&self.inner.db, user_node_id.clone()).await?;
                turn.emit(RuntimeEvent::TurnStarted {
                    thread_id: tid.clone(),
                    turn_id: turn.id.clone(),
                    parent_node_id,
                    track: track.clone(),
                });
                self.execute(&mut turn, input, &track, &mut history, depth)
                    .await
            })
            .catch_unwind()
            .await
            .unwrap_or_else(|payload| Err(format_panic_error("turn execution panicked", payload)));

            let start = inherited.saturating_sub(1).min(history.messages.len());
            for msg in &mut history.messages[start..] {
                turn.redactor.message(msg);
            }
            let assistant = Node {
                id: id("node"),
                messages: if inherited <= history.messages.len() {
                    history.messages.split_off(inherited)
                } else {
                    Vec::new()
                },
            };
            let captured_user = if inherited > 0 && history.messages.len() == inherited {
                history.messages.pop()
            } else {
                if result.is_ok() {
                    result = Err(error("missing admitted user message"));
                }
                None
            };

            let Ok(mut t) = self.thread(&tid).await else {
                let failure_reason = match result {
                    Err(e) => turn.redactor.text(&e.to_string()),
                    Ok(()) => "thread missing after turn execution".into(),
                };
                let _ = persistence::reconcile_persist_failure(
                    &self.inner.db,
                    &tid,
                    &user_node_id,
                    &[],
                    &failure_reason,
                )
                .await;
                turn.emit(RuntimeEvent::TurnCompleted {
                    thread_id: tid,
                    turn_id: turn.id.clone(),
                    node_id: user_node_id,
                    status: TurnFinishStatus::Failed,
                });
                break;
            };

            let fallback_user = t
                .nodes
                .get(user_node_index)
                .and_then(|node| node.messages.first())
                .cloned()
                .unwrap_or_else(|| CanonicalMessage::User {
                    text: String::new(),
                    images: vec![],
                });
            let user = captured_user.unwrap_or(fallback_user.clone());

            let next = {
                t.active = None;
                let shutting_down = self.inner.shutdown.is_cancelled();
                let status = if shutting_down {
                    TurnFinishStatus::Interrupted
                } else if turn.cancel.is_cancelled() && !turn.deadline_expired.is_cancelled() {
                    TurnFinishStatus::Cancelled
                } else if result.is_err() {
                    TurnFinishStatus::Failed
                } else {
                    TurnFinishStatus::Completed
                };
                let mut finished = persistence::FinishedTurn {
                    user_node_index,
                    user,
                    assistant,
                    status,
                    failure: if shutting_down {
                        Some("turn interrupted by runtime shutdown".into())
                    } else {
                        result.err().map(|e| turn.redactor.text(&e.to_string()))
                    },
                };
                // No steer can race this final drain while the thread lock is held.
                let steers: Vec<_> = std::iter::from_fn(|| turn.steers.try_recv().ok())
                    .map(|s| s.text)
                    .collect();
                let late = (!steers.is_empty() && !turn.cancel.is_cancelled()).then(|| {
                    Job::new(TurnInput {
                        text: turn.redactor.text(&steers.join("\n")),
                        image_paths: vec![],
                        focus_json: turn.ctx.focus_json.clone(),
                    })
                });
                let mut saved = finished
                    .persist(&self.inner.db, &t, &turn, late.as_ref())
                    .await;
                if let Err(e) = saved {
                    // Report a durable failure if SQLite rejected the full result. Never
                    // publish a completion pointing at a node that did not commit.
                    finished.status = TurnFinishStatus::Failed;
                    finished.failure = Some(turn.redactor.text(&format!("saving turn: {e}")));
                    finished.assistant.messages.clear();
                    finished.user = fallback_user;
                    saved = finished
                        .persist(&self.inner.db, &t, &turn, late.as_ref())
                        .await;
                }
                if saved.is_ok() {
                    t.record_outcome(turn.id.clone(), finished.status.clone(), finished.failure);
                    let node_id = finished.assistant.id.clone();
                    if let Some(node) = t.nodes.get_mut(user_node_index) {
                        node.messages = vec![finished.user];
                    }
                    let assistant_idx = (user_node_index + 1).min(t.nodes.len());
                    t.nodes.insert(assistant_idx, finished.assistant);
                    if let Some(job) = &late {
                        let late_idx = (user_node_index + 2).min(t.nodes.len());
                        t.nodes.insert(late_idx, job.user_node());
                    }
                    turn.emit(RuntimeEvent::TurnCompleted {
                        thread_id: tid.clone(),
                        turn_id: turn.id.clone(),
                        node_id,
                        status: finished.status,
                    });
                    // A late steer runs immediately, even when all 64 queue slots are occupied.
                    let candidate = late.or_else(|| t.queue.pop_front());
                    match candidate {
                        Some(job) => {
                            let failed_job_id = job.id.clone();
                            let failed_node_id = job.user_node_id.clone();
                            match self.start_job(&tid, &mut t, job) {
                                Ok(next_work) => Some(next_work),
                                Err(e) => {
                                    t.active = None;
                                    let reason = turn.redactor.text(&e.to_string());
                                    t.record_outcome(
                                        failed_job_id.clone(),
                                        TurnFinishStatus::Failed,
                                        Some(reason.clone()),
                                    );
                                    let halted_jobs: Vec<Job> = t.queue.drain(..).collect();
                                    let mut halted_node_ids = vec![failed_node_id.clone()];
                                    for halted in halted_jobs {
                                        halted_node_ids.push(halted.user_node_id);
                                        t.record_outcome(
                                            halted.id,
                                            TurnFinishStatus::Failed,
                                            Some("halted after failed turn admission".into()),
                                        );
                                    }
                                    let _ = persistence::reconcile_persist_failure(
                                        &self.inner.db,
                                        &tid,
                                        &failed_node_id,
                                        &halted_node_ids,
                                        &reason,
                                    )
                                    .await;
                                    turn.emit(RuntimeEvent::TurnCompleted {
                                        thread_id: tid.clone(),
                                        turn_id: failed_job_id,
                                        node_id: failed_node_id,
                                        status: TurnFinishStatus::Failed,
                                    });
                                    None
                                }
                            }
                        }
                        None => None,
                    }
                } else {
                    // Both primary and fallback persistence failed: halt queue advancement and
                    // reconcile SQLite active/queued user nodes so turn 2 never runs on stale state.
                    let failure_reason = finished
                        .failure
                        .unwrap_or_else(|| "persisting turn result failed".into());
                    t.record_outcome(
                        turn.id.clone(),
                        TurnFinishStatus::Failed,
                        Some(failure_reason.clone()),
                    );
                    let halted_jobs: Vec<Job> = t.queue.drain(..).collect();
                    let halted_node_ids: Vec<String> = halted_jobs
                        .iter()
                        .map(|job| job.user_node_id.clone())
                        .collect();
                    for job in halted_jobs {
                        t.record_outcome(
                            job.id,
                            TurnFinishStatus::Failed,
                            Some("halted after previous turn persistence failure".into()),
                        );
                    }
                    let reconciled = persistence::reconcile_persist_failure(
                        &self.inner.db,
                        &tid,
                        &user_node_id,
                        &halted_node_ids,
                        &failure_reason,
                    )
                    .await;
                    if reconciled.is_ok() {
                        turn.emit(RuntimeEvent::TurnCompleted {
                            thread_id: tid.clone(),
                            turn_id: turn.id.clone(),
                            node_id: user_node_id,
                            status: TurnFinishStatus::Failed,
                        });
                    }
                    None
                }
            };
            match next {
                Some(job) => work = job,
                None => break,
            }
        }
    }
}
