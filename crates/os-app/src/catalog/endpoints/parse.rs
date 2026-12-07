use std::path::{Path, PathBuf};

use os_pool::{CliAuthMode, CliBackend, CliProtocol, EndpointKind, LlmProtocol};
use serde_json::Value;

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
