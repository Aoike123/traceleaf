use super::*;
use crate::{
    base64_util,
    http::{Auth, Phase},
    profiles::model_profile,
};
use reqwest::{Method, Url};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) fn required<'a>(args: &'a Value, key: &str) -> Result<&'a str, DriverError> {
    args[key]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| DriverError::permanent(format!("missing {key}")))
}

pub(super) fn copy(out: &mut Value, src: &Value, fields: &[&str]) {
    for &key in fields {
        if let Some(v) = src.get(key).filter(|v| !v.is_null()) {
            out[key] = v.clone();
        }
    }
}

pub(super) fn merge(out: &mut Value, src: &Value) {
    if let (Some(dest), Some(src)) = (out.as_object_mut(), src.as_object()) {
        dest.extend(src.clone());
    }
}

pub(super) struct Input<'a> {
    pub model: &'a str,
    pub args: Value,
    pub options: Value,
    pub warnings: Vec<Value>,
}

impl<'a> Input<'a> {
    pub fn new(
        request: &'a MediaDriverRequest,
        descriptor: &'a DriverDescriptor,
    ) -> Result<Self, DriverError> {
        let options = request.options(&descriptor.id)?;
        let model = request.model(descriptor)?;
        let profile = model_profile(&descriptor.id, model);
        if profile.is_some_and(|p| p.operation != request.operation) {
            return Err(DriverError::permanent(
                "model does not support this operation",
            ));
        }
        let mut args = request.args.clone();
        let supported = descriptor
            .supports
            .get(request.operation.tool())
            .ok_or_else(|| DriverError::permanent("driver does not support this operation"))?;
        let strict = args["strictParameters"].as_bool() == Some(true);
        let mut warnings = Vec::new();
        for key in [
            "negative_prompt",
            "aspect_ratio",
            "size",
            "n",
            "seed",
            "duration_seconds",
            "resolution",
            "fps",
            "generate_audio",
            "speed",
            "format",
            "first_frame_asset_id",
            "last_frame_asset_id",
            "reference_asset_ids",
        ] {
            let Some(raw) = args.get(key).cloned() else {
                continue;
            };
            if raw.is_null()
                || raw.as_str() == Some("")
                || raw.as_array().is_some_and(Vec::is_empty)
            {
                args.as_object_mut().unwrap().remove(key);
                continue;
            }
            let rule = profile.and_then(|p| p.rule(key));
            let supported =
                supported.iter().any(|s| s == key) && (profile.is_none() || rule.is_some());
            let mut applied = Some(raw.clone());
            if !supported {
                applied = None;
            } else {
                match key {
                    "n" | "seed" | "speed" | "duration_seconds" => {
                        applied = raw.as_f64().map(|n| {
                            let n = if matches!(key, "n" | "seed") {
                                n.round()
                            } else {
                                n
                            };
                            let auto =
                                descriptor.id == "ark" && key == "duration_seconds" && n == -1.0;
                            let bounded = if auto {
                                n
                            } else {
                                n.clamp(
                                    rule.and_then(|r| r.min).unwrap_or(f64::NEG_INFINITY),
                                    rule.and_then(|r| r.max).unwrap_or(f64::INFINITY),
                                )
                            };
                            if raw.as_f64() == Some(bounded) {
                                raw.clone()
                            } else if bounded.fract() == 0.0 {
                                json!(bounded as i64)
                            } else {
                                json!(bounded)
                            }
                        });
                    }
                    "generate_audio" if !raw.is_boolean() => applied = None,
                    "reference_asset_ids" => {
                        applied = raw.as_array().map(|a| {
                            Value::Array(
                                a.iter()
                                    .take(rule.and_then(|r| r.max_items).unwrap_or(usize::MAX))
                                    .cloned()
                                    .collect(),
                            )
                        });
                    }
                    _ => {}
                }
            }
            if applied.as_ref() != Some(&raw) {
                if strict {
                    return Err(DriverError::permanent(format!(
                        "unsupported value for {key}"
                    )));
                }
                warnings.push(json!({"code":if applied.is_none() {"unsupported"} else {"clamped"}, "field":key}));
            }
            if let Some(v) = applied {
                args[key] = v;
            } else {
                args.as_object_mut().unwrap().remove(key);
            }
        }
        Ok(Self {
            model,
            args,
            options,
            warnings,
        })
    }

    pub fn finish(self, mut result: MediaDriverResult) -> MediaDriverResult {
        result.warnings.extend(self.warnings);
        result
    }
}

pub(super) fn id_at(v: &Value, pointer: &str) -> Option<String> {
    let id = match v.pointer(pointer)? {
        Value::String(s) => s.trim().to_owned(),
        Value::Number(n) if n.is_u64() => n.to_string(),
        _ => return None,
    };
    (!id.is_empty()
        && id != "."
        && id != ".."
        && id.len() <= 2048
        && !id.chars().any(char::is_control))
    .then_some(id)
}

pub(super) fn job_id(v: &Value, pointer: &str) -> Result<String, DriverError> {
    id_at(v, pointer)
        .ok_or_else(|| DriverError::ambiguous("success response lacks a valid job ID", None))
}

pub(super) fn state(status: &Value, id: Option<&str>) -> Result<JobState, DriverError> {
    match status
        .as_str()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "queued" | "pending" | "preparing" | "queueing" | "starting" | "in_queue" => {
            Ok(JobState::Queued)
        }
        "running" | "processing" | "in_progress" => Ok(JobState::Running),
        "succeeded" | "success" | "completed" => Ok(JobState::Succeeded),
        "failed" | "fail" | "expired" | "aborted" => Ok(JobState::Failed),
        "cancelled" | "canceled" => Ok(JobState::Canceled),
        "canceling" | "cancelling" | "cancel_requested" => Ok(JobState::Canceling),
        _ => Err(DriverError::ambiguous(
            "unrecognized or missing job status",
            id,
        )),
    }
}

pub(super) fn status_result(
    http: &HttpClient,
    status: &Value,
    error: &Value,
    id: &str,
    handle: &str,
) -> Result<MediaDriverResult, DriverError> {
    let mut result = MediaDriverResult::state(state(status, Some(id))?).with_job(id, handle);
    if matches!(result.state, JobState::Failed | JobState::Canceled) {
        let message = error["message"]
            .as_str()
            .or_else(|| error.as_str())
            .unwrap_or("upstream job did not complete");
        result.error = Some(http.redact(message).chars().take(300).collect());
    }
    Ok(result)
}

pub(super) fn queued(id: &str, handle: &str) -> MediaDriverResult {
    MediaDriverResult::state(JobState::Queued).with_job(id, handle)
}

pub(super) fn completed(
    assets: Vec<GeneratedAsset>,
    id: Option<&str>,
) -> Result<MediaDriverResult, DriverError> {
    if assets.is_empty() {
        return Err(DriverError::ambiguous(
            "success response contains no generated assets",
            id,
        ));
    }
    let mut r = MediaDriverResult::state(JobState::Succeeded);
    r.assets = assets;
    if let Some(id) = id {
        r = r.with_job(id, id);
    }
    Ok(r)
}

pub(super) fn audio_mime(format: &str) -> &'static str {
    match format {
        "wav" | "pcmu_wav" => "audio/wav",
        "pcm" => "audio/pcm",
        "flac" => "audio/flac",
        "opus" => "audio/opus",
        "ogg_opus" | "ogg" => "audio/ogg",
        "aac" => "audio/aac",
        "pcmu_raw" => "audio/basic",
        _ => "audio/mpeg",
    }
}

pub(super) fn bytes_asset(
    kind: AssetKind,
    mime: &str,
    bytes: Vec<u8>,
    id: Option<&str>,
) -> Result<GeneratedAsset, DriverError> {
    if bytes.is_empty() {
        return Err(DriverError::ambiguous("empty generated content", id));
    }
    let mime = if kind == AssetKind::Image && bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if kind == AssetKind::Image && bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        "image/jpeg"
    } else if kind == AssetKind::Image
        && bytes.starts_with(b"RIFF")
        && bytes.get(8..12) == Some(b"WEBP")
    {
        "image/webp"
    } else {
        mime
    };
    Ok(GeneratedAsset {
        kind,
        mime: Some(mime.into()),
        ext: mime_ext(mime).map(str::to_owned),
        media: None,
        data: Some(bytes),
        url: None,
        remote_id: None,
    })
}

fn mime_ext(mime: &str) -> Option<&'static str> {
    Some(match mime {
        "image/png" => ".png",
        "image/jpeg" | "image/jpg" => ".jpg",
        "image/webp" => ".webp",
        "image/gif" => ".gif",
        "video/mp4" => ".mp4",
        "video/quicktime" => ".mov",
        "video/webm" => ".webm",
        "audio/wav" | "audio/x-wav" => ".wav",
        "audio/mpeg" | "audio/mp3" => ".mp3",
        "audio/pcm" | "audio/basic" => ".pcm",
        "audio/ogg" => ".ogg",
        "audio/opus" => ".opus",
        "audio/aac" => ".aac",
        "audio/flac" => ".flac",
        "audio/mp4" => ".m4a",
        _ => return None,
    })
}

pub(super) fn b64_asset(
    kind: AssetKind,
    mime: &str,
    raw: &str,
    id: Option<&str>,
) -> Result<GeneratedAsset, DriverError> {
    let (mime, raw) = if let Some(data) = raw.strip_prefix("data:") {
        data.split_once(";base64,")
            .ok_or_else(|| DriverError::ambiguous("invalid artifact data URI", id))?
    } else {
        (mime, raw)
    };
    let bytes = base64_util::decode(raw)
        .map_err(|_| DriverError::ambiguous("invalid artifact base64", id))?;
    bytes_asset(kind, mime, bytes, id)
}

pub(super) fn is_web_url(raw: &str) -> bool {
    Url::parse(raw).is_ok_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
    })
}

pub(super) fn url_asset(
    kind: AssetKind,
    mime: &str,
    raw: &str,
    id: Option<&str>,
) -> Result<GeneratedAsset, DriverError> {
    if raw.starts_with("data:") {
        return b64_asset(kind, mime, raw, id);
    }
    if !is_web_url(raw) {
        return Err(DriverError::ambiguous("invalid generated asset URL", id));
    }
    let ext = Url::parse(raw)
        .ok()
        .and_then(|url| {
            let filename = url.path_segments()?.next_back()?;
            let (_, ext) = filename.rsplit_once('.')?;
            (!ext.is_empty() && ext.len() <= 10 && ext.bytes().all(|b| b.is_ascii_alphanumeric()))
                .then(|| format!(".{}", ext.to_ascii_lowercase()))
        })
        .or_else(|| mime_ext(mime).map(str::to_owned));
    Ok(GeneratedAsset {
        kind,
        mime: Some(mime.into()),
        ext,
        media: None,
        url: Some(raw.into()),
        data: None,
        remote_id: None,
    })
}

pub(super) fn image_response(v: &Value, mime: &str) -> Result<MediaDriverResult, DriverError> {
    let id = id_at(v, "/id");
    let mut assets = Vec::new();
    for entry in v["data"].as_array().into_iter().flatten() {
        let mime = match entry["output_format"].as_str() {
            Some("png") => "image/png",
            Some("jpeg") => "image/jpeg",
            _ => mime,
        };
        if let Some(url) = entry["url"].as_str() {
            assets.push(url_asset(AssetKind::Image, mime, url, id.as_deref())?);
        } else if let Some(data) = entry["b64_json"].as_str() {
            assets.push(b64_asset(AssetKind::Image, mime, data, id.as_deref())?);
        } else if entry.get("error").is_none() {
            return Err(DriverError::ambiguous(
                "malformed image output",
                id.as_deref(),
            ));
        }
    }
    completed(assets, id.as_deref())
}

pub(super) fn input_url(v: &Value) -> Result<String, DriverError> {
    if let Some(s) = v
        .as_str()
        .or_else(|| v["remote"].as_str())
        .or_else(|| v["url"].as_str())
        .or_else(|| v["data_uri"].as_str())
        && (is_web_url(s)
            || s.starts_with("data:") && s.contains(";base64,")
            || s.starts_with("asset://"))
    {
        return Ok(s.into());
    }
    let (mime, bytes) = input_bytes(v)?;
    Ok(format!(
        "data:{mime};base64,{}",
        base64_util::encode(&bytes)
    ))
}

pub(super) fn input_bytes(v: &Value) -> Result<(String, Vec<u8>), DriverError> {
    let error =
        || DriverError::permanent("expected nonempty inline asset bytes or base64 data URI");
    let mime = v["mime"].as_str().unwrap_or("application/octet-stream");
    if let Some(arr) = v["data"].as_array() {
        let bytes = arr
            .iter()
            .map(|x| {
                x.as_u64()
                    .and_then(|n| u8::try_from(n).ok())
                    .ok_or_else(error)
            })
            .collect::<Result<Vec<_>, _>>()?;
        if bytes.is_empty() {
            return Err(error());
        }
        return Ok((mime.into(), bytes));
    }
    let raw = v
        .as_str()
        .or_else(|| v["data_uri"].as_str())
        .or_else(|| v["base64"].as_str())
        .or_else(|| v["data"].as_str())
        .ok_or_else(error)?;
    let (mime, b64) = if let Some(data) = raw.strip_prefix("data:") {
        data.split_once(";base64,").ok_or_else(error)?
    } else {
        (mime, raw)
    };
    let bytes = base64_util::decode(b64).map_err(|_| error())?;
    if bytes.is_empty() {
        return Err(error());
    }
    Ok((mime.into(), bytes))
}

pub(super) fn refs(args: &Value) -> &[Value] {
    args["reference_asset_ids"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

/// Map canonical inputs to the schema used by fal queue endpoints and Cog predictions.
pub(super) fn model_input(
    http: &HttpClient,
    input: &Input<'_>,
    operation: Operation,
    fal: bool,
) -> Result<Value, DriverError> {
    let mut body = input.options.clone();
    let a = &input.args;
    let properties = http
        .provider
        .input_schema
        .as_ref()
        .and_then(|v| v.get("properties"));
    let has = |key: &str| properties.is_some_and(|v| v.get(key).is_some());
    if operation == Operation::Speech {
        super::openai_compat::validate_voice_options(&body, true)?;
        body[if has("gen_text") || fal && input.model == "fal-ai/f5-tts" {
            "gen_text"
        } else {
            "text"
        }] = required(a, "text")?.into();
        copy(&mut body, a, &["speed"]);
        if let Some(sample) = a.get("voice") {
            let (mime, bytes, transcript) = super::openai_compat::managed_voice(sample)?;
            let field = [
                "ref_audio_url",
                "reference_audio",
                "prompt_audio",
                "speaker_wav",
                "audio_prompt_path",
                "reference_audio_url",
                "audio_url",
                "voice_sample",
            ]
            .into_iter()
            .find(|k| has(k))
            .or(match input.model {
                "fal-ai/f5-tts" => Some("ref_audio_url"),
                "resemble-ai/chatterbox" => Some("audio_prompt_path"),
                _ => None,
            })
            .ok_or_else(|| DriverError::permanent("model has no reference audio field"))?;
            body.as_object_mut().unwrap().remove("voice");
            body[field] = format!("data:{mime};base64,{}", base64_util::encode(&bytes)).into();
            for field in ["ref_text", "reference_text", "prompt_text"] {
                if (has(field) || field == "ref_text" && input.model == "fal-ai/f5-tts")
                    && body.get(field).is_none()
                {
                    body[field] = transcript.into();
                }
            }
        }
        return Ok(body);
    }
    body["prompt"] = required(a, "prompt")?.into();
    copy(&mut body, a, &["negative_prompt", "aspect_ratio", "seed"]);
    if let Some(d) = a.get("duration_seconds") {
        body["duration"] = if fal { d.to_string().into() } else { d.clone() };
    }
    if fal {
        copy(&mut body, a, &["resolution"]);
        if let Some(v) = a.get("n") {
            body["num_images"] = v.clone();
        }
        if let Some(v) = a.get("size") {
            body["image_size"] = v.clone();
        }
        if let Some(v) = a.get("last_frame_asset_id") {
            body[if has("last_frame_image_url") && !has("tail_image_url") {
                "last_frame_image_url"
            } else {
                "tail_image_url"
            }] = input_url(v)?.into();
        }
    }
    let first_key = if fal {
        if has("first_frame_image_url") && !has("image_url") {
            "first_frame_image_url"
        } else {
            "image_url"
        }
    } else if has("first_frame_image") {
        "first_frame_image"
    } else {
        "image"
    };
    let multi = if fal { "image_urls" } else { "image_input" };
    if let Some(v) = a.get("first_frame_asset_id") {
        body[first_key] = input_url(v)?.into();
    }
    if !refs(a).is_empty() {
        if has(multi) {
            body[multi] = json!(
                refs(a)
                    .iter()
                    .map(input_url)
                    .collect::<Result<Vec<_>, _>>()?
            );
        } else if body.get(first_key).is_none() {
            body[first_key] = input_url(&refs(a)[0])?.into();
        } else if a["strictParameters"] == true {
            return Err(DriverError::permanent(
                "single image input already occupied",
            ));
        }
    }
    Ok(body)
}

pub(super) fn image_content(args: &Value) -> Result<Vec<Value>, DriverError> {
    let mut content = vec![json!({"type":"text","text":required(args,"prompt")?})];
    let first = args.get("first_frame_asset_id");
    let last = args.get("last_frame_asset_id");
    if (first.is_some() || last.is_some()) && !refs(args).is_empty()
        || last.is_some() && first.is_none()
    {
        return Err(DriverError::permanent(
            "incompatible first frame, last frame and reference images",
        ));
    }
    for (v, role) in first
        .into_iter()
        .map(|v| (v, "first_frame"))
        .chain(last.into_iter().map(|v| (v, "last_frame")))
        .chain(refs(args).iter().map(|v| (v, "reference_image")))
    {
        content.push(json!({"type":"image_url","image_url":{"url":input_url(v)?},"role":role}));
    }
    Ok(content)
}

// The locked reqwest build omits its multipart feature. Names, filenames and MIME
// are checked before constructing the MIME headers. Delimiters cannot collide with data.
#[derive(Default)]
pub(super) struct Multipart {
    parts: Vec<(String, Vec<u8>)>,
}
impl Multipart {
    pub fn text(&mut self, name: &str, value: &str) -> Result<(), DriverError> {
        self.part(name, None, value.as_bytes().to_vec())
    }
    pub fn file(
        &mut self,
        name: &str,
        filename: &str,
        mime: &str,
        bytes: Vec<u8>,
    ) -> Result<(), DriverError> {
        self.part(name, Some((filename, mime)), bytes)
    }
    fn part(
        &mut self,
        name: &str,
        file: Option<(&str, &str)>,
        bytes: Vec<u8>,
    ) -> Result<(), DriverError> {
        let safe = |s: &str| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.[]".contains(&b))
        };
        if !safe(name) {
            return Err(DriverError::permanent("invalid multipart field"));
        }
        let mut header = format!("Content-Disposition: form-data; name=\"{name}\"");
        if let Some((filename, mime)) = file {
            if !safe(filename)
                || !mime
                    .split_once('/')
                    .is_some_and(|(a, b)| safe(a) && b.split('+').all(safe))
            {
                return Err(DriverError::permanent("invalid multipart file metadata"));
            }
            header.push_str(&format!(
                "; filename=\"{filename}\"\r\nContent-Type: {mime}"
            ));
        }
        self.parts.push((header, bytes));
        Ok(())
    }
    pub async fn post(self, http: &HttpClient, path: &str) -> Result<Value, DriverError> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let boundary = loop {
            let s = format!(
                "meridian-form-{:016x}",
                NEXT.fetch_add(1, Ordering::Relaxed)
            );
            if self
                .parts
                .iter()
                .all(|(_, data)| !data.windows(s.len()).any(|w| w == s.as_bytes()))
            {
                break s;
            }
        };
        let mut body = Vec::new();
        for (header, data) in self.parts {
            body.extend_from_slice(format!("--{boundary}\r\n{header}\r\n\r\n").as_bytes());
            body.extend_from_slice(&data);
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        let request = http
            .request(Method::POST, http.endpoint(path), Auth::Bearer)?
            .header(
                "content-type",
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(body);
        http.json(request, Phase::Submit).await
    }
}
