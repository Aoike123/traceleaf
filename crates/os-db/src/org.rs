//! Persistence methods for dynamic departments, employees, combo hubs, and N:M method bindings.

// Rust guideline compliant 2026-10-09

use std::collections::{HashMap, HashSet};

use crate::{
    ComboHub, DbError, Department, Employee, MethodComboBindingRow, OsDb, select_rows,
    validate_json,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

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
                let mut affected = Self::combo_hub_closure_conn(tx, id)?;
                Self::ensure_config_schema_conn(tx)?;
                let now_ms: i64 = tx.query_row(
                    "SELECT CAST(unixepoch('subsec') * 1000 AS INTEGER)",
                    [],
                    |r| r.get(0),
                )?;
                for tid in &affected.thread_ids {
                    tx.execute(
                        "INSERT INTO config_notices (scope_kind, scope_id, missing_combo_hub_id, updated_at_ms)
                         VALUES ('thread', ?1, ?2, ?3)
                         ON CONFLICT(scope_kind, scope_id) DO UPDATE SET
                             missing_combo_hub_id = excluded.missing_combo_hub_id,
                             updated_at_ms = excluded.updated_at_ms",
                        params![tid, id, now_ms],
                    )?;
                }
                for eid in &affected.employee_ids {
                    tx.execute(
                        "INSERT INTO config_notices (scope_kind, scope_id, missing_combo_hub_id, updated_at_ms)
                         VALUES ('employee', ?1, ?2, ?3)
                         ON CONFLICT(scope_kind, scope_id) DO UPDATE SET
                             missing_combo_hub_id = excluded.missing_combo_hub_id,
                             updated_at_ms = excluded.updated_at_ms",
                        params![eid, id, now_ms],
                    )?;
                }
                tx.execute(
                    "UPDATE threads SET combo_hub_explicit = 0 WHERE combo_hub_id = ?1",
                    [id],
                )?;
                tx.execute("DELETE FROM combo_hubs WHERE id = ?1", [id])?;
                let _ = Self::bump_config_version_conn(tx)?;
                Ok(Some(std::mem::take(&mut affected.thread_ids)))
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

    /// Idempotently ensures the `runtime_meta` table and `threads.combo_hub_explicit` column exist.
    ///
    /// # Errors
    /// Returns [`DbError::Sqlite`] if schema inspection or DDL fails.
    pub fn ensure_config_schema_conn(conn: &Connection) -> Result<(), DbError> {
        let has_meta: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'runtime_meta')",
            [],
            |r| r.get(0),
        )?;
        let has_explicit: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('threads') WHERE name = 'combo_hub_explicit')",
            [],
            |r| r.get(0),
        )?;
        if has_meta && has_explicit {
            return Ok(());
        }
        let query_only: bool = conn
            .pragma_query_value(None, "query_only", |r| r.get(0))
            .unwrap_or(false);
        if query_only {
            return Ok(());
        }
        if !has_meta {
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS runtime_meta (
                   key   TEXT PRIMARY KEY NOT NULL,
                   value TEXT NOT NULL
                 );
                 INSERT OR IGNORE INTO runtime_meta (key, value) VALUES ('config_version', '1');",
            )?;
        }
        if !has_explicit {
            conn.execute_batch(
                "ALTER TABLE threads
                   ADD COLUMN combo_hub_explicit INTEGER NOT NULL DEFAULT 0 CHECK (combo_hub_explicit IN (0, 1));
                 UPDATE threads SET combo_hub_explicit = 1 WHERE combo_hub_id IS NOT NULL;",
            )?;
        }
        Ok(())
    }

    /// Reads the monotonic `runtime_meta.config_version` counter (`1` if uninitialized).
    ///
    /// # Errors
    /// Returns [`DbError::Sqlite`] or [`DbError::InvalidData`] if the stored value is non-numeric.
    pub fn get_config_version_conn(conn: &Connection) -> Result<i64, DbError> {
        let has_meta: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'runtime_meta')",
            [],
            |r| r.get(0),
        )?;
        if !has_meta {
            Self::ensure_config_schema_conn(conn)?;
            let now_exists: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'runtime_meta')",
                [],
                |r| r.get(0),
            )?;
            if !now_exists {
                return Ok(1);
            }
        }
        let raw: Option<String> = conn
            .query_row(
                "SELECT value FROM runtime_meta WHERE key = 'config_version'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        match raw {
            Some(text) => text.trim().parse::<i64>().map_err(|e| {
                DbError::InvalidData(format!("invalid runtime_meta.config_version `{text}`: {e}"))
            }),
            None => Ok(1),
        }
    }

    /// Reads the monotonic `runtime_meta.config_version` counter.
    ///
    /// # Errors
    /// Returns [`DbError::LockPoisoned`], [`DbError::Sqlite`], or [`DbError::InvalidData`] on failure.
    pub fn get_config_version(&self) -> Result<i64, DbError> {
        self.with_conn(Self::get_config_version_conn)
    }

    /// Atomically increments `runtime_meta.config_version` inside an existing connection or transaction.
    ///
    /// # Errors
    /// Returns [`DbError::Sqlite`] or [`DbError::InvalidData`] if the increment fails.
    pub fn bump_config_version_conn(conn: &Connection) -> Result<i64, DbError> {
        Self::ensure_config_schema_conn(conn)?;
        let next_raw: String = conn.query_row(
            "INSERT INTO runtime_meta (key, value) VALUES ('config_version', '2')
             ON CONFLICT(key) DO UPDATE SET
               value = CAST(CAST(runtime_meta.value AS INTEGER) + 1 AS TEXT)
             RETURNING value",
            [],
            |r| r.get(0),
        )?;
        next_raw.trim().parse::<i64>().map_err(|e| {
            DbError::InvalidData(format!(
                "invalid runtime_meta.config_version `{next_raw}`: {e}"
            ))
        })
    }

    /// Atomically increments `runtime_meta.config_version` inside a write transaction.
    ///
    /// # Errors
    /// Returns [`DbError::LockPoisoned`], [`DbError::Sqlite`], or [`DbError::InvalidData`] on failure.
    pub fn bump_config_version(&self) -> Result<i64, DbError> {
        self.write_transaction(|tx| Self::bump_config_version_conn(tx))
    }

    /// Persists `threads.combo_hub_explicit` for `thread_id` on an open connection or transaction.
    ///
    /// # Errors
    /// Returns [`DbError::Sqlite`] if the update fails.
    pub fn set_thread_combo_hub_explicit_conn(
        conn: &Connection,
        thread_id: &str,
        explicit: bool,
    ) -> Result<(), DbError> {
        Self::ensure_config_schema_conn(conn)?;
        conn.execute(
            "UPDATE threads SET combo_hub_explicit = ?1 WHERE id = ?2",
            params![i64::from(explicit), thread_id],
        )?;
        Ok(())
    }

    /// Reads `threads.combo_hub_explicit` for `thread_id` on an open connection or transaction.
    ///
    /// # Errors
    /// Returns [`DbError::Sqlite`] if the query fails.
    pub fn get_thread_combo_hub_explicit_conn(
        conn: &Connection,
        thread_id: &str,
    ) -> Result<bool, DbError> {
        let has_explicit: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('threads') WHERE name = 'combo_hub_explicit')",
            [],
            |r| r.get(0),
        )?;
        if has_explicit {
            Ok(conn
                .query_row(
                    "SELECT combo_hub_explicit FROM threads WHERE id = ?1",
                    [thread_id],
                    |r| r.get::<_, bool>(0),
                )
                .optional()?
                .unwrap_or(false))
        } else {
            Ok(conn
                .query_row(
                    "SELECT combo_hub_id IS NOT NULL FROM threads WHERE id = ?1",
                    [thread_id],
                    |r| r.get::<_, bool>(0),
                )
                .optional()?
                .unwrap_or(false))
        }
    }

    /// Surgically updates `method_id`, `combo_hub_id`, optional `model_hub_json`, and `updated_at_ms`
    /// on an existing employee without overwriting `role_id`, `view_kind`, or `workspace_id`.
    ///
    /// # Errors
    /// Returns [`DbError::InvalidData`] if `model_hub_json` is invalid JSON, or [`DbError::Sqlite`] on failure.
    pub fn set_employee_method_hub_tx(
        tx: &Transaction<'_>,
        employee_id: &str,
        method_id: Option<&str>,
        combo_hub_id: Option<&str>,
        model_hub_json: Option<&str>,
        now_ms: i64,
    ) -> Result<Option<Employee>, DbError> {
        if let Some(raw_json) = model_hub_json {
            validate_json(raw_json, "employees.model_hub_json")?;
        }
        let changed = if let Some(raw_json) = model_hub_json {
            tx.execute(
                "UPDATE employees
                 SET method_id = ?1,
                     combo_hub_id = ?2,
                     model_hub_json = ?3,
                     updated_at_ms = ?4
                 WHERE id = ?5",
                params![method_id, combo_hub_id, raw_json, now_ms, employee_id],
            )?
        } else {
            tx.execute(
                "UPDATE employees
                 SET method_id = ?1,
                     combo_hub_id = ?2,
                     updated_at_ms = ?3
                 WHERE id = ?4",
                params![method_id, combo_hub_id, now_ms, employee_id],
            )?
        };
        if changed == 0 {
            return Ok(None);
        }
        Self::clear_config_notice_conn(tx, "employee", employee_id)?;
        let updated = tx.query_row(
            "SELECT * FROM employees WHERE id = ?1",
            [employee_id],
            Employee::read,
        )?;
        Ok(Some(updated))
    }

    /// Computes the transitive closure of employees and threads inheriting `combo_hub_id`
    /// directly, via employee default, or via method default binding.
    ///
    /// # Errors
    /// Returns [`DbError::Sqlite`] if querying SQLite tables fails.
    pub fn combo_hub_affected_threads_conn(
        conn: &Connection,
        combo_hub_id: &str,
    ) -> Result<Vec<String>, DbError> {
        Ok(Self::combo_hub_closure_conn(conn, combo_hub_id)?.thread_ids)
    }

    fn combo_hub_closure_conn(
        conn: &Connection,
        combo_hub_id: &str,
    ) -> Result<ComboHubClosure, DbError> {
        let mut affected_methods = HashSet::new();
        {
            let mut stmt = conn.prepare(
                "SELECT m.method_id
                 FROM (SELECT DISTINCT method_id FROM method_combo_bindings WHERE combo_hub_id = ?1) m
                 WHERE (
                   SELECT b.combo_hub_id
                   FROM method_combo_bindings b
                   WHERE b.method_id = m.method_id
                   ORDER BY b.is_recommended DESC, b.sort_order ASC, b.combo_hub_id ASC
                   LIMIT 1
                 ) = ?1",
            )?;
            let rows = stmt.query_map([combo_hub_id], |r| r.get::<_, String>(0))?;
            for row in rows {
                affected_methods.insert(row?);
            }
        }

        let employees = select_rows(
            conn,
            "SELECT * FROM employees ORDER BY sort_order ASC, created_at_ms ASC, id ASC",
            [],
            Employee::read,
        )?;
        let mut emp_by_id: HashMap<String, &Employee> = HashMap::with_capacity(employees.len());
        let mut affected_employee_ids = HashSet::new();
        for emp in &employees {
            emp_by_id.insert(emp.id.clone(), emp);
            let direct = emp.combo_hub_id.as_deref() == Some(combo_hub_id);
            let via_method = emp.combo_hub_id.is_none()
                && emp
                    .method_id
                    .as_deref()
                    .is_some_and(|mid| affected_methods.contains(mid));
            if direct || via_method {
                affected_employee_ids.insert(emp.id.clone());
            }
        }

        let workflow_methods: HashMap<String, String> = {
            let mut stmt = conn.prepare(
                "SELECT workspace_id, method_id FROM workflows WHERE method_id IS NOT NULL",
            )?;
            let rows =
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            let mut map = HashMap::new();
            for row in rows {
                let (wid, mid) = row?;
                map.insert(wid, mid);
            }
            map
        };

        let mut thread_ids = Vec::new();
        let mut stmt = conn.prepare(
            "SELECT id, workspace_id, studio_id, role_id, employee_id, combo_hub_id
             FROM threads
             ORDER BY id ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
            ))
        })?;
        for row in rows {
            let (tid, ws_id, studio_id, role_id, emp_id_opt, thr_hub_opt) = row?;
            if let Some(ref thr_hub) = thr_hub_opt {
                if thr_hub == combo_hub_id {
                    thread_ids.push(tid);
                }
                continue;
            }
            let resolved_emp = match emp_id_opt.as_deref() {
                Some(eid) => emp_by_id.get(eid).copied().filter(|e| {
                    e.view_kind == studio_id && e.workspace_id.as_deref().is_none_or(|w| w == ws_id)
                }),
                None => resolve_unowned_employee(&employees, &studio_id, &ws_id, &role_id),
            };
            if let Some(emp) = resolved_emp {
                if let Some(ref emp_hub) = emp.combo_hub_id {
                    if emp_hub == combo_hub_id {
                        thread_ids.push(tid);
                    }
                    continue;
                }
                let eff_method = emp
                    .method_id
                    .as_deref()
                    .or_else(|| workflow_methods.get(&ws_id).map(String::as_str));
                if eff_method.is_some_and(|mid| affected_methods.contains(mid)) {
                    thread_ids.push(tid);
                }
            } else if workflow_methods
                .get(&ws_id)
                .is_some_and(|mid| affected_methods.contains(mid.as_str()))
            {
                thread_ids.push(tid);
            }
        }

        let mut employee_ids: Vec<String> = affected_employee_ids.into_iter().collect();
        employee_ids.sort();
        Ok(ComboHubClosure {
            thread_ids,
            employee_ids,
        })
    }
}

struct ComboHubClosure {
    thread_ids: Vec<String>,
    employee_ids: Vec<String>,
}

fn resolve_unowned_employee<'a>(
    employees: &'a [Employee],
    studio_id: &str,
    workspace_id: &str,
    role_id: &str,
) -> Option<&'a Employee> {
    let mut ws_matches = employees.iter().filter(|e| {
        e.view_kind == studio_id
            && e.workspace_id.as_deref() == Some(workspace_id)
            && e.role_id == role_id
    });
    if let Some(first) = ws_matches.next() {
        return ws_matches.next().is_none().then_some(first);
    }
    let mut global_matches = employees
        .iter()
        .filter(|e| e.view_kind == studio_id && e.workspace_id.is_none() && e.role_id == role_id);
    let first = global_matches.next()?;
    global_matches.next().is_none().then_some(first)
}
