//! Empirical quota-ratio calibration.
//!
//! This is a dependency-free Rust port of agy-lens `calibration.mjs`:
//! - external off-machine quota drops are filtered out before fitting;
//! - a weighted Ridge least-squares solve uses Gaussian elimination with
//!   partial pivoting;
//! - exact analytic leave-one-out CV uses the hat-matrix shortcut
//!   `e_loo = e_i / (1 - h_ii)`;
//! - candidate hypotheses (`model`, `io`, `model_io`) are gated by LOOCV.

mod ridge;
mod weights;

pub use ridge::{RidgeFit, RidgeSample, fit_ridge_wls, invert_matrix, solve_linear_system};
pub use weights::{calibrate_pool_weights, calibrate_pool_weights_with_names};

pub use crate::CalibrationResult;
use crate::{finite_non_negative, round_n};
use os_core::OsError;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const MIN_EXTERNAL_DELTA: f64 = 0.005;
pub const MIN_CALIBRATION_SEGMENTS: usize = 4;
pub const MIN_IO_CALIBRATION_SEGMENTS: usize = 5;
pub const MIN_MODEL_IO_SEGMENTS: usize = 6;
pub const MIN_CALIBRATION_TOTAL_DELTA: f64 = 0.04;
pub const MULTIPLIER_MIN: f64 = 0.2;
pub const CACHE_MULTIPLIER_MIN: f64 = 0.0;
pub const MULTIPLIER_MAX: f64 = 5.0;
pub const MAX_CALIBRATION_MODELS: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CalibrationMode {
    Prior,
    Model,
    Io,
    ModelIo,
}

impl CalibrationMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Prior => "prior",
            Self::Model => "model",
            Self::Io => "io",
            Self::ModelIo => "model_io",
        }
    }
}

impl PartialEq<&str> for CalibrationMode {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

/// Component costs of one model inside one observation segment.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelCostParts {
    pub input: f64,
    pub output: f64,
    pub cache: f64,
    pub total: f64,
}

impl ModelCostParts {
    pub fn new(input: f64, output: f64, cache: f64) -> Self {
        Self {
            input,
            output,
            cache,
            total: input + output + cache,
        }
    }

    /// The reference implementation also accepts a scalar, treating it as input.
    pub fn scalar(total: f64) -> Self {
        Self {
            input: total,
            output: 0.0,
            cache: 0.0,
            total,
        }
    }

    pub fn with_total(input: f64, output: f64, cache: f64, total: f64) -> Self {
        Self {
            input,
            output,
            cache,
            total,
        }
    }

    pub fn normalized(&self) -> Self {
        let input = finite_non_negative(self.input);
        let output = finite_non_negative(self.output);
        let cache = finite_non_negative(self.cache);
        let total = if self.total.is_finite() && self.total > 0.0 {
            self.total
        } else {
            input + output + cache
        };
        Self {
            input,
            output,
            cache,
            total,
        }
    }
}

impl From<f64> for ModelCostParts {
    fn from(value: f64) -> Self {
        Self::scalar(value)
    }
}

/// One clean or external in-cycle delta segment.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CalibrationSegment {
    pub delta: f64,
    pub calls: u64,
    pub cost_usd: f64,
    #[serde(default)]
    pub cost_partial: bool,
    #[serde(default)]
    pub fine: bool,
    #[serde(default)]
    pub cost_by_model: BTreeMap<String, ModelCostParts>,
}

impl CalibrationSegment {
    pub fn new(delta: f64, calls: u64, cost_usd: f64) -> Self {
        Self {
            delta,
            calls,
            cost_usd,
            cost_partial: false,
            fine: false,
            cost_by_model: BTreeMap::new(),
        }
    }

    pub fn with_model_cost(mut self, model: impl Into<String>, parts: ModelCostParts) -> Self {
        self.cost_by_model.insert(model.into(), parts);
        self
    }

    pub fn with_partial_cost(mut self, partial: bool) -> Self {
        self.cost_partial = partial;
        self
    }

    pub fn with_fine(mut self, fine: bool) -> Self {
        self.fine = fine;
        self
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ExternalFilterResult {
    pub clean: Vec<CalibrationSegment>,
    pub external: Vec<CalibrationSegment>,
    pub external_delta: f64,
}

/// Visit priced and external segments once. Callers choose whether to retain
/// references, copy the full model maps, or accumulate only their deltas.
fn visit_segments<'a>(
    segments: &'a [CalibrationSegment],
    mut local: impl FnMut(&'a CalibrationSegment),
    mut external: impl FnMut(&'a CalibrationSegment),
) -> f64 {
    let mut external_delta = 0.0;
    for segment in segments {
        if !segment.delta.is_finite() || segment.delta <= 0.0 {
            continue;
        }
        if segment.delta >= MIN_EXTERNAL_DELTA && segment.calls == 0 {
            external(segment);
            external_delta += segment.delta;
        } else {
            let min_delta = if segment.fine { 0.002 } else { 0.01 };
            if segment.delta >= min_delta && segment.cost_usd > 0.0 && !segment.cost_partial {
                local(segment);
            }
        }
    }
    round_n(external_delta, 8)
}

/// Separates quota drops with no local calls from priced local segments.
pub fn filter_external_segments(segments: &[CalibrationSegment]) -> ExternalFilterResult {
    let mut result = ExternalFilterResult::default();
    result.external_delta = visit_segments(
        segments,
        |s| result.clean.push(s.clone()),
        |s| result.external.push(s.clone()),
    );
    result
}

/// External share of all observed quota movement.
pub fn external_used_fraction(segments: &[CalibrationSegment]) -> f64 {
    let mut local_delta = 0.0;
    let external_delta = visit_segments(segments, |s| local_delta += s.delta, |_| {});
    let total = external_delta + local_delta;
    if total > 1e-12 {
        round_n((external_delta / total).clamp(0.0, 1.0), 8)
    } else {
        0.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ComponentWeights {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
}

impl Default for ComponentWeights {
    fn default() -> Self {
        Self {
            input: 1.0,
            output: 1.0,
            cache_read: 1.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelWeight {
    pub multiplier: f64,
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub samples: u64,
    pub cost_usd: f64,
    pub display_name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PoolCalibration {
    pub calibrated: bool,
    pub mode: CalibrationMode,
    pub segments: usize,
    pub external_dropped: usize,
    pub external_delta: f64,
    /// External quota movement divided by all observed quota movement.
    pub external_used_fraction: f64,
    pub outliers_dropped: usize,
    pub total_delta: f64,
    pub improvement_pct: f64,
    pub loo_improvement_pct: f64,
    pub components: ComponentWeights,
    pub models: BTreeMap<String, ModelWeight>,
}

impl Default for PoolCalibration {
    fn default() -> Self {
        Self {
            calibrated: false,
            mode: CalibrationMode::Prior,
            segments: 0,
            external_dropped: 0,
            external_delta: 0.0,
            external_used_fraction: 0.0,
            outliers_dropped: 0,
            total_delta: 0.0,
            improvement_pct: 0.0,
            loo_improvement_pct: 0.0,
            components: ComponentWeights::default(),
            models: BTreeMap::new(),
        }
    }
}

impl PoolCalibration {
    /// Converts the detailed calibration into the public CFO result contract,
    /// returning an error if serialization fails.
    pub fn try_to_calibration_result(&self) -> Result<CalibrationResult, OsError> {
        let weights_json = serde_json::to_value(self)
            .map_err(|err| OsError::InvalidArgument(format!("invalid calibration data: {err}")))?;
        Ok(CalibrationResult {
            hypothesis: format!("ridge_wls:{}", self.mode.as_str()),
            loocv_improvement: self.loo_improvement_pct,
            weights_json,
        })
    }

    /// Converts the detailed calibration into the public CFO result contract.
    pub fn to_calibration_result(&self) -> CalibrationResult {
        let weights_json = serde_json::to_value(self).unwrap_or(serde_json::Value::Null);
        CalibrationResult {
            hypothesis: format!("ridge_wls:{}", self.mode.as_str()),
            loocv_improvement: self.loo_improvement_pct,
            weights_json,
        }
    }
}

fn improvement_pct(sse: f64, sse0: f64) -> f64 {
    if sse0 > 1e-12 && sse.is_finite() {
        round_n((1.0 - (sse.max(0.0) / sse0).sqrt()) * 100.0, 1)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests;
