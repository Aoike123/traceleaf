use super::*;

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
