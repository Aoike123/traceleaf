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
    rusqlite::{OptionalExtension, params, types::Type},
};
use os_pool::{
    CliAuthMode, CliProtocol, EndpointKind, LlmProtocol, PoolEndpoint, PoolEndpointStore,
    RoutingStrategy, builtin_cli_presets,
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

pub(super) fn bump_config_version_if_present_tx(
    tx: &os_db::rusqlite::Transaction<'_>,
) -> Result<(), os_db::DbError> {
    let has_table: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'runtime_meta')",
        [],
        |r| r.get(0),
    )?;
    if has_table {
        tx.execute(
            "INSERT INTO runtime_meta (key, value) VALUES ('config_version', '2')
             ON CONFLICT(key) DO UPDATE SET
               value = CAST(CAST(runtime_meta.value AS INTEGER) + 1 AS TEXT)",
            [],
        )?;
    }
    Ok(())
}

fn validate_endpoint_request(
    req: &UpsertPoolEndpointRequest,
    kind: &EndpointKind,
) -> Result<(), AppError> {
    if req.id.trim().is_empty() || req.pool_id.trim().is_empty() {
        return Err(AppError::InvalidArgument(
            "endpoint id and pool_id must not be empty".to_string(),
        ));
    }
    match kind {
        EndpointKind::LlmApi { protocol, .. } => {
            if let LlmProtocol::Unknown(proto) = protocol {
                return Err(AppError::InvalidArgument(format!(
                    "unsupported LLM protocol `{proto}`"
                )));
            }
        }
        EndpointKind::CliOAuth { account_id, .. } => {
            if account_id.trim().is_empty() {
                return Err(AppError::InvalidArgument(
                    "cli_oauth requires non-empty account_id".to_string(),
                ));
            }
        }
        EndpointKind::CliDriver {
            driver_id,
            protocol,
            command,
            auth_mode,
            api_protocol,
            ..
        } => {
            if driver_id.trim().is_empty() || command.trim().is_empty() {
                return Err(AppError::InvalidArgument(
                    "cli_driver requires non-empty driver_id and command".to_string(),
                ));
            }
            if driver_id.trim().eq_ignore_ascii_case("agy")
                && matches!(auth_mode, CliAuthMode::HostAuth)
            {
                return Err(AppError::InvalidArgument(
                    "built-in `agy` CLI preset must use isolated_home or api_key_isolated auth_mode; host_auth is forbidden".to_string(),
                ));
            }
            if let CliProtocol::Custom(proto) = protocol
                && proto.trim().is_empty()
            {
                return Err(AppError::InvalidArgument(
                    "cli_driver custom protocol must not be empty".to_string(),
                ));
            }
            if let Some(LlmProtocol::Unknown(proto)) = api_protocol {
                return Err(AppError::InvalidArgument(format!(
                    "unsupported LLM api_protocol `{proto}`"
                )));
            }
        }
        EndpointKind::MediaDriver { driver_id, .. } => {
            if driver_id.trim().is_empty() {
                return Err(AppError::InvalidArgument(
                    "media_driver requires non-empty driver_id".to_string(),
                ));
            }
        }
    }
    Ok(())
}

impl MeridianApp {
    async fn invalidate_idle_thread_cache(&self) {
        let db = self.db.clone();
        let thread_ids = tokio::task::spawn_blocking(move || {
            db.with_conn(|conn| {
                let mut stmt = conn.prepare("SELECT id FROM threads")?;
                let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
                Ok(rows.collect::<Result<Vec<_>, _>>()?)
            })
        })
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
        for tid in thread_ids {
            self.runtime.evict_thread(&tid).await;
        }
    }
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
        let app = self.clone();
        tokio::spawn(async move { app.upsert_pool_endpoint_supervised(req).await })
            .await
            .map_err(|err| AppError::Runtime(format!("endpoint mutation task failed: {err}")))?
    }

    async fn upsert_pool_endpoint_supervised(
        &self,
        req: UpsertPoolEndpointRequest,
    ) -> Result<PoolEndpointView, AppError> {
        let mut dispatch_kind = req.endpoint_kind.clone();
        self.llm_protocol_registry
            .resolve_endpoint_kind(&mut dispatch_kind);
        validate_endpoint_request(&req, &dispatch_kind)?;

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
        let db_snap = self.db.clone();
        let data_dir_snap = self.data_dir.clone();
        let ep_id_snap = endpoint.id.clone();
        let prev_endpoint = tokio::task::spawn_blocking(move || {
            load_pool_endpoint_views_sync(&db_snap, &data_dir_snap)
        })
        .await
        .map_err(|e| AppError::Runtime(format!("load endpoint snapshot failed: {e}")))??
        .into_iter()
        .find(|view| view.endpoint.id == ep_id_snap)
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
            db.write_transaction(|tx| {
                PoolEndpointStore::upsert_endpoint_conn(tx, &ep_for_db)
                    .map_err(|e| os_db::DbError::InvalidData(e.to_string()))?;
                bump_config_version_if_present_tx(tx)?;
                Ok(())
            })
        })
        .await
        .map_err(|e| AppError::Runtime(format!("upsert endpoint failed: {e}")));
        match db_res {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                let comp_err = self.compensate_vault_secret(&cred_ref, prev_secret).await;
                return Err(format_phase_error(
                    "database_upsert",
                    AppError::from(e),
                    comp_err,
                ));
            }
            Err(err) => {
                let comp_err = self.compensate_vault_secret(&cred_ref, prev_secret).await;
                return Err(format_phase_error("database_upsert", err, comp_err));
            }
        }

        if endpoint.enabled {
            let accounts = self.accounts.clone();
            let ep_sync = endpoint.clone();
            let data_dir_sync = self.data_dir.clone();
            let sync_res = tokio::task::spawn_blocking(move || {
                sync_cli_account(&accounts, &ep_sync, &data_dir_sync)
            })
            .await
            .map_err(|e| AppError::Runtime(format!("sync cli account task failed: {e}")))
            .and_then(|res| res);

            if let Err(sync_err) = sync_res {
                let mut comp_failures = Vec::new();
                let db_rollback = self.db.clone();
                let eid_rb = endpoint.id.clone();
                let prev_rb = prev_endpoint.clone();
                let db_rb_res = tokio::task::spawn_blocking(move || match prev_rb {
                    Some(old) => db_rollback
                        .write_transaction(|tx| {
                            PoolEndpointStore::upsert_endpoint_conn(tx, &old)
                                .map_err(|e| os_db::DbError::InvalidData(e.to_string()))?;
                            bump_config_version_if_present_tx(tx)?;
                            Ok(())
                        })
                        .map_err(AppError::from),
                    None => db_rollback
                        .write_transaction(|tx| {
                            tx.execute("DELETE FROM pool_endpoints WHERE id = ?1", [&eid_rb])?;
                            bump_config_version_if_present_tx(tx)?;
                            Ok(())
                        })
                        .map_err(AppError::from),
                })
                .await
                .map_err(|e| AppError::Runtime(format!("database rollback task failed: {e}")))
                .and_then(|res| res);
                if let Err(err) = db_rb_res {
                    comp_failures.push(format!("database_rollback: {err}"));
                }
                comp_failures.extend(self.compensate_vault_secret(&cred_ref, prev_secret).await);
                return Err(format_phase_error(
                    "cli_account_sync",
                    sync_err,
                    comp_failures,
                ));
            }
        }

        // Update in-place so existing semaphore permits remain intact and generation bumps cleanly.
        self.pool_router.upsert_endpoint(PoolEndpoint {
            endpoint_kind: dispatch_kind,
            ..endpoint.clone()
        });
        self.invalidate_idle_thread_cache().await;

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

    async fn compensate_vault_secret(
        &self,
        cred_ref: &str,
        prev_secret: Option<Option<Zeroizing<String>>>,
    ) -> Vec<String> {
        let Some(prev) = prev_secret else {
            return Vec::new();
        };
        let res = match prev {
            Some(old) => self.vault.set(cred_ref, old).await,
            None => self.vault.unset(cred_ref).await.map(|_| ()),
        };
        match res {
            Ok(()) => Vec::new(),
            Err(err) => vec![format!("vault_rollback: {err}")],
        }
    }

    pub async fn toggle_pool_endpoint(
        &self,
        id: &str,
        enabled: bool,
    ) -> Result<PoolEndpointView, AppError> {
        let app = self.clone();
        let id = id.to_owned();
        tokio::spawn(async move { app.toggle_pool_endpoint_supervised(&id, enabled).await })
            .await
            .map_err(|err| AppError::Runtime(format!("endpoint mutation task failed: {err}")))?
    }

    async fn toggle_pool_endpoint_supervised(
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
        let db = self.db.clone();
        let prev_enabled = tokio::task::spawn_blocking(move || {
            db.write_transaction(|tx| {
                let prev: Option<i64> = tx
                    .query_row(
                        "SELECT enabled FROM pool_endpoints WHERE id = ?1",
                        [&ep_id],
                        |r| r.get(0),
                    )
                    .optional()?;
                let Some(prev_flag) = prev else {
                    return Ok(None);
                };
                tx.execute(
                    "UPDATE pool_endpoints SET enabled=?1, updated_at_ms=?2 WHERE id=?3",
                    params![if enabled { 1i64 } else { 0i64 }, now, &ep_id],
                )?;
                bump_config_version_if_present_tx(tx)?;
                Ok(Some(prev_flag != 0))
            })
        })
        .await
        .map_err(|e| AppError::Runtime(format!("toggle endpoint failed: {e}")))??
        .ok_or_else(|| AppError::NotFound(format!("endpoint `{id}` not found")))?;

        #[cfg(test)]
        self.maybe_pause_after_commit().await;
        if !self.pool_router.set_endpoint_enabled(id, enabled) {
            let rollback_id = id.to_owned();
            let db_rb = self.db.clone();
            let rb_res = tokio::task::spawn_blocking(move || {
                db_rb.write_transaction(|tx| {
                    tx.execute(
                        "UPDATE pool_endpoints SET enabled=?1 WHERE id=?2",
                        params![if prev_enabled { 1i64 } else { 0i64 }, &rollback_id],
                    )?;
                    Ok(())
                })
            })
            .await
            .map_err(|e| AppError::Runtime(format!("database rollback task failed: {e}")))
            .and_then(|res| res.map_err(AppError::from));
            let comp_failures = match rb_res {
                Ok(()) => Vec::new(),
                Err(err) => vec![format!("database_rollback: {err}")],
            };
            let phase_err = AppError::Runtime(format!("pool router missing endpoint `{id}`"));
            return Err(format_phase_error(
                "pool_router_toggle",
                phase_err,
                comp_failures,
            ));
        }
        self.invalidate_idle_thread_cache().await;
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
        let app = self.clone();
        let id = id.to_owned();
        tokio::spawn(async move { app.delete_pool_endpoint_supervised(&id).await })
            .await
            .map_err(|err| AppError::Runtime(format!("endpoint mutation task failed: {err}")))?
    }

    async fn delete_pool_endpoint_supervised(&self, id: &str) -> Result<(), AppError> {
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
        self.invalidate_idle_thread_cache().await;
        if let Some(cred_ref) = orphaned_cred_ref {
            let _ = self.vault.unset(&cred_ref).await;
        }
        Ok(())
    }
}

fn format_phase_error(failed_phase: &str, err: AppError, comp_failures: Vec<String>) -> AppError {
    let comp_suffix = if comp_failures.is_empty() {
        String::new()
    } else {
        format!("; compensation failed: {}", comp_failures.join("; "))
    };
    let detail = format!("phase `{failed_phase}` failed: {err}{comp_suffix}");
    err.with_detail(detail)
}
