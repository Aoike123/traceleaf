use std::collections::HashSet;
use std::sync::Arc;

use os_studio_sdk::{StudioError, StudioSessionCtx};
use serde_json::{Map, Value, json};
use studio_video::tools::resolve_safe_workspace_path;
use studio_video_drivers::{MediaDriverRequest, Operation, base64_util};

use crate::tools::{arg_str, arg_str_opt};

use super::voice::{VoiceAssetResolver, build_speech_driver_args, validate_voice_targets};

pub(super) struct MediaTargets {
    pub prompt_or_text: String,
    pub target_rel: String,
    pub voice_path: Option<String>,
    pub sentence_id: Option<String>,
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
        timbre_id: None,
        explicit_output_rel: true,
        other_sentence_audio_files: HashSet::new(),
    })
}

pub(super) struct DriverRequestBuild<'a> {
    pub ctx: &'a StudioSessionCtx,
    pub operation: Operation,
    pub canonical_driver_id: &'a str,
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
        model,
        args,
        timbre_id,
        prompt_or_text,
        voice_resolver,
    } = build;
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
                let bytes = std::fs::read(&img_target.abs_path).map_err(|err| {
                    StudioError::Validation(format!(
                        "read source_image_rel_path {}: {err}",
                        img_target.abs_path.display()
                    ))
                })?;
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
                canonical_driver_id,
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
