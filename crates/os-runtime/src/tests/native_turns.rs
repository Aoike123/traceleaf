use super::*;

#[tokio::test]
async fn git_worktree_manifest_and_release_flag_control_rebinding() {
    let project = TestDir::default();
    let worktree = TestDir::default();
    let studio = Arc::new(Studio {
        worktree: Some(worktree.0.clone()),
        ..Default::default()
    });
    let release = ev(json!({"choices":[{
        "delta":{"tool_calls":[{"index":0,"id":"release","function":{
            "name":"write","arguments":json!({"release":true}).to_string()
        }}]},"finish_reason":"tool_calls"
    }]}))
        + "data: [DONE]\n\n";
    let f = Fixture::configured(
        vec![Ok(release), Ok(tool_stream()), Ok(chat("ok"))],
        false,
        |cfg, _, _| {
            cfg.workspaces.insert("ws".into(), project.0.clone());
            cfg.studios.insert("studio".into(), studio.clone());
        },
    );
    let tid = f.thread(native()).await;
    let mut rx = f.rt.subscribe();
    let turn =
        f.rt.send_turn(&tid, input("release and write"))
            .await
            .unwrap();
    assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Completed);
    assert_eq!(studio.preparations.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn panicking_write_releases_leases_and_preserves_the_tool_reply() {
    let leases = Arc::new(Leases::default());
    let f = Fixture::configured(
        vec![Ok(tool_stream()), Ok(chat("next"))],
        false,
        |_, cli, _| {
            cli.leases = leases.clone();
        },
    );
    f.studio.panic_next_tool.store(true, Ordering::SeqCst);
    let tid = f.thread(native()).await;
    let mut rx = f.rt.subscribe();
    let failed = f.rt.send_turn(&tid, input("write")).await.unwrap();
    let queued = f.rt.send_turn(&tid, input("next")).await.unwrap();
    assert_eq!(finish(&mut rx, &failed).await.1, TurnFinishStatus::Failed);
    assert!(leases.held.lock().unwrap().is_empty());
    assert_eq!(
        finish(&mut rx, &queued).await.1,
        TurnFinishStatus::Completed
    );
    assert!(matches!(
        &f.rt.transcript(&tid).unwrap().messages[2],
        CanonicalMessage::Tool { result, .. } if !result.ok
    ));
}

#[tokio::test]
async fn image_attachments_are_opened_only_under_the_workspace() {
    let project = TestDir::default();
    let outside = TestDir::default();
    for p in [&project.0, &outside.0] {
        std::fs::write(p.join("image.png"), b"\x89PNG\r\n\x1a\nsample").unwrap();
    }
    let has_link = directory_link(&outside.0, &project.0.join("link"));
    let f = Fixture::configured(vec![Ok(chat("seen"))], false, |cfg, _, _| {
        cfg.workspaces.insert("ws".into(), project.0.clone());
    });
    let tid = f.thread(native()).await;
    let mut rx = f.rt.subscribe();
    for (path, status) in [
        (
            outside.0.join("image.png").to_str().unwrap(),
            TurnFinishStatus::Failed,
        ),
        ("../image.png", TurnFinishStatus::Failed),
        ("link/image.png", TurnFinishStatus::Failed),
        ("image.png", TurnFinishStatus::Completed),
    ] {
        if path == "link/image.png" && !has_link {
            continue;
        }
        let mut msg = input("image");
        msg.image_paths = vec![path.into()];
        let turn = f.rt.send_turn(&tid, msg).await.unwrap();
        assert_eq!(finish(&mut rx, &turn).await.1, status);
    }
    let requests = f.transport.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].1.to_string().contains("data:image/png;base64,"));
}

#[tokio::test]
async fn scoped_gate_consumes_token_and_checks_role_and_lease_before_write() {
    let studio = Arc::new(Studio::default());
    let leases = Arc::new(Leases::default());
    let cfg = ScopedMcpGateConfig {
        session_token: "bootstrap".into(),
        thread_id: "thread".into(),
        studio_id: "studio".into(),
        workspace_id: "ws".into(),
        max_verify_steer_retries: 1,
    };
    let mut gate = ScopedMcpGate::new(
        cfg,
        ctx(),
        studio.clone(),
        leases.clone(),
        Some(HashSet::from(["write".into()])),
        broadcast::channel(32).0,
        "turn".into(),
        10,
    )
    .unwrap();
    assert!(gate.list_tools().await.is_err());
    assert!(gate.authenticate("invalid").is_err());
    gate.authenticate("bootstrap").unwrap();
    assert!(gate.authenticate("bootstrap").is_err());
    assert_eq!(gate.list_tools().await.unwrap().len(), 1);
    let mut forbidden = call();
    forbidden.name = "read".into();
    assert!(gate.call_tool(forbidden).await.is_err());
    leases.deny.store(true, Ordering::SeqCst);
    assert!(gate.call_tool(call()).await.is_err());
    assert_eq!(studio.calls.load(Ordering::SeqCst), 0);
    assert!(!gate.has_writes());
    leases.deny.store(false, Ordering::SeqCst);
    let r = gate.call_tool(call()).await.unwrap();
    gate.call_tool(call()).await.unwrap();
    assert_eq!(studio.calls.load(Ordering::SeqCst), 1);
    assert!(gate.has_writes());
    assert!(
        r.content.last().unwrap()["text"]
            .as_str()
            .unwrap()
            .ends_with("</studio_state_delta>")
    );
    assert!(leases.held.lock().unwrap().contains("resource:a"));
    studio.fail_verify.store(2, Ordering::SeqCst);
    assert!(
        gate.verify_completed()
            .await
            .unwrap()
            .unwrap()
            .contains("fix a")
    );
    assert!(gate.verify_completed().await.is_err());
    assert_eq!(studio.targets.lock().unwrap()[0], vec!["a"]);
    gate.release().await.unwrap();
    assert!(leases.held.lock().unwrap().is_empty());
}

#[tokio::test]
async fn native_failover_reuses_history_and_records_one_success() {
    let f = Fixture::new(vec![Err(429), Ok(chat("ok"))], false);
    let thread = f.thread(native()).await;
    let mut rx = f.rt.subscribe();
    let turn = f.rt.send_turn(&thread, input("hello")).await.unwrap();
    let mut snapshots = vec![];
    let mut failovers = vec![];
    let mut recorded = 0;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match rx.recv().await.unwrap() {
                RuntimeEvent::ContextSnapshot { breakdown, .. } => {
                    snapshots.push(breakdown.total_tokens)
                }
                RuntimeEvent::PoolFailover {
                    from_endpoint,
                    to_endpoint,
                    ..
                } => failovers.push((from_endpoint, to_endpoint)),
                RuntimeEvent::UsageRecorded { .. } => {
                    assert_eq!(snapshots.len(), 2);
                    recorded += 1;
                }
                RuntimeEvent::TurnCompleted {
                    status, turn_id, ..
                } => {
                    assert_eq!(turn_id, turn);
                    assert_eq!(status, TurnFinishStatus::Completed);
                    break;
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(recorded, 1);
    assert_eq!(failovers, vec![(String::from("a"), String::from("b"))]);
    assert_eq!(snapshots[0], snapshots[1]);
    let sent = f.transport.requests.lock().unwrap();
    assert_eq!(sent.len(), 2);
    assert_ne!(sent[0].0, sent[1].0);
    assert_eq!(sent[0].1, sent[1].1);
    assert!(
        f.router.requests.lock().unwrap()[1]
            .exclude_endpoint_ids
            .contains("a")
    );
    let store = f.store.0.lock().unwrap();
    assert_eq!(store.len(), 1);
    let row = &store[0];
    assert_eq!(row.endpoint_id, "b");
    assert_eq!(
        (row.input_tokens, row.output_tokens, row.reasoning_tokens),
        (8, 5, 2)
    );
    assert!(row.ttft_ms.is_some() && row.stream_duration_ms.is_some());
    assert!(row.context.as_ref().unwrap().tools_schema > 0);
    assert!(row.dedupe_key.contains(&turn));
    assert_eq!(f.rt.transcript(&thread).unwrap().messages.len(), 2);
}

#[tokio::test]
async fn telemetry_measures_first_token_and_generation_interval() {
    let stream = ev(json!({"choices":[{"delta":{"content":"first"}}]})) + &chat("last");
    let f = Fixture::new(vec![Ok(stream)], false);
    f.transport.paced.store(true, Ordering::SeqCst);
    let tid = f.thread(native()).await;
    let mut rx = f.rt.subscribe();
    let turn = f.rt.send_turn(&tid, input("measure")).await.unwrap();
    assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Completed);
    let store = f.store.0.lock().unwrap();
    let call = &store[0];
    assert!(call.ttft_ms.unwrap() >= 5);
    let ms = call.stream_duration_ms.unwrap();
    assert!(ms >= 5);
    let tps = call.stream_tok_per_sec.unwrap();
    let elapsed_ms = call.output_tokens as f64 * 1000.0 / tps;
    assert!((elapsed_ms - ms as f64).abs() < 1.01);
}

#[tokio::test]
async fn native_write_pins_endpoint_and_forbids_retry() {
    let f = Fixture::new(vec![Ok(tool_stream()), Err(503), Ok(chat("wrong"))], false);
    let thread = f.thread(native()).await;
    let mut rx = f.rt.subscribe();
    let turn = f.rt.send_turn(&thread, input("write")).await.unwrap();
    assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Failed);
    assert_eq!(f.studio.calls.load(Ordering::SeqCst), 1);
    assert_eq!(f.router.requests.lock().unwrap().len(), 2);
    let sent = f.transport.requests.lock().unwrap();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].0, sent[1].0);
    assert_eq!(sent[1].1["messages"][3]["role"], "tool");
    assert_eq!(f.store.0.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn reacquired_lease_on_another_endpoint_cannot_send_after_a_write() {
    let f = Fixture::new(vec![Ok(tool_stream()), Ok(chat("wrong endpoint"))], false);
    f.router.routes.lock().unwrap().extend(["a", "b"]);
    let tid = f.thread(native()).await;
    let mut rx = f.rt.subscribe();
    let turn = f.rt.send_turn(&tid, input("write")).await.unwrap();
    assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Failed);
    assert_eq!(f.router.requests.lock().unwrap().len(), 2);
    assert_eq!(f.transport.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_read_after_a_write_keeps_the_endpoint_pinned() {
    let read = tool_stream()
        .replace("\"write\"", "\"read\"")
        .replace("\"id\":\"c\"", "\"id\":\"r\"");
    let f = Fixture::new(
        vec![Ok(tool_stream()), Ok(read), Err(429), Ok(chat("finished"))],
        false,
    );
    let thread = f.thread(native()).await;
    let mut rx = f.rt.subscribe();
    let turn =
        f.rt.send_turn(&thread, input("write then inspect"))
            .await
            .unwrap();
    assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Failed);
    let requests = f.transport.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert!(requests.iter().all(|r| r.0 == requests[0].0));
    assert_eq!(f.studio.calls.load(Ordering::SeqCst), 2);
    assert_eq!(f.store.0.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn cancellation_interrupts_a_pending_transport() {
    let f = Fixture::new(vec![], false);
    let thread = f.thread(native()).await;
    let mut rx = f.rt.subscribe();
    let id = f.rt.send_turn(&thread, input("wait")).await.unwrap();
    loop {
        if matches!(
            rx.recv().await.unwrap(),
            RuntimeEvent::ContextSnapshot { .. }
        ) {
            break;
        }
    }
    f.rt.cancel(&thread).await.unwrap();
    assert_eq!(finish(&mut rx, &id).await.1, TurnFinishStatus::Cancelled);
    assert!(f.store.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn truncated_native_streams_persist_reported_usage_without_executing_tools() {
    use LlmProtocol::*;
    let chat_usage = json!({"choices":[],"usage":{"prompt_tokens":8,"completion_tokens":7,"completion_tokens_details":{"reasoning_tokens":2}}});
    for (proto, stream) in [
        (
            AnthropicMessages,
            ev(json!({"type":"message_start","message":{"usage":{"input_tokens":8}}}))
                + &ev(
                    json!({"type":"message_delta","delta":{"stop_reason":"max_tokens"},"usage":{"output_tokens":7,"output_tokens_details":{"thinking_tokens":2}}}),
                ),
        ),
        (
            OpenaiResponses,
            ev(
                json!({"type":"response.incomplete","response":{"incomplete_details":{"reason":"max_output_tokens"},
            "usage":{"input_tokens":8,"output_tokens":7,"output_tokens_details":{"reasoning_tokens":2}}}}),
            ),
        ),
        (
            OpenaiCompletions,
            ev(json!({"choices":[{"delta":{},"finish_reason":"length"}]}))
                + &ev(chat_usage.clone())
                + "data: [DONE]\n\n",
        ),
        (OpenaiCompletions, ev(chat_usage)),
        (
            GoogleGenerativeAi,
            ev(
                json!({"candidates":[{"finishReason":"MAX_TOKENS"}],"usageMetadata":{"promptTokenCount":8,"candidatesTokenCount":5,"thoughtsTokenCount":2}}),
            ),
        ),
    ] {
        let f = Fixture::new(vec![Ok(stream)], false);
        *f.router.protocol.lock().unwrap() = Some(proto.clone());
        let tid = f.thread(native()).await;
        let mut rx = f.rt.subscribe();
        let turn = f.rt.send_turn(&tid, input("ask")).await.unwrap();
        assert_eq!(
            finish(&mut rx, &turn).await.1,
            TurnFinishStatus::Failed,
            "{proto:?}"
        );
        let calls = f.store.0.lock().unwrap();
        assert_eq!(calls.len(), 1, "{proto:?}");
        assert_eq!(
            (
                calls[0].input_tokens,
                calls[0].output_tokens,
                calls[0].reasoning_tokens
            ),
            (8, 5, 2)
        );
        assert_eq!(f.studio.calls.load(Ordering::SeqCst), 0);
    }
}
