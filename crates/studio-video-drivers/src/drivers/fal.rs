use super::*;
use crate::http::{Auth, Phase};
use reqwest::Method;
use serde_json::Value;

pub struct Fal;

fn endpoint_parts(model: &str) -> Result<Vec<&str>, DriverError> {
    let parts: Vec<_> = model.trim_matches('/').split('/').collect();
    if parts.iter().any(|s| {
        s.is_empty()
            || s.contains("..")
            || *s == "."
            || !s
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    }) {
        return Err(DriverError::permanent("invalid fal endpoint ID"));
    }
    Ok(parts)
}

fn outputs(v: &Value, id: &str) -> Result<Vec<GeneratedAsset>, DriverError> {
    let mut assets = Vec::new();
    for (field, kind, mime) in [
        ("images", AssetKind::Image, "image/png"),
        ("image", AssetKind::Image, "image/png"),
        ("video", AssetKind::Video, "video/mp4"),
        ("audio", AssetKind::Audio, "audio/mpeg"),
    ] {
        let Some(value) = v.get(field) else {
            continue;
        };
        let items = value
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_else(|| std::slice::from_ref(value));
        for item in items {
            let url = item
                .as_str()
                .or_else(|| item["url"].as_str())
                .ok_or_else(|| DriverError::ambiguous("invalid fal result", Some(id)))?;
            assets.push(url_asset(
                kind,
                item["content_type"].as_str().unwrap_or(mime),
                url,
                Some(id),
            )?);
        }
    }
    Ok(assets)
}

#[async_trait]
impl MediaDriver for Fal {
    fn descriptor(&self) -> &'static DriverDescriptor {
        metadata::descriptor("fal")
    }
    fn default_base_url(&self, _: Operation) -> &'static str {
        "https://queue.fal.run"
    }
    async fn submit(
        &self,
        http: &HttpClient,
        request: &MediaDriverRequest,
    ) -> Result<MediaDriverResult, DriverError> {
        let input = Input::new(request, self.descriptor())?;
        let parts = endpoint_parts(input.model)?;
        let body = model_input(http, &input, request.operation, true)?;
        let req = http
            .request(Method::POST, http.append("", &parts)?, Auth::FalKey)?
            .json(&body);
        let reply = http.json(req, Phase::Submit).await?;
        let id = job_id(&reply, "/request_id")?;
        let result = queued(&id, &format!("{}::{id}", parts.join("/")));
        Ok(input.finish(result))
    }
    async fn poll(
        &self,
        http: &HttpClient,
        job: &RemoteJob,
    ) -> Result<MediaDriverResult, DriverError> {
        let (endpoint, id) = job
            .handle
            .split_once("::")
            .filter(|(_, id)| *id == job.id)
            .ok_or_else(|| DriverError::permanent("invalid fal polling handle"))?;
        let mut parts = endpoint_parts(endpoint)?;
        parts.extend(["requests", id]);
        let result_url = http.append("", &parts)?;
        parts.push("status");
        let mut status_url = http.append("", &parts)?;
        status_url.query_pairs_mut().append_pair("logs", "1");
        let v = http.poll(status_url, Auth::FalKey, id).await?;
        let mut result = status_result(http, &v["status"], &v["error"], id, &job.handle)?;
        if result.state == JobState::Succeeded {
            let v = http.poll(result_url, Auth::FalKey, id).await?;
            result = completed(outputs(v.get("response").unwrap_or(&v), id)?, Some(id))?
                .with_job(id, &job.handle);
        }
        Ok(result)
    }
}
