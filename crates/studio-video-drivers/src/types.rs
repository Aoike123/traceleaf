use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use thiserror::Error;

pub type DriverCapabilities = BTreeMap<String, Vec<String>>;

/// Declarative voice/timbre synthesis capability derived from a [`DriverDescriptor`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceTimbreCapability {
    /// Driver requires a managed voice reference payload (`{"kind": "managed-voice", ...}`).
    ManagedVoice,
    /// Driver accepts preset voice identifiers with an optional default preset name.
    PresetVoice { default_preset: &'static str },
    /// Driver does not declare speech synthesis capability.
    Unsupported,
}

/// Wire representation of the worker's `summarizeDriver`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriverDescriptor {
    pub id: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub categories: Vec<String>,
    pub supports: DriverCapabilities,
    pub fields: Vec<DriverField>,
    pub default_models: BTreeMap<String, Vec<String>>,
    pub supports_managed_voice: bool,
    pub inline_assets: bool,
}

impl DriverDescriptor {
    /// Returns `true` when this descriptor declares speech synthesis support.
    #[must_use]
    pub fn supports_speech(&self) -> bool {
        self.supports.contains_key(Operation::Speech.tool())
            || self
                .categories
                .iter()
                .any(|c| c == Operation::Speech.tool() || c == Operation::Speech.category())
            || self
                .default_models
                .contains_key(Operation::Speech.category())
    }

    /// Returns the declarative default voice identifier for preset-capable speech drivers.
    #[must_use]
    pub fn default_voice(&self) -> Option<&'static str> {
        if let Some((default_voice, _)) = crate::drivers::metadata::speech_capabilities(&self.id) {
            return default_voice;
        }
        if self.supports_speech() && !self.supports_managed_voice {
            Some("alloy")
        } else {
            None
        }
    }

    /// Returns the declarative list of supported output audio formats for this driver.
    #[must_use]
    pub fn supported_audio_formats(&self) -> &'static [&'static str] {
        if let Some((_, formats)) = crate::drivers::metadata::speech_capabilities(&self.id) {
            return formats;
        }
        if self.supports_speech() {
            &["mp3", "wav", "ogg", "flac", "opus", "aac"]
        } else {
            &[]
        }
    }

    /// Returns `true` when `format` (case-insensitive) is supported by this driver.
    #[must_use]
    pub fn supports_audio_format(&self, format: &str) -> bool {
        let normalized = format.trim();
        !normalized.is_empty()
            && self
                .supported_audio_formats()
                .iter()
                .any(|allowed| allowed.eq_ignore_ascii_case(normalized))
    }

    /// Returns the declarative voice/timbre synthesis capability for this driver.
    #[must_use]
    pub fn voice_timbre_capability(&self) -> VoiceTimbreCapability {
        if self.supports_managed_voice {
            VoiceTimbreCapability::ManagedVoice
        } else if self.supports_speech() {
            VoiceTimbreCapability::PresetVoice {
                default_preset: self.default_voice().unwrap_or("alloy"),
            }
        } else {
            VoiceTimbreCapability::Unsupported
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriverField {
    pub key: String,
    pub label: String,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub field_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub optional: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Operation {
    #[serde(rename = "generate_image")]
    Image,
    #[serde(rename = "generate_video")]
    Video,
    #[serde(rename = "generate_speech")]
    Speech,
    #[serde(rename = "transcribe_audio")]
    TranscribeAudio,
}

impl Operation {
    pub fn category(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Video => "video",
            Self::Speech => "speech",
            Self::TranscribeAudio => "audio",
        }
    }

    pub fn tool(self) -> &'static str {
        match self {
            Self::Image => "generate_image",
            Self::Video => "generate_video",
            Self::Speech => "generate_speech",
            Self::TranscribeAudio => "transcribe_audio",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MediaDriverRequest {
    #[serde(rename = "tool", alias = "operation")]
    pub operation: Operation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub args: Value,
}

impl MediaDriverRequest {
    pub fn new(operation: Operation, args: Value) -> Self {
        Self {
            operation,
            model: None,
            args,
        }
    }

    pub(crate) fn model<'a>(
        &'a self,
        descriptor: &'a DriverDescriptor,
    ) -> Result<&'a str, DriverError> {
        self.model
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                descriptor
                    .default_models
                    .get(self.operation.category())?
                    .first()
                    .map(String::as_str)
            })
            .ok_or_else(|| DriverError::permanent("no model for this operation"))
    }

    /// Namespaced provider options take precedence even if this driver's entry is absent.
    pub(crate) fn options(&self, driver: &str) -> Result<Value, DriverError> {
        if !self.args.is_object() {
            return Err(DriverError::permanent("args must be an object"));
        }
        let value = match self.args.get("providerOptions") {
            Some(v) => v
                .as_object()
                .ok_or_else(|| DriverError::permanent("providerOptions must be an object"))?
                .get(driver),
            None => self.args.get("options"),
        };
        match value {
            None | Some(Value::Null) => Ok(json!({})),
            Some(v) if v.is_object() => Ok(v.clone()),
            _ => Err(DriverError::permanent("provider options must be an object")),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Queued,
    Running,
    Canceling,
    Succeeded,
    Failed,
    Canceled,
}

impl JobState {
    pub fn terminal(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Canceled)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AssetKind {
    Image,
    Video,
    Audio,
    File,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeneratedAsset {
    pub kind: AssetKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ext: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Vec<u8>>,
    #[serde(
        rename = "remoteId",
        alias = "remote_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub remote_id: Option<String>,
}

/// Keep this together with the submitting account when persisting a pending job.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteJob {
    pub id: String,
    pub handle: String,
    pub operation: Operation,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MediaDriverResult {
    pub state: JobState,
    #[serde(
        rename = "id",
        alias = "remote_job_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub remote_job_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handle: Option<String>,
    #[serde(
        default,
        rename = "artifacts",
        alias = "assets",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub assets: Vec<GeneratedAsset>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub info: Value,
}

impl MediaDriverResult {
    pub fn remote_job(&self, operation: Operation) -> Option<RemoteJob> {
        Some(RemoteJob {
            id: self.remote_job_id.clone()?,
            handle: self.handle.clone()?,
            operation,
        })
    }

    pub(crate) fn state(state: JobState) -> Self {
        Self {
            state,
            remote_job_id: None,
            handle: None,
            assets: Vec::new(),
            warnings: Vec::new(),
            error: None,
            info: Value::Null,
        }
    }

    pub(crate) fn with_job(mut self, id: &str, handle: &str) -> Self {
        self.remote_job_id = Some(id.to_owned());
        self.handle = Some(handle.to_owned());
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum DriverError {
    /// Positive evidence of a pre-write transport failure. No upstream response was received.
    #[error("pre-write failure: {message}")]
    Retryable { message: String },
    /// The upstream explicitly confirmed it neither accepted nor billed the submission.
    /// HTTP gateways can opt in with a 4xx receipt containing
    /// `{"submission":{"accepted":false,"billed":false}}`.
    #[error("confirmed unbilled rejection: {message}")]
    ConfirmedRejected { message: String },
    #[error("permanent failure: {message}")]
    Permanent { message: String },
    #[error("ambiguous outcome: {message}")]
    Ambiguous {
        message: String,
        remote_job_id: Option<String>,
        after_write: bool,
    },
}

impl DriverError {
    pub fn can_retry_across_accounts(&self) -> bool {
        matches!(
            self,
            Self::Retryable { .. } | Self::ConfirmedRejected { .. }
        )
    }

    pub(crate) fn permanent(message: impl Into<String>) -> Self {
        Self::Permanent {
            message: message.into(),
        }
    }
    pub(crate) fn ambiguous(message: impl Into<String>, id: Option<&str>) -> Self {
        Self::Ambiguous {
            message: message.into(),
            remote_job_id: id.map(str::to_owned),
            after_write: true,
        }
    }
    pub(crate) fn with_job(self, id: &str) -> Self {
        match self {
            Self::Retryable { message }
            | Self::ConfirmedRejected { message }
            | Self::Permanent { message }
            | Self::Ambiguous { message, .. } => Self::ambiguous(message, Some(id)),
        }
    }
    pub(crate) fn after_prior_write(self) -> Self {
        match self {
            Self::Retryable { message } | Self::ConfirmedRejected { message } => {
                Self::ambiguous(message, None)
            }
            error => error,
        }
    }
}
