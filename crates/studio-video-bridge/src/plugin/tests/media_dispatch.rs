use super::harness::*;
use super::*;
use std::{
    fs,
    sync::{Arc, Mutex, atomic::Ordering},
};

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
async fn ambiguous_client_error_retains_remote_id_and_freezes_repeat_post() {
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = hits.clone();
    let (url, server) = spawn_http_double(move |method, _| {
        assert_eq!(method, "POST");
        count.fetch_add(1, Ordering::SeqCst);
        (
            409,
            "application/json",
            br#"{"job_id":"accepted-before-error","error":"conflict"}"#.to_vec(),
        )
    })
    .await;
    let router = Arc::new(os_pool::ManagedPoolRouter::new(vec![
        os_pool::PoolEndpoint {
            id: "gateway".into(),
            pool_id: "images".into(),
            endpoint_kind: os_pool::EndpointKind::MediaDriver {
                driver_id: "openai-compatible".into(),
                base_url: Some(url),
            },
            credential_ref: "key".into(),
            models: vec![],
            weight: 1,
            max_concurrency: 1,
            enabled: true,
        },
    ]));
    let bridge = VideoStudioBridge::new(config(1))
        .with_pool_router(router.clone())
        .with_telemetry_store(Arc::new(MockTelemetryStore::default()))
        .with_http_config(studio_video_drivers::HttpConfig {
            allow_local_test_endpoint: true,
            ..Default::default()
        });
    let mut session = ctx();
    session.root_path = scratch();
    fs::create_dir_all(&session.root_path).unwrap();
    for call in ["first", "repeat"] {
        let result = bridge.call_tool(&session, ToolCall {call_id:call.into(),name:"vw_generate_image".into(),
            arguments:json!({"prompt":"test","output_rel_path":"out/image.png","idempotency_key":"same"})}).await.unwrap();
        assert!(!result.ok);
    }
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    let alerts = router.ambiguous_alerts().unwrap();
    let row = router
        .lookup_dispatch_by_job_id(&alerts[0].job_id)
        .unwrap()
        .unwrap();
    assert_eq!(row.remote_job_id.as_deref(), Some("accepted-before-error"));
    assert_eq!(row.status, "ambiguous");
    assert!(!row.upstream_unbilled_proof());
    server.abort();
    fs::remove_dir_all(session.root_path).unwrap();
}
