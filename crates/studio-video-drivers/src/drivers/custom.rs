use super::*;
use crate::{http::Auth, transform::Transform};
use reqwest::header::{HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// Validated configuration rules for [`CustomDriver`].
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CustomDriverConfig {
    /// Allows private-network HTTP endpoints when configured explicitly.
    pub allow_private_http: bool,
    /// Allows keyless requests against loopback endpoints.
    pub allow_no_key: bool,
    /// Optional base URL override for validation.
    pub base: Option<String>,
    /// Optional static request headers (`name -> value`).
    pub custom_headers: Map<String, Value>,
    /// Optional declarative transform applied to outgoing arguments.
    pub request_transform: Option<Transform>,
    /// Optional declarative transform applied to gateway responses.
    pub response_transform: Option<Transform>,
}

/// Optional declarative mappings receive the gateway arguments and the raw reply,
/// respectively. The response mapping is also applied to status replies.
#[derive(Clone, Debug, Default)]
pub struct CustomDriver {
    pub(crate) request_transform: Option<Transform>,
    pub(crate) response_transform: Option<Transform>,
    pub(crate) config: Option<CustomDriverConfig>,
}

pub(super) static GATEWAY: CustomDriver = CustomDriver {
    request_transform: None,
    response_transform: None,
    config: None,
};

const JOBS_PATH: &str = "v1/media/jobs";

const CONFIG_KEYS: [&str; 15] = [
    "allowPrivateHttp",
    "allow_private_http",
    "allowLocalTestEndpoint",
    "allow_local_test_endpoint",
    "allowNoKey",
    "allow_no_key",
    "base",
    "baseUrl",
    "base_url",
    "customHeaders",
    "custom_headers",
    "requestTransform",
    "request_transform",
    "responseTransform",
    "response_transform",
];

const FORBIDDEN_TOOL_ROUTING_KEYS: [&str; 13] = [
    "allowPrivateHttp",
    "allow_private_http",
    "allowLocalTestEndpoint",
    "allow_local_test_endpoint",
    "allowNoKey",
    "allow_no_key",
    "base",
    "baseUrl",
    "base_url",
    "requestTransform",
    "request_transform",
    "responseTransform",
    "response_transform",
];

fn is_forbidden_tool_header(name: &str) -> bool {
    matches!(
        name,
        "host"
            | "content-length"
            | "transfer-encoding"
            | "connection"
            | "proxy-authorization"
            | "authorization"
            | "x-api-key"
            | "api-key"
            | "x-auth-token"
            | "x-goog-api-key"
            | "cookie"
            | "set-cookie"
            | "x-amz-security-token"
            | "forwarded"
            | "x-forwarded-for"
            | "x-forwarded-host"
            | "x-real-ip"
    )
}

fn reject_forbidden_tool_routing_keys(value: &Value) -> Result<(), DriverError> {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                if FORBIDDEN_TOOL_ROUTING_KEYS.contains(&k.as_str()) {
                    return Err(DriverError::permanent(format!(
                        "tool option `{k}` cannot override host endpoint or network policy"
                    )));
                }
                if matches!(k.as_str(), "customHeaders" | "custom_headers") {
                    let hdrs = v
                        .as_object()
                        .ok_or_else(|| DriverError::permanent(format!("{k} must be an object")))?;
                    for hname in hdrs.keys() {
                        let parsed = HeaderName::from_bytes(hname.as_bytes()).map_err(|_| {
                            DriverError::permanent("invalid header name in customHeaders")
                        })?;
                        if is_forbidden_tool_header(parsed.as_str()) {
                            return Err(DriverError::permanent(format!(
                                "security-sensitive header `{}` is forbidden in tool customHeaders",
                                parsed.as_str()
                            )));
                        }
                    }
                }
                reject_forbidden_tool_routing_keys(v)?;
            }
            Ok(())
        }
        Value::Array(items) => {
            for item in items {
                reject_forbidden_tool_routing_keys(item)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn parse_tool_options(options: &mut Value) -> Result<CustomDriverConfig, DriverError> {
    let Some(obj) = options.as_object_mut() else {
        return Err(DriverError::permanent("provider options must be an object"));
    };
    reject_forbidden_tool_routing_keys(&Value::Object(obj.clone()))?;

    let mut config = CustomDriverConfig::default();

    for key in ["customHeaders", "custom_headers"] {
        if let Some(val) = obj.remove(key) {
            let map = val
                .as_object()
                .ok_or_else(|| DriverError::permanent(format!("{key} must be an object")))?;
            for (hname, hval) in map {
                let name = HeaderName::from_bytes(hname.as_bytes())
                    .map_err(|_| DriverError::permanent("invalid header name in customHeaders"))?;
                if is_forbidden_tool_header(name.as_str()) {
                    return Err(DriverError::permanent(format!(
                        "security-sensitive header `{}` is forbidden in customHeaders",
                        name.as_str()
                    )));
                }
                let text = hval.as_str().ok_or_else(|| {
                    DriverError::permanent("customHeaders values must be strings")
                })?;
                if text.chars().any(char::is_control) {
                    return Err(DriverError::permanent(
                        "customHeaders values must not contain control characters",
                    ));
                }
                HeaderValue::from_str(text)
                    .map_err(|_| DriverError::permanent("invalid header value in customHeaders"))?;
            }
            config.custom_headers = map.clone();
        }
    }
    for key in [
        "requestTransform",
        "request_transform",
        "responseTransform",
        "response_transform",
    ] {
        if obj.contains_key(key) {
            return Err(DriverError::permanent(format!(
                "tool option `{key}` cannot override host transform configuration"
            )));
        }
    }
    for extra in CONFIG_KEYS {
        let _ = obj.remove(extra);
    }

    Ok(config)
}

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

fn collect_custom_headers(
    base_headers: Option<&Map<String, Value>>,
    override_headers: &Map<String, Value>,
) -> Result<Vec<(HeaderName, HeaderValue)>, DriverError> {
    let mut merged: Vec<(HeaderName, HeaderValue)> = Vec::new();
    let mut host_header_names = std::collections::HashSet::new();

    if let Some(map) = base_headers {
        for (hname, hval) in map {
            let name = HeaderName::from_bytes(hname.as_bytes())
                .map_err(|_| DriverError::permanent("invalid header name in customHeaders"))?;
            if matches!(
                name.as_str(),
                "host"
                    | "content-length"
                    | "transfer-encoding"
                    | "connection"
                    | "proxy-authorization"
            ) {
                return Err(DriverError::permanent(
                    "reserved transport header in customHeaders",
                ));
            }
            let text = hval
                .as_str()
                .ok_or_else(|| DriverError::permanent("customHeaders values must be strings"))?;
            if text.chars().any(char::is_control) {
                return Err(DriverError::permanent(
                    "customHeaders values must not contain control characters",
                ));
            }
            let value = HeaderValue::from_str(text)
                .map_err(|_| DriverError::permanent("invalid header value in customHeaders"))?;
            host_header_names.insert(name.clone());
            merged.retain(|(existing, _)| *existing != name);
            merged.push((name, value));
        }
    }

    for (hname, hval) in override_headers {
        let name = HeaderName::from_bytes(hname.as_bytes())
            .map_err(|_| DriverError::permanent("invalid header name in customHeaders"))?;
        if is_forbidden_tool_header(name.as_str()) {
            return Err(DriverError::permanent(format!(
                "security-sensitive header `{}` is forbidden in customHeaders",
                name.as_str()
            )));
        }
        if host_header_names.contains(&name) {
            return Err(DriverError::permanent(format!(
                "tool customHeaders cannot override host-configured header `{}`",
                name.as_str()
            )));
        }
        let text = hval
            .as_str()
            .ok_or_else(|| DriverError::permanent("customHeaders values must be strings"))?;
        if text.chars().any(char::is_control) {
            return Err(DriverError::permanent(
                "customHeaders values must not contain control characters",
            ));
        }
        let value = HeaderValue::from_str(text)
            .map_err(|_| DriverError::permanent("invalid header value in customHeaders"))?;
        merged.retain(|(existing, _)| *existing != name);
        merged.push((name, value));
    }
    Ok(merged)
}

impl CustomDriver {
    /// Creates a [`CustomDriver`] from validated declarative configuration rules.
    #[must_use]
    pub fn from_config(config: CustomDriverConfig) -> Self {
        Self {
            request_transform: config.request_transform.clone(),
            response_transform: config.response_transform.clone(),
            config: Some(config),
        }
    }

    /// Returns a deterministic version identifier for this driver's frozen transform rules.
    #[must_use]
    pub fn protocol_transform_version(&self) -> String {
        let payload = json!({
            "requestTransform": self.request_transform,
            "responseTransform": self.response_transform,
            "config": self.config,
        });
        format!(
            "custom:v2:{}",
            os_core::locks::sha256_hex(payload.to_string().as_bytes())
        )
    }

    fn bind_headers(
        &self,
        http: &HttpClient,
        extensions: &Map<String, Value>,
    ) -> Result<PollBinding, DriverError> {
        let cfg = self.config.as_ref();
        let headers = collect_custom_headers(cfg.map(|c| &c.custom_headers), extensions)?;
        let ordered: std::collections::BTreeMap<_, _> = headers
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_bytes()))
            .collect();
        let base = cfg
            .and_then(|c| c.base.as_deref())
            .unwrap_or_else(|| http.base_url().as_str());
        let identity = json!([self.protocol_transform_version(), base, JOBS_PATH, ordered]);
        let version = format!(
            "custom-route:v2:{}",
            os_core::locks::sha256_hex(identity.to_string().as_bytes())
        );
        let handle = json!({"version":version,"extensions":extensions}).to_string();
        Ok(PollBinding { version, handle })
    }

    fn result_with_transform(
        &self,
        http: &HttpClient,
        wire: &Value,
        existing: Option<&RemoteJob>,
        response_transform: Option<&Transform>,
    ) -> Result<MediaDriverResult, DriverError> {
        let raw_id = id_at(wire, "/job_id");
        let known_id = existing.map(|j| j.id.as_str()).or(raw_id.as_deref());
        let mapped;
        let v = if let Some(transform) = response_transform.or(self.response_transform.as_ref()) {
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
    fn descriptor(&self) -> &DriverDescriptor {
        &metadata::CUSTOM
    }
    fn default_base_url(&self, _: Operation) -> &str {
        "http://127.0.0.1:18982"
    }
    fn protocol_transform_version(&self) -> Option<String> {
        Some(CustomDriver::protocol_transform_version(self))
    }

    fn poll_binding(
        &self,
        http: &HttpClient,
        options: Option<&Value>,
    ) -> Result<Option<PollBinding>, DriverError> {
        let mut opts = options
            .filter(|v| !v.is_null())
            .cloned()
            .unwrap_or_else(|| json!({}));
        let rules = parse_tool_options(&mut opts)?;
        self.bind_headers(http, &rules.custom_headers).map(Some)
    }

    async fn submit(
        &self,
        http: &HttpClient,
        request: &MediaDriverRequest,
    ) -> Result<MediaDriverResult, DriverError> {
        if let Some(raw_opts) = request.args.get("options") {
            reject_forbidden_tool_routing_keys(raw_opts)?;
        }
        if let Some(raw_provider_opts) = request.args.get("providerOptions") {
            reject_forbidden_tool_routing_keys(raw_provider_opts)?;
        }
        let mut options = request.options("custom")?;
        let tool_rules = parse_tool_options(&mut options)?;
        let (allow_private_http, allow_no_key, effective_base, host_headers) =
            if let Some(cfg) = self.config.as_ref() {
                (
                    cfg.allow_private_http,
                    cfg.allow_no_key,
                    cfg.base.as_deref(),
                    Some(&cfg.custom_headers),
                )
            } else {
                (false, false, None, None)
            };
        let extra_headers = collect_custom_headers(host_headers, &tool_rules.custom_headers)?;
        let effective_target = effective_base.unwrap_or_else(|| http.base_url().as_str());
        if !http.has_credentials() {
            if !allow_no_key {
                return Err(DriverError::permanent(
                    "custom driver requires credentials unless allowNoKey is enabled",
                ));
            }
            if !HttpClient::is_loopback_url(effective_target) {
                return Err(DriverError::permanent(
                    "allowNoKey is only permitted for loopback endpoints",
                ));
            }
        }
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
        match request.operation {
            Operation::Image | Operation::Video => {
                required(&args, "prompt")?;
            }
            Operation::Speech => {
                required(&args, "text")?;
                super::openai_compat::validate_voice_options(&args, false)?;
                if let Some(sample) = args.get("voice").cloned() {
                    let (mime, bytes, text) = super::openai_compat::managed_voice(&sample)?;
                    if let Some(obj) = args.as_object_mut() {
                        obj.remove("voice");
                    }
                    args["references"] = json!([{"audio_base64":crate::base64_util::encode(&bytes),"transcript":text,"mime":mime}]);
                }
            }
            Operation::TranscribeAudio => {}
        }
        if let Some(model) = &request.model {
            args["model"] = model.clone().into();
        }
        if let Some(mapping) = self.request_transform.as_ref() {
            args = mapping
                .apply(&args)
                .map_err(|e| DriverError::permanent(e.to_string()))?;
            if !args.is_object() {
                return Err(DriverError::permanent(
                    "gateway argument mapping must produce an object",
                ));
            }
        }
        let overridden_http = http
            .custom_override(effective_base, allow_private_http)
            .await?;
        let active_http = overridden_http.as_ref().unwrap_or(http);
        let binding = self.bind_headers(http, &tool_rules.custom_headers)?;
        let response = active_http
            .submit_with_headers(
                JOBS_PATH,
                Auth::Bearer,
                &json!({"tool":request.operation,"arguments":args}),
                &extra_headers,
            )
            .await?;
        let mut result = self.result_with_transform(active_http, &response, None, None)?;
        if result.remote_job_id.is_some() {
            result.handle = Some(binding.handle);
        }
        Ok(result)
    }

    async fn poll(
        &self,
        http: &HttpClient,
        job: &RemoteJob,
    ) -> Result<MediaDriverResult, DriverError> {
        let pinned: Value = serde_json::from_str(&job.handle).map_err(|_| {
            DriverError::ambiguous("missing frozen gateway poll context", Some(&job.id))
        })?;
        let extensions = pinned["extensions"]
            .as_object()
            .ok_or_else(|| DriverError::ambiguous("invalid gateway poll context", Some(&job.id)))?;
        let binding = self
            .bind_headers(http, extensions)
            .map_err(|e| e.with_job(&job.id))?;
        if Some(binding.version.as_str()) != pinned["version"].as_str() {
            return Err(DriverError::ambiguous(
                "gateway poll routing configuration changed",
                Some(&job.id),
            ));
        }
        let cfg = self.config.as_ref();
        let allow_private_http = cfg.is_some_and(|c| c.allow_private_http);
        let allow_no_key = cfg.is_some_and(|c| c.allow_no_key);
        let effective_base = cfg.and_then(|c| c.base.as_deref());
        let extra_headers = collect_custom_headers(cfg.map(|c| &c.custom_headers), extensions)
            .map_err(|e| e.with_job(&job.id))?;
        let effective_target = effective_base.unwrap_or_else(|| http.base_url().as_str());
        if !http.has_credentials() {
            if !allow_no_key {
                return Err(DriverError::permanent(
                    "custom driver requires credentials unless allowNoKey is enabled",
                )
                .with_job(&job.id));
            }
            if !HttpClient::is_loopback_url(effective_target) {
                return Err(DriverError::permanent(
                    "allowNoKey is only permitted for loopback endpoints",
                )
                .with_job(&job.id));
            }
        }
        let overridden_http = http
            .custom_override(effective_base, allow_private_http)
            .await
            .map_err(|e| e.with_job(&job.id))?;
        let active_http = overridden_http.as_ref().unwrap_or(http);
        let mut url = active_http.append(JOBS_PATH, &[&job.id])?;
        url.query_pairs_mut().append_pair("wait_seconds", "0");
        let v = active_http
            .poll_with_headers(url, Auth::Bearer, &job.id, &extra_headers)
            .await?;
        let mut result = self.result_with_transform(active_http, &v, Some(job), None)?;
        result.handle = Some(job.handle.clone());
        Ok(result)
    }
}
