use super::*;
use crate::VoiceAssetSample;
use crate::runner::RenderRunner;
use async_trait::async_trait;
use std::{
    fs,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio_util::sync::CancellationToken;

fn ctx() -> StudioSessionCtx {
    StudioSessionCtx {
        studio_id: "video".into(),
        workspace_id: "ws-1".into(),
        root_path: PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        thread_id: "thr-1".into(),
        role_id: "director".into(),
        focus_json: None,
    }
}

fn scratch() -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    std::env::temp_dir().join(format!(
        "meridian-video-bridge-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

fn config(limit: usize) -> VideoWorkerConfig {
    VideoWorkerConfig {
        node_bin: "node".into(),
        worker_entry: PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../workers/video-node/src/index.ts")
            .to_string_lossy()
            .into_owned(),
        data_dir: scratch(),
        render_concurrency_limit: limit,
        render_timeout: Duration::from_secs(60),
    }
}

struct ScriptedRunner {
    calls: Arc<Mutex<Vec<crate::RenderJobSpec>>>,
    block: bool,
    slow: bool,
}

impl ScriptedRunner {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: Default::default(),
            block: false,
            slow: false,
        })
    }
}

#[async_trait]
impl RenderRunner for ScriptedRunner {
    async fn run(
        &self,
        spec: &crate::RenderJobSpec,
        cancel: &CancellationToken,
    ) -> Result<String, String> {
        self.calls.lock().unwrap().push(spec.clone());
        if self.block {
            cancel.cancelled().await;
            return Err("render cancelled".into());
        }
        if self.slow {
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
        let target = PathBuf::from(&spec.root_path).join(&spec.output_rel_path);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(&target, b"rendered").unwrap();
        Ok(target.to_string_lossy().into_owned())
    }
}

/// Minimal executor for synchronous plugin calls.
fn block_on<F: std::future::Future>(future: F) -> F::Output {
    use std::task::{Context, Poll, Waker};

    let mut cx = Context::from_waker(Waker::noop());
    let mut future = Box::pin(future);
    loop {
        match future.as_mut().poll(&mut cx) {
            Poll::Ready(value) => return value,
            Poll::Pending => std::thread::yield_now(),
        }
    }
}

#[test]
fn manifest_is_clean_utf8_and_unchanged() {
    let bridge = VideoStudioBridge::new(config(2));
    let manifest = bridge.manifest();
    assert_eq!(manifest.id, "video");
    assert_eq!(manifest.label, "Video Studio");
    assert_eq!(manifest.icon, "film");
    assert_eq!(manifest.concurrency_mode, ConcurrencyMode::ResourceLease);
    assert_eq!(manifest.cost_unit_label.as_deref(), Some("成片导出"));
    // The label must round-trip through JSON as valid UTF-8.
    let json = serde_json::to_string(&manifest).expect("serialize");
    assert!(json.contains("成片导出"));
    assert!(json.is_char_boundary(json.len()));
}

#[test]
fn render_limit_is_clamped_to_one_through_two() {
    for (requested, expected) in [(0, 1), (1, 1), (2, 2), (9, 2), (usize::MAX, 2)] {
        assert_eq!(
            VideoStudioBridge::new(config(requested)).render_limit(),
            expected
        );
    }
    assert_eq!(crate::clamp_render_limit(64), 2);
}

#[test]
fn catalog_contains_the_cancel_tool_and_validates_its_job_id() {
    let bridge = VideoStudioBridge::new(config(1));
    let defs = block_on(bridge.list_tools(&ctx())).unwrap();
    let cancel = defs
        .iter()
        .find(|def| def.name == "vw_export_cancel")
        .expect("cancel tool");
    assert!(cancel.is_write);
    assert_eq!(cancel.parameters_schema["required"], json!(["job_id"]));
    let result = block_on(bridge.call_tool(
        &ctx(),
        ToolCall {
            call_id: "cancel-bad".into(),
            name: "vw_export_cancel".into(),
            arguments: json!({}),
        },
    ))
    .unwrap();
    assert!(!result.ok);
    assert!(
        result.content[0]["error"]
            .as_str()
            .unwrap()
            .contains("job_id")
    );
}

#[tokio::test]
async fn local_tools_run_without_node() {
    let bridge = VideoStudioBridge::new(VideoWorkerConfig {
        node_bin: "__nonexistent_node_binary__".into(),
        ..config(1)
    });
    let mut session = ctx();
    session.root_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let scan = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "scan".into(),
                name: "vw_workspace_scan".into(),
                arguments: json!({}),
            },
        )
        .await
        .unwrap();
    assert!(scan.ok, "{:?}", scan.content);
    let read = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "read".into(),
                name: "vw_node_read".into(),
                arguments: json!({"path": "Cargo.toml", "start": 1, "end": 1}),
            },
        )
        .await
        .unwrap();
    assert!(read.ok, "{:?}", read.content);
    assert_eq!(read.content[0]["text"], "[package]");
}

#[tokio::test]
async fn export_writes_targets_only_after_completion() {
    let runner = ScriptedRunner::new();
    let bridge = VideoStudioBridge::with_runner(config(1), runner.clone());
    let root = scratch();
    fs::create_dir_all(&root).unwrap();
    let mut session = ctx();
    session.root_path = root.clone();

    let started = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "render-start".into(),
                name: "vw_export_render".into(),
                arguments: json!({
                    "job_id": "queued_job",
                    "output_rel_path": "out/one.mp4",
                    "wait": false
                }),
            },
        )
        .await
        .unwrap();
    assert!(started.ok, "{:?}", started.content);
    assert!(started.wrote_targets.is_empty());
    assert_eq!(
        started.content[0]["job"]["status"],
        json!("running"),
        "a slot is free, so the job starts immediately"
    );

    let completed = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "render-wait".into(),
                name: "vw_export_render".into(),
                arguments: json!({
                    "job_id": "waited_job",
                    "output_rel_path": "out/two.webm",
                    "width": 640, "height": 360, "fps": 23.976,
                    "format": "webm", "codec": "vp8",
                    "wait": true
                }),
            },
        )
        .await
        .unwrap();
    assert!(completed.ok, "{:?}", completed.content);
    assert_eq!(completed.wrote_targets, vec!["out/two.webm"]);
    assert_eq!(completed.content[0]["job"]["status"], json!("completed"));

    let calls = runner.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    let staging_dir = bridge.config.data_dir.join("render-staging");
    for spec in calls.iter() {
        assert_eq!(
            spec.protocol_version,
            crate::protocol::RENDER_PROTOCOL_VERSION
        );
        let staging = PathBuf::from(spec.staging_output_path.as_deref().unwrap());
        assert!(staging.starts_with(&staging_dir));
        if spec.job_id.as_deref() == Some("waited_job") {
            assert_eq!(
                (spec.width, spec.height, spec.fps),
                (Some(640), Some(360), Some(23.976))
            );
            assert_eq!(
                (spec.format.as_deref(), spec.codec.as_deref()),
                (Some("webm"), Some("vp8"))
            );
            assert!(staging.ends_with("waited_job.tmp.webm"));
        } else {
            assert_eq!((spec.width, spec.height, spec.fps), (None, None, None));
            assert!(staging.ends_with("queued_job.tmp.mp4"));
        }
        assert!(!staging.starts_with(&root));
    }
    fs::remove_dir_all(&root).unwrap();
}

#[tokio::test]
async fn status_and_cancel_are_scoped_to_the_session_workspace() {
    let runner = Arc::new(ScriptedRunner {
        calls: Default::default(),
        block: true,
        slow: false,
    });
    let bridge = VideoStudioBridge::with_runner(config(1), runner);
    let root = scratch();
    fs::create_dir_all(&root).unwrap();
    let mut first = ctx();
    first.workspace_id = "ws-a".into();
    first.root_path = root.clone();
    let mut second = ctx();
    second.workspace_id = "ws-b".into();
    second.root_path = root.clone();

    bridge
        .call_tool(
            &first,
            ToolCall {
                call_id: "start".into(),
                name: "vw_export_render".into(),
                arguments: json!({"job_id":"job_a","output_rel_path":"a.mp4","wait":false}),
            },
        )
        .await
        .unwrap();
    let status = bridge
        .call_tool(
            &second,
            ToolCall {
                call_id: "status".into(),
                name: "vw_export_status".into(),
                arguments: json!({"job_id":"job_a"}),
            },
        )
        .await
        .unwrap();
    assert!(status.ok);
    assert_eq!(status.content[0]["job"], json!(null));
    let list = bridge
        .call_tool(
            &second,
            ToolCall {
                call_id: "list".into(),
                name: "vw_export_status".into(),
                arguments: json!({}),
            },
        )
        .await
        .unwrap();
    assert_eq!(list.content[0]["jobs"], json!([]));

    let denied = bridge
        .call_tool(
            &second,
            ToolCall {
                call_id: "cancel-other".into(),
                name: "vw_export_cancel".into(),
                arguments: json!({"job_id":"job_a"}),
            },
        )
        .await
        .unwrap();
    assert!(!denied.ok);

    let cancelled = bridge
        .call_tool(
            &first,
            ToolCall {
                call_id: "cancel".into(),
                name: "vw_export_cancel".into(),
                arguments: json!({"job_id":"job_a"}),
            },
        )
        .await
        .unwrap();
    assert!(cancelled.ok, "{:?}", cancelled.content);
    assert_eq!(cancelled.content[0]["job"]["status"], json!("cancelled"));
    assert!(bridge.cancel_render("job_a").await.is_ok());
    fs::remove_dir_all(&root).unwrap();
}

#[tokio::test]
async fn cancellation_waits_for_the_runner_and_is_recorded() {
    let runner = Arc::new(ScriptedRunner {
        calls: Default::default(),
        block: true,
        slow: false,
    });
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let sink = recorded.clone();
    let bridge = VideoStudioBridge::with_runner(config(1), runner)
        .with_media_job_recorder(Arc::new(move |record| sink.lock().unwrap().push(record)));
    let root = scratch();
    fs::create_dir_all(&root).unwrap();
    let mut session = ctx();
    session.workspace_id = "ws-cancel".into();
    session.root_path = root.clone();
    bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "start".into(),
                name: "vw_export_render".into(),
                arguments: json!({"job_id":"cancel_me","output_rel_path":"out.mp4","wait":false}),
            },
        )
        .await
        .unwrap();
    let record = bridge.cancel_render("cancel_me").await.unwrap();
    assert_eq!(record.status, crate::RenderJobStatus::Cancelled);
    let records = recorded.lock().unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].job_id, "cancel_me");
    assert_eq!(records[0].status, crate::RenderJobStatus::Cancelled);
    fs::remove_dir_all(&root).unwrap();
}

#[tokio::test]
async fn timeout_terminates_the_job_and_records_failure() {
    let runner = Arc::new(ScriptedRunner {
        calls: Default::default(),
        block: false,
        slow: true,
    });
    let mut cfg = config(1);
    cfg.render_timeout = Duration::from_millis(50);
    let bridge = VideoStudioBridge::with_runner(cfg, runner);
    let root = scratch();
    fs::create_dir_all(&root).unwrap();
    let mut session = ctx();
    session.workspace_id = "ws-timeout".into();
    session.root_path = root.clone();
    let result = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "render".into(),
                name: "vw_export_render".into(),
                arguments: json!({"job_id":"slow","output_rel_path":"out.mp4","wait":true}),
            },
        )
        .await
        .unwrap();
    assert!(!result.ok);
    assert_eq!(result.content[0]["job"]["status"], json!("failed"));
    assert!(
        result.content[0]["job"]["error"]
            .as_str()
            .unwrap()
            .contains("timed out")
    );
    fs::remove_dir_all(&root).unwrap();
}

#[tokio::test]
async fn ping_reflects_node_and_runner_presence() {
    let bridge = VideoStudioBridge::new(VideoWorkerConfig {
        worker_entry: scratch().join("missing.ts").to_string_lossy().into_owned(),
        ..config(1)
    });
    let health = bridge.ping().await.unwrap();
    assert!(!health.ok);
    assert!(
        health
            .diagnostics
            .iter()
            .any(|issue| issue.contains("missing.ts"))
    );
    assert!(health.node.as_deref().unwrap().starts_with('v'));
    assert_eq!(health.driver_ids.len(), 8);

    let missing = VideoStudioBridge::new(VideoWorkerConfig {
        node_bin: "__nonexistent_node_binary__".into(),
        ..config(1)
    });
    let health = missing.ping().await.unwrap();
    assert!(!health.ok);
    assert!(health.node.is_none());
    assert!(
        health
            .diagnostics
            .iter()
            .any(|issue| issue.contains("__nonexistent_node_binary__"))
    );
}

#[test]
fn debug_impl_reports_render_limit() {
    let bridge = VideoStudioBridge::new(config(9));
    let text = format!("{bridge:?}");
    assert!(text.contains("render_limit: 2"));
}

struct RecordingSqliteTelemetryStore {
    sqlite: os_telemetry::SqliteTelemetryStore,
    media_jobs: Mutex<Vec<os_telemetry::MediaJobTelemetry>>,
}

impl RecordingSqliteTelemetryStore {
    fn open_in_memory() -> Self {
        Self {
            sqlite: os_telemetry::SqliteTelemetryStore::open_in_memory().unwrap(),
            media_jobs: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl os_telemetry::TelemetryStore for RecordingSqliteTelemetryStore {
    async fn record_llm_call(
        &self,
        call: os_telemetry::LlmCallTelemetry,
    ) -> Result<(), os_core::OsError> {
        self.sqlite.record_llm_call(call).await
    }

    async fn record_media_job(
        &self,
        job: os_telemetry::MediaJobTelemetry,
    ) -> Result<(), os_core::OsError> {
        self.sqlite.record_media_job(job.clone()).await?;
        let mut jobs = self.media_jobs.lock().unwrap();
        if let Some(existing) = jobs.iter_mut().find(|item| item.job_id == job.job_id) {
            *existing = job;
        } else {
            jobs.push(job);
        }
        Ok(())
    }

    async fn record_quota_observation(
        &self,
        window: os_telemetry::QuotaWindow,
        observed_at_ms: i64,
    ) -> Result<(), os_core::OsError> {
        self.sqlite
            .record_quota_observation(window, observed_at_ms)
            .await
    }
}

#[derive(Default)]
struct MockTelemetryStore {
    media_jobs: Mutex<Vec<os_telemetry::MediaJobTelemetry>>,
}

#[async_trait]
impl os_telemetry::TelemetryStore for MockTelemetryStore {
    async fn record_llm_call(
        &self,
        _call: os_telemetry::LlmCallTelemetry,
    ) -> Result<(), os_core::OsError> {
        Ok(())
    }

    async fn record_media_job(
        &self,
        job: os_telemetry::MediaJobTelemetry,
    ) -> Result<(), os_core::OsError> {
        let mut jobs = self.media_jobs.lock().unwrap();
        if let Some(existing) = jobs.iter_mut().find(|item| item.job_id == job.job_id) {
            *existing = job;
        } else {
            jobs.push(job);
        }
        Ok(())
    }

    async fn record_quota_observation(
        &self,
        _window: os_telemetry::QuotaWindow,
        _observed_at_ms: i64,
    ) -> Result<(), os_core::OsError> {
        Ok(())
    }
}

struct MockVoiceResolver {
    sample: VoiceAssetSample,
}

#[async_trait]
impl VoiceAssetResolver for MockVoiceResolver {
    async fn resolve_voice_timbre(
        &self,
        _voice_timbre_id: &str,
    ) -> Result<VoiceAssetSample, StudioError> {
        Ok(self.sample.clone())
    }
}

fn minimal_pcm_wav(sample_rate: u32, num_samples: u32) -> Vec<u8> {
    let data_bytes = num_samples * 2;
    let riff_size = 36 + data_bytes;
    let byte_rate = sample_rate * 2;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    out.resize(44 + data_bytes as usize, 0);
    out
}

async fn spawn_http_double<F>(handler: F) -> (String, tokio::task::JoinHandle<()>)
where
    F: Fn(&str, &str) -> (u16, &'static str, Vec<u8>) + Send + Sync + 'static,
{
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handler = Arc::new(handler);
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let handler = handler.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                let mut total = 0usize;
                loop {
                    let Ok(n) = stream.read(&mut buf[total..]).await else {
                        return;
                    };
                    if n == 0 {
                        break;
                    }
                    total += n;
                    let text = String::from_utf8_lossy(&buf[..total]);
                    if let Some(hdr_end) = text.find("\r\n\r\n") {
                        let content_len = text[..hdr_end]
                            .lines()
                            .find_map(|line| {
                                let (k, v) = line.split_once(':')?;
                                k.eq_ignore_ascii_case("content-length")
                                    .then(|| v.trim().parse::<usize>().ok())
                                    .flatten()
                            })
                            .unwrap_or(0);
                        if total >= hdr_end + 4 + content_len {
                            break;
                        }
                    }
                }
                let req_str = String::from_utf8_lossy(&buf[..total]);
                let first_line = req_str.lines().next().unwrap_or("");
                let mut parts = first_line.split_whitespace();
                let method = parts.next().unwrap_or("GET");
                let path = parts.next().unwrap_or("/");
                let (status, content_type, body) = handler(method, path);
                let reason = match status {
                    200 => "OK",
                    400 => "Bad Request",
                    401 => "Unauthorized",
                    500 => "Internal Server Error",
                    _ => "Status",
                };
                let resp_hdr = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(resp_hdr.as_bytes()).await;
                let _ = stream.write_all(&body).await;
            });
        }
    });
    (format!("http://127.0.0.1:{}", addr.port()), task)
}

#[tokio::test]
async fn vw_generate_image_downloads_url_atomically_and_records_telemetry() {
    let base_holder = Arc::new(Mutex::new(String::new()));
    let base_holder_clone = base_holder.clone();
    let png_bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01".to_vec();
    let png_for_server = png_bytes.clone();
    let (base_url, server_task) = spawn_http_double(move |_method, path| {
        if path.ends_with("/images/generations") {
            let base = base_holder_clone.lock().unwrap().clone();
            let payload = json!({
                "id": "img_1",
                "data": [{ "url": format!("{base}/assets/hero.png") }]
            });
            return (
                200,
                "application/json",
                serde_json::to_vec(&payload).unwrap(),
            );
        }
        if path == "/assets/hero.png" {
            return (200, "image/png", png_for_server.clone());
        }
        (404, "text/plain", b"not found".to_vec())
    })
    .await;
    *base_holder.lock().unwrap() = base_url.clone();

    let router = Arc::new(os_pool::ManagedPoolRouter::new(vec![
        os_pool::PoolEndpoint {
            id: "ep-media-img".into(),
            pool_id: "pool_media_image".into(),
            endpoint_kind: os_pool::EndpointKind::MediaDriver {
                driver_id: "openai-compatible".into(),
                base_url: Some(base_url),
            },
            credential_ref: "cred-media".into(),
            models: vec!["gpt-image-1".into()],
            weight: 100,
            max_concurrency: 2,
            enabled: true,
        },
    ]));
    let telemetry = Arc::new(MockTelemetryStore::default());
    let bridge = VideoStudioBridge::new(config(1))
        .with_pool_router(router)
        .with_telemetry_store(telemetry.clone())
        .with_http_config(studio_video_drivers::HttpConfig {
            allow_private_http: true,
            ..Default::default()
        });

    let root = scratch();
    fs::create_dir_all(&root).unwrap();
    let mut session = ctx();
    session.root_path = root.clone();

    let res = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "img-1".into(),
                name: "vw_generate_image".into(),
                arguments: json!({
                    "prompt": "sunlit harbor",
                    "output_rel_path": "assets/hero.png",
                    "model": "gpt-image-1"
                }),
            },
        )
        .await
        .unwrap();
    assert!(res.ok);
    assert_eq!(res.wrote_targets, vec!["assets/hero.png"]);
    assert_eq!(fs::read(root.join("assets/hero.png")).unwrap(), png_bytes);
    assert_eq!(
        res.content[0]["sha256"],
        json!(studio_video::tools::hash::sha256_hex(&png_bytes))
    );

    let jobs = telemetry.media_jobs.lock().unwrap();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].pack, "generation");
    assert_eq!(jobs[0].status, "completed");
    assert_eq!(jobs[0].thread_id.as_deref(), Some("thr-1"));

    server_task.abort();
    fs::remove_dir_all(&root).unwrap();
}

#[tokio::test]
async fn vw_synthesize_voice_uses_managed_timbre_real_wav_duration_and_atomic_voice_json() {
    let wav = minimal_pcm_wav(16_000, 4_000); // exact 0.25s
    let wav_for_server = wav.clone();
    let (base_url, server_task) = spawn_http_double(move |_method, path| {
        if path.ends_with("/audio/speech") {
            return (200, "audio/wav", wav_for_server.clone());
        }
        (404, "text/plain", b"not found".to_vec())
    })
    .await;

    let router = Arc::new(os_pool::ManagedPoolRouter::new(vec![
        os_pool::PoolEndpoint {
            id: "ep-media-voice".into(),
            pool_id: "pool_media_voice".into(),
            endpoint_kind: os_pool::EndpointKind::MediaDriver {
                driver_id: "openai-compatible".into(),
                base_url: Some(base_url),
            },
            credential_ref: "cred-voice".into(),
            models: vec!["gpt-4o-mini-tts".into()],
            weight: 100,
            max_concurrency: 2,
            enabled: true,
        },
    ]));
    let telemetry = Arc::new(MockTelemetryStore::default());
    let resolver = Arc::new(MockVoiceResolver {
        sample: VoiceAssetSample {
            mime: "audio/wav".into(),
            data: minimal_pcm_wav(16_000, 1_600),
            transcript: Some("reference line".into()),
            preset_id: None,
        },
    });
    let bridge = VideoStudioBridge::new(config(1))
        .with_pool_router(router)
        .with_telemetry_store(telemetry.clone())
        .with_voice_resolver(resolver)
        .with_http_config(studio_video_drivers::HttpConfig {
            allow_private_http: true,
            ..Default::default()
        });

    let root = scratch();
    fs::create_dir_all(&root).unwrap();
    let timbre = format!("m_{}", "a".repeat(32));
    let voice_doc = json!({
        "version": 1,
        "title": "Narration",
        "voice": timbre,
        "sentences": [
            { "id": "s1", "text": "Line one.", "state": "empty" },
            { "id": "s2", "text": "Line two.", "state": "empty" }
        ],
        "audio": Value::Null,
        "updatedAt": "2026-12-07T00:00:00Z"
    });
    fs::write(
        root.join("narration.voice.json"),
        serde_json::to_string_pretty(&voice_doc).unwrap(),
    )
    .unwrap();

    let mut session = ctx();
    session.root_path = root.clone();

    let res1 = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "tts-1".into(),
                name: "vw_synthesize_voice".into(),
                arguments: json!({
                    "path": "narration.voice.json",
                    "sentence_id": "s1",
                    "text": "Line one.",
                    "format": "wav"
                }),
            },
        )
        .await
        .unwrap();
    assert!(res1.ok, "{:?}", res1.content);
    assert_eq!(res1.content[0]["duration_sec"], json!(0.25));

    let res2 = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "tts-2".into(),
                name: "vw_synthesize_voice".into(),
                arguments: json!({
                    "path": "narration.voice.json",
                    "sentence_id": "s2",
                    "text": "Line two.",
                    "format": "wav"
                }),
            },
        )
        .await
        .unwrap();
    assert!(res2.ok, "{:?}", res2.content);

    let updated: Value =
        serde_json::from_str(&fs::read_to_string(root.join("narration.voice.json")).unwrap())
            .unwrap();
    let expected_sha = studio_video::tools::hash::sha256_hex(&wav);
    let f1 = updated["sentences"][0]["audio"]["file"].as_str().unwrap();
    let f2 = updated["sentences"][1]["audio"]["file"].as_str().unwrap();
    assert_ne!(f1, f2);
    assert_eq!(f1, "narration_audio/s1.wav");
    assert_eq!(f2, "narration_audio/s2.wav");
    assert_eq!(updated.as_object().unwrap().len(), 6);
    assert_eq!(updated["sentences"][0]["state"], json!("ready"));
    assert_eq!(updated["sentences"][1]["state"], json!("ready"));
    assert_eq!(updated["sentences"][0]["audio"]["duration"], json!(0.25));
    assert_eq!(
        updated["sentences"][0]["audio"]["sha256"],
        json!(expected_sha)
    );
    assert_eq!(
        updated["sentences"][1]["audio"]["sha256"],
        json!(expected_sha)
    );
    assert_eq!(
        updated["sentences"][0]["audio"]["sampleRate"],
        json!(16_000)
    );

    let jobs = telemetry.media_jobs.lock().unwrap();
    assert_eq!(jobs.len(), 2);
    assert!(
        jobs.iter()
            .all(|j| j.pack == "voice" && j.status == "completed")
    );

    server_task.abort();
    fs::remove_dir_all(&root).unwrap();
}

#[tokio::test]
async fn vw_generate_video_polls_downloads_remote_url_and_records_telemetry() {
    use std::sync::atomic::AtomicUsize;

    let base_holder = Arc::new(Mutex::new(String::new()));
    let base_holder_clone = base_holder.clone();
    let poll_count = Arc::new(AtomicUsize::new(0));
    let poll_count_srv = poll_count.clone();
    let mp4_bytes = b"\x00\x00\x00\x18ftypmp42\x00\x00\x00\x00mp42isomvideo-payload".to_vec();
    let mp4_for_server = mp4_bytes.clone();

    let (base_url, server_task) = spawn_http_double(move |method, path| {
        if method == "POST" && path.ends_with("/videos") {
            let payload = json!({ "id": "vid_1", "status": "queued" });
            return (
                200,
                "application/json",
                serde_json::to_vec(&payload).unwrap(),
            );
        }
        if method == "GET" && path.ends_with("/videos/vid_1") {
            let n = poll_count_srv.fetch_add(1, Ordering::SeqCst);
            let payload = if n == 0 {
                json!({ "id": "vid_1", "status": "processing" })
            } else {
                let base = base_holder_clone.lock().unwrap().clone();
                json!({
                    "id": "vid_1",
                    "status": "completed",
                    "url": format!("{base}/assets/clip.mp4")
                })
            };
            return (
                200,
                "application/json",
                serde_json::to_vec(&payload).unwrap(),
            );
        }
        if method == "GET" && path == "/assets/clip.mp4" {
            return (200, "video/mp4", mp4_for_server.clone());
        }
        (404, "text/plain", b"not found".to_vec())
    })
    .await;
    *base_holder.lock().unwrap() = base_url.clone();

    let telemetry = Arc::new(RecordingSqliteTelemetryStore::open_in_memory());
    let router = Arc::new(
        os_pool::ManagedPoolRouter::with_db(
            vec![os_pool::PoolEndpoint {
                id: "ep-media-vid".into(),
                pool_id: "pool_media_video".into(),
                endpoint_kind: os_pool::EndpointKind::MediaDriver {
                    driver_id: "openai-compatible".into(),
                    base_url: Some(base_url),
                },
                credential_ref: "cred-video".into(),
                models: vec!["sora-2".into()],
                weight: 100,
                max_concurrency: 2,
                enabled: true,
            }],
            telemetry.sqlite.db().clone(),
        )
        .unwrap(),
    );
    let bridge = VideoStudioBridge::new(config(1))
        .with_pool_router(router)
        .with_telemetry_store(telemetry.clone())
        .with_http_config(studio_video_drivers::HttpConfig {
            allow_private_http: true,
            poll_interval: Duration::from_millis(5),
            ..Default::default()
        });

    let root = scratch();
    fs::create_dir_all(root.join("frames")).unwrap();
    fs::write(
        root.join("frames/first.png"),
        b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR",
    )
    .unwrap();
    let mut session = ctx();
    session.root_path = root.clone();

    let res = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "vid-1".into(),
                name: "vw_generate_video".into(),
                arguments: json!({
                    "prompt": "slow harbor pan",
                    "output_rel_path": "clips/scene1.mp4",
                    "model": "sora-2",
                    "duration_sec": 4,
                    "source_image_rel_path": "frames/first.png"
                }),
            },
        )
        .await
        .unwrap();
    assert!(res.ok, "{:?}", res.content);
    assert_eq!(res.wrote_targets, vec!["clips/scene1.mp4"]);
    assert_eq!(fs::read(root.join("clips/scene1.mp4")).unwrap(), mp4_bytes);
    assert_eq!(
        res.content[0]["sha256"],
        json!(studio_video::tools::hash::sha256_hex(&mp4_bytes))
    );
    assert_eq!(poll_count.load(Ordering::SeqCst), 2);

    let jobs = telemetry.media_jobs.lock().unwrap();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].pack, "generation");
    assert_eq!(jobs[0].operation, "generate_video");
    assert_eq!(jobs[0].status, "completed");
    assert_eq!(jobs[0].thread_id.as_deref(), Some("thr-1"));
    assert_eq!(jobs[0].output_rel_path.as_deref(), Some("clips/scene1.mp4"));

    server_task.abort();
    fs::remove_dir_all(&root).unwrap();
}

#[tokio::test]
async fn vw_synthesize_voice_supports_mp3_and_preflight_blocks_missing_sentence() {
    use std::sync::atomic::AtomicUsize;

    let calls = Arc::new(AtomicUsize::new(0));
    let calls_srv = calls.clone();
    // 10 frames of MPEG-1 Layer III, 128 kbps, 44100 Hz (0.261s).
    let mut mp3 = Vec::new();
    for _ in 0..10 {
        mp3.extend_from_slice(&[0xff, 0xfb, 0x90, 0x00]);
        mp3.resize(mp3.len() + 417 - 4, 0);
    }
    let mp3_for_server = mp3.clone();

    let (base_url, server_task) = spawn_http_double(move |_method, path| {
        if path.ends_with("/audio/speech") {
            calls_srv.fetch_add(1, Ordering::SeqCst);
            return (200, "audio/mpeg", mp3_for_server.clone());
        }
        (404, "text/plain", b"not found".to_vec())
    })
    .await;

    let router = Arc::new(os_pool::ManagedPoolRouter::new(vec![
        os_pool::PoolEndpoint {
            id: "ep-media-voice-mp3".into(),
            pool_id: "pool_media_voice_mp3".into(),
            endpoint_kind: os_pool::EndpointKind::MediaDriver {
                driver_id: "openai-compatible".into(),
                base_url: Some(base_url),
            },
            credential_ref: "cred-voice".into(),
            models: vec!["gpt-4o-mini-tts".into()],
            weight: 100,
            max_concurrency: 2,
            enabled: true,
        },
    ]));
    let telemetry = Arc::new(MockTelemetryStore::default());
    let resolver = Arc::new(MockVoiceResolver {
        sample: VoiceAssetSample {
            mime: "audio/wav".into(),
            data: minimal_pcm_wav(16_000, 1_600),
            transcript: Some("reference line".into()),
            preset_id: None,
        },
    });
    let bridge = VideoStudioBridge::new(config(1))
        .with_pool_router(router)
        .with_telemetry_store(telemetry)
        .with_voice_resolver(resolver)
        .with_http_config(studio_video_drivers::HttpConfig {
            allow_private_http: true,
            ..Default::default()
        });

    let root = scratch();
    fs::create_dir_all(&root).unwrap();
    let timbre = format!("m_{}", "b".repeat(32));
    let voice_doc = json!({
        "version": 1,
        "title": "Narration",
        "voice": timbre,
        "sentences": [{ "id": "s1", "text": "Line one.", "state": "empty" }],
        "audio": Value::Null,
        "updatedAt": "2026-12-07T00:00:00Z"
    });
    fs::write(
        root.join("narration.voice.json"),
        serde_json::to_string_pretty(&voice_doc).unwrap(),
    )
    .unwrap();

    let mut session = ctx();
    session.root_path = root.clone();

    // Missing sentence_id fails pre-flight before hitting HTTP endpoint.
    let bad = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "tts-missing".into(),
                name: "vw_synthesize_voice".into(),
                arguments: json!({
                    "path": "narration.voice.json",
                    "sentence_id": "nonexistent",
                    "text": "Line."
                }),
            },
        )
        .await
        .unwrap();
    assert!(!bad.ok);
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    // Format omitted: driver defaults to MP3, filename switches cleanly to `.mp3`.
    let res = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "tts-mp3".into(),
                name: "vw_synthesize_voice".into(),
                arguments: json!({
                    "path": "narration.voice.json",
                    "sentence_id": "s1",
                    "text": "Line one."
                }),
            },
        )
        .await
        .unwrap();
    assert!(res.ok, "{:?}", res.content);
    assert_eq!(res.content[0]["output_rel_path"], "narration_audio/s1.mp3");
    assert_eq!(res.content[0]["duration_sec"], json!(0.261));
    let expected_sha = studio_video::tools::hash::sha256_hex(&mp3);
    let updated: Value =
        serde_json::from_str(&fs::read_to_string(root.join("narration.voice.json")).unwrap())
            .unwrap();
    assert_eq!(
        updated["sentences"][0]["audio"]["file"],
        json!("narration_audio/s1.mp3")
    );
    assert_eq!(
        updated["sentences"][0]["audio"]["sha256"],
        json!(expected_sha)
    );
    assert_eq!(
        updated["sentences"][0]["audio"]["sampleRate"],
        json!(44_100)
    );

    server_task.abort();
    fs::remove_dir_all(&root).unwrap();
}

#[tokio::test]
async fn vw_generate_image_fails_closed_on_ambiguous_download_bound_to_thread() {
    use std::sync::atomic::AtomicUsize;

    let hit_count = Arc::new(AtomicUsize::new(0));
    let hit_count_srv = hit_count.clone();
    let base_holder = Arc::new(Mutex::new(String::new()));
    let base_holder_clone = base_holder.clone();
    let (base_url, server_task) = spawn_http_double(move |_method, path| {
        hit_count_srv.fetch_add(1, Ordering::SeqCst);
        if path.ends_with("/images/generations") {
            let base = base_holder_clone.lock().unwrap().clone();
            let payload = json!({
                "id": "img_ambig",
                "data": [{ "url": format!("{base}/assets/broken.png") }]
            });
            return (
                200,
                "application/json",
                serde_json::to_vec(&payload).unwrap(),
            );
        }
        (500, "text/plain", b"upstream error".to_vec())
    })
    .await;
    *base_holder.lock().unwrap() = base_url.clone();

    let telemetry = Arc::new(RecordingSqliteTelemetryStore::open_in_memory());
    let router = Arc::new(
        os_pool::ManagedPoolRouter::with_db(
            vec![os_pool::PoolEndpoint {
                id: "ep-media-ambig".into(),
                pool_id: "pool_media_ambig".into(),
                endpoint_kind: os_pool::EndpointKind::MediaDriver {
                    driver_id: "openai-compatible".into(),
                    base_url: Some(base_url),
                },
                credential_ref: "cred-media".into(),
                models: vec!["gpt-image-1".into()],
                weight: 100,
                max_concurrency: 1,
                enabled: true,
            }],
            telemetry.sqlite.db().clone(),
        )
        .unwrap(),
    );
    let bridge = VideoStudioBridge::new(config(1))
        .with_pool_router(router.clone())
        .with_telemetry_store(telemetry.clone())
        .with_http_config(studio_video_drivers::HttpConfig {
            allow_private_http: true,
            ..Default::default()
        });

    let root = scratch();
    fs::create_dir_all(&root).unwrap();
    let mut session = ctx();
    session.root_path = root.clone();

    let res = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "img-ambig".into(),
                name: "vw_generate_image".into(),
                arguments: json!({
                    "prompt": "ambiguous",
                    "output_rel_path": "assets/ambig.png",
                    "model": "gpt-image-1"
                }),
            },
        )
        .await
        .unwrap();
    assert!(!res.ok);
    let err = res.content[0]["error"].as_str().unwrap_or_default();
    assert!(err.contains("500") || err.contains("download"), "{err}");
    assert!(router.is_pool_fail_closed("pool_media_ambig"));
    assert!(router.last_persist_error().is_none());
    let alerts = router.ambiguous_alerts().unwrap();
    assert_eq!(alerts.len(), 1);
    let alert_job_id = alerts[0].job_id.clone();
    assert!(router.is_job_fail_closed(&alert_job_id));

    {
        let jobs = telemetry.media_jobs.lock().unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].job_id, alert_job_id);
        assert_eq!(jobs[0].status, "ambiguous");
        assert_eq!(jobs[0].thread_id.as_deref(), Some("thr-1"));
        assert_eq!(jobs[0].pack, "generation");
    }

    // Breaker latch blocks subsequent calls with zero upstream HTTP requests.
    let hits_before = hit_count.load(Ordering::SeqCst);
    let blocked = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "img-blocked".into(),
                name: "vw_generate_image".into(),
                arguments: json!({
                    "prompt": "must stay blocked",
                    "output_rel_path": "assets/blocked.png",
                    "model": "gpt-image-1"
                }),
            },
        )
        .await
        .unwrap();
    assert!(!blocked.ok);
    assert_eq!(hit_count.load(Ordering::SeqCst), hits_before);

    assert!(router.resolve_ambiguous(&alert_job_id));
    assert!(!router.is_pool_fail_closed("pool_media_ambig"));
    assert!(!router.is_job_fail_closed(&alert_job_id));

    server_task.abort();
    fs::remove_dir_all(&root).unwrap();
}
