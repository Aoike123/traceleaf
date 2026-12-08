use super::harness::*;
use super::*;
use std::{
    fs,
    sync::{Arc, Mutex, atomic::Ordering},
    time::Duration,
};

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
