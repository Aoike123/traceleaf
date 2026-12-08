use std::io;

#[cfg(windows)]
use super::windows_job::Job;

/// Asynchronous process-tree wrapper for `tokio::process::Command`.
/// Guarantees non-blocking reaping when cancelled or dropped.
#[derive(Debug)]
pub struct AsyncProcessTree {
    child: tokio::process::Child,
    #[cfg(unix)]
    pgid: Option<libc::pid_t>,
    #[cfg(windows)]
    job: Option<Job>,
}

impl AsyncProcessTree {
    /// Spawns `command` inside an isolated process group (Unix) or Job Object (Windows).
    ///
    /// # Errors
    ///
    /// Returns an I/O error if job/process-group setup, spawning, or resuming fails.
    pub async fn spawn(command: &mut tokio::process::Command) -> io::Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.as_std_mut().process_group(0);
        }
        #[cfg(windows)]
        let job = Job::prepare(command)?;
        let child = command.kill_on_drop(true).spawn()?;
        let mut tree = Self {
            #[cfg(unix)]
            pgid: child.id().map(|id| id as libc::pid_t),
            child,
            #[cfg(windows)]
            job: Some(job),
        };
        #[cfg(windows)]
        if let Some(job) = tree.job.as_ref()
            && let Err(error) = job.attach_and_resume(&tree.child)
        {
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

    /// Terminates the process tree synchronously on the job/process group before
    /// awaiting child exit on a blocking thread so cancelled waits never leak descendants.
    ///
    /// # Errors
    ///
    /// Returns an I/O error if terminating the process tree or waiting for the child fails.
    pub async fn kill_and_wait(&mut self) -> io::Result<std::process::ExitStatus> {
        #[cfg(windows)]
        if let Some(job) = self.job.take() {
            let launcher_pid = self.child.id();
            let members = job.member_handles();
            let terminate_res = job.terminate_immediate();
            let _ = self.child.start_kill();
            let wait_res =
                tokio::task::spawn_blocking(move || job.wait_terminated(members, launcher_pid))
                    .await
                    .map_err(io::Error::other)?;
            terminate_res?;
            wait_res?;
            return self.child.wait().await;
        }
        #[cfg(unix)]
        let pgid_kill_res = if let Some(pgid) = self.pgid.take() {
            // SAFETY: Kills only the child process group created in `spawn`.
            if unsafe { libc::kill(-pgid, libc::SIGKILL) } == -1 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() != Some(libc::ESRCH) {
                    Err(err)
                } else {
                    Ok(())
                }
            } else {
                Ok(())
            }
        } else {
            Ok(())
        };
        if self.child.id().is_some() {
            let _ = self.child.start_kill();
        }
        let status = self.child.wait().await?;
        #[cfg(unix)]
        pgid_kill_res?;
        Ok(status)
    }

    /// Terminates the process tree and waits up to `timeout` for child exit.
    ///
    /// Returns `Ok(None)` if `timeout` elapses before the child finishes exiting.
    ///
    /// # Errors
    ///
    /// Returns an I/O error if issuing termination fails.
    pub async fn kill_and_wait_with_timeout(
        &mut self,
        timeout: std::time::Duration,
    ) -> io::Result<Option<std::process::ExitStatus>> {
        let deadline = tokio::time::Instant::now() + timeout;
        #[cfg(windows)]
        if let Some(job) = self.job.take() {
            let launcher_pid = self.child.id();
            let members = job.member_handles();
            let terminate_res = job.terminate_immediate();
            let _ = self.child.start_kill();
            let wait_budget = deadline.saturating_duration_since(tokio::time::Instant::now());
            let mut wait_handle = tokio::task::spawn_blocking(move || {
                job.wait_terminated_with_timeout(members, launcher_pid, wait_budget)
            });
            match tokio::time::timeout(wait_budget, &mut wait_handle).await {
                Ok(join_res) => {
                    let wait_res = join_res.map_err(io::Error::other)?;
                    terminate_res?;
                    wait_res?;
                }
                Err(_) => {
                    terminate_res?;
                    return Ok(None);
                }
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            return match tokio::time::timeout(remaining, self.child.wait()).await {
                Ok(res) => res.map(Some),
                Err(_) => Ok(None),
            };
        }
        #[cfg(unix)]
        let pgid_kill_res = if let Some(pgid) = self.pgid.take() {
            // SAFETY: Kills only the child process group created in `spawn`.
            if unsafe { libc::kill(-pgid, libc::SIGKILL) } == -1 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() != Some(libc::ESRCH) {
                    Err(err)
                } else {
                    Ok(())
                }
            } else {
                Ok(())
            }
        } else {
            Ok(())
        };
        if self.child.id().is_some() {
            let _ = self.child.start_kill();
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let status = match tokio::time::timeout(remaining, self.child.wait()).await {
            Ok(res) => Some(res?),
            Err(_) => None,
        };
        #[cfg(unix)]
        pgid_kill_res?;
        Ok(status)
    }

    /// Initiates tree termination without blocking the calling thread.
    ///
    /// Safe to invoke inside `Drop` and during Tokio runtime shutdown without panicking.
    pub fn start_kill_nonblocking(&mut self) {
        #[cfg(windows)]
        if let Some(job) = self.job.take() {
            let launcher_pid = self.child.id();
            // Issue synchronous non-blocking job termination first so even if the Tokio
            // runtime is shutting down and drops the blocking task, no descendants survive.
            let _ = job.terminate_immediate();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                drop(handle.spawn_blocking(move || {
                    let _ = job.terminate_and_wait(launcher_pid);
                }));
            }
        }
        #[cfg(unix)]
        if let Some(pgid) = self.pgid.take() {
            // SAFETY: Kills only the child process group created in `spawn`.
            unsafe {
                let _ = libc::kill(-pgid, libc::SIGKILL);
            }
        }
        if self.child.id().is_some() {
            let _ = self.child.start_kill();
        }
    }

    /// Terminates descendants synchronously and waits on a blocking thread during cleanup.
    ///
    /// # Errors
    ///
    /// Returns an I/O error if job termination or process-group termination fails.
    pub async fn finish_tree(&mut self) -> io::Result<()> {
        #[cfg(windows)]
        if let Some(job) = self.job.take() {
            let launcher_pid = self.child.id();
            let members = job.member_handles();
            let terminate_res = job.terminate_immediate();
            let wait_res =
                tokio::task::spawn_blocking(move || job.wait_terminated(members, launcher_pid))
                    .await
                    .map_err(io::Error::other)?;
            terminate_res?;
            return wait_res;
        }
        #[cfg(unix)]
        if let Some(pgid) = self.pgid.take()
            // SAFETY: Kills only the child process group created in `spawn`.
            && unsafe { libc::kill(-pgid, libc::SIGKILL) } == -1
        {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(error);
            }
        }
        Ok(())
    }

    /// Waits for direct child processes spawned by `launcher_pid` to finish writing.
    ///
    /// # Errors
    ///
    /// Returns an I/O error if inspecting Job Object members or process status fails.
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
