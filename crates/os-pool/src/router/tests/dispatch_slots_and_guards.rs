use super::*;

#[tokio::test]
async fn dispatch_slot_precedence_handles_in_progress_ambiguity_freeze_resume_and_replay() {
    let db = OsDb::open_in_memory().unwrap();
    db.with_conn(|conn| {
        conn.execute(
            "INSERT INTO workspaces (id, studio_id, root_path, display_name, created_at_ms, last_opened_ms)
             VALUES ('ws-d', 'video', '/tmp/ws-d', 'WS', 1, 1)",
            [],
        )?;
        Ok(())
    })
    .unwrap();

    let mut media_ep = endpoint("ep-m", "media-pool", 4);
    media_ep.endpoint_kind = EndpointKind::MediaDriver {
        driver_id: "fal".into(),
        base_url: Some("https://queue.fal.run".into()),
    };
    let router = ManagedPoolRouter::with_db([media_ep], db.clone()).unwrap();

    // 1. Active `submitting` returns InProgress without poisoning to ambiguous; wrong owner cannot poison.
    let base_key = "idem:ws-d:video:vw_generate_image:k1";
    let entry1 = router
        .record_dispatch_intent_with_options(
            crate::DispatchIntent {
                job_id: "job-1".into(),
                request_key: Some(base_key.into()),
                dispatch_epoch: 1,
                pool_id: "media-pool".into(),
                endpoint_id: "ep-m".into(),
                endpoint_generation: 1,
                driver_id: "fal".into(),
                output_rel_path: Some("img/1.png".into()),
            },
            crate::DispatchIntentOptions {
                owner_lease_id: Some("owner-1".into()),
                lease_ttl_ms: Some(30_000),
                request_fingerprint: Some("fp-1".into()),
            },
        )
        .unwrap();

    let decision = router
        .probe_dispatch_slot_at(base_key, true, 16, entry1.created_at_ms + 100)
        .unwrap();
    assert!(matches!(
        decision,
        crate::DispatchSlotDecision::InProgress { ref job_id, .. } if job_id == "job-1"
    ));
    assert_eq!(
        router
            .lookup_dispatch_by_job_id("job-1")
            .unwrap()
            .unwrap()
            .status,
        "submitting"
    );
    assert!(
        router
            .try_record_outcome_for_dispatch_with_lease(
                "job-1",
                1,
                Some("wrong-owner"),
                EndpointOutcome::Ambiguous {
                    job_id: "job-1".into(),
                    detail: "unauthorized poison".into(),
                },
            )
            .is_err()
    );

    // 2. Owner records Ambiguous -> attention_queue alert created -> resolve WITH remote_job_id ->
    //    probe returns Resume -> try_record_outcome_for_dispatch(Ok) commits `'resolved' -> 'completed'` ->
    //    subsequent explicit_idempotency probe returns Replay despite ambiguous_ever == true!
    router
        .try_record_outcome_for_dispatch_with_lease(
            "job-1",
            1,
            Some("owner-1"),
            EndpointOutcome::Ambiguous {
                job_id: "job-1".into(),
                detail: "timeout after POST".into(),
            },
        )
        .unwrap();
    let frozen = router
        .probe_dispatch_slot_at(base_key, true, 16, entry1.created_at_ms + 200)
        .unwrap();
    assert!(matches!(
        frozen,
        crate::DispatchSlotDecision::FrozenAmbiguous { ref job_id, .. } if job_id == "job-1"
    ));

    let alert = db.pending_attention("video").unwrap().pop().unwrap();
    db.with_conn(|conn| {
        conn.execute(
            "UPDATE attention_queue
             SET payload_json = json_set(payload_json, '$.resolution', json_object('decision', 'confirmed_succeeded', 'remote_job_id', 'remote-777')),
                 status = 'resolved',
                 resolved_at_ms = 5000
             WHERE id = ?1",
            [&alert.id],
        )?;
        Ok(())
    })
    .unwrap();
    let resumed = router
        .probe_dispatch_slot_at(base_key, true, 16, entry1.created_at_ms + 300)
        .unwrap();
    assert!(matches!(
        resumed,
        crate::DispatchSlotDecision::Resume { ref entry }
            if entry.status == "resolved" && entry.remote_job_id.as_deref() == Some("remote-777")
    ));
    router
        .try_record_outcome_for_dispatch("job-1", 1, EndpointOutcome::Ok { latency_ms: 80 })
        .unwrap();
    let completed = router.lookup_dispatch_by_job_id("job-1").unwrap().unwrap();
    assert_eq!(completed.status, "completed");
    assert!(completed.ambiguous_ever());

    let replayed = router
        .probe_dispatch_slot_at(base_key, true, 16, entry1.created_at_ms + 400)
        .unwrap();
    assert!(matches!(
        replayed,
        crate::DispatchSlotDecision::Replay { ref entry } if entry.job_id == "job-1"
    ));

    // 3. Ambiguous resolved WITHOUT remote_job_id and WITHOUT upstream_unbilled_proof freezes dispatch
    //    and NEVER skips to `#r1`.
    let key_unproven = "rk:unproven";
    let e2 = router
        .record_dispatch_intent(crate::DispatchIntent {
            job_id: "job-2".into(),
            request_key: Some(key_unproven.into()),
            dispatch_epoch: 1,
            pool_id: "media-pool".into(),
            endpoint_id: "ep-m".into(),
            endpoint_generation: 1,
            driver_id: "fal".into(),
            output_rel_path: None,
        })
        .unwrap();
    router
        .try_record_outcome_for_dispatch(
            "job-2",
            1,
            EndpointOutcome::Ambiguous {
                job_id: "job-2".into(),
                detail: "lost ack".into(),
            },
        )
        .unwrap();
    assert!(router.resolve_ambiguous("job-2"));
    let frozen_unproven = router
        .probe_dispatch_slot_at(key_unproven, false, 16, e2.created_at_ms + 500)
        .unwrap();
    assert!(matches!(
        frozen_unproven,
        crate::DispatchSlotDecision::FrozenAmbiguous { ref job_id, .. } if job_id == "job-2"
    ));

    // 4. Ambiguous resolved WITH upstream_unbilled_proof = 1 allows advancing to `#r1`.
    db.with_conn(|conn| {
        conn.execute(
            "UPDATE job_dispatch_ledger SET upstream_unbilled_proof = 1 WHERE job_id = 'job-2'",
            [],
        )?;
        Ok(())
    })
    .unwrap();
    let next_slot = router
        .probe_dispatch_slot_at(key_unproven, false, 16, e2.created_at_ms + 600)
        .unwrap();
    assert_eq!(
        next_slot,
        crate::DispatchSlotDecision::Fresh {
            request_key: format!("{key_unproven}#r1"),
            attempt_index: 1,
        }
    );

    // 5. Async statuses snapshot works without blocking errors.
    let statuses = router.statuses_async().await.unwrap();
    assert_eq!(statuses.len(), 1);
}
#[tokio::test]
async fn set_pool_strategy_serializes_concurrent_db_and_memory_updates() {
    let db = OsDb::open_in_memory().unwrap();
    let router =
        ManagedPoolRouter::with_db([endpoint("ep-s", "pool-race", 2)], db.clone()).unwrap();

    for round in 0..16 {
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let r1 = router.clone();
        let r2 = router.clone();
        let b1 = barrier.clone();
        let b2 = barrier.clone();

        let (s1, s2) = if round % 2 == 0 {
            (
                RoutingStrategy::MostRemaining,
                RoutingStrategy::LowestLatency,
            )
        } else {
            (
                RoutingStrategy::ExpiringSoon,
                RoutingStrategy::WeightedRoundRobin,
            )
        };

        let t1 = tokio::spawn(async move {
            b1.wait().await;
            r1.set_pool_strategy_async("pool-race", s1).await.unwrap();
        });
        let t2 = tokio::spawn(async move {
            b2.wait().await;
            r2.set_pool_strategy_async("pool-race", s2).await.unwrap();
        });
        t1.await.unwrap();
        t2.await.unwrap();

        let mem_strategy = router.list_pool_strategies().get("pool-race").copied();
        let db_strategy = PoolEndpointStore::load_pool_strategies(&db)
            .unwrap()
            .get("pool-race")
            .copied();
        assert_eq!(
            mem_strategy, db_strategy,
            "round {round}: in-memory strategy and SQLite strategy diverged"
        );
    }

    // Also verify sync + async mixed contention preserves exact DB/memory parity.
    for round in 0..8 {
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let r_sync = router.clone();
        let b_sync = barrier.clone();
        let s_sync = if round % 2 == 0 {
            RoutingStrategy::MostRemaining
        } else {
            RoutingStrategy::StickyPriority
        };
        let sync_handle = std::thread::spawn(move || {
            b_sync.wait();
            r_sync.set_pool_strategy("pool-race", s_sync).unwrap();
        });

        let r_async = router.clone();
        let b_async = barrier.clone();
        let s_async = if round % 2 == 0 {
            RoutingStrategy::LowestLatency
        } else {
            RoutingStrategy::ExpiringSoon
        };
        let async_handle = std::thread::spawn(move || {
            b_async.wait();
            r_async.set_pool_strategy("pool-race", s_async).unwrap();
        });
        sync_handle.join().unwrap();
        async_handle.join().unwrap();

        let mem_strategy = router.list_pool_strategies().get("pool-race").copied();
        let db_strategy = PoolEndpointStore::load_pool_strategies(&db)
            .unwrap()
            .get("pool-race")
            .copied();
        assert_eq!(mem_strategy, db_strategy);
    }
}
#[tokio::test]
async fn acquire_rejects_stale_lease_when_disabled_during_vault_wait() {
    use async_trait::async_trait;
    use os_core::{CredentialStatus, CredentialVault, OsError};
    use tokio::sync::{Mutex as AsyncMutex, Notify};
    use zeroize::Zeroizing;

    struct BarrierVault {
        entered: Arc<Notify>,
        gate: Arc<Notify>,
        secrets: AsyncMutex<std::collections::HashMap<String, String>>,
    }

    #[async_trait]
    impl CredentialVault for BarrierVault {
        async fn describe(&self, key_ref: &str) -> Result<CredentialStatus, OsError> {
            Ok(CredentialStatus {
                key_ref: key_ref.to_owned(),
                configured: true,
                source: "barrier".to_owned(),
                masked_preview: Some("****".to_owned()),
            })
        }

        async fn resolve(&self, key_ref: &str) -> Result<Option<Zeroizing<String>>, OsError> {
            self.entered.notify_one();
            self.gate.notified().await;
            let guard = self.secrets.lock().await;
            Ok(guard.get(key_ref).map(|s| Zeroizing::new(s.clone())))
        }

        async fn set(&self, key_ref: &str, secret: Zeroizing<String>) -> Result<(), OsError> {
            self.secrets
                .lock()
                .await
                .insert(key_ref.to_owned(), secret.to_string());
            Ok(())
        }

        async fn unset(&self, key_ref: &str) -> Result<bool, OsError> {
            Ok(self.secrets.lock().await.remove(key_ref).is_some())
        }
    }

    let vault = Arc::new(BarrierVault {
        entered: Arc::new(Notify::new()),
        gate: Arc::new(Notify::new()),
        secrets: AsyncMutex::new(std::collections::HashMap::from([(
            "vault:ep-dis".into(),
            "sec-dis".into(),
        )])),
    });
    let mut ep = endpoint("ep-dis", "pool-dis", 1);
    ep.credential_ref = "vault:ep-dis".into();
    let router = ManagedPoolRouter::with_vault([ep], vault.clone());

    let router_clone = router.clone();
    let acquire_task = tokio::spawn(async move {
        router_clone
            .acquire(
                request("pool-dis", RoutingStrategy::StickyPriority),
                token(),
            )
            .await
    });
    vault.entered.notified().await;

    // Disable endpoint while acquire_task is suspended on async vault I/O.
    assert!(router.set_endpoint_enabled("ep-dis", false));
    vault.gate.notify_one();

    let result = tokio::time::timeout(Duration::from_secs(2), acquire_task)
        .await
        .expect("acquire must finish promptly after disable")
        .unwrap();
    assert!(
        matches!(result, Err(PoolError::NoHealthyEndpoint(ref p)) if p == "pool-dis"),
        "disabled endpoint must never mint a stale PoolLease, got: {result:?}"
    );
    assert_eq!(
        router.endpoint_status("ep-dis").unwrap().unwrap().in_flight,
        0
    );
}
#[tokio::test]
async fn endpoint_generation_stays_monotonic_across_delete_recreate_and_router_rebuild() {
    let db = OsDb::open_in_memory().unwrap();
    db.with_conn(|conn| {
        conn.execute_batch(include_str!(
            "../../../../os-db/migrations/0010_endpoint_generation.sql"
        ))?;
        Ok(())
    })
    .unwrap();

    let ep = endpoint("ep-1", "pool-mono", 2);
    PoolEndpointStore::upsert_endpoint(&db, &ep).unwrap();
    let router1 = ManagedPoolRouter::with_db([ep.clone()], db.clone()).unwrap();
    let gen1 = router1.endpoint_generation("ep-1").unwrap();
    assert_eq!(gen1, 1);

    let stale_lease = router1
        .acquire(
            request("pool-mono", RoutingStrategy::StickyPriority),
            token(),
        )
        .await
        .unwrap();
    assert_eq!(stale_lease.generation(), gen1);
    drop(stale_lease);

    // Delete endpoint from DB and router, then rebuild a fresh router with the same endpoint id.
    router1.remove_endpoint("ep-1");
    db.with_conn(|conn| {
        conn.execute("DELETE FROM pool_endpoints WHERE id = 'ep-1'", [])?;
        Ok(())
    })
    .unwrap();
    drop(router1);

    PoolEndpointStore::upsert_endpoint(&db, &ep).unwrap();
    let router2 = ManagedPoolRouter::with_db([ep.clone()], db.clone()).unwrap();
    let gen2 = router2.endpoint_generation("ep-1").unwrap();
    assert!(
        gen2 > gen1,
        "recreating deleted endpoint must never reset generation to 1 (gen1={gen1}, gen2={gen2})"
    );

    // Deleting and rebuilding again continues monotonically.
    router2.remove_endpoint("ep-1");
    drop(router2);
    let router3 = ManagedPoolRouter::with_db([ep], db).unwrap();
    let gen3 = router3.endpoint_generation("ep-1").unwrap();
    assert!(gen3 > gen2, "gen3 ({gen3}) must exceed gen2 ({gen2})");
}
#[tokio::test]
async fn severity_ranking_and_single_decision_protect_quota_guard_from_stale_reports() {
    use crate::QuotaGuardRegistry;

    let mut ep = endpoint("ep-sev", "pool-sev", 4);
    ep.endpoint_kind = EndpointKind::LlmApi {
        protocol: LlmProtocol::OpenaiResponses,
        base_url: "https://sev.example.invalid".into(),
    };
    let router = ManagedPoolRouter::new([ep.clone()]);
    let guards = QuotaGuardRegistry::new();
    guards.register("pool-sev", "pool-fallback");

    let lease1 = router
        .acquire(
            request("pool-sev", RoutingStrategy::StickyPriority),
            token(),
        )
        .await
        .unwrap();
    let lease2 = router
        .acquire(
            request("pool-sev", RoutingStrategy::StickyPriority),
            token(),
        )
        .await
        .unwrap();
    assert!(lease2.attempt_id() > lease1.attempt_id());

    // Newer attempt 2 reports QuotaExhausted -> accepted & drives QuotaGuard.
    let future_reset = now_ms() + 120_000;
    let d_quota = router.record_lease_outcome_with_guard(
        &lease2,
        EndpointOutcome::QuotaExhausted {
            resets_at_ms: Some(future_reset),
            window: QuotaWindowKind::FiveHour,
        },
        Some(&guards),
    );
    assert!(d_quota.accepted);
    assert!(guards.is_exhausted_at("pool-sev", now_ms()));

    // Out-of-order lower-severity 429 from attempt 1 must be rejected and preserve QuotaExhausted.
    let d_429 = router.record_lease_outcome_with_guard(
        &lease1,
        EndpointOutcome::RateLimited {
            retry_after_ms: Some(500),
        },
        Some(&guards),
    );
    assert!(!d_429.accepted);
    assert!(matches!(
        router.endpoint_health("ep-sev").unwrap(),
        Some(EndpointHealth::QuotaExhausted { .. })
    ));

    // Clear guard and advance endpoint generation; stale gen-1 QuotaExhausted must be rejected
    // and leave QuotaGuardRegistry completely untouched.
    guards.get("pool-sev").unwrap().clear();
    let prior_exhaustions = guards.get("pool-sev").unwrap().exhaustions();
    assert_eq!(prior_exhaustions, 1);
    assert!(!guards.is_exhausted_at("pool-sev", now_ms()));
    ep.weight = 250;
    router.upsert_endpoint(ep);

    let d_stale_quota = router.record_lease_outcome_with_guard(
        &lease1,
        EndpointOutcome::QuotaExhausted {
            resets_at_ms: Some(now_ms() + 60_000),
            window: QuotaWindowKind::Weekly,
        },
        Some(&guards),
    );
    assert!(!d_stale_quota.accepted);
    assert!(
        !guards.is_exhausted_at("pool-sev", now_ms()),
        "rejected stale outcome must leave QuotaGuardRegistry untouched"
    );
    assert_eq!(
        guards.get("pool-sev").unwrap().exhaustions(),
        prior_exhaustions
    );
}
