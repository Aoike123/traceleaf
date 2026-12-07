use std::{
    collections::HashMap,
    path::{Component, Path},
};

use os_core::{
    path_guard::{has_tilde_prefix, paths_overlap, resolve_canonical_or_ancestor},
    time::now_ms,
};
use os_db::{
    OsDb,
    rusqlite::{params, types::Type},
};
use os_pool::{
    EndpointKind, PoolEndpoint, PoolEndpointStore, RoutingStrategy, builtin_cli_presets,
};
use serde_json::Value;
use zeroize::Zeroizing;

use crate::{
    MeridianApp,
    delegation::sync_cli_account,
    dto::{CliDriverPresetView, PoolEndpointView, UpsertPoolEndpointRequest},
    error::AppError,
};

use super::{
    cleanup::delete_endpoint_tx,
    parse::{parse_endpoint_kind, parse_string_vec},
    probe::detect_cli_binary,
};

pub(crate) fn load_pool_endpoints(
    db: &OsDb,
    data_dir: &Path,
) -> Result<Vec<PoolEndpoint>, AppError> {
    Ok(load_pool_endpoint_views_sync(db, data_dir)?
        .into_iter()
        .map(|view| view.endpoint)
        .collect())
}

pub(crate) fn load_pool_endpoints_conn(
    conn: &os_db::rusqlite::Connection,
    data_dir: &Path,
) -> Result<Vec<PoolEndpoint>, AppError> {
    Ok(load_pool_endpoint_views_conn(conn, data_dir)?
        .into_iter()
        .map(|view| view.endpoint)
        .collect())
}

fn load_pool_endpoint_views_sync(
    db: &OsDb,
    data_dir: &Path,
) -> Result<Vec<PoolEndpointView>, os_db::DbError> {
    db.with_conn(|conn| load_pool_endpoint_views_conn(conn, data_dir))
}

fn load_pool_endpoint_views_conn(
    conn: &os_db::rusqlite::Connection,
    data_dir: &Path,
) -> Result<Vec<PoolEndpointView>, os_db::DbError> {
    let mut stmt = conn.prepare(
            "SELECT id, pool_id, kind, protocol, base_url, credential_ref, config_json,
                    weight, max_concurrency, enabled, cooldown_until_ms, cooldown_reason, auth_invalid_at_ms
             FROM pool_endpoints ORDER BY pool_id ASC, weight DESC, id ASC",
        )?;
    let rows = stmt.query_map([], |row| {
        let endpoint_id: String = row.get(0)?;
        let kind: String = row.get(2)?;
        let protocol: String = row.get(3)?;
        let base_url: Option<String> = row.get(4)?;
        let config_raw: String = row.get(6)?;
        let config: Value = serde_json::from_str(&config_raw).map_err(|err| {
            os_db::rusqlite::Error::FromSqlConversionFailure(6, Type::Text, Box::new(err))
        })?;
        let models = parse_string_vec(config.get("models"));
        let mut supported_models = parse_string_vec(config.get("supported_models"));
        if supported_models.is_empty() {
            supported_models = models.clone();
        }
        let preferred_track = config
            .get("preferred_track")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .or_else(|| {
                Some(match kind.as_str() {
                    "cli_oauth" | "cli_driver" => "cli".to_string(),
                    "media_driver" => "media".to_string(),
                    _ => "native".to_string(),
                })
            });
        let weight: i64 = row.get(7)?;
        let max_concurrency: i64 = row.get(8)?;
        let enabled_i: i64 = row.get(9)?;

        let endpoint_kind =
            parse_endpoint_kind(&kind, &protocol, base_url, &config, data_dir, &endpoint_id)
                .map_err(|err| {
                    os_db::rusqlite::Error::FromSqlConversionFailure(
                        3,
                        Type::Text,
                        Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, err)),
                    )
                })?;

        Ok(PoolEndpointView {
            endpoint: PoolEndpoint {
                endpoint_kind,
                id: endpoint_id,
                pool_id: row.get(1)?,
                credential_ref: row.get(5)?,
                models,
                weight: u32::try_from(weight.max(0)).unwrap_or(u32::MAX),
                max_concurrency: u32::try_from(max_concurrency.max(1)).unwrap_or(u32::MAX),
                enabled: enabled_i != 0,
            },
            cooldown_until_ms: row.get(10)?,
            cooldown_reason: row.get(11)?,
            auth_invalid_at_ms: row.get(12)?,
            credential_bound: false,
            supported_models,
            preferred_track,
        })
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn validate_cli_home_path(db: &OsDb, home: &Path) -> Result<(), AppError> {
    if home.as_os_str().is_empty() {
        return Err(AppError::InvalidArgument(
            "cli isolated_home must not be empty".into(),
        ));
    }
    if has_tilde_prefix(home) {
        return Err(AppError::InvalidArgument(format!(
            "cli isolated_home cannot use unexpanded `~`: {}",
            home.display()
        )));
    }
    if !home.is_absolute() {
        return Err(AppError::InvalidArgument(format!(
            "cli isolated_home must be an absolute path: {}",
            home.display()
        )));
    }
    if home.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(AppError::InvalidArgument(format!(
            "cli isolated_home cannot contain `..`: {}",
            home.display()
        )));
    }
    let resolved_home = resolve_canonical_or_ancestor(home)?;
    let roots: Vec<String> = db.with_conn(|conn| {
        let mut stmt = conn.prepare("SELECT root_path FROM workspaces")?;
        Ok(stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?)
    })?;
    for root in roots {
        let root_path = Path::new(&root);
        let resolved_root = resolve_canonical_or_ancestor(root_path)?;
        if paths_overlap(&resolved_root, &resolved_home)? {
            return Err(AppError::InvalidArgument(format!(
                "cli isolated_home cannot overlap workspace root `{root}`"
            )));
        }
    }
    Ok(())
}

impl MeridianApp {
    pub async fn list_pool_endpoints(&self) -> Result<Vec<PoolEndpointView>, AppError> {
        let db = self.db.clone();
        let data_dir = self.data_dir.clone();
        let mut views =
            tokio::task::spawn_blocking(move || load_pool_endpoint_views_sync(&db, &data_dir))
                .await
                .map_err(|e| AppError::Runtime(format!("list pool endpoints failed: {e}")))??;
        for view in &mut views {
            let cred_ref = view.endpoint.credential_ref.trim();
            view.credential_bound = if cred_ref.is_empty() {
                false
            } else {
                matches!(self.vault.resolve(cred_ref).await, Ok(Some(_)))
            };
        }
        Ok(views)
    }

    pub fn list_pool_strategies(&self) -> Result<HashMap<String, RoutingStrategy>, AppError> {
        Ok(self.pool_router.list_pool_strategies())
    }

    pub fn set_pool_strategy(
        &self,
        pool_id: &str,
        strategy: RoutingStrategy,
    ) -> Result<HashMap<String, RoutingStrategy>, AppError> {
        self.pool_router.set_pool_strategy(pool_id, strategy)?;
        self.list_pool_strategies()
    }

    pub fn list_cli_driver_presets(&self) -> Vec<CliDriverPresetView> {
        builtin_cli_presets()
            .into_iter()
            .map(|spec| {
                let detected_path = detect_cli_binary(&spec.command);
                CliDriverPresetView {
                    spec,
                    detected_path,
                }
            })
            .collect()
    }

    pub async fn upsert_pool_endpoint(
        &self,
        req: UpsertPoolEndpointRequest,
    ) -> Result<PoolEndpointView, AppError> {
        if req.id.trim().is_empty() || req.pool_id.trim().is_empty() {
            return Err(AppError::InvalidArgument(
                "endpoint id and pool_id must not be empty".to_string(),
            ));
        }
        if let EndpointKind::CliDriver {
            driver_id, command, ..
        } = &req.endpoint_kind
            && (driver_id.trim().is_empty() || command.trim().is_empty())
        {
            return Err(AppError::InvalidArgument(
                "cli_driver requires non-empty driver_id and command".to_string(),
            ));
        }

        if let Some(isolated_home) = match &req.endpoint_kind {
            EndpointKind::CliOAuth { isolated_home, .. } => Some(isolated_home),
            EndpointKind::CliDriver {
                isolated_home: Some(isolated_home),
                ..
            } => Some(isolated_home),
            _ => None,
        } {
            let db_for_check = self.db.clone();
            let home_for_check = isolated_home.clone();
            tokio::task::spawn_blocking(move || {
                validate_cli_home_path(&db_for_check, &home_for_check)
            })
            .await
            .map_err(|e| AppError::Runtime(format!("validate cli home failed: {e}")))??;
        }

        let _guard = self.endpoint_lock.lock().await;
        let endpoint = PoolEndpoint {
            id: req.id.trim().to_string(),
            pool_id: req.pool_id.trim().to_string(),
            endpoint_kind: req.endpoint_kind,
            credential_ref: req.credential_ref,
            models: req.models,
            weight: req.weight.unwrap_or(100).max(1),
            max_concurrency: req.max_concurrency.unwrap_or(2).max(1),
            enabled: req.enabled.unwrap_or(true),
        };
        let prev_endpoint = load_pool_endpoint_views_sync(&self.db, &self.data_dir)?
            .into_iter()
            .find(|view| view.endpoint.id == endpoint.id)
            .map(|view| view.endpoint);

        let cred_ref = endpoint.credential_ref.trim().to_string();
        let new_secret = req
            .secret
            .as_ref()
            .filter(|s| !s.trim().is_empty())
            .filter(|_| !cred_ref.is_empty())
            .cloned();
        let prev_secret = if new_secret.is_some() {
            Some(self.vault.resolve(&cred_ref).await?)
        } else {
            None
        };
        if let Some(secret) = new_secret {
            self.vault.set(&cred_ref, Zeroizing::new(secret)).await?;
        }

        let ep_for_db = endpoint.clone();
        let db = self.db.clone();
        let db_res = tokio::task::spawn_blocking(move || {
            PoolEndpointStore::upsert_endpoint(&db, &ep_for_db)
        })
        .await
        .map_err(|e| AppError::Runtime(format!("upsert endpoint failed: {e}")));
        match db_res {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                if let Some(prev) = prev_secret {
                    match prev {
                        Some(old) => {
                            let _ = self.vault.set(&cred_ref, old).await;
                        }
                        None => {
                            let _ = self.vault.unset(&cred_ref).await;
                        }
                    }
                }
                return Err(AppError::Database(e.to_string()));
            }
            Err(err) => {
                if let Some(prev) = prev_secret {
                    match prev {
                        Some(old) => {
                            let _ = self.vault.set(&cred_ref, old).await;
                        }
                        None => {
                            let _ = self.vault.unset(&cred_ref).await;
                        }
                    }
                }
                return Err(err);
            }
        }

        if endpoint.enabled
            && let Err(sync_err) = sync_cli_account(&self.accounts, &endpoint, &self.data_dir)
        {
            let db_rollback = self.db.clone();
            let eid_rb = endpoint.id.clone();
            let prev_rb = prev_endpoint.clone();
            let _ = tokio::task::spawn_blocking(move || match prev_rb {
                Some(old) => PoolEndpointStore::upsert_endpoint(&db_rollback, &old)
                    .map_err(|e| AppError::Database(e.to_string())),
                None => db_rollback
                    .write_transaction(|tx| {
                        tx.execute("DELETE FROM pool_endpoints WHERE id = ?1", [&eid_rb])?;
                        Ok(())
                    })
                    .map_err(AppError::from),
            })
            .await;
            if let Some(prev) = prev_secret {
                match prev {
                    Some(old) => {
                        let _ = self.vault.set(&cred_ref, old).await;
                    }
                    None => {
                        let _ = self.vault.unset(&cred_ref).await;
                    }
                }
            }
            return Err(sync_err);
        }

        // Update in-place so existing semaphore permits remain intact and generation bumps cleanly.
        self.pool_router.upsert_endpoint(endpoint.clone());

        let id = endpoint.id;
        let db = self.db.clone();
        let data_dir = self.data_dir.clone();
        let mut view =
            tokio::task::spawn_blocking(move || load_pool_endpoint_views_sync(&db, &data_dir))
                .await
                .map_err(|e| AppError::Runtime(format!("list pool endpoints failed: {e}")))??
                .into_iter()
                .find(|view| view.endpoint.id == id)
                .ok_or_else(|| AppError::NotFound(format!("endpoint `{id}` not found")))?;
        let trimmed_ref = view.endpoint.credential_ref.trim();
        view.credential_bound = if trimmed_ref.is_empty() {
            false
        } else {
            matches!(self.vault.resolve(trimmed_ref).await, Ok(Some(_)))
        };
        Ok(view)
    }

    pub async fn toggle_pool_endpoint(
        &self,
        id: &str,
        enabled: bool,
    ) -> Result<PoolEndpointView, AppError> {
        if id.trim().is_empty() {
            return Err(AppError::InvalidArgument(
                "endpoint id must not be empty".to_string(),
            ));
        }
        let _guard = self.endpoint_lock.lock().await;
        let ep_id = id.to_owned();
        let now = now_ms();
        let changed = self
            .db
            .run(move |conn| {
                Ok(conn.execute(
                    "UPDATE pool_endpoints SET enabled=?1, updated_at_ms=?2 WHERE id=?3",
                    params![if enabled { 1i64 } else { 0i64 }, now, &ep_id],
                )?)
            })
            .await?;
        if changed == 0 {
            return Err(AppError::NotFound(format!("endpoint `{id}` not found")));
        }
        if !self.pool_router.set_endpoint_enabled(id, enabled) {
            let rollback_id = id.to_owned();
            let prev_enabled = !enabled;
            let _ = self
                .db
                .run(move |conn| {
                    Ok(conn.execute(
                        "UPDATE pool_endpoints SET enabled=?1 WHERE id=?2",
                        params![if prev_enabled { 1i64 } else { 0i64 }, &rollback_id],
                    )?)
                })
                .await;
            return Err(AppError::Runtime(format!(
                "pool router missing endpoint `{id}`"
            )));
        }
        let db = self.db.clone();
        let data_dir = self.data_dir.clone();
        let id_owned = id.to_owned();
        let mut view =
            tokio::task::spawn_blocking(move || load_pool_endpoint_views_sync(&db, &data_dir))
                .await
                .map_err(|e| AppError::Runtime(format!("list pool endpoints failed: {e}")))??
                .into_iter()
                .find(|view| view.endpoint.id == id_owned)
                .ok_or_else(|| AppError::NotFound(format!("endpoint `{id}` not found")))?;
        let trimmed_ref = view.endpoint.credential_ref.trim();
        view.credential_bound = if trimmed_ref.is_empty() {
            false
        } else {
            matches!(self.vault.resolve(trimmed_ref).await, Ok(Some(_)))
        };
        Ok(view)
    }

    /// IPC #56: `delete_pool_endpoint`
    pub async fn delete_pool_endpoint(&self, id: &str) -> Result<(), AppError> {
        let eid = id.trim().to_string();
        if eid.is_empty() {
            return Err(AppError::InvalidArgument(
                "endpoint id must not be empty".to_string(),
            ));
        }

        let _guard = self.endpoint_lock.lock().await;
        let db = self.db.clone();
        let eid_q = eid.clone();
        let orphaned_cred_ref = tokio::task::spawn_blocking(move || delete_endpoint_tx(&db, eid_q))
            .await
            .map_err(|e| AppError::Runtime(format!("delete endpoint failed: {e}")))?
            .map_err(AppError::from)?
            .ok_or_else(|| AppError::NotFound(format!("endpoint `{eid}` not found")))?;

        self.pool_router.remove_endpoint(&eid);
        if let Some(cred_ref) = orphaned_cred_ref {
            let _ = self.vault.unset(&cred_ref).await;
        }
        Ok(())
    }
}
