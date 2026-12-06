//! PTY abstraction.
//!
//! `studio-code` intentionally ships **no** `portable-pty` dependency (see Cargo.toml).
//! [`PtyBackend`] is the seam: a future `portable-pty` implementation can be dropped in
//! without touching the plugin or the tool surface, while [`CommandPtyRunner`] provides a
//! fully working pipes-based backend today.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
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

/// Swappable terminal backend.
///
/// Implement this trait to drop in `portable-pty` later; nothing else in the crate
/// needs to change.
pub trait PtyBackend: Send + Sync {
    /// Stable backend id (`command-pipes`, `portable-pty`, ...).
    fn id(&self) -> &'static str;

    /// `true` when the backend allocates a real pseudo terminal.
    fn allocates_pty(&self) -> bool;

    /// Runs one session to completion (or timeout).
    fn run(&self, spec: &PtySpawnSpec) -> CodeResult<PtyOutput>;

    /// Starts a session and returns a handle plus an event stream.
    fn spawn(&self, spec: &PtySpawnSpec) -> CodeResult<(PtySession, Receiver<PtyEvent>)>;

    /// Best-effort termination of a live session.
    fn kill(&self, session_id: &str) -> CodeResult<()>;
}

/// Pipes-based backend built on `std::process::Command`.
///
/// Guarantees: no shell interpretation (argv array only), no console window on Windows,
/// hard wall-clock timeout, and output truncation so a runaway build cannot exhaust memory.
#[derive(Debug, Default)]
pub struct CommandPtyRunner {
    sessions: Arc<Mutex<std::collections::BTreeMap<String, Arc<Mutex<RunningProcess>>>>>,
}

#[derive(Debug)]
struct RunningProcess {
    child: Child,
    tree: ProcessTree,
}
impl RunningProcess {
    fn start(spec: &PtySpawnSpec) -> CodeResult<Self> {
        let mut cmd = CommandPtyRunner::build_command(spec)?;
        let (mut child, tree) = spawn_tree(&mut cmd)
            .map_err(|e| CodeError::Process(format!("cannot spawn `{}`: {e}", spec.program)))?;
        if let (Some(payload), Some(mut stdin)) = (spec.stdin_payload.clone(), child.stdin.take()) {
            std::thread::spawn(move || {
                let _ = stdin.write_all(payload.as_bytes());
            });
        }
        Ok(Self { child, tree })
    }
    fn terminate(&mut self) {
        self.tree.terminate(&mut self.child);
    }
}

fn wait_for_pipes(
    started: Instant,
    timeout: Duration,
    readers: &[std::thread::JoinHandle<()>],
    mut poll: impl FnMut() -> std::io::Result<Option<ExitStatus>>,
) -> std::io::Result<Option<ExitStatus>> {
    let mut status = None;
    loop {
        if status.is_none() {
            status = poll()?;
        }
        if status.is_some() && readers.iter().all(|r| r.is_finished()) {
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
        match self.sessions.lock() {
            Ok(guard) => guard.len(),
            Err(poisoned) => poisoned.into_inner().len(),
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
        let started = Instant::now();
        let mut process = RunningProcess::start(spec)?;
        let cap = spec.max_output_bytes.max(1024);
        let (stdout, stdout_reader) = capture(process.child.stdout.take().unwrap(), cap);
        let (stderr, stderr_reader) = capture(process.child.stderr.take().unwrap(), cap);
        let status = wait_for_pipes(
            started,
            spec.timeout,
            &[stdout_reader, stderr_reader],
            || process.child.try_wait(),
        );
        if !matches!(status, Ok(Some(_))) {
            process.terminate();
            std::thread::spawn(move || {
                let _ = process.child.wait();
            });
        }
        let status = status?;
        let timed_out = status.is_none();
        let (stdout, stdout_truncated) = stdout.lock().unwrap().take();
        let (stderr, stderr_truncated) = stderr.lock().unwrap().take();
        let code = status.and_then(|s| s.code());
        Ok(PtyOutput {
            ok: !timed_out && code == Some(0),
            code,
            stdout,
            stderr,
            timed_out,
            truncated: stdout_truncated || stderr_truncated,
            duration_ms: started.elapsed().as_millis() as u64,
            pty_allocated: false,
        })
    }

    fn spawn(&self, spec: &PtySpawnSpec) -> CodeResult<(PtySession, Receiver<PtyEvent>)> {
        let started = Instant::now();
        let mut process = RunningProcess::start(spec)?;
        let pid = process.child.id();
        let stdout = process.child.stdout.take().unwrap();
        let stderr = process.child.stderr.take().unwrap();
        let (tx, rx) = mpsc::channel();
        let cap = spec.max_output_bytes.max(1024);
        let out = tx.clone();
        let err = tx.clone();
        let readers = [
            std::thread::spawn(move || stream_capped(stdout, cap, out, true)),
            std::thread::spawn(move || stream_capped(stderr, cap, err, false)),
        ];
        let id = format!("pty-{pid}");
        let shared = Arc::new(Mutex::new(process));
        let sessions = self.sessions.clone();
        sessions.lock().unwrap().insert(id.clone(), shared.clone());
        let key = id.clone();
        let timeout = spec.timeout;
        std::thread::spawn(move || {
            let status = wait_for_pipes(started, timeout, &readers, || {
                shared.lock().unwrap().child.try_wait()
            })
            .ok()
            .flatten();
            if status.is_none() {
                shared.lock().unwrap().terminate();
            }
            let _ = tx.send(PtyEvent::Exit(status.and_then(|s| s.code())));
            sessions.lock().unwrap().remove(&key);
            if status.is_none() {
                let _ = shared.lock().unwrap().child.wait();
            }
        });
        Ok((
            PtySession {
                id,
                pid: Some(pid),
                pty_allocated: false,
            },
            rx,
        ))
    }

    fn kill(&self, session_id: &str) -> CodeResult<()> {
        let target = self.sessions.lock().unwrap().remove(session_id);
        let Some(target) = target else {
            return Err(CodeError::NotFound(format!(
                "unknown pty session: {session_id}"
            )));
        };
        target.lock().unwrap().terminate();
        Ok(())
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
) -> (Arc<Mutex<Capture>>, std::thread::JoinHandle<()>) {
    let result = Arc::new(Mutex::new(Capture::default()));
    let writer = result.clone();
    let handle = std::thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        while let Ok(n) = pipe.read(&mut chunk) {
            if n == 0 {
                break;
            }
            writer.lock().unwrap().append(&chunk[..n], cap);
        }
    });
    (result, handle)
}

#[cfg(unix)]
#[derive(Debug)]
struct ProcessTree;
#[cfg(unix)]
fn spawn_tree(cmd: &mut Command) -> std::io::Result<(Child, ProcessTree)> {
    Ok((cmd.spawn()?, ProcessTree))
}
#[cfg(unix)]
impl ProcessTree {
    fn terminate(&self, child: &mut Child) {
        // build_command created a dedicated process group with the child's PID.
        unsafe {
            libc::kill(-(child.id() as i32), libc::SIGKILL);
        }
    }
}

#[cfg(windows)]
#[derive(Debug)]
struct ProcessTree(std::os::windows::io::OwnedHandle);
#[cfg(windows)]
fn spawn_tree(cmd: &mut Command) -> std::io::Result<(Child, ProcessTree)> {
    use std::os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    };
    use windows_sys::Win32::{
        Foundation::INVALID_HANDLE_VALUE,
        System::{Diagnostics::ToolHelp::*, JobObjects::*, Threading::*},
    };
    // Start suspended so even a short-lived shell cannot leave the job before
    // assignment. The initial thread is the only thread the new process owns.
    let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if handle.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    let job = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if unsafe {
        SetInformationJobObject(
            handle,
            JobObjectExtendedLimitInformation,
            (&raw const info).cast(),
            std::mem::size_of_val(&info) as u32,
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error());
    }
    let mut child = cmd
        .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED)
        .spawn()?;
    let resume = || -> std::io::Result<()> {
        if unsafe { AssignProcessToJobObject(handle, child.as_raw_handle()) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error());
        }
        let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
        let mut entry = THREADENTRY32 {
            dwSize: size_of::<THREADENTRY32>() as u32,
            ..Default::default()
        };
        let mut found = unsafe { Thread32First(snapshot.as_raw_handle(), &mut entry) };
        while found != 0 {
            if entry.th32OwnerProcessID == child.id() {
                let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
                if thread.is_null() {
                    return Err(std::io::Error::last_os_error());
                }
                let thread = unsafe { OwnedHandle::from_raw_handle(thread) };
                if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
                    return Err(std::io::Error::last_os_error());
                }
                return Ok(());
            }
            found = unsafe { Thread32Next(snapshot.as_raw_handle(), &mut entry) };
        }
        Err(std::io::Error::other("suspended shell thread not found"))
    };
    if let Err(e) = resume() {
        let _ = child.kill();
        let _ = child.wait();
        return Err(e);
    }
    Ok((child, ProcessTree(job)))
}
#[cfg(windows)]
impl ProcessTree {
    fn terminate(&self, child: &mut Child) {
        use std::os::windows::{
            io::{AsHandle, AsRawHandle},
            process::CommandExt,
        };
        // The job still includes descendants when their original parent has exited.
        let taskkill = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .map(|root| root.join("System32/taskkill.exe"));
        if let Some(path) = taskkill
            && let Ok(pid_guard) = child.as_handle().try_clone_to_owned()
        {
            if let Ok(mut killer) = Command::new(path)
                .args(["/PID", &child.id().to_string(), "/T", "/F"])
                .creation_flags(0x0800_0000)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                std::thread::spawn(move || {
                    let _ = killer.wait();
                    // Windows cannot recycle the PID while this process handle is open.
                    drop(pid_guard);
                });
            }
        }
        unsafe {
            windows_sys::Win32::System::JobObjects::TerminateJobObject(self.0.as_raw_handle(), 1);
        }
    }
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
mod tests {
    use super::*;

    fn temp_cwd(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "meridian-pty-{tag}-{}-{}",
            std::process::id(),
            crate::worktree::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn rejects_empty_and_nul_program() {
        let cwd = temp_cwd("bad");
        let mut spec = PtySpawnSpec::new("", &cwd);
        assert!(CommandPtyRunner::new().run(&spec).is_err());

        spec.program = "a\0b".to_string();
        assert!(CommandPtyRunner::new().run(&spec).is_err());
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[test]
    fn backend_reports_its_identity() {
        let runner = CommandPtyRunner::new();
        assert_eq!(runner.id(), "command-pipes");
        assert!(!runner.allocates_pty());
        assert_eq!(runner.live_sessions(), 0);
    }

    #[test]
    fn missing_binary_is_a_process_error() {
        let cwd = temp_cwd("missing");
        let spec = PtySpawnSpec::new("meridian-definitely-not-a-real-binary", &cwd);
        let err = CommandPtyRunner::new().run(&spec).unwrap_err();
        assert_eq!(err.kind(), "process_failed");
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[test]
    fn kill_unknown_session_is_not_found() {
        let err = CommandPtyRunner::new()
            .kill("pty-does-not-exist")
            .unwrap_err();
        assert_eq!(err.kind(), "not_found");
    }

    #[test]
    fn ensure_cwd_validates() {
        let cwd = temp_cwd("cwd");
        assert!(ensure_cwd(&cwd).is_ok());
        assert_eq!(
            ensure_cwd(&cwd.join("nope")).unwrap_err().kind(),
            "not_found"
        );
        let file = cwd.join("f.txt");
        std::fs::write(&file, b"x").unwrap();
        assert_eq!(ensure_cwd(&file).unwrap_err().kind(), "invalid_argument");
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[test]
    fn drain_events_times_out_on_empty_channel() {
        let (_tx, rx) = mpsc::channel::<PtyEvent>();
        let (_out, _err, code, timed_out) = drain_events(&rx, Duration::from_millis(20));
        assert!(timed_out);
        assert_eq!(code, None);
    }

    #[test]
    fn drain_events_collects_until_exit() {
        let (tx, rx) = mpsc::channel();
        tx.send(PtyEvent::Stdout("hello ".into())).unwrap();
        tx.send(PtyEvent::Stderr("warn".into())).unwrap();
        tx.send(PtyEvent::Exit(Some(0))).unwrap();
        let (out, err, code, timed_out) = drain_events(&rx, Duration::from_secs(2));
        assert_eq!(out, "hello ");
        assert_eq!(err, "warn");
        assert_eq!(code, Some(0));
        assert!(!timed_out);
    }

    #[test]
    fn default_shell_has_command_flag() {
        let (program, args) = default_shell();
        assert!(!program.is_empty());
        assert_eq!(args.len(), 1);
    }

    #[test]
    fn output_json_shape() {
        let out = PtyOutput {
            ok: true,
            code: Some(0),
            stdout: "x".into(),
            stderr: String::new(),
            timed_out: false,
            truncated: false,
            duration_ms: 3,
            pty_allocated: false,
        };
        let v = out.to_json();
        assert_eq!(v["ok"], true);
        assert_eq!(v["code"], 0);
        assert_eq!(v["duration_ms"], 3);
        assert_eq!(v["pty_allocated"], false);
    }

    #[test]
    fn descendant_holding_pipes_is_terminated_at_the_original_deadline() {
        const NAME: &str =
            "pty::tests::descendant_holding_pipes_is_terminated_at_the_original_deadline";
        const STAGE: &str = "MERIDIAN_PIPE_TEST_STAGE";
        let exe = std::env::current_exe().unwrap();
        match std::env::var(STAGE).as_deref() {
            Ok("parent") => {
                // The leader exits immediately. Its child retains both inherited pipes.
                Command::new(&exe)
                    .args(["--exact", NAME, "--nocapture"])
                    .env(STAGE, "descendant")
                    .spawn()
                    .unwrap();
                return;
            }
            Ok("descendant") => {
                std::fs::write("ready", b"ready").unwrap();
                let start = Instant::now();
                while start.elapsed() < Duration::from_secs(6) && !Path::new("continue").exists() {
                    std::thread::sleep(Duration::from_millis(10));
                }
                std::fs::write("survived", b"alive").unwrap();
                return;
            }
            _ => {}
        }
        let cwd = temp_cwd("tree");
        let mut spec = PtySpawnSpec::new(exe.to_str().unwrap(), &cwd)
            .with_args(["--exact", NAME, "--nocapture"])
            .with_timeout(Duration::from_millis(1500));
        spec.env.push((STAGE.into(), "parent".into()));
        let out = CommandPtyRunner::new().run(&spec).unwrap();
        assert!(
            cwd.join("ready").is_file(),
            "descendant did not start: {out:?}"
        );
        assert!(out.timed_out && !out.ok);
        assert!(
            out.duration_ms < 3500,
            "pipe drain exceeded deadline: {out:?}"
        );
        std::fs::write(cwd.join("continue"), b"resume").unwrap();
        std::thread::sleep(Duration::from_millis(250));
        assert!(
            !cwd.join("survived").exists(),
            "descendant survived timeout"
        );
        std::fs::remove_dir_all(cwd).unwrap();
    }

    #[test]
    fn truncation_cap_is_enforced() {
        let mut capture = Capture::default();
        capture.append(b"abcdef", 3);
        let (text, truncated) = capture.take();
        assert_eq!(text, "abc");
        assert!(truncated);
    }
}
