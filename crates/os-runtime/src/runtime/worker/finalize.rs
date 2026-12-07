//! Worker loop, transcript capture, durable persistence, and queued turn advancement.

// Rust guideline compliant 2026-10-09

use super::format_panic_error;
use crate::{
    AgentRuntimeImpl, CanonicalMessage, RuntimeEvent, TurnFinishStatus, TurnInput, error, id,
    runtime::{
        persistence,
        thread_cache::Node,
        turn::{Job, Work},
    },
};
use futures_util::FutureExt;

impl AgentRuntimeImpl {
    pub(super) async fn worker(self, mut work: Work) {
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
                t.last_endpoint_id = turn.last_endpoint_id.clone();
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
                    finished
                        .assistant
                        .messages
                        .retain(|msg| matches!(msg, CanonicalMessage::User { .. }));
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
