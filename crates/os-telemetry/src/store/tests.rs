use super::*;
use os_db::rusqlite::params;
struct TestCall<'a> {
    id: &'a str,
    dedupe: &'a str,
    workspace: &'a str,
    studio: &'a str,
    deliverable: Option<&'a str>,
    output: u64,
    reasoning: u64,
    cost: f64,
    created_at_ms: i64,
}

fn call(spec: TestCall<'_>) -> LlmCallTelemetry {
    LlmCallTelemetry {
        id: spec.id.to_string(),
        dedupe_key: spec.dedupe.to_string(),
        workspace_id: spec.workspace.to_string(),
        studio_id: spec.studio.to_string(),
        thread_id: format!("thread-{}", spec.workspace),
        parent_thread_id: None,
        deliverable_id: spec.deliverable.map(str::to_string),
        workflow_phase: None,
        purpose: CallPurpose::Main,
        track_kind: "native".to_string(),
        pool_id: "pool".to_string(),
        endpoint_id: "endpoint".to_string(),
        model: "m".to_string(),
        input_tokens: 1_000,
        cache_read_tokens: 200,
        cache_write_tokens: 100,
        output_tokens: spec.output,
        reasoning_tokens: spec.reasoning,
        ttft_ms: Some(100),
        stream_duration_ms: Some(1_000),
        stream_tok_per_sec: Some(50.0),
        context: None,
        cost_usd: Some(spec.cost),
        cost_source: CostSource::ListPrice,
        created_at_ms: spec.created_at_ms,
    }
}

fn count_calls(store: &SqliteTelemetryStore) -> i64 {
    store
        .db
        .with_conn(|conn| {
            let count = conn.query_row(
                "SELECT COUNT(*) FROM telemetry_llm_calls",
                params![],
                |row| row.get::<_, i64>(0),
            )?;
            Ok(count)
        })
        .unwrap()
}

#[test]
fn dedupe_key_is_idempotent_and_output_reasoning_stay_separate() {
    let store = SqliteTelemetryStore::open_in_memory().unwrap();
    let first = call(TestCall {
        id: "c1",
        dedupe: "resp_1",
        workspace: "ws",
        studio: "code",
        deliverable: Some("pr_1"),
        output: 300,
        reasoning: 450,
        cost: 0.05,
        created_at_ms: 1_000,
    });
    store.record_llm_call_sync(&first).unwrap();
    let duplicate = call(TestCall {
        id: "c1-dup",
        dedupe: "resp_1",
        workspace: "ws",
        studio: "code",
        deliverable: Some("pr_1"),
        output: 9_999,
        reasoning: 9_999,
        cost: 9.99,
        created_at_ms: 1_000,
    });
    store.record_llm_call_sync(&duplicate).unwrap();
    assert_eq!(count_calls(&store), 1);

    let (output, reasoning, cost): (i64, i64, f64) = store
        .db
        .with_conn(|conn| {
            let row = conn.query_row(
                "SELECT output_tokens, reasoning_tokens, cost_usd
                     FROM telemetry_llm_calls WHERE dedupe_key = 'resp_1'",
                params![],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, f64>(2)?,
                    ))
                },
            )?;
            Ok(row)
        })
        .unwrap();
    assert_eq!(output, 300);
    assert_eq!(reasoning, 450);
    assert!((cost - 0.05).abs() < 1e-12);
}

fn running_media_job() -> MediaJobTelemetry {
    MediaJobTelemetry {
        job_id: "job_1".to_string(),
        workspace_id: "ws".to_string(),
        studio_id: "video".to_string(),
        thread_id: None,
        deliverable_id: Some("mv".to_string()),
        node_id: None,
        pack: "generation".to_string(),
        operation: "generate_video".to_string(),
        pool_id: "media".to_string(),
        endpoint_id: "ep".to_string(),
        driver_id: "ark".to_string(),
        model: None,
        status: "running".to_string(),
        duration_ms: None,
        cost_usd: None,
        output_rel_path: None,
        created_at_ms: 1_000,
        finished_at_ms: None,
    }
}

#[test]
fn media_job_upserts_completion_and_preserves_ambiguous_status() {
    let store = SqliteTelemetryStore::open_in_memory().unwrap();
    let running = running_media_job();
    store.record_media_job_sync(&running).unwrap();

    let completed = MediaJobTelemetry {
        status: "completed".to_string(),
        output_rel_path: Some("output/video.mp4".to_string()),
        duration_ms: Some(10),
        finished_at_ms: Some(1_010),
        cost_usd: Some(0.35),
        model: Some("seedance".to_string()),
        ..running.clone()
    };
    store.record_media_job_sync(&completed).unwrap();
    store
        .record_media_job_sync(&MediaJobTelemetry {
            status: completed.status.clone(),
            ..running
        })
        .unwrap();

    store
        .db
        .with_conn(|conn| {
            conn.query_row(
                "SELECT status, output_rel_path, duration_ms, finished_at_ms, cost_usd, model
                 FROM telemetry_media_jobs WHERE job_id = ?1",
                [&completed.job_id],
                |row| {
                    assert_eq!(row.get::<_, String>(0)?, "completed");
                    assert_eq!(row.get::<_, String>(1)?, "output/video.mp4");
                    assert_eq!(row.get::<_, i64>(2)?, 10);
                    assert_eq!(row.get::<_, i64>(3)?, 1_010);
                    assert_eq!(row.get::<_, f64>(4)?, 0.35);
                    assert_eq!(row.get::<_, String>(5)?, "seedance");
                    Ok(())
                },
            )?;
            Ok(())
        })
        .unwrap();

    let ambiguous = MediaJobTelemetry {
        job_id: "job_2".to_string(),
        status: "ambiguous".to_string(),
        ..running_media_job()
    };
    store.record_media_job_sync(&ambiguous).unwrap();
    store
        .record_media_job_sync(&MediaJobTelemetry {
            job_id: ambiguous.job_id.clone(),
            ..completed
        })
        .unwrap();
    let status: String = store
        .db
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT status FROM telemetry_media_jobs WHERE job_id = ?1",
                [&ambiguous.job_id],
                |row| row.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(status, "ambiguous");
}

#[test]
fn media_and_quota_writes_are_idempotent() {
    let store = SqliteTelemetryStore::open_in_memory().unwrap();
    let job = running_media_job();
    store.record_media_job_sync(&job).unwrap();
    store.record_media_job_sync(&job).unwrap();

    let window = QuotaWindow {
        pool_id: "gemini".to_string(),
        endpoint_id: "ep".to_string(),
        window_kind: "weekly".to_string(),
        remaining_fraction: 0.8,
        resets_at_ms: Some(1_000_000),
    };
    store.record_quota_observation_sync(&window, 100).unwrap();
    store.record_quota_observation_sync(&window, 100).unwrap();
    store.record_quota_observation_sync(&window, 200).unwrap();

    let (media_count, cycle_count, obs_count): (i64, i64, i64) = store
        .db
        .with_conn(|conn| {
            let media_count = conn.query_row(
                "SELECT COUNT(*) FROM telemetry_media_jobs",
                params![],
                |row| row.get::<_, i64>(0),
            )?;
            let cycle_count =
                conn.query_row("SELECT COUNT(*) FROM quota_cycles", params![], |row| {
                    row.get::<_, i64>(0)
                })?;
            let obs_count = conn.query_row(
                "SELECT COUNT(*) FROM quota_observations",
                params![],
                |row| row.get::<_, i64>(0),
            )?;
            Ok((media_count, cycle_count, obs_count))
        })
        .unwrap();
    assert_eq!(media_count, 1);
    assert_eq!(cycle_count, 1);
    assert_eq!(obs_count, 2);
}

#[test]
fn four_level_attribution_sums_company_studio_workspace_and_deliverable() {
    let store = SqliteTelemetryStore::open_in_memory().unwrap();
    store
        .record_llm_call_sync(&call(TestCall {
            id: "c1",
            dedupe: "resp_1",
            workspace: "ws_vid",
            studio: "video",
            deliverable: Some("deliv_mv"),
            output: 300,
            reasoning: 450,
            cost: 0.05,
            created_at_ms: 1_000,
        }))
        .unwrap();
    // Duplicate dedupe_key is ignored by the ledger.
    store
        .record_llm_call_sync(&call(TestCall {
            id: "c1dup",
            dedupe: "resp_1",
            workspace: "ws_vid",
            studio: "video",
            deliverable: Some("deliv_mv"),
            output: 999,
            reasoning: 999,
            cost: 9.99,
            created_at_ms: 1_000,
        }))
        .unwrap();
    store
        .record_llm_call_sync(&call(TestCall {
            id: "c2",
            dedupe: "resp_2",
            workspace: "ws_code",
            studio: "code",
            deliverable: Some("pr_42"),
            output: 700,
            reasoning: 900,
            cost: 0.12,
            created_at_ms: 1_500,
        }))
        .unwrap();
    let job = MediaJobTelemetry {
        job_id: "m1".to_string(),
        workspace_id: "ws_vid".to_string(),
        studio_id: "video".to_string(),
        thread_id: Some("thread-ws_vid".to_string()),
        deliverable_id: Some("deliv_mv".to_string()),
        node_id: None,
        pack: "generation".to_string(),
        operation: "generate_video".to_string(),
        pool_id: "media".to_string(),
        endpoint_id: "ep".to_string(),
        driver_id: "ark".to_string(),
        model: Some("seedance".to_string()),
        status: "completed".to_string(),
        duration_ms: Some(4_200),
        cost_usd: Some(0.35),
        output_rel_path: None,
        created_at_ms: 1_600,
        finished_at_ms: Some(1_700),
    };
    store.record_media_job_sync(&job).unwrap();

    let summary = store.cost_attribution_all().unwrap();
    assert_eq!(summary.company.call_count, 2);
    assert_eq!(summary.company.output_tokens, 1_000);
    assert_eq!(summary.company.reasoning_tokens, 1_350);
    assert_eq!(summary.company.media_job_count, 1);
    assert!((summary.company.llm_cost_usd - 0.17).abs() < 1e-12);
    assert!((summary.company.media_cost_usd - 0.35).abs() < 1e-12);
    assert!((summary.company.total_cost_usd - 0.52).abs() < 1e-12);
    assert_eq!(summary.by_studio.len(), 2);
    assert_eq!(summary.by_workspace.len(), 2);
    assert_eq!(summary.by_deliverable.len(), 2);

    let studio_sum: f64 = summary.by_studio.iter().map(|b| b.total_cost_usd).sum();
    let workspace_sum: f64 = summary.by_workspace.iter().map(|b| b.total_cost_usd).sum();
    let deliverable_sum: f64 = summary
        .by_deliverable
        .iter()
        .map(|b| b.total_cost_usd)
        .sum();
    assert!((studio_sum - summary.company.total_cost_usd).abs() < 1e-12);
    assert!((workspace_sum - summary.company.total_cost_usd).abs() < 1e-12);
    assert!((deliverable_sum - summary.company.total_cost_usd).abs() < 1e-12);
    assert_eq!(summary.median_ttft_ms, Some(100));

    let video = summary
        .by_studio
        .iter()
        .find(|bucket| bucket.id == "video")
        .unwrap();
    assert!((video.total_cost_usd - 0.40).abs() < 1e-12);
    assert_eq!(video.output_tokens, 300);
    assert_eq!(video.reasoning_tokens, 450);
}

#[test]
fn ledger_rejects_empty_dedupe_key_negative_costs_and_nan_quota() {
    let store = SqliteTelemetryStore::open_in_memory().unwrap();

    let empty_dedupe = call(TestCall {
        id: "c_empty",
        dedupe: "   ",
        workspace: "ws",
        studio: "code",
        deliverable: None,
        output: 10,
        reasoning: 5,
        cost: 0.01,
        created_at_ms: 1_000,
    });
    assert!(matches!(
        store.record_llm_call_sync(&empty_dedupe),
        Err(OsError::InvalidArgument(_))
    ));

    let neg_cost = call(TestCall {
        id: "c_neg",
        dedupe: "resp_neg",
        workspace: "ws",
        studio: "code",
        deliverable: None,
        output: 10,
        reasoning: 5,
        cost: -0.01,
        created_at_ms: 1_000,
    });
    assert!(matches!(
        store.record_llm_call_sync(&neg_cost),
        Err(OsError::InvalidArgument(_))
    ));

    let nan_window = QuotaWindow {
        pool_id: "gemini".to_string(),
        endpoint_id: "ep".to_string(),
        window_kind: "weekly".to_string(),
        remaining_fraction: f64::NAN,
        resets_at_ms: Some(1_000_000),
    };
    assert!(matches!(
        store.record_quota_observation_sync(&nan_window, 100),
        Err(OsError::InvalidArgument(_))
    ));
    assert_eq!(count_calls(&store), 0);
}
