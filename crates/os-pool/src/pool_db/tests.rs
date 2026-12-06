use super::*;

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

#[test]
fn bulk_resolution_requires_an_explicit_inbox_row_even_across_batches() {
    let db = OsDb::open_in_memory().unwrap();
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
    let alerts = router.ambiguous_alerts();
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
}
