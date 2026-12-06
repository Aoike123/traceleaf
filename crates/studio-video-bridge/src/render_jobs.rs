//! Host-owned render history and output reservations shared by all video sessions.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::{SystemTime, UNIX_EPOCH};

use os_studio_sdk::{StudioError, StudioSessionCtx, ToolResult};
use serde_json::{Value, json};
use tokio::sync::watch;

use crate::protocol::RenderStatusEnvelope;
use crate::{
    RenderGate, RenderJobRecord, RenderJobSpec, RenderJobStatus, VideoWorkerConfig, runner, tools,
};

#[derive(Default)]
struct JobIndex {
    order: Vec<String>,
    in_flight: HashSet<PathBuf>,
}

pub(super) struct RenderJobs {
    records: Arc<Mutex<HashMap<String, RenderJobRecord>>>,
    index: Arc<Mutex<JobIndex>>,
    // Only this owner holds a sender. Dropping the bridge also cancels detached jobs.
    stop: watch::Sender<bool>,
}

impl Default for RenderJobs {
    fn default() -> Self {
        Self {
            records: Default::default(),
            index: Default::default(),
            stop: watch::channel(false).0,
        }
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

impl RenderJobs {
    pub fn status(&self, id: Option<&str>, gate: &RenderGate) -> RenderStatusEnvelope {
        let records = self.records.lock().unwrap();
        RenderStatusEnvelope {
            job: id.and_then(|id| records.get(id).cloned()),
            jobs: id.is_none().then(|| {
                self.index
                    .lock()
                    .unwrap()
                    .order
                    .iter()
                    .map(|id| records[id].clone())
                    .collect()
            }),
            stats: gate.stats(),
        }
    }

    pub async fn shutdown(&self) {
        self.stop.send_replace(true);
        self.stop.closed().await;
    }

    pub async fn export(
        &self,
        config: &VideoWorkerConfig,
        gate: &Arc<RenderGate>,
        ctx: &StudioSessionCtx,
        args: &Value,
    ) -> Result<ToolResult, StudioError> {
        let mut stop = self.stop.subscribe();
        if *stop.borrow_and_update() {
            return Err(StudioError::Message("render queue is shutting down".into()));
        }
        let path = tools::arg_str(args, "output_rel_path").map_err(StudioError::Validation)?;
        let output = studio_video::tools::resolve_safe_workspace_path(&ctx.root_path, path)
            .map_err(super::native::error)?;
        #[cfg(any(windows, target_os = "macos"))]
        let output_key = PathBuf::from(output.abs_path.to_string_lossy().to_lowercase());
        #[cfg(not(any(windows, target_os = "macos")))]
        let output_key = output.abs_path;
        static SERIAL: AtomicU64 = AtomicU64::new(1);
        let id = tools::arg_str_opt(args, "job_id")
            .map(|s| s.trim().to_owned())
            .unwrap_or_else(|| {
                format!(
                    "ren_{}_{}",
                    now_ms(),
                    SERIAL.fetch_add(1, Ordering::Relaxed)
                )
            });
        let spec = RenderJobSpec {
            job_id: Some(id.clone()),
            root_path: output.real_root.to_string_lossy().into_owned(),
            workspace_id: if ctx.workspace_id.is_empty() {
                "ws_default".into()
            } else {
                ctx.workspace_id.clone()
            },
            composition_id: tools::arg_str_opt(args, "composition_id").map(|s| s.trim().to_owned()),
            deliverable_id: tools::arg_str_opt(args, "deliverable_id"),
            output_rel_path: output.rel_path,
        };
        let (initial, ready, waiting, initial_stats) = {
            let mut records = self.records.lock().unwrap();
            let mut index = self.index.lock().unwrap();
            if records.contains_key(&id) {
                return Err(StudioError::Validation(format!(
                    "duplicate render job_id: {id}"
                )));
            }
            if !index.in_flight.insert(output_key.clone()) {
                return Err(StudioError::Validation(format!(
                    "concurrent render already queued or running for output path {}",
                    spec.output_rel_path
                )));
            }
            let ready = gate.try_acquire();
            let waiting = ready.is_none().then(|| gate.acquire());
            let now = now_ms();
            let record = RenderJobRecord {
                job_id: id.clone(),
                workspace_id: spec.workspace_id.clone(),
                root_path: spec.root_path.clone(),
                composition_id: spec.composition_id.clone().unwrap_or_else(|| "Main".into()),
                deliverable_id: spec.deliverable_id.clone(),
                output_rel_path: spec.output_rel_path.clone(),
                status: if ready.is_some() {
                    RenderJobStatus::Running
                } else {
                    RenderJobStatus::Queued
                },
                created_at_ms: now,
                started_at_ms: ready.as_ref().map(|_| now),
                finished_at_ms: None,
                error: None,
                output_path: None,
            };
            index.order.push(id.clone());
            records.insert(id.clone(), record.clone());
            (record, ready, waiting, gate.stats())
        };

        let records = self.records.clone();
        let index = self.index.clone();
        let config = config.clone();
        let job_gate = gate.clone();
        let render = tokio::spawn(async move {
            let permit = match waiting {
                Some(slot) => tokio::select! {
                    biased;
                    _ = stop.changed() => None,
                    p = slot => p.ok(),
                },
                None => ready,
            };
            let result = if permit.is_some() {
                {
                    let mut records = records.lock().unwrap();
                    let job = records.get_mut(&id).unwrap();
                    job.status = RenderJobStatus::Running;
                    job.started_at_ms.get_or_insert_with(now_ms);
                }
                runner::run(&config, &spec, &mut stop).await
            } else {
                Err("render cancelled while queued".into())
            };
            let mut records = records.lock().unwrap();
            let job = records.get_mut(&id).unwrap();
            job.finished_at_ms = Some(now_ms());
            match result {
                Ok(path) => {
                    job.status = RenderJobStatus::Completed;
                    job.output_path = Some(path);
                    if let Some(p) = permit {
                        p.complete();
                    }
                }
                Err(error) => {
                    job.status = RenderJobStatus::Failed;
                    job.error = Some(error);
                    job_gate.record_failure();
                    drop(permit);
                }
            }
            index.lock().unwrap().in_flight.remove(&output_key);
            job.clone()
        });
        let (job, stats) = if args["wait"] == true {
            (
                render
                    .await
                    .map_err(|e| StudioError::Message(e.to_string()))?,
                gate.stats(),
            )
        } else {
            (initial, initial_stats)
        };
        let ok = job.status != RenderJobStatus::Failed;
        Ok(ToolResult {
            ok,
            wrote_targets: if ok {
                vec![job.output_rel_path.clone()]
            } else {
                vec![]
            },
            content: vec![json!({"job":job, "stats":stats})],
        })
    }
}
