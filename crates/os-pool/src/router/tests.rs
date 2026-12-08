use std::collections::HashSet;
use std::time::Duration;

use super::*;
use crate::util::now_ms;
use crate::{
    CliAuthMode, CliBackend, CliProtocol, EndpointKind, EndpointKindFilter, EndpointOutcome,
    LlmProtocol, PoolAcquireRequest, QuotaWindowKind, RoutingStrategy,
};
use os_core::vault::FileCredentialVault;
use tokio_util::sync::CancellationToken;

fn token() -> CancellationToken {
    CancellationToken::new()
}

fn endpoint(id: &str, pool_id: &str, max_concurrency: u32) -> PoolEndpoint {
    PoolEndpoint {
        id: id.to_string(),
        pool_id: pool_id.to_string(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiCompletions,
            base_url: format!("https://{id}.invalid"),
        },
        credential_ref: format!("vault:{id}"),
        models: vec!["gpt-4o".to_string()],
        weight: 100,
        max_concurrency,
        enabled: true,
    }
}

fn request(pool_id: &str, strategy: RoutingStrategy) -> PoolAcquireRequest {
    PoolAcquireRequest {
        pool_id: pool_id.to_string(),
        required_kind: None,
        model: None,
        thread_id: None,
        require_vision: false,
        strategy,
        exclude_endpoint_ids: HashSet::new(),
    }
}

fn host_auth_endpoint() -> PoolEndpoint {
    let mut cli = endpoint("cli-driver", "pool", 1);
    cli.credential_ref.clear();
    cli.endpoint_kind = EndpointKind::CliDriver {
        driver_id: "test-cli".into(),
        protocol: CliProtocol::Acp,
        command: "test-cli".into(),
        args: Vec::new(),
        auth_mode: CliAuthMode::HostAuth,
        isolated_home: None,
        account_id: None,
        api_key_env: None,
        base_url: None,
        api_protocol: None,
        extra_env: Default::default(),
        sandbox_args: Vec::new(),
    };
    cli
}

#[tokio::test]
async fn required_kind_filters_a_mixed_pool() {
    let mut cli_oauth = endpoint("cli-oauth", "pool", 1);
    cli_oauth.endpoint_kind = EndpointKind::CliOAuth {
        backend: CliBackend::Codex,
        isolated_home: "isolated".into(),
        account_id: "oauth".into(),
    };
    let mut media = endpoint("media", "pool", 1);
    media.endpoint_kind = EndpointKind::MediaDriver {
        driver_id: "renderer".into(),
        base_url: None,
    };
    let router = ManagedPoolRouter::new([
        endpoint("api", "pool", 1),
        host_auth_endpoint(),
        cli_oauth,
        media,
    ]);

    for (kind, expected_ids) in [
        (EndpointKindFilter::LlmApi, ["api"].as_slice()),
        (
            EndpointKindFilter::Cli,
            ["cli-driver", "cli-oauth"].as_slice(),
        ),
        (EndpointKindFilter::MediaDriver, ["media"].as_slice()),
    ] {
        let mut req = request("pool", RoutingStrategy::MostRemaining);
        req.required_kind = Some(kind);
        for id in expected_ids {
            let lease = router.acquire(req.clone(), token()).await.unwrap();
            assert_eq!(lease.endpoint.id, *id);
            req.exclude_endpoint_ids.insert(lease.endpoint.id.clone());
        }
        assert!(matches!(
            router.acquire(req, token()).await,
            Err(PoolError::NoHealthyEndpoint(_))
        ));
    }
}

#[tokio::test]
async fn host_auth_cli_skips_vault_for_blank_credential_refs() {
    let vault = Arc::new(FileCredentialVault::new(std::env::temp_dir()));
    let mut req = request("pool", RoutingStrategy::WeightedRoundRobin);
    req.required_kind = Some(EndpointKindFilter::Cli);
    let mut endpoint = host_auth_endpoint();
    let router = ManagedPoolRouter::with_vault([endpoint.clone()], vault.clone());

    for credential_ref in [String::new(), " ".repeat(126)] {
        assert!(vault.resolve(&credential_ref).await.is_err());
        endpoint.credential_ref = credential_ref;
        router.upsert_endpoint(endpoint.clone());
        let lease = router.acquire(req.clone(), token()).await.unwrap();
        assert_eq!(lease.endpoint.id, endpoint.id);
        assert!(lease.secret.is_none());
    }
}

#[tokio::test]
async fn sticky_priority_pins_thread_to_one_endpoint() {
    let router = ManagedPoolRouter::new(vec![
        endpoint("a", "pool", 8),
        endpoint("b", "pool", 8),
        endpoint("c", "pool", 8),
    ]);

    let mut pinned = None;
    for _ in 0..12 {
        let mut req = request("pool", RoutingStrategy::StickyPriority);
        req.thread_id = Some("thread-42".to_string());
        let lease = router.acquire(req, token()).await.unwrap();
        let id = lease.endpoint.id.clone();
        drop(lease);
        match pinned.clone() {
            Some(previous) => assert_eq!(previous, id, "sticky affinity was broken"),
            None => pinned = Some(id),
        }
    }
}

#[tokio::test]
async fn rate_limited_endpoint_cools_down_and_fails_over() {
    let router = ManagedPoolRouter::new(vec![endpoint("a", "pool", 2), endpoint("b", "pool", 2)]);
    router.record_outcome(
        "a",
        EndpointOutcome::RateLimited {
            retry_after_ms: Some(600_000),
        },
    );

    match router.endpoint_status("a").unwrap().unwrap().health {
        EndpointHealth::RateLimited { until_ms, .. } => {
            assert!(until_ms > now_ms(), "429 cooldown must be in the future");
        }
        other => panic!("expected rate-limited health, got {other:?}"),
    }

    let lease = router
        .acquire(
            request("pool", RoutingStrategy::WeightedRoundRobin),
            token(),
        )
        .await
        .unwrap();
    assert_eq!(lease.endpoint.id, "b");
    drop(lease);

    router.record_outcome(
        "b",
        EndpointOutcome::RateLimited {
            retry_after_ms: Some(600_000),
        },
    );
    let error = router
        .acquire(
            request("pool", RoutingStrategy::WeightedRoundRobin),
            token(),
        )
        .await
        .expect_err("all endpoints are cooling down");
    assert!(matches!(error, PoolError::NoHealthyEndpoint(_)));
}

#[tokio::test]
async fn semaphore_blocks_over_limit_and_drop_releases_permit() {
    let router = ManagedPoolRouter::new(vec![endpoint("only", "pool", 1)]);
    let first = router
        .acquire(
            request("pool", RoutingStrategy::WeightedRoundRobin),
            token(),
        )
        .await
        .unwrap();
    assert_eq!(
        router.endpoint_status("only").unwrap().unwrap().in_flight,
        1
    );

    // No permit is available, so this acquisition must stay pending.
    let blocked = tokio::time::timeout(
        Duration::from_millis(80),
        router.acquire(
            request("pool", RoutingStrategy::WeightedRoundRobin),
            token(),
        ),
    )
    .await;
    assert!(blocked.is_err(), "semaphore concurrency limit was bypassed");

    drop(first);
    assert_eq!(
        router.endpoint_status("only").unwrap().unwrap().in_flight,
        0
    );

    let second = tokio::time::timeout(
        Duration::from_secs(2),
        router.acquire(
            request("pool", RoutingStrategy::WeightedRoundRobin),
            token(),
        ),
    )
    .await
    .expect("dropped lease must release the semaphore permit")
    .unwrap();
    assert_eq!(second.endpoint.id, "only");
}

#[tokio::test]
async fn upsert_preserves_in_flight_permits_at_the_same_limit() {
    let mut endpoint = endpoint("only", "pool", 1);
    let router = ManagedPoolRouter::new([]);
    router.upsert_endpoint(endpoint.clone());
    let req = request("pool", RoutingStrategy::WeightedRoundRobin);
    let first = router.acquire(req.clone(), token()).await.unwrap();

    endpoint.weight = 42;
    router.upsert_endpoint(endpoint);
    let status = router.endpoint_status("only").unwrap().unwrap();
    assert_eq!(status.endpoint.weight, 42);
    assert_eq!(status.in_flight, 1);
    let waiting = router.acquire(req, token());
    tokio::pin!(waiting);
    assert!(
        tokio::time::timeout(Duration::ZERO, &mut waiting)
            .await
            .is_err()
    );

    let semaphore = first.permit.semaphore().clone();
    drop(first);
    let next = tokio::time::timeout(Duration::from_secs(2), waiting)
        .await
        .unwrap()
        .unwrap();
    assert!(Arc::ptr_eq(&semaphore, next.permit.semaphore()));
    assert_eq!(next.endpoint.weight, 42);
}

#[tokio::test]
async fn upsert_resizes_capacity_with_queued_and_active_leases() {
    let mut endpoint = endpoint("only", "pool", 3);
    let router = ManagedPoolRouter::new([endpoint.clone()]);
    let req = request("pool", RoutingStrategy::WeightedRoundRobin);
    let first = router.acquire(req.clone(), token()).await.unwrap();
    let second = router.acquire(req.clone(), token()).await.unwrap();
    let third = router.acquire(req.clone(), token()).await.unwrap();
    let waiting = router.acquire(req.clone(), token());
    tokio::pin!(waiting);
    assert!(
        tokio::time::timeout(Duration::ZERO, &mut waiting)
            .await
            .is_err()
    );

    endpoint.max_concurrency = 1;
    router.upsert_endpoint(endpoint.clone());
    assert_eq!(
        router.endpoint_status("only").unwrap().unwrap().in_flight,
        3
    );
    for lease in [first, second] {
        drop(lease);
        assert!(
            tokio::time::timeout(Duration::ZERO, &mut waiting)
                .await
                .is_err()
        );
    }
    drop(third);
    let active = tokio::time::timeout(Duration::from_secs(2), waiting)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(active.permit.num_permits(), 1);

    let waiting = router.acquire(req.clone(), token());
    tokio::pin!(waiting);
    assert!(
        tokio::time::timeout(Duration::ZERO, &mut waiting)
            .await
            .is_err()
    );
    assert_eq!(
        router.endpoint_status("only").unwrap().unwrap().in_flight,
        1
    );
    endpoint.max_concurrency = 2;
    router.upsert_endpoint(endpoint.clone());
    let added = tokio::time::timeout(Duration::from_secs(2), waiting)
        .await
        .unwrap()
        .unwrap();
    assert!(Arc::ptr_eq(
        active.permit.semaphore(),
        added.permit.semaphore()
    ));

    endpoint.max_concurrency = 4;
    router.upsert_endpoint(endpoint);
    let extra_one = router.acquire(req.clone(), token()).await.unwrap();
    let extra_two = router.acquire(req.clone(), token()).await.unwrap();
    assert_eq!(
        router.endpoint_status("only").unwrap().unwrap().in_flight,
        4
    );
    assert!(
        tokio::time::timeout(Duration::ZERO, router.acquire(req, token()))
            .await
            .is_err()
    );
    drop((active, added, extra_one, extra_two));
}

#[tokio::test]
async fn durable_ambiguity_survives_restart_until_ceo_resolution() {
    let path = std::env::temp_dir().join(format!(
        "meridian-media-{}-{}.db",
        std::process::id(),
        now_ms()
    ));
    let config = os_db::DbConfig::file(&path);
    let db = OsDb::open(&config).unwrap();
    let endpoints = || {
        [
            endpoint("a", "media", 2),
            endpoint("b", "media", 2),
            endpoint("c", "alternate", 2),
        ]
    };
    let ambiguous = |job: &str| EndpointOutcome::Ambiguous {
        job_id: job.into(),
        detail: "lost upstream acknowledgement".into(),
    };
    let req = |pool| request(pool, RoutingStrategy::WeightedRoundRobin);
    db.with_conn(|conn| {
            conn.execute_batch("INSERT INTO workspaces (id,studio_id,root_path,display_name,created_at_ms,last_opened_ms)
                VALUES ('project','video','D:/project','Project',1,1);
                INSERT INTO threads (id,workspace_id,studio_id,role_id,title,track_json,status,created_at_ms,updated_at_ms)
                VALUES ('film','project','video','director','Film','{}','active',1,1);
                INSERT INTO telemetry_media_jobs (job_id,workspace_id,studio_id,thread_id,deliverable_id,pack,operation,pool_id,endpoint_id,driver_id,status,created_at_ms)
                VALUES ('job','project','video','film','cut','render','export','media','a','renderer','running',1);")?;
            Ok(())
        }).unwrap();
    let router = ManagedPoolRouter::with_db(endpoints(), db.clone()).unwrap();
    let wakeup = db.subscribe_attention_wakeup();
    assert!(
        tokio::time::timeout(Duration::ZERO, wakeup.notified())
            .await
            .is_err()
    );
    router.report("a", ambiguous("job"));
    tokio::time::timeout(Duration::ZERO, wakeup.notified())
        .await
        .expect("new alerts must wake the attention consumer");
    let inbox = db.pending_attention("video").unwrap();
    assert_eq!(inbox.len(), 1);
    let item = &inbox[0];
    assert_eq!(
        (&*item.kind, &*item.workspace_id, item.thread_id.as_deref()),
        ("ambiguous_alert", "project", Some("film"))
    );
    assert!(item.payload_json.contains("lost upstream acknowledgement"));
    assert_eq!(db.media_job("job").unwrap().unwrap().status, "ambiguous");
    assert_eq!(
        db.media_job("job")
            .unwrap()
            .unwrap()
            .deliverable_id
            .as_deref(),
        Some("cut")
    );
    drop((router, db));

    let db = OsDb::open(&config).unwrap();
    let restarted = ManagedPoolRouter::with_db(endpoints(), db.clone()).unwrap();
    assert_eq!(
        restarted.drain_ambiguous_alerts().unwrap()[0].alert_id,
        item.id
    );
    restarted.report("a", EndpointOutcome::Ok { latency_ms: 1 });
    assert!(matches!(
        restarted.endpoint_health("a").unwrap(),
        Some(EndpointHealth::Ambiguous { .. })
    ));
    let mut failover = req("media");
    failover.exclude_endpoint_ids.insert("a".into());
    assert!(restarted.acquire(failover, token()).await.is_err());
    assert!(
        restarted
            .acquire_for_job(req("alternate"), "job", token())
            .await
            .is_err()
    );
    assert!(db.resolve_attention(&item.id, 1234).unwrap());
    assert!(
        restarted
            .acquire_for_job(req("media"), "job", token())
            .await
            .is_ok()
    );
    assert!(matches!(
        restarted.endpoint_health("a").unwrap(),
        Some(EndpointHealth::Healthy)
    ));
    assert_eq!(db.media_job("job").unwrap().unwrap().status, "resolved");

    restarted.report("b", ambiguous("untracked-job"));
    assert_eq!(db.pending_attention("video").unwrap().len(), 1);
    assert!(restarted.resolve_ambiguous("untracked-job"));
    assert!(db.pending_attention("video").unwrap().is_empty());
    assert_eq!(
        db.media_job("untracked-job").unwrap().unwrap().status,
        "resolved"
    );
    drop(restarted);
    let clean = ManagedPoolRouter::with_db(endpoints(), db).unwrap();
    assert!(clean.ambiguous_alerts().unwrap().is_empty());
    assert!(clean.acquire(req("media"), token()).await.is_ok());
    drop(clean);
    std::fs::remove_file(path).unwrap();
}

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

#[test]
fn resolve_adaptive_candidate_quota_guard_exhaustion_and_reset_auto_recovery() {
    let router = ManagedPoolRouter::new(vec![
        PoolEndpoint {
            id: "ep_sub".into(),
            pool_id: "pool_sub".into(),
            endpoint_kind: EndpointKind::CliOAuth {
                backend: CliBackend::Codex,
                isolated_home: std::path::PathBuf::from("/tmp/sub-codex"),
                account_id: "acc_sub".into(),
            },
            credential_ref: String::new(),
            models: vec!["gpt-5.4".into()],
            weight: 100,
            max_concurrency: 2,
            enabled: true,
        },
        PoolEndpoint {
            id: "ep_api".into(),
            pool_id: "pool_api".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiResponses,
                base_url: "https://api.invalid/v1".into(),
            },
            credential_ref: "vault:api".into(),
            models: vec!["gpt-5.4".into()],
            weight: 100,
            max_concurrency: 2,
            enabled: true,
        },
    ]);

    let guards = crate::QuotaGuardRegistry::new();
    let sub_guard = guards.register("pool_sub", "pool_api");
    let t0 = 1_000_000i64;
    let reset_at = t0 + 30_000;
    sub_guard.mark_exhausted_at(t0, Some(reset_at), QuotaWindowKind::FiveHour);

    let chain = vec!["pool_sub".to_string(), "pool_api".to_string()];
    let empty_excl = HashSet::new();

    // Before `resets_at_ms`: guard routes directly to fallback `pool_api`.
    let before_reset = router
        .resolve_adaptive_candidate_at(
            &chain,
            Some(&guards),
            Some("gpt-5.4"),
            &empty_excl,
            None,
            None,
            None,
            false,
            reset_at - 1,
        )
        .unwrap();
    assert_eq!(before_reset.pool_id, "pool_api");
    assert_eq!(before_reset.endpoint_id, "ep_api");

    // At `now_ms == resets_at_ms`: guard auto-recovers to `pool_sub` without manual clear.
    let at_reset = router
        .resolve_adaptive_candidate_at(
            &chain,
            Some(&guards),
            Some("gpt-5.4"),
            &empty_excl,
            None,
            None,
            None,
            false,
            reset_at,
        )
        .unwrap();
    assert_eq!(at_reset.pool_id, "pool_sub");
    assert_eq!(at_reset.endpoint_id, "ep_sub");
    assert!(!sub_guard.is_exhausted_at(reset_at));

    // Also verify wall-clock `resolve_adaptive_candidate` recovers past a historical reset timestamp.
    sub_guard.mark_exhausted_at(1_000, Some(2_000), QuotaWindowKind::Weekly);
    let wall_recovered = router
        .resolve_adaptive_candidate(
            &chain,
            Some(&guards),
            Some("gpt-5.4"),
            &empty_excl,
            None,
            None,
        )
        .unwrap();
    assert_eq!(wall_recovered.pool_id, "pool_sub");
}

#[tokio::test]
async fn resolve_adaptive_candidate_matrix_vs_pinned_and_reentrant_budget_check() {
    let mut cli_codex = endpoint("ep_codex", "pool_matrix_cli", 2);
    cli_codex.models = vec!["gpt-5.4".into()];
    cli_codex.endpoint_kind = EndpointKind::CliOAuth {
        backend: CliBackend::Codex,
        isolated_home: std::path::PathBuf::from("/tmp/m-codex"),
        account_id: "acc_codex".into(),
    };

    let mut cli_dsh = endpoint("ep_dsh", "pool_matrix_cli", 2);
    cli_dsh.models = vec!["deepseek-reasoner".into(), "gpt-5.4".into()];
    cli_dsh.endpoint_kind = EndpointKind::CliDriver {
        driver_id: "dsh".into(),
        protocol: CliProtocol::DshHeadlessJson,
        command: "dsh".into(),
        args: Vec::new(),
        auth_mode: CliAuthMode::ApiKeyIsolated,
        isolated_home: Some(std::path::PathBuf::from("/tmp/m-dsh")),
        account_id: Some("acc_dsh".into()),
        api_key_env: None,
        base_url: None,
        api_protocol: None,
        extra_env: Default::default(),
        sandbox_args: Vec::new(),
    };

    let mut api_vision = endpoint("ep_api_vision", "pool_pinned_api", 2);
    api_vision.models = vec!["gpt-4o".into(), "gpt-5.4".into()];

    let mut api_text_only = endpoint("ep_api_text", "pool_pinned_api", 2);
    api_text_only.models = vec!["deepseek-chat".into()];

    let router = ManagedPoolRouter::new(vec![cli_codex, cli_dsh, api_vision, api_text_only]);
    let empty_excl = HashSet::new();

    // Matrix chain: `preferred_cli_backend` selects Dsh over Codex inside `pool_matrix_cli`.
    let matrix_chain = vec!["pool_matrix_cli".to_string(), "pool_pinned_api".to_string()];
    let picked_dsh = router
        .resolve_adaptive_candidate_for_thread(
            &matrix_chain,
            None,
            Some("gpt-5.4"),
            &empty_excl,
            Some(&CliBackend::Dsh),
            None,
            Some("thread-matrix"),
            false,
        )
        .unwrap();
    assert_eq!(picked_dsh.endpoint_id, "ep_dsh");

    // Acquiring on `thread-matrix` records sticky affinity for `ep_dsh`.
    let mut sticky_req = request("pool_matrix_cli", RoutingStrategy::StickyPriority);
    sticky_req.thread_id = Some("thread-matrix".into());
    let sticky_lease = router
        .acquire_preferred(sticky_req, Some("ep_dsh"), token())
        .await
        .unwrap();
    assert_eq!(sticky_lease.endpoint.id, "ep_dsh");
    drop(sticky_lease);

    // Matrix `require_vision = true` skips non-vision `pool_matrix_cli` (`gpt-5.4` / `deepseek-reasoner`)
    // and picks vision-capable `ep_api_vision` in `pool_pinned_api`.
    let picked_vision = router
        .resolve_adaptive_candidate_for_thread(
            &matrix_chain,
            None,
            None,
            &empty_excl,
            None,
            None,
            Some("thread-matrix"),
            true,
        )
        .unwrap();
    assert_eq!(picked_vision.pool_id, "pool_pinned_api");
    assert_eq!(picked_vision.endpoint_id, "ep_api_vision");

    // Pinned mode: putting `pool_pinned_api` first overrides matrix sticky affinity on `thread-matrix`.
    let pinned_first_chain = vec!["pool_pinned_api".to_string(), "pool_matrix_cli".to_string()];
    let picked_pinned = router
        .resolve_adaptive_candidate_for_thread(
            &pinned_first_chain,
            None,
            Some("gpt-5.4"),
            &empty_excl,
            Some(&CliBackend::Dsh),
            None,
            Some("thread-matrix"),
            false,
        )
        .unwrap();
    assert_eq!(picked_pinned.pool_id, "pool_pinned_api");
    assert_eq!(picked_pinned.endpoint_id, "ep_api_vision");

    // Strict single-pool pin fails closed when its endpoints are excluded, rather than leaking to matrix.
    let strict_pinned = vec!["pool_pinned_api".to_string()];
    let excl_pinned: HashSet<String> = ["ep_api_vision".into(), "ep_api_text".into()].into();
    let pinned_err = router
        .resolve_adaptive_candidate(
            &strict_pinned,
            None,
            Some("gpt-5.4"),
            &excl_pinned,
            None,
            None,
        )
        .expect_err("strict pinned pool must not leak into other matrix pools");
    assert!(matches!(pinned_err, PoolError::NoHealthyEndpoint(_)));

    // Re-entrant `budget_check` querying `router.endpoint_status` must not deadlock.
    let reentrant_budget = |account_id: &str| {
        let _ = router.endpoint_status("ep_codex").unwrap();
        account_id != "acc_codex"
    };
    let picked_reentrant = router
        .resolve_adaptive_candidate(
            &matrix_chain,
            None,
            Some("gpt-5.4"),
            &empty_excl,
            None,
            Some(&reentrant_budget),
        )
        .unwrap();
    assert_eq!(picked_reentrant.endpoint_id, "ep_dsh");

    // Ambiguous alert on `pool_matrix_cli` fails closed for the entire pool in adaptive resolution.
    router.record_outcome(
        "ep_codex",
        EndpointOutcome::Ambiguous {
            job_id: "adaptive-ambig".into(),
            detail: "lost ack".into(),
        },
    );
    let after_ambig = router
        .resolve_adaptive_candidate(
            &matrix_chain,
            None,
            Some("gpt-5.4"),
            &empty_excl,
            None,
            None,
        )
        .unwrap();
    assert_eq!(after_ambig.pool_id, "pool_pinned_api");
    assert!(
        router
            .resolve_adaptive_candidate(
                &["pool_matrix_cli".to_string()],
                None,
                Some("gpt-5.4"),
                &empty_excl,
                None,
                None,
            )
            .is_err()
    );
    assert!(router.resolve_ambiguous("adaptive-ambig"));
}

#[tokio::test]
async fn shared_primary_quota_guard_isolates_hub_chains_and_recovers_on_reset() {
    let ep_s = PoolEndpoint {
        id: "ep_s".into(),
        pool_id: "pool_shared_s".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiResponses,
            base_url: "https://s.invalid/v1".into(),
        },
        credential_ref: "vault:s".into(),
        models: vec!["gpt-5.4".into()],
        weight: 100,
        max_concurrency: 2,
        enabled: true,
    };
    let ep_a = PoolEndpoint {
        id: "ep_a".into(),
        pool_id: "pool_hub_a".into(),
        ..ep_s.clone()
    };
    let ep_b = PoolEndpoint {
        id: "ep_b".into(),
        pool_id: "pool_hub_b".into(),
        max_concurrency: 1,
        ..ep_s.clone()
    };

    let router = ManagedPoolRouter::new(vec![ep_s, ep_a, ep_b]);
    let guards = Arc::new(crate::QuotaGuardRegistry::new());
    guards.sync_pool_chain(&["pool_shared_s".into(), "pool_hub_a".into()]);
    guards.sync_pool_chain(&["pool_shared_s".into(), "pool_hub_b".into()]);

    let t0 = 5_000_000i64;
    let reset_at = t0 + 10_000;
    guards.get("pool_shared_s").unwrap().mark_exhausted_at(
        t0,
        Some(reset_at),
        QuotaWindowKind::FiveHour,
    );

    let chain_1 = vec!["pool_shared_s".to_string(), "pool_hub_a".to_string()];
    let chain_2 = vec!["pool_shared_s".to_string(), "pool_hub_b".to_string()];
    let empty_excl = HashSet::new();

    // Even when `pool_hub_b` is saturated, Hub 2 must still choose `pool_hub_b` (never `pool_hub_a` or exhausted `pool_shared_s`).
    let held_b = router
        .acquire(
            request("pool_hub_b", RoutingStrategy::StickyPriority),
            token(),
        )
        .await
        .unwrap();

    let mut tasks = tokio::task::JoinSet::new();
    for i in 0..8 {
        let r = router.clone();
        let g = guards.clone();
        let c1 = chain_1.clone();
        let c2 = chain_2.clone();
        let excl = empty_excl.clone();
        tasks.spawn(async move {
            if i % 2 == 0 {
                let pick = r
                    .resolve_adaptive_candidate_at(
                        &c1,
                        Some(&g),
                        Some("gpt-5.4"),
                        &excl,
                        None,
                        None,
                        None,
                        false,
                        reset_at - 1,
                    )
                    .unwrap();
                assert_eq!(pick.pool_id, "pool_hub_a");
            } else {
                let pick = r
                    .resolve_adaptive_candidate_at(
                        &c2,
                        Some(&g),
                        Some("gpt-5.4"),
                        &excl,
                        None,
                        None,
                        None,
                        false,
                        reset_at - 1,
                    )
                    .unwrap();
                assert_eq!(pick.pool_id, "pool_hub_b");
            }
        });
    }
    while let Some(res) = tasks.join_next().await {
        res.unwrap();
    }
    drop(held_b);

    // At `resets_at_ms`, both Hub 1 and Hub 2 auto-recover back to `pool_shared_s`.
    for chain in [&chain_1, &chain_2] {
        let recovered = router
            .resolve_adaptive_candidate_at(
                chain,
                Some(&guards),
                Some("gpt-5.4"),
                &empty_excl,
                None,
                None,
                None,
                false,
                reset_at,
            )
            .unwrap();
        assert_eq!(recovered.pool_id, "pool_shared_s");
    }
}

#[tokio::test]
async fn circuit_broken_account_fails_closed_at_acquire_and_on_storage_error() {
    let db = OsDb::open_in_memory().unwrap();
    db.insert_account(&os_db::Account {
        account_id: "acct_broken".into(),
        name: "Broken".into(),
        platform: "code".into(),
        workspace_id: None,
        profile_tier: None,
        daily_budget_usd: 10.0,
        monthly_budget_usd: 100.0,
        spent_today_usd: 10.0,
        spent_month_usd: 10.0,
        circuit_broken: true,
        circuit_reason: Some("budget".into()),
        status: "frozen".into(),
        created_at: 1,
        updated_at: 1,
    })
    .unwrap();
    db.insert_account(&os_db::Account {
        account_id: "acct_ok".into(),
        name: "Healthy".into(),
        platform: "code".into(),
        workspace_id: None,
        profile_tier: None,
        daily_budget_usd: 10.0,
        monthly_budget_usd: 100.0,
        spent_today_usd: 0.0,
        spent_month_usd: 0.0,
        circuit_broken: false,
        circuit_reason: None,
        status: "active".into(),
        created_at: 1,
        updated_at: 1,
    })
    .unwrap();

    let broken_cli = PoolEndpoint {
        id: "ep_cli_broken".into(),
        pool_id: "pool_fixed_cli".into(),
        endpoint_kind: EndpointKind::CliOAuth {
            backend: CliBackend::Codex,
            isolated_home: std::path::PathBuf::from("/tmp/broken"),
            account_id: "acct_broken".into(),
        },
        credential_ref: String::new(),
        models: vec!["gpt-5.4".into()],
        weight: 100,
        max_concurrency: 1,
        enabled: true,
    };
    let ok_cli = PoolEndpoint {
        id: "ep_cli_ok".into(),
        pool_id: "pool_mixed_cli".into(),
        endpoint_kind: EndpointKind::CliDriver {
            driver_id: "dsh".into(),
            protocol: CliProtocol::DshHeadlessJson,
            command: "dsh".into(),
            args: Vec::new(),
            auth_mode: CliAuthMode::HostAuth,
            isolated_home: None,
            account_id: Some("acct_ok".into()),
            api_key_env: None,
            base_url: None,
            api_protocol: None,
            extra_env: Default::default(),
            sandbox_args: Vec::new(),
        },
        credential_ref: String::new(),
        models: vec!["gpt-5.4".into()],
        weight: 100,
        max_concurrency: 1,
        enabled: true,
    };
    let broken_driver_same_pool = PoolEndpoint {
        id: "ep_cli_broken_mix".into(),
        pool_id: "pool_mixed_cli".into(),
        weight: 500,
        ..broken_cli.clone()
    };

    let router = ManagedPoolRouter::with_db(
        vec![broken_cli, broken_driver_same_pool, ok_cli],
        db.clone(),
    )
    .unwrap();

    // Fixed ExternalCli pool with only circuit_broken account is rejected.
    let err = router
        .acquire(
            request("pool_fixed_cli", RoutingStrategy::StickyPriority),
            token(),
        )
        .await
        .expect_err("circuit_broken account must fail-closed on acquire");
    assert!(matches!(err, PoolError::NoHealthyEndpoint(_)));

    // Mixed pool skips circuit_broken endpoint and admits healthy sibling.
    let lease = router
        .acquire(
            request("pool_mixed_cli", RoutingStrategy::StickyPriority),
            token(),
        )
        .await
        .unwrap();
    assert_eq!(lease.endpoint.id, "ep_cli_ok");
    drop(lease);

    // Async adaptive resolution honors DB circuit breakers without blocking the runtime thread.
    let empty_excl = HashSet::new();
    let adaptive_pick = router
        .resolve_adaptive_candidate_for_thread_async(
            &["pool_fixed_cli".into(), "pool_mixed_cli".into()],
            None,
            Some("gpt-5.4"),
            &empty_excl,
            None,
            None,
            Some("thr_async"),
            false,
        )
        .await
        .unwrap();
    assert_eq!(adaptive_pick.endpoint_id, "ep_cli_ok");

    // Storage failure reading `accounts` must fail-closed with `PoolError::Storage`, never empty set.
    db.with_conn(|conn| {
        conn.pragma_update(None, "foreign_keys", "OFF")?;
        conn.execute("DROP TABLE accounts", [])?;
        Ok(())
    })
    .unwrap();
    let db_err = router
        .acquire(
            request("pool_mixed_cli", RoutingStrategy::StickyPriority),
            token(),
        )
        .await
        .expect_err("DB failure reading accounts must fail closed");
    assert!(matches!(db_err, PoolError::Storage(_)));
    let adaptive_db_err = router
        .resolve_adaptive_candidate_for_thread_async(
            &["pool_mixed_cli".into()],
            None,
            Some("gpt-5.4"),
            &empty_excl,
            None,
            None,
            Some("thr_async"),
            false,
        )
        .await
        .expect_err("async adaptive resolution must fail closed on DB storage error");
    assert!(matches!(adaptive_db_err, PoolError::Storage(_)));
}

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
            "../../../os-db/migrations/0010_endpoint_generation.sql"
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
