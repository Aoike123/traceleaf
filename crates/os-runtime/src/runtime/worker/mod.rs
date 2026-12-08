//! Turn admission, worker task lifecycle, timeout bounding, and panic/persistence recovery.

// Rust guideline compliant 2026-10-09

mod execute;
mod finalize;

use super::{
    AgentRuntimeImpl, persistence,
    thread_cache::Thread,
    turn::{Active, Job, Turn, Work},
};
use crate::{RuntimeError, TurnInput, error, redaction::Redactor};
use os_studio_sdk::StudioSessionCtx;
use std::{any::Any, path::PathBuf};
use tokio::sync::{mpsc, oneshot};

const MAX_QUEUED_TURNS: usize = 64;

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
    pub(super) fn start_job(
        &self,
        tid: &str,
        t: &mut Thread,
        job: Job,
    ) -> Result<Work, RuntimeError> {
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
                if set.contains("os_delegate")
                    && t.depth < cfg.delegation_policy.max_depth
                    && cfg.delegation_policy.role_allowed(&spec.role_id)
                {
                    for name in crate::delegation::DELEGATION_TOOL_NAMES {
                        set.insert((*name).to_owned());
                    }
                } else {
                    for name in crate::delegation::DELEGATION_TOOL_NAMES {
                        set.remove(*name);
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
            last_endpoint_id: t.last_endpoint_id.clone(),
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
        if let Some((version, spec)) = persistence::admit(
            &self.inner.db,
            tid,
            t.leaf(),
            &job,
            &redactor,
            t.config_version,
        )
        .await?
        {
            t.apply_config(version, spec);
        }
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
}
