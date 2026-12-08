use std::collections::HashSet;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use os_core::path_guard::open_workspace_file;
use os_studio_sdk::{StudioError, StudioSessionCtx};
use serde_json::{Map, Value, json};
use studio_video::tools::{
    VoiceSentenceGuard, VoiceSentenceSnapshot, VoiceSynthesisCommit,
    audio::commit_voice_synthesis_versioned_bytes, ensure_distinct_voice_audio_paths,
    hash::sha256_hex, read_voice_sentence_snapshot, validate_voice,
};
use studio_video_drivers::{
    DriverDescriptor, MediaDriver, MediaDriverRequest, VoiceTimbreCapability, base64_util,
    resolve_effective_audio_format,
};

use crate::tools::{arg_str, arg_str_opt};

use super::request::MediaTargets;

/// Locally supported voice audio formats persisted by `.voice.json` commit pipeline.
pub(super) const SUPPORTED_VOICE_AUDIO_FORMATS: &[&str] = &["wav", "mp3"];

/// Returns `true` when `fmt` is supported by the local voice pipeline (`wav` or `mp3`).
#[must_use]
pub(super) fn is_supported_voice_audio_format(fmt: &str) -> bool {
    let normalized = fmt.trim();
    SUPPORTED_VOICE_AUDIO_FORMATS
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(normalized))
}

/// Validates the effective TTS output audio format (including `providerOptions` overrides)
/// before issuing any billable upstream HTTP request.
pub(super) fn validate_effective_speech_format(
    request: &MediaDriverRequest,
    driver: &dyn MediaDriver,
) -> Result<(), StudioError> {
    if let Some(effective) = resolve_effective_audio_format(request, driver)
        && !is_supported_voice_audio_format(&effective)
    {
        return Err(StudioError::Validation(format!(
            "speech audio format `{effective}` for driver `{}` is not supported by local voice pipeline (supported: {})",
            driver.descriptor().id,
            SUPPORTED_VOICE_AUDIO_FORMATS.join(", ")
        )));
    }
    Ok(())
}

/// Resolved voice timbre audio sample supplied by the host vault/asset store.
#[derive(Clone, Debug)]
pub struct VoiceAssetSample {
    pub mime: String,
    pub data: Vec<u8>,
    pub transcript: Option<String>,
    pub preset_id: Option<String>,
}

/// Host resolver translating abstract `VoiceTimbreId` tokens (`m_...`) into managed audio samples.
#[async_trait]
pub trait VoiceAssetResolver: Send + Sync {
    async fn resolve_voice_timbre(
        &self,
        voice_timbre_id: &str,
    ) -> Result<VoiceAssetSample, StudioError>;
}

pub(super) fn validate_voice_targets(
    ctx: &StudioSessionCtx,
    args: &Value,
) -> Result<MediaTargets, StudioError> {
    let path = arg_str(args, "path").map_err(StudioError::Validation)?;
    let sentence_id = arg_str(args, "sentence_id").map_err(StudioError::Validation)?;
    let text = arg_str(args, "text").map_err(StudioError::Validation)?;

    let explicit_out = arg_str_opt(args, "output_rel_path");
    let explicit_output_rel = explicit_out.is_some();
    let voice_pre = studio_video::tools::resolve_safe_workspace_path(&ctx.root_path, &path)
        .map_err(|err| StudioError::Validation(err.to_string()))?;
    if !voice_pre.rel_path.ends_with(".voice.json") {
        return Err(StudioError::Validation(
            "vw_synthesize_voice `path` must end with `.voice.json`".into(),
        ));
    }
    if !voice_pre.abs_path.is_file() {
        return Err(StudioError::Validation(format!(
            "voice script `{}` does not exist",
            voice_pre.rel_path
        )));
    }
    let out_rel = match explicit_out {
        Some(rel) => rel,
        None => default_voice_audio_rel_path(&voice_pre.rel_path, &sentence_id, args),
    };
    let (voice_target, out_target) =
        ensure_distinct_voice_audio_paths(&ctx.root_path, &voice_pre.rel_path, &out_rel)
            .map_err(|err| StudioError::Validation(err.to_string()))?;

    let snapshot =
        read_voice_sentence_snapshot(&ctx.root_path, &voice_target.rel_path, &sentence_id)
            .map_err(|err| StudioError::Validation(err.to_string()))?;

    if let Some(expected_rev) =
        arg_str_opt(args, "expected_doc_rev").or_else(|| arg_str_opt(args, "doc_rev"))
        && !expected_rev.trim().eq_ignore_ascii_case(&snapshot.doc_rev)
    {
        return Err(StudioError::Validation(format!(
            "voice document revision conflict for {}",
            voice_target.rel_path
        )));
    }
    if snapshot.sentence_text != text {
        return Err(StudioError::Validation(format!(
            "sentence `{sentence_id}` text does not match voice script `{}`",
            voice_target.rel_path
        )));
    }

    let mut raw = String::new();
    open_workspace_file(&voice_target.real_root, &voice_target.rel_path)
        .and_then(|mut file| {
            file.read_to_string(&mut raw)
                .map_err(|err| os_core::OsError::Storage(err.to_string()))
        })
        .map_err(|err| StudioError::Validation(format!("read {}: {err}", voice_target.rel_path)))?;
    let trimmed = raw.trim_start_matches('\u{feff}');
    let parsed: Value = serde_json::from_str(trimmed).map_err(|err| {
        StudioError::Validation(format!("parse {}: {err}", voice_target.rel_path))
    })?;
    validate_voice(&parsed).map_err(|err| StudioError::Validation(err.to_string()))?;

    let sentences = parsed["sentences"]
        .as_array()
        .ok_or_else(|| StudioError::Validation("expected voice sentences array".into()))?;
    let target_sentence = sentences
        .iter()
        .find(|s| s.get("id").and_then(Value::as_str) == Some(sentence_id.as_str()))
        .ok_or_else(|| {
            StudioError::Validation(format!(
                "sentence `{sentence_id}` not found in {}",
                voice_target.rel_path
            ))
        })?;

    let mut timbre_id = arg_str_opt(args, "voice_timbre_id");
    if timbre_id.is_none() {
        timbre_id = target_sentence
            .get("voice")
            .and_then(Value::as_str)
            .or_else(|| parsed.get("voice").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
    }

    let mut other_sentence_audio_files = HashSet::new();
    for entry in sentences {
        let sid = entry.get("id").and_then(Value::as_str).unwrap_or_default();
        let existing_file = entry
            .pointer("/audio/file")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !existing_file.is_empty() && sid != sentence_id {
            if existing_file == out_target.rel_path {
                return Err(StudioError::Validation(format!(
                    "audio output `{}` is already bound to sentence `{sid}`",
                    out_target.rel_path
                )));
            }
            other_sentence_audio_files.insert(existing_file.to_string());
        }
    }

    Ok(MediaTargets {
        prompt_or_text: text,
        target_rel: out_target.rel_path,
        voice_path: Some(voice_target.rel_path),
        sentence_id: Some(sentence_id),
        voice_snapshot: Some(snapshot),
        timbre_id,
        explicit_output_rel,
        other_sentence_audio_files,
    })
}

fn default_voice_audio_rel_path(voice_rel: &str, sentence_id: &str, args: &Value) -> String {
    let ext = args
        .get("format")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| matches!(*s, "wav" | "mp3" | "ogg" | "flac" | "opus" | "aac"))
        .unwrap_or("wav");
    let safe_sid: String = sentence_id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let path = Path::new(voice_rel);
    let parent = path
        .parent()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .filter(|s| !s.is_empty() && s != ".");
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("voice.voice.json");
    let stem = file_name.strip_suffix(".voice.json").unwrap_or(file_name);
    match parent {
        Some(dir) => format!("{dir}/{stem}_audio/{safe_sid}.{ext}"),
        None => format!("{stem}_audio/{safe_sid}.{ext}"),
    }
}

pub(super) fn replace_audio_extension(rel_path: &str, new_ext_with_dot: &str) -> String {
    let ext = new_ext_with_dot.trim_start_matches('.');
    if ext.is_empty() {
        return rel_path.to_string();
    }
    match rel_path.rsplit_once('.') {
        Some((stem, _)) => format!("{stem}.{ext}"),
        None => format!("{rel_path}.{ext}"),
    }
}

pub(super) async fn build_speech_driver_args(
    driver_args: &mut Map<String, Value>,
    descriptor: &DriverDescriptor,
    args: &Value,
    timbre_id: Option<&str>,
    prompt_or_text: &str,
    voice_resolver: Option<&Arc<dyn VoiceAssetResolver>>,
) -> Result<(), StudioError> {
    driver_args.insert("text".to_string(), json!(prompt_or_text));
    if let Some(raw_fmt) = args.get("format").filter(|v| !v.is_null()) {
        let fmt = raw_fmt
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                StudioError::Validation("expected non-empty string for `format`".into())
            })?;
        if !descriptor.supports_audio_format(fmt) {
            return Err(StudioError::Validation(format!(
                "driver `{}` does not support audio format `{fmt}` (supported: {})",
                descriptor.id,
                descriptor.supported_audio_formats().join(", ")
            )));
        }
        if !is_supported_voice_audio_format(fmt) {
            return Err(StudioError::Validation(format!(
                "speech audio format `{fmt}` is not supported by local voice pipeline (supported: {})",
                SUPPORTED_VOICE_AUDIO_FORMATS.join(", ")
            )));
        }
        driver_args.insert("format".to_string(), json!(fmt));
    }
    for key in ["speed", "language"] {
        if let Some(val) = args.get(key).filter(|v| !v.is_null()) {
            driver_args.insert(key.to_string(), val.clone());
        }
    }
    match descriptor.voice_timbre_capability() {
        VoiceTimbreCapability::PresetVoice { default_preset } => {
            let fallback_voice = descriptor.default_voice().unwrap_or(default_preset);
            if let Some(timbre) = timbre_id {
                let resolver = voice_resolver.ok_or_else(|| {
                    StudioError::Message(
                        "voice_timbre_id provided but VoiceAssetResolver is not configured".into(),
                    )
                })?;
                let sample = resolver.resolve_voice_timbre(timbre).await?;
                let preset = sample
                    .preset_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(fallback_voice);
                if preset.is_empty() {
                    return Err(StudioError::Validation(format!(
                        "driver `{}` requires a non-empty preset voice",
                        descriptor.id
                    )));
                }
                driver_args.insert("voice".to_string(), json!(preset));
            } else {
                if fallback_voice.trim().is_empty() {
                    return Err(StudioError::Validation(format!(
                        "driver `{}` requires a voice identifier and has no default voice",
                        descriptor.id
                    )));
                }
                driver_args.insert("voice".to_string(), json!(fallback_voice));
            }
        }
        VoiceTimbreCapability::ManagedVoice => {
            let Some(timbre) = timbre_id else {
                return Err(StudioError::Validation(
                    "vw_synthesize_voice requires `voice_timbre_id` (or `.voice.json` voice timbre binding) for managed voice drivers"
                        .into(),
                ));
            };
            let resolver = voice_resolver.ok_or_else(|| {
                StudioError::Message(
                    "voice_timbre_id provided but VoiceAssetResolver is not configured".into(),
                )
            })?;
            let sample = resolver.resolve_voice_timbre(timbre).await?;
            if sample.data.is_empty() || !sample.mime.starts_with("audio/") {
                return Err(StudioError::Validation(format!(
                    "resolved managed voice `{timbre}` lacks valid non-empty audio payload"
                )));
            }
            let digest = sha256_hex(&sample.data);
            let b64 = base64_util::encode(&sample.data);
            let transcript = sample
                .transcript
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| prompt_or_text.to_string());
            driver_args.insert(
                "voice".to_string(),
                json!({
                    "kind": "managed-voice",
                    "mime": sample.mime,
                    "data": b64,
                    "sha256": digest,
                    "transcript": transcript,
                }),
            );
        }
        VoiceTimbreCapability::Unsupported => {
            return Err(StudioError::Validation(format!(
                "driver `{}` does not declare speech synthesis capability",
                descriptor.id
            )));
        }
    }
    Ok(())
}

pub(super) fn commit_voice_synthesis_with_guard(
    root_path: &Path,
    voice_rel: &str,
    sentence_id: &str,
    output_rel_path: &str,
    bytes: &[u8],
    snapshot: &VoiceSentenceSnapshot,
) -> Result<VoiceSynthesisCommit, StudioError> {
    commit_voice_synthesis_versioned_bytes(
        root_path,
        voice_rel,
        sentence_id,
        output_rel_path,
        bytes,
        VoiceSentenceGuard {
            expected_text: &snapshot.sentence_text,
            expected_doc_rev: &snapshot.doc_rev,
        },
    )
    .map_err(|err| StudioError::Validation(err.to_string()))
}
