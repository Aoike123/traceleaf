use super::*;
use std::time::Duration;
use zeroize::Zeroizing;

fn assert_ambiguous(e: DriverError, id: Option<&str>) {
    assert!(!e.can_retry_across_accounts());
    assert!(
        matches!(e,DriverError::Ambiguous{after_write:true,ref remote_job_id,..} if remote_job_id.as_deref()==id),
        "{e:?}"
    );
}
fn image_request() -> MediaDriverRequest {
    req(Operation::Image, None, json!({"prompt":"one"}))
}

#[tokio::test]
async fn connection_failure_before_dispatch_is_retryable() {
    // Deterministic pre-connect failure via non-existent local transport endpoint + fault injection.
    #[cfg(windows)]
    let disconnected_builder = reqwest::Client::builder().windows_named_pipe(format!(
        r"\\.\pipe\LOCAL\meridian-driver-transport-closed-{}",
        std::process::id()
    ));
    #[cfg(not(windows))]
    let disconnected_builder = reqwest::Client::builder().unix_socket(format!(
        "/tmp/meridian-driver-transport-closed-{}.sock",
        std::process::id()
    ));
    let http = HttpClient::with_builder(
        "http://127.0.0.1:18080",
        Credentials::default(),
        config(),
        disconnected_builder,
    )
    .unwrap();
    let e = driver("openai-compatible")
        .execute(&http, &image_request())
        .await
        .unwrap_err();
    assert!(matches!(e, DriverError::Retryable { .. }), "{e:?}");
    assert!(e.can_retry_across_accounts());

    let faulted = HttpClient::new("http://127.0.0.1:18080", Credentials::default(), config())
        .unwrap()
        .with_connect_fault("deterministic pre-connect failure");
    let e2 = driver("openai-compatible")
        .execute(&faulted, &image_request())
        .await
        .unwrap_err();
    assert!(matches!(e2, DriverError::Retryable { .. }), "{e2:?}");
    assert!(e2.can_retry_across_accounts());
}

#[tokio::test]
async fn drop_after_entire_post_has_been_read() {
    let mock = Mock::start(vec![Reply::Drop]).await;
    let e = driver("custom")
        .execute(&mock.client(), &image_request())
        .await
        .unwrap_err();
    assert_ambiguous(e, None);
    let seen = mock.received().await;
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].json()["arguments"]["prompt"], "one");
}

#[tokio::test]
async fn dispatch_timeout_is_ambiguous() {
    let mock = Mock::start(vec![Reply::Stall(Duration::from_millis(450))]).await;
    let http = mock.with_config(HttpConfig {
        request_timeout: Duration::from_millis(250),
        ..config()
    });
    assert_ambiguous(
        driver("openai-compatible")
            .submit(&http, &image_request())
            .await
            .unwrap_err(),
        None,
    );
    assert_eq!(mock.received().await[0].method, "POST");
}

#[tokio::test]
async fn malformed_json_truncated_body_and_empty_success_fail_closed() {
    for reply in [
        Reply::Raw(200, "application/json", b"not-json".to_vec()),
        Reply::Truncated,
        Reply::Raw(204, "application/json", vec![]),
        Reply::Json(json!({"data":[]})),
    ] {
        let mock = Mock::start(vec![reply]).await;
        assert_ambiguous(
            driver("openai-compatible")
                .execute(&mock.client(), &image_request())
                .await
                .unwrap_err(),
            None,
        );
        assert_eq!(mock.received().await.len(), 1);
    }
}

#[tokio::test]
async fn malformed_base64_and_schema_keep_known_id() {
    for reply in [
        json!({"id":"accepted","data":[{"b64_json":"!@#$"}]}),
        json!({"id":"accepted","data":[{}]}),
    ] {
        let mock = Mock::start(vec![Reply::Json(reply)]).await;
        assert_ambiguous(
            driver("openai-compatible")
                .execute(&mock.client(), &image_request())
                .await
                .unwrap_err(),
            Some("accepted"),
        );
        mock.received().await;
    }
}

#[tokio::test]
async fn poll_drop_and_malformed_result_preserve_job() {
    for reply in [
        Reply::Drop,
        Reply::Raw(200, "application/json", b"[".to_vec()),
        Reply::Json(json!({"status":"unrecognized"})),
    ] {
        let mock = Mock::start(vec![Reply::Json(json!({"id":"paid"})), reply]).await;
        let e = driver("ark")
            .execute(
                &mock.client(),
                &req(Operation::Video, None, json!({"prompt":"x"})),
            )
            .await
            .unwrap_err();
        assert_ambiguous(e, Some("paid"));
        assert_eq!(
            mock.received()
                .await
                .iter()
                .map(|r| r.method.as_str())
                .collect::<Vec<_>>(),
            ["POST", "GET"]
        );
    }
}

#[tokio::test]
async fn rate_limited_poll_keeps_the_accepted_job_for_reconciliation() {
    for (name, reply) in [
        ("ark", Reply::Raw(429, "application/json", vec![])),
        (
            "minimax",
            Reply::Json(json!({"base_resp":{"status_code":1002}})),
        ),
    ] {
        let mock = Mock::start(vec![reply]).await;
        let job = RemoteJob {
            id: "paid".into(),
            handle: "paid".into(),
            operation: Operation::Video,
        };
        assert_ambiguous(
            driver(name).poll(&mock.client(), &job).await.unwrap_err(),
            Some("paid"),
        );
        let seen = mock.received().await;
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].method, "GET");
    }
}

#[tokio::test]
async fn unconfirmed_client_errors_are_ambiguous_and_secrets_do_not_leak() {
    for code in [400, 401, 403, 429] {
        let mock = Mock::start(vec![Reply::Raw(
            code,
            "application/json",
            br#"{"error":{"message":"test-key-opaque private-header-value"}}"#.to_vec(),
        )])
        .await;
        let e = driver("openai-compatible")
            .execute(&mock.client(), &image_request())
            .await
            .unwrap_err();
        assert!(matches!(e, DriverError::Ambiguous { .. }));
        assert!(!e.can_retry_across_accounts());
        let message = format!("{e:?} {e}");
        assert!(!message.contains("test-key-opaque") && !message.contains("private-header-value"));
        assert!(message.contains(&code.to_string()));
        assert!(message.contains("**** ****"));
        let seen = mock.received().await;
        assert_eq!(seen[0].headers["authorization"], "Bearer test-key-opaque");
        assert_eq!(seen[0].headers["x-account"], "private-header-value");
    }
}

#[tokio::test]
async fn enrollment_side_effect_blocks_fallback_if_submission_cannot_connect() {
    // Close the listening endpoint as soon as the voice has been created.
    let mock = Mock::start(vec![Reply::Json(json!({"output":{"voice_id":"created"}}))]).await;
    let request = req(
        Operation::Speech,
        None,
        json!({"text":"read","voice":{
            "kind":"managed-voice","id":"voice1","url":"https://cdn.example/sample.wav"
        }}),
    );
    let error = driver("dashscope")
        .execute(&mock.client(), &request)
        .await
        .unwrap_err();
    assert_ambiguous(error, None);
    let seen = mock.received().await;
    assert_eq!(seen[0].path, "/api/v1/services/audio/tts/customization");
}

#[tokio::test]
async fn result_fetch_after_completed_status_is_still_part_of_the_original_job() {
    let mock = Mock::start(vec![
        Reply::Json(json!({"request_id":"r1"})),
        Reply::Json(json!({"status":"COMPLETED"})),
        Reply::Drop,
    ])
    .await;
    assert_ambiguous(
        driver("fal")
            .execute(&mock.client(), &image_request())
            .await
            .unwrap_err(),
        Some("r1"),
    );
    let seen = mock.received().await;
    assert_eq!(
        seen.iter().map(|r| r.method.as_str()).collect::<Vec<_>>(),
        ["POST", "GET", "GET"]
    );
}

#[tokio::test]
async fn missing_generation_handles_fail_closed_for_each_queue() {
    for name in [
        "custom",
        "openai-compatible",
        "openrouter",
        "fal",
        "replicate",
        "dashscope",
        "ark",
        "minimax",
    ] {
        let mock = Mock::start(vec![Reply::Json(json!({}))]).await;
        let request = req(Operation::Video, None, json!({"prompt":"one"}));
        assert_ambiguous(
            driver(name)
                .submit(&mock.client(), &request)
                .await
                .unwrap_err(),
            None,
        );
        assert_eq!(mock.received().await.len(), 1);
    }
}

#[tokio::test]
async fn job_failure_diagnostics_redact_arbitrary_header_and_bearer() {
    let mock=Mock::start(vec![Reply::Json(json!({"job_id":"job","state":"failed","error":{"message":"test-key-opaque private-header-value Bearer another-token"}}))]).await;
    let r = driver("custom")
        .execute(&mock.client(), &image_request())
        .await
        .unwrap();
    assert_eq!(r.state, JobState::Failed);
    assert_eq!(r.error.as_deref(), Some("**** **** Bearer ****"));
    mock.received().await;
}

#[tokio::test]
async fn server_errors_and_redirects_cannot_replay_generation() {
    for reply in [
        Reply::Raw(500, "application/json", vec![]),
        Reply::Raw(503, "text/html", vec![]),
        Reply::Redirect,
    ] {
        let mock = Mock::start(vec![reply]).await;
        assert_ambiguous(
            driver("custom")
                .submit(&mock.client(), &image_request())
                .await
                .unwrap_err(),
            None,
        );
        assert_eq!(mock.received().await[0].method, "POST");
    }
}

#[tokio::test]
async fn response_size_limit_applies_before_parsing() {
    let mock = Mock::start(vec![Reply::Raw(200, "application/json", vec![b'x'; 65])]).await;
    let http = mock.with_config(HttpConfig {
        max_response_bytes: 64,
        ..config()
    });
    assert_ambiguous(
        driver("custom")
            .submit(&http, &image_request())
            .await
            .unwrap_err(),
        None,
    );
    mock.received().await;
}

#[tokio::test]
async fn bounded_poll_stops_after_configured_attempts() {
    let mock = Mock::start(vec![
        Reply::Json(json!({"job_id":"j"})),
        Reply::Json(json!({"state":"queued"})),
        Reply::Json(json!({"state":"running"})),
    ])
    .await;
    let http = mock.with_config(HttpConfig {
        max_poll_attempts: 2,
        ..config()
    });
    assert_ambiguous(
        driver("custom")
            .execute(&http, &image_request())
            .await
            .unwrap_err(),
        Some("j"),
    );
    assert_eq!(mock.received().await.len(), 3);
}

#[tokio::test]
async fn poll_deadline_includes_the_inflight_get() {
    let mock = Mock::start(vec![Reply::Stall(Duration::from_millis(450))]).await;
    let http = mock.with_config(HttpConfig {
        poll_timeout: Duration::from_millis(250),
        ..config()
    });
    let job = RemoteJob {
        id: "original".into(),
        handle: "original".into(),
        operation: Operation::Video,
    };
    assert_ambiguous(
        driver("ark").wait(&http, &job).await.unwrap_err(),
        Some("original"),
    );
    assert_eq!(mock.received().await[0].method, "GET");
}

#[tokio::test]
async fn invalid_endpoint_or_header_fails_before_io() {
    for url in [
        "ftp://host",
        "http://public.example/path",
        "https://user:secret@example.com",
        "https://example.com/?key=secret",
    ] {
        let e = HttpClient::new(url, Credentials::default(), config())
            .err()
            .unwrap();
        assert!(matches!(e, DriverError::Permanent { .. }));
        assert!(!e.to_string().contains("secret"));
    }
    assert!(
        Credentials::default()
            .with_header("x-api-key", Zeroizing::new("bad\r\nsecret".into()))
            .is_err()
    );
    let mock = Mock::start(vec![]).await;
    let e = driver("fal")
        .submit(
            &mock.client(),
            &req(Operation::Video, Some("../outside"), json!({"prompt":"x"})),
        )
        .await
        .unwrap_err();
    assert!(matches!(e, DriverError::Permanent { .. }));
    assert!(mock.received().await.is_empty());
}

#[tokio::test]
async fn header_only_auth_and_resumed_read_use_the_account_client() {
    let mock = Mock::start(vec![
        Reply::Json(json!({"id":"j"})),
        Reply::Json(json!({"state":"queued"})),
    ])
    .await;
    let credentials = Credentials::default()
        .with_header("x-api-key", Zeroizing::new("header-only-key".into()))
        .unwrap();
    let http = mock.with_credentials(credentials, config());
    let submitted = http
        .submit_json(&["jobs"], &json!({"prompt":"a"}))
        .await
        .unwrap();
    assert_eq!(submitted["id"], "j");
    let job = RemoteJob {
        id: "j".into(),
        handle: "j".into(),
        operation: Operation::Image,
    };
    assert_eq!(
        http.poll_job_json(&["jobs", &job.id], &job).await.unwrap()["state"],
        "queued"
    );
    let seen = mock.received().await;
    assert!(
        seen.iter()
            .all(|r| r.headers["x-api-key"] == "header-only-key"
                && !r.headers.contains_key("authorization"))
    );
    assert_eq!(seen[1].path, "/jobs/j");
}

#[tokio::test]
async fn only_an_explicit_unbilled_receipt_without_a_job_releases_a_submission() {
    for id in [None, Some("already-accepted")] {
        let mock = Mock::start(vec![Reply::Raw(
            409,
            "application/json",
            serde_json::to_vec(
                &json!({"submission":{"accepted":false,"billed":false},"job_id":id}),
            )
            .unwrap(),
        )])
        .await;
        let err = driver("openai-compatible")
            .submit(&mock.client(), &image_request())
            .await
            .unwrap_err();
        if let Some(id) = id {
            assert_ambiguous(err, Some(id));
        } else {
            assert!(matches!(err, DriverError::ConfirmedRejected { .. }));
        }
    }
}
