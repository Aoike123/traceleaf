use std::path::{Path, PathBuf};

use os_pool::{CliAuthMode, CliBackend, CliProtocol, EndpointKind, LlmProtocol};
use serde_json::Value;

fn parse_llm_protocol(raw: &str) -> Result<LlmProtocol, String> {
    match raw {
        "openai_completions" => Ok(LlmProtocol::OpenaiCompletions),
        "openai_responses" => Ok(LlmProtocol::OpenaiResponses),
        "anthropic_messages" => Ok(LlmProtocol::AnthropicMessages),
        "google_generative_ai" => Ok(LlmProtocol::GoogleGenerativeAi),
        other => Err(format!("unknown llm protocol `{other}`")),
    }
}

fn parse_cli_backend(raw: &str) -> CliBackend {
    CliBackend::from_driver_id(raw)
}

fn parse_cli_protocol(raw: &str) -> Result<CliProtocol, String> {
    match raw {
        "acp" => Ok(CliProtocol::Acp),
        "codex_app_server" => Ok(CliProtocol::CodexAppServer),
        "dsh_headless_json" => Ok(CliProtocol::DshHeadlessJson),
        "dsh_rpc" => Ok(CliProtocol::DshRpc),
        other => Err(format!("unknown cli protocol `{other}`")),
    }
}

fn parse_cli_auth_mode(raw: &str) -> Result<CliAuthMode, String> {
    match raw {
        "isolated_home" => Ok(CliAuthMode::IsolatedHome),
        "api_key_isolated" => Ok(CliAuthMode::ApiKeyIsolated),
        "host_auth" => Ok(CliAuthMode::HostAuth),
        other => Err(format!("unknown cli auth_mode `{other}`")),
    }
}

pub(super) fn parse_string_vec(val: Option<&Value>) -> Vec<String> {
    val.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn parse_endpoint_kind(
    kind: &str,
    protocol: &str,
    base_url: Option<String>,
    config: &Value,
    data_dir: &Path,
    endpoint_id: &str,
) -> Result<EndpointKind, String> {
    match kind {
        "llm_api" => Ok(EndpointKind::LlmApi {
            protocol: parse_llm_protocol(protocol)?,
            base_url: base_url.unwrap_or_default(),
        }),
        "cli_oauth" => Ok(EndpointKind::CliOAuth {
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
        }),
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
            let cli_protocol = match config.get("protocol") {
                None | Some(Value::Null) => CliProtocol::Acp,
                Some(Value::String(s)) => parse_cli_protocol(s)?,
                Some(_) => return Err("cli_driver config.protocol must be a string".into()),
            };
            let auth_mode = match config.get("auth_mode") {
                None | Some(Value::Null) => CliAuthMode::IsolatedHome,
                Some(Value::String(s)) => parse_cli_auth_mode(s)?,
                Some(_) => return Err("cli_driver config.auth_mode must be a string".into()),
            };
            let api_protocol = match config.get("api_protocol") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(parse_llm_protocol(s)?),
                Some(_) => return Err("cli_driver config.api_protocol must be a string".into()),
            };
            Ok(EndpointKind::CliDriver {
                driver_id,
                protocol: cli_protocol,
                command,
                args: parse_string_vec(config.get("args")),
                auth_mode,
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
                api_protocol,
                extra_env,
                sandbox_args: parse_string_vec(config.get("sandbox_args")),
            })
        }
        "media_driver" => Ok(EndpointKind::MediaDriver {
            driver_id: config
                .get("driver_id")
                .and_then(Value::as_str)
                .unwrap_or(protocol)
                .to_string(),
            base_url,
        }),
        other => Err(format!("unknown endpoint kind `{other}`")),
    }
}
