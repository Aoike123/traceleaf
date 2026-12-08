use super::harness::*;
use super::*;
use std::{
    fs,
    path::PathBuf,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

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
