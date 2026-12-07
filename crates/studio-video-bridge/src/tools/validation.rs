//! Argument extraction and per-tool constraint validation.

use serde_json::Value;

use super::catalog::{ENCODINGS, ToolKind, descriptor};

/// Reads a required non-empty string argument.
pub fn arg_str(args: &Value, key: &str) -> Result<String, String> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .ok_or_else(|| format!("expected non-empty string for `{key}`"))
}

/// Reads an optional string argument.
pub fn arg_str_opt(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
}

/// Reads a required object argument.
pub fn arg_object(args: &Value, key: &str) -> Result<Value, String> {
    match args.get(key) {
        Some(value) if value.is_object() => Ok(value.clone()),
        _ => Err(format!("expected object for `{key}`")),
    }
}

/// Validates the tool's required arguments and tool-specific constraints.
pub fn validate_call(tool: &str, args: &Value) -> Result<(), String> {
    validated_kind(tool, args).map(|_| ())
}

pub(crate) fn validated_kind(name: &str, args: &Value) -> Result<ToolKind, String> {
    let tool = descriptor(name).ok_or_else(|| format!("unknown video tool: {name}"))?;
    if !args.is_object() {
        return Err("expected a tool arguments object".into());
    }
    for key in tool.required {
        arg_str(args, key)?;
    }
    (tool.validate)(args)?;
    Ok(tool.kind)
}

pub(super) fn validate_composition_write(args: &Value) -> Result<(), String> {
    if args.get("text").is_some() == args.get("composition").is_some() {
        return Err("provide exactly one of `text` and `composition`".into());
    }
    Ok(())
}

pub(super) fn validate_list_dir(args: &Value) -> Result<(), String> {
    if let Some(path) = args.get("path")
        && !path.is_null()
        && !path.is_string()
    {
        return Err("expected string for `path`".into());
    }
    Ok(())
}

pub(super) fn validate_file_ops(args: &Value) -> Result<(), String> {
    match args
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or_default()
    {
        "mkdir" | "delete" => {
            arg_str(args, "path")?;
        }
        "move" | "rename" => {
            arg_str(args, "path")?;
            arg_str(args, "target_path")?;
        }
        "restore" => {
            if arg_str_opt(args, "trash_id").is_none() && arg_str_opt(args, "path").is_none() {
                return Err("expected `trash_id` or `path` for restore".into());
            }
        }
        action => return Err(format!("unsupported vw_file_ops action: {action}")),
    }
    Ok(())
}

/// The renderer selects its muxer from the extension of its staging file.
pub(crate) fn export_format(args: &Value) -> Result<&'static str, String> {
    let codec = args
        .get("codec")
        .map(|v| v.as_str().ok_or("expected string for `codec`"))
        .transpose()?;
    let extension = args
        .get("output_rel_path")
        .and_then(Value::as_str)
        .and_then(|raw| std::path::Path::new(raw).extension())
        .and_then(|ext| ext.to_str())
        .unwrap_or_default();
    let encoding = if let Some(format) = args.get("format") {
        ENCODINGS
            .iter()
            .find(|(name, _)| Some(*name) == format.as_str())
            .ok_or_else(|| format!("unsupported render format: {format}"))?
    } else {
        ENCODINGS
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(extension))
            .or_else(|| {
                ENCODINGS
                    .iter()
                    .find(|(_, codecs)| codec.is_some_and(|c| codecs.contains(&c)))
            })
            .unwrap_or(&ENCODINGS[0])
    };
    if let Some(codec) = codec
        && !encoding.1.contains(&codec)
    {
        return Err(format!("unsupported codec `{codec}` for {}", encoding.0));
    }
    Ok(encoding.0)
}

pub(crate) fn render_dimension(value: &Value) -> Option<u64> {
    let n = value.as_f64()?;
    ((16.0..=9_007_199_254_740_991.0).contains(&n) && n.fract() == 0.0).then_some(n as u64)
}

pub(super) fn validate_render(args: &Value) -> Result<(), String> {
    for key in ["width", "height"] {
        if args.get(key).is_some_and(|v| render_dimension(v).is_none()) {
            return Err(format!("expected integer >= 16 for `{key}`"));
        }
    }
    if let Some(fps) = args.get("fps")
        && !fps.as_f64().is_some_and(|n| n > 0.0 && n.is_finite())
    {
        return Err("expected positive number for `fps`".into());
    }
    export_format(args)?;
    Ok(())
}

pub(super) fn validate_media_gen(args: &Value) -> Result<(), String> {
    for key in ["duration_sec", "duration_seconds", "fps", "speed"] {
        if let Some(v) = args.get(key)
            && !v.as_f64().is_some_and(|n| n > 0.0 && n.is_finite())
        {
            return Err(format!("expected positive number for `{key}`"));
        }
    }
    if let Some(seed) = args.get("seed")
        && !seed.as_f64().is_some_and(f64::is_finite)
    {
        return Err("expected finite number for `seed`".into());
    }
    if let Some(opts) = args.get("provider_options") {
        let obj = opts
            .as_object()
            .ok_or_else(|| "expected object for `provider_options`".to_string())?;
        for forbidden in [
            "references",
            "reference_asset_ids",
            "voice_id",
            "speaker_id",
            "voice_artifact_id",
            "audio_asset_id",
            "reference_asset_id",
            "ref_audio_url",
            "reference_audio",
            "prompt_audio",
            "speaker_wav",
            "audio_prompt_path",
            "reference_audio_url",
            "audio_url",
            "voice",
            "speaker",
            "voice_sample",
            "audio_prompt",
            "audio_base64",
            "sample",
            "sample_path",
        ] {
            if obj.contains_key(forbidden) {
                return Err(format!(
                    "`provider_options.{forbidden}` is forbidden; use `voice_timbre_id`"
                ));
            }
        }
    }
    Ok(())
}
