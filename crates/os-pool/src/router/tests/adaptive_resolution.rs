use super::*;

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
