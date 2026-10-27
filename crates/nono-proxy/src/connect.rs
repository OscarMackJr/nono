//! HTTP CONNECT tunnel handler (Mode 1 — Host Filtering).
//!
//! Handles `CONNECT host:port HTTP/1.1` requests by:
//! 1. Validating the session token
//! 2. Checking the host against the filter (cloud metadata deny list, then allowlist)
//! 3. Establishing a TCP connection to the upstream
//! 4. Returning `200 Connection Established`
//! 5. Relaying bytes bidirectionally (transparent TLS tunnel)
//!
//! The proxy never terminates TLS — it just passes encrypted bytes through.
//! Streaming (SSE, MCP Streamable HTTP, A2A) works transparently.

use crate::audit;
use crate::error::{ProxyError, Result};
use crate::filter::ProxyFilter;
use crate::http_headers::RequestHeaders;
use crate::token;
use std::net::SocketAddr;
use std::time::Duration;
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tracing::debug;
use zeroize::Zeroizing;

/// Timeout for upstream TCP connect.
const UPSTREAM_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// Handle an HTTP CONNECT request.
///
/// `first_line` is the already-read CONNECT line (e.g., "CONNECT api.openai.com:443 HTTP/1.1").
/// `stream` is the raw TCP stream from the client.
///
/// `strict_auth` (Phase 112 SEC-07, adapted from upstream `2663e990` #1261):
/// when `true`, a missing/invalid `Proxy-Authorization` header is rejected
/// with `407` before any DNS/filter/upstream work. When `false` (the
/// sandboxed `run`/`shell`/`wrap` path's existing behavior), the check is
/// non-fatal — Node.js undici doesn't send Proxy-Authorization from URL
/// userinfo for CONNECT requests, and the OS sandbox is the trust boundary
/// there instead.
pub(crate) async fn handle_connect(
    first_line: &str,
    stream: &mut TcpStream,
    filter: &ProxyFilter,
    session_token: &Zeroizing<String>,
    headers: &RequestHeaders,
    audit_log: Option<&audit::SharedAuditLog>,
    strict_auth: bool,
) -> Result<()> {
    // Parse host:port from CONNECT line
    let (host, port) = parse_connect_target(first_line)?;
    debug!("CONNECT request to {}:{}", host, port);

    // Validate session token from Proxy-Authorization header.
    if let Err(e) = validate_proxy_auth(headers, session_token) {
        if strict_auth {
            debug!("CONNECT auth rejected (strict mode): {}", e);
            audit::log_denied(
                audit_log,
                audit::ProxyMode::Connect,
                nono::undo::NetworkAuditDenialCategory::AuthenticationFailed,
                &audit::EventContext {
                    auth_mechanism: Some(nono::undo::NetworkAuditAuthMechanism::ProxyAuthorization),
                    auth_outcome: Some(nono::undo::NetworkAuditAuthOutcome::Failed),
                    ..Default::default()
                },
                &host,
                port,
                &e.to_string(),
            );
            send_response(stream, 407, "Proxy Authentication Required").await?;
            return Ok(());
        }
        // Non-fatal for CONNECT: Node.js undici doesn't send Proxy-Authorization
        // from URL userinfo for CONNECT requests.
        debug!("CONNECT auth skipped: {}", e);
    }

    // Check host against filter (DNS resolution happens here)
    let check = filter.check_host(&host, port).await?;
    if !check.result.is_allowed() {
        let reason = check.result.reason();
        audit::log_denied(
            audit_log,
            audit::ProxyMode::Connect,
            nono::undo::NetworkAuditDenialCategory::HostDenied,
            &audit::EventContext::default(),
            &host,
            port,
            &reason,
        );
        send_response(stream, 403, &format!("Forbidden: {}", reason)).await?;
        return Err(ProxyError::HostDenied { host, reason });
    }

    // Connect to the resolved IP directly — NOT re-resolving the hostname.
    // This eliminates the DNS rebinding TOCTOU: the IPs were already checked
    // against the link-local range in check_host() above.
    let resolved = &check.resolved_addrs;
    if resolved.is_empty() {
        let reason = "DNS resolution returned no addresses".to_string();
        // Discard the write result so a client-side hangup during the 502
        // doesn't shadow the more descriptive UpstreamConnect error below.
        // The audit entry is recorded inside write_upstream_failure before
        // the response is sent, so audit coverage is preserved regardless.
        let _ = write_upstream_failure(stream, audit_log, &host, port, &reason).await;
        return Err(ProxyError::UpstreamConnect {
            host: host.clone(),
            reason,
        });
    }

    let mut upstream = match connect_to_resolved(resolved, &host).await {
        Ok(stream) => stream,
        Err(err) => {
            // Mirror the empty-DNS branch above: surface the upstream
            // failure with a 502 and an audit entry instead of dropping
            // the client socket silently. See issue #998.
            let reason = match &err {
                ProxyError::UpstreamConnect { reason, .. } => reason.clone(),
                other => other.to_string(),
            };
            // Discard the write result for the same reason as the empty-DNS
            // branch above: preserve the original UpstreamConnect error.
            let _ = write_upstream_failure(stream, audit_log, &host, port, &reason).await;
            return Err(err);
        }
    };

    // R6-A-WR-01: the upstream was contacted, so record it BEFORE the 200.
    // A failed 200 write returns through `?`, and a cancellation (proxy
    // shutdown against a stalled client) drops this future at the write;
    // neither may lose the record.
    audit::log_allowed(
        audit_log,
        audit::ProxyMode::Connect,
        &audit::EventContext::default(),
        &host,
        port,
        "CONNECT",
    );
    // Send 200 Connection Established
    send_response(stream, 200, "Connection Established").await?;

    // Bidirectional relay
    let result = tokio::io::copy_bidirectional(stream, &mut upstream).await;
    debug!("CONNECT tunnel closed for {}:{}: {:?}", host, port, result);

    Ok(())
}

/// Connect to one of the pre-resolved socket addresses with timeout.
///
/// Tries each address in order until one succeeds. This connects to the
/// IP directly (not re-resolving the hostname), preventing DNS rebinding.
async fn connect_to_resolved(addrs: &[SocketAddr], host: &str) -> Result<TcpStream> {
    let mut last_err = None;
    for addr in addrs {
        match tokio::time::timeout(UPSTREAM_CONNECT_TIMEOUT, TcpStream::connect(addr)).await {
            Ok(Ok(stream)) => return Ok(stream),
            Ok(Err(e)) => {
                debug!("Connect to {} failed: {}", addr, e);
                last_err = Some(e.to_string());
            }
            Err(_) => {
                debug!("Connect to {} timed out", addr);
                last_err = Some("connection timed out".to_string());
            }
        }
    }
    Err(ProxyError::UpstreamConnect {
        host: host.to_string(),
        reason: last_err.unwrap_or_else(|| "no addresses to connect to".to_string()),
    })
}

/// Parse the target host and port from a CONNECT request line.
///
/// Expected format: "CONNECT host:port HTTP/1.1"
fn parse_connect_target(line: &str) -> Result<(String, u16)> {
    let parts: Vec<&str> = line.split_whitespace().collect();
    if parts.len() < 2 || parts[0] != "CONNECT" {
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
        // No port specified, default to 443 for CONNECT
        Ok((authority.to_string(), 443))
    }
}

/// Validate the Proxy-Authorization header against the session token.
///
/// Delegates to `token::validate_proxy_auth` which accepts both Bearer
/// and Basic auth formats.
fn validate_proxy_auth(headers: &RequestHeaders, session_token: &Zeroizing<String>) -> Result<()> {
    token::validate_proxy_auth(headers, session_token)
}

/// Send an HTTP response line to the client.
///
/// The `reason` phrase is sanitised by replacing `\r` and `\n` with spaces
/// before being inlined into the status line. This is defence in depth
/// against HTTP response splitting: today's call sites all produce safe
/// strings, but `send_response` is on a protocol-formatting boundary and
/// guarding it makes future call sites safe by construction.
async fn send_response<S: AsyncWrite + Unpin>(
    stream: &mut S,
    status: u16,
    reason: &str,
) -> Result<()> {
    let sanitised_reason = reason.replace(['\r', '\n'], " ");
    let response = format!("HTTP/1.1 {} {}\r\n\r\n", status, sanitised_reason);
    stream.write_all(response.as_bytes()).await?;
    stream.flush().await?;
    Ok(())
}

/// Surface an upstream-connect failure to both the client and the audit log.
///
/// Used by the two failure branches in [`handle_connect`] that cannot
/// establish the upstream TCP leg: empty DNS resolution, and a refused or
/// timed-out connect to a resolved address. Both shapes share the same
/// observable contract — `502 Bad Gateway` to the client, `log_denied` with
/// [`nono::undo::NetworkAuditDenialCategory::UpstreamConnectFailed`] in the
/// audit log.
async fn write_upstream_failure<S: AsyncWrite + Unpin>(
    stream: &mut S,
    audit_log: Option<&audit::SharedAuditLog>,
    host: &str,
    port: u16,
    reason: &str,
) -> Result<()> {
    audit::log_denied(
        audit_log,
        audit::ProxyMode::Connect,
        nono::undo::NetworkAuditDenialCategory::UpstreamConnectFailed,
        &audit::EventContext::default(),
        host,
        port,
        reason,
    );
    send_response(stream, 502, &format!("Upstream connect failed: {}", reason)).await
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_connect_with_port() {
        let (host, port) = parse_connect_target("CONNECT api.openai.com:443 HTTP/1.1").unwrap();
        assert_eq!(host, "api.openai.com");
        assert_eq!(port, 443);
    }

    #[test]
    fn test_parse_connect_without_port() {
        let (host, port) = parse_connect_target("CONNECT example.com HTTP/1.1").unwrap();
        assert_eq!(host, "example.com");
        assert_eq!(port, 443);
    }

    #[test]
    fn test_parse_connect_custom_port() {
        let (host, port) = parse_connect_target("CONNECT internal:8443 HTTP/1.1").unwrap();
        assert_eq!(host, "internal");
        assert_eq!(port, 8443);
    }

    #[test]
    fn test_parse_connect_malformed() {
        assert!(parse_connect_target("GET /").is_err());
        assert!(parse_connect_target("").is_err());
    }

    #[test]
    fn test_validate_proxy_auth_valid() {
        let token = Zeroizing::new("abc123".to_string());
        let header = b"Proxy-Authorization: Bearer abc123\r\n\r\n";
        assert!(validate_proxy_auth(
            &crate::http_headers::parse_request_headers(header).unwrap(),
            &token
        )
        .is_ok());
    }

    #[test]
    fn test_validate_proxy_auth_invalid() {
        let token = Zeroizing::new("abc123".to_string());
        let header = b"Proxy-Authorization: Bearer wrong\r\n\r\n";
        assert!(validate_proxy_auth(
            &crate::http_headers::parse_request_headers(header).unwrap(),
            &token
        )
        .is_err());
    }

    #[test]
    fn test_validate_proxy_auth_missing() {
        let token = Zeroizing::new("abc123".to_string());
        let header = b"Host: example.com\r\n\r\n";
        assert!(validate_proxy_auth(
            &crate::http_headers::parse_request_headers(header).unwrap(),
            &token
        )
        .is_err());
    }

    use nono::undo::{NetworkAuditDecision, NetworkAuditDenialCategory, NetworkAuditMode};
    use tokio::io::{duplex, AsyncReadExt};

    /// Drain the reader end of a duplex pair until EOF and return the bytes
    /// as a String.
    async fn read_to_string<R: tokio::io::AsyncRead + Unpin>(mut reader: R) -> String {
        let mut buf = Vec::new();
        reader.read_to_end(&mut buf).await.unwrap();
        String::from_utf8(buf).unwrap()
    }

    #[tokio::test]
    async fn write_upstream_failure_sends_502_status_line() {
        let (server, client) = duplex(1024);
        let mut server = server;

        write_upstream_failure(&mut server, None, "example.com", 443, "connection refused")
            .await
            .unwrap();
        drop(server);

        let response = read_to_string(client).await;
        assert!(
            response.starts_with("HTTP/1.1 502 "),
            "expected 502 status line, got: {:?}",
            response
        );
        assert!(
            response.contains("Upstream connect failed: connection refused"),
            "expected reason on status line, got: {:?}",
            response
        );
    }

    #[tokio::test]
    async fn write_upstream_failure_records_audit_entry() {
        let (mut server, _client) = duplex(1024);
        let log = audit::new_audit_log();

        write_upstream_failure(
            &mut server,
            Some(&log),
            "example.com",
            443,
            "connection refused",
        )
        .await
        .unwrap();

        let events = audit::drain_audit_events(&log);
        assert_eq!(events.len(), 1);
        let event = &events[0];
        assert_eq!(event.mode, NetworkAuditMode::Connect);
        assert_eq!(event.decision, NetworkAuditDecision::Deny);
        assert_eq!(
            event.denial_category,
            Some(NetworkAuditDenialCategory::UpstreamConnectFailed)
        );
        assert_eq!(event.target, "example.com");
        assert_eq!(event.port, Some(443));
        assert_eq!(event.reason.as_deref(), Some("connection refused"));
    }

    #[tokio::test]
    async fn write_upstream_failure_without_audit_log_still_writes_response() {
        let (mut server, client) = duplex(1024);

        write_upstream_failure(&mut server, None, "example.com", 443, "connection refused")
            .await
            .unwrap();
        drop(server);

        let response = read_to_string(client).await;
        assert!(response.starts_with("HTTP/1.1 502 "));
    }

    #[tokio::test]
    async fn write_upstream_failure_sanitises_crlf_in_reason() {
        let (mut server, client) = duplex(1024);

        write_upstream_failure(
            &mut server,
            None,
            "example.com",
            443,
            "connection refused\r\nX-Injected: yes",
        )
        .await
        .unwrap();
        drop(server);

        let response = read_to_string(client).await;

        // The status line must contain neither raw CR nor LF until the
        // single CRLFCRLF terminator at the end. Response splitting via a
        // crafted reason string must not be possible.
        let terminator = "\r\n\r\n";
        let body_end = response.find(terminator).expect("response must terminate");
        let status_line = &response[..body_end];
        assert!(
            !status_line.contains('\r'),
            "status line must not contain CR, got: {:?}",
            status_line
        );
        assert!(
            !status_line.contains('\n'),
            "status line must not contain LF, got: {:?}",
            status_line
        );

        // The injected header name should not appear as a real header
        // (i.e., must not be split out of the reason phrase).
        assert!(
            !response.contains("\r\nX-Injected:"),
            "injected header must not be split into a real header: {:?}",
            response
        );
    }

    #[tokio::test]
    async fn write_upstream_failure_round_trips_timeout_reason() {
        let (mut server, client) = duplex(1024);
        let log = audit::new_audit_log();

        write_upstream_failure(
            &mut server,
            Some(&log),
            "slow.example.com",
            443,
            "connection timed out",
        )
        .await
        .unwrap();
        drop(server);

        let response = read_to_string(client).await;
        assert!(response.contains("connection timed out"));

        let events = audit::drain_audit_events(&log);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].reason.as_deref(), Some("connection timed out"));
    }

    /// D-02 / #1151 keep-open equivalence test.
    ///
    /// An upstream listener that accepts and holds every connection; returns
    /// its port and a counter of accepted connections.
    async fn holding_upstream() -> (
        u16,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
        tokio::task::JoinHandle<()>,
    ) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let accepted = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = std::sync::Arc::clone(&accepted);
        let task = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((sock, _)) = listener.accept().await {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                held.push(sock);
            }
        });
        (port, accepted, task)
    }

    /// Exactly one CONNECT allow record for `127.0.0.1:port`.
    fn assert_single_connect_allow(log: &audit::SharedAuditLog, port: u16) {
        let events = audit::drain_audit_events(log);
        assert_eq!(events.len(), 1, "exactly one record: {events:?}");
        let ev = &events[0];
        assert_eq!(ev.decision, NetworkAuditDecision::Allow, "{ev:?}");
        assert_eq!(ev.mode, NetworkAuditMode::Connect);
        assert_eq!(ev.target, "127.0.0.1");
        assert_eq!(ev.port, Some(port));
        assert_eq!(ev.method.as_deref(), Some("CONNECT"));
    }

    /// R6-A-WR-01: the upstream connect succeeded, then the 200 to the
    /// client fails (the proxy-side socket can no longer send, as after the
    /// client hung up). `handle_connect` returns the write error through `?`,
    /// and the record of the upstream contact must already be in the log.
    #[tokio::test]
    async fn connect_audit_when_200_fails() {
        use tokio::io::AsyncWriteExt;
        let (port, accepted, upstream) = holding_upstream().await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (c, a) = tokio::join!(tokio::net::TcpStream::connect(addr), listener.accept());
        let client = c.unwrap();
        let mut server_stream = a.unwrap().0;
        server_stream.shutdown().await.unwrap();
        let log = audit::new_audit_log();
        let token = Zeroizing::new("tok".to_string());
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            handle_connect(
                &format!("CONNECT 127.0.0.1:{port} HTTP/1.1"),
                &mut server_stream,
                &crate::filter::ProxyFilter::allow_all(),
                &token,
                &crate::http_headers::parse_request_headers(b"Host: x\r\n\r\n").unwrap(),
                Some(&log),
                false,
            ),
        )
        .await
        .expect("handle_connect must end when the 200 cannot be written");
        assert!(
            result.is_err(),
            "non-vacuity: the 200 write must fail: {result:?}"
        );
        // The listener task may not have polled its accept yet.
        for _ in 0..100 {
            if accepted.load(std::sync::atomic::Ordering::SeqCst) > 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(
            accepted.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "non-vacuity: the upstream was contacted"
        );
        assert_single_connect_allow(&log, port);
        drop(client);
        upstream.abort();
    }

    /// R6-A-WR-01: the 200 blocks on a client that never reads, and the
    /// handler is dropped there (the `select!` shape of proxy shutdown). The
    /// record of the upstream contact must already be in the log.
    #[tokio::test]
    async fn connect_audit_when_200_cancelled() {
        let (port, accepted, upstream) = holding_upstream().await;
        let (client, mut server_stream, info) = crate::reverse::stalled_client_pair().await;
        eprintln!("connect_audit_when_200_cancelled: {info}");
        let log = audit::new_audit_log();
        let token = Zeroizing::new("tok".to_string());
        let filter = crate::filter::ProxyFilter::allow_all();
        let headers = crate::http_headers::parse_request_headers(b"Host: x\r\n\r\n").unwrap();
        let line = format!("CONNECT 127.0.0.1:{port} HTTP/1.1");
        let finished = tokio::select! {
            biased;
            r = handle_connect(&line, &mut server_stream, &filter, &token, &headers, Some(&log), false) => Some(r),
            () = tokio::time::sleep(std::time::Duration::from_millis(1000)) => None,
        };
        assert!(
            finished.is_none(),
            "non-vacuity: the 200 must still be blocked: {finished:?}"
        );
        assert_eq!(
            accepted.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "non-vacuity: the upstream was contacted"
        );
        assert_single_connect_allow(&log, port);
        drop(client);
        upstream.abort();
    }

    /// Drives `handle_connect` with a CONNECT request that has NO `Proxy-Authorization`
    /// header. Asserts the handler does NOT send a 407 (Proxy Authentication Required)
    /// and does NOT return an `InvalidToken` error — i.e. missing auth is treated
    /// leniently (logged at debug, execution continues), which IS the #1151 keep-open
    /// intent. Any failure in the unit context must be an upstream/host error, not an
    /// auth rejection.
    ///
    /// Targets the direct `connect::handle_connect` path only. The external-proxy bypass
    /// arm (`server.rs:572-586`) deliberately enforces strict auth first and is out of
    /// scope (Pitfall 3 in 89-PATTERNS.md).
    #[tokio::test]
    async fn connect_keeps_open_on_missing_proxy_auth() {
        use crate::filter::ProxyFilter;
        use tokio::io::AsyncReadExt;
        use tokio::net::TcpListener;

        // Bind a loopback listener so we have a real TcpStream pair to hand to
        // handle_connect (the function signature requires &mut TcpStream, not a
        // generic writer).
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        // Accept the server side and connect the client side concurrently.
        let (connect_result, accept_result) =
            tokio::join!(tokio::net::TcpStream::connect(addr), listener.accept());
        let mut server_stream = accept_result.unwrap().0;

        // The connected client-side stream is our "response reader" — we read
        // whatever handle_connect writes back to the proxy client.
        let mut client_conn = connect_result.unwrap();

        // CONNECT line — 127.0.0.1:1 is refused quickly; the loopback port
        // will not accept new connections so we get an UpstreamConnect error
        // without real network traffic.
        let connect_line = "CONNECT 127.0.0.1:1 HTTP/1.1";

        // Headers with NO Proxy-Authorization — this is the keep-open scenario.
        // The handler must ignore the missing auth and proceed to the host-filter
        // and upstream-connect stages.
        let remaining_header = b"Host: 127.0.0.1:1\r\n\r\n";

        let session_token = Zeroizing::new("test-session-token".to_string());
        let filter = ProxyFilter::allow_all();
        let log = audit::new_audit_log();

        // Run handle_connect. We expect it to proceed past the auth check (no 407
        // emitted) and fail with an UpstreamConnect / Io error when it cannot
        // reach 127.0.0.1:1. We do not assert Ok(()); we assert on what failed.
        let result = handle_connect(
            connect_line,
            &mut server_stream,
            &filter,
            &session_token,
            &crate::http_headers::parse_request_headers(remaining_header).unwrap(),
            Some(&log),
            false,
        )
        .await;

        // Drop the server side so the client reader can drain to EOF.
        drop(server_stream);

        // Read whatever was written to the "client" side of the connection.
        let mut response_bytes = Vec::new();
        client_conn.read_to_end(&mut response_bytes).await.unwrap();
        let response = String::from_utf8_lossy(&response_bytes);

        // ASSERTION 1 (core equivalence): the client must NOT have received a
        // 407 Proxy Authentication Required status — missing auth is lenient.
        assert!(
            !response.starts_with("HTTP/1.1 407"),
            "D-02: handler must NOT send 407 on missing Proxy-Authorization; got: {:?}",
            response
        );

        // ASSERTION 2: the error (if any) must be an upstream/host error, not
        // an InvalidToken auth rejection.
        if let Err(ref e) = result {
            assert!(
                !matches!(e, ProxyError::InvalidToken),
                "D-02: handler must NOT return InvalidToken on missing auth; got: {:?}",
                e
            );
        }

        // ASSERTION 3: no auth-failure audit event was emitted.
        let events = audit::drain_audit_events(&log);
        for event in &events {
            assert_ne!(
                event.denial_category,
                Some(NetworkAuditDenialCategory::AuthenticationFailed),
                "D-02: no AuthenticationFailed audit event expected; got: {:?}",
                event
            );
        }
    }
}
