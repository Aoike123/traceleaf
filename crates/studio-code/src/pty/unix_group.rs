use std::io;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};

#[derive(Debug)]
pub(super) struct ProcessTree(libc::pid_t);

impl ProcessTree {
    pub(super) fn spawn(cmd: &mut Command) -> io::Result<(Child, Self)> {
        let child = cmd.process_group(0).spawn()?;
        let group = Self(child.id() as libc::pid_t);
        Ok((child, group))
    }

    fn signal(&self, signal: libc::c_int) -> io::Result<bool> {
        // SAFETY: the negative ID addresses only the process group created above.
        if unsafe { libc::kill(-self.0, signal) } == 0 {
            return Ok(true);
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ESRCH) {
            Ok(false)
        } else {
            Err(err)
        }
    }

    pub(super) fn terminate(&self) -> io::Result<()> {
        self.signal(libc::SIGKILL).map(|_| ())
    }
    pub(super) fn is_empty(&self) -> io::Result<bool> {
        self.signal(0).map(|exists| !exists)
    }
}
