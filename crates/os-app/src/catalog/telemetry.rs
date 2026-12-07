use os_db::{
    OsDb,
    rusqlite::{Connection, params},
};
use os_telemetry::{MediaJobTelemetry, QuotaCycleSnapshot};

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
                    COALESCE(SUM(reasoning_tokens),0), COALESCE(SUM(cost_usd),0.0),
                    COUNT(*) FILTER (WHERE cost_usd IS NULL OR cost_source='unknown')
             FROM telemetry_llm_calls WHERE ?1 IS NULL OR thread_id=?1)
         CROSS JOIN
            (SELECT COUNT(*), COALESCE(SUM(cost_usd),0.0), COUNT(*) FILTER (WHERE status='ambiguous'),
                    COUNT(*) FILTER (WHERE cost_usd IS NULL)
             FROM telemetry_media_jobs WHERE ?1 IS NULL OR thread_id=?1)",
        [thread_id],
        |row| {
            let count = |col| {
                row.get::<_, i64>(col)
                    .map(|n| u64::try_from(n.max(0)).unwrap_or(u64::MAX))
            };
            let llm_cost = row.get(6)?;
            let unknown_llm = count(7)?;
            let media_cost = row.get(9)?;
            let unknown_media = count(11)?;
            let unknown_cost_calls = unknown_llm.saturating_add(unknown_media);
            Ok((
                SessionTelemetry {
                    session_llm_call_count: count(0)?,
                    session_media_job_count: count(8)?,
                    session_input_tokens: count(1)?,
                    session_cache_read_tokens: count(2)?,
                    session_cache_write_tokens: count(3)?,
                    session_output_tokens: count(4)?,
                    session_reasoning_tokens: count(5)?,
                    session_llm_cost_usd: llm_cost,
                    session_media_cost_usd: media_cost,
                    session_cost_usd: llm_cost + media_cost,
                    cost_known: unknown_cost_calls == 0,
                    unknown_cost_calls,
                },
                count(10)?,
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
            cost_known: company.cost_known,
            unknown_cost_calls: company.unknown_cost_calls,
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

    /// IPC #57: `list_recent_media_jobs`
    pub async fn list_recent_media_jobs(
        &self,
        workspace_id: Option<&str>,
        limit: Option<u32>,
    ) -> Result<Vec<MediaJobTelemetry>, AppError> {
        let db = self.db.clone();
        let ws = workspace_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let lim = i64::from(limit.unwrap_or(50).clamp(1, 500));
        tokio::task::spawn_blocking(move || {
            db.with_conn(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT job_id, workspace_id, studio_id, thread_id, deliverable_id, node_id,
                            pack, operation, pool_id, endpoint_id, driver_id, model, status,
                            duration_ms, cost_usd, output_rel_path, created_at_ms, finished_at_ms
                     FROM telemetry_media_jobs
                     WHERE ?1 IS NULL OR workspace_id = ?1
                     ORDER BY created_at_ms DESC, job_id DESC
                     LIMIT ?2",
                )?;
                let rows = stmt.query_map(params![ws.as_deref(), lim], |row| {
                    let duration: Option<i64> = row.get(13)?;
                    Ok(MediaJobTelemetry {
                        job_id: row.get(0)?,
                        workspace_id: row.get(1)?,
                        studio_id: row.get(2)?,
                        thread_id: row.get(3)?,
                        deliverable_id: row.get(4)?,
                        node_id: row.get(5)?,
                        pack: row.get(6)?,
                        operation: row.get(7)?,
                        pool_id: row.get(8)?,
                        endpoint_id: row.get(9)?,
                        driver_id: row.get(10)?,
                        model: row.get(11)?,
                        status: row.get(12)?,
                        duration_ms: duration.map(|d| u64::try_from(d.max(0)).unwrap_or(0)),
                        cost_usd: row.get(14)?,
                        output_rel_path: row.get(15)?,
                        created_at_ms: row.get(16)?,
                        finished_at_ms: row.get(17)?,
                    })
                })?;
                Ok(rows.collect::<Result<Vec<_>, _>>()?)
            })
        })
        .await
        .map_err(|e| AppError::Runtime(format!("list recent media jobs failed: {e}")))?
        .map_err(AppError::from)
    }
}
