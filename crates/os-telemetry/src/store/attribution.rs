//! Company, studio, workspace and deliverable totals from the usage ledgers.

use super::{SqliteTelemetryStore, from_i64};
use crate::{LlmCallTelemetry, MediaJobTelemetry, finite_non_negative, quota::ActivityRange};
use os_core::OsError;
use os_db::rusqlite::params;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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

    #[expect(
        clippy::too_many_arguments,
        reason = "matches the SQL aggregate columns 1:1"
    )]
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
        let safe_cost = finite_non_negative(cost_usd);
        self.llm_cost_usd += safe_cost;
        self.total_cost_usd += safe_cost;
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
        let safe_cost = finite_non_negative(cost_usd);
        self.media_cost_usd += safe_cost;
        self.total_cost_usd += safe_cost;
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

impl SqliteTelemetryStore {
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
                        let add_llm = |bucket: &mut CostAttributionBucket| {
                            bucket.add_llm_aggregate(
                                row.cost_usd,
                                row.input_tokens,
                                row.cache_read_tokens,
                                row.cache_write_tokens,
                                row.output_tokens,
                                row.reasoning_tokens,
                                row.calls,
                            );
                        };
                        with_bucket(&mut studios, &row.studio_id, |studio| {
                            if studio.studio_id.is_none() {
                                studio.studio_id = Some(row.studio_id.clone());
                            }
                            add_llm(studio);
                        });
                        with_bucket(&mut workspaces, &row.workspace_id, |workspace| {
                            if workspace.studio_id.is_none() {
                                workspace.studio_id = Some(row.studio_id.clone());
                            }
                            if workspace.workspace_id.is_none() {
                                workspace.workspace_id = Some(row.workspace_id.clone());
                            }
                            add_llm(workspace);
                        });
                        with_bucket(&mut deliverables, &row.deliverable_id, |deliverable| {
                            if deliverable.studio_id.is_none() {
                                deliverable.studio_id = Some(row.studio_id.clone());
                            }
                            if deliverable.workspace_id.is_none() {
                                deliverable.workspace_id = Some(row.workspace_id.clone());
                            }
                            if deliverable.deliverable_id.is_none() {
                                deliverable.deliverable_id = Some(row.deliverable_id.clone());
                            }
                            add_llm(deliverable);
                        });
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
                        with_bucket(&mut studios, &row.studio_id, |studio| {
                            if studio.studio_id.is_none() {
                                studio.studio_id = Some(row.studio_id.clone());
                            }
                            studio.add_media_aggregate(row.cost_usd, row.jobs);
                        });
                        with_bucket(&mut workspaces, &row.workspace_id, |workspace| {
                            if workspace.studio_id.is_none() {
                                workspace.studio_id = Some(row.studio_id.clone());
                            }
                            if workspace.workspace_id.is_none() {
                                workspace.workspace_id = Some(row.workspace_id.clone());
                            }
                            workspace.add_media_aggregate(row.cost_usd, row.jobs);
                        });
                        with_bucket(&mut deliverables, &row.deliverable_id, |deliverable| {
                            if deliverable.studio_id.is_none() {
                                deliverable.studio_id = Some(row.studio_id.clone());
                            }
                            if deliverable.workspace_id.is_none() {
                                deliverable.workspace_id = Some(row.workspace_id.clone());
                            }
                            if deliverable.deliverable_id.is_none() {
                                deliverable.deliverable_id = Some(row.deliverable_id.clone());
                            }
                            deliverable.add_media_aggregate(row.cost_usd, row.jobs);
                        });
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

fn with_bucket(
    map: &mut BTreeMap<String, CostAttributionBucket>,
    key: &str,
    update: impl FnOnce(&mut CostAttributionBucket),
) {
    if let Some(existing) = map.get_mut(key) {
        update(existing);
    } else {
        let mut bucket = CostAttributionBucket::new(key);
        update(&mut bucket);
        map.insert(key.to_owned(), bucket);
    }
}

fn sort_buckets(buckets: &mut [CostAttributionBucket]) {
    buckets.sort_by(|a, b| {
        b.total_cost_usd
            .total_cmp(&a.total_cost_usd)
            .then_with(|| a.id.cmp(&b.id))
    });
}
