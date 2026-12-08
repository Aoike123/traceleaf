use super::*;

#[tokio::test]
async fn concurrent_call_write_leases_are_isolated_from_release_all_for_thread() {
    use tokio::sync::oneshot;

    struct BlockingWriteStudio {
        entered_tx: Mutex<Option<oneshot::Sender<()>>>,
        release_rx: Mutex<Option<oneshot::Receiver<()>>>,
    }

    #[async_trait]
    impl StudioPlugin for BlockingWriteStudio {
        fn manifest(&self) -> StudioManifest {
            StudioManifest {
                id: "block".into(),
                label: "Block".into(),
                icon: "code".into(),
                concurrency_mode: ConcurrencyMode::ResourceLease,
                cost_unit_label: None,
            }
        }
        async fn list_tools(&self, _: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
            Ok(vec![ToolDef {
                name: "slow_write".into(),
                description: "slow write".into(),
                parameters_schema: json!({"type": "object"}),
                is_write: true,
                is_concurrency_safe: false,
            }])
        }
        fn resolve_lease_keys(&self, _: &str, _: &Value) -> Vec<String> {
            vec!["protected:res".into()]
        }
        async fn call_tool(
            &self,
            _: &StudioSessionCtx,
            _: ToolCall,
        ) -> Result<ToolResult, StudioError> {
            if let Some(tx) = self.entered_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            let rx = self.release_rx.lock().unwrap().take();
            if let Some(rx) = rx {
                let _ = rx.await;
            }
            Ok(ToolResult {
                ok: true,
                content: vec![json!({"type": "text", "text": "written"})],
                wrote_targets: vec!["protected:res".into()],
                workspace_released: false,
            })
        }
        async fn cancel_tool(&self, _: &StudioSessionCtx, _: &str) -> Result<(), StudioError> {
            Ok(())
        }
        async fn render_context(
            &self,
            _: &StudioSessionCtx,
        ) -> Result<StudioContextBlock, StudioError> {
            Ok(StudioContextBlock {
                guide: "g".into(),
                state: "s".into(),
                state_hash: "h".into(),
            })
        }
        async fn verify_edits(
            &self,
            _: &StudioSessionCtx,
            _: &[String],
        ) -> Result<Vec<String>, StudioError> {
            Ok(vec![])
        }
        async fn prepare_workspace(
            &self,
            _: PrepareWorkspaceReq,
        ) -> Result<WorkspaceHandle, StudioError> {
            unreachable!()
        }
        async fn release_workspace(&self, _: &str) -> Result<(), StudioError> {
            Ok(())
        }
    }

    let (entered_tx, entered_rx) = oneshot::channel();
    let (allow_tx, allow_rx) = oneshot::channel();
    let plugin = Arc::new(BlockingWriteStudio {
        entered_tx: Mutex::new(Some(entered_tx)),
        release_rx: Mutex::new(Some(allow_rx)),
    });
    let root = temp_dir("lease-isolation");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(root.join("data")),
            extra_studios: vec![plugin.clone()],
            ..Default::default()
        },
    )
    .unwrap();
    let ws_dir = root.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let now = os_core::time::now_ms();
    app.db()
        .write_async(move |tx| {
            tx.execute(
                "INSERT INTO workspaces(id, studio_id, root_path, display_name, created_at_ms, last_opened_ms)
                 VALUES ('ws_iso', 'block', ?1, 'iso', ?2, ?2)",
                [ws_dir.to_string_lossy().as_ref(), &now.to_string()],
            )?;
            for tid in ["thr_a", "thr_b"] {
                tx.execute(
                    "INSERT INTO threads(id, workspace_id, studio_id, role_id, title, track_json, status, created_at_ms, updated_at_ms)
                     VALUES (?1, 'ws_iso', 'block', 'editor', 't', '{}', 'idle', ?2, ?2)",
                    [tid, &now.to_string()],
                )?;
            }
            Ok(())
        })
        .await
        .unwrap();

    // Thread A holds both a runtime lease (`ephemeral:res`) and an active call_write lease (`protected:res`).
    app.studio_leases
        .acquire("ephemeral:res", "thr_a", "block", 30_000)
        .await
        .unwrap();
    let call_leases = app.studio_leases.clone();
    let call_plugin = plugin.clone();
    let ws_for_task = root.join("ws");
    let write_task = tokio::spawn(async move {
        call_leases
            .call_write(
                call_plugin,
                &StudioSessionCtx {
                    studio_id: "block".into(),
                    workspace_id: "ws_iso".into(),
                    root_path: ws_for_task,
                    thread_id: "thr_a".into(),
                    role_id: "editor".into(),
                    focus_json: None,
                },
                ToolCall {
                    call_id: "c1".into(),
                    name: "slow_write".into(),
                    arguments: json!({}),
                },
            )
            .await
    });

    entered_rx.await.unwrap();

    // release_all_for_thread must remove the runtime lease without evicting the active call_write lease.
    let removed = app
        .studio_leases
        .release_all_for_thread("thr_a")
        .await
        .unwrap();
    assert_eq!(removed, 1);

    let scoped_key = os_governance::scoped_lease_key("block", "ws_iso", "protected:res");
    assert!(matches!(
        app.studio_leases
            .acquire(&scoped_key, "thr_b", "block", 30_000)
            .await,
        Err(os_core::OsError::Conflict(_))
    ));

    allow_tx.send(()).unwrap();
    let result = write_task.await.unwrap().unwrap();
    assert!(result.ok);
    let _ = app.studio_leases.release_all_for_thread("thr_b").await;
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn vault_secrets_persist_across_meridian_app_restarts() {
    let base = temp_dir("vault-restart");
    let data_dir = base.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let db_path = data_dir.join("meridian.db");

    {
        let app = MeridianApp::open_at(
            db_path.clone(),
            VideoWorkerConfig {
                data_dir: data_dir.clone(),
                ..Default::default()
            },
            AppOptions {
                data_dir: Some(data_dir.clone()),
                worktree_root: Some(base.join("worktrees")),
                ..Default::default()
            },
        )
        .unwrap();
        app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
            id: "ep_vault".into(),
            pool_id: "default".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: "https://api.example.invalid/v1".into(),
            },
            credential_ref: "cred_restart_test".into(),
            models: vec!["gpt-5".into()],
            weight: Some(100),
            max_concurrency: Some(1),
            enabled: Some(true),
            secret: Some("sk-restart-secret-42".into()),
        })
        .await
        .unwrap();
        let _ = app.shutdown().await;
    }

    let reopened = MeridianApp::open_at(
        db_path,
        VideoWorkerConfig {
            data_dir: data_dir.clone(),
            ..Default::default()
        },
        AppOptions {
            data_dir: Some(data_dir),
            worktree_root: Some(base.join("worktrees")),
            ..Default::default()
        },
    )
    .unwrap();
    let resolved = reopened
        .vault
        .resolve("cred_restart_test")
        .await
        .unwrap()
        .expect("secret must survive MeridianApp restart");
    assert_eq!(resolved.as_str(), "sk-restart-secret-42");
    let _ = reopened.shutdown().await;
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn probe_pool_endpoint_enforces_ssrf_body_cap_redaction_and_json_distinction() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    // 1. Default app rejects unflagged loopback/private targets before connecting.
    let prod_app = MeridianApp::in_memory().unwrap();
    prod_app
        .upsert_pool_endpoint(UpsertPoolEndpointRequest {
            id: "ep_ssrf".into(),
            pool_id: "pool_ssrf".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: "http://127.0.0.1:9".into(),
            },
            credential_ref: "cred_ssrf".into(),
            models: vec![],
            weight: Some(1),
            max_concurrency: Some(1),
            enabled: Some(true),
            secret: Some("sk-prod-secret".into()),
        })
        .await
        .unwrap();
    let ssrf_err = prod_app.probe_pool_endpoint("ep_ssrf").await.unwrap_err();
    assert!(
        matches!(ssrf_err, AppError::Unauthorized(_)),
        "expected outbound SSRF validation error, got: {ssrf_err:?}"
    );
    let _ = prod_app.shutdown().await;

    // 2. Test server validating oversized (>1 MiB) body cap, invalid JSON on 2xx, and secret/control-char redaction.
    let mode = std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0));
    let mode_srv = mode.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mode_req = mode_srv.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf).await;
                let (status, body) = match mode_req.load(std::sync::atomic::Ordering::SeqCst) {
                    0 => {
                        // Oversized > 1 MiB response
                        ("200 OK", "a".repeat((1024 * 1024) + 128))
                    }
                    1 => {
                        // HTTP 200 but malformed JSON
                        ("200 OK", "<html>not json</html>".to_string())
                    }
                    _ => {
                        // Model IDs containing secret + control characters + 600 entries (>512 cap)
                        let mut models = Vec::with_capacity(600);
                        models.push(serde_json::json!({
                            "id": "gpt-5\u{0007}-leak-sk-probe-secret-xyz987654\u{001b}[31m"
                        }));
                        for i in 1..600 {
                            models.push(serde_json::json!({"id": format!("model-{i}")}));
                        }
                        ("200 OK", serde_json::json!({ "data": models }).to_string())
                    }
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });

    let test_app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            allow_local_test_endpoint: true,
            ..Default::default()
        },
    )
    .unwrap();
    let secret_val = "sk-probe-secret-xyz987654";
    test_app
        .upsert_pool_endpoint(UpsertPoolEndpointRequest {
            id: "ep_local".into(),
            pool_id: "pool_local".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: format!("http://127.0.0.1:{port}"),
            },
            credential_ref: "cred_local".into(),
            models: vec![],
            weight: Some(1),
            max_concurrency: Some(1),
            enabled: Some(true),
            secret: Some(secret_val.into()),
        })
        .await
        .unwrap();

    // Case A: > 1 MiB response rejected cleanly.
    mode.store(0, std::sync::atomic::Ordering::SeqCst);
    let big = test_app.probe_pool_endpoint("ep_local").await.unwrap();
    assert!(!big.ok);
    assert!(
        big.message.contains("byte limit"),
        "expected oversized cap message, got: {}",
        big.message
    );

    // Case B: HTTP 200 + invalid JSON must NOT succeed (`ok: false`).
    mode.store(1, std::sync::atomic::Ordering::SeqCst);
    let bad_json = test_app.probe_pool_endpoint("ep_local").await.unwrap();
    assert!(!bad_json.ok);
    assert_eq!(bad_json.http_status, Some(200));
    assert!(
        bad_json.message.contains("failed to parse"),
        "unexpected parse error message: {}",
        bad_json.message
    );

    // Case C: redaction + control char strip + 512 model cap.
    mode.store(2, std::sync::atomic::Ordering::SeqCst);
    let redacted = test_app.probe_pool_endpoint("ep_local").await.unwrap();
    assert!(redacted.ok);
    assert_eq!(redacted.detected_models.len(), 512);
    assert!(!redacted.detected_models[0].contains(secret_val));
    assert!(!redacted.detected_models[0].chars().any(|c| c.is_control()));

    server.abort();
    let _ = test_app.shutdown().await;
}

#[tokio::test]
async fn probe_pool_endpoint_with_file_vault_checks_headers_url_guards_redaction_and_cli() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let base = temp_dir("probe-vault");
    let data_dir = base.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let db_path = data_dir.join("meridian.db");

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let captured = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(String, String)>::new()));
    let captured_srv = captured.clone();
    let return_401 = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let return_401_srv = return_401.clone();

    let server = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let captured_srv = captured_srv.clone();
            let return_401_srv = return_401_srv.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/")
                    .to_string();
                captured_srv.lock().unwrap().push((path.clone(), req));
                let (status, reason, body) =
                    if return_401_srv.load(std::sync::atomic::Ordering::SeqCst) {
                        (
                            401,
                            "Unauthorized",
                            r#"{"error":"invalid sk-ant-vault-secret-999"}"#.to_string(),
                        )
                    } else if path == "/v1beta/models" {
                        (
                            200,
                            "OK",
                            r#"{"models":[{"name":"models/gemini-2.5-pro"}]}"#.to_string(),
                        )
                    } else {
                        (
                            200,
                            "OK",
                            r#"{"data":[{"id":"gpt-5.4"},{"id":"claude-4-sonnet"}]}"#.to_string(),
                        )
                    };
                let resp = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });

    let app = MeridianApp::open_at(
        db_path,
        VideoWorkerConfig {
            data_dir: data_dir.clone(),
            ..Default::default()
        },
        AppOptions {
            data_dir: Some(data_dir.clone()),
            worktree_root: Some(base.join("worktrees")),
            allow_local_test_endpoint: true,
            ..Default::default()
        },
    )
    .unwrap();

    // 1. OpenAI Completions -> /v1/models + Authorization: Bearer
    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_oai".into(),
        pool_id: "pool_oai".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiCompletions,
            base_url: format!("http://127.0.0.1:{port}"),
        },
        credential_ref: "cred_oai".into(),
        models: vec![],
        weight: Some(100),
        max_concurrency: Some(2),
        enabled: Some(true),
        secret: Some("sk-oai-vault-secret-111".into()),
    })
    .await
    .unwrap();
    let res_oai = app.probe_pool_endpoint("ep_oai").await.unwrap();
    assert!(res_oai.ok);
    assert_eq!(res_oai.detected_models, vec!["gpt-5.4", "claude-4-sonnet"]);

    // 2. OpenAI Responses with /v4 suffix -> /v4/models (no double /v1)
    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_v4".into(),
        pool_id: "pool_v4".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiResponses,
            base_url: format!("http://127.0.0.1:{port}/v4"),
        },
        credential_ref: "cred_v4".into(),
        models: vec![],
        weight: Some(100),
        max_concurrency: Some(2),
        enabled: Some(true),
        secret: Some("sk-v4-vault-secret-222".into()),
    })
    .await
    .unwrap();
    assert!(app.probe_pool_endpoint("ep_v4").await.unwrap().ok);

    // 3. Anthropic Messages -> /v1/models + x-api-key + anthropic-version, plus 401 secret redaction
    let ant_secret = "sk-ant-vault-secret-999";
    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_ant".into(),
        pool_id: "pool_ant".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::AnthropicMessages,
            base_url: format!("http://127.0.0.1:{port}/v1"),
        },
        credential_ref: "cred_ant".into(),
        models: vec![],
        weight: Some(100),
        max_concurrency: Some(2),
        enabled: Some(true),
        secret: Some(ant_secret.into()),
    })
    .await
    .unwrap();
    assert!(app.probe_pool_endpoint("ep_ant").await.unwrap().ok);
    return_401.store(true, std::sync::atomic::Ordering::SeqCst);
    let res_ant_401 = app.probe_pool_endpoint("ep_ant").await.unwrap();
    assert!(!res_ant_401.ok);
    assert_eq!(res_ant_401.status, "auth_error");
    assert!(!res_ant_401.message.contains(ant_secret));
    return_401.store(false, std::sync::atomic::Ordering::SeqCst);

    // 4. Google Generative AI -> /v1beta/models + x-goog-api-key
    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_gem_2".into(),
        pool_id: "pool_gem_2".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::GoogleGenerativeAi,
            base_url: format!("http://127.0.0.1:{port}/v1beta"),
        },
        credential_ref: "cred_gem_2".into(),
        models: vec![],
        weight: Some(100),
        max_concurrency: Some(2),
        enabled: Some(true),
        secret: Some("AIza-vault-secret-333".into()),
    })
    .await
    .unwrap();
    let res_gem = app.probe_pool_endpoint("ep_gem_2").await.unwrap();
    assert!(res_gem.ok);
    assert_eq!(res_gem.detected_models, vec!["gemini-2.5-pro"]);

    let reqs = captured.lock().unwrap().clone();
    assert_eq!(reqs[0].0, "/v1/models");
    assert!(
        reqs[0]
            .1
            .to_ascii_lowercase()
            .contains("authorization: bearer sk-oai-vault-secret-111")
    );
    assert_eq!(reqs[1].0, "/v4/models");
    assert_eq!(reqs[2].0, "/v1/models");
    let ant_lower = reqs[2].1.to_ascii_lowercase();
    assert!(ant_lower.contains("x-api-key: sk-ant-vault-secret-999"));
    assert!(ant_lower.contains("anthropic-version: 2023-06-01"));
    assert_eq!(reqs[4].0, "/v1beta/models");
    assert!(
        reqs[4]
            .1
            .to_ascii_lowercase()
            .contains("x-goog-api-key: aiza-vault-secret-333")
    );

    // 5. Empty base_url fails cleanly as unreachable without panicking
    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_empty_url".into(),
        pool_id: "pool_empty".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiCompletions,
            base_url: String::new(),
        },
        credential_ref: String::new(),
        models: vec![],
        weight: Some(100),
        max_concurrency: Some(1),
        enabled: Some(true),
        secret: None,
    })
    .await
    .unwrap();
    let res_empty = app.probe_pool_endpoint("ep_empty_url").await.unwrap();
    assert!(!res_empty.ok);
    assert_eq!(res_empty.status, "unreachable");

    // 6. CLI binary probe: missing binary -> cli_missing; valid binary -> ok
    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_cli_missing".into(),
        pool_id: "pool_cli_missing".into(),
        endpoint_kind: EndpointKind::CliDriver {
            driver_id: "custom".into(),
            protocol: os_pool::CliProtocol::Acp,
            command: "meridian-definitely-missing-cli-bin-xyz".into(),
            args: vec![],
            auth_mode: os_pool::CliAuthMode::HostAuth,
            isolated_home: None,
            account_id: None,
            api_key_env: None,
            base_url: None,
            api_protocol: None,
            extra_env: Default::default(),
            sandbox_args: vec![],
        },
        credential_ref: String::new(),
        models: vec![],
        weight: Some(100),
        max_concurrency: Some(1),
        enabled: Some(true),
        secret: None,
    })
    .await
    .unwrap();
    let res_cli_miss = app.probe_pool_endpoint("ep_cli_missing").await.unwrap();
    assert!(!res_cli_miss.ok);
    assert_eq!(res_cli_miss.status, "cli_missing");

    #[cfg(windows)]
    let cli_script = {
        let p = base.join("fake-cli.cmd");
        std::fs::write(&p, "@echo off\r\necho fake-cli 1.2.3\r\n").unwrap();
        p
    };
    #[cfg(not(windows))]
    let cli_script = {
        use std::os::unix::fs::PermissionsExt;
        let p = base.join("fake-cli.sh");
        std::fs::write(&p, "#!/bin/sh\necho fake-cli 1.2.3\n").unwrap();
        let mut perms = std::fs::metadata(&p).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&p, perms).unwrap();
        p
    };

    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_cli_ok".into(),
        pool_id: "pool_cli_ok".into(),
        endpoint_kind: EndpointKind::CliDriver {
            driver_id: "fake_cli".into(),
            protocol: os_pool::CliProtocol::Acp,
            command: cli_script.to_string_lossy().into_owned(),
            args: vec![],
            auth_mode: os_pool::CliAuthMode::IsolatedHome,
            isolated_home: Some(data_dir.join("cli-homes").join("ep_cli_ok")),
            account_id: None,
            api_key_env: None,
            base_url: None,
            api_protocol: None,
            extra_env: Default::default(),
            sandbox_args: vec![],
        },
        credential_ref: String::new(),
        models: vec!["fake-model".into()],
        weight: Some(100),
        max_concurrency: Some(1),
        enabled: Some(true),
        secret: None,
    })
    .await
    .unwrap();
    let res_cli_ok = app.probe_pool_endpoint("ep_cli_ok").await.unwrap();
    assert!(res_cli_ok.ok, "CLI probe failed: {}", res_cli_ok.message);
    assert_eq!(res_cli_ok.status, "ok");
    assert!(res_cli_ok.message.contains("fake-cli 1.2.3"));
    assert_eq!(res_cli_ok.detected_models, vec!["fake-model"]);

    server.abort();
    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&base);
}
