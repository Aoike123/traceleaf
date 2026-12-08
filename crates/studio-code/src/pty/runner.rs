use super::*;
use std::collections::BTreeMap;
use std::io::Write;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[derive(Debug)]
struct Process {
    child: Child,
    tree: Arc<ProcessTree>,
    workers: Vec<JoinHandle<()>>,
    stopping: bool,
    drained: bool,
}

impl Process {
    fn terminate(&mut self) {
        if !self.stopping {
            self.stopping = self.tree.terminate().is_ok();
        }
    }

    fn poll_reaped(&mut self) -> CodeResult<bool> {
        if self.drained {
            return Ok(true);
        }
        if !self.stopping
            || self.child.try_wait()?.is_none()
            || !self.tree.is_empty()?
            || self.workers.iter().any(|worker| !worker.is_finished())
        {
            return Ok(false);
        }
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
        self.drained = true;
        Ok(true)
    }
}

type SharedProcess = Arc<Mutex<Process>>;

#[derive(Debug)]
struct Session {
    owner: Option<String>,
    cwd: PathBuf,
    process: SharedProcess,
    waiter: Option<JoinHandle<()>>,
}

impl Session {
    fn finished(&mut self) -> bool {
        let mut process = self.process.lock().unwrap_or_else(PoisonError::into_inner);
        if !process.poll_reaped().unwrap_or(false)
            || self.waiter.as_ref().is_some_and(|w| !w.is_finished())
        {
            return false;
        }
        if let Some(waiter) = self.waiter.take() {
            let _ = waiter.join();
        }
        true
    }
}

/// Pipes-based backend. The table owns children, process trees, and pipe workers
/// until all three can be observed to have finished.
#[derive(Debug, Default)]
pub struct CommandPtyRunner {
    sessions: Mutex<BTreeMap<String, Session>>,
    closed: AtomicBool,
    sequence: AtomicU64,
    #[cfg(test)]
    extra_pipe_worker: Mutex<Option<JoinHandle<()>>>,
}

impl CommandPtyRunner {
    /// Creates a runner with no live sessions.
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    pub(crate) fn with_pending_pipe_worker(self, worker: JoinHandle<()>) -> Self {
        *self.extra_pipe_worker.lock().unwrap() = Some(worker);
        self
    }

    /// Number of processes or waiters still requiring cleanup.
    pub fn live_sessions(&self) -> usize {
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        sessions.retain(|_, session| !session.finished());
        sessions.len()
    }

    /// Starts and registers the process under the same lock used by release and
    /// shutdown. Even a failure setting up stdin or a reader leaves a reap record.
    fn start<T>(
        &self,
        spec: &PtySpawnSpec,
        owner: Option<&str>,
        setup: impl FnOnce(&mut Session) -> CodeResult<T>,
    ) -> CodeResult<(PtySession, SharedProcess, T)> {
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        if self.closed.load(Ordering::Acquire) {
            return Err(CodeError::Process("pty backend is shutting down".into()));
        }
        sessions.retain(|_, session| !session.finished());
        let mut cmd = Self::build_command(spec)?;
        let cwd = spec.cwd.canonicalize()?;
        let (child, tree) = ProcessTree::spawn(&mut cmd)
            .map_err(|e| CodeError::Process(format!("cannot spawn `{}`: {e}", spec.program)))?;
        let pid = child.id();
        let id = format!(
            "pty-{pid}-{}",
            self.sequence.fetch_add(1, Ordering::Relaxed)
        );
        let process = Arc::new(Mutex::new(Process {
            child,
            tree: Arc::new(tree),
            workers: Vec::new(),
            stopping: false,
            drained: false,
        }));
        let session = sessions.entry(id.clone()).or_insert_with(|| Session {
            owner: owner.map(str::to_owned),
            cwd,
            process: process.clone(),
            waiter: None,
        });
        let setup_result = (|| {
            let mut proc = process.lock().unwrap_or_else(PoisonError::into_inner);
            if let (Some(payload), Some(mut stdin)) =
                (spec.stdin_payload.clone(), proc.child.stdin.take())
            {
                proc.workers
                    .push(std::thread::Builder::new().name("pty-stdin".into()).spawn(
                        move || {
                            let _ = stdin.write_all(payload.as_bytes());
                        },
                    )?);
            }
            drop(proc);
            setup(session)
        })();
        match setup_result {
            Ok(result) => Ok((
                PtySession {
                    id,
                    pid: Some(pid),
                    pty_allocated: false,
                },
                process,
                result,
            )),
            Err(err) => {
                process
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .terminate();
                Err(err)
            }
        }
    }

    fn wait_for_output(
        process: &SharedProcess,
        deadline: Instant,
        cancel: Option<&PtyCancellation>,
    ) -> CodeResult<Option<ExitStatus>> {
        loop {
            {
                let mut proc = process.lock().unwrap_or_else(PoisonError::into_inner);
                if proc.stopping || cancel.is_some_and(PtyCancellation::is_cancelled) {
                    return Ok(None);
                }
                if let Some(status) = proc.child.try_wait()?
                    && proc.workers.iter().all(JoinHandle::is_finished)
                {
                    return Ok(Some(status));
                }
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Ok(None);
            }
            std::thread::sleep(remaining.min(Duration::from_millis(5)));
        }
    }

    fn drain(
        &self,
        timeout: Duration,
        mut matches: impl FnMut(&str, &Session) -> bool,
    ) -> CodeResult<()> {
        let deadline = Instant::now() + timeout;
        loop {
            let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
            let mut pending = Vec::new();
            sessions.retain(|id, session| {
                if !matches(id, session) {
                    return true;
                }
                session
                    .process
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .terminate();
                if session.finished() {
                    return false;
                }
                pending.push(id.clone());
                true
            });
            drop(sessions);
            if pending.is_empty() {
                return Ok(());
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(CodeError::Process(format!(
                    "timed out draining pipes/reaping processes: {}",
                    pending.join(", ")
                )));
            }
            std::thread::sleep(remaining.min(Duration::from_millis(5)));
        }
    }

    /// Terminates and reaps all sessions up to the default reap deadline.
    pub fn shutdown(&self) {
        let _ = self.shutdown_with_timeout(DEFAULT_PTY_REAP_TIMEOUT);
    }

    /// Closes admission and retains unfinished processes and workers for retry.
    pub fn shutdown_with_timeout(&self, timeout: Duration) -> CodeResult<()> {
        self.closed.store(true, Ordering::Release);
        self.drain(timeout, |_, _| true)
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
        Ok(cmd)
    }
}

impl Drop for CommandPtyRunner {
    fn drop(&mut self) {
        self.shutdown();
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
        cancel.check()?;
        let cap = spec.max_output_bytes.max(1024);
        let (handle, process, (stdout, stderr)) =
            self.start(spec, cancel.owner.as_deref(), |session| {
                let mut proc = session
                    .process
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                cancel.attach(proc.child.id(), &proc.tree)?;
                let (stdout, reader) =
                    capture(proc.child.stdout.take().expect("piped stdout"), cap)?;
                proc.workers.push(reader);
                let (stderr, reader) =
                    capture(proc.child.stderr.take().expect("piped stderr"), cap)?;
                proc.workers.push(reader);
                #[cfg(test)]
                if let Some(worker) = self.extra_pipe_worker.lock().unwrap().take() {
                    proc.workers.push(worker);
                }
                Ok((stdout, stderr))
            })?;
        let status = Self::wait_for_output(&process, started + spec.timeout, Some(cancel));
        self.drain(DEFAULT_PTY_REAP_TIMEOUT, |id, _| id == handle.id)?;
        cancel.check()?;
        let status = status?;
        let timed_out = status.is_none();
        let (stdout, stdout_truncated) =
            stdout.lock().unwrap_or_else(PoisonError::into_inner).take();
        let (stderr, stderr_truncated) =
            stderr.lock().unwrap_or_else(PoisonError::into_inner).take();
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
        let (tx, rx) = mpsc::channel();
        let deadline = Instant::now() + spec.timeout;
        let cap = spec.max_output_bytes.max(1024);
        let (handle, _, ()) = self.start(spec, None, |session| {
            let process = session.process.clone();
            let mut proc = process.lock().unwrap_or_else(PoisonError::into_inner);
            let out = tx.clone();
            let pipe = proc.child.stdout.take().expect("piped stdout");
            proc.workers.push(
                std::thread::Builder::new()
                    .name("pty-stdout".into())
                    .spawn(move || stream_capped(pipe, cap, out, true))?,
            );
            let err = tx.clone();
            let pipe = proc.child.stderr.take().expect("piped stderr");
            proc.workers.push(
                std::thread::Builder::new()
                    .name("pty-stderr".into())
                    .spawn(move || stream_capped(pipe, cap, err, false))?,
            );
            drop(proc);
            session.waiter = Some(
                std::thread::Builder::new()
                    .name("pty-waiter".into())
                    .spawn(move || {
                        let status = Self::wait_for_output(&process, deadline, None)
                            .ok()
                            .flatten();
                        let reap_deadline = Instant::now() + DEFAULT_PTY_REAP_TIMEOUT;
                        loop {
                            {
                                let mut proc =
                                    process.lock().unwrap_or_else(PoisonError::into_inner);
                                proc.terminate();
                                if proc.poll_reaped().unwrap_or(false) {
                                    break;
                                }
                            }
                            if Instant::now() >= reap_deadline {
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        let _ = tx.send(PtyEvent::Exit(status.and_then(|s| s.code())));
                    })?,
            );
            Ok(())
        })?;
        Ok((handle, rx))
    }

    fn kill(&self, session_id: &str) -> CodeResult<()> {
        if !self
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains_key(session_id)
        {
            return Err(CodeError::NotFound(format!(
                "unknown pty session: {session_id}"
            )));
        }
        self.drain(DEFAULT_PTY_REAP_TIMEOUT, |id, _| id == session_id)
    }

    fn reap_workspace(&self, handle_id: &str, root: &Path, timeout: Duration) -> CodeResult<()> {
        self.drain(timeout, |_, session| match &session.owner {
            Some(owner) => owner == handle_id,
            None => crate::path_guard::is_within(root, &session.cwd),
        })
    }

    fn shutdown(&self) {
        CommandPtyRunner::shutdown(self);
    }
    fn shutdown_bounded(&self, timeout: Duration) -> CodeResult<()> {
        self.shutdown_with_timeout(timeout)
    }
}
