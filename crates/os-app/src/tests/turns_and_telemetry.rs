use super::*;

#[tokio::test]
async fn render_completion_records_telemetry_and_cancel_returns_workspace_jobs() {
    let data = temp_dir("render-data");
    let ws_root = temp_dir("render-ws");
    let started = Arc::new(Notify::new());
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            render_runner: Some(Arc::new(FakeRenderRunner {
                started: started.clone(),
                block: false,
            })),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws_r", "thr_r", &ws_root);

    let ctx = StudioSessionCtx {
        studio_id: "video".into(),
        workspace_id: "ws_r".into(),
        root_path: ws_root.clone(),
        thread_id: "thr_r".into(),
        role_id: "director".into(),
        focus_json: None,
    };

    let result = app
        .studio_call_tool(
            "video",
            ctx.clone(),
            ToolCall {
                call_id: "exp1".into(),
                name: "vw_export_render".into(),
                arguments: json!({
                    "job_id": "job_ok",
                    "deliverable_id": "proj_1",
                    "output_rel_path": "exports/out.mp4",
                    "wait": true
                }),
            },
        )
        .await
        .unwrap();
    assert!(result.ok);
    assert_eq!(result.wrote_targets, vec!["exports/out.mp4"]);

    // MediaJobRecorder persists terminal status via spawn_blocking; poll briefly for commit.
    let mut recorded = None;
    for _ in 0..40 {
        if let Some(row) = app.db().media_job("job_ok").unwrap() {
            recorded = Some(row);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    let row = recorded.expect("terminal render job recorded in telemetry_media_jobs");
    assert_eq!(row.status, "completed");
    assert_eq!(row.pack, "remotion");

    // Verify cancel_queued_render returns workspace-filtered RenderJobView entries.
    let blocking_started = Arc::new(Notify::new());
    let blocking_app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            render_runner: Some(Arc::new(FakeRenderRunner {
                started: blocking_started.clone(),
                block: true,
            })),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&blocking_app, "ws_c", "thr_c", &ws_root);
    let notified = blocking_started.notified();
    blocking_app
        .studio_call_tool(
            "video",
            StudioSessionCtx {
                studio_id: "video".into(),
                workspace_id: "ws_c".into(),
                root_path: ws_root.clone(),
                thread_id: "thr_c".into(),
                role_id: "director".into(),
                focus_json: None,
            },
            ToolCall {
                call_id: "exp2".into(),
                name: "vw_export_render".into(),
                arguments: json!({
                    "job_id": "job_cancel",
                    "deliverable_id": "proj_c",
                    "output_rel_path": "exports/cancel.mp4",
                    "wait": false
                }),
            },
        )
        .await
        .unwrap();
    notified.await;

    let views = blocking_app
        .cancel_queued_render("job_cancel")
        .await
        .unwrap();
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].id, "job_cancel");
    assert_eq!(views[0].project_id, "proj_c");
    assert_eq!(views[0].state, "cancelled");

    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn send_turn_persists_single_thread_without_shadow_duplicates() {
    let data = temp_dir("turn-data");
    let ws_root = temp_dir("turn-ws");
    let transport = Arc::new(ScriptedTransport::default());
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            transport: Some(transport),
            ..Default::default()
        },
    )
    .unwrap();
    app.db()
        .insert_workspace(&DbWorkspace {
            id: "ws_turn".into(),
            studio_id: "video".into(),
            root_path: ws_root.to_string_lossy().into_owned(),
            display_name: "Turn WS".into(),
            fingerprint: None,
            created_at_ms: 1,
            last_opened_ms: 1,
        })
        .unwrap();

    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_local".into(),
        pool_id: "api".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiCompletions,
            base_url: "https://api.example.invalid".into(),
        },
        credential_ref: "cred_local".into(),
        models: vec!["local".into()],
        weight: Some(1),
        max_concurrency: Some(2),
        enabled: Some(true),
        secret: Some("sk-test-token".into()),
    })
    .await
    .unwrap();

    let _ep_check: Option<PoolEndpoint> =
        os_pool::PoolEndpointStore::load_endpoint(app.db(), "ep_local").unwrap();

    let mut events = app.runtime().subscribe();
    let thread = app
        .create_thread(CreateThreadSpec {
            workspace_id: "ws_turn".into(),
            studio_id: "video".into(),
            role_id: "director".into(),
            title: "Main".into(),
            track: ExecutionTrack::Native {
                pool_id: "api".into(),
                model: "local".into(),
                reasoning_effort: None,
            },
            employee_id: None,
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();

    let sent = app
        .send_turn(
            &thread.thread_id,
            TurnInput {
                text: "hello meridian".into(),
                image_paths: vec![],
                focus_json: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(sent.thread_id, thread.thread_id);
    assert_eq!(sent.turn_seq, 1);

    let completed = loop {
        match tokio::time::timeout(std::time::Duration::from_secs(3), events.recv())
            .await
            .unwrap()
            .unwrap()
        {
            os_runtime::RuntimeEvent::TurnCompleted {
                thread_id,
                turn_id,
                status,
                ..
            } if turn_id == sent.turn_id => break (thread_id, status),
            _ => continue,
        }
    };
    assert_eq!(completed.0, thread.thread_id);
    assert_eq!(completed.1, TurnFinishStatus::Completed);

    let (thread_count, node_count): (i64, i64) = app
        .db()
        .with_conn(|conn| {
            let t = conn.query_row("SELECT COUNT(*) FROM threads", [], |r| r.get(0))?;
            let n = conn.query_row(
                "SELECT COUNT(*) FROM thread_nodes WHERE thread_id = ?1",
                [&thread.thread_id],
                |r| r.get(0),
            )?;
            Ok((t, n))
        })
        .unwrap();
    assert_eq!(thread_count, 1);
    assert_eq!(node_count, 2);

    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn queued_codex_turn_uses_updated_guardrails_and_times_out() {
    use os_runtime::{
        AgentRuntime, RuntimeError, RuntimeEvent, SubagentPolicy, TurnGuardrails,
        cli_orchestrator::{CliIo, CliLaunch, CliLauncher},
    };
    use std::time::Duration;
    use tokio::sync::mpsc;

    struct PendingCli(mpsc::UnboundedSender<(TurnGuardrails, Vec<String>)>);
    #[async_trait]
    impl CliLauncher for PendingCli {
        async fn launch(&self, config: &CliLaunch) -> Result<Box<dyn CliIo>, RuntimeError> {
            self.0
                .send((config.guardrails, config.codex_args()))
                .unwrap();
            std::future::pending().await
        }
    }

    let data = temp_dir("guardrails-data");
    let root = temp_dir("guardrails-workspace");
    let (launcher, mut launches) = mpsc::unbounded_channel();
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            cli_launcher: Some(Arc::new(PendingCli(launcher))),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws", "thread", &root);
    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "codex-test".into(),
        pool_id: "cli".into(),
        endpoint_kind: EndpointKind::CliOAuth {
            backend: os_pool::CliBackend::Codex,
            isolated_home: data.join("codex"),
            account_id: "test".into(),
        },
        credential_ref: String::new(),
        models: vec![],
        weight: Some(1),
        max_concurrency: Some(1),
        enabled: Some(true),
        secret: None,
    })
    .await
    .unwrap();
    app.runtime()
        .switch_track(
            "thread",
            ExecutionTrack::ExternalCli {
                backend: os_pool::CliBackend::Codex,
                pool_id: "cli".into(),
                model: None,
                reasoning_effort: None,
            },
        )
        .await
        .unwrap();
    let input = TurnInput {
        text: "run".into(),
        image_paths: vec![],
        focus_json: None,
    };
    let wait = Duration::from_secs(5);
    let mut events = app.runtime().subscribe();
    app.send_turn("thread", input.clone()).await.unwrap();
    let (initial, args) = tokio::time::timeout(wait, launches.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(initial.codex_network_access);
    assert!(!args.iter().any(|arg| arg == "web_search=\"disabled\""));

    let queued = app.send_turn("thread", input).await.unwrap();
    let mut settings = app.get_execution_guardrails().await.unwrap();
    settings.timeout_seconds = 30;
    settings.codex_network_access = false;
    settings.subagent_policy = SubagentPolicy::Off;
    settings.auto_substitute = false;
    app.update_execution_guardrails(settings).await.unwrap();
    app.cancel_turn("thread").await.unwrap();
    let (live, args) = tokio::time::timeout(wait, launches.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        live,
        TurnGuardrails {
            timeout_seconds: 30,
            codex_network_access: false,
            subagent_policy: SubagentPolicy::Off,
            auto_substitute: false,
        }
    );
    for setting in [
        "sandbox_workspace_write.network_access=false",
        "web_search=\"disabled\"",
        "features.multi_agent=false",
    ] {
        assert!(
            args.windows(2).any(|pair| pair == ["-c", setting]),
            "{setting}"
        );
    }
    assert!(args.iter().any(|arg| arg.contains("tool_timeout_sec=30}")));

    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(30)).await;
    tokio::time::resume();
    let status = tokio::time::timeout(wait, async {
        loop {
            if let RuntimeEvent::TurnCompleted {
                turn_id, status, ..
            } = events.recv().await.unwrap()
                && turn_id == queued.turn_id
            {
                break status;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(status, TurnFinishStatus::Failed);
    assert!(
        app.runtime()
            .turn_error("thread", &queued.turn_id)
            .unwrap()
            .unwrap()
            .contains("timed out after 30 seconds")
    );
    std::fs::remove_dir_all(root).unwrap();
    std::fs::remove_dir_all(data).unwrap();
}

#[tokio::test]
async fn unknown_protocol_corrupt_json_and_unknown_cost_telemetry_surface_errors_honestly() {
    let data = temp_dir("honest-errors-data");
    let ws_root = temp_dir("honest-errors-ws");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    let ws = app
        .register_workspace(
            "video",
            &ws_root.to_string_lossy(),
            Some("Honest".to_string()),
        )
        .await
        .unwrap();

    // 1. Corrupt endpoint protocol & unknown kind in DB must error instead of defaulting to LlmApi.
    let now = os_core::time::now_ms();
    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_bad".into(),
        pool_id: "p_bad".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiCompletions,
            base_url: "https://x.invalid".into(),
        },
        credential_ref: "cred_bad".into(),
        models: vec![],
        weight: Some(1),
        max_concurrency: Some(1),
        enabled: Some(true),
        secret: None,
    })
    .await
    .unwrap();
    app.db()
        .write_async(|tx| {
            tx.execute(
                "UPDATE pool_endpoints SET protocol = 'not_a_real_protocol' WHERE id = 'ep_bad'",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let listed_unk = app.list_pool_endpoints().await.unwrap();
    let bad_ep = listed_unk
        .iter()
        .find(|v| v.endpoint.id == "ep_bad")
        .expect("unknown-protocol endpoint must remain inspectable in catalog");
    assert!(matches!(
        bad_ep.endpoint.endpoint_kind,
        EndpointKind::LlmApi {
            protocol: LlmProtocol::Unknown(ref raw),
            ..
        } if raw == "not_a_real_protocol"
    ));
    let probe_unk_err = app.probe_pool_endpoint("ep_bad").await.unwrap_err();
    assert!(matches!(probe_unk_err, AppError::InvalidArgument(_)));

    app.db()
        .write_async(|tx| {
            tx.execute(
                "UPDATE pool_endpoints SET kind = 'unknown_kind', protocol = 'openai_completions' WHERE id = 'ep_bad'",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    assert!(app.list_pool_endpoints().await.is_err());

    // Delete corrupt row before continuing.
    app.db()
        .write_async(|tx| {
            tx.execute("DELETE FROM pool_endpoints WHERE id = 'ep_bad'", [])?;
            Ok(())
        })
        .await
        .unwrap();

    // 2. Corrupt `employees.model_hub_json` must error cleanly instead of overwriting with defaults.
    let dept = app
        .upsert_department(crate::dto::UpsertDepartmentRequest {
            id: None,
            name: "Audit".into(),
            description: "".into(),
            sort_order: Some(0),
        })
        .await
        .unwrap();
    app.upsert_employee(crate::dto::UpsertEmployeeRequest {
        id: Some("emp_corrupt".into()),
        department_id: dept.id,
        name: "Corrupt".into(),
        persona_prompt: "".into(),
        avatar_kind: "orb".into(),
        role_id: "director".into(),
        method_id: None,
        combo_hub_id: None,
        model_hub: None,
        workspace_id: Some(ws.id.clone()),
        view_kind: crate::dto::EmployeeViewKind::from("video"),
        sort_order: Some(0),
    })
    .await
    .unwrap();
    app.db()
        .write_async(|tx| {
            tx.execute(
                "UPDATE employees SET model_hub_json = '{bad-json' WHERE id = 'emp_corrupt'",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    assert!(app.list_employees(None).await.is_err());
    let preserved_raw: String = app
        .db()
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT model_hub_json FROM employees WHERE id = 'emp_corrupt'",
                [],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(preserved_raw, "{bad-json");

    // 3. Unknown-cost telemetry rows must report `cost_known = false` and exact `unknown_cost_calls`.
    let thr = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id.clone(),
            studio_id: "video".into(),
            role_id: "director".into(),
            title: "Telemetry Honesty".into(),
            track: ExecutionTrack::Native {
                pool_id: "default".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            },
            employee_id: Some("emp_corrupt".into()),
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();
    assert!(
        crate::config_resolver::resolve_thread_effective_track(
            app.db(),
            None,
            None,
            &thr.thread_id,
        )
        .is_err()
    );
    os_telemetry::SqliteTelemetryStore::new(app.db().clone())
        .record_llm_call_sync(&os_telemetry::LlmCallTelemetry {
            id: "call_unknown".into(),
            dedupe_key: "dedupe_unknown".into(),
            workspace_id: ws.id.clone(),
            studio_id: "video".into(),
            thread_id: thr.thread_id.clone(),
            parent_thread_id: None,
            deliverable_id: None,
            workflow_phase: None,
            purpose: os_telemetry::CallPurpose::Main,
            track_kind: "native".into(),
            pool_id: "p1".into(),
            endpoint_id: "ep1".into(),
            model: "custom-model".into(),
            input_tokens: 100,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            output_tokens: 50,
            reasoning_tokens: 0,
            ttft_ms: None,
            stream_duration_ms: None,
            stream_tok_per_sec: None,
            context: None,
            cost_usd: None,
            cost_source: os_telemetry::CostSource::Unknown,
            created_at_ms: now,
        })
        .unwrap();
    let overview = app
        .get_telemetry_overview(Some(&thr.thread_id))
        .await
        .unwrap();
    assert!(!overview.cost_known);
    assert_eq!(overview.unknown_cost_calls, 1);
    let session = overview.session.unwrap();
    assert!(!session.cost_known);
    assert_eq!(session.unknown_cost_calls, 1);
    assert_eq!(session.session_llm_cost_usd, 0.0);

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}
