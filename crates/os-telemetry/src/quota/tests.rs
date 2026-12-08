use super::*;
use crate::{CallPurpose, CostSource, LlmCallTelemetry, MediaJobTelemetry};

fn window(pool: &str, kind: &str, remaining: f64, reset: Option<i64>) -> QuotaWindow {
    QuotaWindow {
        pool_id: pool.to_string(),
        endpoint_id: "ep".to_string(),
        window_kind: kind.to_string(),
        remaining_fraction: remaining,
        resets_at_ms: reset,
    }
}

fn llm(id: &str, dedupe: &str, ts: i64, output: u64, reasoning: u64) -> LlmCallTelemetry {
    LlmCallTelemetry {
        id: id.to_string(),
        dedupe_key: dedupe.to_string(),
        workspace_id: "ws".to_string(),
        studio_id: "code".to_string(),
        thread_id: "thr".to_string(),
        parent_thread_id: None,
        deliverable_id: Some("pr".to_string()),
        workflow_phase: None,
        purpose: CallPurpose::Main,
        track_kind: "native".to_string(),
        pool_id: "pool".to_string(),
        endpoint_id: "ep".to_string(),
        model: "m".to_string(),
        input_tokens: 100,
        cache_read_tokens: 10,
        cache_write_tokens: 0,
        output_tokens: output,
        reasoning_tokens: reasoning,
        ttft_ms: Some(100),
        stream_duration_ms: Some(1000),
        stream_tok_per_sec: Some(10.0),
        context: None,
        cost_usd: Some(0.01),
        cost_source: CostSource::ListPrice,
        created_at_ms: ts,
    }
}

fn media(ts: i64, deliverable_id: &str) -> MediaJobTelemetry {
    MediaJobTelemetry {
        job_id: format!("job-{ts}"),
        workspace_id: "ws".to_string(),
        studio_id: "video".to_string(),
        thread_id: None,
        deliverable_id: Some(deliverable_id.to_string()),
        node_id: None,
        pack: "generation".to_string(),
        operation: "generate_video".to_string(),
        pool_id: "media".to_string(),
        endpoint_id: "ep".to_string(),
        driver_id: "ark".to_string(),
        model: Some("seedance".to_string()),
        status: "completed".to_string(),
        duration_ms: Some(10),
        cost_usd: Some(0.5),
        output_rel_path: None,
        created_at_ms: ts,
        finished_at_ms: Some(ts + 1),
    }
}

#[test]
fn dynamic_cycle_freezes_at_old_reset_and_opens_next_cycle() {
    let mut freezer = QuotaCycleFreezer::new();
    let first = freezer.observe(&window("gemini", "weekly", 0.8, Some(1_000_000)), 100);
    assert!(!first.frozen);
    assert!((first.peak_used_fraction - 0.2).abs() < f64::EPSILON);

    let second = freezer.observe(&window("gemini", "weekly", 0.5, Some(1_000_000)), 200);
    assert_eq!(second.id, first.id);
    assert_eq!(second.peak_used_fraction, 0.5);

    let third = freezer.observe(&window("gemini", "weekly", 1.0, Some(2_000_000)), 300);
    assert!(!third.frozen);
    assert_eq!(third.cycle_start_ms, Some(1_000_000));
    assert_eq!(third.resets_at_ms, 2_000_000);
    assert_eq!(third.peak_used_fraction, 0.0);

    let old = freezer.cycle("gemini", "ep", "weekly").unwrap();
    // The map now points at the newest cycle; inspect the frozen membership.
    assert_eq!(old.id, third.id);
    let frozen = freezer.frozen_cycles();
    assert_eq!(frozen.len(), 1);
    assert_eq!(frozen[0].resets_at_ms, 1_000_000);
    assert!(frozen[0].frozen);
    assert_eq!(frozen[0].ended_at_ms, Some(1_000_000));
    assert_eq!(freezer.len(), 2);
}

#[test]
fn surge_segment_detection_uses_burn_ratio_thresholds() {
    let baseline = 100.0;
    let mut surge = QuotaObservationSegment::new(0, 1_000, 0.20).with_costs(5, 10.0, 10.0);
    let kind = classify_observation_segment(&mut surge, baseline);
    assert_eq!(kind, QuotaSegmentKind::Surge);
    assert!(surge.is_surge());
    assert!((surge.implied_weekly_usd.unwrap() - 50.0).abs() < 1e-12);
    assert!((surge.burn_ratio.unwrap() - 2.0).abs() < 1e-12);

    let mut normal = QuotaObservationSegment::new(0, 1_000, 0.20).with_costs(5, 20.0, 20.0);
    assert_eq!(
        classify_observation_segment(&mut normal, baseline),
        QuotaSegmentKind::Normal
    );

    let mut slow = QuotaObservationSegment::new(0, 1_000, 0.20).with_costs(5, 40.0, 40.0);
    assert_eq!(
        classify_observation_segment(&mut slow, baseline),
        QuotaSegmentKind::Slow
    );

    let mut external = QuotaObservationSegment::new(0, 1_000, 0.20);
    external.external_delta = 0.20;
    assert_eq!(
        classify_observation_segment(&mut external, baseline),
        QuotaSegmentKind::External
    );
    assert!(external.is_external());
}

#[test]
fn cycle_drill_is_built_from_observations_and_matches_fixture_shape() {
    let mut cycle = QuotaCycle::new("c1", "p", "e", "weekly", Some(0), 10_000);
    cycle.record_observation(QuotaObservation::new(100, 0.10).with_cumulative_costs(1, 5.0, 5.0));
    cycle.record_observation(QuotaObservation::new(200, 0.30).with_cumulative_costs(3, 10.0, 10.0));
    let drill = CycleDrill::from_cycle(&cycle, 100.0);
    assert_eq!(drill.segments.len(), 1);
    assert!(drill.segments[0].surge);
    assert!(drill.surge_factor >= 1.4);
    assert_eq!(drill.spent_usd, 5.0);
    let fixture = drill.to_fixture("2026-01-01");
    assert_eq!(fixture.column_id, "c1");
    assert!(fixture.surge_factor.starts_with('×'));
    assert_eq!(fixture.segments.len(), 1);
}

#[test]
fn activity_buckets_cover_today_7d_30d_all_and_keep_output_reasoning_separate() {
    let now = 2_000_000_000_000i64;
    let day = 24 * 60 * 60 * 1_000i64;
    let calls = vec![
        llm("c1", "d1", now - 1_000, 100, 40),
        llm("c1dup", "d1", now - 1_000, 100, 40),
        llm("c2", "d2", now - 2 * day, 200, 80),
        llm("c3", "d3", now - 10 * day, 300, 120),
        llm("c4", "d4", now - 40 * day, 400, 160),
    ];
    let job = media(now - 500, "pr");
    let jobs = [job.clone(), job, media(now - 2 * day, "mv")];
    let buckets = activity_buckets(&calls, &jobs, now);
    assert_eq!(buckets.today.call_count, 1);
    assert_eq!(buckets.d7.call_count, 2);
    assert_eq!(buckets.d30.call_count, 3);
    assert_eq!(buckets.all.call_count, 4);
    assert_eq!(buckets.all.output_tokens, 1_000);
    assert_eq!(buckets.all.reasoning_tokens, 400);
    assert_eq!(buckets.all.media_job_count, 2);
    assert!((buckets.all.total_cost_usd - (0.04 + 2.0 * 0.5)).abs() < 1e-12);
    assert_eq!(buckets.today.by_deliverable.len(), 1);
    let pr = &buckets.today.by_deliverable["pr"];
    assert_eq!((pr.call_count, pr.media_job_count), (1, 1));
    assert!((pr.total_cost_usd - 0.51).abs() < 1e-12);
    assert_eq!(buckets.d7.by_deliverable.len(), 2);
    let mv = &buckets.d7.by_deliverable["mv"];
    assert_eq!((mv.call_count, mv.media_job_count), (0, 1));
    assert_eq!(buckets.today.by_model.get("m").unwrap().output_tokens, 100);
    let single = activity_bucket(ActivityRange::Days7, &calls, &jobs, now);
    assert_eq!(single.call_count, 2);
    assert_eq!(ActivityRange::Days7.as_str(), "7d");
}

#[test]
fn late_quota_arrivals_keep_replay_and_external_delta_idempotent() {
    let mut freezer = QuotaCycleFreezer::new();
    let observed = |remaining| window("p", "weekly", remaining, Some(2_000_000));
    freezer.observe_with_external(&observed(0.5), 20, 0.1);
    freezer.observe_with_external(&observed(0.75), 10, 0.1);
    let cycle = freezer.observe_with_external(&observed(0.5), 20, 0.1);
    assert_eq!(
        cycle
            .observations
            .iter()
            .map(|p| p.observed_at_ms)
            .collect::<Vec<_>>(),
        vec![10, 20]
    );
    assert!((cycle.external_used_fraction - 0.2).abs() < 1e-12);
    let mut unsorted = cycle.observations.clone();
    unsorted.reverse();
    assert_eq!(
        segment_observations(&unsorted, 1.0),
        cycle.observation_segments(1.0)
    );
}

#[test]
fn cycle_drill_and_activity_sanitise_nan_and_negative_inputs() {
    let nan_obs = QuotaObservation::new(100, f64::NAN).with_cumulative_costs(1, -5.0, f64::NAN);
    assert!(nan_obs.used_fraction.is_finite() && nan_obs.used_fraction == 0.0);
    assert_eq!(nan_obs.cost_usd, 0.0);
    assert_eq!(nan_obs.calibrated_cost_usd, 0.0);

    let mut cycle = QuotaCycle::new("c_nan", "p", "e", "weekly", Some(0), 10_000);
    cycle.record_observation(nan_obs);
    cycle.record_observation(QuotaObservation::new(200, 0.25).with_cumulative_costs(2, 10.0, 10.0));
    let drill = CycleDrill::from_cycle(&cycle, -10.0);
    assert!(drill.peak_used_fraction.is_finite());
    assert!(drill.spent_usd >= 0.0 && drill.spent_usd.is_finite());
    assert!(drill.burn_ratio.is_none());
    for seg in &drill.segments {
        assert!(seg.height_px >= 8 && seg.height_px <= 64);
        assert!(seg.used_delta >= 0.0 && seg.used_delta.is_finite());
        assert!(seg.cost_usd >= 0.0 && seg.cost_usd.is_finite());
    }

    let mut bad_call = llm("bad", "d_bad", 1_000, 10, 20);
    bad_call.cost_usd = Some(-3.5);
    let mut totals = ActivityTotals::default();
    totals.add_llm(&bad_call);
    assert_eq!(totals.llm_cost_usd, 0.0);
    assert_eq!(totals.total_cost_usd, 0.0);
    assert_eq!(totals.output_tokens, 10);
    assert_eq!(totals.reasoning_tokens, 20);
}

#[test]
fn colon_containing_ids_produce_distinct_cycle_ids_and_duplicate_ts_does_not_inflate_peak() {
    let mut freezer = QuotaCycleFreezer::new();
    let c1 = freezer.observe(
        &QuotaWindow {
            pool_id: "a:b".into(),
            endpoint_id: "c".into(),
            window_kind: "weekly".into(),
            remaining_fraction: 0.8,
            resets_at_ms: Some(1_000_000),
        },
        100,
    );
    let c2 = freezer.observe(
        &QuotaWindow {
            pool_id: "a".into(),
            endpoint_id: "b:c".into(),
            window_kind: "weekly".into(),
            remaining_fraction: 0.4,
            resets_at_ms: Some(1_000_000),
        },
        100,
    );
    assert_ne!(c1.id, c2.id);
    assert_eq!(freezer.len(), 2);

    let mut cycle = QuotaCycle::new("c_dup", "p", "e", "weekly", Some(0), 10_000);
    assert!(cycle.record_observation(QuotaObservation::new(100, 0.2)));
    assert!(!cycle.record_observation(QuotaObservation::new(100, 0.2)));
    assert!((cycle.peak_used_fraction - 0.2).abs() < 1e-12);
}
