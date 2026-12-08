use super::*;

#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CliAuthMode {
    #[default]
    IsolatedHome,
    ApiKeyIsolated,
    HostAuth,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum CliBackend {
    Agy,
    Codex,
    Gemini,
    Dsh,
    Custom(String),
}

impl CliBackend {
    pub fn driver_id(&self) -> &str {
        match self {
            CliBackend::Agy => "agy",
            CliBackend::Codex => "codex",
            CliBackend::Gemini => "gemini",
            CliBackend::Dsh => "dsh",
            CliBackend::Custom(id) => id.as_str(),
        }
    }

    pub fn from_driver_id(raw: &str) -> Self {
        let trimmed = raw.trim();
        match trimmed {
            "agy" => CliBackend::Agy,
            "codex" => CliBackend::Codex,
            "gemini" => CliBackend::Gemini,
            "dsh" => CliBackend::Dsh,
            other => CliBackend::Custom(other.to_string()),
        }
    }
}

impl Serialize for CliBackend {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.driver_id())
    }
}

impl<'de> Deserialize<'de> for CliBackend {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(serde::de::Error::custom("cli backend must not be empty"));
        }
        Ok(Self::from_driver_id(trimmed))
    }
}

fn default_mcp_server_name() -> String {
    "studio".to_string()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliDriverSpec {
    pub driver_id: String,
    pub display_name: String,
    pub protocol: CliProtocol,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub auth_mode: CliAuthMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_protocol: Option<LlmProtocol>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra_env: BTreeMap<String, String>,
    #[serde(default = "default_mcp_server_name")]
    pub mcp_server_name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sandbox_args: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedCliDriver {
    pub driver_id: String,
    pub protocol: CliProtocol,
    pub command: String,
    pub args: Vec<String>,
    pub auth_mode: CliAuthMode,
    pub isolated_home: Option<PathBuf>,
    pub account_id: Option<String>,
    pub api_key_env: Option<String>,
    pub base_url: Option<String>,
    pub api_protocol: Option<LlmProtocol>,
    pub extra_env: BTreeMap<String, String>,
    pub sandbox_args: Vec<String>,
}

pub fn builtin_cli_presets() -> Vec<CliDriverSpec> {
    vec![
        CliDriverSpec {
            driver_id: "agy".into(),
            display_name: "Antigravity CLI".into(),
            protocol: CliProtocol::Acp,
            command: "agy".into(),
            args: vec!["acp".into(), "--stdio".into()],
            auth_mode: CliAuthMode::IsolatedHome,
            api_key_env: None,
            base_url: None,
            api_protocol: None,
            extra_env: BTreeMap::new(),
            mcp_server_name: "studio".into(),
            sandbox_args: vec!["--sandbox".into()],
        },
        CliDriverSpec {
            driver_id: "codex".into(),
            display_name: "OpenAI Codex CLI".into(),
            protocol: CliProtocol::CodexAppServer,
            command: "codex".into(),
            args: vec!["app-server".into()],
            auth_mode: CliAuthMode::IsolatedHome,
            api_key_env: None,
            base_url: None,
            api_protocol: None,
            extra_env: BTreeMap::new(),
            mcp_server_name: "studio".into(),
            sandbox_args: Vec::new(),
        },
        CliDriverSpec {
            driver_id: "gemini".into(),
            display_name: "Gemini CLI".into(),
            protocol: CliProtocol::Acp,
            command: "gemini".into(),
            args: vec!["--acp".into()],
            auth_mode: CliAuthMode::IsolatedHome,
            api_key_env: None,
            base_url: None,
            api_protocol: None,
            extra_env: BTreeMap::new(),
            mcp_server_name: "studio".into(),
            sandbox_args: Vec::new(),
        },
        CliDriverSpec {
            driver_id: "dsh".into(),
            display_name: "DeepSeek Harness".into(),
            protocol: CliProtocol::DshHeadlessJson,
            command: "dsh".into(),
            args: vec!["--profile".into(), "headless".into(), "--json".into()],
            auth_mode: CliAuthMode::ApiKeyIsolated,
            api_key_env: Some("MERIDIAN_DSH_API_KEY".into()),
            base_url: None,
            api_protocol: Some(LlmProtocol::OpenaiCompletions),
            extra_env: BTreeMap::new(),
            mcp_server_name: "studio".into(),
            sandbox_args: Vec::new(),
        },
    ]
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EndpointKind {
    LlmApi {
        protocol: LlmProtocol,
        base_url: String,
    },
    CliOAuth {
        backend: CliBackend,
        isolated_home: PathBuf,
        account_id: String,
    },
    CliDriver {
        driver_id: String,
        protocol: CliProtocol,
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        auth_mode: CliAuthMode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        isolated_home: Option<PathBuf>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        api_key_env: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_url: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        api_protocol: Option<LlmProtocol>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        extra_env: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        sandbox_args: Vec<String>,
    },
    MediaDriver {
        driver_id: String,
        base_url: Option<String>,
    },
}

impl EndpointKind {
    pub fn resolve_cli_driver(&self) -> Option<ResolvedCliDriver> {
        match self {
            EndpointKind::CliOAuth {
                backend,
                isolated_home,
                account_id,
            } => {
                let (protocol, command, args, sandbox_args) = match backend {
                    CliBackend::Codex => (
                        CliProtocol::CodexAppServer,
                        "codex".to_string(),
                        vec!["app-server".to_string()],
                        Vec::new(),
                    ),
                    CliBackend::Gemini => (
                        CliProtocol::Acp,
                        "gemini".to_string(),
                        vec!["--acp".to_string()],
                        Vec::new(),
                    ),
                    CliBackend::Agy => (
                        CliProtocol::Acp,
                        "agy".to_string(),
                        vec!["acp".to_string(), "--stdio".to_string()],
                        vec!["--sandbox".to_string()],
                    ),
                    CliBackend::Dsh => (
                        CliProtocol::DshRpc,
                        "dsh".to_string(),
                        vec![
                            "--stdio".to_string(),
                            "--sandbox".to_string(),
                            "read-only".to_string(),
                        ],
                        Vec::new(),
                    ),
                    CliBackend::Custom(id) => (
                        CliProtocol::Acp,
                        id.clone(),
                        vec!["--acp".to_string()],
                        Vec::new(),
                    ),
                };
                Some(ResolvedCliDriver {
                    driver_id: backend.driver_id().to_string(),
                    protocol,
                    command,
                    args,
                    auth_mode: CliAuthMode::IsolatedHome,
                    isolated_home: Some(isolated_home.clone()),
                    account_id: Some(account_id.clone()),
                    api_key_env: None,
                    base_url: None,
                    api_protocol: None,
                    extra_env: BTreeMap::new(),
                    sandbox_args,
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
            } => Some(ResolvedCliDriver {
                driver_id: driver_id.clone(),
                protocol: protocol.clone(),
                command: command.clone(),
                args: args.clone(),
                auth_mode: auth_mode.clone(),
                isolated_home: isolated_home.clone(),
                account_id: account_id.clone(),
                api_key_env: api_key_env.clone(),
                base_url: base_url.clone(),
                api_protocol: api_protocol.clone(),
                extra_env: extra_env.clone(),
                sandbox_args: sandbox_args.clone(),
            }),
            _ => None,
        }
    }
}
