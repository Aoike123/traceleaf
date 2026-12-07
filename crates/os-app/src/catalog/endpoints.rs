use std::{
    collections::HashMap,
    path::{Component, Path, PathBuf},
    time::{Duration, Instant},
};

use os_core::{
    RedactionDfa,
    path_guard::{has_tilde_prefix, paths_overlap, resolve_canonical_or_ancestor},
    time::now_ms,
};
use os_db::{
    OsDb,
    rusqlite::{OptionalExtension, params, types::Type},
};
use os_pool::{
    CliAuthMode, CliBackend, CliProtocol, EndpointKind, LlmProtocol, PoolEndpoint,
    PoolEndpointStore, RoutingStrategy, builtin_cli_presets,
};
use os_runtime::cli_orchestrator::{host_auth_env, isolated_env, verify_probe_home};
use serde_json::{Value, json};
use zeroize::Zeroizing;

use crate::{
    MeridianApp,
    delegation::sync_cli_account,
    dto::{CliDriverPresetView, PoolEndpointView, ProbeEndpointResult, UpsertPoolEndpointRequest},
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
                credential_bound: false,
                supported_models,
                preferred_track,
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

    /// IPC #55: `probe_pool_endpoint`
    pub async fn probe_pool_endpoint(
        &self,
        endpoint_id: &str,
    ) -> Result<ProbeEndpointResult, AppError> {
        let eid = endpoint_id.trim().to_string();
        if eid.is_empty() {
            return Err(AppError::InvalidArgument(
                "endpoint_id must not be empty".to_string(),
            ));
        }
        let view = self
            .list_pool_endpoints()
            .await?
            .into_iter()
            .find(|v| v.endpoint.id == eid)
            .ok_or_else(|| AppError::NotFound(format!("endpoint `{eid}` not found")))?;

        let cred_ref = view.endpoint.credential_ref.trim().to_string();
        let secret = if cred_ref.is_empty() {
            None
        } else {
            self.vault.resolve(&cred_ref).await?
        };
        let mut dfa_secrets = Vec::new();
        if let Some(ref s) = secret {
            dfa_secrets.push(s.clone());
        }
        let redact = move |raw: &str| {
            let mut dfa = RedactionDfa::new(dfa_secrets.clone());
            let head = dfa.push_chunk(raw);
            let tail = dfa.flush();
            format!("{head}{tail}")
        };

        let started = Instant::now();
        let (ok, status, http_status, detected_models, raw_message, preferred_track) = match &view
            .endpoint
            .endpoint_kind
        {
            EndpointKind::LlmApi { protocol, base_url } => {
                if base_url.trim().is_empty() {
                    (
                        false,
                        "unreachable".to_string(),
                        None,
                        Vec::new(),
                        "endpoint base_url is empty".to_string(),
                        None,
                    )
                } else {
                    let url = build_models_probe_url(protocol, base_url);
                    let secret_val = secret.as_ref().map(|s| s.as_str()).unwrap_or_default();
                    let client = reqwest::Client::builder()
                        .connect_timeout(Duration::from_secs(5))
                        .timeout(Duration::from_secs(8))
                        .redirect(reqwest::redirect::Policy::none())
                        .build()
                        .map_err(|e| AppError::Runtime(format!("http client init failed: {e}")))?;

                    let mut req = client.get(&url);
                    if !secret_val.is_empty() {
                        req = match protocol {
                            LlmProtocol::AnthropicMessages => req
                                .header("x-api-key", secret_val)
                                .header("anthropic-version", "2023-06-01"),
                            LlmProtocol::GoogleGenerativeAi => {
                                req.header("x-goog-api-key", secret_val)
                            }
                            LlmProtocol::OpenaiCompletions | LlmProtocol::OpenaiResponses => {
                                req.bearer_auth(secret_val)
                            }
                        };
                    }

                    match req.send().await {
                        Ok(resp) => {
                            let code = resp.status().as_u16();
                            let body_text = resp.text().await.unwrap_or_default();
                            if (200..300).contains(&code) {
                                let models = extract_models_from_json(&body_text);
                                let msg = if models.is_empty() {
                                    format!("HTTP {code} reachable")
                                } else {
                                    format!("HTTP {code} reachable ({} models)", models.len())
                                };
                                (
                                    true,
                                    "ok".to_string(),
                                    Some(code),
                                    models,
                                    msg,
                                    Some("native".to_string()),
                                )
                            } else if matches!(code, 401 | 403) {
                                (
                                    false,
                                    "auth_error".to_string(),
                                    Some(code),
                                    Vec::new(),
                                    format!("HTTP {code} authentication rejected"),
                                    None,
                                )
                            } else {
                                (
                                    false,
                                    "unreachable".to_string(),
                                    Some(code),
                                    Vec::new(),
                                    format!("HTTP {code} probe failed"),
                                    None,
                                )
                            }
                        }
                        Err(err) => (
                            false,
                            "unreachable".to_string(),
                            None,
                            Vec::new(),
                            err.without_url().to_string(),
                            None,
                        ),
                    }
                }
            }
            kind @ (EndpointKind::CliOAuth { .. } | EndpointKind::CliDriver { .. }) => {
                let Some(driver) = kind.resolve_cli_driver() else {
                    return Err(AppError::Runtime("endpoint missing CLI driver spec".into()));
                };
                let Some(bin) = detect_cli_binary(&driver.command) else {
                    let msg = redact(&format!(
                        "CLI binary `{}` not found on PATH",
                        driver.command
                    ));
                    return Ok(ProbeEndpointResult {
                        endpoint_id: eid,
                        ok: false,
                        status: "cli_missing".to_string(),
                        latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(0),
                        http_status: None,
                        detected_models: Vec::new(),
                        message: msg,
                    });
                };

                let mut cmd = tokio::process::Command::new(&bin);
                cmd.arg("--version").kill_on_drop(true);
                match driver.auth_mode {
                    CliAuthMode::HostAuth => {
                        let env = host_auth_env(&driver.extra_env);
                        cmd.env_clear().envs(env);
                    }
                    CliAuthMode::IsolatedHome | CliAuthMode::ApiKeyIsolated => {
                        let home_path = driver.isolated_home.clone().unwrap_or_else(|| {
                            self.data_dir
                                .join("cli-homes")
                                .join(crate::delegation::safe_endpoint_dir_segment(&eid))
                        });
                        let verified = verify_probe_home(&home_path)?;
                        let mut env = isolated_env(&verified);
                        for (k, v) in &driver.extra_env {
                            env.insert(k.into(), v.into());
                        }
                        if let (Some(env_name), Some(sec)) =
                            (driver.api_key_env.as_deref(), secret.as_ref())
                        {
                            env.insert(env_name.into(), sec.as_str().into());
                        }
                        cmd.env_clear().envs(env);
                    }
                }

                match tokio::time::timeout(Duration::from_secs(5), cmd.output()).await {
                    Ok(Ok(out)) if out.status.success() => {
                        let ver = String::from_utf8_lossy(&out.stdout).trim().to_string();
                        let msg = if ver.is_empty() {
                            format!("CLI `{}` ready", driver.driver_id)
                        } else {
                            format!("CLI `{}` ready: {ver}", driver.driver_id)
                        };
                        (
                            true,
                            "ok".to_string(),
                            None,
                            view.endpoint.models.clone(),
                            msg,
                            Some("cli".to_string()),
                        )
                    }
                    Ok(Ok(out)) => {
                        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                        (
                            false,
                            "unreachable".to_string(),
                            None,
                            Vec::new(),
                            format!("CLI probe exited {}: {stderr}", out.status),
                            None,
                        )
                    }
                    Ok(Err(err)) => (
                        false,
                        "cli_missing".to_string(),
                        None,
                        Vec::new(),
                        err.to_string(),
                        None,
                    ),
                    Err(_) => (
                        false,
                        "unreachable".to_string(),
                        None,
                        Vec::new(),
                        "CLI version probe timed out".to_string(),
                        None,
                    ),
                }
            }
            EndpointKind::MediaDriver {
                driver_id,
                base_url,
            } => {
                let secret_str = secret.as_ref().map(|s| s.as_str());
                match self
                    .video_studio
                    .probe_media_endpoint(driver_id, base_url.as_deref(), secret_str)
                    .await
                {
                    Ok((code, msg)) => {
                        let (ok, status) = if (200..300).contains(&code) {
                            (true, "ok")
                        } else if matches!(code, 401 | 403) {
                            (false, "auth_error")
                        } else {
                            (false, "unreachable")
                        };
                        (
                            ok,
                            status.to_string(),
                            Some(code),
                            view.endpoint.models.clone(),
                            msg,
                            Some("media".to_string()),
                        )
                    }
                    Err(err) => (
                        false,
                        "unreachable".to_string(),
                        None,
                        Vec::new(),
                        err.to_string(),
                        None,
                    ),
                }
            }
        };

        if !detected_models.is_empty() || preferred_track.is_some() {
            let db = self.db.clone();
            let ep_for_cache = eid.clone();
            let cached_models = detected_models.clone();
            let cached_track = preferred_track.clone();
            tokio::task::spawn_blocking(move || {
                db.write_transaction(|tx| {
                    let raw: Option<String> = tx
                        .query_row(
                            "SELECT config_json FROM pool_endpoints WHERE id = ?1",
                            [&ep_for_cache],
                            |r| r.get(0),
                        )
                        .optional()?;
                    if let Some(cfg_str) = raw {
                        let mut cfg: Value =
                            serde_json::from_str(&cfg_str).unwrap_or_else(|_| json!({}));
                        if let Some(obj) = cfg.as_object_mut() {
                            if !cached_models.is_empty() {
                                obj.insert("supported_models".into(), json!(cached_models));
                            }
                            if let Some(track) = cached_track {
                                obj.insert("preferred_track".into(), json!(track));
                            }
                        }
                        tx.execute(
                            "UPDATE pool_endpoints SET config_json = ?1, updated_at_ms = ?2 WHERE id = ?3",
                            params![cfg.to_string(), now_ms(), &ep_for_cache],
                        )?;
                    }
                    Ok(())
                })
            })
            .await
            .map_err(|e| AppError::Runtime(format!("cache probe metadata failed: {e}")))??;
        }

        let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(0);
        Ok(ProbeEndpointResult {
            endpoint_id: eid,
            ok,
            status,
            latency_ms,
            http_status,
            detected_models,
            message: redact(&raw_message),
        })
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
        let orphaned_cred_ref = tokio::task::spawn_blocking(move || {
            db.write_transaction(|tx| {
                let row: Option<(String, String)> = tx
                    .query_row(
                        "SELECT pool_id, credential_ref FROM pool_endpoints WHERE id = ?1",
                        [&eid_q],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                let Some((pool_id, cred_ref)) = row else {
                    return Ok(None);
                };

                tx.execute("DELETE FROM pool_endpoints WHERE id = ?1", [&eid_q])?;

                let remaining_in_pool: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM pool_endpoints WHERE pool_id = ?1",
                    [&pool_id],
                    |r| r.get(0),
                )?;

                if remaining_in_pool == 0 {
                    cleanup_orphaned_pool_references_tx(tx, &pool_id)?;
                }

                let still_referenced: bool = if cred_ref.trim().is_empty() {
                    true
                } else {
                    let cnt: i64 = tx.query_row(
                        "SELECT COUNT(*) FROM pool_endpoints WHERE credential_ref = ?1",
                        [&cred_ref],
                        |r| r.get(0),
                    )?;
                    cnt > 0
                };

                Ok(Some((!still_referenced).then_some(cred_ref)))
            })
        })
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

fn build_models_probe_url(protocol: &LlmProtocol, base_url: &str) -> String {
    let base = base_url.trim().trim_end_matches('/');
    let version = match protocol {
        LlmProtocol::GoogleGenerativeAi => "v1beta",
        _ => "v1",
    };
    if base.ends_with("/models") {
        base.to_owned()
    } else if base.ends_with(&format!("/{version}"))
        || (*protocol == LlmProtocol::GoogleGenerativeAi && base.ends_with("/v1"))
        || (matches!(
            protocol,
            LlmProtocol::OpenaiCompletions | LlmProtocol::OpenaiResponses
        ) && base.ends_with("/v4"))
    {
        format!("{base}/models")
    } else {
        format!("{base}/{version}/models")
    }
}

fn extract_models_from_json(body: &str) -> Vec<String> {
    let Ok(val) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Some(arr) = val.get("data").and_then(Value::as_array) {
        for item in arr {
            if let Some(id) = item.get("id").and_then(Value::as_str)
                && !id.trim().is_empty()
            {
                out.push(id.trim().to_string());
            }
        }
    } else if let Some(arr) = val.get("models").and_then(Value::as_array) {
        for item in arr {
            if let Some(name) = item
                .get("name")
                .or_else(|| item.get("id"))
                .and_then(Value::as_str)
            {
                let trimmed = name.trim();
                let clean = trimmed.strip_prefix("models/").unwrap_or(trimmed);
                if !clean.is_empty() {
                    out.push(clean.to_string());
                }
            }
        }
    }
    out
}

enum TrackCleanupOutcome {
    Unchanged,
    Updated { primary_pool: String },
    Cleared,
}

fn existing_primary_pool(val: &Value) -> Option<String> {
    if let Some(track_kind) = val.get("track").and_then(Value::as_str) {
        match track_kind {
            "native" | "external_cli" => val
                .get("pool_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string),
            "adaptive" => val
                .get("pool_chain")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string),
            _ => None,
        }
    } else {
        val.get("pool_id")
            .and_then(Value::as_str)
            .or_else(|| val.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    }
}

fn strip_pool_from_track_value(val: &mut Value, dead_pool: &str) -> TrackCleanupOutcome {
    let Some(track_kind) = val.get("track").and_then(Value::as_str) else {
        let matches_dead = val.get("pool_id").and_then(Value::as_str) == Some(dead_pool)
            || val.as_str() == Some(dead_pool);
        return if matches_dead {
            TrackCleanupOutcome::Cleared
        } else {
            TrackCleanupOutcome::Unchanged
        };
    };
    match track_kind {
        "native" | "external_cli" => {
            if val.get("pool_id").and_then(Value::as_str) == Some(dead_pool) {
                TrackCleanupOutcome::Cleared
            } else {
                TrackCleanupOutcome::Unchanged
            }
        }
        "adaptive" => {
            let Some(arr) = val.get_mut("pool_chain").and_then(Value::as_array_mut) else {
                return TrackCleanupOutcome::Cleared;
            };
            let before = arr.len();
            arr.retain(|v| {
                v.as_str()
                    .is_some_and(|s| s != dead_pool && !s.trim().is_empty())
            });
            let remaining = arr
                .first()
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            match remaining {
                Some(primary_pool) if arr.len() != before => {
                    TrackCleanupOutcome::Updated { primary_pool }
                }
                Some(_) => TrackCleanupOutcome::Unchanged,
                None => TrackCleanupOutcome::Cleared,
            }
        }
        _ => TrackCleanupOutcome::Unchanged,
    }
}

/// Removes `dead_pool` from `step_assignments` slots, promoting a fallback or dropping orphaned
/// slots so zero empty `primary_pool_id` values remain.
fn clean_step_assignments(steps: &mut Vec<Value>, dead_pool: &str) -> bool {
    let mut changed = false;
    let mut kept = Vec::with_capacity(steps.len());
    for mut step in std::mem::take(steps) {
        if let Some(arr) = step
            .get_mut("fallback_pool_ids")
            .and_then(Value::as_array_mut)
        {
            let before = arr.len();
            arr.retain(|v| {
                v.as_str()
                    .is_some_and(|s| s != dead_pool && !s.trim().is_empty())
            });
            if arr.len() != before {
                changed = true;
            }
        }

        let current_primary = step
            .get("primary_pool_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if current_primary == dead_pool || current_primary.is_empty() {
            let next_pool = step
                .get_mut("fallback_pool_ids")
                .and_then(Value::as_array_mut)
                .and_then(|arr| (!arr.is_empty()).then(|| arr.remove(0)));
            changed = true;
            if let Some(promoted) = next_pool {
                step["primary_pool_id"] = promoted;
                kept.push(step);
            }
            // No remaining pool: drop the orphaned slot so `primary_pool_id` is never empty.
        } else {
            kept.push(step);
        }
    }
    *steps = kept;
    changed
}

fn cleanup_orphaned_pool_references_tx(
    tx: &os_db::rusqlite::Transaction<'_>,
    dead_pool: &str,
) -> Result<(), os_db::DbError> {
    let now = now_ms();

    let routes: Vec<(String, String, String, String)> = {
        let mut stmt = tx.prepare(
            "SELECT role_id, studio_id, primary_track_json, fallback_chain_json FROM role_routes",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
        rows.collect::<Result<Vec<_>, _>>()?
    };

    for (role_id, studio_id, primary_raw, fallback_raw) in routes {
        let mut fallbacks: Vec<String> = serde_json::from_str(&fallback_raw).unwrap_or_default();
        let orig_fallback_len = fallbacks.len();
        fallbacks.retain(|p| !p.trim().is_empty() && p != dead_pool);

        let mut primary_val: Value = serde_json::from_str(&primary_raw).unwrap_or(Value::Null);
        let mut changed = fallbacks.len() != orig_fallback_len;

        let next_primary = match strip_pool_from_track_value(&mut primary_val, dead_pool) {
            TrackCleanupOutcome::Updated { primary_pool } => {
                changed = true;
                Some(primary_pool)
            }
            TrackCleanupOutcome::Cleared => {
                changed = true;
                if let Some(promoted) = (!fallbacks.is_empty()).then(|| fallbacks.remove(0)) {
                    if let Some(obj) = primary_val.as_object_mut() {
                        if obj.get("track").and_then(Value::as_str) == Some("adaptive") {
                            obj.insert("pool_chain".into(), json!([promoted]));
                        } else {
                            obj.insert("pool_id".into(), json!(promoted));
                        }
                    } else {
                        primary_val = json!({ "pool_id": promoted });
                    }
                    Some(promoted)
                } else {
                    None
                }
            }
            TrackCleanupOutcome::Unchanged => existing_primary_pool(&primary_val),
        };

        if changed {
            match next_primary {
                Some(ref p) if !p.trim().is_empty() => {
                    tx.execute(
                        "UPDATE role_routes SET primary_track_json = ?1, fallback_chain_json = ?2, updated_at_ms = ?3
                         WHERE role_id = ?4 AND studio_id = ?5",
                        params![
                            primary_val.to_string(),
                            serde_json::to_string(&fallbacks).unwrap_or_else(|_| "[]".into()),
                            now,
                            &role_id,
                            &studio_id
                        ],
                    )?;
                }
                _ => {
                    tx.execute(
                        "DELETE FROM role_routes WHERE role_id = ?1 AND studio_id = ?2",
                        params![&role_id, &studio_id],
                    )?;
                }
            }
        }
    }

    let hubs: Vec<(String, String, String)> = {
        let mut stmt =
            tx.prepare("SELECT id, primary_track_json, step_assignments_json FROM combo_hubs")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        rows.collect::<Result<Vec<_>, _>>()?
    };

    for (hub_id, track_raw, steps_raw) in hubs {
        let mut track_val: Value = serde_json::from_str(&track_raw).unwrap_or(Value::Null);
        let track_changed = if track_val.is_null() {
            false
        } else {
            match strip_pool_from_track_value(&mut track_val, dead_pool) {
                TrackCleanupOutcome::Unchanged => false,
                TrackCleanupOutcome::Updated { .. } => true,
                TrackCleanupOutcome::Cleared => {
                    track_val = Value::Null;
                    true
                }
            }
        };
        let mut steps: Vec<Value> = serde_json::from_str(&steps_raw).unwrap_or_default();
        let steps_changed = clean_step_assignments(&mut steps, dead_pool);
        if track_changed || steps_changed {
            tx.execute(
                "UPDATE combo_hubs SET primary_track_json = ?1, step_assignments_json = ?2, updated_at_ms = ?3 WHERE id = ?4",
                params![
                    track_val.to_string(),
                    serde_json::to_string(&steps).unwrap_or_else(|_| "[]".into()),
                    now,
                    &hub_id
                ],
            )?;
        }
    }

    let employees: Vec<(String, String)> = {
        let mut stmt = tx.prepare("SELECT id, model_hub_json FROM employees")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<Result<Vec<_>, _>>()?
    };

    for (emp_id, hub_raw) in employees {
        let mut hub_val: Value = serde_json::from_str(&hub_raw).unwrap_or_else(|_| json!({}));
        let Some(obj) = hub_val.as_object_mut() else {
            continue;
        };
        let mut emp_changed = false;

        if let Some(track_val) = obj.get_mut("primary_track")
            && !track_val.is_null()
        {
            match strip_pool_from_track_value(track_val, dead_pool) {
                TrackCleanupOutcome::Unchanged => {}
                TrackCleanupOutcome::Updated { .. } => emp_changed = true,
                TrackCleanupOutcome::Cleared => {
                    *track_val = Value::Null;
                    emp_changed = true;
                }
            }
        }

        if let Some(steps_val) = obj.get_mut("step_assignments")
            && let Ok(mut steps) = serde_json::from_value::<Vec<Value>>(steps_val.clone())
            && clean_step_assignments(&mut steps, dead_pool)
        {
            *steps_val = Value::Array(steps);
            emp_changed = true;
        }

        if let Some(usage) = obj.get_mut("usage_priority")
            && usage.get("mode").and_then(Value::as_str) == Some("pinned")
            && usage
                .get("pool_id")
                .and_then(Value::as_str)
                .is_some_and(|p| p == dead_pool || p.trim().is_empty())
        {
            *usage = json!({ "mode": "matrix" });
            emp_changed = true;
        }

        if emp_changed {
            tx.execute(
                "UPDATE employees SET model_hub_json = ?1, updated_at_ms = ?2 WHERE id = ?3",
                params![hub_val.to_string(), now, &emp_id],
            )?;
        }
    }

    Ok(())
}
