//! SOP canary rollout guard tracking trial sample performance and recommending
//! automatic Promote / Hold / Rollback decisions.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CanaryPolicy {
    pub min_trial_runs: u32,
    pub max_consecutive_failures: u32,
    pub min_avg_qa_score: f64,
    pub rollback_avg_qa_score: f64,
    pub min_success_rate: f64,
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
    pub method_id: String,
    pub baseline_version: i64,
    pub canary_version: i64,
    pub target_accounts: Vec<String>,
    pub policy: CanaryPolicy,
    pub trial_run_count: u32,
    pub success_count: u32,
    pub failure_count: u32,
    pub consecutive_failures: u32,
    pub total_qa_score: u64,
    pub avg_qa_score: f64,
    pub status: CanaryStatus,
    pub last_updated_ms: i64,
}

impl SopCanaryGuard {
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
        self.trial_run_count = self.trial_run_count.saturating_add(1);
        self.total_qa_score = self
            .total_qa_score
            .saturating_add(u64::from(sample.qa_score.min(100)));
        self.avg_qa_score = self.total_qa_score as f64 / f64::from(self.trial_run_count);

        if sample.passed {
            self.success_count = self.success_count.saturating_add(1);
            self.consecutive_failures = 0;
        } else {
            self.failure_count = self.failure_count.saturating_add(1);
            self.consecutive_failures = self.consecutive_failures.saturating_add(1);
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
        if self.consecutive_failures >= self.policy.max_consecutive_failures {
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

        if self.trial_run_count < self.policy.min_trial_runs {
            return CanaryRecommendation::Hold {
                reason: format!(
                    "collecting canary samples ({}/{})",
                    self.trial_run_count, self.policy.min_trial_runs
                ),
            };
        }

        let rate = self.success_rate();
        if self.avg_qa_score >= self.policy.min_avg_qa_score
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
        let mut guard = SopCanaryGuard::new(
            "tech-60s",
            3,
            4,
            CanaryPolicy::default(),
            1_000,
        )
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
        assert_eq!(guard.status, CanaryStatus::Promoted);
        assert!((guard.avg_qa_score - 88.0).abs() < 0.01);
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
        assert_eq!(guard.status, CanaryStatus::RolledBack);
        assert_eq!(guard.consecutive_failures, 2);
    }

    #[test]
    fn rolls_back_when_avg_qa_score_collapses() {
        let mut guard = SopCanaryGuard::new("tech-60s", 3, 4, CanaryPolicy::default(), 1_000);

        let _ = guard.record_outcome(sample("d1", 55, false, 2_000));
        assert!(matches!(
            guard.record_outcome(sample("d2", 62, true, 3_000)),
            CanaryRecommendation::Rollback { .. }
        ));
        assert_eq!(guard.status, CanaryStatus::RolledBack);
    }
}
