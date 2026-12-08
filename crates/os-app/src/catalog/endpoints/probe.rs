use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use os_core::{
    RedactionDfa,
    net::{OutboundPolicy, validate_outbound_url},
    process::run_command_in_job,
    time::now_ms,
};
use os_db::rusqlite::{OptionalExtension, params};
use os_pool::{CliAuthMode, EndpointKind, LlmProtocol};
use os_runtime::cli_orchestrator::{host_auth_env, isolated_env, verify_probe_home};
use serde_json::{Value, json};

use crate::{MeridianApp, dto::ProbeEndpointResult, error::AppError};

const MAX_PROBE_BODY_BYTES: usize = 1024 * 1024;
const MAX_DETECTED_MODELS: usize = 512;
const MAX_CLI_PROBE_OUTPUT_BYTES: usize = 64 * 1024;

fn sanitize_probe_text(raw: &str) -> String {
    raw.chars()
        .filter(|ch| !ch.is_control() || *ch == ' ')
        .collect::<String>()
        .trim()
        .to_string()
}

fn sanitize_and_redact_models(models: Vec<String>, redact: &dyn Fn(&str) -> String) -> Vec<String> {
    let mut out = Vec::new();
    for model in models {
        let clean = sanitize_probe_text(&redact(&model));
        if !clean.is_empty() {
            out.push(clean);
            if out.len() >= MAX_DETECTED_MODELS {
                break;
            }
        }
    }
    out
}

pub(super) fn detect_cli_binary(command: &str) -> Option<String> {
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

fn extract_models_from_value(val: &Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(arr) = val.get("data").and_then(Value::as_array) {
        for item in arr {
            if let Some(id) = item.get("id").and_then(Value::as_str)
                && !id.trim().is_empty()
            {
                out.push(id.trim().to_string());
                if out.len() >= MAX_DETECTED_MODELS {
                    break;
                }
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
                    if out.len() >= MAX_DETECTED_MODELS {
                        break;
                    }
                }
            }
        }
    }
    out
}

async fn read_bounded_probe_body(mut resp: reqwest::Response) -> Result<Vec<u8>, String> {
    if let Some(len) = resp.content_length()
        && len > MAX_PROBE_BODY_BYTES as u64
    {
        return Err(format!(
            "probe response exceeded {MAX_PROBE_BODY_BYTES} byte limit"
        ));
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|err| format!("body read failed: {}", err.without_url()))?
    {
        if buf.len().saturating_add(chunk.len()) > MAX_PROBE_BODY_BYTES {
            return Err(format!(
                "probe response exceeded {MAX_PROBE_BODY_BYTES} byte limit"
            ));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

impl MeridianApp {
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
        let mut kind = view.endpoint.endpoint_kind;
        self.llm_protocol_registry.resolve_endpoint_kind(&mut kind);
        let (ok, status, http_status, detected_models, raw_message, preferred_track) = match &kind {
            EndpointKind::LlmApi { protocol, base_url } => {
                if let LlmProtocol::Unknown(proto) = protocol {
                    return Err(AppError::InvalidArgument(format!(
                        "unsupported LLM protocol `{proto}`"
                    )));
                }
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
                    let policy = OutboundPolicy::TrustedProviderApi {
                        allow_local_test_endpoint: self.allow_local_test_endpoint,
                    };
                    let validated = validate_outbound_url(&url, policy)
                        .await
                        .map_err(AppError::from)?;
                    let secret_val = secret.as_ref().map(|s| s.as_str()).unwrap_or_default();
                    let client = reqwest::Client::builder()
                        .no_proxy()
                        .connect_timeout(Duration::from_secs(5))
                        .timeout(Duration::from_secs(8))
                        .redirect(reqwest::redirect::Policy::none())
                        .resolve_to_addrs(&validated.host, &validated.addrs)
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
                            LlmProtocol::Unknown(proto) => {
                                return Err(AppError::InvalidArgument(format!(
                                    "unsupported LLM protocol `{proto}`"
                                )));
                            }
                        };
                    }

                    match req.send().await {
                        Ok(resp) => {
                            let code = resp.status().as_u16();
                            if (200..300).contains(&code) {
                                match read_bounded_probe_body(resp).await {
                                    Ok(body_bytes) => {
                                        match serde_json::from_slice::<Value>(&body_bytes) {
                                            Ok(parsed) => {
                                                let models = sanitize_and_redact_models(
                                                    extract_models_from_value(&parsed),
                                                    &redact,
                                                );
                                                let msg = if models.is_empty() {
                                                    format!("HTTP {code} reachable (0 models)")
                                                } else {
                                                    format!(
                                                        "HTTP {code} reachable ({} models)",
                                                        models.len()
                                                    )
                                                };
                                                (
                                                    true,
                                                    "ok".to_string(),
                                                    Some(code),
                                                    models,
                                                    msg,
                                                    Some("native".to_string()),
                                                )
                                            }
                                            Err(parse_err) => (
                                                false,
                                                "unreachable".to_string(),
                                                Some(code),
                                                Vec::new(),
                                                format!(
                                                    "HTTP {code} reachable, but model list JSON failed to parse: {parse_err}"
                                                ),
                                                None,
                                            ),
                                        }
                                    }
                                    Err(read_err) => (
                                        false,
                                        "unreachable".to_string(),
                                        Some(code),
                                        Vec::new(),
                                        format!("HTTP {code} {read_err}"),
                                        None,
                                    ),
                                }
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
                cmd.arg("--version");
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

                match run_command_in_job(
                    &mut cmd,
                    Duration::from_secs(5),
                    MAX_CLI_PROBE_OUTPUT_BYTES,
                )
                .await
                {
                    Ok(out) if out.status.success() => {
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
                            sanitize_and_redact_models(view.endpoint.models.clone(), &redact),
                            msg,
                            Some("cli".to_string()),
                        )
                    }
                    Ok(out) => {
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
                    Err(err) if err.kind() == std::io::ErrorKind::TimedOut => (
                        false,
                        "unreachable".to_string(),
                        None,
                        Vec::new(),
                        "CLI version probe timed out".to_string(),
                        None,
                    ),
                    Err(err) => (
                        false,
                        "cli_missing".to_string(),
                        None,
                        Vec::new(),
                        err.to_string(),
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
                            sanitize_and_redact_models(view.endpoint.models.clone(), &redact),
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
            message: sanitize_probe_text(&redact(&raw_message)),
        })
    }
}
