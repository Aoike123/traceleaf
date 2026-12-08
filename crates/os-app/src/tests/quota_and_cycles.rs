use super::*;

#[tokio::test]
async fn quota_guard_auto_registers_across_routes_hubs_restart_and_adaptive_turns() {
    use os_pool::{PoolSelection, QuotaWindowKind};
    use os_runtime::RuntimeEvent;
    use std::collections::VecDeque;

    enum Step {
        QuotaExhausted { ttl_ms: i64 },
        Ok(&'static str),
    }

    #[derive(Default)]
    struct QuotaTransport {
        steps: Mutex<VecDeque<Step>>,
        seen_urls: Mutex<Vec<String>>,
        recorded_resets_at: std::sync::atomic::AtomicI64,
    }

    #[async_trait]
    impl WireTransport for QuotaTransport {
        async fn send(&self, request: WireRequest) -> Result<Box<dyn WireBody>, WireError> {
            self.seen_urls.lock().unwrap().push(request.url);
            let step = self
                .steps
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(Step::Ok("default"));
            match step {
                Step::QuotaExhausted { ttl_ms } => {
                    let resets_at_ms = os_core::time::now_ms() + ttl_ms;
                    self.recorded_resets_at
                        .store(resets_at_ms, std::sync::atomic::Ordering::Release);
                    Err(WireError::QuotaExhausted {
                        resets_at_ms: Some(resets_at_ms),
                        window: QuotaWindowKind::FiveHour,
                    })
                }
                Step::Ok(text) => {
                    let sse = format!(
                        "data: {{\"choices\":[{{\"delta\":{{\"content\":\"{text}\"}},\"finish_reason\":\"stop\"}}]}}\n\ndata: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":5,\"completion_tokens\":3}}}}\n\ndata: [DONE]\n\n"
                    );
                    Ok(Box::new(OnceBody(Some(sse.into_bytes()))))
                }
            }
        }
    }

    let base = temp_dir("quota-auto-reg");
    let data_dir = base.join("data");
    let ws_root = base.join("ws");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&ws_root).unwrap();
    let db_path = data_dir.join("meridian.db");

    // Phase 1: Configure role_routes + combo_hubs (NO manual quota_guards.register calls).
    {
        let app = MeridianApp::open_at(
            db_path.clone(),
            VideoWorkerConfig {
                data_dir: data_dir.clone(),
                ..Default::default()
            },
            AppOptions {
                data_dir: Some(data_dir.clone()),
                worktree_root: Some(base.join("worktrees")),
                ..Default::default()
            },
        )
        .unwrap();

        assert!(app.quota_guards().get("route_pri").is_none());
        app.set_role_route(crate::dto::SetRoleRouteRequest {
            role_id: "writer".into(),
            studio_id: "video".into(),
            primary_pool_id: "route_pri".into(),
            fallback_pool_ids: vec!["route_fb".into()],
            primary_track: None,
        })
        .await
        .unwrap();
        assert_eq!(
            app.quota_guards()
                .get("route_pri")
                .map(|g| g.fallback_pool_id().to_owned()),
            Some("route_fb".to_owned())
        );

        app.upsert_combo_hub(crate::dto::UpsertComboHubRequest {
            id: Some("hub_auto_qg".into()),
            name: "Auto QG Hub".into(),
            description: String::new(),
            primary_track: Some(ExecutionTrack::Adaptive {
                pool_chain: vec!["hub_sub".into(), "hub_fb".into()],
                model: Some("m".into()),
                reasoning_effort: None,
                preferred_cli_backend: None,
            }),
            step_assignments: vec![crate::dto::RoleCombinationSlot {
                role_id: "qa".into(),
                label: "QA".into(),
                primary_pool_id: "slot_sub".into(),
                fallback_pool_ids: vec!["slot_fb".into()],
                ..Default::default()
            }],
            param_priority: crate::dto::ParamPriority::Role,
        })
        .await
        .unwrap();
        assert_eq!(
            app.quota_guards()
                .get("hub_sub")
                .map(|g| g.fallback_pool_id().to_owned()),
            Some("hub_fb".to_owned())
        );
        assert_eq!(
            app.quota_guards()
                .get("slot_sub")
                .map(|g| g.fallback_pool_id().to_owned()),
            Some("slot_fb".to_owned())
        );
        let _ = app.shutdown().await;
    }

    // Phase 2: Reopen from disk and verify MeridianApp::build seeds guards + BootstrapState.recent_media_jobs + Adaptive turns.
    let transport = Arc::new(QuotaTransport::default());
    {
        let mut steps = transport.steps.lock().unwrap();
        steps.push_back(Step::QuotaExhausted { ttl_ms: 1_500 });
        steps.push_back(Step::Ok("t1-fb"));
        steps.push_back(Step::Ok("t2-skip-pri"));
        steps.push_back(Step::Ok("t3-recovered"));
    }

    let app = MeridianApp::open_at(
        db_path,
        VideoWorkerConfig {
            data_dir: data_dir.clone(),
            ..Default::default()
        },
        AppOptions {
            data_dir: Some(data_dir.clone()),
            worktree_root: Some(base.join("worktrees")),
            transport: Some(transport.clone()),
            ..Default::default()
        },
    )
    .unwrap();

    // Seeded at startup from persisted role_routes & combo_hubs.
    assert_eq!(
        app.quota_guards().select_pool("route_pri"),
        Some(PoolSelection::Subscription {
            pool_id: "route_pri".into()
        })
    );
    assert_eq!(
        app.quota_guards().select_pool("hub_sub"),
        Some(PoolSelection::Subscription {
            pool_id: "hub_sub".into()
        })
    );
    assert_eq!(
        app.quota_guards().select_pool("slot_sub"),
        Some(PoolSelection::Subscription {
            pool_id: "slot_sub".into()
        })
    );

    // BootstrapState.recent_media_jobs defaults cleanly when empty, then populates from telemetry_media_jobs.
    let empty_boot = app.get_bootstrap_state().await.unwrap();
    assert!(empty_boot.recent_media_jobs.is_empty());

    let ws = app
        .register_workspace("video", ws_root.to_str().unwrap(), Some("AutoQG".into()))
        .await
        .unwrap();
    app.db()
        .with_conn(|conn| {
            conn.execute(
                "INSERT INTO telemetry_media_jobs
                    (job_id, workspace_id, studio_id, pack, operation, pool_id, endpoint_id, driver_id, status, created_at_ms)
                 VALUES ('job_boot_1', ?1, 'video', 'remotion', 'export', 'local', 'ep', 'remotion', 'completed', 42)",
                [&ws.id],
            )?;
            Ok(())
        })
        .unwrap();
    let populated_boot = app.get_bootstrap_state().await.unwrap();
    assert_eq!(populated_boot.recent_media_jobs.len(), 1);
    assert_eq!(populated_boot.recent_media_jobs[0].job_id, "job_boot_1");

    // Register two Adaptive pools ONLY via upsert_pool_endpoint + switch_track (NO manual quota_guards.register).
    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_adhoc_sub".into(),
        pool_id: "adhoc_sub".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiCompletions,
            base_url: "https://adhoc-sub.example.invalid/v1".into(),
        },
        credential_ref: "cred_adhoc_sub".into(),
        models: vec!["gpt-5.4".into()],
        weight: Some(100),
        max_concurrency: Some(1),
        enabled: Some(true),
        secret: Some("sk-sub".into()),
    })
    .await
    .unwrap();
    app.upsert_pool_endpoint(UpsertPoolEndpointRequest {
        id: "ep_adhoc_fb".into(),
        pool_id: "adhoc_fb".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiCompletions,
            base_url: "https://adhoc-fb.example.invalid/v1".into(),
        },
        credential_ref: "cred_adhoc_fb".into(),
        models: vec!["gpt-5.4".into()],
        weight: Some(100),
        max_concurrency: Some(1),
        enabled: Some(true),
        secret: Some("sk-fb".into()),
    })
    .await
    .unwrap();

    let thr = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id.clone(),
            studio_id: "video".into(),
            role_id: "director".into(),
            title: "Auto QG".into(),
            track: ExecutionTrack::Native {
                pool_id: "adhoc_fb".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            },
            employee_id: None,
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();

    assert!(app.quota_guards().get("adhoc_sub").is_none());
    app.switch_track(
        &thr.thread_id,
        ExecutionTrack::Adaptive {
            pool_chain: vec!["adhoc_sub".into(), "adhoc_fb".into()],
            model: Some("gpt-5.4".into()),
            reasoning_effort: None,
            preferred_cli_backend: None,
        },
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        app.quota_guards()
            .get("adhoc_sub")
            .map(|g| g.fallback_pool_id().to_owned()),
        Some("adhoc_fb".to_owned())
    );

    let mut rx = app.runtime().subscribe();
    async fn wait_turn(
        rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>,
        turn_id: &str,
    ) -> TurnFinishStatus {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let RuntimeEvent::TurnCompleted {
                    turn_id: tid,
                    status,
                    ..
                } = rx.recv().await.unwrap()
                    && tid == turn_id
                {
                    return status;
                }
            }
        })
        .await
        .unwrap()
    }

    // Turn 1: primary hits QuotaExhausted -> trips guard -> falls back to adhoc_fb.
    let t1 = app
        .send_turn(
            &thr.thread_id,
            TurnInput {
                text: "turn 1".into(),
                image_paths: Vec::new(),
                focus_json: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        wait_turn(&mut rx, &t1.turn_id).await,
        TurnFinishStatus::Completed
    );
    assert_eq!(
        app.quota_guards().select_pool("adhoc_sub"),
        Some(PoolSelection::FallbackApi {
            pool_id: "adhoc_fb".into()
        })
    );

    // Turn 2: QuotaGuard skips exhausted adhoc_sub and goes straight to adhoc_fb.
    let t2 = app
        .send_turn(
            &thr.thread_id,
            TurnInput {
                text: "turn 2".into(),
                image_paths: Vec::new(),
                focus_json: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        wait_turn(&mut rx, &t2.turn_id).await,
        TurnFinishStatus::Completed
    );

    // Wait past resets_at_ms -> QuotaGuard auto-recovers to adhoc_sub on Turn 3.
    let resets_at = transport
        .recorded_resets_at
        .load(std::sync::atomic::Ordering::Acquire);
    assert!(resets_at > 0);
    while os_core::time::now_ms() < resets_at {
        let remaining_ms = resets_at.saturating_sub(os_core::time::now_ms()).max(1);
        tokio::time::sleep(std::time::Duration::from_millis(
            u64::try_from(remaining_ms + 25).unwrap_or(25),
        ))
        .await;
    }
    assert_eq!(
        app.quota_guards().select_pool("adhoc_sub"),
        Some(PoolSelection::Subscription {
            pool_id: "adhoc_sub".into()
        })
    );
    let t3 = app
        .send_turn(
            &thr.thread_id,
            TurnInput {
                text: "turn 3".into(),
                image_paths: Vec::new(),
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
        assert!(urls[0].starts_with("https://adhoc-sub.example.invalid"));
        assert!(urls[1].starts_with("https://adhoc-fb.example.invalid"));
        assert!(urls[2].starts_with("https://adhoc-fb.example.invalid"));
        assert!(urls[3].starts_with("https://adhoc-sub.example.invalid"));
    }

    let _ = app.shutdown().await;
    let _ = std::fs::remove_dir_all(&base);
}
