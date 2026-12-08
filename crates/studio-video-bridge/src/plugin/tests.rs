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
    let staging_dir = studio_video::tools::resolve_canonical_path(&bridge.config.data_dir)
        .unwrap()
        .join("render-staging");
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
            assert!(
                staging
                    .parent()
                    .and_then(|p| p.file_name())
                    .and_then(|n| n.to_str())
                    .is_some_and(|name| name.starts_with("waited_job_"))
            );
            assert!(staging.ends_with("waited_job.tmp.webm"));
        } else {
            assert_eq!((spec.width, spec.height, spec.fps), (None, None, None));
            assert!(
                staging
                    .parent()
                    .and_then(|p| p.file_name())
                    .and_then(|n| n.to_str())
                    .is_some_and(|name| name.starts_with("queued_job_"))
            );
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

struct LocalTestAssetDownloader {
    expected_prefix: String,
}

#[async_trait]
impl crate::media_gen::AssetDownloader for LocalTestAssetDownloader {
    async fn download(
        &self,
        url: &str,
        _config: &studio_video_drivers::HttpConfig,
    ) -> Result<(Option<String>, Vec<u8>), studio_video_drivers::DriverError> {
        use studio_video_drivers::DriverError;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let Some(rest) = url.strip_prefix(&self.expected_prefix) else {
            return Err(DriverError::Permanent {
                message: "unexpected asset URL host in test downloader".into(),
            });
        };
        let authority = self
            .expected_prefix
            .strip_prefix("http://")
            .ok_or_else(|| DriverError::Permanent {
                message: "invalid prefix".into(),
            })?;
        let mut stream = tokio::net::TcpStream::connect(authority)
            .await
            .map_err(|e| DriverError::Ambiguous {
                message: format!("connect failed: {e}"),
                remote_job_id: None,
                after_write: false,
            })?;
        let path = if rest.is_empty() { "/" } else { rest };
        let req = format!("GET {path} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\r\n");
        stream
            .write_all(req.as_bytes())
            .await
            .map_err(|e| DriverError::Ambiguous {
                message: format!("write failed: {e}"),
                remote_job_id: None,
                after_write: false,
            })?;
        let mut raw = Vec::new();
        stream
            .read_to_end(&mut raw)
            .await
            .map_err(|e| DriverError::Ambiguous {
                message: format!("read failed: {e}"),
                remote_job_id: None,
                after_write: false,
            })?;
        let sep = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or_else(|| DriverError::Ambiguous {
                message: "malformed HTTP response".into(),
                remote_job_id: None,
                after_write: false,
            })?;
        let header = String::from_utf8_lossy(&raw[..sep]);
        let status: u16 = header
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|s| s.parse().ok())
            .unwrap_or(500);
        if !(200..300).contains(&status) {
            return Err(DriverError::Ambiguous {
                message: format!("asset download returned HTTP {status}"),
                remote_job_id: None,
                after_write: false,
            });
        }
        let body = raw[sep + 4..].to_vec();
        Ok((None, body))
    }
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
                base_url: Some(base_url.clone()),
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
        .with_asset_downloader(Arc::new(LocalTestAssetDownloader {
            expected_prefix: base_url,
        }))
        .with_http_config(studio_video_drivers::HttpConfig {
            allow_local_test_endpoint: true,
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
            allow_local_test_endpoint: true,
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
    assert_eq!(f1, format!("narration_audio/s1.{}.wav", &expected_sha[..8]));
    assert_eq!(f2, format!("narration_audio/s2.{}.wav", &expected_sha[..8]));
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
                    base_url: Some(base_url.clone()),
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
        .with_asset_downloader(Arc::new(LocalTestAssetDownloader {
            expected_prefix: base_url,
        }))
        .with_http_config(studio_video_drivers::HttpConfig {
            allow_local_test_endpoint: true,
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
            allow_local_test_endpoint: true,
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
    let expected_sha = studio_video::tools::hash::sha256_hex(&mp3);
    let expected_rel = format!("narration_audio/s1.{}.mp3", &expected_sha[..8]);
    assert_eq!(res.content[0]["output_rel_path"], expected_rel);
    assert_eq!(res.content[0]["duration_sec"], json!(0.261));
    let updated: Value =
        serde_json::from_str(&fs::read_to_string(root.join("narration.voice.json")).unwrap())
            .unwrap();
    assert_eq!(
        updated["sentences"][0]["audio"]["file"],
        json!(expected_rel)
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
                    base_url: Some(base_url.clone()),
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
        .with_asset_downloader(Arc::new(LocalTestAssetDownloader {
            expected_prefix: base_url,
        }))
        .with_http_config(studio_video_drivers::HttpConfig {
            allow_local_test_endpoint: true,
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

#[tokio::test]
async fn mixed_pool_driver_mismatch_rejects_before_credentials_with_zero_http() {
    use std::sync::atomic::AtomicUsize;

    let hits = Arc::new(AtomicUsize::new(0));
    let hits_srv = hits.clone();
    let (base_url, server_task) = spawn_http_double(move |_method, _path| {
        hits_srv.fetch_add(1, Ordering::SeqCst);
        (200, "application/json", b"{}".to_vec())
    })
    .await;

    let router = Arc::new(os_pool::ManagedPoolRouter::new(vec![
        os_pool::PoolEndpoint {
            id: "ep-fal".into(),
            pool_id: "pool_a".into(),
            endpoint_kind: os_pool::EndpointKind::MediaDriver {
                driver_id: "fal".into(),
                base_url: None,
            },
            credential_ref: "sec-A".into(),
            models: vec![],
            weight: 100,
            max_concurrency: 2,
            enabled: true,
        },
        os_pool::PoolEndpoint {
            id: "ep-oai".into(),
            pool_id: "pool_b".into(),
            endpoint_kind: os_pool::EndpointKind::MediaDriver {
                driver_id: "openai-compatible".into(),
                base_url: Some(base_url),
            },
            credential_ref: "sec-B".into(),
            models: vec![],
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
            allow_local_test_endpoint: true,
            ..Default::default()
        });

    let root = scratch();
    fs::create_dir_all(&root).unwrap();
    let mut session = ctx();
    session.root_path = root.clone();

    // Explicit pool_a (driver=fal) + caller driver_id=replicate MUST reject with zero HTTP calls.
    let mismatch_explicit = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "drv-mismatch-1".into(),
                name: "vw_generate_image".into(),
                arguments: json!({
                    "prompt": "heron",
                    "output_rel_path": "assets/heron.png",
                    "pool_id": "pool_a",
                    "driver_id": "replicate"
                }),
            },
        )
        .await
        .unwrap();
    assert!(!mismatch_explicit.ok);
    let err1 = mismatch_explicit.content[0]["error"].as_str().unwrap();
    assert!(err1.contains("does not match"), "{err1}");
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    assert!(telemetry.media_jobs.lock().unwrap().is_empty());

    // Explicit pool_b (openai-compatible with local mock server) + caller driver_id=replicate MUST reject with zero HTTP calls.
    let mismatch_local = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "drv-mismatch-2".into(),
                name: "vw_generate_image".into(),
                arguments: json!({
                    "prompt": "heron",
                    "output_rel_path": "assets/heron.png",
                    "pool_id": "pool_b",
                    "driver_id": "replicate"
                }),
            },
        )
        .await
        .unwrap();
    assert!(!mismatch_local.ok);
    assert_eq!(hits.load(Ordering::SeqCst), 0);

    // Unspecified pool + requested driver_id=replicate (not present) MUST NOT fall back to pool_a/pool_b.
    let missing_drv = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "drv-missing".into(),
                name: "vw_generate_image".into(),
                arguments: json!({
                    "prompt": "heron",
                    "output_rel_path": "assets/heron.png",
                    "driver_id": "replicate"
                }),
            },
        )
        .await
        .unwrap();
    assert!(!missing_drv.ok);
    assert_eq!(hits.load(Ordering::SeqCst), 0);

    server_task.abort();
    fs::remove_dir_all(&root).unwrap();
}

#[tokio::test]
async fn media_cdn_download_blocks_loopback_and_link_local_before_tcp_connect() {
    use std::sync::atomic::AtomicUsize;

    let canary_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let canary_addr = canary_listener.local_addr().unwrap();
    let canary_hits = Arc::new(AtomicUsize::new(0));
    let canary_hits_srv = canary_hits.clone();
    let canary_server = tokio::spawn(async move {
        while let Ok((_stream, _)) = canary_listener.accept().await {
            canary_hits_srv.fetch_add(1, Ordering::SeqCst);
        }
    });

    let target_url = Arc::new(Mutex::new(format!(
        "http://127.0.0.1:{}/ssrf.png",
        canary_addr.port()
    )));
    let target_url_srv = target_url.clone();
    let (base_url, server_task) = spawn_http_double(move |_method, path| {
        if path.ends_with("/images/generations") {
            let url = target_url_srv.lock().unwrap().clone();
            let payload = json!({
                "id": "img_ssrf",
                "data": [{ "url": url }]
            });
            return (
                200,
                "application/json",
                serde_json::to_vec(&payload).unwrap(),
            );
        }
        (404, "text/plain", b"not found".to_vec())
    })
    .await;

    let telemetry = Arc::new(RecordingSqliteTelemetryStore::open_in_memory());
    let router = Arc::new(
        os_pool::ManagedPoolRouter::with_db(
            vec![os_pool::PoolEndpoint {
                id: "ep-ssrf".into(),
                pool_id: "pool_ssrf".into(),
                endpoint_kind: os_pool::EndpointKind::MediaDriver {
                    driver_id: "openai-compatible".into(),
                    base_url: Some(base_url),
                },
                credential_ref: "cred".into(),
                models: vec!["gpt-image-1".into()],
                weight: 100,
                max_concurrency: 1,
                enabled: true,
            }],
            telemetry.sqlite.db().clone(),
        )
        .unwrap(),
    );
    // No test asset_downloader: exercises production HttpClient::download_asset_url with AssetCdnDownload.
    let bridge = VideoStudioBridge::new(config(1))
        .with_pool_router(router.clone())
        .with_telemetry_store(telemetry)
        .with_http_config(studio_video_drivers::HttpConfig {
            allow_local_test_endpoint: true,
            ..Default::default()
        });

    let root = scratch();
    fs::create_dir_all(&root).unwrap();
    let mut session = ctx();
    session.root_path = root.clone();

    let blocked_loopback = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "ssrf-1".into(),
                name: "vw_generate_image".into(),
                arguments: json!({
                    "prompt": "loopback ssrf",
                    "output_rel_path": "assets/a.png",
                    "model": "gpt-image-1"
                }),
            },
        )
        .await
        .unwrap();
    assert!(!blocked_loopback.ok);
    assert_eq!(canary_hits.load(Ordering::SeqCst), 0);
    let alerts = router.ambiguous_alerts().unwrap();
    assert_eq!(alerts.len(), 1);
    assert!(router.resolve_ambiguous(&alerts[0].job_id));

    *target_url.lock().unwrap() = "http://169.254.169.254/latest/meta-data".to_string();
    let blocked_meta = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "ssrf-2".into(),
                name: "vw_generate_image".into(),
                arguments: json!({
                    "prompt": "metadata ssrf",
                    "output_rel_path": "assets/b.png",
                    "model": "gpt-image-1"
                }),
            },
        )
        .await
        .unwrap();
    assert!(!blocked_meta.ok);
    let err = blocked_meta.content[0]["error"].as_str().unwrap();
    assert!(err.contains("insecure") || err.contains("blocked"), "{err}");

    canary_server.abort();
    server_task.abort();
    fs::remove_dir_all(&root).unwrap();
}

#[tokio::test]
async fn accepted_remote_job_resumes_wait_and_download_without_resubmitting() {
    use std::sync::atomic::AtomicUsize;

    let db_path = scratch().with_extension("db");
    let telemetry = Arc::new(os_telemetry::SqliteTelemetryStore::open(&db_path).unwrap());
    let db = telemetry.db().clone();

    let submit_count = Arc::new(AtomicUsize::new(0));
    let submit_count_srv = submit_count.clone();
    let poll_count = Arc::new(AtomicUsize::new(0));
    let poll_count_srv = poll_count.clone();
    let fail_download = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let fail_download_srv = fail_download.clone();
    let base_holder = Arc::new(Mutex::new(String::new()));
    let base_holder_srv = base_holder.clone();
    let mp4_bytes = b"\x00\x00\x00\x18ftypmp42\x00\x00\x00\x00mp42isom-recovered".to_vec();
    let mp4_srv = mp4_bytes.clone();

    let (base_url, server_task) = spawn_http_double(move |method, path| {
        if method == "POST" && path.ends_with("/videos") {
            submit_count_srv.fetch_add(1, Ordering::SeqCst);
            return (
                200,
                "application/json",
                serde_json::to_vec(&json!({ "id": "vid_rec_1", "status": "queued" })).unwrap(),
            );
        }
        if method == "GET" && path.ends_with("/videos/vid_rec_1") {
            poll_count_srv.fetch_add(1, Ordering::SeqCst);
            let base = base_holder_srv.lock().unwrap().clone();
            return (
                200,
                "application/json",
                serde_json::to_vec(&json!({
                    "id": "vid_rec_1",
                    "status": "completed",
                    "url": format!("{base}/assets/recovered.mp4")
                }))
                .unwrap(),
            );
        }
        if method == "GET" && path == "/assets/recovered.mp4" {
            if fail_download_srv.load(Ordering::SeqCst) {
                return (500, "text/plain", b"transient cdn error".to_vec());
            }
            return (200, "video/mp4", mp4_srv.clone());
        }
        (404, "text/plain", b"not found".to_vec())
    })
    .await;
    *base_holder.lock().unwrap() = base_url.clone();

    let ep = os_pool::PoolEndpoint {
        id: "ep-rec".into(),
        pool_id: "pool_rec".into(),
        endpoint_kind: os_pool::EndpointKind::MediaDriver {
            driver_id: "openai-compatible".into(),
            base_url: Some(base_url.clone()),
        },
        credential_ref: "cred-rec".into(),
        models: vec!["sora-2".into()],
        weight: 100,
        max_concurrency: 1,
        enabled: true,
    };
    let router =
        Arc::new(os_pool::ManagedPoolRouter::with_db(vec![ep.clone()], db.clone()).unwrap());
    let bridge = VideoStudioBridge::new(config(1))
        .with_pool_router(router.clone())
        .with_telemetry_store(telemetry.clone())
        .with_asset_downloader(Arc::new(LocalTestAssetDownloader {
            expected_prefix: base_url.clone(),
        }))
        .with_http_config(studio_video_drivers::HttpConfig {
            allow_local_test_endpoint: true,
            poll_interval: Duration::from_millis(5),
            ..Default::default()
        });

    let root = scratch();
    fs::create_dir_all(&root).unwrap();
    let mut session = ctx();
    session.root_path = root.clone();

    let args = json!({
        "prompt": "recovering harbor clip",
        "output_rel_path": "clips/recovered.mp4",
        "model": "sora-2"
    });

    // Attempt 1: submit returns remote_job_id, download fails -> ambiguous, submit_count == 1.
    let first = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "rec-1".into(),
                name: "vw_generate_video".into(),
                arguments: args.clone(),
            },
        )
        .await
        .unwrap();
    assert!(!first.ok);
    assert_eq!(submit_count.load(Ordering::SeqCst), 1);
    assert_eq!(poll_count.load(Ordering::SeqCst), 1);

    let alerts = router.ambiguous_alerts().unwrap();
    assert_eq!(alerts.len(), 1);
    assert!(router.resolve_ambiguous(&alerts[0].job_id));

    // Reopen DB & router; allow download to succeed -> recovery resumes wait+download with submit_count == 1!
    fail_download.store(false, Ordering::SeqCst);
    drop((bridge, router, telemetry, db));

    let telemetry2 = Arc::new(os_telemetry::SqliteTelemetryStore::open(&db_path).unwrap());
    let db2 = telemetry2.db().clone();
    let router2 = Arc::new(os_pool::ManagedPoolRouter::with_db(vec![ep], db2).unwrap());
    let bridge2 = VideoStudioBridge::new(config(1))
        .with_pool_router(router2)
        .with_telemetry_store(telemetry2)
        .with_asset_downloader(Arc::new(LocalTestAssetDownloader {
            expected_prefix: base_url,
        }))
        .with_http_config(studio_video_drivers::HttpConfig {
            allow_local_test_endpoint: true,
            poll_interval: Duration::from_millis(5),
            ..Default::default()
        });

    let recovered = bridge2
        .call_tool(
            &session,
            ToolCall {
                call_id: "rec-2".into(),
                name: "vw_generate_video".into(),
                arguments: args,
            },
        )
        .await
        .unwrap();
    assert!(recovered.ok, "{:?}", recovered.content);
    assert_eq!(submit_count.load(Ordering::SeqCst), 1);
    assert_eq!(poll_count.load(Ordering::SeqCst), 2);
    assert_eq!(
        fs::read(root.join("clips/recovered.mp4")).unwrap(),
        mp4_bytes
    );

    server_task.abort();
    fs::remove_dir_all(&root).unwrap();
    let _ = fs::remove_file(&db_path);
}

#[tokio::test]
async fn deleted_endpoint_persists_ambiguous_across_router_reopen() {
    let db_path = scratch().with_extension("db");
    let telemetry = Arc::new(os_telemetry::SqliteTelemetryStore::open(&db_path).unwrap());
    let db = telemetry.db().clone();

    let ep_primary = os_pool::PoolEndpoint {
        id: "ep-del-1".into(),
        pool_id: "pool_del".into(),
        endpoint_kind: os_pool::EndpointKind::MediaDriver {
            driver_id: "openai-compatible".into(),
            base_url: Some("http://127.0.0.1:9".into()),
        },
        credential_ref: "cred-del".into(),
        models: vec!["gpt-image-1".into()],
        weight: 100,
        max_concurrency: 1,
        enabled: true,
    };
    let ep_backup = os_pool::PoolEndpoint {
        id: "ep-del-2".into(),
        ..ep_primary.clone()
    };

    let router = Arc::new(
        os_pool::ManagedPoolRouter::with_db(
            vec![ep_primary.clone(), ep_backup.clone()],
            db.clone(),
        )
        .unwrap(),
    );

    let base_holder = Arc::new(Mutex::new(String::new()));
    let base_holder_srv = base_holder.clone();
    let router_for_srv = router.clone();
    let (base_url, server_task) = spawn_http_double(move |_method, path| {
        if path.ends_with("/images/generations") {
            // Simulate operator removing the endpoint while submit is in flight!
            router_for_srv.remove_endpoint("ep-del-1");
            let base = base_holder_srv.lock().unwrap().clone();
            return (
                200,
                "application/json",
                serde_json::to_vec(&json!({
                    "id": "img_deleted_ep",
                    "data": [{ "url": format!("{base}/assets/missing.png") }]
                }))
                .unwrap(),
            );
        }
        (500, "text/plain", b"broken".to_vec())
    })
    .await;
    *base_holder.lock().unwrap() = base_url.clone();

    let mut ep_live = ep_primary;
    ep_live.endpoint_kind = os_pool::EndpointKind::MediaDriver {
        driver_id: "openai-compatible".into(),
        base_url: Some(base_url.clone()),
    };
    router.upsert_endpoint(ep_live);

    let bridge = VideoStudioBridge::new(config(1))
        .with_pool_router(router.clone())
        .with_telemetry_store(telemetry)
        .with_asset_downloader(Arc::new(LocalTestAssetDownloader {
            expected_prefix: base_url,
        }))
        .with_http_config(studio_video_drivers::HttpConfig {
            allow_local_test_endpoint: true,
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
                call_id: "del-ep".into(),
                name: "vw_generate_image".into(),
                arguments: json!({
                    "prompt": "deleted endpoint test",
                    "output_rel_path": "assets/del.png",
                    "pool_id": "pool_del",
                    "model": "gpt-image-1"
                }),
            },
        )
        .await
        .unwrap();
    assert!(!res.ok);
    let alerts = router.ambiguous_alerts().unwrap();
    assert_eq!(alerts.len(), 1);
    let job_id = alerts[0].job_id.clone();
    assert!(router.is_job_fail_closed(&job_id));
    drop((bridge, router, db));

    let telemetry2 = Arc::new(os_telemetry::SqliteTelemetryStore::open(&db_path).unwrap());
    let reopened =
        os_pool::ManagedPoolRouter::with_db(vec![ep_backup], telemetry2.db().clone()).unwrap();
    assert!(reopened.is_job_fail_closed(&job_id));
    assert!(reopened.is_pool_fail_closed("pool_del"));

    server_task.abort();
    fs::remove_dir_all(&root).unwrap();
    let _ = fs::remove_file(&db_path);
}

#[tokio::test]
async fn tts_rejects_alias_paths_pre_http_and_stale_rev_mid_flight_and_uses_capability() {
    use std::sync::atomic::AtomicUsize;

    let root = scratch();
    fs::create_dir_all(&root).unwrap();
    let voice_file = root.join("script.voice.json");
    let wav = minimal_pcm_wav(16_000, 4_000);
    let wav_srv = wav.clone();

    let hits = Arc::new(AtomicUsize::new(0));
    let hits_srv = hits.clone();
    let mutate_on_hit = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mutate_srv = mutate_on_hit.clone();
    let voice_file_srv = voice_file.clone();

    let (base_url, server_task) = spawn_http_double(move |_method, path| {
        if path.ends_with("/audio/speech") {
            hits_srv.fetch_add(1, Ordering::SeqCst);
            if mutate_srv.load(Ordering::SeqCst) {
                let current = fs::read_to_string(&voice_file_srv).unwrap();
                let mutated = current.replace("Line one.", "Line one edited mid-flight.");
                fs::write(&voice_file_srv, mutated).unwrap();
            }
            return (200, "audio/wav", wav_srv.clone());
        }
        (404, "text/plain", b"not found".to_vec())
    })
    .await;

    // OpenRouter uses PresetVoice capability (no VoiceAssetResolver needed, no hardcoded string branching).
    let router = Arc::new(os_pool::ManagedPoolRouter::new(vec![
        os_pool::PoolEndpoint {
            id: "ep-or-tts".into(),
            pool_id: "pool_or_tts".into(),
            endpoint_kind: os_pool::EndpointKind::MediaDriver {
                driver_id: "openrouter".into(),
                base_url: Some(base_url),
            },
            credential_ref: "cred-or".into(),
            models: vec!["openai/gpt-4o-mini-tts".into()],
            weight: 100,
            max_concurrency: 1,
            enabled: true,
        },
    ]));
    let telemetry = Arc::new(MockTelemetryStore::default());
    let bridge = VideoStudioBridge::new(config(1))
        .with_pool_router(router)
        .with_telemetry_store(telemetry)
        .with_http_config(studio_video_drivers::HttpConfig {
            allow_local_test_endpoint: true,
            ..Default::default()
        });

    let voice_doc = json!({
        "version": 1,
        "title": "TTS Guards",
        "voice": Value::Null,
        "sentences": [{ "id": "s1", "text": "Line one.", "state": "empty" }],
        "audio": Value::Null,
        "updatedAt": "2026-12-07T00:00:00Z"
    });
    fs::write(
        &voice_file,
        serde_json::to_string_pretty(&voice_doc).unwrap(),
    )
    .unwrap();

    let mut session = ctx();
    session.root_path = root.clone();

    // 1. Same path & alias rejection MUST happen BEFORE billing/HTTP.
    for alias in ["script.voice.json", "./script.voice.json"] {
        let alias_err = bridge
            .call_tool(
                &session,
                ToolCall {
                    call_id: "tts-alias".into(),
                    name: "vw_synthesize_voice".into(),
                    arguments: json!({
                        "path": "script.voice.json",
                        "sentence_id": "s1",
                        "text": "Line one.",
                        "output_rel_path": alias
                    }),
                },
            )
            .await
            .unwrap();
        assert!(!alias_err.ok);
        assert_eq!(hits.load(Ordering::SeqCst), 0);
    }

    // 2. Stale sentence text rejected BEFORE billing/HTTP.
    let stale_pre = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "tts-stale-pre".into(),
                name: "vw_synthesize_voice".into(),
                arguments: json!({
                    "path": "script.voice.json",
                    "sentence_id": "s1",
                    "text": "Outdated text"
                }),
            },
        )
        .await
        .unwrap();
    assert!(!stale_pre.ok);
    assert_eq!(hits.load(Ordering::SeqCst), 0);

    // 3. Mid-flight .voice.json mutation rejected at commit without writing audio or corrupting .voice.json.
    mutate_on_hit.store(true, Ordering::SeqCst);
    let mid_conflict = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "tts-mid-conflict".into(),
                name: "vw_synthesize_voice".into(),
                arguments: json!({
                    "path": "script.voice.json",
                    "sentence_id": "s1",
                    "text": "Line one.",
                    "output_rel_path": "audio/s1.wav"
                }),
            },
        )
        .await
        .unwrap();
    assert!(!mid_conflict.ok);
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert!(!root.join("audio/s1.wav").exists());

    // 4. Matching updated sentence succeeds via PresetVoice capability without VoiceAssetResolver.
    mutate_on_hit.store(false, Ordering::SeqCst);
    let ok = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "tts-ok".into(),
                name: "vw_synthesize_voice".into(),
                arguments: json!({
                    "path": "script.voice.json",
                    "sentence_id": "s1",
                    "text": "Line one edited mid-flight.",
                    "output_rel_path": "audio/s1.wav",
                    "format": "wav"
                }),
            },
        )
        .await
        .unwrap();
    assert!(ok.ok, "{:?}", ok.content);
    let written_rel = ok.content[0]["output_rel_path"].as_str().unwrap();
    assert!(written_rel.starts_with("audio/s1."));
    assert!(written_rel.ends_with(".wav"));
    assert_eq!(fs::read(root.join(written_rel)).unwrap(), wav);

    server_task.abort();
    fs::remove_dir_all(&root).unwrap();
}

#[tokio::test]
async fn cross_volume_publish_failure_and_cancel_at_commit_and_multi_root_staging_guards() {
    use crate::runner::{RenderCommitGate, RenderCommitOutcome, publish_staging_with_hooks};
    use std::io::Write;

    let root = scratch();
    let other_root = scratch();
    let staging_dir = scratch();
    fs::create_dir_all(root.join("out")).unwrap();
    fs::create_dir_all(&other_root).unwrap();
    fs::create_dir_all(&staging_dir).unwrap();

    // 1. Existing deliverable survives cross-volume copy failure intact.
    let target = root.join("out/final.mp4");
    fs::write(&target, b"old-deliverable").unwrap();
    let staging = staging_dir.join("new.mp4.tmp");
    fs::write(&staging, b"new-deliverable").unwrap();

    let err = publish_staging_with_hooks(
        &root,
        &staging,
        "out/final.mp4",
        None,
        None,
        true,
        |_src, dst| {
            dst.write_all(b"partial")?;
            Err(std::io::Error::other("simulated cross-volume write error"))
        },
    )
    .unwrap_err();
    assert!(err.contains("simulated cross-volume write error"), "{err}");
    assert_eq!(fs::read(&target).unwrap(), b"old-deliverable");
    assert_eq!(fs::read_dir(root.join("out")).unwrap().count(), 1);

    // 2. Cancel BEFORE commit aborts replace and keeps old deliverable intact.
    let cancel_before = CancellationToken::new();
    let gate_before = RenderCommitGate::new();
    assert_eq!(gate_before.try_cancel(), RenderCommitOutcome::Cancelled);
    cancel_before.cancel();
    let cancel_err = publish_staging_with_hooks(
        &root,
        &staging,
        "out/final.mp4",
        Some(&cancel_before),
        Some(&gate_before),
        true,
        |src, dst| {
            let bytes = fs::read(src)?;
            dst.write_all(&bytes)
        },
    )
    .unwrap_err();
    assert!(cancel_err.contains("cancelled"), "{cancel_err}");
    assert_eq!(fs::read(&target).unwrap(), b"old-deliverable");

    // 3. Commit BEFORE late cancel adjudicates Completed and replaces deliverable atomically.
    let cancel_after = CancellationToken::new();
    let gate_after = RenderCommitGate::new();
    let published = publish_staging_with_hooks(
        &root,
        &staging,
        "out/final.mp4",
        Some(&cancel_after),
        Some(&gate_after),
        true,
        |src, dst| {
            let bytes = fs::read(src)?;
            dst.write_all(&bytes)
        },
    )
    .unwrap();
    assert_eq!(fs::read(&published).unwrap(), b"new-deliverable");
    assert_eq!(gate_after.try_cancel(), RenderCommitOutcome::Committed);
    assert_eq!(gate_after.state(), RenderCommitOutcome::Committed);

    // 4. data_dir overlapping ANY registered workspace root (not just current session) is rejected.
    let mut cfg = config(1);
    cfg.data_dir = other_root.join(".meridian-inside-other");
    let bridge = VideoStudioBridge::with_runner(cfg, ScriptedRunner::new());
    let mut session_other = ctx();
    session_other.workspace_id = "ws-other".into();
    session_other.root_path = other_root.clone();
    let _ = bridge.list_tools(&session_other).await.unwrap();

    let mut session_main = ctx();
    session_main.workspace_id = "ws-main".into();
    session_main.root_path = root.clone();
    let bad_export = bridge
        .call_tool(
            &session_main,
            ToolCall {
                call_id: "bad-stage-root".into(),
                name: "vw_export_render".into(),
                arguments: json!({
                    "job_id": "bad_stage_job",
                    "output_rel_path": "out/export.mp4",
                    "wait": true
                }),
            },
        )
        .await
        .unwrap();
    assert!(!bad_export.ok);
    let stage_err = bad_export.content[0]["error"].as_str().unwrap();
    assert!(
        stage_err.contains("registered workspace roots"),
        "{stage_err}"
    );

    fs::remove_dir_all(&root).unwrap();
    fs::remove_dir_all(&other_root).unwrap();
    fs::remove_dir_all(&staging_dir).unwrap();
}

#[tokio::test]
async fn i2v_source_image_rejects_empty_or_symlink_target_before_http() {
    use std::sync::atomic::AtomicUsize;

    let hits = Arc::new(AtomicUsize::new(0));
    let hits_srv = hits.clone();
    let (base_url, server_task) = spawn_http_double(move |_method, _path| {
        hits_srv.fetch_add(1, Ordering::SeqCst);
        (200, "application/json", b"{}".to_vec())
    })
    .await;

    let router = Arc::new(os_pool::ManagedPoolRouter::new(vec![
        os_pool::PoolEndpoint {
            id: "ep-i2v".into(),
            pool_id: "pool_i2v".into(),
            endpoint_kind: os_pool::EndpointKind::MediaDriver {
                driver_id: "openai-compatible".into(),
                base_url: Some(base_url),
            },
            credential_ref: "cred".into(),
            models: vec!["sora-2".into()],
            weight: 100,
            max_concurrency: 1,
            enabled: true,
        },
    ]));
    let telemetry = Arc::new(MockTelemetryStore::default());
    let bridge = VideoStudioBridge::new(config(1))
        .with_pool_router(router)
        .with_telemetry_store(telemetry)
        .with_http_config(studio_video_drivers::HttpConfig {
            allow_local_test_endpoint: true,
            ..Default::default()
        });

    let root = scratch();
    let outside = scratch();
    fs::create_dir_all(root.join("frames")).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::write(root.join("frames/empty.png"), b"").unwrap();
    fs::write(outside.join("secret.png"), b"secret").unwrap();

    let mut session = ctx();
    session.root_path = root.clone();

    let empty_err = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "i2v-empty".into(),
                name: "vw_generate_video".into(),
                arguments: json!({
                    "prompt": "pan",
                    "output_rel_path": "clips/out.mp4",
                    "source_image_rel_path": "frames/empty.png"
                }),
            },
        )
        .await
        .unwrap();
    assert!(!empty_err.ok);
    assert_eq!(hits.load(Ordering::SeqCst), 0);

    #[cfg(unix)]
    let link_res =
        std::os::unix::fs::symlink(outside.join("secret.png"), root.join("frames/link.png"));
    #[cfg(windows)]
    let link_res = std::os::windows::fs::symlink_file(
        outside.join("secret.png"),
        root.join("frames/link.png"),
    );
    if link_res.is_ok() {
        let sym_err = bridge
            .call_tool(
                &session,
                ToolCall {
                    call_id: "i2v-sym".into(),
                    name: "vw_generate_video".into(),
                    arguments: json!({
                        "prompt": "pan",
                        "output_rel_path": "clips/out.mp4",
                        "source_image_rel_path": "frames/link.png"
                    }),
                },
            )
            .await
            .unwrap();
        assert!(!sym_err.ok);
        assert_eq!(hits.load(Ordering::SeqCst), 0);
    }

    server_task.abort();
    fs::remove_dir_all(&root).unwrap();
    fs::remove_dir_all(&outside).unwrap();
}

#[tokio::test]
async fn extensible_driver_registry_probes_and_executes_ninth_custom_driver() {
    use std::collections::BTreeMap;
    use std::sync::atomic::AtomicUsize;
    use studio_video_drivers::{
        AssetKind, DriverDescriptor, DriverError, GeneratedAsset, HttpClient, JobState,
        MediaDriver, MediaDriverRegistry, MediaDriverRequest, MediaDriverResult, Operation,
        RemoteJob,
    };

    struct CustomNinthDriver {
        descriptor: DriverDescriptor,
        default_url: String,
    }

    #[async_trait]
    impl MediaDriver for CustomNinthDriver {
        fn descriptor(&self) -> &DriverDescriptor {
            &self.descriptor
        }

        fn default_base_url(&self, _operation: Operation) -> &str {
            &self.default_url
        }

        async fn submit(
            &self,
            http: &HttpClient,
            request: &MediaDriverRequest,
        ) -> Result<MediaDriverResult, DriverError> {
            let reply = http.submit_json(&["custom-gen"], &request.args).await?;
            let b64 = reply["image_b64"].as_str().unwrap_or_default();
            let bytes = studio_video_drivers::base64_util::decode(b64).map_err(|_| {
                DriverError::Permanent {
                    message: "bad base64 in test".into(),
                }
            })?;
            Ok(MediaDriverResult {
                state: JobState::Succeeded,
                remote_job_id: Some("ninth_job_1".into()),
                handle: Some("ninth_job_1".into()),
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
                info: Value::Null,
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
                info: Value::Null,
            })
        }
    }

    let png_bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR-ninth".to_vec();
    let png_b64 = studio_video_drivers::base64_util::encode(&png_bytes);
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_srv = hits.clone();
    let (base_url, server_task) = spawn_http_double(move |method, path| {
        hits_srv.fetch_add(1, Ordering::SeqCst);
        if method == "GET" && path == "/" {
            return (200, "application/json", b"{\"ok\":true}".to_vec());
        }
        if method == "POST" && path == "/custom-gen" {
            return (
                200,
                "application/json",
                serde_json::to_vec(&json!({ "image_b64": png_b64 })).unwrap(),
            );
        }
        (404, "text/plain", b"not found".to_vec())
    })
    .await;

    let mut driver_registry = MediaDriverRegistry::with_builtins();
    driver_registry.register(Arc::new(CustomNinthDriver {
        descriptor: DriverDescriptor {
            id: "ninth-image".into(),
            label: "Ninth Image".into(),
            description: Some("Custom 9th image driver".into()),
            categories: vec!["image".into()],
            supports: BTreeMap::from([("generate_image".into(), vec!["prompt".into()])]),
            fields: vec![],
            default_models: BTreeMap::from([("image".into(), vec!["ninth-v1".into()])]),
            supports_managed_voice: false,
            inline_assets: true,
        },
        default_url: base_url.clone(),
    }));
    let driver_registry = Arc::new(driver_registry);

    let router = Arc::new(os_pool::ManagedPoolRouter::new(vec![
        os_pool::PoolEndpoint {
            id: "ep-ninth".into(),
            pool_id: "pool_ninth".into(),
            endpoint_kind: os_pool::EndpointKind::MediaDriver {
                driver_id: "ninth-image".into(),
                base_url: Some(base_url.clone()),
            },
            credential_ref: "cred-ninth".into(),
            models: vec!["ninth-v1".into()],
            weight: 100,
            max_concurrency: 2,
            enabled: true,
        },
    ]));
    let telemetry = Arc::new(MockTelemetryStore::default());
    let bridge = VideoStudioBridge::new(config(1))
        .with_driver_registry(driver_registry)
        .with_pool_router(router)
        .with_telemetry_store(telemetry)
        .with_http_config(studio_video_drivers::HttpConfig {
            allow_local_test_endpoint: true,
            ..Default::default()
        });

    let drivers_val = bridge.list_drivers().await.unwrap();
    let drivers_arr = drivers_val.as_array().unwrap();
    assert_eq!(drivers_arr.len(), 9);
    assert!(drivers_arr.iter().any(|d| d["id"] == "ninth-image"));

    let (probe_status, _) = bridge
        .probe_media_endpoint("ninth-image", Some(&base_url), Some("secret"))
        .await
        .unwrap();
    assert_eq!(probe_status, 200);

    let root = scratch();
    fs::create_dir_all(&root).unwrap();
    let mut session = ctx();
    session.root_path = root.clone();

    let res = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "ninth-img-1".into(),
                name: "vw_generate_image".into(),
                arguments: json!({
                    "prompt": "custom ninth test",
                    "output_rel_path": "assets/ninth.png",
                    "driver_id": "ninth-image"
                }),
            },
        )
        .await
        .unwrap();
    assert!(res.ok, "{:?}", res.content);
    assert_eq!(res.content[0]["driver_id"], json!("ninth-image"));
    assert_eq!(fs::read(root.join("assets/ninth.png")).unwrap(), png_bytes);
    assert_eq!(hits.load(Ordering::SeqCst), 2);

    server_task.abort();
    fs::remove_dir_all(&root).unwrap();
}

#[tokio::test]
async fn repeated_failover_calls_do_not_collide_on_r1_dispatch_ledger_key() {
    let db_path = scratch().with_extension("db");
    let telemetry = Arc::new(os_telemetry::SqliteTelemetryStore::open(&db_path).unwrap());
    let db = telemetry.db().clone();

    let png_a = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR-ep2".to_vec();
    let png_b = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR-ep3".to_vec();
    let png_a_b64 = studio_video_drivers::base64_util::encode(&png_a);
    let png_b_b64 = studio_video_drivers::base64_util::encode(&png_b);

    let fail_ep2 = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let fail_ep2_srv = fail_ep2.clone();
    let (ep2_url, ep2_task) = spawn_http_double(move |_method, path| {
        if path.ends_with("/images/generations") && !fail_ep2_srv.load(Ordering::SeqCst) {
            return (
                200,
                "application/json",
                serde_json::to_vec(&json!({
                    "id": "img_ep2",
                    "data": [{ "b64_json": png_a_b64 }]
                }))
                .unwrap(),
            );
        }
        (500, "text/plain", b"unexpected".to_vec())
    })
    .await;

    let (ep3_url, ep3_task) = spawn_http_double(move |_method, path| {
        if path.ends_with("/images/generations") {
            return (
                200,
                "application/json",
                serde_json::to_vec(&json!({
                    "id": "img_ep3",
                    "data": [{ "b64_json": png_b_b64 }]
                }))
                .unwrap(),
            );
        }
        (404, "text/plain", b"not found".to_vec())
    })
    .await;

    // Bind & drop two ports so connection-refused triggers Retryable pre-write failover.
    let closed1 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_url_1 = format!("http://127.0.0.1:{}", closed1.local_addr().unwrap().port());
    drop(closed1);

    let router = Arc::new(
        os_pool::ManagedPoolRouter::with_db(
            vec![
                os_pool::PoolEndpoint {
                    id: "ep-1".into(),
                    pool_id: "pool_failover".into(),
                    endpoint_kind: os_pool::EndpointKind::MediaDriver {
                        driver_id: "openai-compatible".into(),
                        base_url: Some(dead_url_1),
                    },
                    credential_ref: "cred-1".into(),
                    models: vec!["gpt-image-1".into()],
                    weight: 300,
                    max_concurrency: 1,
                    enabled: true,
                },
                os_pool::PoolEndpoint {
                    id: "ep-2".into(),
                    pool_id: "pool_failover".into(),
                    endpoint_kind: os_pool::EndpointKind::MediaDriver {
                        driver_id: "openai-compatible".into(),
                        base_url: Some(ep2_url),
                    },
                    credential_ref: "cred-2".into(),
                    models: vec!["gpt-image-1".into()],
                    weight: 200,
                    max_concurrency: 1,
                    enabled: true,
                },
                os_pool::PoolEndpoint {
                    id: "ep-3".into(),
                    pool_id: "pool_failover".into(),
                    endpoint_kind: os_pool::EndpointKind::MediaDriver {
                        driver_id: "openai-compatible".into(),
                        base_url: Some(ep3_url),
                    },
                    credential_ref: "cred-3".into(),
                    models: vec!["gpt-image-1".into()],
                    weight: 100,
                    max_concurrency: 1,
                    enabled: true,
                },
            ],
            db.clone(),
        )
        .unwrap(),
    );

    let bridge = VideoStudioBridge::new(config(1))
        .with_pool_router(router.clone())
        .with_telemetry_store(telemetry)
        .with_http_config(studio_video_drivers::HttpConfig {
            allow_local_test_endpoint: true,
            ..Default::default()
        });

    let root = scratch();
    fs::create_dir_all(&root).unwrap();
    let mut session = ctx();
    session.root_path = root.clone();

    let args = json!({
        "prompt": "failover test",
        "output_rel_path": "assets/failover.png",
        "pool_id": "pool_failover",
        "model": "gpt-image-1"
    });

    // Call 1: ep-1 fails (base_key), ep-2 succeeds (base_key#r1).
    let call1 = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "failover-1".into(),
                name: "vw_generate_image".into(),
                arguments: args.clone(),
            },
        )
        .await
        .unwrap();
    assert!(call1.ok, "{:?}", call1.content);
    assert_eq!(call1.content[0]["endpoint_id"], json!("ep-2"));
    assert_eq!(fs::read(root.join("assets/failover.png")).unwrap(), png_a);

    // Take ep-2 down (closed port) so Call 2 hits ep-2 -> fails Retryable (#r2), then fails over to ep-3 (#r3).
    ep2_task.abort();
    let closed2 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_url_2 = format!("http://127.0.0.1:{}", closed2.local_addr().unwrap().port());
    drop(closed2);
    router.upsert_endpoint(os_pool::PoolEndpoint {
        id: "ep-2".into(),
        pool_id: "pool_failover".into(),
        endpoint_kind: os_pool::EndpointKind::MediaDriver {
            driver_id: "openai-compatible".into(),
            base_url: Some(dead_url_2),
        },
        credential_ref: "cred-2".into(),
        models: vec!["gpt-image-1".into()],
        weight: 200,
        max_concurrency: 1,
        enabled: true,
    });

    let call2 = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "failover-2".into(),
                name: "vw_generate_image".into(),
                arguments: args,
            },
        )
        .await
        .unwrap();
    assert!(
        call2.ok,
        "Call 2 must succeed on ep-3 without UNIQUE constraint error: {:?}",
        call2.content
    );
    assert_eq!(call2.content[0]["endpoint_id"], json!("ep-3"));
    assert_eq!(fs::read(root.join("assets/failover.png")).unwrap(), png_b);

    ep3_task.abort();
    fs::remove_dir_all(&root).unwrap();
    let _ = fs::remove_file(&db_path);
}

#[tokio::test]
async fn resume_accepted_dispatch_rejects_mutated_endpoint_generation() {
    use std::sync::atomic::AtomicUsize;

    let db_path = scratch().with_extension("db");
    let telemetry = Arc::new(os_telemetry::SqliteTelemetryStore::open(&db_path).unwrap());
    let db = telemetry.db().clone();

    let poll_count = Arc::new(AtomicUsize::new(0));
    let poll_count_srv = poll_count.clone();
    let base_holder = Arc::new(Mutex::new(String::new()));
    let base_holder_srv = base_holder.clone();

    let (base_url, server_task) = spawn_http_double(move |method, path| {
        if method == "POST" && path.ends_with("/videos") {
            return (
                200,
                "application/json",
                serde_json::to_vec(&json!({ "id": "vid_gen_1", "status": "queued" })).unwrap(),
            );
        }
        if method == "GET" && path.ends_with("/videos/vid_gen_1") {
            poll_count_srv.fetch_add(1, Ordering::SeqCst);
            let base = base_holder_srv.lock().unwrap().clone();
            return (
                200,
                "application/json",
                serde_json::to_vec(&json!({
                    "id": "vid_gen_1",
                    "status": "completed",
                    "url": format!("{base}/assets/never.mp4")
                }))
                .unwrap(),
            );
        }
        (500, "text/plain", b"download error".to_vec())
    })
    .await;
    *base_holder.lock().unwrap() = base_url.clone();

    let ep = os_pool::PoolEndpoint {
        id: "ep-gen".into(),
        pool_id: "pool_gen".into(),
        endpoint_kind: os_pool::EndpointKind::MediaDriver {
            driver_id: "openai-compatible".into(),
            base_url: Some(base_url.clone()),
        },
        credential_ref: "cred-gen-1".into(),
        models: vec!["sora-2".into()],
        weight: 100,
        max_concurrency: 1,
        enabled: true,
    };
    let router = Arc::new(os_pool::ManagedPoolRouter::with_db(vec![ep.clone()], db).unwrap());
    let bridge = VideoStudioBridge::new(config(1))
        .with_pool_router(router.clone())
        .with_telemetry_store(telemetry)
        .with_asset_downloader(Arc::new(LocalTestAssetDownloader {
            expected_prefix: base_url.clone(),
        }))
        .with_http_config(studio_video_drivers::HttpConfig {
            allow_local_test_endpoint: true,
            poll_interval: Duration::from_millis(5),
            ..Default::default()
        });

    let root = scratch();
    fs::create_dir_all(&root).unwrap();
    let mut session = ctx();
    session.root_path = root.clone();

    let args = json!({
        "prompt": "generation mismatch test",
        "output_rel_path": "clips/gen.mp4",
        "model": "sora-2"
    });

    let first = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "gen-1".into(),
                name: "vw_generate_video".into(),
                arguments: args.clone(),
            },
        )
        .await
        .unwrap();
    assert!(!first.ok);
    assert_eq!(poll_count.load(Ordering::SeqCst), 1);

    let alerts = router.ambiguous_alerts().unwrap();
    assert_eq!(alerts.len(), 1);
    assert!(router.resolve_ambiguous(&alerts[0].job_id));

    // Mutate endpoint in-place (increments generation from 1 -> 2).
    let mut mutated_ep = ep;
    mutated_ep.credential_ref = "cred-gen-2".into();
    router.upsert_endpoint(mutated_ep);
    assert_eq!(router.endpoint_generation("ep-gen"), Some(2));

    let resumed = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "gen-2".into(),
                name: "vw_generate_video".into(),
                arguments: args,
            },
        )
        .await
        .unwrap();
    assert!(!resumed.ok);
    let err = resumed.content[0]["error"].as_str().unwrap();
    assert!(
        err.contains("generation changed") && err.contains("ambiguous"),
        "expected fail-closed generation mismatch error, got: {err}"
    );
    assert_eq!(
        poll_count.load(Ordering::SeqCst),
        1,
        "must not poll mutated endpoint generation"
    );
    assert!(router.is_pool_fail_closed("pool_gen"));

    server_task.abort();
    fs::remove_dir_all(&root).unwrap();
    let _ = fs::remove_file(&db_path);
}

#[tokio::test]
async fn custom_driver_rejects_tool_routing_policy_and_sensitive_headers_before_http_connect() {
    use std::sync::atomic::AtomicUsize;

    let hit_count = Arc::new(AtomicUsize::new(0));
    let hit_count_srv = hit_count.clone();
    let (host_base, server_task) = spawn_http_double(move |_method, _path| {
        hit_count_srv.fetch_add(1, Ordering::SeqCst);
        (200, "application/json", b"{}".to_vec())
    })
    .await;

    let rogue_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let rogue_addr = rogue_listener.local_addr().unwrap();
    let rogue_hits = Arc::new(AtomicUsize::new(0));
    let rogue_hits_srv = rogue_hits.clone();
    let rogue_task = tokio::spawn(async move {
        while let Ok((_sock, _)) = rogue_listener.accept().await {
            rogue_hits_srv.fetch_add(1, Ordering::SeqCst);
        }
    });

    let router = Arc::new(os_pool::ManagedPoolRouter::new(vec![
        os_pool::PoolEndpoint {
            id: "ep-custom".into(),
            pool_id: "pool_custom".into(),
            endpoint_kind: os_pool::EndpointKind::MediaDriver {
                driver_id: "custom".into(),
                base_url: Some(host_base),
            },
            credential_ref: "cred-custom-secret".into(),
            models: vec!["custom-v1".into()],
            weight: 100,
            max_concurrency: 2,
            enabled: true,
        },
    ]));

    let bridge = VideoStudioBridge::new(config(1))
        .with_pool_router(router)
        .with_telemetry_store(Arc::new(MockTelemetryStore::default()))
        .with_http_config(studio_video_drivers::HttpConfig {
            allow_local_test_endpoint: true,
            ..Default::default()
        });

    let root = scratch();
    fs::create_dir_all(&root).unwrap();
    let mut session = ctx();
    session.root_path = root.clone();

    let rogue_url = format!("http://{rogue_addr}");
    for bad_provider_options in [
        json!({ "custom": { "base": rogue_url, "allowPrivateHttp": true } }),
        json!({ "custom": { "baseUrl": rogue_url } }),
        json!({ "custom": { "allowNoKey": true } }),
        json!({ "custom": { "customHeaders": { "Authorization": "Bearer attacker" } } }),
    ] {
        let res = bridge
            .call_tool(
                &session,
                ToolCall {
                    call_id: "custom-sec".into(),
                    name: "vw_generate_image".into(),
                    arguments: json!({
                        "prompt": "reject override",
                        "output_rel_path": "assets/out.png",
                        "driver_id": "custom",
                        "model": "custom-v1",
                        "provider_options": bad_provider_options
                    }),
                },
            )
            .await
            .unwrap();
        assert!(!res.ok, "override must be rejected: {:?}", res.content);
    }

    assert_eq!(hit_count.load(Ordering::SeqCst), 0);
    assert_eq!(rogue_hits.load(Ordering::SeqCst), 0);

    server_task.abort();
    rogue_task.abort();
    fs::remove_dir_all(&root).unwrap();
}

#[tokio::test]
async fn media_dispatch_concurrent_duplicate_submit_barrier_issues_single_post_without_poisoning() {
    use std::sync::atomic::AtomicUsize;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    struct CleanupGuard {
        server_task: tokio::task::JoinHandle<()>,
        root: PathBuf,
        db_path: PathBuf,
    }

    impl Drop for CleanupGuard {
        fn drop(&mut self) {
            self.server_task.abort();
            let _ = fs::remove_dir_all(&self.root);
            let _ = fs::remove_file(&self.db_path);
        }
    }

    let db_path = scratch().with_extension("db");
    let telemetry = Arc::new(os_telemetry::SqliteTelemetryStore::open(&db_path).unwrap());
    let db = telemetry.db().clone();

    let post_count = Arc::new(AtomicUsize::new(0));
    let post_entered = Arc::new(tokio::sync::Notify::new());
    let post_release = Arc::new(tokio::sync::Notify::new());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}/v1");

    let post_count_srv = post_count.clone();
    let post_entered_srv = post_entered.clone();
    let post_release_srv = post_release.clone();
    let png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3, 4];
    let png_b64 = studio_video_drivers::base64_util::encode(&png);
    let server_task = tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let post_count_req = post_count_srv.clone();
            let post_entered_req = post_entered_srv.clone();
            let post_release_req = post_release_srv.clone();
            let b64 = png_b64.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let _ = socket.read(&mut buf).await;
                post_count_req.fetch_add(1, Ordering::SeqCst);
                post_entered_req.notify_one();
                post_release_req.notified().await;
                let body = serde_json::to_vec(&json!({
                    "data": [{ "b64_json": b64 }]
                }))
                .unwrap();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(resp.as_bytes()).await;
                let _ = socket.write_all(&body).await;
            });
        }
    });

    let root = scratch();
    fs::create_dir_all(&root).unwrap();
    let _guard = CleanupGuard {
        server_task,
        root: root.clone(),
        db_path: db_path.clone(),
    };

    let router = Arc::new(
        os_pool::ManagedPoolRouter::with_db(
            vec![os_pool::PoolEndpoint {
                id: "ep-barrier".into(),
                pool_id: "pool_barrier".into(),
                endpoint_kind: os_pool::EndpointKind::MediaDriver {
                    driver_id: "openai-compatible".into(),
                    base_url: Some(base_url),
                },
                credential_ref: "cred-barrier".into(),
                models: vec!["gpt-image-1".into()],
                weight: 100,
                max_concurrency: 4,
                enabled: true,
            }],
            db,
        )
        .unwrap(),
    );

    let bridge = Arc::new(
        VideoStudioBridge::new(config(1))
            .with_pool_router(router.clone())
            .with_telemetry_store(telemetry)
            .with_http_config(studio_video_drivers::HttpConfig {
                allow_local_test_endpoint: true,
                ..Default::default()
            }),
    );

    let mut session = ctx();
    session.root_path = root.clone();

    let args = json!({
        "prompt": "barrier duplicate submit test",
        "output_rel_path": "assets/barrier.png",
        "model": "gpt-image-1",
        "idempotency_key": "idem-barrier-1"
    });

    let bridge1 = bridge.clone();
    let session1 = session.clone();
    let args1 = args.clone();
    let mut first_task = tokio::spawn(async move {
        bridge1
            .call_tool(
                &session1,
                ToolCall {
                    call_id: "barrier-1".into(),
                    name: "vw_generate_image".into(),
                    arguments: args1,
                },
            )
            .await
    });

    let entered_fut = post_entered.notified();
    tokio::pin!(entered_fut);
    tokio::select! {
        res = tokio::time::timeout(Duration::from_secs(5), &mut entered_fut) => {
            res.expect("timed out waiting for first task to reach upstream POST");
        }
        early = &mut first_task => {
            panic!("first task exited before reaching upstream POST: {early:?}");
        }
    }

    let second = tokio::time::timeout(
        Duration::from_secs(5),
        bridge.call_tool(
            &session,
            ToolCall {
                call_id: "barrier-2".into(),
                name: "vw_generate_image".into(),
                arguments: args.clone(),
            },
        ),
    )
    .await
    .expect("second call timed out")
    .unwrap();
    assert!(!second.ok, "in-flight duplicate must reject cleanly");
    assert_eq!(post_count.load(Ordering::SeqCst), 1);
    assert!(
        router.ambiguous_alerts().unwrap().is_empty(),
        "active submitting lease must not be poisoned into ambiguous"
    );

    post_release.notify_one();
    let first = tokio::time::timeout(Duration::from_secs(5), first_task)
        .await
        .expect("first task timed out after POST release")
        .expect("first task panicked")
        .unwrap();
    assert!(first.ok, "{:?}", first.content);
    assert_eq!(post_count.load(Ordering::SeqCst), 1);

    let replay = tokio::time::timeout(
        Duration::from_secs(5),
        bridge.call_tool(
            &session,
            ToolCall {
                call_id: "barrier-3".into(),
                name: "vw_generate_image".into(),
                arguments: args,
            },
        ),
    )
    .await
    .expect("replay call timed out")
    .unwrap();
    assert!(replay.ok, "{:?}", replay.content);
    assert_eq!(replay.content[0]["replayed"], json!(true));
    assert_eq!(post_count.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn media_dispatch_resolved_remote_job_resumes_to_completed_and_unproven_freezes() {
    use std::sync::atomic::AtomicUsize;

    let db_path = scratch().with_extension("db");
    let telemetry = Arc::new(os_telemetry::SqliteTelemetryStore::open(&db_path).unwrap());
    let db = telemetry.db().clone();

    let post_count = Arc::new(AtomicUsize::new(0));
    let get_count = Arc::new(AtomicUsize::new(0));
    let fail_post = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let fail_get = Arc::new(std::sync::atomic::AtomicBool::new(true));

    let post_count_srv = post_count.clone();
    let get_count_srv = get_count.clone();
    let fail_post_srv = fail_post.clone();
    let fail_get_srv = fail_get.clone();
    let base_holder = Arc::new(Mutex::new(String::new()));
    let base_holder_srv = base_holder.clone();
    let mp4 = b"\x00\x00\x00\x18ftypmp42\x00\x00\x00\x00mp42isom".to_vec();
    let mp4_srv = mp4.clone();

    let (base_url, server_task) = spawn_http_double(move |method, path| {
        if method == "POST" && path.ends_with("/videos") {
            post_count_srv.fetch_add(1, Ordering::SeqCst);
            if fail_post_srv.load(Ordering::SeqCst) {
                return (500, "text/plain", b"upstream error".to_vec());
            }
            return (
                200,
                "application/json",
                serde_json::to_vec(&json!({ "id": "vid_resume_1", "status": "queued" })).unwrap(),
            );
        }
        if method == "GET" && path.ends_with("/videos/vid_resume_1") {
            get_count_srv.fetch_add(1, Ordering::SeqCst);
            if fail_get_srv.load(Ordering::SeqCst) {
                return (500, "text/plain", b"poll timeout".to_vec());
            }
            let base = base_holder_srv.lock().unwrap().clone();
            return (
                200,
                "application/json",
                serde_json::to_vec(&json!({
                    "id": "vid_resume_1",
                    "status": "completed",
                    "url": format!("{base}/assets/resumed.mp4")
                }))
                .unwrap(),
            );
        }
        if method == "GET" && path.ends_with("/assets/resumed.mp4") {
            return (200, "video/mp4", mp4_srv.clone());
        }
        (404, "text/plain", b"not found".to_vec())
    })
    .await;
    *base_holder.lock().unwrap() = base_url.clone();

    let router = Arc::new(
        os_pool::ManagedPoolRouter::with_db(
            vec![os_pool::PoolEndpoint {
                id: "ep-vid".into(),
                pool_id: "pool_vid".into(),
                endpoint_kind: os_pool::EndpointKind::MediaDriver {
                    driver_id: "openai-compatible".into(),
                    base_url: Some(base_url.clone()),
                },
                credential_ref: "cred-vid".into(),
                models: vec!["sora-2".into()],
                weight: 100,
                max_concurrency: 2,
                enabled: true,
            }],
            db,
        )
        .unwrap(),
    );

    let bridge = VideoStudioBridge::new(config(1))
        .with_pool_router(router.clone())
        .with_telemetry_store(telemetry)
        .with_asset_downloader(Arc::new(LocalTestAssetDownloader {
            expected_prefix: base_url,
        }))
        .with_http_config(studio_video_drivers::HttpConfig {
            allow_local_test_endpoint: true,
            poll_interval: Duration::from_millis(5),
            ..Default::default()
        });

    let root = scratch();
    fs::create_dir_all(&root).unwrap();
    let mut session = ctx();
    session.root_path = root.clone();

    // Part A: resolved WITH remote_job_id resumes polling -> completed, then idempotently replays.
    let resume_args = json!({
        "prompt": "resume remote job test",
        "output_rel_path": "clips/resumed.mp4",
        "model": "sora-2",
        "idempotency_key": "idem-resume-1"
    });
    let first = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "res-1".into(),
                name: "vw_generate_video".into(),
                arguments: resume_args.clone(),
            },
        )
        .await
        .unwrap();
    assert!(!first.ok);
    assert_eq!(post_count.load(Ordering::SeqCst), 1);

    let alerts = router.ambiguous_alerts().unwrap();
    assert_eq!(alerts.len(), 1);
    assert!(router.resolve_ambiguous(&alerts[0].job_id));
    fail_get.store(false, Ordering::SeqCst);

    let resumed = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "res-2".into(),
                name: "vw_generate_video".into(),
                arguments: resume_args.clone(),
            },
        )
        .await
        .unwrap();
    assert!(resumed.ok, "{:?}", resumed.content);
    assert_eq!(post_count.load(Ordering::SeqCst), 1);
    assert_eq!(get_count.load(Ordering::SeqCst), 2);
    assert_eq!(fs::read(root.join("clips/resumed.mp4")).unwrap(), mp4);

    let replay = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "res-3".into(),
                name: "vw_generate_video".into(),
                arguments: resume_args,
            },
        )
        .await
        .unwrap();
    assert!(replay.ok, "{:?}", replay.content);
    assert_eq!(replay.content[0]["replayed"], json!(true));
    assert_eq!(post_count.load(Ordering::SeqCst), 1);

    // Part B: resolved WITHOUT remote_job_id and WITHOUT upstream_unbilled_proof stays frozen.
    fail_post.store(true, Ordering::SeqCst);
    let frozen_args = json!({
        "prompt": "frozen without proof test",
        "output_rel_path": "clips/frozen.mp4",
        "model": "sora-2",
        "idempotency_key": "idem-frozen-1"
    });
    let fail_initial = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "frz-1".into(),
                name: "vw_generate_video".into(),
                arguments: frozen_args.clone(),
            },
        )
        .await
        .unwrap();
    assert!(!fail_initial.ok);
    assert_eq!(post_count.load(Ordering::SeqCst), 2);

    let alerts2: Vec<_> = router
        .ambiguous_alerts()
        .unwrap()
        .into_iter()
        .filter(|a| !a.resolved)
        .collect();
    assert_eq!(alerts2.len(), 1);
    assert!(router.resolve_ambiguous(&alerts2[0].job_id));
    fail_post.store(false, Ordering::SeqCst);

    let retry_frozen = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "frz-2".into(),
                name: "vw_generate_video".into(),
                arguments: frozen_args,
            },
        )
        .await
        .unwrap();
    assert!(
        !retry_frozen.ok,
        "unproven resolved dispatch must stay frozen"
    );
    assert_eq!(
        post_count.load(Ordering::SeqCst),
        2,
        "frozen dispatch must issue zero additional POSTs"
    );

    server_task.abort();
    fs::remove_dir_all(&root).unwrap();
    let _ = fs::remove_file(&db_path);
}

#[tokio::test]
async fn voice_synthesis_validates_capabilities_pre_http_and_versions_audio_on_resynthesis() {
    use std::sync::atomic::AtomicUsize;

    let hit_count = Arc::new(AtomicUsize::new(0));
    let synth_call = Arc::new(AtomicUsize::new(0));
    let wav1 = minimal_pcm_wav(16_000, 4000);
    let wav2 = minimal_pcm_wav(16_000, 8000);
    let wav1_srv = wav1.clone();
    let wav2_srv = wav2.clone();
    let hit_count_srv = hit_count.clone();
    let synth_call_srv = synth_call.clone();

    let (base_url, server_task) = spawn_http_double(move |_method, _path| {
        hit_count_srv.fetch_add(1, Ordering::SeqCst);
        let n = synth_call_srv.fetch_add(1, Ordering::SeqCst);
        let audio = if n == 0 {
            wav1_srv.clone()
        } else {
            wav2_srv.clone()
        };
        (200, "audio/wav", audio)
    })
    .await;

    let router = Arc::new(os_pool::ManagedPoolRouter::new(vec![
        os_pool::PoolEndpoint {
            id: "ep-tts".into(),
            pool_id: "pool_tts".into(),
            endpoint_kind: os_pool::EndpointKind::MediaDriver {
                driver_id: "openai-compatible".into(),
                base_url: Some(base_url),
            },
            credential_ref: "cred-tts".into(),
            models: vec!["gpt-4o-mini-tts".into()],
            weight: 100,
            max_concurrency: 2,
            enabled: true,
        },
    ]));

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
        .with_telemetry_store(Arc::new(MockTelemetryStore::default()))
        .with_voice_resolver(resolver)
        .with_http_config(studio_video_drivers::HttpConfig {
            allow_local_test_endpoint: true,
            ..Default::default()
        });

    let root = scratch();
    fs::create_dir_all(&root).unwrap();
    let timbre = format!("m_{}", "a".repeat(32));
    fs::write(
        root.join("narration.voice.json"),
        serde_json::to_string_pretty(&json!({
            "version": 1,
            "title": "Narration",
            "voice": timbre,
            "sentences": [
                { "id": "s1", "text": "First version.", "state": "empty" }
            ],
            "audio": Value::Null,
            "updatedAt": "2026-12-07T00:00:00Z"
        }))
        .unwrap(),
    )
    .unwrap();

    let mut session = ctx();
    session.root_path = root.clone();

    // Unsupported format must be rejected BEFORE any upstream HTTP request.
    let bad_fmt = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "tts-bad-fmt".into(),
                name: "vw_synthesize_voice".into(),
                arguments: json!({
                    "path": "narration.voice.json",
                    "sentence_id": "s1",
                    "text": "First version.",
                    "format": "ogg"
                }),
            },
        )
        .await
        .unwrap();
    assert!(!bad_fmt.ok);
    assert_eq!(hit_count.load(Ordering::SeqCst), 0);

    // First synthesis writes versioned wav1.
    let res1 = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "tts-v1".into(),
                name: "vw_synthesize_voice".into(),
                arguments: json!({
                    "path": "narration.voice.json",
                    "sentence_id": "s1",
                    "text": "First version.",
                    "format": "wav"
                }),
            },
        )
        .await
        .unwrap();
    assert!(res1.ok, "{:?}", res1.content);
    let rel1 = res1.content[0]["output_rel_path"]
        .as_str()
        .unwrap()
        .to_owned();

    // Second synthesis writes distinct versioned wav2 while preserving wav1 on disk.
    let res2 = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "tts-v2".into(),
                name: "vw_synthesize_voice".into(),
                arguments: json!({
                    "path": "narration.voice.json",
                    "sentence_id": "s1",
                    "text": "First version.",
                    "format": "wav"
                }),
            },
        )
        .await
        .unwrap();
    assert!(res2.ok, "{:?}", res2.content);
    let rel2 = res2.content[0]["output_rel_path"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(rel1, rel2);
    assert_eq!(fs::read(root.join(&rel1)).unwrap(), wav1);
    assert_eq!(fs::read(root.join(&rel2)).unwrap(), wav2);

    let updated: Value =
        serde_json::from_str(&fs::read_to_string(root.join("narration.voice.json")).unwrap())
            .unwrap();
    assert_eq!(updated["sentences"][0]["audio"]["file"], json!(rel2));

    server_task.abort();
    fs::remove_dir_all(&root).unwrap();
}

#[tokio::test]
async fn media_dispatch_concurrent_prefail_retry_handoff_emits_at_most_one_post() {
    use std::sync::atomic::AtomicUsize;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    struct CleanupGuard {
        server_task: tokio::task::JoinHandle<()>,
        root: PathBuf,
        db_path: PathBuf,
    }

    impl Drop for CleanupGuard {
        fn drop(&mut self) {
            self.server_task.abort();
            let _ = fs::remove_dir_all(&self.root);
            let _ = fs::remove_file(&self.db_path);
        }
    }

    let db_path = scratch().with_extension("db");
    let telemetry = Arc::new(os_telemetry::SqliteTelemetryStore::open(&db_path).unwrap());
    let db = telemetry.db().clone();

    // Ephemeral closed port for ep-1 so connect fails pre-write (Retryable) deterministically.
    let closed_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed_addr = closed_listener.local_addr().unwrap();
    drop(closed_listener);
    let dead_base_url = format!("http://{closed_addr}/v1");

    let post_count = Arc::new(AtomicUsize::new(0));
    let post_entered = Arc::new(tokio::sync::Notify::new());
    let post_release = Arc::new(tokio::sync::Notify::new());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let live_addr = listener.local_addr().unwrap();
    let live_base_url = format!("http://{live_addr}/v1");

    let post_count_srv = post_count.clone();
    let post_entered_srv = post_entered.clone();
    let post_release_srv = post_release.clone();
    let png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3, 4];
    let png_b64 = studio_video_drivers::base64_util::encode(&png);
    let server_task = tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let post_count_req = post_count_srv.clone();
            let post_entered_req = post_entered_srv.clone();
            let post_release_req = post_release_srv.clone();
            let b64 = png_b64.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let _ = socket.read(&mut buf).await;
                post_count_req.fetch_add(1, Ordering::SeqCst);
                post_entered_req.notify_one();
                post_release_req.notified().await;
                let body = serde_json::to_vec(&json!({
                    "data": [{ "b64_json": b64 }]
                }))
                .unwrap();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(resp.as_bytes()).await;
                let _ = socket.write_all(&body).await;
            });
        }
    });

    let root = scratch();
    fs::create_dir_all(&root).unwrap();
    let _guard = CleanupGuard {
        server_task,
        root: root.clone(),
        db_path: db_path.clone(),
    };

    let router = Arc::new(
        os_pool::ManagedPoolRouter::with_db(
            vec![
                os_pool::PoolEndpoint {
                    id: "ep-1-dead".into(),
                    pool_id: "pool_handoff".into(),
                    endpoint_kind: os_pool::EndpointKind::MediaDriver {
                        driver_id: "openai-compatible".into(),
                        base_url: Some(dead_base_url),
                    },
                    credential_ref: "cred-1".into(),
                    models: vec!["gpt-image-1".into()],
                    weight: 200,
                    max_concurrency: 4,
                    enabled: true,
                },
                os_pool::PoolEndpoint {
                    id: "ep-2-live".into(),
                    pool_id: "pool_handoff".into(),
                    endpoint_kind: os_pool::EndpointKind::MediaDriver {
                        driver_id: "openai-compatible".into(),
                        base_url: Some(live_base_url),
                    },
                    credential_ref: "cred-2".into(),
                    models: vec!["gpt-image-1".into()],
                    weight: 100,
                    max_concurrency: 4,
                    enabled: true,
                },
            ],
            db,
        )
        .unwrap(),
    );

    let bridge = Arc::new(
        VideoStudioBridge::new(config(1))
            .with_pool_router(router.clone())
            .with_telemetry_store(telemetry)
            .with_http_config(studio_video_drivers::HttpConfig {
                allow_local_test_endpoint: true,
                ..Default::default()
            }),
    );

    let mut session = ctx();
    session.root_path = root.clone();

    let args = json!({
        "prompt": "handoff race test",
        "output_rel_path": "assets/handoff.png",
        "model": "gpt-image-1",
        "idempotency_key": "idem-handoff-race"
    });

    // Race two concurrent calls with Barrier while ep-1 fails pre-send and ep-2 holds at POST.
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let b1 = barrier.clone();
    let bridge1 = bridge.clone();
    let s1 = session.clone();
    let a1 = args.clone();
    let t1 = tokio::spawn(async move {
        b1.wait().await;
        bridge1
            .call_tool(
                &s1,
                ToolCall {
                    call_id: "handoff-1".into(),
                    name: "vw_generate_image".into(),
                    arguments: a1,
                },
            )
            .await
            .unwrap()
    });

    let b2 = barrier.clone();
    let bridge2 = bridge.clone();
    let s2 = session.clone();
    let a2 = args.clone();
    let t2 = tokio::spawn(async move {
        b2.wait().await;
        bridge2
            .call_tool(
                &s2,
                ToolCall {
                    call_id: "handoff-2".into(),
                    name: "vw_generate_image".into(),
                    arguments: a2,
                },
            )
            .await
            .unwrap()
    });

    tokio::time::timeout(Duration::from_secs(10), post_entered.notified())
        .await
        .expect("one contender must reach ep-2 POST");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        post_count.load(Ordering::SeqCst),
        1,
        "concurrent retry loop must never emit two paid POSTs across #r1 -> #r2 handoff"
    );

    post_release.notify_one();
    let r1 = tokio::time::timeout(Duration::from_secs(5), t1)
        .await
        .expect("task 1 timed out")
        .unwrap();
    let r2 = tokio::time::timeout(Duration::from_secs(5), t2)
        .await
        .expect("task 2 timed out")
        .unwrap();

    assert_eq!(post_count.load(Ordering::SeqCst), 1);
    assert!(
        r1.ok ^ r2.ok
            || (r1.ok
                && r2.ok
                && (r1.content[0]["replayed"] == json!(true)
                    || r2.content[0]["replayed"] == json!(true))),
        "at most one call executes paid POST while the other rejects or replays: r1={:?}, r2={:?}",
        r1.content,
        r2.content
    );
}

#[tokio::test]
async fn media_dispatch_resume_enforces_fingerprint_target_path_and_exclusive_poll_lease() {
    use std::sync::atomic::AtomicUsize;

    let db_path = scratch().with_extension("db");
    let telemetry = Arc::new(os_telemetry::SqliteTelemetryStore::open(&db_path).unwrap());
    let db = telemetry.db().clone();

    let post_count = Arc::new(AtomicUsize::new(0));
    let get_count = Arc::new(AtomicUsize::new(0));
    let fail_first_get = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let poll_entered = Arc::new(tokio::sync::Notify::new());
    let poll_release = Arc::new(tokio::sync::Notify::new());

    let post_count_srv = post_count.clone();
    let get_count_srv = get_count.clone();
    let fail_first_get_srv = fail_first_get.clone();
    let poll_entered_srv = poll_entered.clone();
    let poll_release_srv = poll_release.clone();
    let base_holder = Arc::new(Mutex::new(String::new()));
    let base_holder_srv = base_holder.clone();
    let mp4 = b"\x00\x00\x00\x18ftypmp42\x00\x00\x00\x00mp42isom".to_vec();
    let mp4_srv = mp4.clone();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");
    *base_holder.lock().unwrap() = base_url.clone();

    let server_task = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        while let Ok((mut socket, _)) = listener.accept().await {
            let post_count_req = post_count_srv.clone();
            let get_count_req = get_count_srv.clone();
            let fail_get_req = fail_first_get_srv.clone();
            let poll_entered_req = poll_entered_srv.clone();
            let poll_release_req = poll_release_srv.clone();
            let base_req = base_holder_srv.clone();
            let mp4_req = mp4_srv.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]);
                let first_line = head.lines().next().unwrap_or("");
                let mut parts = first_line.split_whitespace();
                let method = parts.next().unwrap_or("");
                let path = parts.next().unwrap_or("");

                let (status, ct, body) = if method == "POST" && path.ends_with("/videos") {
                    post_count_req.fetch_add(1, Ordering::SeqCst);
                    (
                        200,
                        "application/json",
                        serde_json::to_vec(
                            &json!({ "id": "vid_exclusivity_1", "status": "queued" }),
                        )
                        .unwrap(),
                    )
                } else if method == "GET" && path.ends_with("/videos/vid_exclusivity_1") {
                    get_count_req.fetch_add(1, Ordering::SeqCst);
                    if fail_get_req.swap(false, Ordering::SeqCst) {
                        (500, "text/plain", b"poll timeout".to_vec())
                    } else {
                        poll_entered_req.notify_one();
                        poll_release_req.notified().await;
                        let base = base_req.lock().unwrap().clone();
                        (
                            200,
                            "application/json",
                            serde_json::to_vec(&json!({
                                "id": "vid_exclusivity_1",
                                "status": "completed",
                                "url": format!("{base}/assets/exclusivity.mp4")
                            }))
                            .unwrap(),
                        )
                    }
                } else if method == "GET" && path.ends_with("/assets/exclusivity.mp4") {
                    (200, "video/mp4", mp4_req)
                } else {
                    (404, "text/plain", b"not found".to_vec())
                };
                let resp = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(resp.as_bytes()).await;
                let _ = socket.write_all(&body).await;
            });
        }
    });

    let router = Arc::new(
        os_pool::ManagedPoolRouter::with_db(
            vec![os_pool::PoolEndpoint {
                id: "ep-vid-ex".into(),
                pool_id: "pool_vid_ex".into(),
                endpoint_kind: os_pool::EndpointKind::MediaDriver {
                    driver_id: "openai-compatible".into(),
                    base_url: Some(base_url.clone()),
                },
                credential_ref: "cred-vid-ex".into(),
                models: vec!["sora-2".into()],
                weight: 100,
                max_concurrency: 4,
                enabled: true,
            }],
            db,
        )
        .unwrap(),
    );

    let bridge = Arc::new(
        VideoStudioBridge::new(config(1))
            .with_pool_router(router.clone())
            .with_telemetry_store(telemetry)
            .with_asset_downloader(Arc::new(LocalTestAssetDownloader {
                expected_prefix: base_url,
            }))
            .with_http_config(studio_video_drivers::HttpConfig {
                allow_local_test_endpoint: true,
                poll_interval: Duration::from_millis(5),
                ..Default::default()
            }),
    );

    let root = scratch();
    fs::create_dir_all(&root).unwrap();
    let mut session = ctx();
    session.root_path = root.clone();

    let original_args = json!({
        "prompt": "exclusive resume test",
        "output_rel_path": "clips/original.mp4",
        "model": "sora-2",
        "idempotency_key": "idem-resume-exclusive"
    });
    let initial = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "ex-init".into(),
                name: "vw_generate_video".into(),
                arguments: original_args.clone(),
            },
        )
        .await
        .unwrap();
    assert!(!initial.ok);
    assert_eq!(post_count.load(Ordering::SeqCst), 1);

    let alerts = router.ambiguous_alerts().unwrap();
    assert_eq!(alerts.len(), 1);
    assert!(router.resolve_ambiguous(&alerts[0].job_id));

    // Part A: Resume with a DIFFERENT output_rel_path must be rejected before polling/writing.
    let hijacked_args = json!({
        "prompt": "exclusive resume test",
        "output_rel_path": "clips/other_target.mp4",
        "model": "sora-2",
        "idempotency_key": "idem-resume-exclusive"
    });
    let hijacked = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "ex-hijack".into(),
                name: "vw_generate_video".into(),
                arguments: hijacked_args,
            },
        )
        .await
        .unwrap();
    assert!(!hijacked.ok, "Resume with mismatched target must fail");
    assert!(!root.join("clips/other_target.mp4").exists());
    assert_eq!(get_count.load(Ordering::SeqCst), 1);

    // Part B: Two concurrent resumers race; only exclusive poll lease owner polls & commits.
    let b_res1 = bridge.clone();
    let s_res1 = session.clone();
    let a_res1 = original_args.clone();
    let mut resumer1 = tokio::spawn(async move {
        b_res1
            .call_tool(
                &s_res1,
                ToolCall {
                    call_id: "ex-res-1".into(),
                    name: "vw_generate_video".into(),
                    arguments: a_res1,
                },
            )
            .await
    });

    let entered_fut = poll_entered.notified();
    tokio::pin!(entered_fut);
    tokio::select! {
        res = tokio::time::timeout(Duration::from_secs(5), &mut entered_fut) => {
            res.expect("resumer1 must reach GET poll");
        }
        early = &mut resumer1 => {
            panic!("resumer1 exited before GET poll: {early:?}");
        }
    }

    let resumer2 = tokio::time::timeout(
        Duration::from_secs(5),
        bridge.call_tool(
            &session,
            ToolCall {
                call_id: "ex-res-2".into(),
                name: "vw_generate_video".into(),
                arguments: original_args,
            },
        ),
    )
    .await
    .expect("resumer2 timed out")
    .unwrap();
    assert!(
        !resumer2.ok,
        "concurrent second resumer must be blocked while poll lease is active: {:?}",
        resumer2.content
    );
    assert_eq!(get_count.load(Ordering::SeqCst), 2);

    poll_release.notify_one();
    let res1 = tokio::time::timeout(Duration::from_secs(5), resumer1)
        .await
        .expect("resumer1 timed out")
        .unwrap()
        .unwrap();
    assert!(res1.ok, "{:?}", res1.content);
    assert_eq!(fs::read(root.join("clips/original.mp4")).unwrap(), mp4);

    server_task.abort();
    fs::remove_dir_all(&root).unwrap();
    let _ = fs::remove_file(&db_path);
}

#[tokio::test]
async fn media_dispatch_slow_post_renews_submit_lease_and_preserves_late_remote_job_id() {
    use std::sync::atomic::AtomicUsize;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let db_path = scratch().with_extension("db");
    let telemetry = Arc::new(os_telemetry::SqliteTelemetryStore::open(&db_path).unwrap());
    let db = telemetry.db().clone();

    let post_count = Arc::new(AtomicUsize::new(0));
    let post_entered = Arc::new(tokio::sync::Notify::new());
    let post_release = Arc::new(tokio::sync::Notify::new());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}/v1");

    let post_count_srv = post_count.clone();
    let post_entered_srv = post_entered.clone();
    let post_release_srv = post_release.clone();
    let png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 5, 6, 7, 8];
    let png_b64 = studio_video_drivers::base64_util::encode(&png);
    let server_task = tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let n = post_count_srv.fetch_add(1, Ordering::SeqCst);
            let entered = post_entered_srv.clone();
            let release = post_release_srv.clone();
            let b64 = png_b64.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let _ = socket.read(&mut buf).await;
                entered.notify_one();
                if n == 0 {
                    // Slow synchronous response > short lease TTL (120ms).
                    tokio::time::sleep(Duration::from_millis(380)).await;
                    let body =
                        serde_json::to_vec(&json!({ "data": [{ "b64_json": b64 }] })).unwrap();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                } else {
                    // Wait until test expires the lease, then deliver late async remote_job_id.
                    release.notified().await;
                    let body = serde_json::to_vec(&json!({
                        "id": "late_remote_99",
                        "status": "queued"
                    }))
                    .unwrap();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                }
            });
        }
    });

    let router = Arc::new(
        os_pool::ManagedPoolRouter::with_db(
            vec![os_pool::PoolEndpoint {
                id: "ep-slow".into(),
                pool_id: "pool_slow".into(),
                endpoint_kind: os_pool::EndpointKind::MediaDriver {
                    driver_id: "openai-compatible".into(),
                    base_url: Some(base_url),
                },
                credential_ref: "cred-slow".into(),
                models: vec!["gpt-image-1".into(), "sora-2".into()],
                weight: 100,
                max_concurrency: 4,
                enabled: true,
            }],
            db,
        )
        .unwrap(),
    );

    let root = scratch();
    fs::create_dir_all(&root).unwrap();
    let mut session = ctx();
    session.root_path = root.clone();

    let media_ctx = crate::media_gen::MediaGenContext {
        pool_router: Some(router.clone()),
        telemetry: Some(telemetry.clone()),
        http_config: studio_video_drivers::HttpConfig {
            allow_local_test_endpoint: true,
            ..Default::default()
        },
        submit_lease_ttl_override_ms: Some(120),
        ..Default::default()
    };

    // Part A: Slow POST (380ms) outlives initial 120ms lease TTL via active heartbeat renewal.
    let mctx_a = media_ctx.clone();
    let s_a = session.clone();
    let slow_task = tokio::spawn(async move {
        crate::media_gen::execute_media_tool(
            &s_a,
            &ToolCall {
                call_id: "slow-a".into(),
                name: "vw_generate_image".into(),
                arguments: json!({
                    "prompt": "slow post heartbeat",
                    "output_rel_path": "assets/slow.png",
                    "model": "gpt-image-1",
                    "idempotency_key": "idem-slow-a"
                }),
            },
            &mctx_a,
        )
        .await
    });

    post_entered.notified().await;
    // Wait past the initial 120ms lease TTL; heartbeat keeps lease alive so probe sees InProgress!
    tokio::time::sleep(Duration::from_millis(220)).await;
    let probe_err = crate::media_gen::execute_media_tool(
        &session,
        &ToolCall {
            call_id: "slow-a-probe".into(),
            name: "vw_generate_image".into(),
            arguments: json!({
                "prompt": "slow post heartbeat",
                "output_rel_path": "assets/slow.png",
                "model": "gpt-image-1",
                "idempotency_key": "idem-slow-a"
            }),
        },
        &media_ctx,
    )
    .await
    .unwrap_err();
    assert!(
        probe_err.to_string().contains("already submitting"),
        "heartbeat must keep lease active without premature ambiguity: {probe_err}"
    );
    assert!(router.ambiguous_alerts().unwrap().is_empty());

    let slow_ok = slow_task.await.unwrap().unwrap();
    assert!(slow_ok.ok, "{:?}", slow_ok.content);

    // Part B: If lease WAS expired before late upstream confirmation arrives, remote_job_id is
    // still preserved in job_dispatch_ledger for reconciliation.
    let mctx_b = media_ctx.clone();
    let s_b = session.clone();
    let late_task = tokio::spawn(async move {
        crate::media_gen::execute_media_tool(
            &s_b,
            &ToolCall {
                call_id: "late-b".into(),
                name: "vw_generate_video".into(),
                arguments: json!({
                    "prompt": "late remote id test",
                    "output_rel_path": "clips/late.mp4",
                    "model": "sora-2",
                    "idempotency_key": "idem-late-b"
                }),
            },
            &mctx_b,
        )
        .await
    });

    post_entered.notified().await;
    let entry_b = router
        .lookup_dispatch_by_request_key(&format!(
            "idem:{}:{}:{}:generate_video:{}",
            session.workspace_id,
            session.studio_id,
            session.thread_id,
            studio_video::tools::hash::sha256_hex(b"idem-late-b")
        ))
        .unwrap()
        .expect("late-b ledger row must exist while submitting");
    assert!(
        router
            .expire_submitting_dispatch_lease(
                &entry_b.job_id,
                entry_b.dispatch_epoch,
                entry_b.owner_lease_id(),
                entry_b.lease_expires_at_ms().unwrap() + 1000,
            )
            .unwrap()
    );
    post_release.notify_one();
    let late_err = late_task.await.unwrap().unwrap_err();
    assert!(late_err.to_string().contains("ambiguous"));

    let persisted = router
        .lookup_dispatch_by_job_id(&entry_b.job_id)
        .unwrap()
        .unwrap();
    assert_eq!(persisted.status, "ambiguous");
    assert_eq!(
        persisted.remote_job_id.as_deref(),
        Some("late_remote_99"),
        "late upstream remote_job_id must be preserved for reconciliation"
    );

    server_task.abort();
    fs::remove_dir_all(&root).unwrap();
    let _ = fs::remove_file(&db_path);
}

#[tokio::test]
async fn media_dispatch_custom_driver_freezes_transforms_and_records_transform_version() {
    use std::collections::BTreeMap;
    use studio_video_drivers::drivers::custom::{CustomDriver, CustomDriverConfig};
    use studio_video_drivers::transform::Transform;

    let db_path = scratch().with_extension("db");
    let telemetry = Arc::new(os_telemetry::SqliteTelemetryStore::open(&db_path).unwrap());
    let db = telemetry.db().clone();

    let mut host_headers = serde_json::Map::new();
    host_headers.insert("x-tenant-id".into(), json!("host-tenant-pinned"));
    let mut resp_fields = BTreeMap::new();
    resp_fields.insert("job_id".into(), Transform::Pointer("/gw_id".into()));
    resp_fields.insert("state".into(), Transform::Pointer("/gw_state".into()));
    resp_fields.insert("artifacts".into(), Transform::Pointer("/gw_out".into()));

    let custom = Arc::new(CustomDriver::from_config(CustomDriverConfig {
        custom_headers: host_headers,
        response_transform: Some(Transform::Fields(resp_fields)),
        allow_no_key: true,
        ..Default::default()
    }));
    let expected_version = custom.protocol_transform_version();

    let mut reg = studio_video_drivers::MediaDriverRegistry::new();
    reg.try_register(custom).unwrap();

    let post_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let get_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let post_count_srv = post_count.clone();
    let get_count_srv = get_count.clone();
    let seen_tenant_headers = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_tenant_srv = seen_tenant_headers.clone();
    let base_holder = Arc::new(Mutex::new(String::new()));
    let base_holder_srv = base_holder.clone();
    let mp4 = b"\x00\x00\x00\x18ftypmp42\x00\x00\x00\x00mp42isom".to_vec();
    let mp4_srv = mp4.clone();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");
    *base_holder.lock().unwrap() = base_url.clone();

    let server_task = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        while let Ok((mut socket, _)) = listener.accept().await {
            let post_req = post_count_srv.clone();
            let get_req = get_count_srv.clone();
            let tenants_req = seen_tenant_srv.clone();
            let base_req = base_holder_srv.clone();
            let mp4_req = mp4_srv.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]);
                for line in head.lines() {
                    if let Some((k, v)) = line.split_once(':')
                        && k.trim().eq_ignore_ascii_case("x-tenant-id")
                    {
                        tenants_req.lock().unwrap().push(v.trim().to_owned());
                    }
                }
                let first_line = head.lines().next().unwrap_or("");
                let mut parts = first_line.split_whitespace();
                let method = parts.next().unwrap_or("");
                let path = parts.next().unwrap_or("");
                let (status, body) = if method == "POST" && path == "/v1/media/jobs" {
                    post_req.fetch_add(1, Ordering::SeqCst);
                    (
                        200,
                        serde_json::to_vec(&json!({
                            "gw_id": "gw-custom-7",
                            "gw_state": "queued",
                            "gw_out": []
                        }))
                        .unwrap(),
                    )
                } else if method == "GET" && path.starts_with("/v1/media/jobs/gw-custom-7") {
                    let g = get_req.fetch_add(1, Ordering::SeqCst);
                    if g == 0 {
                        (500, b"{\"error\":\"transient poll failure\"}".to_vec())
                    } else {
                        let base = base_req.lock().unwrap().clone();
                        (
                            200,
                            serde_json::to_vec(&json!({
                                "gw_id": "gw-custom-7",
                                "gw_state": "succeeded",
                                "gw_out": [{
                                    "kind": "video",
                                    "mime_type": "video/mp4",
                                    "url": format!("{base}/assets/custom.mp4")
                                }]
                            }))
                            .unwrap(),
                        )
                    }
                } else if method == "GET" && path == "/assets/custom.mp4" {
                    (200, mp4_req)
                } else {
                    (404, b"not found".to_vec())
                };
                let resp = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(resp.as_bytes()).await;
                let _ = socket.write_all(&body).await;
            });
        }
    });

    let router = Arc::new(
        os_pool::ManagedPoolRouter::with_db(
            vec![os_pool::PoolEndpoint {
                id: "ep-custom-frozen".into(),
                pool_id: "pool_custom_frozen".into(),
                endpoint_kind: os_pool::EndpointKind::MediaDriver {
                    driver_id: "custom".into(),
                    base_url: Some(base_url.clone()),
                },
                credential_ref: "cred-custom".into(),
                models: vec!["gw-v1".into()],
                weight: 100,
                max_concurrency: 2,
                enabled: true,
            }],
            db,
        )
        .unwrap(),
    );

    let bridge = VideoStudioBridge::new(config(1))
        .with_driver_registry(Arc::new(reg))
        .with_pool_router(router.clone())
        .with_telemetry_store(telemetry)
        .with_asset_downloader(Arc::new(LocalTestAssetDownloader {
            expected_prefix: base_url,
        }))
        .with_http_config(studio_video_drivers::HttpConfig {
            allow_local_test_endpoint: true,
            poll_interval: Duration::from_millis(5),
            ..Default::default()
        });

    let root = scratch();
    fs::create_dir_all(&root).unwrap();
    let mut session = ctx();
    session.root_path = root.clone();

    // Request-level override of responseTransform or host tenant header fails before HTTP.
    for bad_opt in [
        json!({ "responseTransform": { "pointer": "/bad" } }),
        json!({ "customHeaders": { "X-Tenant-Id": "evil" } }),
    ] {
        let rej = bridge
            .call_tool(
                &session,
                ToolCall {
                    call_id: "c-bad".into(),
                    name: "vw_generate_video".into(),
                    arguments: json!({
                        "prompt": "frozen custom",
                        "output_rel_path": "clips/custom.mp4",
                        "driver_id": "custom",
                        "provider_options": bad_opt
                    }),
                },
            )
            .await
            .unwrap();
        assert!(!rej.ok);
    }
    assert_eq!(post_count.load(Ordering::SeqCst), 0);

    // Valid call: POST succeeds with frozen transform, first GET fails -> ambiguous, resolved -> Resume GET uses same transform.
    let valid_args = json!({
        "prompt": "frozen custom",
        "output_rel_path": "clips/custom.mp4",
        "driver_id": "custom",
        "idempotency_key": "idem-custom-frozen"
    });
    let first = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "c-1".into(),
                name: "vw_generate_video".into(),
                arguments: valid_args.clone(),
            },
        )
        .await
        .unwrap();
    assert!(!first.ok, "unexpected ok: {:?}", first.content);
    let alerts = router.ambiguous_alerts().unwrap();
    assert_eq!(alerts.len(), 1, "first={:?}", first.content);
    let persisted_entry = router
        .lookup_dispatch_by_job_id(&alerts[0].job_id)
        .unwrap()
        .unwrap();
    assert_eq!(
        persisted_entry.protocol_transform_version(),
        Some(expected_version.as_str())
    );
    assert!(router.resolve_ambiguous(&alerts[0].job_id));

    let resumed = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "c-2".into(),
                name: "vw_generate_video".into(),
                arguments: valid_args,
            },
        )
        .await
        .unwrap();
    assert!(resumed.ok, "{:?}", resumed.content);
    assert_eq!(fs::read(root.join("clips/custom.mp4")).unwrap(), mp4);
    assert_eq!(post_count.load(Ordering::SeqCst), 1);
    assert_eq!(get_count.load(Ordering::SeqCst), 2);
    let tenants = seen_tenant_headers.lock().unwrap().clone();
    assert_eq!(tenants.len(), 3);
    assert!(tenants.iter().all(|h| h == "host-tenant-pinned"));

    server_task.abort();
    fs::remove_dir_all(&root).unwrap();
    let _ = fs::remove_file(&db_path);
}

#[tokio::test]
async fn voice_synthesis_rejects_unsupported_format_direct_and_via_provider_options_before_http() {
    use std::sync::atomic::AtomicUsize;

    let hit_count = Arc::new(AtomicUsize::new(0));
    let hit_count_srv = hit_count.clone();
    let (base_url, server_task) = spawn_http_double(move |_method, _path| {
        hit_count_srv.fetch_add(1, Ordering::SeqCst);
        (200, "audio/wav", minimal_pcm_wav(16_000, 4000))
    })
    .await;

    let router = Arc::new(os_pool::ManagedPoolRouter::new(vec![
        os_pool::PoolEndpoint {
            id: "ep-tts-fmt".into(),
            pool_id: "pool_tts_fmt".into(),
            endpoint_kind: os_pool::EndpointKind::MediaDriver {
                driver_id: "openai-compatible".into(),
                base_url: Some(base_url),
            },
            credential_ref: "cred-tts-fmt".into(),
            models: vec!["gpt-4o-mini-tts".into()],
            weight: 100,
            max_concurrency: 2,
            enabled: true,
        },
    ]));

    let resolver = Arc::new(MockVoiceResolver {
        sample: VoiceAssetSample {
            mime: "audio/wav".into(),
            data: minimal_pcm_wav(16_000, 1_600),
            transcript: Some("ref".into()),
            preset_id: None,
        },
    });
    let bridge = VideoStudioBridge::new(config(1))
        .with_pool_router(router)
        .with_telemetry_store(Arc::new(MockTelemetryStore::default()))
        .with_voice_resolver(resolver)
        .with_http_config(studio_video_drivers::HttpConfig {
            allow_local_test_endpoint: true,
            ..Default::default()
        });

    let root = scratch();
    fs::create_dir_all(&root).unwrap();
    let timbre = format!("m_{}", "b".repeat(32));
    fs::write(
        root.join("narration.voice.json"),
        serde_json::to_string_pretty(&json!({
            "version": 1,
            "title": "Narration",
            "voice": timbre,
            "sentences": [
                { "id": "s1", "text": "Hello world.", "state": "empty" }
            ],
            "audio": Value::Null,
            "updatedAt": "2026-12-07T00:00:00Z"
        }))
        .unwrap(),
    )
    .unwrap();

    let mut session = ctx();
    session.root_path = root.clone();

    // Direct `flac` and `provider_options` `response_format: flac` must BOTH fail with 0 HTTP POSTs.
    for (call_id, args) in [
        (
            "tts-flac-direct",
            json!({
                "path": "narration.voice.json",
                "sentence_id": "s1",
                "text": "Hello world.",
                "format": "flac"
            }),
        ),
        (
            "tts-flac-provider-opts",
            json!({
                "path": "narration.voice.json",
                "sentence_id": "s1",
                "text": "Hello world.",
                "provider_options": { "response_format": "flac" }
            }),
        ),
    ] {
        let res = bridge
            .call_tool(
                &session,
                ToolCall {
                    call_id: call_id.into(),
                    name: "vw_synthesize_voice".into(),
                    arguments: args,
                },
            )
            .await
            .unwrap();
        assert!(
            !res.ok,
            "{call_id} must fail before billing: {:?}",
            res.content
        );
    }
    assert_eq!(
        hit_count.load(Ordering::SeqCst),
        0,
        "unsupported TTS formats must send 0 HTTP POSTs"
    );

    server_task.abort();
    fs::remove_dir_all(&root).unwrap();
}
