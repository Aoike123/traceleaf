use crate::{DbError, OsDb, PoolEndpoint, RoleRoute, SopMethod, Workflow, Workspace};
use rusqlite::{OptionalExtension, params};

impl OsDb {
    insert!(insert_workspace, Workspace);
    lookup!(workspace, Workspace, id: &str);

    /// Multiple workspaces may share a fingerprint. Prefer the most recently opened.
    pub fn workspace_by_fingerprint(
        &self,
        fingerprint: &str,
    ) -> Result<Option<Workspace>, DbError> {
        self.with_conn(|conn| Ok(conn.query_row(
            "SELECT * FROM workspaces WHERE fingerprint=?1 ORDER BY last_opened_ms DESC, id LIMIT 1",
            [fingerprint], Workspace::read,
        ).optional()?))
    }

    pub fn relink_workspace(
        &self,
        id: &str,
        root_path: &str,
        opened_at_ms: i64,
    ) -> Result<bool, DbError> {
        self.with_conn(|conn| {
            Ok(conn.execute(
                "UPDATE workspaces SET root_path=?2, last_opened_ms=?3 WHERE id=?1",
                params![id, root_path, opened_at_ms],
            )? == 1)
        })
    }

    pub fn delete_workspace(&self, id: &str) -> Result<bool, DbError> {
        self.with_conn(|conn| Ok(conn.execute("DELETE FROM workspaces WHERE id=?1", [id])? == 1))
    }

    lookup!(pool_endpoint, PoolEndpoint, id: &str);
    pub fn save_pool_endpoint(&self, endpoint: &PoolEndpoint) -> Result<(), DbError> {
        self.with_conn(|conn| {
            endpoint.write(conn, "ON CONFLICT(id) DO UPDATE SET
                pool_id=excluded.pool_id, kind=excluded.kind, protocol=excluded.protocol,
                base_url=excluded.base_url, credential_ref=excluded.credential_ref,
                config_json=excluded.config_json, weight=excluded.weight, max_concurrency=excluded.max_concurrency,
                enabled=excluded.enabled, cooldown_until_ms=excluded.cooldown_until_ms,
                cooldown_reason=excluded.cooldown_reason, auth_invalid_at_ms=excluded.auth_invalid_at_ms,
                updated_at_ms=excluded.updated_at_ms")?;
            Ok(())
        })
    }

    pub fn role_route(&self, role_id: &str, studio_id: &str) -> Result<Option<RoleRoute>, DbError> {
        self.with_conn(|conn| {
            let sql = format!(
                "SELECT * FROM {} WHERE role_id=?1 AND studio_id=?2",
                RoleRoute::TABLE
            );
            Ok(conn
                .query_row(&sql, params![role_id, studio_id], RoleRoute::read)
                .optional()?)
        })
    }
    pub fn save_role_route(&self, route: &RoleRoute) -> Result<(), DbError> {
        self.with_conn(|conn| {
            route.write(conn, "ON CONFLICT(role_id,studio_id) DO UPDATE SET
                primary_track_json=excluded.primary_track_json, fallback_chain_json=excluded.fallback_chain_json,
                updated_at_ms=excluded.updated_at_ms")?;
            Ok(())
        })
    }

    lookup!(workflow, Workflow, workspace_id: &str);
    pub fn save_workflow(&self, workflow: &Workflow) -> Result<(), DbError> {
        self.with_conn(|conn| {
            workflow.write(conn, "ON CONFLICT(workspace_id) DO UPDATE SET studio_id=excluded.studio_id,
                method_id=excluded.method_id, method_version=excluded.method_version, active_phase=excluded.active_phase,
                high_water_phase=excluded.high_water_phase, state_json=excluded.state_json, updated_at_ms=excluded.updated_at_ms")?;
            Ok(())
        })
    }

    lookup!(sop_method, SopMethod, id: &str);
    pub fn save_sop_method(&self, method: &SopMethod) -> Result<(), DbError> {
        self.with_conn(|conn| {
            method.write(conn, "ON CONFLICT(id) DO UPDATE SET studio_id=excluded.studio_id, title=excluded.title,
                version=excluded.version, method_json=excluded.method_json, gates_json=excluded.gates_json,
                updated_at_ms=excluded.updated_at_ms")?;
            Ok(())
        })
    }
}
