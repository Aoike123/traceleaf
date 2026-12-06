use crate::{DbError, LlmCall, MediaJob, OsDb, QuotaCycle, QuotaObservation};
use rusqlite::params;

impl OsDb {
    lookup!(llm_call, LlmCall, id: &str);

    /// Return false only for a repeated dedupe key. Other constraint errors propagate.
    pub fn insert_deduped(&self, call: &LlmCall) -> Result<bool, DbError> {
        self.with_conn(|conn| Ok(call.write(conn, "ON CONFLICT(dedupe_key) DO NOTHING")? == 1))
    }

    lookup!(media_job, MediaJob, job_id: &str);
    pub fn save_media_job(&self, job: &MediaJob) -> Result<(), DbError> {
        self.with_conn(|conn| {
            job.write(conn, "ON CONFLICT(job_id) DO UPDATE SET status=excluded.status,
                duration_ms=excluded.duration_ms, cost_usd=excluded.cost_usd, output_rel_path=excluded.output_rel_path,
                finished_at_ms=excluded.finished_at_ms")?;
            Ok(())
        })
    }

    lookup!(quota_cycle, QuotaCycle, id: &str);
    pub fn save_quota_cycle(&self, cycle: &QuotaCycle) -> Result<(), DbError> {
        self.with_conn(|conn| {
            cycle.write(conn, "ON CONFLICT(id) DO UPDATE SET cycle_start_ms=excluded.cycle_start_ms,
                resets_at_ms=excluded.resets_at_ms, ended_at_ms=excluded.ended_at_ms, peak_used_fraction=excluded.peak_used_fraction,
                external_used_fraction=excluded.external_used_fraction, implied_value_usd=excluded.implied_value_usd,
                calibration_json=excluded.calibration_json, frozen=excluded.frozen")?;
            Ok(())
        })
    }

    lookup!(quota_observation, QuotaObservation, id: i64);
    insert!(insert_quota_observation, QuotaObservation);

    pub fn append_quota_observation(
        &self,
        cycle_id: &str,
        observed_at_ms: i64,
        used_fraction: f64,
        is_saturated: bool,
    ) -> Result<i64, DbError> {
        self.with_conn(|conn| {
            Ok(conn.query_row(
                "INSERT INTO quota_observations(cycle_id,observed_at_ms,used_fraction,is_saturated)
             VALUES (?1,?2,?3,?4) RETURNING id",
                params![cycle_id, observed_at_ms, used_fraction, is_saturated],
                |r| r.get(0),
            )?)
        })
    }
}
