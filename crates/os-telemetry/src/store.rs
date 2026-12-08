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

use crate::quota::{
    RESET_MATCH_TOLERANCE_MS, cycle_id as quota_cycle_id, default_cycle_start, window_length_ms,
};
use crate::{
    CallPurpose, CostSource, LlmCallTelemetry, MediaJobTelemetry, QuotaWindow, TelemetryStore,
    clamp_unit_fraction,
};
use async_trait::async_trait;
use os_core::OsError;
use os_db::rusqlite::{Connection, params};
use os_db::{DbConfig, DbError, OsDb};
use std::path::Path;

/// SQLite ledger shared by native and CLI tracks. The persisted dedupe key identifies one billed call.
#[derive(Clone)]
pub struct SqliteTelemetryStore {
    db: OsDb,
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
        self.record_llm_call_sync_outcome(call).map(|_| ())
    }

    /// Records an LLM call and returns `true` if a new row was inserted or `false` if deduplicated.
    ///
    /// # Errors
    ///
    /// Returns [`OsError::InvalidArgument`] on invalid inputs or [`OsError::Storage`] on SQLite
    /// errors (including primary-key `id` collisions with a different `dedupe_key`).
    pub fn record_llm_call_sync_outcome(&self, call: &LlmCallTelemetry) -> Result<bool, OsError> {
        validate_llm_call(call)?;
        let context_json = llm_context_json(call)?;
        self.db
            .with_conn(|conn| write_llm_call(conn, call, context_json))
            .map_err(OsError::from)
    }

    /// Async variant of [`Self::record_llm_call_sync_outcome`].
    ///
    /// # Errors
    ///
    /// Returns [`OsError::InvalidArgument`] on invalid inputs or [`OsError::Storage`] on SQLite errors.
    pub async fn record_llm_call_outcome(&self, call: LlmCallTelemetry) -> Result<bool, OsError> {
        validate_llm_call(&call)?;
        let context_json = llm_context_json(&call)?;
        self.db
            .run(move |conn| write_llm_call(conn, &call, context_json))
            .await
            .map_err(OsError::from)
    }

    pub fn record_media_job_sync(&self, job: &MediaJobTelemetry) -> Result<(), OsError> {
        validate_media_job(job)?;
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
        self.record_llm_call_outcome(call).await.map(|_| ())
    }

    async fn record_media_job(&self, job: MediaJobTelemetry) -> Result<(), OsError> {
        validate_media_job(&job)?;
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
) -> Result<bool, DbError> {
    let tx = conn.unchecked_transaction()?;
    ensure_workspace(&tx, &call.workspace_id, &call.studio_id, call.created_at_ms)?;
    ensure_thread(
        &tx,
        &call.thread_id,
        &call.workspace_id,
        &call.studio_id,
        call.created_at_ms,
    )?;
    let changed = tx.execute(
        "INSERT INTO telemetry_llm_calls (
            id, dedupe_key, workspace_id, studio_id, thread_id, parent_thread_id,
            deliverable_id, workflow_phase, purpose, track_kind, pool_id, endpoint_id,
            model, input_tokens, cache_read_tokens, cache_write_tokens, output_tokens,
            reasoning_tokens, ttft_ms, stream_duration_ms, stream_tok_per_sec,
            context_json, cost_usd, cost_source, created_at_ms
        ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15,
            ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25
        )
        ON CONFLICT(dedupe_key) DO NOTHING",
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
    Ok(changed == 1)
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
            workspace_id = CASE
                WHEN telemetry_media_jobs.workspace_id IN ('os-pool:media-inbox', 'inbox')
                 AND excluded.workspace_id NOT IN ('os-pool:media-inbox', 'inbox')
                THEN excluded.workspace_id
                ELSE telemetry_media_jobs.workspace_id
            END,
            studio_id = CASE
                WHEN telemetry_media_jobs.workspace_id IN ('os-pool:media-inbox', 'inbox')
                 AND excluded.workspace_id NOT IN ('os-pool:media-inbox', 'inbox')
                THEN excluded.studio_id
                ELSE telemetry_media_jobs.studio_id
            END,
            thread_id = COALESCE(telemetry_media_jobs.thread_id, excluded.thread_id),
            deliverable_id = COALESCE(telemetry_media_jobs.deliverable_id, excluded.deliverable_id),
            node_id = COALESCE(telemetry_media_jobs.node_id, excluded.node_id),
            pack = CASE
                WHEN telemetry_media_jobs.pack = 'unknown'
                 AND excluded.pack <> ''
                 AND excluded.pack <> 'unknown'
                THEN excluded.pack
                ELSE telemetry_media_jobs.pack
            END,
            operation = CASE
                WHEN telemetry_media_jobs.operation = 'unknown'
                 AND excluded.operation <> ''
                 AND excluded.operation <> 'unknown'
                THEN excluded.operation
                ELSE telemetry_media_jobs.operation
            END,
            pool_id = CASE
                WHEN telemetry_media_jobs.pool_id = 'unknown' AND excluded.pool_id <> ''
                THEN excluded.pool_id
                ELSE telemetry_media_jobs.pool_id
            END,
            endpoint_id = CASE
                WHEN telemetry_media_jobs.endpoint_id = 'unknown' AND excluded.endpoint_id <> ''
                THEN excluded.endpoint_id
                ELSE telemetry_media_jobs.endpoint_id
            END,
            driver_id = CASE
                WHEN telemetry_media_jobs.driver_id = 'unknown'
                 AND excluded.driver_id <> ''
                 AND excluded.driver_id <> 'unknown'
                THEN excluded.driver_id
                ELSE telemetry_media_jobs.driver_id
            END,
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
    tx.execute(
        "UPDATE attention_queue
         SET workspace_id = CASE
                 WHEN workspace_id IN ('os-pool:media-inbox', 'inbox')
                  AND ?2 NOT IN ('os-pool:media-inbox', 'inbox')
                 THEN ?2
                 ELSE workspace_id
             END,
             studio_id = CASE
                 WHEN workspace_id IN ('os-pool:media-inbox', 'inbox')
                  AND ?2 NOT IN ('os-pool:media-inbox', 'inbox')
                 THEN ?3
                 ELSE studio_id
             END,
             thread_id = COALESCE(thread_id, ?4)
         WHERE kind = 'ambiguous_alert'
           AND json_extract(payload_json, '$.job_id') = ?1",
        params![job.job_id, job.workspace_id, job.studio_id, job.thread_id],
    )?;
    tx.commit()?;
    Ok(())
}

fn validate_llm_call(call: &LlmCallTelemetry) -> Result<(), OsError> {
    if call.id.trim().is_empty()
        || call.dedupe_key.trim().is_empty()
        || call.workspace_id.trim().is_empty()
        || call.studio_id.trim().is_empty()
        || call.thread_id.trim().is_empty()
    {
        return Err(OsError::InvalidArgument(
            "llm call id, dedupe_key, workspace_id, studio_id and thread_id are required"
                .to_string(),
        ));
    }
    if call
        .cost_usd
        .is_some_and(|cost| !cost.is_finite() || cost < 0.0)
    {
        return Err(OsError::InvalidArgument(
            "llm call cost_usd must be finite and non-negative".to_string(),
        ));
    }
    if call
        .stream_tok_per_sec
        .is_some_and(|tps| !tps.is_finite() || tps < 0.0)
    {
        return Err(OsError::InvalidArgument(
            "llm call stream_tok_per_sec must be finite and non-negative".to_string(),
        ));
    }
    Ok(())
}

fn validate_media_job(job: &MediaJobTelemetry) -> Result<(), OsError> {
    if job.job_id.trim().is_empty()
        || job.workspace_id.trim().is_empty()
        || job.studio_id.trim().is_empty()
    {
        return Err(OsError::InvalidArgument(
            "media job_id, workspace_id and studio_id are required".to_string(),
        ));
    }
    if job
        .cost_usd
        .is_some_and(|cost| !cost.is_finite() || cost < 0.0)
    {
        return Err(OsError::InvalidArgument(
            "media job cost_usd must be finite and non-negative".to_string(),
        ));
    }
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
    if !window.remaining_fraction.is_finite() {
        return Err(OsError::InvalidArgument(
            "quota remaining_fraction must be finite".to_string(),
        ));
    }
    Ok(())
}

struct ExistingCycleRow {
    id: String,
    cycle_start_ms: Option<i64>,
    resets_at_ms: i64,
    frozen: i64,
}

fn write_quota_observation(
    conn: &Connection,
    window: &QuotaWindow,
    observed_at_ms: i64,
) -> Result<(), DbError> {
    let used = clamp_unit_fraction(1.0 - window.remaining_fraction);
    let requested_reset = window.resets_at_ms;
    let tx = conn.unchecked_transaction()?;
    let cycles: Vec<ExistingCycleRow> = {
        let mut stmt = tx.prepare(
            "SELECT id, cycle_start_ms, resets_at_ms, frozen FROM quota_cycles
             WHERE pool_id = ?1 AND endpoint_id = ?2 AND window_kind = ?3
             ORDER BY resets_at_ms ASC",
        )?;
        let rows = stmt.query_map(
            params![window.pool_id, window.endpoint_id, window.window_kind],
            |row| {
                Ok(ExistingCycleRow {
                    id: row.get(0)?,
                    cycle_start_ms: row.get(1)?,
                    resets_at_ms: row.get(2)?,
                    frozen: row.get(3)?,
                })
            },
        )?;
        rows.collect::<Result<Vec<_>, _>>()?
    };

    let target_cycle_id: Option<String> = if cycles.is_empty() {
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
        Some(insert_quota_cycle(
            &tx, &next_id, window, start, reset, false,
        )?)
    } else {
        let replayed_reset_cycle = if let Some(req_reset) = requested_reset {
            let mut found = None;
            for c in cycles
                .iter()
                .rev()
                .filter(|c| (req_reset - c.resets_at_ms).abs() <= RESET_MATCH_TOLERANCE_MS)
            {
                let exists: bool = tx.query_row(
                    "SELECT EXISTS(
                        SELECT 1 FROM quota_observations
                        WHERE cycle_id = ?1 AND observed_at_ms = ?2
                    )",
                    params![c.id, observed_at_ms],
                    |row| row.get(0),
                )?;
                if exists {
                    found = Some(c.id.clone());
                    break;
                }
            }
            found
        } else {
            None
        };

        if let Some(existing_id) = replayed_reset_cycle {
            Some(existing_id)
        } else {
            let matching_idx = cycles.iter().enumerate().position(|(idx, c)| {
                let period_start = c
                    .cycle_start_ms
                    .or_else(|| (idx > 0).then(|| cycles[idx - 1].resets_at_ms))
                    .or_else(|| default_cycle_start(&window.window_kind, c.resets_at_ms));
                period_start.is_none_or(|start| observed_at_ms >= start)
                    && observed_at_ms < c.resets_at_ms
            });

            let latest = &cycles[cycles.len() - 1];
            if let Some(idx) = matching_idx {
                let matched = &cycles[idx];
                let is_latest = idx == cycles.len() - 1;
                let reset_changed = requested_reset.is_some_and(|reset| {
                    reset
                        > matched
                            .resets_at_ms
                            .saturating_add(RESET_MATCH_TOLERANCE_MS)
                });
                if is_latest && matched.frozen == 0 && reset_changed {
                    let old_reset = matched.resets_at_ms;
                    tx.execute(
                        "UPDATE quota_cycles
                         SET frozen = 1, ended_at_ms = COALESCE(ended_at_ms, ?2)
                         WHERE id = ?1 AND ended_at_ms IS NULL",
                        params![matched.id, old_reset],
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
                    let next_start = Some(old_reset);
                    Some(insert_quota_cycle(
                        &tx, &next_id, window, next_start, next_reset, false,
                    )?)
                } else {
                    Some(matched.id.clone())
                }
            } else if observed_at_ms >= latest.resets_at_ms {
                let same_frozen_boundary = latest.frozen != 0
                    && requested_reset.is_some_and(|reset| {
                        (reset - latest.resets_at_ms).abs() <= RESET_MATCH_TOLERANCE_MS
                    })
                    && observed_at_ms
                        <= latest.resets_at_ms.saturating_add(RESET_MATCH_TOLERANCE_MS);
                if same_frozen_boundary {
                    Some(latest.id.clone())
                } else {
                    let old_reset = latest.resets_at_ms;
                    tx.execute(
                        "UPDATE quota_cycles
                         SET frozen = 1, ended_at_ms = COALESCE(ended_at_ms, ?2)
                         WHERE id = ?1 AND ended_at_ms IS NULL",
                        params![latest.id, old_reset],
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
                    Some(insert_quota_cycle(
                        &tx,
                        &next_id,
                        window,
                        Some(old_reset),
                        next_reset,
                        false,
                    )?)
                }
            } else {
                // Late observation from before the earliest recorded cycle's start.
                // Assign to a historical frozen cycle only when `resets_at_ms` identifies
                // a prior window `[start, reset)` containing `observed_at_ms`; never inflate
                // the newest cycle with late observations from a superseded period.
                let earliest_start = cycles[0]
                    .cycle_start_ms
                    .or_else(|| default_cycle_start(&window.window_kind, cycles[0].resets_at_ms))
                    .unwrap_or(cycles[0].resets_at_ms);
                if let Some(hist_reset) = requested_reset
                    .filter(|&reset| observed_at_ms < reset && reset <= earliest_start)
                {
                    let hist_start = default_cycle_start(&window.window_kind, hist_reset);
                    if hist_start.is_none_or(|start| observed_at_ms >= start) {
                        let hist_id = quota_cycle_id(
                            &window.pool_id,
                            &window.endpoint_id,
                            &window.window_kind,
                            hist_reset,
                        );
                        Some(insert_quota_cycle(
                            &tx, &hist_id, window, hist_start, hist_reset, true,
                        )?)
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
        }
    };

    if let Some(cycle_id) = target_cycle_id {
        let inserted = tx.execute(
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
        if inserted == 1 {
            tx.execute(
                "UPDATE quota_cycles
                 SET peak_used_fraction =
                     CASE WHEN peak_used_fraction < ?2 THEN ?2 ELSE peak_used_fraction END
                 WHERE id = ?1",
                params![cycle_id, used],
            )?;
        }
    }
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
    frozen: bool,
) -> Result<String, DbError> {
    conn.execute(
        "INSERT OR IGNORE INTO quota_cycles
            (id, pool_id, endpoint_id, window_kind, cycle_start_ms, resets_at_ms, ended_at_ms,
             peak_used_fraction, external_used_fraction, implied_value_usd, frozen)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0.0, 0, NULL, ?8)",
        params![
            id,
            window.pool_id,
            window.endpoint_id,
            window.window_kind,
            cycle_start_ms,
            resets_at_ms,
            frozen.then_some(resets_at_ms),
            if frozen { 1i64 } else { 0i64 }
        ],
    )?;
    let actual_id: String = conn.query_row(
        "SELECT id FROM quota_cycles
         WHERE pool_id = ?1 AND endpoint_id = ?2 AND window_kind = ?3 AND resets_at_ms = ?4",
        params![
            window.pool_id,
            window.endpoint_id,
            window.window_kind,
            resets_at_ms
        ],
        |row| row.get(0),
    )?;
    Ok(actual_id)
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
