//! Host-owned render history and output reservations shared by all video sessions.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Duration;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};

use os_studio_sdk::{StudioError, StudioSessionCtx, ToolResult};
use serde_json::{Value, json};
use tokio::sync::{Notify, watch};
use tokio_util::sync::CancellationToken;

use crate::protocol::RenderStatusEnvelope;
use crate::{
    RenderGate, RenderJobRecord, RenderJobSpec, RenderJobStatus, VideoWorkerConfig, runner, tools,
};

/// Maximum number of jobs waiting for a render slot.
pub const MAX_QUEUED: usize = 32;
/// Maximum number of retained job records (terminal records are evicted first).
pub const MAX_HISTORY: usize = 256;

/// Host callback invoked once per terminal render job, for `telemetry_media_jobs`.
pub type MediaJobRecorder = Arc<dyn Fn(RenderJobRecord) + Send + Sync>;

#[derive(Default)]
struct JobIndex {
    order: Vec<String>,
    in_flight: HashSet<PathBuf>,
}

#[derive(Clone)]
struct JobControl {
    cancel: CancellationToken,
    done: Arc<Notify>,
}

enum RenderEnd {
    Completed(String),
    Failed(String),
    Cancelled,
}

pub(super) struct RenderJobs {
    records: Arc<Mutex<HashMap<String, RenderJobRecord>>>,
    index: Arc<Mutex<JobIndex>>,
    controls: Arc<Mutex<HashMap<String, JobControl>>>,
    // Only this owner holds a sender. Dropping the bridge also cancels detached jobs.
    stop: watch::Sender<bool>,
    runner: Arc<dyn runner::RenderRunner>,
    recorder: Arc<Mutex<Option<MediaJobRecorder>>>,
}

fn now_ms() -> i64 {
    os_core::time::now_ms()
}

fn prune_locked(
    records: &mut HashMap<String, RenderJobRecord>,
    index: &mut JobIndex,
) {
    while index.order.len() > MAX_HISTORY {
        let Some(position) = index
            .order
            .iter()
            .position(|id| records.get(id).is_some_and(|r| r.status.is_terminal()))
        else {
            break;
        };
        let id = index.order.remove(position);
        records.remove(&id);
    }
}

impl Drop for RenderJobs {
    fn drop(&mut self) {
        self.stop.send_replace(true);
        for control in self.controls.lock().unwrap().values() {
            control.cancel.cancel();
        }
    }
}

impl RenderJobs {
    pub fn new(runner: Arc<dyn runner::RenderRunner>) -> Self {
        Self {
            records: Default::default(),
            index: Default::default(),
            controls: Default::default(),
            stop: watch::channel(false).0,
            runner,
            recorder: Arc::new(Mutex::new(None)),
        }
    }

    pub fn set_recorder(&self, recorder: MediaJobRecorder) {
        *self.recorder.lock().unwrap() = Some(recorder);
    }

    /// Reads queue state, optionally restricted to one workspace.
    pub fn status(
        &self,
        id: Option<&str>,
        gate: &RenderGate,
        workspace_id: Option<&str>,
    ) -> RenderStatusEnvelope {
        let records = self.records.lock().unwrap();
        let matches = |record: &RenderJobRecord| {
            workspace_id.map_or(true, |workspace| record.workspace_id == workspace)
        };
        RenderStatusEnvelope {
            job: id
                .and_then(|id| records.get(id))
                .filter(|record| matches(*record))
                .cloned(),
            jobs: id.is_none().then(|| {
                self.index
                    .lock()
                    .unwrap()
                    .order
                    .iter()
                    .filter_map(|id| records.get(id))
                    .filter(|record| matches(*record))
                    .cloned()
                    .collect()
            }),
            stats: gate.stats(),
        }
    }

    pub async fn shutdown(&self) {
        self.stop.send_replace(true);
        let controls: Vec<JobControl> = self
            .controls
            .lock()
            .unwrap()
            .values()
            .cloned()
            .collect();
        for control in controls {
            control.cancel.cancel();
        }
        let _ = tokio::time::timeout(Duration::from_secs(30), self.stop.closed()).await;
    }

    /// Cancels a queued/running job and waits until its process tree is gone.
    pub async fn cancel(
        &self,
        workspace_id: Option<&str>,
        job_id: &str,
    ) -> Result<RenderJobRecord, StudioError> {
        let control = {
            let records = self.records.lock().unwrap();
            let record = records
                .get(job_id)
                .filter(|record| {
                    workspace_id.map_or(true, |workspace| record.workspace_id == workspace)
                })
                .cloned()
                .ok_or_else(|| StudioError::Validation(format!("unknown render job: {job_id}")))?;
            if record.status.is_terminal() {
                return Ok(record);
            }
            self.controls
                .lock()
                .unwrap()
                .get(job_id)
                .cloned()
                .ok_or_else(|| {
                    StudioError::Message(format!(
                        "render job has no cancellation handle: {job_id}"
                    ))
                })?
        };
        control.cancel.cancel();
        let wait = async {
            loop {
                let notified = control.done.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if let Some(record) = self.records.lock().unwrap().get(job_id).cloned()
                    && record.status.is_terminal()
                {
                    return record;
                }
                notified.await;
            }
        };
        tokio::time::timeout(Duration::from_secs(30), wait)
            .await
            .map_err(|_| {
                StudioError::Message(format!(
                    "render cancellation did not finish in time: {job_id}"
                ))
            })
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
        if id.is_empty()
            || !id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(StudioError::Validation(format!(
                "invalid render job_id: {id}"
            )));
        }
        let data_dir = if config.data_dir.is_absolute() {
            config.data_dir.clone()
        } else {
            std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join(&config.data_dir)
        };
        let format = tools::export_format(args).map_err(StudioError::Validation)?;
        let staging_output_path = data_dir
            .join("render-staging")
            .join(format!("{id}.tmp.{format}"));
        if staging_output_path.starts_with(&output.real_root) {
            return Err(StudioError::Validation(
                "render staging must live outside the user project root".into(),
            ));
        }
        let spec = RenderJobSpec {
            protocol_version: crate::protocol::RENDER_PROTOCOL_VERSION,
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
            width: tools::render_dimension(&args["width"]),
            height: tools::render_dimension(&args["height"]),
            fps: args["fps"].as_f64(),
            format: tools::arg_str_opt(args, "format"),
            codec: tools::arg_str_opt(args, "codec"),
            staging_output_path: Some(staging_output_path.to_string_lossy().into_owned()),
        };
        let token = CancellationToken::new();
        let done = Arc::new(Notify::new());
        let (initial, ready, waiting, initial_stats) = {
            let mut records = self.records.lock().unwrap();
            let mut index = self.index.lock().unwrap();
            if records.contains_key(&id) {
                return Err(StudioError::Validation(format!(
                    "duplicate render job_id: {id}"
                )));
            }
            if records
                .values()
                .filter(|record| record.status == RenderJobStatus::Queued)
                .count()
                >= MAX_QUEUED
            {
                return Err(StudioError::Validation(format!(
                    "render queue is full (max {MAX_QUEUED} waiting jobs)"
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
            prune_locked(&mut records, &mut index);
            (record, ready, waiting, gate.stats())
        };
        self.controls.lock().unwrap().insert(
            id.clone(),
            JobControl {
                cancel: token.clone(),
                done: done.clone(),
            },
        );

        let records = self.records.clone();
        let index = self.index.clone();
        let controls = self.controls.clone();
        let config = config.clone();
        let runner = self.runner.clone();
        let recorder = self.recorder.lock().unwrap().clone();
        let cancel = token.clone();
        let initial_for_task = initial.clone();
        let output_key_for_task = output_key;
        let job_id = id.clone();
        let render = tokio::spawn(async move {
            let permit = match waiting {
                Some(slot) => tokio::select! {
                    biased;
                    _ = stop.changed() => {
                        cancel.cancel();
                        None
                    }
                    _ = cancel.cancelled() => None,
                    p = slot => p.ok(),
                },
                None => ready,
            };
            let result = if permit.is_some() {
                {
                    let mut records = records.lock().unwrap();
                    if let Some(job) = records.get_mut(&job_id) {
                        job.status = RenderJobStatus::Running;
                        job.started_at_ms.get_or_insert_with(now_ms);
                    }
                }
                if cancel.is_cancelled() {
                    RenderEnd::Cancelled
                } else {
                    match tokio::time::timeout(
                        config.render_timeout,
                        runner.run(&spec, &cancel),
                    )
                    .await
                    {
                        Ok(Ok(path)) => {
                            if cancel.is_cancelled() {
                                RenderEnd::Cancelled
                            } else {
                                RenderEnd::Completed(path)
                            }
                        }
                        Ok(Err(error)) => {
                            if cancel.is_cancelled() {
                                RenderEnd::Cancelled
                            } else {
                                RenderEnd::Failed(error)
                            }
                        }
                        Err(_) => {
                            cancel.cancel();
                            RenderEnd::Failed(format!(
                                "render timed out after {} seconds",
                                config.render_timeout.as_secs()
                            ))
                        }
                    }
                }
            } else {
                RenderEnd::Cancelled
            };

            let record = {
                let mut records = records.lock().unwrap();
                let Some(job) = records.get_mut(&job_id) else {
                    return initial_for_task;
                };
                job.finished_at_ms = Some(now_ms());
                match result {
                    RenderEnd::Completed(path) => {
                        job.status = RenderJobStatus::Completed;
                        job.output_path = Some(path);
                        if let Some(permit) = permit {
                            permit.complete();
                        }
                    }
                    RenderEnd::Failed(error) => {
                        job.status = RenderJobStatus::Failed;
                        job.error = Some(error);
                        if let Some(permit) = permit {
                            permit.fail();
                        }
                    }
                    RenderEnd::Cancelled => {
                        job.status = RenderJobStatus::Cancelled;
                        job.error = Some(if job.started_at_ms.is_some() {
                            "render cancelled".into()
                        } else {
                            "render cancelled while queued".into()
                        });
                        drop(permit);
                    }
                }
                if job.status != RenderJobStatus::Completed
                    && let Some(staging) = &spec.staging_output_path
                {
                    let _ = std::fs::remove_file(staging);
                }
                let record = job.clone();
                let mut index = index.lock().unwrap();
                index.in_flight.remove(&output_key_for_task);
                prune_locked(&mut records, &mut index);
                record
            };
            controls.lock().unwrap().remove(&job_id);
            if let Some(recorder) = recorder {
                recorder(record.clone());
            }
            done.notify_waiters();
            record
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
        let ok = !matches!(
            job.status,
            RenderJobStatus::Failed | RenderJobStatus::Cancelled
        );
        Ok(ToolResult {
            ok,
            wrote_targets: if job.status == RenderJobStatus::Completed {
                vec![job.output_rel_path.clone()]
            } else {
                vec![]
            },
            content: vec![json!({"job":job, "stats":stats})],
            workspace_released: false,
        })
    }
}
