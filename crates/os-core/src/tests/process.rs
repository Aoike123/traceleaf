use super::*;

fn sleep_std_command() -> std::process::Command {
    #[cfg(windows)]
    {
        let mut cmd = std::process::Command::new("cmd");
        cmd.args(["/C", "ping -n 30 127.0.0.1 >nul"]);
        cmd
    }
    #[cfg(not(windows))]
    {
        let mut cmd = std::process::Command::new("sh");
        cmd.args(["-c", "sleep 30"]);
        cmd
    }
}

fn sleep_tokio_command() -> tokio::process::Command {
    #[cfg(windows)]
    {
        let mut cmd = tokio::process::Command::new("cmd");
        cmd.args(["/C", "ping -n 30 127.0.0.1 >nul"]);
        cmd
    }
    #[cfg(not(windows))]
    {
        let mut cmd = tokio::process::Command::new("sh");
        cmd.args(["-c", "sleep 30"]);
        cmd
    }
}

#[test]
fn sync_process_tree_terminates_spawned_process() {
    use crate::process::ProcessTree;

    let mut cmd = sleep_std_command();
    let (mut child, tree) = ProcessTree::spawn(&mut cmd).unwrap();
    tree.terminate(Some(&mut child));
    let status = child.wait().unwrap();
    assert!(!status.success());
}

#[tokio::test]
async fn async_process_tree_kills_and_waits_cleanly() {
    use crate::process::AsyncProcessTree;

    let mut cmd = sleep_tokio_command();
    let mut tree = AsyncProcessTree::spawn(&mut cmd).await.unwrap();
    let status = tokio::time::timeout(std::time::Duration::from_secs(5), tree.kill_and_wait())
        .await
        .expect("kill_and_wait should complete promptly")
        .unwrap();
    assert!(!status.success());
}

#[test]
fn async_process_tree_drop_during_runtime_shutdown_does_not_panic() {
    use crate::process::AsyncProcessTree;

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut tree = rt.block_on(async {
        let mut cmd = sleep_tokio_command();
        AsyncProcessTree::spawn(&mut cmd).await.unwrap()
    });
    // Shut down the runtime while `tree` is still alive, then invoke nonblocking kill
    // and drop outside any active Tokio runtime.
    drop(rt);
    tree.start_kill_nonblocking();
    drop(tree);

    // Also verify dropping inside an active runtime right as the runtime shuts down.
    let rt2 = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    rt2.block_on(async {
        let mut cmd = sleep_tokio_command();
        let _tree = AsyncProcessTree::spawn(&mut cmd).await.unwrap();
    });
    rt2.shutdown_timeout(std::time::Duration::from_secs(2));
}

#[test]
fn kill_and_wait_terminates_descendants_even_if_wait_future_is_cancelled_under_load() {
    use crate::process::AsyncProcessTree;
    use std::time::Duration;

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .unwrap();

    let release = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let blocker_started = std::sync::Arc::new(std::sync::Barrier::new(2));

    let (mut tree, child_pid) = rt.block_on(async {
        let mut cmd = sleep_tokio_command();
        let mut tree = AsyncProcessTree::spawn(&mut cmd).await.unwrap();
        let pid = tree.child().id().expect("spawned child should have pid");

        // Saturate the runtime's sole blocking thread so `spawn_blocking` inside `kill_and_wait`
        // cannot execute until `release` is set.
        let r = release.clone();
        let started = blocker_started.clone();
        tokio::task::spawn_blocking(move || {
            started.wait();
            while !r.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        blocker_started.wait();

        // Poll `kill_and_wait` once inside a zero-timeout future so the wait future is immediately cancelled.
        let _ = tokio::time::timeout(Duration::ZERO, tree.kill_and_wait()).await;

        // Even before unblocking the blocking thread pool, TerminateJobObject / SIGKILL has already fired
        // synchronously, so the spawned child process must already be exiting / dead.
        let exit_status = tokio::time::timeout(Duration::from_secs(3), tree.child_mut().wait())
            .await
            .unwrap_or_else(|_| panic!("child pid {pid} survived cancelled kill_and_wait"))
            .unwrap();
        assert!(!exit_status.success());

        release.store(true, Ordering::Relaxed);
        (tree, pid)
    });
    let _ = child_pid;
    let _ = rt.block_on(tree.child_mut().wait());
    rt.shutdown_timeout(Duration::from_secs(2));
}

#[tokio::test]
async fn run_command_in_job_captures_bounded_output_and_enforces_timeout() {
    use crate::process::run_command_in_job;
    use std::time::Duration;

    #[cfg(windows)]
    let mut ok_cmd = {
        let mut c = tokio::process::Command::new("cmd");
        c.args(["/C", "echo hello-job"]);
        c
    };
    #[cfg(not(windows))]
    let mut ok_cmd = {
        let mut c = tokio::process::Command::new("sh");
        c.args(["-c", "echo hello-job"]);
        c
    };

    let output = run_command_in_job(&mut ok_cmd, Duration::from_secs(5), 4096)
        .await
        .unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("hello-job"));
    assert!(!output.stdout_truncated);

    let mut slow_cmd = sleep_tokio_command();
    let err = run_command_in_job(&mut slow_cmd, Duration::from_millis(80), 4096)
        .await
        .expect_err("slow command must time out");
    assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
}
