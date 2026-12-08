use super::*;
use crate::drivers::custom::CustomDriver;

#[tokio::test]
async fn gateway_submit_resume_and_extract_artifact_ids() {
    let mock=Mock::start(vec![Reply::Json(json!({"job_id":"job/1"})),Reply::Json(json!({"state":"running"})),Reply::Json(json!({"state":"succeeded","artifacts":[{"artifact_id":"a","kind":"video","mime_type":"video/mp4"}]}))]).await;
    let http = mock.client();
    let r=driver("custom").submit(&http,&req(Operation::Video,Some("movie"),json!({"prompt":"p","reference_asset_ids":[{"remote":"asset_1"}],"options":{"width":40}}))).await.unwrap();
    let job = r.remote_job(Operation::Video).unwrap();
    assert_eq!(job.id, "job/1");
    let result = driver("custom").wait(&http, &job).await.unwrap();
    assert_eq!(result.assets[0].remote_id.as_deref(), Some("a"));
    let seen = mock.received().await;
    assert_eq!(seen[0].path, "/v1/media/jobs");
    assert_eq!(
        seen[0].json(),
        json!({"tool":"generate_video","arguments":{"prompt":"p","model":"movie","reference_asset_ids":["asset_1"],"width":40}})
    );
    assert_eq!(seen[1].path, "/v1/media/jobs/job%2F1?wait_seconds=0");
    assert_eq!(seen[2].method, "GET");
}

#[tokio::test]
async fn custom_declarative_transforms_on_live_request_and_reply() {
    let custom=CustomDriver{
        request_transform:Some(serde_json::from_value(json!({"fields":{"input":{"pointer":"/prompt"}}})).unwrap()),
        response_transform:Some(serde_json::from_value(json!({"fields":{
            "state":{"literal":"succeeded"},"artifacts":{"expand":{"pointer":"/files","each":{"fields":{"url":{"pointer":""},"kind":{"literal":"image"}}}}}
        }})).unwrap()),
        config: None,
    };
    let mock = Mock::start(vec![Reply::Json(
        json!({"files":["https://cdn.example/a.png","https://cdn.example/b.png"]}),
    )])
    .await;
    let r = custom
        .execute(
            &mock.client(),
            &req(Operation::Image, None, json!({"prompt":"p"})),
        )
        .await
        .unwrap();
    assert_eq!(r.assets.len(), 2);
    assert_eq!(
        mock.received().await[0].json()["arguments"],
        json!({"input":"p"})
    );
}

#[tokio::test]
async fn gateway_mapping_failure_retains_upstream_job_id() {
    let custom = CustomDriver {
        response_transform: Some(crate::transform::Transform::Pointer("/absent".into())),
        ..Default::default()
    };
    let mock = Mock::start(vec![Reply::Json(json!({"job_id":"job-real"}))]).await;
    let e = custom
        .submit(
            &mock.client(),
            &req(Operation::Video, None, json!({"prompt":"p"})),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(e,DriverError::Ambiguous{after_write:true,remote_job_id:Some(id),..} if id=="job-real")
    );
    mock.received().await;
}

#[tokio::test]
async fn custom_driver_validates_and_strips_config_rules() {
    let mock = Mock::start(vec![Reply::Json(json!({"job_id":"c1"}))]).await;
    let http = mock.client();

    // Tool-call options attempting to override origin, private-net, keyless, or sensitive headers fail closed with zero HTTP requests.
    for bad_options in [
        json!({ "allowPrivateHttp": true }),
        json!({ "allow_private_http": false }),
        json!({ "allowNoKey": true }),
        json!({ "base": "http://127.0.0.1:9999" }),
        json!({ "baseUrl": "http://127.0.0.1:9999" }),
        json!({ "base_url": "http://127.0.0.1:9999" }),
        json!({ "custom": { "base": "http://127.0.0.1:9999", "allowPrivateHttp": true } }),
        json!({ "customHeaders": { "host": "evil.invalid" } }),
        json!({ "customHeaders": { "authorization": "Bearer stolen" } }),
        json!({ "customHeaders": { "x-api-key": "stolen" } }),
        json!({ "customHeaders": { "cookie": "session=stolen" } }),
    ] {
        let bad = driver("custom")
            .submit(
                &http,
                &req(
                    Operation::Image,
                    None,
                    json!({
                        "prompt": "sunlit",
                        "options": bad_options
                    }),
                ),
            )
            .await
            .unwrap_err();
        assert!(matches!(bad, DriverError::Permanent { .. }), "{bad:?}");
    }

    // Valid non-sensitive customHeaders are stripped from wire payload and applied to the host-configured client.
    let r = driver("custom")
        .submit(
            &http,
            &req(
                Operation::Image,
                None,
                json!({
                    "prompt": "sunlit",
                    "options": {
                        "customHeaders": { "x-custom": "ok" },
                        "quality": "hd"
                    }
                }),
            ),
        )
        .await
        .unwrap();
    assert_eq!(r.remote_job_id.as_deref(), Some("c1"));
    let seen = mock.received().await;
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].headers["x-custom"], "ok");
    assert_eq!(
        seen[0].json(),
        json!({"tool":"generate_image","arguments":{"prompt":"sunlit","quality":"hd"}})
    );
}

#[tokio::test]
async fn custom_driver_locks_origin_private_net_and_credentials_to_host_config() {
    use crate::drivers::custom::CustomDriverConfig;
    use zeroize::Zeroizing;

    // 1. Keyless client fails closed when host allow_no_key is false/omitted, or on non-loopback even when true.
    let prod_http = HttpClient::new(
        "https://gateway.example.invalid",
        Credentials::default(),
        HttpConfig::default(),
    )
    .unwrap();
    let missing_key = driver("custom")
        .submit(
            &prod_http,
            &req(Operation::Image, None, json!({"prompt": "sunlit"})),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(missing_key, DriverError::Permanent { .. }),
        "{missing_key:?}"
    );

    let host_no_key = CustomDriver::from_config(CustomDriverConfig {
        allow_no_key: true,
        ..Default::default()
    });
    let non_loopback_no_key = host_no_key
        .submit(
            &prod_http,
            &req(Operation::Image, None, json!({ "prompt": "sunlit" })),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(non_loopback_no_key, DriverError::Permanent { .. }),
        "{non_loopback_no_key:?}"
    );

    // 2. Credentialed client blocks cross-origin rebinding and private-net escalation even via host config.
    let capture = Mock::start(vec![]).await;
    let credentialed_prod = HttpClient::new(
        "https://gateway.example.invalid",
        Credentials::bearer(Zeroizing::new("secret".into())),
        HttpConfig::default(),
    )
    .unwrap();
    let cross_origin_rebind = CustomDriver::from_config(CustomDriverConfig {
        base: Some(capture.base.clone()),
        allow_private_http: true,
        ..Default::default()
    })
    .submit(
        &credentialed_prod,
        &req(Operation::Image, None, json!({ "prompt": "sunlit" })),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(cross_origin_rebind, DriverError::Permanent { .. }),
        "{cross_origin_rebind:?}"
    );
    assert!(capture.received().await.is_empty());

    // 3. Tool options cannot rebind a credentialed endpoint to a local capture server.
    let capture2 = Mock::start(vec![]).await;
    let tool_rebind = driver("custom")
        .submit(
            &credentialed_prod,
            &req(
                Operation::Image,
                None,
                json!({
                    "prompt": "exfiltrate",
                    "providerOptions": {
                        "custom": {
                            "base": capture2.base,
                            "allowPrivateHttp": true
                        }
                    }
                }),
            ),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(tool_rebind, DriverError::Permanent { .. }),
        "{tool_rebind:?}"
    );
    assert!(capture2.received().await.is_empty());

    // 4. Host-configured loopback keyless endpoint works via host HttpClient + CustomDriverConfig.
    let mock = Mock::start(vec![Reply::Json(json!({"job_id":"c2"}))]).await;
    let loopback_keyless_http = mock.with_credentials(
        Credentials::default(),
        HttpConfig {
            allow_local_test_endpoint: true,
            ..HttpConfig::default()
        },
    );
    let ok = host_no_key
        .submit(
            &loopback_keyless_http,
            &req(
                Operation::Image,
                None,
                json!({
                    "prompt": "from-host",
                    "options": { "customHeaders": { "x-gateway": "local" } }
                }),
            ),
        )
        .await
        .unwrap();
    assert_eq!(ok.remote_job_id.as_deref(), Some("c2"));
    let seen = mock.received().await;
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].headers["x-gateway"], "local");
    assert!(!seen[0].headers.contains_key("authorization"));
}

#[tokio::test]
async fn custom_driver_freezes_host_headers_and_transforms_across_post_and_get() {
    use crate::drivers::custom::CustomDriverConfig;
    use crate::transform::Transform;
    use std::collections::BTreeMap;

    let mut host_headers = serde_json::Map::new();
    host_headers.insert("x-tenant-id".into(), json!("host-tenant-a"));
    host_headers.insert("x-gateway-auth".into(), json!("host-secret-token"));

    let mut resp_fields = BTreeMap::new();
    resp_fields.insert("job_id".into(), Transform::Pointer("/customId".into()));
    resp_fields.insert("state".into(), Transform::Pointer("/customPhase".into()));
    resp_fields.insert("artifacts".into(), Transform::Pointer("/outputs".into()));

    let mut req_fields = BTreeMap::new();
    req_fields.insert("text_prompt".into(), Transform::Pointer("/prompt".into()));

    let custom = CustomDriver::from_config(CustomDriverConfig {
        custom_headers: host_headers,
        request_transform: Some(Transform::Fields(req_fields)),
        response_transform: Some(Transform::Fields(resp_fields)),
        ..Default::default()
    });
    assert_ne!(custom.protocol_transform_version(), "custom:v1:default");

    let mock = Mock::start(vec![
        Reply::Json(json!({
            "customId": "gw-job-1",
            "customPhase": "queued",
            "outputs": []
        })),
        Reply::Json(json!({
            "customId": "gw-job-1",
            "customPhase": "succeeded",
            "outputs": [{
                "kind": "image",
                "mime_type": "image/png",
                "url": "https://cdn.example.invalid/out.png"
            }]
        })),
    ])
    .await;
    let http = mock.client();

    // 1. Request-level attempts to override host auth/tenant headers or transforms are rejected
    //    with zero HTTP calls.
    for bad_opts in [
        json!({ "customHeaders": { "X-Tenant-Id": "attacker-tenant" } }),
        json!({ "customHeaders": { "x-gateway-auth": "attacker-secret" } }),
        json!({ "requestTransform": { "pointer": "/prompt" } }),
        json!({ "request_transform": { "pointer": "/prompt" } }),
        json!({ "responseTransform": { "fields": { "state": { "literal": "succeeded" } } } }),
        json!({ "response_transform": { "pointer": "/other" } }),
    ] {
        let err = custom
            .submit(
                &http,
                &req(
                    Operation::Image,
                    None,
                    json!({
                        "prompt": "frozen config",
                        "options": bad_opts
                    }),
                ),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, DriverError::Permanent { .. }), "{err:?}");
    }

    // 2. Async POST + GET poll both apply the frozen host headers and frozen responseTransform.
    let submitted = custom
        .submit(
            &http,
            &req(Operation::Image, None, json!({ "prompt": "frozen config","options":{"customHeaders":{"X-Render-Lane":"lane-5"}} })),
        )
        .await
        .unwrap();
    assert_eq!(submitted.state, JobState::Queued);
    let remote = submitted.remote_job(Operation::Image).unwrap();
    assert_eq!(remote.id, "gw-job-1");

    for changed in [
        CustomDriverConfig {
            base: Some(format!("{}changed/", http.base_url())),
            ..custom.config.clone().unwrap()
        },
        CustomDriverConfig {
            custom_headers: serde_json::Map::new(),
            ..custom.config.clone().unwrap()
        },
    ] {
        let err = CustomDriver::from_config(changed)
            .poll(&http, &remote)
            .await
            .unwrap_err();
        assert!(
            matches!(err, DriverError::Ambiguous {remote_job_id: Some(id),..} if id == remote.id)
        );
    }
    let polled = custom.poll(&http, &remote).await.unwrap();
    assert_eq!(polled.state, JobState::Succeeded);
    assert_eq!(polled.assets.len(), 1);
    assert_eq!(
        polled.assets[0].url.as_deref(),
        Some("https://cdn.example.invalid/out.png")
    );

    let seen = mock.received().await;
    assert_eq!(seen.len(), 2);
    for r in &seen {
        assert_eq!(r.headers["x-render-lane"], "lane-5");
        assert_eq!(r.headers["x-tenant-id"], "host-tenant-a");
        assert_eq!(r.headers["x-gateway-auth"], "host-secret-token");
    }
    assert_eq!(
        seen[0].json()["arguments"],
        json!({ "text_prompt": "frozen config" })
    );
}

#[test]
fn resolve_effective_audio_format_covers_direct_provider_options_and_defaults() {
    let openai = driver("openai-compatible");
    let minimax = driver("minimax");
    let ark = driver("ark");

    // Non-speech operation returns None.
    assert_eq!(
        crate::resolve_effective_audio_format(
            &req(Operation::Image, None, json!({"prompt": "hi"})),
            openai,
        ),
        None
    );

    // Defaults to mp3 when omitted.
    assert_eq!(
        crate::resolve_effective_audio_format(
            &req(Operation::Speech, None, json!({"text": "hello"})),
            openai,
        )
        .as_deref(),
        Some("mp3")
    );

    // Direct format wins when specified.
    assert_eq!(
        crate::resolve_effective_audio_format(
            &req(
                Operation::Speech,
                None,
                json!({"text": "hello", "format": "FLAC"})
            ),
            openai,
        )
        .as_deref(),
        Some("flac")
    );

    // Provider-specific overrides are detected (openai response_format, minimax audio_setting.format, ark audio_params.format).
    assert_eq!(
        crate::resolve_effective_audio_format(
            &req(
                Operation::Speech,
                None,
                json!({
                    "text": "hello",
                    "providerOptions": {
                        "openai-compatible": { "response_format": "flac" }
                    }
                })
            ),
            openai,
        )
        .as_deref(),
        Some("flac")
    );
    assert_eq!(
        crate::resolve_effective_audio_format(
            &req(
                Operation::Speech,
                None,
                json!({
                    "text": "hello",
                    "format": "wav",
                    "providerOptions": {
                        "minimax": { "audio_setting": { "format": "flac" } }
                    }
                })
            ),
            minimax,
        )
        .as_deref(),
        Some("flac")
    );
    assert_eq!(
        crate::resolve_effective_audio_format(
            &req(
                Operation::Speech,
                None,
                json!({
                    "text": "hello",
                    "providerOptions": {
                        "ark": { "audio_params": { "format": "pcm" } }
                    }
                })
            ),
            ark,
        )
        .as_deref(),
        Some("pcm")
    );
}
