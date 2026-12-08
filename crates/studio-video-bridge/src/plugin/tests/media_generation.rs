use super::harness::*;
use super::*;
use std::{
    fs,
    sync::{Arc, Mutex, atomic::Ordering},
    time::Duration,
};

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
