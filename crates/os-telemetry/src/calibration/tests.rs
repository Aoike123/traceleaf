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
