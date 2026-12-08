use super::*;

#[tokio::test]
async fn switch_track_pinned_conflict_requires_unpin_pool_and_clears_pin_atomically() {
    let data = temp_dir("pin-conflict-data");
    let ws_root = temp_dir("pin-conflict-ws");
    std::fs::create_dir_all(&ws_root).unwrap();
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    let ws = app
        .register_workspace("code", &ws_root.to_string_lossy(), None)
        .await
        .unwrap();
    let thr = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id,
            studio_id: "code".into(),
            role_id: "coder".into(),
            title: "Pinned Switch".into(),
            track: ExecutionTrack::Native {
                pool_id: "pool_a".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            },
            parent_thread_id: None,
            employee_id: None,
            combo_hub_id: None,
            usage_priority: Some(UsagePriority::Pinned {
                pool_id: "pool_a".into(),
            }),
            usage_priority_explicit: Some(true),
            pinned_pool_id: Some("pool_a".into()),
        })
        .await
        .unwrap();

    let target_b = ExecutionTrack::Native {
        pool_id: "pool_b".into(),
        model: "gpt-5.4".into(),
        reasoning_effort: None,
    };
    let conflict = app
        .switch_track(&thr.thread_id, target_b.clone(), None)
        .await
        .unwrap_err();
    assert!(matches!(conflict, AppError::Conflict(_)));
    let unchanged = app.db().thread(&thr.thread_id).unwrap().unwrap();
    assert_eq!(unchanged.pinned_pool_id.as_deref(), Some("pool_a"));

    let unpinned = app
        .switch_track(&thr.thread_id, target_b.clone(), Some(true))
        .await
        .unwrap();
    assert_eq!(unpinned.pinned_pool_id, None);
    assert_eq!(unpinned.usage_priority, UsagePriority::Matrix);
    assert_eq!(unpinned.track, target_b);

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn quota_guard_preserves_full_chain_and_auto_restores_s_b_s() {
    use std::collections::VecDeque;

    enum Step {
        QuotaExhausted { ttl_ms: i64 },
        Ok(&'static str),
    }

    #[derive(Default)]
    struct Transport {
        steps: Mutex<VecDeque<Step>>,
        seen_urls: Mutex<Vec<String>>,
        resets_at: std::sync::atomic::AtomicI64,
    }

    #[async_trait]
    impl WireTransport for Transport {
        async fn send(&self, request: WireRequest) -> Result<Box<dyn WireBody>, WireError> {
            self.seen_urls.lock().unwrap().push(request.url);
            let step = self.steps.lock().unwrap().pop_front().unwrap();
            match step {
                Step::QuotaExhausted { ttl_ms } => {
                    let resets_at_ms = os_core::time::now_ms() + ttl_ms;
                    self.resets_at
                        .store(resets_at_ms, std::sync::atomic::Ordering::Release);
                    Err(WireError::QuotaExhausted {
                        window: QuotaWindowKind::FiveHour,
                        resets_at_ms: Some(resets_at_ms),
                    })
                }
                Step::Ok(text) => Ok(Box::new(DummyBody {
                    chunks: VecDeque::from(vec![
                        format!(
                            "data: {{\"choices\":[{{\"delta\":{{\"content\":{:?}}},\"finish_reason\":\"stop\"}}]}}\n\ndata: [DONE]\n\n",
                            text
                        )
                        .into_bytes(),
                    ]),
                })),
            }
        }
    }

    struct DummyBody {
        chunks: VecDeque<Vec<u8>>,
    }

    #[async_trait]
    impl WireBody for DummyBody {
        async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>, WireError> {
            Ok(self.chunks.pop_front())
        }
    }

    let data = temp_dir("sbs-data");
    let ws_root = temp_dir("sbs-ws");
    std::fs::create_dir_all(&ws_root).unwrap();
    let transport = Arc::new(Transport {
        steps: Mutex::new(VecDeque::from(vec![
            Step::QuotaExhausted { ttl_ms: 90 },
            Step::Ok("fallback-b-1"),
            Step::Ok("fallback-b-2"),
            Step::Ok("restored-s"),
        ])),
        ..Default::default()
    });

    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            transport: Some(transport.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    for (id, pool, url) in [
        ("ep_s", "pool_s", "https://pool-s.example.invalid"),
        ("ep_b", "pool_b", "https://pool-b.example.invalid"),
    ] {
        app.upsert_pool_endpoint(crate::dto::UpsertPoolEndpointRequest {
            id: id.into(),
            pool_id: pool.into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: url.into(),
            },
            credential_ref: String::new(),
            models: vec!["gpt-5.4".into()],
            weight: Some(100),
            max_concurrency: Some(2),
            enabled: Some(true),
            secret: None,
        })
        .await
        .unwrap();
    }
    let hub = app
        .upsert_combo_hub(UpsertComboHubRequest {
            id: Some("hub_sbs".into()),
            name: "SBS".into(),
            description: String::new(),
            primary_track: None,
            step_assignments: vec![RoleCombinationSlot {
                role_id: "director".into(),
                label: "Director".into(),
                primary_pool_id: "pool_s".into(),
                fallback_pool_ids: vec!["pool_b".into()],
                model: Some("gpt-5.4".into()),
                auto_substitute: true,
                ..Default::default()
            }],
            param_priority: ParamPriority::Role,
        })
        .await
        .unwrap();

    let ws = app
        .register_workspace("video", &ws_root.to_string_lossy(), None)
        .await
        .unwrap();
    let thr = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id,
            studio_id: "video".into(),
            role_id: "director".into(),
            title: "SBS Restore".into(),
            track: ExecutionTrack::Native {
                pool_id: "pool_b".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            },
            parent_thread_id: None,
            employee_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();

    // Preserves existing track when primary_track is None on 3-arg switch.
    let preserved = app
        .switch_thread_combo_hub(&thr.thread_id, Some(&hub.id), None, None, None)
        .await
        .unwrap();
    assert_eq!(
        preserved.track,
        ExecutionTrack::Native {
            pool_id: "pool_b".into(),
            model: "gpt-5.4".into(),
            reasoning_effort: None,
        }
    );

    // Switch to full [S, B] adaptive chain and verify S -> B -> S recovery with track_json intact.
    let full_chain = ExecutionTrack::Adaptive {
        pool_chain: vec!["pool_s".into(), "pool_b".into()],
        model: Some("gpt-5.4".into()),
        reasoning_effort: None,
        preferred_cli_backend: None,
    };
    app.switch_track(&thr.thread_id, full_chain.clone(), None)
        .await
        .unwrap();

    let mut rx = app.runtime().subscribe();
    async fn wait_turn(
        rx: &mut tokio::sync::broadcast::Receiver<os_runtime::RuntimeEvent>,
        tid: &str,
    ) -> TurnFinishStatus {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let os_runtime::RuntimeEvent::TurnCompleted {
                    turn_id, status, ..
                } = rx.recv().await.unwrap()
                    && turn_id == tid
                {
                    return status;
                }
            }
        })
        .await
        .unwrap()
    }

    let t1 = app
        .send_turn(
            &thr.thread_id,
            TurnInput {
                text: "turn 1".into(),
                image_paths: vec![],
                focus_json: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        wait_turn(&mut rx, &t1.turn_id).await,
        TurnFinishStatus::Completed,
        "t1 failed: {:?}",
        app.runtime().turn_error(&thr.thread_id, &t1.turn_id)
    );

    // During cooldown, config resolver still preserves full [pool_s, pool_b] in track_json.
    let during_cooldown = app
        .switch_thread_combo_hub(
            &thr.thread_id,
            Some(&hub.id),
            None,
            Some(UsagePriority::Matrix),
            None,
        )
        .await
        .unwrap();
    assert_eq!(during_cooldown.track, full_chain);

    let t2 = app
        .send_turn(
            &thr.thread_id,
            TurnInput {
                text: "turn 2".into(),
                image_paths: vec![],
                focus_json: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        wait_turn(&mut rx, &t2.turn_id).await,
        TurnFinishStatus::Completed
    );

    let resets_at = transport
        .resets_at
        .load(std::sync::atomic::Ordering::Acquire);
    while os_core::time::now_ms() < resets_at {
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(
        app.quota_guards().select_pool("pool_s"),
        Some(PoolSelection::Subscription {
            pool_id: "pool_s".into()
        })
    );

    let t3 = app
        .send_turn(
            &thr.thread_id,
            TurnInput {
                text: "turn 3".into(),
                image_paths: vec![],
                focus_json: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        wait_turn(&mut rx, &t3.turn_id).await,
        TurnFinishStatus::Completed
    );

    {
        let urls = transport.seen_urls.lock().unwrap();
        assert_eq!(urls.len(), 4);
        assert!(urls[0].starts_with("https://pool-s.example.invalid"));
        assert!(urls[1].starts_with("https://pool-b.example.invalid"));
        assert!(urls[2].starts_with("https://pool-b.example.invalid"));
        assert!(urls[3].starts_with("https://pool-s.example.invalid"));
    }

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn adaptive_track_retains_full_pool_chain_across_quota_guard_and_recovers() {
    let data = temp_dir("adaptive-cooldown-recover-data");
    let ws_root = temp_dir("adaptive-cooldown-recover-ws");
    std::fs::create_dir_all(&ws_root).unwrap();
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    let ws = app
        .register_workspace("code", &ws_root.to_string_lossy(), None)
        .await
        .unwrap();
    for (id, pool) in [("ep_s", "pool_s"), ("ep_b", "pool_b")] {
        app.upsert_pool_endpoint(crate::dto::UpsertPoolEndpointRequest {
            id: id.into(),
            pool_id: pool.into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: "https://example.invalid".into(),
            },
            credential_ref: String::new(),
            models: vec!["gpt-5.4".into()],
            weight: Some(100),
            max_concurrency: Some(2),
            enabled: Some(true),
            secret: None,
        })
        .await
        .unwrap();
    }
    let hub = app
        .upsert_combo_hub(UpsertComboHubRequest {
            id: None,
            name: "Adaptive Cooldown Hub".into(),
            description: String::new(),
            primary_track: None,
            step_assignments: vec![RoleCombinationSlot {
                role_id: "coder".into(),
                label: "Coder".into(),
                primary_pool_id: "pool_s".into(),
                fallback_pool_ids: vec!["pool_b".into()],
                model: Some("gpt-5.4".into()),
                ..Default::default()
            }],
            param_priority: ParamPriority::Role,
        })
        .await
        .unwrap();

    let created = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id.clone(),
            studio_id: "code".into(),
            role_id: "coder".into(),
            title: "Cooldown Chain".into(),
            track: ExecutionTrack::Adaptive {
                pool_chain: vec!["pool_s".into(), "pool_b".into()],
                model: Some("gpt-5.4".into()),
                reasoning_effort: None,
                preferred_cli_backend: None,
            },
            parent_thread_id: None,
            employee_id: None,
            combo_hub_id: Some(hub.id.clone()),
            usage_priority: Some(UsagePriority::Matrix),
            usage_priority_explicit: Some(true),
            pinned_pool_id: None,
        })
        .await
        .unwrap();

    // Register a quota guard and mark pool_s exhausted; Adaptive chain must retain [pool_s, pool_b]
    // while annotating the per-turn in-chain fallback hint.
    let guard = app.quota_guards().register("pool_s", "pool_b");
    guard.mark_exhausted_at(
        os_core::time::now_ms(),
        Some(os_core::time::now_ms() + 60_000),
        QuotaWindowKind::FiveHour,
    );

    let during_cooldown = crate::config_resolver::resolve_thread_effective_track(
        app.db(),
        Some(app.pool_router().as_ref()),
        Some(app.quota_guards().as_ref()),
        &created.thread_id,
    )
    .unwrap();
    match &during_cooldown.track {
        ExecutionTrack::Adaptive { pool_chain, .. } => {
            assert_eq!(
                pool_chain,
                &vec!["pool_s".to_string(), "pool_b".to_string()]
            );
        }
        other => panic!("expected Adaptive track during quota exhaustion, got {other:?}"),
    }
    let hint = during_cooldown
        .context
        .substituted_from
        .as_deref()
        .expect("expected quota substitution hint while pool_s is exhausted");
    assert!(
        hint.contains("pool_s") && hint.contains("pool_b"),
        "expected hint to reference pool_s -> pool_b, got `{hint}`"
    );

    // Clear exhaustion -> pool_s stays first and substitution hint clears automatically.
    guard.clear();
    let after_recovery = crate::config_resolver::resolve_thread_effective_track(
        app.db(),
        Some(app.pool_router().as_ref()),
        Some(app.quota_guards().as_ref()),
        &created.thread_id,
    )
    .unwrap();
    match &after_recovery.track {
        ExecutionTrack::Adaptive { pool_chain, .. } => {
            assert_eq!(
                pool_chain,
                &vec!["pool_s".to_string(), "pool_b".to_string()]
            );
        }
        other => panic!("expected Adaptive track after recovery, got {other:?}"),
    }
    assert_eq!(after_recovery.context.substituted_from, None);

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}
