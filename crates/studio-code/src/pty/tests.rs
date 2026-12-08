use super::*;

fn temp_cwd(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "meridian-pty-{tag}-{}-{}",
        std::process::id(),
        crate::worktree::now_ms()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn rejects_empty_and_nul_program() {
    let cwd = temp_cwd("bad");
    let mut spec = PtySpawnSpec::new("", &cwd);
    assert!(CommandPtyRunner::new().run(&spec).is_err());

    spec.program = "a\0b".to_string();
    assert!(CommandPtyRunner::new().run(&spec).is_err());
    let _ = std::fs::remove_dir_all(&cwd);
}

#[test]
fn backend_reports_its_identity() {
    let runner = CommandPtyRunner::new();
    assert_eq!(runner.id(), "command-pipes");
    assert!(!runner.allocates_pty());
    assert_eq!(runner.live_sessions(), 0);
}

#[test]
fn missing_binary_is_a_process_error() {
    let cwd = temp_cwd("missing");
    let spec = PtySpawnSpec::new("meridian-definitely-not-a-real-binary", &cwd);
    let err = CommandPtyRunner::new().run(&spec).unwrap_err();
    assert_eq!(err.kind(), "process_failed");
    let _ = std::fs::remove_dir_all(&cwd);
}

#[test]
fn kill_unknown_session_is_not_found() {
    let err = CommandPtyRunner::new()
        .kill("pty-does-not-exist")
        .unwrap_err();
    assert_eq!(err.kind(), "not_found");
}

#[test]
fn ensure_cwd_validates() {
    let cwd = temp_cwd("cwd");
    assert!(ensure_cwd(&cwd).is_ok());
    assert_eq!(
        ensure_cwd(&cwd.join("nope")).unwrap_err().kind(),
        "not_found"
    );
    let file = cwd.join("f.txt");
    std::fs::write(&file, b"x").unwrap();
    assert_eq!(ensure_cwd(&file).unwrap_err().kind(), "invalid_argument");
    let _ = std::fs::remove_dir_all(&cwd);
}

#[test]
fn drain_events_times_out_on_empty_channel() {
    let (_tx, rx) = mpsc::channel::<PtyEvent>();
    let (_out, _err, code, timed_out) = drain_events(&rx, Duration::from_millis(20));
    assert!(timed_out);
    assert_eq!(code, None);
}

#[test]
fn drain_events_collects_until_exit() {
    let (tx, rx) = mpsc::channel();
    tx.send(PtyEvent::Stdout("hello ".into())).unwrap();
    tx.send(PtyEvent::Stderr("warn".into())).unwrap();
    tx.send(PtyEvent::Exit(Some(0))).unwrap();
    let (out, err, code, timed_out) = drain_events(&rx, Duration::from_secs(2));
    assert_eq!(out, "hello ");
    assert_eq!(err, "warn");
    assert_eq!(code, Some(0));
    assert!(!timed_out);
}

#[test]
fn default_shell_has_command_flag() {
    let (program, args) = default_shell();
    assert!(!program.is_empty());
    assert_eq!(args.len(), 1);
}

#[test]
fn output_json_shape() {
    let out = PtyOutput {
        ok: true,
        code: Some(0),
        stdout: "x".into(),
        stderr: String::new(),
        timed_out: false,
        truncated: false,
        duration_ms: 3,
        pty_allocated: false,
    };
    let v = out.to_json();
    assert_eq!(v["ok"], true);
    assert_eq!(v["code"], 0);
    assert_eq!(v["duration_ms"], 3);
    assert_eq!(v["pty_allocated"], false);
}

#[test]
fn descendant_holding_pipes_is_terminated_at_the_original_deadline() {
    const NAME: &str =
        "pty::tests::descendant_holding_pipes_is_terminated_at_the_original_deadline";
    const STAGE: &str = "MERIDIAN_PIPE_TEST_STAGE";
    let exe = std::env::current_exe().unwrap();
    match std::env::var(STAGE).as_deref() {
        Ok("parent") => {
            // The leader intentionally exits immediately without waiting so its child
            // becomes an orphan holding inherited pipes across deadline reaping.
            let mut child = std::process::Command::new(&exe)
                .args(["--exact", NAME, "--nocapture"])
                .env(STAGE, "descendant")
                .spawn()
                .unwrap();
            std::thread::spawn(move || child.wait());
            return;
        }
        Ok("descendant") => {
            std::fs::write("ready", b"ready").unwrap();
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(6) && !Path::new("continue").exists() {
                std::thread::sleep(Duration::from_millis(10));
            }
            std::fs::write("survived", b"alive").unwrap();
            return;
        }
        _ => {}
    }
    let cwd = temp_cwd("tree");
    let mut spec = PtySpawnSpec::new(exe.to_str().unwrap(), &cwd)
        .with_args(["--exact", NAME, "--nocapture"])
        .with_timeout(Duration::from_millis(1500));
    spec.env.push((STAGE.into(), "parent".into()));
    let out = CommandPtyRunner::new().run(&spec).unwrap();
    assert!(
        cwd.join("ready").is_file(),
        "descendant did not start: {out:?}"
    );
    assert!(out.timed_out && !out.ok);
    assert!(
        out.duration_ms < 3500,
        "pipe drain exceeded deadline: {out:?}"
    );
    std::fs::write(cwd.join("continue"), b"resume").unwrap();
    std::thread::sleep(Duration::from_millis(250));
    assert!(
        !cwd.join("survived").exists(),
        "descendant survived timeout"
    );
    std::fs::remove_dir_all(cwd).unwrap();
}

#[test]
fn truncation_cap_is_enforced() {
    let mut capture = Capture::default();
    capture.append(b"abcdef", 3);
    let (text, truncated) = capture.take();
    assert_eq!(text, "abc");
    assert!(truncated);
}

#[test]
fn spawn_and_kill_joins_threads_and_clears_live_sessions() {
    let cwd = temp_cwd("spawn-kill");
    let (program, flags) = default_shell();
    #[cfg(windows)]
    let script = "ping -n 30 127.0.0.1 >nul";
    #[cfg(not(windows))]
    let script = "sleep 30";

    let mut args = flags;
    args.push(script.to_string());
    let spec = PtySpawnSpec::new(program, &cwd)
        .with_args(args)
        .with_timeout(Duration::from_secs(30));

    let runner = CommandPtyRunner::new();
    let (session, rx) = runner.spawn(&spec).unwrap();
    assert_eq!(runner.live_sessions(), 1);

    runner.kill(&session.id).unwrap();
    assert_eq!(runner.live_sessions(), 0);
    assert_eq!(runner.kill(&session.id).unwrap_err().kind(), "not_found");

    let (_out, _err, _code, timed_out) = drain_events(&rx, Duration::from_secs(2));
    assert!(!timed_out);
    let _ = std::fs::remove_dir_all(&cwd);
}

#[test]
fn runner_drop_terminates_live_session_with_stdin_and_closes_stream() {
    let cwd = temp_cwd("drop-join");
    let (program, flags) = default_shell();
    #[cfg(windows)]
    let script = "ping -n 30 127.0.0.1 >nul";
    #[cfg(not(windows))]
    let script = "sleep 30";

    let mut args = flags;
    args.push(script.to_string());
    let spec = PtySpawnSpec::new(program, &cwd)
        .with_args(args)
        .with_stdin("hello stdin\n")
        .with_timeout(Duration::from_secs(30));

    let rx = {
        let runner = CommandPtyRunner::new();
        let (_session, rx) = runner.spawn(&spec).unwrap();
        assert_eq!(runner.live_sessions(), 1);
        rx
        // Dropping `runner` terminates the live process and joins waiter/reader/stdin threads.
    };

    let (_out, _err, _code, timed_out) = drain_events(&rx, Duration::from_secs(2));
    assert!(!timed_out);
    let _ = std::fs::remove_dir_all(&cwd);
}

#[test]
fn poisoned_cancellation_lock_returns_error_on_check_and_does_not_panic_on_cancel() {
    let cancel = Arc::new(PtyCancellation::default());
    let cloned = cancel.clone();
    let handle = std::thread::spawn(move || {
        let _guard = cloned.state.lock().unwrap();
        panic!("intentional poison");
    });
    assert!(handle.join().is_err());

    let err = cancel.check().unwrap_err();
    assert_eq!(err.kind(), "process_failed");
    cancel.cancel();
    assert_eq!(cancel.check().unwrap_err().kind(), "process_failed");
}

#[test]
fn cancelled_token_rejects_run_cancellable_before_spawning() {
    let cwd = temp_cwd("pre-cancel");
    let cancel = PtyCancellation::default();
    cancel.cancel();
    let spec = PtySpawnSpec::new("meridian-unused", &cwd);
    let err = CommandPtyRunner::new()
        .run_cancellable(&spec, &cancel)
        .unwrap_err();
    assert_eq!(err.kind(), "process_failed");
    let _ = std::fs::remove_dir_all(&cwd);
}

#[test]
fn capabilities_report_accurately_and_shutdown_closes_runner() {
    let cwd = temp_cwd("caps-closed");
    let runner = CommandPtyRunner::new();
    let caps = runner.capabilities();
    assert_eq!(caps.backend_id, "command-pipes");
    assert!(!caps.pty_allocated);
    assert!(!caps.interactive_pty);
    assert!(caps.process_tree_termination);
    assert_eq!(caps.pty_allocated, runner.allocates_pty());

    runner.shutdown();
    let spec = PtySpawnSpec::new("echo", &cwd);
    assert_eq!(runner.spawn(&spec).unwrap_err().kind(), "process_failed");
    assert_eq!(
        runner
            .run_cancellable(&spec, &PtyCancellation::default())
            .unwrap_err()
            .kind(),
        "process_failed"
    );
    let _ = std::fs::remove_dir_all(&cwd);
}

#[test]
fn shutdown_with_timeout_retains_unreaped_session_until_retry_succeeds() {
    let cwd = temp_cwd("retry-shutdown");
    let (program, flags) = default_shell();
    #[cfg(windows)]
    let script = "ping -n 30 127.0.0.1 >nul";
    #[cfg(not(windows))]
    let script = "sleep 30";

    let mut args = flags;
    args.push(script.to_string());
    let spec = PtySpawnSpec::new(program, &cwd)
        .with_args(args)
        .with_timeout(Duration::from_secs(30));

    let runner = CommandPtyRunner::new();
    let (_session, rx) = runner.spawn(&spec).unwrap();
    assert_eq!(runner.live_sessions(), 1);

    // 1st shutdown with zero budget times out and MUST retain the un-reaped session entry & waiter.
    let first_err = runner.shutdown_with_timeout(Duration::ZERO).unwrap_err();
    assert_eq!(first_err.kind(), "process_failed");
    assert!(first_err.to_string().contains("timed out"));
    assert_eq!(
        runner.live_sessions(),
        1,
        "un-reaped session must remain tracked for subsequent shutdown retries"
    );

    // 2nd shutdown with sufficient budget finishes reaping the retained session and drains it.
    runner
        .shutdown_with_timeout(Duration::from_secs(5))
        .expect("retry shutdown must reap retained session");
    assert_eq!(runner.live_sessions(), 0);

    let (_out, _err, _code, timed_out) = drain_events(&rx, Duration::from_secs(2));
    assert!(!timed_out);
    let _ = std::fs::remove_dir_all(&cwd);
}
