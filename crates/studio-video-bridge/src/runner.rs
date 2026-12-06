//! One NDJSON request and one terminal response per Remotion process.

use std::{
    io,
    path::Path,
    process::{ExitStatus, Stdio},
};

use serde::Deserialize;
use studio_video::tools::resolve_safe_workspace_path;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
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
    pid: Option<u32>,
    #[cfg(windows)]
    job: Option<windows::Job>,
}

impl RunnerChild {
    async fn spawn(command: &mut Command) -> io::Result<Self> {
        #[cfg(windows)]
        let job = windows::Job::prepare(command)?;
        let child = command.kill_on_drop(true).spawn()?;
        let runner = Self {
            pid: child.id(),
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

    fn disarm(&mut self) {
        self.pid = None;
    }

    fn finish_tree(&mut self) -> io::Result<()> {
        #[cfg(windows)]
        if let Some(job) = self.job.take() {
            job.terminate_and_wait(self.pid)?;
        }
        Ok(())
    }

    fn start_kill(&mut self) -> io::Result<()> {
        let tree = self.finish_tree();
        if self.pid.is_some() {
            let _ = self.child.start_kill();
            self.disarm();
        }
        tree
    }

    async fn kill_and_wait(&mut self) -> io::Result<ExitStatus> {
        let tree = self.start_kill();
        let exit = self.child.wait().await?;
        tree.map(|()| exit)
    }

    async fn wait(&mut self) -> io::Result<ExitStatus> {
        let status = self.child.wait().await?;
        self.disarm();
        if !status.success() {
            self.finish_tree()?;
        }
        Ok(status)
    }
}

impl Drop for RunnerChild {
    fn drop(&mut self) {
        let _ = self.start_kill();
        let _ = self.child.try_wait();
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
    let mut stdout = BufReader::new(runner.child.stdout.take().expect("piped stdout"));
    let mut stderr = runner.child.stderr.take().expect("piped stderr");
    let mut response = Vec::new();
    let mut diagnostics = Vec::new();
    let send = async move { stdin.write_all(&request).await };
    // A successful launcher can exit before the real Node sends its NDJSON
    // reply. Once both have finished, close the job before draining to EOF.
    let exit = tokio::select! {
        biased;
        _ = stop.changed() => Err("render cancelled on shutdown".to_string()),
        result = async {
            let terminal = async {
                let (exit, _) = tokio::try_join!(runner.wait(), stdout.read_until(b'\n', &mut response))?;
                runner.finish_tree()?;
                stdout.read_to_end(&mut response).await?;
                Ok::<_, io::Error>(exit)
            };
            let (exit, ..) = tokio::try_join!(terminal, send, stderr.read_to_end(&mut diagnostics))?;
            Ok::<_, io::Error>(exit)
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
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
    use std::os::windows::process::CommandExt;
    use std::path::PathBuf;
    use std::process::Stdio;
    use std::ptr::null;
    use tokio::process::{Child, Command};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_SUSPENDED: u32 = 0x0000_0004;

    // Win32 JOBOBJECT_EXTENDED_LIMIT_INFORMATION and THREADENTRY32.
    #[repr(C)]
    #[derive(Default)]
    struct BasicLimits {
        process_time: i64,
        job_time: i64,
        flags: u32,
        min_working_set: usize,
        max_working_set: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct ExtendedLimits {
        basic: BasicLimits,
        io_counters: [u64; 6],
        memory_limits_and_peaks: [usize; 4],
    }

    #[repr(C)]
    struct ProcessListHeader {
        assigned: u32,
        listed: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct ThreadEntry {
        size: u32,
        usage: u32,
        id: u32,
        process_id: u32,
        base_priority: i32,
        delta_priority: i32,
        flags: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> RawHandle;
        fn SetInformationJobObject(
            job: RawHandle,
            class: i32,
            info: *const c_void,
            len: u32,
        ) -> i32;
        fn AssignProcessToJobObject(job: RawHandle, process: RawHandle) -> i32;
        fn TerminateJobObject(job: RawHandle, exit_code: u32) -> i32;
        fn QueryInformationJobObject(
            job: RawHandle,
            class: i32,
            info: *mut c_void,
            len: u32,
            returned: *mut u32,
        ) -> i32;
        fn CreateToolhelp32Snapshot(flags: u32, process_id: u32) -> RawHandle;
        fn Thread32First(snapshot: RawHandle, entry: *mut ThreadEntry) -> i32;
        fn Thread32Next(snapshot: RawHandle, entry: *mut ThreadEntry) -> i32;
        fn OpenThread(access: u32, inherit: i32, id: u32) -> RawHandle;
        fn ResumeThread(thread: RawHandle) -> u32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> RawHandle;
        fn WaitForSingleObject(handle: RawHandle, milliseconds: u32) -> u32;
    }

    // Each handle-creating API above transfers ownership on success.
    fn owned(handle: RawHandle) -> io::Result<OwnedHandle> {
        if handle.is_null() || handle as isize == -1 {
            Err(io::Error::last_os_error())
        } else {
            Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
        }
    }

    pub(super) struct Job(OwnedHandle);

    impl Job {
        pub(super) fn prepare(command: &mut Command) -> io::Result<Self> {
            const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: i32 = 9;
            const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;
            // An unnamed, non-inheritable job belongs exclusively to this export.
            let job = owned(unsafe { CreateJobObjectW(null(), null()) })?;
            let mut limits = ExtendedLimits::default();
            limits.basic.flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if unsafe {
                SetInformationJobObject(
                    job.as_raw_handle(),
                    JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                    (&raw const limits).cast(),
                    size_of::<ExtendedLimits>() as u32,
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            command.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
            Ok(Self(job))
        }

        pub(super) fn attach_and_resume(&self, child: &Child) -> io::Result<()> {
            const TH32CS_SNAPTHREAD: u32 = 4;
            const THREAD_SUSPEND_RESUME: u32 = 2;
            let pid = child.id().expect("freshly spawned child");
            let process = child.raw_handle().expect("freshly spawned child");
            // The shim cannot launch Node before assignment. Its sole thread is
            // still suspended and both handles remain valid throughout these calls.
            if unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), process) } == 0 {
                return Err(io::Error::last_os_error());
            }
            let snapshot = owned(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) })?;
            let mut thread = ThreadEntry {
                size: size_of::<ThreadEntry>() as u32,
                ..Default::default()
            };
            let mut found = unsafe { Thread32First(snapshot.as_raw_handle(), &mut thread) };
            while found != 0 {
                if thread.process_id == pid {
                    let handle = owned(unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, thread.id) })?;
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

        fn member_handles(&self) -> io::Result<Vec<OwnedHandle>> {
            const JOB_OBJECT_BASIC_PROCESS_ID_LIST: i32 = 3;
            const ERROR_MORE_DATA: i32 = 234;
            const ERROR_INVALID_PARAMETER: i32 = 87;
            const SYNCHRONIZE: u32 = 0x0010_0000;
            // JOBOBJECT_BASIC_PROCESS_ID_LIST has an eight-byte header followed
            // by a variable array of ULONG_PTRs. Word storage aligns both fields.
            const HEADER_WORDS: usize = size_of::<ProcessListHeader>() / size_of::<usize>();
            let mut buffer = vec![0usize; HEADER_WORDS + 16];
            let count = loop {
                let ok = unsafe {
                    QueryInformationJobObject(
                        self.0.as_raw_handle(),
                        JOB_OBJECT_BASIC_PROCESS_ID_LIST,
                        buffer.as_mut_ptr().cast(),
                        size_of_val(buffer.as_slice()) as u32,
                        std::ptr::null_mut(),
                    )
                };
                if ok == 0 {
                    let error = io::Error::last_os_error();
                    if error.raw_os_error() != Some(ERROR_MORE_DATA) {
                        return Err(error);
                    }
                } else {
                    let header = unsafe { &*buffer.as_ptr().cast::<ProcessListHeader>() };
                    if header.assigned as usize <= buffer.len() - HEADER_WORDS {
                        break header.listed as usize;
                    }
                }
                buffer.resize(buffer.len() * 2, 0);
            };
            let mut members = Vec::with_capacity(count);
            for &pid in &buffer[HEADER_WORDS..][..count] {
                match owned(unsafe { OpenProcess(SYNCHRONIZE, 0, pid as u32) }) {
                    Ok(process) => members.push(process),
                    Err(e) if e.raw_os_error() == Some(ERROR_INVALID_PARAMETER) => (),
                    Err(e) => return Err(e),
                }
            }
            Ok(members)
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
            for member in members? {
                let remaining = deadline.saturating_duration_since(Instant::now());
                match unsafe {
                    WaitForSingleObject(member.as_raw_handle(), remaining.as_millis() as u32)
                } {
                    0 => (),
                    258 => {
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
            if unsafe { WaitForSingleObject(self.0.as_raw_handle(), 200) } != 0 {
                let _ = self.0.kill();
            }
            let _ = self.0.wait();
        }
    }
}
