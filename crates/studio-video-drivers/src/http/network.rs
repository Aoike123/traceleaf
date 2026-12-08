//! Provider and asset URL validation and DNS pinning.

use super::*;

pub(super) fn validate_http_config(config: &HttpConfig) -> Result<(), DriverError> {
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

pub(super) fn map_outbound_err(err: OsError, is_download: bool) -> DriverError {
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

pub(super) fn is_private_ip(ip: IpAddr) -> bool {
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

pub(super) fn validate_api_ip(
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

pub(super) fn check_url_syntax_and_scheme(
    raw: &str,
    allow_query: bool,
    policy: OutboundPolicy,
    allow_private_http: bool,
    invalid_msg: &str,
    insecure_msg: &str,
) -> Result<(Url, os_core::net::ParsedOutboundUrl, Option<IpAddr>, bool), DriverError> {
    let mut url = Url::parse(raw).map_err(|_| DriverError::permanent(invalid_msg))?;
    if !url.username().is_empty()
        || url.password().is_some()
        || (!allow_query && url.query().is_some())
        || url.fragment().is_some()
    {
        return Err(DriverError::permanent(insecure_msg));
    }
    let parsed = parse_outbound_url(raw).map_err(|_| DriverError::permanent(invalid_msg))?;
    let canonical_url_host = if parsed.host.contains(':') {
        format!("[{}]", parsed.host)
    } else {
        parsed.host.clone()
    };
    url.set_host(Some(&canonical_url_host))
        .map_err(|_| DriverError::permanent(invalid_msg))?;
    let ip = parsed.host.parse::<IpAddr>().ok();
    let loopback = is_localhost_hostname(&parsed.host) || ip.is_some_and(|v| v.is_loopback());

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

pub(super) async fn resolve_and_pin_target(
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

pub(super) fn build_reqwest_client(
    builder: reqwest::ClientBuilder,
    config: &HttpConfig,
    pin: Option<(&ValidatedTarget, &str)>,
    init_err_msg: &str,
) -> Result<Client, DriverError> {
    let mut builder = builder
        .connect_timeout(config.connect_timeout)
        .timeout(config.request_timeout)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never());
    if let Some((target, expected_host)) = pin {
        let addrs = target
            .pin_addrs_for_host(expected_host)
            .ok_or_else(|| DriverError::permanent("missing pinned DNS target for outbound host"))?;
        builder = builder.resolve_to_addrs(target.canonical_host(), addrs);
    }
    if config.proxy_policy.is_no_proxy() {
        builder = builder.no_proxy();
    }
    builder
        .build()
        .map_err(|_| DriverError::permanent(init_err_msg))
}

/// Builds an isolated direct-only, DNS-pinned client for untrusted CDN downloads.
///
/// Always calls `.no_proxy()` even when [`ProxyPolicy::System`] is configured so
/// system HTTP(S) `CONNECT` proxies can never override local DNS IP validation.
pub(super) fn build_asset_download_client(
    builder: reqwest::ClientBuilder,
    config: &HttpConfig,
    target: &ValidatedTarget,
    expected_host: &str,
    init_err_msg: &str,
) -> Result<Client, DriverError> {
    let addrs = target
        .pin_addrs_for_host(expected_host)
        .ok_or_else(|| DriverError::permanent("missing pinned DNS target for outbound host"))?;
    builder
        .no_proxy()
        .connect_timeout(config.connect_timeout)
        .timeout(config.request_timeout)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .resolve_to_addrs(target.canonical_host(), addrs)
        .build()
        .map_err(|_| DriverError::permanent(init_err_msg))
}
