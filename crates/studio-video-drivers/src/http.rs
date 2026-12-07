//! A client belongs to one provider account and one origin. Only the initial POST
//! can return a pre-write retry. Every GET for an accepted job carries its ID.
use crate::types::{DriverError, MediaDriverResult, RemoteJob};
use os_core::{
    OsError, RedactionDfa,
    net::{
        OutboundPolicy, ValidatedTarget, parse_outbound_url, validate_ip, validate_outbound_url,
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

fn validate_http_config(config: &HttpConfig) -> Result<(), DriverError> {
    if config.max_poll_attempts == 0
        || config.max_response_bytes == 0
        || config.poll_timeout.is_zero()
        || config.request_timeout.is_zero()
        || config.connect_timeout.is_zero()
    {
        return Err(DriverError::permanent(
            "timeouts and limits must be positive",
        ));
    }
    Ok(())
}

fn map_outbound_err(err: OsError, is_download: bool) -> DriverError {
    match err {
        OsError::Unauthorized(msg) | OsError::InvalidArgument(msg) => DriverError::permanent(msg),
        OsError::Storage(msg) => {
            if is_download {
                DriverError::ambiguous(msg, None)
            } else {
                DriverError::Retryable { message: msg }
            }
        }
        other => DriverError::permanent(other.to_string()),
    }
}

fn is_localhost_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost") || host.to_ascii_lowercase().ends_with(".localhost")
}

fn is_private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private(),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                mapped.is_private()
            } else {
                (v6.segments()[0] & 0xfe00) == 0xfc00
            }
        }
    }
}

fn validate_api_ip(
    ip: IpAddr,
    allow_local_test_endpoint: bool,
    allow_private_http: bool,
    insecure_msg: &str,
) -> Result<(), DriverError> {
    if allow_private_http && (ip.is_loopback() || is_private_ip(ip)) {
        return Ok(());
    }
    let policy = OutboundPolicy::TrustedProviderApi {
        allow_local_test_endpoint: allow_local_test_endpoint || allow_private_http,
    };
    validate_ip(ip, policy).map_err(|_| DriverError::permanent(insecure_msg))
}

fn check_url_syntax_and_scheme(
    raw: &str,
    allow_query: bool,
    policy: OutboundPolicy,
    allow_private_http: bool,
    invalid_msg: &str,
    insecure_msg: &str,
) -> Result<(Url, os_core::net::ParsedOutboundUrl, Option<IpAddr>, bool), DriverError> {
    let url = Url::parse(raw).map_err(|_| DriverError::permanent(invalid_msg))?;
    if !url.username().is_empty()
        || url.password().is_some()
        || (!allow_query && url.query().is_some())
        || url.fragment().is_some()
    {
        return Err(DriverError::permanent(insecure_msg));
    }
    let parsed = parse_outbound_url(raw).map_err(|_| DriverError::permanent(invalid_msg))?;
    let ip = parsed.host.parse::<IpAddr>().ok();
    let loopback = is_localhost_host(&parsed.host) || ip.is_some_and(|v| v.is_loopback());

    match policy {
        OutboundPolicy::AssetCdnDownload => {
            if parsed.scheme != "https" || loopback {
                return Err(DriverError::permanent(insecure_msg));
            }
            if let Some(ip_addr) = ip {
                validate_ip(ip_addr, policy).map_err(|_| DriverError::permanent(insecure_msg))?;
            }
        }
        OutboundPolicy::TrustedProviderApi {
            allow_local_test_endpoint,
        } => {
            let allow_loopback = allow_local_test_endpoint || allow_private_http;
            if loopback && !allow_loopback {
                return Err(DriverError::permanent(insecure_msg));
            }
            let private = ip.is_some_and(is_private_ip);
            let scheme_ok = parsed.scheme == "https"
                || (parsed.scheme == "http"
                    && ((loopback && allow_loopback)
                        || (allow_private_http && (private || ip.is_none()))));
            if !scheme_ok {
                return Err(DriverError::permanent(insecure_msg));
            }
            if let Some(ip_addr) = ip {
                validate_api_ip(
                    ip_addr,
                    allow_local_test_endpoint,
                    allow_private_http,
                    insecure_msg,
                )?;
            }
        }
    }

    Ok((url, parsed, ip, loopback))
}

async fn resolve_and_pin_target(
    raw: &str,
    allow_query: bool,
    policy: OutboundPolicy,
    allow_private_http: bool,
    invalid_msg: &str,
    insecure_msg: &str,
) -> Result<(Url, ValidatedTarget, bool), DriverError> {
    let is_download = matches!(policy, OutboundPolicy::AssetCdnDownload);
    let (url, parsed, maybe_ip, _) = check_url_syntax_and_scheme(
        raw,
        allow_query,
        policy,
        allow_private_http,
        invalid_msg,
        insecure_msg,
    )?;

    let target = match policy {
        OutboundPolicy::TrustedProviderApi {
            allow_local_test_endpoint,
        } if allow_private_http => {
            if let Some(ip) = maybe_ip {
                validate_api_ip(ip, allow_local_test_endpoint, true, insecure_msg)?;
                ValidatedTarget {
                    host: parsed.host,
                    port: parsed.port,
                    addrs: vec![std::net::SocketAddr::new(ip, parsed.port)],
                }
            } else {
                let resolved: Vec<std::net::SocketAddr> =
                    tokio::net::lookup_host((parsed.host.as_str(), parsed.port))
                        .await
                        .map_err(|err| DriverError::Retryable {
                            message: format!("DNS lookup failed for `{}`: {err}", parsed.host),
                        })?
                        .collect();
                if resolved.is_empty() {
                    return Err(DriverError::permanent(format!(
                        "DNS lookup for `{}` returned no addresses",
                        parsed.host
                    )));
                }
                for addr in &resolved {
                    validate_api_ip(addr.ip(), allow_local_test_endpoint, true, insecure_msg)?;
                }
                ValidatedTarget {
                    host: parsed.host,
                    port: parsed.port,
                    addrs: resolved,
                }
            }
        }
        _ => validate_outbound_url(raw, policy)
            .await
            .map_err(|err| map_outbound_err(err, is_download))?,
    };

    let all_loopback =
        !target.addrs.is_empty() && target.addrs.iter().all(|a| a.ip().is_loopback());
    let all_private =
        !target.addrs.is_empty() && target.addrs.iter().all(|a| is_private_ip(a.ip()));

    match policy {
        OutboundPolicy::AssetCdnDownload => {
            if url.scheme() != "https" || all_loopback {
                return Err(DriverError::permanent(insecure_msg));
            }
        }
        OutboundPolicy::TrustedProviderApi {
            allow_local_test_endpoint,
        } => {
            let allow_loopback = allow_local_test_endpoint || allow_private_http;
            let scheme_ok = url.scheme() == "https"
                || (url.scheme() == "http"
                    && ((allow_loopback && all_loopback)
                        || (allow_private_http && (all_loopback || all_private))));
            if !scheme_ok {
                return Err(DriverError::permanent(insecure_msg));
            }
        }
    }

    Ok((url, target, all_loopback))
}

fn build_reqwest_client(
    builder: reqwest::ClientBuilder,
    config: &HttpConfig,
    loopback: bool,
    pin: Option<&ValidatedTarget>,
    init_err_msg: &str,
) -> Result<Client, DriverError> {
    let mut builder = builder
        .connect_timeout(config.connect_timeout)
        .timeout(config.request_timeout)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never());
    if let Some(target) = pin
        && !target.addrs.is_empty()
    {
        builder = builder.resolve_to_addrs(&target.host, &target.addrs);
    }
    if loopback {
        builder = builder.no_proxy();
    }
    builder
        .build()
        .map_err(|_| DriverError::permanent(init_err_msg))
}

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
        let (base, target, loopback) = resolve_and_pin_target(
            base_url,
            false,
            policy,
            config.allow_private_http,
            "invalid provider base URL",
            "invalid or insecure provider base URL",
        )
        .await?;
        let client = build_reqwest_client(
            Client::builder(),
            &config,
            loopback,
            Some(&target),
            "could not initialize HTTP client",
        )?;
        Ok(Self {
            base,
            client,
            credentials,
            config,
            dns_pinned: true,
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
        let (base, _, ip, loopback) = check_url_syntax_and_scheme(
            base_url,
            false,
            policy,
            config.allow_private_http,
            "invalid provider base URL",
            "invalid or insecure provider base URL",
        )?;
        let client = build_reqwest_client(
            builder,
            &config,
            loopback,
            None,
            "could not initialize HTTP client",
        )?;
        Ok(Self {
            base,
            client,
            credentials,
            config,
            dns_pinned: ip.is_some(),
            provider: ProviderSettings::default(),
        })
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
        is_localhost_host(&parsed.host)
            || IpAddr::from_str(&parsed.host).is_ok_and(|ip| ip.is_loopback())
    }

    pub(crate) async fn custom_override(
        &self,
        base_override: Option<&str>,
        allow_private_http: bool,
    ) -> Result<Option<Self>, DriverError> {
        let effective_allow_private = self.config.allow_private_http || allow_private_http;
        if base_override.is_none() && effective_allow_private == self.config.allow_private_http {
            return Ok(None);
        }
        let mut effective_config = self.config.clone();
        effective_config.allow_private_http = effective_allow_private;
        if effective_allow_private {
            effective_config.allow_local_test_endpoint = true;
        }
        let target_url = base_override.unwrap_or(self.base.as_str());
        let policy = OutboundPolicy::TrustedProviderApi {
            allow_local_test_endpoint: effective_config.allow_local_test_endpoint,
        };
        let (parsed, _, _, _) = check_url_syntax_and_scheme(
            target_url,
            false,
            policy,
            effective_config.allow_private_http,
            "invalid provider base URL",
            "invalid or insecure provider base URL",
        )?;
        if parsed.origin() == self.base.origin() {
            return Ok(Some(Self {
                base: parsed,
                client: self.client.clone(),
                credentials: self.credentials.clone_internal(),
                config: effective_config,
                dns_pinned: self.dns_pinned,
                provider: self.provider.clone(),
            }));
        }
        let mut client = Self::new_async(
            target_url,
            self.credentials.clone_internal(),
            effective_config,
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
        url.origin() == self.base.origin()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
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

    pub(crate) async fn send(
        &self,
        request: RequestBuilder,
        phase: Phase<'_>,
    ) -> Result<Payload, DriverError> {
        let request = request
            .build()
            .map_err(|_| DriverError::permanent("invalid HTTP request"))?;
        let mut response = if self.dns_pinned {
            self.client.execute(request).await
        } else {
            let policy = OutboundPolicy::TrustedProviderApi {
                allow_local_test_endpoint: self.config.allow_local_test_endpoint,
            };
            let (_, target, loopback) = resolve_and_pin_target(
                self.base.as_str(),
                false,
                policy,
                self.config.allow_private_http,
                "invalid provider base URL",
                "invalid or insecure provider base URL",
            )
            .await
            .map_err(|err| match phase {
                Phase::Submit => err,
                Phase::Poll(id) => err.with_job(id),
            })?;
            let pinned_client = build_reqwest_client(
                Client::builder(),
                &self.config,
                loopback,
                Some(&target),
                "could not initialize HTTP client",
            )?;
            pinned_client.execute(request).await
        }
        .map_err(|e| {
            if matches!(phase, Phase::Submit) && e.is_connect() && !e.is_timeout() {
                DriverError::Retryable {
                    message: "connection failed before dispatch".into(),
                }
            } else if e.is_timeout() {
                phase.uncertain("HTTP request timed out")
            } else {
                phase.uncertain("connection lost after dispatch")
            }
        })?;
        let status = response.status();
        if !status.is_success() {
            let mut message = format!("provider returned HTTP {}", status.as_u16());
            // Retain only a recognized error field. A broken error body cannot
            // change the classification of an HTTP status already received.
            if let Ok(bytes) =
                read_bounded(&mut response, self.config.max_response_bytes.min(8192)).await
                && let Ok(value) = serde_json::from_slice::<Value>(&bytes)
                && let Some(detail) = [
                    "/error/message",
                    "/message",
                    "/error",
                    "/detail",
                    "/base_resp/status_msg",
                ]
                .iter()
                .find_map(|p| value.pointer(p).and_then(Value::as_str))
            {
                message.push_str(" — ");
                message.extend(
                    self.redact(detail)
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(300),
                );
            }
            return Err(
                if matches!(phase, Phase::Submit) && status.is_client_error() {
                    DriverError::permanent(message)
                } else {
                    phase.uncertain(&message)
                },
            );
        }
        let mime = content_type_mime(&response);
        let bytes = read_bounded(&mut response, self.config.max_response_bytes)
            .await
            .map_err(|m| phase.uncertain(m))?;
        Ok(Payload { bytes, mime })
    }

    /// Polls only the already accepted job. The deadline includes in-flight requests.
    pub(crate) async fn bounded_poll<F, Fut>(
        &self,
        id: &str,
        mut poll: F,
    ) -> Result<MediaDriverResult, DriverError>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<MediaDriverResult, DriverError>>,
    {
        let run = async {
            for attempt in 0..self.config.max_poll_attempts {
                if attempt > 0 {
                    tokio::time::sleep(self.config.poll_interval).await;
                }
                let result = poll().await.map_err(|error| error.with_job(id))?;
                if result.state.terminal() {
                    return Ok(result);
                }
            }
            Err(DriverError::ambiguous(
                "poll attempt limit reached",
                Some(id),
            ))
        };
        tokio::time::timeout(self.config.poll_timeout, run)
            .await
            .map_err(|_| DriverError::ambiguous("poll deadline reached", Some(id)))?
    }

    /// Performs a non-billable GET health check against `base_url` without leaking credentials.
    ///
    /// # Errors
    /// Returns [`DriverError`] if the URL fails SSRF validation or the probe request fails.
    pub async fn probe_endpoint(
        base_url: &str,
        credentials: Credentials,
        config: HttpConfig,
    ) -> Result<(u16, String), DriverError> {
        let http = Self::new_async(base_url, credentials, config).await?;
        let request = http
            .request(Method::GET, http.base.clone(), Auth::Bearer)?
            .build()
            .map_err(|_| DriverError::permanent("invalid probe HTTP request"))?;
        let response = http.client.execute(request).await.map_err(|e| {
            let msg = http.redact(&e.without_url().to_string());
            DriverError::Retryable { message: msg }
        })?;
        let status = response.status().as_u16();
        let ok_msg = if response.status().is_success() {
            format!("HTTP {status} reachable")
        } else {
            format!("HTTP {status}")
        };
        Ok((status, ok_msg))
    }

    async fn download_with_client(
        client: &Client,
        parsed: Url,
        config: &HttpConfig,
    ) -> Result<(Option<String>, Vec<u8>), DriverError> {
        let mut response = client
            .get(parsed)
            .send()
            .await
            .map_err(|_| DriverError::ambiguous("asset download failed", None))?;
        let status = response.status();
        if !status.is_success() {
            return Err(DriverError::ambiguous(
                format!("asset download returned HTTP {}", status.as_u16()),
                None,
            ));
        }
        let mime = content_type_mime(&response);
        let bytes = read_bounded(&mut response, config.max_response_bytes)
            .await
            .map_err(|m| DriverError::ambiguous(m, None))?;
        if bytes.is_empty() {
            return Err(DriverError::ambiguous(
                "empty asset download response",
                None,
            ));
        }
        Ok((mime, bytes))
    }

    /// Downloads an asset from a validated remote URL using SSRF protections and bounded size.
    ///
    /// Strictly enforces [`OutboundPolicy::AssetCdnDownload`] (denies loopback, RFC1918,
    /// link-local, CG-NAT, ULA, and non-HTTPS schemes) and pins resolved DNS addresses
    /// at the socket layer.
    ///
    /// # Errors
    /// Returns [`DriverError`] if `url` is unsafe, exceeds `max_response_bytes`, or fails transfer.
    pub async fn download_asset_url(
        url: &str,
        config: &HttpConfig,
    ) -> Result<(Option<String>, Vec<u8>), DriverError> {
        validate_http_config(config)?;
        let (parsed, target, loopback) = resolve_and_pin_target(
            url,
            true,
            OutboundPolicy::AssetCdnDownload,
            false,
            "invalid asset download URL",
            "invalid or insecure asset download URL",
        )
        .await?;
        let client = build_reqwest_client(
            Client::builder(),
            config,
            loopback,
            Some(&target),
            "could not initialize download HTTP client",
        )?;
        Self::download_with_client(&client, parsed, config).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_values_are_masked_and_wiped() {
        let mut credentials = Credentials::bearer(Zeroizing::new("a-bare-secret".into()))
            .with_header("x-api-secret", Zeroizing::new("custom-secret".into()))
            .unwrap();
        assert_eq!(
            credentials.redact("a-bare-secret, custom-secret, Bearer third"),
            "****, ****, Bearer ****"
        );
        assert!(!format!("{credentials:?}").contains("secret"));
        assert!(sensitive(&credentials.key).unwrap().is_sensitive());
        credentials.zeroize();
        assert!(credentials.key.is_empty() && credentials.headers.is_empty());
    }

    #[tokio::test]
    async fn probe_endpoint_handles_reachable_status_and_redacts_transport_errors() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = hits.clone();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            hits_srv.fetch_add(1, Ordering::SeqCst);
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf).await;
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await;
        });

        let url = format!("http://127.0.0.1:{}", addr.port());

        // Production default denies loopback before TCP connect.
        let blocked = HttpClient::probe_endpoint(
            &url,
            Credentials::bearer(Zeroizing::new("secret-token".into())),
            HttpConfig::default(),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(blocked, DriverError::Permanent { .. }),
            "{blocked:?}"
        );
        assert_eq!(hits.load(Ordering::SeqCst), 0);

        // Explicit local test opt-in allows loopback probe.
        let local_cfg = HttpConfig {
            allow_local_test_endpoint: true,
            ..HttpConfig::default()
        };
        let (status, msg) = HttpClient::probe_endpoint(
            &url,
            Credentials::bearer(Zeroizing::new("secret-token".into())),
            local_cfg.clone(),
        )
        .await
        .unwrap();
        assert_eq!(status, 200);
        assert_eq!(msg, "HTTP 200 reachable");
        server.await.unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        let closed_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let closed_addr = closed_listener.local_addr().unwrap();
        drop(closed_listener);
        let closed_url = format!("http://127.0.0.1:{}", closed_addr.port());
        let err = HttpClient::probe_endpoint(
            &closed_url,
            Credentials::bearer(Zeroizing::new("secret-token".into())),
            local_cfg,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, DriverError::Retryable { .. }), "{err:?}");
        assert!(!err.to_string().contains("secret-token"));
    }

    #[tokio::test]
    async fn download_asset_url_enforces_ssrf_and_maps_post_submit_failures_to_ambiguous() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let cfg = HttpConfig {
            allow_private_http: true,
            allow_local_test_endpoint: true,
            max_response_bytes: 16,
            ..HttpConfig::default()
        };

        // Even with allow_local_test_endpoint + allow_private_http, AssetCdnDownload strictly denies
        // loopback, RFC1918, link-local, CG-NAT, ULA, and non-HTTPS schemes before TCP connect.
        let canary_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let canary_addr = canary_listener.local_addr().unwrap();
        let canary_hits = Arc::new(AtomicUsize::new(0));
        let canary_hits_srv = canary_hits.clone();
        let canary_server = tokio::spawn(async move {
            while let Ok((_stream, _)) = canary_listener.accept().await {
                canary_hits_srv.fetch_add(1, Ordering::SeqCst);
            }
        });

        let loopback_http = format!("http://127.0.0.1:{}/ssrf.png", canary_addr.port());
        let loopback_https = format!("https://127.0.0.1:{}/ssrf.png", canary_addr.port());
        let localhost_https = format!("https://localhost:{}/ssrf.png", canary_addr.port());
        for unsafe_url in [
            loopback_http.as_str(),
            loopback_https.as_str(),
            localhost_https.as_str(),
            "ftp://cdn.example/a.png",
            "http://public.example/a.png",
            "http://10.0.0.1/a.png",
            "https://10.0.0.1/a.png",
            "https://100.64.0.1/a.png",
            "https://[fc00::1]/a.png",
            "https://[::1]/a.png",
            "http://169.254.169.254/latest/meta-data",
            "https://169.254.169.254/latest/meta-data",
            "https://[::ffff:169.254.169.254]/latest/meta-data",
            "https://user:pass@cdn.example/a.png",
            "https://cdn.example/a.png#frag",
        ] {
            let err = HttpClient::download_asset_url(unsafe_url, &cfg)
                .await
                .unwrap_err();
            assert!(
                matches!(err, DriverError::Permanent { .. }),
                "{unsafe_url}: {err:?}"
            );
            assert!(!err.can_retry_across_accounts());
        }
        assert_eq!(canary_hits.load(Ordering::SeqCst), 0);
        canary_server.abort();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for response in [
                "HTTP/1.1 200 OK\r\nContent-Type: image/png; charset=utf-8\r\nContent-Length: 4\r\nConnection: close\r\n\r\nPNG!",
                "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 3\r\nConnection: close\r\n\r\nerr",
                "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: 32\r\nConnection: close\r\n\r\n0123456789abcdef0123456789abcdef",
            ] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf).await;
                let _ = stream.write_all(response.as_bytes()).await;
            }
        });

        let client = build_reqwest_client(
            Client::builder(),
            &cfg,
            true,
            None,
            "could not initialize test client",
        )
        .unwrap();
        let base = format!("http://127.0.0.1:{}", addr.port());
        let (mime, bytes) = HttpClient::download_with_client(
            &client,
            Url::parse(&format!("{base}/ok.png?token=1")).unwrap(),
            &cfg,
        )
        .await
        .unwrap();
        assert_eq!(mime.as_deref(), Some("image/png"));
        assert_eq!(bytes, b"PNG!");

        for path in ["/err.png", "/empty.png", "/oversize.png"] {
            let err = HttpClient::download_with_client(
                &client,
                Url::parse(&format!("{base}{path}")).unwrap(),
                &cfg,
            )
            .await
            .unwrap_err();
            assert!(
                matches!(
                    err,
                    DriverError::Ambiguous {
                        after_write: true,
                        ..
                    }
                ),
                "{path}: {err:?}"
            );
            assert!(!err.can_retry_across_accounts());
        }

        server.await.unwrap();

        let closed_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let closed_addr = closed_listener.local_addr().unwrap();
        drop(closed_listener);
        let err = HttpClient::download_with_client(
            &client,
            Url::parse(&format!("http://127.0.0.1:{}/down.png", closed_addr.port())).unwrap(),
            &cfg,
        )
        .await
        .unwrap_err();
        assert!(
            matches!(
                err,
                DriverError::Ambiguous {
                    after_write: true,
                    ..
                }
            ),
            "{err:?}"
        );
        assert!(!err.can_retry_across_accounts());
    }
}
