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
        self.write_transaction(|tx| Self::save_employee_tx(tx, employee))
    }

    /// Persists an employee row inside an existing SQLite write transaction.
    pub fn save_employee_tx(
        tx: &rusqlite::Transaction<'_>,
        employee: &Employee,
    ) -> Result<(), DbError> {
        validate_json(&employee.model_hub_json, "employees.model_hub_json")?;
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
    }

    /// Deletes an employee by `id`.
    ///
    /// # Errors
    /// Returns [`DbError::LockPoisoned`] or [`DbError::Sqlite`] if the delete fails.
    pub fn delete_employee(&self, id: &str) -> Result<bool, DbError> {
        self.write_transaction(|tx| {
            tx.execute(
                "DELETE FROM config_notices WHERE scope_kind = 'employee' AND scope_id = ?1",
                [id],
            )?;
            Ok(tx.execute("DELETE FROM employees WHERE id = ?1", [id])? == 1)
        })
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
        Ok(self.delete_custom_combo_hub_with_threads(id)?.is_some())
    }

    /// Deletes a non-built-in combo hub inside an existing write transaction, persists degradation
    /// notices, and returns the `thread_id`s whose `combo_hub_id` was set (`None` if no row exists).
    ///
    /// # Errors
    /// Returns [`DbError::Conflict`] for built-in hubs or [`DbError::Sqlite`] on failure.
    pub fn delete_custom_combo_hub_tx(
        tx: &rusqlite::Transaction<'_>,
        id: &str,
    ) -> Result<Option<Vec<String>>, DbError> {
        let builtin: Option<bool> = tx
            .query_row(
                "SELECT is_builtin FROM combo_hubs WHERE id = ?1",
                [id],
                |row| row.get(0),
            )
            .optional()?;
        match builtin {
            None => Ok(None),
            Some(true) => Err(DbError::Conflict(format!(
                "built-in combo hub `{id}` cannot be deleted"
            ))),
            Some(false) => {
                let affected_threads = {
                    let mut stmt = tx.prepare("SELECT id FROM threads WHERE combo_hub_id = ?1")?;
                    let rows = stmt.query_map([id], |r| r.get::<_, String>(0))?;
                    rows.collect::<Result<Vec<_>, _>>()?
                };
                let now_ms: i64 = tx.query_row(
                    "SELECT CAST(unixepoch('subsec') * 1000 AS INTEGER)",
                    [],
                    |r| r.get(0),
                )?;
                tx.execute(
                    "INSERT INTO config_notices (scope_kind, scope_id, missing_combo_hub_id, updated_at_ms)
                     SELECT 'thread', id, ?1, ?2 FROM threads WHERE combo_hub_id = ?1
                     ON CONFLICT(scope_kind, scope_id) DO UPDATE SET
                         missing_combo_hub_id = excluded.missing_combo_hub_id,
                         updated_at_ms = excluded.updated_at_ms",
                    params![id, now_ms],
                )?;
                tx.execute(
                    "INSERT INTO config_notices (scope_kind, scope_id, missing_combo_hub_id, updated_at_ms)
                     SELECT 'employee', id, ?1, ?2 FROM employees WHERE combo_hub_id = ?1
                     ON CONFLICT(scope_kind, scope_id) DO UPDATE SET
                         missing_combo_hub_id = excluded.missing_combo_hub_id,
                         updated_at_ms = excluded.updated_at_ms",
                    params![id, now_ms],
                )?;
                tx.execute("DELETE FROM combo_hubs WHERE id = ?1", [id])?;
                Ok(Some(affected_threads))
            }
        }
    }

    /// Deletes a non-built-in combo hub, persists degradation notices, and returns the
    /// `thread_id`s whose `combo_hub_id` was cleared (`None` if no row exists).
    pub fn delete_custom_combo_hub_with_threads(
        &self,
        id: &str,
    ) -> Result<Option<Vec<String>>, DbError> {
        self.write_transaction(|tx| Self::delete_custom_combo_hub_tx(tx, id))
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

    /// Reads a persisted `missing_combo_hub_id` notice for `(scope_kind, scope_id)`.
    pub fn get_config_notice(
        &self,
        scope_kind: &str,
        scope_id: &str,
    ) -> Result<Option<String>, DbError> {
        self.with_conn(|conn| Self::get_config_notice_conn(conn, scope_kind, scope_id))
    }

    /// Reads a persisted `missing_combo_hub_id` notice using an existing SQLite connection/transaction.
    pub fn get_config_notice_conn(
        conn: &rusqlite::Connection,
        scope_kind: &str,
        scope_id: &str,
    ) -> Result<Option<String>, DbError> {
        Ok(conn
            .query_row(
                "SELECT missing_combo_hub_id FROM config_notices WHERE scope_kind = ?1 AND scope_id = ?2",
                params![scope_kind, scope_id],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Lists all persisted `config_notices` keyed by `(scope_kind, scope_id)`.
    pub fn list_config_notices(
        &self,
    ) -> Result<std::collections::HashMap<(String, String), String>, DbError> {
        self.with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT scope_kind, scope_id, missing_combo_hub_id FROM config_notices")?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    (r.get::<_, String>(0)?, r.get::<_, String>(1)?),
                    r.get::<_, String>(2)?,
                ))
            })?;
            let mut map = std::collections::HashMap::new();
            for row in rows {
                let (k, v) = row?;
                map.insert(k, v);
            }
            Ok(map)
        })
    }

    /// Clears a persisted `config_notices` entry for `(scope_kind, scope_id)`.
    pub fn clear_config_notice(&self, scope_kind: &str, scope_id: &str) -> Result<(), DbError> {
        self.with_conn(|conn| Self::clear_config_notice_conn(conn, scope_kind, scope_id))
    }

    /// Clears a persisted `config_notices` entry inside an existing connection or transaction.
    pub fn clear_config_notice_conn(
        conn: &rusqlite::Connection,
        scope_kind: &str,
        scope_id: &str,
    ) -> Result<(), DbError> {
        conn.execute(
            "DELETE FROM config_notices WHERE scope_kind = ?1 AND scope_id = ?2",
            params![scope_kind, scope_id],
        )?;
        Ok(())
    }

    /// Seeds default `role_profiles` for `role_id` idempotently.
    ///
    /// # Errors
    /// Returns [`DbError::InvalidData`] if `role_id` is empty or whitespace, or [`DbError::Sqlite`] / [`DbError::LockPoisoned`] on failure.
    pub fn ensure_role_profiles(&self, role_id: &str, now_ms: i64) -> Result<(), DbError> {
        self.write_transaction(|tx| seed_default_role_profiles_tx(tx, role_id, now_ms))
    }
}
