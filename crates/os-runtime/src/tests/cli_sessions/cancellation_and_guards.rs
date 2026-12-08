use super::*;

#[tokio::test]
async fn cancelling_a_cli_turn_interrupts_an_inflight_mcp_write() {
    let f = Fixture::new(vec![], true);
    f.studio.block_tool.store(true, Ordering::SeqCst);
    let tid = f.thread(cli()).await;
    let mut rx = f.rt.subscribe();
    let turn = f.rt.send_turn(&tid, input("write")).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !matches!(
            rx.recv().await.unwrap(),
            RuntimeEvent::ToolCallStarted { .. }
        ) {}
    })
    .await
    .unwrap();
    f.rt.cancel(&tid).await.unwrap();
    let (node, status) =
        tokio::time::timeout(std::time::Duration::from_secs(2), finish(&mut rx, &turn))
            .await
            .expect("an MCP write kept the cancelled CLI alive");
    assert_eq!(status, TurnFinishStatus::Cancelled);
    assert_eq!(
        f.db.thread(&tid)
            .unwrap()
            .unwrap()
            .active_leaf_id
            .as_deref(),
        Some(node.as_str())
    );
    assert_eq!(f.studio.calls.load(Ordering::SeqCst), 1);
}
#[tokio::test]
async fn cli_rechecks_other_account_homes_immediately_before_launch() {
    let f = Fixture::new(vec![], false);
    let first = f.router.homes.0.join("a");
    let second = f.router.homes.0.join("b");
    std::fs::remove_dir(&second).unwrap();
    if !directory_link(&first, &second) {
        // An endpoint can also directly reference another account's physical HOME.
        std::fs::create_dir(&second).unwrap();
        *f.router.home_override.lock().unwrap() = Some(second);
    }
    let tid = f.thread(cli()).await;
    let mut rx = f.rt.subscribe();
    let turn = f.rt.send_turn(&tid, input("ask")).await.unwrap();
    assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Failed);
    assert_eq!(f.cli.launches.load(Ordering::SeqCst), 0);
    assert!(f.cli.frames.lock().unwrap().is_empty());
}
#[tokio::test]
async fn cli_verification_retries_on_same_session_then_fails_at_bound() {
    for (failures, expected) in [
        (2, TurnFinishStatus::Completed),
        (3, TurnFinishStatus::Failed),
    ] {
        let f = Fixture::new(vec![], false);
        f.studio.fail_verify.store(failures, Ordering::SeqCst);
        let thread = f.thread(cli()).await;
        let mut rx = f.rt.subscribe();
        let turn = f.rt.send_turn(&thread, input("edit")).await.unwrap();
        assert_eq!(finish(&mut rx, &turn).await.1, expected);
        assert_eq!(f.cli.launches.load(Ordering::SeqCst), 1);
        assert_eq!(f.studio.verify.load(Ordering::SeqCst), 3);
        let frames = f.cli.frames.lock().unwrap();
        let repairs = frames
            .iter()
            .filter(|m| m["method"] == "turn/steer")
            .collect::<Vec<_>>();
        assert_eq!(repairs.len(), 2);
        assert!(repairs.iter().all(|m| {
            m["params"]["threadId"] == "session"
                && m["params"]["input"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("fix a")
        }));
    }
}
#[tokio::test]
async fn cli_write_through_mcp_blocks_account_failover() {
    let f = Fixture::new(vec![], true);
    let thread = f.thread(cli()).await;
    let mut rx = f.rt.subscribe();
    let turn = f.rt.send_turn(&thread, input("edit")).await.unwrap();
    assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Failed);
    assert_eq!(
        f.studio.calls.load(Ordering::SeqCst),
        1,
        "failure {:?}, MCP replies {:?}",
        f.rt.turn_error(&thread, &turn),
        f.cli.mcp_results.lock().unwrap()
    );
    assert_eq!(f.cli.launches.load(Ordering::SeqCst), 1);
    assert_eq!(f.router.requests.lock().unwrap().len(), 1);
    assert!(matches!(
        f.rt.transcript(&thread).unwrap().messages.last(),
        Some(CanonicalMessage::Tool { .. })
    ));
}
#[tokio::test]
async fn partial_cli_write_followed_by_429_keeps_original_account() {
    let f = Fixture::new(vec![], true);
    let path = f.router.homes.0.join("partial.txt");
    *f.studio.partial_write.lock().unwrap() = Some(path.clone());
    let tid = f.thread(cli()).await;
    let mut rx = f.rt.subscribe();
    let turn = f.rt.send_turn(&tid, input("edit")).await.unwrap();
    assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Failed);
    assert_eq!(std::fs::read(path).unwrap(), b"partial");
    assert_eq!(
        f.cli.mcp_results.lock().unwrap()[0]["result"]["isError"],
        true
    );
    assert_eq!(f.studio.calls.load(Ordering::SeqCst), 1);
    assert_eq!(f.cli.launches.load(Ordering::SeqCst), 1);
    assert_eq!(f.router.requests.lock().unwrap().len(), 1);
    assert!(
        f.rt.turn_error(&tid, &turn)
            .unwrap()
            .unwrap()
            .contains("limited")
    );
}
#[tokio::test]
async fn cli_lease_rejection_before_dispatch_still_allows_failover() {
    let f = Fixture::configured(vec![], true, |_, cli, _| {
        let leases = Leases::default();
        leases.deny.store(true, Ordering::SeqCst);
        cli.leases = Arc::new(leases);
    });
    let tid = f.thread(cli()).await;
    let mut rx = f.rt.subscribe();
    let turn = f.rt.send_turn(&tid, input("edit")).await.unwrap();
    assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Completed);
    assert_eq!(f.studio.calls.load(Ordering::SeqCst), 0);
    assert_eq!(f.cli.launches.load(Ordering::SeqCst), 2);
    assert!(
        f.router.requests.lock().unwrap()[1]
            .exclude_endpoint_ids
            .contains("a")
    );
}
#[tokio::test]
async fn cli_events_mcp_replies_and_native_handoff_redact_secrets() {
    let f = Fixture::new(vec![Ok(chat("ok"))], false);
    *f.cli.mcp_call.lock().unwrap() =
        Some(json!({"name":"write","arguments":{"access_token":"private-argument"}}));
    *f.studio.tool_content.lock().unwrap() =
        Some(json!({"nested":{"refresh_token":"private-result"}}));
    *f.cli.notifications.lock().unwrap() = ["sk-split", "secret0123456789 "]
        .into_iter()
        .map(|s| json!({"method":"item/agentMessage/delta","params":{"delta":s}}))
        .collect();
    let tid = f.thread(cli()).await;
    let mut rx = f.rt.subscribe();
    f.rt.send_turn(&tid, input("edit")).await.unwrap();
    let mut text = String::new();
    loop {
        let evt = rx.recv().await.unwrap();
        assert!(
            !serde_json::to_string(&evt)
                .unwrap()
                .contains("private-argument")
        );
        match evt {
            RuntimeEvent::StreamDelta { text: chunk, .. } => text.push_str(&chunk),
            RuntimeEvent::TurnCompleted { status, .. } => {
                assert_eq!(status, TurnFinishStatus::Completed);
                break;
            }
            _ => {}
        }
    }
    assert_eq!(text, "**** reply");
    let reply = f.cli.mcp_results.lock().unwrap()[0].to_string();
    assert!(reply.contains("****") && !reply.contains("private-result"));
    f.rt.switch_track(&tid, native()).await.unwrap();
    let turn = f.rt.send_turn(&tid, input("continue")).await.unwrap();
    assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Completed);
    let handoff = f.transport.requests.lock().unwrap()[0].1.to_string();
    assert!(handoff.contains("**** reply"));
    for secret in [
        "private-argument",
        "private-result",
        "splitsecret0123456789",
    ] {
        assert!(!handoff.contains(secret));
    }
}
