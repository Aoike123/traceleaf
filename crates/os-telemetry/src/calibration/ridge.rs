//! Weighted ridge regression with exact leave-one-out residuals.

use super::improvement_pct;
use serde::{Deserialize, Serialize};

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
        for (row, a_row) in a.iter().enumerate().take(n).skip(col + 1) {
            let value = a_row[col].abs();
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
        for (row, aug_row) in aug.iter().enumerate().take(n).skip(col + 1) {
            let value = aug_row[col].abs();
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
            feature_costs: &sample.feature_costs,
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

struct RidgeRow<'a> {
    weight: f64,
    x: Vec<f64>,
    offset: f64,
    delta: f64,
    feature_costs: &'a [f64],
    unmodeled: f64,
}
