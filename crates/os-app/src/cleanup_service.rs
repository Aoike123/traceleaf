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
        let claim_token = Uuid::new_v4().to_string();
        let claim_now = now_ms();
        let claim_expires_at_ms = claim_now.saturating_add(CLEANUP_CLAIM_LEASE_MS);
        let jobs = self
            .db
            .write_async({
                let token = claim_token.clone();
                move |tx| {
                    let mut stmt = tx.prepare(
                        "UPDATE cleanup_jobs
                         SET claim_token = ?1,
                             claim_expires_at_ms = ?2,
                             updated_at_ms = ?3
                         WHERE status IN ('pending', 'failed')
                           AND (claim_expires_at_ms IS NULL OR claim_expires_at_ms <= ?3)
                         RETURNING thread_id, capture_dir, logical_key, worktree_key",
                    )?;
                    let rows = stmt
                        .query_map(params![token, claim_expires_at_ms, claim_now], |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, Option<String>>(2)?,
                                r.get::<_, Option<String>>(3)?,
                            ))
                        })?
                        .collect::<Result<Vec<_>, _>>()?;
                    Ok(rows)
                }
            })
            .await?;

        let mut failed_thread_ids = Vec::new();
        let mut cleanup_errors = Vec::new();

        for (tid, capture_dir, logical_key, worktree_key) in jobs {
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

            let updated_at_ms = now_ms();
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AppOptions;
    use std::path::PathBuf;
    use std::sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    };
    use studio_video_bridge::VideoWorkerConfig;
    use tokio::sync::Barrier;

    fn temp_dir(label: &str) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "meridian-cleanup-{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(windows)]
    fn create_junction_or_dir_link(target: &Path, link: &Path) -> bool {
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        matches!(status, Ok(s) if s.success())
    }

    #[cfg(unix)]
    fn create_junction_or_dir_link(target: &Path, link: &Path) -> bool {
        std::os::unix::fs::symlink(target, link).is_ok()
    }

    #[tokio::test]
    async fn concurrent_cleanup_sweeps_claim_exclusively_complete_absent_targets_and_never_regress()
    {
        let base = temp_dir("concurrent");
        let db_path = base.join("os.sqlite");
        let data_dir = base.join("data");
        let wt_root = base.join("wt");

        let app1 = MeridianApp::open_at(
            db_path.clone(),
            VideoWorkerConfig::default(),
            AppOptions {
                data_dir: Some(data_dir.clone()),
                worktree_root: Some(wt_root.clone()),
                ..Default::default()
            },
        )
        .unwrap();
        let app2 = MeridianApp::open_at(
            db_path,
            VideoWorkerConfig::default(),
            AppOptions {
                data_dir: Some(data_dir.clone()),
                worktree_root: Some(wt_root),
                ..Default::default()
            },
        )
        .unwrap();

        let now = now_ms();
        let tid = "thr_concurrent_absent";
        let rel = format!(
            "browser_captures/{}",
            crate::browser_service::capture_thread_directory(tid)
        );
        app1.db()
            .write_async(move |tx| {
                tx.execute(
                    "INSERT INTO cleanup_jobs (
                         thread_id, capture_dir, logical_key, worktree_key, status, last_error,
                         attempts, claim_token, claim_expires_at_ms, created_at_ms, updated_at_ms
                     ) VALUES (?1, ?2, ?2, NULL, 'pending', NULL, 0, NULL, NULL, ?3, ?3)",
                    params![tid, rel, now],
                )?;
                Ok(())
            })
            .await
            .unwrap();

        // Target directory does not exist (`NotFound`), so the sole claimer must complete idempotently.
        let barrier = Arc::new(Barrier::new(2));
        let (r1, r2) = tokio::join!(
            {
                let b = barrier.clone();
                let a = app1.clone();
                async move {
                    b.wait().await;
                    a.sweep_pending_cleanup_jobs().await
                }
            },
            {
                let b = barrier.clone();
                let a = app2.clone();
                async move {
                    b.wait().await;
                    a.sweep_pending_cleanup_jobs().await
                }
            }
        );
        let (f1, e1) = r1.unwrap();
        let (f2, e2) = r2.unwrap();
        assert!(f1.is_empty() && e1.is_empty());
        assert!(f2.is_empty() && e2.is_empty());

        let (status, attempts, claim_token): (String, i64, Option<String>) = app1
            .db()
            .with_conn(|conn| {
                Ok(conn.query_row(
                    "SELECT status, attempts, claim_token FROM cleanup_jobs WHERE thread_id = ?1",
                    [tid],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )?)
            })
            .unwrap();
        assert_eq!(status, "completed");
        assert_eq!(attempts, 1);
        assert!(claim_token.is_none());

        // A stale failed write must never regress `completed` back to `failed`.
        let regressed = app1
            .db()
            .write_async(move |tx| {
                Ok(tx.execute(
                    "UPDATE cleanup_jobs
                     SET status = 'failed', last_error = 'stale'
                     WHERE thread_id = ?1 AND claim_token = 'stale-token' AND status IN ('pending', 'failed')",
                    [tid],
                )?)
            })
            .await
            .unwrap();
        assert_eq!(regressed, 0);

        let _ = app1.shutdown().await;
        let _ = app2.shutdown().await;
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn cleanup_replay_relocates_to_current_data_dir_and_rejects_escape_or_reparse() {
        let base = temp_dir("relocate");
        let db_path = base.join("os.sqlite");
        let data_v1 = base.join("data_v1");
        let data_v2 = base.join("data_v2");
        let outside_victim = base.join("outside_victim");
        std::fs::create_dir_all(&outside_victim).unwrap();
        std::fs::write(outside_victim.join("keep.txt"), b"important").unwrap();

        let tid_reloc = "thr_relocate";
        let seg_reloc = crate::browser_service::capture_thread_directory(tid_reloc);
        let cap_v1 = data_v1.join("browser_captures").join(&seg_reloc);
        let cap_v2 = data_v2.join("browser_captures").join(&seg_reloc);
        std::fs::create_dir_all(&cap_v1).unwrap();
        std::fs::write(cap_v1.join("v1.png"), b"v1").unwrap();
        std::fs::create_dir_all(&cap_v2).unwrap();
        std::fs::write(cap_v2.join("v2.png"), b"v2").unwrap();

        // Seed DB at v1 without running startup sweep yet by inserting pending job after open.
        let app_v1 = MeridianApp::open_at(
            db_path.clone(),
            VideoWorkerConfig::default(),
            AppOptions {
                data_dir: Some(data_v1.clone()),
                worktree_root: Some(base.join("wt")),
                ..Default::default()
            },
        )
        .unwrap();

        let now = now_ms();
        let rel_reloc = format!("browser_captures/{seg_reloc}");
        let tid_outside = "thr_outside";
        let outside_str = outside_victim.to_string_lossy().into_owned();
        let tid_reparse = "thr_reparse";
        let seg_reparse = crate::browser_service::capture_thread_directory(tid_reparse);
        let rel_reparse = format!("browser_captures/{seg_reparse}");
        app_v1
            .db()
            .write_async(move |tx| {
                tx.execute(
                    "INSERT INTO cleanup_jobs (
                         thread_id, capture_dir, logical_key, worktree_key, status, last_error,
                         attempts, created_at_ms, updated_at_ms
                     ) VALUES (?1, ?2, ?2, NULL, 'pending', NULL, 0, ?3, ?3)",
                    params![tid_reloc, rel_reloc, now],
                )?;
                tx.execute(
                    "INSERT INTO cleanup_jobs (
                         thread_id, capture_dir, logical_key, worktree_key, status, last_error,
                         attempts, created_at_ms, updated_at_ms
                     ) VALUES (?1, ?2, NULL, NULL, 'pending', NULL, 0, ?3, ?3)",
                    params![tid_outside, outside_str, now],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        let _ = app_v1.shutdown().await;
        drop(app_v1);

        // Create a junction at data_v2/browser_captures/<seg_reparse> -> outside_victim if supported.
        let link_path = data_v2.join("browser_captures").join(&seg_reparse);
        let has_reparse = create_junction_or_dir_link(&outside_victim, &link_path);
        if has_reparse {
            let db = os_db::OsDb::open(&os_db::DbConfig::file(&db_path)).unwrap();
            db.write_transaction(|tx| {
                tx.execute(
                    "INSERT INTO cleanup_jobs (
                         thread_id, capture_dir, logical_key, worktree_key, status, last_error,
                         attempts, created_at_ms, updated_at_ms
                     ) VALUES (?1, ?2, ?2, NULL, 'pending', NULL, 0, ?3, ?3)",
                    params![tid_reparse, rel_reparse, now],
                )?;
                Ok(())
            })
            .unwrap();
        }

        // Reopen at relocated `data_v2`: startup sweep cleans v2 capture, leaves v1 untouched,
        // and rejects outside_victim + reparse junction without deleting outside files!
        let app_v2 = MeridianApp::open_at(
            db_path,
            VideoWorkerConfig::default(),
            AppOptions {
                data_dir: Some(data_v2.clone()),
                worktree_root: Some(base.join("wt")),
                ..Default::default()
            },
        )
        .unwrap();

        assert!(
            !cap_v2.exists(),
            "relocated data_v2 capture must be cleaned"
        );
        assert!(cap_v1.exists(), "old data_v1 capture must remain untouched");
        assert!(
            outside_victim.join("keep.txt").exists(),
            "outside victim must never be deleted"
        );

        let (reloc_status, outside_status): (String, String) = app_v2
            .db()
            .with_conn(|conn| {
                let s1: String = conn.query_row(
                    "SELECT status FROM cleanup_jobs WHERE thread_id = ?1",
                    [tid_reloc],
                    |r| r.get(0),
                )?;
                let s2: String = conn.query_row(
                    "SELECT status FROM cleanup_jobs WHERE thread_id = ?1",
                    [tid_outside],
                    |r| r.get(0),
                )?;
                Ok((s1, s2))
            })
            .unwrap();
        assert_eq!(reloc_status, "completed");
        assert_eq!(outside_status, "failed");

        if has_reparse {
            let reparse_status: String = app_v2
                .db()
                .with_conn(|conn| {
                    Ok(conn.query_row(
                        "SELECT status FROM cleanup_jobs WHERE thread_id = ?1",
                        [tid_reparse],
                        |r| r.get(0),
                    )?)
                })
                .unwrap();
            assert_eq!(reparse_status, "failed");
            assert!(outside_victim.join("keep.txt").exists());
        }

        let _ = app_v2.shutdown().await;
        let _ = std::fs::remove_dir_all(&base);
    }
}
