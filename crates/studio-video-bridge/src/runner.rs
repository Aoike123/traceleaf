//! One NDJSON request and one terminal response per Remotion process.

use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use async_trait::async_trait;
use os_core::process::AsyncProcessTree;
use serde::{Deserialize, Serialize};
#[cfg(unix)]
use std::os::fd::AsRawFd as PipeHandle;
#[cfg(windows)]
use std::os::windows::io::AsRawHandle as PipeHandle;
use studio_video::tools::resolve_safe_workspace_path;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use crate::{
    RenderJobRecord, RenderJobSpec, RenderJobStatus, VideoWorkerConfig,
    protocol::RENDER_PROTOCOL_VERSION,
};

const MAX_RUNNER_PIPE_BYTES: usize = 4 * 1024 * 1024;

/// Terminal commit state shared between [`RenderJobs`] and [`ProcessRenderRunner`].
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderCommitOutcome {
    Pending,
    Committed,
    Cancelled,
}

/// Synchronizes cancellation with the atomic replace commit point of a render export.
#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct RenderCommitGate {
    state: Arc<Mutex<RenderCommitOutcome>>,
    // A timed-out spawn_blocking publisher can outlive its calling future.
    _reservation: Option<Arc<crate::render_jobs::TaskReservation>>,
}

impl Default for RenderCommitGate {
    fn default() -> Self {
        Self::new()
    }
}

impl RenderCommitGate {
    /// Creates a new commit gate in [`RenderCommitOutcome::Pending`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(RenderCommitOutcome::Pending)),
            _reservation: None,
        }
    }

    pub(crate) fn with_reservation(reservation: crate::render_jobs::TaskReservation) -> Self {
        Self {
            _reservation: Some(Arc::new(reservation)),
            ..Self::new()
        }
    }

    /// Returns the current commit adjudication state.
    #[must_use]
    pub fn state(&self) -> RenderCommitOutcome {
        *self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Transitions [`RenderCommitOutcome::Pending`] to [`RenderCommitOutcome::Cancelled`].
    ///
    /// If the atomic replace already committed, preserves [`RenderCommitOutcome::Committed`].
    pub fn try_cancel(&self) -> RenderCommitOutcome {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *guard == RenderCommitOutcome::Pending {
            *guard = RenderCommitOutcome::Cancelled;
        }
        *guard
    }

    /// Executes `op` under the commit lock unless already cancelled.
    pub fn try_commit<T, E>(
        &self,
        cancel: &CancellationToken,
        op: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, String>
    where
        E: std::fmt::Display,
    {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *guard == RenderCommitOutcome::Cancelled || cancel.is_cancelled() {
            *guard = RenderCommitOutcome::Cancelled;
            return Err("render cancelled".into());
        }
        let value = op().map_err(|err| err.to_string())?;
        *guard = RenderCommitOutcome::Committed;
        Ok(value)
    }

    /// Adjudicates a completed non-process runner when no explicit rename commit hook ran.
    pub fn mark_committed_if_not_cancelled(
        &self,
        cancel: &CancellationToken,
    ) -> RenderCommitOutcome {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *guard == RenderCommitOutcome::Pending {
            if cancel.is_cancelled() {
                *guard = RenderCommitOutcome::Cancelled;
            } else {
                *guard = RenderCommitOutcome::Committed;
            }
        }
        *guard
    }
}

/// Injectable execution seam: production uses [`ProcessRenderRunner`], tests
/// can supply a deterministic runner without spawning Node.
#[async_trait]
pub trait RenderRunner: Send + Sync {
    /// Renders one job and returns the published absolute output path.
    async fn run(&self, spec: &RenderJobSpec, cancel: &CancellationToken)
    -> Result<String, String>;

    /// Executes one job while adjudicating cancellation vs completion at the atomic replace point.
    #[doc(hidden)]
    async fn run_with_commit_gate(
        &self,
        spec: &RenderJobSpec,
        cancel: &CancellationToken,
        commit_gate: &RenderCommitGate,
    ) -> Result<String, String> {
        let result = self.run(spec, cancel).await;
        if result.is_ok()
            && commit_gate.mark_committed_if_not_cancelled(cancel) == RenderCommitOutcome::Cancelled
        {
            return Err("render cancelled".into());
        }
        result
    }
}

/// Production runner: one `node remotion-runner.ts` process per job.
pub struct ProcessRenderRunner {
    config: VideoWorkerConfig,
}

impl ProcessRenderRunner {
    pub fn new(config: VideoWorkerConfig) -> Self {
        Self { config }
    }
}

#[async_trait]
impl RenderRunner for ProcessRenderRunner {
    async fn run(
        &self,
        spec: &RenderJobSpec,
        cancel: &CancellationToken,
    ) -> Result<String, String> {
        run_process(&self.config, spec, cancel, None).await
    }

    async fn run_with_commit_gate(
        &self,
        spec: &RenderJobSpec,
        cancel: &CancellationToken,
        commit_gate: &RenderCommitGate,
    ) -> Result<String, String> {
        run_process(&self.config, spec, cancel, Some(commit_gate)).await
    }
}

#[derive(Deserialize)]
struct Reply {
    #[serde(default)]
    protocol_version: u32,
    ok: bool,
    job: Option<RenderJobRecord>,
    error: Option<String>,
}

/// Owns the runner until it has been reaped, including when its future is dropped.
struct RunnerChild {
    tree: AsyncProcessTree,
}

impl RunnerChild {
    async fn spawn(command: &mut Command) -> io::Result<Self> {
        let tree = AsyncProcessTree::spawn(command).await?;
        Ok(Self { tree })
    }

    async fn finish_tree(&mut self) -> io::Result<()> {
        self.tree.finish_tree().await
    }

    async fn kill_and_wait(&mut self) -> io::Result<ExitStatus> {
        self.tree.kill_and_wait().await
    }

    async fn terminal_status(
        &mut self,
        line: impl Future<Output = io::Result<usize>>,
    ) -> io::Result<ExitStatus> {
        #[cfg(windows)]
        let launcher = self
            .tree
            .child()
            .id()
            .ok_or_else(|| io::Error::other("Remotion launcher process has no pid"))?;
        tokio::pin!(line);
        let missing = || {
            io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Remotion runner exited without a response",
            )
        };
        let status = tokio::select! {
            biased;
            count = &mut line => {
                if count? == 0 { return Err(missing()); }
                return self.tree.child_mut().wait().await;
            }
            exit = self.tree.child_mut().wait() => exit?,
        };
        let writer_exited = async {
            #[cfg(windows)]
            if status.success() {
                const MAX_FORWARDED_RENDER: Duration = Duration::from_secs(24 * 60 * 60);
                tokio::time::timeout(MAX_FORWARDED_RENDER, self.tree.wait_for_writers(launcher))
                    .await
                    .map_err(|_| {
                        io::Error::new(
                            io::ErrorKind::TimedOut,
                            "forwarded Remotion runner timed out",
                        )
                    })??;
            }
            tokio::time::sleep(PIPE_GRACE).await;
            Ok::<(), io::Error>(())
        };
        tokio::select! {
            biased;
            count = &mut line => if count? == 0 { Err(missing()) } else { Ok(status) },
            result = writer_exited => { result?; Err(missing()) }
        }
    }
}

const PIPE_GRACE: Duration = Duration::from_millis(250);

#[cfg(all(test, windows))]
#[tokio::test]
async fn empty_job_finishes_while_an_external_stdout_handle_is_still_open() {
    use std::os::windows::io::OwnedHandle;
    let (reader, writer) = io::pipe().unwrap();
    let mut command = Command::new("cmd.exe");
    command
        .args(["/d", "/c", "exit", "0"])
        .stdout(writer.try_clone().unwrap());
    let mut runner = RunnerChild::spawn(&mut command).await.unwrap();
    let mut reader = tokio::fs::File::from_std(std::fs::File::from(OwnedHandle::from(reader)));
    let mut response = Vec::new();
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        runner.terminal_status(read_pipe(&mut reader, &mut response, true)),
    )
    .await
    .unwrap();
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
    drop(writer);
}

async fn read_pipe(
    pipe: &mut (impl AsyncRead + Unpin + PipeHandle),
    output: &mut Vec<u8>,
    first_line: bool,
) -> io::Result<usize> {
    let start = output.len();
    let mut buffer = [0; 8192];
    loop {
        #[cfg(windows)]
        let len = match os_core::process::windows_async::available_bytes(pipe)? {
            None => break,
            Some(0) => {
                tokio::time::sleep(Duration::from_millis(10)).await;
                continue;
            }
            Some(n) => n.min(buffer.len()),
        };
        #[cfg(unix)]
        let len = buffer.len();
        let n = pipe.read(&mut buffer[..len]).await?;
        if n == 0 {
            break;
        }
        if output.len() + n > MAX_RUNNER_PIPE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Remotion runner output exceeded 4 MiB limit",
            ));
        }
        output.extend_from_slice(&buffer[..n]);
        if first_line && buffer[..n].contains(&b'\n') {
            break;
        }
    }
    Ok(output.len() - start)
}

#[cfg(all(test, unix))]
mod tests;

/// Older host configurations name `index.ts`; current ones name the actual runner.
pub(crate) fn runner_script(worker_entry: &str) -> PathBuf {
    let entry = Path::new(worker_entry);
    match entry.file_name().and_then(|name| name.to_str()) {
        Some("index.ts") => entry.with_file_name("remotion-runner.ts"),
        _ => entry.to_path_buf(),
    }
}

/// Removes the host-owned staging file when the job fails or is cancelled,
/// unless a durable publish journal marks an in-progress target replacement.
struct StagingFile(Option<PathBuf>);

impl Drop for StagingFile {
    fn drop(&mut self) {
        if let Some(path) = &self.0
            && !publish_journal_path(path).exists()
        {
            let _ = fs::remove_file(path);
        }
    }
}

/// Owns the worker's temporary bundle and media even when the child is killed.
struct RenderScratch(PathBuf);

impl RenderScratch {
    fn beside(staging: &Path) -> Result<Self, String> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SERIAL: AtomicU64 = AtomicU64::new(0);
        loop {
            let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
            let dir = staging.with_file_name(format!(".remotion-{}-{serial}", std::process::id()));
            match fs::create_dir(&dir) {
                Ok(()) => return Ok(Self(dir)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("cannot create render scratch directory: {e}")),
            }
        }
    }
}

impl Drop for RenderScratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

mod publish;
pub(crate) use publish::*;

async fn run_process(
    config: &VideoWorkerConfig,
    spec: &RenderJobSpec,
    cancel: &CancellationToken,
    commit_gate: Option<&RenderCommitGate>,
) -> Result<String, String> {
    if cancel.is_cancelled() {
        return Err("render cancelled on shutdown".into());
    }
    let expected = Path::new(&spec.root_path).join(&spec.output_rel_path);
    let resolved = resolve_safe_workspace_path(&spec.root_path, &spec.output_rel_path)
        .map_err(|e| e.to_string())?;
    if resolved.abs_path != expected {
        return Err(format!(
            "render output changed while queued: {}",
            spec.output_rel_path
        ));
    }

    let staging = spec.staging_output_path.as_deref().map(PathBuf::from);
    let staging_guard = StagingFile(staging);
    let render_path = staging_guard.0.as_deref().unwrap_or(&expected);
    if staging_guard.0.is_some()
        && let Some(parent) = render_path.parent()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create render staging directory: {e}"))?;
        let _ = fs::remove_file(render_path);
    }

    let script = runner_script(&config.worker_entry);
    let mut request = serde_json::to_vec(spec).map_err(|e| e.to_string())?;
    request.push(b'\n');
    let mut command = Command::new(&config.node_bin);
    let scratch = staging_guard
        .0
        .as_deref()
        .map(RenderScratch::beside)
        .transpose()?;
    if let Some(scratch) = &scratch {
        command.env("MERIDIAN_RENDER_SCRATCH", &scratch.0);
    }
    command
        .arg(&script)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut runner = RunnerChild::spawn(&mut command)
        .await
        .map_err(|e| format!("cannot start {}: {e}", script.display()))?;
    let mut stdin = runner
        .tree
        .child_mut()
        .stdin
        .take()
        .ok_or("Remotion runner stdin pipe unavailable")?;
    let mut stdout = runner
        .tree
        .child_mut()
        .stdout
        .take()
        .ok_or("Remotion runner stdout pipe unavailable")?;
    let mut stderr = runner
        .tree
        .child_mut()
        .stderr
        .take()
        .ok_or("Remotion runner stderr pipe unavailable")?;
    let mut response = Vec::new();
    let mut diagnostics = Vec::new();
    let send = async move { stdin.write_all(&request).await };
    let io = async {
        let terminal = async {
            let exit = runner
                .terminal_status(read_pipe(&mut stdout, &mut response, true))
                .await?;
            runner.finish_tree().await?;
            if let Ok(result) =
                tokio::time::timeout(PIPE_GRACE, read_pipe(&mut stdout, &mut response, false)).await
            {
                result?;
            }
            Ok::<_, io::Error>(exit)
        };
        let pipes = async {
            tokio::try_join!(send, read_pipe(&mut stderr, &mut diagnostics, false))?;
            Ok::<(), io::Error>(())
        };
        tokio::pin!(terminal, pipes);
        tokio::select! {
            result = &mut pipes => { result?; terminal.await }
            result = &mut terminal => {
                let status = result?;
                if let Ok(result) = tokio::time::timeout(PIPE_GRACE, pipes).await { result?; }
                Ok(status)
            }
        }
    };

    // Fire just before the RenderJobs safety timeout so this task can reap the
    // whole process tree with `kill_and_wait` instead of being dropped.
    let runner_timeout = config
        .render_timeout
        .saturating_sub(Duration::from_millis(100));
    let outcome = tokio::select! {
        biased;
        _ = cancel.cancelled() => Err("render cancelled".to_string()),
        result = tokio::time::timeout(runner_timeout, io) => match result {
            Ok(result) => result.map_err(|e| format!("Remotion runner I/O: {e}")),
            Err(_) => Err(format!(
                "render timed out after {}",
                format_duration(config.render_timeout)
            )),
        },
    };
    let exit = match outcome {
        Ok(status) => status,
        Err(error) => {
            runner
                .kill_and_wait()
                .await
                .map_err(|e| format!("{error}; reaping Remotion runner: {e}"))?;
            return Err(error);
        }
    };
    let reply: Reply = serde_json::from_slice(&response).map_err(|e| {
        format!(
            "invalid Remotion runner response ({exit}): {e}; {}",
            String::from_utf8_lossy(&diagnostics).trim()
        )
    })?;
    if reply.protocol_version != RENDER_PROTOCOL_VERSION {
        return Err(format!(
            "unsupported Remotion runner protocol_version {} (expected {RENDER_PROTOCOL_VERSION})",
            reply.protocol_version
        ));
    }
    if !exit.success() || !reply.ok {
        return Err(reply
            .error
            .or_else(|| reply.job.and_then(|j| j.error))
            .unwrap_or_else(|| format!("Remotion render failed ({exit})")));
    }
    let job = reply.job.ok_or("Remotion response missing job")?;
    if job.status != RenderJobStatus::Completed
        || Some(&job.job_id) != spec.job_id.as_ref()
        || job.workspace_id != spec.workspace_id
        || job.output_rel_path != spec.output_rel_path
    {
        return Err("unexpected job in Remotion runner response".into());
    }
    let output = job
        .output_path
        .ok_or("completed Remotion job missing output_path")?;
    if Path::new(&output) != render_path {
        return Err(format!(
            "completed Remotion job wrote outside its staging output: {}",
            spec.output_rel_path
        ));
    }

    if spec.staging_output_path.is_some() {
        let root = PathBuf::from(&spec.root_path);
        let staging_path = render_path.to_path_buf();
        let rel = spec.output_rel_path.clone();
        let cancel_cloned = cancel.clone();
        let gate_cloned = commit_gate.cloned();
        let published = tokio::task::spawn_blocking(move || {
            publish_staging(
                &root,
                &staging_path,
                &rel,
                &cancel_cloned,
                gate_cloned.as_ref(),
            )
        })
        .await
        .map_err(|err| format!("publish staging task failed: {err}"))??;
        drop(staging_guard);
        Ok(published)
    } else if !expected.is_file() {
        Err(format!(
            "completed Remotion job missing reserved output: {}",
            spec.output_rel_path
        ))
    } else {
        let ok = if let Some(gate) = commit_gate {
            gate.try_commit(cancel, || Ok::<(), String>(()))
                .map(|()| output.clone())
        } else if cancel.is_cancelled() {
            Err("render cancelled".into())
        } else {
            Ok(output)
        }?;
        drop(staging_guard);
        Ok(ok)
    }
}

fn format_duration(duration: Duration) -> String {
    if duration.as_secs().is_multiple_of(60) {
        format!("{} minutes", duration.as_secs() / 60)
    } else {
        format!("{duration:?}")
    }
}

#[cfg(test)]
mod publish_tests;
