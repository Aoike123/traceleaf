use os_db::{OsDb, rusqlite::Connection};
use os_telemetry::QuotaCycleSnapshot;

use crate::{
    MeridianApp,
    dto::{SessionTelemetry, TelemetryOverview},
    error::AppError,
};

fn ledger_totals(
    conn: &Connection,
    thread_id: Option<&str>,
) -> os_db::rusqlite::Result<(SessionTelemetry, u64)> {
    conn.query_row(
        "SELECT * FROM
            (SELECT COUNT(*), COALESCE(SUM(input_tokens),0), COALESCE(SUM(cache_read_tokens),0),
                    COALESCE(SUM(cache_write_tokens),0), COALESCE(SUM(output_tokens),0),
                    COALESCE(SUM(reasoning_tokens),0), COALESCE(SUM(cost_usd),0.0)
             FROM telemetry_llm_calls WHERE ?1 IS NULL OR thread_id=?1)
         CROSS JOIN
            (SELECT COUNT(*), COALESCE(SUM(cost_usd),0.0), COUNT(*) FILTER (WHERE status='ambiguous')
             FROM telemetry_media_jobs WHERE ?1 IS NULL OR thread_id=?1)",
        [thread_id],
        |row| {
            let count = |col| {
                row.get::<_, i64>(col)
                    .map(|n| u64::try_from(n.max(0)).unwrap_or(u64::MAX))
            };
            let llm_cost = row.get(6)?;
            let media_cost = row.get(8)?;
            Ok((
                SessionTelemetry {
                    session_llm_call_count: count(0)?,
                    session_media_job_count: count(7)?,
                    session_input_tokens: count(1)?,
                    session_cache_read_tokens: count(2)?,
                    session_cache_write_tokens: count(3)?,
                    session_output_tokens: count(4)?,
                    session_reasoning_tokens: count(5)?,
                    session_llm_cost_usd: llm_cost,
                    session_media_cost_usd: media_cost,
                    session_cost_usd: llm_cost + media_cost,
                },
                count(9)?,
            ))
        },
    )
}

fn telemetry_overview_sync(
    db: &OsDb,
    thread_id: Option<&str>,
) -> Result<TelemetryOverview, os_db::DbError> {
    db.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        let (company, ambiguous_media_jobs) = ledger_totals(&tx, None)?;
        let session = thread_id
            .map(|id| ledger_totals(&tx, Some(id)).map(|t| t.0))
            .transpose()?;

        let cycles = tx
            .prepare(
                "SELECT id, pool_id, endpoint_id, window_kind, cycle_start_ms, resets_at_ms, ended_at_ms,
                        peak_used_fraction, external_used_fraction, implied_value_usd, frozen
                 FROM quota_cycles ORDER BY resets_at_ms DESC",
            )?
            .query_map([], |row| {
                let frozen_i: i64 = row.get(10)?;
                Ok(QuotaCycleSnapshot {
                    id: row.get(0)?,
                    pool_id: row.get(1)?,
                    endpoint_id: row.get(2)?,
                    window_kind: row.get(3)?,
                    cycle_start_ms: row.get(4)?,
                    resets_at_ms: row.get(5)?,
                    ended_at_ms: row.get(6)?,
                    peak_used_fraction: row.get(7)?,
                    external_used_fraction: row.get(8)?,
                    implied_value_usd: row.get(9)?,
                    frozen: frozen_i != 0,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        tx.commit()?;

        Ok(TelemetryOverview {
            llm_call_count: company.session_llm_call_count,
            media_job_count: company.session_media_job_count,
            total_input_tokens: company.session_input_tokens,
            total_cache_read_tokens: company.session_cache_read_tokens,
            total_cache_write_tokens: company.session_cache_write_tokens,
            total_output_tokens: company.session_output_tokens,
            total_reasoning_tokens: company.session_reasoning_tokens,
            total_llm_cost_usd: company.session_llm_cost_usd,
            total_media_cost_usd: company.session_media_cost_usd,
            total_cost_usd: company.session_cost_usd,
            ambiguous_media_jobs,
            session_thread_id: thread_id.map(str::to_owned),
            session,
            quota_cycles: cycles,
        })
    })
}

impl MeridianApp {
    pub async fn get_telemetry_overview(
        &self,
        thread_id: Option<&str>,
    ) -> Result<TelemetryOverview, AppError> {
        let db = self.db.clone();
        let tid = thread_id.map(str::to_owned);
        tokio::task::spawn_blocking(move || telemetry_overview_sync(&db, tid.as_deref()))
            .await
            .map_err(|e| AppError::Runtime(format!("telemetry query failed: {e}")))?
            .map_err(AppError::from)
    }
}
