use super::*;
use crate::{
    base64_util,
    http::{Auth, Phase},
    profiles::{ark_image_size, model_profile},
};
use reqwest::Method;
use serde_json::{Value, json};

pub struct Ark;
const TASKS: &str = "contents/generations/tasks";

fn check_error(http: &HttpClient, reply: &Value) -> Result<(), DriverError> {
    if let Some(e) = reply.get("error").filter(|e| !e.is_null()) {
        if let Some(message) = e["message"].as_str().or(e.as_str()) {
            return Err(DriverError::permanent(
                http.redact(message).chars().take(300).collect::<String>(),
            ));
        }
        return Err(DriverError::ambiguous(
            "invalid Ark error envelope",
            id_at(reply, "/id").as_deref(),
        ));
    }
    Ok(())
}

async fn image(http: &HttpClient, input: &Input<'_>) -> Result<MediaDriverResult, DriverError> {
    let a = &input.args;
    let mut body = input.options.clone();
    if body["stream"] == true || body["stream"] == "true" {
        return Err(DriverError::permanent("streamed images are unsupported"));
    }
    body["model"] = input.model.into();
    body["prompt"] = required(a, "prompt")?.into();
    copy(&mut body, a, &["negative_prompt"]);
    if let Some(size) = a["size"].as_str() {
        body["size"] = ark_image_size(input.model, size)?.into();
    }
    let urls: Vec<_> = refs(a).iter().map(input_url).collect::<Result<_, _>>()?;
    if !urls.is_empty() {
        body["image"] = if urls.len() == 1 {
            json!(urls[0])
        } else {
            json!(urls)
        };
    }
    if body["sequential_image_generation"] == "auto" {
        if input.model.contains("-5-0-pro") || input.model.contains("-5-0-flash") {
            return Err(DriverError::permanent(
                "model does not support sequential images",
            ));
        }
        if !urls.is_empty() {
            let limit = 15usize.saturating_sub(urls.len());
            let max = body
                .pointer("/sequential_image_generation_options/max_images")
                .and_then(Value::as_u64)
                .unwrap_or(limit as u64);
            if max == 0 || max > limit as u64 {
                return Err(DriverError::permanent("image group too large"));
            }
            if !body["sequential_image_generation_options"].is_object() {
                body["sequential_image_generation_options"] = json!({});
            }
            body["sequential_image_generation_options"]["max_images"] = max.into();
        }
    }
    if body["output_format"] == "png" && input.model.contains("seedream-4-") {
        return Err(DriverError::permanent("Seedream 4 requires JPEG"));
    }
    let v = http
        .submit("images/generations", Auth::Bearer, &body)
        .await?;
    check_error(http, &v)?;
    image_response(
        &v,
        if body["output_format"] == "png" {
            "image/png"
        } else {
            "image/jpeg"
        },
    )
}

async fn video(http: &HttpClient, input: &Input<'_>) -> Result<MediaDriverResult, DriverError> {
    let a = &input.args;
    let mut body = input.options.clone();
    let model = input.model;
    body["model"] = model.into();
    body["content"] = Value::Array(image_content(a)?);
    let profile = model_profile("ark", model);
    let is25 = model.contains("seedance-2-5");
    if let Some(v) = a["duration_seconds"].as_f64() {
        if v == -1.0 && model.contains("seedance-1-0") {
            return Err(DriverError::permanent("auto duration unavailable"));
        }
        let duration = if v == -1.0 {
            -1
        } else {
            profile
                .and_then(|p| p.durations.as_ref())
                .map_or(v.round() as i64, |d| i64::from(d.nearest(v)))
        };
        body["duration"] = duration.into();
    }
    if let Some(ratio) = a["aspect_ratio"].as_str() {
        if !["16:9", "4:3", "1:1", "3:4", "9:16", "21:9", "adaptive"].contains(&ratio) {
            return Err(DriverError::permanent("invalid Ark video ratio"));
        }
        body["ratio"] = ratio.into();
    }
    if is25 && a.get("first_frame_asset_id").is_some() {
        if a["strictParameters"] == true && body.get("ratio").is_some_and(|r| r != "adaptive") {
            return Err(DriverError::permanent(
                "Seedance 2.5 frame ratio must be adaptive",
            ));
        }
        body["ratio"] = "adaptive".into();
    }
    copy(&mut body, a, &["resolution", "generate_audio", "seed"]);
    if let Some(r) = body["resolution"].as_str() {
        let r = r.to_ascii_lowercase();
        if profile.is_some_and(|p| !p.resolutions.contains(&r)) {
            return Err(DriverError::permanent("unsupported Ark resolution"));
        }
        body["resolution"] = r.into();
    }
    if body.get("frames").is_some() {
        let frames = body["frames"].as_u64().unwrap_or(0);
        if !model.contains("seedance-1-0")
            || !(29..=289).contains(&frames)
            || !(frames - 25).is_multiple_of(4)
        {
            return Err(DriverError::permanent("invalid frame count for model"));
        }
        if let Some(obj) = body.as_object_mut() {
            obj.remove("duration");
        }
    }
    if body["draft"] == true {
        if !is25 || body.get("resolution").is_some_and(|v| v != "480p") {
            return Err(DriverError::permanent(
                "draft requires Seedance 2.5 at 480p",
            ));
        }
        body["resolution"] = "480p".into();
    }
    if body["output_format"] == "mov" && !is25 {
        return Err(DriverError::permanent("MOV requires Seedance 2.5"));
    }
    let v = http.submit(TASKS, Auth::Bearer, &body).await?;
    check_error(http, &v)?;
    let id = job_id(&v, "/id")?;
    Ok(queued(&id, &id))
}

async fn speech(http: &HttpClient, input: &Input<'_>) -> Result<MediaDriverResult, DriverError> {
    let a = &input.args;
    let opts = &input.options;
    let speaker = a["voice"]
        .as_str()
        .or(opts["speaker"].as_str())
        .or(opts["voice"].as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| DriverError::permanent("Ark speech requires a speaker ID"))?;
    let mut audio = opts["audio_params"]
        .as_object()
        .cloned()
        .map(Value::Object)
        .unwrap_or_else(|| json!({}));
    for key in [
        "sample_rate",
        "bit_rate",
        "emotion",
        "emotion_scale",
        "loudness_rate",
        "enable_timestamp",
        "enable_subtitle",
    ] {
        if audio.get(key).is_none() {
            copy(&mut audio, opts, &[key]);
        }
    }
    let raw = a["format"]
        .as_str()
        .or(opts["format"].as_str())
        .or(audio["format"].as_str())
        .unwrap_or("mp3");
    let format = match raw {
        "mp3" | "ogg_opus" | "pcm" => raw.to_owned(),
        "wav" if a["strictParameters"] != true => "mp3".into(),
        _ => return Err(DriverError::permanent("invalid Ark speech format")),
    };
    audio["format"] = format.clone().into();
    if let Some(rate) = a["speed"]
        .as_f64()
        .map(|s| (s - 1.0) * 100.0)
        .or(opts["speech_rate"].as_f64())
    {
        audio["speech_rate"] = (rate.round().clamp(-50.0, 100.0) as i32).into();
    }
    let mut params = json!({"speaker":speaker,"audio_params":audio});
    copy(&mut params, opts, &["ssml", "mix_speaker"]);
    if let Some(model) = opts.get("req_model") {
        params["model"] = model.clone();
    }
    if let Some(additions) = opts.get("additions") {
        let encoded = if let Some(s) = additions.as_str() {
            serde_json::from_str::<Value>(s)
                .map_err(|_| DriverError::permanent("invalid speech additions JSON"))?;
            s.to_owned()
        } else {
            additions.to_string()
        };
        params["additions"] = encoded.into();
    }
    if let Some(text) = a["text"].as_str().filter(|s| !s.trim().is_empty()) {
        params["text"] = text.into();
    } else if params["ssml"].as_str().is_none_or(str::is_empty) {
        return Err(DriverError::permanent("speech needs text or SSML"));
    }
    let mut req=http.request(Method::POST,http.endpoint("tts/unidirectional"),Auth::ApiKey)?
        .header("x-api-resource-id",input.model).header("x-control-require-usage-tokens-return","*")
        .json(&json!({"user":{"uid":opts["uid"].as_str().unwrap_or("video-workbench")},"req_params":params}));
    if let Some(id) = a["request_id"].as_str().filter(|s| {
        s.len() == 36
            && s.bytes().enumerate().all(|(i, b)| {
                if [8, 13, 18, 23].contains(&i) {
                    b == b'-'
                } else {
                    b.is_ascii_hexdigit()
                }
            })
    }) {
        req = req.header("x-api-request-id", id);
    }
    let payload = http.send(req, Phase::Submit).await?;
    let mut bytes = Vec::new();
    let mut done = false;
    for frame in serde_json::Deserializer::from_slice(&payload.bytes).into_iter::<Value>() {
        let v = frame.map_err(|_| DriverError::ambiguous("malformed Ark speech frame", None))?;
        if done {
            return Err(DriverError::ambiguous(
                "unexpected frame after speech completion",
                None,
            ));
        }
        match v["code"].as_i64() {
            Some(0) => {
                if let Some(chunk) = v["data"].as_str() {
                    bytes.extend(
                        base64_util::decode(chunk).map_err(|_| {
                            DriverError::ambiguous("invalid Ark speech base64", None)
                        })?,
                    );
                }
            }
            Some(20_000_000) => done = true,
            Some(code) => return Err(DriverError::permanent(format!("Ark speech error {code}"))),
            None => {
                return Err(DriverError::ambiguous(
                    "missing Ark speech frame code",
                    None,
                ));
            }
        }
    }
    if !done {
        return Err(DriverError::ambiguous(
            "missing final Ark speech frame",
            None,
        ));
    }
    completed(
        vec![bytes_asset(
            AssetKind::Audio,
            audio_mime(&format),
            bytes,
            None,
        )?],
        None,
    )
}

#[async_trait]
impl MediaDriver for Ark {
    fn descriptor(&self) -> &'static DriverDescriptor {
        &metadata::ARK
    }
    fn default_base_url(&self, operation: Operation) -> &'static str {
        if operation == Operation::Speech {
            "https://openspeech.bytedance.com/api/v3"
        } else {
            "https://ark.cn-beijing.volces.com/api/v3"
        }
    }
    async fn submit(
        &self,
        http: &HttpClient,
        request: &MediaDriverRequest,
    ) -> Result<MediaDriverResult, DriverError> {
        let input = Input::new(request, self.descriptor())?;
        let result = match request.operation {
            Operation::Image => image(http, &input).await?,
            Operation::Video => video(http, &input).await?,
            Operation::Speech => speech(http, &input).await?,
            _ => return Err(DriverError::permanent("unsupported Ark operation")),
        };
        Ok(input.finish(result))
    }
    async fn poll(
        &self,
        http: &HttpClient,
        job: &RemoteJob,
    ) -> Result<MediaDriverResult, DriverError> {
        let v = http
            .poll(http.append(TASKS, &[&job.id])?, Auth::Bearer, &job.id)
            .await?;
        let r = status_result(http, &v["status"], &v["error"], &job.id, &job.handle)?;
        if r.state != JobState::Succeeded {
            return Ok(r);
        }
        let id = Some(job.id.as_str());
        let url = v
            .pointer("/content/video_url")
            .and_then(Value::as_str)
            .ok_or_else(|| DriverError::ambiguous("missing Ark video URL", id))?;
        let mut assets = vec![url_asset(
            AssetKind::Video,
            if v["output_format"] == "mov" {
                "video/quicktime"
            } else {
                "video/mp4"
            },
            url,
            id,
        )?];
        if let Some(last) = v.pointer("/content/last_frame_url").and_then(Value::as_str) {
            assets.push(url_asset(AssetKind::Image, "image/jpeg", last, id)?);
        }
        completed(assets, id)
    }
}
