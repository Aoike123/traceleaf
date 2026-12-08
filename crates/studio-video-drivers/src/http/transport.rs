//! HTTP execution, response classification, and bounded downloads.

use super::*;

impl HttpClient {
    pub(crate) async fn send(
        &self,
        request: RequestBuilder,
        phase: Phase<'_>,
    ) -> Result<Payload, DriverError> {
        let mut request = request
            .build()
            .map_err(|_| DriverError::permanent("invalid HTTP request"))?;
        if let Ok(parsed) = parse_outbound_url(request.url().as_str()) {
            let canonical_host = if parsed.host.contains(':') {
                format!("[{}]", parsed.host)
            } else {
                parsed.host
            };
            let _ = request.url_mut().set_host(Some(&canonical_host));
        }
        #[cfg(test)]
        if let Some(message) = &self.connect_fault {
            return Err(if matches!(phase, Phase::Submit) {
                DriverError::Retryable {
                    message: message.clone(),
                }
            } else {
                phase.uncertain(message)
            });
        }
        let mut response = if self.dns_pinned {
            self.client.execute(request).await
        } else {
            let policy = OutboundPolicy::TrustedProviderApi {
                allow_local_test_endpoint: self.config.allow_local_test_endpoint,
            };
            let (pinned_base, target, _loopback) = resolve_and_pin_target(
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
            let host_key = request
                .url()
                .host_str()
                .or_else(|| pinned_base.host_str())
                .unwrap_or("");
            let pinned_client = build_reqwest_client(
                Client::builder(),
                &self.config,
                Some((&target, host_key)),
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
            let body = read_bounded(&mut response, self.config.max_response_bytes.min(8192))
                .await
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .unwrap_or(Value::Null);
            if let Some(detail) = [
                "/error/message",
                "/message",
                "/error",
                "/detail",
                "/base_resp/status_msg",
            ]
            .iter()
            .find_map(|p| body.pointer(p).and_then(Value::as_str))
            {
                message.push_str(" — ");
                message.extend(
                    self.redact(detail)
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(300),
                );
            }
            if matches!(phase, Phase::Submit) {
                let id = [
                    "/job_id",
                    "/remote_job_id",
                    "/id",
                    "/task_id",
                    "/request_id",
                    "/error/job_id",
                    "/submission/job_id",
                    "/data/task_id",
                    "/output/task_id",
                ]
                .iter()
                .find_map(|p| {
                    body.pointer(p)
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                });
                // A status or a free-text message carries no billing evidence. A receipt
                // must explicitly deny both acceptance and billing and carry no job ID.
                if status.is_client_error() && id.is_none() && confirmed_unbilled_receipt(&body) {
                    return Err(DriverError::ConfirmedRejected { message });
                }
                return Err(DriverError::ambiguous(message, id));
            }
            return Err(phase.uncertain(&message));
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
        Self::probe_with_client(&http).await
    }

    pub(crate) async fn probe_with_client(http: &Self) -> Result<(u16, String), DriverError> {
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

    pub(super) async fn download_with_client(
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
    /// link-local, CG-NAT, ULA, and non-HTTPS schemes), pins resolved DNS addresses at the
    /// socket layer, and forces direct `.no_proxy()` transport even when [`ProxyPolicy::System`]
    /// is configured.
    ///
    /// # Errors
    /// Returns [`DriverError`] if `url` is unsafe, exceeds `max_response_bytes`, or fails transfer.
    pub async fn download_asset_url(
        url: &str,
        config: &HttpConfig,
    ) -> Result<(Option<String>, Vec<u8>), DriverError> {
        Self::download_asset_url_with_builder(url, config, Client::builder()).await
    }

    pub(crate) async fn download_asset_url_with_builder(
        url: &str,
        config: &HttpConfig,
        builder: reqwest::ClientBuilder,
    ) -> Result<(Option<String>, Vec<u8>), DriverError> {
        validate_http_config(config)?;
        let (parsed, target, _loopback) = resolve_and_pin_target(
            url,
            true,
            OutboundPolicy::AssetCdnDownload,
            false,
            "invalid asset download URL",
            "invalid or insecure asset download URL",
        )
        .await?;
        let host_key = parsed.host_str().unwrap_or("");
        let client = build_asset_download_client(
            builder,
            config,
            &target,
            host_key,
            "could not initialize download HTTP client",
        )?;
        Self::download_with_client(&client, parsed, config).await
    }
}

fn confirmed_unbilled_receipt(body: &Value) -> bool {
    // An unfamiliar field could carry a provider-specific job handle or a conflicting
    // acceptance state. Only this explicit receipt releases a paid dispatch slot.
    body.get("submission") == Some(&serde_json::json!({"accepted":false,"billed":false}))
        && body.as_object().is_some_and(|fields| {
            fields.iter().all(|(name, value)| match name.as_str() {
                "submission" => true,
                "message" | "detail" => value.is_string(),
                "job_id" | "remote_job_id" => value.is_null(),
                _ => false,
            })
        })
}
