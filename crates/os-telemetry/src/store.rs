//! SQLite-backed telemetry ledger.
//!
//! LLM calls deduplicate by `dedupe_key`. Media jobs update by `job_id` while
//! retaining terminal `ambiguous` status. Quota cycles are keyed by their reset
//! boundary, and observations deduplicate by cycle and timestamp.
//!
//! Cost attribution is aggregated at the four CFO levels:
//! `company -> studio -> workspace -> deliverable`, with output and reasoning
//! tokens kept as separate SQL sums.

mod attribution;
pub use attribution::{
    AttributionBucket, AttributionSummary, CostAttributionBucket, CostAttributionSummary,
};

use crate::quota::{RESET_MATCH_TOLERANCE_MS, WEEK_MS};
use crate::{
    CallPurpose, CostSource, LlmCallTelemetry, MediaJobTelemetry, QuotaWindow, TelemetryStore,
};
use async_trait::async_trait;
use os_core::OsError;
use os_db::rusqlite::{Connection, OptionalExtension, params};
use os_db::{DbConfig, DbError, OsDb};
use std::path::Path;

/// SQLite ledger shared by native and CLI tracks. The persisted dedupe key identifies one billed call.
#[derive(Clone)]
pub struct SqliteTelemetryStore {
    pub db: OsDb,
}

impl SqliteTelemetryStore {
    pub fn new(db: OsDb) -> Self {
        Self { db }
    }

    pub fn from_db(db: OsDb) -> Self {
        Self::new(db)
    }

    pub fn db(&self) -> &OsDb {
        &self.db
    }

    pub fn open(path: impl AsRef<Path>) -> Result<Self, OsError> {
        let db = OsDb::open(&DbConfig::file(path)).map_err(OsError::from)?;
        Ok(Self { db })
    }

    pub fn open_in_memory() -> Result<Self, OsError> {
        let db = OsDb::open_in_memory().map_err(OsError::from)?;
        Ok(Self { db })
    }

    pub fn record_llm_call_sync(&self, call: &LlmCallTelemetry) -> Result<(), OsError> {
        let context_json = llm_context_json(call)?;
        self.db
            .with_conn(|conn| write_llm_call(conn, call, context_json))
            .map_err(OsError::from)
    }

    pub fn record_media_job_sync(&self, job: &MediaJobTelemetry) -> Result<(), OsError> {
        self.db
            .with_conn(|conn| write_media_job(conn, job))
            .map_err(OsError::from)
    }

    /// Idempotently records a quota poll, freezing the prior cycle when the
    /// reset boundary moves. A new cycle starts at the old `resets_at_ms`.
    pub fn record_quota_observation_sync(
        &self,
        window: &QuotaWindow,
        observed_at_ms: i64,
    ) -> Result<(), OsError> {
        validate_quota_window(window)?;
        self.db
            .with_conn(|conn| write_quota_observation(conn, window, observed_at_ms))
            .map_err(OsError::from)
    }
}

impl From<OsDb> for SqliteTelemetryStore {
    fn from(db: OsDb) -> Self {
        Self::new(db)
    }
}

#[async_trait]
impl TelemetryStore for SqliteTelemetryStore {
    async fn record_llm_call(&self, call: LlmCallTelemetry) -> Result<(), OsError> {
        let context_json = llm_context_json(&call)?;
        self.db
            .run(move |conn| write_llm_call(conn, &call, context_json))
            .await
            .map_err(OsError::from)
    }

    async fn record_media_job(&self, job: MediaJobTelemetry) -> Result<(), OsError> {
        self.db
            .run(move |conn| write_media_job(conn, &job))
            .await
            .map_err(OsError::from)
    }

    async fn record_quota_observation(
        &self,
        window: QuotaWindow,
        observed_at_ms: i64,
    ) -> Result<(), OsError> {
        validate_quota_window(&window)?;
        self.db
            .run(move |conn| write_quota_observation(conn, &window, observed_at_ms))
            .await
            .map_err(OsError::from)
    }
}

fn llm_context_json(call: &LlmCallTelemetry) -> Result<Option<String>, OsError> {
    call.context
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|error| OsError::InvalidArgument(error.to_string()))
}

fn write_llm_call(
    conn: &Connection,
    call: &LlmCallTelemetry,
    context_json: Option<String>,
) -> Result<(), DbError> {
    let tx = conn.unchecked_transaction()?;
    ensure_workspace(&tx, &call.workspace_id, &call.studio_id, call.created_at_ms)?;
    ensure_thread(
        &tx,
        &call.thread_id,
        &call.workspace_id,
        &call.studio_id,
        call.created_at_ms,
    )?;
    tx.execute(
        "INSERT OR IGNORE INTO telemetry_llm_calls (
            id, dedupe_key, workspace_id, studio_id, thread_id, parent_thread_id,
            deliverable_id, workflow_phase, purpose, track_kind, pool_id, endpoint_id,
            model, input_tokens, cache_read_tokens, cache_write_tokens, output_tokens,
            reasoning_tokens, ttft_ms, stream_duration_ms, stream_tok_per_sec,
            context_json, cost_usd, cost_source, created_at_ms
        ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15,
            ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25
        )",
        params![
            call.id,
            call.dedupe_key,
            call.workspace_id,
            call.studio_id,
            call.thread_id,
            call.parent_thread_id,
            call.deliverable_id,
            call.workflow_phase,
            purpose_str(&call.purpose),
            call.track_kind,
            call.pool_id,
            call.endpoint_id,
            call.model,
            to_i64(call.input_tokens),
            to_i64(call.cache_read_tokens),
            to_i64(call.cache_write_tokens),
            to_i64(call.output_tokens),
            to_i64(call.reasoning_tokens),
            call.ttft_ms.map(to_i64),
            call.stream_duration_ms.map(to_i64),
            call.stream_tok_per_sec,
            context_json,
            call.cost_usd,
            cost_source_str(&call.cost_source),
            call.created_at_ms,
        ],
    )?;
    tx.commit()?;
    Ok(())
}

fn write_media_job(conn: &Connection, job: &MediaJobTelemetry) -> Result<(), DbError> {
    let tx = conn.unchecked_transaction()?;
    ensure_workspace(&tx, &job.workspace_id, &job.studio_id, job.created_at_ms)?;
    if let Some(thread_id) = job.thread_id.as_deref() {
        ensure_thread(
            &tx,
            thread_id,
            &job.workspace_id,
            &job.studio_id,
            job.created_at_ms,
        )?;
    }
    tx.execute(
        "INSERT INTO telemetry_media_jobs (
            job_id, workspace_id, studio_id, thread_id, deliverable_id, node_id,
            pack, operation, pool_id, endpoint_id, driver_id, model, status,
            duration_ms, cost_usd, output_rel_path, created_at_ms, finished_at_ms
        ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15,
            ?16, ?17, ?18
        )
        ON CONFLICT(job_id) DO UPDATE SET
            status = CASE WHEN telemetry_media_jobs.status = 'ambiguous'
                          THEN telemetry_media_jobs.status ELSE excluded.status END,
            duration_ms = COALESCE(excluded.duration_ms, telemetry_media_jobs.duration_ms),
            cost_usd = COALESCE(excluded.cost_usd, telemetry_media_jobs.cost_usd),
            output_rel_path = COALESCE(excluded.output_rel_path, telemetry_media_jobs.output_rel_path),
            finished_at_ms = COALESCE(excluded.finished_at_ms, telemetry_media_jobs.finished_at_ms),
            model = COALESCE(excluded.model, telemetry_media_jobs.model)",
        params![
            job.job_id,
            job.workspace_id,
            job.studio_id,
            job.thread_id,
            job.deliverable_id,
            job.node_id,
            job.pack,
            job.operation,
            job.pool_id,
            job.endpoint_id,
            job.driver_id,
            job.model,
            job.status,
            job.duration_ms.map(to_i64),
            job.cost_usd,
            job.output_rel_path,
            job.created_at_ms,
            job.finished_at_ms,
        ],
    )?;
    tx.commit()?;
    Ok(())
}

fn validate_quota_window(window: &QuotaWindow) -> Result<(), OsError> {
    if window.pool_id.trim().is_empty()
        || window.endpoint_id.trim().is_empty()
        || window.window_kind.trim().is_empty()
    {
        return Err(OsError::InvalidArgument(
            "quota pool, endpoint and window_kind are required".to_string(),
        ));
    }
    Ok(())
}

fn write_quota_observation(
    conn: &Connection,
    window: &QuotaWindow,
    observed_at_ms: i64,
) -> Result<(), DbError> {
    let used = (1.0 - window.remaining_fraction).clamp(0.0, 1.0);
    let requested_reset = window.resets_at_ms;
    let tx = conn.unchecked_transaction()?;
    let latest: Option<(String, i64, i64)> = tx
        .query_row(
            "SELECT id, resets_at_ms, frozen FROM quota_cycles
             WHERE pool_id = ?1 AND endpoint_id = ?2 AND window_kind = ?3
             ORDER BY resets_at_ms DESC LIMIT 1",
            params![window.pool_id, window.endpoint_id, window.window_kind],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            },
        )
        .optional()?;

    let (cycle_id, cycle_start, resets_at_ms) = if let Some((id, old_reset, frozen)) = latest {
        let reset_changed = requested_reset.map_or(false, |reset| {
            reset > old_reset.saturating_add(RESET_MATCH_TOLERANCE_MS)
        });
        let reset_passed = requested_reset
            .map(|_| observed_at_ms >= old_reset)
            .unwrap_or(false);
        if reset_changed || (reset_passed && frozen == 0) {
            tx.execute(
                "UPDATE quota_cycles
                 SET frozen = 1, ended_at_ms = COALESCE(ended_at_ms, ?2)
                 WHERE id = ?1 AND ended_at_ms IS NULL",
                params![id, old_reset],
            )?;
            let next_reset = requested_reset
                .filter(|reset| *reset > old_reset)
                .unwrap_or_else(|| {
                    observed_at_ms.saturating_add(window_length_ms(&window.window_kind))
                });
            let next_id = quota_cycle_id(
                &window.pool_id,
                &window.endpoint_id,
                &window.window_kind,
                next_reset,
            );
            insert_quota_cycle(&tx, &next_id, window, Some(old_reset), next_reset, used)?;
            (next_id, Some(old_reset), next_reset)
        } else {
            // Reuse the same cycle. A frozen row with the same reset
            // remains the owner of late observations at that boundary.
            (id, None, old_reset)
        }
    } else {
        let reset = requested_reset.unwrap_or_else(|| {
            observed_at_ms.saturating_add(window_length_ms(&window.window_kind))
        });
        let next_id = quota_cycle_id(
            &window.pool_id,
            &window.endpoint_id,
            &window.window_kind,
            reset,
        );
        let start = default_cycle_start(&window.window_kind, reset);
        insert_quota_cycle(&tx, &next_id, window, start, reset, used)?;
        (next_id, start, reset)
    };

    tx.execute(
        "UPDATE quota_cycles
         SET peak_used_fraction =
             CASE WHEN peak_used_fraction < ?2 THEN ?2 ELSE peak_used_fraction END
         WHERE id = ?1",
        params![cycle_id, used],
    )?;
    let _ = cycle_start;
    let _ = resets_at_ms;

    tx.execute(
        "INSERT OR IGNORE INTO quota_observations
            (cycle_id, observed_at_ms, used_fraction, is_saturated)
         VALUES (?1, ?2, ?3, ?4)",
        params![
            cycle_id,
            observed_at_ms,
            used,
            if used >= 1.0 { 1i64 } else { 0i64 }
        ],
    )?;
    tx.commit()?;
    Ok(())
}

fn ensure_workspace(
    conn: &Connection,
    workspace_id: &str,
    studio_id: &str,
    now_ms: i64,
) -> Result<(), DbError> {
    conn.execute(
        "INSERT OR IGNORE INTO workspaces
            (id, studio_id, root_path, display_name, fingerprint, created_at_ms, last_opened_ms)
         VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?5)",
        params![
            workspace_id,
            studio_id,
            format!("telemetry://workspace/{workspace_id}"),
            workspace_id,
            now_ms
        ],
    )?;
    Ok(())
}

fn ensure_thread(
    conn: &Connection,
    thread_id: &str,
    workspace_id: &str,
    studio_id: &str,
    now_ms: i64,
) -> Result<(), DbError> {
    conn.execute(
        "INSERT OR IGNORE INTO threads
            (id, workspace_id, studio_id, parent_thread_id, role_id, title, active_leaf_id,
             track_json, ext_session_id, isolation_ref, status, archived, created_at_ms, updated_at_ms)
         VALUES (?1, ?2, ?3, NULL, 'telemetry', 'Telemetry', NULL, '{}', NULL, NULL, 'idle', 0, ?4, ?4)",
        params![thread_id, workspace_id, studio_id, now_ms],
    )?;
    Ok(())
}

fn insert_quota_cycle(
    conn: &Connection,
    id: &str,
    window: &QuotaWindow,
    cycle_start_ms: Option<i64>,
    resets_at_ms: i64,
    used: f64,
) -> Result<(), DbError> {
    conn.execute(
        "INSERT OR IGNORE INTO quota_cycles
            (id, pool_id, endpoint_id, window_kind, cycle_start_ms, resets_at_ms, ended_at_ms,
             peak_used_fraction, external_used_fraction, implied_value_usd, frozen)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7, 0, NULL, 0)",
        params![
            id,
            window.pool_id,
            window.endpoint_id,
            window.window_kind,
            cycle_start_ms,
            resets_at_ms,
            used
        ],
    )?;
    Ok(())
}

fn quota_cycle_id(pool: &str, endpoint: &str, kind: &str, resets_at_ms: i64) -> String {
    format!("cycle:{pool}:{endpoint}:{kind}:{resets_at_ms}")
}

fn default_cycle_start(window_kind: &str, resets_at_ms: i64) -> Option<i64> {
    const FIVE_HOUR_MS: i64 = 5 * 60 * 60 * 1_000;
    match window_kind {
        "weekly" => Some(resets_at_ms.saturating_sub(WEEK_MS)),
        "five_hour" | "5h" => Some(resets_at_ms.saturating_sub(FIVE_HOUR_MS)),
        _ => None,
    }
}

fn window_length_ms(window_kind: &str) -> i64 {
    const FIVE_HOUR_MS: i64 = 5 * 60 * 60 * 1_000;
    match window_kind {
        "five_hour" | "5h" => FIVE_HOUR_MS,
        _ => WEEK_MS,
    }
}

fn purpose_str(purpose: &CallPurpose) -> &'static str {
    match purpose {
        CallPurpose::Main => "main",
        CallPurpose::Subagent => "subagent",
        CallPurpose::Prefill => "prefill",
        CallPurpose::Compaction => "compaction",
    }
}

fn cost_source_str(source: &CostSource) -> &'static str {
    match source {
        CostSource::PoolOverride => "pool_override",
        CostSource::ListPrice => "list_price",
        CostSource::ProviderHeader => "provider_header",
        CostSource::Unknown => "unknown",
    }
}

fn to_i64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn from_i64(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

#[cfg(test)]
mod tests;
