use super::*;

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
async fn fork_followup_and_cross_track_handoff() {
    let f = Fixture::new(vec![Ok(chat("first")), Ok(chat("second"))], false);
    let thread = f.thread(native()).await;
    let mut rx = f.rt.subscribe();
    let a = f.rt.send_turn(&thread, input("one")).await.unwrap();
    let b = f.rt.enqueue_followup(&thread, input("two")).await.unwrap();
    let (leaf, status) = finish(&mut rx, &a).await;
    assert_eq!(status, TurnFinishStatus::Completed);
    assert_eq!(finish(&mut rx, &b).await.1, TurnFinishStatus::Completed);
    let fork = f.rt.fork_thread(&thread, &leaf, None).await.unwrap();
    assert_eq!(f.rt.transcript(&fork.thread_id).unwrap().messages.len(), 2);
    f.rt.switch_track(&fork.thread_id, cli()).await.unwrap();
    let c =
        f.rt.send_turn(&fork.thread_id, input("handoff"))
            .await
            .unwrap();
    assert_eq!(finish(&mut rx, &c).await.1, TurnFinishStatus::Completed);
    let frames = f.cli.frames.lock().unwrap();
    let text =
        frames.iter().find(|m| m["method"] == "turn/start").unwrap()["params"]["input"][0]["text"]
            .as_str()
            .unwrap();
    assert!(text.contains("first") && text.contains("handoff"));
    assert!(!text.contains("second"));
    let store = f.store.0.lock().unwrap();
    assert_ne!(store[0].dedupe_key, store[1].dedupe_key);
}

#[tokio::test]
async fn gemini_and_dsh_use_backend_frames_and_isolated_home() {
    for (backend, pool) in [(CliBackend::Gemini, "gemini"), (CliBackend::Dsh, "dsh")] {
        let f = Fixture::new(vec![], false);
        let thread = f
            .thread(ExecutionTrack::ExternalCli {
                backend: backend.clone(),
                pool_id: pool.into(),
                model: Some("m".into()),
                reasoning_effort: None,
            })
            .await;
        let mut rx = f.rt.subscribe();
        let turn = f.rt.send_turn(&thread, input("hello")).await.unwrap();
        assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Completed);
        let frames = f.cli.frames.lock().unwrap();
        if backend == CliBackend::Gemini {
            assert_eq!(frames[0]["params"]["protocolVersion"], 1);
            assert_eq!(frames[1]["method"], "session/new");
            assert_eq!(frames[1]["params"]["mcpServers"][0]["name"], "studio");
            assert_eq!(frames[2]["params"]["sessionId"], "s");
        } else {
            let open = frames
                .iter()
                .find(|m| m["method"] == "thread/start")
                .unwrap();
            assert_eq!(open["params"]["sandbox"], "read-only");
            assert_eq!(
                open["params"]["mcpServer"]["bearerTokenEnv"],
                "MERIDIAN_STUDIO_TOKEN"
            );
        }
        let home = std::env::temp_dir().join(pool);
        let env = cli_orchestrator::isolated_env(&home);
        for name in ["CODEX_HOME", "HOME", "USERPROFILE"] {
            assert_eq!(
                env[std::ffi::OsStr::new(name)].as_os_str(),
                home.as_os_str()
            );
        }
    }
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

#[tokio::test]
async fn duplicate_codex_usage_notifications_bill_each_model_call_once() {
    let f = Fixture::new(vec![], false);
    let frame = |n| {
        json!({"method":"thread/tokenUsage/updated","params":{
        "threadId":"session", "turnId":"t","tokenUsage":{
        "last":{"inputTokens":10,"cachedInputTokens":2,"outputTokens":8,"reasoningOutputTokens":3,"totalTokens":18},
        "total":{"totalTokens":n}}}})
    };
    *f.cli.notifications.lock().unwrap() = vec![frame(18), frame(18), frame(36), frame(18)];
    let tid = f.thread(cli()).await;
    let mut rx = f.rt.subscribe();
    let turn = f.rt.send_turn(&tid, input("ask")).await.unwrap();
    assert_eq!(finish(&mut rx, &turn).await.1, TurnFinishStatus::Completed);
    let calls = f.store.0.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_ne!(calls[0].dedupe_key, calls[1].dedupe_key);
    for c in calls.iter() {
        assert_eq!(
            (
                c.input_tokens,
                c.cache_read_tokens,
                c.output_tokens,
                c.reasoning_tokens
            ),
            (10, 2, 5, 3)
        );
        assert_eq!(
            (&c.thread_id, c.track_kind.as_str(), c.endpoint_id.as_str()),
            (&tid, "external_cli", "a")
        );
    }
}

#[tokio::test]
async fn sqlite_threads_and_forks_can_write_through_cli_in_their_own_worktrees() {
    let repo = TestDir::default();
    let worktrees = TestDir::default();
    let git = studio_code::git::GitRunner::default();
    git.run_ok(&repo.0, ["init", "--initial-branch=main"])
        .unwrap();
    git.run_ok(
        &repo.0,
        [
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-m",
            "initial",
        ],
    )
    .unwrap();
    let code = Arc::new(studio_code::CodeStudio::with_config(
        git,
        studio_code::worktree::WorktreeConfig {
            root: worktrees.0.clone(),
            ..Default::default()
        },
    ));
    let f = Fixture::configured(vec![], false, |cfg, cli, db| {
        cfg.workspaces.insert("ws".into(), repo.0.clone());
        cfg.studios.insert("code".into(), code.clone());
        cli.leases = Arc::new(os_governance::SqliteLeaseManager::new(db.clone()));
    });
    let parent =
        f.rt.create_thread(CreateThreadSpec {
            workspace_id: "ws".into(),
            studio_id: "code".into(),
            role_id: "editor".into(),
            title: "parent".into(),
            track: cli(),
            parent_thread_id: None,
        })
        .await
        .unwrap();
    let mut tid = parent.thread_id.clone();
    for content in ["parent", "fork"] {
        assert!(f.db.thread(&tid).unwrap().is_some());
        *f.cli.mcp_call.lock().unwrap() =
            Some(json!({"name":"code_write","arguments":{"path":"out.txt","content":content}}));
        let mut rx = f.rt.subscribe();
        let turn = f.rt.send_turn(&tid, input("write")).await.unwrap();
        let (node, status) = finish(&mut rx, &turn).await;
        assert_eq!(
            status,
            TurnFinishStatus::Completed,
            "{:?}",
            f.rt.turn_error(&tid, &turn)
        );
        assert_eq!(
            f.cli.mcp_results.lock().unwrap().last().unwrap()["result"]["isError"],
            false
        );
        let record = code.supervisor().record_for_thread(&tid).unwrap();
        assert_eq!(
            std::fs::read_to_string(record.worktree_path.join("out.txt")).unwrap(),
            content
        );
        assert!(!repo.0.join("out.txt").exists());
        if content == "parent" {
            tid =
                f.rt.fork_thread(&tid, &node, Some("fork".into()))
                    .await
                    .unwrap()
                    .thread_id;
            assert_eq!(
                f.db.thread(&tid)
                    .unwrap()
                    .unwrap()
                    .parent_thread_id
                    .as_ref(),
                Some(&parent.thread_id)
            );
        }
    }
    let record = code
        .supervisor()
        .record_for_thread(&parent.thread_id)
        .unwrap();
    let target = record.worktree_path.join("out.txt");
    let leases = os_governance::SqliteLeaseManager::new(f.db.clone());
    let key = "code:file:out.txt";
    leases.acquire(key, &tid, "code", 30_000).await.unwrap();
    let args = json!({"path":target});
    *f.cli.mcp_call.lock().unwrap() = Some(json!({"name":"code_revert","arguments":args}));
    let mut rx = f.rt.subscribe();
    let blocked =
        f.rt.send_turn(&parent.thread_id, input("revert"))
            .await
            .unwrap();
    finish(&mut rx, &blocked).await;
    let reply = f.cli.mcp_results.lock().unwrap().last().unwrap().clone();
    assert!(
        reply["error"]["message"]
            .as_str()
            .unwrap()
            .contains("LEASE_CONFLICT")
    );
    f.rt.switch_track(&parent.thread_id, native())
        .await
        .unwrap();
    let revert = ev(
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"r","function":{
        "name":"code_revert","arguments":args.to_string()}}]},"finish_reason":"tool_calls"}]}),
    );
    f.transport.responses.lock().unwrap().extend([
        Ok(revert.clone()),
        Ok(chat("blocked")),
        Ok(revert),
        Ok(chat("restored")),
    ]);
    let blocked =
        f.rt.send_turn(&parent.thread_id, input("revert"))
            .await
            .unwrap();
    assert_eq!(
        finish(&mut rx, &blocked).await.1,
        TurnFinishStatus::Completed
    );
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "parent");
    leases.release(key, &tid).await.unwrap();
    let allowed =
        f.rt.send_turn(&parent.thread_id, input("revert"))
            .await
            .unwrap();
    assert_eq!(
        finish(&mut rx, &allowed).await.1,
        TurnFinishStatus::Completed
    );
    assert!(!target.exists());
}

#[tokio::test]
async fn events_tool_payloads_and_cross_track_handoff_redact_split_secrets() {
    let secret = "sk-fakesecret0123456789";
    let credential = "opaque-test-credential";
    let mut stream = ev(
        json!({"choices":[{"delta":{"content":"answer sk-fake","reasoning_content":"think Bear"}}]}),
    );
    stream += &ev(
        json!({"choices":[{"delta":{"content":"secret0123456789.","reasoning_content":"er example-token."}}]}),
    );
    stream += &ev(
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c","function":{"name":"write","arguments":json!({"file":"a","access_token":"short-private-value"}).to_string()}}]},"finish_reason":"tool_calls"}]}),
    );
    stream += "data: [DONE]\n\n";
    let f = Fixture::configured(vec![Ok(stream), Ok(chat("done"))], false, |cfg, _, _| {
        cfg.redaction_secrets.push(credential.to_owned().into());
    });
    *f.studio.tool_content.lock().unwrap() =
        Some(json!({"nested":{"refresh_token":"another-private-value"},"text":credential}));
    let tid = f.thread(native()).await;
    let mut rx = f.rt.subscribe();
    let turn = f.rt.send_turn(&tid, input(credential)).await.unwrap();
    let mut answer = String::new();
    let mut reasoning = String::new();
    loop {
        let event = rx.recv().await.unwrap();
        let serialized = serde_json::to_string(&event).unwrap();
        for raw in [
            secret,
            credential,
            "short-private-value",
            "another-private-value",
            "example-token",
        ] {
            assert!(!serialized.contains(raw));
        }
        match event {
            RuntimeEvent::StreamDelta {
                channel: DeltaChannel::Text,
                text,
                ..
            } => answer.push_str(&text),
            RuntimeEvent::StreamDelta {
                channel: DeltaChannel::Reasoning,
                text,
                ..
            } => reasoning.push_str(&text),
            RuntimeEvent::TurnCompleted {
                turn_id, status, ..
            } => {
                assert_eq!((turn_id, status), (turn, TurnFinishStatus::Completed));
                break;
            }
            _ => {}
        }
    }
    assert_eq!(answer, "answer ****.done");
    assert_eq!(reasoning, "think Bearer ****");
    let transcript = serde_json::to_string(&f.rt.transcript(&tid).unwrap()).unwrap();
    f.rt.switch_track(&tid, cli()).await.unwrap();
    let next = f.rt.send_turn(&tid, input("continue")).await.unwrap();
    assert_eq!(finish(&mut rx, &next).await.1, TurnFinishStatus::Completed);
    let frames = f.cli.frames.lock().unwrap();
    let handoff = frames.iter().find(|f| f["method"] == "turn/start").unwrap()["params"]["input"]
        [0]["text"]
        .as_str()
        .unwrap();
    for safe in [&transcript[..], handoff] {
        assert!(safe.contains("answer ****."));
        for raw in [
            secret,
            credential,
            "short-private-value",
            "another-private-value",
            "example-token",
        ] {
            assert!(!safe.contains(raw));
        }
    }
}
