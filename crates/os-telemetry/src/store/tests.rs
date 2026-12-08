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

#[test]
fn unknown_cost_calls_set_cost_known_false_and_increment_unknown_count() {
    let store = SqliteTelemetryStore::open_in_memory().unwrap();

    // Record one known-cost call and one unknown-cost call (cost_usd: None, CostSource::Unknown).
    store
        .record_llm_call_sync(&call(TestCall {
            id: "c_known",
            dedupe: "resp_known",
            workspace: "ws_1",
            studio: "code",
            deliverable: Some("deliv_1"),
            output: 100,
            reasoning: 0,
            cost: 0.25,
            created_at_ms: 1_000,
        }))
        .unwrap();

    let mut unknown = call(TestCall {
        id: "c_unknown",
        dedupe: "resp_unknown",
        workspace: "ws_1",
        studio: "code",
        deliverable: Some("deliv_1"),
        output: 200,
        reasoning: 50,
        cost: 0.0,
        created_at_ms: 1_100,
    });
    unknown.cost_usd = None;
    unknown.cost_source = CostSource::Unknown;
    store.record_llm_call_sync(&unknown).unwrap();

    // Also test a studio/workspace with ONLY unknown cost (must NOT collapse to $0.00 known spend).
    let mut only_unknown = call(TestCall {
        id: "c_only_unknown",
        dedupe: "resp_only_unknown",
        workspace: "ws_2",
        studio: "video",
        deliverable: None,
        output: 50,
        reasoning: 0,
        cost: 0.0,
        created_at_ms: 1_200,
    });
    only_unknown.cost_usd = None;
    only_unknown.cost_source = CostSource::Unknown;
    store.record_llm_call_sync(&only_unknown).unwrap();

    let summary = store.cost_attribution_all().unwrap();
    assert!(!summary.cost_known);
    assert_eq!(summary.unknown_cost_calls, 2);
    assert!(!summary.company.cost_known);
    assert_eq!(summary.company.unknown_cost_calls, 2);
    assert!((summary.company.total_cost_usd - 0.25).abs() < 1e-12);

    let video = summary.by_studio.iter().find(|b| b.id == "video").unwrap();
    assert!(!video.cost_known);
    assert_eq!(video.unknown_cost_calls, 1);
    assert_eq!(video.total_cost_usd, 0.0);
}

#[test]
fn media_job_backfills_ambiguous_inbox_placeholder_without_clearing_ambiguous_status() {
    let store = SqliteTelemetryStore::open_in_memory().unwrap();

    // Simulate an inbox ambiguous placeholder created before real media telemetry arrived.
    store
        .db
        .with_conn(|conn| {
            conn.execute(
                "INSERT INTO workspaces (id, studio_id, root_path, display_name, created_at_ms, last_opened_ms)
                 VALUES ('inbox', 'video', 'pool://media-inbox', 'Inbox', 100, 100)",
                [],
            )?;
            conn.execute(
                "INSERT INTO telemetry_media_jobs
                 (job_id, workspace_id, studio_id, thread_id, deliverable_id, pack, operation, pool_id, endpoint_id, driver_id, model, status, created_at_ms)
                 VALUES ('mjob_ambig_1', 'inbox', 'video', NULL, NULL, 'unknown', 'unknown', 'media', 'ep-1', 'unknown', NULL, 'ambiguous', 100)",
                [],
            )?;
            conn.execute(
                "INSERT INTO attention_queue
                 (id, studio_id, workspace_id, thread_id, kind, priority, summary, payload_json, status, created_at_ms)
                 VALUES ('att-ambig-1', 'video', 'inbox', NULL, 'ambiguous_alert', 3, 'Ambiguous', json_object('job_id', 'mjob_ambig_1'), 'pending', 100)",
                [],
            )?;
            Ok(())
        })
        .unwrap();

    // Real media telemetry arrives later with workspace, thread, deliverable, driver, model, and completed status.
    let real = MediaJobTelemetry {
        job_id: "mjob_ambig_1".into(),
        workspace_id: "ws_real_video".into(),
        studio_id: "video".into(),
        thread_id: Some("thr_director_1".into()),
        deliverable_id: Some("shot_01".into()),
        node_id: Some("node_1".into()),
        pack: "generation".into(),
        operation: "vw_generate_video".into(),
        pool_id: "media".into(),
        endpoint_id: "ep-1".into(),
        driver_id: "fal".into(),
        model: Some("kling-v2".into()),
        status: "completed".into(),
        duration_ms: Some(1_250),
        cost_usd: Some(0.45),
        output_rel_path: Some("renders/shot_01.mp4".into()),
        created_at_ms: 100,
        finished_at_ms: Some(1_350),
    };
    store.record_media_job_sync(&real).unwrap();

    let persisted = store.db.media_job("mjob_ambig_1").unwrap().unwrap();
    assert_eq!(persisted.status, "ambiguous");
    assert_eq!(persisted.workspace_id, "ws_real_video");
    assert_eq!(persisted.thread_id.as_deref(), Some("thr_director_1"));
    assert_eq!(persisted.deliverable_id.as_deref(), Some("shot_01"));
    assert_eq!(persisted.driver_id, "fal");
    assert_eq!(persisted.model.as_deref(), Some("kling-v2"));
    assert_eq!(persisted.pack, "generation");
    assert_eq!(persisted.operation, "vw_generate_video");

    let alert = store.db.attention_item("att-ambig-1").unwrap().unwrap();
    assert_eq!(alert.workspace_id, "ws_real_video");
    assert_eq!(alert.thread_id.as_deref(), Some("thr_director_1"));
    assert_eq!(alert.status, "pending");

    // Resolving the attention item transitions telemetry_media_jobs from 'ambiguous' to 'resolved'.
    assert!(store.db.resolve_attention("att-ambig-1", 2_000).unwrap());
    assert_eq!(
        store.db.media_job("mjob_ambig_1").unwrap().unwrap().status,
        "resolved"
    );
}

#[test]
fn llm_call_dedupe_returns_outcome_and_surfaces_primary_key_id_collision() {
    let store = SqliteTelemetryStore::open_in_memory().unwrap();
    let first = call(TestCall {
        id: "pk_1",
        dedupe: "dedupe_a",
        workspace: "ws",
        studio: "code",
        deliverable: None,
        output: 100,
        reasoning: 10,
        cost: 0.01,
        created_at_ms: 1_000,
    });
    assert!(store.record_llm_call_sync_outcome(&first).unwrap());

    // Same dedupe_key with a different id deduplicates cleanly and returns false.
    let mut same_dedupe = first.clone();
    same_dedupe.id = "pk_2".into();
    assert!(!store.record_llm_call_sync_outcome(&same_dedupe).unwrap());

    // Same primary-key id with a DIFFERENT dedupe_key must surface a storage error, never silently ignore!
    let mut id_collision = first;
    id_collision.dedupe_key = "dedupe_b".into();
    let err = store
        .record_llm_call_sync_outcome(&id_collision)
        .expect_err("PRIMARY KEY(id) collision with distinct dedupe_key must fail");
    assert!(matches!(err, OsError::Storage(_)));
}

#[test]
fn late_quota_observation_routes_to_prior_cycle_without_inflating_newest_cycle() {
    let store = SqliteTelemetryStore::open_in_memory().unwrap();
    let pool = "codex";
    let ep = "ep-1";
    let kind = "five_hour";

    // Cycle 1: [0, 10_000_000), peak used = 0.2.
    let w1 = QuotaWindow {
        pool_id: pool.into(),
        endpoint_id: ep.into(),
        window_kind: kind.into(),
        remaining_fraction: 0.8,
        resets_at_ms: Some(10_000_000),
    };
    store.record_quota_observation_sync(&w1, 8_000_000).unwrap();

    // Cycle 2 (newest): [10_000_000, 28_000_000), peak used = 0.1.
    let w2 = QuotaWindow {
        pool_id: pool.into(),
        endpoint_id: ep.into(),
        window_kind: kind.into(),
        remaining_fraction: 0.9,
        resets_at_ms: Some(28_000_000),
    };
    store
        .record_quota_observation_sync(&w2, 12_000_000)
        .unwrap();

    // Late observation from Cycle 1 (`observed_at_ms = 9_000_000`) with 100% usage (`remaining = 0.0`)
    // even if reported with the newer reset header, MUST land in Cycle 1 and NEVER inflate Cycle 2.
    let late_obs = QuotaWindow {
        pool_id: pool.into(),
        endpoint_id: ep.into(),
        window_kind: kind.into(),
        remaining_fraction: 0.0,
        resets_at_ms: Some(28_000_000),
    };
    store
        .record_quota_observation_sync(&late_obs, 9_000_000)
        .unwrap();

    // Observation strictly before Cycle 1 start with no matching prior reset must not inflate Cycle 2 either.
    let too_old = QuotaWindow {
        pool_id: pool.into(),
        endpoint_id: ep.into(),
        window_kind: kind.into(),
        remaining_fraction: 0.0,
        resets_at_ms: Some(28_000_000),
    };
    store
        .record_quota_observation_sync(&too_old, -50_000_000)
        .unwrap();

    let rows: Vec<(i64, f64, i64)> = store
        .db
        .with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT resets_at_ms, peak_used_fraction, frozen
                 FROM quota_cycles
                 WHERE pool_id = ?1 AND endpoint_id = ?2 AND window_kind = ?3
                 ORDER BY resets_at_ms ASC",
            )?;
            let mapped = stmt.query_map(params![pool, ep, kind], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?;
            Ok(mapped.collect::<Result<Vec<_>, _>>()?)
        })
        .unwrap();

    assert_eq!(rows.len(), 2);
    // Cycle 1 absorbed the late 1.0 usage observation.
    assert_eq!(rows[0].0, 10_000_000);
    assert!((rows[0].1 - 1.0).abs() < 1e-12);
    assert_eq!(rows[0].2, 1);
    // Cycle 2 remained untouched at 0.1.
    assert_eq!(rows[1].0, 28_000_000);
    assert!((rows[1].1 - 0.1).abs() < 1e-12);
    assert_eq!(rows[1].2, 0);
}

#[test]
fn reset_shift_replay_keeps_non_overlapping_bounds_and_avoids_peak_inflation() {
    let store = SqliteTelemetryStore::open_in_memory().unwrap();
    let pool = "codex";
    let ep = "ep-shift";
    let kind = "weekly";

    // Cycle 1: resets at 1_000_000, peak used = 0.2.
    store
        .record_quota_observation_sync(
            &QuotaWindow {
                pool_id: pool.into(),
                endpoint_id: ep.into(),
                window_kind: kind.into(),
                remaining_fraction: 0.8,
                resets_at_ms: Some(1_000_000),
            },
            100,
        )
        .unwrap();

    // Reset boundary shifts to 2_000_000 at t = 300 with used = 0.6.
    let shifted = QuotaWindow {
        pool_id: pool.into(),
        endpoint_id: ep.into(),
        window_kind: kind.into(),
        remaining_fraction: 0.4,
        resets_at_ms: Some(2_000_000),
    };
    store.record_quota_observation_sync(&shifted, 300).unwrap();

    // Replay the shifted observation (even with higher usage at the same timestamp).
    store.record_quota_observation_sync(&shifted, 300).unwrap();
    store
        .record_quota_observation_sync(
            &QuotaWindow {
                remaining_fraction: 0.05,
                ..shifted
            },
            300,
        )
        .unwrap();

    #[derive(Debug)]
    struct CycleRow {
        cycle_start_ms: Option<i64>,
        resets_at_ms: i64,
        ended_at_ms: Option<i64>,
        peak_used_fraction: f64,
        frozen: i64,
    }

    let cycles: Vec<CycleRow> = store
        .db
        .with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT cycle_start_ms, resets_at_ms, ended_at_ms, peak_used_fraction, frozen
                 FROM quota_cycles
                 WHERE pool_id = ?1 AND endpoint_id = ?2 AND window_kind = ?3
                 ORDER BY resets_at_ms ASC",
            )?;
            let mapped = stmt.query_map(params![pool, ep, kind], |r| {
                Ok(CycleRow {
                    cycle_start_ms: r.get(0)?,
                    resets_at_ms: r.get(1)?,
                    ended_at_ms: r.get(2)?,
                    peak_used_fraction: r.get(3)?,
                    frozen: r.get(4)?,
                })
            })?;
            Ok(mapped.collect::<Result<Vec<_>, _>>()?)
        })
        .unwrap();

    assert_eq!(cycles.len(), 2);
    assert_eq!(cycles[0].resets_at_ms, 1_000_000);
    assert_eq!(cycles[0].ended_at_ms, Some(1_000_000));
    assert!((cycles[0].peak_used_fraction - 0.2).abs() < 1e-12);
    assert_eq!(cycles[0].frozen, 1);

    // Non-overlapping window boundary: cycle 2 starts at or after prior resets_at_ms.
    assert!(cycles[1].cycle_start_ms.unwrap() >= cycles[0].resets_at_ms);
    assert_eq!(cycles[1].resets_at_ms, 2_000_000);
    assert!((cycles[1].peak_used_fraction - 0.6).abs() < 1e-12);
    assert_eq!(cycles[1].frozen, 0);

    let obs_count: i64 = store
        .db
        .with_conn(|conn| {
            Ok(conn.query_row("SELECT COUNT(*) FROM quota_observations", [], |r| r.get(0))?)
        })
        .unwrap();
    assert_eq!(obs_count, 2);
}

#[test]
fn colon_delimited_pool_and_endpoint_ids_remain_distinct_rows() {
    let store = SqliteTelemetryStore::open_in_memory().unwrap();
    let w1 = QuotaWindow {
        pool_id: "a:b".into(),
        endpoint_id: "c".into(),
        window_kind: "weekly".into(),
        remaining_fraction: 0.75,
        resets_at_ms: Some(5_000_000),
    };
    let w2 = QuotaWindow {
        pool_id: "a".into(),
        endpoint_id: "b:c".into(),
        window_kind: "weekly".into(),
        remaining_fraction: 0.25,
        resets_at_ms: Some(5_000_000),
    };
    store.record_quota_observation_sync(&w1, 1_000).unwrap();
    store.record_quota_observation_sync(&w2, 1_000).unwrap();

    let rows: Vec<(String, String, String, f64)> = store
        .db
        .with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, pool_id, endpoint_id, peak_used_fraction
                 FROM quota_cycles ORDER BY pool_id, endpoint_id",
            )?;
            let mapped =
                stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
            Ok(mapped.collect::<Result<Vec<_>, _>>()?)
        })
        .unwrap();

    assert_eq!(rows.len(), 2);
    assert_ne!(rows[0].0, rows[1].0);
    assert_eq!(rows[0].1, "a");
    assert_eq!(rows[0].2, "b:c");
    assert!((rows[0].3 - 0.75).abs() < 1e-12);
    assert_eq!(rows[1].1, "a:b");
    assert_eq!(rows[1].2, "c");
    assert!((rows[1].3 - 0.25).abs() < 1e-12);
}
