use super::*;

#[tokio::test]
async fn breaker_refresh_errors_propagate_across_acquire_and_record_outcome() {
    let db = OsDb::open_in_memory().unwrap();
    let router = ManagedPoolRouter::with_db([endpoint("a", "media", 2)], db.clone()).unwrap();
    assert!(router.last_persist_error().is_none());

    db.with_conn(|conn| {
        Ok(conn.execute_batch(
            "CREATE TRIGGER reject_alert BEFORE INSERT ON attention_queue
            BEGIN SELECT RAISE(ABORT, 'inbox unavailable'); END;",
        )?)
    })
    .unwrap();

    // Non-throwing `record_outcome` latches locally and records structured persistence error.
    router.record_outcome(
        "a",
        EndpointOutcome::Ambiguous {
            job_id: "job-err".into(),
            detail: "lost ack".into(),
        },
    );
    assert!(router.is_job_fail_closed("job-err"));
    assert!(
        router
            .last_persist_error()
            .as_deref()
            .is_some_and(|msg| msg.contains("inbox unavailable"))
    );

    // `acquire` / `acquire_for_job` propagate `PoolError::Storage` when breaker refresh fails.
    assert!(matches!(
        router
            .acquire(
                request("media", RoutingStrategy::WeightedRoundRobin),
                token()
            )
            .await,
        Err(PoolError::Storage(_))
    ));
    assert!(matches!(
        router
            .acquire_for_job(
                request("media", RoutingStrategy::WeightedRoundRobin),
                "job-err",
                token()
            )
            .await,
        Err(PoolError::Storage(_))
    ));

    // Once DB recovers, refreshing reconciles the pending alert and clears `last_persist_error`.
    db.with_conn(|conn| Ok(conn.execute_batch("DROP TRIGGER reject_alert;")?))
        .unwrap();
    assert!(matches!(
        router.endpoint_health("a"),
        Ok(Some(EndpointHealth::Ambiguous { .. }))
    ));
    assert!(router.last_persist_error().is_none());
    assert_eq!(db.pending_attention("video").unwrap().len(), 1);
}
#[tokio::test]
async fn sticky_eviction_and_failover_keep_affinity_bounded_and_isolated() {
    let router = ManagedPoolRouter::new(vec![endpoint("a", "pool", 4), endpoint("b", "pool", 4)]);

    let mut req_t1 = request("pool", RoutingStrategy::StickyPriority);
    req_t1.thread_id = Some("t1".to_string());
    let mut req_other_t1 = request("pool", RoutingStrategy::StickyPriority);
    req_other_t1.thread_id = Some("other-t1".to_string());

    let lease_t1 = router.acquire(req_t1.clone(), token()).await.unwrap();
    drop(lease_t1);

    let lease_other = router.acquire(req_other_t1.clone(), token()).await.unwrap();
    let pinned_other = lease_other.endpoint.id.clone();
    drop(lease_other);

    assert!(router.has_sticky_for_thread("t1"));
    assert!(router.has_sticky_for_thread("other-t1"));

    // Evicting "t1" must not evict "other-t1" even though "t1" is a suffix of "other-t1".
    router.evict_thread_sticky("t1");
    assert!(!router.has_sticky_for_thread("t1"));
    assert!(router.has_sticky_for_thread("other-t1"));

    // Re-pin "t1", then disable its sticky endpoint and verify failover + re-pinning.
    let repinned = router.acquire(req_t1.clone(), token()).await.unwrap();
    let failed_id = repinned.endpoint.id.clone();
    drop(repinned);
    assert!(router.set_endpoint_enabled(&failed_id, false));

    let failover = router.acquire(req_t1.clone(), token()).await.unwrap();
    let healthy_id = failover.endpoint.id.clone();
    assert_ne!(healthy_id, failed_id);
    drop(failover);

    // Even after re-enabling the old endpoint, sticky affinity now points to the failover peer.
    assert!(router.set_endpoint_enabled(&failed_id, true));
    let still_pinned = router.acquire(req_t1, token()).await.unwrap();
    assert_eq!(still_pinned.endpoint.id, healthy_id);
    drop(still_pinned);

    // Removing the active sticky endpoint clears its sticky mapping and fails over cleanly.
    assert!(router.remove_endpoint(&healthy_id));
    assert_eq!(
        router.has_sticky_for_thread("other-t1"),
        pinned_other != healthy_id
    );
    let after_remove = router.acquire(req_other_t1, token()).await.unwrap();
    assert_eq!(after_remove.endpoint.id, failed_id);
    drop(after_remove);

    // Exceeding MAX_STICKY_ENTRIES keeps the sticky table bounded.
    let bounded_router = ManagedPoolRouter::new(vec![endpoint("only", "bounded", 16)]);
    for i in 0..(MAX_STICKY_ENTRIES + 16) {
        let mut req = request("bounded", RoutingStrategy::StickyPriority);
        req.thread_id = Some(format!("thr-{i}"));
        let lease = bounded_router.acquire(req, token()).await.unwrap();
        drop(lease);
    }
    let sticky_len = lock(&bounded_router.inner.sticky).len();
    assert!(
        sticky_len <= MAX_STICKY_ENTRIES,
        "sticky map grew past cap: {sticky_len} > {MAX_STICKY_ENTRIES}"
    );
}
#[tokio::test]
async fn resolve_adaptive_candidate_excludes_media_prefers_permits_and_falls_back_when_saturated() {
    let media_only = PoolEndpoint {
        id: "ep_media".into(),
        pool_id: "pool_mix".into(),
        endpoint_kind: EndpointKind::MediaDriver {
            driver_id: "renderer".into(),
            base_url: None,
        },
        credential_ref: String::new(),
        models: vec!["gpt-5.4".into()],
        weight: 100,
        max_concurrency: 2,
        enabled: true,
    };
    let cli_codex = PoolEndpoint {
        id: "ep_codex".into(),
        pool_id: "pool_cli".into(),
        endpoint_kind: EndpointKind::CliOAuth {
            backend: CliBackend::Codex,
            isolated_home: std::path::PathBuf::from("/tmp/codex"),
            account_id: "acc_codex".into(),
        },
        credential_ref: String::new(),
        models: vec!["gpt-5.4".into()],
        weight: 10,
        max_concurrency: 1,
        enabled: true,
    };
    let api_ep = PoolEndpoint {
        id: "ep_api".into(),
        pool_id: "pool_api".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiResponses,
            base_url: "https://api.example.com/v1".into(),
        },
        credential_ref: String::new(),
        models: vec!["gpt-5.4".into()],
        weight: 10,
        max_concurrency: 1,
        enabled: true,
    };
    let router = ManagedPoolRouter::new(vec![media_only, cli_codex, api_ep]);

    // MediaDriver in `pool_mix` is never selected as a Dialogue candidate.
    let chain = vec!["pool_mix".into(), "pool_cli".into(), "pool_api".into()];
    let empty_excl = std::collections::HashSet::new();
    let picked = router
        .resolve_adaptive_candidate(
            &chain,
            None,
            Some("gpt-5.4"),
            &empty_excl,
            Some(&CliBackend::Codex),
            None,
        )
        .unwrap();
    assert_eq!(picked.pool_id, "pool_cli");
    assert_eq!(picked.endpoint_id, "ep_codex");

    // Hold the sole permit on `pool_cli`, forcing adaptive selection to prefer `pool_api` with free permits.
    let held_cli = router
        .acquire(
            request("pool_cli", RoutingStrategy::StickyPriority),
            token(),
        )
        .await
        .unwrap();
    let picked_idle = router
        .resolve_adaptive_candidate(&chain, None, Some("gpt-5.4"), &empty_excl, None, None)
        .unwrap();
    assert_eq!(picked_idle.pool_id, "pool_api");
    assert_eq!(picked_idle.endpoint_id, "ep_api");

    // Hold `pool_api` too: saturated healthy endpoints still resolve so acquire can wait.
    let held_api = router
        .acquire(
            request("pool_api", RoutingStrategy::StickyPriority),
            token(),
        )
        .await
        .unwrap();
    let picked_saturated = router
        .resolve_adaptive_candidate(&chain, None, Some("gpt-5.4"), &empty_excl, None, None)
        .unwrap();
    assert_eq!(picked_saturated.pool_id, "pool_cli");
    assert_eq!(picked_saturated.endpoint_id, "ep_codex");
    drop(held_cli);
    drop(held_api);

    // QuotaGuard exhaustion on `pool_cli` skips directly to `pool_api`.
    let guards = crate::QuotaGuardRegistry::new();
    guards.register("pool_cli", "pool_api");
    guards.mark_exhausted("pool_cli", None, QuotaWindowKind::FiveHour);
    let picked_guard = router
        .resolve_adaptive_candidate(
            &chain,
            Some(&guards),
            Some("gpt-5.4"),
            &empty_excl,
            None,
            None,
        )
        .unwrap();
    assert_eq!(picked_guard.pool_id, "pool_api");
    assert_eq!(picked_guard.endpoint_id, "ep_api");

    // Budget predicate rejecting `acc_codex` skips `ep_codex`.
    guards.get("pool_cli").unwrap().clear();
    let deny_codex = |acc: &str| acc != "acc_codex";
    let picked_budget = router
        .resolve_adaptive_candidate(
            &chain,
            Some(&guards),
            Some("gpt-5.4"),
            &empty_excl,
            None,
            Some(&deny_codex),
        )
        .unwrap();
    assert_eq!(picked_budget.pool_id, "pool_api");
}
#[test]
fn resolve_adaptive_candidate_strictly_excludes_media_driver_even_with_matching_model() {
    let media_same_pool = PoolEndpoint {
        id: "ep_media_heavy".into(),
        pool_id: "pool_shared".into(),
        endpoint_kind: EndpointKind::MediaDriver {
            driver_id: "video-gen".into(),
            base_url: Some("https://media.invalid".into()),
        },
        credential_ref: String::new(),
        models: vec!["gpt-5.4".into()],
        weight: 10_000,
        max_concurrency: 16,
        enabled: true,
    };
    let media_wildcard = PoolEndpoint {
        id: "ep_media_only".into(),
        pool_id: "pool_media_only".into(),
        endpoint_kind: EndpointKind::MediaDriver {
            driver_id: "audio-gen".into(),
            base_url: None,
        },
        credential_ref: String::new(),
        models: Vec::new(),
        weight: 100,
        max_concurrency: 8,
        enabled: true,
    };
    let dialogue_ep = PoolEndpoint {
        id: "ep_dialogue".into(),
        pool_id: "pool_shared".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiResponses,
            base_url: "https://llm.invalid/v1".into(),
        },
        credential_ref: "vault:llm".into(),
        models: vec!["gpt-5.4".into()],
        weight: 1,
        max_concurrency: 1,
        enabled: true,
    };
    let router = ManagedPoolRouter::new(vec![media_same_pool, media_wildcard, dialogue_ep]);
    let empty_excl = HashSet::new();

    // Media-only pool chain never yields a dialogue candidate, even with wildcard models.
    let err = router
        .resolve_adaptive_candidate(
            &["pool_media_only".to_string()],
            None,
            Some("gpt-5.4"),
            &empty_excl,
            None,
            None,
        )
        .expect_err("MediaDriver-only pool must fail dialogue selection");
    assert!(matches!(err, PoolError::NoHealthyEndpoint(_)));

    // Shared pool skips high-weight MediaDriver and picks the dialogue endpoint.
    let picked = router
        .resolve_adaptive_candidate(
            &["pool_media_only".to_string(), "pool_shared".to_string()],
            None,
            Some("gpt-5.4"),
            &empty_excl,
            None,
            None,
        )
        .unwrap();
    assert_eq!(picked.pool_id, "pool_shared");
    assert_eq!(picked.endpoint_id, "ep_dialogue");
}
#[tokio::test]
async fn resolve_adaptive_candidate_prefers_free_permits_and_falls_back_without_false_no_healthy() {
    let router = ManagedPoolRouter::new(vec![
        endpoint("ep_primary_a", "pool_primary", 1),
        endpoint("ep_primary_b", "pool_primary", 1),
        endpoint("ep_secondary", "pool_secondary", 1),
    ]);
    let chain = vec!["pool_primary".to_string(), "pool_secondary".to_string()];
    let empty_excl = HashSet::new();

    // Saturating `ep_primary_a` keeps selection inside `pool_primary` via `ep_primary_b`.
    let held_a = router
        .acquire_preferred(
            request("pool_primary", RoutingStrategy::WeightedRoundRobin),
            Some("ep_primary_a"),
            token(),
        )
        .await
        .unwrap();
    let pick_b = router
        .resolve_adaptive_candidate(&chain, None, Some("gpt-4o"), &empty_excl, None, None)
        .unwrap();
    assert_eq!(pick_b.endpoint_id, "ep_primary_b");

    // Saturating `ep_primary_b` too skips saturated `pool_primary` in favor of idle `pool_secondary`.
    let held_b = router
        .acquire_preferred(
            request("pool_primary", RoutingStrategy::WeightedRoundRobin),
            Some("ep_primary_b"),
            token(),
        )
        .await
        .unwrap();
    let pick_secondary = router
        .resolve_adaptive_candidate(&chain, None, Some("gpt-4o"), &empty_excl, None, None)
        .unwrap();
    assert_eq!(pick_secondary.pool_id, "pool_secondary");
    assert_eq!(pick_secondary.endpoint_id, "ep_secondary");

    // Saturating all pools still resolves a healthy-but-saturated candidate rather than failing.
    let held_sec = router
        .acquire(
            request("pool_secondary", RoutingStrategy::WeightedRoundRobin),
            token(),
        )
        .await
        .unwrap();
    let pick_saturated = router
        .resolve_adaptive_candidate(&chain, None, Some("gpt-4o"), &empty_excl, None, None)
        .unwrap();
    assert_eq!(pick_saturated.pool_id, "pool_primary");

    // Excluding all endpoints in `pool_primary` falls back to saturated `ep_secondary`.
    let excl_primary: HashSet<String> = ["ep_primary_a".into(), "ep_primary_b".into()].into();
    let pick_excl = router
        .resolve_adaptive_candidate(&chain, None, Some("gpt-4o"), &excl_primary, None, None)
        .unwrap();
    assert_eq!(pick_excl.endpoint_id, "ep_secondary");

    // Excluding every eligible endpoint returns `NoHealthyEndpoint`.
    let excl_all: HashSet<String> = [
        "ep_primary_a".into(),
        "ep_primary_b".into(),
        "ep_secondary".into(),
    ]
    .into();
    let err = router
        .resolve_adaptive_candidate(&chain, None, Some("gpt-4o"), &excl_all, None, None)
        .expect_err("all endpoints excluded must fail");
    assert!(matches!(err, PoolError::NoHealthyEndpoint(_)));
    drop((held_a, held_b, held_sec));
}
