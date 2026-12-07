//! Row decoding and JSON payload serialization for `pool_endpoints`.

use std::collections::BTreeMap;
use std::path::PathBuf;

use os_db::rusqlite::{self, Row, types::Type};
use serde::{Deserialize, Serialize};

use crate::router::{EndpointHealth, EndpointStatus};
use crate::{
    CliAuthMode, CliBackend, CliProtocol, EndpointKind, LlmProtocol, PoolEndpoint, PoolError,
};

const CONFIG_JSON_COL: usize = 6;

pub(super) struct EncodedEndpoint<'a> {
    pub kind: &'static str,
    pub protocol: &'a str,
    pub base_url: Option<&'a str>,
    pub config_json: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct StoredCliDriverConfig {
    driver_id: String,
    protocol: Option<CliProtocol>,
    command: String,
    args: Vec<String>,
    auth_mode: CliAuthMode,
    isolated_home: Option<PathBuf>,
    account_id: Option<String>,
    api_key_env: Option<String>,
    base_url: Option<String>,
    api_protocol: Option<LlmProtocol>,
    extra_env: BTreeMap<String, String>,
    sandbox_args: Vec<String>,
    models: Vec<String>,
}

#[derive(Serialize)]
struct StoredCliDriverConfigRef<'a> {
    driver_id: &'a str,
    protocol: &'a CliProtocol,
    command: &'a str,
    args: &'a [String],
    auth_mode: &'a CliAuthMode,
    isolated_home: Option<&'a PathBuf>,
    account_id: Option<&'a str>,
    api_key_env: Option<&'a str>,
    base_url: Option<&'a str>,
    api_protocol: Option<&'a LlmProtocol>,
    extra_env: &'a BTreeMap<String, String>,
    sandbox_args: &'a [String],
    models: &'a [String],
}

fn json_col_err(
    col: usize,
    error: impl std::error::Error + Send + Sync + 'static,
) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(col, Type::Text, Box::new(error))
}

fn invalid_config_err(message: impl Into<String>) -> rusqlite::Error {
    json_col_err(
        CONFIG_JSON_COL,
        std::io::Error::new(std::io::ErrorKind::InvalidData, message.into()),
    )
}

fn parse_config_object(
    config_json: &str,
) -> rusqlite::Result<serde_json::Map<String, serde_json::Value>> {
    serde_json::from_str(config_json).map_err(|err| json_col_err(CONFIG_JSON_COL, err))
}

fn extract_models_from_map(
    map: &mut serde_json::Map<String, serde_json::Value>,
) -> rusqlite::Result<Vec<String>> {
    match map.remove("models") {
        None | Some(serde_json::Value::Null) => Ok(Vec::new()),
        Some(value) => {
            serde_json::from_value(value).map_err(|err| json_col_err(CONFIG_JSON_COL, err))
        }
    }
}

fn extract_optional_string(
    map: &mut serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> rusqlite::Result<Option<String>> {
    match map.remove(key) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(value)) => Ok(Some(value)),
        Some(_) => Err(invalid_config_err(format!(
            "expected string for `{key}` in config_json"
        ))),
    }
}

fn decode_cli_driver(
    protocol_col: &str,
    base_url_col: Option<String>,
    config_json: &str,
) -> rusqlite::Result<(EndpointKind, Vec<String>)> {
    let parsed: StoredCliDriverConfig =
        serde_json::from_str(config_json).map_err(|err| json_col_err(CONFIG_JSON_COL, err))?;
    let driver_id = if parsed.driver_id.is_empty() {
        protocol_col.to_string()
    } else {
        parsed.driver_id
    };
    let command = if parsed.command.is_empty() {
        driver_id.clone()
    } else {
        parsed.command
    };
    let kind = EndpointKind::CliDriver {
        driver_id,
        protocol: parsed.protocol.unwrap_or(CliProtocol::Acp),
        command,
        args: parsed.args,
        auth_mode: parsed.auth_mode,
        isolated_home: parsed.isolated_home,
        account_id: parsed.account_id,
        api_key_env: parsed.api_key_env,
        base_url: parsed.base_url.or(base_url_col),
        api_protocol: parsed.api_protocol,
        extra_env: parsed.extra_env,
        sandbox_args: parsed.sandbox_args,
    };
    Ok((kind, parsed.models))
}

pub(super) fn endpoint_from_row(row: &Row<'_>) -> rusqlite::Result<PoolEndpoint> {
    let kind: String = row.get(2)?;
    let protocol: String = row.get(3)?;
    let base_url: Option<String> = row.get(4)?;
    let config_json: String = row.get(CONFIG_JSON_COL)?;
    let (endpoint_kind, models) = match kind.as_str() {
        "cli_oauth" => {
            let mut map = parse_config_object(&config_json)?;
            let models = extract_models_from_map(&mut map)?;
            let isolated_home = PathBuf::from(
                extract_optional_string(&mut map, "isolated_home")?.unwrap_or_default(),
            );
            let account_id = extract_optional_string(&mut map, "account_id")?.unwrap_or_default();
            (
                EndpointKind::CliOAuth {
                    backend: parse_cli_backend(&protocol),
                    isolated_home,
                    account_id,
                },
                models,
            )
        }
        "cli_driver" => decode_cli_driver(&protocol, base_url, &config_json)?,
        "media_driver" => {
            let mut map = parse_config_object(&config_json)?;
            let models = extract_models_from_map(&mut map)?;
            let driver_id = extract_optional_string(&mut map, "driver_id")?.unwrap_or_default();
            (
                EndpointKind::MediaDriver {
                    driver_id,
                    base_url,
                },
                models,
            )
        }
        _ => {
            let mut map = parse_config_object(&config_json)?;
            let models = extract_models_from_map(&mut map)?;
            (
                EndpointKind::LlmApi {
                    protocol: parse_llm_protocol(&protocol),
                    base_url: base_url.unwrap_or_default(),
                },
                models,
            )
        }
    };
    let id: String = row.get(0)?;
    let pool_id: String = row.get(1)?;
    let credential_ref: String = row.get(5)?;
    let weight: i64 = row.get(7)?;
    let max_concurrency: i64 = row.get(8)?;
    let enabled: i64 = row.get(9)?;
    Ok(PoolEndpoint {
        id,
        pool_id,
        endpoint_kind,
        credential_ref,
        models,
        weight: u32::try_from(weight.max(0)).unwrap_or(u32::MAX),
        max_concurrency: u32::try_from(max_concurrency.max(1)).unwrap_or(u32::MAX),
        enabled: enabled != 0,
    })
}

fn with_models_json(
    mut obj: serde_json::Map<String, serde_json::Value>,
    models: &[String],
) -> Result<String, PoolError> {
    if !models.is_empty() {
        let serialized_models =
            serde_json::to_value(models).map_err(|err| PoolError::Storage(err.to_string()))?;
        obj.insert("models".to_string(), serialized_models);
    }
    serde_json::to_string(&obj).map_err(|err| PoolError::Storage(err.to_string()))
}

pub(super) fn encode_endpoint(endpoint: &PoolEndpoint) -> Result<EncodedEndpoint<'_>, PoolError> {
    match &endpoint.endpoint_kind {
        EndpointKind::LlmApi { protocol, base_url } => Ok(EncodedEndpoint {
            kind: "llm_api",
            protocol: llm_protocol_str(protocol),
            base_url: Some(base_url.as_str()),
            config_json: with_models_json(serde_json::Map::new(), &endpoint.models)?,
        }),
        EndpointKind::CliOAuth {
            backend,
            isolated_home,
            account_id,
        } => {
            let mut obj = serde_json::Map::new();
            obj.insert(
                "isolated_home".to_string(),
                serde_json::Value::String(isolated_home.to_string_lossy().into_owned()),
            );
            obj.insert(
                "account_id".to_string(),
                serde_json::Value::String(account_id.clone()),
            );
            Ok(EncodedEndpoint {
                kind: "cli_oauth",
                protocol: cli_backend_str(backend),
                base_url: None,
                config_json: with_models_json(obj, &endpoint.models)?,
            })
        }
        EndpointKind::CliDriver {
            driver_id,
            protocol,
            command,
            args,
            auth_mode,
            isolated_home,
            account_id,
            api_key_env,
            base_url,
            api_protocol,
            extra_env,
            sandbox_args,
        } => {
            let stored = StoredCliDriverConfigRef {
                driver_id: driver_id.as_str(),
                protocol,
                command: command.as_str(),
                args,
                auth_mode,
                isolated_home: isolated_home.as_ref(),
                account_id: account_id.as_deref(),
                api_key_env: api_key_env.as_deref(),
                base_url: base_url.as_deref(),
                api_protocol: api_protocol.as_ref(),
                extra_env,
                sandbox_args,
                models: &endpoint.models,
            };
            let config_json = serde_json::to_string(&stored)
                .map_err(|err| PoolError::Storage(err.to_string()))?;
            Ok(EncodedEndpoint {
                kind: "cli_driver",
                protocol: driver_id.as_str(),
                base_url: base_url.as_deref(),
                config_json,
            })
        }
        EndpointKind::MediaDriver {
            driver_id,
            base_url,
        } => {
            let mut obj = serde_json::Map::new();
            obj.insert(
                "driver_id".to_string(),
                serde_json::Value::String(driver_id.clone()),
            );
            Ok(EncodedEndpoint {
                kind: "media_driver",
                protocol: "media_driver",
                base_url: base_url.as_deref(),
                config_json: with_models_json(obj, &endpoint.models)?,
            })
        }
    }
}

pub(super) fn health_columns(
    status: &EndpointStatus,
) -> (Option<i64>, Option<String>, Option<i64>) {
    match &status.health {
        EndpointHealth::Healthy => (None, None, None),
        EndpointHealth::RateLimited { until_ms, .. } => {
            (Some(*until_ms), Some("rate_limited".to_string()), None)
        }
        EndpointHealth::QuotaExhausted { until_ms, window } => (
            Some(*until_ms),
            Some(format!("quota_exhausted:{window:?}").to_ascii_lowercase()),
            None,
        ),
        EndpointHealth::AuthInvalid { since_ms } => (None, None, Some(*since_ms)),
        EndpointHealth::ServerError { until_ms, .. } => {
            (Some(*until_ms), Some("server_error".to_string()), None)
        }
        EndpointHealth::Ambiguous { job_id, .. } => {
            (None, Some(format!("ambiguous:{job_id}")), None)
        }
    }
}

fn llm_protocol_str(protocol: &LlmProtocol) -> &'static str {
    match protocol {
        LlmProtocol::OpenaiCompletions => "openai_completions",
        LlmProtocol::OpenaiResponses => "openai_responses",
        LlmProtocol::AnthropicMessages => "anthropic_messages",
        LlmProtocol::GoogleGenerativeAi => "google_generative_ai",
    }
}

fn parse_llm_protocol(value: &str) -> LlmProtocol {
    match value {
        "openai_responses" => LlmProtocol::OpenaiResponses,
        "anthropic_messages" => LlmProtocol::AnthropicMessages,
        "google_generative_ai" => LlmProtocol::GoogleGenerativeAi,
        _ => LlmProtocol::OpenaiCompletions,
    }
}

fn cli_backend_str(backend: &CliBackend) -> &str {
    backend.driver_id()
}

fn parse_cli_backend(value: &str) -> CliBackend {
    CliBackend::from_driver_id(value)
}
