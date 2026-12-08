// Rust guideline compliant 2026-10-09

//! Organization service (`#58–#69`): dynamic departments, employees (bots),
//! N:M `sop_methods <-> combo_hubs`, and zero-restart thread `ComboHub` / `UsagePriority` switching.

use std::collections::HashSet;

use os_core::time::now_ms;

/// Bounded retry cap when concurrent thread creation/binding expands the set of
/// per-thread config locks needed before committing an employee or combo-hub mutation.
const MAX_THREAD_LOCK_RETRIES: usize = 32;
use os_db::{
    ComboHub, Department, Employee, MethodComboBindingRow, rusqlite::OptionalExtension,
    rusqlite::params,
};
use os_runtime::{AgentRuntime, ExecutionTrack};
use serde_json::Value;
use uuid::Uuid;

use crate::{
    MeridianApp,
    dto::{
        ComboHubRecord, DepartmentRecord, EmployeeRecord, EmployeeViewKind, MethodComboBinding,
        ModelCombinationHub, ParamPriority, RoleCombinationSlot, ThreadSummary,
        UpsertComboHubRequest, UpsertDepartmentRequest, UpsertEmployeeRequest, UsagePriority,
    },
    error::AppError,
    turn_service::{thread_summary_from_db, validate_execution_track},
};

fn parse_view_kind(raw: &str) -> Result<EmployeeViewKind, AppError> {
    EmployeeViewKind::new(raw)
        .map_err(|msg| AppError::Database(format!("invalid view_kind: {msg}")))
}

pub(crate) fn department_to_record(row: Department) -> DepartmentRecord {
    DepartmentRecord {
        id: row.id,
        name: row.name,
        description: row.description,
        sort_order: i32::try_from(row.sort_order).unwrap_or(0),
        created_at_ms: row.created_at_ms,
        updated_at_ms: row.updated_at_ms,
    }
}

pub(crate) fn employee_to_record(
    row: Employee,
    missing_combo_hub: Option<String>,
) -> Result<EmployeeRecord, AppError> {
    let view_kind = parse_view_kind(&row.view_kind)?;
    let model_hub: ModelCombinationHub = serde_json::from_str(&row.model_hub_json)
        .map_err(|e| AppError::Database(format!("corrupt employee model_hub_json: {e}")))?;
    Ok(EmployeeRecord {
        id: row.id,
        department_id: row.department_id,
        name: row.name,
        persona_prompt: row.persona_prompt,
        avatar_kind: row.avatar_kind,
        role_id: row.role_id,
        method_id: row.method_id,
        combo_hub_id: row.combo_hub_id,
        model_hub,
        workspace_id: row.workspace_id,
        view_kind,
        status: row.status,
        sort_order: i32::try_from(row.sort_order).unwrap_or(0),
        missing_combo_hub,
        created_at_ms: row.created_at_ms,
        updated_at_ms: row.updated_at_ms,
    })
}

pub(crate) fn combo_hub_to_record(row: ComboHub) -> Result<ComboHubRecord, AppError> {
    let track_val: Value = serde_json::from_str(&row.primary_track_json)
        .map_err(|e| AppError::Database(format!("corrupt combo_hub primary_track_json: {e}")))?;
    let primary_track: Option<ExecutionTrack> = if track_val.is_null() {
        None
    } else {
        Some(
            serde_json::from_value(track_val)
                .map_err(|e| AppError::Database(format!("invalid primary_track: {e}")))?,
        )
    };
    let step_assignments: Vec<RoleCombinationSlot> =
        serde_json::from_str(&row.step_assignments_json)
            .map_err(|e| AppError::Database(format!("invalid step_assignments_json: {e}")))?;
    let param_priority = ParamPriority::from_str_checked(&row.param_priority)
        .map_err(|e| AppError::Database(format!("corrupt combo_hub param_priority: {e}")))?;
    Ok(ComboHubRecord {
        id: row.id,
        name: row.name,
        description: row.description,
        primary_track,
        step_assignments,
        param_priority,
        is_builtin: row.is_builtin,
        created_at_ms: row.created_at_ms,
        updated_at_ms: row.updated_at_ms,
    })
}

pub(crate) fn binding_to_dto(row: MethodComboBindingRow) -> MethodComboBinding {
    MethodComboBinding {
        method_id: row.method_id,
        combo_hub_id: row.combo_hub_id,
        is_recommended: row.is_recommended,
        sort_order: i32::try_from(row.sort_order).unwrap_or(0),
    }
}

impl MeridianApp {
    /// IPC #58: `list_departments`
    pub async fn list_departments(&self) -> Result<Vec<DepartmentRecord>, AppError> {
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || {
            Ok::<_, AppError>(
                db.list_departments()?
                    .into_iter()
                    .map(department_to_record)
                    .collect(),
            )
        })
        .await
        .map_err(|e| AppError::Runtime(format!("list departments failed: {e}")))?
    }

    /// IPC #59: `upsert_department`
    pub async fn upsert_department(
        &self,
        request: UpsertDepartmentRequest,
    ) -> Result<DepartmentRecord, AppError> {
        let name = request.name.trim().to_string();
        if name.is_empty() {
            return Err(AppError::InvalidArgument(
                "department name must not be empty".into(),
            ));
        }
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || {
            let now = now_ms();
            let id = request
                .id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("dept_{}", Uuid::new_v4().simple()));
            let existing = db.department(&id)?;
            let row = Department {
                id,
                name,
                description: request.description,
                sort_order: request
                    .sort_order
                    .map(i64::from)
                    .unwrap_or_else(|| existing.as_ref().map_or(0, |d| d.sort_order)),
                created_at_ms: existing.as_ref().map_or(now, |d| d.created_at_ms),
                updated_at_ms: now,
            };
            db.save_department(&row)?;
            Ok::<_, AppError>(department_to_record(row))
        })
        .await
        .map_err(|e| AppError::Runtime(format!("upsert department failed: {e}")))?
    }

    /// IPC #60: `delete_department`
    pub async fn delete_department(&self, id: &str) -> Result<(), AppError> {
        let dept_id = id.trim().to_string();
        if dept_id.is_empty() {
            return Err(AppError::InvalidArgument(
                "department id must not be empty".into(),
            ));
        }
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || {
            if !db.delete_department(&dept_id)? {
                return Err(AppError::NotFound(format!(
                    "department `{dept_id}` not found"
                )));
            }
            Ok::<_, AppError>(())
        })
        .await
        .map_err(|e| AppError::Runtime(format!("delete department failed: {e}")))?
    }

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
        let request_id = request
            .id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let combo_hub_id = request
            .combo_hub_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let method_id = request
            .method_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let workspace_id = request
            .workspace_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let avatar_kind = if request.avatar_kind.trim().is_empty() {
            "orb".to_string()
        } else {
            request.avatar_kind.trim().to_string()
        };
        let persona_prompt = request.persona_prompt;
        let model_hub_override = request.model_hub;
        let sort_order = request.sort_order;

        let endpoints: Vec<os_pool::PoolEndpoint> = self
            .pool_router
            .statuses()
            .map_err(|e| AppError::Runtime(e.to_string()))?
            .into_iter()
            .map(|st| st.endpoint)
            .collect();
        let healthy_endpoints =
            crate::config_resolver::preload_healthy_endpoints(&endpoints, Some(&self.pool_router))?;

        let mut locked_tids: Vec<String> = if let Some(ref eid) = request_id {
            let db = self.db.clone();
            let eid_q = eid.clone();
            let next_role = role_id.clone();
            tokio::task::spawn_blocking(move || {
                db.with_conn(|conn| {
                    let cur_role: Option<String> = conn
                        .query_row(
                            "SELECT role_id FROM employees WHERE id = ?1",
                            [&eid_q],
                            |r| r.get(0),
                        )
                        .optional()?;
                    if cur_role.as_deref().is_some_and(|r| r != next_role) {
                        let mut stmt = conn.prepare(
                            "SELECT id FROM threads WHERE employee_id = ?1 AND archived = 0 ORDER BY id ASC",
                        )?;
                        let rows = stmt.query_map([&eid_q], |r| r.get::<_, String>(0))?;
                        Ok(rows.collect::<Result<Vec<_>, _>>()?)
                    } else {
                        Ok(Vec::new())
                    }
                })
            })
            .await
            .map_err(|e| AppError::Runtime(format!("query employee threads failed: {e}")))??
        } else {
            Vec::new()
        };

        for attempt in 0..MAX_THREAD_LOCK_RETRIES {
            locked_tids.sort();
            locked_tids.dedup();
            let mut thread_locks = Vec::with_capacity(locked_tids.len());
            for tid in &locked_tids {
                thread_locks.push(self.lock_thread_config(tid).await);
            }

            let db = self.db.clone();
            let quota_guards = self.quota_guards.clone();
            let endpoints_q = endpoints.clone();
            let healthy_q = healthy_endpoints.clone();
            let dept_id_q = dept_id.clone();
            let name_q = name.clone();
            let role_id_q = role_id.clone();
            let view_kind_q = view_kind.clone();
            let request_id_q = request_id.clone();
            let combo_hub_id_q = combo_hub_id.clone();
            let method_id_q = method_id.clone();
            let workspace_id_q = workspace_id.clone();
            let avatar_kind_q = avatar_kind.clone();
            let persona_prompt_q = persona_prompt.clone();
            let model_hub_q = model_hub_override.clone();
            let locked_set_owned = locked_tids.clone();

            enum UpsertTxOutcome {
                Committed(Box<EmployeeRecord>, Vec<(String, String, ExecutionTrack)>),
                RetryWithLocks(Vec<String>),
            }

            let outcome = tokio::task::spawn_blocking(move || {
                let locked_set: HashSet<&str> =
                    locked_set_owned.iter().map(String::as_str).collect();
                let mut tx_app_err: Option<AppError> = None;
                let mut retry_tids: Option<Vec<String>> = None;
                let res = db.write_transaction(|tx| {
                    let dept_exists: bool = tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM departments WHERE id = ?1)",
                        [&dept_id_q],
                        |r| r.get(0),
                    )?;
                    if !dept_exists {
                        tx_app_err = Some(AppError::NotFound(format!(
                            "department `{dept_id_q}` not found"
                        )));
                        return Err(os_db::DbError::InvalidData("not found".into()));
                    }
                    if let Some(ref cid) = combo_hub_id_q {
                        let hub_exists: bool = tx.query_row(
                            "SELECT EXISTS(SELECT 1 FROM combo_hubs WHERE id = ?1)",
                            [cid],
                            |r| r.get(0),
                        )?;
                        if !hub_exists {
                            tx_app_err =
                                Some(AppError::NotFound(format!("combo_hub `{cid}` not found")));
                            return Err(os_db::DbError::InvalidData("not found".into()));
                        }
                    }
                    if let Some(ref mid) = method_id_q {
                        let method_exists: bool = tx.query_row(
                            "SELECT EXISTS(SELECT 1 FROM sop_methods WHERE id = ?1)",
                            [mid],
                            |r| r.get(0),
                        )?;
                        if !method_exists {
                            tx_app_err =
                                Some(AppError::NotFound(format!("method `{mid}` not found")));
                            return Err(os_db::DbError::InvalidData("not found".into()));
                        }
                    }
                    if let Some(ref wid) = workspace_id_q {
                        let ws = tx
                            .query_row(
                                "SELECT studio_id FROM workspaces WHERE id = ?1",
                                [wid],
                                |r| r.get::<_, String>(0),
                            )
                            .optional()?;
                        let Some(ws_studio_id) = ws else {
                            tx_app_err =
                                Some(AppError::NotFound(format!("workspace `{wid}` not found")));
                            return Err(os_db::DbError::InvalidData("not found".into()));
                        };
                        if ws_studio_id != view_kind_q {
                            tx_app_err = Some(AppError::InvalidArgument(format!(
                                "workspace `{wid}` studio `{ws_studio_id}` does not match employee view_kind `{view_kind_q}`"
                            )));
                            return Err(os_db::DbError::InvalidData("studio mismatch".into()));
                        }
                    }

                    let now = now_ms();
                    let id = request_id_q
                        .clone()
                        .unwrap_or_else(|| format!("emp_{}", Uuid::new_v4().simple()));
                    let existing = tx
                        .query_row("SELECT * FROM employees WHERE id = ?1", [&id], Employee::read)
                        .optional()?;
                    let role_changed = existing
                        .as_ref()
                        .is_some_and(|e| e.role_id != role_id_q);

                    let emp_threads: Vec<(String, String)> = if role_changed {
                        let mut stmt = tx.prepare(
                            "SELECT id, status FROM threads WHERE employee_id = ?1 AND archived = 0",
                        )?;
                        let rows = stmt.query_map([&id], |r| {
                            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                        })?;
                        let list = rows.collect::<Result<Vec<_>, _>>()?;
                        if let Some((active_tid, active_status)) = list
                            .iter()
                            .find(|(_, st)| matches!(st.as_str(), "running" | "blocked"))
                        {
                            tx_app_err = Some(AppError::Conflict(format!(
                                "cannot change role_id for employee `{id}` while thread `{active_tid}` is `{active_status}`"
                            )));
                            return Err(os_db::DbError::Conflict("active employee thread".into()));
                        }
                        if list.iter().any(|(tid, _)| !locked_set.contains(tid.as_str())) {
                            retry_tids = Some(list.into_iter().map(|(tid, _)| tid).collect());
                            return Err(os_db::DbError::Conflict("retry thread locks".into()));
                        }
                        list
                    } else {
                        Vec::new()
                    };

                    let model_hub = match model_hub_q {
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
                        department_id: dept_id_q,
                        name: name_q,
                        persona_prompt: persona_prompt_q,
                        avatar_kind: avatar_kind_q,
                        role_id: role_id_q.clone(),
                        method_id: method_id_q,
                        combo_hub_id: combo_hub_id_q,
                        model_hub_json,
                        workspace_id: workspace_id_q,
                        view_kind: view_kind_q,
                        status: existing
                            .as_ref()
                            .map(|e| e.status.clone())
                            .unwrap_or_else(|| "idle".to_string()),
                        sort_order: sort_order
                            .map(i64::from)
                            .unwrap_or_else(|| existing.as_ref().map_or(0, |e| e.sort_order)),
                        created_at_ms: existing.as_ref().map_or(now, |e| e.created_at_ms),
                        updated_at_ms: now,
                    };

                    os_db::OsDb::save_employee_tx(tx, &row)?;
                    if row.combo_hub_id.is_some() {
                        os_db::OsDb::clear_config_notice_conn(tx, "employee", &row.id)?;
                    }

                    let mut synced_threads = Vec::new();
                    if role_changed {
                        tx.execute(
                            "UPDATE threads SET role_id = ?1, updated_at_ms = max(updated_at_ms, ?2)
                             WHERE employee_id = ?3 AND archived = 0",
                            params![&row.role_id, now, &row.id],
                        )?;
                        for (tid, _) in emp_threads {
                            let plan = crate::config_resolver::resolve_thread_effective_track_tx(
                                tx,
                                &endpoints_q,
                                healthy_q.clone(),
                                Some(&quota_guards),
                                &tid,
                            )
                            .map_err(|e| {
                                tx_app_err = Some(AppError::Runtime(e.to_string()));
                                os_db::DbError::InvalidData("resolve track failed".into())
                            })?;
                            let encoded_track = serde_json::to_string(&plan.track).map_err(|e| {
                                os_db::DbError::Sqlite(os_db::rusqlite::Error::ToSqlConversionFailure(
                                    Box::new(e),
                                ))
                            })?;
                            tx.execute(
                                "UPDATE threads SET track_json = ?1, updated_at_ms = max(updated_at_ms, ?2) WHERE id = ?3",
                                params![encoded_track, now, &tid],
                            )?;
                            synced_threads.push((tid, row.role_id.clone(), plan.track));
                        }
                    }

                    let missing = os_db::OsDb::get_config_notice_conn(tx, "employee", &row.id)?;
                    let rec = employee_to_record(row, missing).map_err(|e| {
                        tx_app_err = Some(e);
                        os_db::DbError::InvalidData("employee record decode".into())
                    })?;
                    Ok((rec, synced_threads))
                });
                if let Some(next_tids) = retry_tids {
                    return Ok::<_, AppError>(UpsertTxOutcome::RetryWithLocks(next_tids));
                }
                match res {
                    Ok((rec, synced)) => Ok(UpsertTxOutcome::Committed(Box::new(rec), synced)),
                    Err(err) => Err(tx_app_err.unwrap_or_else(|| AppError::from(err))),
                }
            })
            .await
            .map_err(|e| AppError::Runtime(format!("upsert employee failed: {e}")))??;

            match outcome {
                UpsertTxOutcome::RetryWithLocks(next_tids) => {
                    drop(thread_locks);
                    locked_tids = next_tids;
                    if attempt + 1 >= MAX_THREAD_LOCK_RETRIES {
                        return Err(AppError::Conflict(
                            "upsert_employee exceeded thread lock retry limit under concurrent thread creation".into(),
                        ));
                    }
                }
                UpsertTxOutcome::Committed(record, updated_threads) => {
                    if !updated_threads.is_empty() {
                        #[cfg(test)]
                        self.maybe_pause_after_commit().await;
                    }
                    for (tid, next_role, next_track) in updated_threads {
                        crate::sync_track_quota_guard(&self.quota_guards, &next_track);
                        self.runtime
                            .sync_cached_role_and_track(&tid, next_role, next_track)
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
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || {
            if !db.delete_employee(&emp_id)? {
                return Err(AppError::NotFound(format!("employee `{emp_id}` not found")));
            }
            Ok::<_, AppError>(())
        })
        .await
        .map_err(|e| AppError::Runtime(format!("delete employee failed: {e}")))?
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
        let method_id = method_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let combo_hub_id = combo_hub_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || {
            let mut row = db
                .employee(&emp_id)?
                .ok_or_else(|| AppError::NotFound(format!("employee `{emp_id}` not found")))?;
            if let Some(ref mid) = method_id
                && db.sop_method(mid)?.is_none()
            {
                return Err(AppError::NotFound(format!("method `{mid}` not found")));
            }
            if let Some(ref cid) = combo_hub_id
                && db.combo_hub(cid)?.is_none()
            {
                return Err(AppError::NotFound(format!("combo_hub `{cid}` not found")));
            }
            row.method_id = method_id;
            row.combo_hub_id = combo_hub_id;
            if let Some(hub_overrides) = overrides {
                row.model_hub_json = serde_json::to_string(&hub_overrides)
                    .map_err(|e| AppError::InvalidArgument(e.to_string()))?;
            }
            row.updated_at_ms = now_ms();
            db.save_employee(&row)?;
            db.clear_config_notice("employee", &emp_id)?;
            employee_to_record(row, None)
        })
        .await
        .map_err(|e| AppError::Runtime(format!("set employee method hub failed: {e}")))?
    }

    /// IPC #65: `list_combo_hubs`
    pub async fn list_combo_hubs(&self) -> Result<Vec<ComboHubRecord>, AppError> {
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || {
            db.list_combo_hubs()?
                .into_iter()
                .map(combo_hub_to_record)
                .collect::<Result<Vec<_>, _>>()
        })
        .await
        .map_err(|e| AppError::Runtime(format!("list combo hubs failed: {e}")))?
    }

    /// IPC #66: `upsert_combo_hub`
    pub async fn upsert_combo_hub(
        &self,
        request: UpsertComboHubRequest,
    ) -> Result<ComboHubRecord, AppError> {
        let name = request.name.trim().to_string();
        if name.is_empty() {
            return Err(AppError::InvalidArgument(
                "combo hub name must not be empty".into(),
            ));
        }
        if let Some(ref track) = request.primary_track {
            validate_execution_track(track)?;
        }
        let db = self.db.clone();
        let record = tokio::task::spawn_blocking(move || {
            let now = now_ms();
            let id = request
                .id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("hub_{}", Uuid::new_v4().simple()));
            let existing = db.combo_hub(&id)?;
            let primary_track_json = match request.primary_track {
                Some(ref track) => serde_json::to_string(track)
                    .map_err(|e| AppError::InvalidArgument(e.to_string()))?,
                None => "null".to_string(),
            };
            let step_assignments_json = serde_json::to_string(&request.step_assignments)
                .map_err(|e| AppError::InvalidArgument(e.to_string()))?;
            let row = ComboHub {
                id,
                name,
                description: request.description,
                primary_track_json,
                step_assignments_json,
                param_priority: request.param_priority.as_str().to_string(),
                is_builtin: existing.as_ref().is_some_and(|h| h.is_builtin),
                created_at_ms: existing.as_ref().map_or(now, |h| h.created_at_ms),
                updated_at_ms: now,
            };
            db.save_combo_hub(&row)?;
            combo_hub_to_record(row)
        })
        .await
        .map_err(|e| AppError::Runtime(format!("upsert combo hub failed: {e}")))??;

        if let Some(track) = record.primary_track.as_ref() {
            crate::sync_track_quota_guard(&self.quota_guards, track);
        }
        for slot in &record.step_assignments {
            crate::register_fallback_guard(
                &self.quota_guards,
                &slot.primary_pool_id,
                &slot.fallback_pool_ids,
            );
        }
        Ok(record)
    }

    /// IPC #67: `delete_combo_hub`
    pub async fn delete_combo_hub(&self, id: &str) -> Result<(), AppError> {
        let hub_id = id.trim().to_string();
        if hub_id.is_empty() {
            return Err(AppError::InvalidArgument(
                "combo hub id must not be empty".into(),
            ));
        }
        let endpoints: Vec<os_pool::PoolEndpoint> = self
            .pool_router
            .statuses()
            .map_err(|e| AppError::Runtime(e.to_string()))?
            .into_iter()
            .map(|st| st.endpoint)
            .collect();
        let healthy =
            crate::config_resolver::preload_healthy_endpoints(&endpoints, Some(&self.pool_router))?;

        let mut locked_tids: Vec<String> = {
            let db = self.db.clone();
            let hid = hub_id.clone();
            tokio::task::spawn_blocking(move || {
                db.with_conn(|conn| {
                    let mut stmt = conn.prepare(
                        "SELECT id FROM threads WHERE combo_hub_id = ?1 ORDER BY id ASC",
                    )?;
                    let rows = stmt.query_map([&hid], |r| r.get::<_, String>(0))?;
                    Ok(rows.collect::<Result<Vec<_>, _>>()?)
                })
            })
            .await
            .map_err(|e| AppError::Runtime(format!("query hub threads failed: {e}")))??
        };

        for attempt in 0..MAX_THREAD_LOCK_RETRIES {
            locked_tids.sort();
            locked_tids.dedup();
            let mut thread_locks = Vec::with_capacity(locked_tids.len());
            for tid in &locked_tids {
                thread_locks.push(self.lock_thread_config(tid).await);
            }

            let db = self.db.clone();
            let hid = hub_id.clone();
            let eps = endpoints.clone();
            let healthy_ref = healthy.clone();
            let qg = self.quota_guards.clone();
            let locked_set_owned = locked_tids.clone();

            enum DeleteHubOutcome {
                Committed(Vec<(String, ExecutionTrack)>),
                RetryWithLocks(Vec<String>),
            }

            let outcome = tokio::task::spawn_blocking(move || {
                let locked_set: HashSet<&str> =
                    locked_set_owned.iter().map(String::as_str).collect();
                let mut tx_app_err: Option<AppError> = None;
                let mut retry_tids: Option<Vec<String>> = None;
                let res = db.write_transaction(|tx| {
                    let current_affected: Vec<String> = {
                        let mut stmt =
                            tx.prepare("SELECT id FROM threads WHERE combo_hub_id = ?1")?;
                        let rows = stmt.query_map([&hid], |r| r.get::<_, String>(0))?;
                        rows.collect::<Result<Vec<_>, _>>()?
                    };
                    if current_affected
                        .iter()
                        .any(|tid| !locked_set.contains(tid.as_str()))
                    {
                        retry_tids = Some(current_affected);
                        return Err(os_db::DbError::Conflict("retry thread locks".into()));
                    }

                    let Some(affected_threads) =
                        os_db::OsDb::delete_custom_combo_hub_tx(tx, &hid)?
                    else {
                        tx_app_err =
                            Some(AppError::NotFound(format!("combo_hub `{hid}` not found")));
                        return Err(os_db::DbError::InvalidData("not found".into()));
                    };

                    let mut updated = Vec::with_capacity(affected_threads.len());
                    for tid_q in affected_threads {
                        let plan = crate::config_resolver::resolve_thread_effective_track_tx(
                            tx,
                            &eps,
                            healthy_ref.clone(),
                            Some(&qg),
                            &tid_q,
                        )
                        .map_err(|e| os_db::DbError::InvalidData(e.to_string()))?;
                        let encoded = serde_json::to_string(&plan.track).map_err(|e| {
                            os_db::DbError::Sqlite(os_db::rusqlite::Error::ToSqlConversionFailure(
                                Box::new(e),
                            ))
                        })?;
                        tx.execute(
                            "UPDATE threads SET track_json = ?1, updated_at_ms = max(updated_at_ms, ?2) WHERE id = ?3",
                            params![encoded, now_ms(), &tid_q],
                        )?;
                        updated.push((tid_q, plan.track));
                    }
                    Ok(updated)
                });
                if let Some(next_tids) = retry_tids {
                    return Ok::<_, AppError>(DeleteHubOutcome::RetryWithLocks(next_tids));
                }
                match res {
                    Ok(updated) => Ok(DeleteHubOutcome::Committed(updated)),
                    Err(os_db::DbError::Conflict(msg)) => {
                        Err(tx_app_err.unwrap_or(AppError::InvalidArgument(msg)))
                    }
                    Err(err) => Err(tx_app_err.unwrap_or_else(|| AppError::from(err))),
                }
            })
            .await
            .map_err(|e| AppError::Runtime(format!("delete combo hub failed: {e}")))??;

            match outcome {
                DeleteHubOutcome::RetryWithLocks(next_tids) => {
                    drop(thread_locks);
                    locked_tids = next_tids;
                    if attempt + 1 >= MAX_THREAD_LOCK_RETRIES {
                        return Err(AppError::Conflict(
                            "delete_combo_hub exceeded thread lock retry limit under concurrent thread binding".into(),
                        ));
                    }
                }
                DeleteHubOutcome::Committed(updated_tracks) => {
                    if !updated_tracks.is_empty() {
                        #[cfg(test)]
                        self.maybe_pause_after_commit().await;
                    }
                    for (tid, plan) in updated_tracks {
                        crate::sync_track_quota_guard(&self.quota_guards, &plan);
                        if !self.runtime.evict_thread(&tid).await {
                            self.runtime.sync_cached_track(&tid, plan).await?;
                        }
                    }
                    drop(thread_locks);
                    return Ok(());
                }
            }
        }
        unreachable!("loop returns on commit or retry cap")
    }

    /// IPC #68: `link_method_combo_hub`
    pub async fn link_method_combo_hub(
        &self,
        method_id: &str,
        combo_hub_id: &str,
        is_recommended: Option<bool>,
        sort_order: Option<i32>,
        unlink: Option<bool>,
    ) -> Result<Vec<MethodComboBinding>, AppError> {
        let mid = method_id.trim().to_string();
        let cid = combo_hub_id.trim().to_string();
        if mid.is_empty() || cid.is_empty() {
            return Err(AppError::InvalidArgument(
                "method_id and combo_hub_id must not be empty".into(),
            ));
        }
        let do_unlink = unlink.unwrap_or(false);
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || {
            if !do_unlink {
                if db.sop_method(&mid)?.is_none() {
                    return Err(AppError::NotFound(format!("method `{mid}` not found")));
                }
                if db.combo_hub(&cid)?.is_none() {
                    return Err(AppError::NotFound(format!("combo_hub `{cid}` not found")));
                }
            }
            let rows = db.set_method_combo_binding(
                &mid,
                &cid,
                is_recommended.unwrap_or(true),
                i64::from(sort_order.unwrap_or(0)),
                do_unlink,
            )?;
            Ok::<_, AppError>(rows.into_iter().map(binding_to_dto).collect())
        })
        .await
        .map_err(|e| AppError::Runtime(format!("link method combo hub failed: {e}")))?
    }

    /// IPC #69: `switch_thread_combo_hub`
    pub async fn switch_thread_combo_hub(
        &self,
        thread_id: &str,
        combo_hub_id: Option<&str>,
        persist_for_employee_id: Option<&str>,
        usage_priority: Option<UsagePriority>,
        pinned_pool_id: Option<&str>,
    ) -> Result<ThreadSummary, AppError> {
        let tid = thread_id.trim().to_string();
        if tid.is_empty() {
            return Err(AppError::InvalidArgument(
                "thread_id must not be empty".into(),
            ));
        }
        let hub_id = combo_hub_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let emp_id = persist_for_employee_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let usage_priority = match usage_priority {
            Some(UsagePriority::Pinned { pool_id }) => {
                let trimmed = pool_id.trim();
                if trimmed.is_empty() {
                    return Err(AppError::InvalidArgument(
                        "pinned usage_priority requires non-empty pool_id".into(),
                    ));
                }
                Some(UsagePriority::Pinned {
                    pool_id: trimmed.to_string(),
                })
            }
            other => other,
        };
        let explicit_pinned = pinned_pool_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        // Serialize per-thread config mutations across SQLite transaction + runtime cache sync.
        let _thread_lock = self.lock_thread_config(&tid).await;
        let endpoints: Vec<os_pool::PoolEndpoint> = self
            .pool_router
            .statuses()
            .map_err(|e| AppError::Runtime(e.to_string()))?
            .into_iter()
            .map(|st| st.endpoint)
            .collect();
        let healthy_endpoints =
            crate::config_resolver::preload_healthy_endpoints(&endpoints, Some(&self.pool_router))?;

        let db = self.db.clone();
        let quota_guards = self.quota_guards.clone();
        let hub_id_q = hub_id.clone();
        let tid_q = tid.clone();
        let usage_clone = usage_priority.clone();
        let pinned_clone = explicit_pinned.clone();
        let emp_clone = emp_id.clone();

        let (updated_row, hub_record, effective_track, missing_notice) =
            tokio::task::spawn_blocking(move || {
                let mut tx_app_err: Option<AppError> = None;
                let tx_res = db.write_transaction(|tx| {
                    let mut thread = match tx
                        .query_row("SELECT * FROM threads WHERE id = ?1", [&tid_q], os_db::Thread::read)
                        .optional()?
                    {
                        Some(t) => t,
                        None => {
                            tx_app_err = Some(AppError::NotFound(format!("thread `{tid_q}` not found")));
                            return Err(os_db::DbError::InvalidData("not found".into()));
                        }
                    };
                    if emp_clone.is_none() && thread.employee_id.is_none() {
                        crate::config_resolver::claim_unowned_thread_if_unique_tx(tx, &mut thread)?;
                    }

                    if let Some(ref employee_id) = emp_clone {
                        let Some(emp) = tx
                            .query_row(
                                "SELECT * FROM employees WHERE id = ?1",
                                [employee_id],
                                Employee::read,
                            )
                            .optional()?
                        else {
                            tx_app_err =
                                Some(AppError::NotFound(format!("employee `{employee_id}` not found")));
                            return Err(os_db::DbError::InvalidData("not found".into()));
                        };
                        if emp.view_kind != thread.studio_id {
                            tx_app_err = Some(AppError::InvalidArgument(format!(
                                "employee `{employee_id}` studio `{}` does not match thread studio `{}`",
                                emp.view_kind, thread.studio_id
                            )));
                            return Err(os_db::DbError::InvalidData("studio mismatch".into()));
                        }
                        if emp
                            .workspace_id
                            .as_deref()
                            .is_some_and(|wid| wid != thread.workspace_id)
                        {
                            tx_app_err = Some(AppError::InvalidArgument(format!(
                                "employee `{employee_id}` belongs to a different workspace than thread `{tid_q}`"
                            )));
                            return Err(os_db::DbError::InvalidData("workspace mismatch".into()));
                        }
                        if thread
                            .employee_id
                            .as_deref()
                            .is_some_and(|owner| owner != employee_id)
                        {
                            tx_app_err = Some(AppError::InvalidArgument(format!(
                                "thread `{tid_q}` is owned by a different employee"
                            )));
                            return Err(os_db::DbError::InvalidData("employee ownership mismatch".into()));
                        }
                    }

                    let hub_record = match &hub_id_q {
                        Some(cid) => {
                            let Some(row) = tx
                                .query_row(
                                    "SELECT * FROM combo_hubs WHERE id = ?1",
                                    [cid],
                                    ComboHub::read,
                                )
                                .optional()?
                            else {
                                tx_app_err =
                                    Some(AppError::NotFound(format!("combo_hub `{cid}` not found")));
                                return Err(os_db::DbError::InvalidData("not found".into()));
                            };
                            match combo_hub_to_record(row) {
                                Ok(record) => {
                                    if let Some(ref track) = record.primary_track
                                        && let Err(err) = validate_execution_track(track)
                                    {
                                        tx_app_err = Some(err);
                                        return Err(os_db::DbError::InvalidData("invalid track".into()));
                                    }
                                    Some(record)
                                }
                                Err(err) => {
                                    tx_app_err = Some(err);
                                    return Err(os_db::DbError::InvalidData("corrupt combo hub".into()));
                                }
                            }
                        }
                        None => None,
                    };

                    let now = now_ms();
                    tx.execute(
                        "UPDATE threads SET combo_hub_id = ?1, updated_at_ms = ?2 WHERE id = ?3",
                        params![hub_id_q.as_deref(), now, &tid_q],
                    )?;
                    tx.execute(
                        "DELETE FROM config_notices WHERE scope_kind = 'thread' AND scope_id = ?1",
                        [&tid_q],
                    )?;

                    if let Some(ref usage) = usage_clone {
                        let usage_json = serde_json::to_string(usage).map_err(|e| {
                            os_db::DbError::Sqlite(os_db::rusqlite::Error::ToSqlConversionFailure(
                                Box::new(e),
                            ))
                        })?;
                        tx.execute(
                            "UPDATE threads
                             SET usage_priority_json = ?1, usage_priority_explicit = 1, updated_at_ms = ?2
                             WHERE id = ?3",
                            params![usage_json, now, &tid_q],
                        )?;
                        if pinned_clone.is_none() {
                            let derived_pinned = match usage {
                                UsagePriority::Pinned { pool_id } => Some(pool_id.as_str()),
                                UsagePriority::Matrix => None,
                            };
                            tx.execute(
                                "UPDATE threads SET pinned_pool_id = ?1, updated_at_ms = ?2 WHERE id = ?3",
                                params![derived_pinned, now, &tid_q],
                            )?;
                        }
                    }

                    if let Some(ref pid) = pinned_clone {
                        tx.execute(
                            "UPDATE threads SET pinned_pool_id = ?1, updated_at_ms = ?2 WHERE id = ?3",
                            params![pid, now, &tid_q],
                        )?;
                    }

                    if let Some(ref employee_id) = emp_clone {
                        let raw_hub: String = tx.query_row(
                            "SELECT model_hub_json FROM employees WHERE id = ?1",
                            [employee_id],
                            |r| r.get(0),
                        )?;
                        let next_model_hub_json = if let Some(ref usage) = usage_clone {
                            let mut hub_cfg: ModelCombinationHub = serde_json::from_str(&raw_hub)
                                .map_err(|e| {
                                    tx_app_err = Some(AppError::Database(format!(
                                        "corrupt employee `{employee_id}` model_hub_json: {e}"
                                    )));
                                    os_db::DbError::InvalidData(
                                        "corrupt employee model_hub_json".into(),
                                    )
                                })?;
                            hub_cfg.usage_priority = usage.clone();
                            serde_json::to_string(&hub_cfg).map_err(|e| {
                                os_db::DbError::Sqlite(
                                    os_db::rusqlite::Error::ToSqlConversionFailure(Box::new(e)),
                                )
                            })?
                        } else {
                            raw_hub
                        };
                        tx.execute(
                            "UPDATE employees SET combo_hub_id = ?1, model_hub_json = ?2, updated_at_ms = ?3 WHERE id = ?4",
                            params![hub_id_q.as_deref(), next_model_hub_json, now, employee_id],
                        )?;
                        tx.execute(
                            "DELETE FROM config_notices WHERE scope_kind = 'employee' AND scope_id = ?1",
                            [employee_id],
                        )?;
                    }

                    let preserve_existing_track = hub_record
                        .as_ref()
                        .is_some_and(|h| h.primary_track.is_none())
                        && usage_clone.is_none()
                        && pinned_clone.is_none();

                    let next_track = if preserve_existing_track {
                        match serde_json::from_str::<os_runtime::ExecutionTrack>(&thread.track_json) {
                            Ok(existing) => existing,
                            Err(_) => {
                                let plan = crate::config_resolver::resolve_thread_effective_track_tx(
                                    tx,
                                    &endpoints,
                                    healthy_endpoints.clone(),
                                    Some(&quota_guards),
                                    &tid_q,
                                )
                                .map_err(|e| {
                                    let err = AppError::Runtime(e.to_string());
                                    tx_app_err = Some(err);
                                    os_db::DbError::InvalidData("resolve track failed".into())
                                })?;
                                let encoded_track = serde_json::to_string(&plan.track).map_err(|e| {
                                    os_db::DbError::Sqlite(os_db::rusqlite::Error::ToSqlConversionFailure(
                                        Box::new(e),
                                    ))
                                })?;
                                tx.execute(
                                    "UPDATE threads SET track_json = ?1, updated_at_ms = ?2 WHERE id = ?3",
                                    params![encoded_track, now, &tid_q],
                                )?;
                                plan.track
                            }
                        }
                    } else {
                        let plan = crate::config_resolver::resolve_thread_effective_track_tx(
                            tx,
                            &endpoints,
                            healthy_endpoints.clone(),
                            Some(&quota_guards),
                            &tid_q,
                        )
                        .map_err(|e| {
                            let err = AppError::Runtime(e.to_string());
                            tx_app_err = Some(err);
                            os_db::DbError::InvalidData("resolve track failed".into())
                        })?;

                        let encoded_track = serde_json::to_string(&plan.track).map_err(|e| {
                            os_db::DbError::Sqlite(os_db::rusqlite::Error::ToSqlConversionFailure(
                                Box::new(e),
                            ))
                        })?;
                        tx.execute(
                            "UPDATE threads SET track_json = ?1, updated_at_ms = ?2 WHERE id = ?3",
                            params![encoded_track, now, &tid_q],
                        )?;
                        plan.track
                    };
                    let updated_row = tx.query_row(
                        "SELECT * FROM threads WHERE id = ?1",
                        [&tid_q],
                        os_db::Thread::read,
                    )?;
                    let missing_notice =
                        os_db::OsDb::get_config_notice_conn(tx, "thread", &tid_q)?;
                    Ok((updated_row, hub_record, next_track, missing_notice))
                });
                match tx_res {
                    Ok(ok) => Ok::<_, AppError>(ok),
                    Err(err) => Err(tx_app_err.unwrap_or_else(|| AppError::from(err))),
                }
            })
            .await
            .map_err(|e| AppError::Runtime(format!("switch thread combo hub failed: {e}")))??;

        if let Some(ref hub) = hub_record {
            for slot in &hub.step_assignments {
                crate::register_fallback_guard(
                    &self.quota_guards,
                    &slot.primary_pool_id,
                    &slot.fallback_pool_ids,
                );
            }
        }
        crate::sync_track_quota_guard(&self.quota_guards, &effective_track);
        self.runtime
            .sync_cached_track(&tid, effective_track)
            .await?;

        thread_summary_from_db(updated_row, missing_notice)
    }
}
