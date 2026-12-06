//! Empirical quota-ratio calibration.
//!
//! This is a dependency-free Rust port of agy-lens `calibration.mjs`:
//! - external off-machine quota drops are filtered out before fitting;
//! - a weighted Ridge least-squares solve uses Gaussian elimination with
//!   partial pivoting;
//! - exact analytic leave-one-out CV uses the hat-matrix shortcut
//!   `e_loo = e_i / (1 - h_ii)`;
//! - candidate hypotheses (`model`, `io`, `model_io`) are gated by LOOCV.

pub use crate::CalibrationResult;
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
        let finite_non_negative = |value: f64| {
            if value.is_finite() && value > 0.0 {
                value
            } else {
                0.0
            }
        };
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

/// Separates quota drops with no local calls from priced local segments.
pub fn filter_external_segments(segments: &[CalibrationSegment]) -> ExternalFilterResult {
    let mut clean = Vec::new();
    let mut external = Vec::new();
    let mut external_delta = 0.0;
    for segment in segments {
        if !segment.delta.is_finite() || segment.delta <= 0.0 {
            continue;
        }
        if segment.delta >= MIN_EXTERNAL_DELTA && segment.calls == 0 {
            external.push(segment.clone());
            external_delta += segment.delta;
            continue;
        }
        let min_delta = if segment.fine { 0.002 } else { 0.01 };
        if segment.delta >= min_delta && segment.cost_usd > 0.0 && !segment.cost_partial {
            clean.push(segment.clone());
        }
    }
    ExternalFilterResult {
        clean,
        external,
        external_delta: round_n(external_delta, 8),
    }
}

/// External share of all observed quota movement.
pub fn external_used_fraction(segments: &[CalibrationSegment]) -> f64 {
    let filtered = filter_external_segments(segments);
    let local_delta: f64 = filtered.clean.iter().map(|segment| segment.delta).sum();
    let total = filtered.external_delta + local_delta;
    if total > 1e-12 {
        round_n((filtered.external_delta / total).clamp(0.0, 1.0), 8)
    } else {
        0.0
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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

/// One row fed to the generic Ridge WLS solver.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RidgeSample {
    pub delta: f64,
    /// Feature costs in model/list USD, one per feature column.
    pub feature_costs: Vec<f64>,
    /// Cost not covered by any feature column.
    pub unmodeled_cost: f64,
}

impl RidgeSample {
    pub fn new(delta: f64, feature_costs: Vec<f64>, unmodeled_cost: f64) -> Self {
        Self {
            delta,
            feature_costs,
            unmodeled_cost,
        }
    }
}

/// Result of the weighted Ridge solve plus exact analytic LOOCV diagnostics.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RidgeFit {
    pub offsets: Vec<f64>,
    pub raw_alphas: Vec<f64>,
    pub alphas: Vec<f64>,
    pub gamma: f64,
    pub sse_fit: f64,
    pub sse_loo: f64,
    pub max_dev: f64,
    pub hat_diagonal: Vec<f64>,
    pub loocv_residuals: Vec<f64>,
    pub improvement_pct: f64,
    pub loo_improvement_pct: f64,
}

/// Solves `matrix * x = rhs` by Gaussian elimination with partial pivoting.
pub fn solve_linear_system(matrix: &[Vec<f64>], rhs: &[f64]) -> Option<Vec<f64>> {
    let n = matrix.len();
    if n == 0 || rhs.len() != n {
        return None;
    }
    let mut a = vec![vec![0.0; n]; n];
    for (row_idx, row) in matrix.iter().enumerate() {
        if row.len() != n || row.iter().any(|value| !value.is_finite()) {
            return None;
        }
        a[row_idx].copy_from_slice(row);
    }
    let mut b = rhs.to_vec();
    if b.iter().any(|value| !value.is_finite()) {
        return None;
    }

    for col in 0..n {
        let mut pivot_row = col;
        let mut pivot_abs = a[col][col].abs();
        for row in (col + 1)..n {
            let value = a[row][col].abs();
            if value > pivot_abs {
                pivot_abs = value;
                pivot_row = row;
            }
        }
        if pivot_abs < 1e-12 || !pivot_abs.is_finite() {
            return None;
        }
        if pivot_row != col {
            a.swap(col, pivot_row);
            b.swap(col, pivot_row);
        }
        let pivot = a[col][col];
        for row in (col + 1)..n {
            let factor = a[row][col] / pivot;
            if factor == 0.0 {
                continue;
            }
            a[row][col] = 0.0;
            for inner in (col + 1)..n {
                a[row][inner] -= factor * a[col][inner];
            }
            b[row] -= factor * b[col];
        }
    }

    let mut x = vec![0.0; n];
    for row in (0..n).rev() {
        let mut sum = b[row];
        for col in (row + 1)..n {
            sum -= a[row][col] * x[col];
        }
        let value = sum / a[row][row];
        if !value.is_finite() {
            return None;
        }
        x[row] = value;
    }
    Some(x)
}

/// Inverts a dense square matrix by Gauss-Jordan elimination.
pub fn invert_matrix(matrix: &[Vec<f64>]) -> Option<Vec<Vec<f64>>> {
    let n = matrix.len();
    if n == 0 {
        return None;
    }
    let mut aug = vec![vec![0.0; 2 * n]; n];
    for (row_idx, row) in matrix.iter().enumerate() {
        if row.len() != n || row.iter().any(|value| !value.is_finite()) {
            return None;
        }
        aug[row_idx][..n].copy_from_slice(row);
        aug[row_idx][n + row_idx] = 1.0;
    }

    for col in 0..n {
        let mut pivot_row = col;
        let mut pivot_abs = aug[col][col].abs();
        for row in (col + 1)..n {
            let value = aug[row][col].abs();
            if value > pivot_abs {
                pivot_abs = value;
                pivot_row = row;
            }
        }
        if pivot_abs < 1e-12 || !pivot_abs.is_finite() {
            return None;
        }
        if pivot_row != col {
            aug.swap(col, pivot_row);
        }
        let pivot = aug[col][col];
        for value in aug[col].iter_mut() {
            *value /= pivot;
        }
        for row in 0..n {
            if row == col {
                continue;
            }
            let factor = aug[row][col];
            if factor == 0.0 {
                continue;
            }
            for inner in 0..(2 * n) {
                aug[row][inner] -= factor * aug[col][inner];
            }
        }
    }

    Some(aug.into_iter().map(|row| row[n..].to_vec()).collect())
}

/// Weighted Ridge fit with exact analytic LOOCV.
///
/// The feature design deliberately follows agy-lens: `x_j = beta0 * cost_j`,
/// `o = beta0 * unmodeled_cost`, and the response is the quota delta.  The
/// regularization strength is `0.05 * trace(A) / p`.
pub fn fit_ridge_wls(
    samples: &[RidgeSample],
    min_bounds: &[f64],
    max_bounds: &[f64],
    beta0: f64,
    sse0: f64,
    total_cost: f64,
) -> Option<RidgeFit> {
    let n = samples.len();
    let p = min_bounds.len();
    if p == 0
        || n < 3
        || max_bounds.len() != p
        || !beta0.is_finite()
        || beta0 <= 0.0
        || !total_cost.is_finite()
        || total_cost <= 0.0
    {
        return None;
    }

    let mut a = vec![vec![0.0; p]; p];
    let mut b = vec![0.0; p];
    let mut rows = Vec::with_capacity(n);

    for sample in samples {
        if sample.feature_costs.len() != p
            || !sample.delta.is_finite()
            || !sample.unmodeled_cost.is_finite()
        {
            return None;
        }
        let weight_denominator = sample.delta + 0.005;
        if weight_denominator <= 1e-12 {
            return None;
        }
        let weight = 1.0 / weight_denominator;
        let mut x = vec![0.0; p];
        let mut finite = true;
        for (idx, &cost) in sample.feature_costs.iter().enumerate() {
            if !cost.is_finite() {
                finite = false;
                break;
            }
            x[idx] = beta0 * cost;
        }
        if !finite {
            return None;
        }
        let unmodeled = sample.unmodeled_cost.max(0.0);
        let offset = beta0 * unmodeled;
        let x_sum: f64 = x.iter().sum();
        let residual0 = sample.delta - offset - x_sum;
        if !residual0.is_finite() {
            return None;
        }

        for i in 0..p {
            b[i] += weight * x[i] * residual0;
            for j in i..p {
                a[i][j] += weight * x[i] * x[j];
            }
        }
        rows.push(RidgeRow {
            weight,
            x,
            offset,
            delta: sample.delta,
            feature_costs: sample.feature_costs.clone(),
            unmodeled,
        });
    }

    for i in 0..p {
        for j in 0..i {
            a[i][j] = a[j][i];
        }
    }
    let trace: f64 = (0..p).map(|idx| a[idx][idx]).sum();
    if !trace.is_finite() || trace <= 1e-18 {
        return None;
    }
    let lambda = 0.05 * (trace / p as f64);
    let mut a_reg = a;
    for (idx, row) in a_reg.iter_mut().enumerate() {
        row[idx] += lambda;
    }
    let inverse = invert_matrix(&a_reg)?;
    let offsets = solve_linear_system(&a_reg, &b)?;

    let mut sse_loo = 0.0;
    let mut hat_diagonal = Vec::with_capacity(n);
    let mut loocv_residuals = Vec::with_capacity(n);
    for row in &rows {
        let mut y_hat_raw = row.offset;
        for (idx, &x_value) in row.x.iter().enumerate() {
            y_hat_raw += x_value * (1.0 + offsets[idx]);
        }
        let raw_residual = row.delta - y_hat_raw;

        let mut quadratic = 0.0;
        for i in 0..p {
            let mut dot = 0.0;
            for j in 0..p {
                dot += inverse[i][j] * row.x[j];
            }
            quadratic += row.x[i] * dot;
        }
        let hat = row.weight * quadratic;
        if !hat.is_finite() || 1.0 - hat <= 0.05 {
            return None;
        }
        let loo_residual = raw_residual / (1.0 - hat);
        sse_loo += row.weight * loo_residual * loo_residual;
        hat_diagonal.push(hat);
        loocv_residuals.push(loo_residual);
    }

    let mut raw_alphas = Vec::with_capacity(p);
    for (idx, offset) in offsets.iter().enumerate() {
        let bound_min = min_bounds[idx].max(0.0);
        let bound_max = max_bounds[idx].max(bound_min);
        raw_alphas.push((1.0 + *offset).clamp(bound_min, bound_max));
    }

    let mut calibrated_total = 0.0;
    for row in &rows {
        calibrated_total += row.unmodeled;
        for (idx, &cost) in row.feature_costs.iter().enumerate() {
            calibrated_total += cost * raw_alphas[idx];
        }
    }
    if !calibrated_total.is_finite() || calibrated_total <= 1e-9 {
        return None;
    }
    let mean_alpha = calibrated_total / total_cost;
    if !mean_alpha.is_finite() || mean_alpha <= 1e-6 {
        return None;
    }

    let mut alphas = Vec::with_capacity(p);
    for (idx, alpha) in raw_alphas.iter().enumerate() {
        let bound_min = min_bounds[idx].max(0.0);
        let bound_max = max_bounds[idx].max(bound_min);
        alphas.push((*alpha / mean_alpha).clamp(bound_min, bound_max));
    }

    let mut numerator_gamma = 0.0;
    let mut denominator_gamma = 0.0;
    for row in &rows {
        let mut fitted_unit = row.unmodeled;
        for (idx, &cost) in row.feature_costs.iter().enumerate() {
            fitted_unit += cost * alphas[idx];
        }
        numerator_gamma += row.weight * fitted_unit * row.delta;
        denominator_gamma += row.weight * fitted_unit * fitted_unit;
    }
    if !denominator_gamma.is_finite() || denominator_gamma <= 1e-18 {
        return None;
    }
    let gamma = numerator_gamma / denominator_gamma;
    if !gamma.is_finite() || gamma <= 0.0 {
        return None;
    }

    let mut sse_fit = 0.0;
    for row in &rows {
        let mut fitted_unit = row.unmodeled;
        for (idx, &cost) in row.feature_costs.iter().enumerate() {
            fitted_unit += cost * alphas[idx];
        }
        let error = row.delta - gamma * fitted_unit;
        sse_fit += row.weight * error * error;
    }

    let max_dev = alphas
        .iter()
        .map(|alpha| (alpha - 1.0).abs())
        .fold(0.0f64, f64::max);
    Some(RidgeFit {
        offsets,
        raw_alphas,
        alphas,
        gamma,
        sse_fit,
        sse_loo,
        max_dev,
        hat_diagonal,
        loocv_residuals,
        improvement_pct: improvement_pct(sse_fit, sse0),
        loo_improvement_pct: improvement_pct(sse_loo, sse0),
    })
}

struct RidgeRow {
    weight: f64,
    x: Vec<f64>,
    offset: f64,
    delta: f64,
    feature_costs: Vec<f64>,
    unmodeled: f64,
}

fn improvement_pct(sse: f64, sse0: f64) -> f64 {
    if sse0 > 1e-12 && sse.is_finite() {
        round_n((1.0 - (sse.max(0.0) / sse0).sqrt()) * 100.0, 1)
    } else {
        0.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TokenComponent {
    Input,
    Output,
    CacheRead,
}

impl TokenComponent {
    fn value(self, parts: &ModelCostParts) -> f64 {
        match self {
            Self::Input => parts.input,
            Self::Output => parts.output,
            Self::CacheRead => parts.cache,
        }
    }

    fn from_stat(self, stat: &ModelStat) -> f64 {
        match self {
            Self::Input => stat.input,
            Self::Output => stat.output,
            Self::CacheRead => stat.cache,
        }
    }
}

#[derive(Clone, Debug)]
enum FeatureKind {
    ModelTotal(String),
    ModelComponent(String, TokenComponent),
    PoolComponent(TokenComponent),
}

#[derive(Clone, Debug)]
struct Feature {
    kind: FeatureKind,
    min_bound: f64,
    max_bound: f64,
}

impl Feature {
    fn extract_cost(&self, segment: &CalibrationSegment) -> f64 {
        match &self.kind {
            FeatureKind::ModelTotal(model) => segment
                .cost_by_model
                .get(model)
                .map(|parts| parts.normalized().total)
                .unwrap_or(0.0),
            FeatureKind::ModelComponent(model, component) => segment
                .cost_by_model
                .get(model)
                .map(|parts| component.value(&parts.normalized()))
                .unwrap_or(0.0),
            FeatureKind::PoolComponent(component) => segment
                .cost_by_model
                .values()
                .map(|parts| component.value(&parts.normalized()))
                .sum(),
        }
    }
}

#[derive(Clone, Debug, Default)]
struct ModelStat {
    input: f64,
    output: f64,
    cache: f64,
    total: f64,
    samples: u64,
}

#[derive(Clone, Debug)]
struct Candidate {
    mode: CalibrationMode,
    features: Vec<Feature>,
    fit: RidgeFit,
}

impl Candidate {
    fn accepted(&self, fit: &RidgeFit, sse0: f64, fit_ratio: f64, loo_ratio: f64) -> bool {
        fit.sse_fit <= sse0 * fit_ratio && fit.sse_loo <= sse0 * loo_ratio && fit.max_dev >= 0.08
    }
}

/// Fits empirical multipliers for a pool, with optional display names.
pub fn calibrate_pool_weights(segments: &[CalibrationSegment]) -> PoolCalibration {
    calibrate_pool_weights_with_names(segments, &BTreeMap::new())
}

pub fn calibrate_pool_weights_with_names(
    segments: &[CalibrationSegment],
    model_names: &BTreeMap<String, String>,
) -> PoolCalibration {
    let filtered = filter_external_segments(segments);
    let external_delta = filtered.external_delta;
    let clean_delta: f64 = filtered.clean.iter().map(|segment| segment.delta).sum();
    let external_fraction = if external_delta + clean_delta > 1e-12 {
        round_n(
            (external_delta / (external_delta + clean_delta)).clamp(0.0, 1.0),
            8,
        )
    } else {
        0.0
    };

    let mut usable = filtered.clean;
    let mut outliers_dropped = 0usize;
    if usable.len() >= 3 {
        let mut rates: Vec<f64> = usable
            .iter()
            .filter(|segment| segment.cost_usd > 0.0)
            .map(|segment| segment.delta / segment.cost_usd)
            .filter(|rate| rate.is_finite())
            .collect();
        rates.sort_by(|a, b| a.total_cmp(b));
        if !rates.is_empty() {
            let mid = rates.len() / 2;
            let median = if rates.len() % 2 == 1 {
                rates[mid]
            } else {
                (rates[mid - 1] + rates[mid]) / 2.0
            };
            if median.is_finite() && median > 0.0 {
                let mut kept = Vec::with_capacity(usable.len());
                for segment in std::mem::take(&mut usable) {
                    if segment.cost_usd <= 0.0 {
                        outliers_dropped += 1;
                        continue;
                    }
                    let rate = segment.delta / segment.cost_usd;
                    if rate > median * 4.0 || rate < median * 0.25 {
                        outliers_dropped += 1;
                    } else {
                        kept.push(segment);
                    }
                }
                usable = kept;
            }
        }
    }

    let total_delta: f64 = usable.iter().map(|segment| segment.delta).sum();
    let total_cost: f64 = usable.iter().map(|segment| segment.cost_usd).sum();
    if usable.len() < MIN_CALIBRATION_SEGMENTS
        || total_delta < MIN_CALIBRATION_TOTAL_DELTA
        || total_cost <= 0.0
    {
        return empty_calibration(
            usable.len(),
            filtered.external.len(),
            external_delta,
            external_fraction,
            outliers_dropped,
            total_delta,
        );
    }

    let mut numerator0 = 0.0;
    let mut denominator0 = 0.0;
    for segment in &usable {
        let weight = 1.0 / (segment.delta + 0.005);
        numerator0 += weight * segment.cost_usd * segment.delta;
        denominator0 += weight * segment.cost_usd * segment.cost_usd;
    }
    if !denominator0.is_finite() || denominator0 <= 1e-18 || numerator0 <= 0.0 {
        return empty_calibration(
            usable.len(),
            filtered.external.len(),
            external_delta,
            external_fraction,
            outliers_dropped,
            total_delta,
        );
    }
    let beta0 = numerator0 / denominator0;
    let mut sse0 = 0.0;
    for segment in &usable {
        let weight = 1.0 / (segment.delta + 0.005);
        let error0 = segment.delta - beta0 * segment.cost_usd;
        sse0 += weight * error0 * error0;
    }
    if !sse0.is_finite() || sse0 <= 1e-12 {
        return empty_calibration(
            usable.len(),
            filtered.external.len(),
            external_delta,
            external_fraction,
            outliers_dropped,
            total_delta,
        );
    }

    let mut model_stats: BTreeMap<String, ModelStat> = BTreeMap::new();
    let mut pool_components = ModelStat::default();
    for segment in &usable {
        for (model, raw_parts) in &segment.cost_by_model {
            let parts = raw_parts.normalized();
            if parts.total <= 0.0 {
                continue;
            }
            let stat = model_stats.entry(model.clone()).or_default();
            stat.input += parts.input;
            stat.output += parts.output;
            stat.cache += parts.cache;
            stat.total += parts.total;
            stat.samples += 1;
            pool_components.input += parts.input;
            pool_components.output += parts.output;
            pool_components.cache += parts.cache;
        }
    }

    let mut active_models: Vec<(String, ModelStat)> = model_stats
        .iter()
        .filter(|(_, stat)| stat.total >= 0.02 * total_cost && stat.samples >= 1)
        .map(|(model, stat)| (model.clone(), stat.clone()))
        .collect();
    active_models.sort_by(|(model_a, stat_a), (model_b, stat_b)| {
        stat_b
            .total
            .total_cmp(&stat_a.total)
            .then_with(|| stat_b.samples.cmp(&stat_a.samples))
            .then_with(|| model_a.cmp(model_b))
    });
    active_models.truncate(MAX_CALIBRATION_MODELS);

    let candidate_model = if active_models.len() >= 2 {
        let features: Vec<Feature> = active_models
            .iter()
            .map(|(model, _)| Feature {
                kind: FeatureKind::ModelTotal(model.clone()),
                min_bound: MULTIPLIER_MIN,
                max_bound: MULTIPLIER_MAX,
            })
            .collect();
        fit_candidate(
            &usable,
            features,
            beta0,
            sse0,
            total_cost,
            CalibrationMode::Model,
            (0.85, 0.90),
        )
    } else {
        None
    };

    let candidate_io = if usable.len() >= MIN_IO_CALIBRATION_SEGMENTS {
        let mut defs = Vec::new();
        if pool_components.input >= 0.02 * total_cost {
            defs.push((TokenComponent::Input, MULTIPLIER_MIN));
        }
        if pool_components.output >= 0.02 * total_cost {
            defs.push((TokenComponent::Output, MULTIPLIER_MIN));
        }
        if pool_components.cache >= 0.02 * total_cost {
            defs.push((TokenComponent::CacheRead, CACHE_MULTIPLIER_MIN));
        }
        if defs.len() >= 2 {
            let features: Vec<Feature> = defs
                .into_iter()
                .map(|(component, min_bound)| Feature {
                    kind: FeatureKind::PoolComponent(component),
                    min_bound,
                    max_bound: MULTIPLIER_MAX,
                })
                .collect();
            fit_candidate(
                &usable,
                features,
                beta0,
                sse0,
                total_cost,
                CalibrationMode::Io,
                (0.85, 0.90),
            )
        } else {
            None
        }
    } else {
        None
    };

    let candidate_model_io =
        if usable.len() >= MIN_MODEL_IO_SEGMENTS && active_models.len() >= 2 && total_delta >= 0.06
        {
            let mut features = Vec::new();
            for (model, stat) in active_models.iter().take(6) {
                for (component, min_bound) in [
                    (TokenComponent::Input, MULTIPLIER_MIN),
                    (TokenComponent::Output, MULTIPLIER_MIN),
                    (TokenComponent::CacheRead, CACHE_MULTIPLIER_MIN),
                ] {
                    if component.from_stat(stat) >= 0.01 * total_cost {
                        features.push(Feature {
                            kind: FeatureKind::ModelComponent(model.clone(), component),
                            min_bound,
                            max_bound: MULTIPLIER_MAX,
                        });
                    }
                }
            }
            if features.len() >= 3 && usable.len() >= features.len().saturating_add(1).min(6) {
                fit_candidate(
                    &usable,
                    features,
                    beta0,
                    sse0,
                    total_cost,
                    CalibrationMode::ModelIo,
                    (0.80, 0.85),
                )
            } else {
                None
            }
        } else {
            None
        };

    let mut simple_candidates: Vec<Candidate> = [candidate_model, candidate_io]
        .into_iter()
        .flatten()
        .collect();
    simple_candidates.sort_by(|a, b| a.fit.sse_loo.total_cmp(&b.fit.sse_loo));
    let best_simple = simple_candidates.first();

    let winner = match (best_simple, candidate_model_io) {
        (Some(simple), Some(model_io)) if model_io.fit.sse_loo <= simple.fit.sse_loo * 0.95 => {
            Some(model_io)
        }
        (Some(simple), _) => Some((*simple).clone()),
        (None, Some(model_io)) => Some(model_io),
        (None, None) => None,
    };

    let winner = match winner {
        Some(value) => value,
        None => {
            return empty_calibration(
                usable.len(),
                filtered.external.len(),
                external_delta,
                external_fraction,
                outliers_dropped,
                total_delta,
            );
        }
    };

    let mut per_model: BTreeMap<String, ComponentWeights> = model_stats
        .keys()
        .map(|model| (model.clone(), ComponentWeights::default()))
        .collect();
    let mut component_weights = ComponentWeights::default();

    match winner.mode {
        CalibrationMode::Model => {
            for (feature, alpha) in winner.features.iter().zip(winner.fit.alphas.iter()) {
                if let FeatureKind::ModelTotal(model) = &feature.kind {
                    per_model.insert(
                        model.clone(),
                        ComponentWeights {
                            input: *alpha,
                            output: *alpha,
                            cache_read: *alpha,
                        },
                    );
                }
            }
        }
        CalibrationMode::Io => {
            for (feature, alpha) in winner.features.iter().zip(winner.fit.alphas.iter()) {
                if let FeatureKind::PoolComponent(component) = &feature.kind {
                    match component {
                        TokenComponent::Input => component_weights.input = *alpha,
                        TokenComponent::Output => component_weights.output = *alpha,
                        TokenComponent::CacheRead => component_weights.cache_read = *alpha,
                    }
                }
            }
            for weights in per_model.values_mut() {
                *weights = component_weights.clone();
            }
        }
        CalibrationMode::ModelIo => {
            for (feature, alpha) in winner.features.iter().zip(winner.fit.alphas.iter()) {
                if let FeatureKind::ModelComponent(model, component) = &feature.kind {
                    if let Some(weights) = per_model.get_mut(model) {
                        match component {
                            TokenComponent::Input => weights.input = *alpha,
                            TokenComponent::Output => weights.output = *alpha,
                            TokenComponent::CacheRead => weights.cache_read = *alpha,
                        }
                    }
                }
            }
        }
        CalibrationMode::Prior => {}
    }

    let mut weighted_input = 0.0;
    let mut weighted_output = 0.0;
    let mut weighted_cache = 0.0;
    for (model, stat) in &model_stats {
        let weights = per_model
            .get(model)
            .cloned()
            .unwrap_or_else(ComponentWeights::default);
        weighted_input += stat.input * weights.input;
        weighted_output += stat.output * weights.output;
        weighted_cache += stat.cache * weights.cache_read;
    }
    let components = ComponentWeights {
        input: if pool_components.input > 0.0 {
            round_n(weighted_input / pool_components.input, 3)
        } else {
            round_n(component_weights.input, 3)
        },
        output: if pool_components.output > 0.0 {
            round_n(weighted_output / pool_components.output, 3)
        } else {
            round_n(component_weights.output, 3)
        },
        cache_read: if pool_components.cache > 0.0 {
            round_n(weighted_cache / pool_components.cache, 3)
        } else {
            round_n(component_weights.cache_read, 3)
        },
    };

    let mut models = BTreeMap::new();
    for (model, stat) in &model_stats {
        let weights = per_model
            .get(model)
            .cloned()
            .unwrap_or_else(ComponentWeights::default);
        let effective = if stat.total > 0.0 {
            (stat.input * weights.input
                + stat.output * weights.output
                + stat.cache * weights.cache_read)
                / stat.total
        } else {
            1.0
        };
        models.insert(
            model.clone(),
            ModelWeight {
                multiplier: round_n(effective, 3),
                input: round_n(weights.input, 3),
                output: round_n(weights.output, 3),
                cache_read: round_n(weights.cache_read, 3),
                samples: stat.samples,
                cost_usd: round_n(stat.total, 4),
                display_name: model_names
                    .get(model)
                    .cloned()
                    .unwrap_or_else(|| model.clone()),
            },
        );
    }

    PoolCalibration {
        calibrated: true,
        mode: winner.mode,
        segments: usable.len(),
        external_dropped: filtered.external.len(),
        external_delta,
        external_used_fraction: external_fraction,
        outliers_dropped,
        total_delta: round_n(total_delta, 6),
        improvement_pct: winner.fit.improvement_pct,
        loo_improvement_pct: winner.fit.loo_improvement_pct,
        components,
        models,
    }
}

fn fit_candidate(
    usable: &[CalibrationSegment],
    features: Vec<Feature>,
    beta0: f64,
    sse0: f64,
    total_cost: f64,
    mode: CalibrationMode,
    thresholds: (f64, f64),
) -> Option<Candidate> {
    let mut samples = Vec::with_capacity(usable.len());
    for segment in usable {
        let mut covered = 0.0;
        let mut feature_costs = Vec::with_capacity(features.len());
        for feature in &features {
            let cost = feature.extract_cost(segment);
            covered += cost;
            feature_costs.push(cost);
        }
        let unmodeled = (segment.cost_usd - covered).max(0.0);
        samples.push(RidgeSample {
            delta: segment.delta,
            feature_costs,
            unmodeled_cost: unmodeled,
        });
    }
    let fit = fit_ridge_wls(
        &samples,
        &features
            .iter()
            .map(|feature| feature.min_bound)
            .collect::<Vec<_>>(),
        &features
            .iter()
            .map(|feature| feature.max_bound)
            .collect::<Vec<_>>(),
        beta0,
        sse0,
        total_cost,
    )?;
    let candidate = Candidate {
        mode,
        features,
        fit,
    };
    if candidate.accepted(&candidate.fit, sse0, thresholds.0, thresholds.1) {
        Some(candidate)
    } else {
        None
    }
}

fn empty_calibration(
    segments: usize,
    external_dropped: usize,
    external_delta: f64,
    external_used_fraction: f64,
    outliers_dropped: usize,
    total_delta: f64,
) -> PoolCalibration {
    PoolCalibration {
        calibrated: false,
        mode: CalibrationMode::Prior,
        segments,
        external_dropped,
        external_delta: round_n(external_delta, 8),
        external_used_fraction,
        outliers_dropped,
        total_delta: round_n(total_delta, 6),
        ..PoolCalibration::default()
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

    #[test]
    fn gaussian_elimination_and_inverse_are_exact_for_small_systems() {
        let matrix = vec![vec![2.0, 1.0], vec![1.0, 3.0]];
        let rhs = vec![5.0, 10.0];
        let solution = solve_linear_system(&matrix, &rhs).unwrap();
        assert!((solution[0] - 1.0).abs() < 1e-12);
        assert!((solution[1] - 3.0).abs() < 1e-12);

        let inverse = invert_matrix(&matrix).unwrap();
        assert!((inverse[0][0] - 0.6).abs() < 1e-12);
        assert!((inverse[0][1] + 0.2).abs() < 1e-12);
        assert!((inverse[1][0] + 0.2).abs() < 1e-12);
        assert!((inverse[1][1] - 0.4).abs() < 1e-12);

        assert!(solve_linear_system(&[vec![0.0, 0.0], vec![0.0, 0.0]], &[1.0, 1.0]).is_none());
    }

    #[test]
    fn loocv_uses_exact_hat_matrix_shortcut() {
        let samples = vec![
            RidgeSample {
                delta: 0.12,
                feature_costs: vec![0.10],
                unmodeled_cost: 0.0,
            },
            RidgeSample {
                delta: 0.08,
                feature_costs: vec![0.06],
                unmodeled_cost: 0.0,
            },
            RidgeSample {
                delta: 0.18,
                feature_costs: vec![0.14],
                unmodeled_cost: 0.0,
            },
        ];
        let fit = fit_ridge_wls(
            &samples,
            &[MULTIPLIER_MIN],
            &[MULTIPLIER_MAX],
            1.0,
            0.01,
            0.30,
        )
        .unwrap();

        // Recompute A, lambda and h_ii independently from the analytic formula.
        let mut a = 0.0;
        for sample in &samples {
            let weight = 1.0 / (sample.delta + 0.005);
            let x = sample.feature_costs[0];
            a += weight * x * x;
        }
        let lambda = 0.05 * a;
        for (idx, sample) in samples.iter().enumerate() {
            let weight = 1.0 / (sample.delta + 0.005);
            let x = sample.feature_costs[0];
            let expected_hat = weight * x * x / (a + lambda);
            assert!((fit.hat_diagonal[idx] - expected_hat).abs() < 1e-12);

            let expected_raw = sample.delta - x * (1.0 + fit.offsets[0]);
            let expected_loo = expected_raw / (1.0 - expected_hat);
            assert!((fit.loocv_residuals[idx] - expected_loo).abs() < 1e-12);
        }
        assert!(fit.sse_fit >= 0.0);
        assert!(fit.sse_loo >= 0.0);
        assert!(fit.gamma > 0.0);
    }

    #[test]
    fn external_filter_factors_out_unpriced_quota_drops() {
        let segments = vec![
            CalibrationSegment::new(0.10, 3, 2.0)
                .with_model_cost("m", ModelCostParts::new(1.0, 1.0, 0.0)),
            CalibrationSegment::new(0.08, 2, 1.6)
                .with_model_cost("m", ModelCostParts::new(0.8, 0.8, 0.0)),
            CalibrationSegment::new(0.06, 1, 1.2)
                .with_model_cost("m", ModelCostParts::new(0.6, 0.6, 0.0)),
            CalibrationSegment::new(0.05, 1, 1.0)
                .with_model_cost("m", ModelCostParts::new(0.5, 0.5, 0.0)),
            CalibrationSegment::new(0.04, 0, 0.0),
        ];
        let filtered = filter_external_segments(&segments);
        assert_eq!(filtered.clean.len(), 4);
        assert_eq!(filtered.external.len(), 1);
        assert!((filtered.external_delta - 0.04).abs() < 1e-12);
        let fraction = external_used_fraction(&segments);
        assert!((fraction - 0.04 / 0.33).abs() < 1e-7);
    }

    #[test]
    fn ridge_wls_calibrates_component_multipliers_and_improves_loocv() {
        let splits = [
            (0.10, 0.01),
            (0.01, 0.10),
            (0.08, 0.02),
            (0.02, 0.08),
            (0.09, 0.015),
            (0.015, 0.09),
        ];
        let mut segments = Vec::new();
        for (input, output) in splits {
            let delta = 2.0 * input + 5.0 * output;
            segments.push(
                CalibrationSegment::new(delta, 1, input + output)
                    .with_model_cost("m", ModelCostParts::new(input, output, 0.0)),
            );
        }
        let calibration = calibrate_pool_weights(&segments);
        assert!(calibration.calibrated, "expected a calibrated IO candidate");
        assert!(calibration.loo_improvement_pct > 0.0);
        assert!(calibration.improvement_pct > 0.0);
        assert!(calibration.components.input < calibration.components.output);
        assert_eq!(calibration.models.len(), 1);
    }

    #[test]
    fn insufficient_segments_return_the_prior_with_an_external_fraction() {
        let segments = vec![
            CalibrationSegment::new(0.20, 0, 0.0),
            CalibrationSegment::new(0.10, 1, 1.0).with_model_cost("m", ModelCostParts::scalar(1.0)),
        ];
        let calibration = calibrate_pool_weights(&segments);
        assert!(!calibration.calibrated);
        assert_eq!(calibration.mode, CalibrationMode::Prior);
        assert_eq!(calibration.external_dropped, 1);
        assert!((calibration.components.input - 1.0).abs() < 1e-12);
        assert!((calibration.external_used_fraction - (0.20 / 0.30)).abs() < 1e-7);
        let result = calibration.to_calibration_result();
        assert_eq!(result.hypothesis, "ridge_wls:prior");
    }
}
