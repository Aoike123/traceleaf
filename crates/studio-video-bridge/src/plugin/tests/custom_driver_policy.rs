use super::harness::*;
use super::*;
use std::{
    fs,
    sync::{Arc, Mutex, atomic::Ordering},
    time::Duration,
};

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

    let original_config = CustomDriverConfig {
        custom_headers: host_headers,
        response_transform: Some(Transform::Fields(resp_fields)),
        allow_no_key: true,
        ..Default::default()
    };
    let custom = Arc::new(CustomDriver::from_config(original_config.clone()));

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
                        && (k.trim().eq_ignore_ascii_case("x-tenant-id")
                            || k.trim().eq_ignore_ascii_case("x-render-lane"))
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
        "idempotency_key": "idem-custom-frozen",
        "provider_options":{"customHeaders":{"X-Render-Lane":"tool-lane"}}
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
    assert!(
        persisted_entry
            .protocol_transform_version()
            .unwrap()
            .starts_with("custom-route:v2:")
    );
    assert!(router.resolve_ambiguous(&alerts[0].job_id));

    let mut headers = original_config.custom_headers.clone();
    headers.insert("x-tenant-id".into(), json!("changed-tenant"));
    for changed in [
        CustomDriverConfig {
            base: Some(format!("{base_url}/new-path")),
            ..original_config.clone()
        },
        CustomDriverConfig {
            custom_headers: headers,
            ..original_config
        },
    ] {
        let mut registry = studio_video_drivers::MediaDriverRegistry::new();
        registry
            .try_register(Arc::new(CustomDriver::from_config(changed)))
            .unwrap();
        let restarted = VideoStudioBridge::new(config(1))
            .with_driver_registry(Arc::new(registry))
            .with_pool_router(router.clone())
            .with_telemetry_store(telemetry.clone())
            .with_http_config(studio_video_drivers::HttpConfig {
                allow_local_test_endpoint: true,
                ..Default::default()
            });
        let mismatch = restarted
            .call_tool(
                &session,
                ToolCall {
                    call_id: "changed-config".into(),
                    name: "vw_generate_video".into(),
                    arguments: valid_args.clone(),
                },
            )
            .await
            .unwrap();
        assert!(
            mismatch.content[0]["error"]
                .as_str()
                .unwrap()
                .contains("routing configuration changed")
        );
    }
    assert_eq!(post_count.load(Ordering::SeqCst), 1);
    assert_eq!(get_count.load(Ordering::SeqCst), 1);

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
    assert_eq!(tenants.len(), 6);
    assert_eq!(
        tenants
            .iter()
            .filter(|h| *h == "host-tenant-pinned")
            .count(),
        3
    );
    assert_eq!(tenants.iter().filter(|h| *h == "tool-lane").count(), 3);

    server_task.abort();
    fs::remove_dir_all(&root).unwrap();
    let _ = fs::remove_file(&db_path);
}
