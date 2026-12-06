//! SQLite-backed telemetry ledger.
//!
//! Writes are idempotent:
//! - `telemetry_llm_calls` relies on `UNIQUE(dedupe_key)`;
//! - media jobs, quota cycles and quota observations use `INSERT OR IGNORE`
//!   against their natural key (plus a per-cycle observation-time unique index
//!   so repeated polls cannot inflate a cycle).
//!
//! Cost attribution is aggregated at the four CFO levels:
//! `company -> studio -> workspace -> deliverable`, with output and reasoning
//! tokens kept as separate SQL sums.

use crate::quota::{ActivityRange, RESET_MATCH_TOLERANCE_MS, WEEK_MS};
use crate::{
    CallPurpose, CostSource, LlmCallTelemetry, MediaJobTelemetry, QuotaWindow, TelemetryStore,
};
use async_trait::async_trait;
use os_core::OsError;
use os_db::rusqlite::{Connection, OptionalExtension, params};
use os_db::{DbConfig, DbError, OsDb};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CostAttributionBucket {
    pub id: String,
    pub studio_id: Option<String>,
    pub workspace_id: Option<String>,
    pub deliverable_id: Option<String>,
    pub llm_cost_usd: f64,
    pub media_cost_usd: f64,
    pub total_cost_usd: f64,
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    /// Strictly separate from `reasoning_tokens`.
    pub output_tokens: u64,
    /// Strictly separate from `output_tokens`.
    pub reasoning_tokens: u64,
    pub call_count: u64,
    pub media_job_count: u64,
    pub median_ttft_ms: Option<u64>,
    pub avg_tok_per_sec: Option<f64>,
}

impl CostAttributionBucket {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            ..Self::default()
        }
    }

    pub fn add_llm(&mut self, call: &LlmCallTelemetry) {
        self.add_llm_aggregate(
            call.cost_usd.unwrap_or(0.0),
            call.input_tokens,
            call.cache_read_tokens,
            call.cache_write_tokens,
            call.output_tokens,
            call.reasoning_tokens,
            1,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add_llm_aggregate(
        &mut self,
        cost_usd: f64,
        input_tokens: u64,
        cache_read_tokens: u64,
        cache_write_tokens: u64,
        output_tokens: u64,
        reasoning_tokens: u64,
        calls: u64,
    ) {
        self.llm_cost_usd += cost_usd;
        self.total_cost_usd += cost_usd;
        self.input_tokens = self.input_tokens.saturating_add(input_tokens);
        self.cache_read_tokens = self.cache_read_tokens.saturating_add(cache_read_tokens);
        self.cache_write_tokens = self.cache_write_tokens.saturating_add(cache_write_tokens);
        self.output_tokens = self.output_tokens.saturating_add(output_tokens);
        self.reasoning_tokens = self.reasoning_tokens.saturating_add(reasoning_tokens);
        self.call_count = self.call_count.saturating_add(calls);
    }

    pub fn add_media(&mut self, job: &MediaJobTelemetry) {
        self.add_media_aggregate(job.cost_usd.unwrap_or(0.0), 1);
    }

    pub fn add_media_aggregate(&mut self, cost_usd: f64, jobs: u64) {
        self.media_cost_usd += cost_usd;
        self.total_cost_usd += cost_usd;
        self.media_job_count = self.media_job_count.saturating_add(jobs);
    }
}

/// TS/front-end compatible name.
pub type AttributionBucket = CostAttributionBucket;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CostAttributionSummary {
    pub company: CostAttributionBucket,
    pub by_studio: Vec<CostAttributionBucket>,
    pub by_workspace: Vec<CostAttributionBucket>,
    pub by_deliverable: Vec<CostAttributionBucket>,
    pub median_ttft_ms: Option<u64>,
    pub avg_tok_per_sec: Option<f64>,
}

/// Short alias used by the CFO API layer.
pub type AttributionSummary = CostAttributionSummary;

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

    /// Synchronous writer used by the async trait implementation and by tests.
    pub fn record_llm_call_sync(&self, call: &LlmCallTelemetry) -> Result<(), OsError> {
        let context_json = match &call.context {
            Some(context) => Some(
                serde_json::to_string(context)
                    .map_err(|error| OsError::InvalidArgument(error.to_string()))?,
            ),
            None => None,
        };
        let purpose = purpose_str(&call.purpose).to_string();
        let cost_source = cost_source_str(&call.cost_source).to_string();

        self.db
            .with_conn(|conn| {
                let tx = conn.unchecked_transaction()?;
                ensure_workspace(
                    conn,
                    &call.workspace_id,
                    &call.studio_id,
                    call.created_at_ms,
                )?;
                ensure_thread(
                    conn,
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
                        purpose,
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
                        cost_source,
                        call.created_at_ms,
                    ],
                )?;
                tx.commit()?;
                Ok(())
            })
            .map_err(OsError::from)
    }

    pub fn record_media_job_sync(&self, job: &MediaJobTelemetry) -> Result<(), OsError> {
        self.db
            .with_conn(|conn| {
                let tx = conn.unchecked_transaction()?;
                ensure_workspace(conn, &job.workspace_id, &job.studio_id, job.created_at_ms)?;
                if let Some(thread_id) = job.thread_id.as_deref() {
                    ensure_thread(
                        conn,
                        thread_id,
                        &job.workspace_id,
                        &job.studio_id,
                        job.created_at_ms,
                    )?;
                }
                tx.execute(
                    "INSERT OR IGNORE INTO telemetry_media_jobs (
                        job_id, workspace_id, studio_id, thread_id, deliverable_id, node_id,
                        pack, operation, pool_id, endpoint_id, driver_id, model, status,
                        duration_ms, cost_usd, output_rel_path, created_at_ms, finished_at_ms
                    ) VALUES (
                        ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15,
                        ?16, ?17, ?18
                    )",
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
            })
            .map_err(OsError::from)
    }

    /// Idempotently records a quota poll, freezing the prior cycle when the
    /// reset boundary moves.  A frozen cycle is never mutated into the next one;
    /// a new row is opened at the old `resets_at_ms`.
    pub fn record_quota_observation_sync(
        &self,
        window: &QuotaWindow,
        observed_at_ms: i64,
    ) -> Result<(), OsError> {
        if window.pool_id.trim().is_empty()
            || window.endpoint_id.trim().is_empty()
            || window.window_kind.trim().is_empty()
        {
            return Err(OsError::InvalidArgument(
                "quota pool, endpoint and window_kind are required".to_string(),
            ));
        }
        let used = (1.0 - window.remaining_fraction).clamp(0.0, 1.0);
        let requested_reset = window.resets_at_ms;

        self.db
            .with_conn(|conn| {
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

                let (cycle_id, cycle_start, resets_at_ms) = if let Some((id, old_reset, frozen)) =
                    latest
                {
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
                        insert_quota_cycle(
                            &tx,
                            &next_id,
                            window,
                            Some(old_reset),
                            next_reset,
                            used,
                        )?;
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

                // Runtime DDL is safe and makes repeated polls at the same
                // timestamp genuinely idempotent even though the table's
                // AUTOINCREMENT primary key cannot express that uniqueness.
                tx.execute(
                    "CREATE UNIQUE INDEX IF NOT EXISTS ux_quota_observations_cycle_time
                     ON quota_observations(cycle_id, observed_at_ms)",
                    params![],
                )?;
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
            })
            .map_err(OsError::from)
    }

    /// Four-level aggregation query.  SQL keeps `output_tokens` and
    /// `reasoning_tokens` as separate aggregate columns.
    pub fn cost_attribution(
        &self,
        range: ActivityRange,
        now_ms: i64,
    ) -> Result<CostAttributionSummary, OsError> {
        let cutoff = range.cutoff_ms(now_ms);
        self.db
            .with_conn(|conn| {
                let mut company = CostAttributionBucket::new("company");
                let mut studios: BTreeMap<String, CostAttributionBucket> = BTreeMap::new();
                let mut workspaces: BTreeMap<String, CostAttributionBucket> = BTreeMap::new();
                let mut deliverables: BTreeMap<String, CostAttributionBucket> = BTreeMap::new();

                {
                    let mut stmt = conn.prepare(
                        "SELECT studio_id, workspace_id,
                                COALESCE(deliverable_id, '(unbound)'),
                                CAST(COALESCE(SUM(cost_usd), 0.0) AS REAL),
                                COALESCE(SUM(input_tokens), 0),
                                COALESCE(SUM(cache_read_tokens), 0),
                                COALESCE(SUM(cache_write_tokens), 0),
                                COALESCE(SUM(output_tokens), 0),
                                COALESCE(SUM(reasoning_tokens), 0),
                                COUNT(*)
                         FROM telemetry_llm_calls
                         WHERE created_at_ms >= ?1
                         GROUP BY studio_id, workspace_id, deliverable_id",
                    )?;
                    let rows = stmt.query_map(params![cutoff], |row| {
                        Ok(LlmAggRow {
                            studio_id: row.get::<_, String>(0)?,
                            workspace_id: row.get::<_, String>(1)?,
                            deliverable_id: row.get::<_, String>(2)?,
                            cost_usd: row.get::<_, f64>(3)?,
                            input_tokens: from_i64(row.get::<_, i64>(4)?),
                            cache_read_tokens: from_i64(row.get::<_, i64>(5)?),
                            cache_write_tokens: from_i64(row.get::<_, i64>(6)?),
                            output_tokens: from_i64(row.get::<_, i64>(7)?),
                            reasoning_tokens: from_i64(row.get::<_, i64>(8)?),
                            calls: from_i64(row.get::<_, i64>(9)?),
                        })
                    })?;
                    for row in rows {
                        let row = row?;
                        company.add_llm_aggregate(
                            row.cost_usd,
                            row.input_tokens,
                            row.cache_read_tokens,
                            row.cache_write_tokens,
                            row.output_tokens,
                            row.reasoning_tokens,
                            row.calls,
                        );
                        let studio = studios
                            .entry(row.studio_id.clone())
                            .or_insert_with(|| CostAttributionBucket::new(row.studio_id.clone()));
                        studio.studio_id = Some(row.studio_id.clone());
                        studio.add_llm_aggregate(
                            row.cost_usd,
                            row.input_tokens,
                            row.cache_read_tokens,
                            row.cache_write_tokens,
                            row.output_tokens,
                            row.reasoning_tokens,
                            row.calls,
                        );
                        let workspace =
                            workspaces
                                .entry(row.workspace_id.clone())
                                .or_insert_with(|| {
                                    CostAttributionBucket::new(row.workspace_id.clone())
                                });
                        workspace.studio_id = Some(row.studio_id.clone());
                        workspace.workspace_id = Some(row.workspace_id.clone());
                        workspace.add_llm_aggregate(
                            row.cost_usd,
                            row.input_tokens,
                            row.cache_read_tokens,
                            row.cache_write_tokens,
                            row.output_tokens,
                            row.reasoning_tokens,
                            row.calls,
                        );
                        let deliverable = deliverables
                            .entry(row.deliverable_id.clone())
                            .or_insert_with(|| {
                                CostAttributionBucket::new(row.deliverable_id.clone())
                            });
                        deliverable.studio_id = Some(row.studio_id.clone());
                        deliverable.workspace_id = Some(row.workspace_id.clone());
                        deliverable.deliverable_id = Some(row.deliverable_id.clone());
                        deliverable.add_llm_aggregate(
                            row.cost_usd,
                            row.input_tokens,
                            row.cache_read_tokens,
                            row.cache_write_tokens,
                            row.output_tokens,
                            row.reasoning_tokens,
                            row.calls,
                        );
                    }
                }

                {
                    let mut stmt = conn.prepare(
                        "SELECT studio_id, workspace_id,
                                COALESCE(deliverable_id, '(unbound)'),
                                CAST(COALESCE(SUM(cost_usd), 0.0) AS REAL),
                                COUNT(*)
                         FROM telemetry_media_jobs
                         WHERE created_at_ms >= ?1
                         GROUP BY studio_id, workspace_id, deliverable_id",
                    )?;
                    let rows = stmt.query_map(params![cutoff], |row| {
                        Ok(MediaAggRow {
                            studio_id: row.get::<_, String>(0)?,
                            workspace_id: row.get::<_, String>(1)?,
                            deliverable_id: row.get::<_, String>(2)?,
                            cost_usd: row.get::<_, f64>(3)?,
                            jobs: from_i64(row.get::<_, i64>(4)?),
                        })
                    })?;
                    for row in rows {
                        let row = row?;
                        company.add_media_aggregate(row.cost_usd, row.jobs);
                        let studio = studios
                            .entry(row.studio_id.clone())
                            .or_insert_with(|| CostAttributionBucket::new(row.studio_id.clone()));
                        studio.studio_id = Some(row.studio_id.clone());
                        studio.add_media_aggregate(row.cost_usd, row.jobs);
                        let workspace =
                            workspaces
                                .entry(row.workspace_id.clone())
                                .or_insert_with(|| {
                                    CostAttributionBucket::new(row.workspace_id.clone())
                                });
                        workspace.studio_id = Some(row.studio_id.clone());
                        workspace.workspace_id = Some(row.workspace_id.clone());
                        workspace.add_media_aggregate(row.cost_usd, row.jobs);
                        let deliverable = deliverables
                            .entry(row.deliverable_id.clone())
                            .or_insert_with(|| {
                                CostAttributionBucket::new(row.deliverable_id.clone())
                            });
                        deliverable.studio_id = Some(row.studio_id.clone());
                        deliverable.workspace_id = Some(row.workspace_id.clone());
                        deliverable.deliverable_id = Some(row.deliverable_id.clone());
                        deliverable.add_media_aggregate(row.cost_usd, row.jobs);
                    }
                }

                let mut ttft_statement = conn.prepare(
                    "SELECT ttft_ms FROM telemetry_llm_calls
                     WHERE created_at_ms >= ?1 AND ttft_ms IS NOT NULL
                     ORDER BY ttft_ms",
                )?;
                let ttft_rows =
                    ttft_statement.query_map(params![cutoff], |row| row.get::<_, i64>(0))?;
                let mut ttfts = Vec::new();
                for row in ttft_rows {
                    ttfts.push(from_i64(row?));
                }
                let median_ttft_ms = if ttfts.is_empty() {
                    None
                } else {
                    Some(ttfts[ttfts.len() / 2])
                };
                let avg_tok_per_sec: Option<f64> = conn.query_row(
                    "SELECT AVG(stream_tok_per_sec) FROM telemetry_llm_calls
                     WHERE created_at_ms >= ?1 AND stream_tok_per_sec IS NOT NULL",
                    params![cutoff],
                    |row| row.get::<_, Option<f64>>(0),
                )?;

                let mut by_studio: Vec<CostAttributionBucket> = studios.into_values().collect();
                sort_buckets(&mut by_studio);
                let mut by_workspace: Vec<CostAttributionBucket> =
                    workspaces.into_values().collect();
                sort_buckets(&mut by_workspace);
                let mut by_deliverable: Vec<CostAttributionBucket> =
                    deliverables.into_values().collect();
                sort_buckets(&mut by_deliverable);

                company.median_ttft_ms = median_ttft_ms;
                company.avg_tok_per_sec = avg_tok_per_sec;

                Ok(CostAttributionSummary {
                    company,
                    by_studio,
                    by_workspace,
                    by_deliverable,
                    median_ttft_ms,
                    avg_tok_per_sec,
                })
            })
            .map_err(OsError::from)
    }

    pub fn cost_attribution_all(&self) -> Result<CostAttributionSummary, OsError> {
        self.cost_attribution(ActivityRange::All, 0)
    }

    /// Alias used by CFO API adapters.
    pub fn attribution_summary(
        &self,
        range: ActivityRange,
        now_ms: i64,
    ) -> Result<CostAttributionSummary, OsError> {
        self.cost_attribution(range, now_ms)
    }

    pub fn attribution_summary_all(&self) -> Result<CostAttributionSummary, OsError> {
        self.cost_attribution_all()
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
        self.record_llm_call_sync(&call)
    }

    async fn record_media_job(&self, job: MediaJobTelemetry) -> Result<(), OsError> {
        self.record_media_job_sync(&job)
    }

    async fn record_quota_observation(
        &self,
        window: QuotaWindow,
        observed_at_ms: i64,
    ) -> Result<(), OsError> {
        self.record_quota_observation_sync(&window, observed_at_ms)
    }
}

struct LlmAggRow {
    studio_id: String,
    workspace_id: String,
    deliverable_id: String,
    cost_usd: f64,
    input_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
    output_tokens: u64,
    reasoning_tokens: u64,
    calls: u64,
}

struct MediaAggRow {
    studio_id: String,
    workspace_id: String,
    deliverable_id: String,
    cost_usd: f64,
    jobs: u64,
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

fn sort_buckets(buckets: &mut [CostAttributionBucket]) {
    buckets.sort_by(|a, b| {
        b.total_cost_usd
            .total_cmp(&a.total_cost_usd)
            .then_with(|| a.id.cmp(&b.id))
    });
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
mod tests {
    use super::*;
    use os_db::rusqlite::params;
    fn call(
        id: &str,
        dedupe: &str,
        workspace: &str,
        studio: &str,
        deliverable: Option<&str>,
        output: u64,
        reasoning: u64,
        cost: f64,
        created_at_ms: i64,
    ) -> LlmCallTelemetry {
        LlmCallTelemetry {
            id: id.to_string(),
            dedupe_key: dedupe.to_string(),
            workspace_id: workspace.to_string(),
            studio_id: studio.to_string(),
            thread_id: format!("thread-{workspace}"),
            parent_thread_id: None,
            deliverable_id: deliverable.map(str::to_string),
            workflow_phase: None,
            purpose: CallPurpose::Main,
            track_kind: "native".to_string(),
            pool_id: "pool".to_string(),
            endpoint_id: "endpoint".to_string(),
            model: "m".to_string(),
            input_tokens: 1_000,
            cache_read_tokens: 200,
            cache_write_tokens: 100,
            output_tokens: output,
            reasoning_tokens: reasoning,
            ttft_ms: Some(100),
            stream_duration_ms: Some(1_000),
            stream_tok_per_sec: Some(50.0),
            context: None,
            cost_usd: Some(cost),
            cost_source: CostSource::ListPrice,
            created_at_ms,
        }
    }

    fn count_calls(store: &SqliteTelemetryStore) -> i64 {
        store
            .db
            .with_conn(|conn| {
                let count = conn.query_row(
                    "SELECT COUNT(*) FROM telemetry_llm_calls",
                    params![],
                    |row| row.get::<_, i64>(0),
                )?;
                Ok(count)
            })
            .unwrap()
    }

    #[test]
    fn dedupe_key_is_idempotent_and_output_reasoning_stay_separate() {
        let store = SqliteTelemetryStore::open_in_memory().unwrap();
        let first = call(
            "c1",
            "resp_1",
            "ws",
            "code",
            Some("pr_1"),
            300,
            450,
            0.05,
            1_000,
        );
        store.record_llm_call_sync(&first).unwrap();
        let duplicate = call(
            "c1-dup",
            "resp_1",
            "ws",
            "code",
            Some("pr_1"),
            9_999,
            9_999,
            9.99,
            1_000,
        );
        store.record_llm_call_sync(&duplicate).unwrap();
        assert_eq!(count_calls(&store), 1);

        let (output, reasoning, cost): (i64, i64, f64) = store
            .db
            .with_conn(|conn| {
                let row = conn.query_row(
                    "SELECT output_tokens, reasoning_tokens, cost_usd
                     FROM telemetry_llm_calls WHERE dedupe_key = 'resp_1'",
                    params![],
                    |row| {
                        Ok((
                            row.get::<_, i64>(0)?,
                            row.get::<_, i64>(1)?,
                            row.get::<_, f64>(2)?,
                        ))
                    },
                )?;
                Ok(row)
            })
            .unwrap();
        assert_eq!(output, 300);
        assert_eq!(reasoning, 450);
        assert!((cost - 0.05).abs() < 1e-12);
    }

    #[test]
    fn media_and_quota_writes_are_idempotent() {
        let store = SqliteTelemetryStore::open_in_memory().unwrap();
        let job = MediaJobTelemetry {
            job_id: "job_1".to_string(),
            workspace_id: "ws".to_string(),
            studio_id: "video".to_string(),
            thread_id: None,
            deliverable_id: Some("mv".to_string()),
            node_id: None,
            pack: "generation".to_string(),
            operation: "generate_video".to_string(),
            pool_id: "media".to_string(),
            endpoint_id: "ep".to_string(),
            driver_id: "ark".to_string(),
            model: None,
            status: "completed".to_string(),
            duration_ms: Some(10),
            cost_usd: Some(0.35),
            output_rel_path: None,
            created_at_ms: 1_000,
            finished_at_ms: Some(1_010),
        };
        store.record_media_job_sync(&job).unwrap();
        store.record_media_job_sync(&job).unwrap();

        let window = QuotaWindow {
            pool_id: "gemini".to_string(),
            endpoint_id: "ep".to_string(),
            window_kind: "weekly".to_string(),
            remaining_fraction: 0.8,
            resets_at_ms: Some(1_000_000),
        };
        store.record_quota_observation_sync(&window, 100).unwrap();
        store.record_quota_observation_sync(&window, 100).unwrap();
        store.record_quota_observation_sync(&window, 200).unwrap();

        let (media_count, cycle_count, obs_count): (i64, i64, i64) = store
            .db
            .with_conn(|conn| {
                let media_count = conn.query_row(
                    "SELECT COUNT(*) FROM telemetry_media_jobs",
                    params![],
                    |row| row.get::<_, i64>(0),
                )?;
                let cycle_count =
                    conn.query_row("SELECT COUNT(*) FROM quota_cycles", params![], |row| {
                        row.get::<_, i64>(0)
                    })?;
                let obs_count = conn.query_row(
                    "SELECT COUNT(*) FROM quota_observations",
                    params![],
                    |row| row.get::<_, i64>(0),
                )?;
                Ok((media_count, cycle_count, obs_count))
            })
            .unwrap();
        assert_eq!(media_count, 1);
        assert_eq!(cycle_count, 1);
        assert_eq!(obs_count, 2);
    }

    #[test]
    fn four_level_attribution_sums_company_studio_workspace_and_deliverable() {
        let store = SqliteTelemetryStore::open_in_memory().unwrap();
        store
            .record_llm_call_sync(&call(
                "c1",
                "resp_1",
                "ws_vid",
                "video",
                Some("deliv_mv"),
                300,
                450,
                0.05,
                1_000,
            ))
            .unwrap();
        // Duplicate dedupe_key is ignored by the ledger.
        store
            .record_llm_call_sync(&call(
                "c1dup",
                "resp_1",
                "ws_vid",
                "video",
                Some("deliv_mv"),
                999,
                999,
                9.99,
                1_000,
            ))
            .unwrap();
        store
            .record_llm_call_sync(&call(
                "c2",
                "resp_2",
                "ws_code",
                "code",
                Some("pr_42"),
                700,
                900,
                0.12,
                1_500,
            ))
            .unwrap();
        let job = MediaJobTelemetry {
            job_id: "m1".to_string(),
            workspace_id: "ws_vid".to_string(),
            studio_id: "video".to_string(),
            thread_id: Some("thread-ws_vid".to_string()),
            deliverable_id: Some("deliv_mv".to_string()),
            node_id: None,
            pack: "generation".to_string(),
            operation: "generate_video".to_string(),
            pool_id: "media".to_string(),
            endpoint_id: "ep".to_string(),
            driver_id: "ark".to_string(),
            model: Some("seedance".to_string()),
            status: "completed".to_string(),
            duration_ms: Some(4_200),
            cost_usd: Some(0.35),
            output_rel_path: None,
            created_at_ms: 1_600,
            finished_at_ms: Some(1_700),
        };
        store.record_media_job_sync(&job).unwrap();

        let summary = store.cost_attribution_all().unwrap();
        assert_eq!(summary.company.call_count, 2);
        assert_eq!(summary.company.output_tokens, 1_000);
        assert_eq!(summary.company.reasoning_tokens, 1_350);
        assert_eq!(summary.company.media_job_count, 1);
        assert!((summary.company.llm_cost_usd - 0.17).abs() < 1e-12);
        assert!((summary.company.media_cost_usd - 0.35).abs() < 1e-12);
        assert!((summary.company.total_cost_usd - 0.52).abs() < 1e-12);
        assert_eq!(summary.by_studio.len(), 2);
        assert_eq!(summary.by_workspace.len(), 2);
        assert_eq!(summary.by_deliverable.len(), 2);

        let studio_sum: f64 = summary.by_studio.iter().map(|b| b.total_cost_usd).sum();
        let workspace_sum: f64 = summary.by_workspace.iter().map(|b| b.total_cost_usd).sum();
        let deliverable_sum: f64 = summary
            .by_deliverable
            .iter()
            .map(|b| b.total_cost_usd)
            .sum();
        assert!((studio_sum - summary.company.total_cost_usd).abs() < 1e-12);
        assert!((workspace_sum - summary.company.total_cost_usd).abs() < 1e-12);
        assert!((deliverable_sum - summary.company.total_cost_usd).abs() < 1e-12);
        assert_eq!(summary.median_ttft_ms, Some(100));

        let video = summary
            .by_studio
            .iter()
            .find(|bucket| bucket.id == "video")
            .unwrap();
        assert!((video.total_cost_usd - 0.40).abs() < 1e-12);
        assert_eq!(video.output_tokens, 300);
        assert_eq!(video.reasoning_tokens, 450);
    }
}
