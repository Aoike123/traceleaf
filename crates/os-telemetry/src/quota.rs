//! Dynamic subscription-quota cycle freezing, intra-window observation
//! segmentation, CycleDrill data, and Today / 7d / 30d / All activity buckets.
//!
//! The cycle rules follow the agy-lens model: a cycle is identified by
//! `(pool, endpoint, window_kind)` and frozen at its `resets_at_ms` when a new
//! reset boundary is observed.  Observation segments are derived from
//! monotonic quota usage and classified with the exact burn-ratio thresholds
//! used by the CFO cockpit (`>= 1.4` surge, `<= 0.72` slow).

mod activity;
mod segments;

pub use activity::{
    ActivityBucket, ActivityBuckets, ActivityRange, ActivityTotals, activity_bucket,
    activity_buckets,
};
pub use segments::{
    CycleDrill, CycleDrillFixture, CycleDrillSegment, CycleSegmentFixture, QuotaObservationSegment,
    QuotaSegmentKind, SegmentKind, TimeRange, classify, classify_observation_segment,
    classify_segment, freeze_quota_cycle, segment_observations,
};

use crate::{QuotaCycleSnapshot, QuotaWindow};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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

    /// Accept a repeated timestamp when its usage or cumulative call count increases.
    pub fn record_observation(&mut self, observation: QuotaObservation) -> bool {
        self.insert_observation(observation, false)
    }

    fn insert_observation(&mut self, mut observation: QuotaObservation, ordered: bool) -> bool {
        observation.used_fraction = observation.used_fraction.clamp(0.0, 1.0);
        observation.is_saturated |= observation.used_fraction >= 1.0;
        self.peak_used_fraction = self
            .peak_used_fraction
            .max(observation.used_fraction)
            .clamp(0.0, 1.0);
        let at = observation.observed_at_ms;
        let slot = if ordered {
            // Only the freezer owns this vector. Monotonic arrivals append in amortized O(1).
            if self
                .observations
                .last()
                .is_none_or(|p| p.observed_at_ms < at)
            {
                self.observations.push(observation);
                return true;
            }
            self.observations
                .binary_search_by_key(&at, |p| p.observed_at_ms)
        } else {
            // Public cycles can contain unsorted or duplicate timestamps from older snapshots.
            self.observations
                .iter()
                .position(|p| p.observed_at_ms == at)
                .ok_or(self.observations.len())
        };
        match slot {
            Ok(index) => {
                let existing = &mut self.observations[index];
                if observation.used_fraction <= existing.used_fraction + 1e-12
                    && observation.calls <= existing.calls
                {
                    return false;
                }
                *existing = observation;
            }
            Err(index) => self.observations.insert(index, observation),
        }
        if !ordered {
            self.observations.sort_by_key(|p| p.observed_at_ms);
        }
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
        segment_observations(&self.observations, baseline_usd)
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
                next.insert_observation(observation, true);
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
                let changed = current.insert_observation(observation, true);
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
        cycle.insert_observation(observation, true);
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

fn round_n(value: f64, digits: i32) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    let factor = 10f64.powi(digits);
    (value * factor).round() / factor
}

#[cfg(test)]
mod tests;
