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
        )?;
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
        let task_reservation = reservation_guard.disarm_into_task(Some(staging_output_path));
        let render = tokio::spawn(async move {
            let _task_reservation = task_reservation;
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
            drop(_task_reservation);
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
    pub fn reconcile_startup(&self, data_dir: &Path) -> Result<usize, StudioError> {
        self.reconcile_startup_with_sync(data_dir, runner::sync_parent_dir_best_effort)
    }

    pub(crate) fn reconcile_startup_with_sync(
        &self,
        data_dir: &Path,
        mut sync_fn: impl FnMut(&Path) -> std::io::Result<()>,
    ) -> Result<usize, StudioError> {
        let abs_data_dir = resolve_data_dir(data_dir);
        let canonical_data_dir =
            resolve_canonical_path(&abs_data_dir).map_err(super::native::error)?;
        let reservations_root = abs_data_dir.join("render-reservations");
        let render_staging_root = canonical_data_dir.join("render-staging");
        let mut reconciled = 0usize;

        if reservations_root.exists() {
            for subdir in ["jobs", "outputs"] {
                let dir = reservations_root.join(subdir);
                if !dir.exists() {
                    continue;
                }
                let dir_meta = match std::fs::symlink_metadata(&dir) {
                    Ok(m) => m,
                    Err(_) => continue,
                };
                if os_core::path_guard::is_reparse_or_symlink(&dir_meta) || !dir_meta.is_dir() {
                    continue;
                }
                let entries = match std::fs::read_dir(&dir) {
                    Ok(e) => e,
                    Err(_) => continue,
                };
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.extension().and_then(|s| s.to_str()) != Some("json") {
                        continue;
                    }
                    let lock_path = path.with_extension("lock");
                    // Keep `.lock` persistent on disk; mutate and remove `.json` strictly while holding the lock.
                    if let Ok(Some(lock)) = try_acquire_file_lock(&lock_path) {
                        if let Ok(bytes) = std::fs::read(&path)
                            && let Ok(meta) = serde_json::from_slice::<PersistedReservation>(&bytes)
                        {
                            let staging_dir = Path::new(&meta.staging_dir);
                            recover_publish_journals_in_dir(
                                &render_staging_root,
                                staging_dir,
                                &mut sync_fn,
                            )?;
                            cleanup_stale_staging_dir(&render_staging_root, staging_dir);
                        }
                        let _ = std::fs::remove_file(&path);
                        drop(lock);
                        reconciled += 1;
                    }
                }
            }
        }

        // Also recover any orphaned publish journals left inside `render-staging/*`.
        if let Ok(root_meta) = std::fs::symlink_metadata(&render_staging_root)
            && !os_core::path_guard::is_reparse_or_symlink(&root_meta)
            && root_meta.is_dir()
            && let Ok(entries) = std::fs::read_dir(&render_staging_root)
        {
            for entry in entries.flatten() {
                let dir_path = entry.path();
                if let Ok(meta) = std::fs::symlink_metadata(&dir_path)
                    && !os_core::path_guard::is_reparse_or_symlink(&meta)
                    && meta.is_dir()
                {
                    let recovered = recover_publish_journals_in_dir(
                        &render_staging_root,
                        &dir_path,
                        &mut sync_fn,
                    )?;
                    if recovered > 0 {
                        cleanup_stale_staging_dir(&render_staging_root, &dir_path);
                        reconciled += recovered;
                    }
                }
            }
        }

        Ok(reconciled)
    }
}

pub(super) fn resolve_data_dir(data_dir: &Path) -> PathBuf {
    if data_dir.is_absolute() {
        data_dir.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(data_dir)
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct PersistedReservation {
    job_id: String,
    output_rel_path: String,
    staging_dir: String,
    created_at_ms: u64,
}

struct ReservationGuard {
    armed: bool,
    job_staging_dir: PathBuf,
    output_lock: Option<HostFileLock>,
    job_lock: Option<HostFileLock>,
    output_meta_path: PathBuf,
    job_meta_path: PathBuf,
}

impl ReservationGuard {
    fn acquire(
        canonical_data_dir: &Path,
        job_id: &str,
        output_key: &Path,
        output_rel_path: &str,
        job_staging_dir: &Path,
    ) -> Result<Self, StudioError> {
        let reservations_root = canonical_data_dir.join("render-reservations");
        let jobs_dir = reservations_root.join("jobs");
        let outputs_dir = reservations_root.join("outputs");
        for dir in [&reservations_root, &jobs_dir, &outputs_dir] {
            std::fs::create_dir_all(dir).map_err(|err| {
                StudioError::Message(format!(
                    "cannot create render reservations dir {}: {err}",
                    dir.display()
                ))
            })?;
            let meta = std::fs::symlink_metadata(dir).map_err(|err| {
                StudioError::Message(format!(
                    "stat render reservations dir {}: {err}",
                    dir.display()
                ))
            })?;
            if os_core::path_guard::is_reparse_or_symlink(&meta) || !meta.is_dir() {
                return Err(StudioError::Validation(format!(
                    "render reservations directory is unsafe: {}",
                    dir.display()
                )));
            }
        }

        let output_hash = sha256_hex(output_key.to_string_lossy().as_bytes());
        let output_lock_path = outputs_dir.join(format!("{output_hash}.lock"));
        let output_meta_path = outputs_dir.join(format!("{output_hash}.json"));
        let output_lock = try_acquire_file_lock(&output_lock_path)
            .map_err(|err| {
                StudioError::Message(format!(
                    "failed acquiring output reservation lock {}: {err}",
                    output_lock_path.display()
                ))
            })?
            .ok_or_else(|| {
                StudioError::Validation(format!(
                    "concurrent render already queued or running for output path {output_rel_path}"
                ))
            })?;

        let job_hash = sha256_hex(job_id.as_bytes());
        let job_lock_path = jobs_dir.join(format!("{job_hash}.lock"));
        let job_meta_path = jobs_dir.join(format!("{job_hash}.json"));
        let job_lock = try_acquire_file_lock(&job_lock_path)
            .map_err(|err| {
                StudioError::Message(format!(
                    "failed acquiring job reservation lock {}: {err}",
                    job_lock_path.display()
                ))
            })?
            .ok_or_else(|| StudioError::Validation(format!("duplicate render job_id: {job_id}")))?;

        let mut guard = Self {
            armed: true,
            job_staging_dir: job_staging_dir.to_path_buf(),
            output_lock: Some(output_lock),
            job_lock: Some(job_lock),
            output_meta_path,
            job_meta_path,
        };

        let meta = PersistedReservation {
            job_id: job_id.to_owned(),
            output_rel_path: output_rel_path.to_owned(),
            staging_dir: job_staging_dir.to_string_lossy().into_owned(),
            created_at_ms: u64::try_from(now_ms()).unwrap_or_default(),
        };
        let bytes = serde_json::to_vec(&meta)
            .map_err(|err| StudioError::Message(format!("serialize reservation: {err}")))?;
        std::fs::write(&guard.output_meta_path, &bytes).map_err(|err| {
            StudioError::Message(format!(
                "write output reservation {}: {err}",
                guard.output_meta_path.display()
            ))
        })?;
        std::fs::write(&guard.job_meta_path, &bytes).map_err(|err| {
            StudioError::Message(format!(
                "write job reservation {}: {err}",
                guard.job_meta_path.display()
            ))
        })?;
        guard.armed = true;
        Ok(guard)
    }

    fn disarm_into_task(mut self, staging_output_path: Option<PathBuf>) -> TaskReservation {
        self.armed = false;
        TaskReservation {
            output_lock: self.output_lock.take(),
            job_lock: self.job_lock.take(),
            output_meta_path: std::mem::take(&mut self.output_meta_path),
            job_meta_path: std::mem::take(&mut self.job_meta_path),
            staging_output_path,
        }
    }
}

impl Drop for ReservationGuard {
    fn drop(&mut self) {
        if self.armed {
            // Mutate/clear reservation metadata strictly while holding the advisory OS locks,
            // and keep `.lock` files persistent on disk for Unix inode continuity.
            let _ = std::fs::remove_file(&self.output_meta_path);
            let _ = std::fs::remove_file(&self.job_meta_path);
            let _ = self.output_lock.take();
            let _ = self.job_lock.take();
            let _ = std::fs::remove_dir(&self.job_staging_dir);
        }
    }
}

struct TaskReservation {
    output_lock: Option<HostFileLock>,
    job_lock: Option<HostFileLock>,
    output_meta_path: PathBuf,
    job_meta_path: PathBuf,
    staging_output_path: Option<PathBuf>,
}

impl Drop for TaskReservation {
    fn drop(&mut self) {
        // Clear reservation metadata strictly while holding the advisory OS locks, and
        // only after any publish state transitions have completed or been safely aborted.
        let pending_publish = self
            .staging_output_path
            .as_deref()
            .is_some_and(has_incomplete_publish_journal);
        if !pending_publish {
            let _ = std::fs::remove_file(&self.output_meta_path);
            let _ = std::fs::remove_file(&self.job_meta_path);
        }
        let _ = self.output_lock.take();
        let _ = self.job_lock.take();
    }
}

fn has_incomplete_publish_journal(staging: &Path) -> bool {
    let journal_path = runner::publish_journal_path(staging);
    let Ok(bytes) = std::fs::read(&journal_path) else {
        return false;
    };
    let Ok(intent) = serde_json::from_slice::<runner::PublishIntent>(&bytes) else {
        return true;
    };
    intent.state != runner::PublishState::Synced
}

fn recover_publish_journals_in_dir(
    render_staging_root: &Path,
    staging_dir: &Path,
    sync_fn: &mut impl FnMut(&Path) -> std::io::Result<()>,
) -> Result<usize, StudioError> {
    if !is_within_normalized(render_staging_root, staging_dir) || staging_dir == render_staging_root
    {
        return Ok(0);
    }
    let Ok(meta) = std::fs::symlink_metadata(staging_dir) else {
        return Ok(0);
    };
    if os_core::path_guard::is_reparse_or_symlink(&meta) || !meta.is_dir() {
        return Ok(0);
    }
    let entries = std::fs::read_dir(staging_dir).map_err(|err| {
        StudioError::Message(format!(
            "cannot inspect staging dir {}: {err}",
            staging_dir.display()
        ))
    })?;
    let mut recovered = 0usize;
    for entry in entries.flatten() {
        let journal_path = entry.path();
        let Some(name) = journal_path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !name.ends_with(".publish-journal.json") {
            continue;
        }
        let bytes = std::fs::read(&journal_path).map_err(|err| {
            StudioError::Message(format!(
                "cannot read publish journal {}: {err}",
                journal_path.display()
            ))
        })?;
        let mut intent: runner::PublishIntent = serde_json::from_slice(&bytes).map_err(|err| {
            StudioError::Message(format!(
                "corrupt publish journal {}: {err}",
                journal_path.display()
            ))
        })?;

        let verified = studio_video::tools::resolve_safe_workspace_path(
            &intent.root_path,
            &intent.output_rel_path,
        )
        .map_err(super::native::error)?;
        let target = verified.abs_path;
        let target_parent = target.parent().ok_or_else(|| {
            StudioError::Message(format!(
                "recovered publish target has no parent: {}",
                target.display()
            ))
        })?;

        match intent.state {
            runner::PublishState::Staging => {
                if let Some(temp) = &intent.temp_path {
                    let _ = std::fs::remove_file(temp);
                }
                let _ = std::fs::remove_file(&intent.staging_path);
                let _ = std::fs::remove_file(&journal_path);
                recovered += 1;
            }
            runner::PublishState::Replacing => {
                if let Some(temp_str) = &intent.temp_path {
                    let temp = Path::new(temp_str);
                    if temp.exists() {
                        let temp_meta = std::fs::symlink_metadata(temp).map_err(|err| {
                            StudioError::Message(format!(
                                "stat recovery temp {}: {err}",
                                temp.display()
                            ))
                        })?;
                        if os_core::path_guard::is_reparse_or_symlink(&temp_meta)
                            || !temp_meta.is_file()
                        {
                            return Err(StudioError::Validation(format!(
                                "recovery temp file is unsafe: {}",
                                temp.display()
                            )));
                        }
                        std::fs::create_dir_all(target_parent).map_err(|err| {
                            StudioError::Message(format!(
                                "create recovery target dir {}: {err}",
                                target_parent.display()
                            ))
                        })?;
                        runner::atomic_rename_with_retry(temp, &target).map_err(|err| {
                            StudioError::Message(format!(
                                "complete cross-volume publish {}: {err}",
                                target.display()
                            ))
                        })?;
                    } else if !target.exists() {
                        return Err(StudioError::Message(format!(
                            "incomplete cross-volume publish missing temp and target: {}",
                            target.display()
                        )));
                    }
                } else {
                    let staging = Path::new(&intent.staging_path);
                    if staging.exists() {
                        let staging_meta = std::fs::symlink_metadata(staging).map_err(|err| {
                            StudioError::Message(format!(
                                "stat recovery staging {}: {err}",
                                staging.display()
                            ))
                        })?;
                        if os_core::path_guard::is_reparse_or_symlink(&staging_meta)
                            || !staging_meta.is_file()
                        {
                            return Err(StudioError::Validation(format!(
                                "recovery staging file is unsafe: {}",
                                staging.display()
                            )));
                        }
                        std::fs::create_dir_all(target_parent).map_err(|err| {
                            StudioError::Message(format!(
                                "create recovery target dir {}: {err}",
                                target_parent.display()
                            ))
                        })?;
                        if std::fs::rename(staging, &target).is_err() {
                            runner::publish_staging_with_all_hooks(
                                Path::new(&intent.root_path),
                                staging,
                                &intent.output_rel_path,
                                None,
                                None,
                                true,
                                |src, dst| std::fs::rename(src, dst),
                                |src, dst| {
                                    runner::copy_verified_staging_cancellable(src, dst, None, None)
                                },
                                |dir| sync_fn(dir),
                            )
                            .map_err(StudioError::Message)?;
                            recovered += 1;
                            continue;
                        }
                    } else if !target.exists() {
                        return Err(StudioError::Message(format!(
                            "incomplete publish missing staging and target: {}",
                            target.display()
                        )));
                    }
                }

                sync_fn(target_parent).map_err(|err| {
                    StudioError::Message(format!(
                        "cannot sync recovered render output directory {}: {err}",
                        target_parent.display()
                    ))
                })?;
                intent.state = runner::PublishState::Synced;
                intent.updated_at_ms = now_ms();
                runner::write_publish_intent_durable(
                    &journal_path,
                    &intent,
                    &mut runner::sync_parent_dir_best_effort,
                )
                .map_err(|err| {
                    StudioError::Message(format!("cannot persist synced recovery state: {err}"))
                })?;
                let _ = std::fs::remove_file(&intent.staging_path);
                let _ = std::fs::remove_file(&journal_path);
                recovered += 1;
            }
            runner::PublishState::Synced => {
                if let Some(temp) = &intent.temp_path {
                    let _ = std::fs::remove_file(temp);
                }
                let _ = std::fs::remove_file(&intent.staging_path);
                let _ = std::fs::remove_file(&journal_path);
                recovered += 1;
            }
        }
    }
    Ok(recovered)
}

fn cleanup_stale_staging_dir(render_staging_root: &Path, staging_dir: &Path) {
    if !is_within_normalized(render_staging_root, staging_dir) || staging_dir == render_staging_root
    {
        return;
    }
    let Ok(meta) = std::fs::symlink_metadata(staging_dir) else {
        return;
    };
    if os_core::path_guard::is_reparse_or_symlink(&meta) || !meta.is_dir() {
        return;
    }
    if let Ok(entries) = std::fs::read_dir(staging_dir) {
        for entry in entries.flatten() {
            let entry_path = entry.path();
            if let Ok(entry_meta) = std::fs::symlink_metadata(&entry_path)
                && !os_core::path_guard::is_reparse_or_symlink(&entry_meta)
                && entry_meta.is_file()
            {
                let _ = std::fs::remove_file(&entry_path);
            }
        }
    }
    let _ = std::fs::remove_dir(staging_dir);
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
    std::fs::create_dir(job_staging_dir).map_err(|err| {
        if err.kind() == std::io::ErrorKind::AlreadyExists {
            StudioError::Validation(format!(
                "per-job render staging directory already exists: {}",
                job_staging_dir.display()
            ))
        } else {
            StudioError::Message(format!(
                "cannot create per-job render staging directory {}: {err}",
                job_staging_dir.display()
            ))
        }
    })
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

    #[tokio::test]
    async fn case_variant_jobs_keep_distinct_staging_dirs_and_startup_reconciles_stale_reservations()
     {
        struct StagingCaptureRunner {
            staging_dirs: Arc<Mutex<Vec<PathBuf>>>,
        }

        #[async_trait]
        impl runner::RenderRunner for StagingCaptureRunner {
            async fn run(
                &self,
                spec: &RenderJobSpec,
                _cancel: &CancellationToken,
            ) -> Result<String, String> {
                let staging = PathBuf::from(spec.staging_output_path.as_deref().unwrap());
                self.staging_dirs
                    .lock()
                    .unwrap()
                    .push(staging.parent().unwrap().to_path_buf());
                let out = Path::new(&spec.root_path).join(&spec.output_rel_path);
                if let Some(parent) = out.parent() {
                    std::fs::create_dir_all(parent).unwrap();
                }
                std::fs::write(&out, b"mp4").unwrap();
                Ok(out.to_string_lossy().into_owned())
            }
        }

        let root = test_dir();
        let data = test_dir();
        let staging_dirs = Arc::new(Mutex::new(Vec::new()));
        let runner = Arc::new(StagingCaptureRunner {
            staging_dirs: staging_dirs.clone(),
        });
        let jobs = RenderJobs::new(runner);
        let cfg = VideoWorkerConfig {
            data_dir: data.clone(),
            render_concurrency_limit: 2,
            render_timeout: Duration::from_secs(10),
            ..VideoWorkerConfig::default()
        };
        let gate = RenderGate::with_lock_dir(2, data.join("locks").join("render_gate"));
        let ctx = test_ctx(root.clone());
        let roots = RegisteredProjectRoots::default();

        let args_a = json!({"job_id": "jobA", "output_rel_path": "out/a.mp4", "wait": true});
        let args_b = json!({"job_id": "joba", "output_rel_path": "out/b.mp4", "wait": true});
        let (res_a, res_b) = tokio::join!(
            jobs.export(&cfg, &gate, &roots, &ctx, &args_a),
            jobs.export(&cfg, &gate, &roots, &ctx, &args_b),
        );
        assert!(res_a.unwrap().ok);
        assert!(res_b.unwrap().ok);

        let recorded_dirs = staging_dirs.lock().unwrap().clone();
        assert_eq!(recorded_dirs.len(), 2);
        assert_ne!(
            recorded_dirs[0].to_string_lossy().to_ascii_lowercase(),
            recorded_dirs[1].to_string_lossy().to_ascii_lowercase()
        );

        // Seed one stale reservation (no live lock holder) and one live reservation (lock held).
        let canonical_data = resolve_canonical_path(&data).unwrap();
        let res_jobs = canonical_data.join("render-reservations").join("jobs");
        std::fs::create_dir_all(&res_jobs).unwrap();
        let stale_staging = canonical_data.join("render-staging").join("crashed_s_1");
        std::fs::create_dir_all(&stale_staging).unwrap();
        std::fs::write(stale_staging.join("crashed.tmp.mp4"), b"stale").unwrap();
        let stale_meta = PersistedReservation {
            job_id: "crashed".into(),
            output_rel_path: "out/crashed.mp4".into(),
            staging_dir: stale_staging.to_string_lossy().into_owned(),
            created_at_ms: 1,
        };
        std::fs::write(
            res_jobs.join("stale.json"),
            serde_json::to_vec(&stale_meta).unwrap(),
        )
        .unwrap();

        let live_lock_path = res_jobs.join("live.lock");
        let live_lock = try_acquire_file_lock(&live_lock_path)
            .unwrap()
            .expect("acquire live reservation lock");
        let live_staging = canonical_data.join("render-staging").join("live_s_2");
        std::fs::create_dir_all(&live_staging).unwrap();
        let live_meta = PersistedReservation {
            job_id: "live".into(),
            output_rel_path: "out/live.mp4".into(),
            staging_dir: live_staging.to_string_lossy().into_owned(),
            created_at_ms: 2,
        };
        std::fs::write(
            res_jobs.join("live.json"),
            serde_json::to_vec(&live_meta).unwrap(),
        )
        .unwrap();

        let reconciled = jobs.reconcile_startup(&data).unwrap();
        assert_eq!(reconciled, 1);
        assert!(!res_jobs.join("stale.json").exists());
        assert!(!stale_staging.exists());
        assert!(res_jobs.join("live.json").exists());
        assert!(live_staging.exists());

        drop(live_lock);
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&data);
    }
}

#[cfg(test)]
#[path = "render_jobs_tests.rs"]
mod render_jobs_tests;
