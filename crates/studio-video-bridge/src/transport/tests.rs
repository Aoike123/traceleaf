use super::*;
use serde_json::json;

fn echo_worker() -> NodeWorkerTransport {
    let script = r#"
            const lines = require('node:readline').createInterface({input: process.stdin});
            let held = [];
            function reply(id, result) {
                console.log(JSON.stringify({jsonrpc: '2.0', id, result}));
            }
            lines.on('line', line => {
                const {id, method} = JSON.parse(line);
                switch (method) {
                    case 'hold': held.push(id); break;
                    case 'count': reply(id, held.length); break;
                    case 'flush':
                        const count = held.length;
                        for (const old of held.splice(0)) reply(old, 'late');
                        reply(id, {flushed: count}); break;
                    case 'reverse':
                        reply(id, 'second');
                        for (const old of held.splice(0)) reply(old, 'first');
                        break;
                    case 'bad_frame': console.log('invalid frame'); break;
                    case 'eof': process.exit(0);
                    default: reply(id, method);
                }
            });
        "#;
    NodeWorkerTransport::new(
        NodeWorkerConfig::new("node", script, std::env::temp_dir()).with_node_args(["-e"]),
    )
}

#[tokio::test]
async fn late_cancelled_and_out_of_order_replies_are_routed_by_id() {
    let worker = Arc::new(echo_worker());
    let rpc = |method| RpcCall::new(method, json!({})).with_timeout(Duration::from_secs(5));
    assert_eq!(worker.call(rpc("warm")).await.unwrap(), "warm");
    let timed_out = worker
        .call(rpc("hold").with_timeout(Duration::from_millis(200)))
        .await;
    assert!(matches!(timed_out, Err(TransportError::Timeout(_))));
    assert_eq!(
        worker.call(rpc("flush")).await.unwrap(),
        json!({"flushed": 1})
    );

    let pending = worker.clone();
    let cancelled = tokio::spawn(async move { pending.call(rpc("hold")).await });
    tokio::time::timeout(Duration::from_secs(5), async {
        while worker.call(rpc("count")).await.unwrap() != 1 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    cancelled.abort();
    assert!(cancelled.await.unwrap_err().is_cancelled());
    assert_eq!(
        worker.call(rpc("flush")).await.unwrap(),
        json!({"flushed": 1})
    );

    let (first, second) =
        tokio::join!(biased; worker.call(rpc("hold")), worker.call(rpc("reverse")));
    assert_eq!(first.unwrap(), "first");
    assert_eq!(second.unwrap(), "second");
    worker.shutdown().await.unwrap();
}

#[tokio::test]
async fn framing_error_and_eof_fail_waiters_and_respawn() {
    let worker = echo_worker();
    let rpc = |method| RpcCall::new(method, json!({})).with_timeout(Duration::from_secs(5));
    for failure in ["bad_frame", "eof"] {
        let (pending, broken) =
            tokio::join!(biased; worker.call(rpc("hold")), worker.call(rpc(failure)));
        assert!(matches!(
            broken,
            Err(TransportError::Codec(_) | TransportError::Worker(_))
        ));
        assert_eq!(pending, broken);
        assert_eq!(worker.call(rpc("recovered")).await.unwrap(), "recovered");
    }
    worker.shutdown().await.unwrap();
}

/// Minimal executor for the async transport tests.
fn block_on<F: std::future::Future>(future: F) -> F::Output {
    use std::sync::Arc as StdArc;
    use std::task::{Context, Poll, Wake, Waker};

    struct NoopWake;
    impl Wake for NoopWake {
        fn wake(self: StdArc<Self>) {}
    }

    let waker = Waker::from(StdArc::new(NoopWake));
    let mut cx = Context::from_waker(&waker);
    let mut future = Box::pin(future);
    loop {
        match future.as_mut().poll(&mut cx) {
            Poll::Ready(value) => return value,
            Poll::Pending => std::thread::yield_now(),
        }
    }
}

#[test]
fn mock_transport_returns_scripted_results() {
    let mock = MockTransport::new()
        .with_result("worker/health", json!({ "ok": true }))
        .with_result("drivers/list", json!([{ "id": "ark" }]));
    block_on(async {
        let health = mock
            .call(RpcCall::new("worker/health", json!({})))
            .await
            .expect("health");
        assert_eq!(health["ok"], json!(true));

        let drivers = mock
            .call(RpcCall::new("drivers/list", json!({})))
            .await
            .expect("drivers");
        assert_eq!(drivers[0]["id"], "ark");

        assert_eq!(mock.call_count().await, 2);
        assert_eq!(mock.recorded_calls().await[0].method, "worker/health");
    });
}

#[test]
fn mock_transport_surfaces_scripted_errors_and_missing_methods() {
    let mock = MockTransport::new().with_error("render/enqueue", -32602, "bad params");
    block_on(async {
        let err = mock
            .call(RpcCall::new("render/enqueue", json!({})))
            .await
            .unwrap_err();
        match err {
            TransportError::Rpc { code, message } => {
                assert_eq!(code, -32602);
                assert_eq!(message, "bad params");
            }
            other => panic!("unexpected: {other:?}"),
        }

        let missing = mock
            .call(RpcCall::new("nope", json!({})))
            .await
            .unwrap_err();
        assert!(matches!(missing, TransportError::Rpc { .. }));
    });
}

#[test]
fn unavailable_transport_reports_its_reason() {
    let transport = UnavailableTransport::new("node binary not configured");
    block_on(async {
        let err = transport
            .call(RpcCall::new("ping", json!({})))
            .await
            .unwrap_err();
        assert!(matches!(err, TransportError::NotAttached(_)));
        assert!(err.to_string().contains("node binary not configured"));
        assert_eq!(transport.id(), "unavailable");
    });
}

#[test]
fn node_transport_refuses_a_missing_cwd() {
    let transport = NodeWorkerTransport::new(NodeWorkerConfig::new(
        "node",
        "src/index.ts",
        std::env::temp_dir().join("meridian-video-missing-cwd-xyz"),
    ));
    block_on(async {
        let err = transport
            .call(RpcCall::new("worker/health", json!({})))
            .await
            .unwrap_err();
        assert!(matches!(err, TransportError::NotAttached(_)));
        assert!(err.to_string().contains("cwd does not exist"));
    });
}

#[test]
fn node_transport_reports_a_missing_binary() {
    let cwd = std::env::temp_dir().join(format!("meridian-video-nobin-{}", std::process::id()));
    std::fs::create_dir_all(&cwd).expect("cwd");
    let transport = NodeWorkerTransport::new(NodeWorkerConfig::new(
        "meridian-definitely-not-a-real-node-binary",
        "src/index.ts",
        &cwd,
    ));
    block_on(async {
        let err = transport
            .call(RpcCall::new("worker/health", json!({})))
            .await
            .unwrap_err();
        assert!(matches!(err, TransportError::NotAttached(_)));
    });
    let _ = std::fs::remove_dir_all(&cwd);
}

#[test]
fn call_builder_sets_timeout() {
    let call = RpcCall::new("ping", json!({})).with_timeout(Duration::from_millis(5));
    assert_eq!(call.method, "ping");
    assert_eq!(call.timeout, Some(Duration::from_millis(5)));
}

#[test]
fn node_config_builders() {
    let cfg = NodeWorkerConfig::new("node", "src/index.ts", "/tmp")
        .with_node_args(["--experimental-strip-types"])
        .with_env("MERIDIAN_RENDER_LIMIT", "2");
    assert_eq!(
        cfg.node_args,
        vec!["--experimental-strip-types".to_string()]
    );
    assert_eq!(cfg.env[0].0, "MERIDIAN_RENDER_LIMIT");
    assert_eq!(cfg.spawn_timeout, DEFAULT_SPAWN_TIMEOUT);
    assert_eq!(cfg.call_timeout, DEFAULT_CALL_TIMEOUT);
}

#[test]
fn transport_for_entry_derives_a_cwd() {
    let transport = transport_for_entry("node", "workers/video-node/src/index.ts");
    assert!(transport.config().cwd.ends_with("workers/video-node"));
}

#[test]
fn codec_errors_convert_into_transport_errors() {
    let err: TransportError = CodecError::Parse("boom".into()).into();
    assert!(matches!(err, TransportError::Codec(_)));
    assert!(err.to_string().contains("boom"));
}

#[test]
fn id_mismatch_error_is_descriptive() {
    let err = TransportError::IdMismatch {
        expected: "1".into(),
        actual: "2".into(),
    };
    assert!(err.to_string().contains("expected 1, got 2"));
}
