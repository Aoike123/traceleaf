//! Candidate selection and per-model coefficient fitting for quota calibration.

use super::{
    CACHE_MULTIPLIER_MIN, CalibrationMode, CalibrationSegment, ComponentWeights,
    MAX_CALIBRATION_MODELS, MIN_CALIBRATION_SEGMENTS, MIN_CALIBRATION_TOTAL_DELTA,
    MIN_IO_CALIBRATION_SEGMENTS, MIN_MODEL_IO_SEGMENTS, MULTIPLIER_MAX, MULTIPLIER_MIN,
    ModelCostParts, ModelWeight, PoolCalibration, RidgeFit, RidgeSample, fit_ridge_wls, round_n,
    visit_segments,
};
use std::collections::BTreeMap;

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
    let mut usable = Vec::with_capacity(segments.len());
    let mut external_count = 0;
    let mut clean_delta = 0.0;
    let external_delta = visit_segments(
        segments,
        |s| {
            usable.push(s);
            clean_delta += s.delta;
        },
        |_| external_count += 1,
    );
    let external_fraction = if external_delta + clean_delta > 1e-12 {
        round_n(
            (external_delta / (external_delta + clean_delta)).clamp(0.0, 1.0),
            8,
        )
    } else {
        0.0
    };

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
            external_count,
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
            external_count,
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
            external_count,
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
                external_count,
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
        external_dropped: external_count,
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
    usable: &[&CalibrationSegment],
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
