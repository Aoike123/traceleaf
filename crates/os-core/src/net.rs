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

/// Outbound HTTP/HTTPS proxy policy for validated clients.
///
/// Defaults to [`ProxyPolicy::Disabled`] so outbound clients call `no_proxy()`
/// and never bypass pre-checked IP allowlists through ambient system proxies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProxyPolicy {
    /// Disable implicit system/environment HTTP(S) proxies (`no_proxy()`).
    #[default]
    Disabled,
    /// Permit system proxy only when explicitly configured by trusted host settings.
    System,
}

impl ProxyPolicy {
    /// Returns `true` when ambient system proxies must be disabled (`no_proxy()`).
    #[must_use]
    pub const fn is_no_proxy(self) -> bool {
        matches!(self, Self::Disabled)
    }

    /// Returns `true` when explicit host configuration permits system proxy use.
    #[must_use]
    pub const fn allows_system_proxy(self) -> bool {
        matches!(self, Self::System)
    }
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

impl ParsedOutboundUrl {
    /// Returns the canonical `(scheme, host, port)` origin tuple.
    #[must_use]
    pub fn origin_key(&self) -> (&str, &str, u16) {
        (&self.scheme, &self.host, self.port)
    }

    /// Returns `true` when `other` shares the same canonical scheme, host, and port.
    #[must_use]
    pub fn same_origin(&self, other: &Self) -> bool {
        self.origin_key() == other.origin_key()
    }

    /// Formats the canonical origin URL, omitting the scheme default port.
    #[must_use]
    pub fn canonical_origin_url(&self) -> String {
        let host_part = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        let default_port = if self.scheme == "https" { 443 } else { 80 };
        if self.port == default_port {
            format!("{}://{host_part}", self.scheme)
        } else {
            format!("{}://{host_part}:{}", self.scheme, self.port)
        }
    }
}

/// Resolved and policy-verified socket targets ready for address pinning.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidatedTarget {
    /// Normalized hostname or IP string (lowercase, trailing dot stripped).
    pub host: String,
    /// Target TCP port.
    pub port: u16,
    /// Non-empty list of policy-approved socket addresses.
    pub addrs: Vec<SocketAddr>,
}

impl ValidatedTarget {
    /// Returns the canonicalized hostname key used for DNS pinning.
    #[must_use]
    pub fn canonical_host(&self) -> &str {
        &self.host
    }

    /// Returns `true` when `candidate` canonicalizes to the same host as this target.
    #[must_use]
    pub fn matches_hostname(&self, candidate: &str) -> bool {
        canonicalize_hostname(candidate).is_ok_and(|normalized| normalized == self.host)
    }

    /// Returns the pinned socket addresses when `candidate_host` matches and addresses are non-empty.
    #[must_use]
    pub fn pin_addrs_for_host(&self, candidate_host: &str) -> Option<&[SocketAddr]> {
        if !self.addrs.is_empty() && self.matches_hostname(candidate_host) {
            Some(&self.addrs)
        } else {
            None
        }
    }

    /// Returns the default proxy policy for validated outbound targets (`no_proxy()`).
    #[must_use]
    pub const fn default_proxy_policy(&self) -> ProxyPolicy {
        ProxyPolicy::Disabled
    }
}

/// Canonicalizes a host string via [`url::Host::parse`] (IDNA Punycode ASCII),
/// stripping an optional trailing DNS root dot, rejecting empty labels, and
/// formatting IPv4/IPv6 literals canonically without brackets.
///
/// # Errors
///
/// Returns [`OsError::InvalidArgument`] if the host is empty, contains invalid
/// whitespace/control/authority characters, fails IDNA/URL host parsing, or has
/// an invalid IPv6 literal or empty DNS label.
pub fn canonicalize_hostname(raw_host: &str) -> Result<String, OsError> {
    let trimmed = raw_host.trim();
    if trimmed.is_empty() {
        return Err(OsError::InvalidArgument(
            "outbound URL has an empty host".into(),
        ));
    }
    if trimmed
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace())
        || trimmed.contains('@')
        || trimmed.contains('\\')
        || trimmed.contains('/')
    {
        return Err(OsError::InvalidArgument(
            "outbound host contains invalid characters".into(),
        ));
    }
    if let Some(after_open) = trimmed.strip_prefix('[') {
        let Some(ipv6_part) = after_open.strip_suffix(']') else {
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
        return Ok(addr.to_string());
    }
    if trimmed.contains('[') || trimmed.contains(']') || trimmed.contains(':') {
        return Err(OsError::InvalidArgument(
            "outbound host has invalid bracket or colon syntax".into(),
        ));
    }
    let parsed_host = url::Host::parse(trimmed).map_err(|_| {
        OsError::InvalidArgument(format!("outbound URL has an invalid host `{trimmed}`"))
    })?;
    match parsed_host {
        url::Host::Domain(domain) => {
            let stripped = domain.strip_suffix('.').unwrap_or(&domain);
            if stripped.is_empty() {
                return Err(OsError::InvalidArgument(
                    "outbound URL has an empty host".into(),
                ));
            }
            if stripped.split('.').any(str::is_empty) {
                return Err(OsError::InvalidArgument(
                    "outbound URL host contains an empty DNS label".into(),
                ));
            }
            Ok(stripped.to_ascii_lowercase())
        }
        url::Host::Ipv4(v4) => Ok(v4.to_string()),
        url::Host::Ipv6(v6) => Ok(v6.to_string()),
    }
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
        let canonical = canonicalize_hostname(&format!("[{ipv6_part}]"))?;
        let port = parse_optional_port(tail, default_port)?;
        (canonical, port)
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
        let canonical = canonicalize_hostname(raw_host)?;
        (canonical, port)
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

/// Returns `true` when `host` (after trimming trailing DNS root dots) is `localhost` or `*.localhost`.
#[must_use]
pub fn is_localhost_hostname(host: &str) -> bool {
    let normalized = host.trim().trim_end_matches('.');
    normalized.eq_ignore_ascii_case("localhost")
        || normalized.to_ascii_lowercase().ends_with(".localhost")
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_host_and_origin_strip_trailing_dots_consistently() {
        let a = parse_outbound_url("https://API.Example.COM.:443/v1/chat").unwrap();
        let b = parse_outbound_url("https://api.example.com/v1/images").unwrap();
        assert_eq!(a.host, "api.example.com");
        assert!(a.same_origin(&b));
        assert_eq!(a.canonical_origin_url(), "https://api.example.com");

        let localhost_dot = parse_outbound_url("http://LocalHost.:8080/v1").unwrap();
        assert_eq!(localhost_dot.host, "localhost");
        assert!(is_localhost_hostname("localhost."));

        let target = ValidatedTarget {
            host: a.host.clone(),
            port: a.port,
            addrs: vec![SocketAddr::new(
                IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)),
                443,
            )],
        };
        assert!(target.matches_hostname("API.Example.COM."));
        assert!(target.pin_addrs_for_host("api.example.com.").is_some());
        assert!(target.pin_addrs_for_host("other.example.com").is_none());
        assert_eq!(target.default_proxy_policy(), ProxyPolicy::Disabled);
        assert!(ProxyPolicy::default().is_no_proxy());

        assert!(parse_outbound_url("https://./v1").is_err());
        assert!(parse_outbound_url("https://foo..bar/v1").is_err());
        assert!(parse_outbound_url("https://example.com../v1").is_err());
    }

    #[test]
    fn idn_punycode_canonicalization_matches_across_url_origin_and_pin() {
        let jp_unicode = parse_outbound_url("https://例え.jp/v1/jobs").unwrap();
        let jp_punycode = parse_outbound_url("https://XN--R8JZ45G.JP.:443/v1/status").unwrap();
        assert_eq!(jp_unicode.host, "xn--r8jz45g.jp");
        assert_eq!(jp_punycode.host, "xn--r8jz45g.jp");
        assert!(jp_unicode.same_origin(&jp_punycode));
        assert_eq!(jp_unicode.canonical_origin_url(), "https://xn--r8jz45g.jp");

        let de_unicode = parse_outbound_url("https://München.de.:8443/api").unwrap();
        let de_punycode = parse_outbound_url("https://xn--mnchen-3ya.de:8443/other").unwrap();
        assert_eq!(de_unicode.host, "xn--mnchen-3ya.de");
        assert!(de_unicode.same_origin(&de_punycode));
        assert_eq!(
            de_unicode.canonical_origin_url(),
            "https://xn--mnchen-3ya.de:8443"
        );

        let target = ValidatedTarget {
            host: jp_unicode.host.clone(),
            port: jp_unicode.port,
            addrs: vec![SocketAddr::new(
                IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)),
                443,
            )],
        };
        assert!(target.matches_hostname("例え.jp"));
        assert!(target.matches_hostname("例え.jp."));
        assert!(target.matches_hostname("XN--R8JZ45G.JP."));
        assert!(target.pin_addrs_for_host("例え.jp.").is_some());
        assert!(target.pin_addrs_for_host("xn--r8jz45g.jp").is_some());
        assert!(target.pin_addrs_for_host("münchen.de").is_none());
    }
}
