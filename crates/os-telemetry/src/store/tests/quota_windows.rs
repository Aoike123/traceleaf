use super::*;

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
                ..shifted.clone()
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
    assert!((cycles[0].peak_used_fraction - 0.6).abs() < 1e-12);
    assert_eq!(cycles[0].frozen, 1);

    // Non-overlapping window boundary: cycle 2 starts at or after prior resets_at_ms.
    assert!(cycles[1].cycle_start_ms.unwrap() >= cycles[0].resets_at_ms);
    assert_eq!(cycles[1].resets_at_ms, 2_000_000);
    assert!((cycles[1].peak_used_fraction - 0.0).abs() < 1e-12);
    assert_eq!(cycles[1].frozen, 0);

    let obs_count: i64 = store
        .db
        .with_conn(|conn| {
            Ok(conn.query_row("SELECT COUNT(*) FROM quota_observations", [], |r| r.get(0))?)
        })
        .unwrap();
    assert_eq!(obs_count, 2);
    store
        .record_quota_observation_sync(&shifted, 1_000_000)
        .unwrap();
    let (count, reset): (i64, i64) = store
        .db
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*), MIN(c.resets_at_ms) FROM quota_observations o
            JOIN quota_cycles c ON c.id=o.cycle_id WHERE o.observed_at_ms=1000000",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?)
        })
        .unwrap();
    assert_eq!((count, reset), (1, 2_000_000));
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
