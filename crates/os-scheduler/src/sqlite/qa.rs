//! Persist QA evidence and replay the latest observation for each pinned canary trial.

use os_core::OsError;
use os_db::QaReport;
use os_db::rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

use super::{SqliteScheduler, invalid_column, rows};
use crate::{
    CanaryPolicy, CanaryRunSample, CanaryStatus, QaCheckCode, QaGateReport, QaRubricConfig,
    QaVerdict, SopCanaryGuard, VideoQaMetrics, evaluate_qa_gate,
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
        let keys = serde_json::json!([[method, canary_version]]).to_string();
        let samples = self.db.with_conn(|conn| trial_samples(conn, &keys))?;
        let targets: HashSet<_> = target_accounts.iter().map(String::as_str).collect();
        let mut guard = SopCanaryGuard::new(method, baseline_version, canary_version, policy, 0)
            .with_target_accounts(target_accounts.to_vec());
        for row in samples {
            if guard.status != CanaryStatus::Active {
                break;
            }
            let sample = row.sample;
            if targets.is_empty() || targets.contains(sample.account_id.as_str()) {
                guard.record_outcome(sample);
            }
        }
        Ok(guard)
    }

    /// Count each run ID once across launch records and QA evidence, within one read snapshot.
    /// A terminal guard has no remaining trial allowance and is omitted from the catalog.
    pub fn active_canary_trials(
        &self,
        candidates: &[(String, i64, i64)],
    ) -> Result<HashMap<(String, i64), u32>, OsError> {
        if candidates.is_empty() {
            return Ok(HashMap::new());
        }
        let mut guards: HashMap<_, _> = candidates
            .iter()
            .map(|(id, baseline, version)| {
                let guard =
                    SopCanaryGuard::new(id, *baseline, *version, CanaryPolicy::default(), 0);
                ((id.clone(), *version), (guard, HashSet::<String>::new()))
            })
            .collect();
        Ok(self.db.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let keys = serde_json::json!(guards.keys().collect::<Vec<_>>()).to_string();
            for row in trial_samples(&tx, &keys)? {
                if let Some((guard, runs)) = guards.get_mut(&row.revision)
                    && guard.status == CanaryStatus::Active
                {
                    runs.insert(row.run_id);
                    guard.record_outcome(row.sample);
                }
            }
            guards.retain(|_, (guard, _)| guard.status == CanaryStatus::Active);
            if !guards.is_empty() {
                let active = serde_json::json!(guards.keys().collect::<Vec<_>>()).to_string();
                let sql = format!(
                    "{WANTED_TRIALS}
                    SELECT r.method_id, r.version, r.id FROM wanted w
                    JOIN playbook_runs r ON r.method_id=w.method AND r.version=w.version"
                );
                let mut launches = tx.prepare_cached(&sql)?;
                let mut rows = launches.query([&active])?;
                while let Some(row) = rows.next()? {
                    let revision = (row.get(0)?, row.get(1)?);
                    if let Some((_, runs)) = guards.get_mut(&revision) {
                        runs.insert(row.get(2)?);
                    }
                }
            }
            tx.commit()?;
            Ok(guards
                .into_iter()
                .map(|(key, (guard, runs))| {
                    let count = u32::try_from(runs.len())
                        .unwrap_or(u32::MAX)
                        .max(guard.trial_run_count);
                    (key, guard.policy.min_trial_runs.saturating_sub(count))
                })
                .collect())
        })?)
    }
}

struct TrialSample {
    revision: (String, i64),
    run_id: String,
    sample: CanaryRunSample,
}

const WANTED_TRIALS: &str = "WITH wanted(method,version) AS (
    SELECT json_extract(value,'$[0]'), json_extract(value,'$[1]') FROM json_each(?1)
)";

fn trial_samples(
    conn: &os_db::rusqlite::Connection,
    keys: &str,
) -> Result<Vec<TrialSample>, os_db::DbError> {
    let sql = format!(
        "{WANTED_TRIALS}, trials AS (
        SELECT q.*, w.version, q.rowid AS recorded_order, row_number() OVER (
            PARTITION BY w.method, w.version, q.run_id, q.account_id
            ORDER BY q.created_at DESC, q.rowid DESC) AS revision
        FROM wanted w JOIN qa_reports q ON q.method_id=w.method
        WHERE json_extract(q.rubric_json,'$.method_version')=w.version
            AND json_extract(q.rubric_json,'$.metrics.is_new_method_trial')=1
    ) SELECT * FROM trials WHERE revision=1 ORDER BY created_at, recorded_order"
    );
    Ok(rows(conn, &sql, [keys], |row| {
        let raw: String = row.get("rubric_json")?;
        let report: QaGateReport =
            serde_json::from_str(&raw).map_err(|e| invalid_column(row, "rubric_json", e))?;
        let passed = report.score >= QaRubricConfig::default().pass_score_threshold
            && report
                .failure_reasons
                .iter()
                .all(|r| r.code == QaCheckCode::NewMethodTrialRequiresCeo);
        Ok(TrialSample {
            revision: (row.get("method_id")?, row.get("version")?),
            run_id: row.get("run_id")?,
            sample: CanaryRunSample {
                deliverable_id: report.deliverable_id,
                account_id: row
                    .get::<_, Option<String>>("account_id")?
                    .unwrap_or_default(),
                qa_score: report.score,
                passed,
                recorded_at_ms: row.get("created_at")?,
            },
        })
    })?)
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
