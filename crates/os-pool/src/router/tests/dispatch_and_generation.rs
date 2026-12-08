use super::*;

#[tokio::test]
async fn remove_endpoint_while_dispatch_in_flight_still_persists_ambiguity_and_blocks_reopen() {
    let path = std::env::temp_dir().join(format!(
        "meridian-dispatch-ambig-{}-{}.db",
        std::process::id(),
        now_ms()
    ));
    let config = os_db::DbConfig::file(&path);
    let db = OsDb::open(&config).unwrap();

    let mut media_ep = endpoint("ep-media-1", "media-pool", 2);
    media_ep.endpoint_kind = EndpointKind::MediaDriver {
        driver_id: "fal".into(),
        base_url: Some("https://queue.fal.run".into()),
    };
    let mut media_ep_2 = endpoint("ep-media-2", "media-pool", 2);
    media_ep_2.endpoint_kind = EndpointKind::MediaDriver {
        driver_id: "fal".into(),
        base_url: Some("https://queue.fal.run".into()),
    };

    let router =
        ManagedPoolRouter::with_db(vec![media_ep.clone(), media_ep_2.clone()], db.clone()).unwrap();
    let lease = router
        .acquire_for_job(
            request("media-pool", RoutingStrategy::StickyPriority),
            "job-rem-1",
            token(),
        )
        .await
        .unwrap();
    let ep_id = lease.endpoint.id.clone();
    let ep_gen = lease.generation;
    drop(lease);

    router
        .record_dispatch_intent(crate::DispatchIntent {
            job_id: "job-rem-1".into(),
            request_key: Some("rk-rem-1".into()),
            dispatch_epoch: 1,
            pool_id: "media-pool".into(),
            endpoint_id: ep_id.clone(),
            endpoint_generation: ep_gen,
            driver_id: "fal".into(),
            output_rel_path: Some("out/video.mp4".into()),
        })
        .unwrap();

    // Remove the endpoint while the outbound HTTP call is in flight!
    assert!(router.remove_endpoint(&ep_id));

    // Reporting Ambiguous for the dispatch MUST still persist to job_dispatch_ledger,
    // telemetry_media_jobs, and attention_queue.
    router
        .try_record_outcome_for_dispatch(
            "job-rem-1",
            1,
            EndpointOutcome::Ambiguous {
                job_id: "job-rem-1".into(),
                detail: "socket reset after POST".into(),
            },
        )
        .unwrap();

    assert!(router.is_job_fail_closed("job-rem-1"));
    assert_eq!(
        db.media_job("job-rem-1").unwrap().unwrap().status,
        "ambiguous"
    );
    assert_eq!(
        router
            .lookup_dispatch_by_request_key("rk-rem-1")
            .unwrap()
            .unwrap()
            .status,
        "ambiguous"
    );
    assert_eq!(db.pending_attention("video").unwrap().len(), 1);
    drop((router, db));

    // Reopen DB with fresh router: acquire_for_job MUST still reject job-rem-1!
    let db = OsDb::open(&config).unwrap();
    let reopened = ManagedPoolRouter::with_db(vec![media_ep_2], db.clone()).unwrap();
    assert!(reopened.is_job_fail_closed("job-rem-1"));
    let err = reopened
        .acquire_for_job(
            request("media-pool", RoutingStrategy::WeightedRoundRobin),
            "job-rem-1",
            token(),
        )
        .await
        .expect_err("reopened router must reject ambiguous job");
    assert!(matches!(err, PoolError::NoHealthyEndpoint(_)));

    // Resolving the alert clears the latch in both attention_queue and job_dispatch_ledger.
    assert!(reopened.resolve_ambiguous("job-rem-1"));
    assert_eq!(
        reopened
            .lookup_dispatch_by_request_key("rk-rem-1")
            .unwrap()
            .unwrap()
            .status,
        "resolved"
    );
    assert!(
        reopened
            .acquire_for_job(
                request("media-pool", RoutingStrategy::WeightedRoundRobin),
                "job-rem-1",
                token(),
            )
            .await
            .is_ok()
    );
    drop((reopened, db));
    std::fs::remove_file(path).unwrap();
}
#[tokio::test]
async fn dispatch_ledger_persists_intent_acceptance_and_completion_across_reopen() {
    let path = std::env::temp_dir().join(format!(
        "meridian-dispatch-ok-{}-{}.db",
        std::process::id(),
        now_ms()
    ));
    let config = os_db::DbConfig::file(&path);
    let db = OsDb::open(&config).unwrap();
    let mut media_ep = endpoint("ep-m", "media-pool", 2);
    media_ep.endpoint_kind = EndpointKind::MediaDriver {
        driver_id: "replicate".into(),
        base_url: Some("https://api.replicate.com".into()),
    };

    let router = ManagedPoolRouter::with_db(vec![media_ep.clone()], db.clone()).unwrap();
    let intent = crate::DispatchIntent {
        job_id: "job-acc-1".into(),
        request_key: Some("rk-acc-1".into()),
        dispatch_epoch: 1,
        pool_id: "media-pool".into(),
        endpoint_id: "ep-m".into(),
        endpoint_generation: 1,
        driver_id: "replicate".into(),
        output_rel_path: Some("renders/shot.mp4".into()),
    };
    let created = router.record_dispatch_intent(intent).unwrap();
    assert_eq!(created.status, "submitting");
    assert_eq!(created.remote_job_id, None);

    router
        .record_dispatch_accepted("job-acc-1", 1, "remote-pred-42")
        .unwrap();
    let accepted = router
        .lookup_dispatch_by_request_key("rk-acc-1")
        .unwrap()
        .unwrap();
    assert_eq!(accepted.status, "accepted");
    assert_eq!(accepted.remote_job_id.as_deref(), Some("remote-pred-42"));

    // Wrong dispatch_epoch must be rejected.
    assert!(
        router
            .record_dispatch_accepted("job-acc-1", 99, "other")
            .is_err()
    );

    drop((router, db));

    // Reopen DB: accepted job blocks acquire_for_job (preventing duplicate submit)
    // and lookup_dispatch_by_request_key finds remote_job_id for wait/download recovery.
    let db = OsDb::open(&config).unwrap();
    let reopened = ManagedPoolRouter::with_db(vec![media_ep], db.clone()).unwrap();
    let recovered = reopened
        .lookup_dispatch_by_request_key("rk-acc-1")
        .unwrap()
        .unwrap();
    assert_eq!(recovered.remote_job_id.as_deref(), Some("remote-pred-42"));
    assert!(
        reopened
            .acquire_for_job(
                request("media-pool", RoutingStrategy::WeightedRoundRobin),
                "job-acc-1",
                token(),
            )
            .await
            .is_err()
    );

    reopened
        .record_dispatch_completed("job-acc-1", 1, Some("renders/shot-final.mp4"))
        .unwrap();
    let done = reopened
        .lookup_dispatch_by_request_key("rk-acc-1")
        .unwrap()
        .unwrap();
    assert_eq!(done.status, "completed");
    assert_eq!(
        done.output_rel_path.as_deref(),
        Some("renders/shot-final.mp4")
    );

    drop((reopened, db));
    std::fs::remove_file(path).unwrap();
}
#[tokio::test]
async fn endpoint_generation_increments_and_credential_digest_tracks_secret_changes() {
    let vault = Arc::new(os_core::vault::MemoryCredentialVault::new());
    vault
        .set("vault:ep-1", zeroize::Zeroizing::new("secret-alpha".into()))
        .await
        .unwrap();
    vault
        .set("vault:ep-2", zeroize::Zeroizing::new("secret-beta".into()))
        .await
        .unwrap();

    let mut ep = endpoint("ep-1", "pool", 2);
    ep.credential_ref = "vault:ep-1".into();
    ep.endpoint_kind = EndpointKind::LlmApi {
        protocol: LlmProtocol::OpenaiResponses,
        base_url: "https://api.first.invalid:8443/v1".into(),
    };

    let router = ManagedPoolRouter::with_vault([ep.clone()], vault.clone());
    assert_eq!(router.endpoint_generation("ep-1"), Some(1));

    let lease1 = router
        .acquire(request("pool", RoutingStrategy::StickyPriority), token())
        .await
        .unwrap();
    assert_eq!(lease1.generation, 1);
    assert_eq!(
        lease1.origin.as_deref(),
        Some("https://api.first.invalid:8443")
    );
    assert!(lease1.credential_digest.starts_with("sha256:"));
    assert!(!lease1.credential_digest.contains("secret-alpha"));
    let digest1 = lease1.credential_digest.clone();
    drop(lease1);

    // No-op upsert keeps generation unchanged.
    router.upsert_endpoint(ep.clone());
    assert_eq!(router.endpoint_generation("ep-1"), Some(1));

    // Mutating credential_ref and base_url increments generation and changes digest & origin.
    ep.credential_ref = "vault:ep-2".into();
    ep.endpoint_kind = EndpointKind::LlmApi {
        protocol: LlmProtocol::OpenaiResponses,
        base_url: "https://api.second.invalid/v2".into(),
    };
    router.upsert_endpoint(ep);
    assert_eq!(router.endpoint_generation("ep-1"), Some(2));

    let lease2 = router
        .acquire(request("pool", RoutingStrategy::StickyPriority), token())
        .await
        .unwrap();
    assert_eq!(lease2.generation, 2);
    assert_eq!(lease2.origin.as_deref(), Some("https://api.second.invalid"));
    assert_ne!(lease2.credential_digest, digest1);
    assert!(!lease2.credential_digest.contains("secret-beta"));
}
#[tokio::test]
async fn acquire_inner_cancels_during_vault_wait_and_rejects_stale_generation() {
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

    // 1. Cancellation while awaiting vault.resolve must return PoolError::Cancelled immediately.
    let vault_cancel = Arc::new(BarrierVault {
        entered: Arc::new(Notify::new()),
        gate: Arc::new(Notify::new()),
        secrets: AsyncMutex::new(std::collections::HashMap::from([(
            "vault:ep-1".into(),
            "sec-1".into(),
        )])),
    });
    let mut ep = endpoint("ep-1", "pool", 1);
    ep.credential_ref = "vault:ep-1".into();
    let router = ManagedPoolRouter::with_vault([ep.clone()], vault_cancel.clone());
    let cancel = CancellationToken::new();
    let cancel_clone = cancel.clone();
    let router_clone = router.clone();
    let task = tokio::spawn(async move {
        router_clone
            .acquire(
                request("pool", RoutingStrategy::StickyPriority),
                cancel_clone,
            )
            .await
    });
    vault_cancel.entered.notified().await;
    cancel.cancel();
    let cancelled = tokio::time::timeout(Duration::from_secs(1), task)
        .await
        .expect("cancelled vault wait must finish promptly")
        .unwrap();
    assert!(matches!(cancelled, Err(PoolError::Cancelled)));
    // Permit must have been released on cancellation.
    assert_eq!(
        router.endpoint_status("ep-1").unwrap().unwrap().in_flight,
        0
    );

    // 2. Endpoint mutation while paused in vault.resolve rejects the stale generation-1 secret
    // and re-acquires generation-2 with the fresh credential.
    let vault_gen = Arc::new(BarrierVault {
        entered: Arc::new(Notify::new()),
        gate: Arc::new(Notify::new()),
        secrets: AsyncMutex::new(std::collections::HashMap::from([
            ("vault:old".into(), "stale-secret".into()),
            ("vault:new".into(), "fresh-secret".into()),
        ])),
    });
    ep.credential_ref = "vault:old".into();
    let router_gen = ManagedPoolRouter::with_vault([ep.clone()], vault_gen.clone());
    let router_gen_clone = router_gen.clone();
    let acquire_task = tokio::spawn(async move {
        router_gen_clone
            .acquire(request("pool", RoutingStrategy::StickyPriority), token())
            .await
    });
    vault_gen.entered.notified().await;

    // Mutate endpoint while acquire_task is waiting on vault:old.
    ep.credential_ref = "vault:new".into();
    router_gen.upsert_endpoint(ep);

    // Release first vault call (generation 1) and then second vault call (generation 2).
    vault_gen.gate.notify_one();
    vault_gen.entered.notified().await;
    vault_gen.gate.notify_one();

    let lease = tokio::time::timeout(Duration::from_secs(2), acquire_task)
        .await
        .expect("generation-2 reacquire must complete")
        .unwrap()
        .unwrap();
    assert_eq!(lease.generation, 2);
    assert_eq!(lease.endpoint.credential_ref, "vault:new");
    assert_eq!(
        lease.secret.as_ref().map(|s| s.as_str()),
        Some("fresh-secret")
    );
}
#[tokio::test]
async fn out_of_order_outcomes_ignore_stale_generations_and_preserve_newer_cooldowns() {
    let mut ep = endpoint("ep-ooo", "pool", 4);
    let router = ManagedPoolRouter::new([ep.clone()]);

    let lease_gen1_attempt1 = router
        .acquire(request("pool", RoutingStrategy::StickyPriority), token())
        .await
        .unwrap();
    let lease_gen1_attempt2 = router
        .acquire(request("pool", RoutingStrategy::StickyPriority), token())
        .await
        .unwrap();
    assert_eq!(lease_gen1_attempt1.endpoint_id(), "ep-ooo");
    assert_eq!(lease_gen1_attempt1.endpoint_generation(), 1);
    assert_eq!(lease_gen1_attempt2.endpoint_generation(), 1);
    assert!(lease_gen1_attempt2.attempt_id() > lease_gen1_attempt1.attempt_id());

    // Newer attempt 2 hits RateLimited cooldown first.
    router.record_lease_outcome(
        &lease_gen1_attempt2,
        EndpointOutcome::RateLimited {
            retry_after_ms: Some(60_000),
        },
    );
    assert!(matches!(
        router.endpoint_health_async("ep-ooo").await.unwrap(),
        Some(EndpointHealth::RateLimited { .. })
    ));

    // Stale `Ok` from earlier attempt 1 arrives later: must update latency ONLY, never clear cooldown.
    router.record_lease_outcome(&lease_gen1_attempt1, EndpointOutcome::Ok { latency_ms: 42 });
    let status = router
        .endpoint_status_async("ep-ooo")
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(status.health, EndpointHealth::RateLimited { .. }),
        "stale Ok from earlier attempt must not clear active RateLimited cooldown: {:?}",
        status.health
    );
    assert_eq!(status.latency_ms, Some(42));

    // Advance generation by mutating endpoint config; stale gen-1 outcomes must be ignored completely.
    ep.weight = 200;
    router.upsert_endpoint(ep);
    assert_eq!(router.endpoint_generation("ep-ooo"), Some(2));
    router.record_lease_outcome(
        &lease_gen1_attempt1,
        EndpointOutcome::AuthInvalid {
            reason: "stale-gen-401".into(),
        },
    );
    assert!(
        matches!(
            router.endpoint_health_async("ep-ooo").await.unwrap(),
            Some(EndpointHealth::RateLimited { .. })
        ),
        "stale generation AuthInvalid must be ignored"
    );

    // Wait for nothing: simulate QuotaExhausted on gen 2 and verify stale Ok preserves QuotaExhausted too.
    drop((lease_gen1_attempt1, lease_gen1_attempt2));
    router.record_outcome_at_attempt(
        "ep-ooo",
        2,
        99,
        EndpointOutcome::QuotaExhausted {
            resets_at_ms: Some(now_ms() + 120_000),
            window: QuotaWindowKind::FiveHour,
        },
    );
    router.record_outcome_at_attempt("ep-ooo", 2, 10, EndpointOutcome::Ok { latency_ms: 15 });
    let after_quota = router
        .endpoint_status_async("ep-ooo")
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        after_quota.health,
        EndpointHealth::QuotaExhausted { .. }
    ));
    assert_eq!(after_quota.latency_ms, Some(15));
}
