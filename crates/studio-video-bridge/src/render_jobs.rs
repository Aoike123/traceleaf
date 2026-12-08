//! Host-owned render history and output reservations shared by all video sessions.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex, MutexGuard, PoisonError,
    atomic::{AtomicU64, Ordering},
};
use std::time::Duration;

use os_core::locks::{HostFileLock, sha256_hex, try_acquire_file_lock};
use os_studio_sdk::{StudioError, StudioSessionCtx, ToolResult};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use studio_video::tools::path_guard::RegisteredProjectRoots;
use studio_video::tools::{is_within_normalized, resolve_canonical_path};
use tokio::sync::{Notify, watch};
use tokio_util::sync::CancellationToken;

use crate::protocol::RenderStatusEnvelope;
use crate::runner::{RenderCommitGate, RenderCommitOutcome};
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
    commit_gate: RenderCommitGate,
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

fn lock_checked<'a, T>(
    mutex: &'a Mutex<T>,
    label: &'static str,
) -> Result<MutexGuard<'a, T>, StudioError> {
    mutex
        .lock()
        .map_err(|_| StudioError::Message(format!("render job {label} lock poisoned")))
}

fn lock_recover<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn prune_locked(records: &mut HashMap<String, RenderJobRecord>, index: &mut JobIndex) {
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
        for control in lock_recover(&self.controls).values() {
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
        *lock_recover(&self.recorder) = Some(recorder);
    }

    /// Reads queue state, optionally restricted to one workspace.
    pub fn status(
        &self,
        id: Option<&str>,
        gate: &RenderGate,
        workspace_id: Option<&str>,
    ) -> RenderStatusEnvelope {
        let records = lock_recover(&self.records);
        let matches = |record: &RenderJobRecord| {
            workspace_id.is_none_or(|workspace| record.workspace_id == workspace)
        };
        RenderStatusEnvelope {
            job: id
                .and_then(|id| records.get(id))
                .filter(|record| matches(record))
                .cloned(),
            jobs: id.is_none().then(|| {
                lock_recover(&self.index)
                    .order
                    .iter()
                    .filter_map(|id| records.get(id))
                    .filter(|record| matches(record))
                    .cloned()
                    .collect()
            }),
            stats: gate.stats(),
        }
    }

    pub async fn shutdown(&self) {
        self.stop.send_replace(true);
        let controls: Vec<JobControl> = lock_recover(&self.controls).values().cloned().collect();
        for control in controls {
            if control.commit_gate.try_cancel() != RenderCommitOutcome::Committed {
                control.cancel.cancel();
            }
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
            let records = lock_checked(&self.records, "records")?;
            let record = records
                .get(job_id)
                .filter(|record| {
                    workspace_id.is_none_or(|workspace| record.workspace_id == workspace)
                })
                .cloned()
                .ok_or_else(|| StudioError::Validation(format!("unknown render job: {job_id}")))?;
            if record.status.is_terminal() {
                return Ok(record);
            }
            lock_checked(&self.controls, "controls")?
                .get(job_id)
                .cloned()
                .ok_or_else(|| {
                    StudioError::Message(format!("render job has no cancellation handle: {job_id}"))
                })?
        };
        if control.commit_gate.try_cancel() != RenderCommitOutcome::Committed {
            control.cancel.cancel();
        }
        let wait = async {
            loop {
                let notified = control.done.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if let Some(record) = lock_checked(&self.records, "records")?.get(job_id).cloned()
                    && record.status.is_terminal()
                {
                    return Ok(record);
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
            })?
    }

    pub async fn export(
        &self,
        config: &VideoWorkerConfig,
        gate: &Arc<RenderGate>,
        roots: &RegisteredProjectRoots,
        ctx: &StudioSessionCtx,
        args: &Value,
    ) -> Result<ToolResult, StudioError> {
        let mut stop = self.stop.subscribe();
        if *stop.borrow_and_update() {
            return Err(StudioError::Message("render queue is shutting down".into()));
        }
        let path = tools::arg_str(args, "output_rel_path").map_err(StudioError::Validation)?;
        let output = studio_video::tools::resolve_safe_workspace_path(&ctx.root_path, &path)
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
        let data_dir = resolve_data_dir(&config.data_dir);
        let canonical_data_dir = resolve_canonical_path(&data_dir).map_err(super::native::error)?;
        let format = tools::export_format(args).map_err(StudioError::Validation)?;
        let render_staging_root = canonical_data_dir.join("render-staging");
        let staging_dir_name = format!("{id}_{}", os_core::id::next_id("s"));
        let job_staging_dir = render_staging_root.join(&staging_dir_name);
        let staging_output_path = job_staging_dir.join(format!("{id}.tmp.{format}"));

        // Validate data_dir and per-job staging path against canonical physical paths
        // of ALL registered workspace roots (plus current session root).
        {
            let registered = roots.read();
            for protected_root in std::iter::once(&output.real_root).chain(registered.iter()) {
                let canonical_root =
                    resolve_canonical_path(protected_root).map_err(super::native::error)?;
                if is_within_normalized(&canonical_root, &canonical_data_dir)
                    || is_within_normalized(&canonical_data_dir, &canonical_root)
                    || is_within_normalized(&canonical_root, &staging_output_path)
                    || is_within_normalized(&staging_output_path, &canonical_root)
                {
                    return Err(StudioError::Validation(
                        "render staging must live outside all registered workspace roots".into(),
                    ));
                }
            }
        }

        ensure_private_staging_dir(&render_staging_root, &job_staging_dir)?;
        let reservation_guard = ReservationGuard::acquire(
            &canonical_data_dir,
            &id,
            &output_key,
            &path,
            &job_staging_dir,
        )
        .inspect_err(|_| {
            let _ = std::fs::remove_dir(&job_staging_dir);
        })?;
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
            width: args.get("width").and_then(tools::render_dimension),
            height: args.get("height").and_then(tools::render_dimension),
            fps: args.get("fps").and_then(Value::as_f64),
            format: tools::arg_str_opt(args, "format"),
            codec: tools::arg_str_opt(args, "codec"),
            staging_output_path: Some(staging_output_path.to_string_lossy().into_owned()),
        };
        let recorder = lock_checked(&self.recorder, "recorder")?.clone();
        let token = CancellationToken::new();
        let done = Arc::new(Notify::new());
        let commit_gate = RenderCommitGate::with_reservation(
            reservation_guard.disarm_into_task(Some(staging_output_path)),
        );
        let (initial, ready, waiting, initial_stats) = {
            let mut records = lock_checked(&self.records, "records")?;
            let mut index = lock_checked(&self.index, "index")?;
            let mut controls = lock_checked(&self.controls, "controls")?;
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
            controls.insert(
                id.clone(),
                JobControl {
                    cancel: token.clone(),
                    done: done.clone(),
                    commit_gate: commit_gate.clone(),
                },
            );
            prune_locked(&mut records, &mut index);
            (record, ready, waiting, gate.stats())
        };

        let records = self.records.clone();
        let index = self.index.clone();
        let controls = self.controls.clone();
        let render_timeout = config.render_timeout;
        let runner = self.runner.clone();
        let cancel = token;
        let initial_for_task = initial.clone();
        let output_key_for_task = output_key;
        let job_staging_dir_for_task = job_staging_dir;
        let job_id = id;
        let render = tokio::spawn(async move {
            let (permit, gate_error) = match waiting {
                Some(slot) => tokio::select! {
                    biased;
                    _ = stop.changed() => {
                        if commit_gate.try_cancel() != RenderCommitOutcome::Committed {
                            cancel.cancel();
                        }
                        (None, None)
                    }
                    _ = cancel.cancelled() => (None, None),
                    p = slot => match p {
                        Ok(permit) => (Some(permit), None),
                        Err(err) => (None, Some(err.to_string())),
                    },
                },
                None => (ready, None),
            };
            let result = if let Some(err) = gate_error {
                RenderEnd::Failed(err)
            } else if permit.is_some() {
                {
                    let mut records = lock_recover(&records);
                    if let Some(job) = records.get_mut(&job_id) {
                        job.status = RenderJobStatus::Running;
                        job.started_at_ms.get_or_insert_with(now_ms);
                    }
                }
                if commit_gate.state() == RenderCommitOutcome::Cancelled || cancel.is_cancelled() {
                    let _ = commit_gate.try_cancel();
                    RenderEnd::Cancelled
                } else {
                    match tokio::time::timeout(
                        render_timeout,
                        runner.run_with_commit_gate(&spec, &cancel, &commit_gate),
                    )
                    .await
                    {
                        Ok(Ok(path)) => {
                            if commit_gate.state() == RenderCommitOutcome::Committed {
                                RenderEnd::Completed(path)
                            } else {
                                RenderEnd::Cancelled
                            }
                        }
                        Ok(Err(error)) => {
                            if commit_gate.state() == RenderCommitOutcome::Cancelled
                                || cancel.is_cancelled()
                            {
                                RenderEnd::Cancelled
                            } else {
                                RenderEnd::Failed(error)
                            }
                        }
                        Err(_) => {
                            if commit_gate.try_cancel() != RenderCommitOutcome::Committed {
                                cancel.cancel();
                            }
                            RenderEnd::Failed(format!(
                                "render timed out after {} seconds",
                                render_timeout.as_secs()
                            ))
                        }
                    }
                }
            } else {
                RenderEnd::Cancelled
            };

            let record = {
                let mut records = lock_recover(&records);
                let mut index = lock_recover(&index);
                index.in_flight.remove(&output_key_for_task);
                let record = if let Some(job) = records.get_mut(&job_id) {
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
                        && !has_incomplete_publish_journal(Path::new(staging))
                    {
                        let _ = std::fs::remove_file(staging);
                    }
                    // Best-effort removal only when empty so test sidecars and pending journals are preserved.
                    let _ = std::fs::remove_dir(&job_staging_dir_for_task);
                    job.clone()
                } else {
                    drop(permit);
                    initial_for_task
                };
                prune_locked(&mut records, &mut index);
                record
            };
            drop(commit_gate);
            lock_recover(&controls).remove(&job_id);
            if let Some(recorder) = recorder {
                recorder(record.clone());
            }
            done.notify_waiters();
            record
        });
        let (job, stats) = if args.get("wait") == Some(&Value::Bool(true)) {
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

mod recovery;
mod reservation;
pub(crate) use reservation::TaskReservation;
use reservation::*;

pub(super) fn resolve_data_dir(data_dir: &Path) -> PathBuf {
    if data_dir.is_absolute() {
        data_dir.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(data_dir)
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "render_jobs_tests.rs"]
mod render_jobs_tests;
