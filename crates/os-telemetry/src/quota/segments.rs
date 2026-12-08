//! Classify adjacent observations and derive a drill-down from one quota cycle.

use super::{
    ActivityRange, BURN_SLOW_RATIO, BURN_SURGE_RATIO, LOW_CONFIDENCE_DELTA, MIN_EXTERNAL_DELTA,
    QuotaCycle, QuotaObservation, clamp_unit_fraction, finite_non_negative, round_n,
};
use serde::{Deserialize, Serialize};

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
    let segment = |start: &QuotaObservation, end: &QuotaObservation| {
        if end.observed_at_ms <= start.observed_at_ms {
            return None;
        }
        if !start.used_fraction.is_finite() || !end.used_fraction.is_finite() {
            return None;
        }
        let used_delta = finite_non_negative(end.used_fraction - start.used_fraction);
        if used_delta <= 1e-9 {
            return None;
        }
        let calls = end.calls.saturating_sub(start.calls);
        let cost = finite_non_negative(end.cost_usd - start.cost_usd);
        let calibrated = finite_non_negative(end.calibrated_cost_usd - start.calibrated_cost_usd);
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
        Some(segment)
    };
    if observations.is_sorted_by_key(|p| p.observed_at_ms) {
        observations
            .windows(2)
            .filter_map(|w| segment(&w[0], &w[1]))
            .collect()
    } else {
        let mut ordered: Vec<_> = observations.iter().collect();
        ordered.sort_by_key(|p| p.observed_at_ms);
        ordered
            .windows(2)
            .filter_map(|w| segment(w[0], w[1]))
            .collect()
    }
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
            used_delta: finite_non_negative(used_delta),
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
        self.cost_usd = finite_non_negative(cost_usd);
        self.calibrated_cost_usd = finite_non_negative(calibrated_cost_usd);
        self
    }

    pub fn local_used_delta(&self) -> f64 {
        finite_non_negative(self.used_delta - self.external_delta)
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
    segment.used_delta = finite_non_negative(segment.used_delta);
    segment.external_delta = if segment.external_delta.is_finite() {
        segment.external_delta.clamp(0.0, segment.used_delta)
    } else {
        0.0
    };
    let local = segment.local_used_delta();
    segment.implied_weekly_usd = if local > 1e-8
        && segment.calibrated_cost_usd.is_finite()
        && segment.calibrated_cost_usd > 0.0
    {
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
        (Some(value), baseline) if value > 0.0 && baseline.is_finite() && baseline > 0.0 => {
            Some(round_n(baseline / value, 2))
        }
        _ => None,
    };

    if let Some(ratio) = segment.burn_ratio
        && segment.kind != QuotaSegmentKind::External
    {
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

pub(super) fn cycle_segments(
    cycle: &QuotaCycle,
    baseline_usd: f64,
) -> Vec<QuotaObservationSegment> {
    let end = cycle
        .ended_at_ms
        .unwrap_or(cycle.resets_at_ms)
        .min(cycle.resets_at_ms);
    let start = cycle.cycle_start_ms.unwrap_or(i64::MIN);
    segment_observations(&cycle.observations, baseline_usd)
        .into_iter()
        .filter_map(|mut segment| {
            segment.start_at_ms = segment.start_at_ms.max(start);
            segment.end_at_ms = segment.end_at_ms.min(end);
            (segment.start_at_ms < segment.end_at_ms).then_some(segment)
        })
        .collect()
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
                    Some(value)
                        if value.is_finite() && max_implied.is_finite() && max_implied > 0.0 =>
                    {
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
        let safe_baseline = finite_non_negative(baseline_usd);
        let burn_ratio = if safe_baseline > 0.0 && mean_usd > 0.0 {
            Some(round_n(safe_baseline / mean_usd, 2))
        } else {
            None
        };
        let peak_used = clamp_unit_fraction(cycle.peak_used_fraction);
        let external_used = clamp_unit_fraction(cycle.external_used_fraction);

        Self {
            cycle_id: cycle.id.clone(),
            pool_id: cycle.pool_id.clone(),
            endpoint_id: cycle.endpoint_id.clone(),
            window_kind: cycle.window_kind.clone(),
            cycle_start_ms: cycle.cycle_start_ms,
            resets_at_ms: cycle.resets_at_ms,
            ended_at_ms: cycle.ended_at_ms,
            frozen: cycle.frozen,
            peak_used_fraction: peak_used,
            external_used_fraction: external_used,
            spent_usd,
            usage_fraction: peak_used,
            mean_usd,
            baseline_usd: safe_baseline,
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
