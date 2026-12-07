//! One NDJSON request and one terminal response per Remotion process.

use std::{
    io,
    path::Path,
    process::{ExitStatus, Stdio},
    time::Duration,
};

use serde::Deserialize;
#[cfg(unix)]
use std::os::fd::AsRawFd as PipeHandle;
#[cfg(windows)]
use std::os::windows::io::AsRawHandle as PipeHandle;
use studio_video::tools::resolve_safe_workspace_path;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::watch;

use crate::{RenderJobRecord, RenderJobSpec, RenderJobStatus, VideoWorkerConfig};

#[derive(Deserialize)]
struct Reply {
    ok: bool,
    job: Option<RenderJobRecord>,
    error: Option<String>,
}

/// Owns the runner until it has been reaped, including when its future is dropped.
struct RunnerChild {
    child: Child,
    #[cfg(unix)]
    pgid: Option<libc::pid_t>,
    #[cfg(windows)]
    job: Option<windows::Job>,
}

impl RunnerChild {
    async fn spawn(command: &mut Command) -> io::Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.as_std_mut().process_group(0);
        }
        #[cfg(windows)]
        let job = windows::Job::prepare(command)?;
        let child = command.kill_on_drop(true).spawn()?;
        let runner = Self {
            #[cfg(unix)]
            pgid: Some(child.id().expect("freshly spawned child") as libc::pid_t),
            child,
            #[cfg(windows)]
            job: Some(job),
        };
        #[cfg(windows)]
        if let Err(error) = runner
            .job
            .as_ref()
            .unwrap()
            .attach_and_resume(&runner.child)
        {
            let mut runner = runner;
            runner.kill_and_wait().await?;
            return Err(error);
        }
        Ok(runner)
    }

    fn finish_tree(&mut self) -> io::Result<()> {
        #[cfg(windows)]
        if let Some(job) = self.job.take() {
            job.terminate_and_wait(self.child.id())?;
        }
        #[cfg(unix)]
        if let Some(pgid) = self.pgid.take() {
            // The child established this group before exec. Its descendants
            // retain the PGID even if the launcher has already been reaped.
            if unsafe { libc::kill(-pgid, libc::SIGKILL) } == -1 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() != Some(libc::ESRCH) {
                    return Err(error);
                }
            }
        }
        Ok(())
    }

    fn start_kill(&mut self) -> io::Result<()> {
        let tree = self.finish_tree();
        if self.child.id().is_some() {
            let _ = self.child.start_kill();
        }
        tree
    }

    async fn kill_and_wait(&mut self) -> io::Result<ExitStatus> {
        let tree = self.start_kill();
        let exit = self.child.wait().await?;
        tree.map(|()| exit)
    }

    async fn terminal_status(
        &mut self,
        line: impl Future<Output = io::Result<usize>>,
    ) -> io::Result<ExitStatus> {
        #[cfg(windows)]
        let launcher = self.child.id().expect("running launcher");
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
                return self.child.wait().await;
            }
            exit = self.child.wait() => exit?,
        };
        let writer_exited = async {
            #[cfg(windows)]
            if status.success() {
                // A forwarding launcher can finish before a long export starts.
                // Bound even an unresponsive child that still looks like a writer.
                const MAX_FORWARDED_RENDER: Duration = Duration::from_secs(24 * 60 * 60);
                tokio::time::timeout(
                    MAX_FORWARDED_RENDER,
                    self.job.as_ref().unwrap().wait_for_writers(launcher),
                )
                .await
                .map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::TimedOut,
                        "forwarded Remotion runner timed out",
                    )
                })??;
            }
            // Allow an already-written final line to reach the async reader.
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
        let len = match windows::available_bytes(pipe)? {
            None => break,
            Some(0) => {
                // Tokio reads Windows child pipes on a blocking thread. Only
                // issue reads for available bytes so cancellation can release it.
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
        output.extend_from_slice(&buffer[..n]);
        if first_line && buffer[..n].contains(&b'\n') {
            break;
        }
    }
    Ok(output.len() - start)
}

impl Drop for RunnerChild {
    fn drop(&mut self) {
        let _ = self.start_kill();
        #[cfg(unix)]
        while matches!(self.child.try_wait(), Ok(None)) {
            std::thread::sleep(Duration::from_millis(1));
        }
        #[cfg(not(unix))]
        let _ = self.child.try_wait();
    }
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
            let leader = runner.child.id().unwrap() as libc::pid_t;
            let mut pipe = BufReader::new(runner.child.stdout.take().unwrap());
            let mut line = String::new();
            pipe.read_line(&mut line).await.unwrap();
            let descendant: libc::pid_t = line.trim().parse().unwrap();
            assert_eq!(unsafe { libc::getpgid(descendant) }, leader);
            if explicit {
                runner.kill_and_wait().await.unwrap();
            }
            drop(runner);
            // EOF proves the descendant closed its handle even on hosts whose
            // init process delays reaping orphans.
            let bytes = tokio::time::timeout(Duration::from_secs(2), pipe.read_line(&mut line))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(bytes, 0);
        }
    }
}

pub(super) async fn run(
    config: &VideoWorkerConfig,
    spec: &RenderJobSpec,
    stop: &mut watch::Receiver<bool>,
) -> Result<String, String> {
    if *stop.borrow() || stop.has_changed().is_err() {
        return Err("render cancelled on shutdown".into());
    }
    // The output was reserved before waiting for the gate. An intervening
    // directory rename or link must not redirect the runner to another job's file.
    let expected = Path::new(&spec.root_path).join(&spec.output_rel_path);
    let resolved = resolve_safe_workspace_path(&spec.root_path, &spec.output_rel_path)
        .map_err(|e| e.to_string())?;
    if resolved.abs_path != expected {
        return Err(format!(
            "render output changed while queued: {}",
            spec.output_rel_path
        ));
    }
    let entry = Path::new(&config.worker_entry).with_file_name("remotion-runner.ts");
    let mut request = serde_json::to_vec(spec).map_err(|e| e.to_string())?;
    request.push(b'\n');
    let mut command = Command::new(&config.node_bin);
    command
        .arg(&entry)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut runner = RunnerChild::spawn(&mut command)
        .await
        .map_err(|e| format!("cannot start {}: {e}", entry.display()))?;
    let mut stdin = runner.child.stdin.take().expect("piped stdin");
    let mut stdout = runner.child.stdout.take().expect("piped stdout");
    let mut stderr = runner.child.stderr.take().expect("piped stderr");
    let mut response = Vec::new();
    let mut diagnostics = Vec::new();
    let send = async move { stdin.write_all(&request).await };
    let exit = tokio::select! {
        biased;
        _ = stop.changed() => Err("render cancelled on shutdown".to_string()),
        result = async {
            let terminal = async {
                let exit = runner.terminal_status(read_pipe(&mut stdout, &mut response, true)).await?;
                runner.finish_tree()?;
                if let Ok(result) = tokio::time::timeout(PIPE_GRACE, read_pipe(&mut stdout, &mut response, false)).await {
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
        } => result.map_err(|e| format!("Remotion runner I/O: {e}")),
    };
    let exit = match exit {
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
    if Path::new(&output) != expected || !expected.is_file() {
        return Err(format!(
            "completed Remotion job missing reserved output: {}",
            spec.output_rel_path
        ));
    }
    Ok(output)
}

#[cfg(windows)]
mod windows {
    use std::io;
    use std::mem::offset_of;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::os::windows::process::CommandExt;
    use std::path::PathBuf;
    use std::process::Stdio;
    use std::ptr::{null, null_mut};
    use tokio::process::{Child, Command};
    use windows_sys::Win32::{
        Foundation::{
            ERROR_BROKEN_PIPE, ERROR_INVALID_PARAMETER, ERROR_MORE_DATA, ERROR_NO_DATA,
            ERROR_NO_MORE_FILES, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
        },
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
            },
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_BASIC_PROCESS_ID_LIST,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicAccountingInformation,
                JobObjectBasicProcessIdList, JobObjectExtendedLimitInformation,
                QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
            },
            Pipes::PeekNamedPipe,
            Threading::{
                CREATE_NO_WINDOW, CREATE_SUSPENDED, OpenProcess, OpenThread, PROCESS_SYNCHRONIZE,
                ResumeThread, THREAD_SUSPEND_RESUME, WaitForSingleObject,
            },
        },
    };

    pub(super) fn available_bytes(pipe: &impl AsRawHandle) -> io::Result<Option<usize>> {
        let mut available = 0;
        // The only reader owns the pipe, so available bytes cannot be consumed
        // by another reader between this probe and the read.
        if unsafe {
            PeekNamedPipe(
                pipe.as_raw_handle(),
                null_mut(),
                0,
                null_mut(),
                &mut available,
                null_mut(),
            )
        } != 0
        {
            return Ok(Some(available as usize));
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error().map(|code| code as u32) {
            Some(ERROR_BROKEN_PIPE | ERROR_NO_DATA) => Ok(None),
            _ => Err(error),
        }
    }

    // Each handle-creating API used here transfers ownership on success.
    fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            Err(io::Error::last_os_error())
        } else {
            Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
        }
    }

    pub(super) struct Job(OwnedHandle);

    impl Job {
        pub(super) fn prepare(command: &mut Command) -> io::Result<Self> {
            // An unnamed, non-inheritable job belongs exclusively to this export.
            let job = owned(unsafe { CreateJobObjectW(null(), null()) })?;
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if unsafe {
                SetInformationJobObject(
                    job.as_raw_handle(),
                    JobObjectExtendedLimitInformation,
                    (&raw const limits).cast(),
                    size_of_val(&limits) as u32,
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            command.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
            Ok(Self(job))
        }

        pub(super) fn attach_and_resume(&self, child: &Child) -> io::Result<()> {
            let pid = child.id().expect("freshly spawned child");
            let process = child.raw_handle().expect("freshly spawned child");
            // The shim cannot launch Node before assignment. Its sole thread is
            // still suspended and both handles remain valid throughout these calls.
            if unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), process) } == 0 {
                return Err(io::Error::last_os_error());
            }
            let snapshot = owned(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) })?;
            let mut thread = THREADENTRY32 {
                dwSize: size_of::<THREADENTRY32>() as u32,
                ..Default::default()
            };
            let mut found = unsafe { Thread32First(snapshot.as_raw_handle(), &mut thread) };
            while found != 0 {
                if thread.th32OwnerProcessID == pid {
                    let handle = owned(unsafe {
                        OpenThread(THREAD_SUSPEND_RESUME, 0, thread.th32ThreadID)
                    })?;
                    if unsafe { ResumeThread(handle.as_raw_handle()) } == u32::MAX {
                        return Err(io::Error::last_os_error());
                    }
                    return Ok(());
                }
                found = unsafe { Thread32Next(snapshot.as_raw_handle(), &mut thread) };
            }
            Err(io::Error::other(
                "suspended Remotion launcher thread not found",
            ))
        }

        fn member_handles(&self) -> io::Result<Vec<(u32, OwnedHandle)>> {
            // Word storage aligns the header and its variable-length array of process IDs.
            const HEADER_WORDS: usize =
                offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList) / size_of::<usize>();
            let mut buffer = vec![0usize; HEADER_WORDS + 16];
            let count = loop {
                let ok = unsafe {
                    QueryInformationJobObject(
                        self.0.as_raw_handle(),
                        JobObjectBasicProcessIdList,
                        buffer.as_mut_ptr().cast(),
                        size_of_val(buffer.as_slice()) as u32,
                        null_mut(),
                    )
                };
                if ok == 0 {
                    let error = io::Error::last_os_error();
                    if error.raw_os_error() != Some(ERROR_MORE_DATA as i32) {
                        return Err(error);
                    }
                } else {
                    let header =
                        unsafe { &*buffer.as_ptr().cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>() };
                    if header.NumberOfAssignedProcesses as usize <= buffer.len() - HEADER_WORDS {
                        break header.NumberOfProcessIdsInList as usize;
                    }
                }
                buffer.resize(buffer.len() * 2, 0);
            };
            let mut members = Vec::with_capacity(count);
            for &pid in &buffer[HEADER_WORDS..][..count] {
                match owned(unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid as u32) }) {
                    Ok(process) => members.push((pid as u32, process)),
                    Err(e) if e.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) => (),
                    Err(e) => return Err(e),
                }
            }
            Ok(members)
        }

        fn active_processes(&self) -> io::Result<u32> {
            let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
            if unsafe {
                QueryInformationJobObject(
                    self.0.as_raw_handle(),
                    JobObjectBasicAccountingInformation,
                    (&raw mut info).cast(),
                    size_of_val(&info) as u32,
                    null_mut(),
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(info.ActiveProcesses)
        }

        pub(super) async fn wait_for_writers(&self, launcher: u32) -> io::Result<()> {
            if self.active_processes()? == 0 {
                return Ok(());
            }
            // The launcher has exited, so its direct children are already known.
            // Pin their handles: a live Node may render for minutes, whereas an
            // orphaned browser holding its stdout is no longer a reply writer.
            let mut members = self.member_handles()?;
            let snapshot = owned(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) })?;
            let mut entry = PROCESSENTRY32W {
                dwSize: size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            let mut found = unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) };
            let mut writers = Vec::new();
            while found != 0 {
                if entry.th32ParentProcessID == launcher
                    && let Some(i) = members
                        .iter()
                        .position(|(id, _)| *id == entry.th32ProcessID)
                {
                    writers.push(members.swap_remove(i).1);
                }
                found = unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) };
            }
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_NO_MORE_FILES as i32) {
                return Err(error);
            }
            loop {
                let mut running = false;
                for writer in &writers {
                    match unsafe { WaitForSingleObject(writer.as_raw_handle(), 0) } {
                        WAIT_OBJECT_0 => (),
                        WAIT_TIMEOUT => running = true,
                        _ => return Err(io::Error::last_os_error()),
                    }
                }
                if !running || self.active_processes()? == 0 {
                    return Ok(());
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        }

        pub(super) fn terminate_and_wait(self, launcher: Option<u32>) -> io::Result<()> {
            use std::time::{Duration, Instant};
            // Windows can remove a terminating process from job accounting
            // before its handle signals. Pin members before issuing either kill.
            let members = self.member_handles();
            let _taskkill = launcher.and_then(Taskkill::start);
            if unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) } == 0 {
                return Err(io::Error::last_os_error());
            }
            let deadline = Instant::now() + Duration::from_secs(2);
            for (_, member) in members? {
                let remaining = deadline.saturating_duration_since(Instant::now());
                match unsafe {
                    WaitForSingleObject(member.as_raw_handle(), remaining.as_millis() as u32)
                } {
                    WAIT_OBJECT_0 => (),
                    WAIT_TIMEOUT => {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "waiting for Remotion process tree to exit",
                        ));
                    }
                    _ => return Err(io::Error::last_os_error()),
                }
            }
            Ok(())
        }
    }

    struct Taskkill(std::process::Child);

    impl Taskkill {
        fn start(pid: u32) -> Option<Self> {
            let root = std::env::var_os("SystemRoot")?;
            std::process::Command::new(PathBuf::from(root).join("System32/taskkill.exe"))
                .args(["/F", "/T", "/PID", &pid.to_string()])
                .creation_flags(CREATE_NO_WINDOW)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .ok()
                .map(Self)
        }
    }

    impl Drop for Taskkill {
        fn drop(&mut self) {
            // Enumeration can stall. The job has already been terminated, and
            // the helper must exit before the launcher's PID can be recycled.
            if unsafe { WaitForSingleObject(self.0.as_raw_handle(), 200) } != WAIT_OBJECT_0 {
                let _ = self.0.kill();
            }
            let _ = self.0.wait();
        }
    }
}
