//! Host-owned render history and output reservations shared by all video sessions.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex, MutexGuard, PoisonError,
    atomic::{AtomicU64, Ordering},
};
use std::time::Duration;

use os_studio_sdk::{StudioError, StudioSessionCtx, ToolResult};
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
        let canonical_data_dir = resolve_canonical_path(&data_dir).map_err(super::native::error)?;
        let format = tools::export_format(args).map_err(StudioError::Validation)?;
        let render_staging_root = canonical_data_dir.join("render-staging");
        let job_staging_dir = render_staging_root.join(&id);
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
        let commit_gate = RenderCommitGate::new();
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
            let permit = match waiting {
                Some(slot) => tokio::select! {
                    biased;
                    _ = stop.changed() => {
                        if commit_gate.try_cancel() != RenderCommitOutcome::Committed {
                            cancel.cancel();
                        }
                        None
                    }
                    _ = cancel.cancelled() => None,
                    p = slot => p.ok(),
                },
                None => ready,
            };
            let result = if permit.is_some() {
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
                    {
                        let _ = std::fs::remove_file(staging);
                    }
                    // Best-effort removal only when empty so test sidecars are not clobbered.
                    let _ = std::fs::remove_dir(&job_staging_dir_for_task);
                    job.clone()
                } else {
                    drop(permit);
                    initial_for_task
                };
                prune_locked(&mut records, &mut index);
                record
            };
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

fn ensure_private_staging_dir(
    render_staging_root: &Path,
    job_staging_dir: &Path,
) -> Result<(), StudioError> {
    std::fs::create_dir_all(render_staging_root).map_err(|err| {
        StudioError::Message(format!(
            "cannot create render staging root {}: {err}",
            render_staging_root.display()
        ))
    })?;
    let root_meta = std::fs::symlink_metadata(render_staging_root).map_err(|err| {
        StudioError::Message(format!(
            "stat render staging root {}: {err}",
            render_staging_root.display()
        ))
    })?;
    if os_core::path_guard::is_reparse_or_symlink(&root_meta) || !root_meta.is_dir() {
        return Err(StudioError::Validation(format!(
            "render staging root is unsafe or not a directory: {}",
            render_staging_root.display()
        )));
    }
    match std::fs::create_dir(job_staging_dir) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            let meta = std::fs::symlink_metadata(job_staging_dir).map_err(|e| {
                StudioError::Message(format!(
                    "stat per-job render staging directory {}: {e}",
                    job_staging_dir.display()
                ))
            })?;
            if os_core::path_guard::is_reparse_or_symlink(&meta) || !meta.is_dir() {
                return Err(StudioError::Validation(format!(
                    "per-job render staging directory is unsafe: {}",
                    job_staging_dir.display()
                )));
            }
            Ok(())
        }
        Err(err) => Err(StudioError::Message(format!(
            "cannot create per-job render staging directory {}: {err}",
            job_staging_dir.display()
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use std::sync::atomic::AtomicU64;

    struct BlockingRunner {
        started: Arc<Notify>,
        cancelled: Arc<Notify>,
    }

    #[async_trait]
    impl runner::RenderRunner for BlockingRunner {
        async fn run(
            &self,
            _spec: &RenderJobSpec,
            cancel: &CancellationToken,
        ) -> Result<String, String> {
            self.started.notify_waiters();
            cancel.cancelled().await;
            self.cancelled.notify_waiters();
            Err("render cancelled".into())
        }
    }

    fn test_dir() -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let dir = std::env::temp_dir().join(format!(
            "meridian-render-jobs-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn test_ctx(root: PathBuf) -> StudioSessionCtx {
        StudioSessionCtx {
            studio_id: "video".into(),
            workspace_id: "ws-1".into(),
            root_path: root,
            thread_id: "thr-1".into(),
            role_id: "director".into(),
            focus_json: None,
        }
    }

    fn test_config(data_dir: PathBuf) -> VideoWorkerConfig {
        VideoWorkerConfig {
            data_dir,
            render_concurrency_limit: 1,
            render_timeout: Duration::from_secs(10),
            ..VideoWorkerConfig::default()
        }
    }

    fn poison_mutex<T: Send + 'static>(mutex: Arc<Mutex<T>>) {
        let _ = std::thread::spawn(move || {
            let _guard = mutex.lock().unwrap();
            panic!("intentional lock poison for test");
        })
        .join();
    }

    #[tokio::test]
    async fn poisoned_locks_fail_closed_without_panicking_or_aborting_on_drop() {
        let root = test_dir();
        let data = test_dir();
        let started = Arc::new(Notify::new());
        let cancelled = Arc::new(Notify::new());
        let runner = Arc::new(BlockingRunner {
            started: started.clone(),
            cancelled: cancelled.clone(),
        });
        let jobs = RenderJobs::new(runner);
        let cfg = test_config(data.clone());
        let gate = RenderGate::new(1);
        let ctx = test_ctx(root.clone());

        poison_mutex(jobs.records.clone());
        poison_mutex(jobs.controls.clone());

        let export_err = jobs
            .export(
                &cfg,
                &gate,
                &RegisteredProjectRoots::default(),
                &ctx,
                &json!({"job_id": "j1", "output_rel_path": "out/a.mp4"}),
            )
            .await
            .unwrap_err();
        assert!(export_err.to_string().contains("poisoned"));

        let cancel_err = jobs.cancel(Some("ws-1"), "j1").await.unwrap_err();
        assert!(cancel_err.to_string().contains("poisoned"));

        let envelope = jobs.status(None, &gate, None);
        assert!(envelope.jobs.unwrap().is_empty());

        jobs.shutdown().await;
        drop(jobs);

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&data);
    }

    #[tokio::test]
    async fn queued_cancellation_releases_in_flight_output_and_drop_cancels_running_jobs() {
        let root = test_dir();
        let data = test_dir();
        let started = Arc::new(Notify::new());
        let cancelled = Arc::new(Notify::new());
        let runner = Arc::new(BlockingRunner {
            started: started.clone(),
            cancelled: cancelled.clone(),
        });
        let jobs = RenderJobs::new(runner);
        let cfg = test_config(data.clone());
        let gate = RenderGate::new(1);
        let ctx = test_ctx(root.clone());

        let roots = RegisteredProjectRoots::default();
        let first = jobs
            .export(
                &cfg,
                &gate,
                &roots,
                &ctx,
                &json!({"job_id": "job_running", "output_rel_path": "out/one.mp4", "wait": false}),
            )
            .await
            .unwrap();
        assert_eq!(first.content[0]["job"]["status"], json!("running"));
        started.notified().await;

        let second = jobs
            .export(
                &cfg,
                &gate,
                &roots,
                &ctx,
                &json!({"job_id": "job_queued", "output_rel_path": "out/two.mp4", "wait": false}),
            )
            .await
            .unwrap();
        assert_eq!(second.content[0]["job"]["status"], json!("queued"));

        let cancelled_record = jobs.cancel(Some("ws-1"), "job_queued").await.unwrap();
        assert_eq!(cancelled_record.status, RenderJobStatus::Cancelled);
        assert_eq!(
            cancelled_record.error.as_deref(),
            Some("render cancelled while queued")
        );

        let requeued = jobs
            .export(
                &cfg,
                &gate,
                &roots,
                &ctx,
                &json!({"job_id": "job_queued_2", "output_rel_path": "out/two.mp4", "wait": false}),
            )
            .await
            .unwrap();
        assert_eq!(requeued.content[0]["job"]["status"], json!("queued"));

        // Dropping RenderJobs cancels active and queued jobs without panicking.
        drop(jobs);
        tokio::time::timeout(Duration::from_secs(2), cancelled.notified())
            .await
            .expect("drop cancels active runner");

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&data);
    }

    #[tokio::test]
    async fn export_after_shutdown_fails_closed() {
        let root = test_dir();
        let data = test_dir();
        let runner = Arc::new(BlockingRunner {
            started: Arc::new(Notify::new()),
            cancelled: Arc::new(Notify::new()),
        });
        let jobs = RenderJobs::new(runner);
        let cfg = test_config(data.clone());
        let gate = RenderGate::new(1);
        let ctx = test_ctx(root.clone());

        jobs.shutdown().await;
        let err = jobs
            .export(
                &cfg,
                &gate,
                &RegisteredProjectRoots::default(),
                &ctx,
                &json!({"job_id": "after_shutdown", "output_rel_path": "out/a.mp4"}),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("shutting down"));
        assert!(jobs.status(None, &gate, None).jobs.unwrap().is_empty());

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&data);
    }
}
