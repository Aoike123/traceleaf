//! Persistence methods for dynamic departments, employees, combo hubs, and N:M method bindings.

// Rust guideline compliant 2026-10-09

use crate::{
    ComboHub, DbError, Department, Employee, MethodComboBindingRow, OsDb, select_rows,
    validate_json,
};
use rusqlite::{OptionalExtension, Transaction, params};

/// Default tier definitions used when seeding `role_profiles` for custom dynamic employee roles.
const DEFAULT_ROLE_TIERS: [(&str, &str, &str, &str, i64); 3] = [
    ("flagship", "Flagship", "gpt-5.4", "high", 1_000_000),
    ("balanced", "Balanced", "gpt-5.4-mini", "medium", 250_000),
    ("budget", "Budget", "gpt-5.4-mini", "low", 50_000),
];

const LIST_METHOD_COMBO_BINDINGS_SQL: &str =
    "SELECT method_id, combo_hub_id, is_recommended, sort_order
     FROM method_combo_bindings
     ORDER BY method_id ASC, sort_order ASC, combo_hub_id ASC";

/// Idempotently seeds `flagship`, `balanced`, and `budget` `role_profiles` rows for `role_id`.
///
/// # Errors
/// Returns [`DbError::InvalidData`] if `role_id` is empty or whitespace, or [`DbError::Sqlite`] if SQLite rejects the insert.
pub fn seed_default_role_profiles_tx(
    tx: &Transaction<'_>,
    role_id: &str,
    now_ms: i64,
) -> Result<(), DbError> {
    if role_id.trim().is_empty() {
        return Err(DbError::InvalidData("role_id must not be empty".into()));
    }
    for (tier, label, model, effort, cap) in DEFAULT_ROLE_TIERS {
        let profile_id = format!("{role_id}:{tier}");
        let name = format!("{role_id} / {label}");
        tx.execute(
            "INSERT INTO role_profiles(
                profile_id, role_id, tier, name, model, reasoning_effort,
                daily_token_cap, created_at, updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)
            ON CONFLICT DO NOTHING",
            params![profile_id, role_id, tier, name, model, effort, cap, now_ms],
        )?;
    }
    Ok(())
}

impl OsDb {
    lookup!(department, Department, id: &str);
    lookup!(combo_hub, ComboHub, id: &str);
    lookup!(employee, Employee, id: &str);

    /// Lists all departments ordered by `sort_order ASC, created_at_ms ASC, id ASC`.
    ///
    /// # Errors
    /// Returns [`DbError::LockPoisoned`] or [`DbError::Sqlite`] if the query fails.
    pub fn list_departments(&self) -> Result<Vec<Department>, DbError> {
        self.select(
            "SELECT * FROM departments ORDER BY sort_order ASC, created_at_ms ASC, id ASC",
            [],
            Department::read,
        )
    }

    /// Inserts or updates a department record.
    ///
    /// # Errors
    /// Returns [`DbError::LockPoisoned`] or [`DbError::Sqlite`] if the write fails.
    pub fn save_department(&self, department: &Department) -> Result<(), DbError> {
        self.with_conn(|conn| {
            department.write(
                conn,
                "ON CONFLICT(id) DO UPDATE SET
                    name = excluded.name,
                    description = excluded.description,
                    sort_order = excluded.sort_order,
                    updated_at_ms = excluded.updated_at_ms",
            )?;
            Ok(())
        })
    }

    /// Deletes a department (cascading its employees via foreign key).
    ///
    /// # Errors
    /// Returns [`DbError::LockPoisoned`] or [`DbError::Sqlite`] if the delete fails.
    pub fn delete_department(&self, id: &str) -> Result<bool, DbError> {
        self.with_conn(|conn| Ok(conn.execute("DELETE FROM departments WHERE id = ?1", [id])? == 1))
    }

    /// Lists employees, optionally filtered by `department_id`.
    ///
    /// # Errors
    /// Returns [`DbError::LockPoisoned`] or [`DbError::Sqlite`] if the query fails.
    pub fn list_employees(&self, department_id: Option<&str>) -> Result<Vec<Employee>, DbError> {
        self.select(
            "SELECT * FROM employees
             WHERE ?1 IS NULL OR department_id = ?1
             ORDER BY sort_order ASC, created_at_ms ASC, id ASC",
            [department_id],
            Employee::read,
        )
    }

    /// Inserts or updates an employee and ensures `role_profiles` exist for `employee.role_id`.
    ///
    /// # Errors
    /// Returns [`DbError::InvalidData`] if `employee.model_hub_json` is invalid JSON or `role_id` is blank,
    /// or [`DbError::Sqlite`] / [`DbError::LockPoisoned`] on database failure.
    pub fn save_employee(&self, employee: &Employee) -> Result<(), DbError> {
        validate_json(&employee.model_hub_json, "employees.model_hub_json")?;
        self.write_transaction(|tx| {
            seed_default_role_profiles_tx(tx, &employee.role_id, employee.updated_at_ms)?;
            employee.write(
                tx,
                "ON CONFLICT(id) DO UPDATE SET
                    department_id = excluded.department_id,
                    name = excluded.name,
                    persona_prompt = excluded.persona_prompt,
                    avatar_kind = excluded.avatar_kind,
                    role_id = excluded.role_id,
                    method_id = excluded.method_id,
                    combo_hub_id = excluded.combo_hub_id,
                    model_hub_json = excluded.model_hub_json,
                    workspace_id = excluded.workspace_id,
                    view_kind = excluded.view_kind,
                    status = excluded.status,
                    sort_order = excluded.sort_order,
                    updated_at_ms = excluded.updated_at_ms",
            )?;
            Ok(())
        })
    }

    /// Deletes an employee by `id`.
    ///
    /// # Errors
    /// Returns [`DbError::LockPoisoned`] or [`DbError::Sqlite`] if the delete fails.
    pub fn delete_employee(&self, id: &str) -> Result<bool, DbError> {
        self.with_conn(|conn| Ok(conn.execute("DELETE FROM employees WHERE id = ?1", [id])? == 1))
    }

    /// Lists all combo hubs ordered with built-in hubs first, then creation time.
    ///
    /// # Errors
    /// Returns [`DbError::LockPoisoned`] or [`DbError::Sqlite`] if the query fails.
    pub fn list_combo_hubs(&self) -> Result<Vec<ComboHub>, DbError> {
        self.select(
            "SELECT * FROM combo_hubs ORDER BY is_builtin DESC, created_at_ms ASC, id ASC",
            [],
            ComboHub::read,
        )
    }

    /// Inserts or updates a combo hub record.
    ///
    /// Preserves the existing `is_builtin` flag and `created_at_ms` when updating an existing row.
    ///
    /// # Errors
    /// Returns [`DbError::InvalidData`] if JSON fields are malformed, or [`DbError::Sqlite`] /
    /// [`DbError::LockPoisoned`] on database failure.
    pub fn save_combo_hub(&self, hub: &ComboHub) -> Result<(), DbError> {
        validate_json(&hub.primary_track_json, "combo_hubs.primary_track_json")?;
        validate_json(
            &hub.step_assignments_json,
            "combo_hubs.step_assignments_json",
        )?;
        self.with_conn(|conn| {
            hub.write(
                conn,
                "ON CONFLICT(id) DO UPDATE SET
                    name = excluded.name,
                    description = excluded.description,
                    primary_track_json = excluded.primary_track_json,
                    step_assignments_json = excluded.step_assignments_json,
                    param_priority = excluded.param_priority,
                    updated_at_ms = excluded.updated_at_ms",
            )?;
            Ok(())
        })
    }

    /// Deletes a non-built-in combo hub and clears any references cleanly.
    ///
    /// Returns `Ok(false)` when no row exists, or `Err(DbError::Conflict)` when `is_builtin` is true.
    ///
    /// # Errors
    /// Returns [`DbError::Conflict`] for built-in hubs or [`DbError::Sqlite`] / [`DbError::LockPoisoned`] on failure.
    pub fn delete_custom_combo_hub(&self, id: &str) -> Result<bool, DbError> {
        self.write_transaction(|tx| {
            let builtin: Option<bool> = tx
                .query_row(
                    "SELECT is_builtin FROM combo_hubs WHERE id = ?1",
                    [id],
                    |row| row.get(0),
                )
                .optional()?;
            match builtin {
                None => Ok(false),
                Some(true) => Err(DbError::Conflict(format!(
                    "built-in combo hub `{id}` cannot be deleted"
                ))),
                Some(false) => {
                    tx.execute("DELETE FROM combo_hubs WHERE id = ?1", [id])?;
                    Ok(true)
                }
            }
        })
    }

    /// Lists all N:M bindings between `sop_methods` and `combo_hubs`.
    ///
    /// # Errors
    /// Returns [`DbError::LockPoisoned`] or [`DbError::Sqlite`] if the query fails.
    pub fn list_method_combo_bindings(&self) -> Result<Vec<MethodComboBindingRow>, DbError> {
        self.select(
            LIST_METHOD_COMBO_BINDINGS_SQL,
            [],
            MethodComboBindingRow::read,
        )
    }

    /// Upserts or removes an N:M binding between a method and a combo hub, returning all bindings.
    ///
    /// # Errors
    /// Returns [`DbError::Sqlite`] (including foreign-key constraint errors) or [`DbError::LockPoisoned`] on failure.
    pub fn set_method_combo_binding(
        &self,
        method_id: &str,
        combo_hub_id: &str,
        is_recommended: bool,
        sort_order: i64,
        unlink: bool,
    ) -> Result<Vec<MethodComboBindingRow>, DbError> {
        self.write_transaction(|tx| {
            if unlink {
                tx.execute(
                    "DELETE FROM method_combo_bindings WHERE method_id = ?1 AND combo_hub_id = ?2",
                    params![method_id, combo_hub_id],
                )?;
            } else {
                tx.execute(
                    "INSERT INTO method_combo_bindings (method_id, combo_hub_id, is_recommended, sort_order)
                     VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(method_id, combo_hub_id) DO UPDATE SET
                        is_recommended = excluded.is_recommended,
                        sort_order = excluded.sort_order",
                    params![method_id, combo_hub_id, is_recommended, sort_order],
                )?;
            }
            Ok(select_rows(
                tx,
                LIST_METHOD_COMBO_BINDINGS_SQL,
                [],
                MethodComboBindingRow::read,
            )?)
        })
    }

    /// Seeds default `role_profiles` for `role_id` idempotently.
    ///
    /// # Errors
    /// Returns [`DbError::InvalidData`] if `role_id` is empty or whitespace, or [`DbError::Sqlite`] / [`DbError::LockPoisoned`] on failure.
    pub fn ensure_role_profiles(&self, role_id: &str, now_ms: i64) -> Result<(), DbError> {
        self.write_transaction(|tx| seed_default_role_profiles_tx(tx, role_id, now_ms))
    }
}
