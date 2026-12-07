use super::*;
use crate::{http::Auth, transform::Transform};
use serde_json::{Value, json};

/// Optional declarative mappings receive the gateway arguments and the raw reply,
/// respectively. The response mapping is also applied to status replies.
#[derive(Default)]
pub struct CustomDriver {
    pub(crate) request_transform: Option<Transform>,
    pub(crate) response_transform: Option<Transform>,
}

pub(super) static GATEWAY: CustomDriver = CustomDriver {
    request_transform: None,
    response_transform: None,
};

fn gateway_asset(v: &Value, id: Option<&str>) -> Result<GeneratedAsset, DriverError> {
    let kind = match v["kind"].as_str() {
        Some("image") => AssetKind::Image,
        Some("video") => AssetKind::Video,
        Some("audio") => AssetKind::Audio,
        _ => AssetKind::File,
    };
    let remote = id_at(v, "/artifact_id");
    let mime = v["mime_type"].as_str();
    let mut asset = match v["url"].as_str() {
        Some(url) => url_asset(kind, mime.unwrap_or("application/octet-stream"), url, id)?,
        None if remote.is_some() => GeneratedAsset {
            kind,
            mime: mime.map(str::to_owned),
            ext: None,
            media: None,
            url: None,
            data: None,
            remote_id: None,
        },
        _ => {
            return Err(DriverError::ambiguous(
                "gateway artifact lacks URL or ID",
                id,
            ));
        }
    };
    asset.remote_id = remote;
    asset.media = v
        .get("media")
        .filter(|m| m.is_object() || m.is_string())
        .cloned();
    Ok(asset)
}

impl CustomDriver {
    fn result(
        &self,
        http: &HttpClient,
        wire: &Value,
        existing: Option<&RemoteJob>,
    ) -> Result<MediaDriverResult, DriverError> {
        let raw_id = id_at(wire, "/job_id");
        let known_id = existing.map(|j| j.id.as_str()).or(raw_id.as_deref());
        let mapped;
        let v = if let Some(transform) = &self.response_transform {
            mapped = transform
                .apply(wire)
                .map_err(|_| DriverError::ambiguous("gateway response mapping failed", known_id))?;
            &mapped
        } else {
            wire
        };
        let mapped_id = id_at(v, "/job_id");
        let id = existing
            .map(|j| j.id.as_str())
            .or(mapped_id.as_deref())
            .or(known_id);
        let state = if existing.is_none() && id.is_some() && v.get("state").is_none() {
            JobState::Queued
        } else {
            state(&v["state"], id)?
        };
        if state == JobState::Succeeded {
            let assets = v["artifacts"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|a| gateway_asset(a, id))
                .collect::<Result<_, _>>()?;
            return completed(assets, id);
        }
        let id =
            id.ok_or_else(|| DriverError::ambiguous("gateway did not return a job ID", None))?;
        if state == JobState::Queued {
            Ok(queued(id, id))
        } else {
            status_result(http, &v["state"], &v["error"], id, id)
        }
    }
}

#[async_trait]
impl MediaDriver for CustomDriver {
    fn descriptor(&self) -> &'static DriverDescriptor {
        &metadata::CUSTOM
    }
    fn default_base_url(&self, _: Operation) -> &'static str {
        "http://127.0.0.1:18982"
    }

    async fn submit(
        &self,
        http: &HttpClient,
        request: &MediaDriverRequest,
    ) -> Result<MediaDriverResult, DriverError> {
        let options = request.options("custom")?;
        let mut args = request.args.clone();
        let fields = args
            .as_object_mut()
            .ok_or_else(|| DriverError::permanent("args must be an object"))?;
        for key in ["options", "providerOptions", "strictParameters"] {
            fields.remove(key);
        }
        for key in ["first_frame_asset_id", "last_frame_asset_id"] {
            if let Some(value) = fields.get_mut(key).filter(|v| v.is_object()) {
                *value = value
                    .get("remote")
                    .filter(|v| v.is_string())
                    .cloned()
                    .ok_or_else(|| {
                        DriverError::permanent("gateway input needs a remote asset ID")
                    })?;
            }
        }
        if let Some(array) = fields
            .get_mut("reference_asset_ids")
            .and_then(Value::as_array_mut)
        {
            for v in array.iter_mut().filter(|v| v.is_object()) {
                *v = v
                    .get("remote")
                    .filter(|v| v.is_string())
                    .cloned()
                    .ok_or_else(|| {
                        DriverError::permanent("gateway reference needs a remote asset ID")
                    })?;
            }
        }
        merge(&mut args, &options);
        if request.operation == Operation::Speech {
            super::openai_compat::validate_voice_options(&args, false)?;
            if let Some(sample) = args.get("voice").cloned() {
                let (mime, bytes, text) = super::openai_compat::managed_voice(&sample)?;
                if let Some(obj) = args.as_object_mut() {
                    obj.remove("voice");
                }
                args["references"] = json!([{"audio_base64":crate::base64_util::encode(&bytes),"transcript":text,"mime":mime}]);
            }
        }
        if let Some(model) = &request.model {
            args["model"] = model.clone().into();
        }
        if let Some(mapping) = &self.request_transform {
            args = mapping
                .apply(&args)
                .map_err(|e| DriverError::permanent(e.to_string()))?;
            if !args.is_object() {
                return Err(DriverError::permanent(
                    "gateway argument mapping must produce an object",
                ));
            }
        }
        let response = http
            .submit(
                "v1/media/jobs",
                Auth::Bearer,
                &json!({"tool":request.operation,"arguments":args}),
            )
            .await?;
        self.result(http, &response, None)
    }

    async fn poll(
        &self,
        http: &HttpClient,
        job: &RemoteJob,
    ) -> Result<MediaDriverResult, DriverError> {
        let mut url = http.append("v1/media/jobs", &[&job.id])?;
        url.query_pairs_mut().append_pair("wait_seconds", "0");
        let v = http.poll(url, Auth::Bearer, &job.id).await?;
        self.result(http, &v, Some(job))
    }
}
