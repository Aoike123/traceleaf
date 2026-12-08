use std::{collections::HashSet, io::ErrorKind, path::Path};

use os_core::{
    path_guard::{
        is_reparse_or_symlink, is_within, normalize_lexical, plain_path, resolve_real_root,
        validate_startup_paths,
    },
    time::now_ms,
};
use os_db::rusqlite::{OptionalExtension, params};
use os_governance::LeaseManager;
use os_studio_sdk::StudioPlugin;
use os_telemetry::{CycleDrill, QuotaCycle, QuotaObservation};
use uuid::Uuid;

use crate::{
    MeridianApp,
    dto::{CleanupCandidateView, ExecuteCleanupRequest, ExecuteCleanupResult},
    error::AppError,
    leases::has_active_call_for_thread,
};

/// Duration a cleanup worker claims a `cleanup_jobs` row before another sweep may recover it.
///
/// Thirty seconds is long enough for normal `remove_dir_all` / workspace release work while
/// bounding recovery time if a process crashes mid-sweep.
const CLEANUP_CLAIM_LEASE_MS: i64 = 30_000;

const ACTIVE_THREAD: &str = "t.status IN ('running', 'blocked')
    OR EXISTS (SELECT 1 FROM attention_queue a WHERE a.thread_id = t.id AND a.status = 'pending')
    OR EXISTS (SELECT 1 FROM browser_sessions b WHERE b.thread_id = t.id AND b.mode = 'human_takeover')";

fn same_path_for_host(a: &Path, b: &Path) -> bool {
    let na = normalize_lexical(a);
    let nb = normalize_lexical(b);
    #[cfg(windows)]
    {
        na.to_string_lossy()
            .eq_ignore_ascii_case(&nb.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        na == nb
    }
}

fn validate_ancestors_no_reparse(path: &Path) -> Result<bool, String> {
    let plain = plain_path(path);
    if !plain.is_absolute() {
        return Err(format!(
            "cleanup target `{}` must be an absolute path",
            path.display()
        ));
    }
    let abs = normalize_lexical(&plain);
    let mut ancestors: Vec<&Path> = abs
        .ancestors()
        .filter(|p| !p.as_os_str().is_empty())
        .collect();
    ancestors.reverse();
    let last_idx = ancestors.len().saturating_sub(1);
    let mut leaf_exists = true;
    for (idx, ancestor) in ancestors.into_iter().enumerate() {
        match ancestor.symlink_metadata() {
            Ok(meta) => {
                if is_reparse_or_symlink(&meta) {
                    return Err(format!(
                        "unsafe symlink or reparse point at `{}`",
                        ancestor.display()
                    ));
                }
                if idx < last_idx && !meta.is_dir() {
                    return Err(format!(
                        "cleanup ancestor `{}` is not a directory",
                        ancestor.display()
                    ));
                }
                if idx == last_idx && !meta.is_dir() {
                    return Err(format!(
                        "cleanup target `{}` is not a directory",
                        ancestor.display()
                    ));
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {
                if idx == last_idx {
                    leaf_exists = false;
                }
            }
            Err(err) => {
                return Err(format!(
                    "inspecting cleanup path `{}` failed: {err}",
                    ancestor.display()
                ));
            }
        }
    }
    Ok(leaf_exists)
}

fn validate_and_remove_capture_dir(
    data_dir: &Path,
    tid: &str,
    stored_capture_dir: &str,
    logical_key: Option<&str>,
) -> Result<(), String> {
    let expected_seg = crate::browser_service::capture_thread_directory(tid);
    let expected_rel = format!("browser_captures/{expected_seg}");
    let expected_target = data_dir.join("browser_captures").join(&expected_seg);

    match logical_key.map(str::trim).filter(|k| !k.is_empty()) {
        Some(lk) => {
            let normalized_lk = lk.replace('\\', "/");
            if normalized_lk != expected_rel {
                return Err(format!(
                    "cleanup logical_key `{lk}` does not match `{expected_rel}`"
                ));
            }
        }
        None => {
            return Err("cleanup job missing logical_key".into());
        }
    }

    let trimmed_cap = stored_capture_dir.trim();
    if trimmed_cap.is_empty() {
        return Err("cleanup job has empty capture_dir".into());
    }
    let normalized_cap = trimmed_cap.replace('\\', "/");
    let cap_path = Path::new(trimmed_cap);
    if normalized_cap != expected_rel
        && (!cap_path.is_absolute() || !same_path_for_host(cap_path, &expected_target))
    {
        return Err(format!(
            "cleanup capture_dir `{stored_capture_dir}` escapes controlled root `{}`",
            data_dir.display()
        ));
    }

    let target_exists = validate_ancestors_no_reparse(&expected_target)?;
    if !target_exists {
        return Ok(());
    }

    let real_data_dir = resolve_real_root(data_dir)
        .map_err(|err| format!("unsafe data_dir `{}`: {err}", data_dir.display()))?;
    let rel_target = Path::new("browser_captures").join(&expected_seg);
    let resolved = os_core::path_guard::normalize_and_validate_path(&real_data_dir, &rel_target)
        .map_err(|err| {
            format!(
                "unsafe capture target `{}`: {err}",
                expected_target.display()
            )
        })?;
    if !is_within(&real_data_dir, &resolved) {
        return Err(format!(
            "cleanup target `{}` escaped data_dir `{}`",
            resolved.display(),
            real_data_dir.display()
        ));
    }

    match std::fs::remove_dir_all(&expected_target) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!(
            "remove_dir_all({}): {err}",
            expected_target.display()
        )),
    }
}

impl MeridianApp {
    /// Validates startup `db_path`, `data_dir`, and `worktree_root` before creating directories or opening SQLite.
    ///
    /// # Errors
    /// Returns [`AppError::InvalidArgument`] or [`AppError::Database`] when any startup path or
    /// ancestor/sidecar fails path security or containment checks.
    pub fn validate_startup_paths(
        db_path: &Path,
        data_dir: &Path,
        worktree_root: &Path,
    ) -> Result<(), AppError> {
        validate_startup_paths(db_path, data_dir, worktree_root).map_err(AppError::from)
    }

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
                    let capture_rel = format!(
                        "browser_captures/{}",
                        crate::browser_service::capture_thread_directory(&tid)
                    );
                    let worktree_key = format!("code:{tid}");
                    tx.execute(
                        "INSERT INTO cleanup_jobs (
                             thread_id, capture_dir, logical_key, worktree_key, status, last_error,
                             attempts, claim_token, claim_expires_at_ms, created_at_ms, updated_at_ms
                         ) VALUES (?1, ?2, ?2, ?3, 'pending', NULL, 0, NULL, NULL, ?4, ?4)
                         ON CONFLICT(thread_id) DO UPDATE SET
                             capture_dir = excluded.capture_dir,
                             logical_key = excluded.logical_key,
                             worktree_key = excluded.worktree_key,
                             status = 'pending',
                             last_error = NULL,
                             claim_token = NULL,
                             claim_expires_at_ms = NULL,
                             updated_at_ms = excluded.updated_at_ms",
                        params![tid, capture_rel, worktree_key, now],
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
        self.sweep_cleanup_jobs_with_clock(now_ms).await
    }

    async fn sweep_cleanup_jobs_with_clock(
        &self,
        clock: impl Fn() -> i64 + Send + Sync + Clone + 'static,
    ) -> Result<(Vec<String>, Vec<String>), AppError> {
        let jobs = self
            .db
            .run(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT thread_id, attempts FROM cleanup_jobs
                WHERE status IN ('pending','failed') ORDER BY created_at_ms, thread_id",
                )?;
                Ok(stmt
                    .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
                    .collect::<Result<Vec<_>, _>>()?)
            })
            .await?;
        let mut failed_thread_ids = Vec::new();
        let mut cleanup_errors = Vec::new();

        for (tid, attempts) in jobs {
            let claim_token = Uuid::new_v4().to_string();
            let job_id = tid.clone();
            let token = claim_token.clone();
            let claim_time = clock.clone();
            let job = self.db.write_async(move |tx| {
                let now = claim_time();
                Ok(tx.query_row("UPDATE cleanup_jobs SET claim_token=?2, claim_expires_at_ms=?3, updated_at_ms=?4
                    WHERE thread_id=?1 AND attempts=?5 AND status IN ('pending','failed')
                      AND (claim_expires_at_ms IS NULL OR claim_expires_at_ms <= ?4)
                    RETURNING capture_dir, logical_key, worktree_key",
                    params![job_id,token,now.saturating_add(CLEANUP_CLAIM_LEASE_MS),now,attempts],
                    |r| Ok((r.get::<_,String>(0)?,r.get::<_,Option<String>>(1)?,r.get::<_,Option<String>>(2)?))
                ).optional()?)
            }).await?;
            let Some((capture_dir, logical_key, worktree_key)) = job else {
                continue;
            };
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

            let data_dir = self.data_dir.clone();
            let tid_for_fs = tid.clone();
            let cap_for_fs = capture_dir.clone();
            let lk_for_fs = logical_key.clone();
            match tokio::task::spawn_blocking(move || {
                validate_and_remove_capture_dir(
                    &data_dir,
                    &tid_for_fs,
                    &cap_for_fs,
                    lk_for_fs.as_deref(),
                )
            })
            .await
            {
                Ok(Ok(())) => {}
                Ok(Err(msg)) => errs.push(msg),
                Err(join_err) => {
                    errs.push(format!("cleanup capture task({capture_dir}): {join_err}"));
                }
            }

            let updated_at_ms = clock();
            let tid_for_db = tid.clone();
            let token_for_db = claim_token.clone();
            if errs.is_empty() {
                self.db
                    .write_async(move |tx| {
                        tx.execute(
                            "UPDATE cleanup_jobs
                             SET status = 'completed',
                                 last_error = NULL,
                                 attempts = attempts + 1,
                                 claim_token = NULL,
                                 claim_expires_at_ms = NULL,
                                 updated_at_ms = ?3
                             WHERE thread_id = ?1
                               AND claim_token = ?2
                               AND status IN ('pending', 'failed')",
                            params![tid_for_db, token_for_db, updated_at_ms],
                        )?;
                        Ok(())
                    })
                    .await?;
            } else {
                let err_summary = errs.join("; ");
                let err_for_db = err_summary.clone();
                let updated = self
                    .db
                    .write_async(move |tx| {
                        let changed = tx.execute(
                            "UPDATE cleanup_jobs
                             SET status = 'failed',
                                 last_error = ?3,
                                 attempts = attempts + 1,
                                 claim_token = NULL,
                                 claim_expires_at_ms = NULL,
                                 updated_at_ms = ?4
                             WHERE thread_id = ?1
                               AND claim_token = ?2
                               AND status IN ('pending', 'failed')",
                            params![tid_for_db, token_for_db, err_for_db, updated_at_ms],
                        )?;
                        Ok(changed)
                    })
                    .await?;
                if updated == 1 {
                    cleanup_errors.push(format!("thread `{tid}`: {err_summary}"));
                    failed_thread_ids.push(tid);
                }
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
                         AND c.created_at_ms >= COALESCE(o.previous_ms, ?4, o.observed_at_ms)
                         AND c.created_at_ms <= o.observed_at_ms AND c.created_at_ms < ?5
                         AND (?4 IS NULL OR o.observed_at_ms > ?4)
                         AND (?4 IS NULL OR c.created_at_ms >= ?4)
                         AND (o.previous_ms IS NULL OR o.previous_ms = ?4 OR c.created_at_ms > o.previous_ms)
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

#[cfg(test)]
mod tests;
