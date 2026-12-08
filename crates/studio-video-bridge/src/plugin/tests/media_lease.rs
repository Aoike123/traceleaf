use super::harness::*;
use super::*;
use std::{
    fs,
    sync::{Arc, Mutex, atomic::Ordering},
    time::Duration,
};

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
    let download_entered = Arc::new(tokio::sync::Notify::new());
    let download_release = Arc::new(tokio::sync::Notify::new());
    let download_entered_srv = download_entered.clone();
    let download_release_srv = download_release.clone();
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
            let download_entered = download_entered_srv.clone();
            let download_release = download_release_srv.clone();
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
                    download_entered.notify_one();
                    download_release.notified().await;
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

    let mut bridge = VideoStudioBridge::new(config(1))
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
    bridge.media_gen.submit_lease_ttl_override_ms = Some(300);
    let bridge = Arc::new(bridge);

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
    tokio::time::timeout(Duration::from_secs(5), download_entered.notified())
        .await
        .unwrap();
    let row = || {
        router
            .lookup_dispatch_by_job_id(&alerts[0].job_id)
            .unwrap()
            .unwrap()
    };
    let before_download = row();
    tokio::time::sleep(Duration::from_millis(450)).await;
    assert!(row().lease_expires_at_ms() > before_download.lease_expires_at_ms());
    assert!(matches!(
        router
            .claim_resume_poll_lease(&alerts[0].job_id, before_download.dispatch_epoch, 300)
            .unwrap(),
        os_pool::ResumePollLeaseDecision::InProgress { .. }
    ));

    let id = os_core::locks::physical_dir_id(&root).unwrap();
    let write_lock = os_core::locks::acquire_file_lock(&os_core::locks::default_locks_dir().join(
        format!("video-workspace-{:x}-{:x}.lock", id.device_id, id.file_id),
    ))
    .unwrap();
    download_release.notify_one();
    let publishing = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let r = row();
            if r.status == "publishing" {
                break r;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("write must be fenced before waiting for the workspace lock");
    tokio::time::sleep(Duration::from_millis(450)).await;
    assert!(row().lease_expires_at_ms() > publishing.lease_expires_at_ms());
    assert!(matches!(
        router
            .claim_resume_poll_lease(&alerts[0].job_id, publishing.dispatch_epoch, 300)
            .unwrap(),
        os_pool::ResumePollLeaseDecision::NotResumable(_)
    ));
    assert!(!root.join("clips/original.mp4").exists());
    drop(write_lock);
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
