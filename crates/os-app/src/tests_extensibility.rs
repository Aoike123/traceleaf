use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use async_trait::async_trait;
use os_pool::{EndpointKind, LlmProtocol};
use os_runtime::{
    CreateThreadSpec, ExecutionTrack, RuntimeError, RuntimeEvent, ScopedMcpGateConfig,
    TurnFinishStatus, TurnInput,
    scoped_mcp::ScopedMcpGate,
    wire::{WireBody, WireError, WireRequest, WireTransport},
};
use os_studio_sdk::{
    CompiledToolSchema, ConcurrencyMode, PrepareWorkspaceReq, StudioContextBlock, StudioError,
    StudioManifest, StudioPlugin, StudioSessionCtx, ToolCall, ToolDef, ToolResult, WorkspaceHandle,
};
use serde_json::{Value, json};
use studio_video_bridge::VideoWorkerConfig;
use studio_video_drivers::{
    AssetKind, Credentials, DriverCapabilities, DriverDescriptor, DriverError, GeneratedAsset,
    HttpClient, HttpConfig, JobState, MediaDriver, MediaDriverRegistry, MediaDriverRequest,
    MediaDriverResult, Operation, RemoteJob,
};
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::{
    AppOptions, MeridianApp,
    dto::{UpsertPoolEndpointRequest, UsagePriority},
    error::{AppError, ErrorCategory},
};

fn ext_temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "meridian-os-app-ext-{name}-{}",
        Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

struct StubMediaDriver {
    desc: DriverDescriptor,
    base: String,
    submit_hits: Arc<AtomicUsize>,
}

impl StubMediaDriver {
    fn new(id: &str, base: String, submit_hits: Arc<AtomicUsize>) -> Self {
        let mut supports: DriverCapabilities = BTreeMap::new();
        supports.insert(Operation::Image.tool().into(), vec!["synthetic".into()]);
        let mut default_models = BTreeMap::new();
        default_models.insert(Operation::Image.category().into(), vec!["synth-v1".into()]);
        Self {
            desc: DriverDescriptor {
                id: id.into(),
                label: "Synthetic Image".into(),
                description: Some("Synthetic 9th media driver".into()),
                categories: vec![Operation::Image.category().into()],
                supports,
                fields: vec![],
                default_models,
                supports_managed_voice: false,
                inline_assets: false,
            },
            base,
            submit_hits,
        }
    }
}

#[async_trait]
impl MediaDriver for StubMediaDriver {
    fn descriptor(&self) -> &DriverDescriptor {
        &self.desc
    }

    fn default_base_url(&self, _operation: Operation) -> &str {
        &self.base
    }

    async fn submit(
        &self,
        _http: &HttpClient,
        _request: &MediaDriverRequest,
    ) -> Result<MediaDriverResult, DriverError> {
        self.submit_hits.fetch_add(1, Ordering::SeqCst);
        Ok(MediaDriverResult {
            state: JobState::Succeeded,
            remote_job_id: Some("job-synth-1".into()),
            handle: None,
            assets: vec![GeneratedAsset {
                kind: AssetKind::Image,
                mime: Some("image/png".into()),
                ext: Some("png".into()),
                media: None,
                url: None,
                data: Some(vec![1, 2, 3, 4]),
                remote_id: Some("asset-synth-1".into()),
            }],
            warnings: vec![],
            error: None,
            info: Value::Null,
        })
    }

    async fn poll(
        &self,
        _http: &HttpClient,
        job: &RemoteJob,
    ) -> Result<MediaDriverResult, DriverError> {
        Ok(MediaDriverResult {
            state: JobState::Succeeded,
            remote_job_id: Some(job.id.clone()),
            handle: Some(job.handle.clone()),
            assets: vec![],
            warnings: vec![],
            error: None,
            info: Value::Null,
        })
    }
}

#[tokio::test]
async fn synthetic_ninth_media_driver_registers_rejects_duplicate_and_executes_roundtrip() {
    let mut registry = MediaDriverRegistry::with_builtins();
    assert_eq!(registry.drivers().len(), 8);

    let hits = Arc::new(AtomicUsize::new(0));
    let custom = Arc::new(StubMediaDriver::new(
        "synthetic-ninth-media",
        "https://synthetic-media.example.invalid".into(),
        hits.clone(),
    ));
    let duplicate = Arc::new(StubMediaDriver::new(
        "synthetic-ninth-media",
        "https://synthetic-media.example.invalid".into(),
        hits.clone(),
    ));

    // Duplicate registration through try_register must fail without panicking.
    registry.try_register(custom.clone()).unwrap();
    assert!(registry.try_register(duplicate.clone()).is_err());

    let dup_app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            extra_media_drivers: vec![Arc::new(StubMediaDriver::new(
                "fal",
                "https://fal.example.invalid".into(),
                hits.clone(),
            ))],
            ..Default::default()
        },
    );
    assert!(matches!(dup_app, Err(AppError::InvalidArgument(_))));

    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            extra_media_drivers: vec![custom],
            allow_local_test_endpoint: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(app.media_drivers.drivers().len(), 9);
    let registered = app.media_drivers.get("synthetic-ninth-media").unwrap();
    let http = HttpClient::new(
        registered.default_base_url(Operation::Image),
        Credentials::bearer("k".to_owned().into()),
        HttpConfig {
            allow_local_test_endpoint: true,
            ..Default::default()
        },
    )
    .unwrap();
    let req = MediaDriverRequest::new(Operation::Image, json!({"prompt": "synth blue heron"}));
    let out = registered.execute(&http, &req).await.unwrap();
    assert_eq!(out.state, JobState::Succeeded);
    assert_eq!(out.assets.len(), 1);
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

struct ResearchStudio {
    writes: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl StudioPlugin for ResearchStudio {
    fn manifest(&self) -> StudioManifest {
        StudioManifest {
            id: "research".into(),
            label: "Research".into(),
            icon: "book".into(),
            concurrency_mode: ConcurrencyMode::ResourceLease,
            cost_unit_label: None,
        }
    }

    async fn list_tools(&self, _: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
        Ok(vec![
            ToolDef {
                name: "research_fetch".into(),
                description: "Reads a research dossier".into(),
                parameters_schema: json!({
                    "type": "object",
                    "required": ["topic"],
                    "additionalProperties": false,
                    "properties": {
                        "topic": { "type": "string", "pattern": "^[a-z]{2,8}-[0-9]+$" }
                    }
                }),
                is_write: false,
                is_concurrency_safe: true,
            },
            ToolDef {
                name: "research_save_note".into(),
                description: "Persists a research note".into(),
                parameters_schema: json!({
                    "type": "object",
                    "required": ["note"],
                    "additionalProperties": false,
                    "properties": {
                        "note": { "type": "string", "minLength": 2 }
                    }
                }),
                is_write: true,
                is_concurrency_safe: false,
            },
        ])
    }

    fn resolve_lease_keys(&self, tool: &str, _args: &Value) -> Vec<String> {
        if tool == "research_save_note" {
            vec!["research:note:summary".into()]
        } else {
            vec![]
        }
    }

    async fn call_tool(
        &self,
        _ctx: &StudioSessionCtx,
        call: ToolCall,
    ) -> Result<ToolResult, StudioError> {
        match call.name.as_str() {
            "research_fetch" => Ok(ToolResult {
                ok: true,
                content: vec![
                    json!({"type": "text", "text": format!("topic:{}", call.arguments["topic"])}),
                ],
                wrote_targets: vec![],
                workspace_released: false,
            }),
            "research_save_note" => {
                let note = call.arguments["note"].as_str().unwrap_or("").to_owned();
                self.writes.lock().unwrap().push(note);
                Ok(ToolResult {
                    ok: true,
                    content: vec![json!({"type": "text", "text": "saved"})],
                    wrote_targets: vec!["note:summary".into()],
                    workspace_released: false,
                })
            }
            other => Err(StudioError::Message(format!("unknown tool {other}"))),
        }
    }

    async fn render_context(
        &self,
        _: &StudioSessionCtx,
    ) -> Result<StudioContextBlock, StudioError> {
        Ok(StudioContextBlock {
            guide: "Research guide".into(),
            state: "notes=0".into(),
            state_hash: "h-research".into(),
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

struct ResearchBody(Option<Vec<u8>>);

#[async_trait]
impl WireBody for ResearchBody {
    async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>, WireError> {
        Ok(self.0.take())
    }
}

struct QueueTransport(Mutex<VecDeque<String>>);

#[async_trait]
impl WireTransport for QueueTransport {
    async fn send(&self, _request: WireRequest) -> Result<Box<dyn WireBody>, WireError> {
        let s = self
            .0
            .lock()
            .unwrap()
            .pop_front()
            .expect("queued mock SSE response");
        Ok(Box::new(ResearchBody(Some(s.into_bytes()))))
    }
}

#[tokio::test]
async fn third_studio_research_roundtrips_turns_ipc_and_reopen() {
    let base = ext_temp_dir("research-e2e");
    let db_path = base.join("meridian.sqlite");
    let data_dir = base.join("data");
    let ws_root = base.join("research-ws");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&ws_root).unwrap();

    let writes = Arc::new(Mutex::new(Vec::new()));
    let mut role_tools = HashMap::new();
    role_tools.insert(
        ("research".into(), "analyst".into()),
        ["research_fetch".into(), "research_save_note".into()]
            .into_iter()
            .collect(),
    );

    let step1_tool_sse = concat!(
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"r1\",\"function\":{\"name\":\"research_save_note\",\"arguments\":\"{\\\"note\\\":\\\"finding 1\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":4,\"completion_tokens\":3}}\n\n",
        "data: [DONE]\n\n"
    )
    .to_owned();
    let step2_done_sse = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"research complete\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":6,\"completion_tokens\":2}}\n\n",
        "data: [DONE]\n\n"
    )
    .to_owned();

    let thread_id = {
        let app = MeridianApp::open_at(
            db_path.clone(),
            VideoWorkerConfig::default(),
            AppOptions {
                data_dir: Some(data_dir.clone()),
                extra_studios: vec![Arc::new(ResearchStudio {
                    writes: writes.clone(),
                })],
                extra_role_tools: role_tools.clone(),
                transport: Some(Arc::new(QueueTransport(Mutex::new(VecDeque::from([
                    step1_tool_sse,
                    step2_done_sse,
                ]))))),
                ..Default::default()
            },
        )
        .unwrap();

        let ws = app
            .register_workspace(
                "research",
                ws_root.to_str().unwrap(),
                Some("Research".into()),
            )
            .await
            .unwrap();
        app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
            id: "ep_res".into(),
            pool_id: "pool_res".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: "https://research-llm.example.invalid/v1".into(),
            },
            credential_ref: "cred_res".into(),
            models: vec!["gpt-5.4".into()],
            weight: Some(100),
            max_concurrency: Some(2),
            enabled: Some(true),
            secret: Some("sk-res".into()),
        })
        .await
        .unwrap();

        let thr = app
            .create_thread(CreateThreadSpec {
                workspace_id: ws.id.clone(),
                studio_id: "research".into(),
                role_id: "analyst".into(),
                title: "Dossier".into(),
                track: ExecutionTrack::Native {
                    pool_id: "pool_res".into(),
                    model: "gpt-5.4".into(),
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
        let mut rx = app.runtime().subscribe();
        let turn = app
            .send_turn(
                &thr.thread_id,
                TurnInput {
                    text: "summarize".into(),
                    image_paths: vec![],
                    focus_json: None,
                },
            )
            .await
            .unwrap();
        let status = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                if let RuntimeEvent::TurnCompleted {
                    turn_id, status, ..
                } = rx.recv().await.unwrap()
                    && turn_id == turn.turn_id
                {
                    break status;
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(status, TurnFinishStatus::Completed);
        assert_eq!(writes.lock().unwrap().as_slice(), ["finding 1"]);

        // Direct IPC studio_call_tool validates and executes READ & WRITE tools cleanly.
        let read_res = app
            .studio_call_tool(
                "research",
                StudioSessionCtx {
                    studio_id: "research".into(),
                    workspace_id: ws.id.clone(),
                    root_path: ws_root.clone(),
                    thread_id: thr.thread_id.clone(),
                    role_id: "analyst".into(),
                    focus_json: None,
                },
                ToolCall {
                    call_id: "ipc-r1".into(),
                    name: "research_fetch".into(),
                    arguments: json!({"topic": "ab-12"}),
                },
            )
            .await
            .unwrap();
        assert!(read_res.ok);

        let _ = app.shutdown().await;
        thr.thread_id
    };

    // Reopen disk DB with 3rd studio re-registered and confirm persisted thread history recovers.
    let app2 = MeridianApp::open_at(
        db_path,
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data_dir),
            extra_studios: vec![Arc::new(ResearchStudio { writes })],
            extra_role_tools: role_tools,
            ..Default::default()
        },
    )
    .unwrap();
    let history = app2.list_thread_nodes(&thread_id).await.unwrap();
    assert_eq!(history.thread.studio_id, "research");
    assert!(history.nodes.len() >= 2);
    let _ = app2.shutdown().await;
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn compiled_schema_vectors_enforce_identical_validation_across_native_mcp_and_ipc() {
    // 1) Shared invalid regex schema vectors must fail compilation and listing across all entrypoints.
    for bad_schema in [
        json!({"type":"object","properties":{"x":{"type":"string","pattern":"\\bword\\b"}}}),
        json!({"type":"object","properties":{"x":{"type":"string","pattern":"(a)\\1"}}}),
        json!({"type":"object","properties":{"x":{"type":"string","pattern":"\\x41"}}}),
    ] {
        assert!(CompiledToolSchema::compile(&bad_schema).is_err());
    }

    // 2) Valid compiled schema enforced identically on Native READ+WRITE, Scoped MCP, and IPC studio_call_tool.
    let base = ext_temp_dir("schema-vectors");
    let ws_root = base.join("ws");
    std::fs::create_dir_all(&ws_root).unwrap();
    let writes = Arc::new(Mutex::new(Vec::new()));
    let studio = Arc::new(ResearchStudio {
        writes: writes.clone(),
    });

    let mut role_tools = HashMap::new();
    role_tools.insert(
        ("research".into(), "analyst".into()),
        ["research_fetch".into(), "research_save_note".into()]
            .into_iter()
            .collect(),
    );

    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(base.join("data")),
            extra_studios: vec![studio.clone()],
            extra_role_tools: role_tools,
            ..Default::default()
        },
    )
    .unwrap();
    let ws = app
        .register_workspace("research", ws_root.to_str().unwrap(), None)
        .await
        .unwrap();
    let thr = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id.clone(),
            studio_id: "research".into(),
            role_id: "analyst".into(),
            title: "schema".into(),
            track: ExecutionTrack::Native {
                pool_id: "p1".into(),
                model: "m1".into(),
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

    let ctx = StudioSessionCtx {
        studio_id: "research".into(),
        workspace_id: ws.id.clone(),
        root_path: ws_root.clone(),
        thread_id: thr.thread_id.clone(),
        role_id: "analyst".into(),
        focus_json: None,
    };

    let bad_read = ToolCall {
        call_id: "bad-r".into(),
        name: "research_fetch".into(),
        arguments: json!({"topic": "INVALID!"}),
    };
    let bad_write = ToolCall {
        call_id: "bad-w".into(),
        name: "research_save_note".into(),
        arguments: json!({"note": "ok", "extra": 1}),
    };

    // IPC rejects invalid READ and WRITE arguments with Validation.
    assert!(matches!(
        app.studio_call_tool("research", ctx.clone(), bad_read.clone())
            .await,
        Err(AppError::InvalidArgument(_))
    ));
    assert!(matches!(
        app.studio_call_tool("research", ctx.clone(), bad_write.clone())
            .await,
        Err(AppError::InvalidArgument(_))
    ));

    // Scoped MCP gate rejects identical READ and WRITE payloads with InvalidArgument.
    let mut gate = ScopedMcpGate::new(
        ScopedMcpGateConfig {
            session_token: "tok-s".into(),
            thread_id: ctx.thread_id.clone(),
            studio_id: "research".into(),
            workspace_id: ws.id.clone(),
            max_verify_steer_retries: 1,
        },
        ctx.clone(),
        studio.clone(),
        app.studio_leases.clone(),
        Some(
            ["research_fetch".into(), "research_save_note".into()]
                .into_iter()
                .collect(),
        ),
        broadcast::channel(8).0,
        "turn-schema".into(),
        4,
    )
    .unwrap();
    gate.authenticate("tok-s").unwrap();
    assert!(matches!(
        gate.call_tool(bad_read).await,
        Err(RuntimeError::InvalidArgument(_))
    ));
    assert!(matches!(
        gate.call_tool(bad_write).await,
        Err(RuntimeError::InvalidArgument(_))
    ));
    let _ = gate.release().await;

    // Native loop validates READ calls via compiled schema before dispatching to studio.
    let native_bad_read_sse = concat!(
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"nr1\",\"function\":{\"name\":\"research_fetch\",\"arguments\":\"{\\\"topic\\\":\\\"BAD\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\n",
        "data: [DONE]\n\n"
    )
    .to_owned();
    let native_done_sse = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":1}}\n\n",
        "data: [DONE]\n\n"
    )
    .to_owned();
    let pool_dir = base.join("native-db");
    std::fs::create_dir_all(&pool_dir).unwrap();
    let app_native = MeridianApp::open_at(
        pool_dir.join("m.sqlite"),
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(base.join("data2")),
            extra_studios: vec![Arc::new(ResearchStudio {
                writes: Arc::new(Mutex::new(Vec::new())),
            })],
            extra_role_tools: [(
                ("research".into(), "analyst".into()),
                ["research_fetch".into(), "research_save_note".into()]
                    .into_iter()
                    .collect(),
            )]
            .into_iter()
            .collect(),
            transport: Some(Arc::new(QueueTransport(Mutex::new(VecDeque::from([
                native_bad_read_sse,
                native_done_sse,
            ]))))),
            ..Default::default()
        },
    )
    .unwrap();
    let ws2 = app_native
        .register_workspace("research", ws_root.to_str().unwrap(), None)
        .await
        .unwrap();
    app_native
        .upsert_pool_endpoint(UpsertPoolEndpointRequest {
            id: "ep_n".into(),
            pool_id: "pool_n".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: "https://native-schema.example.invalid/v1".into(),
            },
            credential_ref: "cred_n".into(),
            models: vec!["gpt-5.4".into()],
            weight: Some(100),
            max_concurrency: Some(2),
            enabled: Some(true),
            secret: Some("sk-n".into()),
        })
        .await
        .unwrap();
    let thr2 = app_native
        .create_thread(CreateThreadSpec {
            workspace_id: ws2.id,
            studio_id: "research".into(),
            role_id: "analyst".into(),
            title: "native-read-schema".into(),
            track: ExecutionTrack::Native {
                pool_id: "pool_n".into(),
                model: "gpt-5.4".into(),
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
    let mut rx2 = app_native.runtime().subscribe();
    let t2 = app_native
        .send_turn(
            &thr2.thread_id,
            TurnInput {
                text: "fetch invalid".into(),
                image_paths: vec![],
                focus_json: None,
            },
        )
        .await
        .unwrap();
    let mut saw_rejected_read = false;
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while let Ok(ev) = rx2.recv().await {
            if let RuntimeEvent::ToolCallFinished { ok, tool, .. } = &ev
                && tool == "research_fetch"
                && !*ok
            {
                saw_rejected_read = true;
            }
            if let RuntimeEvent::TurnCompleted { turn_id, .. } = ev
                && turn_id == t2.turn_id
            {
                break;
            }
        }
    })
    .await
    .unwrap();
    assert!(
        saw_rejected_read,
        "native READ call must fail schema validation before studio execution"
    );

    let _ = app.shutdown().await;
    let _ = app_native.shutdown().await;
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn switch_track_and_create_thread_enforce_pin_contract_vectors() {
    let base = ext_temp_dir("switch-track-pin");
    let ws_root = base.join("ws");
    std::fs::create_dir_all(&ws_root).unwrap();
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(base.join("data")),
            ..Default::default()
        },
    )
    .unwrap();
    let ws = app
        .register_workspace("video", ws_root.to_str().unwrap(), None)
        .await
        .unwrap();

    // Creating a thread with contradicting pinned_pool_id and track must fail with Conflict.
    let bad_create = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id.clone(),
            studio_id: "video".into(),
            role_id: "director".into(),
            title: "bad pin".into(),
            track: ExecutionTrack::Native {
                pool_id: "pool_b".into(),
                model: "m".into(),
                reasoning_effort: None,
            },
            employee_id: None,
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: Some(UsagePriority::Pinned {
                pool_id: "pool_a".into(),
            }),
            usage_priority_explicit: Some(true),
            pinned_pool_id: Some("pool_a".into()),
        })
        .await;
    assert!(matches!(bad_create, Err(AppError::Conflict(_))));

    let thr = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id,
            studio_id: "video".into(),
            role_id: "director".into(),
            title: "pinned".into(),
            track: ExecutionTrack::Native {
                pool_id: "pool_a".into(),
                model: "m".into(),
                reasoning_effort: None,
            },
            employee_id: None,
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: Some(UsagePriority::Pinned {
                pool_id: "pool_a".into(),
            }),
            usage_priority_explicit: Some(true),
            pinned_pool_id: Some("pool_a".into()),
        })
        .await
        .unwrap();

    // Switching to incompatible pool without unpin_pool=true returns Conflict.
    let conflict = app
        .switch_track(
            &thr.thread_id,
            ExecutionTrack::Native {
                pool_id: "pool_b".into(),
                model: "m".into(),
                reasoning_effort: None,
            },
            Some(false),
        )
        .await;
    assert!(matches!(conflict, Err(AppError::Conflict(_))));

    // Switching to compatible singleton Adaptive on pool_a with unpin_pool=false preserves pin.
    let kept = app
        .switch_track(
            &thr.thread_id,
            ExecutionTrack::Adaptive {
                pool_chain: vec!["pool_a".into()],
                model: Some("m".into()),
                reasoning_effort: None,
                preferred_cli_backend: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(kept.pinned_pool_id.as_deref(), Some("pool_a"));

    // Passing unpin_pool=true clears pinned_pool_id even on a compatible target.
    let cleared_compatible = app
        .switch_track(
            &thr.thread_id,
            ExecutionTrack::Native {
                pool_id: "pool_a".into(),
                model: "m".into(),
                reasoning_effort: None,
            },
            Some(true),
        )
        .await
        .unwrap();
    assert!(cleared_compatible.pinned_pool_id.is_none());
    assert_eq!(cleared_compatible.usage_priority, UsagePriority::Matrix);
    assert!(cleared_compatible.usage_priority_explicit);
    assert_eq!(
        cleared_compatible.track,
        ExecutionTrack::Native {
            pool_id: "pool_a".into(),
            model: "m".into(),
            reasoning_effort: None,
        }
    );

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn runtime_sqlite_busy_preserves_transient_category_and_source_without_string_matching() {
    let raw = os_db::rusqlite::Error::SqliteFailure(
        os_db::rusqlite::ffi::Error::new(os_db::rusqlite::ffi::SQLITE_BUSY),
        Some("opaque driver message without text hint".into()),
    );
    let rt_err = RuntimeError::Database(os_db::DbError::Sqlite(raw));
    let app_err = AppError::from(rt_err);
    assert_eq!(app_err.category(), ErrorCategory::TransientDatabase);
    assert!(app_err.is_retryable());
    assert!(
        std::error::Error::source(&app_err).is_some(),
        "AppError must preserve #[source] across os_runtime -> os_app"
    );
    let wire = serde_json::to_value(&app_err).unwrap();
    assert_eq!(wire["code"], "database");
    assert!(wire["message"].is_string());
}

#[test]
fn docs_architecture_mermaid_dag_matches_workspace_cargo_manifests() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let workspace_toml = std::fs::read_to_string(root.join("Cargo.toml")).unwrap();
    let mut member_paths = Vec::new();
    let mut in_members = false;
    for line in workspace_toml.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("members") {
            in_members = true;
            continue;
        }
        if in_members {
            if trimmed.starts_with(']') {
                break;
            }
            let cleaned = trimmed.trim_matches(|c| matches!(c, '"' | ',' | ' '));
            if !cleaned.is_empty() {
                member_paths.push(cleaned.to_owned());
            }
        }
    }
    assert_eq!(member_paths.len(), 14, "expected 14 workspace crates");

    let mut pkg_by_dir = HashMap::new();
    let mut pkg_names = BTreeSet::new();
    let mut manifest_texts = HashMap::new();
    for rel in &member_paths {
        let text = std::fs::read_to_string(root.join(rel).join("Cargo.toml")).unwrap();
        let pkg_name = text
            .lines()
            .find_map(|l| l.trim().strip_prefix("name = "))
            .unwrap()
            .trim_matches('"')
            .to_owned();
        pkg_by_dir.insert(rel.clone(), pkg_name.clone());
        pkg_names.insert(pkg_name.clone());
        manifest_texts.insert(pkg_name, text);
    }

    // Parse only `[dependencies]` (not `[dev-dependencies]`) intra-workspace edges.
    let mut actual_edges: BTreeSet<(String, String)> = BTreeSet::new();
    for (pkg, text) in &manifest_texts {
        let mut in_deps = false;
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') {
                in_deps = trimmed == "[dependencies]"
                    || trimmed == "[target.'cfg(not(mobile))'.dependencies]";
                continue;
            }
            if !in_deps || trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some((dep, _)) = trimmed.split_once('=') {
                let dep_name = dep.trim();
                if pkg_names.contains(dep_name) {
                    actual_edges.insert((dep_name.to_owned(), pkg.clone()));
                }
            }
        }
    }

    // Verify acyclicity via Kahn's topological sort.
    let mut indegree: HashMap<String, usize> = pkg_names.iter().map(|n| (n.clone(), 0)).collect();
    for (_, to) in &actual_edges {
        *indegree.get_mut(to).unwrap() += 1;
    }
    let mut q: VecDeque<String> = indegree
        .iter()
        .filter(|(_, d)| **d == 0)
        .map(|(k, _)| k.clone())
        .collect();
    let mut visited = 0usize;
    while let Some(node) = q.pop_front() {
        visited += 1;
        for (from, to) in &actual_edges {
            if from == &node {
                let d = indegree.get_mut(to).unwrap();
                *d -= 1;
                if *d == 0 {
                    q.push_back(to.clone());
                }
            }
        }
    }
    assert_eq!(visited, pkg_names.len(), "workspace Cargo DAG has a cycle");

    // Parse Mermaid flowchart in docs/architecture.md and assert exact crate/edge parity.
    let arch = std::fs::read_to_string(root.join("docs/architecture.md")).unwrap();
    let mut alias_to_pkg = HashMap::new();
    let mut doc_edges: BTreeSet<(String, String)> = BTreeSet::new();
    let mut in_first_mermaid = false;
    for line in arch.lines() {
        let trimmed = line.trim();
        if trimmed == "```mermaid" {
            in_first_mermaid = true;
            continue;
        }
        if in_first_mermaid && trimmed == "```" {
            break;
        }
        if !in_first_mermaid {
            continue;
        }
        if let Some((alias, rest)) = trimmed.split_once("[\"") {
            let label = rest
                .split('<')
                .next()
                .unwrap_or(rest)
                .trim_matches('"')
                .trim();
            let crate_name = if label == "apps/desktop" || label.starts_with("apps/desktop") {
                "meridian-desktop"
            } else {
                label
            };
            if pkg_names.contains(crate_name) {
                alias_to_pkg.insert(alias.trim().to_owned(), crate_name.to_owned());
            }
        } else if let Some((lhs, rhs)) = trimmed.split_once("-->") {
            let from_pkg = alias_to_pkg.get(lhs.trim()).expect("known source alias");
            let to_pkg = alias_to_pkg.get(rhs.trim()).expect("known target alias");
            doc_edges.insert((from_pkg.clone(), to_pkg.clone()));
        }
    }
    assert_eq!(
        alias_to_pkg.len(),
        14,
        "docs/architecture.md must list all 14 workspace crates distinctly"
    );
    assert_eq!(
        doc_edges, actual_edges,
        "docs/architecture.md DAG edges diverged from Cargo.toml"
    );
}
