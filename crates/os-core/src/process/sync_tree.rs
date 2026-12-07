use std::io;
use std::process::{Child, Command};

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
}
