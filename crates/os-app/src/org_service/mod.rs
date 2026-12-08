// Rust guideline compliant 2026-10-09

//! Organization service (`#58-#69`): dynamic departments, employees (bots),
//! N:M `sop_methods <-> combo_hubs`, and zero-restart thread `ComboHub` / `UsagePriority` switching.

mod employee;
mod hub;
mod legacy_thread;

use std::collections::{HashMap, HashSet};

use os_core::time::now_ms;
use os_db::{ComboHub, Department, Employee, MethodComboBindingRow};
use os_pool::{ManagedPoolRouter, PoolEndpoint};
use os_runtime::ExecutionTrack;
use serde_json::Value;
use uuid::Uuid;

use crate::{
    MeridianApp,
    dto::{
        ComboHubRecord, DepartmentRecord, EmployeeRecord, EmployeeViewKind, MethodComboBinding,
        ModelCombinationHub, ParamPriority, RoleCombinationSlot, UpsertDepartmentRequest,
    },
    error::AppError,
};

/// Bounded retry cap when concurrent thread creation/binding expands the set of
/// per-thread config locks needed before committing an employee or combo-hub mutation.
pub(super) const MAX_THREAD_LOCK_RETRIES: usize = 32;

pub(super) fn employee_lock_key(employee_id: &str) -> String {
    format!("__employee__:{employee_id}")
}

pub(super) async fn snapshot_endpoints_async(
    pool_router: &ManagedPoolRouter,
) -> Result<(Vec<PoolEndpoint>, HashMap<String, HashSet<String>>), AppError> {
    let statuses = pool_router
        .statuses_async()
        .await
        .map_err(|e| AppError::Runtime(e.to_string()))?;
    Ok(crate::config_resolver::snapshot_endpoints_from_statuses(
        &statuses,
    ))
}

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
            let _ = db.bump_config_version()?;
            Ok::<_, AppError>(())
        })
        .await
        .map_err(|e| AppError::Runtime(format!("delete department failed: {e}")))?
    }
}
