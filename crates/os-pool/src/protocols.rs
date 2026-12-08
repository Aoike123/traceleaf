use super::*;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum LlmProtocol {
    OpenaiCompletions,
    OpenaiResponses,
    AnthropicMessages,
    GoogleGenerativeAi,
    Unknown(String),
}

impl LlmProtocol {
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::OpenaiCompletions => "openai_completions",
            Self::OpenaiResponses => "openai_responses",
            Self::AnthropicMessages => "anthropic_messages",
            Self::GoogleGenerativeAi => "google_generative_ai",
            Self::Unknown(raw) => raw.as_str(),
        }
    }

    #[must_use]
    pub fn is_known(&self) -> bool {
        !matches!(self, Self::Unknown(_))
    }

    pub fn from_wire_str(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("llm protocol must not be empty".to_owned());
        }
        Ok(match trimmed {
            "openai_completions" => Self::OpenaiCompletions,
            "openai_responses" => Self::OpenaiResponses,
            "anthropic_messages" => Self::AnthropicMessages,
            "google_generative_ai" => Self::GoogleGenerativeAi,
            other => Self::Unknown(other.to_owned()),
        })
    }
}

impl Serialize for LlmProtocol {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for LlmProtocol {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::from_wire_str(&raw).map_err(serde::de::Error::custom)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum CliProtocol {
    Acp,
    CodexAppServer,
    DshHeadlessJson,
    DshRpc,
    Custom(String),
}

impl CliProtocol {
    /// Returns the wire identifier string for this CLI protocol.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Acp => "acp",
            Self::CodexAppServer => "codex_app_server",
            Self::DshHeadlessJson => "dsh_headless_json",
            Self::DshRpc => "dsh_rpc",
            Self::Custom(raw) => raw.as_str(),
        }
    }

    /// Returns `true` when this protocol is one of the built-in frame protocols.
    #[must_use]
    pub fn is_builtin(&self) -> bool {
        !matches!(self, Self::Custom(_))
    }

    /// Parses a wire protocol identifier, preserving unknown non-empty values as `Custom`.
    ///
    /// # Errors
    ///
    /// Returns an error when `raw` is empty or whitespace-only.
    pub fn from_wire_str(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("cli protocol must not be empty".to_owned());
        }
        Ok(match trimmed {
            "acp" => Self::Acp,
            "codex_app_server" => Self::CodexAppServer,
            "dsh_headless_json" => Self::DshHeadlessJson,
            "dsh_rpc" => Self::DshRpc,
            other => Self::Custom(other.to_owned()),
        })
    }
}

impl Serialize for CliProtocol {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for CliProtocol {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::from_wire_str(&raw).map_err(serde::de::Error::custom)
    }
}

/// Extensible metadata descriptor for an LLM API wire protocol.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlmProtocolDescriptor {
    pub id: String,
    pub display_name: String,
    pub wire_family: String,
    pub supports_responses: bool,
    pub is_builtin: bool,
}

/// Extensible metadata descriptor for a CLI framing protocol.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliProtocolDescriptor {
    pub id: String,
    pub display_name: String,
    pub transport: String,
    pub is_builtin: bool,
}

/// Returns the built-in LLM API wire protocol descriptors.
#[must_use]
pub fn builtin_llm_protocol_descriptors() -> Vec<LlmProtocolDescriptor> {
    vec![
        LlmProtocolDescriptor {
            id: "openai_completions".into(),
            display_name: "OpenAI Chat Completions".into(),
            wire_family: "openai_completions".into(),
            supports_responses: false,
            is_builtin: true,
        },
        LlmProtocolDescriptor {
            id: "openai_responses".into(),
            display_name: "OpenAI Responses".into(),
            wire_family: "openai_responses".into(),
            supports_responses: true,
            is_builtin: true,
        },
        LlmProtocolDescriptor {
            id: "anthropic_messages".into(),
            display_name: "Anthropic Messages".into(),
            wire_family: "anthropic_messages".into(),
            supports_responses: false,
            is_builtin: true,
        },
        LlmProtocolDescriptor {
            id: "google_generative_ai".into(),
            display_name: "Google Generative AI".into(),
            wire_family: "google_generative_ai".into(),
            supports_responses: false,
            is_builtin: true,
        },
    ]
}

/// Returns the built-in CLI framing protocol descriptors.
#[must_use]
pub fn builtin_cli_protocol_descriptors() -> Vec<CliProtocolDescriptor> {
    vec![
        CliProtocolDescriptor {
            id: "acp".into(),
            display_name: "ACP (Stdio JSON-RPC)".into(),
            transport: "stdio_jsonrpc".into(),
            is_builtin: true,
        },
        CliProtocolDescriptor {
            id: "codex_app_server".into(),
            display_name: "Codex App Server".into(),
            transport: "stdio_jsonrpc".into(),
            is_builtin: true,
        },
        CliProtocolDescriptor {
            id: "dsh_headless_json".into(),
            display_name: "DSH Headless JSON".into(),
            transport: "stdio_jsonl".into(),
            is_builtin: true,
        },
        CliProtocolDescriptor {
            id: "dsh_rpc".into(),
            display_name: "DSH RPC".into(),
            transport: "stdio_jsonrpc".into(),
            is_builtin: true,
        },
    ]
}

/// Host-extensible registry of [`LlmProtocolDescriptor`] entries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LlmProtocolRegistry {
    descriptors: Vec<LlmProtocolDescriptor>,
}

impl LlmProtocolRegistry {
    /// Resolve host aliases at the dispatch boundary while retaining their IDs in storage.
    pub fn resolve_endpoint_kind(&self, kind: &mut EndpointKind) {
        let protocol = match kind {
            EndpointKind::LlmApi { protocol, .. }
            | EndpointKind::CliDriver {
                api_protocol: Some(protocol),
                ..
            } => protocol,
            _ => return,
        };
        if let LlmProtocol::Unknown(id) = protocol
            && let Some(desc) = self.get(id)
            && let Ok(family) = LlmProtocol::from_wire_str(&desc.wire_family)
            && family.is_known()
        {
            *protocol = family;
        }
    }

    /// Creates an empty LLM protocol registry.
    #[must_use]
    pub fn new() -> Self {
        Self {
            descriptors: Vec::new(),
        }
    }

    /// Creates a registry seeded with all built-in LLM protocols.
    #[must_use]
    pub fn with_builtins() -> Self {
        Self {
            descriptors: builtin_llm_protocol_descriptors(),
        }
    }

    /// Registers a new LLM protocol descriptor, rejecting empty or duplicate IDs.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::UnsupportedProtocol`] if `descriptor.id` or `wire_family` is empty,
    /// or [`PoolError::Storage`] if an entry with the same ID already exists.
    pub fn try_register(&mut self, descriptor: LlmProtocolDescriptor) -> Result<(), PoolError> {
        let id = descriptor.id.trim();
        if id.is_empty() || descriptor.wire_family.trim().is_empty() {
            return Err(PoolError::UnsupportedProtocol(descriptor.id));
        }
        if self.descriptors.iter().any(|existing| existing.id == id) {
            return Err(PoolError::Storage(format!(
                "duplicate LLM protocol descriptor `{id}`"
            )));
        }
        self.descriptors.push(LlmProtocolDescriptor {
            id: id.to_owned(),
            ..descriptor
        });
        Ok(())
    }

    /// Looks up a registered LLM protocol descriptor by ID.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&LlmProtocolDescriptor> {
        let trimmed = id.trim();
        self.descriptors.iter().find(|d| d.id == trimmed)
    }

    /// Returns whether an LLM protocol ID is registered.
    #[must_use]
    pub fn contains(&self, id: &str) -> bool {
        self.get(id).is_some()
    }

    /// Returns all registered descriptors in registration order.
    #[must_use]
    pub fn descriptors(&self) -> &[LlmProtocolDescriptor] {
        &self.descriptors
    }
}

impl Default for LlmProtocolRegistry {
    fn default() -> Self {
        Self::with_builtins()
    }
}

/// Host-extensible registry of [`CliProtocolDescriptor`] entries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliProtocolRegistry {
    descriptors: Vec<CliProtocolDescriptor>,
}

impl CliProtocolRegistry {
    /// Creates an empty CLI protocol registry.
    #[must_use]
    pub fn new() -> Self {
        Self {
            descriptors: Vec::new(),
        }
    }

    /// Creates a registry seeded with all built-in CLI protocols.
    #[must_use]
    pub fn with_builtins() -> Self {
        Self {
            descriptors: builtin_cli_protocol_descriptors(),
        }
    }

    /// Registers a new CLI protocol descriptor, rejecting empty or duplicate IDs.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::UnsupportedProtocol`] if `descriptor.id` or `transport` is empty,
    /// or [`PoolError::Storage`] if an entry with the same ID already exists.
    pub fn try_register(&mut self, descriptor: CliProtocolDescriptor) -> Result<(), PoolError> {
        let id = descriptor.id.trim();
        if id.is_empty() || descriptor.transport.trim().is_empty() {
            return Err(PoolError::UnsupportedProtocol(descriptor.id));
        }
        if self.descriptors.iter().any(|existing| existing.id == id) {
            return Err(PoolError::Storage(format!(
                "duplicate CLI protocol descriptor `{id}`"
            )));
        }
        self.descriptors.push(CliProtocolDescriptor {
            id: id.to_owned(),
            ..descriptor
        });
        Ok(())
    }

    /// Looks up a registered CLI protocol descriptor by ID.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&CliProtocolDescriptor> {
        let trimmed = id.trim();
        self.descriptors.iter().find(|d| d.id == trimmed)
    }

    /// Returns whether a CLI protocol ID is registered.
    #[must_use]
    pub fn contains(&self, id: &str) -> bool {
        self.get(id).is_some()
    }

    /// Returns all registered descriptors in registration order.
    #[must_use]
    pub fn descriptors(&self) -> &[CliProtocolDescriptor] {
        &self.descriptors
    }
}

impl Default for CliProtocolRegistry {
    fn default() -> Self {
        Self::with_builtins()
    }
}
