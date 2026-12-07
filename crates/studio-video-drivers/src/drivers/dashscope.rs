use super::*;
use crate::{
    http::{Auth, Phase},
    profiles::{self, model_profile},
};
use reqwest::Method;
use serde_json::{Value, json};

pub struct DashScope;
const MULTIMODAL: &str = "api/v1/services/aigc/multimodal-generation/generation";

fn artifacts(output: &Value, id: Option<&str>) -> Result<Vec<GeneratedAsset>, DriverError> {
    let mut assets = Vec::new();
    if let Some(url) = output["video_url"].as_str() {
        assets.push(url_asset(AssetKind::Video, "video/mp4", url, id)?);
    }
    for message in output["choices"].as_array().into_iter().flatten() {
        for item in message
            .pointer("/message/content")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(url) = item["image"].as_str() {
                assets.push(url_asset(AssetKind::Image, "image/png", url, id)?);
            }
        }
    }
    for item in output["results"].as_array().into_iter().flatten() {
        if let Some(url) = item["url"].as_str() {
            assets.push(url_asset(AssetKind::Image, "image/png", url, id)?);
        }
    }
    Ok(assets)
}

fn task(
    http: &HttpClient,
    v: &Value,
    id: &str,
    submit: bool,
) -> Result<MediaDriverResult, DriverError> {
    let out = &v["output"];
    if submit && out.get("task_status").is_none() {
        return Ok(queued(id, id));
    }
    let r = status_result(
        http,
        &out["task_status"],
        out.get("message").unwrap_or(&out["code"]),
        id,
        id,
    )?;
    if r.state == JobState::Succeeded {
        completed(artifacts(out, Some(id))?, Some(id))
    } else {
        Ok(r)
    }
}

async fn async_task(
    http: &HttpClient,
    path: &str,
    body: Value,
) -> Result<MediaDriverResult, DriverError> {
    let req = http
        .request(Method::POST, http.endpoint(path), Auth::Bearer)?
        .header("x-dashscope-async", "enable")
        .json(&body);
    let v = http.json(req, Phase::Submit).await?;
    task(http, &v, &job_id(&v, "/output/task_id")?, true)
}

async fn image(http: &HttpClient, input: &Input<'_>) -> Result<MediaDriverResult, DriverError> {
    let a = &input.args;
    let model = input.model;
    let prompt = required(a, "prompt")?;
    let size = profiles::dash_image_size(model, a["size"].as_str(), a["aspect_ratio"].as_str())?;
    let mut parameters = json!({"n":a["n"].as_u64().unwrap_or(1)});
    copy(&mut parameters, a, &["seed"]);
    if let Some(size) = size {
        parameters["size"] = size.into();
    }
    if model.starts_with("qwen-image-2.0")
        || model.starts_with("wan2.7-image")
        || model.starts_with("wan2.6-t2i")
    {
        let mut content = vec![json!({"text":prompt})];
        for reference in refs(a) {
            content.push(json!({"image":input_url(reference)?}));
        }
        copy(&mut parameters, a, &["negative_prompt"]);
        merge(&mut parameters, &input.options);
        let v=http.submit(MULTIMODAL,Auth::Bearer,&json!({"model":model,"input":{"messages":[{"role":"user","content":content}]},"parameters":parameters})).await?;
        completed(artifacts(&v["output"], None)?, None)
    } else {
        let mut body = json!({"prompt":prompt});
        copy(&mut body, a, &["negative_prompt"]);
        merge(&mut parameters, &input.options);
        async_task(
            http,
            "api/v1/services/aigc/text2image/image-synthesis",
            json!({"model":model,"input":body,"parameters":parameters}),
        )
        .await
    }
}

async fn video(
    http: &HttpClient,
    data: &Input<'_>,
    raw: &Value,
) -> Result<MediaDriverResult, DriverError> {
    let model = data.model;
    let a = &data.args;
    let mut input = json!({"prompt":required(a,"prompt")?});
    let mut parameters = json!({});
    let first = raw
        .get("first_frame_asset_id")
        .filter(|v| !v.is_null())
        .map(input_url)
        .transpose()?;
    let last = raw
        .get("last_frame_asset_id")
        .filter(|v| !v.is_null())
        .map(input_url)
        .transpose()?;
    let references = refs(a);
    let mut media = Vec::new();
    let kf = model.contains("-kf2v");
    let i2v = model.contains("-i2v");
    let r2v = model.contains("-r2v");
    let wan27 = model.starts_with("wan2.7");
    if (kf || i2v) && first.is_none() || model.starts_with("wan2.6-r2v") && references.is_empty() {
        return Err(DriverError::permanent(
            "missing required frame or reference for DashScope model",
        ));
    }
    if model.contains("-t2v") && (first.is_some() || last.is_some() || !refs(raw).is_empty())
        || (kf || i2v) && !refs(raw).is_empty()
        || r2v && last.is_some()
        || model.starts_with("wan2.6-r2v") && first.is_some()
        || i2v && !wan27 && last.is_some()
    {
        return Err(DriverError::permanent(
            "frames or references incompatible with DashScope model",
        ));
    }
    if (r2v || i2v) && wan27 {
        if let Some(url) = &first {
            media.push(json!({"type":"first_frame","url":url}));
        }
        if let Some(url) = &last {
            media.push(json!({"type":"last_frame","url":url}));
        }
        for v in references {
            media.push(json!({"type":if v["kind"]=="video" {"reference_video"}else{"reference_image"},"url":input_url(v)?}));
        }
    } else {
        if let Some(url) = &first {
            input[if kf { "first_frame_url" } else { "img_url" }] = url.clone().into();
        }
        if let Some(url) = last {
            input["last_frame_url"] = url.into();
        }
        if !references.is_empty() {
            input["reference_urls"] = json!(
                references
                    .iter()
                    .map(input_url)
                    .collect::<Result<Vec<_>, _>>()?
            );
        }
    }
    let mut opts = data.options.clone();
    let opts = opts
        .as_object_mut()
        .ok_or_else(|| DriverError::permanent("provider options must be an object"))?;
    if let Some(extra) = opts.remove("input") {
        merge(&mut input, &extra);
    }
    if let Some(extra) = opts.remove("media").and_then(|v| v.as_array().cloned()) {
        media.extend(extra);
    }
    if !media.is_empty() {
        input["media"] = Value::Array(media);
    }
    copy(&mut parameters, a, &["seed"]);
    if let Some(seconds) = a["duration_seconds"].as_f64() {
        let mut d = model_profile("dashscope", model)
            .and_then(|p| p.durations.as_ref())
            .map_or(seconds.round().clamp(2.0, 15.0) as u32, |d| {
                d.nearest(seconds)
            });
        if model.starts_with("wan2.7-r2v") && references.iter().any(|r| r["kind"] == "video") {
            d = d.min(10);
        }
        if raw["strictParameters"] == true && f64::from(d) != seconds {
            return Err(DriverError::permanent("unsupported video duration"));
        }
        parameters["duration"] = d.into();
    }
    let ratio = a["aspect_ratio"].as_str();
    let resolution = a["resolution"].as_str();
    if !wan27 && !kf && !i2v && (ratio.is_some() || resolution.is_some()) {
        let (dims, tier) = profiles::dash_video_size(
            model,
            ratio.unwrap_or("16:9"),
            resolution.unwrap_or("720p"),
        )?;
        if raw["strictParameters"] == true
            && resolution.is_some_and(|r| !r.eq_ignore_ascii_case(tier))
        {
            return Err(DriverError::permanent(
                "unsupported resolution at aspect ratio",
            ));
        }
        parameters["size"] = dims.into();
    } else {
        if let Some(r) = resolution {
            let tiers = profiles::dash_video_tiers(model);
            let rank = |s: &str| match s.to_ascii_lowercase().as_str() {
                "480p" => 0i32,
                "1080p" => 2,
                _ => 1,
            };
            let tier = tiers
                .iter()
                .min_by_key(|s| (rank(s) - rank(r)).abs())
                .ok_or_else(|| DriverError::permanent("no video resolutions configured"))?;
            if raw["strictParameters"] == true && !tier.eq_ignore_ascii_case(r) {
                return Err(DriverError::permanent("unsupported video resolution"));
            }
            parameters["resolution"] = tier.to_ascii_uppercase().into();
        }
        if let Some(r) = ratio.filter(|_| wan27 && !i2v && !(r2v && first.is_some())) {
            if !["16:9", "9:16", "1:1", "4:3", "3:4"].contains(&r) {
                return Err(DriverError::permanent("unsupported video aspect ratio"));
            }
            parameters["ratio"] = r.into();
        }
    }
    if let Some(param_obj) = parameters.as_object_mut() {
        param_obj.extend(std::mem::take(opts));
    }
    let mut body = json!({"model":model,"input":input});
    if parameters.as_object().is_some_and(|m| !m.is_empty()) {
        body["parameters"] = parameters;
    }
    async_task(
        http,
        if kf {
            "api/v1/services/aigc/image2video/video-synthesis"
        } else {
            "api/v1/services/aigc/video-generation/video-synthesis"
        },
        body,
    )
    .await
}

async fn speech(http: &HttpClient, data: &Input<'_>) -> Result<MediaDriverResult, DriverError> {
    let a = &data.args;
    let qwen = data.model.starts_with("qwen3-tts") || data.model.starts_with("qwen-tts");
    let mut input = data.options.clone();
    input["text"] = required(a, "text")?.into();
    let sample = a["voice"].is_object();
    let voice = if sample {
        let voice = &a["voice"];
        let url = required(voice, "url")?;
        if voice["kind"] != "managed-voice" || !is_web_url(url) {
            return Err(DriverError::permanent(
                "voice enrollment requires a managed sample URL",
            ));
        }
        let prefix: String = required(voice, "id")?
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .take(8)
            .collect();
        let body = json!({"model":"voice-enrollment","input":{"action":"create_voice","target_model":data.model,"prefix":format!("vw_{prefix}"),"url":url}});
        job_id(
            &http
                .submit(
                    "api/v1/services/audio/tts/customization",
                    Auth::Bearer,
                    &body,
                )
                .await?,
            "/output/voice_id",
        )?
    } else {
        a["voice"]
            .as_str()
            .or(input["voice"].as_str())
            .or(qwen.then_some("Cherry"))
            .filter(|s| !s.is_empty())
            .ok_or_else(|| DriverError::permanent("CosyVoice requires a voice ID"))?
            .into()
    };
    input["voice"] = voice.into();
    if !qwen {
        if let Some(v) = a.get("speed") {
            input["rate"] = v.clone();
        }
        copy(&mut input, a, &["format", "seed"]);
    }
    let path = if qwen {
        MULTIMODAL
    } else {
        "api/v1/services/audio/tts/SpeechSynthesizer"
    };
    let v = http
        .submit(
            path,
            Auth::Bearer,
            &json!({"model":data.model,"input":input}),
        )
        .await
        .map_err(|e| if sample { e.after_prior_write() } else { e })?;
    let audio = &v["output"]["audio"];
    let mime = audio_mime(a["format"].as_str().unwrap_or("mp3"));
    let asset = if let Some(url) = audio["url"].as_str() {
        url_asset(AssetKind::Audio, mime, url, None)?
    } else if let Some(b64) = audio["data"].as_str() {
        b64_asset(AssetKind::Audio, mime, b64, None)?
    } else {
        return Err(DriverError::ambiguous("missing synthesized audio", None));
    };
    completed(vec![asset], None)
}

#[async_trait]
impl MediaDriver for DashScope {
    fn descriptor(&self) -> &'static DriverDescriptor {
        &metadata::DASHSCOPE
    }
    fn default_base_url(&self, _: Operation) -> &'static str {
        "https://dashscope.aliyuncs.com"
    }
    async fn submit(
        &self,
        http: &HttpClient,
        request: &MediaDriverRequest,
    ) -> Result<MediaDriverResult, DriverError> {
        let input = Input::new(request, self.descriptor())?;
        let result = match request.operation {
            Operation::Image => image(http, &input).await?,
            Operation::Video => video(http, &input, &request.args).await?,
            Operation::Speech => speech(http, &input).await?,
            _ => return Err(DriverError::permanent("unsupported DashScope operation")),
        };
        Ok(input.finish(result))
    }
    async fn poll(
        &self,
        http: &HttpClient,
        job: &RemoteJob,
    ) -> Result<MediaDriverResult, DriverError> {
        let v = http
            .poll(
                http.append("api/v1/tasks", &[&job.id])?,
                Auth::Bearer,
                &job.id,
            )
            .await?;
        task(http, &v, &job.id, false)
    }
}
