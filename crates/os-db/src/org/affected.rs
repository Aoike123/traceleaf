use super::*;

impl OsDb {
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

    pub(super) fn combo_hub_closure_conn(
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

pub(super) struct ComboHubClosure {
    pub(super) thread_ids: Vec<String>,
    pub(super) employee_ids: Vec<String>,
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
