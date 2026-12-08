//! A client belongs to one provider account and one origin. Only the initial POST
//! can return a pre-write retry. Every GET for an accepted job carries its ID.
use crate::types::{DriverError, MediaDriverResult, RemoteJob};
use os_core::{
    OsError, RedactionDfa,
    net::{
        OutboundPolicy, ProxyPolicy, ValidatedTarget, is_localhost_hostname, parse_outbound_url,
        validate_ip, validate_outbound_url,
    },
};
use reqwest::{
    Client, Method, RequestBuilder, Url,
    header::{HeaderName, HeaderValue},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{fmt, future::Future, net::IpAddr, str::FromStr, time::Duration};
use zeroize::{Zeroize, Zeroizing};

#[derive(Default)]
pub struct Credentials {
    key: Zeroizing<String>,
    headers: Vec<(HeaderName, Zeroizing<String>)>,
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Credentials([REDACTED])")
    }
}

impl Credentials {
    pub fn bearer(key: Zeroizing<String>) -> Self {
        Self {
            key,
            ..Self::default()
        }
    }

    /// Values can be passed directly from os_core::CredentialVault::resolve.
    pub fn with_header(
        mut self,
        name: &str,
        value: Zeroizing<String>,
    ) -> Result<Self, DriverError> {
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| DriverError::permanent("invalid credential header name"))?;
        if matches!(
            name.as_str(),
            "host" | "content-length" | "transfer-encoding" | "connection" | "proxy-authorization"
        ) {
            return Err(DriverError::permanent("reserved transport header"));
        }
        sensitive(&value)?;
        self.headers.retain(|(n, _)| n != name);
        self.headers.push((name, value));
        Ok(self)
    }

    pub fn redact(&self, input: &str) -> String {
        let mut literals = vec![self.key.clone()];
        for (name, value) in &self.headers {
            literals.push(value.clone());
            if name == "authorization"
                && let Some((_, token)) = value.split_once(' ')
            {
                literals.push(Zeroizing::new(token.trim().to_owned()));
            }
        }
        let mut dfa = RedactionDfa::new(literals);
        let mut text = dfa.push_chunk(input);
        text.push_str(&dfa.flush());
        text
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.key.is_empty() && self.headers.is_empty()
    }

    fn clone_internal(&self) -> Self {
        Self {
            key: self.key.clone(),
            headers: self.headers.clone(),
        }
    }
}

impl Zeroize for Credentials {
    fn zeroize(&mut self) {
        self.key.zeroize();
        for (_, value) in &mut self.headers {
            value.zeroize();
        }
        self.headers.clear();
    }
}

// Each owned secret is Zeroizing, including replaced and removed header values.
impl zeroize::ZeroizeOnDrop for Credentials {}

#[derive(Debug, Clone)]
pub struct HttpConfig {
    pub connect_timeout: Duration,
    pub request_timeout: Duration,
    pub poll_interval: Duration,
    pub poll_timeout: Duration,
    pub max_poll_attempts: usize,
    pub max_response_bytes: usize,
    pub allow_private_http: bool,
    pub allow_local_test_endpoint: bool,
    pub proxy_policy: ProxyPolicy,
}

impl Default for HttpConfig {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(10),
            request_timeout: Duration::from_secs(120),
            poll_interval: Duration::from_secs(2),
            poll_timeout: Duration::from_secs(600),
            max_poll_attempts: 120,
            max_response_bytes: 32 * 1024 * 1024,
            allow_private_http: false,
            allow_local_test_endpoint: false,
            proxy_policy: ProxyPolicy::Disabled,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Auth {
    Bearer,
    FalKey,
    ApiKey,
}

#[derive(Clone, Copy)]
pub(crate) enum Phase<'a> {
    Submit,
    Poll(&'a str),
}

impl Phase<'_> {
    /// Preserve the provider job ID when polling fails so reconciliation can identify the charge.
    fn uncertain(self, message: &str) -> DriverError {
        DriverError::ambiguous(
            message,
            match self {
                Self::Submit => None,
                Self::Poll(id) => Some(id),
            },
        )
    }
}

fn sensitive(value: &str) -> Result<HeaderValue, DriverError> {
    let mut header = HeaderValue::from_str(value)
        .map_err(|_| DriverError::permanent("invalid credential header value"))?;
    header.set_sensitive(true);
    Ok(header)
}

#[derive(Debug)]
pub struct HttpClient {
    base: Url,
    client: Client,
    credentials: Credentials,
    config: HttpConfig,
    dns_pinned: bool,
    #[cfg(test)]
    connect_fault: Option<String>,
    pub(crate) provider: ProviderSettings,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProviderSettings {
    /// Resolved OpenAPI/Cog input schema for this model, if supplied by discovery.
    pub input_schema: Option<Value>,
    pub prefer_wait_seconds: u8,
    pub voice_clone_protocol: VoiceCloneProtocol,
    pub voice_clone_encoding: VoiceCloneEncoding,
    pub organization: Option<String>,
    pub site_url: Option<String>,
    pub app_name: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceCloneProtocol {
    #[default]
    References,
    ReferenceAudio,
    PromptAudio,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum VoiceCloneEncoding {
    #[default]
    DataUri,
    Base64,
}

pub(crate) struct Payload {
    pub bytes: Vec<u8>,
    pub mime: Option<String>,
}

async fn read_bounded(
    response: &mut reqwest::Response,
    max: usize,
) -> Result<Vec<u8>, &'static str> {
    if response.content_length().is_some_and(|n| n > max as u64) {
        return Err("response exceeds byte limit");
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "incomplete HTTP response")?
    {
        if chunk.len() > max - bytes.len() {
            return Err("response exceeds byte limit");
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

mod network;
use network::*;
mod transport;

fn content_type_mime(response: &reqwest::Response) -> Option<String> {
    response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(';').next())
        .map(|s| s.trim().to_ascii_lowercase())
}

impl HttpClient {
    /// The base includes the provider's API prefix, e.g. /v1 for OpenAI.
    pub fn new(
        base_url: &str,
        credentials: Credentials,
        config: HttpConfig,
    ) -> Result<Self, DriverError> {
        Self::with_builder(base_url, credentials, config, Client::builder())
    }

    /// Validates, resolves DNS once, pins resolved addresses, and constructs an [`HttpClient`].
    ///
    /// # Errors
    /// Returns [`DriverError`] if `base_url` fails `TrustedProviderApi` validation or DNS resolution.
    pub async fn new_async(
        base_url: &str,
        credentials: Credentials,
        config: HttpConfig,
    ) -> Result<Self, DriverError> {
        validate_http_config(&config)?;
        let policy = OutboundPolicy::TrustedProviderApi {
            allow_local_test_endpoint: config.allow_local_test_endpoint,
        };
        let (base, target, _loopback) = resolve_and_pin_target(
            base_url,
            false,
            policy,
            config.allow_private_http,
            "invalid provider base URL",
            "invalid or insecure provider base URL",
        )
        .await?;
        let base_host = base.host_str().unwrap_or("");
        let client = build_reqwest_client(
            Client::builder(),
            &config,
            Some((&target, base_host)),
            "could not initialize HTTP client",
        )?;
        Ok(Self {
            base,
            client,
            credentials,
            config,
            dns_pinned: true,
            #[cfg(test)]
            connect_fault: None,
            provider: ProviderSettings::default(),
        })
    }

    pub(crate) fn with_builder(
        base_url: &str,
        credentials: Credentials,
        config: HttpConfig,
        builder: reqwest::ClientBuilder,
    ) -> Result<Self, DriverError> {
        validate_http_config(&config)?;
        let policy = OutboundPolicy::TrustedProviderApi {
            allow_local_test_endpoint: config.allow_local_test_endpoint,
        };
        let (base, _, ip, _loopback) = check_url_syntax_and_scheme(
            base_url,
            false,
            policy,
            config.allow_private_http,
            "invalid provider base URL",
            "invalid or insecure provider base URL",
        )?;
        let client =
            build_reqwest_client(builder, &config, None, "could not initialize HTTP client")?;
        Ok(Self {
            base,
            client,
            credentials,
            config,
            dns_pinned: ip.is_some(),
            #[cfg(test)]
            connect_fault: None,
            provider: ProviderSettings::default(),
        })
    }

    #[cfg(test)]
    pub(crate) fn with_connect_fault(mut self, message: impl Into<String>) -> Self {
        self.connect_fault = Some(message.into());
        self
    }

    pub fn redact(&self, input: &str) -> String {
        self.credentials.redact(input)
    }

    pub(crate) fn has_credentials(&self) -> bool {
        !self.credentials.is_empty()
    }

    pub(crate) fn base_url(&self) -> &Url {
        &self.base
    }

    pub(crate) fn is_loopback_url(raw: &str) -> bool {
        let Ok(parsed) = parse_outbound_url(raw) else {
            return false;
        };
        is_localhost_hostname(&parsed.host)
            || IpAddr::from_str(&parsed.host).is_ok_and(|ip| ip.is_loopback())
    }

    pub(crate) async fn custom_override(
        &self,
        base_override: Option<&str>,
        allow_private_http: bool,
    ) -> Result<Option<Self>, DriverError> {
        if allow_private_http && !self.config.allow_private_http {
            return Err(DriverError::permanent(
                "cannot escalate allow_private_http from driver configuration",
            ));
        }
        let Some(target_url) = base_override else {
            return Ok(None);
        };
        let base_parsed = parse_outbound_url(self.base.as_str())
            .map_err(|_| DriverError::permanent("invalid provider base URL"))?;
        let target_parsed = parse_outbound_url(target_url)
            .map_err(|_| DriverError::permanent("invalid provider base URL"))?;
        if !target_parsed.same_origin(&base_parsed) && self.has_credentials() {
            return Err(DriverError::permanent(
                "cross-origin rebind with credentials is forbidden",
            ));
        }
        let policy = OutboundPolicy::TrustedProviderApi {
            allow_local_test_endpoint: self.config.allow_local_test_endpoint,
        };
        let (parsed, _, _, _) = check_url_syntax_and_scheme(
            target_url,
            false,
            policy,
            self.config.allow_private_http,
            "invalid provider base URL",
            "invalid or insecure provider base URL",
        )?;
        if target_parsed.same_origin(&base_parsed) {
            return Ok(Some(Self {
                base: parsed,
                client: self.client.clone(),
                credentials: self.credentials.clone_internal(),
                config: self.config.clone(),
                dns_pinned: self.dns_pinned,
                #[cfg(test)]
                connect_fault: self.connect_fault.clone(),
                provider: self.provider.clone(),
            }));
        }
        let mut client = Self::new_async(
            target_url,
            self.credentials.clone_internal(),
            self.config.clone(),
        )
        .await?;
        client.provider = self.provider.clone();
        Ok(Some(client))
    }

    /// Submit JSON to this account. Each element is an unescaped path segment.
    pub async fn submit_json(&self, segments: &[&str], body: &Value) -> Result<Value, DriverError> {
        let url = self.append("", segments)?;
        let request = self.request(Method::POST, url, Auth::Bearer)?.json(body);
        self.json(request, Phase::Submit).await
    }

    /// Read JSON for an already submitted job, preserving its ID on transport errors.
    pub async fn poll_job_json(
        &self,
        segments: &[&str],
        job: &RemoteJob,
    ) -> Result<Value, DriverError> {
        let url = self.append("", segments).map_err(|e| e.with_job(&job.id))?;
        self.poll(url, Auth::Bearer, &job.id).await
    }

    // path is a protocol constant. Variable IDs are appended as individual URL segments.
    pub(crate) fn endpoint(&self, path: &str) -> Url {
        let mut url = self.base.clone();
        let mut segments = url
            .path_segments_mut()
            .expect("HTTP base has path segments");
        segments
            .pop_if_empty()
            .extend(path.split('/').filter(|s| !s.is_empty()));
        drop(segments);
        url
    }

    pub(crate) fn append(&self, path: &str, segments: &[&str]) -> Result<Url, DriverError> {
        if segments
            .iter()
            .any(|s| s.is_empty() || matches!(*s, "." | ".."))
        {
            return Err(DriverError::permanent("invalid empty or dot path segment"));
        }
        let mut url = self.endpoint(path);
        url.path_segments_mut()
            .map_err(|_| DriverError::permanent("provider base URL cannot accept path segments"))?
            .pop_if_empty()
            .extend(segments);
        Ok(url)
    }

    pub(crate) fn same_origin(&self, url: &Url) -> bool {
        if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
            return false;
        }
        let Ok(base_parsed) = parse_outbound_url(self.base.as_str()) else {
            return false;
        };
        let Ok(url_parsed) = parse_outbound_url(url.as_str()) else {
            return false;
        };
        base_parsed.same_origin(&url_parsed)
    }

    pub(crate) fn request(
        &self,
        method: Method,
        url: Url,
        auth: Auth,
    ) -> Result<RequestBuilder, DriverError> {
        self.request_with_headers(method, url, auth, &[])
    }

    pub(crate) fn request_with_headers(
        &self,
        method: Method,
        url: Url,
        auth: Auth,
        extra_headers: &[(HeaderName, HeaderValue)],
    ) -> Result<RequestBuilder, DriverError> {
        if !self.same_origin(&url) {
            return Err(DriverError::permanent("credential origin mismatch"));
        }
        let mut headers = reqwest::header::HeaderMap::new();
        for (name, value) in extra_headers {
            headers.insert(name.clone(), value.clone());
        }
        for (name, value) in &self.credentials.headers {
            headers.insert(name.clone(), sensitive(value)?);
        }
        for (name, value) in [
            ("openai-organization", &self.provider.organization),
            ("http-referer", &self.provider.site_url),
            ("x-title", &self.provider.app_name),
        ] {
            if let Some(value) = value {
                headers.insert(name, sensitive(value)?);
            }
        }
        if !self.credentials.key.is_empty() {
            let (name, prefix) = match auth {
                Auth::Bearer => ("authorization", "Bearer "),
                Auth::FalKey => ("authorization", "Key "),
                Auth::ApiKey => ("x-api-key", ""),
            };
            let mut value = Zeroizing::new(String::with_capacity(
                prefix.len() + self.credentials.key.len(),
            ));
            value.push_str(prefix);
            value.push_str(&self.credentials.key);
            headers.insert(name, sensitive(&value)?);
        }
        Ok(self.client.request(method, url).headers(headers))
    }

    pub(crate) async fn submit(
        &self,
        path: &str,
        auth: Auth,
        body: &Value,
    ) -> Result<Value, DriverError> {
        self.submit_with_headers(path, auth, body, &[]).await
    }

    pub(crate) async fn submit_with_headers(
        &self,
        path: &str,
        auth: Auth,
        body: &Value,
        extra_headers: &[(HeaderName, HeaderValue)],
    ) -> Result<Value, DriverError> {
        let request = self
            .request_with_headers(Method::POST, self.endpoint(path), auth, extra_headers)?
            .json(body);
        self.json(request, Phase::Submit).await
    }

    pub(crate) async fn poll(&self, url: Url, auth: Auth, id: &str) -> Result<Value, DriverError> {
        self.poll_with_headers(url, auth, id, &[]).await
    }

    pub(crate) async fn poll_with_headers(
        &self,
        url: Url,
        auth: Auth,
        id: &str,
        extra_headers: &[(HeaderName, HeaderValue)],
    ) -> Result<Value, DriverError> {
        let request = self
            .request_with_headers(Method::GET, url, auth, extra_headers)
            .map_err(|e| e.with_job(id))?;
        self.json(request, Phase::Poll(id))
            .await
            .map_err(|e| e.with_job(id))
    }

    pub(crate) async fn json(
        &self,
        request: RequestBuilder,
        phase: Phase<'_>,
    ) -> Result<Value, DriverError> {
        let payload = self.send(request, phase).await?;
        let bytes = payload
            .bytes
            .strip_prefix(&[0xef, 0xbb, 0xbf])
            .unwrap_or(&payload.bytes);
        serde_json::from_slice(bytes)
            .map_err(|_| phase.uncertain("malformed JSON success response"))
    }
}

#[cfg(test)]
mod tests;
