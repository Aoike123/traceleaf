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
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, BufReader};

    #[tokio::test]
    async fn cancel_and_drop_kill_the_unix_group_including_the_pipe_holder() {
        for explicit in [true, false] {
            let mut command = Command::new("sh");
            command
                .args(["-c", "sleep 8 & echo $!; wait"])
                .stdout(Stdio::piped());
            let mut runner = RunnerChild::spawn(&mut command).await.unwrap();
            let leader = runner.tree.child().id().unwrap() as libc::pid_t;
            let mut pipe = BufReader::new(runner.tree.child_mut().stdout.take().unwrap());
            let mut line = String::new();
            pipe.read_line(&mut line).await.unwrap();
            let descendant: libc::pid_t = line.trim().parse().unwrap();
            assert_eq!(unsafe { libc::getpgid(descendant) }, leader);
            if explicit {
                runner.kill_and_wait().await.unwrap();
            }
            drop(runner);
            let bytes = tokio::time::timeout(Duration::from_secs(2), pipe.read_line(&mut line))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(bytes, 0);
        }
    }
}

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

fn validate_staging(path: &Path, rel: &str) -> Result<(), String> {
    let metadata =
        fs::symlink_metadata(path).map_err(|e| format!("staging output missing for {rel}: {e}"))?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(format!(
            "staging output is not a regular file: {}",
            path.display()
        ));
    }
    if metadata.len() == 0 {
        return Err(format!("staging output is empty: {}", path.display()));
    }
    Ok(())
}

fn is_crosses_devices(err: &io::Error) -> bool {
    if err.kind() == io::ErrorKind::CrossesDevices {
        return true;
    }
    #[cfg(windows)]
    {
        err.raw_os_error() == Some(17)
    }
    #[cfg(not(windows))]
    false
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PublishState {
    Staging,
    Replacing,
    Synced,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PublishIntent {
    pub(crate) version: u32,
    pub(crate) state: PublishState,
    pub(crate) root_path: String,
    pub(crate) output_rel_path: String,
    pub(crate) staging_path: String,
    pub(crate) temp_path: Option<String>,
    pub(crate) target_path: String,
    pub(crate) updated_at_ms: i64,
}

pub(crate) fn publish_journal_path(staging: &Path) -> PathBuf {
    let mut os = staging.as_os_str().to_os_string();
    os.push(".publish-journal.json");
    PathBuf::from(os)
}

pub(crate) fn write_publish_intent_durable(
    journal_path: &Path,
    intent: &PublishIntent,
    sync_dir: &mut impl FnMut(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let payload = serde_json::to_vec(intent).map_err(|err| io::Error::other(err.to_string()))?;
    let parent = journal_path.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "publish journal path has no parent",
        )
    })?;
    fs::create_dir_all(parent)?;
    let name = journal_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid journal file name"))?;
    let tmp = parent.join(format!(".{name}.{}.tmp", std::process::id()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&tmp)?;
    file.write_all(&payload)?;
    file.flush()?;
    file.sync_all()?;
    drop(file);
    atomic_rename_with_retry(&tmp, journal_path)?;
    sync_dir(parent)
}

pub(crate) fn sync_parent_dir_best_effort(parent: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        File::open(parent)?.sync_all()
    }
    #[cfg(windows)]
    {
        match File::open(parent) {
            Ok(dir) => match dir.sync_all() {
                Ok(()) => Ok(()),
                Err(err) if err.kind() == io::ErrorKind::PermissionDenied => Ok(()),
                Err(err) => Err(err),
            },
            Err(err) if err.kind() == io::ErrorKind::PermissionDenied => Ok(()),
            Err(err) => Err(err),
        }
    }
}

fn create_exclusive_temp_file(parent: &Path, target_name: &str) -> io::Result<(PathBuf, File)> {
    static TEMP_SERIAL: AtomicU64 = AtomicU64::new(0);
    loop {
        let seq = TEMP_SERIAL.fetch_add(1, Ordering::Relaxed);
        let temp_name = format!(".{target_name}.{}.{seq}.tmp", std::process::id());
        let temp = parent.join(&temp_name);
        match os_core::path_guard::create_workspace_file(parent, &temp_name) {
            Ok(file) => return Ok((temp, file)),
            Err(os_core::OsError::Conflict(_)) => continue,
            Err(err) => return Err(io::Error::other(err.to_string())),
        }
    }
}

pub(crate) fn atomic_rename_with_retry(temp: &Path, target: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        for delay in [10, 20, 40] {
            match fs::rename(temp, target) {
                Err(err) if matches!(err.raw_os_error(), Some(5 | 32 | 33 | 170)) => {
                    std::thread::sleep(Duration::from_millis(delay));
                }
                result => return result,
            }
        }
    }
    fs::rename(temp, target)
}

fn check_publish_cancelled(
    cancel: Option<&CancellationToken>,
    commit_gate: Option<&RenderCommitGate>,
) -> bool {
    cancel.is_some_and(CancellationToken::is_cancelled)
        || commit_gate.is_some_and(|g| g.state() == RenderCommitOutcome::Cancelled)
}

pub(crate) fn copy_verified_staging_cancellable(
    staging: &Path,
    temp_file: &mut File,
    cancel: Option<&CancellationToken>,
    commit_gate: Option<&RenderCommitGate>,
) -> io::Result<()> {
    let staging_parent = staging
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "staging path has no parent"))?;
    let staging_name = staging
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "staging path has invalid or missing file name",
            )
        })?;
    let mut src = os_core::path_guard::open_workspace_file(staging_parent, staging_name)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err.to_string()))?;
    let meta = src.metadata()?;
    if !meta.is_file() || os_core::path_guard::is_reparse_or_symlink(&meta) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "staging source is not a regular file",
        ));
    }
    let mut buf = [0u8; 64 * 1024];
    loop {
        if check_publish_cancelled(cancel, commit_gate) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "render cancelled",
            ));
        }
        let n = src.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if check_publish_cancelled(cancel, commit_gate) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "render cancelled",
            ));
        }
        temp_file.write_all(&buf[..n])?;
    }
    Ok(())
}

/// Publishes a verified staging file to the workspace target. Renames when on the
/// same volume; falls back to copying into an exclusive same-parent temp file ONLY
/// on `ErrorKind::CrossesDevices` (`ERROR_NOT_SAME_DEVICE`).
pub(crate) fn publish_staging_with_hooks(
    root: &Path,
    staging: &Path,
    rel: &str,
    cancel: Option<&CancellationToken>,
    commit_gate: Option<&RenderCommitGate>,
    force_cross_volume: bool,
    copy_fn: impl FnOnce(&Path, &mut File) -> io::Result<()>,
) -> Result<String, String> {
    publish_staging_with_all_hooks(
        root,
        staging,
        rel,
        cancel,
        commit_gate,
        force_cross_volume,
        |src, dst| fs::rename(src, dst),
        copy_fn,
        sync_parent_dir_best_effort,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal fault-injection seam for same-volume, cross-volume, and fsync hooks"
)]
pub(crate) fn publish_staging_with_all_hooks(
    root: &Path,
    staging: &Path,
    rel: &str,
    cancel: Option<&CancellationToken>,
    commit_gate: Option<&RenderCommitGate>,
    force_cross_volume: bool,
    rename_fn: impl FnOnce(&Path, &Path) -> io::Result<()>,
    copy_fn: impl FnOnce(&Path, &mut File) -> io::Result<()>,
    mut sync_fn: impl FnMut(&Path) -> io::Result<()>,
) -> Result<String, String> {
    validate_staging(staging, rel)?;
    let fresh = resolve_safe_workspace_path(root, rel).map_err(|e| e.to_string())?;
    let target = fresh.abs_path;
    let parent = target
        .parent()
        .ok_or_else(|| format!("render output has no parent: {}", target.display()))?;
    fs::create_dir_all(parent)
        .map_err(|e| format!("cannot create render output directory: {e}"))?;
    let target = os_core::path_guard::assert_within_root(root, rel)
        .map_err(|e| format!("render output escaped workspace root: {e}"))?;
    let journal_path = publish_journal_path(staging);

    if check_publish_cancelled(cancel, commit_gate) {
        return Err("render cancelled".into());
    }

    let mut intent = PublishIntent {
        version: 1,
        state: PublishState::Staging,
        root_path: fresh.real_root.to_string_lossy().into_owned(),
        output_rel_path: fresh.rel_path,
        staging_path: staging.to_string_lossy().into_owned(),
        temp_path: None,
        target_path: target.to_string_lossy().into_owned(),
        updated_at_ms: os_core::time::now_ms(),
    };
    write_publish_intent_durable(&journal_path, &intent, &mut sync_parent_dir_best_effort)
        .map_err(|err| format!("cannot persist export publish staging intent: {err}"))?;

    if !force_cross_volume {
        enum SameVolumeAttempt {
            Renamed,
            CrossesDevices,
            Failed(String),
        }

        intent.state = PublishState::Replacing;
        intent.updated_at_ms = os_core::time::now_ms();
        write_publish_intent_durable(&journal_path, &intent, &mut sync_parent_dir_best_effort)
            .map_err(|err| format!("cannot persist export publish replacing intent: {err}"))?;

        let attempt = if let Some(gate) = commit_gate {
            let token = cancel.cloned().unwrap_or_default();
            let mut crosses_devices = false;
            let commit_res = gate.try_commit(&token, || match rename_fn(staging, &target) {
                Ok(()) => Ok::<(), io::Error>(()),
                Err(err) if is_crosses_devices(&err) => {
                    crosses_devices = true;
                    Err(err)
                }
                Err(err) => Err(err),
            });
            match commit_res {
                Ok(()) => SameVolumeAttempt::Renamed,
                Err(_) if crosses_devices => SameVolumeAttempt::CrossesDevices,
                Err(msg) => SameVolumeAttempt::Failed(msg),
            }
        } else {
            match rename_fn(staging, &target) {
                Ok(()) => SameVolumeAttempt::Renamed,
                Err(err) if is_crosses_devices(&err) => SameVolumeAttempt::CrossesDevices,
                Err(err) => SameVolumeAttempt::Failed(err.to_string()),
            }
        };

        match attempt {
            SameVolumeAttempt::Renamed => {
                sync_fn(parent)
                    .map_err(|err| format!("cannot sync render output directory: {err}"))?;
                intent.state = PublishState::Synced;
                intent.updated_at_ms = os_core::time::now_ms();
                write_publish_intent_durable(
                    &journal_path,
                    &intent,
                    &mut sync_parent_dir_best_effort,
                )
                .map_err(|err| format!("cannot persist export publish synced intent: {err}"))?;
                let _ = fs::remove_file(&journal_path);
                return Ok(target.to_string_lossy().into_owned());
            }
            SameVolumeAttempt::Failed(msg) => {
                let _ = fs::remove_file(&journal_path);
                if check_publish_cancelled(cancel, commit_gate) {
                    return Err("render cancelled".into());
                }
                return Err(format!("cannot publish render output: {msg}"));
            }
            SameVolumeAttempt::CrossesDevices => {
                if check_publish_cancelled(cancel, commit_gate) {
                    let _ = fs::remove_file(&journal_path);
                    return Err("render cancelled".into());
                }
                intent.state = PublishState::Staging;
                intent.updated_at_ms = os_core::time::now_ms();
                write_publish_intent_durable(
                    &journal_path,
                    &intent,
                    &mut sync_parent_dir_best_effort,
                )
                .map_err(|err| format!("cannot revert export publish intent to staging: {err}"))?;
            }
        }
    }

    // Cross-volume fallback: create exclusive temp file beside target, copy + sync_all,
    // persist durable `Replacing` intent, then atomically replace over target.
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "render.mp4".into());
    let (temp, mut temp_file) = create_exclusive_temp_file(parent, &name)
        .map_err(|e| format!("cannot create exclusive publish temp file: {e}"))?;

    let prepared = copy_fn(staging, &mut temp_file).and_then(|()| {
        temp_file.flush()?;
        temp_file.sync_all()
    });
    drop(temp_file);
    if let Err(error) = prepared {
        let _ = fs::remove_file(&temp);
        let _ = fs::remove_file(&journal_path);
        if check_publish_cancelled(cancel, commit_gate) {
            return Err("render cancelled".into());
        }
        return Err(format!("cannot publish render output: {error}"));
    }

    intent.state = PublishState::Replacing;
    intent.temp_path = Some(temp.to_string_lossy().into_owned());
    intent.updated_at_ms = os_core::time::now_ms();
    if let Err(err) =
        write_publish_intent_durable(&journal_path, &intent, &mut sync_parent_dir_best_effort)
    {
        let _ = fs::remove_file(&temp);
        return Err(format!(
            "cannot persist export publish replacing intent: {err}"
        ));
    }

    let replaced = if let Some(gate) = commit_gate {
        let token = cancel.cloned().unwrap_or_default();
        gate.try_commit(&token, || atomic_rename_with_retry(&temp, &target))
    } else if check_publish_cancelled(cancel, commit_gate) {
        Err("render cancelled".into())
    } else {
        atomic_rename_with_retry(&temp, &target).map_err(|e| e.to_string())
    };

    if let Err(error) = replaced {
        let _ = fs::remove_file(&temp);
        let _ = fs::remove_file(&journal_path);
        if check_publish_cancelled(cancel, commit_gate) {
            return Err("render cancelled".into());
        }
        return Err(format!("cannot publish render output: {error}"));
    }

    sync_fn(parent).map_err(|err| format!("cannot sync render output directory: {err}"))?;
    intent.state = PublishState::Synced;
    intent.updated_at_ms = os_core::time::now_ms();
    write_publish_intent_durable(&journal_path, &intent, &mut sync_parent_dir_best_effort)
        .map_err(|err| format!("cannot persist export publish synced intent: {err}"))?;
    let _ = fs::remove_file(&journal_path);
    let _ = fs::remove_file(staging);
    Ok(target.to_string_lossy().into_owned())
}

fn publish_staging(
    root: &Path,
    staging: &Path,
    rel: &str,
    cancel: &CancellationToken,
    commit_gate: Option<&RenderCommitGate>,
) -> Result<String, String> {
    publish_staging_with_hooks(
        root,
        staging,
        rel,
        Some(cancel),
        commit_gate,
        false,
        |src, dst| copy_verified_staging_cancellable(src, dst, Some(cancel), commit_gate),
    )
}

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
mod publish_tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(os_core::id::next_id(name));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn publish_staging_falls_back_only_on_cross_device_and_journals_dir_sync_error() {
        let root = temp_dir("pub_root");
        let stage_dir = temp_dir("pub_stage");
        fs::create_dir_all(root.join("out")).unwrap();

        // 1) Non-CrossesDevices rename error must NOT enter cross-volume copy fallback.
        let stage_a = stage_dir.join("a.tmp.mp4");
        fs::write(&stage_a, b"video-a").unwrap();
        let copy_calls = Arc::new(AtomicUsize::new(0));
        let copy_calls_ref = copy_calls.clone();
        let err = publish_staging_with_all_hooks(
            &root,
            &stage_a,
            "out/a.mp4",
            None,
            None,
            false,
            |_, _| Err(io::Error::new(io::ErrorKind::PermissionDenied, "denied")),
            move |_, _| {
                copy_calls_ref.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
            |_| Ok(()),
        )
        .unwrap_err();
        assert!(err.contains("denied"), "unexpected error: {err}");
        assert_eq!(copy_calls.load(Ordering::SeqCst), 0);
        assert!(!root.join("out/a.mp4").exists());

        // 2) Explicit CrossesDevices error triggers cross-volume copy fallback.
        let copy_calls2 = Arc::new(AtomicUsize::new(0));
        let copy_calls2_ref = copy_calls2.clone();
        let ok_path = publish_staging_with_all_hooks(
            &root,
            &stage_a,
            "out/b.mp4",
            None,
            None,
            false,
            |_, _| Err(io::Error::from(io::ErrorKind::CrossesDevices)),
            move |src, dst| {
                copy_calls2_ref.fetch_add(1, Ordering::SeqCst);
                copy_verified_staging_cancellable(src, dst, None, None)
            },
            |_| Ok(()),
        )
        .unwrap();
        assert_eq!(copy_calls2.load(Ordering::SeqCst), 1);
        assert_eq!(fs::read(&ok_path).unwrap(), b"video-a");
        assert!(!publish_journal_path(&stage_a).exists());

        // 3) If parent dir.sync_all() fails after fs::rename succeeds, publish MUST propagate
        //    the fsync failure, leave intent in `replacing`, and run cross-volume fallback 0 times.
        let stage_c = stage_dir.join("c.tmp.mp4");
        fs::write(&stage_c, b"video-c").unwrap();
        let gate = RenderCommitGate::new();
        let copy_calls3 = Arc::new(AtomicUsize::new(0));
        let copy_calls3_ref = copy_calls3.clone();
        let err_c = publish_staging_with_all_hooks(
            &root,
            &stage_c,
            "out/c.mp4",
            None,
            Some(&gate),
            false,
            |src, dst| fs::rename(src, dst),
            move |_, _| {
                copy_calls3_ref.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
            |_| Err(io::Error::other("simulated parent dir sync failure")),
        )
        .unwrap_err();
        assert!(err_c.contains("simulated parent dir sync failure"));
        assert_eq!(gate.state(), RenderCommitOutcome::Committed);
        assert_eq!(copy_calls3.load(Ordering::SeqCst), 0);
        assert_eq!(fs::read(root.join("out/c.mp4")).unwrap(), b"video-c");
        let intent: PublishIntent =
            serde_json::from_slice(&fs::read(publish_journal_path(&stage_c)).unwrap()).unwrap();
        assert_eq!(intent.state, PublishState::Replacing);
        assert_eq!(intent.staging_path, stage_c.to_string_lossy());
        assert_eq!(
            PathBuf::from(&intent.target_path),
            resolve_safe_workspace_path(&root, "out/c.mp4")
                .unwrap()
                .abs_path
        );

        // 4) Mid-transfer cancellation aborts chunked cross-volume staging copy cleanly.
        let stage_d = stage_dir.join("d.tmp.mp4");
        let payload_d = vec![b'x'; 256 * 1024];
        fs::write(&stage_d, &payload_d).unwrap();
        let cancel_d = CancellationToken::new();
        cancel_d.cancel();
        let err_d = publish_staging_with_hooks(
            &root,
            &stage_d,
            "out/d.mp4",
            Some(&cancel_d),
            None,
            true,
            |src, dst| copy_verified_staging_cancellable(src, dst, Some(&cancel_d), None),
        )
        .unwrap_err();
        assert!(err_d.contains("cancelled"), "unexpected error: {err_d}");
        assert!(!root.join("out/d.mp4").exists());
        assert!(!publish_journal_path(&stage_d).exists());

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&stage_dir);
    }
}
