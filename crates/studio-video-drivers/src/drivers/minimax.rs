use super::*;
use crate::{
    http::Auth,
    profiles::{image_dimensions, model_profile},
};
use serde_json::{Value, json};

pub struct MiniMax;

fn number(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_str()?.parse().ok())
}

fn check(http: &HttpClient, v: &Value, id: Option<&str>) -> Result<(), DriverError> {
    if let Some(code) = v.pointer("/base_resp/status_code") {
        let Some(code) = number(code) else {
            return Err(DriverError::ambiguous("invalid MiniMax status code", id));
        };
        if code != 0 {
            let msg = http.redact(
                v.pointer("/base_resp/status_msg")
                    .and_then(Value::as_str)
                    .unwrap_or("upstream error"),
            );
            let msg = format!(
                "MiniMax {code}: {}",
                msg.chars().take(300).collect::<String>()
            );
            return Err(match code {
                1002 | 1004 | 1008 | 1026 | 1027 | 1039 | 1042 | 1045 | 2013 | 2049 | 2062 => {
                    DriverError::permanent(msg)
                }
                _ => DriverError::ambiguous(msg, id),
            });
        }
    }
    if let Some(e) = v.get("error").filter(|e| !e.is_null()) {
        return Err(
            if number(&e["http_code"]).is_some_and(|n| (400..500).contains(&n)) {
                DriverError::permanent("MiniMax rejected request")
            } else {
                DriverError::ambiguous("MiniMax reported an upstream error", id)
            },
        );
    }
    Ok(())
}

async fn image(http: &HttpClient, input: &Input<'_>) -> Result<MediaDriverResult, DriverError> {
    let a = &input.args;
    let mut body = input.options.clone();
    body["model"] = input.model.into();
    body["prompt"] = required(a, "prompt")?.into();
    let live = input.model.eq_ignore_ascii_case("image-01-live");
    if live
        && body
            .pointer("/style/style_type")
            .and_then(Value::as_str)
            .is_none()
    {
        return Err(DriverError::permanent(
            "image-01-live requires style.style_type",
        ));
    }
    copy(&mut body, a, &["aspect_ratio", "n", "seed"]);
    if let Some(ratio) = a["aspect_ratio"].as_str() {
        if model_profile("minimax", input.model)
            .is_some_and(|p| !p.aspect_ratios.iter().any(|s| s == ratio))
        {
            return Err(DriverError::permanent(
                "unsupported MiniMax image aspect ratio",
            ));
        }
    } else if !live && let Some(size) = a["size"].as_str() {
        let (w, h) = image_dimensions(size)
            .ok_or_else(|| DriverError::permanent("expected width x height"))?;
        if !(512..=2048).contains(&w) || !(512..=2048).contains(&h) || w % 8 != 0 || h % 8 != 0 {
            return Err(DriverError::permanent("invalid MiniMax image dimensions"));
        }
        body["width"] = w.into();
        body["height"] = h.into();
    }
    if let Some(v) = refs(a).first() {
        body["subject_reference"] = json!([{"type":"character","image_file":input_url(v)?}]);
    }
    let v = http
        .submit("v1/image_generation", Auth::Bearer, &body)
        .await?;
    let id = id_at(&v, "/id");
    check(http, &v, id.as_deref())?;
    let mut assets = Vec::new();
    for (field, b64) in [("image_urls", false), ("image_base64", true)] {
        let Some(value) = v["data"].get(field) else {
            continue;
        };
        for item in value
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_else(|| std::slice::from_ref(value))
        {
            let s = item.as_str().ok_or_else(|| {
                DriverError::ambiguous("invalid MiniMax image output", id.as_deref())
            })?;
            assets.push(if b64 {
                b64_asset(AssetKind::Image, "image/jpeg", s, id.as_deref())?
            } else {
                url_asset(AssetKind::Image, "image/jpeg", s, id.as_deref())?
            });
        }
    }
    completed(assets, id.as_deref())
}

fn v1_body(input: &Input<'_>, raw: &Value) -> Result<Value, DriverError> {
    let a = &input.args;
    let model = input.model;
    let first = raw.get("first_frame_asset_id").filter(|v| !v.is_null());
    let last = raw.get("last_frame_asset_id").filter(|v| !v.is_null());
    let subject = model == "S2V-01";
    if last.is_some() && (model != "MiniMax-Hailuo-02" || first.is_none())
        || model.starts_with("T2V-") && first.is_some()
        || (model.starts_with("I2V-") || model.ends_with("-Fast")) && first.is_none()
        || !refs(raw).is_empty() && !subject
        || subject && (first.is_some() || refs(raw).is_empty())
    {
        return Err(DriverError::permanent(
            "incompatible MiniMax frame/reference inputs",
        ));
    }
    let mut body = input.options.clone();
    body["model"] = model.into();
    body["prompt"] = required(a, "prompt")?.into();
    if let Some(v) = first {
        body["first_frame_image"] = input_url(v)?.into();
    }
    if let Some(v) = last {
        body["last_frame_image"] = input_url(v)?.into();
    }
    if subject {
        body["subject_reference"] =
            json!([{"type":"character","image":[input_url(&refs(raw)[0])?]}]);
        if let Some(obj) = body.as_object_mut() {
            obj.remove("duration");
            obj.remove("resolution");
        }
        return Ok(body);
    }
    if let Some(want) = a["resolution"].as_str() {
        let rank = |s: &str| s.trim_end_matches(['p', 'P']).parse::<i32>().ok();
        let desired =
            rank(want).ok_or_else(|| DriverError::permanent("invalid MiniMax resolution"))?;
        let allowed = model_profile("minimax", model)
            .map(|p| p.resolutions.iter().map(String::as_str).collect::<Vec<_>>())
            .unwrap_or_else(|| vec!["720P", "768P", "1080P"]);
        let r = allowed
            .into_iter()
            .filter(|s| *s != "512P" || first.is_some() && last.is_none())
            .min_by_key(|s| rank(s).unwrap_or(0).abs_diff(desired))
            .unwrap_or("768P");
        if raw["strictParameters"] == true && !want.eq_ignore_ascii_case(r) {
            return Err(DriverError::permanent("unsupported MiniMax resolution"));
        }
        body["resolution"] = r.into();
    }
    if let Some(want) = a["duration_seconds"].as_f64() {
        let duration = if body["resolution"] == "1080P"
            || model.starts_with("T2V-")
            || model.starts_with("I2V-")
            || want.round() <= 8.0
        {
            6
        } else {
            10
        };
        if raw["strictParameters"] == true && want != f64::from(duration) {
            return Err(DriverError::permanent("unsupported MiniMax duration"));
        }
        body["duration"] = duration.into();
    }
    Ok(body)
}

fn v2_body(input: &Input<'_>) -> Result<Value, DriverError> {
    let a = &input.args;
    let model = input.model;
    let mut body = input.options.clone();
    let mut content = image_content(a)?;
    if let Some(extra) = body["content"].as_array() {
        content.extend(extra.iter().cloned());
    }
    let frames = content
        .iter()
        .any(|v| matches!(v["role"].as_str(), Some("first_frame" | "last_frame")));
    let reference = content.iter().any(|v| {
        v["role"]
            .as_str()
            .is_some_and(|s| s.starts_with("reference_"))
    });
    if frames && reference {
        return Err(DriverError::permanent(
            "frames and references are mutually exclusive",
        ));
    }
    let lite = model.eq_ignore_ascii_case("MiniMax-H3-Lite");
    let base = model.eq_ignore_ascii_case("MiniMax-H3");
    let requested = a["resolution"].as_str().unwrap_or("768P");
    let resolution = match (requested.to_ascii_uppercase().as_str(), base) {
        ("2K" | "1080P", true) => "2K",
        ("480P", false) => "480P",
        _ => "768P",
    };
    if a["strictParameters"] == true && !requested.eq_ignore_ascii_case(resolution) {
        return Err(DriverError::permanent("unsupported H3 resolution"));
    }
    let res = body["resolution"]
        .as_str()
        .unwrap_or(resolution)
        .to_ascii_uppercase();
    if !(res == "768P" || base && res == "2K" || !base && res == "480P") {
        return Err(DriverError::permanent(
            "resolution incompatible with H3 model",
        ));
    }
    body["resolution"] = res.into();
    let duration = body["duration"]
        .as_f64()
        .or(a["duration_seconds"].as_f64())
        .unwrap_or(6.0);
    body["duration"] = (duration
        .round()
        .clamp(if model.ends_with("-Max") { 5.0 } else { 4.0 }, 15.0)
        as u32)
        .into();
    let ratio = body["ratio"].as_str().or(a["aspect_ratio"].as_str());
    let ratio = if frames {
        Some("adaptive")
    } else {
        ratio.or((!reference || lite).then_some("16:9"))
    };
    if let Some(r) = ratio {
        if !["adaptive", "21:9", "16:9", "4:3", "1:1", "3:4", "9:16"].contains(&r)
            || r == "adaptive" && !frames && (!reference || lite)
        {
            return Err(DriverError::permanent(
                "aspect ratio incompatible with H3 generation mode",
            ));
        }
        body["ratio"] = r.into();
    }
    body["model"] = model.into();
    body["content"] = Value::Array(content);
    Ok(body)
}

async fn video(
    http: &HttpClient,
    input: &Input<'_>,
    raw: &Value,
) -> Result<MediaDriverResult, DriverError> {
    let (proto, body) = if input.model.to_ascii_lowercase().starts_with("minimax-h3") {
        ("v2", v2_body(input)?)
    } else {
        ("v1", v1_body(input, raw)?)
    };
    let v = http
        .submit(&format!("{proto}/video_generation"), Auth::Bearer, &body)
        .await?;
    check(http, &v, id_at(&v, "/task_id").as_deref())?;
    let id = job_id(&v, "/task_id")?;
    Ok(queued(&id, &format!("{proto}:{id}")))
}

async fn enroll(http: &HttpClient, sample: &Value) -> Result<String, DriverError> {
    let (mime, bytes, transcript) = super::openai_compat::managed_voice(sample)?;
    let digest = required(sample, "sha256")?;
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(DriverError::permanent(
            "managed voice needs its sample digest",
        ));
    }
    let voice_id = format!("vw_{}", &digest[..32]);
    let mut form = Multipart::default();
    form.text("purpose", "voice_clone")?;
    form.file("file", "sample.wav", &mime, bytes)?;
    let upload = form.post(http, "v1/files/upload").await?;
    check(http, &upload, None)?;
    let file = upload
        .pointer("/file/file_id")
        .or(upload.get("file_id"))
        .filter(|x| x.is_string() || x.is_u64())
        .ok_or_else(|| DriverError::ambiguous("voice upload missing file_id", None))?;
    let clone = http
        .submit(
            "v1/voice_clone",
            Auth::Bearer,
            &json!({"file_id":file,"voice_id":voice_id,"text":transcript}),
        )
        .await
        .map_err(DriverError::after_prior_write)?;
    check(http, &clone, None)?;
    Ok(clone["voice_id"].as_str().unwrap_or(&voice_id).into())
}

fn hex_audio(value: &str) -> Result<Vec<u8>, DriverError> {
    let mut bytes = Vec::new();
    let mut high = None;
    for digit in value.chars().filter(|c| !c.is_ascii_whitespace()) {
        let n = digit
            .to_digit(16)
            .ok_or_else(|| DriverError::ambiguous("invalid hex audio", None))?
            as u8;
        if let Some(h) = high.take() {
            bytes.push(h << 4 | n);
        } else {
            high = Some(n);
        }
    }
    if high.is_some() {
        return Err(DriverError::ambiguous("truncated hex audio", None));
    }
    Ok(bytes)
}

async fn speech(http: &HttpClient, input: &Input<'_>) -> Result<MediaDriverResult, DriverError> {
    let a = &input.args;
    let text = required(a, "text")?;
    let mut body = input.options.clone();
    let opts = body
        .as_object_mut()
        .ok_or_else(|| DriverError::permanent("provider options must be an object"))?;
    let asynchronous = opts
        .remove("async")
        .and_then(|v| v.as_bool())
        .unwrap_or_else(|| text.encode_utf16().count() >= 10000);
    if asynchronous && text.encode_utf16().count() > 100000 {
        return Err(DriverError::permanent("async speech exceeds text limit"));
    }
    let mut voice = opts
        .remove("voice_setting")
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    let mut audio = opts
        .remove("audio_setting")
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    let format = audio["format"]
        .as_str()
        .or(a["format"].as_str())
        .unwrap_or("mp3")
        .to_ascii_lowercase();
    if !["mp3", "wav", "flac", "pcm", "pcmu_raw", "pcmu_wav", "opus"].contains(&format.as_str()) {
        return Err(DriverError::permanent("unsupported MiniMax speech format"));
    }
    audio["format"] = format.clone().into();
    let sample = a["voice"].is_object();
    let voice_id = if sample {
        enroll(http, &a["voice"]).await?
    } else {
        a["voice"].as_str().unwrap_or("male-qn-qingse").into()
    };
    if voice.get("voice_id").is_none() {
        voice["voice_id"] = voice_id.into();
    }
    if voice.get("speed").is_none() {
        copy(&mut voice, a, &["speed"]);
    }
    body["model"] = input.model.into();
    body["text"] = text.into();
    body["voice_setting"] = voice;
    if asynchronous {
        if let Some(obj) = body.as_object_mut() {
            obj.remove("stream");
            obj.remove("output_format");
        }
        if let Some(audio_obj) = audio.as_object_mut()
            && let Some(n) = audio_obj.remove("sample_rate")
        {
            audio_obj.entry("audio_sample_rate").or_insert(n);
        }
    } else {
        body["stream"] = false.into();
    }
    body["audio_setting"] = audio;
    let v = http
        .submit(
            if asynchronous {
                "v1/t2a_async_v2"
            } else {
                "v1/t2a_v2"
            },
            Auth::Bearer,
            &body,
        )
        .await
        .map_err(|e| if sample { e.after_prior_write() } else { e })?;
    check(http, &v, id_at(&v, "/task_id").as_deref())?;
    if asynchronous {
        let id = job_id(&v, "/task_id")?;
        return Ok(queued(&id, &format!("t2a:{id}#{format}")));
    }
    let d = &v["data"];
    if d.get("status").is_some() && number(&d["status"]) != Some(2) {
        return Err(DriverError::ambiguous(
            "incomplete MiniMax speech response",
            None,
        ));
    }
    let mime = audio_mime(&format);
    let url = ["audio", "url", "audio_url"]
        .iter()
        .filter_map(|k| d.get(k)?.as_str())
        .find(|s| is_web_url(s));
    let asset = if let Some(url) = url {
        url_asset(AssetKind::Audio, mime, url, None)?
    } else {
        bytes_asset(
            AssetKind::Audio,
            mime,
            hex_audio(d["audio"].as_str().unwrap_or(""))?,
            None,
        )?
    };
    completed(vec![asset], None)
}

fn content_url(v: &Value) -> Option<&str> {
    if let Some(a) = v.as_array() {
        a.iter().find_map(content_url)
    } else {
        v.as_str().or_else(|| v["url"].as_str())
    }
}

#[async_trait]
impl MediaDriver for MiniMax {
    fn descriptor(&self) -> &'static DriverDescriptor {
        &metadata::MINIMAX
    }
    fn default_base_url(&self, _: Operation) -> &'static str {
        "https://api.minimax.cn"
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
            _ => return Err(DriverError::permanent("unsupported MiniMax operation")),
        };
        Ok(input.finish(result))
    }
    async fn poll(
        &self,
        http: &HttpClient,
        job: &RemoteJob,
    ) -> Result<MediaDriverResult, DriverError> {
        let id = &job.id;
        let (proto, tail) = job.handle.split_once(':').unwrap_or(("v1", &job.handle));
        let (handle_id, format) = if proto == "t2a" {
            tail.rsplit_once('#').unwrap_or((tail, "mp3"))
        } else {
            (tail, "mp4")
        };
        if handle_id != id {
            return Err(DriverError::permanent("MiniMax handle and ID disagree"));
        }
        let url = match proto {
            "v2" => http.append("v2/query/video_generation", &[id])?,
            "v1" | "t2a" => {
                let mut url = http.endpoint(if proto == "v1" {
                    "v1/query/video_generation"
                } else {
                    "v1/query/t2a_async_query_v2"
                });
                url.query_pairs_mut().append_pair("task_id", id);
                url
            }
            _ => return Err(DriverError::permanent("unknown MiniMax polling protocol")),
        };
        let v = http.poll(url, Auth::Bearer, id).await?;
        check(http, &v, Some(id)).map_err(|e| e.with_job(id))?;
        let task = if proto == "v2" { &v["task"] } else { &v };
        let r = status_result(http, &task["status"], &task["error"], id, &job.handle)?;
        if r.state != JobState::Succeeded {
            return Ok(r);
        }
        let asset = if proto == "v2" {
            let url = content_url(&task["content"])
                .ok_or_else(|| DriverError::ambiguous("missing H3 video URL", Some(id)))?;
            url_asset(AssetKind::Video, "video/mp4", url, Some(id))?
        } else {
            let file = job_id(task, "/file_id").map_err(|e| e.with_job(id))?;
            let mut url = http.endpoint("v1/files/retrieve");
            url.query_pairs_mut().append_pair("file_id", &file);
            let detail = http.poll(url, Auth::Bearer, id).await?;
            check(http, &detail, Some(id)).map_err(|e| e.with_job(id))?;
            let download = detail
                .pointer("/file/download_url")
                .or(detail.get("download_url"))
                .and_then(Value::as_str)
                .ok_or_else(|| DriverError::ambiguous("missing MiniMax file URL", Some(id)))?;
            let (kind, mime) = if proto == "t2a" {
                (AssetKind::Audio, audio_mime(format))
            } else {
                (AssetKind::Video, "video/mp4")
            };
            url_asset(kind, mime, download, Some(id))?
        };
        Ok(completed(vec![asset], Some(id))?.with_job(id, &job.handle))
    }
}
