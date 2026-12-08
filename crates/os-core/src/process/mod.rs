//! Cross-platform process-tree supervision and bounded stream readers.
//!
//! Ensures descendant processes (shells, CLI helpers, Remotion/Chromium children)
//! are bound to a Windows Job Object or Unix process group and terminated cleanly
//! without blocking Tokio worker threads.

mod async_tree;
mod streams;
mod sync_tree;
#[cfg(windows)]
mod windows_job;

pub use async_tree::AsyncProcessTree;
pub use streams::{DEFAULT_MAX_LINE_BYTES, read_bounded_line, read_bounded_to_end};
pub use sync_tree::ProcessTree;
#[cfg(windows)]
pub use windows_job::windows_async;

/// Bounded output captured from [`run_command_in_job`].
#[derive(Clone, Debug)]
pub struct BoundedCommandOutput {
    /// Exit status of the root process.
    pub status: std::process::ExitStatus,
    /// Captured stdout bytes (capped at `max_output_bytes`).
    pub stdout: Vec<u8>,
    /// Captured stderr bytes (capped at `max_output_bytes`).
    pub stderr: Vec<u8>,
    /// Whether stdout exceeded `max_output_bytes` and was truncated.
    pub stdout_truncated: bool,
    /// Whether stderr exceeded `max_output_bytes` and was truncated.
    pub stderr_truncated: bool,
}

/// Runs `command` inside a Job Object (Windows) or isolated process group (Unix)
/// with bounded stdout/stderr capture and an enforced wall-clock timeout.
///
/// # Errors
///
/// Returns an I/O error if spawning fails, stream reading fails, or `timeout`
/// elapses (in which case the entire process tree is terminated before returning).
pub async fn run_command_in_job(
    command: &mut tokio::process::Command,
    timeout: std::time::Duration,
    max_output_bytes: usize,
) -> std::io::Result<BoundedCommandOutput> {
    use std::process::Stdio;

    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut tree = AsyncProcessTree::spawn(command).await?;
    let stdout = tree.child_mut().stdout.take();
    let stderr = tree.child_mut().stderr.take();

    let stdout_fut = async {
        match stdout {
            Some(mut out) => read_bounded_to_end(&mut out, max_output_bytes).await,
            None => Ok((Vec::new(), false)),
        }
    };
    let stderr_fut = async {
        match stderr {
            Some(mut err) => read_bounded_to_end(&mut err, max_output_bytes).await,
            None => Ok((Vec::new(), false)),
        }
    };

    let result = tokio::time::timeout(timeout, async {
        tokio::try_join!(stdout_fut, stderr_fut, tree.child_mut().wait())
    })
    .await;

    match result {
        Ok(Ok(((stdout, stdout_truncated), (stderr, stderr_truncated), status))) => {
            tree.finish_tree().await?;
            Ok(BoundedCommandOutput {
                status,
                stdout,
                stderr,
                stdout_truncated,
                stderr_truncated,
            })
        }
        Ok(Err(err)) => {
            let _ = tree
                .kill_and_wait_with_timeout(std::time::Duration::from_secs(2))
                .await;
            Err(err)
        }
        Err(_) => {
            let _ = tree
                .kill_and_wait_with_timeout(std::time::Duration::from_secs(2))
                .await;
            Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "command execution timed out",
            ))
        }
    }
}
