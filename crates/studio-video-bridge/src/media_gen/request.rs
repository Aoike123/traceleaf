use std::collections::HashSet;
use std::io::Read;
use std::sync::Arc;

use os_core::path_guard::{is_reparse_or_symlink, open_workspace_file};
use os_studio_sdk::{StudioError, StudioSessionCtx};
use serde_json::{Map, Value, json};
use studio_video::tools::{VoiceSentenceSnapshot, resolve_safe_workspace_path};
use studio_video_drivers::{DriverDescriptor, MediaDriverRequest, Operation, base64_util};

use crate::tools::{arg_str, arg_str_opt};

use super::voice::{VoiceAssetResolver, build_speech_driver_args, validate_voice_targets};

/// Maximum i2v first-frame image size read into memory (32 MiB).
///
/// Matches the default HTTP response ceiling (`HttpConfig::max_response_bytes`)
/// to prevent oversized local files from exhausting bridge memory before upload.
const MAX_I2V_FRAME_BYTES: u64 = 32 * 1024 * 1024;

const FORBIDDEN_PROVIDER_OPTION_KEYS: [&str; 13] = [
    "base",
    "baseUrl",
    "base_url",
    "allowPrivateHttp",
    "allow_private_http",
    "allowLocalTestEndpoint",
    "allow_local_test_endpoint",
    "allowNoKey",
    "allow_no_key",
    "requestTransform",
    "request_transform",
    "responseTransform",
    "response_transform",
];

fn is_sensitive_custom_header(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "authorization"
            | "proxy-authorization"
            | "x-api-key"
            | "api-key"
            | "x-auth-token"
            | "x-goog-api-key"
            | "cookie"
            | "set-cookie"
            | "host"
            | "content-length"
            | "transfer-encoding"
            | "connection"
            | "x-amz-security-token"
            | "forwarded"
            | "x-forwarded-for"
            | "x-forwarded-host"
            | "x-real-ip"
    )
}

fn check_provider_options_tree(value: &Value) -> Result<(), StudioError> {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                if FORBIDDEN_PROVIDER_OPTION_KEYS.contains(&k.as_str()) {
                    return Err(StudioError::Validation(format!(
                        "`provider_options.{k}` cannot override host endpoint or network policy"
                    )));
                }
                if matches!(k.as_str(), "customHeaders" | "custom_headers") {
                    let hdrs = v.as_object().ok_or_else(|| {
                        StudioError::Validation(format!("`provider_options.{k}` must be an object"))
                    })?;
                    for hname in hdrs.keys() {
                        if is_sensitive_custom_header(hname) {
                            return Err(StudioError::Validation(format!(
                                "security-sensitive header `{hname}` is forbidden in `provider_options.{k}`"
                            )));
                        }
                    }
                }
                check_provider_options_tree(v)?;
            }
            Ok(())
        }
        Value::Array(items) => {
            for item in items {
                check_provider_options_tree(item)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Validates tool-call `provider_options` to reject origin, private-net, keyless, or sensitive header overrides.
pub(super) fn validate_provider_options(args: &Value) -> Result<(), StudioError> {
    let Some(opts) = args.get("provider_options").filter(|v| !v.is_null()) else {
        return Ok(());
    };
    if !opts.is_object() {
        return Err(StudioError::Validation(
            "expected object for `provider_options`".into(),
        ));
    }
    check_provider_options_tree(opts)
}

#[derive(Clone)]
pub(super) struct MediaTargets {
    pub prompt_or_text: String,
    pub target_rel: String,
    pub voice_path: Option<String>,
    pub sentence_id: Option<String>,
    pub voice_snapshot: Option<VoiceSentenceSnapshot>,
    pub timbre_id: Option<String>,
    pub explicit_output_rel: bool,
    pub other_sentence_audio_files: HashSet<String>,
}

pub(super) fn validate_and_extract_targets(
    ctx: &StudioSessionCtx,
    operation: Operation,
    args: &Value,
) -> Result<MediaTargets, StudioError> {
    if operation == Operation::Speech {
        return validate_voice_targets(ctx, args);
    }

    let prompt = arg_str(args, "prompt").map_err(StudioError::Validation)?;
    let out_rel = arg_str(args, "output_rel_path").map_err(StudioError::Validation)?;
    let resolved = resolve_safe_workspace_path(&ctx.root_path, &out_rel)
        .map_err(|err| StudioError::Validation(err.to_string()))?;
    Ok(MediaTargets {
        prompt_or_text: prompt,
        target_rel: resolved.rel_path,
        voice_path: None,
        sentence_id: None,
        voice_snapshot: None,
        timbre_id: None,
        explicit_output_rel: true,
        other_sentence_audio_files: HashSet::new(),
    })
}

pub(super) struct DriverRequestBuild<'a> {
    pub ctx: &'a StudioSessionCtx,
    pub operation: Operation,
    pub canonical_driver_id: &'a str,
    pub driver_descriptor: &'a DriverDescriptor,
    pub model: Option<&'a str>,
    pub args: &'a Value,
    pub timbre_id: Option<&'a str>,
    pub prompt_or_text: &'a str,
    pub voice_resolver: Option<&'a Arc<dyn VoiceAssetResolver>>,
}

pub(super) async fn build_driver_request(
    build: DriverRequestBuild<'_>,
) -> Result<MediaDriverRequest, StudioError> {
    let DriverRequestBuild {
        ctx,
        operation,
        canonical_driver_id,
        driver_descriptor,
        model,
        args,
        timbre_id,
        prompt_or_text,
        voice_resolver,
    } = build;
    validate_provider_options(args)?;
    let mut driver_args = Map::new();
    if let Some(opts) = args.get("provider_options").filter(|v| v.is_object()) {
        driver_args.insert(
            "providerOptions".to_string(),
            json!({ canonical_driver_id: opts.clone() }),
        );
    }

    match operation {
        Operation::Image | Operation::Video => {
            driver_args.insert("prompt".to_string(), json!(prompt_or_text));
            for (src_key, dst_key) in [
                ("negative_prompt", "negative_prompt"),
                ("aspect_ratio", "aspect_ratio"),
                ("size", "size"),
                ("seed", "seed"),
                ("duration_sec", "duration_seconds"),
                ("duration_seconds", "duration_seconds"),
                ("fps", "fps"),
                ("resolution", "resolution"),
            ] {
                if let Some(val) = args.get(src_key).filter(|v| !v.is_null()) {
                    driver_args.insert(dst_key.to_string(), val.clone());
                }
            }
            if operation == Operation::Video
                && let Some(src_img) = arg_str_opt(args, "source_image_rel_path")
            {
                let img_target = resolve_safe_workspace_path(&ctx.root_path, &src_img)
                    .map_err(|err| StudioError::Validation(err.to_string()))?;
                let file = open_workspace_file(&img_target.real_root, &img_target.rel_path)
                    .map_err(|err| {
                        StudioError::Validation(format!(
                            "open source_image_rel_path `{}`: {err}",
                            img_target.rel_path
                        ))
                    })?;
                let meta = file.metadata().map_err(|err| {
                    StudioError::Validation(format!(
                        "stat source_image_rel_path `{}`: {err}",
                        img_target.rel_path
                    ))
                })?;
                if !meta.is_file() || is_reparse_or_symlink(&meta) {
                    return Err(StudioError::Validation(format!(
                        "source_image_rel_path `{}` is not a regular file",
                        img_target.rel_path
                    )));
                }
                if meta.len() > MAX_I2V_FRAME_BYTES {
                    return Err(StudioError::Validation(format!(
                        "source_image_rel_path `{}` exceeds {} byte limit",
                        img_target.rel_path, MAX_I2V_FRAME_BYTES
                    )));
                }
                let mut bytes = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
                file.take(MAX_I2V_FRAME_BYTES + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|err| {
                        StudioError::Validation(format!(
                            "read source_image_rel_path `{}`: {err}",
                            img_target.rel_path
                        ))
                    })?;
                if bytes.len() as u64 > MAX_I2V_FRAME_BYTES {
                    return Err(StudioError::Validation(format!(
                        "source_image_rel_path `{}` exceeds {} byte limit",
                        img_target.rel_path, MAX_I2V_FRAME_BYTES
                    )));
                }
                if bytes.is_empty() {
                    return Err(StudioError::Validation(format!(
                        "source_image_rel_path `{}` is empty",
                        img_target.rel_path
                    )));
                }
                let mime = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
                    "image/png"
                } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
                    "image/jpeg"
                } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
                    "image/webp"
                } else {
                    "image/png"
                };
                let data_uri = format!("data:{mime};base64,{}", base64_util::encode(&bytes));
                driver_args.insert("first_frame_asset_id".to_string(), json!(data_uri));
            }
        }
        Operation::Speech => {
            build_speech_driver_args(
                &mut driver_args,
                driver_descriptor,
                args,
                timbre_id,
                prompt_or_text,
                voice_resolver,
            )
            .await?;
        }
        Operation::TranscribeAudio => {
            return Err(StudioError::Validation(
                "transcribe_audio is not exposed via media_gen".into(),
            ));
        }
    }

    Ok(MediaDriverRequest {
        operation,
        model: model.map(str::to_string),
        args: Value::Object(driver_args),
    })
}
