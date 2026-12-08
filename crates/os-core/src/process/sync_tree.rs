use std::io::{self, Read};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const DEFAULT_REAP_GRACE: Duration = Duration::from_secs(2);

/// Process-tree guard for synchronous `std::process::Command` spawns (e.g. PTY/shell).
#[cfg(unix)]
#[derive(Debug)]
pub struct ProcessTree {
    pgid: libc::pid_t,
}

#[cfg(unix)]
impl ProcessTree {
    /// Configures the child to enter its own process group and spawns it.
    ///
    /// # Errors
    ///
    /// Returns an I/O error if `pre_exec` setup or process spawning fails.
    pub fn spawn(cmd: &mut Command) -> io::Result<(Child, Self)> {
        use std::os::unix::process::CommandExt;

        // SAFETY: `setpgid(0, 0)` is async-signal-safe and places the spawned child into
        // its own process group before `exec`.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setpgid(0, 0) != 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = cmd.spawn()?;
        let pgid = child.id() as libc::pid_t;
        Ok((child, Self { pgid }))
    }

    /// Terminates the entire process group with `SIGKILL`.
    pub fn terminate(&self, _child: Option<&mut Child>) {
        // SAFETY: Sending `SIGKILL` to `-pgid` targets only the child process group
        // created in `spawn`; errors (such as `ESRCH` if already exited) are harmless.
        unsafe {
            let _ = libc::kill(-self.pgid, libc::SIGKILL);
        }
    }
}

/// Process-tree guard for synchronous `std::process::Command` spawns (Windows Job Object).
#[cfg(windows)]
#[derive(Debug)]
pub struct ProcessTree(std::os::windows::io::OwnedHandle);

#[cfg(windows)]
impl ProcessTree {
    /// Creates an unnamed job with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, spawns the
    /// child suspended, assigns it to the job, and resumes its primary thread.
    ///
    /// # Errors
    ///
    /// Returns an I/O error if Job Object creation, process spawning, job assignment,
    /// or primary-thread resumption fails.
    pub fn spawn(cmd: &mut Command) -> io::Result<(Child, Self)> {
        use std::os::windows::{
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
            process::CommandExt,
        };
        use windows_sys::Win32::{
            Foundation::INVALID_HANDLE_VALUE,
            System::{
                Diagnostics::ToolHelp::{
                    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First,
                    Thread32Next,
                },
                JobObjects::{
                    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
                    SetInformationJobObject,
                },
                Threading::{
                    CREATE_NO_WINDOW, CREATE_SUSPENDED, OpenThread, ResumeThread,
                    THREAD_SUSPEND_RESUME,
                },
            },
        };

        // SAFETY: Passing null security attributes and name creates an anonymous Job Object.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `handle` is non-null and uniquely owned by this function.
        let job = unsafe { OwnedHandle::from_raw_handle(handle) };
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `handle` is a valid Job Object and `info` has exact struct size.
        if unsafe {
            SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size_of_val(&info) as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut child = cmd
            .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED)
            .spawn()?;
        let resume = || -> io::Result<()> {
            // SAFETY: Both `handle` and `child.as_raw_handle()` are valid live handles.
            if unsafe { AssignProcessToJobObject(handle, child.as_raw_handle()) } == 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: Enumerates system threads to locate the suspended child primary thread.
            let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
            if snapshot == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: `snapshot` is a valid Toolhelp snapshot handle.
            let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
            let mut entry = THREADENTRY32 {
                dwSize: size_of::<THREADENTRY32>() as u32,
                ..Default::default()
            };
            // SAFETY: `entry.dwSize` is initialized before calling `Thread32First`.
            let mut found = unsafe { Thread32First(snapshot.as_raw_handle(), &mut entry) };
            while found != 0 {
                if entry.th32OwnerProcessID == child.id() {
                    // SAFETY: Opens the discovered thread for suspend/resume access.
                    let thread =
                        unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
                    if thread.is_null() {
                        return Err(io::Error::last_os_error());
                    }
                    // SAFETY: `thread` is a valid non-null thread handle.
                    let thread = unsafe { OwnedHandle::from_raw_handle(thread) };
                    // SAFETY: `thread` has `THREAD_SUSPEND_RESUME` access.
                    if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
                        return Err(io::Error::last_os_error());
                    }
                    return Ok(());
                }
                // SAFETY: `snapshot` and `entry` remain valid across iteration.
                found = unsafe { Thread32Next(snapshot.as_raw_handle(), &mut entry) };
            }
            Err(io::Error::other("suspended child thread not found"))
        };
        if let Err(e) = resume() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
        Ok((child, Self(job)))
    }

    /// Terminates the Job Object and issues an asynchronous `taskkill /PID /T /F`
    /// backup without blocking the caller thread.
    pub fn terminate(&self, child: Option<&mut Child>) {
        use std::os::windows::{
            io::{AsHandle, AsRawHandle},
            process::CommandExt,
        };
        use std::path::PathBuf;
        use std::process::Stdio;
        use windows_sys::Win32::System::{
            JobObjects::TerminateJobObject, Threading::CREATE_NO_WINDOW,
        };

        if let Some(child) = child
            && let Some(root) = std::env::var_os("SystemRoot")
            && let Ok(pid_guard) = child.as_handle().try_clone_to_owned()
        {
            let taskkill = PathBuf::from(root).join("System32/taskkill.exe");
            if let Ok(mut killer) = Command::new(taskkill)
                .args(["/PID", &child.id().to_string(), "/T", "/F"])
                .creation_flags(CREATE_NO_WINDOW)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                std::thread::spawn(move || {
                    let _ = killer.wait();
                    drop(pid_guard);
                });
            }
        }
        // SAFETY: `self.0` is an owned, valid Job Object handle.
        unsafe {
            TerminateJobObject(self.0.as_raw_handle(), 1);
        }
    }

    /// Queries currently active process IDs assigned to this Job Object.
    #[must_use]
    pub fn live_pids(&self) -> Vec<u32> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::{
            JOBOBJECT_BASIC_PROCESS_ID_LIST, JobObjectBasicProcessIdList, QueryInformationJobObject,
        };

        // Allocate space for header + up to 64 process IDs.
        #[repr(C)]
        struct ProcessIdListBuf {
            header: JOBOBJECT_BASIC_PROCESS_ID_LIST,
            extra: [usize; 63],
        }

        let mut buf = ProcessIdListBuf {
            header: JOBOBJECT_BASIC_PROCESS_ID_LIST::default(),
            extra: [0usize; 63],
        };
        let mut returned = 0u32;
        // SAFETY: `self.0` is a valid Job Object handle and `buf` is properly aligned and
        // sized for `size_of::<ProcessIdListBuf>()` bytes.
        let ok = unsafe {
            QueryInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectBasicProcessIdList,
                (&raw mut buf).cast(),
                size_of::<ProcessIdListBuf>() as u32,
                &mut returned,
            )
        };
        if ok == 0 {
            return Vec::new();
        }
        let count = usize::try_from(buf.header.NumberOfProcessIdsInList)
            .unwrap_or(0)
            .min(64);
        let mut pids = Vec::with_capacity(count);
        if count >= 1
            && let Ok(pid) = u32::try_from(buf.header.ProcessIdList[0])
            && pid != 0
        {
            pids.push(pid);
        }
        for &raw in buf.extra.iter().take(count.saturating_sub(1)) {
            if let Ok(pid) = u32::try_from(raw)
                && pid != 0
            {
                pids.push(pid);
            }
        }
        pids
    }
}

#[cfg(unix)]
impl ProcessTree {
    /// Returns the process group ID as active if `kill(-pgid, 0)` indicates live members.
    #[must_use]
    pub fn live_pids(&self) -> Vec<u32> {
        // SAFETY: Signal 0 probes process-group existence without sending a signal.
        let rc = unsafe { libc::kill(-self.pgid, 0) };
        if rc == 0 {
            u32::try_from(self.pgid).into_iter().collect()
        } else {
            Vec::new()
        }
    }
}

impl ProcessTree {
    /// Terminates the process tree and waits up to `reap_timeout` for the child and
    /// descendant processes to exit, returning any un-reaped PIDs on timeout.
    pub fn terminate_and_reap(&self, child: &mut Child, reap_timeout: Duration) -> Vec<u32> {
        self.terminate(Some(child));
        let deadline = Instant::now() + reap_timeout;
        let mut child_reaped = false;
        loop {
            match child.try_wait() {
                Ok(Some(_)) => {
                    child_reaped = true;
                    break;
                }
                Ok(None) => {}
                Err(_) => break,
            }
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }

        let mut remaining = self.live_pids();
        if !child_reaped && !remaining.contains(&child.id()) {
            remaining.insert(0, child.id());
        }
        while !remaining.is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
            remaining = self.live_pids();
            if !child_reaped {
                if let Ok(Some(_)) = child.try_wait() {
                    child_reaped = true;
                } else if !remaining.contains(&child.id()) {
                    remaining.insert(0, child.id());
                }
            }
        }
        remaining
    }

    /// Runs `cmd` inside a [`ProcessTree`] with bounded stdout/stderr capture, enforcing
    /// `timeout` and optional `cancel` flag, and terminating/reaping hung process trees.
    ///
    /// # Errors
    ///
    /// Returns [`io::Error`] with [`io::ErrorKind::TimedOut`] or [`io::ErrorKind::Interrupted`]
    /// if the deadline elapses or cancellation is triggered (reporting any un-reaped PIDs),
    /// or propagates spawn/stream I/O errors.
    pub fn run_bounded_with_deadline(
        cmd: &mut Command,
        timeout: Duration,
        max_output_bytes: usize,
        cancel: Option<&AtomicBool>,
    ) -> io::Result<Output> {
        Self::run_bounded_with_total_deadline(cmd, timeout, max_output_bytes, cancel, false)
    }

    /// Runs `cmd` inside a [`ProcessTree`] enforcing a single unified `total_timeout` budget
    /// across both command execution and process-tree reaping when `strict_total` is true.
    ///
    /// # Errors
    ///
    /// Returns [`io::Error`] with [`io::ErrorKind::TimedOut`] or [`io::ErrorKind::Interrupted`]
    /// if the deadline elapses or cancellation is triggered, or propagates spawn/stream I/O errors.
    pub fn run_bounded_with_total_deadline(
        cmd: &mut Command,
        timeout: Duration,
        max_output_bytes: usize,
        cancel: Option<&AtomicBool>,
        strict_total: bool,
    ) -> io::Result<Output> {
        if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "command cancelled before spawn",
            ));
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let total_deadline = Instant::now() + timeout;
        let (mut child, tree) = Self::spawn(cmd)?;
        let stdout_pipe = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("missing child stdout pipe"))?;
        let stderr_pipe = child
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("missing child stderr pipe"))?;

        let (stdout_buf, stdout_reader) =
            spawn_bounded_reader("sync-stdout", stdout_pipe, max_output_bytes)?;
        let (stderr_buf, stderr_reader) =
            match spawn_bounded_reader("sync-stderr", stderr_pipe, max_output_bytes) {
                Ok(pair) => pair,
                Err(err) => {
                    let _ = tree.terminate_and_reap(&mut child, DEFAULT_REAP_GRACE);
                    join_reader_until(stdout_reader, Instant::now() + Duration::from_millis(250));
                    return Err(err);
                }
            };

        let exec_deadline = if strict_total {
            total_deadline
        } else {
            Instant::now() + timeout
        };
        let mut exit_status: Option<ExitStatus> = None;
        let mut timed_out = false;
        let mut cancelled = false;

        loop {
            if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
                cancelled = true;
                break;
            }
            if exit_status.is_none() {
                match child.try_wait() {
                    Ok(Some(status)) => exit_status = Some(status),
                    Ok(None) => {}
                    Err(err) => {
                        let _ = tree.terminate_and_reap(&mut child, DEFAULT_REAP_GRACE);
                        join_reader_until(
                            stdout_reader,
                            Instant::now() + Duration::from_millis(250),
                        );
                        join_reader_until(
                            stderr_reader,
                            Instant::now() + Duration::from_millis(250),
                        );
                        return Err(err);
                    }
                }
            }
            if exit_status.is_some() && stdout_reader.is_finished() && stderr_reader.is_finished() {
                break;
            }
            if Instant::now() >= exec_deadline {
                timed_out = true;
                break;
            }
            let remaining = exec_deadline.saturating_duration_since(Instant::now());
            std::thread::sleep(remaining.min(Duration::from_millis(5)));
        }

        if cancelled || timed_out {
            let reap_budget = if strict_total {
                total_deadline
                    .saturating_duration_since(Instant::now())
                    .min(DEFAULT_REAP_GRACE)
            } else {
                DEFAULT_REAP_GRACE
            };
            let un_reaped = tree.terminate_and_reap(&mut child, reap_budget);
            let reader_budget = if strict_total {
                total_deadline
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(250))
            } else {
                Duration::from_millis(250)
            };
            let reader_deadline = Instant::now() + reader_budget;
            join_reader_until(stdout_reader, reader_deadline);
            join_reader_until(stderr_reader, reader_deadline);
            let kind = if cancelled {
                io::ErrorKind::Interrupted
            } else {
                io::ErrorKind::TimedOut
            };
            let label = if cancelled { "cancelled" } else { "timed out" };
            let detail = if un_reaped.is_empty() {
                format!("command {label} and process tree reaped")
            } else {
                format!("command {label}; un-reaped PIDs: {un_reaped:?}")
            };
            return Err(io::Error::new(kind, detail));
        }

        // Reap any lingering descendant helpers in the Job Object / process group cleanly.
        tree.terminate(None);
        let reader_deadline = if strict_total {
            total_deadline.min(Instant::now() + DEFAULT_REAP_GRACE)
        } else {
            Instant::now() + DEFAULT_REAP_GRACE
        };
        join_reader_until(stdout_reader, reader_deadline);
        join_reader_until(stderr_reader, reader_deadline);

        let status = match exit_status {
            Some(status) => status,
            None => child.wait()?,
        };
        let stdout = stdout_buf.lock().map_or_else(
            |e| std::mem::take(&mut *e.into_inner()),
            |mut g| std::mem::take(&mut *g),
        );
        let stderr = stderr_buf.lock().map_or_else(
            |e| std::mem::take(&mut *e.into_inner()),
            |mut g| std::mem::take(&mut *g),
        );

        Ok(Output {
            status,
            stdout,
            stderr,
        })
    }
}

type BoundedReaderOutput = (Arc<Mutex<Vec<u8>>>, JoinHandle<()>);

fn spawn_bounded_reader(
    name: &str,
    mut pipe: impl Read + Send + 'static,
    max_bytes: usize,
) -> io::Result<BoundedReaderOutput> {
    let buf = Arc::new(Mutex::new(Vec::new()));
    let writer = Arc::clone(&buf);
    let handle = std::thread::Builder::new()
        .name(name.to_string())
        .spawn(move || {
            let mut chunk = [0u8; 8192];
            while let Ok(n) = pipe.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                let Ok(mut guard) = writer.lock() else {
                    break;
                };
                let remaining = max_bytes.saturating_sub(guard.len());
                if remaining > 0 {
                    let take = n.min(remaining);
                    guard.extend_from_slice(&chunk[..take]);
                }
            }
        })?;
    Ok((buf, handle))
}

fn join_reader_until(handle: JoinHandle<()>, deadline: Instant) {
    while !handle.is_finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    if handle.is_finished() {
        let _ = handle.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sleep_cmd() -> Command {
        #[cfg(windows)]
        {
            let mut cmd = Command::new("cmd");
            cmd.args(["/C", "ping -n 30 127.0.0.1 >nul"]);
            cmd
        }
        #[cfg(not(windows))]
        {
            let mut cmd = Command::new("sh");
            cmd.args(["-c", "sleep 30"]);
            cmd
        }
    }

    #[test]
    fn run_bounded_with_deadline_terminates_hung_process_and_reports_timeout() {
        let mut cmd = sleep_cmd();
        let started = Instant::now();
        let err = ProcessTree::run_bounded_with_deadline(
            &mut cmd,
            Duration::from_millis(100),
            64 * 1024,
            None,
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "timeout took too long: {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn run_bounded_with_deadline_honors_cancellation_flag() {
        let mut cmd = sleep_cmd();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_bg = Arc::clone(&cancel);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(60));
            cancel_bg.store(true, Ordering::Release);
        });
        let err = ProcessTree::run_bounded_with_deadline(
            &mut cmd,
            Duration::from_secs(30),
            64 * 1024,
            Some(&cancel),
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
    }
}
