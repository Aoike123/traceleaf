use super::harness::*;
use super::*;
use async_trait::async_trait;
use serde_json::Value;
use std::{
    fs,
    sync::{Arc, atomic::Ordering},
};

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
