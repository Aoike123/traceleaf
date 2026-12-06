//! Dynamic subscription-quota cycle freezing, intra-window observation
//! segmentation, CycleDrill data, and Today / 7d / 30d / All activity buckets.
//!
//! The cycle rules follow the agy-lens model: a cycle is identified by
//! `(pool, endpoint, window_kind)` and frozen at its `resets_at_ms` when a new
//! reset boundary is observed.  Observation segments are derived from
//! monotonic quota usage and classified with the exact burn-ratio thresholds
//! used by the CFO cockpit (`>= 1.4` surge, `<= 0.72` slow).

use crate::{LlmCallTelemetry, MediaJobTelemetry, QuotaCycleSnapshot, QuotaWindow};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

pub const WEEK_MS: i64 = 7 * 24 * 60 * 60 * 1_000;
pub const FIVE_HOUR_MS: i64 = 5 * 60 * 60 * 1_000;
pub const RESET_MATCH_TOLERANCE_MS: i64 = 120_000;
pub const MIN_EXTERNAL_DELTA: f64 = 0.005;
pub const LOW_CONFIDENCE_DELTA: f64 = 0.03;
pub const BURN_SURGE_RATIO: f64 = 1.4;
pub const BURN_SLOW_RATIO: f64 = 0.72;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QuotaObservation {
    pub observed_at_ms: i64,
    pub used_fraction: f64,
    #[serde(default)]
    pub is_saturated: bool,
    /// Cumulative calls in the cycle up to this observation.
    #[serde(default)]
    pub calls: u64,
    /// Cumulative local list cost in the cycle up to this observation.
    #[serde(default)]
    pub cost_usd: f64,
    /// Cumulative calibrated cost in the cycle up to this observation.
    #[serde(default)]
    pub calibrated_cost_usd: f64,
}

impl QuotaObservation {
    pub fn new(observed_at_ms: i64, used_fraction: f64) -> Self {
        Self {
            observed_at_ms,
            used_fraction: used_fraction.clamp(0.0, 1.0),
            is_saturated: used_fraction >= 1.0,
            calls: 0,
            cost_usd: 0.0,
            calibrated_cost_usd: 0.0,
        }
    }

    pub fn from_remaining(
        observed_at_ms: i64,
        remaining_fraction: f64,
        is_saturated: bool,
    ) -> Self {
        Self {
            observed_at_ms,
            used_fraction: (1.0 - remaining_fraction).clamp(0.0, 1.0),
            is_saturated: is_saturated || remaining_fraction <= 0.0,
            calls: 0,
            cost_usd: 0.0,
            calibrated_cost_usd: 0.0,
        }
    }

    pub fn with_cumulative_costs(
        mut self,
        calls: u64,
        cost_usd: f64,
        calibrated_cost_usd: f64,
    ) -> Self {
        self.calls = calls;
        self.cost_usd = cost_usd;
        self.calibrated_cost_usd = calibrated_cost_usd;
        self
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QuotaCycle {
    pub id: String,
    pub pool_id: String,
    pub endpoint_id: String,
    pub window_kind: String,
    pub cycle_start_ms: Option<i64>,
    pub resets_at_ms: i64,
    pub ended_at_ms: Option<i64>,
    pub peak_used_fraction: f64,
    pub external_used_fraction: f64,
    pub implied_value_usd: Option<f64>,
    pub frozen: bool,
    pub observations: Vec<QuotaObservation>,
}

impl QuotaCycle {
    pub fn new(
        id: impl Into<String>,
        pool_id: impl Into<String>,
        endpoint_id: impl Into<String>,
        window_kind: impl Into<String>,
        cycle_start_ms: Option<i64>,
        resets_at_ms: i64,
    ) -> Self {
        Self {
            id: id.into(),
            pool_id: pool_id.into(),
            endpoint_id: endpoint_id.into(),
            window_kind: window_kind.into(),
            cycle_start_ms,
            resets_at_ms,
            ended_at_ms: None,
            peak_used_fraction: 0.0,
            external_used_fraction: 0.0,
            implied_value_usd: None,
            frozen: false,
            observations: Vec::new(),
        }
    }

    /// Records an in-window observation.  Re-observing the same timestamp is
    /// idempotent unless it reports a strictly higher used fraction.
    pub fn record_observation(&mut self, observation: QuotaObservation) -> bool {
        let mut observation = observation;
        observation.used_fraction = observation.used_fraction.clamp(0.0, 1.0);
        observation.is_saturated |= observation.used_fraction >= 1.0;
        self.peak_used_fraction = self
            .peak_used_fraction
            .max(observation.used_fraction)
            .clamp(0.0, 1.0);
        if let Some(existing) = self
            .observations
            .iter_mut()
            .find(|item| item.observed_at_ms == observation.observed_at_ms)
        {
            if observation.used_fraction <= existing.used_fraction + 1e-12
                && observation.calls <= existing.calls
            {
                return false;
            }
            *existing = observation;
            self.observations.sort_by_key(|item| item.observed_at_ms);
            return true;
        }
        self.observations.push(observation);
        self.observations.sort_by_key(|item| item.observed_at_ms);
        true
    }

    /// Freezes the cycle at `at_ms`, clipped to the reset boundary.  Idempotent.
    pub fn freeze(&mut self, at_ms: i64) -> bool {
        if self.frozen {
            return false;
        }
        let boundary = self
            .resets_at_ms
            .min(at_ms.max(self.cycle_start_ms.unwrap_or(at_ms)));
        self.ended_at_ms = Some(boundary);
        self.frozen = true;
        true
    }

    pub fn add_external_fraction(&mut self, delta: f64) {
        if delta.is_finite() && delta > 0.0 {
            self.external_used_fraction = (self.external_used_fraction + delta).clamp(0.0, 1.0);
        }
    }

    pub fn snapshot(&self) -> QuotaCycleSnapshot {
        QuotaCycleSnapshot {
            id: self.id.clone(),
            pool_id: self.pool_id.clone(),
            endpoint_id: self.endpoint_id.clone(),
            window_kind: self.window_kind.clone(),
            cycle_start_ms: self.cycle_start_ms,
            resets_at_ms: self.resets_at_ms,
            ended_at_ms: self.ended_at_ms,
            peak_used_fraction: round_n(self.peak_used_fraction, 8),
            external_used_fraction: round_n(self.external_used_fraction, 8),
            implied_value_usd: self.implied_value_usd,
            frozen: self.frozen,
        }
    }

    pub fn from_snapshot(snapshot: &QuotaCycleSnapshot) -> Self {
        Self {
            id: snapshot.id.clone(),
            pool_id: snapshot.pool_id.clone(),
            endpoint_id: snapshot.endpoint_id.clone(),
            window_kind: snapshot.window_kind.clone(),
            cycle_start_ms: snapshot.cycle_start_ms,
            resets_at_ms: snapshot.resets_at_ms,
            ended_at_ms: snapshot.ended_at_ms,
            peak_used_fraction: snapshot.peak_used_fraction.clamp(0.0, 1.0),
            external_used_fraction: snapshot.external_used_fraction.clamp(0.0, 1.0),
            implied_value_usd: snapshot.implied_value_usd,
            frozen: snapshot.frozen,
            observations: Vec::new(),
        }
    }

    /// Builds delta segments from cumulative observations and classifies them.
    pub fn observation_segments(&self, baseline_usd: f64) -> Vec<QuotaObservationSegment> {
        let mut points = self.observations.clone();
        points.sort_by_key(|point| point.observed_at_ms);
        let mut segments = Vec::new();
        for pair in points.windows(2) {
            let start = &pair[0];
            let end = &pair[1];
            if end.observed_at_ms <= start.observed_at_ms {
                continue;
            }
            let used_delta = (end.used_fraction - start.used_fraction).max(0.0);
            if used_delta <= 1e-9 {
                continue;
            }
            let calls = end.calls.saturating_sub(start.calls);
            let cost = (end.cost_usd - start.cost_usd).max(0.0);
            let calibrated = (end.calibrated_cost_usd - start.calibrated_cost_usd).max(0.0);
            let external_delta = if calls == 0 && used_delta >= MIN_EXTERNAL_DELTA {
                used_delta
            } else {
                0.0
            };
            let mut segment =
                QuotaObservationSegment::new(start.observed_at_ms, end.observed_at_ms, used_delta)
                    .with_costs(calls, cost, calibrated);
            segment.external_delta = external_delta;
            classify_observation_segment(&mut segment, baseline_usd);
            segments.push(segment);
        }
        segments
    }
}

/// Frozen-cycle supervisor.  It owns the active cycle for every
/// `(pool, endpoint, window_kind)` key and rolls/freeze it on reset changes.
#[derive(Clone, Debug, Default)]
pub struct QuotaCycleFreezer {
    cycles: BTreeMap<(String, String, String), Vec<QuotaCycle>>,
}

impl QuotaCycleFreezer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn observe(&mut self, window: &QuotaWindow, observed_at_ms: i64) -> QuotaCycle {
        self.observe_with_external(window, observed_at_ms, 0.0)
    }

    /// Records one observation and, when the reset boundary moves, freezes the
    /// previous cycle at its old `resets_at_ms` before opening the next one.
    pub fn observe_with_external(
        &mut self,
        window: &QuotaWindow,
        observed_at_ms: i64,
        external_delta: f64,
    ) -> QuotaCycle {
        let key = (
            window.pool_id.clone(),
            window.endpoint_id.clone(),
            window.window_kind.clone(),
        );
        let requested_reset = window.resets_at_ms;

        if let Some(list) = self.cycles.get_mut(&key) {
            let transition = if let Some(current) = list.last() {
                let reset_changed = requested_reset.map_or(false, |reset| {
                    reset
                        > current
                            .resets_at_ms
                            .saturating_add(RESET_MATCH_TOLERANCE_MS)
                });
                let reset_passed = requested_reset
                    .map(|_| observed_at_ms >= current.resets_at_ms)
                    .unwrap_or(false);
                if reset_changed || (reset_passed && !current.frozen) {
                    let old_reset = current.resets_at_ms;
                    let next_reset = requested_reset
                        .filter(|reset| *reset > old_reset)
                        .unwrap_or_else(|| {
                            observed_at_ms.saturating_add(window_length_ms(&window.window_kind))
                        });
                    Some((old_reset, next_reset))
                } else {
                    None
                }
            } else {
                None
            };

            if let Some((old_reset, next_reset)) = transition {
                if let Some(previous) = list.last_mut() {
                    previous.freeze(old_reset);
                }
                let id = cycle_id(
                    &window.pool_id,
                    &window.endpoint_id,
                    &window.window_kind,
                    next_reset,
                );
                let mut next = QuotaCycle::new(
                    id,
                    window.pool_id.clone(),
                    window.endpoint_id.clone(),
                    window.window_kind.clone(),
                    Some(old_reset),
                    next_reset,
                );
                let observation = QuotaObservation::from_remaining(
                    observed_at_ms,
                    window.remaining_fraction,
                    window.remaining_fraction <= 0.0,
                );
                next.record_observation(observation);
                next.add_external_fraction(external_delta);
                list.push(next.clone());
                return next;
            }

            if let Some(current) = list.last_mut() {
                let observation = QuotaObservation::from_remaining(
                    observed_at_ms,
                    window.remaining_fraction,
                    window.remaining_fraction <= 0.0,
                );
                let changed = current.record_observation(observation);
                if changed {
                    current.add_external_fraction(external_delta);
                }
                return current.clone();
            }
        }

        let reset = requested_reset.unwrap_or_else(|| {
            observed_at_ms.saturating_add(window_length_ms(&window.window_kind))
        });
        let cycle_start = default_cycle_start(&window.window_kind, reset);
        let id = cycle_id(
            &window.pool_id,
            &window.endpoint_id,
            &window.window_kind,
            reset,
        );
        let mut cycle = QuotaCycle::new(
            id,
            window.pool_id.clone(),
            window.endpoint_id.clone(),
            window.window_kind.clone(),
            cycle_start,
            reset,
        );
        let observation = QuotaObservation::from_remaining(
            observed_at_ms,
            window.remaining_fraction,
            window.remaining_fraction <= 0.0,
        );
        cycle.record_observation(observation);
        cycle.add_external_fraction(external_delta);
        self.cycles.entry(key).or_default().push(cycle.clone());
        cycle
    }

    pub fn cycle(
        &self,
        pool_id: &str,
        endpoint_id: &str,
        window_kind: &str,
    ) -> Option<&QuotaCycle> {
        self.cycles
            .get(&(
                pool_id.to_string(),
                endpoint_id.to_string(),
                window_kind.to_string(),
            ))
            .and_then(|list| list.last())
    }

    /// Alias for the currently active cycle of one endpoint/window key.
    pub fn current(
        &self,
        pool_id: &str,
        endpoint_id: &str,
        window_kind: &str,
    ) -> Option<&QuotaCycle> {
        self.cycle(pool_id, endpoint_id, window_kind)
    }

    pub fn all_cycles(&self) -> Vec<QuotaCycle> {
        let mut out: Vec<QuotaCycle> = self
            .cycles
            .values()
            .flat_map(|list| list.iter().cloned())
            .collect();
        out.sort_by(|a, b| b.resets_at_ms.cmp(&a.resets_at_ms));
        out
    }

    pub fn active_cycles(&self) -> Vec<QuotaCycle> {
        let mut out: Vec<QuotaCycle> = self
            .cycles
            .values()
            .flat_map(|list| list.iter())
            .filter(|cycle| !cycle.frozen)
            .cloned()
            .collect();
        out.sort_by(|a, b| b.resets_at_ms.cmp(&a.resets_at_ms));
        out
    }

    pub fn frozen_cycles(&self) -> Vec<QuotaCycle> {
        let mut out: Vec<QuotaCycle> = self
            .cycles
            .values()
            .flat_map(|list| list.iter())
            .filter(|cycle| cycle.frozen)
            .cloned()
            .collect();
        out.sort_by(|a, b| b.resets_at_ms.cmp(&a.resets_at_ms));
        out
    }

    pub fn len(&self) -> usize {
        self.cycles.values().map(|list| list.len()).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.cycles.is_empty()
    }
}

fn cycle_id(pool: &str, endpoint: &str, kind: &str, reset: i64) -> String {
    format!("cycle:{pool}:{endpoint}:{kind}:{reset}")
}

fn default_cycle_start(window_kind: &str, resets_at_ms: i64) -> Option<i64> {
    match window_kind {
        "weekly" => Some(resets_at_ms.saturating_sub(WEEK_MS)),
        "five_hour" | "5h" => Some(resets_at_ms.saturating_sub(FIVE_HOUR_MS)),
        _ => None,
    }
}

fn window_length_ms(window_kind: &str) -> i64 {
    match window_kind {
        "five_hour" | "5h" => FIVE_HOUR_MS,
        _ => WEEK_MS,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaSegmentKind {
    Normal,
    Surge,
    Slow,
    External,
    Unvalued,
    Idle,
}

impl QuotaSegmentKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Surge => "surge",
            Self::Slow => "slow",
            Self::External => "external",
            Self::Unvalued => "unvalued",
            Self::Idle => "idle",
        }
    }
}

impl PartialEq<&str> for QuotaSegmentKind {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

/// Short alias used by UI adapters.
pub type SegmentKind = QuotaSegmentKind;

/// Short alias used by activity panels.
pub type TimeRange = ActivityRange;

/// Free-function form of [`QuotaCycle::freeze`].
pub fn freeze_quota_cycle(cycle: &mut QuotaCycle, at_ms: i64) -> bool {
    cycle.freeze(at_ms)
}

/// Builds and classifies delta segments from a standalone observation list.
pub fn segment_observations(
    observations: &[QuotaObservation],
    baseline_usd: f64,
) -> Vec<QuotaObservationSegment> {
    let mut cycle = QuotaCycle::new("observations", "pool", "endpoint", "window", None, i64::MAX);
    cycle.observations = observations.to_vec();
    cycle.observation_segments(baseline_usd)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QuotaObservationSegment {
    pub start_at_ms: i64,
    pub end_at_ms: i64,
    pub used_delta: f64,
    pub external_delta: f64,
    pub calls: u64,
    pub cost_usd: f64,
    pub calibrated_cost_usd: f64,
    pub implied_weekly_usd: Option<f64>,
    pub usd_per_pct: Option<f64>,
    pub burn_ratio: Option<f64>,
    pub kind: QuotaSegmentKind,
    pub low_confidence: bool,
    pub cost_partial: bool,
    pub is_gap: bool,
}

impl QuotaObservationSegment {
    pub fn new(start_at_ms: i64, end_at_ms: i64, used_delta: f64) -> Self {
        Self {
            start_at_ms,
            end_at_ms,
            used_delta: used_delta.max(0.0),
            external_delta: 0.0,
            calls: 0,
            cost_usd: 0.0,
            calibrated_cost_usd: 0.0,
            implied_weekly_usd: None,
            usd_per_pct: None,
            burn_ratio: None,
            kind: QuotaSegmentKind::Idle,
            low_confidence: false,
            cost_partial: false,
            is_gap: false,
        }
    }

    pub fn with_costs(mut self, calls: u64, cost_usd: f64, calibrated_cost_usd: f64) -> Self {
        self.calls = calls;
        self.cost_usd = cost_usd.max(0.0);
        self.calibrated_cost_usd = calibrated_cost_usd.max(0.0);
        self
    }

    pub fn local_used_delta(&self) -> f64 {
        (self.used_delta - self.external_delta).max(0.0)
    }

    pub fn is_surge(&self) -> bool {
        self.kind == QuotaSegmentKind::Surge
    }

    pub fn is_external(&self) -> bool {
        self.kind == QuotaSegmentKind::External
    }
}

/// Classifies a segment with the exact agy-lens burn-ratio rule.
pub fn classify_observation_segment(
    segment: &mut QuotaObservationSegment,
    baseline_usd: f64,
) -> QuotaSegmentKind {
    segment.used_delta = segment.used_delta.max(0.0);
    segment.external_delta = segment.external_delta.clamp(0.0, segment.used_delta);
    let local = segment.local_used_delta();
    segment.implied_weekly_usd = if local > 1e-8 && segment.calibrated_cost_usd > 0.0 {
        Some(round_n(segment.calibrated_cost_usd / local, 2))
    } else {
        None
    };
    segment.usd_per_pct = segment
        .implied_weekly_usd
        .map(|value| round_n(value / 100.0, 2));
    segment.low_confidence = local > 1e-8 && (local < LOW_CONFIDENCE_DELTA || segment.cost_partial);

    let initial = match segment.implied_weekly_usd {
        Some(_) => QuotaSegmentKind::Normal,
        None if segment.calls > 0 || local > 1e-8 => QuotaSegmentKind::Unvalued,
        None if segment.external_delta > 0.0 => QuotaSegmentKind::External,
        None => QuotaSegmentKind::Idle,
    };
    segment.kind = initial;
    segment.burn_ratio = match (segment.implied_weekly_usd, baseline_usd) {
        (Some(value), baseline) if value > 0.0 && baseline > 0.0 => {
            Some(round_n(baseline / value, 2))
        }
        _ => None,
    };

    if let Some(ratio) = segment.burn_ratio {
        if segment.kind != QuotaSegmentKind::External {
            segment.kind = if segment.low_confidence {
                QuotaSegmentKind::Normal
            } else if ratio >= BURN_SURGE_RATIO {
                QuotaSegmentKind::Surge
            } else if ratio <= BURN_SLOW_RATIO {
                QuotaSegmentKind::Slow
            } else {
                QuotaSegmentKind::Normal
            };
        }
    }
    segment.kind
}

/// Short alias for [`classify_observation_segment`].
pub fn classify_segment(
    segment: &mut QuotaObservationSegment,
    baseline_usd: f64,
) -> QuotaSegmentKind {
    classify_observation_segment(segment, baseline_usd)
}

/// Compact alias used by some call sites.
pub fn classify(segment: &mut QuotaObservationSegment, baseline_usd: f64) -> QuotaSegmentKind {
    classify_observation_segment(segment, baseline_usd)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CycleDrillSegment {
    pub id: String,
    pub start_at_ms: i64,
    pub end_at_ms: i64,
    pub height_px: u32,
    pub surge: bool,
    pub kind: QuotaSegmentKind,
    pub burn_ratio: Option<f64>,
    pub used_delta: f64,
    pub cost_usd: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CycleDrill {
    pub cycle_id: String,
    pub pool_id: String,
    pub endpoint_id: String,
    pub window_kind: String,
    pub cycle_start_ms: Option<i64>,
    pub resets_at_ms: i64,
    pub ended_at_ms: Option<i64>,
    pub frozen: bool,
    pub peak_used_fraction: f64,
    pub external_used_fraction: f64,
    pub spent_usd: f64,
    pub usage_fraction: f64,
    pub mean_usd: f64,
    pub baseline_usd: f64,
    pub surge_factor: f64,
    pub burn_ratio: Option<f64>,
    pub segments: Vec<CycleDrillSegment>,
}

impl CycleDrill {
    pub fn from_cycle(cycle: &QuotaCycle, baseline_usd: f64) -> Self {
        let segments = cycle.observation_segments(baseline_usd);
        let max_implied = segments
            .iter()
            .filter_map(|segment| segment.implied_weekly_usd)
            .fold(0.0f64, f64::max);
        let drill_segments: Vec<CycleDrillSegment> = segments
            .iter()
            .enumerate()
            .map(|(idx, segment)| {
                let height = match segment.implied_weekly_usd {
                    Some(value) if max_implied > 0.0 => {
                        ((value / max_implied) * 64.0).round().clamp(8.0, 64.0) as u32
                    }
                    _ => 8,
                };
                CycleDrillSegment {
                    id: format!("s{}", idx + 1),
                    start_at_ms: segment.start_at_ms,
                    end_at_ms: segment.end_at_ms,
                    height_px: height,
                    surge: segment.kind == QuotaSegmentKind::Surge,
                    kind: segment.kind,
                    burn_ratio: segment.burn_ratio,
                    used_delta: segment.used_delta,
                    cost_usd: segment.cost_usd,
                }
            })
            .collect();

        let local_values: Vec<f64> = segments
            .iter()
            .filter(|segment| segment.kind != QuotaSegmentKind::External)
            .filter_map(|segment| segment.implied_weekly_usd)
            .collect();
        let mean_usd = if local_values.is_empty() {
            0.0
        } else {
            round_n(
                local_values.iter().sum::<f64>() / local_values.len() as f64,
                2,
            )
        };
        let max_ratio = segments
            .iter()
            .filter(|segment| segment.kind != QuotaSegmentKind::External)
            .filter_map(|segment| segment.burn_ratio)
            .fold(0.0f64, f64::max);
        let surge_factor = if max_ratio >= 1.0 { max_ratio } else { 1.0 };
        let spent_usd = round_n(segments.iter().map(|segment| segment.cost_usd).sum(), 4);
        let burn_ratio = if baseline_usd > 0.0 && mean_usd > 0.0 {
            Some(round_n(baseline_usd / mean_usd, 2))
        } else {
            None
        };

        Self {
            cycle_id: cycle.id.clone(),
            pool_id: cycle.pool_id.clone(),
            endpoint_id: cycle.endpoint_id.clone(),
            window_kind: cycle.window_kind.clone(),
            cycle_start_ms: cycle.cycle_start_ms,
            resets_at_ms: cycle.resets_at_ms,
            ended_at_ms: cycle.ended_at_ms,
            frozen: cycle.frozen,
            peak_used_fraction: cycle.peak_used_fraction,
            external_used_fraction: cycle.external_used_fraction,
            spent_usd,
            usage_fraction: cycle.peak_used_fraction,
            mean_usd,
            baseline_usd,
            surge_factor,
            burn_ratio,
            segments: drill_segments,
        }
    }

    pub fn usage_pct(&self) -> f64 {
        round_n(self.usage_fraction * 100.0, 1)
    }

    pub fn surge_factor_label(&self) -> String {
        format!("×{:.1}", self.surge_factor)
    }

    /// Front-end fixture shape from the CFO cockpit (`CycleDrillFixture`).
    pub fn to_fixture(&self, date_label: impl Into<String>) -> CycleDrillFixture {
        CycleDrillFixture {
            column_id: self.cycle_id.clone(),
            date_label: date_label.into(),
            window: self.window_kind.clone(),
            mean_usd: self.mean_usd,
            baseline_usd: self.baseline_usd,
            surge_factor: format!("×{:.1}", self.surge_factor),
            spent_usd: self.spent_usd,
            usage_pct: round_n(self.usage_fraction * 100.0, 1),
            segments: self
                .segments
                .iter()
                .map(|segment| CycleSegmentFixture {
                    id: segment.id.clone(),
                    height_px: segment.height_px,
                    surge: segment.surge,
                })
                .collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CycleSegmentFixture {
    pub id: String,
    pub height_px: u32,
    pub surge: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CycleDrillFixture {
    pub column_id: String,
    pub date_label: String,
    pub window: String,
    pub mean_usd: f64,
    pub baseline_usd: f64,
    pub surge_factor: String,
    pub spent_usd: f64,
    pub usage_pct: f64,
    pub segments: Vec<CycleSegmentFixture>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ActivityRange {
    #[serde(rename = "today")]
    Today,
    #[serde(rename = "7d")]
    Days7,
    #[serde(rename = "30d")]
    Days30,
    #[serde(rename = "all")]
    All,
}

impl Default for ActivityRange {
    fn default() -> Self {
        Self::All
    }
}

impl ActivityRange {
    pub const ALL: [Self; 4] = [Self::Today, Self::Days7, Self::Days30, Self::All];
    pub const D7: Self = Self::Days7;
    pub const D30: Self = Self::Days30;
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Today => "today",
            Self::Days7 => "7d",
            Self::Days30 => "30d",
            Self::All => "all",
        }
    }

    pub fn cutoff_ms(self, now_ms: i64) -> i64 {
        const DAY_MS: i64 = 24 * 60 * 60 * 1_000;
        match self {
            Self::Today => now_ms.saturating_sub(DAY_MS),
            Self::Days7 => now_ms.saturating_sub(7 * DAY_MS),
            Self::Days30 => now_ms.saturating_sub(30 * DAY_MS),
            Self::All => i64::MIN,
        }
    }
}

impl PartialEq<&str> for ActivityRange {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ActivityTotals {
    pub llm_cost_usd: f64,
    pub media_cost_usd: f64,
    pub total_cost_usd: f64,
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub call_count: u64,
    pub media_job_count: u64,
}

impl ActivityTotals {
    pub fn add_llm(&mut self, call: &LlmCallTelemetry) {
        let cost = call.cost_usd.unwrap_or(0.0);
        self.llm_cost_usd += cost;
        self.total_cost_usd += cost;
        self.input_tokens = self.input_tokens.saturating_add(call.input_tokens);
        self.cache_read_tokens = self
            .cache_read_tokens
            .saturating_add(call.cache_read_tokens);
        self.cache_write_tokens = self
            .cache_write_tokens
            .saturating_add(call.cache_write_tokens);
        self.output_tokens = self.output_tokens.saturating_add(call.output_tokens);
        self.reasoning_tokens = self.reasoning_tokens.saturating_add(call.reasoning_tokens);
        self.call_count = self.call_count.saturating_add(1);
    }

    pub fn add_media(&mut self, job: &MediaJobTelemetry) {
        let cost = job.cost_usd.unwrap_or(0.0);
        self.media_cost_usd += cost;
        self.total_cost_usd += cost;
        self.media_job_count = self.media_job_count.saturating_add(1);
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActivityBucket {
    pub range: ActivityRange,
    pub cutoff_ms: i64,
    pub end_ms: i64,
    pub llm_cost_usd: f64,
    pub media_cost_usd: f64,
    pub total_cost_usd: f64,
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub call_count: u64,
    pub media_job_count: u64,
    pub by_studio: BTreeMap<String, ActivityTotals>,
    pub by_model: BTreeMap<String, ActivityTotals>,
    pub by_deliverable: BTreeMap<String, ActivityTotals>,
}

impl ActivityBucket {
    pub fn new(range: ActivityRange, now_ms: i64) -> Self {
        Self {
            range,
            cutoff_ms: range.cutoff_ms(now_ms),
            end_ms: now_ms,
            llm_cost_usd: 0.0,
            media_cost_usd: 0.0,
            total_cost_usd: 0.0,
            input_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            output_tokens: 0,
            reasoning_tokens: 0,
            call_count: 0,
            media_job_count: 0,
            by_studio: BTreeMap::new(),
            by_model: BTreeMap::new(),
            by_deliverable: BTreeMap::new(),
        }
    }
    pub fn add_llm(&mut self, call: &LlmCallTelemetry) {
        let cost = call.cost_usd.unwrap_or(0.0);
        self.llm_cost_usd += cost;
        self.total_cost_usd += cost;
        self.input_tokens = self.input_tokens.saturating_add(call.input_tokens);
        self.cache_read_tokens = self
            .cache_read_tokens
            .saturating_add(call.cache_read_tokens);
        self.cache_write_tokens = self
            .cache_write_tokens
            .saturating_add(call.cache_write_tokens);
        self.output_tokens = self.output_tokens.saturating_add(call.output_tokens);
        self.reasoning_tokens = self.reasoning_tokens.saturating_add(call.reasoning_tokens);
        self.call_count = self.call_count.saturating_add(1);

        self.by_studio
            .entry(call.studio_id.clone())
            .or_default()
            .add_llm(call);
        self.by_model
            .entry(call.model.clone())
            .or_default()
            .add_llm(call);
        let deliverable = call
            .deliverable_id
            .clone()
            .unwrap_or_else(|| "(unbound)".to_string());
        self.by_deliverable
            .entry(deliverable)
            .or_default()
            .add_llm(call);
    }

    pub fn add_media(&mut self, job: &MediaJobTelemetry) {
        let cost = job.cost_usd.unwrap_or(0.0);
        self.media_cost_usd += cost;
        self.total_cost_usd += cost;
        self.media_job_count = self.media_job_count.saturating_add(1);

        self.by_studio
            .entry(job.studio_id.clone())
            .or_default()
            .add_media(job);
        if let Some(model) = &job.model {
            self.by_model
                .entry(model.clone())
                .or_default()
                .add_media(job);
        }
        let deliverable = job
            .deliverable_id
            .clone()
            .unwrap_or_else(|| "(unbound)".to_string());
        self.by_deliverable
            .entry(deliverable)
            .or_default()
            .add_media(job);
    }
}

impl Default for ActivityBucket {
    fn default() -> Self {
        Self::new(ActivityRange::All, 0)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActivityBuckets {
    pub today: ActivityBucket,
    pub d7: ActivityBucket,
    pub d30: ActivityBucket,
    pub all: ActivityBucket,
}

impl Default for ActivityBuckets {
    fn default() -> Self {
        Self {
            today: ActivityBucket::new(ActivityRange::Today, 0),
            d7: ActivityBucket::new(ActivityRange::Days7, 0),
            d30: ActivityBucket::new(ActivityRange::Days30, 0),
            all: ActivityBucket::new(ActivityRange::All, 0),
        }
    }
}

impl ActivityBuckets {
    pub fn as_array(&self) -> [&ActivityBucket; 4] {
        [&self.today, &self.d7, &self.d30, &self.all]
    }

    pub fn iter(&self) -> std::array::IntoIter<&ActivityBucket, 4> {
        self.as_array().into_iter()
    }

    pub fn into_vec(self) -> Vec<ActivityBucket> {
        vec![self.today, self.d7, self.d30, self.all]
    }
}

/// Aggregates LLM and media telemetry into the four CFO activity windows.
/// Duplicate `dedupe_key` values are counted exactly once per window.
pub fn activity_buckets(
    llm_calls: &[LlmCallTelemetry],
    media_jobs: &[MediaJobTelemetry],
    now_ms: i64,
) -> ActivityBuckets {
    let build = |range: ActivityRange| {
        let mut bucket = ActivityBucket::new(range, now_ms);
        let mut seen_dedupe: HashSet<&str> = HashSet::new();
        for call in llm_calls {
            if call.created_at_ms < bucket.cutoff_ms {
                continue;
            }
            if !seen_dedupe.insert(call.dedupe_key.as_str()) {
                continue;
            }
            bucket.add_llm(call);
        }
        let mut seen_jobs: HashSet<&str> = HashSet::new();
        for job in media_jobs {
            if job.created_at_ms < bucket.cutoff_ms {
                continue;
            }
            if !seen_jobs.insert(job.job_id.as_str()) {
                continue;
            }
            bucket.add_media(job);
        }
        bucket
    };

    // Construct in chronological order so the derive/Default path is never used
    // for a range that carries a stale cutoff.
    let today = build(ActivityRange::Today);
    let d7 = build(ActivityRange::Days7);
    let d30 = build(ActivityRange::Days30);
    let all = build(ActivityRange::All);
    ActivityBuckets {
        today,
        d7,
        d30,
        all,
    }
}

pub fn activity_bucket(
    range: ActivityRange,
    llm_calls: &[LlmCallTelemetry],
    media_jobs: &[MediaJobTelemetry],
    now_ms: i64,
) -> ActivityBucket {
    let buckets = activity_buckets(llm_calls, media_jobs, now_ms);
    match range {
        ActivityRange::Today => buckets.today,
        ActivityRange::Days7 => buckets.d7,
        ActivityRange::Days30 => buckets.d30,
        ActivityRange::All => buckets.all,
    }
}

fn round_n(value: f64, digits: i32) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    let factor = 10f64.powi(digits);
    (value * factor).round() / factor
}

#[cfg(test)]
mod tests {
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
        cycle.record_observation(
            QuotaObservation::new(100, 0.10).with_cumulative_costs(1, 5.0, 5.0),
        );
        cycle.record_observation(
            QuotaObservation::new(200, 0.30).with_cumulative_costs(3, 10.0, 10.0),
        );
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
}
