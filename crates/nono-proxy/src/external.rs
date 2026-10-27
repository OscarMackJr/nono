//! External proxy passthrough handler (Mode 3 — Enterprise).
//!
//! Chains CONNECT requests to an upstream enterprise proxy (Squid, Cisco WSA,
//! Zscaler, etc.). Cloud metadata endpoints are still denied before forwarding.
//! The enterprise proxy makes the final allow/deny decision.

use crate::audit;
use crate::config::ExternalProxyConfig;
use crate::error::{ProxyError, Result};
use crate::filter::ProxyFilter;
use crate::http_headers::RequestHeaders;
use crate::token;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tracing::debug;
use zeroize::Zeroizing;

/// Matcher for hosts that should bypass the external proxy.
///
/// Supports exact hostname match and `*.` wildcard suffix match,
/// both case-insensitive. Uses the same `*`-prefix parsing pattern
/// as `HostFilter::try_new()`.
#[derive(Debug, Clone)]
pub struct BypassMatcher {
    /// Exact hostnames (lowercased)
    exact: Vec<String>,
    /// Wildcard suffixes (e.g., ".internal.corp", lowercased)
    suffixes: Vec<String>,
}

impl BypassMatcher {
    /// Create a new bypass matcher from a list of host patterns.
    ///
    /// Entries starting with `*.` are wildcard patterns matching any subdomain.
    /// All other entries are exact matches. Matching is case-insensitive.
    ///
    /// Only the `*.domain` form is accepted for wildcards. Bare `*` and
    /// patterns like `*corp` (without the dot) are treated as exact hostnames
    /// to prevent accidental over-broad matching.
    #[must_use]
    pub fn new(hosts: &[String]) -> Self {
        let mut exact = Vec::new();
        let mut suffixes = Vec::new();

        for host in hosts {
            let lower = host.to_lowercase();
            if let Some(suffix) = lower.strip_prefix("*.") {
                // *.example.com -> .example.com
                if !suffix.is_empty() {
                    suffixes.push(format!(".{suffix}"));
                }
                // Bare "*." with nothing after is silently ignored (no valid domain)
            } else {
                exact.push(lower);
            }
        }

        Self { exact, suffixes }
    }

    /// Check whether a host should bypass the external proxy.
    #[must_use]
    pub fn matches(&self, host: &str) -> bool {
        let lower = host.to_lowercase();

        // Exact match
        if self.exact.contains(&lower) {
            return true;
        }

        // Wildcard suffix match
        for suffix in &self.suffixes {
            if lower.ends_with(suffix.as_str()) && lower.len() > suffix.len() {
                return true;
            }
        }

        false
    }

    /// Whether any bypass hosts are configured.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.exact.is_empty() && self.suffixes.is_empty()
    }
}

/// Shared context for [`handle_external_proxy`].
///
/// Bundled into a struct (Phase 112 SEC-07) purely to keep the function's
/// argument count under clippy's `too_many_arguments` threshold after adding
/// `require_auth` — no behavioral significance beyond that.
pub struct ExternalProxyCtx<'a> {
    pub filter: &'a ProxyFilter,
    pub session_token: &'a Zeroizing<String>,
    pub audit_log: Option<&'a audit::SharedAuditLog>,
    /// When `false` (standalone `nono proxy --no-auth`), the session-token
    /// check is skipped entirely. The sandboxed `run`/`shell`/`wrap` path
    /// and the default standalone invocation pass `true`, preserving this
    /// fork's pre-existing (always-authenticated) behavior byte-for-byte.
    /// Phase 112 SEC-07 (adapted from upstream `2663e990`, #1261).
    pub require_auth: bool,
}

/// Handle a CONNECT request by chaining it to an external proxy.
///
/// 1. Validate session token (unless `ctx.require_auth` is false)
/// 2. Check host against cloud metadata deny list
/// 3. Connect to enterprise proxy
/// 4. Send CONNECT to enterprise proxy (with optional Proxy-Authorization)
/// 5. Wait for enterprise proxy 200
/// 6. Bidirectional tunnel: agent <-> enterprise proxy <-> upstream
pub(crate) async fn handle_external_proxy(
    first_line: &str,
    stream: &mut TcpStream,
    headers: &RequestHeaders,
    ctx: &ExternalProxyCtx<'_>,
    external_config: &ExternalProxyConfig,
) -> Result<()> {
    // Parse CONNECT target
    let (host, port) = parse_connect_target(first_line)?;
    debug!("External proxy CONNECT to {}:{}", host, port);

    // Validate session token
    if ctx.require_auth {
        validate_proxy_auth(headers, ctx.session_token)?;
    }

    // Check cloud metadata deny list.
    // Cloud metadata endpoints are always blocked even through enterprise proxies.
    // Name-only (D-24): the enterprise proxy resolves the name, so no local
    // lookup and no resolution-failure deny here.
    let check = ctx.filter.check_name_only(&host, port)?;
    if !check.result.is_allowed() {
        let reason = check.result.reason();
        audit::log_denied(
            ctx.audit_log,
            audit::ProxyMode::External,
            nono::undo::NetworkAuditDenialCategory::HostDenied,
            &audit::EventContext::default(),
            &host,
            port,
            &reason,
        );
        send_response(stream, 403, &format!("Forbidden: {}", reason)).await?;
        return Err(ProxyError::HostDenied { host, reason });
    }

    // Connect to enterprise proxy
    let mut proxy_stream = TcpStream::connect(&external_config.address)
        .await
        .map_err(|e| {
            ProxyError::ExternalProxy(format!(
                "cannot connect to external proxy {}: {}",
                crate::redact::redact_proxy_address(&external_config.address),
                e
            ))
        })?;

    // Build CONNECT request for enterprise proxy
    let mut connect_req = format!(
        "CONNECT {}:{} HTTP/1.1\r\nHost: {}:{}\r\n",
        host, port, host, port
    );

    // External proxy authentication is not yet implemented. If auth is
    // configured, fail loudly rather than silently sending unauthenticated
    // requests that the enterprise proxy will reject.
    if external_config.auth.is_some() {
        return Err(ProxyError::ExternalProxy(
            "external proxy authentication is configured but not yet implemented; \
             remove the auth section from the external proxy config or wait for \
             a future release"
                .to_string(),
        ));
    }

    connect_req.push_str("\r\n");
    proxy_stream
        .write_all(connect_req.as_bytes())
        .await
        .map_err(|e| {
            ProxyError::ExternalProxy(format!("failed to send CONNECT to external proxy: {}", e))
        })?;

    // Read enterprise proxy response
    let mut buf_reader = BufReader::new(&mut proxy_stream);
    let mut response_line = String::new();
    buf_reader
        .read_line(&mut response_line)
        .await
        .map_err(|e| {
            ProxyError::ExternalProxy(format!(
                "failed to read response from external proxy: {}",
                e
            ))
        })?;

    // Parse status code from response
    let status = parse_status_code(&response_line)?;
    if status != 200 {
        audit::log_denied(
            ctx.audit_log,
            audit::ProxyMode::External,
            nono::undo::NetworkAuditDenialCategory::ExternalProxyRejected,
            &audit::EventContext::default(),
            &host,
            port,
            &format!("external proxy rejected with status {}", status),
        );
        send_response(
            stream,
            status,
            &format!("Blocked by upstream proxy (status {})", status),
        )
        .await?;
        return Err(ProxyError::ExternalProxy(format!(
            "enterprise proxy rejected CONNECT to {}:{} with status {}",
            host, port, status
        )));
    }

    // Drain remaining response headers from enterprise proxy
    loop {
        let mut line = String::new();
        buf_reader.read_line(&mut line).await.map_err(|e| {
            ProxyError::ExternalProxy(format!("failed to drain proxy response headers: {}", e))
        })?;
        if line.trim().is_empty() {
            break;
        }
    }

    // Get the inner stream back from BufReader
    let proxy_stream = buf_reader.into_inner();

    // R6-A-WR-01: the enterprise proxy accepted the tunnel, so record it
    // BEFORE the 200. A failed 200 write returns through `?`, and a
    // cancellation (proxy shutdown against a stalled client) drops this
    // future at the write; neither may lose the record.
    audit::log_allowed(
        ctx.audit_log,
        audit::ProxyMode::External,
        &audit::EventContext::default(),
        &host,
        port,
        "CONNECT",
    );
    // Send 200 to agent
    send_response(stream, 200, "Connection Established").await?;

    // Bidirectional tunnel: agent <-> enterprise proxy <-> upstream
    let result = tokio::io::copy_bidirectional(stream, proxy_stream).await;
    debug!(
        "External proxy tunnel closed for {}:{}: {:?}",
        host, port, result
    );

    Ok(())
}

/// Parse CONNECT target (reused from connect.rs pattern).
fn parse_connect_target(line: &str) -> Result<(String, u16)> {
    let parts: Vec<&str> = line.split_whitespace().collect();
    if parts.len() < 2 {
        return Err(ProxyError::HttpParse(format!(
            "malformed CONNECT line: {}",
            line
        )));
    }

    let authority = parts[1];
    if let Some((host, port_str)) = authority.rsplit_once(':') {
        let port = port_str.parse::<u16>().map_err(|_| {
            ProxyError::HttpParse(format!("invalid port in CONNECT: {}", authority))
        })?;
        Ok((host.to_string(), port))
    } else {
        Ok((authority.to_string(), 443))
    }
}

/// Validate Proxy-Authorization header.
///
/// Delegates to `token::validate_proxy_auth` which accepts both Bearer
/// and Basic auth formats.
fn validate_proxy_auth(headers: &RequestHeaders, session_token: &Zeroizing<String>) -> Result<()> {
    token::validate_proxy_auth(headers, session_token)
}

/// Parse HTTP status code from a response line.
fn parse_status_code(line: &str) -> Result<u16> {
    let parts: Vec<&str> = line.split_whitespace().collect();
    if parts.len() < 2 {
        return Err(ProxyError::HttpParse(format!(
            "malformed HTTP response: {}",
            line
        )));
    }
    parts[1]
        .parse::<u16>()
        .map_err(|_| ProxyError::HttpParse(format!("invalid status code in response: {}", line)))
}

/// Send an HTTP response line.
async fn send_response(stream: &mut TcpStream, status: u16, reason: &str) -> Result<()> {
    let response = format!("HTTP/1.1 {} {}\r\n\r\n", status, reason);
    stream.write_all(response.as_bytes()).await?;
    stream.flush().await?;
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// A fake enterprise proxy: accepts, reads the CONNECT head, answers
    /// `200`, and holds the tunnel. Returns its address and a counter of
    /// CONNECT heads it answered.
    async fn accepting_enterprise_proxy() -> (
        String,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
        tokio::task::JoinHandle<()>,
    ) {
        use tokio::io::AsyncReadExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let answered = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = std::sync::Arc::clone(&answered);
        let task = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 1024];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match sock.read(&mut tmp).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => buf.extend_from_slice(&tmp[..n]),
                    }
                }
                if sock
                    .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                    .await
                    .is_ok()
                {
                    counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                held.push(sock);
            }
        });
        (addr, answered, task)
    }

    fn external_config(address: String) -> ExternalProxyConfig {
        ExternalProxyConfig {
            address,
            auth: None,
            bypass_hosts: vec![],
        }
    }

    /// Exactly one external allow record for `example.com:443`.
    fn assert_single_external_allow(log: &audit::SharedAuditLog) {
        let events = audit::drain_audit_events(log);
        assert_eq!(events.len(), 1, "exactly one record: {events:?}");
        let ev = &events[0];
        assert_eq!(
            ev.decision,
            nono::undo::NetworkAuditDecision::Allow,
            "{ev:?}"
        );
        assert_eq!(ev.mode, nono::undo::NetworkAuditMode::External);
        assert_eq!(ev.target, "example.com");
        assert_eq!(ev.port, Some(443));
    }

    /// R6-A-WR-01: the enterprise proxy accepted the tunnel, then the 200 to
    /// the client fails (the proxy-side socket can no longer send, as after
    /// the client hung up). The record must already be in the log.
    #[tokio::test]
    async fn external_audit_when_200_fails() {
        let (address, answered, enterprise) = accepting_enterprise_proxy().await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (c, a) = tokio::join!(tokio::net::TcpStream::connect(addr), listener.accept());
        let client = c.unwrap();
        let mut server_stream = a.unwrap().0;
        server_stream.shutdown().await.unwrap();
        let log = audit::new_audit_log();
        let token = Zeroizing::new("tok".to_string());
        let filter = ProxyFilter::allow_all();
        let ctx = ExternalProxyCtx {
            filter: &filter,
            session_token: &token,
            audit_log: Some(&log),
            require_auth: false,
        };
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            handle_external_proxy(
                "CONNECT example.com:443 HTTP/1.1",
                &mut server_stream,
                &crate::http_headers::parse_request_headers(b"Host: x\r\n\r\n").unwrap(),
                &ctx,
                &external_config(address),
            ),
        )
        .await
        .expect("handle_external_proxy must end when the 200 cannot be written");
        assert!(
            result.is_err(),
            "non-vacuity: the 200 write must fail: {result:?}"
        );
        assert_eq!(
            answered.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "non-vacuity: the enterprise proxy accepted the tunnel"
        );
        assert_single_external_allow(&log);
        drop(client);
        enterprise.abort();
    }

    /// R6-A-WR-01: the 200 blocks on a client that never reads, and the
    /// handler is dropped there (the `select!` shape of proxy shutdown).
    #[tokio::test]
    async fn external_audit_when_200_cancelled() {
        let (address, answered, enterprise) = accepting_enterprise_proxy().await;
        let (client, mut server_stream, info) = crate::reverse::stalled_client_pair().await;
        eprintln!("external_audit_when_200_cancelled: {info}");
        let log = audit::new_audit_log();
        let token = Zeroizing::new("tok".to_string());
        let filter = ProxyFilter::allow_all();
        let ctx = ExternalProxyCtx {
            filter: &filter,
            session_token: &token,
            audit_log: Some(&log),
            require_auth: false,
        };
        let headers = crate::http_headers::parse_request_headers(b"Host: x\r\n\r\n").unwrap();
        let config = external_config(address);
        let finished = tokio::select! {
            biased;
            r = handle_external_proxy(
                "CONNECT example.com:443 HTTP/1.1",
                &mut server_stream,
                &headers,
                &ctx,
                &config,
            ) => Some(r),
            () = tokio::time::sleep(std::time::Duration::from_millis(1000)) => None,
        };
        assert!(
            finished.is_none(),
            "non-vacuity: the 200 must still be blocked: {finished:?}"
        );
        assert_eq!(
            answered.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "non-vacuity: the enterprise proxy accepted the tunnel"
        );
        assert_single_external_allow(&log);
        drop(client);
        enterprise.abort();
    }

    /// D-24: the enterprise-proxy path is name-only; it must not call the
    /// resolving `check_host` (the enterprise proxy resolves the name).
    #[test]
    fn external_path_uses_name_only_gate_not_resolving_check() {
        // Plan 126.1-69: the whole file's production text, item-aware, not
        // the text above the first `#[cfg(test)]` substring.
        let prod = crate::reverse::reverse_close_tests::production_text_of("external.rs");
        assert!(
            prod.contains("async fn send_response("),
            "non-vacuity: external.rs production text lacks its last fn"
        );
        assert!(
            !prod.contains("fn external_path_uses_name_only_gate_not_resolving_check"),
            "the test module must not be scanned"
        );
        let resolving = concat!("filter.check_", "host(");
        let name_only = concat!("filter.check_name_", "only(");
        assert!(
            prod.contains(name_only),
            "external.rs must use the name-only gate"
        );
        assert!(
            !prod.contains(resolving),
            "external.rs must not resolve locally"
        );
    }

    #[test]
    fn test_parse_connect_target() {
        let (host, port) = parse_connect_target("CONNECT api.openai.com:443 HTTP/1.1").unwrap();
        assert_eq!(host, "api.openai.com");
        assert_eq!(port, 443);
    }

    #[test]
    fn test_parse_status_code_200() {
        assert_eq!(
            parse_status_code("HTTP/1.1 200 Connection Established\r\n").unwrap(),
            200
        );
    }

    #[test]
    fn test_parse_status_code_403() {
        assert_eq!(
            parse_status_code("HTTP/1.1 403 Forbidden\r\n").unwrap(),
            403
        );
    }

    #[test]
    fn test_parse_status_code_malformed() {
        assert!(parse_status_code("garbage").is_err());
    }

    #[test]
    fn test_bypass_matcher_exact() {
        let matcher = BypassMatcher::new(&["internal.corp".to_string()]);
        assert!(matcher.matches("internal.corp"));
        assert!(!matcher.matches("other.corp"));
    }

    #[test]
    fn test_bypass_matcher_case_insensitive() {
        let matcher = BypassMatcher::new(&["Internal.Corp".to_string()]);
        assert!(matcher.matches("internal.corp"));
        assert!(matcher.matches("INTERNAL.CORP"));
    }

    #[test]
    fn test_bypass_matcher_wildcard() {
        let matcher = BypassMatcher::new(&["*.internal.corp".to_string()]);
        assert!(matcher.matches("app.internal.corp"));
        assert!(matcher.matches("deep.sub.internal.corp"));
        // Bare domain should NOT match wildcard
        assert!(!matcher.matches("internal.corp"));
    }

    #[test]
    fn test_bypass_matcher_wildcard_case_insensitive() {
        let matcher = BypassMatcher::new(&["*.Internal.Corp".to_string()]);
        assert!(matcher.matches("APP.INTERNAL.CORP"));
    }

    #[test]
    fn test_bypass_matcher_no_match() {
        let matcher =
            BypassMatcher::new(&["internal.corp".to_string(), "*.private.net".to_string()]);
        assert!(!matcher.matches("api.openai.com"));
        assert!(!matcher.matches("evil.com"));
    }

    #[test]
    fn test_bypass_matcher_empty() {
        let matcher = BypassMatcher::new(&[]);
        assert!(matcher.is_empty());
        assert!(!matcher.matches("anything.com"));
    }

    #[test]
    fn test_bypass_matcher_mixed() {
        let matcher =
            BypassMatcher::new(&["exact.host.com".to_string(), "*.wildcard.com".to_string()]);
        assert!(matcher.matches("exact.host.com"));
        assert!(matcher.matches("sub.wildcard.com"));
        assert!(!matcher.matches("wildcard.com"));
        assert!(!matcher.matches("other.com"));
    }

    #[test]
    fn test_bypass_matcher_bare_star_is_not_wildcard() {
        // Bare "*" must NOT bypass everything — it should be treated as
        // a literal (non-matching) hostname, not a universal wildcard.
        let matcher = BypassMatcher::new(&["*".to_string()]);
        assert!(!matcher.matches("anything.com"));
        assert!(!matcher.matches("internal.corp"));
    }

    #[test]
    fn test_bypass_matcher_star_without_dot_is_literal() {
        // "*corp" (no dot) must NOT be treated as a wildcard suffix.
        // Only "*.corp" is a valid wildcard pattern.
        let matcher = BypassMatcher::new(&["*corp".to_string()]);
        assert!(!matcher.matches("internal.corp"));
        assert!(!matcher.matches("subcorp"));
        // It's treated as the literal hostname "*corp"
        assert!(matcher.matches("*corp"));
    }

    #[test]
    fn test_bypass_matcher_star_dot_only_is_ignored() {
        // "*." with nothing after is not a valid domain pattern.
        let matcher = BypassMatcher::new(&["*.".to_string()]);
        assert!(matcher.is_empty());
        assert!(!matcher.matches("anything.com"));
    }
}
