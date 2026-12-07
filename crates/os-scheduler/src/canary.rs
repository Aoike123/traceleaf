//! SOP canary rollout guard tracking trial sample performance and recommending
//! automatic Promote / Hold / Rollback decisions.

use os_core::OsError;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CanaryPolicy {
    pub min_trial_runs: u32,
    pub max_consecutive_failures: u32,
    pub min_avg_qa_score: f64,
    pub rollback_avg_qa_score: f64,
    pub min_success_rate: f64,
}

impl CanaryPolicy {
    /// Validate policy thresholds so non-finite or contradictory limits fail closed.
    ///
    /// # Errors
    /// Returns [`OsError::InvalidArgument`] when any count is zero, any float is
    /// non-finite/out of range, or `rollback_avg_qa_score > min_avg_qa_score`.
    pub fn validate(&self) -> Result<(), OsError> {
        if self.min_trial_runs == 0 {
            return Err(OsError::InvalidArgument(
                "canary min_trial_runs must be at least 1".into(),
            ));
        }
        if self.max_consecutive_failures == 0 {
            return Err(OsError::InvalidArgument(
                "canary max_consecutive_failures must be at least 1".into(),
            ));
        }
        if !self.min_avg_qa_score.is_finite() || !(0.0..=100.0).contains(&self.min_avg_qa_score) {
            return Err(OsError::InvalidArgument(
                "canary min_avg_qa_score must be within 0.0..=100.0".into(),
            ));
        }
        if !self.rollback_avg_qa_score.is_finite()
            || !(0.0..=100.0).contains(&self.rollback_avg_qa_score)
        {
            return Err(OsError::InvalidArgument(
                "canary rollback_avg_qa_score must be within 0.0..=100.0".into(),
            ));
        }
        if self.rollback_avg_qa_score > self.min_avg_qa_score {
            return Err(OsError::InvalidArgument(
                "canary rollback_avg_qa_score must not exceed min_avg_qa_score".into(),
            ));
        }
        if !self.min_success_rate.is_finite() || !(0.0..=1.0).contains(&self.min_success_rate) {
            return Err(OsError::InvalidArgument(
                "canary min_success_rate must be within 0.0..=1.0".into(),
            ));
        }
        Ok(())
    }
}

impl Default for CanaryPolicy {
    fn default() -> Self {
        Self {
            min_trial_runs: 3,
            max_consecutive_failures: 2,
            min_avg_qa_score: 80.0,
            rollback_avg_qa_score: 65.0,
            min_success_rate: 0.75,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum CanaryRecommendation {
    Promote { reason: String },
    Hold { reason: String },
    Rollback { reason: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CanaryStatus {
    Active,
    Promoted,
    RolledBack,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanaryRunSample {
    pub deliverable_id: String,
    pub account_id: String,
    pub qa_score: u8,
    pub passed: bool,
    pub recorded_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SopCanaryGuard {
    method_id: String,
    baseline_version: i64,
    canary_version: i64,
    target_accounts: Vec<String>,
    policy: CanaryPolicy,
    trial_run_count: u32,
    success_count: u32,
    failure_count: u32,
    consecutive_failures: u32,
    total_qa_score: u64,
    avg_qa_score: f64,
    status: CanaryStatus,
    last_updated_ms: i64,
}

impl SopCanaryGuard {
    /// Construct a validated canary guard.
    ///
    /// # Errors
    /// Returns [`OsError::InvalidArgument`] if `method_id` is empty, versions are
    /// non-positive or not strictly increasing, or `policy` fails validation.
    pub fn try_new(
        method_id: impl Into<String>,
        baseline_version: i64,
        canary_version: i64,
        policy: CanaryPolicy,
        now_ms: i64,
    ) -> Result<Self, OsError> {
        let method_id = method_id.into();
        if method_id.trim().is_empty() {
            return Err(OsError::InvalidArgument(
                "canary method_id must not be empty".into(),
            ));
        }
        if baseline_version < 0 || canary_version <= 0 || canary_version <= baseline_version {
            return Err(OsError::InvalidArgument(
                "canary_version must be positive and greater than baseline_version".into(),
            ));
        }
        policy.validate()?;
        Ok(Self {
            method_id,
            baseline_version,
            canary_version,
            target_accounts: Vec::new(),
            policy,
            trial_run_count: 0,
            success_count: 0,
            failure_count: 0,
            consecutive_failures: 0,
            total_qa_score: 0,
            avg_qa_score: 0.0,
            status: CanaryStatus::Active,
            last_updated_ms: now_ms,
        })
    }

    pub fn new(
        method_id: impl Into<String>,
        baseline_version: i64,
        canary_version: i64,
        policy: CanaryPolicy,
        now_ms: i64,
    ) -> Self {
        Self {
            method_id: method_id.into(),
            baseline_version,
            canary_version,
            target_accounts: Vec::new(),
            policy,
            trial_run_count: 0,
            success_count: 0,
            failure_count: 0,
            consecutive_failures: 0,
            total_qa_score: 0,
            avg_qa_score: 0.0,
            status: CanaryStatus::Active,
            last_updated_ms: now_ms,
        }
    }

    #[must_use]
    pub fn method_id(&self) -> &str {
        &self.method_id
    }

    #[must_use]
    pub fn baseline_version(&self) -> i64 {
        self.baseline_version
    }

    #[must_use]
    pub fn canary_version(&self) -> i64 {
        self.canary_version
    }

    #[must_use]
    pub fn target_accounts(&self) -> &[String] {
        &self.target_accounts
    }

    #[must_use]
    pub fn policy(&self) -> &CanaryPolicy {
        &self.policy
    }

    #[must_use]
    pub fn trial_run_count(&self) -> u32 {
        self.trial_run_count
    }

    #[must_use]
    pub fn success_count(&self) -> u32 {
        self.success_count
    }

    #[must_use]
    pub fn failure_count(&self) -> u32 {
        self.failure_count
    }

    #[must_use]
    pub fn consecutive_failures(&self) -> u32 {
        self.consecutive_failures
    }

    #[must_use]
    pub fn total_qa_score(&self) -> u64 {
        self.total_qa_score
    }

    #[must_use]
    pub fn avg_qa_score(&self) -> f64 {
        self.avg_qa_score
    }

    #[must_use]
    pub fn status(&self) -> CanaryStatus {
        self.status
    }

    #[must_use]
    pub fn last_updated_ms(&self) -> i64 {
        self.last_updated_ms
    }

    pub fn with_target_accounts(mut self, accounts: Vec<String>) -> Self {
        self.target_accounts = accounts;
        self
    }

    pub fn applies_to_account(&self, account_id: &str) -> bool {
        self.status == CanaryStatus::Active
            && (self.target_accounts.is_empty()
                || self.target_accounts.iter().any(|a| a == account_id))
    }

    pub fn success_rate(&self) -> f64 {
        if self.trial_run_count == 0 {
            0.0
        } else {
            f64::from(self.success_count) / f64::from(self.trial_run_count)
        }
    }

    pub fn record_outcome(&mut self, sample: CanaryRunSample) -> CanaryRecommendation {
        if self.status != CanaryStatus::Active {
            return self.evaluate();
        }

        if let Some(next_trials) = self.trial_run_count.checked_add(1) {
            self.trial_run_count = next_trials;
            self.total_qa_score = self
                .total_qa_score
                .saturating_add(u64::from(sample.qa_score.min(100)));
            #[expect(
                clippy::cast_precision_loss,
                reason = "trial_run_count is u32 so total_qa_score <= u32::MAX * 100 (< 2^39), exact in f64"
            )]
            {
                self.avg_qa_score = self.total_qa_score as f64 / f64::from(self.trial_run_count);
            }

            if sample.passed {
                self.success_count = self.success_count.saturating_add(1);
                self.consecutive_failures = 0;
            } else {
                self.failure_count = self.failure_count.saturating_add(1);
                self.consecutive_failures = self.consecutive_failures.saturating_add(1);
            }
        }

        if sample.recorded_at_ms > self.last_updated_ms {
            self.last_updated_ms = sample.recorded_at_ms;
        }

        let rec = self.evaluate();
        match &rec {
            CanaryRecommendation::Promote { .. } => self.status = CanaryStatus::Promoted,
            CanaryRecommendation::Rollback { .. } => self.status = CanaryStatus::RolledBack,
            CanaryRecommendation::Hold { .. } => {}
        }
        rec
    }

    pub fn evaluate(&self) -> CanaryRecommendation {
        match self.status {
            CanaryStatus::Promoted => {
                return CanaryRecommendation::Promote {
                    reason: format!(
                        "canary v{} already promoted after {} runs",
                        self.canary_version, self.trial_run_count
                    ),
                };
            }
            CanaryStatus::RolledBack => {
                return CanaryRecommendation::Rollback {
                    reason: format!(
                        "canary v{} already rolled back after {} runs",
                        self.canary_version, self.trial_run_count
                    ),
                };
            }
            CanaryStatus::Active => {}
        }

        if self.policy.max_consecutive_failures > 0
            && self.consecutive_failures >= self.policy.max_consecutive_failures
        {
            return CanaryRecommendation::Rollback {
                reason: format!(
                    "consecutive failures {} reached threshold {} on canary v{}",
                    self.consecutive_failures,
                    self.policy.max_consecutive_failures,
                    self.canary_version
                ),
            };
        }

        if self.trial_run_count >= 2 && self.avg_qa_score < self.policy.rollback_avg_qa_score {
            return CanaryRecommendation::Rollback {
                reason: format!(
                    "average QA score {:.1} dropped below rollback floor {:.1}",
                    self.avg_qa_score, self.policy.rollback_avg_qa_score
                ),
            };
        }

        let required_runs = self.policy.min_trial_runs.max(1);
        if self.trial_run_count < required_runs {
            return CanaryRecommendation::Hold {
                reason: format!(
                    "collecting canary samples ({}/{})",
                    self.trial_run_count, required_runs
                ),
            };
        }

        let rate = self.success_rate();
        if self.avg_qa_score.is_finite()
            && self.policy.min_avg_qa_score.is_finite()
            && self.policy.min_success_rate.is_finite()
            && self.avg_qa_score >= self.policy.min_avg_qa_score
            && rate >= self.policy.min_success_rate
            && self.consecutive_failures == 0
        {
            CanaryRecommendation::Promote {
                reason: format!(
                    "canary v{} met promotion criteria across {} runs (avg QA {:.1}, success {:.0}%)",
                    self.canary_version,
                    self.trial_run_count,
                    self.avg_qa_score,
                    rate * 100.0
                ),
            }
        } else {
            CanaryRecommendation::Rollback {
                reason: format!(
                    "canary v{} failed promotion bar after {} runs (avg QA {:.1}, success {:.0}%, consecutive failures {})",
                    self.canary_version,
                    self.trial_run_count,
                    self.avg_qa_score,
                    rate * 100.0,
                    self.consecutive_failures
                ),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(id: &str, qa_score: u8, passed: bool, ts: i64) -> CanaryRunSample {
        CanaryRunSample {
            deliverable_id: id.into(),
            account_id: "acc-pilot".into(),
            qa_score,
            passed,
            recorded_at_ms: ts,
        }
    }

    #[test]
    fn promotes_after_three_strong_trial_runs() {
        let mut guard = SopCanaryGuard::new("tech-60s", 3, 4, CanaryPolicy::default(), 1_000)
            .with_target_accounts(vec!["acc-pilot".into()]);

        assert!(guard.applies_to_account("acc-pilot"));
        assert!(!guard.applies_to_account("acc-flagship"));

        assert!(matches!(
            guard.record_outcome(sample("d1", 86, true, 2_000)),
            CanaryRecommendation::Hold { .. }
        ));
        assert!(matches!(
            guard.record_outcome(sample("d2", 88, true, 3_000)),
            CanaryRecommendation::Hold { .. }
        ));
        assert!(matches!(
            guard.record_outcome(sample("d3", 90, true, 4_000)),
            CanaryRecommendation::Promote { .. }
        ));
        assert_eq!(guard.status(), CanaryStatus::Promoted);
        assert!((guard.avg_qa_score() - 88.0).abs() < 0.01);
    }

    #[test]
    fn rolls_back_on_consecutive_failures() {
        let mut guard = SopCanaryGuard::new("tech-60s", 3, 4, CanaryPolicy::default(), 1_000);

        assert!(matches!(
            guard.record_outcome(sample("d1", 85, true, 2_000)),
            CanaryRecommendation::Hold { .. }
        ));
        assert!(matches!(
            guard.record_outcome(sample("d2", 72, false, 3_000)),
            CanaryRecommendation::Hold { .. }
        ));
        assert!(matches!(
            guard.record_outcome(sample("d3", 68, false, 4_000)),
            CanaryRecommendation::Rollback { .. }
        ));
        assert_eq!(guard.status(), CanaryStatus::RolledBack);
        assert_eq!(guard.consecutive_failures(), 2);
    }

    #[test]
    fn rolls_back_when_avg_qa_score_collapses() {
        let mut guard = SopCanaryGuard::new("tech-60s", 3, 4, CanaryPolicy::default(), 1_000);

        let _ = guard.record_outcome(sample("d1", 55, false, 2_000));
        assert!(matches!(
            guard.record_outcome(sample("d2", 62, true, 3_000)),
            CanaryRecommendation::Rollback { .. }
        ));
        assert_eq!(guard.status(), CanaryStatus::RolledBack);
    }

    #[test]
    fn terminal_guard_does_not_mutate_or_transition_on_subsequent_samples() {
        let mut guard =
            SopCanaryGuard::try_new("tech-60s", 1, 2, CanaryPolicy::default(), 1_000).unwrap();
        assert_eq!(guard.success_rate(), 0.0);

        let _ = guard.record_outcome(sample("d1", 90, true, 2_000));
        let _ = guard.record_outcome(sample("d2", 90, true, 3_000));
        assert!(matches!(
            guard.record_outcome(sample("d3", 90, true, 4_000)),
            CanaryRecommendation::Promote { .. }
        ));
        assert_eq!(guard.status(), CanaryStatus::Promoted);

        // A late failure must not flip Promoted -> RolledBack or alter metrics.
        let late = guard.record_outcome(sample("d4", 10, false, 5_000));
        assert!(matches!(late, CanaryRecommendation::Promote { .. }));
        assert_eq!(guard.status(), CanaryStatus::Promoted);
        assert_eq!(guard.trial_run_count(), 3);
        assert_eq!(guard.failure_count(), 0);
        assert_eq!(guard.last_updated_ms(), 4_000);
    }

    #[test]
    fn zero_policy_thresholds_cannot_divide_by_zero_or_auto_rollback_with_no_runs() {
        let degenerate = CanaryPolicy {
            min_trial_runs: 0,
            max_consecutive_failures: 0,
            min_avg_qa_score: 0.0,
            rollback_avg_qa_score: 0.0,
            min_success_rate: 0.0,
        };
        assert!(degenerate.validate().is_err());

        let guard = SopCanaryGuard::new("m", 1, 2, degenerate, 0);
        assert_eq!(guard.success_rate(), 0.0);
        assert!(matches!(
            guard.evaluate(),
            CanaryRecommendation::Hold { .. }
        ));

        assert!(
            SopCanaryGuard::try_new("", 1, 2, CanaryPolicy::default(), 0).is_err(),
            "empty method_id must fail"
        );
        assert!(
            SopCanaryGuard::try_new("m", 2, 2, CanaryPolicy::default(), 0).is_err(),
            "canary_version <= baseline_version must fail"
        );
    }

    #[test]
    fn json_wire_roundtrip_is_preserved() {
        let mut guard = SopCanaryGuard::try_new("m", 1, 2, CanaryPolicy::default(), 100).unwrap();
        let _ = guard.record_outcome(sample("d1", 92, true, 200));
        let json = serde_json::to_value(&guard).unwrap();
        assert_eq!(json["method_id"], "m");
        assert_eq!(json["trial_run_count"], 1);
        assert_eq!(json["status"], "active");
        let decoded: SopCanaryGuard = serde_json::from_value(json).unwrap();
        assert_eq!(decoded, guard);
    }
}
