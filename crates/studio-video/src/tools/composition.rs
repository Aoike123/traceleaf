//! Strict `.composition.json` validation and atomic guarded writes (`vw_composition_write`).

use super::hash::sha256_hex;
use super::node_io::{node_type, publish_guarded_file};
use super::path_guard::resolve_safe_workspace_path;
use super::{Result, ToolError, string_arg};
use serde_json::{Value, json};
use std::path::Path;

const MAX_COMPOSITION_BYTES: usize = 4 * 1024 * 1024;

fn invalid(msg: impl Into<String>) -> ToolError {
    ToolError::Invalid(msg.into())
}

fn finite_positive(value: Option<&Value>, max: f64, field: &str) -> Result<f64> {
    let Some(n) = value.and_then(Value::as_f64) else {
        return Err(invalid(format!(
            "composition `{field}` must be a finite positive number"
        )));
    };
    if !n.is_finite() || n <= 0.0 || n > max {
        return Err(invalid(format!(
            "composition `{field}` must be between 0 (exclusive) and {max}"
        )));
    }
    Ok(n)
}

/// Validates a `.composition.json` document structure.
pub fn validate_composition(doc: &Value) -> Result<Value> {
    let Some(obj) = doc.as_object() else {
        return Err(invalid("composition document must be a JSON object"));
    };

    if obj.get("version").and_then(Value::as_f64) != Some(1.0) {
        return Err(invalid("composition `version` must be 1"));
    }

    if let Some(id) = obj.get("id")
        && !id
            .as_str()
            .is_some_and(|s| !s.trim().is_empty() && !s.contains('\0') && s.len() <= 200)
    {
        return Err(invalid("composition `id` must be a non-empty string"));
    }

    if let Some(name) = obj.get("name")
        && !name
            .as_str()
            .is_some_and(|s| !s.contains('\0') && s.len() <= 400)
    {
        return Err(invalid("composition `name` must be a string"));
    }

    finite_positive(obj.get("width"), 16_384.0, "width")?;
    finite_positive(obj.get("height"), 16_384.0, "height")?;
    finite_positive(obj.get("fps"), 240.0, "fps")?;
    finite_positive(obj.get("duration"), 86_400.0, "duration")?;

    let tracks = obj.get("tracks");
    let layers = obj.get("layers");
    if tracks.is_none() && layers.is_none() {
        return Err(invalid(
            "composition must define at least one of `tracks` or `layers`",
        ));
    }

    if let Some(tracks) = tracks {
        let Some(arr) = tracks.as_array() else {
            return Err(invalid("composition `tracks` must be an array"));
        };
        if arr.len() > 2_000 || !arr.iter().all(Value::is_object) {
            return Err(invalid("composition `tracks` entries must be objects"));
        }
    }

    if let Some(layers) = layers {
        let Some(arr) = layers.as_array() else {
            return Err(invalid("composition `layers` must be an array"));
        };
        if arr.len() > 10_000 || !arr.iter().all(Value::is_object) {
            return Err(invalid("composition `layers` entries must be objects"));
        }
    }

    if let Some(sources) = obj.get("sources") {
        let Some(map) = sources.as_object() else {
            return Err(invalid("composition `sources` must be an object"));
        };
        if map.len() > 10_000 || !map.values().all(Value::is_object) {
            return Err(invalid("composition `sources` values must be objects"));
        }
    }

    Ok(doc.clone())
}

pub fn composition_write(root: &Path, args: &Value) -> Result<Value> {
    let raw = string_arg(args, "path")?;
    let initial = resolve_safe_workspace_path(root, raw)?;
    let file_name = initial
        .rel_path
        .rsplit('/')
        .next()
        .unwrap_or(&initial.rel_path);
    if node_type(&initial.rel_path).0 != "composition"
        || file_name.len() <= ".composition.json".len()
    {
        return Err(invalid(
            "composition path must be a named file ending with .composition.json",
        ));
    }

    let has_text = args.get("text").is_some();
    let has_comp = args.get("composition").is_some();
    if has_text == has_comp {
        return Err(invalid("provide exactly one of text and composition"));
    }

    let doc = if has_text {
        let text = args["text"]
            .as_str()
            .ok_or_else(|| invalid("expected string for text"))?;
        if text.len() > MAX_COMPOSITION_BYTES {
            return Err(invalid("composition text exceeds 4 MiB limit"));
        }
        let stripped = text.trim_start_matches('\u{feff}');
        serde_json::from_str::<Value>(stripped)?
    } else {
        let comp = &args["composition"];
        if !comp.is_object() {
            return Err(invalid("expected object for composition"));
        }
        comp.clone()
    };

    let validated = validate_composition(&doc)?;
    let mut serialized = serde_json::to_string_pretty(&validated)?;
    serialized.push('\n');
    if serialized.len() > MAX_COMPOSITION_BYTES {
        return Err(invalid("composition document exceeds 4 MiB limit"));
    }

    publish_guarded_file(root, args, true, |_, _| {
        let payload = json!({
            "bytes": serialized.len(),
            "node_type": "composition",
            "revision": sha256_hex(&serialized),
            "document": validated,
        });
        Ok((serialized, payload))
    })
}
