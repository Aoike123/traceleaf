//! PTY abstraction.
//!
//! `studio-code` intentionally ships **no** `portable-pty` dependency (see Cargo.toml).
//! [`PtyBackend`] is the seam: a future `portable-pty` implementation can be dropped in
//! without touching the plugin or the tool surface, while [`CommandPtyRunner`] provides a
//! fully working pipes-based backend today.

use os_core::process::ProcessTree;

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::error::{CodeError, CodeResult};

/// Desired terminal geometry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PtySize {
    /// Columns.
    pub cols: u16,
    /// Rows.
    pub rows: u16,
}

impl Default for PtySize {
    fn default() -> Self {
        Self {
            cols: 120,
            rows: 32,
        }
    }
}

/// Environment + geometry + timeout for one terminal session.
#[derive(Clone, Debug)]
pub struct PtySpawnSpec {
    /// Program to execute (absolute path or resolvable name).
    pub program: String,
    /// Argv for the program.
    pub args: Vec<String>,
    /// Working directory (already resolved by the worktree supervisor).
    pub cwd: PathBuf,
    /// Extra environment variables.
    pub env: Vec<(String, String)>,
    /// Requested geometry.
    pub size: PtySize,
    /// Wall-clock budget for the whole session.
    pub timeout: Duration,
    /// Bytes of combined output retained.
    pub max_output_bytes: usize,
    /// Bytes of stdin fed to the child after spawn (used for interactive prompts).
    pub stdin_payload: Option<String>,
}

impl PtySpawnSpec {
    /// Builds a spec for `program` in `cwd` with sane defaults.
    pub fn new(program: impl Into<String>, cwd: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd: cwd.into(),
            env: Vec::new(),
            size: PtySize::default(),
            timeout: Duration::from_secs(120),
            max_output_bytes: 512 * 1024,
            stdin_payload: None,
        }
    }

    /// Adds argv entries.
    pub fn with_args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args = args.into_iter().map(Into::into).collect();
        self
    }

    /// Overrides the timeout.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Feeds a stdin payload after spawn.
    pub fn with_stdin(mut self, payload: impl Into<String>) -> Self {
        self.stdin_payload = Some(payload.into());
        self
    }

    /// Overrides the output cap.
    pub fn with_max_output_bytes(mut self, bytes: usize) -> Self {
        self.max_output_bytes = bytes.max(1024);
        self
    }
}

/// Completed session result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PtyOutput {
    /// `true` when the child exited with status 0 inside the timeout.
    pub ok: bool,
    /// Exit code (`None` when killed by signal or still running at timeout).
    pub code: Option<i32>,
    /// Combined stdout.
    pub stdout: String,
    /// Combined stderr.
    pub stderr: String,
    /// `true` when the wall-clock budget elapsed and the child was killed.
    pub timed_out: bool,
    /// `true` when output was clipped at `max_output_bytes`.
    pub truncated: bool,
    /// Wall-clock duration in milliseconds.
    pub duration_ms: u64,
    /// `true` when the backend allocates a real PTY (false for the pipes fallback).
    pub pty_allocated: bool,
}

impl PtyOutput {
    /// Serializes for tool payloads.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "ok": self.ok,
            "code": self.code,
            "stdout": self.stdout,
            "stderr": self.stderr,
            "timed_out": self.timed_out,
            "truncated": self.truncated,
            "duration_ms": self.duration_ms,
            "pty_allocated": self.pty_allocated,
        })
    }
}

/// Live session handle.
#[derive(Debug)]
pub struct PtySession {
    /// Session identifier.
    pub id: String,
    /// Backend-provided child pid, when available.
    pub pid: Option<u32>,
    /// True when the backend allocated a real PTY.
    pub pty_allocated: bool,
}

impl PtySession {
    /// Serializes for tool payloads.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "id": self.id,
            "pid": self.pid,
            "pty_allocated": self.pty_allocated,
        })
    }
}

/// A chunk of output from a running session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PtyEvent {
    /// Bytes written by the child on stdout.
    Stdout(String),
    /// Bytes written by the child on stderr.
    Stderr(String),
    /// The child exited.
    Exit(Option<i32>),
}

/// Explicit capability summary reported by a [`PtyBackend`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PtyCapabilities {
    /// Stable backend identifier (`command-pipes`, `conpty`, ...).
    pub backend_id: &'static str,
    /// `true` when the backend allocates a real OS pseudo-terminal.
    pub pty_allocated: bool,
    /// `true` when interactive terminal resizing and raw TTY semantics are supported.
    pub interactive_pty: bool,
    /// `true` when cancellation and shutdown terminate the entire descendant process tree.
    pub process_tree_termination: bool,
}

/// Swappable terminal backend.
///
/// Implement this trait to drop in `portable-pty` later; nothing else in the crate
/// needs to change.
pub trait PtyBackend: Send + Sync {
    /// Stable backend id (`command-pipes`, `portable-pty`, ...).
    fn id(&self) -> &'static str;

    /// `true` when the backend allocates a real pseudo terminal.
    fn allocates_pty(&self) -> bool;

    /// Explicit capability report for this backend.
    fn capabilities(&self) -> PtyCapabilities {
        PtyCapabilities {
            backend_id: self.id(),
            pty_allocated: self.allocates_pty(),
            interactive_pty: self.allocates_pty(),
            process_tree_termination: true,
        }
    }

    /// Runs one session to completion (or timeout).
    fn run(&self, spec: &PtySpawnSpec) -> CodeResult<PtyOutput>;

    /// Run a tool-owned session. Backends with a process handle can terminate it on cancellation.
    fn run_cancellable(
        &self,
        spec: &PtySpawnSpec,
        cancel: &PtyCancellation,
    ) -> CodeResult<PtyOutput> {
        cancel.check()?;
        self.run(spec)
    }

    /// Starts a session and returns a handle plus an event stream.
    fn spawn(&self, spec: &PtySpawnSpec) -> CodeResult<(PtySession, Receiver<PtyEvent>)>;

    /// Best-effort termination of a live session.
    fn kill(&self, session_id: &str) -> CodeResult<()>;

    /// Terminates any remaining sessions and joins background worker threads.
    fn shutdown(&self) {}
}

/// Pipes-based backend built on `std::process::Command`.
///
/// Guarantees: no shell interpretation (argv array only), no console window on Windows,
/// hard wall-clock timeout, and output truncation so a runaway build cannot exhaust memory.
#[derive(Debug, Default)]
pub struct CommandPtyRunner {
    sessions: Arc<Mutex<BTreeMap<String, SessionEntry>>>,
    finished_waiters: Arc<Mutex<Vec<JoinHandle<()>>>>,
    closed: AtomicBool,
}

#[derive(Debug)]
struct SessionEntry {
    process: Arc<Mutex<RunningProcess>>,
    waiter: Option<JoinHandle<()>>,
}

#[derive(Debug)]
struct RunningProcess {
    child: Child,
    tree: Arc<ProcessTree>,
    stdin_writer: Option<JoinHandle<()>>,
    reaped: bool,
}

impl RunningProcess {
    fn start(spec: &PtySpawnSpec) -> CodeResult<Self> {
        let mut cmd = CommandPtyRunner::build_command(spec)?;
        let (mut child, tree) = ProcessTree::spawn(&mut cmd)
            .map_err(|e| CodeError::Process(format!("cannot spawn `{}`: {e}", spec.program)))?;
        let stdin_writer = if let (Some(payload), Some(mut stdin)) =
            (spec.stdin_payload.clone(), child.stdin.take())
        {
            Some(
                std::thread::Builder::new()
                    .name("pty-stdin".into())
                    .spawn(move || {
                        let _ = stdin.write_all(payload.as_bytes());
                    })
                    .map_err(|e| {
                        tree.terminate(Some(&mut child));
                        let _ = child.wait();
                        CodeError::Process(format!("cannot spawn stdin writer: {e}"))
                    })?,
            )
        } else {
            None
        };
        Ok(Self {
            child,
            tree: Arc::new(tree),
            stdin_writer,
            reaped: false,
        })
    }

    fn terminate(&mut self) {
        if self.reaped {
            self.tree.terminate(None);
        } else {
            self.tree.terminate(Some(&mut self.child));
        }
    }

    fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
        let status = self.child.try_wait()?;
        if status.is_some() {
            self.reaped = true;
        }
        Ok(status)
    }

    fn wait(&mut self) -> std::io::Result<ExitStatus> {
        let status = self.child.wait()?;
        self.reaped = true;
        Ok(status)
    }

    fn join_stdin(&mut self) {
        if let Some(handle) = self.stdin_writer.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for RunningProcess {
    fn drop(&mut self) {
        if !self.reaped {
            self.tree.terminate(None);
            let _ = self.child.wait();
            self.reaped = true;
        }
        self.join_stdin();
    }
}

impl Drop for CommandPtyRunner {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Cancellation for one shell invocation, registered before its blocking task is scheduled.
#[derive(Debug, Default)]
pub struct PtyCancellation(Mutex<CallState>);

#[derive(Debug, Default)]
enum CallState {
    #[default]
    Pending,
    Running(Weak<ProcessTree>),
    Cancelled,
}

impl PtyCancellation {
    /// Check for cancellation before dispatching work.
    pub fn check(&self) -> CodeResult<()> {
        let state = self
            .0
            .lock()
            .map_err(|_| CodeError::Process("shell cancellation state poisoned".into()))?;
        if matches!(*state, CallState::Cancelled) {
            return Err(CodeError::Process("shell call cancelled".into()));
        }
        Ok(())
    }

    pub(crate) fn cancel(&self) {
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let CallState::Running(tree) = &*state
            && let Some(tree) = tree.upgrade()
        {
            tree.terminate(None);
        }
        *state = CallState::Cancelled;
    }

    fn attach(&self, tree: &Arc<ProcessTree>) -> CodeResult<()> {
        let mut state = match self.0.lock() {
            Ok(guard) => guard,
            Err(_) => {
                tree.terminate(None);
                return Err(CodeError::Process(
                    "shell cancellation state poisoned".into(),
                ));
            }
        };
        if matches!(*state, CallState::Cancelled) {
            // Cancellation raced spawn. The blocking runner still owns and reaps the child.
            tree.terminate(None);
        } else {
            *state = CallState::Running(Arc::downgrade(tree));
        }
        Ok(())
    }
}

fn wait_for_pipes(
    started: Instant,
    timeout: Duration,
    readers: &[JoinHandle<()>],
    mut poll: impl FnMut() -> std::io::Result<Option<ExitStatus>>,
) -> std::io::Result<Option<ExitStatus>> {
    let mut status = None;
    loop {
        if status.is_none() {
            status = poll()?;
        }
        if status.is_some() && readers.iter().all(JoinHandle::is_finished) {
            return Ok(status);
        }
        let remaining = timeout.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            return Ok(None);
        }
        std::thread::sleep(remaining.min(Duration::from_millis(5)));
    }
}

impl CommandPtyRunner {
    /// Creates a runner with no live sessions.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of sessions currently tracked.
    pub fn live_sessions(&self) -> usize {
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// Terminates all active sessions and joins all background reader/waiter threads.
    pub fn shutdown(&self) {
        self.closed.store(true, Ordering::Release);
        let entries: Vec<SessionEntry> = {
            let mut guard = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
            std::mem::take(&mut *guard).into_values().collect()
        };
        for entry in &entries {
            let mut proc_guard = entry.process.lock().unwrap_or_else(PoisonError::into_inner);
            proc_guard.terminate();
        }
        for entry in entries {
            if let Some(waiter) = entry.waiter {
                let _ = waiter.join();
            }
        }
        let finished: Vec<JoinHandle<()>> = {
            let mut guard = self
                .finished_waiters
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            std::mem::take(&mut *guard)
        };
        for waiter in finished {
            let _ = waiter.join();
        }
    }

    fn reap_finished_waiters(&self) {
        let ready = {
            let mut finished = self
                .finished_waiters
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let mut ready = Vec::new();
            let mut pending = Vec::new();
            for handle in finished.drain(..) {
                if handle.is_finished() {
                    ready.push(handle);
                } else {
                    pending.push(handle);
                }
            }
            *finished = pending;
            ready
        };
        for handle in ready {
            let _ = handle.join();
        }
    }

    fn build_command(spec: &PtySpawnSpec) -> CodeResult<Command> {
        if spec.program.trim().is_empty() {
            return Err(CodeError::InvalidArgument(
                "program must not be empty".into(),
            ));
        }
        if spec.program.contains('\0') {
            return Err(CodeError::InvalidArgument(
                "program contains a NUL byte".into(),
            ));
        }
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .current_dir(&spec.cwd)
            .stdin(if spec.stdin_payload.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (key, value) in &spec.env {
            if key.contains('\0') || value.contains('\0') {
                return Err(CodeError::InvalidArgument(
                    "env entry contains a NUL byte".into(),
                ));
            }
            cmd.env(key, value);
        }
        // Keep the child non-interactive unless the caller explicitly feeds stdin.
        cmd.env("GIT_TERMINAL_PROMPT", "0");
        cmd.env("CI", "1");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        Ok(cmd)
    }
}

impl PtyBackend for CommandPtyRunner {
    fn id(&self) -> &'static str {
        "command-pipes"
    }

    fn allocates_pty(&self) -> bool {
        false
    }

    fn run(&self, spec: &PtySpawnSpec) -> CodeResult<PtyOutput> {
        self.run_cancellable(spec, &PtyCancellation::default())
    }

    fn run_cancellable(
        &self,
        spec: &PtySpawnSpec,
        cancel: &PtyCancellation,
    ) -> CodeResult<PtyOutput> {
        let started = Instant::now();
        if self.closed.load(Ordering::Acquire) {
            return Err(CodeError::Process("pty backend is shutting down".into()));
        }
        cancel.check()?;
        let mut process = RunningProcess::start(spec)?;
        cancel.attach(&process.tree)?;
        let cap = spec.max_output_bytes.max(1024);
        let stdout_pipe = process
            .child
            .stdout
            .take()
            .ok_or_else(|| CodeError::Process("missing child stdout pipe".into()))?;
        let stderr_pipe = process
            .child
            .stderr
            .take()
            .ok_or_else(|| CodeError::Process("missing child stderr pipe".into()))?;
        let (stdout, stdout_reader) = capture(stdout_pipe, cap)?;
        let (stderr, stderr_reader) = match capture(stderr_pipe, cap) {
            Ok(pair) => pair,
            Err(err) => {
                process.terminate();
                let _ = process.wait();
                process.join_stdin();
                let _ = stdout_reader.join();
                return Err(err);
            }
        };
        let readers = [stdout_reader, stderr_reader];
        let status = wait_for_pipes(started, spec.timeout, &readers, || process.try_wait());
        // Terminate the entire process group / job object on both normal exit
        // (to reap detached/redirected helpers) and timeout.
        process.terminate();
        let wait_res = process.wait();
        process.join_stdin();
        for reader in readers {
            let _ = reader.join();
        }
        wait_res?;
        cancel.check()?;
        let status = status?;
        let timed_out = status.is_none();
        let (stdout, stdout_truncated) = stdout
            .lock()
            .map_err(|_| CodeError::Process("stdout capture lock poisoned".into()))?
            .take();
        let (stderr, stderr_truncated) = stderr
            .lock()
            .map_err(|_| CodeError::Process("stderr capture lock poisoned".into()))?
            .take();
        let code = status.and_then(|s| s.code());
        Ok(PtyOutput {
            ok: !timed_out && code == Some(0),
            code,
            stdout,
            stderr,
            timed_out,
            truncated: stdout_truncated || stderr_truncated,
            duration_ms: started.elapsed().as_millis() as u64,
            pty_allocated: self.allocates_pty(),
        })
    }

    fn spawn(&self, spec: &PtySpawnSpec) -> CodeResult<(PtySession, Receiver<PtyEvent>)> {
        if self.closed.load(Ordering::Acquire) {
            return Err(CodeError::Process("pty backend is shutting down".into()));
        }
        self.reap_finished_waiters();
        let started = Instant::now();
        let mut process = RunningProcess::start(spec)?;
        let pid = process.child.id();
        let stdout = process
            .child
            .stdout
            .take()
            .ok_or_else(|| CodeError::Process("missing child stdout pipe".into()))?;
        let stderr = process
            .child
            .stderr
            .take()
            .ok_or_else(|| CodeError::Process("missing child stderr pipe".into()))?;
        let (tx, rx) = mpsc::channel();
        let cap = spec.max_output_bytes.max(1024);
        let out = tx.clone();
        let err = tx.clone();
        let stdout_reader = std::thread::Builder::new()
            .name(format!("pty-stdout-{pid}"))
            .spawn(move || stream_capped(stdout, cap, out, true))
            .map_err(|e| CodeError::Process(format!("cannot spawn stdout reader: {e}")))?;
        let stderr_reader = match std::thread::Builder::new()
            .name(format!("pty-stderr-{pid}"))
            .spawn(move || stream_capped(stderr, cap, err, false))
        {
            Ok(handle) => handle,
            Err(e) => {
                process.terminate();
                let _ = process.wait();
                process.join_stdin();
                let _ = stdout_reader.join();
                return Err(CodeError::Process(format!(
                    "cannot spawn stderr reader: {e}"
                )));
            }
        };
        let readers = [stdout_reader, stderr_reader];
        let id = format!("pty-{pid}");
        let shared = Arc::new(Mutex::new(process));
        let sessions = self.sessions.clone();
        let finished_waiters = self.finished_waiters.clone();
        let key = id.clone();
        let timeout = spec.timeout;

        let mut sessions_guard = self
            .sessions
            .lock()
            .map_err(|_| CodeError::Process("pty sessions registry poisoned".into()))?;
        if self.closed.load(Ordering::Acquire) {
            drop(sessions_guard);
            let mut proc_guard = shared.lock().unwrap_or_else(PoisonError::into_inner);
            proc_guard.terminate();
            let _ = proc_guard.wait();
            proc_guard.join_stdin();
            drop(proc_guard);
            for reader in readers {
                let _ = reader.join();
            }
            return Err(CodeError::Process("pty backend is shutting down".into()));
        }

        let shared_waiter = shared.clone();
        let sessions_for_waiter = sessions.clone();
        let waiter = match std::thread::Builder::new()
            .name(format!("pty-waiter-{pid}"))
            .spawn(move || {
                let status = wait_for_pipes(started, timeout, &readers, || {
                    shared_waiter
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .try_wait()
                })
                .ok()
                .flatten();
                {
                    let mut proc_guard =
                        shared_waiter.lock().unwrap_or_else(PoisonError::into_inner);
                    proc_guard.terminate();
                    let _ = proc_guard.wait();
                    proc_guard.join_stdin();
                }
                for reader in readers {
                    let _ = reader.join();
                }
                let _ = tx.send(PtyEvent::Exit(status.and_then(|s| s.code())));
                // Hold `sessions` while pushing into `finished_waiters` so `shutdown()`
                // cannot drain both maps in between removal and insertion.
                let mut sessions_lock = sessions_for_waiter
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                if let Some(entry) = sessions_lock.remove(&key)
                    && let Some(waiter_handle) = entry.waiter
                {
                    finished_waiters
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(waiter_handle);
                }
            }) {
            Ok(handle) => handle,
            Err(e) => {
                drop(sessions_guard);
                let mut proc_guard = shared.lock().unwrap_or_else(PoisonError::into_inner);
                proc_guard.terminate();
                let _ = proc_guard.wait();
                proc_guard.join_stdin();
                // Waiter did not spawn; process is terminated so readers observe EOF.
                return Err(CodeError::Process(format!("cannot spawn pty waiter: {e}")));
            }
        };

        sessions_guard.insert(
            id.clone(),
            SessionEntry {
                process: shared,
                waiter: Some(waiter),
            },
        );
        drop(sessions_guard);

        Ok((
            PtySession {
                id,
                pid: Some(pid),
                pty_allocated: self.allocates_pty(),
            },
            rx,
        ))
    }

    fn kill(&self, session_id: &str) -> CodeResult<()> {
        let entry = self
            .sessions
            .lock()
            .map_err(|_| CodeError::Process("pty sessions registry poisoned".into()))?
            .remove(session_id);
        let Some(entry) = entry else {
            return Err(CodeError::NotFound(format!(
                "unknown pty session: {session_id}"
            )));
        };
        {
            let mut proc_guard = entry.process.lock().unwrap_or_else(PoisonError::into_inner);
            proc_guard.terminate();
        }
        if let Some(waiter) = entry.waiter {
            let _ = waiter.join();
        }
        Ok(())
    }

    fn shutdown(&self) {
        CommandPtyRunner::shutdown(self);
    }
}

#[derive(Default)]
struct Capture {
    bytes: Vec<u8>,
    truncated: bool,
}
impl Capture {
    fn append(&mut self, chunk: &[u8], cap: usize) {
        let n = cap.saturating_sub(self.bytes.len()).min(chunk.len());
        self.bytes.extend_from_slice(&chunk[..n]);
        self.truncated |= n < chunk.len();
    }
    fn take(&mut self) -> (String, bool) {
        (
            String::from_utf8_lossy(&std::mem::take(&mut self.bytes)).into_owned(),
            self.truncated,
        )
    }
}

fn capture(
    mut pipe: impl std::io::Read + Send + 'static,
    cap: usize,
) -> CodeResult<(Arc<Mutex<Capture>>, JoinHandle<()>)> {
    let result = Arc::new(Mutex::new(Capture::default()));
    let writer = result.clone();
    let handle = std::thread::Builder::new()
        .name("pty-capture".into())
        .spawn(move || {
            let mut chunk = [0u8; 8192];
            while let Ok(n) = pipe.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                match writer.lock() {
                    Ok(mut guard) => guard.append(&chunk[..n], cap),
                    Err(_) => break,
                }
            }
        })
        .map_err(|e| CodeError::Process(format!("cannot spawn pipe reader: {e}")))?;
    Ok((result, handle))
}

fn stream_capped<R: std::io::Read>(
    mut pipe: R,
    cap: usize,
    tx: mpsc::Sender<PtyEvent>,
    is_stdout: bool,
) {
    let mut chunk = [0u8; 8192];
    let mut sent = 0usize;
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                let remaining = cap.saturating_sub(sent);
                if remaining == 0 {
                    continue;
                }
                let take = n.min(remaining);
                sent += take;
                let text = String::from_utf8_lossy(&chunk[..take]).into_owned();
                let event = if is_stdout {
                    PtyEvent::Stdout(text)
                } else {
                    PtyEvent::Stderr(text)
                };
                if tx.send(event).is_err() {
                    break;
                }
            }
            Err(_) => break,
        }
    }
}

/// Drains a session event stream until exit, timeout, or the first terminal event.
///
/// Returns the concatenated stdout/stderr plus the exit code.
pub fn drain_events(
    rx: &Receiver<PtyEvent>,
    timeout: Duration,
) -> (String, String, Option<i32>, bool) {
    let deadline = Instant::now() + timeout;
    let mut stdout = String::new();
    let mut stderr = String::new();
    let mut code = None;
    let mut timed_out = false;
    loop {
        let now = Instant::now();
        if now >= deadline {
            timed_out = true;
            break;
        }
        match rx.recv_timeout(deadline - now) {
            Ok(PtyEvent::Stdout(text)) => stdout.push_str(&text),
            Ok(PtyEvent::Stderr(text)) => stderr.push_str(&text),
            Ok(PtyEvent::Exit(status)) => {
                code = status;
                break;
            }
            Err(RecvTimeoutError::Timeout) => {
                timed_out = true;
                break;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    (stdout, stderr, code, timed_out)
}

/// Shell program used by `code_shell` for a one-shot command.
///
/// Resolves `COMSPEC` on Windows and `/bin/sh` elsewhere; no shell is ever
/// implied by the PTY layer itself.
pub fn default_shell() -> (String, Vec<String>) {
    #[cfg(windows)]
    {
        let program = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".to_string());
        (program, vec!["/C".to_string()])
    }
    #[cfg(not(windows))]
    {
        ("/bin/sh".to_string(), vec!["-c".to_string()])
    }
}

/// Verifies that `cwd` exists and is a directory before spawning anything.
pub fn ensure_cwd(cwd: &Path) -> CodeResult<()> {
    if !cwd.exists() {
        return Err(CodeError::NotFound(format!(
            "cwd does not exist: {}",
            cwd.display()
        )));
    }
    if !cwd.is_dir() {
        return Err(CodeError::InvalidArgument(format!(
            "cwd is not a directory: {}",
            cwd.display()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
