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
        ERROR_INVALID_PARAMETER, ERROR_MORE_DATA, ERROR_NO_MORE_FILES, HANDLE,
        INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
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
        Threading::{
            CREATE_NO_WINDOW, CREATE_SUSPENDED, OpenProcess, OpenThread, PROCESS_SYNCHRONIZE,
            ResumeThread, THREAD_SUSPEND_RESUME, WaitForSingleObject,
        },
    },
};

pub mod windows_async {
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use std::ptr::null_mut;
    use windows_sys::Win32::{
        Foundation::{ERROR_BROKEN_PIPE, ERROR_NO_DATA},
        System::Pipes::PeekNamedPipe,
    };

    /// Returns the number of readable bytes currently available in a named pipe, or `Ok(None)`
    /// when the pipe has been closed/broken.
    ///
    /// # Errors
    ///
    /// Returns an I/O error if `PeekNamedPipe` fails for a reason other than a broken/empty pipe.
    pub fn available_bytes(pipe: &impl AsRawHandle) -> io::Result<Option<usize>> {
        let mut available = 0;
        // SAFETY: `pipe.as_raw_handle()` is a valid handle and `PeekNamedPipe` only writes to
        // `available` without reading from any null buffer pointer.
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
        match error.raw_os_error().map(i32::cast_unsigned) {
            Some(ERROR_BROKEN_PIPE | ERROR_NO_DATA) => Ok(None),
            _ => Err(error),
        }
    }
}

fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        Err(io::Error::last_os_error())
    } else {
        // SAFETY: `handle` was verified non-null and not `INVALID_HANDLE_VALUE`, and is
        // uniquely owned by the caller.
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }
}

#[derive(Debug)]
pub(super) struct Job(OwnedHandle);

impl Job {
    pub(super) fn prepare(command: &mut Command) -> io::Result<Self> {
        // SAFETY: Passing null security attributes and name creates an anonymous Job Object.
        let job = owned(unsafe { CreateJobObjectW(null(), null()) })?;
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `job` is a valid Job Object handle and `limits` matches the expected size.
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
        let pid = child
            .id()
            .ok_or_else(|| io::Error::other("spawned child process has no PID"))?;
        let process = child
            .raw_handle()
            .ok_or_else(|| io::Error::other("spawned child process has no handle"))?;
        // SAFETY: Both the Job Object handle and `process` handle are live and valid.
        if unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), process) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: Captures a snapshot of threads to resume the suspended primary thread.
        let snapshot = owned(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) })?;
        let mut thread = THREADENTRY32 {
            dwSize: size_of::<THREADENTRY32>() as u32,
            ..Default::default()
        };
        // SAFETY: `thread.dwSize` is initialized before calling `Thread32First`.
        let mut found = unsafe { Thread32First(snapshot.as_raw_handle(), &mut thread) };
        while found != 0 {
            if thread.th32OwnerProcessID == pid {
                // SAFETY: Opens the discovered child thread for resume access.
                let handle =
                    owned(unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, thread.th32ThreadID) })?;
                // SAFETY: `handle` was opened with `THREAD_SUSPEND_RESUME`.
                if unsafe { ResumeThread(handle.as_raw_handle()) } == u32::MAX {
                    return Err(io::Error::last_os_error());
                }
                return Ok(());
            }
            // SAFETY: `snapshot` and `thread` remain valid across iteration.
            found = unsafe { Thread32Next(snapshot.as_raw_handle(), &mut thread) };
        }
        Err(io::Error::other("suspended child thread not found"))
    }

    pub(super) fn member_handles(&self) -> io::Result<Vec<(u32, OwnedHandle)>> {
        const HEADER_WORDS: usize =
            offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList) / size_of::<usize>();
        let mut buffer = vec![0usize; HEADER_WORDS + 16];
        let count = loop {
            // SAFETY: `buffer` is suitably aligned (`usize`) and its byte length is passed.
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
                // SAFETY: `QueryInformationJobObject` initialized the header at `buffer.as_ptr()`.
                let header = unsafe { &*buffer.as_ptr().cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>() };
                if header.NumberOfAssignedProcesses as usize <= buffer.len() - HEADER_WORDS {
                    break header.NumberOfProcessIdsInList as usize;
                }
            }
            buffer.resize(buffer.len() * 2, 0);
        };
        let mut members = Vec::with_capacity(count);
        for &raw_pid in &buffer[HEADER_WORDS..][..count] {
            let Ok(pid) = u32::try_from(raw_pid) else {
                continue;
            };
            // SAFETY: Requests only `PROCESS_SYNCHRONIZE` on a member PID from the job list.
            match owned(unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) }) {
                Ok(process) => members.push((pid, process)),
                Err(e) if e.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) => (),
                Err(e) => return Err(e),
            }
        }
        Ok(members)
    }

    fn active_processes(&self) -> io::Result<u32> {
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        // SAFETY: `self.0` is a valid Job Object handle and `info` is stack-allocated.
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
        let mut members = self.member_handles()?;
        let writers_pids = tokio::task::spawn_blocking(move || {
            // SAFETY: Enumerates running processes to find direct children of `launcher`.
            let snapshot = owned(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) })?;
            let mut entry = PROCESSENTRY32W {
                dwSize: size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            // SAFETY: `entry.dwSize` is initialized before calling `Process32FirstW`.
            let mut found = unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) };
            let mut pids = Vec::new();
            while found != 0 {
                if entry.th32ParentProcessID == launcher {
                    pids.push(entry.th32ProcessID);
                }
                // SAFETY: `snapshot` and `entry` remain valid across iteration.
                found = unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) };
            }
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_NO_MORE_FILES as i32) {
                return Err(error);
            }
            Ok::<_, io::Error>(pids)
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
                // SAFETY: `writer` is a valid process handle opened with `PROCESS_SYNCHRONIZE`.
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

    pub(super) fn terminate_immediate(&self) -> io::Result<()> {
        // SAFETY: `self.0` is an owned, valid Job Object handle.
        if unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub(super) fn wait_terminated(
        self,
        members: io::Result<Vec<(u32, OwnedHandle)>>,
        launcher: Option<u32>,
    ) -> io::Result<()> {
        self.wait_terminated_with_timeout(members, launcher, std::time::Duration::from_secs(2))
    }

    pub(super) fn wait_terminated_with_timeout(
        self,
        members: io::Result<Vec<(u32, OwnedHandle)>>,
        launcher: Option<u32>,
        timeout: std::time::Duration,
    ) -> io::Result<()> {
        use std::time::Instant;

        let _taskkill = launcher.and_then(Taskkill::start);
        let deadline = Instant::now() + timeout;
        for (_, member) in members? {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let timeout_ms = u32::try_from(remaining.as_millis()).unwrap_or(u32::MAX);
            // SAFETY: `member` is a valid process handle opened with `PROCESS_SYNCHRONIZE`.
            match unsafe { WaitForSingleObject(member.as_raw_handle(), timeout_ms) } {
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

    pub(super) fn terminate_and_wait(self, launcher: Option<u32>) -> io::Result<()> {
        let members = self.member_handles();
        let terminate_res = self.terminate_immediate();
        let wait_res = self.wait_terminated(members, launcher);
        terminate_res.and(wait_res)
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
        // SAFETY: `self.0` is an owned child process handle.
        if unsafe { WaitForSingleObject(self.0.as_raw_handle(), 200) } != WAIT_OBJECT_0 {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}
