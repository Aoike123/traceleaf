use os_db::{
    OsDb,
    rusqlite::{params, types::Type},
};
use os_governance::{RoleRoute, SqliteRoleRouteTable};
use os_runtime::ExecutionTrack;
use serde_json::Value;

use crate::{
    MeridianApp,
    dto::{RoleRouteView, SetRoleRouteRequest},
    error::AppError,
};

fn sql_json_err(
    row: &os_db::rusqlite::Row<'_>,
    column: &str,
    err: impl std::error::Error + Send + Sync + 'static,
) -> os_db::rusqlite::Error {
    let idx = row.as_ref().column_index(column).unwrap_or(0);
    os_db::rusqlite::Error::FromSqlConversionFailure(idx, Type::Text, Box::new(err))
}

fn row_to_role_route_view(
    row: &os_db::rusqlite::Row<'_>,
) -> os_db::rusqlite::Result<RoleRouteView> {
    let primary_raw: String = row.get("primary_track_json")?;
    let fallback_raw: String = row.get("fallback_chain_json")?;
    let primary_val: Value = serde_json::from_str(&primary_raw)
        .map_err(|e| sql_json_err(row, "primary_track_json", e))?;
    let primary_track: Option<ExecutionTrack> = if primary_val.is_null() {
        None
    } else if primary_val.get("track").is_some() {
        Some(
            serde_json::from_value(primary_val.clone())
                .map_err(|e| sql_json_err(row, "primary_track_json", e))?,
        )
    } else {
        None
    };
    let primary_pool_id = primary_track
        .as_ref()
        .map(|t| match t {
            ExecutionTrack::Native { pool_id, .. }
            | ExecutionTrack::ExternalCli { pool_id, .. } => pool_id.clone(),
            ExecutionTrack::Adaptive { pool_chain, .. } => {
                pool_chain.first().cloned().unwrap_or_default()
            }
        })
        .or_else(|| {
            primary_val
                .get("pool_id")
                .and_then(Value::as_str)
                .map(ToString::to_string)
        })
        .or_else(|| primary_val.as_str().map(ToString::to_string))
        .unwrap_or_default();
    let fallback_pool_ids: Vec<String> = serde_json::from_str(&fallback_raw)
        .map_err(|e| sql_json_err(row, "fallback_chain_json", e))?;

    Ok(RoleRouteView {
        route: RoleRoute {
            role_id: row.get("role_id")?,
            studio_id: row.get("studio_id")?,
            primary_pool_id,
            fallback_pool_ids,
        },
        primary_track,
        updated_at_ms: row.get("updated_at_ms")?,
    })
}

pub(crate) fn list_role_routes_sync(db: &OsDb) -> Result<Vec<RoleRouteView>, os_db::DbError> {
    db.with_conn(|conn| {
        let mut stmt =
            conn.prepare("SELECT * FROM role_routes ORDER BY studio_id ASC, role_id ASC")?;
        let rows = stmt.query_map([], row_to_role_route_view)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
}

impl MeridianApp {
    pub async fn list_role_routes(&self) -> Result<Vec<RoleRouteView>, AppError> {
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || list_role_routes_sync(&db))
            .await
            .map_err(|e| AppError::Runtime(format!("list role routes failed: {e}")))?
            .map_err(AppError::from)
    }

    pub async fn set_role_route(
        &self,
        req: SetRoleRouteRequest,
    ) -> Result<RoleRouteView, AppError> {
        if req.role_id.trim().is_empty()
            || req.studio_id.trim().is_empty()
            || req.primary_pool_id.trim().is_empty()
        {
            return Err(AppError::InvalidArgument(
                "role_id, studio_id, and primary_pool_id must not be empty".into(),
            ));
        }
        let route = RoleRoute {
            role_id: req.role_id.trim().to_string(),
            studio_id: req.studio_id.trim().to_string(),
            primary_pool_id: req.primary_pool_id.trim().to_string(),
            fallback_pool_ids: req
                .fallback_pool_ids
                .into_iter()
                .map(|p| p.trim().to_string())
                .filter(|p| !p.is_empty())
                .collect(),
        };
        let track = req
            .primary_track
            .map(serde_json::to_value)
            .transpose()
            .map_err(|err| AppError::InvalidArgument(err.to_string()))?;
        let table = SqliteRoleRouteTable::new(self.db.clone());
        let view = tokio::task::spawn_blocking(move || {
            table.upsert_with_track(&route, track.as_ref())?;
            Ok::<_, AppError>(table.db().with_conn(|conn| {
                Ok(conn.query_row(
                    "SELECT * FROM role_routes WHERE role_id = ?1 AND studio_id = ?2",
                    params![route.role_id, route.studio_id],
                    row_to_role_route_view,
                )?)
            })?)
        })
        .await
        .map_err(|err| AppError::Runtime(format!("set role route failed: {err}")))??;

        crate::register_fallback_guard(
            &self.quota_guards,
            &view.route.primary_pool_id,
            &view.route.fallback_pool_ids,
        );
        if let Some(track) = view.primary_track.as_ref() {
            crate::sync_track_quota_guard(&self.quota_guards, track);
        }
        Ok(view)
    }
}
