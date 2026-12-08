use super::*;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use crate::router::{EndpointHealth, EndpointStatus};
use crate::{CliAuthMode, CliBackend, CliProtocol, EndpointKind, LlmProtocol, PoolEndpoint};

fn endpoint(id: &str, pool_id: &str) -> PoolEndpoint {
    PoolEndpoint {
        id: id.to_string(),
        pool_id: pool_id.to_string(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiResponses,
            base_url: "https://api.example.invalid".to_string(),
        },
        credential_ref: "vault:test".to_string(),
        models: vec!["gpt-5".to_string()],
        weight: 120,
        max_concurrency: 3,
        enabled: true,
    }
}

#[tokio::test]
async fn endpoint_store_round_trips_pool_state() {
    let db = OsDb::open_in_memory().unwrap();
    let original = endpoint("endpoint-a", "pool-a");
    PoolEndpointStore::upsert_endpoint(&db, &original).unwrap();

    let loaded = PoolEndpointStore::load_pool(&db, "pool-a").unwrap();
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].id, "endpoint-a");
    assert_eq!(loaded[0].weight, 120);
    assert_eq!(loaded[0].max_concurrency, 3);
    assert_eq!(
        loaded[0].endpoint_kind,
        EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiResponses,
            base_url: "https://api.example.invalid".to_string(),
        }
    );

    let status = EndpointStatus {
        endpoint: original.clone(),
        health: EndpointHealth::RateLimited {
            until_ms: 42_000,
            attempts: 2,
        },
        latency_ms: Some(90),
        remaining_fraction: Some(0.5),
        resets_at_ms: Some(99_000),
        quota_window: Some(crate::QuotaWindowKind::FiveHour),
        in_flight: 0,
    };
    PoolEndpointStore::upsert_status(&db, &status).unwrap();
    assert!(
        PoolEndpointStore::load_endpoint(&db, "endpoint-a")
            .unwrap()
            .is_some()
    );
    assert!(
        PoolEndpointStore::load_endpoint(&db, "missing")
            .unwrap()
            .is_none()
    );

    PoolEndpointStore::save_cooldown(&db, "endpoint-a", 50_000, "rate_limited").unwrap();
    PoolEndpointStore::clear_cooldown(&db, "endpoint-a").unwrap();
    PoolEndpointStore::mark_auth_invalid(&db, "endpoint-a", 60_000).unwrap();
    PoolEndpointStore::clear_auth_invalid(&db, "endpoint-a").unwrap();
}

#[tokio::test]
async fn cli_oauth_config_json_is_preserved() {
    let db = OsDb::open_in_memory().unwrap();
    let endpoint = PoolEndpoint {
        id: "codex:acct".to_string(),
        pool_id: "codex".to_string(),
        endpoint_kind: EndpointKind::CliOAuth {
            backend: CliBackend::Codex,
            isolated_home: PathBuf::from("C:\\Users\\meridian\\codex\\acct"),
            account_id: "acct".to_string(),
        },
        credential_ref: "vault:codex".to_string(),
        models: vec!["gpt-5".to_string()],
        weight: 100,
        max_concurrency: 1,
        enabled: true,
    };
    PoolEndpointStore::upsert_endpoint(&db, &endpoint).unwrap();
    let loaded = PoolEndpointStore::load_endpoint(&db, "codex:acct")
        .unwrap()
        .expect("endpoint must be persisted");
    assert_eq!(loaded.endpoint_kind, endpoint.endpoint_kind);
}

#[tokio::test]
async fn bulk_resolution_requires_an_explicit_inbox_row_even_across_batches() {
    let db = OsDb::open_in_memory().unwrap();
    let wakeup = db.subscribe_attention_wakeup();
    // Database initialization must not emit spurious attention wakeups.
    assert!(
        tokio::time::timeout(Duration::ZERO, wakeup.notified())
            .await
            .is_err()
    );
    db.with_conn(|conn| {
        conn.execute("INSERT INTO workspaces(id,studio_id,root_path,display_name,created_at_ms,last_opened_ms)
            VALUES('batch','video','batch','Batch',1,1)", [])?;
        conn.execute("WITH RECURSIVE seq(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM seq WHERE i<?1)
            INSERT INTO telemetry_media_jobs(job_id,workspace_id,studio_id,pack,operation,pool_id,endpoint_id,
                driver_id,status,created_at_ms)
            SELECT 'job-'||i,'batch','video','pack','render','pool','ep','driver','ambiguous',i FROM seq",
            [ALERT_BATCH + 1])?;
        Ok(())
    }).unwrap();
    let router = crate::ManagedPoolRouter::with_db([], db.clone()).unwrap();
    tokio::time::timeout(Duration::ZERO, wakeup.notified())
        .await
        .expect("reconciled alerts must wake the attention consumer");
    let alerts = router.ambiguous_alerts().unwrap();
    assert_eq!(alerts.len(), ALERT_BATCH + 2);
    let missing = &alerts[0];
    db.with_conn(|c| {
        Ok(c.execute(
            "DELETE FROM attention_queue WHERE id=?1",
            [&missing.alert_id],
        )?)
    })
    .unwrap();
    let ids = alerts
        .iter()
        .map(|a| a.alert_id.clone())
        .collect::<Vec<_>>();
    resolve_ambiguities(&db, &ids, 42).unwrap();
    assert!(router.is_job_fail_closed(&missing.job_id));
    assert!(!router.is_job_fail_closed(&alerts.last().unwrap().job_id));
    let stamps =
        resolution_times(&db, &ids.iter().map(String::as_str).collect::<Vec<_>>()).unwrap();
    assert_eq!(stamps.len(), ALERT_BATCH + 1);
    assert!(stamps.values().all(|stamp| *stamp == Some(42)));

    // Threadless ambiguity alerts must store thread_id = NULL without creating any 'ceo' inbox threads.
    let null_threads: i64 = db
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT count(*) FROM attention_queue WHERE kind = 'ambiguous_alert' AND thread_id IS NULL",
                [],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(null_threads, ALERT_BATCH as i64 + 1);
    let ceo_threads: i64 = db
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT count(*) FROM threads WHERE role_id = 'ceo' OR id LIKE 'os-pool:media-inbox:%'",
                [],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(ceo_threads, 0);
}

#[tokio::test]
async fn cli_driver_and_custom_backend_round_trip() {
    let db = OsDb::open_in_memory().unwrap();
    let mut extra_env = BTreeMap::new();
    extra_env.insert("AGY_MODE".into(), "acp".into());

    let agy_ep = PoolEndpoint {
        id: "cli:agy-host".into(),
        pool_id: "pool_cli_agy".into(),
        endpoint_kind: EndpointKind::CliDriver {
            driver_id: "agy".into(),
            protocol: CliProtocol::Acp,
            command: "agy".into(),
            args: vec!["acp".into(), "--stdio".into()],
            auth_mode: CliAuthMode::HostAuth,
            isolated_home: None,
            account_id: None,
            api_key_env: None,
            base_url: None,
            api_protocol: None,
            extra_env: extra_env.clone(),
            sandbox_args: vec!["--sandbox".into()],
        },
        credential_ref: String::new(),
        models: vec!["gemini-3-pro".into()],
        weight: 100,
        max_concurrency: 2,
        enabled: true,
    };

    let dsh_ep = PoolEndpoint {
        id: "cli:dsh-deepseek".into(),
        pool_id: "pool_cli_dsh".into(),
        endpoint_kind: EndpointKind::CliDriver {
            driver_id: "dsh".into(),
            protocol: CliProtocol::DshHeadlessJson,
            command: "dsh".into(),
            args: vec!["--profile".into(), "headless".into(), "--json".into()],
            auth_mode: CliAuthMode::ApiKeyIsolated,
            isolated_home: Some(PathBuf::from("C:\\Users\\meridian\\dsh\\ds")),
            account_id: Some("ds".into()),
            api_key_env: Some("MERIDIAN_DSH_API_KEY".into()),
            base_url: Some("https://api.deepseek.com/v1".into()),
            api_protocol: Some(LlmProtocol::OpenaiCompletions),
            extra_env: BTreeMap::new(),
            sandbox_args: vec![],
        },
        credential_ref: "vault:dsh-deepseek".into(),
        models: vec!["deepseek-reasoner".into()],
        weight: 90,
        max_concurrency: 4,
        enabled: true,
    };

    let custom_ep = PoolEndpoint {
        id: "cli:claude-acp".into(),
        pool_id: "pool_cli_claude".into(),
        endpoint_kind: EndpointKind::CliDriver {
            driver_id: "claude-acp".into(),
            protocol: CliProtocol::Acp,
            command: "claude-code-acp".into(),
            args: vec!["--stdio".into()],
            auth_mode: CliAuthMode::HostAuth,
            isolated_home: None,
            account_id: None,
            api_key_env: None,
            base_url: None,
            api_protocol: None,
            extra_env: BTreeMap::new(),
            sandbox_args: vec![],
        },
        credential_ref: String::new(),
        models: vec!["claude-sonnet-4".into()],
        weight: 80,
        max_concurrency: 2,
        enabled: true,
    };

    for ep in [&agy_ep, &dsh_ep, &custom_ep] {
        PoolEndpointStore::upsert_endpoint(&db, ep).unwrap();
    }

    let loaded_agy = PoolEndpointStore::load_endpoint(&db, "cli:agy-host")
        .unwrap()
        .expect("agy endpoint persisted");
    assert_eq!(loaded_agy.endpoint_kind, agy_ep.endpoint_kind);
    assert_eq!(loaded_agy.models, vec!["gemini-3-pro"]);

    let loaded_dsh = PoolEndpointStore::load_endpoint(&db, "cli:dsh-deepseek")
        .unwrap()
        .expect("dsh endpoint persisted");
    assert_eq!(loaded_dsh.endpoint_kind, dsh_ep.endpoint_kind);
    assert_eq!(loaded_dsh.models, vec!["deepseek-reasoner"]);

    let loaded_custom = PoolEndpointStore::load_endpoint(&db, "cli:claude-acp")
        .unwrap()
        .expect("custom acp endpoint persisted");
    assert_eq!(loaded_custom.endpoint_kind, custom_ep.endpoint_kind);

    let custom_backend = CliBackend::Custom("claude-acp".into());
    let serialized = serde_json::to_string(&custom_backend).unwrap();
    assert_eq!(serialized, "\"claude-acp\"");
    let round_trip: CliBackend = serde_json::from_str(&serialized).unwrap();
    assert_eq!(round_trip, custom_backend);
    assert_eq!(
        serde_json::from_str::<CliBackend>("\"agy\"").unwrap(),
        CliBackend::Agy
    );
}

#[test]
fn corrupt_config_json_surfaces_storage_error() {
    let db = OsDb::open_in_memory().unwrap();
    let cases = [
        (
            "bad-llm-json",
            "pool-bad-1",
            "llm_api",
            "openai_responses",
            "{corrupt",
        ),
        (
            "bad-llm-models",
            "pool-bad-2",
            "llm_api",
            "openai_responses",
            r#"{"models":"not-an-array"}"#,
        ),
        ("bad-oauth-shape", "pool-bad-3", "cli_oauth", "codex", "[]"),
        (
            "bad-oauth-home-type",
            "pool-bad-4",
            "cli_oauth",
            "codex",
            r#"{"isolated_home":123}"#,
        ),
        (
            "bad-cli-driver",
            "pool-bad-5",
            "cli_driver",
            "agy",
            "{corrupt",
        ),
        (
            "bad-cli-driver-args",
            "pool-bad-6",
            "cli_driver",
            "agy",
            r#"{"args":"not-an-array"}"#,
        ),
        (
            "bad-media-driver-type",
            "pool-bad-7",
            "media_driver",
            "media_driver",
            r#"{"driver_id":42}"#,
        ),
    ];

    for (id, pool_id, kind, protocol, config_json) in cases {
        db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO pool_endpoints \
                 (id, pool_id, kind, protocol, base_url, credential_ref, config_json, weight, max_concurrency, enabled, created_at_ms, updated_at_ms) \
                 VALUES (?1, ?2, ?3, ?4, NULL, 'vault:test', ?5, 100, 1, 1, 1, 1)",
                (id, pool_id, kind, protocol, config_json),
            )?;
            Ok(())
        })
        .unwrap();

        assert!(
            matches!(
                PoolEndpointStore::load_endpoint(&db, id),
                Err(PoolError::Storage(_))
            ),
            "expected PoolError::Storage for load_endpoint({id})"
        );
        assert!(
            matches!(
                PoolEndpointStore::load_pool(&db, pool_id),
                Err(PoolError::Storage(_))
            ),
            "expected PoolError::Storage for load_pool({pool_id})"
        );
    }
}

#[tokio::test]
async fn unknown_llm_protocol_is_preserved_in_sqlite_and_rejected_on_acquire() {
    use crate::{EndpointKindFilter, PoolAcquireRequest, PoolError, RoutingStrategy};
    use tokio_util::sync::CancellationToken;

    let db = OsDb::open_in_memory().unwrap();
    let endpoint = PoolEndpoint {
        id: "ep-unknown-proto".into(),
        pool_id: "pool-unknown".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::Unknown("custom_wire_v2".into()),
            base_url: "https://example.invalid".into(),
        },
        credential_ref: "cred-unknown".into(),
        models: vec!["model-x".into()],
        weight: 100,
        max_concurrency: 2,
        enabled: true,
    };
    PoolEndpointStore::upsert_endpoint(&db, &endpoint).unwrap();
    let reloaded = PoolEndpointStore::load_pool(&db, "pool-unknown").unwrap();
    assert_eq!(reloaded.len(), 1);
    assert_eq!(
        reloaded[0].endpoint_kind,
        EndpointKind::LlmApi {
            protocol: LlmProtocol::Unknown("custom_wire_v2".into()),
            base_url: "https://example.invalid".into(),
        }
    );

    let router = crate::router::ManagedPoolRouter::from_endpoints(reloaded);
    let err = crate::PoolRouter::acquire(
        &router,
        PoolAcquireRequest {
            pool_id: "pool-unknown".into(),
            required_kind: Some(EndpointKindFilter::LlmApi),
            model: None,
            thread_id: None,
            require_vision: false,
            strategy: RoutingStrategy::StickyPriority,
            exclude_endpoint_ids: Default::default(),
        },
        CancellationToken::new(),
    )
    .await;
    assert!(
        matches!(err, Err(PoolError::UnsupportedProtocol(ref p)) if p == "custom_wire_v2"),
        "expected UnsupportedProtocol, got {err:?}"
    );
}

#[test]
fn dispatch_ledger_lease_cas_and_resolved_to_completed_transition() {
    let db = OsDb::open_in_memory().unwrap();
    let intent = crate::DispatchIntent {
        job_id: "job-lease-1".into(),
        request_key: Some("rk-lease-1".into()),
        dispatch_epoch: 1,
        pool_id: "media".into(),
        endpoint_id: "ep-1".into(),
        endpoint_generation: 2,
        driver_id: "fal".into(),
        output_rel_path: Some("out/img.png".into()),
    };
    let opts = crate::DispatchIntentOptions {
        owner_lease_id: Some("lease-owner-a".into()),
        lease_ttl_ms: Some(1_000),
        request_fingerprint: Some("fp-sha256".into()),
    };
    let created =
        dispatch::record_dispatch_intent_with_options(&db, &intent, &opts, 10_000).unwrap();
    assert_eq!(created.status, "submitting");
    assert_eq!(created.owner_lease_id(), Some("lease-owner-a"));
    assert_eq!(created.lease_expires_at_ms(), Some(11_000));
    assert_eq!(created.request_fingerprint(), Some("fp-sha256"));
    assert!(!created.ambiguous_ever());

    // Wrong owner_lease_id cannot accept, fail, poison, or expire an active lease.
    assert!(
        dispatch::record_dispatch_accepted_with_lease(
            &db,
            "job-lease-1",
            1,
            Some("wrong-owner"),
            "remote-1",
            10_200,
        )
        .is_err()
    );
    assert!(
        !dispatch::mark_dispatch_failed_if_submitting_with_lease(
            &db,
            "job-lease-1",
            1,
            Some("wrong-owner"),
            10_200,
        )
        .unwrap()
    );
    assert!(
        !dispatch::mark_dispatch_ambiguous_with_lease(
            &db,
            "job-lease-1",
            1,
            Some("wrong-owner"),
            "unexpected billing",
            10_200,
        )
        .unwrap()
    );
    assert!(
        !dispatch::expire_dispatch_lease(
            &db,
            "job-lease-1",
            1,
            Some("lease-owner-a"),
            "submitting",
            10_999,
        )
        .unwrap()
    );

    // Expired lease CAS succeeds only at >= lease_expires_at_ms and sets ambiguous_ever = true.
    assert!(
        !dispatch::expire_dispatch_lease(
            &db,
            "job-lease-1",
            1,
            Some("wrong-owner"),
            "submitting",
            11_000,
        )
        .unwrap()
    );
    assert!(
        dispatch::expire_dispatch_lease(
            &db,
            "job-lease-1",
            1,
            Some("lease-owner-a"),
            "submitting",
            11_000,
        )
        .unwrap()
    );
    let expired = dispatch::lookup_dispatch_by_job_id(&db, "job-lease-1")
        .unwrap()
        .unwrap();
    assert_eq!(expired.status, "ambiguous");
    assert!(expired.ambiguous_ever());
    assert_eq!(expired.owner_lease_id(), None);

    // Simulate resolved state (as set by 0008 trigger) and verify `'resolved' -> 'completed'` succeeds!
    db.with_conn(|conn| {
        conn.execute(
            "UPDATE job_dispatch_ledger SET status = 'resolved', remote_job_id = 'remote-recovered' WHERE job_id = 'job-lease-1'",
            [],
        )?;
        Ok(())
    })
    .unwrap();
    dispatch::record_dispatch_completed_with_lease(
        &db,
        "job-lease-1",
        1,
        Some("any-resumer"),
        Some("out/recovered.png"),
        12_000,
    )
    .unwrap();
    let completed = dispatch::lookup_dispatch_by_job_id(&db, "job-lease-1")
        .unwrap()
        .unwrap();
    assert_eq!(completed.status, "completed");
    assert!(completed.ambiguous_ever());
    assert_eq!(
        completed.output_rel_path.as_deref(),
        Some("out/recovered.png")
    );
}
