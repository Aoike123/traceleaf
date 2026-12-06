//! OS process groups and Windows job objects bound descendant lifetime to the session.

use std::process::{Child, Command};
#[cfg(windows)]
use std::{path::PathBuf, process::Stdio};

#[cfg(unix)]
#[derive(Debug)]
pub(super) struct ProcessTree;
#[cfg(unix)]
pub(super) fn spawn_tree(cmd: &mut Command) -> std::io::Result<(Child, ProcessTree)> {
    Ok((cmd.spawn()?, ProcessTree))
}
#[cfg(unix)]
impl ProcessTree {
    pub(super) fn terminate(&self, child: &mut Child) {
        // build_command created a dedicated process group with the child's PID.
        unsafe {
            libc::kill(-(child.id() as i32), libc::SIGKILL);
        }
    }
}

#[cfg(windows)]
#[derive(Debug)]
pub(super) struct ProcessTree(std::os::windows::io::OwnedHandle);
#[cfg(windows)]
pub(super) fn spawn_tree(cmd: &mut Command) -> std::io::Result<(Child, ProcessTree)> {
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
    pub(super) fn terminate(&self, child: &mut Child) {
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
