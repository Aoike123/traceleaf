// Rust guideline compliant 2026-10-09

use std::collections::HashSet;

use os_core::time::now_ms;
use os_db::{Employee, OsDb, rusqlite::OptionalExtension, rusqlite::Transaction, rusqlite::params};
use os_pool::PoolEndpoint;
use os_runtime::{AgentRuntime, ExecutionTrack};
use uuid::Uuid;

use super::{
    MAX_THREAD_LOCK_RETRIES, employee_lock_key, employee_to_record, snapshot_endpoints_async,
};
use crate::{
    MeridianApp,
    dto::{EmployeeRecord, ModelCombinationHub, UpsertEmployeeRequest},
    error::AppError,
};

struct SyncedEmployeeThread {
    thread_id: String,
    role_id: String,
    track: ExecutionTrack,
}

enum EmployeeTxOutcome<T> {
    Committed(T, Vec<SyncedEmployeeThread>, bool),
    RetryWithLocks(Vec<String>),
}

async fn query_employee_thread_ids(
    db: &OsDb,
    eid: &str,
    non_archived_only: bool,
) -> Result<Vec<String>, AppError> {
    let db = db.clone();
    let eid_q = eid.to_owned();
    let sql = if non_archived_only {
        "SELECT id FROM threads WHERE employee_id = ?1 AND archived = 0 ORDER BY id ASC"
    } else {
        "SELECT id FROM threads WHERE employee_id = ?1 ORDER BY id ASC"
    };
    tokio::task::spawn_blocking(move || {
        db.with_conn(|conn| {
            let mut stmt = conn.prepare(sql)?;
            let rows = stmt.query_map([&eid_q], |r| r.get::<_, String>(0))?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
    })
    .await
    .map_err(|e| AppError::Runtime(format!("query employee threads failed: {e}")))?
    .map_err(AppError::from)
}

fn check_row_exists_tx(
    tx: &Transaction<'_>,
    sql: &str,
    id: &str,
    kind: &str,
    tx_app_err: &mut Option<AppError>,
) -> Result<(), os_db::DbError> {
    let exists: bool = tx.query_row(sql, [id], |r| r.get(0))?;
    if !exists {
        *tx_app_err = Some(AppError::NotFound(format!("{kind} `{id}` not found")));
        return Err(os_db::DbError::InvalidData("not found".into()));
    }
    Ok(())
}

struct PoolSnapshotRef<'a> {
    endpoints: &'a [PoolEndpoint],
    healthy: &'a std::collections::HashMap<String, HashSet<String>>,
    quota_guards: &'a os_pool::QuotaGuardRegistry,
}

#[derive(Clone)]
struct UpsertEmployeeArgs {
    dept_id: String,
    name: String,
    role_id: String,
    view_kind: String,
    request_id: Option<String>,
    combo_hub_id: Option<String>,
    method_id: Option<String>,
    workspace_id: Option<String>,
    avatar_kind: String,
    persona_prompt: String,
    model_hub_override: Option<ModelCombinationHub>,
    sort_order: Option<i32>,
}

fn recompute_employee_threads_tx(
    tx: &Transaction<'_>,
    snapshot: PoolSnapshotRef<'_>,
    thread_ids: &[String],
    role_id: &str,
    now: i64,
    tx_app_err: &mut Option<AppError>,
) -> Result<Vec<SyncedEmployeeThread>, os_db::DbError> {
    let mut synced = Vec::with_capacity(thread_ids.len());
    for tid in thread_ids {
        let plan = crate::config_resolver::resolve_thread_effective_track_tx(
            tx,
            snapshot.endpoints,
            Some(snapshot.healthy.clone()),
            Some(snapshot.quota_guards),
            tid,
        )
        .map_err(|e| {
            *tx_app_err = Some(AppError::Runtime(e.to_string()));
            os_db::DbError::InvalidData("resolve track failed".into())
        })?;
        let encoded_track = serde_json::to_string(&plan.track).map_err(|e| {
            os_db::DbError::Sqlite(os_db::rusqlite::Error::ToSqlConversionFailure(Box::new(e)))
        })?;
        tx.execute(
            "UPDATE threads SET track_json = ?1, updated_at_ms = max(updated_at_ms, ?2) WHERE id = ?3",
            params![encoded_track, now, tid],
        )?;
        synced.push(SyncedEmployeeThread {
            thread_id: tid.clone(),
            role_id: role_id.to_owned(),
            track: plan.track,
        });
    }
    Ok(synced)
}

impl MeridianApp {
    /// IPC #61: `list_employees`
    pub async fn list_employees(
        &self,
        department_id: Option<&str>,
    ) -> Result<Vec<EmployeeRecord>, AppError> {
        let db = self.db.clone();
        let dept = department_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        tokio::task::spawn_blocking(move || {
            let notices = db.list_config_notices()?;
            db.list_employees(dept.as_deref())?
                .into_iter()
                .map(|row| {
                    let missing = notices
                        .get(&("employee".to_string(), row.id.clone()))
                        .cloned();
                    employee_to_record(row, missing)
                })
                .collect::<Result<Vec<_>, _>>()
        })
        .await
        .map_err(|e| AppError::Runtime(format!("list employees failed: {e}")))?
    }

    /// IPC #62: `upsert_employee`
    pub async fn upsert_employee(
        &self,
        request: UpsertEmployeeRequest,
    ) -> Result<EmployeeRecord, AppError> {
        let dept_id = request.department_id.trim().to_string();
        let name = request.name.trim().to_string();
        let role_id = request.role_id.trim().to_string();
        let view_kind = request.view_kind.as_str().trim().to_string();
        if dept_id.is_empty() || name.is_empty() || role_id.is_empty() || view_kind.is_empty() {
            return Err(AppError::InvalidArgument(
                "employee department_id, name, role_id, and view_kind must not be empty".into(),
            ));
        }
        if self.studios.get(&view_kind).is_none() {
            return Err(AppError::InvalidArgument(format!(
                "unknown studio `{view_kind}` for employee view_kind"
            )));
        }
        let trim_opt = |v: Option<&str>| {
            v.map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        };
        let request_id = trim_opt(request.id.as_deref());
        let combo_hub_id = trim_opt(request.combo_hub_id.as_deref());
        let method_id = trim_opt(request.method_id.as_deref());
        let workspace_id = trim_opt(request.workspace_id.as_deref());
        let avatar_kind = if request.avatar_kind.trim().is_empty() {
            "orb".to_string()
        } else {
            request.avatar_kind.trim().to_string()
        };
        let args = UpsertEmployeeArgs {
            dept_id,
            name,
            role_id,
            view_kind,
            request_id,
            combo_hub_id,
            method_id,
            workspace_id,
            avatar_kind,
            persona_prompt: request.persona_prompt,
            model_hub_override: request.model_hub,
            sort_order: request.sort_order,
        };
        let app = self.clone();
        tokio::spawn(async move { app.upsert_employee_supervised(args).await })
            .await
            .map_err(|e| AppError::Runtime(format!("upsert employee task failed: {e}")))?
    }

    async fn upsert_employee_supervised(
        &self,
        args: UpsertEmployeeArgs,
    ) -> Result<EmployeeRecord, AppError> {
        let _employee_lock = match args.request_id.as_deref() {
            Some(eid) => Some(self.lock_thread_config(&employee_lock_key(eid)).await),
            None => None,
        };
        let mut locked_tids = match args.request_id.as_deref() {
            Some(eid) => query_employee_thread_ids(&self.db, eid, true).await?,
            None => Vec::new(),
        };

        for attempt in 0..MAX_THREAD_LOCK_RETRIES {
            locked_tids.sort();
            locked_tids.dedup();
            let mut thread_locks = Vec::with_capacity(locked_tids.len());
            for tid in &locked_tids {
                thread_locks.push(self.lock_thread_config(tid).await);
            }
            let (endpoints, healthy_endpoints) =
                snapshot_endpoints_async(&self.pool_router).await?;

            let db = self.db.clone();
            let qg = self.quota_guards.clone();
            let UpsertEmployeeArgs {
                dept_id: dept_q,
                name: name_q,
                role_id: role_q,
                view_kind: view_q,
                request_id: req_q,
                combo_hub_id: cid_q,
                method_id: mid_q,
                workspace_id: wid_q,
                avatar_kind: avatar_q,
                persona_prompt: persona_q,
                model_hub_override: hub_q,
                sort_order,
            } = args.clone();
            let locked_set_owned = locked_tids.clone();

            let outcome = tokio::task::spawn_blocking(move || {
                let locked_set: HashSet<&str> =
                    locked_set_owned.iter().map(String::as_str).collect();
                let mut tx_app_err: Option<AppError> = None;
                let mut retry_tids: Option<Vec<String>> = None;
                let res = db.write_transaction(|tx| {
                    check_row_exists_tx(
                        tx,
                        "SELECT EXISTS(SELECT 1 FROM departments WHERE id = ?1)",
                        &dept_q,
                        "department",
                        &mut tx_app_err,
                    )?;
                    if let Some(ref cid) = cid_q {
                        check_row_exists_tx(
                            tx,
                            "SELECT EXISTS(SELECT 1 FROM combo_hubs WHERE id = ?1)",
                            cid,
                            "combo_hub",
                            &mut tx_app_err,
                        )?;
                    }
                    if let Some(ref mid) = mid_q {
                        check_row_exists_tx(
                            tx,
                            "SELECT EXISTS(SELECT 1 FROM sop_methods WHERE id = ?1)",
                            mid,
                            "method",
                            &mut tx_app_err,
                        )?;
                    }
                    if let Some(ref wid) = wid_q {
                        let ws = tx
                            .query_row(
                                "SELECT studio_id FROM workspaces WHERE id = ?1",
                                [wid],
                                |r| r.get::<_, String>(0),
                            )
                            .optional()?;
                        let Some(ws_studio) = ws else {
                            tx_app_err =
                                Some(AppError::NotFound(format!("workspace `{wid}` not found")));
                            return Err(os_db::DbError::InvalidData("not found".into()));
                        };
                        if ws_studio != view_q {
                            tx_app_err = Some(AppError::InvalidArgument(format!(
                                "workspace `{wid}` studio `{ws_studio}` does not match employee view_kind `{view_q}`"
                            )));
                            return Err(os_db::DbError::InvalidData("studio mismatch".into()));
                        }
                    }

                    let now = now_ms();
                    let id = req_q.unwrap_or_else(|| format!("emp_{}", Uuid::new_v4().simple()));
                    let existing = tx
                        .query_row("SELECT * FROM employees WHERE id = ?1", [&id], Employee::read)
                        .optional()?;
                    let role_changed = existing.as_ref().is_some_and(|e| e.role_id != role_q);
                    let view_changed = existing.as_ref().is_some_and(|e| e.view_kind != view_q);
                    let ws_changed = existing.as_ref().is_some_and(|e| e.workspace_id != wid_q);
                    let identity_changed = role_changed || view_changed || ws_changed;
                    let config_changed = existing.as_ref().is_some_and(|e| {
                        e.combo_hub_id != cid_q || e.method_id != mid_q || hub_q.is_some()
                    });

                    let emp_threads: Vec<String> = if identity_changed || config_changed {
                        let mut stmt = tx.prepare(
                            "SELECT id, status, workspace_id FROM threads WHERE employee_id = ?1 AND archived = 0 ORDER BY id ASC",
                        )?;
                        let list = stmt
                            .query_map([&id], |r| {
                                Ok((
                                    r.get::<_, String>(0)?,
                                    r.get::<_, String>(1)?,
                                    r.get::<_, String>(2)?,
                                ))
                            })?
                            .collect::<Result<Vec<_>, _>>()?;
                        if identity_changed {
                            for (tid, status, thr_ws_id) in &list {
                                if matches!(status.as_str(), "running" | "blocked")
                                    || os_db::has_active_resource_lease(tx, tid, now)?
                                {
                                    tx_app_err = Some(AppError::Conflict(format!(
                                        "cannot change identity for employee `{id}` while thread `{tid}` is active (`{status}`)"
                                    )));
                                    return Err(os_db::DbError::Conflict(
                                        "active employee thread".into(),
                                    ));
                                }
                                if view_changed && wid_q.is_none() {
                                    let ws_studio: Option<String> = tx
                                        .query_row(
                                            "SELECT studio_id FROM workspaces WHERE id = ?1",
                                            [thr_ws_id],
                                            |r| r.get(0),
                                        )
                                        .optional()?;
                                    if ws_studio.as_deref() != Some(view_q.as_str()) {
                                        tx_app_err = Some(AppError::Conflict(format!(
                                            "cannot change employee `{id}` view_kind to `{view_q}` while thread `{tid}` belongs to workspace `{thr_ws_id}`"
                                        )));
                                        return Err(os_db::DbError::Conflict(
                                            "incompatible thread workspace studio".into(),
                                        ));
                                    }
                                }
                            }
                        }
                        let tids: Vec<String> = list.into_iter().map(|(tid, _, _)| tid).collect();
                        if tids.iter().any(|tid| !locked_set.contains(tid.as_str())) {
                            retry_tids = Some(tids);
                            return Err(os_db::DbError::Conflict("retry thread locks".into()));
                        }
                        tids
                    } else {
                        Vec::new()
                    };

                    let model_hub = match hub_q {
                        Some(hub) => hub,
                        None => match existing.as_ref() {
                            Some(e) => serde_json::from_str(&e.model_hub_json).map_err(|err| {
                                tx_app_err = Some(AppError::Database(format!(
                                    "corrupt employee `{}` model_hub_json: {err}",
                                    e.id
                                )));
                                os_db::DbError::InvalidData("corrupt model_hub_json".into())
                            })?,
                            None => ModelCombinationHub::default(),
                        },
                    };
                    let model_hub_json = serde_json::to_string(&model_hub).map_err(|e| {
                        tx_app_err = Some(AppError::InvalidArgument(e.to_string()));
                        os_db::DbError::InvalidData(e.to_string())
                    })?;

                    let row = Employee {
                        id: id.clone(),
                        department_id: dept_q,
                        name: name_q,
                        persona_prompt: persona_q,
                        avatar_kind: avatar_q,
                        role_id: role_q,
                        method_id: mid_q,
                        combo_hub_id: cid_q,
                        model_hub_json,
                        workspace_id: wid_q.clone(),
                        view_kind: view_q,
                        status: existing
                            .as_ref()
                            .map_or_else(|| "idle".to_string(), |e| e.status.clone()),
                        sort_order: sort_order
                            .map(i64::from)
                            .unwrap_or_else(|| existing.as_ref().map_or(0, |e| e.sort_order)),
                        created_at_ms: existing.as_ref().map_or(now, |e| e.created_at_ms),
                        updated_at_ms: now,
                    };
                    OsDb::save_employee_tx(tx, &row)?;
                    if row.combo_hub_id.is_some() {
                        OsDb::clear_config_notice_conn(tx, "employee", &row.id)?;
                    }
                    if identity_changed && !emp_threads.is_empty() {
                        tx.execute(
                            "UPDATE threads
                             SET role_id = ?1,
                                 studio_id = ?2,
                                 workspace_id = COALESCE(?3, workspace_id),
                                 updated_at_ms = max(updated_at_ms, ?4)
                             WHERE employee_id = ?5 AND archived = 0",
                            params![&row.role_id, &row.view_kind, wid_q.as_deref(), now, &row.id],
                        )?;
                    }
                    let synced = recompute_employee_threads_tx(
                        tx,
                        PoolSnapshotRef {
                            endpoints: &endpoints,
                            healthy: &healthy_endpoints,
                            quota_guards: &qg,
                        },
                        &emp_threads,
                        &row.role_id,
                        now,
                        &mut tx_app_err,
                    )?;
                    let _ = OsDb::bump_config_version_conn(tx)?;
                    let missing = OsDb::get_config_notice_conn(tx, "employee", &row.id)?;
                    let rec = employee_to_record(row, missing).map_err(|e| {
                        tx_app_err = Some(e);
                        os_db::DbError::InvalidData("employee record decode".into())
                    })?;
                    Ok((rec, synced, view_changed || ws_changed))
                });
                if let Some(next_tids) = retry_tids {
                    return Ok::<_, AppError>(EmployeeTxOutcome::RetryWithLocks(next_tids));
                }
                match res {
                    Ok((rec, synced, evict)) => {
                        Ok(EmployeeTxOutcome::Committed(Box::new(rec), synced, evict))
                    }
                    Err(err) => Err(tx_app_err.unwrap_or_else(|| AppError::from(err))),
                }
            })
            .await
            .map_err(|e| AppError::Runtime(format!("upsert employee failed: {e}")))??;

            match outcome {
                EmployeeTxOutcome::RetryWithLocks(next_tids) => {
                    drop(thread_locks);
                    locked_tids = next_tids;
                    if attempt + 1 >= MAX_THREAD_LOCK_RETRIES {
                        return Err(AppError::Conflict(
                            "upsert_employee exceeded thread lock retry limit under concurrent thread creation".into(),
                        ));
                    }
                }
                EmployeeTxOutcome::Committed(record, updated_threads, evict_cache) => {
                    if !updated_threads.is_empty() {
                        #[cfg(test)]
                        self.maybe_pause_after_commit().await;
                    }
                    for item in updated_threads {
                        crate::sync_track_quota_guard(&self.quota_guards, &item.track);
                        if evict_cache && self.runtime.evict_thread(&item.thread_id).await {
                            continue;
                        }
                        self.runtime
                            .sync_cached_role_and_track(&item.thread_id, item.role_id, item.track)
                            .await?;
                    }
                    drop(thread_locks);
                    return Ok(*record);
                }
            }
        }
        unreachable!("loop returns on commit or retry cap")
    }

    /// IPC #63: `delete_employee`
    pub async fn delete_employee(&self, id: &str) -> Result<(), AppError> {
        let emp_id = id.trim().to_string();
        if emp_id.is_empty() {
            return Err(AppError::InvalidArgument(
                "employee id must not be empty".into(),
            ));
        }
        let app = self.clone();
        tokio::spawn(async move {
            let _employee_lock = app.lock_thread_config(&employee_lock_key(&emp_id)).await;
            let affected_tids = query_employee_thread_ids(&app.db, &emp_id, false).await?;
            let mut thread_locks = Vec::with_capacity(affected_tids.len());
            for tid in &affected_tids {
                thread_locks.push(app.lock_thread_config(tid).await);
            }
            let db = app.db.clone();
            let eid = emp_id.clone();
            tokio::task::spawn_blocking(move || {
                let mut missing = false;
                db.write_transaction(|tx| {
                    tx.execute(
                        "DELETE FROM config_notices WHERE scope_kind = 'employee' AND scope_id = ?1",
                        [&eid],
                    )?;
                    if tx.execute("DELETE FROM employees WHERE id = ?1", [&eid])? == 0 {
                        missing = true;
                        return Ok(());
                    }
                    let _ = OsDb::bump_config_version_conn(tx)?;
                    Ok(())
                })?;
                if missing {
                    return Err(AppError::NotFound(format!("employee `{eid}` not found")));
                }
                Ok::<_, AppError>(())
            })
            .await
            .map_err(|e| AppError::Runtime(format!("delete employee failed: {e}")))??;
            for tid in &affected_tids {
                let _ = app.runtime.evict_thread(tid).await;
            }
            drop(thread_locks);
            Ok::<_, AppError>(())
        })
        .await
        .map_err(|e| AppError::Runtime(format!("delete employee task failed: {e}")))?
    }

    /// IPC #64: `set_employee_method_hub`
    pub async fn set_employee_method_hub(
        &self,
        employee_id: &str,
        method_id: Option<&str>,
        combo_hub_id: Option<&str>,
        overrides: Option<ModelCombinationHub>,
    ) -> Result<EmployeeRecord, AppError> {
        let emp_id = employee_id.trim().to_string();
        if emp_id.is_empty() {
            return Err(AppError::InvalidArgument(
                "employee_id must not be empty".into(),
            ));
        }
        let trim_opt = |v: Option<&str>| {
            v.map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        };
        let method_id = trim_opt(method_id);
        let combo_hub_id = trim_opt(combo_hub_id);
        let overrides_json = overrides
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| AppError::InvalidArgument(e.to_string()))?;

        let app = self.clone();
        tokio::spawn(async move {
            app.set_employee_method_hub_supervised(emp_id, method_id, combo_hub_id, overrides_json)
                .await
        })
        .await
        .map_err(|e| AppError::Runtime(format!("set employee method hub task failed: {e}")))?
    }

    async fn set_employee_method_hub_supervised(
        &self,
        emp_id: String,
        method_id: Option<String>,
        combo_hub_id: Option<String>,
        overrides_json: Option<String>,
    ) -> Result<EmployeeRecord, AppError> {
        let _employee_lock = self.lock_thread_config(&employee_lock_key(&emp_id)).await;
        let mut locked_tids = query_employee_thread_ids(&self.db, &emp_id, true).await?;

        for attempt in 0..MAX_THREAD_LOCK_RETRIES {
            locked_tids.sort();
            locked_tids.dedup();
            let mut thread_locks = Vec::with_capacity(locked_tids.len());
            for tid in &locked_tids {
                thread_locks.push(self.lock_thread_config(tid).await);
            }
            let (endpoints, healthy_endpoints) =
                snapshot_endpoints_async(&self.pool_router).await?;

            let db = self.db.clone();
            let qg = self.quota_guards.clone();
            let (eid_q, mid_q, cid_q, overrides_q) = (
                emp_id.clone(),
                method_id.clone(),
                combo_hub_id.clone(),
                overrides_json.clone(),
            );
            let locked_set_owned = locked_tids.clone();

            let outcome = tokio::task::spawn_blocking(move || {
                let locked_set: HashSet<&str> =
                    locked_set_owned.iter().map(String::as_str).collect();
                let mut tx_app_err: Option<AppError> = None;
                let mut retry_tids: Option<Vec<String>> = None;
                let res = db.write_transaction(|tx| {
                    let emp_threads: Vec<String> = {
                        let mut stmt = tx.prepare(
                            "SELECT id FROM threads WHERE employee_id = ?1 AND archived = 0 ORDER BY id ASC",
                        )?;
                        let rows = stmt.query_map([&eid_q], |r| r.get::<_, String>(0))?;
                        rows.collect::<Result<Vec<_>, _>>()?
                    };
                    if emp_threads
                        .iter()
                        .any(|tid| !locked_set.contains(tid.as_str()))
                    {
                        retry_tids = Some(emp_threads);
                        return Err(os_db::DbError::Conflict("retry thread locks".into()));
                    }
                    if let Some(ref mid) = mid_q {
                        check_row_exists_tx(
                            tx,
                            "SELECT EXISTS(SELECT 1 FROM sop_methods WHERE id = ?1)",
                            mid,
                            "method",
                            &mut tx_app_err,
                        )?;
                    }
                    if let Some(ref cid) = cid_q {
                        check_row_exists_tx(
                            tx,
                            "SELECT EXISTS(SELECT 1 FROM combo_hubs WHERE id = ?1)",
                            cid,
                            "combo_hub",
                            &mut tx_app_err,
                        )?;
                    }
                    let now = now_ms();
                    let Some(updated_row) = OsDb::set_employee_method_hub_tx(
                        tx,
                        &eid_q,
                        mid_q.as_deref(),
                        cid_q.as_deref(),
                        overrides_q.as_deref(),
                        now,
                    )?
                    else {
                        tx_app_err =
                            Some(AppError::NotFound(format!("employee `{eid_q}` not found")));
                        return Err(os_db::DbError::InvalidData("not found".into()));
                    };
                    let synced = recompute_employee_threads_tx(
                        tx,
                        PoolSnapshotRef {
                            endpoints: &endpoints,
                            healthy: &healthy_endpoints,
                            quota_guards: &qg,
                        },
                        &emp_threads,
                        &updated_row.role_id,
                        now,
                        &mut tx_app_err,
                    )?;
                    let _ = OsDb::bump_config_version_conn(tx)?;
                    let rec = employee_to_record(updated_row, None).map_err(|e| {
                        tx_app_err = Some(e);
                        os_db::DbError::InvalidData("employee record decode".into())
                    })?;
                    Ok((rec, synced))
                });
                if let Some(next_tids) = retry_tids {
                    return Ok::<_, AppError>(EmployeeTxOutcome::RetryWithLocks(next_tids));
                }
                match res {
                    Ok((rec, synced)) => {
                        Ok(EmployeeTxOutcome::Committed(Box::new(rec), synced, false))
                    }
                    Err(err) => Err(tx_app_err.unwrap_or_else(|| AppError::from(err))),
                }
            })
            .await
            .map_err(|e| AppError::Runtime(format!("set employee method hub failed: {e}")))??;

            match outcome {
                EmployeeTxOutcome::RetryWithLocks(next_tids) => {
                    drop(thread_locks);
                    locked_tids = next_tids;
                    if attempt + 1 >= MAX_THREAD_LOCK_RETRIES {
                        return Err(AppError::Conflict(
                            "set_employee_method_hub exceeded thread lock retry limit under concurrent thread creation".into(),
                        ));
                    }
                }
                EmployeeTxOutcome::Committed(record, updated_threads, _) => {
                    if !updated_threads.is_empty() {
                        #[cfg(test)]
                        self.maybe_pause_after_commit().await;
                    }
                    for item in updated_threads {
                        crate::sync_track_quota_guard(&self.quota_guards, &item.track);
                        self.runtime
                            .sync_cached_track(&item.thread_id, item.track)
                            .await?;
                    }
                    drop(thread_locks);
                    return Ok(*record);
                }
            }
        }
        unreachable!("loop returns on commit or retry cap")
    }
}
