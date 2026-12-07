//! Cross-platform process-tree supervision and bounded stream readers.
//!
//! Ensures descendant processes (shells, CLI helpers, Remotion/Chromium children)
//! are bound to a Windows Job Object or Unix process group and terminated cleanly
//! without blocking Tokio worker threads.

use std::io;
use std::process::{Child, Command};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt};

/// Default byte limit for a single NDJSON/CLI/SSE line (4 MiB).
pub const DEFAULT_MAX_LINE_BYTES: usize = 4 * 1024 * 1024;

/// Reads a single `\n`-terminated line up to `max_bytes`, returning `Ok(None)` at EOF.
/// Fails with `InvalidData` if the line exceeds `max_bytes` so unbounded output
/// without newlines cannot exhaust memory.
pub async fn read_bounded_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> io::Result<Option<String>> {
    let mut buf = Vec::new();
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            let s = String::from_utf8(buf)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            return Ok(Some(s));
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if buf.len() + take > max_bytes {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("line exceeded maximum length of {max_bytes} bytes"),
                ));
            }
            buf.extend_from_slice(&available[..take]);
            reader.consume(take);
            if buf.ends_with(b"\n") {
                buf.pop();
                if buf.ends_with(b"\r") {
                    buf.pop();
                }
            }
            let s = String::from_utf8(buf)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            return Ok(Some(s));
        }
        if buf.len() + available.len() > max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("line exceeded maximum length of {max_bytes} bytes"),
            ));
        }
        let len = available.len();
        buf.extend_from_slice(available);
        reader.consume(len);
    }
}

/// Drains an async reader up to `max_bytes`, returning `(bytes, truncated)`.
pub async fn read_bounded_to_end<R: AsyncRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> io::Result<(Vec<u8>, bool)> {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    let mut truncated = false;
    loop {
        let n = reader.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        let remaining = max_bytes.saturating_sub(out.len());
        if remaining > 0 {
            let take = remaining.min(n);
            out.extend_from_slice(&buf[..take]);
            if take < n {
                truncated = true;
            }
        } else {
            truncated = true;
        }
    }
    Ok((out, truncated))
}

/// Process-tree guard for synchronous `std::process::Command` spawns (e.g. PTY/shell).
#[cfg(unix)]
#[derive(Debug)]
pub struct ProcessTree {
    pgid: libc::pid_t,
}

#[cfg(unix)]
impl ProcessTree {
    /// Configures the child to enter its own process group and spawns it.
    pub fn spawn(cmd: &mut Command) -> io::Result<(Child, Self)> {
        use std::os::unix::process::CommandExt;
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
    pub fn spawn(cmd: &mut Command) -> io::Result<(Child, Self)> {
        use std::os::windows::{
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
            process::CommandExt,
        };
        use windows_sys::Win32::{
            Foundation::INVALID_HANDLE_VALUE,
            System::{Diagnostics::ToolHelp::*, JobObjects::*, Threading::*},
        };

        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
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
            return Err(io::Error::last_os_error());
        }
        let mut child = cmd
            .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED)
            .spawn()?;
        let resume = || -> io::Result<()> {
            if unsafe { AssignProcessToJobObject(handle, child.as_raw_handle()) } == 0 {
                return Err(io::Error::last_os_error());
            }
            let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
            if snapshot == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
            let mut entry = THREADENTRY32 {
                dwSize: size_of::<THREADENTRY32>() as u32,
                ..Default::default()
            };
            let mut found = unsafe { Thread32First(snapshot.as_raw_handle(), &mut entry) };
            while found != 0 {
                if entry.th32OwnerProcessID == child.id() {
                    let thread =
                        unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
                    if thread.is_null() {
                        return Err(io::Error::last_os_error());
                    }
                    let thread = unsafe { OwnedHandle::from_raw_handle(thread) };
                    if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
                        return Err(io::Error::last_os_error());
                    }
                    return Ok(());
                }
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
        if let Some(child) = child
            && let Some(root) = std::env::var_os("SystemRoot")
            && let Ok(pid_guard) = child.as_handle().try_clone_to_owned()
        {
            let taskkill = PathBuf::from(root).join("System32/taskkill.exe");
            if let Ok(mut killer) = Command::new(taskkill)
                .args(["/PID", &child.id().to_string(), "/T", "/F"])
                .creation_flags(0x0800_0000)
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
        unsafe {
            windows_sys::Win32::System::JobObjects::TerminateJobObject(self.0.as_raw_handle(), 1);
        }
    }
}

/// Asynchronous process-tree wrapper for `tokio::process::Command`.
/// Guarantees non-blocking reaping when cancelled or dropped.
pub struct AsyncProcessTree {
    child: tokio::process::Child,
    #[cfg(unix)]
    pgid: Option<libc::pid_t>,
    #[cfg(windows)]
    job: Option<windows_async::Job>,
}

impl AsyncProcessTree {
    pub async fn spawn(command: &mut tokio::process::Command) -> io::Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.as_std_mut().process_group(0);
        }
        #[cfg(windows)]
        let job = windows_async::Job::prepare(command)?;
        let child = command.kill_on_drop(true).spawn()?;
        let mut tree = Self {
            #[cfg(unix)]
            pgid: child.id().map(|id| id as libc::pid_t),
            child,
            #[cfg(windows)]
            job: Some(job),
        };
        #[cfg(windows)]
        if let Err(error) = tree.job.as_ref().unwrap().attach_and_resume(&tree.child) {
            let _ = tree.kill_and_wait().await;
            return Err(error);
        }
        Ok(tree)
    }

    pub fn child(&self) -> &tokio::process::Child {
        &self.child
    }

    pub fn child_mut(&mut self) -> &mut tokio::process::Child {
        &mut self.child
    }

    /// Terminates the process tree asynchronously on a blocking thread when needed,
    /// ensuring Tokio worker threads are never blocked by `WaitForSingleObject`.
    pub async fn kill_and_wait(&mut self) -> io::Result<std::process::ExitStatus> {
        #[cfg(windows)]
        if let Some(job) = self.job.take() {
            let launcher_pid = self.child.id();
            let _ = self.child.start_kill();
            tokio::task::spawn_blocking(move || job.terminate_and_wait(launcher_pid))
                .await
                .map_err(io::Error::other)??;
            return self.child.wait().await;
        }
        #[cfg(unix)]
        if let Some(pgid) = self.pgid.take() {
            unsafe {
                let _ = libc::kill(-pgid, libc::SIGKILL);
            }
        }
        if self.child.id().is_some() {
            let _ = self.child.start_kill();
        }
        self.child.wait().await
    }

    /// Initiates tree termination without blocking the calling thread.
    pub fn start_kill_nonblocking(&mut self) {
        #[cfg(windows)]
        if let Some(job) = self.job.take() {
            let launcher_pid = self.child.id();
            if tokio::runtime::Handle::try_current().is_ok() {
                tokio::task::spawn_blocking(move || {
                    let _ = job.terminate_and_wait(launcher_pid);
                });
            } else {
                let _ = job.terminate_immediate();
            }
        }
        #[cfg(unix)]
        if let Some(pgid) = self.pgid.take() {
            unsafe {
                let _ = libc::kill(-pgid, libc::SIGKILL);
            }
        }
        if self.child.id().is_some() {
            let _ = self.child.start_kill();
        }
    }

    /// Terminates descendants synchronously on a blocking thread during explicit cleanup.
    pub async fn finish_tree(&mut self) -> io::Result<()> {
        #[cfg(windows)]
        if let Some(job) = self.job.take() {
            let launcher_pid = self.child.id();
            return tokio::task::spawn_blocking(move || job.terminate_and_wait(launcher_pid))
                .await
                .map_err(io::Error::other)?;
        }
        #[cfg(unix)]
        if let Some(pgid) = self.pgid.take()
            && unsafe { libc::kill(-pgid, libc::SIGKILL) } == -1
        {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(error);
            }
        }
        Ok(())
    }

    #[cfg(windows)]
    pub async fn wait_for_writers(&self, launcher_pid: u32) -> io::Result<()> {
        if let Some(job) = &self.job {
            job.wait_for_writers(launcher_pid).await
        } else {
            Ok(())
        }
    }
}

impl Drop for AsyncProcessTree {
    fn drop(&mut self) {
        self.start_kill_nonblocking();
    }
}

#[cfg(windows)]
pub mod windows_async {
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

    pub fn available_bytes(pipe: &impl AsRawHandle) -> io::Result<Option<usize>> {
        let mut available = 0;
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
            Err(io::Error::other("suspended child thread not found"))
        }

        fn member_handles(&self) -> io::Result<Vec<(u32, OwnedHandle)>> {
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
            let (mut members, writers_pids) = tokio::task::spawn_blocking({
                let handle = self.0.as_raw_handle() as isize;
                let members = self.member_handles()?;
                move || {
                    let _ = handle;
                    let snapshot =
                        owned(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) })?;
                    let mut entry = PROCESSENTRY32W {
                        dwSize: size_of::<PROCESSENTRY32W>() as u32,
                        ..Default::default()
                    };
                    let mut found =
                        unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) };
                    let mut pids = Vec::new();
                    while found != 0 {
                        if entry.th32ParentProcessID == launcher {
                            pids.push(entry.th32ProcessID);
                        }
                        found = unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) };
                    }
                    let error = io::Error::last_os_error();
                    if error.raw_os_error() != Some(ERROR_NO_MORE_FILES as i32) {
                        return Err(error);
                    }
                    Ok::<_, io::Error>((members, pids))
                }
            })
            .await
            .map_err(io::Error::other)??;

            let mut writers = Vec::new();
            for pid in writers_pids {
                if let Some(i) = members.iter().position(|(id, _)| *id == pid) {
                    writers.push(members.swap_remove(i).1);
                }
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

        pub(super) fn terminate_immediate(self) -> io::Result<()> {
            if unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        pub(super) fn terminate_and_wait(self, launcher: Option<u32>) -> io::Result<()> {
            use std::time::{Duration, Instant};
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
                            "waiting for process tree to exit",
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
            if unsafe { WaitForSingleObject(self.0.as_raw_handle(), 200) } != WAIT_OBJECT_0 {
                let _ = self.0.kill();
            }
            let _ = self.0.wait();
        }
    }
}
