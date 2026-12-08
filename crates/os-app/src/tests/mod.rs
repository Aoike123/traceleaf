use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;

use os_db::{Thread as DbThread, Workspace as DbWorkspace};

use os_governance::{AttentionItem, AttentionKind, AttentionQueue, LeaseManager};

use os_pool::{EndpointKind, LlmProtocol, PoolEndpoint};

use os_runtime::{
    CreateThreadSpec, ExecutionTrack, TurnFinishStatus, TurnInput,
    wire::{WireBody, WireError, WireRequest, WireTransport},
};

use os_studio_sdk::{
    ConcurrencyMode, PrepareWorkspaceReq, StudioContextBlock, StudioError, StudioManifest,
    StudioPlugin, StudioSessionCtx, ToolCall, ToolDef, ToolResult, WorkspaceHandle,
};

use serde_json::{Value, json};

use studio_video_bridge::{RenderJobSpec, RenderRunner, VideoWorkerConfig};

use tokio::sync::Notify;

use tokio_util::sync::CancellationToken;

use uuid::Uuid;

use crate::{
    AppOptions, BrowserDriver, BrowserNavigationOutput, MeridianApp,
    browser_service::HostChromiumBrowserDriver,
    dto::{PlaybookLaunchRequest, RolloutAction, UpsertPoolEndpointRequest},
    error::AppError,
};

struct MockBrowserDriver {
    frame_data_url: Option<String>,
}

impl MockBrowserDriver {
    fn blank() -> Arc<dyn BrowserDriver> {
        Arc::new(Self {
            frame_data_url: None,
        })
    }

    fn with_pixel() -> Arc<dyn BrowserDriver> {
        Arc::new(Self {
            frame_data_url: Some(format!("data:image/png;base64,{PIXEL_PNG}")),
        })
    }
}

#[async_trait]
impl BrowserDriver for MockBrowserDriver {
    async fn navigate(
        &self,
        _thread_id: &str,
        url: &str,
    ) -> Result<BrowserNavigationOutput, AppError> {
        Ok(BrowserNavigationOutput {
            final_url: url.to_owned(),
            title: format!("Mock {url}"),
            frame_data_url: self.frame_data_url.clone(),
            frame_width: 1,
            frame_height: 1,
        })
    }
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "meridian-os-app-{name}-{}",
        Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

struct FakeRenderRunner {
    started: Arc<Notify>,
    block: bool,
}

#[async_trait]
impl RenderRunner for FakeRenderRunner {
    async fn run(
        &self,
        spec: &RenderJobSpec,
        cancel: &CancellationToken,
    ) -> Result<String, String> {
        self.started.notify_waiters();
        if self.block {
            cancel.cancelled().await;
            return Err("cancelled".into());
        }
        let target = PathBuf::from(&spec.root_path).join(&spec.output_rel_path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&target, b"fake-mp4").map_err(|e| e.to_string())?;
        Ok(target.to_string_lossy().into_owned())
    }
}

#[derive(Default)]
struct ScriptedTransport {
    requests: Mutex<Vec<Value>>,
}

struct OnceBody(Option<Vec<u8>>);

#[async_trait]
impl WireBody for OnceBody {
    async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>, WireError> {
        Ok(self.0.take())
    }
}

#[async_trait]
impl WireTransport for ScriptedTransport {
    async fn send(&self, request: WireRequest) -> Result<Box<dyn WireBody>, WireError> {
        self.requests.lock().unwrap().push(request.body);
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5}}\n\n",
            "data: [DONE]\n\n"
        );
        Ok(Box::new(OnceBody(Some(sse.as_bytes().to_vec()))))
    }
}

fn register_workspace_and_thread(
    app: &MeridianApp,
    ws_id: &str,
    th_id: &str,
    root: &std::path::Path,
) {
    if app.db().workspace(ws_id).unwrap().is_none() {
        app.db()
            .insert_workspace(&DbWorkspace {
                id: ws_id.into(),
                studio_id: "video".into(),
                root_path: root.to_string_lossy().into_owned(),
                display_name: ws_id.into(),
                fingerprint: None,
                created_at_ms: 1,
                last_opened_ms: 1,
            })
            .unwrap();
    }
    app.db()
        .insert_thread(&DbThread {
            id: th_id.into(),
            workspace_id: ws_id.into(),
            studio_id: "video".into(),
            parent_thread_id: None,
            role_id: "director".into(),
            title: th_id.into(),
            active_leaf_id: None,
            track_json: serde_json::to_string(&ExecutionTrack::Native {
                pool_id: "api".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            })
            .unwrap(),
            ext_session_id: None,
            isolation_ref: None,
            status: "idle".into(),
            archived: false,
            created_at_ms: 1,
            updated_at_ms: 1,
            combo_hub_id: None,
            employee_id: None,
            usage_priority_json: r#"{"mode":"matrix"}"#.into(),
            usage_priority_explicit: false,
            pinned_pool_id: None,
        })
        .unwrap();
}

struct DesignStudio {
    root: PathBuf,
}

#[async_trait]
impl StudioPlugin for DesignStudio {
    fn manifest(&self) -> StudioManifest {
        StudioManifest {
            id: "design".into(),
            label: "Design".into(),
            icon: "brush".into(),
            concurrency_mode: ConcurrencyMode::ResourceLease,
            cost_unit_label: None,
        }
    }

    fn normalize_lease_key(
        &self,
        root: &std::path::Path,
        key: &str,
    ) -> Result<String, StudioError> {
        assert_eq!(root, self.root);
        Ok(key.to_ascii_lowercase())
    }

    fn validate_asset(&self, category: &str, payload: &Value) -> Result<(), StudioError> {
        assert_eq!(category, "voice");
        assert_eq!(payload["title"], "Narration");
        Err(StudioError::Validation("design rejects narration".into()))
    }

    async fn list_tools(&self, _: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
        Ok(vec![ToolDef {
            name: "publish_cover".into(),
            description: "Publish the cover".into(),
            parameters_schema: json!({"type": "object"}),
            is_write: true,
            is_concurrency_safe: false,
        }])
    }

    fn resolve_lease_keys(&self, _: &str, _: &Value) -> Vec<String> {
        vec!["Board:Cover".into(), "board:cover".into()]
    }

    async fn call_tool(
        &self,
        _: &StudioSessionCtx,
        _: ToolCall,
    ) -> Result<ToolResult, StudioError> {
        Ok(ToolResult {
            ok: true,
            ..Default::default()
        })
    }

    async fn render_context(
        &self,
        _: &StudioSessionCtx,
    ) -> Result<StudioContextBlock, StudioError> {
        unreachable!()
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

const PIXEL_PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGMwdgkFAAF6AM0Ec3WuAAAAAElFTkSuQmCC";

fn voice_asset(id: &str, title: &str) -> crate::dto::UpsertGlobalAssetRequest {
    crate::dto::UpsertGlobalAssetRequest {
        id: Some(id.into()),
        category: crate::dto::GlobalAssetCategory::Voice,
        title: title.into(),
        pack: "voice".into(),
        summary: String::new(),
        source_rel_path: None,
        preview_url: None,
        tags: vec![],
        duration_sec: None,
        metadata_json: None,
    }
}

#[path = "../config_arbitration_tests/mod.rs"]
mod config_arbitration_tests;

mod bootstrap_and_catalog;

mod workspace_and_paths;

mod org_and_employees;

mod routing_and_tracks;

mod governance_and_attention;

mod cleanup;

mod leases_and_security;

mod pools_and_endpoints;

mod browser_sessions;

mod assets_and_templates;

mod config_and_tracks;

mod quota_and_cycles;

mod turns_and_telemetry;

mod plugins_and_media;

mod hygiene_and_contracts;

mod leases_and_cleanup;
