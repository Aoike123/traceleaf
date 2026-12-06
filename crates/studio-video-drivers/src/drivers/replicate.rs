use super::*;
use crate::http::{Auth, Phase};
use reqwest::Method;
use serde_json::{Value, json};

pub struct Replicate;

fn prediction(
    http: &HttpClient,
    v: &Value,
    id: &str,
    handle: &str,
    op: Operation,
    submit: bool,
) -> Result<MediaDriverResult, DriverError> {
    if submit && v.get("status").is_none() {
        return Ok(queued(id, handle));
    }
    let result = status_result(http, &v["status"], &v["error"], id, handle)?;
    if result.state != JobState::Succeeded {
        return Ok(result);
    }
    let output = &v["output"];
    let items: Vec<&Value> = match output {
        Value::Array(a) => a.iter().collect(),
        Value::Object(_) => ["url", "audio", "video"]
            .iter()
            .filter_map(|k| output.get(k))
            .collect(),
        v => vec![v],
    };
    let mut assets = Vec::new();
    for v in items {
        let url = v
            .as_str()
            .or_else(|| v["url"].as_str())
            .ok_or_else(|| DriverError::ambiguous("invalid prediction output", Some(id)))?;
        let path = url
            .split(['?', '#'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        let (kind, mime) = match path.rsplit('.').next() {
            Some("mp4") => (AssetKind::Video, "video/mp4"),
            Some("mov") => (AssetKind::Video, "video/quicktime"),
            Some("webm") => (AssetKind::Video, "video/webm"),
            Some("png") => (AssetKind::Image, "image/png"),
            Some("jpg" | "jpeg") => (AssetKind::Image, "image/jpeg"),
            Some("webp") => (AssetKind::Image, "image/webp"),
            Some(format @ ("mp3" | "wav" | "flac" | "ogg" | "opus")) => {
                (AssetKind::Audio, audio_mime(format))
            }
            _ => match op {
                Operation::Video => (AssetKind::Video, "video/mp4"),
                Operation::Speech => (AssetKind::Audio, "audio/mpeg"),
                _ => (AssetKind::Image, "image/png"),
            },
        };
        assets.push(url_asset(kind, mime, url, Some(id))?);
    }
    Ok(completed(assets, Some(id))?.with_job(id, handle))
}

#[async_trait]
impl MediaDriver for Replicate {
    fn descriptor(&self) -> &'static DriverDescriptor {
        metadata::descriptor("replicate")
    }
    fn default_base_url(&self, _: Operation) -> &'static str {
        "https://api.replicate.com/v1"
    }
    async fn submit(
        &self,
        http: &HttpClient,
        request: &MediaDriverRequest,
    ) -> Result<MediaDriverResult, DriverError> {
        let input = Input::new(request, self.descriptor())?;
        let (slug, version) = input
            .model
            .split_once(':')
            .map_or((input.model, None), |(s, v)| (s, Some(v)));
        let valid = |v: &str| {
            !v.is_empty()
                && v != "."
                && v != ".."
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        };
        let (owner, name) = slug
            .split_once('/')
            .filter(|(o, n)| valid(o) && valid(n))
            .ok_or_else(|| DriverError::permanent("expected owner/name[:version] for Replicate"))?;
        let mut body = json!({"input":model_input(http,&input,request.operation,false)?});
        let url = if let Some(version) = version {
            if !valid(version) {
                return Err(DriverError::permanent("invalid prediction version"));
            }
            body["version"] = version.into();
            http.endpoint("predictions")
        } else {
            http.append("models", &[owner, name, "predictions"])?
        };
        let mut req = http.request(Method::POST, url, Auth::Bearer)?.json(&body);
        if (1..=60).contains(&http.provider.prefer_wait_seconds) {
            req = req.header(
                "prefer",
                format!("wait={}", http.provider.prefer_wait_seconds),
            );
        }
        let reply = http.json(req, Phase::Submit).await?;
        let id = job_id(&reply, "/id")?;
        let handle = match request.operation {
            Operation::Video => format!("video:{id}"),
            Operation::Speech => format!("audio:{id}"),
            _ => id.clone(),
        };
        Ok(input.finish(prediction(
            http,
            &reply,
            &id,
            &handle,
            request.operation,
            true,
        )?))
    }
    async fn poll(
        &self,
        http: &HttpClient,
        job: &RemoteJob,
    ) -> Result<MediaDriverResult, DriverError> {
        let v = http
            .poll(
                http.append("predictions", &[&job.id])?,
                Auth::Bearer,
                &job.id,
            )
            .await?;
        prediction(http, &v, &job.id, &job.handle, job.operation, false)
    }
}
