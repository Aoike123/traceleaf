use std::{
    collections::HashMap,
    path::{Component, Path, PathBuf},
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
    CliAuthMode, CliBackend, CliProtocol, EndpointKind, LlmProtocol, PoolEndpoint,
    PoolEndpointStore, RoutingStrategy, builtin_cli_presets,
};
use serde_json::Value;
use zeroize::Zeroizing;

use crate::{
    MeridianApp,
    delegation::sync_cli_account,
    dto::{CliDriverPresetView, PoolEndpointView, UpsertPoolEndpointRequest},
    error::AppError,
};

fn parse_llm_protocol(raw: &str) -> LlmProtocol {
    match raw {
        "openai_responses" => LlmProtocol::OpenaiResponses,
        "anthropic_messages" => LlmProtocol::AnthropicMessages,
        "google_generative_ai" => LlmProtocol::GoogleGenerativeAi,
        _ => LlmProtocol::OpenaiCompletions,
    }
}

fn parse_cli_backend(raw: &str) -> CliBackend {
    CliBackend::from_driver_id(raw)
}

fn parse_cli_protocol(raw: &str) -> CliProtocol {
    match raw {
        "codex_app_server" => CliProtocol::CodexAppServer,
        "dsh_headless_json" => CliProtocol::DshHeadlessJson,
        "dsh_rpc" => CliProtocol::DshRpc,
        _ => CliProtocol::Acp,
    }
}

fn parse_cli_auth_mode(raw: &str) -> CliAuthMode {
    match raw {
        "api_key_isolated" => CliAuthMode::ApiKeyIsolated,
        "host_auth" => CliAuthMode::HostAuth,
        _ => CliAuthMode::IsolatedHome,
    }
}

fn parse_string_vec(val: Option<&Value>) -> Vec<String> {
    val.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn parse_endpoint_kind(
    kind: &str,
    protocol: &str,
    base_url: Option<String>,
    config: &Value,
    data_dir: &Path,
    endpoint_id: &str,
) -> EndpointKind {
    match kind {
        "cli_oauth" => EndpointKind::CliOAuth {
            backend: parse_cli_backend(protocol),
            isolated_home: config
                .get("isolated_home")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    data_dir
                        .join("cli-homes")
                        .join(crate::delegation::safe_endpoint_dir_segment(endpoint_id))
                }),
            account_id: config
                .get("account_id")
                .and_then(Value::as_str)
                .unwrap_or("default")
                .to_string(),
        },
        "cli_driver" => {
            let driver_id = config
                .get("driver_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(protocol)
                .to_string();
            let command = config
                .get("command")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(&driver_id)
                .to_string();
            let extra_env = config
                .get("extra_env")
                .and_then(Value::as_object)
                .map(|obj| {
                    obj.iter()
                        .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                        .collect()
                })
                .unwrap_or_default();
            EndpointKind::CliDriver {
                driver_id,
                protocol: config
                    .get("protocol")
                    .and_then(Value::as_str)
                    .map(parse_cli_protocol)
                    .unwrap_or(CliProtocol::Acp),
                command,
                args: parse_string_vec(config.get("args")),
                auth_mode: config
                    .get("auth_mode")
                    .and_then(Value::as_str)
                    .map(parse_cli_auth_mode)
                    .unwrap_or(CliAuthMode::IsolatedHome),
                isolated_home: config
                    .get("isolated_home")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from),
                account_id: config
                    .get("account_id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string),
                api_key_env: config
                    .get("api_key_env")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string),
                base_url: config
                    .get("base_url")
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
                    .or(base_url),
                api_protocol: config
                    .get("api_protocol")
                    .and_then(Value::as_str)
                    .map(parse_llm_protocol),
                extra_env,
                sandbox_args: parse_string_vec(config.get("sandbox_args")),
            }
        }
        "media_driver" => EndpointKind::MediaDriver {
            driver_id: config
                .get("driver_id")
                .and_then(Value::as_str)
                .unwrap_or(protocol)
                .to_string(),
            base_url,
        },
        _ => EndpointKind::LlmApi {
            protocol: parse_llm_protocol(protocol),
            base_url: base_url.unwrap_or_default(),
        },
    }
}

pub(crate) fn load_pool_endpoints(
    db: &OsDb,
    data_dir: &Path,
) -> Result<Vec<PoolEndpoint>, AppError> {
    Ok(load_pool_endpoint_views_sync(db, data_dir)?
        .into_iter()
        .map(|view| view.endpoint)
        .collect())
}

fn load_pool_endpoint_views_sync(
    db: &OsDb,
    data_dir: &Path,
) -> Result<Vec<PoolEndpointView>, os_db::DbError> {
    db.with_conn(|conn| {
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
                os_db::rusqlite::Error::FromSqlConversionFailure(
                    6,
                    Type::Text,
                    Box::new(err),
                )
            })?;
            let models = parse_string_vec(config.get("models"));
            let weight: i64 = row.get(7)?;
            let max_concurrency: i64 = row.get(8)?;
            let enabled_i: i64 = row.get(9)?;

            Ok(PoolEndpointView {
                endpoint: PoolEndpoint {
                    endpoint_kind: parse_endpoint_kind(
                        &kind,
                        &protocol,
                        base_url,
                        &config,
                        data_dir,
                        &endpoint_id,
                    ),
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
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
}

fn detect_cli_binary(command: &str) -> Option<String> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return None;
    }
    let direct = Path::new(trimmed);
    if direct.is_file() {
        return Some(direct.to_string_lossy().into_owned());
    }
    #[cfg(windows)]
    if trimmed == "agy"
        && let Some(local) = std::env::var_os("LOCALAPPDATA")
    {
        let candidate = PathBuf::from(local).join("agy").join("bin").join("agy.exe");
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(trimmed);
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().into_owned());
        }
        #[cfg(windows)]
        {
            for ext in ["exe", "cmd", "bat"] {
                let with_ext = dir.join(format!("{trimmed}.{ext}"));
                if with_ext.is_file() {
                    return Some(with_ext.to_string_lossy().into_owned());
                }
            }
        }
    }
    None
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
        tokio::task::spawn_blocking(move || load_pool_endpoint_views_sync(&db, &data_dir))
            .await
            .map_err(|e| AppError::Runtime(format!("list pool endpoints failed: {e}")))?
            .map_err(AppError::from)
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

        if let Some(secret) = req.secret.as_ref().filter(|s| !s.trim().is_empty())
            && !req.credential_ref.trim().is_empty()
        {
            self.vault
                .set(&req.credential_ref, Zeroizing::new(secret.clone()))
                .await?;
        }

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
        let _guard = self.endpoint_lock.lock().await;
        let ep_for_db = endpoint.clone();
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || PoolEndpointStore::upsert_endpoint(&db, &ep_for_db))
            .await
            .map_err(|e| AppError::Runtime(format!("upsert endpoint failed: {e}")))?
            .map_err(|e| AppError::Database(e.to_string()))?;

        // Update in-place so existing semaphore permits remain intact.
        self.pool_router.upsert_endpoint(endpoint.clone());
        if endpoint.enabled {
            sync_cli_account(&self.accounts, &endpoint, &self.data_dir)?;
        }

        let id = endpoint.id;
        self.list_pool_endpoints()
            .await?
            .into_iter()
            .find(|view| view.endpoint.id == id)
            .ok_or_else(|| AppError::NotFound(format!("endpoint `{id}` not found")))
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
            return Err(AppError::Runtime(format!(
                "pool router missing endpoint `{id}`"
            )));
        }
        self.list_pool_endpoints()
            .await?
            .into_iter()
            .find(|view| view.endpoint.id == id)
            .ok_or_else(|| AppError::NotFound(format!("endpoint `{id}` not found")))
    }
}
