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

    #[cfg(windows)]
    let disconnected_builder = reqwest::Client::builder().windows_named_pipe(format!(
        r"\\.\pipe\LOCAL\meridian-nonexistent-probe-{}",
        std::process::id()
    ));
    #[cfg(not(windows))]
    let disconnected_builder = reqwest::Client::builder().unix_socket(format!(
        "/tmp/meridian-nonexistent-probe-{}.sock",
        std::process::id()
    ));
    let closed_client = HttpClient::with_builder(
        "http://127.0.0.1:18080",
        Credentials::bearer(Zeroizing::new("secret-token".into())),
        local_cfg,
        disconnected_builder,
    )
    .unwrap();
    let err = HttpClient::probe_with_client(&closed_client)
        .await
        .unwrap_err();
    assert!(matches!(err, DriverError::Retryable { .. }), "{err:?}");
    assert!(!err.to_string().contains("secret-token"));
    assert_eq!(
        closed_client.redact("err secret-token leaked"),
        "err **** leaked"
    );
}

#[tokio::test]
async fn build_reqwest_client_fails_closed_when_pinned_dns_key_is_missing() {
    let target = ValidatedTarget {
        host: "api.example.com".into(),
        port: 443,
        addrs: vec![std::net::SocketAddr::from(([93, 184, 216, 34], 443))],
    };
    let err = build_reqwest_client(
        Client::builder(),
        &HttpConfig::default(),
        Some((&target, "other.example.com")),
        "init err",
    )
    .unwrap_err();
    assert!(matches!(err, DriverError::Permanent { .. }), "{err:?}");

    let empty_target = ValidatedTarget {
        host: "api.example.com".into(),
        port: 443,
        addrs: Vec::new(),
    };
    let err_empty = build_reqwest_client(
        Client::builder(),
        &HttpConfig::default(),
        Some((&empty_target, "api.example.com")),
        "init err",
    )
    .unwrap_err();
    assert!(
        matches!(err_empty, DriverError::Permanent { .. }),
        "{err_empty:?}"
    );
    assert!(HttpConfig::default().proxy_policy.is_no_proxy());
}

#[tokio::test]
async fn canonical_trailing_dot_and_idn_hosts_match_pin_and_origin() {
    let base_a = HttpClient::new(
        "https://API.Example.COM.",
        Credentials::bearer(Zeroizing::new("secret".into())),
        HttpConfig::default(),
    )
    .unwrap();
    let url_b = Url::parse("https://api.example.com/v1/jobs").unwrap();
    let url_dot = Url::parse("https://api.example.com./v1/jobs").unwrap();
    assert_eq!(base_a.base_url().host_str(), Some("api.example.com"));
    assert!(base_a.same_origin(&url_b));
    assert!(base_a.same_origin(&url_dot));

    // Unicode IDN and Punycode variants canonicalize identically for origin, DNS pin, and SNI.
    for (unicode_url, punycode_host, alt_url) in [
        (
            "https://例え.jp./v1",
            "xn--r8jz45g.jp",
            "https://XN--R8JZ45G.JP/v1/jobs",
        ),
        (
            "https://München.de/v1",
            "xn--mnchen-3ya.de",
            "https://xn--mnchen-3ya.de./v1/jobs",
        ),
    ] {
        let client = HttpClient::new(
            unicode_url,
            Credentials::bearer(Zeroizing::new("secret".into())),
            HttpConfig::default(),
        )
        .unwrap();
        assert_eq!(client.base_url().host_str(), Some(punycode_host));
        assert!(client.same_origin(&Url::parse(alt_url).unwrap()));

        let (checked_url, parsed, _, _) = check_url_syntax_and_scheme(
            unicode_url,
            false,
            OutboundPolicy::TrustedProviderApi {
                allow_local_test_endpoint: false,
            },
            false,
            "invalid",
            "insecure",
        )
        .unwrap();
        assert_eq!(checked_url.host_str(), Some(punycode_host));
        assert_eq!(parsed.host, punycode_host);

        let target = ValidatedTarget {
            host: parsed.host.clone(),
            port: parsed.port,
            addrs: vec![std::net::SocketAddr::from(([93, 184, 216, 34], 443))],
        };
        let pinned_client = build_reqwest_client(
            Client::builder(),
            &HttpConfig::default(),
            Some((&target, checked_url.host_str().unwrap())),
            "init err",
        );
        assert!(
            pinned_client.is_ok(),
            "DNS pin lookup must match canonicalized IDN host `{punycode_host}`"
        );
    }
}

#[tokio::test]
async fn cdn_download_isolates_direct_dns_pin_and_bypasses_system_connect_proxy() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    // Local HTTP CONNECT proxy mock that accepts CONNECT tunnels and forwards to a loopback
    // canary server (simulating an unpinned proxy redirecting CDN requests to private IPs).
    let proxy_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_addr = proxy_listener.local_addr().unwrap();
    let connect_hits = Arc::new(AtomicUsize::new(0));
    let connect_hits_srv = connect_hits.clone();
    let proxy_server = tokio::spawn(async move {
        while let Ok((mut stream, _)) = proxy_listener.accept().await {
            let hits = connect_hits_srv.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req_head = String::from_utf8_lossy(&buf[..n]);
                if req_head.starts_with("CONNECT ") {
                    hits.fetch_add(1, Ordering::SeqCst);
                    let _ = stream
                        .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n")
                        .await;
                }
            });
        }
    });

    let proxy_url = format!("http://{proxy_addr}");
    let sys_proxy_cfg = HttpConfig {
        proxy_policy: ProxyPolicy::System,
        connect_timeout: Duration::from_millis(200),
        request_timeout: Duration::from_millis(500),
        ..HttpConfig::default()
    };

    // Control: a non-isolated client with ProxyPolicy::System + proxy configured WILL send
    // `CONNECT cdn.example:443` to the proxy even when `resolve_to_addrs` pins another IP.
    let control_target = ValidatedTarget {
        host: "cdn.example".into(),
        port: 443,
        addrs: vec![std::net::SocketAddr::from(([192, 0, 2, 1], 443))],
    };
    let control_client = build_reqwest_client(
        Client::builder().proxy(reqwest::Proxy::all(&proxy_url).unwrap()),
        &sys_proxy_cfg,
        Some((&control_target, "cdn.example")),
        "control init failed",
    )
    .unwrap();
    let _ = control_client
        .get("https://cdn.example/asset.png")
        .send()
        .await;
    assert_eq!(
        connect_hits.load(Ordering::SeqCst),
        1,
        "unisolated ProxyPolicy::System client must hit CONNECT proxy"
    );

    // Reset counter and verify our isolated CDN download transport NEVER uses the CONNECT proxy,
    // even when ProxyPolicy::System is set and a proxy is attached to the builder.
    connect_hits.store(0, Ordering::SeqCst);
    let isolated_client = build_asset_download_client(
        Client::builder().proxy(reqwest::Proxy::all(&proxy_url).unwrap()),
        &sys_proxy_cfg,
        &control_target,
        "cdn.example",
        "isolated init failed",
    )
    .unwrap();
    let _ = tokio::time::timeout(
        Duration::from_millis(350),
        isolated_client.get("https://cdn.example/asset.png").send(),
    )
    .await;
    assert_eq!(
        connect_hits.load(Ordering::SeqCst),
        0,
        "isolated AssetCdnDownload transport must bypass CONNECT proxy even under ProxyPolicy::System"
    );

    // Full download_asset_url_with_builder path with ProxyPolicy::System also rejects private/loopback
    // targets pre-connect and never touches the CONNECT proxy.
    for blocked_url in [
        "https://127.0.0.1:443/ssrf.png",
        "https://10.0.0.1/ssrf.png",
        "https://localhost/ssrf.png",
    ] {
        let err = HttpClient::download_asset_url_with_builder(
            blocked_url,
            &sys_proxy_cfg,
            Client::builder().proxy(reqwest::Proxy::all(&proxy_url).unwrap()),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, DriverError::Permanent { .. }), "{err:?}");
    }
    assert_eq!(connect_hits.load(Ordering::SeqCst), 0);

    proxy_server.abort();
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

    #[cfg(windows)]
    let disconnected_client = {
        let nonexistent_pipe = format!(
            r"\\.\pipe\LOCAL\meridian-nonexistent-download-{}",
            std::process::id()
        );
        build_reqwest_client(
            Client::builder().windows_named_pipe(nonexistent_pipe),
            &cfg,
            None,
            "could not initialize disconnected test client",
        )
        .unwrap()
    };
    #[cfg(not(windows))]
    let disconnected_client = build_reqwest_client(
        Client::builder().unix_socket("/tmp/meridian-nonexistent-download.sock"),
        &cfg,
        None,
        "could not initialize disconnected test client",
    )
    .unwrap();
    let err = HttpClient::download_with_client(
        &disconnected_client,
        Url::parse("http://127.0.0.1:18080/down.png").unwrap(),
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
