//! Programmatic Auto-QA Video Rubric gate engine.
//!
//! Evaluates rendered video deliverables against deterministic quality and
//! compliance thresholds without relying on LLM self-approval.

use os_core::OsError;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QaCheckCode {
    ScriptHookWeak,
    AudioLoudnessOutOfRange,
    BlackFrameRatioExceeded,
    SubtitleCoverageInsufficient,
    ResolutionParityMismatch,
    BannedMetadataDetected,
    CostBudgetExceeded,
    NewMethodTrialRequiresCeo,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QaSeverity {
    HardBlock,
    Major,
    Minor,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QaFailureReason {
    pub code: QaCheckCode,
    pub severity: QaSeverity,
    pub field: String,
    pub actual: String,
    pub expected: String,
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QaVerdict {
    Pass,
    NeedsRevision,
    EscalateCeo,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VideoQaMetrics {
    #[serde(alias = "deliverableId")]
    pub deliverable_id: String,
    /// Normalized hook strength in `0.0..=1.0`.
    #[serde(alias = "hookQualityScore", deserialize_with = "nullable_measurement")]
    pub hook_quality_score: f64,
    /// Integrated loudness in LUFS (target `-18.0..=-12.0`).
    #[serde(alias = "integratedLufs", deserialize_with = "nullable_measurement")]
    pub integrated_lufs: f64,
    /// Fraction of black/blank frames in `0.0..=1.0` (target `<= 0.02`).
    #[serde(alias = "blackFrameRatio", deserialize_with = "nullable_measurement")]
    pub black_frame_ratio: f64,
    /// Fraction of spoken duration covered by valid safe-zone subtitles in `0.0..=1.0` (target `>= 0.85`).
    #[serde(alias = "subtitleCoverage", deserialize_with = "nullable_measurement")]
    pub subtitle_coverage: f64,
    #[serde(alias = "actualWidth")]
    pub actual_width: u32,
    #[serde(alias = "actualHeight")]
    pub actual_height: u32,
    #[serde(default, alias = "expectedWidth")]
    pub expected_width: u32,
    #[serde(default, alias = "expectedHeight")]
    pub expected_height: u32,
    /// Result of the worker's size check when no explicit target dimensions were supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe_resolution_ok: Option<bool>,
    /// Any forbidden metadata tags/watermarks/signatures detected in container/stream.
    #[serde(default, alias = "detectedBannedMetadata")]
    pub detected_banned_metadata: Vec<String>,
    #[serde(
        default,
        alias = "metadataUnchecked",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub metadata_unchecked: bool,
    /// First-run / canary method deliverables must pause for CEO review.
    #[serde(default, alias = "isNewMethodTrial")]
    pub is_new_method_trial: bool,
    #[serde(default, alias = "costUsd")]
    pub cost_usd: Option<f64>,
    #[serde(default, alias = "maxCostUsd")]
    pub max_cost_usd: Option<f64>,
}

// JSON null denotes an unmeasured dimension. The rubric already fails closed
// on non-finite inputs, and serde_json serializes them back to null in the ledger.
fn nullable_measurement<'de, D: serde::Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    Ok(Option::<f64>::deserialize(d)?.unwrap_or(f64::NAN))
}

impl VideoQaMetrics {
    pub fn unmeasured(deliverable_id: &str) -> Self {
        Self {
            deliverable_id: deliverable_id.into(),
            hook_quality_score: f64::NAN,
            integrated_lufs: f64::NAN,
            black_frame_ratio: f64::NAN,
            subtitle_coverage: f64::NAN,
            actual_width: 0,
            actual_height: 0,
            expected_width: 0,
            expected_height: 0,
            probe_resolution_ok: None,
            detected_banned_metadata: vec![],
            metadata_unchecked: true,
            is_new_method_trial: false,
            cost_usd: None,
            max_cost_usd: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QaRubricConfig {
    pub min_hook_quality: f64,
    pub lufs_min: f64,
    pub lufs_max: f64,
    pub max_black_frame_ratio: f64,
    pub hard_black_frame_ratio: f64,
    pub min_subtitle_coverage: f64,
    pub pass_score_threshold: u8,
    pub revision_score_threshold: u8,
}

impl QaRubricConfig {
    /// Validate rubric thresholds so non-finite or inverted ranges fail closed.
    ///
    /// # Errors
    /// Returns [`OsError::InvalidArgument`] when any threshold is non-finite, out of
    /// domain, or inverted (`lufs_min > lufs_max`, `max_black_frame_ratio > hard_black_frame_ratio`,
    /// `revision_score_threshold > pass_score_threshold`).
    pub fn validate(&self) -> Result<(), OsError> {
        if !self.min_hook_quality.is_finite() || !(0.0..=1.0).contains(&self.min_hook_quality) {
            return Err(OsError::InvalidArgument(
                "min_hook_quality must be within 0.0..=1.0".into(),
            ));
        }
        if !self.lufs_min.is_finite() || !self.lufs_max.is_finite() || self.lufs_min > self.lufs_max
        {
            return Err(OsError::InvalidArgument(
                "lufs_min and lufs_max must be finite with lufs_min <= lufs_max".into(),
            ));
        }
        if !self.max_black_frame_ratio.is_finite()
            || !self.hard_black_frame_ratio.is_finite()
            || !(0.0..=1.0).contains(&self.max_black_frame_ratio)
            || !(0.0..=1.0).contains(&self.hard_black_frame_ratio)
            || self.max_black_frame_ratio > self.hard_black_frame_ratio
        {
            return Err(OsError::InvalidArgument(
                "black frame thresholds must be within 0.0..=1.0 with max <= hard".into(),
            ));
        }
        if !self.min_subtitle_coverage.is_finite()
            || !(0.0..=1.0).contains(&self.min_subtitle_coverage)
        {
            return Err(OsError::InvalidArgument(
                "min_subtitle_coverage must be within 0.0..=1.0".into(),
            ));
        }
        if self.revision_score_threshold > self.pass_score_threshold
            || self.pass_score_threshold > 100
        {
            return Err(OsError::InvalidArgument(
                "score thresholds must satisfy revision <= pass <= 100".into(),
            ));
        }
        Ok(())
    }
}

impl Default for QaRubricConfig {
    fn default() -> Self {
        Self {
            min_hook_quality: 0.70,
            lufs_min: -18.0,
            lufs_max: -12.0,
            max_black_frame_ratio: 0.02,
            hard_black_frame_ratio: 0.15,
            min_subtitle_coverage: 0.85,
            pass_score_threshold: 80,
            revision_score_threshold: 55,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QaDimensionScores {
    pub hook_quality_pts: f64,
    pub audio_loudness_pts: f64,
    pub black_frame_pts: f64,
    pub subtitle_coverage_pts: f64,
    pub resolution_parity_pts: f64,
    pub metadata_clean_pts: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QaGateReport {
    pub deliverable_id: String,
    pub score: u8,
    pub verdict: QaVerdict,
    pub dimensions: QaDimensionScores,
    pub failure_reasons: Vec<QaFailureReason>,
}

pub fn evaluate_qa_gate(metrics: &VideoQaMetrics) -> QaGateReport {
    evaluate_qa_gate_with_config(metrics, &QaRubricConfig::default())
}

pub fn evaluate_qa_gate_with_config(
    metrics: &VideoQaMetrics,
    config: &QaRubricConfig,
) -> QaGateReport {
    let mut reasons = Vec::new();

    // 1. Script hook quality (20 pts)
    let hook = if metrics.hook_quality_score.is_finite() {
        metrics.hook_quality_score.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let hook_valid = metrics.hook_quality_score.is_finite()
        && (0.0..=1.0).contains(&metrics.hook_quality_score)
        && config.min_hook_quality.is_finite()
        && hook >= config.min_hook_quality;
    let hook_quality_pts = if metrics.hook_quality_score.is_finite() {
        hook * 20.0
    } else {
        0.0
    };
    if !hook_valid {
        reasons.push(QaFailureReason {
            code: QaCheckCode::ScriptHookWeak,
            severity: if hook < 0.40 || !config.min_hook_quality.is_finite() {
                QaSeverity::Major
            } else {
                QaSeverity::Minor
            },
            field: "hook_quality_score".to_string(),
            actual: if metrics.hook_quality_score.is_finite() {
                format!("{:.2}", metrics.hook_quality_score)
            } else {
                "unmeasured".into()
            },
            expected: format!(">= {:.2}", config.min_hook_quality),
            message: "Opening script hook quality is below threshold".to_string(),
        });
    }

    // 2. Integrated audio loudness -18.0..-12.0 LUFS (15 pts)
    let audio_loudness_pts = if !metrics.integrated_lufs.is_finite()
        || !config.lufs_min.is_finite()
        || !config.lufs_max.is_finite()
        || config.lufs_min > config.lufs_max
    {
        reasons.push(QaFailureReason {
            code: QaCheckCode::AudioLoudnessOutOfRange,
            severity: QaSeverity::HardBlock,
            field: "integrated_lufs".to_string(),
            actual: if metrics.integrated_lufs.is_finite() {
                format!("{:.2} LUFS", metrics.integrated_lufs)
            } else {
                "unmeasured".into()
            },
            expected: format!("{:.1}..={:.1} LUFS", config.lufs_min, config.lufs_max),
            message: "Integrated audio loudness measurement unavailable".to_string(),
        });
        0.0
    } else if metrics.integrated_lufs >= config.lufs_min
        && metrics.integrated_lufs <= config.lufs_max
    {
        15.0
    } else {
        let distance = if metrics.integrated_lufs < config.lufs_min {
            config.lufs_min - metrics.integrated_lufs
        } else {
            metrics.integrated_lufs - config.lufs_max
        };
        let severity = if distance > 10.0 {
            QaSeverity::HardBlock
        } else {
            QaSeverity::Major
        };
        reasons.push(QaFailureReason {
            code: QaCheckCode::AudioLoudnessOutOfRange,
            severity,
            field: "integrated_lufs".to_string(),
            actual: format!("{:.2} LUFS", metrics.integrated_lufs),
            expected: format!("{:.1}..={:.1} LUFS", config.lufs_min, config.lufs_max),
            message: "Integrated audio loudness outside target LUFS window".to_string(),
        });
        15.0 * (1.0 - (distance / 12.0).min(1.0))
    };

    // 3. Black frame ratio <= 0.02 (20 pts)
    let black_frame_pts = if !metrics.black_frame_ratio.is_finite()
        || !(0.0..=1.0).contains(&metrics.black_frame_ratio)
        || !config.max_black_frame_ratio.is_finite()
        || !config.hard_black_frame_ratio.is_finite()
    {
        reasons.push(QaFailureReason {
            code: QaCheckCode::BlackFrameRatioExceeded,
            severity: QaSeverity::HardBlock,
            field: "black_frame_ratio".to_string(),
            actual: if metrics.black_frame_ratio.is_finite() {
                metrics.black_frame_ratio.to_string()
            } else {
                "unmeasured".into()
            },
            expected: format!("0.00..={:.2}", config.max_black_frame_ratio),
            message: "Black frame ratio is invalid".to_string(),
        });
        0.0
    } else if metrics.black_frame_ratio <= config.max_black_frame_ratio {
        20.0
    } else {
        let severity = if metrics.black_frame_ratio >= config.hard_black_frame_ratio {
            QaSeverity::HardBlock
        } else {
            QaSeverity::Major
        };
        reasons.push(QaFailureReason {
            code: QaCheckCode::BlackFrameRatioExceeded,
            severity,
            field: "black_frame_ratio".to_string(),
            actual: format!("{:.4}", metrics.black_frame_ratio),
            expected: format!("<= {:.2}", config.max_black_frame_ratio),
            message: "Black frame ratio exceeds maximum allowed threshold".to_string(),
        });
        let excess = (metrics.black_frame_ratio - config.max_black_frame_ratio) / 0.18;
        20.0 * (1.0 - excess.clamp(0.0, 1.0))
    };

    // 4. Subtitle coverage >= 0.85 (15 pts)
    let sub_cov = if metrics.subtitle_coverage.is_finite() {
        metrics.subtitle_coverage.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let subtitle_coverage_pts =
        if !metrics.subtitle_coverage.is_finite() || !config.min_subtitle_coverage.is_finite() {
            reasons.push(QaFailureReason {
                code: QaCheckCode::SubtitleCoverageInsufficient,
                severity: QaSeverity::HardBlock,
                field: "subtitle_coverage".to_string(),
                actual: "unmeasured".into(),
                expected: format!(">= {:.2}", config.min_subtitle_coverage),
                message: "Subtitle coverage measurement unavailable".to_string(),
            });
            0.0
        } else if sub_cov >= config.min_subtitle_coverage {
            15.0
        } else {
            reasons.push(QaFailureReason {
                code: QaCheckCode::SubtitleCoverageInsufficient,
                severity: if sub_cov < 0.50 {
                    QaSeverity::Major
                } else {
                    QaSeverity::Minor
                },
                field: "subtitle_coverage".to_string(),
                actual: format!("{sub_cov:.2}"),
                expected: format!(">= {:.2}", config.min_subtitle_coverage),
                message: "Subtitle coverage is below required ratio".to_string(),
            });
            let ratio = if config.min_subtitle_coverage > 0.0 {
                (sub_cov / config.min_subtitle_coverage).clamp(0.0, 1.0)
            } else {
                0.0
            };
            13.0 * ratio
        };

    // 5. Resolution parity (15 pts)
    let resolution_parity_pts = if let Some(passed) = metrics.probe_resolution_ok
        && metrics.expected_width == 0
        && metrics.expected_height == 0
    {
        if passed && metrics.actual_width > 0 && metrics.actual_height > 0 {
            15.0
        } else {
            reasons.push(QaFailureReason {
                code: QaCheckCode::ResolutionParityMismatch,
                severity: QaSeverity::HardBlock,
                field: "resolution".into(),
                actual: format!("{}x{}", metrics.actual_width, metrics.actual_height),
                expected: "workspace resolution requirements".into(),
                message: "Media failed the resolution probe".into(),
            });
            0.0
        }
    } else if metrics.actual_width == 0
        || metrics.actual_height == 0
        || metrics.expected_width == 0
        || metrics.expected_height == 0
    {
        reasons.push(QaFailureReason {
            code: QaCheckCode::ResolutionParityMismatch,
            severity: QaSeverity::HardBlock,
            field: "resolution".to_string(),
            actual: format!("{}x{}", metrics.actual_width, metrics.actual_height),
            expected: format!("{}x{}", metrics.expected_width, metrics.expected_height),
            message: "Invalid zero video dimension".to_string(),
        });
        0.0
    } else if metrics.actual_width == metrics.expected_width
        && metrics.actual_height == metrics.expected_height
    {
        15.0
    } else {
        let actual_ar = f64::from(metrics.actual_width) / f64::from(metrics.actual_height);
        let expected_ar = f64::from(metrics.expected_width) / f64::from(metrics.expected_height);
        let same_aspect = (actual_ar - expected_ar).abs() <= 0.01;
        reasons.push(QaFailureReason {
            code: QaCheckCode::ResolutionParityMismatch,
            severity: if same_aspect {
                QaSeverity::Major
            } else {
                QaSeverity::HardBlock
            },
            field: "resolution".to_string(),
            actual: format!("{}x{}", metrics.actual_width, metrics.actual_height),
            expected: format!("{}x{}", metrics.expected_width, metrics.expected_height),
            message: "Exported video resolution does not match target parity".to_string(),
        });
        if same_aspect { 5.0 } else { 0.0 }
    };

    // 6. Banned metadata absence (15 pts)
    let metadata_clean_pts = if metrics.metadata_unchecked
        && metrics.detected_banned_metadata.is_empty()
    {
        reasons.push(QaFailureReason {
            code: QaCheckCode::BannedMetadataDetected,
            severity: QaSeverity::Major,
            field: "detected_banned_metadata".into(),
            actual: "unmeasured".into(),
            expected: "completed metadata check".into(),
            message: "Metadata scan unavailable".into(),
        });
        0.0
    } else if metrics.detected_banned_metadata.is_empty() {
        15.0
    } else {
        reasons.push(QaFailureReason {
            code: QaCheckCode::BannedMetadataDetected,
            severity: QaSeverity::HardBlock,
            field: "detected_banned_metadata".to_string(),
            actual: metrics.detected_banned_metadata.join(", "),
            expected: "empty (no banned metadata)".to_string(),
            message: "Banned metadata or encoder/platform watermark markers detected".to_string(),
        });
        0.0
    };

    // Optional budget cap gate
    if let (Some(cost), Some(max_cost)) = (metrics.cost_usd, metrics.max_cost_usd)
        && (!cost.is_finite()
            || !max_cost.is_finite()
            || cost < 0.0
            || max_cost < 0.0
            || cost > max_cost)
    {
        reasons.push(QaFailureReason {
            code: QaCheckCode::CostBudgetExceeded,
            severity: QaSeverity::HardBlock,
            field: "cost_usd".to_string(),
            actual: format!("${cost:.2}"),
            expected: format!("<= ${max_cost:.2}"),
            message: "Deliverable cost exceeded hard per-item budget".to_string(),
        });
    }

    if metrics.is_new_method_trial {
        reasons.push(QaFailureReason {
            code: QaCheckCode::NewMethodTrialRequiresCeo,
            severity: QaSeverity::HardBlock,
            field: "is_new_method_trial".to_string(),
            actual: "true".to_string(),
            expected: "Human review approval for new SOP trial".to_string(),
            message: "First-run or canary SOP trial requires human approval".to_string(),
        });
    }

    let raw_sum = hook_quality_pts
        + audio_loudness_pts
        + black_frame_pts
        + subtitle_coverage_pts
        + resolution_parity_pts
        + metadata_clean_pts;
    let raw_score = if raw_sum.is_finite() {
        raw_sum.round().clamp(0.0, 100.0) as u8
    } else {
        0
    };

    let has_hard_block = reasons.iter().any(|r| r.severity == QaSeverity::HardBlock);

    let verdict = if has_hard_block || raw_score < config.revision_score_threshold {
        QaVerdict::EscalateCeo
    } else if reasons.is_empty() && raw_score >= config.pass_score_threshold {
        QaVerdict::Pass
    } else {
        QaVerdict::NeedsRevision
    };

    QaGateReport {
        deliverable_id: metrics.deliverable_id.clone(),
        score: raw_score,
        verdict,
        dimensions: QaDimensionScores {
            hook_quality_pts,
            audio_loudness_pts,
            black_frame_pts,
            subtitle_coverage_pts,
            resolution_parity_pts,
            metadata_clean_pts,
        },
        failure_reasons: reasons,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn passing_metrics() -> VideoQaMetrics {
        VideoQaMetrics {
            deliverable_id: "deliv-100".into(),
            hook_quality_score: 0.90,
            integrated_lufs: -14.5,
            black_frame_ratio: 0.005,
            subtitle_coverage: 0.96,
            actual_width: 1080,
            actual_height: 1920,
            expected_width: 1080,
            expected_height: 1920,
            detected_banned_metadata: Vec::new(),
            metadata_unchecked: false,
            probe_resolution_ok: None,
            is_new_method_trial: false,
            cost_usd: Some(0.95),
            max_cost_usd: Some(1.50),
        }
    }

    #[test]
    fn clean_deliverable_passes_with_high_score() {
        let report = evaluate_qa_gate(&passing_metrics());
        assert_eq!(report.verdict, QaVerdict::Pass);
        assert!(report.score >= 95);
        assert!(report.failure_reasons.is_empty());
    }

    #[test]
    fn mild_rubric_miss_requires_revision() {
        let mut metrics = passing_metrics();
        metrics.integrated_lufs = -20.5;
        metrics.subtitle_coverage = 0.78;
        let report = evaluate_qa_gate(&metrics);
        assert_eq!(report.verdict, QaVerdict::NeedsRevision);
        assert!(
            report
                .failure_reasons
                .iter()
                .any(|r| r.code == QaCheckCode::AudioLoudnessOutOfRange)
        );
        assert!(
            report
                .failure_reasons
                .iter()
                .any(|r| r.code == QaCheckCode::SubtitleCoverageInsufficient)
        );
    }

    #[test]
    fn banned_metadata_or_new_trial_escalates_to_ceo() {
        let mut banned = passing_metrics();
        banned.detected_banned_metadata = vec!["com.ai.watermark".into()];
        let banned_report = evaluate_qa_gate(&banned);
        assert_eq!(banned_report.verdict, QaVerdict::EscalateCeo);
        assert!(
            banned_report
                .failure_reasons
                .iter()
                .any(|r| r.code == QaCheckCode::BannedMetadataDetected)
        );

        let mut trial = passing_metrics();
        trial.is_new_method_trial = true;
        let trial_report = evaluate_qa_gate(&trial);
        assert_eq!(trial_report.verdict, QaVerdict::EscalateCeo);
        assert!(
            trial_report
                .failure_reasons
                .iter()
                .any(|r| r.code == QaCheckCode::NewMethodTrialRequiresCeo)
        );
    }

    #[test]
    fn resolution_mismatch_and_black_frames_fail_properly() {
        let mut metrics = passing_metrics();
        metrics.black_frame_ratio = 0.25;
        metrics.actual_width = 1920;
        metrics.actual_height = 1080;
        let report = evaluate_qa_gate(&metrics);
        assert_eq!(report.verdict, QaVerdict::EscalateCeo);
        assert!(report.score < 70);
        assert!(
            report
                .failure_reasons
                .iter()
                .any(|r| r.code == QaCheckCode::BlackFrameRatioExceeded)
        );
        assert!(
            report
                .failure_reasons
                .iter()
                .any(|r| r.code == QaCheckCode::ResolutionParityMismatch)
        );
    }

    #[test]
    fn non_finite_or_out_of_range_inputs_and_configs_fail_closed() {
        let mut nan_cost = passing_metrics();
        nan_cost.max_cost_usd = Some(f64::NAN);
        let report = evaluate_qa_gate(&nan_cost);
        assert_eq!(report.verdict, QaVerdict::EscalateCeo);
        assert!(
            report
                .failure_reasons
                .iter()
                .any(|r| r.code == QaCheckCode::CostBudgetExceeded)
        );

        let mut neg_cost = passing_metrics();
        neg_cost.cost_usd = Some(-0.5);
        assert_eq!(evaluate_qa_gate(&neg_cost).verdict, QaVerdict::EscalateCeo);

        let mut over_one_black = passing_metrics();
        over_one_black.black_frame_ratio = 1.5;
        let black_report = evaluate_qa_gate(&over_one_black);
        assert_eq!(black_report.verdict, QaVerdict::EscalateCeo);
        assert_eq!(black_report.dimensions.black_frame_pts, 0.0);

        let unmeasured = VideoQaMetrics::unmeasured("deliv-unmeasured");
        let unmeasured_report = evaluate_qa_gate(&unmeasured);
        assert_eq!(unmeasured_report.verdict, QaVerdict::EscalateCeo);
        assert_eq!(unmeasured_report.score, 0);

        let bad_config = QaRubricConfig {
            min_hook_quality: f64::NAN,
            lufs_min: -10.0,
            lufs_max: -18.0,
            ..QaRubricConfig::default()
        };
        assert!(bad_config.validate().is_err());
        let cfg_report = evaluate_qa_gate_with_config(&passing_metrics(), &bad_config);
        assert_eq!(cfg_report.verdict, QaVerdict::EscalateCeo);
    }
}
