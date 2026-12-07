use std::collections::HashSet;

use os_core::time::now_ms;
use os_db::rusqlite::{OptionalExtension, params};
use os_governance::LeaseManager;
use os_studio_sdk::StudioPlugin;
use os_telemetry::{CycleDrill, QuotaCycle, QuotaObservation};

use crate::{
    MeridianApp,
    dto::{CleanupCandidateView, ExecuteCleanupRequest, ExecuteCleanupResult},
    error::AppError,
    leases::has_active_call_for_thread,
};

const ACTIVE_THREAD: &str = "t.status IN ('running', 'blocked')
    OR EXISTS (SELECT 1 FROM attention_queue a WHERE a.thread_id = t.id AND a.status = 'pending')
    OR EXISTS (SELECT 1 FROM browser_sessions b WHERE b.thread_id = t.id AND b.mode = 'human_takeover')";

impl MeridianApp {
    pub async fn list_cleanup_candidates(&self) -> Result<Vec<CleanupCandidateView>, AppError> {
        let now = now_ms();
        let active_calls = self.studio_leases.active_call_leases();
        let rows = self
            .db
            .run(move |conn| {
                let mut stmt = conn.prepare(&format!(
                    "SELECT
                        t.id,
                        t.workspace_id,
                        t.studio_id,
                        t.title,
                        t.status,
                        t.updated_at_ms,
                        COALESCE(SUM(c.input_tokens + c.output_tokens + c.cache_read_tokens), 0) AS total_tokens,
                        COALESCE(SUM(c.cost_usd), 0.0) + COALESCE(m.cost_usd, 0.0) AS cost_usd,
                        COALESCE(SUM(CASE WHEN c.id IS NOT NULL AND (c.cost_usd IS NULL OR c.cost_source = 'unknown') THEN 1 ELSE 0 END), 0)
                            + COALESCE(m.unknown_cost_jobs, 0) AS unknown_cost_calls,
                        (({ACTIVE_THREAD})
                            OR EXISTS (SELECT 1 FROM resource_leases r WHERE r.holder_thread = t.id AND r.expires_at_ms > ?1)
                        ) AS is_active
                     FROM threads t
                     LEFT JOIN telemetry_llm_calls c ON c.thread_id = t.id
                     LEFT JOIN (
                         SELECT thread_id,
                                SUM(cost_usd) AS cost_usd,
                                COUNT(*) FILTER (WHERE cost_usd IS NULL) AS unknown_cost_jobs
                         FROM telemetry_media_jobs
                         GROUP BY thread_id
                     ) m ON m.thread_id = t.id
                     WHERE t.archived = 0
                     GROUP BY t.id
                     ORDER BY t.updated_at_ms DESC",
                ))?;
                let candidates = stmt
                    .query_map([now], |r| {
                        let thread_id: String = r.get(0)?;
                        let status: String = r.get(4)?;
                        let unknown_cost_calls =
                            u64::try_from(r.get::<_, i64>(8)?.max(0)).unwrap_or(u64::MAX);
                        let sql_active: bool = r.get("is_active")?;
                        let in_flight = has_active_call_for_thread(&active_calls, &thread_id);
                        Ok(CleanupCandidateView {
                            thread_id,
                            workspace_id: r.get(1)?,
                            studio_id: r.get(2)?,
                            title: r.get(3)?,
                            is_active: sql_active || in_flight,
                            status,
                            updated_at_ms: r.get(5)?,
                            total_tokens: u64::try_from(r.get::<_, i64>(6)?.max(0)).unwrap_or(0),
                            cost_usd: r.get(7)?,
                            cost_known: unknown_cost_calls == 0,
                            unknown_cost_calls,
                        })
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(candidates)
            })
            .await?;
        Ok(rows)
    }

    pub async fn execute_session_cleanup(
        &self,
        request: ExecuteCleanupRequest,
    ) -> Result<ExecuteCleanupResult, AppError> {
        let now = now_ms();
        let preserve_ledger = request.preserve_ledger;
        let ids = request.thread_ids;
        let active_call_leases = self.studio_leases.active_call_leases();
        let captures_base = self.data_dir.join("browser_captures");

        let mut result = self
            .db
            .write_async(move |tx| {
                let mut deleted = 0_usize;
                let mut skipped_active_ids = Vec::new();
                let mut seen = HashSet::new();
                let mut eligibility = tx.prepare(&format!(
                    "SELECT ({ACTIVE_THREAD}) FROM threads t WHERE t.id = ?1 AND t.archived = 0"
                ))?;
                for tid in ids {
                    if !seen.insert(tid.clone()) {
                        continue;
                    }
                    let Some(active) = eligibility.query_row([&tid], |r| r.get::<_, bool>(0)).optional()? else {
                        continue;
                    };
                    let has_db_lease = os_db::has_active_resource_lease(tx, &tid, now)?;
                    let has_in_flight_call = has_active_call_for_thread(&active_call_leases, &tid);
                    if active || has_db_lease || has_in_flight_call {
                        skipped_active_ids.push(tid);
                        continue;
                    }
                    if preserve_ledger {
                        // Preserve telemetry_llm_calls billing ledger (which cascades on thread delete)
                        // by archiving the thread and deleting conversation nodes only.
                        tx.execute("DELETE FROM thread_nodes WHERE thread_id = ?1", [&tid])?;
                        tx.execute("DELETE FROM browser_sessions WHERE thread_id = ?1", [&tid])?;
                        tx.execute(
                            "UPDATE threads SET archived = 1, active_leaf_id = NULL, updated_at_ms = ?2
                             WHERE id = ?1",
                            params![tid, now],
                        )?;
                    } else {
                        tx.execute(
                            "DELETE FROM config_notices WHERE scope_kind = 'thread' AND scope_id = ?1",
                            [&tid],
                        )?;
                        tx.execute("DELETE FROM telemetry_media_jobs WHERE thread_id = ?1", [&tid])?;
                        tx.execute("DELETE FROM threads WHERE id = ?1", [&tid])?;
                    }
                    let capture_dir = captures_base
                        .join(crate::browser_service::capture_thread_directory(&tid))
                        .to_string_lossy()
                        .into_owned();
                    let worktree_key = format!("code:{tid}");
                    tx.execute(
                        "INSERT INTO cleanup_jobs (
                             thread_id, capture_dir, worktree_key, status, last_error, attempts, created_at_ms, updated_at_ms
                         ) VALUES (?1, ?2, ?3, 'pending', NULL, 0, ?4, ?4)
                         ON CONFLICT(thread_id) DO UPDATE SET
                             capture_dir = excluded.capture_dir,
                             worktree_key = excluded.worktree_key,
                             status = 'pending',
                             last_error = NULL,
                             updated_at_ms = excluded.updated_at_ms",
                        params![tid, capture_dir, worktree_key, now],
                    )?;
                    deleted += 1;
                }
                Ok(ExecuteCleanupResult {
                    deleted_threads: deleted,
                    preserved_ledger: preserve_ledger,
                    skipped_active_ids,
                    failed_cleanup_thread_ids: Vec::new(),
                    cleanup_errors: Vec::new(),
                })
            })
            .await?;

        let (failed_thread_ids, cleanup_errors) = self.sweep_pending_cleanup_jobs().await?;
        result.failed_cleanup_thread_ids = failed_thread_ids;
        result.cleanup_errors = cleanup_errors;

        Ok(result)
    }

    pub(crate) async fn sweep_pending_cleanup_jobs(
        &self,
    ) -> Result<(Vec<String>, Vec<String>), AppError> {
        let jobs = self
            .db
            .run(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT thread_id, capture_dir, worktree_key
                     FROM cleanup_jobs
                     WHERE status IN ('pending', 'failed')
                     ORDER BY created_at_ms ASC, thread_id ASC",
                )?;
                let rows = stmt
                    .query_map([], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, Option<String>>(2)?,
                        ))
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(rows)
            })
            .await?;

        let mut failed_thread_ids = Vec::new();
        let mut cleanup_errors = Vec::new();

        for (tid, capture_dir, worktree_key) in jobs {
            let mut errs = Vec::new();
            self.runtime.evict_thread(&tid).await;
            self.pool_router.evict_thread_sticky(&tid);

            if let Some(worktree) = worktree_key.as_deref().filter(|w| !w.is_empty())
                && let Err(err) = self.code_studio.release_workspace(worktree).await
            {
                errs.push(format!("release_workspace({worktree}): {err}"));
            }

            if let Err(err) = self.studio_leases.release_all_for_thread(&tid).await {
                errs.push(format!("release_leases({tid}): {err}"));
            }

            let dir_path = std::path::PathBuf::from(&capture_dir);
            match tokio::task::spawn_blocking(move || {
                if dir_path.exists() {
                    std::fs::remove_dir_all(&dir_path)?;
                }
                Ok::<(), std::io::Error>(())
            })
            .await
            {
                Ok(Ok(())) => {}
                Ok(Err(io_err)) => errs.push(format!("remove_dir_all({capture_dir}): {io_err}")),
                Err(join_err) => {
                    errs.push(format!("remove_dir_all task({capture_dir}): {join_err}"));
                }
            }

            let updated_at_ms = now_ms();
            let tid_for_db = tid.clone();
            if errs.is_empty() {
                self.db
                    .write_async(move |tx| {
                        tx.execute(
                            "UPDATE cleanup_jobs
                             SET status = 'completed',
                                 last_error = NULL,
                                 attempts = attempts + 1,
                                 updated_at_ms = ?2
                             WHERE thread_id = ?1",
                            params![tid_for_db, updated_at_ms],
                        )?;
                        Ok(())
                    })
                    .await?;
            } else {
                let err_summary = errs.join("; ");
                let err_for_db = err_summary.clone();
                self.db
                    .write_async(move |tx| {
                        tx.execute(
                            "UPDATE cleanup_jobs
                             SET status = 'failed',
                                 last_error = ?2,
                                 attempts = attempts + 1,
                                 updated_at_ms = ?3
                             WHERE thread_id = ?1",
                            params![tid_for_db, err_for_db, updated_at_ms],
                        )?;
                        Ok(())
                    })
                    .await?;
                cleanup_errors.push(format!("thread `{tid}`: {err_summary}"));
                failed_thread_ids.push(tid);
            }
        }

        Ok((failed_thread_ids, cleanup_errors))
    }

    pub async fn get_quota_cycle_drill(&self, cycle_id: &str) -> Result<CycleDrill, AppError> {
        let cid = cycle_id.trim().to_owned();
        if cid.is_empty() {
            return Err(AppError::InvalidArgument("cycle_id 不能为空".into()));
        }

        let cycle = self
            .db
            .run(move |conn| {
                let tx = conn.unchecked_transaction()?;
                let head = tx
                    .query_row(
                        "SELECT id, pool_id, endpoint_id, window_kind, cycle_start_ms, resets_at_ms,
                                ended_at_ms, peak_used_fraction, external_used_fraction, implied_value_usd, frozen,
                                calibration_json
                         FROM quota_cycles WHERE id = ?1",
                        [&cid],
                        |r| {
                            Ok((QuotaCycle {
                                id: r.get(0)?,
                                pool_id: r.get(1)?,
                                endpoint_id: r.get(2)?,
                                window_kind: r.get(3)?,
                                cycle_start_ms: r.get(4)?,
                                resets_at_ms: r.get(5)?,
                                ended_at_ms: r.get(6)?,
                                peak_used_fraction: r.get(7)?,
                                external_used_fraction: r.get(8)?,
                                implied_value_usd: r.get(9)?,
                                frozen: r.get::<_, i64>(10)? != 0,
                                observations: Vec::new(),
                            }, r.get::<_, Option<String>>(11)?))
                        },
                    )
                    .optional()?;
                let Some((mut cycle, calibration)) = head else {
                    return Ok(None);
                };
                let mut stmt = tx.prepare(
                    "WITH observations AS (
                        SELECT observed_at_ms, used_fraction, is_saturated,
                               LAG(observed_at_ms) OVER (ORDER BY observed_at_ms) AS previous_ms
                        FROM quota_observations WHERE cycle_id = ?1
                     ), weights AS (
                        SELECT key AS model, json_extract(value, '$.multiplier') AS multiplier
                        FROM json_each(COALESCE(json_extract(?6, '$.weights_json.models'), json_extract(?6, '$.models')))
                     )
                     SELECT o.observed_at_ms, o.used_fraction, o.is_saturated,
                            COUNT(c.id), COALESCE(SUM(c.cost_usd), 0.0),
                            COALESCE(SUM(c.cost_usd * COALESCE(w.multiplier, 1.0)), 0.0)
                     FROM observations o
                     LEFT JOIN telemetry_llm_calls c ON c.pool_id = ?2 AND c.endpoint_id = ?3
                         AND c.created_at_ms BETWEEN COALESCE(o.previous_ms, ?4, o.observed_at_ms) AND MIN(o.observed_at_ms, ?5)
                         AND (?4 IS NULL OR c.created_at_ms >= ?4)
                         AND (o.previous_ms IS NULL OR c.created_at_ms > o.previous_ms)
                     LEFT JOIN weights w ON w.model = c.model
                     GROUP BY o.observed_at_ms ORDER BY o.observed_at_ms",
                )?;
                // CycleDrill differences cumulative observations. Assign each call to one interval
                // (previous, current] before accumulating both the billed and model-weighted costs.
                let (mut calls, mut cost_usd, mut calibrated_cost_usd) = (0, 0.0, 0.0);
                cycle.observations = stmt
                    .query_map(params![cid, cycle.pool_id, cycle.endpoint_id, cycle.cycle_start_ms,
                        cycle.ended_at_ms.unwrap_or(cycle.resets_at_ms).min(cycle.resets_at_ms), calibration], |r| {
                        calls += r.get::<_, u64>(3)?;
                        cost_usd += r.get::<_, f64>(4)?;
                        calibrated_cost_usd += r.get::<_, f64>(5)?;
                        Ok(QuotaObservation {
                            observed_at_ms: r.get(0)?,
                            used_fraction: r.get(1)?,
                            is_saturated: r.get::<_, i64>(2)? != 0,
                            calls,
                            cost_usd,
                            calibrated_cost_usd,
                        })
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(Some(cycle))
            })
            .await?;

        let cycle = cycle.ok_or_else(|| AppError::NotFound(format!("quota cycle `{cycle_id}`")))?;
        let baseline = cycle.implied_value_usd.unwrap_or(20.0);
        Ok(CycleDrill::from_cycle(&cycle, baseline))
    }
}
