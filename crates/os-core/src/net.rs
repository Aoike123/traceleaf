// Rust guideline compliant 2026-10-09

//! Outbound network policy and SSRF target validation without HTTP client dependencies.

use crate::OsError;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::str::FromStr;

/// Outbound connection policy distinguishing provider APIs from untrusted asset downloads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutboundPolicy {
    /// Trusted provider API endpoints, optionally permitting local test servers.
    TrustedProviderApi {
        /// Allows loopback targets (`127.0.0.0/8`, `::1`, `localhost`) for test doubles.
        allow_local_test_endpoint: bool,
    },
    /// Untrusted asset or CDN downloads; always denies loopback and private address space.
    AssetCdnDownload,
}

/// Validated URL components before DNS resolution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedOutboundUrl {
    /// Canonical lowercase scheme (`http` or `https`).
    pub scheme: String,
    /// Normalized host string without brackets or trailing dot.
    pub host: String,
    /// Explicit or scheme-default TCP port.
    pub port: u16,
}

/// Resolved and policy-verified socket targets ready for address pinning.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidatedTarget {
    /// Normalized hostname or IP string.
    pub host: String,
    /// Target TCP port.
    pub port: u16,
    /// Non-empty list of policy-approved socket addresses.
    pub addrs: Vec<SocketAddr>,
}

/// Parses an outbound HTTP/HTTPS URL without userinfo or control characters.
///
/// # Errors
///
/// Returns [`OsError::InvalidArgument`] if the URL is empty, uses a non-HTTP(S)
/// scheme, contains whitespace/control bytes, embeds userinfo, or has an invalid
/// host or port.
pub fn parse_outbound_url(raw_url: &str) -> Result<ParsedOutboundUrl, OsError> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return Err(OsError::InvalidArgument("outbound URL is empty".into()));
    }
    if trimmed
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(OsError::InvalidArgument(
            "outbound URL contains invalid whitespace or control characters".into(),
        ));
    }

    let Some((raw_scheme, rest)) = trimmed.split_once("://") else {
        return Err(OsError::InvalidArgument(
            "outbound URL must include an http:// or https:// scheme".into(),
        ));
    };
    let scheme = raw_scheme.to_ascii_lowercase();
    let default_port = match scheme.as_str() {
        "https" => 443,
        "http" => 80,
        _ => {
            return Err(OsError::InvalidArgument(format!(
                "unsupported outbound URL scheme `{raw_scheme}`"
            )));
        }
    };

    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() {
        return Err(OsError::InvalidArgument(
            "outbound URL is missing a host".into(),
        ));
    }
    if authority.contains('@') || authority.contains('\\') {
        return Err(OsError::InvalidArgument(
            "outbound URL authority must not contain userinfo or backslashes".into(),
        ));
    }

    let (host, port) = if let Some(after_open) = authority.strip_prefix('[') {
        let Some((ipv6_part, tail)) = after_open.split_once(']') else {
            return Err(OsError::InvalidArgument(
                "outbound URL has an unclosed IPv6 literal".into(),
            ));
        };
        if ipv6_part.contains('%') {
            return Err(OsError::InvalidArgument(
                "outbound URL IPv6 zone identifiers are not permitted".into(),
            ));
        }
        let addr = Ipv6Addr::from_str(ipv6_part).map_err(|_| {
            OsError::InvalidArgument("outbound URL has an invalid IPv6 host".into())
        })?;
        let port = parse_optional_port(tail, default_port)?;
        (addr.to_string(), port)
    } else {
        if authority.contains(']') {
            return Err(OsError::InvalidArgument(
                "outbound URL has a stray closing bracket".into(),
            ));
        }
        let (raw_host, port) = match authority.split_once(':') {
            Some((h, p)) => {
                if p.contains(':') {
                    return Err(OsError::InvalidArgument(
                        "outbound URL has multiple port separators".into(),
                    ));
                }
                let parsed_port = parse_port(p)?;
                (h, parsed_port)
            }
            None => (authority, default_port),
        };
        let normalized_host = raw_host.trim_end_matches('.');
        if normalized_host.is_empty() {
            return Err(OsError::InvalidArgument(
                "outbound URL has an empty host".into(),
            ));
        }
        (normalized_host.to_ascii_lowercase(), port)
    };

    Ok(ParsedOutboundUrl { scheme, host, port })
}

fn parse_optional_port(tail: &str, default_port: u16) -> Result<u16, OsError> {
    if tail.is_empty() {
        Ok(default_port)
    } else if let Some(port_str) = tail.strip_prefix(':') {
        parse_port(port_str)
    } else {
        Err(OsError::InvalidArgument(
            "outbound URL has unexpected trailing authority characters".into(),
        ))
    }
}

fn parse_port(raw: &str) -> Result<u16, OsError> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(OsError::InvalidArgument(
            "outbound URL has an invalid port".into(),
        ));
    }
    let port = raw
        .parse::<u16>()
        .map_err(|_| OsError::InvalidArgument("outbound URL port out of range".into()))?;
    if port == 0 {
        return Err(OsError::InvalidArgument(
            "outbound URL port 0 is not permitted".into(),
        ));
    }
    Ok(port)
}

fn allows_loopback(policy: OutboundPolicy) -> bool {
    matches!(
        policy,
        OutboundPolicy::TrustedProviderApi {
            allow_local_test_endpoint: true
        }
    )
}

fn is_localhost_hostname(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost") || host.to_ascii_lowercase().ends_with(".localhost")
}

/// Validates a resolved IP address against `policy`.
///
/// Rejects RFC1918, link-local (`169.254.0.0/16`, `fe80::/10`), CG-NAT
/// (`100.64.0.0/10`), ULA (`fc00::/7`), IPv4-mapped/compatible IPv6 equivalents,
/// multicast, broadcast, and unspecified addresses. Loopback is permitted only when
/// `policy` is [`OutboundPolicy::TrustedProviderApi`] with
/// `allow_local_test_endpoint: true`.
///
/// # Errors
///
/// Returns [`OsError::Unauthorized`] if the address falls within a blocked range.
pub fn validate_ip(ip: IpAddr, policy: OutboundPolicy) -> Result<(), OsError> {
    match ip {
        IpAddr::V4(v4) => validate_ipv4(v4, policy),
        IpAddr::V6(v6) => validate_ipv6(v6, policy),
    }
}

/// Validates a socket address against `policy`.
///
/// # Errors
///
/// Returns [`OsError::Unauthorized`] if the socket IP is rejected by `policy`.
pub fn validate_socket_addr(addr: SocketAddr, policy: OutboundPolicy) -> Result<(), OsError> {
    validate_ip(addr.ip(), policy)
}

fn validate_ipv4(v4: Ipv4Addr, policy: OutboundPolicy) -> Result<(), OsError> {
    let [a, b, _, _] = v4.octets();
    if v4.is_loopback() {
        if allows_loopback(policy) {
            return Ok(());
        }
        return Err(OsError::Unauthorized(format!(
            "outbound loopback address {v4} is blocked by policy"
        )));
    }
    let is_cgnat = a == 100 && (64..=127).contains(&b);
    let is_reserved_future = a >= 240;
    let is_benchmark = a == 198 && (b == 18 || b == 19);
    let is_ietf_protocol = a == 192 && b == 0 && v4.octets()[2] == 0;
    if a == 0
        || v4.is_private()
        || v4.is_link_local()
        || is_cgnat
        || v4.is_multicast()
        || v4.is_broadcast()
        || is_reserved_future
        || is_benchmark
        || is_ietf_protocol
    {
        return Err(OsError::Unauthorized(format!(
            "outbound non-public IPv4 address {v4} is blocked by policy"
        )));
    }
    Ok(())
}

fn validate_ipv6(v6: Ipv6Addr, policy: OutboundPolicy) -> Result<(), OsError> {
    if v6.is_loopback() {
        if allows_loopback(policy) {
            return Ok(());
        }
        return Err(OsError::Unauthorized(format!(
            "outbound loopback address {v6} is blocked by policy"
        )));
    }
    if v6.is_unspecified() {
        return Err(OsError::Unauthorized(
            "outbound unspecified IPv6 address :: is blocked by policy".into(),
        ));
    }
    if let Some(mapped) = v6.to_ipv4_mapped() {
        return validate_ipv4(mapped, policy);
    }

    let segments = v6.segments();
    // IPv4-compatible IPv6 (::/96, excluding :: and ::1 already checked above).
    if segments[0..6] == [0, 0, 0, 0, 0, 0] {
        let embedded = Ipv4Addr::new(
            (segments[6] >> 8) as u8,
            (segments[6] & 0xff) as u8,
            (segments[7] >> 8) as u8,
            (segments[7] & 0xff) as u8,
        );
        return validate_ipv4(embedded, policy);
    }
    // NAT64 well-known prefix (64:ff9b::/96).
    if segments[0] == 0x0064
        && segments[1] == 0xff9b
        && segments[2] == 0
        && segments[3] == 0
        && segments[4] == 0
        && segments[5] == 0
    {
        let embedded = Ipv4Addr::new(
            (segments[6] >> 8) as u8,
            (segments[6] & 0xff) as u8,
            (segments[7] >> 8) as u8,
            (segments[7] & 0xff) as u8,
        );
        return validate_ipv4(embedded, policy);
    }
    // 6to4 prefix (2002::/16).
    if segments[0] == 0x2002 {
        let embedded = Ipv4Addr::new(
            (segments[1] >> 8) as u8,
            (segments[1] & 0xff) as u8,
            (segments[2] >> 8) as u8,
            (segments[2] & 0xff) as u8,
        );
        return validate_ipv4(embedded, policy);
    }

    let is_ula = (segments[0] & 0xfe00) == 0xfc00;
    let is_link_local = (segments[0] & 0xffc0) == 0xfe80;
    if is_ula || is_link_local || v6.is_multicast() {
        return Err(OsError::Unauthorized(format!(
            "outbound non-public IPv6 address {v6} is blocked by policy"
        )));
    }
    Ok(())
}

/// Validates `raw_url`, resolves DNS once, checks every resolved IP, and returns pinned targets.
///
/// # Errors
///
/// Returns [`OsError::InvalidArgument`] if the URL is malformed or DNS yields no
/// addresses, [`OsError::Unauthorized`] if the hostname or any resolved IP
/// violates `policy`, or [`OsError::Storage`] if DNS resolution fails.
pub async fn validate_outbound_url(
    raw_url: &str,
    policy: OutboundPolicy,
) -> Result<ValidatedTarget, OsError> {
    let parsed = parse_outbound_url(raw_url)?;
    if is_localhost_hostname(&parsed.host) && !allows_loopback(policy) {
        return Err(OsError::Unauthorized(format!(
            "outbound localhost target `{}` is blocked by policy",
            parsed.host
        )));
    }

    if let Ok(ip) = IpAddr::from_str(&parsed.host) {
        validate_ip(ip, policy)?;
        return Ok(ValidatedTarget {
            host: parsed.host,
            port: parsed.port,
            addrs: vec![SocketAddr::new(ip, parsed.port)],
        });
    }

    let resolved: Vec<SocketAddr> = tokio::net::lookup_host((parsed.host.as_str(), parsed.port))
        .await
        .map_err(|err| OsError::Storage(format!("DNS lookup failed for `{}`: {err}", parsed.host)))?
        .collect();
    if resolved.is_empty() {
        return Err(OsError::InvalidArgument(format!(
            "DNS lookup for `{}` returned no addresses",
            parsed.host
        )));
    }
    for addr in &resolved {
        validate_socket_addr(*addr, policy)?;
    }

    Ok(ValidatedTarget {
        host: parsed.host,
        port: parsed.port,
        addrs: resolved,
    })
}
