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

pub(super) fn ctx() -> StudioSessionCtx {
    StudioSessionCtx {
        studio_id: "video".into(),
        workspace_id: "ws-1".into(),
        root_path: PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        thread_id: "thr-1".into(),
        role_id: "director".into(),
        focus_json: None,
    }
}

pub(super) fn scratch() -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    std::env::temp_dir().join(format!(
        "meridian-video-bridge-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

pub(super) fn config(limit: usize) -> VideoWorkerConfig {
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

pub(super) struct ScriptedRunner {
    pub(super) calls: Arc<Mutex<Vec<crate::RenderJobSpec>>>,
    pub(super) block: bool,
    pub(super) slow: bool,
}

impl ScriptedRunner {
    pub(super) fn new() -> Arc<Self> {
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
pub(super) fn block_on<F: std::future::Future>(future: F) -> F::Output {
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

pub(super) struct RecordingSqliteTelemetryStore {
    pub(super) sqlite: os_telemetry::SqliteTelemetryStore,
    pub(super) media_jobs: Mutex<Vec<os_telemetry::MediaJobTelemetry>>,
}

impl RecordingSqliteTelemetryStore {
    pub(super) fn open_in_memory() -> Self {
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
pub(super) struct MockTelemetryStore {
    pub(super) media_jobs: Mutex<Vec<os_telemetry::MediaJobTelemetry>>,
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

pub(super) struct MockVoiceResolver {
    pub(super) sample: VoiceAssetSample,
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

pub(super) fn minimal_pcm_wav(sample_rate: u32, num_samples: u32) -> Vec<u8> {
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

pub(super) async fn spawn_http_double<F>(handler: F) -> (String, tokio::task::JoinHandle<()>)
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

pub(super) async fn unbilled_rejection_endpoint() -> (String, tokio::task::JoinHandle<()>) {
    spawn_http_double(|_, _| {
        (
            429,
            "application/json",
            br#"{"submission":{"accepted":false,"billed":false}}"#.to_vec(),
        )
    })
    .await
}

pub(super) struct LocalTestAssetDownloader {
    pub(super) expected_prefix: String,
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
