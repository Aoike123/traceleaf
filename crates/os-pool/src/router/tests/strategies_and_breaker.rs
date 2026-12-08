use super::*;

#[test]
fn failed_inbox_insert_rolls_back_ledger_and_keeps_local_breaker_latched() {
    let db = OsDb::open_in_memory().unwrap();
    let router = ManagedPoolRouter::with_db([endpoint("a", "media", 1)], db.clone()).unwrap();
    db.with_conn(|conn| {
        Ok(conn.execute_batch(
            "CREATE TRIGGER reject_alert BEFORE INSERT ON attention_queue
            BEGIN SELECT RAISE(ABORT, 'inbox unavailable'); END;",
        )?)
    })
    .unwrap();
    assert!(
        router
            .try_record_outcome(
                "a",
                EndpointOutcome::Ambiguous {
                    job_id: "j".into(),
                    detail: "lost ack".into()
                }
            )
            .is_err()
    );
    assert!(router.is_job_fail_closed("j"));
    assert!(db.media_job("j").unwrap().is_none());
    assert!(db.pending_attention("video").unwrap().is_empty());
    db.with_conn(|conn| Ok(conn.execute_batch("DROP TRIGGER reject_alert")?))
        .unwrap();
    assert!(router.is_job_fail_closed("j"));
    assert_eq!(db.pending_attention("video").unwrap().len(), 1);
    assert_eq!(db.media_job("j").unwrap().unwrap().status, "ambiguous");
}
#[tokio::test]
async fn ambiguous_is_fail_closed_with_zero_cross_endpoint_retry() {
    let router = ManagedPoolRouter::new(vec![
        endpoint("media-a", "media", 4),
        endpoint("media-b", "media", 4),
    ]);

    router.record_outcome(
        "media-a",
        EndpointOutcome::Ambiguous {
            job_id: "job-1".to_string(),
            detail: "upstream accepted the job but the response was lost".to_string(),
        },
    );

    let alerts = router.ambiguous_alerts().unwrap();
    assert_eq!(alerts.len(), 1);
    assert_eq!(alerts[0].job_id, "job-1");
    assert_eq!(alerts[0].endpoint_id, "media-a");
    assert!(!alerts[0].resolved);
    assert!(router.is_job_fail_closed("job-1"));
    assert!(router.is_pool_fail_closed("media"));
    assert!(matches!(
        router.endpoint_status("media-a").unwrap().unwrap().health,
        EndpointHealth::Ambiguous { .. }
    ));
    // The other endpoint is nominally healthy, but the ambiguous job must
    // not silently fail over to it.
    assert_eq!(
        router.available_endpoint_ids("media").unwrap(),
        vec!["media-b".to_string()]
    );

    let error = router
        .acquire_for_job(
            request("media", RoutingStrategy::WeightedRoundRobin),
            "job-1",
            token(),
        )
        .await
        .expect_err("ambiguous job must be fail-closed");
    assert!(matches!(error, PoolError::NoHealthyEndpoint(_)));

    // Even an ordinary acquire cannot bypass the pool-level breaker.
    assert!(
        router
            .acquire(
                request("media", RoutingStrategy::WeightedRoundRobin),
                token()
            )
            .await
            .is_err()
    );

    assert!(router.resolve_ambiguous("job-1"));
    assert!(!router.is_job_fail_closed("job-1"));
    assert!(!router.is_pool_fail_closed("media"));
    assert!(router.ambiguous_alerts().unwrap()[0].resolved);

    let lease = router
        .acquire_for_job(
            request("media", RoutingStrategy::WeightedRoundRobin),
            "job-1",
            token(),
        )
        .await
        .unwrap();
    assert!(lease.endpoint.id == "media-a" || lease.endpoint.id == "media-b");
}
#[tokio::test]
async fn draining_alert_events_does_not_reopen_the_breaker() {
    let router = ManagedPoolRouter::new(vec![
        endpoint("media-a", "media", 4),
        endpoint("media-b", "media", 4),
    ]);
    router.record_outcome(
        "media-a",
        EndpointOutcome::Ambiguous {
            job_id: "job-drain".to_string(),
            detail: "lost ack".to_string(),
        },
    );
    let drained = router.drain_ambiguous_alerts().unwrap();
    assert_eq!(drained.len(), 1);
    assert!(router.ambiguous_alerts().unwrap().is_empty());
    assert!(router.is_job_fail_closed("job-drain"));
    assert!(router.is_pool_fail_closed("media"));
    assert!(
        router
            .acquire_for_job(
                request("media", RoutingStrategy::WeightedRoundRobin),
                "job-drain",
                token(),
            )
            .await
            .is_err()
    );
    assert!(router.resolve_ambiguous("job-drain"));
    assert!(!router.is_job_fail_closed("job-drain"));
}
#[tokio::test]
async fn configured_strategy_applies_to_leases_and_allows_a_single_request_override() {
    let router = ManagedPoolRouter::new([endpoint("a", "pool", 1), endpoint("b", "pool", 1)]);
    router.report("a", EndpointOutcome::Ok { latency_ms: 10 });
    router.report("b", EndpointOutcome::Ok { latency_ms: 40 });
    router.record_quota_snapshot("a", 0.1, None, QuotaWindowKind::Weekly);
    router.record_quota_snapshot("b", 0.9, None, QuotaWindowKind::Weekly);
    let req = request("pool", RoutingStrategy::LowestLatency);
    assert_eq!(
        router
            .acquire(req.clone(), token())
            .await
            .unwrap()
            .endpoint
            .id,
        "a"
    );

    router
        .set_pool_strategy("pool", RoutingStrategy::MostRemaining)
        .unwrap();
    assert_eq!(
        crate::PoolRouter::acquire(&router, req.clone(), token())
            .await
            .unwrap()
            .endpoint
            .id,
        "b"
    );
    assert_eq!(
        router
            .acquire_with_strategy(req.clone(), Some(RoutingStrategy::LowestLatency), token())
            .await
            .unwrap()
            .endpoint
            .id,
        "a"
    );
    assert_eq!(
        router
            .acquire_for_job(req, "job", token())
            .await
            .unwrap()
            .endpoint
            .id,
        "b"
    );
}
#[test]
fn pool_strategies_survive_reopen_and_failed_writes_preserve_the_cache() {
    use RoutingStrategy::*;
    let path = std::env::temp_dir().join(format!(
        "meridian-strategies-{}-{}.db",
        std::process::id(),
        now_ms()
    ));
    let config = os_db::DbConfig::file(&path);
    let db = OsDb::open(&config).unwrap();
    PoolEndpointStore::set_pool_strategy(&db, "api", ExpiringSoon).unwrap();
    let router = ManagedPoolRouter::default();
    assert_eq!(router.effective_strategy("unconfigured"), StickyPriority);
    assert!(router.list_pool_strategies().is_empty());
    router.set_pool_strategy("api", StickyPriority).unwrap();
    router
        .set_pool_strategy("media", WeightedRoundRobin)
        .unwrap();
    router.attach_db(db.clone()).unwrap();
    assert_eq!(router.effective_strategy("api"), ExpiringSoon);
    assert_eq!(
        router.clone().effective_strategy("media"),
        WeightedRoundRobin
    );
    router.set_pool_strategy("api", MostRemaining).unwrap();
    router.set_pool_strategy("cli", LowestLatency).unwrap();
    router.set_pool_strategy("other", StickyPriority).unwrap();
    let expected = router.list_pool_strategies();
    assert_eq!(expected.len(), 4);
    drop((router, db));

    let db = OsDb::open(&config).unwrap();
    let router = ManagedPoolRouter::with_db([], db.clone()).unwrap();
    assert_eq!(router.list_pool_strategies(), expected);
    db.with_conn(|conn| {
        conn.pragma_update(None, "query_only", true)?;
        Ok(())
    })
    .unwrap();
    assert!(router.set_pool_strategy("api", LowestLatency).is_err());
    assert_eq!(router.effective_strategy("api"), MostRemaining);
    assert_eq!(
        PoolEndpointStore::load_pool_strategies(&db).unwrap(),
        expected
    );
    drop((router, db));
    std::fs::remove_file(path).unwrap();
}
#[tokio::test]
async fn all_five_routing_strategies_choose_the_expected_endpoint() {
    // StickyPriority is covered by its own test.

    let remaining = ManagedPoolRouter::new(vec![endpoint("a", "p", 4), endpoint("b", "p", 4)]);
    remaining.record_quota_snapshot(
        "a",
        0.10,
        Some(now_ms() + 60_000),
        QuotaWindowKind::FiveHour,
    );
    remaining.record_quota_snapshot("b", 0.90, Some(now_ms() + 60_000), QuotaWindowKind::Weekly);
    let lease = remaining
        .acquire(request("p", RoutingStrategy::MostRemaining), token())
        .await
        .unwrap();
    assert_eq!(lease.endpoint.id, "b");
    drop(lease);

    let expiring = ManagedPoolRouter::new(vec![endpoint("a", "p", 4), endpoint("b", "p", 4)]);
    expiring.record_quota_snapshot("a", 0.50, Some(now_ms() + 1_000), QuotaWindowKind::FiveHour);
    expiring.record_quota_snapshot(
        "b",
        0.50,
        Some(now_ms() + 10_000),
        QuotaWindowKind::FiveHour,
    );
    let lease = expiring
        .acquire(request("p", RoutingStrategy::ExpiringSoon), token())
        .await
        .unwrap();
    assert_eq!(lease.endpoint.id, "a");
    drop(lease);

    let latency = ManagedPoolRouter::new(vec![endpoint("a", "p", 4), endpoint("b", "p", 4)]);
    latency.record_outcome("a", EndpointOutcome::Ok { latency_ms: 30 });
    latency.record_outcome("b", EndpointOutcome::Ok { latency_ms: 900 });
    let lease = latency
        .acquire(request("p", RoutingStrategy::LowestLatency), token())
        .await
        .unwrap();
    assert_eq!(lease.endpoint.id, "a");
    drop(lease);

    let weighted = ManagedPoolRouter::new(vec![
        PoolEndpoint {
            weight: 1,
            ..endpoint("a", "p", 4)
        },
        PoolEndpoint {
            weight: 3,
            ..endpoint("b", "p", 4)
        },
    ]);
    let mut ids = Vec::new();
    for _ in 0..4 {
        let lease = weighted
            .acquire(request("p", RoutingStrategy::WeightedRoundRobin), token())
            .await
            .unwrap();
        ids.push(lease.endpoint.id.clone());
    }
    assert_eq!(
        ids,
        vec![
            "a".to_string(),
            "b".to_string(),
            "b".to_string(),
            "b".to_string()
        ]
    );
}
#[tokio::test]
async fn auth_invalid_disables_until_explicit_reauth() {
    let router = ManagedPoolRouter::new(vec![endpoint("a", "p", 2)]);
    router.record_outcome(
        "a",
        EndpointOutcome::AuthInvalid {
            reason: "401".to_string(),
        },
    );
    assert!(
        router
            .acquire(request("p", RoutingStrategy::WeightedRoundRobin), token())
            .await
            .is_err()
    );
    assert!(router.mark_reauth("a"));
    let lease = router
        .acquire(request("p", RoutingStrategy::WeightedRoundRobin), token())
        .await
        .unwrap();
    assert_eq!(lease.endpoint.id, "a");
}
#[tokio::test]
async fn cancellation_while_waiting_returns_cancelled() {
    let router = ManagedPoolRouter::new(vec![endpoint("only", "pool", 1)]);
    let first = router
        .acquire(
            request("pool", RoutingStrategy::WeightedRoundRobin),
            token(),
        )
        .await
        .unwrap();
    let cancel = CancellationToken::new();
    let cancel_for_task = cancel.clone();
    let router_for_task = router.clone();
    let waiting = tokio::spawn(async move {
        router_for_task
            .acquire(
                request("pool", RoutingStrategy::WeightedRoundRobin),
                cancel_for_task,
            )
            .await
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    cancel.cancel();
    let result = tokio::time::timeout(Duration::from_secs(1), waiting)
        .await
        .expect("cancelled waiter must finish")
        .expect("waiter task must not panic");
    assert!(matches!(result, Err(PoolError::Cancelled)));
    drop(first);
}
#[tokio::test]
async fn status_and_alerts_propagate_breaker_refresh_errors() {
    let db = OsDb::open_in_memory().unwrap();
    let router = ManagedPoolRouter::with_db([endpoint("a", "media", 1)], db.clone()).unwrap();
    db.with_conn(|conn| Ok(conn.execute_batch("DROP TABLE attention_queue;")?))
        .unwrap();

    assert!(matches!(
        router.endpoint_status("a"),
        Err(PoolError::Storage(_))
    ));
    assert!(matches!(
        router.endpoint_health("a"),
        Err(PoolError::Storage(_))
    ));
    assert!(matches!(router.statuses(), Err(PoolError::Storage(_))));
    assert!(matches!(
        router.available_endpoint_ids("media"),
        Err(PoolError::Storage(_))
    ));
    assert!(matches!(
        router.ambiguous_alerts(),
        Err(PoolError::Storage(_))
    ));
    assert!(matches!(
        router.drain_ambiguous_alerts(),
        Err(PoolError::Storage(_))
    ));
}
#[tokio::test]
async fn sticky_priority_falls_back_to_idle_peer_and_survives_many_resizes() {
    let router = ManagedPoolRouter::new(vec![endpoint("a", "pool", 1), endpoint("b", "pool", 1)]);
    let mut req = request("pool", RoutingStrategy::StickyPriority);
    req.thread_id = Some("thr-sticky".into());
    let first = router.acquire(req.clone(), token()).await.unwrap();
    let first_id = first.endpoint.id.clone();

    // While the sticky endpoint is saturated, the same thread falls back to the idle peer.
    let second = tokio::time::timeout(
        Duration::from_millis(200),
        router.acquire(req.clone(), token()),
    )
    .await
    .expect("sticky fallback must not head-of-line block on saturated endpoint")
    .unwrap();
    assert_ne!(second.endpoint.id, first_id);
    drop((first, second));

    // > 64 capacity resizes while waiting must not spuriously exhaust selection attempts.
    let single = ManagedPoolRouter::new(vec![endpoint("only", "resize-pool", 1)]);
    let resize_req = request("resize-pool", RoutingStrategy::StickyPriority);
    let held = single.acquire(resize_req.clone(), token()).await.unwrap();
    let single_clone = single.clone();
    let waiter = tokio::spawn(async move { single_clone.acquire(resize_req, token()).await });
    tokio::time::sleep(Duration::from_millis(15)).await;
    for i in 0..80 {
        let mut ep = endpoint("only", "resize-pool", if i % 2 == 0 { 2 } else { 1 });
        ep.max_concurrency = if i % 2 == 0 { 2 } else { 1 };
        single.upsert_endpoint(ep);
    }
    single.upsert_endpoint(endpoint("only", "resize-pool", 1));
    drop(held);
    let acquired = tokio::time::timeout(Duration::from_secs(2), waiter)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(acquired.endpoint.id, "only");
}
