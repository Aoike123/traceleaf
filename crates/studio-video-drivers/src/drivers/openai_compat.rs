use super::*;
use crate::{
    base64_util,
    http::{Auth, Phase, VoiceCloneEncoding, VoiceCloneProtocol},
};
use reqwest::{Method, Url};
use serde_json::{Value, json};

pub struct OpenAiCompatible;

pub(super) fn validate_voice_options(args: &Value, allow_preset: bool) -> Result<(), DriverError> {
    fn walk(v: &Value, allow_preset: bool, root: bool) -> bool {
        match v {
            Value::Array(arr) => arr.iter().all(|v| walk(v, false, false)),
            Value::Object(map) => map.iter().all(|(key, v)| {
                if key == "voice" {
                    return root
                        && if allow_preset {
                            v.is_string()
                        } else {
                            v["kind"] == "managed-voice"
                        };
                }
                !matches!(
                    key.as_str(),
                    "references"
                        | "reference_asset_ids"
                        | "voice_id"
                        | "speaker_id"
                        | "voice_artifact_id"
                        | "audio_asset_id"
                        | "reference_asset_id"
                        | "ref_audio_url"
                        | "reference_audio"
                        | "prompt_audio"
                        | "speaker_wav"
                        | "audio_prompt_path"
                        | "reference_audio_url"
                        | "audio_url"
                        | "voice_sample"
                        | "audio_prompt"
                        | "audio_base64"
                        | "sample"
                        | "sample_path"
                ) && walk(v, false, false)
            }),
            _ => true,
        }
    }
    if walk(args, allow_preset, true) {
        Ok(())
    } else {
        Err(DriverError::permanent("invalid raw voice reference"))
    }
}

pub(super) fn managed_voice(sample: &Value) -> Result<(String, Vec<u8>, &str), DriverError> {
    if sample["kind"] != "managed-voice" {
        return Err(DriverError::permanent("expected managed voice"));
    }
    let transcript = required(sample, "transcript")?;
    let (mime, bytes) = input_bytes(sample)?;
    if !mime.starts_with("audio/") {
        return Err(DriverError::permanent(
            "managed voice needs an audio MIME type",
        ));
    }
    Ok((mime, bytes, transcript))
}

pub(super) async fn speech(
    http: &HttpClient,
    input: Input<'_>,
    router: bool,
) -> Result<MediaDriverResult, DriverError> {
    validate_voice_options(&input.options, true)?;
    let args = &input.args;
    let format = args["format"]
        .as_str()
        .or(input.options["response_format"].as_str())
        .unwrap_or("mp3");
    let mut body = input.options.clone();
    body["model"] = input.model.into();
    body["input"] = required(args, "text")?.into();
    body["response_format"] = format.into();
    copy(&mut body, args, &["speed"]);
    if router {
        body["voice"] = args["voice"]
            .as_str()
            .or(body["voice"].as_str())
            .unwrap_or("alloy")
            .into();
    } else if let Some(sample) = args.get("voice") {
        let (mime, bytes, transcript) = managed_voice(sample)?;
        let b64 = base64_util::encode(&bytes);
        let audio = match http.provider.voice_clone_encoding {
            VoiceCloneEncoding::Base64 => b64,
            VoiceCloneEncoding::DataUri => format!("data:{mime};base64,{b64}"),
        };
        if let Some(obj) = body.as_object_mut() {
            obj.remove("voice");
        }
        match http.provider.voice_clone_protocol {
            VoiceCloneProtocol::References => {
                body["references"] = json!([{"audio":audio,"text":transcript}])
            }
            VoiceCloneProtocol::ReferenceAudio => {
                body["reference_audio"] = audio.into();
                body["reference_text"] = transcript.into();
            }
            VoiceCloneProtocol::PromptAudio => {
                body["prompt_audio"] = audio.into();
                body["prompt_text"] = transcript.into();
            }
        }
    }
    let req = http
        .request(Method::POST, http.endpoint("audio/speech"), Auth::Bearer)?
        .json(&body);
    let response = http.send(req, Phase::Submit).await?;
    let mime = match response.mime.as_deref() {
        None | Some("application/octet-stream") => audio_mime(format),
        Some(m) if m.starts_with("audio/") => m,
        Some(_) => {
            return Err(DriverError::ambiguous(
                "speech endpoint returned non-audio content",
                None,
            ));
        }
    };
    let result = completed(
        vec![bytes_asset(AssetKind::Audio, mime, response.bytes, None)?],
        None,
    )?;
    Ok(input.finish(result))
}

pub(super) async fn transcribe(
    http: &HttpClient,
    request: &MediaDriverRequest,
    router: bool,
) -> Result<MediaDriverResult, DriverError> {
    let options = request.options(if router {
        "openrouter"
    } else {
        "openai-compatible"
    })?;
    let args = &request.args;
    let file = args
        .get("audio_base64")
        .or_else(|| args.pointer("/assets/0"))
        .or_else(|| args.get("audio"))
        .ok_or_else(|| DriverError::permanent("missing audio input"))?;
    let (mime, bytes) = input_bytes(file)?;
    let mut form = Multipart::default();
    form.text(
        "model",
        request.model.as_deref().unwrap_or(if router {
            "openai/whisper-1"
        } else {
            "whisper-1"
        }),
    )?;
    if !router {
        form.text("response_format", "verbose_json")?;
        form.text("timestamp_granularities[]", "word")?;
    }
    if let Some(language) = args["language"].as_str() {
        form.text("language", language)?;
    }
    if let Some(map) = options.as_object() {
        for (k, v) in map {
            if k != "model" && k != "file" {
                form.text(k, &scalar_text(v)?)?;
            }
        }
    }
    form.file(
        "file",
        "audio.wav",
        if mime == "application/octet-stream" {
            "audio/wav"
        } else {
            &mime
        },
        bytes,
    )?;
    let reply = form.post(http, "audio/transcriptions").await?;
    let mut result = MediaDriverResult::state(JobState::Succeeded);
    result.info = json!({"text":reply["text"].as_str().ok_or_else(|| DriverError::ambiguous("transcription lacks text",None))?});
    if let Some(words) = reply["words"].as_array() {
        result.info["words"] = Value::Array(words.iter().filter_map(|w| Some(json!({"text":w["word"].as_str().or(w["text"].as_str())?,"start":w["start"],"end":w["end"]}))).collect());
    }
    Ok(result)
}

fn scalar_text(v: &Value) -> Result<String, DriverError> {
    match v {
        Value::String(v) => Ok(v.clone()),
        Value::Number(_) | Value::Bool(_) => Ok(v.to_string()),
        _ => Err(DriverError::permanent("multipart field must be a scalar")),
    }
}

async fn image(http: &HttpClient, input: Input<'_>) -> Result<MediaDriverResult, DriverError> {
    let a = &input.args;
    let prompt = required(a, "prompt")?;
    let references = refs(a);
    let mut body = input.options.clone();
    body["model"] = input.model.into();
    body["prompt"] = prompt.into();
    copy(&mut body, a, &["size", "n"]);
    let reply = if references.is_empty() {
        copy(&mut body, a, &["negative_prompt", "seed"]);
        http.submit("images/generations", Auth::Bearer, &body)
            .await?
    } else {
        let mut form = Multipart::default();
        if let Some(map) = body.as_object() {
            for (k, v) in map {
                form.text(k, &scalar_text(v)?)?;
            }
        }
        for (i, v) in references.iter().enumerate() {
            let (mime, bytes) = input_bytes(v)?;
            form.file(
                if references.len() > 1 {
                    "image[]"
                } else {
                    "image"
                },
                &format!("ref-{i}.png"),
                &mime,
                bytes,
            )?;
        }
        form.post(http, "images/edits").await?
    };
    Ok(input.finish(image_response(&reply, "image/png")?))
}

pub(super) fn video_result(
    http: &HttpClient,
    v: &Value,
    id: &str,
    handle: &str,
    submitted: bool,
) -> Result<MediaDriverResult, DriverError> {
    if submitted && v.get("status").is_none() {
        return Ok(queued(id, handle));
    }
    let mut r = status_result(http, &v["status"], &v["error"], id, handle)?;
    if r.state == JobState::Succeeded {
        let asset = if let Some(url) = v["url"]
            .as_str()
            .or_else(|| v.pointer("/unsigned_urls/0").and_then(Value::as_str))
        {
            url_asset(AssetKind::Video, "video/mp4", url, Some(id))?
        } else {
            GeneratedAsset {
                kind: AssetKind::Video,
                mime: Some("video/mp4".into()),
                ext: Some(".mp4".into()),
                media: None,
                url: None,
                data: None,
                remote_id: Some(id.into()),
            }
        };
        r.assets.push(asset);
    }
    Ok(r)
}

pub(super) async fn poll_video(
    http: &HttpClient,
    job: &RemoteJob,
    router: bool,
) -> Result<MediaDriverResult, DriverError> {
    let url = match job.handle.strip_prefix("url:").filter(|_| router) {
        Some(s) => Url::parse(s)
            .ok()
            .filter(|u| http.same_origin(u))
            .ok_or_else(|| DriverError::ambiguous("invalid polling origin", Some(&job.id)))?,
        None => http.append("videos", &[&job.id])?,
    };
    let reply = http.poll(url, Auth::Bearer, &job.id).await?;
    video_result(http, &reply, &job.id, &job.handle, false)
}

#[async_trait]
impl MediaDriver for OpenAiCompatible {
    fn descriptor(&self) -> &'static DriverDescriptor {
        &metadata::OPENAI_COMPATIBLE
    }
    fn default_base_url(&self, _: Operation) -> &'static str {
        "https://api.openai.com/v1"
    }
    async fn submit(
        &self,
        http: &HttpClient,
        request: &MediaDriverRequest,
    ) -> Result<MediaDriverResult, DriverError> {
        if request.operation == Operation::TranscribeAudio {
            return transcribe(http, request, false).await;
        }
        let input = Input::new(request, self.descriptor())?;
        match request.operation {
            Operation::Image => image(http, input).await,
            Operation::Speech => speech(http, input, false).await,
            Operation::Video => {
                let a = &input.args;
                let mut body = input.options.clone();
                body["model"] = input.model.into();
                body["prompt"] = required(a, "prompt")?.into();
                copy(&mut body, a, &["size", "aspect_ratio"]);
                if let Some(sec) = a.get("duration_seconds") {
                    body["seconds"] = scalar_text(sec)?.into();
                }
                if let Some(first) = a.get("first_frame_asset_id").or_else(|| refs(a).first()) {
                    body["input_reference"] = input_url(first)?.into();
                }
                let reply = http.submit("videos", Auth::Bearer, &body).await?;
                let id = job_id(&reply, "/id")?;
                Ok(input.finish(video_result(http, &reply, &id, &id, true)?))
            }
            Operation::TranscribeAudio => unreachable!(),
        }
    }
    async fn poll(
        &self,
        http: &HttpClient,
        job: &RemoteJob,
    ) -> Result<MediaDriverResult, DriverError> {
        poll_video(http, job, false).await
    }
}
