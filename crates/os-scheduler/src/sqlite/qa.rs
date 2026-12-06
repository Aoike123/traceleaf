use os_core::OsError;
use os_db::QaReport;
use os_db::rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::{SqliteScheduler, invalid_column, rows};
use crate::{
    CanaryPolicy, CanaryRunSample, QaCheckCode, QaGateReport, QaRubricConfig, QaVerdict,
    SopCanaryGuard, VideoQaMetrics, evaluate_qa_gate,
};

/// Scope of one measured project/run. Its pinned SOP revision lives in rubric_json
/// since the 0002 foreign key refers to the method as a whole.
pub struct QaRun<'a> {
    pub run_id: &'a str,
    pub account_id: Option<&'a str>,
    pub method_id: &'a str,
    pub method_version: i64,
}

#[derive(Serialize, Deserialize)]
struct StoredRubric {
    method_version: i64,
    metrics: VideoQaMetrics,
    #[serde(flatten)]
    report: QaGateReport,
}

impl SqliteScheduler {
    /// Evaluate measured evidence and append its report. Replaying the same report ID
    /// with identical evidence is idempotent, including across process restarts.
    pub fn record_qa(
        &self,
        id: &str,
        run: &QaRun<'_>,
        metrics: &VideoQaMetrics,
        now_ms: i64,
    ) -> Result<QaGateReport, OsError> {
        if [id, run.run_id, metrics.deliverable_id.as_str()]
            .iter()
            .any(|s| s.trim().is_empty())
        {
            return Err(OsError::InvalidArgument(
                "QA requires report, run and deliverable IDs".into(),
            ));
        }
        let head = self
            .db
            .sop_method(run.method_id)?
            .ok_or_else(|| OsError::NotFound(format!("SOP {}", run.method_id)))?;
        let snapshot = self
            .db
            .sop_method_version(run.method_id, run.method_version)?;
        if run.method_version != head.version && snapshot.is_none() {
            return Err(OsError::NotFound(format!(
                "SOP {} v{}",
                run.method_id, run.method_version
            )));
        }
        let mut metrics = metrics.clone();
        metrics.is_new_method_trial |= snapshot.is_some_and(|v| v.canary_state == "canary");
        let rubric = StoredRubric {
            method_version: run.method_version,
            report: evaluate_qa_gate(&metrics),
            metrics,
        };
        let row = QaReport {
            report_id: id.into(),
            run_id: run.run_id.into(),
            method_id: Some(run.method_id.into()),
            account_id: run.account_id.map(str::to_owned),
            score: f64::from(rubric.report.score),
            verdict: rubric.report.verdict.as_str().into(),
            rubric_json: serde_json::to_string(&rubric)
                .map_err(|e| OsError::InvalidArgument(e.to_string()))?,
            created_at: now_ms,
        };
        if let Err(error) = self.db.insert_qa_report(&row) {
            let Some(existing) = self.db.qa_report(id)? else {
                return Err(error.into());
            };
            if (QaReport {
                created_at: existing.created_at,
                ..row
            }) != existing
            {
                return Err(OsError::Conflict(format!(
                    "QA report {id} already has different evidence"
                )));
            }
        }
        Ok(rubric.report)
    }

    pub fn latest_qa_report(&self, run: &QaRun<'_>) -> Result<Option<QaGateReport>, OsError> {
        Ok(self.db.with_conn(|conn| {
            Ok(conn
                .query_row(
                    "SELECT rubric_json FROM qa_reports WHERE run_id=?1 AND method_id=?2
             AND json_extract(rubric_json,'$.method_version')=?3 AND (?4 IS NULL OR account_id=?4)
             ORDER BY created_at DESC, rowid DESC LIMIT 1",
                    params![
                        run.run_id,
                        run.method_id,
                        run.method_version,
                        run.account_id
                    ],
                    |row| {
                        let raw: String = row.get("rubric_json")?;
                        serde_json::from_str(&raw)
                            .map_err(|e| invalid_column(row, "rubric_json", e))
                    },
                )
                .optional()?)
        })?)
    }

    /// Replay the latest observation for each trial run in order, stopping at the
    /// guard's terminal recommendation. Governance owns publication of immutable SOPs.
    pub fn canary_outcome(
        &self,
        method: &str,
        baseline_version: i64,
        canary_version: i64,
        policy: CanaryPolicy,
        target_accounts: &[String],
    ) -> Result<SopCanaryGuard, OsError> {
        let samples = self.db.with_conn(|conn| {
            Ok(rows(
                conn,
                "WITH trials AS (
                SELECT *, rowid AS recorded_order, row_number() OVER (
                    PARTITION BY run_id, account_id ORDER BY created_at DESC, rowid DESC
                ) AS revision FROM qa_reports
                WHERE method_id=?1 AND json_extract(rubric_json,'$.method_version')=?2
                  AND json_extract(rubric_json,'$.metrics.is_new_method_trial')=1
            ) SELECT * FROM trials WHERE revision=1 ORDER BY created_at, recorded_order",
                params![method, canary_version],
                |row| {
                    let raw: String = row.get("rubric_json")?;
                    let report: QaGateReport = serde_json::from_str(&raw)
                        .map_err(|e| invalid_column(row, "rubric_json", e))?;
                    // A technically clean trial still requires CEO approval for release.
                    let passed = report.score >= QaRubricConfig::default().pass_score_threshold
                        && report
                            .failure_reasons
                            .iter()
                            .all(|r| r.code == QaCheckCode::NewMethodTrialRequiresCeo);
                    Ok(CanaryRunSample {
                        deliverable_id: report.deliverable_id,
                        account_id: row
                            .get::<_, Option<String>>("account_id")?
                            .unwrap_or_default(),
                        qa_score: report.score,
                        passed,
                        recorded_at_ms: row.get("created_at")?,
                    })
                },
            )?)
        })?;
        let mut guard = SopCanaryGuard::new(method, baseline_version, canary_version, policy, 0)
            .with_target_accounts(target_accounts.to_vec());
        for sample in samples {
            if guard.applies_to_account(&sample.account_id) {
                guard.record_outcome(sample);
            }
        }
        Ok(guard)
    }
}

impl QaVerdict {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::NeedsRevision => "needs_revision",
            Self::EscalateCeo => "escalate_ceo",
        }
    }
}
