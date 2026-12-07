// Rust guideline compliant 2026-10-09

//! Organization service (`#58–#69`): dynamic departments, employees (bots),
//! N:M `sop_methods <-> combo_hubs`, and zero-restart thread `ComboHub` / `UsagePriority` switching.

use os_core::time::now_ms;
use os_db::{
    ComboHub, Department, Employee, MethodComboBindingRow, rusqlite::OptionalExtension,
    rusqlite::params,
};
use os_runtime::ExecutionTrack;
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
    match raw {
        "code" => Ok(EmployeeViewKind::Code),
        "video" => Ok(EmployeeViewKind::Video),
        other => Err(AppError::Database(format!("invalid view_kind `{other}`"))),
    }
}

fn view_kind_str(kind: EmployeeViewKind) -> &'static str {
    match kind {
        EmployeeViewKind::Code => "code",
        EmployeeViewKind::Video => "video",
    }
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

pub(crate) fn employee_to_record(row: Employee) -> Result<EmployeeRecord, AppError> {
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
    Ok(ComboHubRecord {
        id: row.id,
        name: row.name,
        description: row.description,
        primary_track,
        step_assignments,
        param_priority: ParamPriority::from_str_lossy(&row.param_priority),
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
            db.list_employees(dept.as_deref())?
                .into_iter()
                .map(employee_to_record)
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
        if dept_id.is_empty() || name.is_empty() || role_id.is_empty() {
            return Err(AppError::InvalidArgument(
                "employee department_id, name, and role_id must not be empty".into(),
            ));
        }
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || {
            if db.department(&dept_id)?.is_none() {
                return Err(AppError::NotFound(format!("department `{dept_id}` not found")));
            }
            let combo_hub_id = request
                .combo_hub_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            if let Some(ref cid) = combo_hub_id
                && db.combo_hub(cid)?.is_none()
            {
                return Err(AppError::NotFound(format!("combo_hub `{cid}` not found")));
            }
            let method_id = request
                .method_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            if let Some(ref mid) = method_id
                && db.sop_method(mid)?.is_none()
            {
                return Err(AppError::NotFound(format!("method `{mid}` not found")));
            }
            let workspace_id = request
                .workspace_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            if let Some(ref wid) = workspace_id {
                let ws = db
                    .workspace(wid)?
                    .ok_or_else(|| AppError::NotFound(format!("workspace `{wid}` not found")))?;
                let expected_studio = view_kind_str(request.view_kind);
                if ws.studio_id != expected_studio {
                    return Err(AppError::InvalidArgument(format!(
                        "workspace `{wid}` studio `{}` does not match employee view_kind `{expected_studio}`",
                        ws.studio_id
                    )));
                }
            }

            let now = now_ms();
            let id = request
                .id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("emp_{}", Uuid::new_v4().simple()));
            let existing = db.employee(&id)?;
            let model_hub = request.model_hub.unwrap_or_else(|| {
                existing
                    .as_ref()
                    .and_then(|e| serde_json::from_str(&e.model_hub_json).ok())
                    .unwrap_or_default()
            });
            let model_hub_json = serde_json::to_string(&model_hub)
                .map_err(|e| AppError::InvalidArgument(e.to_string()))?;

            let avatar_kind = if request.avatar_kind.trim().is_empty() {
                "orb".to_string()
            } else {
                request.avatar_kind.trim().to_string()
            };
            let row = Employee {
                id,
                department_id: dept_id,
                name,
                persona_prompt: request.persona_prompt,
                avatar_kind,
                role_id,
                method_id,
                combo_hub_id,
                model_hub_json,
                workspace_id,
                view_kind: view_kind_str(request.view_kind).to_string(),
                status: existing
                    .as_ref()
                    .map(|e| e.status.clone())
                    .unwrap_or_else(|| "idle".to_string()),
                sort_order: request
                    .sort_order
                    .map(i64::from)
                    .unwrap_or_else(|| existing.as_ref().map_or(0, |e| e.sort_order)),
                created_at_ms: existing.as_ref().map_or(now, |e| e.created_at_ms),
                updated_at_ms: now,
            };
            db.save_employee(&row)?;
            employee_to_record(row)
        })
        .await
        .map_err(|e| AppError::Runtime(format!("upsert employee failed: {e}")))?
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
            employee_to_record(row)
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
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || match db.delete_custom_combo_hub(&hub_id) {
            Ok(true) => Ok(()),
            Ok(false) => Err(AppError::NotFound(format!(
                "combo_hub `{hub_id}` not found"
            ))),
            Err(os_db::DbError::Conflict(msg)) => Err(AppError::InvalidArgument(msg)),
            Err(err) => Err(AppError::from(err)),
        })
        .await
        .map_err(|e| AppError::Runtime(format!("delete combo hub failed: {e}")))?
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

        let db = self.db.clone();
        let hub_id_q = hub_id.clone();
        let tid_q = tid.clone();
        let usage_clone = usage_priority.clone();
        let pinned_clone = explicit_pinned.clone();
        let emp_clone = emp_id.clone();

        let hub_record = tokio::task::spawn_blocking(move || {
            if db.thread(&tid_q)?.is_none() {
                return Err(AppError::NotFound(format!("thread `{tid_q}` not found")));
            }
            let hub_record = match &hub_id_q {
                Some(cid) => {
                    let row = db
                        .combo_hub(cid)?
                        .ok_or_else(|| AppError::NotFound(format!("combo_hub `{cid}` not found")))?;
                    let record = combo_hub_to_record(row)?;
                    if let Some(ref track) = record.primary_track {
                        validate_execution_track(track)?;
                    }
                    Some(record)
                }
                None => None,
            };

            let now = now_ms();
            db.write_transaction(|tx| {
                tx.execute(
                    "UPDATE threads SET combo_hub_id = ?1, updated_at_ms = ?2 WHERE id = ?3",
                    params![hub_id_q.as_deref(), now, &tid_q],
                )?;

                if let Some(ref usage) = usage_clone {
                    let usage_json = serde_json::to_string(usage).map_err(|e| {
                        os_db::DbError::Sqlite(os_db::rusqlite::Error::ToSqlConversionFailure(
                            Box::new(e),
                        ))
                    })?;
                    tx.execute(
                        "UPDATE threads SET usage_priority_json = ?1, updated_at_ms = ?2 WHERE id = ?3",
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
                    let existing_model_hub: Option<String> = tx
                        .query_row(
                            "SELECT model_hub_json FROM employees WHERE id = ?1",
                            [employee_id],
                            |r| r.get(0),
                        )
                        .optional()?;
                    if let Some(raw_hub) = existing_model_hub {
                        let next_model_hub_json = if let Some(ref usage) = usage_clone {
                            let mut hub_cfg: ModelCombinationHub =
                                serde_json::from_str(&raw_hub).unwrap_or_default();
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
                    }
                }

                Ok(())
            })?;

            Ok::<_, AppError>(hub_record)
        })
        .await
        .map_err(|e| AppError::Runtime(format!("switch thread combo hub failed: {e}")))??;

        let primary_track = if let Some(hub) = hub_record {
            for slot in &hub.step_assignments {
                crate::register_fallback_guard(
                    &self.quota_guards,
                    &slot.primary_pool_id,
                    &slot.fallback_pool_ids,
                );
            }
            hub.primary_track
        } else {
            None
        };

        if let Some(track) = primary_track {
            return self.switch_track(&tid, track).await;
        }

        let db = self.db.clone();
        let tid_fetch = tid.clone();
        let row = tokio::task::spawn_blocking(move || {
            db.thread(&tid_fetch)?
                .ok_or_else(|| AppError::NotFound(format!("thread `{tid_fetch}` not found")))
        })
        .await
        .map_err(|e| AppError::Runtime(format!("reload thread failed: {e}")))??;
        thread_summary_from_db(row)
    }
}
