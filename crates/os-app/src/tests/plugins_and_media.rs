use super::*;

#[tokio::test]
async fn extra_studio_normalizes_leases_validates_assets_and_scopes_methods() {
    let root = temp_dir("design");
    let studio = DesignStudio {
        root: os_core::path_guard::resolve_real_root(&root).unwrap(),
    };
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            extra_studios: vec![Arc::new(studio)],
            extra_role_tools: std::collections::HashMap::from([(
                ("design".into(), "designer".into()),
                std::collections::HashSet::from(["publish_cover".into()]),
            )]),
            ..Default::default()
        },
    )
    .unwrap();
    let bootstrap = app.get_bootstrap_state().await.unwrap();
    assert_eq!(
        bootstrap
            .studios
            .iter()
            .map(|studio| studio.id.as_str())
            .collect::<Vec<_>>(),
        ["video", "code", "design"],
    );
    let ws = app
        .register_workspace("design", root.to_str().unwrap(), None)
        .await
        .unwrap();
    let spec = CreateThreadSpec {
        workspace_id: ws.id.clone(),
        studio_id: "design".into(),
        role_id: "designer".into(),
        title: "Cover".into(),
        track: ExecutionTrack::Native {
            pool_id: "api".into(),
            model: "test".into(),
            reasoning_effort: None,
        },
        employee_id: None,
        parent_thread_id: None,
        combo_hub_id: None,
        usage_priority: None,
        usage_priority_explicit: None,
        pinned_pool_id: None,
    };
    let a = app.create_thread(spec.clone()).await.unwrap().thread_id;
    let b = app.create_thread(spec).await.unwrap().thread_id;
    let lease = app
        .studio_leases
        .acquire("Board:Cover", &a, "design", 30_000)
        .await
        .unwrap();
    assert_eq!(lease.lease_key, format!("design:{}:board:cover", ws.id));
    let publish_cover = || {
        app.studio_call_tool(
            "design",
            StudioSessionCtx {
                studio_id: "design".into(),
                workspace_id: ws.id.clone(),
                root_path: ws.root_path.clone().into(),
                thread_id: b.clone(),
                role_id: "designer".into(),
                focus_json: None,
            },
            ToolCall {
                call_id: "publish".into(),
                name: "publish_cover".into(),
                arguments: json!({}),
            },
        )
    };
    assert!(matches!(publish_cover().await, Err(AppError::Conflict(_))));
    app.studio_leases.release("Board:Cover", &a).await.unwrap();
    assert!(publish_cover().await.unwrap().ok);

    let request = crate::dto::UpsertUnifiedMethodRequest {
        id: None,
        scope: "design".into(),
        title: "Review cover".into(),
        summary: None,
        steps_json: json!([{"id": "review", "title": "Review", "owner_role": "designer"}]),
        gates_json: None,
        ..Default::default()
    };
    let method = app.upsert_unified_method(request.clone()).await.unwrap();
    assert_eq!(method.scope, "design");
    let bound = app
        .bind_project_method(&ws.id, Some(method.id.clone()))
        .await
        .unwrap();
    assert_eq!(bound.method_id, Some(method.id));
    assert!(matches!(
        app.upsert_unified_method(crate::dto::UpsertUnifiedMethodRequest {
            scope: "unknown".into(),
            ..request
        })
        .await,
        Err(AppError::InvalidArgument(_))
    ));

    let asset = app
        .upsert_global_asset(voice_asset("narration", "Narration"))
        .await
        .unwrap();
    assert!(matches!(
        app.apply_asset_to_project(&asset.id, &ws.id).await,
        Err(AppError::InvalidArgument(message)) if message.contains("design rejects narration")
    ));
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn third_studio_plugin_registers_persists_employee_across_reopen_creates_method_and_dispatches()
 {
    use os_studio_sdk::{
        ConcurrencyMode, PrepareWorkspaceReq, StudioCapabilities, StudioContextBlock, StudioError,
        StudioManifest, StudioPlugin, StudioSessionCtx, ToolCall, ToolDef, ToolResult,
        WorkspaceHandle,
    };
    use studio_video_drivers::{
        DriverDescriptor, DriverError, HttpClient, JobState, MediaDriver, MediaDriverRequest,
        MediaDriverResult, Operation, RemoteJob,
    };

    struct ResearchStudio {
        manifest: StudioManifest,
    }

    impl ResearchStudio {
        fn new() -> Self {
            Self {
                manifest: StudioManifest {
                    id: "research".into(),
                    label: "Research Studio".into(),
                    icon: "flask".into(),
                    concurrency_mode: ConcurrencyMode::ResourceLease,
                    cost_unit_label: Some("notes".into()),
                },
            }
        }
    }

    #[async_trait]
    impl StudioPlugin for ResearchStudio {
        fn manifest(&self) -> StudioManifest {
            self.manifest.clone()
        }

        fn capabilities(&self) -> StudioCapabilities {
            StudioCapabilities {
                supports_browser_session: true,
                default_role_id: Some("analyst".into()),
                extra: serde_json::json!({ "citation_graph": true }),
                ..StudioCapabilities::default()
            }
        }

        async fn list_tools(&self, _ctx: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
            Ok(vec![ToolDef {
                name: "research_note".into(),
                description: "Write a research note".into(),
                parameters_schema: serde_json::json!({
                    "type": "object",
                    "required": ["topic"],
                    "properties": { "topic": { "type": "string" } }
                }),
                is_write: false,
                is_concurrency_safe: true,
            }])
        }

        async fn call_tool(
            &self,
            _ctx: &StudioSessionCtx,
            call: ToolCall,
        ) -> Result<ToolResult, StudioError> {
            assert_eq!(call.name, "research_note");
            Ok(ToolResult {
                ok: true,
                content: vec![serde_json::json!({
                    "recorded": call.arguments["topic"]
                })],
                wrote_targets: vec![],
                workspace_released: false,
            })
        }

        async fn render_context(
            &self,
            _ctx: &StudioSessionCtx,
        ) -> Result<StudioContextBlock, StudioError> {
            Ok(StudioContextBlock {
                guide: "Research studio guide".into(),
                state: "{}".into(),
                state_hash: "research-0".into(),
            })
        }

        fn resolve_lease_keys(&self, _tool: &str, _args: &serde_json::Value) -> Vec<String> {
            vec![]
        }

        async fn verify_edits(
            &self,
            _ctx: &StudioSessionCtx,
            targets: &[String],
        ) -> Result<Vec<String>, StudioError> {
            Ok(targets.to_vec())
        }

        async fn prepare_workspace(
            &self,
            req: PrepareWorkspaceReq,
        ) -> Result<WorkspaceHandle, StudioError> {
            Ok(WorkspaceHandle {
                handle_id: format!("research-{}", req.workspace_id),
                effective_cwd: req.root_path,
                isolation_ref: "lease".into(),
            })
        }

        async fn release_workspace(&self, _handle_id: &str) -> Result<(), StudioError> {
            Ok(())
        }
    }

    struct CustomMediaDriver {
        descriptor: DriverDescriptor,
    }

    #[async_trait]
    impl MediaDriver for CustomMediaDriver {
        fn descriptor(&self) -> &DriverDescriptor {
            &self.descriptor
        }

        fn default_base_url(&self, _op: Operation) -> &str {
            "https://custom-media.invalid"
        }

        async fn submit(
            &self,
            _http: &HttpClient,
            _req: &MediaDriverRequest,
        ) -> Result<MediaDriverResult, DriverError> {
            Ok(MediaDriverResult {
                state: JobState::Succeeded,
                remote_job_id: None,
                handle: None,
                assets: vec![],
                warnings: vec![],
                error: None,
                info: serde_json::Value::Null,
            })
        }

        async fn poll(
            &self,
            _http: &HttpClient,
            _job: &RemoteJob,
        ) -> Result<MediaDriverResult, DriverError> {
            Ok(MediaDriverResult {
                state: JobState::Succeeded,
                remote_job_id: None,
                handle: None,
                assets: vec![],
                warnings: vec![],
                error: None,
                info: serde_json::Value::Null,
            })
        }
    }

    let base = temp_dir("third-studio");
    let data = base.join("data");
    let ws_root = base.join("ws");
    std::fs::create_dir_all(&ws_root).unwrap();
    let db_path = data.join("meridian.sqlite");

    let make_custom_driver = || {
        Arc::new(CustomMediaDriver {
            descriptor: DriverDescriptor {
                id: "custom_ninth".into(),
                label: "Custom Ninth".into(),
                description: Some("Host-registered 9th media driver".into()),
                categories: vec!["image".into()],
                supports: std::collections::BTreeMap::new(),
                fields: vec![],
                default_models: std::collections::BTreeMap::new(),
                supports_managed_voice: false,
                inline_assets: false,
            },
        }) as Arc<dyn MediaDriver>
    };

    {
        let app = MeridianApp::open_at(
            db_path.clone(),
            VideoWorkerConfig::default(),
            AppOptions {
                data_dir: Some(data.clone()),
                extra_studios: vec![Arc::new(ResearchStudio::new())],
                extra_role_tools: std::collections::HashMap::from([(
                    ("research".into(), "analyst".into()),
                    std::collections::HashSet::from(["research_note".into()]),
                )]),
                extra_media_drivers: vec![make_custom_driver()],
                extra_llm_protocols: vec![(
                    "research_wire_v1".into(),
                    os_runtime::wire::WireFamily::OpenaiCompletions,
                )],
                extra_cli_protocol_descriptors: vec![os_pool::CliProtocolDescriptor {
                    id: "research_cli_v1".into(),
                    display_name: "Research CLI".into(),
                    transport: "stdio_jsonrpc".into(),
                    is_builtin: false,
                }],
                ..Default::default()
            },
        )
        .unwrap();

        let boot = app.get_bootstrap_state().await.unwrap();
        let research_desc = boot
            .studio_descriptors
            .iter()
            .find(|d| d.manifest.id == "research")
            .expect("BootstrapState must include third studio descriptor");
        assert!(research_desc.capabilities.supports_browser_session);
        assert_eq!(
            research_desc.capabilities.extra,
            serde_json::json!({ "citation_graph": true })
        );
        assert!(boot.media_driver_descriptors.len() >= 9);
        assert!(
            boot.media_driver_descriptors
                .iter()
                .any(|d| d.id == "custom_ninth")
        );
        assert!(!boot.cli_presets.is_empty());
        for builtin_llm in os_pool::builtin_llm_protocol_descriptors() {
            assert!(
                boot.llm_protocol_descriptors.contains(&builtin_llm),
                "BootstrapState missing builtin LLM protocol `{}`",
                builtin_llm.id
            );
        }
        assert!(
            boot.llm_protocol_descriptors
                .iter()
                .any(|d| d.id == "research_wire_v1" && !d.is_builtin)
        );
        for builtin_cli in os_pool::builtin_cli_protocol_descriptors() {
            assert!(
                boot.cli_protocol_descriptors.contains(&builtin_cli),
                "BootstrapState missing builtin CLI protocol `{}`",
                builtin_cli.id
            );
        }
        assert!(
            boot.cli_protocol_descriptors
                .iter()
                .any(|d| d.id == "research_cli_v1" && !d.is_builtin)
        );

        let ws = app
            .register_workspace("research", &ws_root.to_string_lossy(), None)
            .await
            .unwrap();
        let dept = app
            .upsert_department(crate::dto::UpsertDepartmentRequest {
                id: Some("dept_res".into()),
                name: "Research".into(),
                description: "".into(),
                sort_order: Some(0),
            })
            .await
            .unwrap();
        let emp = app
            .upsert_employee(crate::dto::UpsertEmployeeRequest {
                id: Some("emp_res".into()),
                department_id: dept.id,
                name: "Analyst".into(),
                persona_prompt: "".into(),
                avatar_kind: "orb".into(),
                role_id: "analyst".into(),
                method_id: None,
                combo_hub_id: None,
                model_hub: None,
                workspace_id: Some(ws.id.clone()),
                view_kind: crate::dto::EmployeeViewKind::from("research"),
                sort_order: Some(0),
            })
            .await
            .unwrap();
        assert_eq!(emp.view_kind.as_str(), "research");

        let method = app
            .upsert_unified_method(crate::dto::UpsertUnifiedMethodRequest {
                id: Some("method_research".into()),
                scope: "research".into(),
                title: "Literature Review".into(),
                summary: None,
                steps_json: serde_json::json!([
                    { "id": "scan", "title": "Scan", "owner_role": "analyst" }
                ]),
                gates_json: None,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(method.scope, "research");

        let thr = app
            .create_thread(CreateThreadSpec {
                workspace_id: ws.id.clone(),
                studio_id: "research".into(),
                role_id: "analyst".into(),
                title: "Research Thread".into(),
                track: ExecutionTrack::Native {
                    pool_id: "api".into(),
                    model: "gpt-5.4".into(),
                    reasoning_effort: None,
                },
                employee_id: Some("emp_res".into()),
                parent_thread_id: None,
                combo_hub_id: None,
                usage_priority: None,
                usage_priority_explicit: None,
                pinned_pool_id: None,
            })
            .await
            .unwrap();

        let out = app
            .studio_call_tool(
                "research",
                StudioSessionCtx {
                    studio_id: "research".into(),
                    workspace_id: ws.id,
                    root_path: ws_root.clone(),
                    thread_id: thr.thread_id,
                    role_id: "analyst".into(),
                    focus_json: None,
                },
                ToolCall {
                    call_id: "call_res_1".into(),
                    name: "research_note".into(),
                    arguments: serde_json::json!({ "topic": "extensibility" }),
                },
            )
            .await
            .unwrap();
        assert!(out.ok);
        assert_eq!(out.content[0]["recorded"], "extensibility");
        let _ = app.shutdown().await;
    }

    // Reopen persisted SQLite DB and verify employee view_kind + method survived.
    let reopened = MeridianApp::open_at(
        db_path,
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            extra_studios: vec![Arc::new(ResearchStudio::new())],
            extra_media_drivers: vec![make_custom_driver()],
            ..Default::default()
        },
    )
    .unwrap();
    let boot = reopened.get_bootstrap_state().await.unwrap();
    let emp = boot
        .employees
        .iter()
        .find(|e| e.id == "emp_res")
        .expect("research employee must persist across reopen");
    assert_eq!(emp.view_kind.as_str(), "research");
    assert!(
        boot.threads
            .iter()
            .any(|t| t.studio_id == "research" && t.employee_id.as_deref() == Some("emp_res"))
    );

    let _ = reopened.shutdown().await;
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn app_extra_media_drivers_execute_end_to_end_through_video_studio_bridge() {
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use studio_video_drivers::{
        AssetKind, DriverDescriptor, DriverError, GeneratedAsset, HttpClient, JobState,
        MediaDriver, MediaDriverRequest, MediaDriverResult, Operation, RemoteJob,
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    struct NinthAppDriver {
        descriptor: DriverDescriptor,
        default_url: String,
    }

    #[async_trait]
    impl MediaDriver for NinthAppDriver {
        fn descriptor(&self) -> &DriverDescriptor {
            &self.descriptor
        }

        fn default_base_url(&self, _op: Operation) -> &str {
            &self.default_url
        }

        async fn submit(
            &self,
            http: &HttpClient,
            req: &MediaDriverRequest,
        ) -> Result<MediaDriverResult, DriverError> {
            let reply = http.submit_json(&["ninth-app"], &req.args).await?;
            let bytes = reply["payload"]
                .as_str()
                .unwrap_or("ok")
                .as_bytes()
                .to_vec();
            Ok(MediaDriverResult {
                state: JobState::Succeeded,
                remote_job_id: Some("app_ninth_1".into()),
                handle: Some("app_ninth_1".into()),
                assets: vec![GeneratedAsset {
                    kind: AssetKind::Image,
                    mime: Some("image/png".into()),
                    ext: Some(".png".into()),
                    media: None,
                    url: None,
                    data: Some(bytes),
                    remote_id: None,
                }],
                warnings: vec![],
                error: None,
                info: serde_json::Value::Null,
            })
        }

        async fn poll(
            &self,
            _http: &HttpClient,
            _job: &RemoteJob,
        ) -> Result<MediaDriverResult, DriverError> {
            Ok(MediaDriverResult {
                state: JobState::Succeeded,
                remote_job_id: None,
                handle: None,
                assets: vec![],
                warnings: vec![],
                error: None,
                info: serde_json::Value::Null,
            })
        }
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let base_url = format!("http://127.0.0.1:{port}");
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_srv = hits.clone();
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let hits_req = hits_srv.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]);
                hits_req.fetch_add(1, Ordering::SeqCst);
                let body = if head.starts_with("POST /ninth-app ") {
                    r#"{"payload":"ninth-image-bytes"}"#
                } else {
                    r#"{"ok":true}"#
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });

    let data = temp_dir("ninth-bridge-data");
    let ws_root = temp_dir("ninth-bridge-ws");
    std::fs::create_dir_all(&ws_root).unwrap();

    let driver = Arc::new(NinthAppDriver {
        descriptor: DriverDescriptor {
            id: "app_ninth_driver".into(),
            label: "App Ninth Driver".into(),
            description: Some("End-to-end 9th driver through MeridianApp".into()),
            categories: vec!["image".into()],
            supports: BTreeMap::from([("generate_image".into(), vec!["prompt".into()])]),
            fields: vec![],
            default_models: BTreeMap::from([("image".into(), vec!["ninth-model".into()])]),
            supports_managed_voice: false,
            inline_assets: true,
        },
        default_url: base_url.clone(),
    }) as Arc<dyn MediaDriver>;

    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            allow_local_test_endpoint: true,
            extra_media_drivers: vec![driver],
            ..Default::default()
        },
    )
    .unwrap();

    let ws = app
        .register_workspace("video", &ws_root.to_string_lossy(), None)
        .await
        .unwrap();
    let thr = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id.clone(),
            studio_id: "video".into(),
            role_id: "director".into(),
            title: "Ninth Driver Test".into(),
            track: ExecutionTrack::Native {
                pool_id: "pool_app_ninth".into(),
                model: "ninth-model".into(),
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

    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_app_ninth".into(),
        pool_id: "pool_app_ninth".into(),
        endpoint_kind: EndpointKind::MediaDriver {
            driver_id: "app_ninth_driver".into(),
            base_url: Some(base_url.clone()),
        },
        credential_ref: "cred_app_ninth".into(),
        models: vec!["ninth-model".into()],
        weight: Some(100),
        max_concurrency: Some(2),
        enabled: Some(true),
        secret: Some("sk-ninth".into()),
    })
    .await
    .unwrap();

    let (probe_code, _) = app
        .video_studio()
        .probe_media_endpoint("app_ninth_driver", Some(&base_url), Some("sk-ninth"))
        .await
        .unwrap();
    assert_eq!(probe_code, 200);

    let out = app
        .studio_call_tool(
            "video",
            StudioSessionCtx {
                studio_id: "video".into(),
                workspace_id: ws.id,
                root_path: ws_root.clone(),
                thread_id: thr.thread_id,
                role_id: "director".into(),
                focus_json: None,
            },
            ToolCall {
                call_id: "call_app_ninth".into(),
                name: "vw_generate_image".into(),
                arguments: serde_json::json!({
                    "prompt": "ninth driver artwork",
                    "output_rel_path": "assets/app_ninth.png",
                    "driver_id": "app_ninth_driver"
                }),
            },
        )
        .await
        .unwrap();
    assert!(out.ok, "{:?}", out.content);
    assert_eq!(out.content[0]["driver_id"], "app_ninth_driver");
    assert_eq!(
        std::fs::read(ws_root.join("assets/app_ninth.png")).unwrap(),
        b"ninth-image-bytes"
    );
    assert_eq!(hits.load(Ordering::SeqCst), 2);

    server.abort();
    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}
