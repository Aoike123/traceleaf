use super::*;
use futures_util::FutureExt;

#[tokio::test]
async fn interrupted_recv_resumes_a_partial_cli_line() {
    let (read, mut write) = tokio::io::duplex(128);
    let mut lines = stdout_lines(BufReader::new(read));
    write.write_all(b"first ").await.unwrap();
    assert!(lines.try_next().now_or_never().is_none());
    write.write_all(b"frame\n").await.unwrap();
    assert_eq!(
        lines.try_next().await.unwrap().as_deref(),
        Some("first frame")
    );
}

#[test]
fn stderr_tail_caps_at_4kib_and_keeps_latest_bytes() {
    let mut tail = StderrTail::new();
    tail.push(&vec![b'a'; 3000]);
    tail.push(&vec![b'b'; 3000]);
    let formatted = tail.format_tail().unwrap();
    assert!(formatted.starts_with("..."));
    assert_eq!(formatted.len(), 3 + STDERR_TAIL_BYTES);
    assert!(formatted.ends_with(&"b".repeat(3000)));
}

#[tokio::test]
async fn process_io_includes_stderr_on_premature_stdout_eof() {
    let mut cmd = if cfg!(windows) {
        let mut c = Command::new("cmd.exe");
        c.args(["/C", "echo cli-fatal-error 1>&2"]);
        c
    } else {
        let mut c = Command::new("sh");
        c.args(["-c", "echo cli-fatal-error >&2"]);
        c
    };
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = AsyncProcessTree::spawn(&mut cmd).await.unwrap();
    let stdout = child.child_mut().stdout.take().unwrap();
    let stderr = child.child_mut().stderr.take().map(spawn_stderr_tail);
    let mut io = ProcessIo {
        stdin: child.child_mut().stdin.take(),
        stdout: stdout_lines(BufReader::new(stdout)),
        stderr,
        _child: child,
        _policy: None,
        close_stdin_after_send: false,
    };
    let err = io.recv().await.unwrap_err().to_string();
    assert!(err.contains("CLI closed stdout"), "unexpected err: {err}");
    assert!(err.contains("cli-fatal-error"), "missing stderr in: {err}");
}

#[tokio::test]
async fn custom_acp_host_auth_requires_sandbox_args() {
    let dir = std::env::temp_dir().join(id("meridian-acp-sandbox"));
    std::fs::create_dir_all(&dir).unwrap();
    let launcher = ProcessCliLauncher;
    let launch = CliLaunch {
        test_client: crate::mcp_http::TestClient::dummy(),
        backend: CliBackend::Custom("custom-acp".into()),
        driver: ResolvedCliDriver {
            driver_id: "custom-acp".into(),
            protocol: CliProtocol::Acp,
            command: if cfg!(windows) {
                "cmd.exe".into()
            } else {
                "sh".into()
            },
            args: vec![],
            auth_mode: CliAuthMode::HostAuth,
            isolated_home: None,
            account_id: None,
            api_key_env: None,
            base_url: None,
            api_protocol: None,
            extra_env: Default::default(),
            sandbox_args: vec![],
        },
        home: dir.clone(),
        account_id: "acc".into(),
        accounts: Arc::new(CodexAccountRegistry::new()),
        cwd: dir.clone(),
        model: None,
        gate_url: "http://127.0.0.1:0/mcp".into(),
        session_token: "tok".into(),
        api_secret: None,
        resume_session_id: None,
        guardrails: TurnGuardrails {
            timeout_seconds: 60,
            codex_network_access: false,
            subagent_policy: SubagentPolicy::Auto,
            auto_substitute: false,
        },
    };
    let err = match launcher.launch(&launch).await {
        Ok(_) => panic!("custom ACP HostAuth without sandbox args must fail"),
        Err(e) => e.to_string(),
    };
    assert!(err.contains("sandbox_args"), "unexpected err: {err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn isolated_home_blocks_host_identity_env_overrides() {
    let dir = std::env::temp_dir().join(id("meridian-acp-env"));
    let iso = dir.join("iso");
    std::fs::create_dir_all(&iso).unwrap();
    let accounts = Arc::new(CodexAccountRegistry::new());
    accounts
        .import_account("acc-iso", iso.clone(), "cred-iso")
        .unwrap();
    let mut extra_env = BTreeMap::new();
    extra_env.insert("HOME".into(), "C:\\attacker-home".into());
    extra_env.insert("USERPROFILE".into(), "C:\\attacker-profile".into());
    extra_env.insert("MERIDIAN_STUDIO_TOKEN".into(), "spoofed-token".into());
    extra_env.insert("CUSTOM_SAFE_FLAG".into(), "allowed-val".into());

    let launch = CliLaunch {
        test_client: crate::mcp_http::TestClient::dummy(),
        backend: CliBackend::Custom("custom-acp".into()),
        driver: ResolvedCliDriver {
            driver_id: "custom-acp".into(),
            protocol: CliProtocol::Acp,
            command: if cfg!(windows) {
                "cmd.exe".into()
            } else {
                "sh".into()
            },
            args: if cfg!(windows) {
                vec!["/C".into(), "echo not-json".into()]
            } else {
                vec!["-c".into(), "echo not-json".into()]
            },
            auth_mode: CliAuthMode::IsolatedHome,
            isolated_home: Some(iso.clone()),
            account_id: Some("acc-iso".into()),
            api_key_env: None,
            base_url: None,
            api_protocol: None,
            extra_env,
            sandbox_args: vec![],
        },
        home: iso.clone(),
        account_id: "acc-iso".into(),
        accounts,
        cwd: dir.clone(),
        model: None,
        gate_url: "http://127.0.0.1:0/mcp".into(),
        session_token: "real-session-tok".into(),
        api_secret: None,
        resume_session_id: None,
        guardrails: TurnGuardrails {
            timeout_seconds: 60,
            codex_network_access: false,
            subagent_policy: SubagentPolicy::Auto,
            auto_substitute: false,
        },
    };

    let home = launch.verified_home().unwrap();
    let env_map = build_launch_env(&launch, home.as_deref()).unwrap();
    assert_eq!(
        env_map.get(std::ffi::OsStr::new("HOME")).unwrap(),
        iso.as_os_str()
    );
    assert_eq!(
        env_map.get(std::ffi::OsStr::new("USERPROFILE")).unwrap(),
        iso.as_os_str()
    );
    assert_eq!(
        env_map
            .get(std::ffi::OsStr::new("MERIDIAN_STUDIO_TOKEN"))
            .unwrap(),
        std::ffi::OsStr::new("real-session-tok")
    );
    assert_eq!(
        env_map
            .get(std::ffi::OsStr::new("CUSTOM_SAFE_FLAG"))
            .unwrap(),
        std::ffi::OsStr::new("allowed-val")
    );

    let mut io = ProcessCliLauncher.launch(&launch).await.unwrap();
    // Spawn succeeds in IsolatedHome mode even without sandbox_args.
    let _ = io.recv().await;
    let _ = std::fs::remove_dir_all(&dir);
}
