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

mod media_drivers;

mod studios_and_transports;

mod schema_and_contracts;
