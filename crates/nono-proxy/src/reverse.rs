//! Reverse proxy handler (Mode 2 — Credential Injection).
//!
//! Routes requests by path prefix to upstream APIs, injecting credentials
//! from the keystore. The agent uses `http://localhost:PORT/openai/v1/chat`
//! and the proxy rewrites to `https://api.openai.com/v1/chat` with the
//! real credential injected.
//!
//! Supports multiple injection modes:
//! - `header`: Inject into HTTP header (e.g., `Authorization: Bearer ...`)
//! - `url_path`: Replace pattern in URL path (e.g., Telegram `/bot{}/`)
//! - `query_param`: Add/replace query parameter (e.g., `?api_key=...`)
//! - `basic_auth`: HTTP Basic Authentication
//!
//! Streaming responses (SSE, MCP Streamable HTTP, A2A JSON-RPC) are
//! forwarded without buffering.

use crate::audit;
use crate::auth::UpstreamAuthMaterial;
use crate::config::EndpointPolicyOutcome;
use crate::config::InjectMode;
use crate::credential::{CredentialStore, LoadedCredential, SpiffeAssertionRoute};
use crate::error::{ProxyError, Result};
use crate::filter::ProxyFilter;
use crate::http_headers::RequestHeaders;
use crate::redact::{path_target, strip_userinfo, RedactedTarget};
use crate::route::{LoadedRoute, RouteStore};
use crate::token;
use serde_json::Value;
use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tracing::{debug, warn};
use zeroize::Zeroizing;

/// Maximum request body size (16 MiB). Prevents DoS from malicious Content-Length.
const MAX_REQUEST_BODY: usize = 16 * 1024 * 1024;

/// Timeout for upstream TCP connect.
const UPSTREAM_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// Upper bound on reading one client request: the header block in
/// `server::handle_connection` and every request body read through
/// [`read_request_body`] (A-WR-04). The ONE timeout value; on a session route
/// the body deadline is further capped at the key's remaining TTL. Tests
/// shorten the header-read deadline through a test-only field on the
/// server state, never by sleeping this value.
pub(crate) const REQUEST_READ_TIMEOUT: Duration = Duration::from_secs(30);

/// Longest a reverse route waits for the upstream to produce the next chunk
/// of a response (R3-A-WR-03). Sized for LLM and SSE streams, which can pause
/// for minutes between events; the forward path's shorter 30 s bound does not
/// fit them. Tests shorten it through [`ReverseBounds`], never by sleeping
/// this value; it is not reachable from production configuration.
pub const REVERSE_UPSTREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(300);

/// Longest one reverse-route exchange (upstream request write plus response
/// relay) may last overall (R3-A-WR-03), so a trickling upstream cannot pin a
/// connection slot. On a session route the window is further capped at the
/// agent key's remaining TTL. Not reachable from production configuration.
pub const REVERSE_RESPONSE_DEADLINE: Duration = Duration::from_secs(3600);

/// Time bounds for the reverse routes (R3-A-WR-03). Production uses
/// [`ReverseBounds::PRODUCTION`]; only test code builds anything else.
#[derive(Debug, Clone, Copy)]
pub struct ReverseBounds {
    /// Bound on each upstream TLS handshake.
    pub connect: Duration,
    /// Bound on each upstream read between chunks.
    pub idle: Duration,
    /// Bound on the whole request write plus response relay.
    pub response_deadline: Duration,
}

impl ReverseBounds {
    /// The production bounds.
    pub const PRODUCTION: ReverseBounds = ReverseBounds {
        connect: UPSTREAM_CONNECT_TIMEOUT,
        idle: REVERSE_UPSTREAM_IDLE_TIMEOUT,
        response_deadline: REVERSE_RESPONSE_DEADLINE,
    };

    /// Start one exchange: the absolute deadline is `now + response_deadline`,
    /// further capped at `session_remaining` (the agent key's remaining TTL)
    /// when the route is a session route. Checked arithmetic; an
    /// unrepresentable deadline refuses the exchange (fail closed).
    fn start_exchange(&self, session_remaining: Option<Duration>) -> Result<ExchangeBounds> {
        let window = match session_remaining {
            Some(remaining) => self.response_deadline.min(remaining),
            None => self.response_deadline,
        };
        let deadline = tokio::time::Instant::now()
            .checked_add(window)
            .ok_or_else(|| ProxyError::HttpParse("response deadline out of range".to_string()))?;
        Ok(ExchangeBounds {
            idle: self.idle,
            deadline,
        })
    }
}

/// The bounds of one in-flight reverse exchange.
#[derive(Debug, Clone, Copy)]
pub struct ExchangeBounds {
    /// Bound on each upstream read between chunks.
    pub idle: Duration,
    /// Absolute end of the exchange.
    pub deadline: tokio::time::Instant,
}

impl ExchangeBounds {
    /// The instant the next wait must end by: now + idle, never past the
    /// overall deadline.
    fn next_wake(&self) -> tokio::time::Instant {
        tokio::time::Instant::now()
            .checked_add(self.idle)
            .map_or(self.deadline, |t| t.min(self.deadline))
    }
}

/// Fixed audit and log reason for an upstream request write that failed with
/// an I/O error (R4-A-WR-01). Shared with the forward path.
pub(crate) const UPSTREAM_WRITE_FAILED_REASON: &str = "upstream request write failed";

/// Fixed audit and log reason for an upstream request write that missed the
/// exchange deadline. Shared with the forward path.
pub(crate) const UPSTREAM_WRITE_TIMED_OUT_REASON: &str = "upstream request write timed out";

/// Outcome of writing a request to the upstream. An I/O error is an outcome,
/// never a `?`-propagated `Err`: the head (and so any injected credential)
/// may already have reached the upstream, so the caller must still audit and
/// answer (R4-A-WR-01).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WriteOutcome {
    /// The whole request was written and flushed.
    Written,
    /// The write failed with an I/O error (reset, broken pipe, ...).
    Failed,
    /// The exchange deadline passed before the write completed.
    TimedOut,
}

impl WriteOutcome {
    /// The fixed denial reason for an unwritten request, `None` when written.
    pub(crate) fn denial_reason(self) -> Option<&'static str> {
        match self {
            WriteOutcome::Written => None,
            WriteOutcome::Failed => Some(UPSTREAM_WRITE_FAILED_REASON),
            WriteOutcome::TimedOut => Some(UPSTREAM_WRITE_TIMED_OUT_REASON),
        }
    }
}

/// Write the upstream request (head, then body in 64 KiB chunks so the
/// deadline applies under backpressure on every platform) under the exchange
/// deadline. Only the error kind is logged; no content is logged.
async fn send_upstream_request<W: tokio::io::AsyncWrite + Unpin>(
    upstream: &mut W,
    head: &[u8],
    body: &[u8],
    bounds: &ExchangeBounds,
) -> WriteOutcome {
    const CHUNK: usize = 64 * 1024;
    let write = async {
        upstream.write_all(head).await?;
        for chunk in body.chunks(CHUNK) {
            upstream.write_all(chunk).await?;
        }
        upstream.flush().await
    };
    match tokio::time::timeout_at(bounds.deadline, write).await {
        Ok(Ok(())) => WriteOutcome::Written,
        Ok(Err(e)) => {
            debug!("Upstream request write failed: {:?}", e.kind());
            WriteOutcome::Failed
        }
        Err(_) => {
            debug!("Upstream request write hit the exchange deadline");
            WriteOutcome::TimedOut
        }
    }
}

/// The one way a reverse handler sends its request upstream (R4-A-WR-01).
/// On `Written` the upstream stream is handed back for the response relay.
/// On `Failed` or `TimedOut` the upstream is closed first, then the client is
/// answered 502 and exactly one `UpstreamConnectFailed` denial is audited
/// with fixed reason text, and `None` is returned: the caller returns. The
/// early upstream response of a failed write is deliberately not read or
/// relayed (T-126.1-222).
///
/// R7-A-WR-01: the caller's exchange guard is built BEFORE this call and
/// passed in, so a cancellation at any await of the write (head, body
/// chunks, flush) records the exchange once through the guard's `Drop`. On
/// a Failed or TimedOut write the guard is disarmed before the denial, so
/// the denial is the only record.
#[allow(clippy::too_many_arguments)]
async fn write_upstream_or_deny<W: tokio::io::AsyncWrite + Unpin, F: FnOnce(u16)>(
    mut upstream: W,
    head: &[u8],
    body: &[u8],
    bounds: &ExchangeBounds,
    guard: &mut AuditOnDrop<F>,
    stream: &mut TcpStream,
    audit_log: Option<&audit::SharedAuditLog>,
    service: &str,
) -> Result<Option<W>> {
    let outcome = send_upstream_request(&mut upstream, head, body, bounds).await;
    match outcome.denial_reason() {
        None => Ok(Some(upstream)),
        Some(reason) => {
            drop(upstream);
            guard.disarm();
            deny_upstream_write(stream, audit_log, service, reason).await?;
            Ok(None)
        }
    }
}

/// Answer 502 and audit a failed or timed-out upstream request write. The
/// reason is fixed text; nothing request- or response-derived is recorded.
///
/// R5-A-IN-01: the denial is audited first, then the 502 is written under
/// [`crate::server::DENY_WRITE_BOUND`], the bound the forward denial uses, so
/// a client that never reads cannot pin the task on the denial. A write
/// error or timeout is logged by kind only; the function returns `Ok(())`.
async fn deny_upstream_write(
    stream: &mut TcpStream,
    audit_log: Option<&audit::SharedAuditLog>,
    service: &str,
    reason: &'static str,
) -> Result<()> {
    warn!("{} for service '{}'", reason, service);
    audit::log_denied(
        audit_log,
        audit::ProxyMode::Reverse,
        nono::undo::NetworkAuditDenialCategory::UpstreamConnectFailed,
        &audit::EventContext {
            route_id: Some(service),
            ..Default::default()
        },
        service,
        0,
        reason,
    );
    match tokio::time::timeout(
        crate::server::DENY_WRITE_BOUND,
        send_error(stream, 502, "Bad Gateway"),
    )
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(ProxyError::Io(e))) => debug!("reverse 502 write failed: {:?}", e.kind()),
        Ok(Err(_)) => debug!("reverse 502 write failed"),
        Err(_) => debug!("reverse 502 write timed out"),
    }
    Ok(())
}

/// Outcome of [`read_request_body`].
#[derive(Debug)]
pub(crate) enum BodyRead {
    /// The full declared body (empty when no Content-Length was sent).
    Complete(Vec<u8>),
    /// The declared Content-Length exceeds the caller's limit; nothing was read.
    TooLarge,
    /// The client did not deliver the declared body within the deadline.
    TimedOut,
}

/// Read a request body of `content_length` bytes: the ONLY request-body read
/// in the proxy (A-WR-04).
///
/// `buffered` holds bytes the header reader already pulled past the header
/// block; they are used first. The rest is read from `stream` under
/// `deadline`, so a client that declares a large body and trickles it can no
/// longer hold the request (and, on a session route, the looked-up key) open
/// indefinitely.
pub(crate) async fn read_request_body(
    stream: &mut TcpStream,
    buffered: &[u8],
    content_length: Option<usize>,
    max: usize,
    deadline: Duration,
) -> Result<BodyRead> {
    let Some(len) = content_length else {
        return Ok(BodyRead::Complete(Vec::new()));
    };
    if len > max {
        return Ok(BodyRead::TooLarge);
    }
    let mut buf = Vec::with_capacity(len);
    let pre = buffered.len().min(len);
    buf.extend_from_slice(&buffered[..pre]);
    let remaining = len.saturating_sub(pre);
    if remaining > 0 {
        let mut rest = vec![0u8; remaining];
        match tokio::time::timeout(deadline, stream.read_exact(&mut rest)).await {
            Err(_elapsed) => return Ok(BodyRead::TimedOut),
            Ok(read) => {
                read?;
            }
        }
        buf.extend_from_slice(&rest);
    }
    Ok(BodyRead::Complete(buf))
}

/// Answer a body read that did not complete: 413 for an oversized declared
/// length, 408 for a missed deadline. Returns the body when it completed.
async fn body_or_refuse(stream: &mut TcpStream, read: BodyRead) -> Result<Option<Vec<u8>>> {
    match read {
        BodyRead::Complete(body) => Ok(Some(body)),
        BodyRead::TooLarge => {
            send_error(stream, 413, "Payload Too Large").await?;
            Ok(None)
        }
        BodyRead::TimedOut => {
            warn!("Request body not received within the read deadline");
            send_error(stream, 408, "Request Timeout").await?;
            Ok(None)
        }
    }
}

/// Refuse a request whose session credential has expired (D-12): 401 with an
/// empty body and a `ManagedCredentialUnavailable` audit denial. The single
/// refusal used both at lookup time and at the injection-time re-check
/// (A-WR-04), so the two are indistinguishable to the client and the audit.
async fn deny_session_expired(
    stream: &mut TcpStream,
    ctx: &ReverseProxyCtx<'_>,
    service: &str,
) -> Result<()> {
    warn!("Session credential for service '{}' has expired", service);
    audit::log_denied(
        ctx.audit_log,
        audit::ProxyMode::Reverse,
        nono::undo::NetworkAuditDenialCategory::ManagedCredentialUnavailable,
        &audit::EventContext {
            route_id: Some(service),
            managed_credential_active: Some(false),
            ..Default::default()
        },
        service,
        0,
        "session credential expired",
    );
    stream
        .write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n")
        .await?;
    stream.flush().await?;
    Ok(())
}

/// Handle a non-CONNECT HTTP request (reverse proxy mode).
///
/// Reads the full HTTP request from the client, matches path prefix to
/// a configured route, injects credentials, and forwards to the upstream.
/// Shared context passed from the server to the reverse proxy handler.
pub struct ReverseProxyCtx<'a> {
    /// Route store for upstream URL, L7 filtering, and per-route TLS
    pub route_store: &'a RouteStore,
    /// Credential store for service lookups (optional injection)
    pub credential_store: &'a CredentialStore,
    /// Session token for authentication
    pub session_token: &'a Zeroizing<String>,
    /// Host filter for upstream validation
    pub filter: &'a ProxyFilter,
    /// Shared TLS connector (direct-TLS forwarding path)
    pub tls_connector: &'a TlsConnector,
    /// Default TLS client configuration (for `UpstreamPool` per-route client identity).
    /// Upstream cdeeb5b9 (#983): pool infrastructure absorbed; direct-TLS path retained.
    pub default_tls_config: &'a Arc<rustls::ClientConfig>,
    /// Upstream HTTP connection pool (HTTP/1.1 keep-alive + optional HTTP/2 multiplexing).
    /// Upstream cdeeb5b9 (#983): pool infrastructure absorbed; direct-TLS path retained.
    pub upstream_pool: &'a crate::pool::UpstreamPool,
    /// Shared network audit sink for session metadata capture
    pub audit_log: Option<&'a audit::SharedAuditLog>,
    /// Shared OAuth-capture phantom store (SEC-02, D-01r) — the single
    /// instance every capture-declared relay site (this plan's site 1, and
    /// Plan 114-06's sites 2/3) mints/resolves phantoms against.
    pub capture_store: &'a crate::capture::CapturePhantomStore,
    /// When `false`, the session-token / phantom-token auth checks below are
    /// skipped entirely — every request is forwarded unauthenticated.
    /// Set by the standalone `nono proxy --no-auth` command; the sandboxed
    /// `run`/`shell`/`wrap` path and the default standalone invocation leave
    /// this `true`, matching this fork's pre-existing (always-authenticated)
    /// behavior byte-for-byte.
    /// Phase 112 SEC-07 (adapted from upstream `2663e990`, #1261).
    pub require_auth: bool,
    /// Per-route rate limiter (Phase 122 NETH-05, #1428). Consulted after the
    /// route match and forward-path gate and before `ctx.filter.check_host(`.
    pub rate_limiter: &'a crate::rate_limit::RouteRateLimiter,
    /// Handshake, idle and overall response bounds (R3-A-WR-03).
    pub bounds: ReverseBounds,
}

/// Handle a non-CONNECT HTTP request (reverse proxy mode).
///
/// `buffered_body` contains any bytes the BufReader read ahead beyond the
/// headers. These are prepended to the body read from the stream to prevent
/// data loss.
///
/// ## Phantom Token Pattern
///
/// The client (SDK) sends the session token as its "API key". The proxy:
/// 1. Extracts the service from the path (e.g., `/openai/v1/chat` → `openai`)
/// 2. Looks up which header that service uses (e.g., `Authorization` or `x-api-key`)
/// 3. Validates the phantom token from that header
/// 4. Replaces it with the real credential from keyring
pub(crate) async fn handle_reverse_proxy(
    first_line: &str,
    stream: &mut TcpStream,
    headers: &RequestHeaders,
    ctx: &ReverseProxyCtx<'_>,
    buffered_body: &[u8],
) -> Result<()> {
    // Parse method, path, and HTTP version
    let (method, path, version) = parse_request_line(first_line)?;
    let phantom = ctx.session_token.as_str();
    debug!("Reverse proxy request: {}", method);

    // Extract service prefix from path (e.g., "/openai/v1/chat" -> ("openai", "/v1/chat"))
    let (service, upstream_path) =
        match parse_session_service(&path).filter(|(key, _)| ctx.route_store.get(key).is_some()) {
            Some(session) => session,
            None => parse_service_prefix(&path)?,
        };

    // Look up route for service (required — provides upstream URL and L7 filtering)
    let route = ctx
        .route_store
        .get(&service)
        .ok_or_else(|| ProxyError::UnknownService {
            prefix: path_target(&service, phantom).to_string(),
        })?;

    // L7 endpoint filtering: check method+path against rules before any
    // credential operations. Denied endpoints get 403 immediately.
    // This check runs regardless of whether a credential is configured.
    if !route.endpoint_rules.is_allowed(&method, &upstream_path) {
        let reason = format!("endpoint denied: {} on service '{}'", method, service);
        warn!("{}", reason);
        audit::log_denied(
            ctx.audit_log,
            audit::ProxyMode::Reverse,
            nono::undo::NetworkAuditDenialCategory::EndpointPolicy,
            &audit::EventContext {
                route_id: Some(&service),
                ..Default::default()
            },
            &service,
            0,
            &reason,
        );
        send_error(stream, 403, "Forbidden").await?;
        return Ok(());
    }

    // Structured L7 endpoint policy: evaluate explicit deny/approve/allow rules.
    // evaluate() is idempotent on legacy routes (endpoint_rules only) because
    // CompiledEndpointPolicy::compile() wraps legacy rules as allow entries with
    // a deny-default when rules are non-empty, mirroring endpoint_rules semantics.
    // When an explicit endpoint_policy is configured, this enforces deny and approve
    // rules that the legacy endpoint_rules path would silently ignore.
    //
    // Approve fails closed: no approval backend is wired yet. A route that matches
    // an approve rule (or default: approve) returns 403 until an approval backend
    // is implemented. This preserves Fail-Secure — an operator-configurable control
    // must never silently degrade to a pass-through.
    //
    // IMPORTANT: match is exhaustive (no wildcard arm) so the compiler forces
    // handling of every current and future EndpointPolicyOutcome variant.
    match route.endpoint_policy.evaluate(&method, &upstream_path) {
        EndpointPolicyOutcome::Allow { .. } => {
            // Explicit allow — fall through to credential lookup below.
        }
        EndpointPolicyOutcome::Deny { reason, rule_label } => {
            let deny_reason = format!(
                "endpoint_policy denied: {} on service '{}' (rule: {})",
                method, service, rule_label,
            );
            if let Some(r) = reason {
                warn!("{} — reason: {}", deny_reason, r);
            } else {
                warn!("{}", deny_reason);
            }
            audit::log_denied(
                ctx.audit_log,
                audit::ProxyMode::Reverse,
                nono::undo::NetworkAuditDenialCategory::EndpointPolicy,
                &audit::EventContext {
                    route_id: Some(&service),
                    ..Default::default()
                },
                &service,
                0,
                &deny_reason,
            );
            send_error(stream, 403, "Forbidden").await?;
            return Ok(());
        }
        EndpointPolicyOutcome::Approve { rule_label, .. } => {
            // No approval backend is implemented — fail closed rather than
            // forwarding the request with the real upstream credential.
            let deny_reason = format!(
                "endpoint_policy requires approval but no approval backend is configured \
                 — failing closed: {} on service '{}' (rule: {})",
                method, service, rule_label,
            );
            warn!("{}", deny_reason);
            audit::log_denied(
                ctx.audit_log,
                audit::ProxyMode::Reverse,
                nono::undo::NetworkAuditDenialCategory::EndpointPolicy,
                &audit::EventContext {
                    route_id: Some(&service),
                    ..Default::default()
                },
                &service,
                0,
                &deny_reason,
            );
            send_error(stream, 403, "Forbidden").await?;
            return Ok(());
        }
    }

    // SPIFFE dispatch (Phase 113, Plan 113-06). Two independent SPIFFE-backed
    // auth sources exist and are mutually exclusive per route:
    //   1. `route.spiffe` — direct JWT-SVID bearer injection (D-04, live
    //      `ManagedUpstreamAuth` connected at `RouteStore::load` time).
    //   2. `route.oauth2.client_assertion` — RFC 7523 jwt-bearer exchange
    //      (Plan 113-03, `CredentialStore.spiffe_assertion_routes`).
    // Both handlers are rewrites against this fork's OWN upstream-connect
    // primitives (`parse_upstream_url`/`connect_upstream_tls`, below) — NOT
    // upstream's absent `crate::forward` module, whose spec/strategy/
    // request-forwarding types this fork does not host (D-01). Checked
    // before the static_cred/no-credential branches below so a
    // SPIFFE-declared route never falls through to keystore-based lookup.
    if route.has_spiffe_source() {
        return handle_spiffe_route(
            first_line,
            stream,
            headers,
            ctx,
            buffered_body,
            &service,
            &upstream_path,
            route,
        )
        .await;
    }
    if let Some(spiffe_assertion) = ctx.credential_store.get_spiffe_assertion(&service) {
        return handle_spiffe_assertion_credential(
            first_line,
            stream,
            headers,
            ctx,
            buffered_body,
            &service,
            &upstream_path,
            spiffe_assertion,
        )
        .await;
    }

    // Look up credential for service (optional — not all routes inject credentials).
    // Tri-state (D-12): an Expired session credential is DENIED here and never
    // falls through to the no-credential passthrough below.
    let (cred, session_deadline) = match ctx.credential_store.lookup(&service) {
        crate::credential::CredentialLookup::None => (None, None),
        crate::credential::CredentialLookup::Active {
            cred,
            deadline_unix,
        } => (Some(cred), deadline_unix),
        crate::credential::CredentialLookup::Expired => {
            deny_session_expired(stream, ctx, &service).await?;
            return Ok(());
        }
    };
    let aws_route = ctx.credential_store.get_aws(&service);

    // Authenticate the request. Every reverse proxy request must prove
    // possession of the session token, regardless of whether a credential
    // is configured — this is the localhost auth boundary.
    //
    // Phase 112 SEC-07 (adapted from upstream `2663e990`, #1261): skipped
    // entirely when `ctx.require_auth` is false (standalone
    // `nono proxy --no-auth`). The sandboxed run/shell/wrap path and the
    // default standalone invocation always pass `require_auth: true`.
    if ctx.require_auth {
        if let Some(cred) = cred {
            // Credential route: validate phantom token from the service's auth
            // header (mode-dependent: header, url_path, query_param, basic_auth).
            if let Err(e) = validate_phantom_token_for_mode(
                &cred.inject_mode,
                headers,
                &upstream_path,
                &cred.header_name,
                cred.path_pattern.as_deref(),
                cred.query_param_name.as_deref(),
                ctx.session_token,
            ) {
                audit::log_denied(
                    ctx.audit_log,
                    audit::ProxyMode::Reverse,
                    nono::undo::NetworkAuditDenialCategory::AuthenticationFailed,
                    &audit::EventContext {
                        route_id: Some(&service),
                        auth_outcome: Some(nono::undo::NetworkAuditAuthOutcome::Failed),
                        managed_credential_active: Some(true),
                        ..Default::default()
                    },
                    &service,
                    0,
                    &e.to_string(),
                );
                send_error(stream, 401, "Unauthorized").await?;
                return Ok(());
            }
        } else {
            // No-credential route (L7 filtering only): validate session token
            // via Proxy-Authorization header. This is the same auth path that
            // CONNECT tunnels use — the token arrives via HTTPS_PROXY userinfo.
            if let Err(e) = token::validate_proxy_auth(headers, ctx.session_token) {
                audit::log_denied(
                    ctx.audit_log,
                    audit::ProxyMode::Reverse,
                    nono::undo::NetworkAuditDenialCategory::AuthenticationFailed,
                    &audit::EventContext {
                        route_id: Some(&service),
                        auth_mechanism: Some(
                            nono::undo::NetworkAuditAuthMechanism::ProxyAuthorization,
                        ),
                        auth_outcome: Some(nono::undo::NetworkAuditAuthOutcome::Failed),
                        managed_credential_active: Some(false),
                        ..Default::default()
                    },
                    &service,
                    0,
                    &e.to_string(),
                );
                send_error(stream, 407, "Proxy Authentication Required").await?;
                return Ok(());
            }
        }
    }

    // AWS SigV4 signing is not yet implemented. Return 501 so the caller
    // knows the route exists but is not functional. This branch will be
    // replaced with real SigV4 signing in a follow-up. (D-15 fork adaptation:
    // upstream's 501 is in tls_intercept/handle.rs which the fork does not
    // have; this is the equivalent guard on the non-TLS proxy path.)
    if aws_route.is_some() {
        send_error(stream, 501, "Not Implemented").await?;
        return Ok(());
    }

    // Transform the path based on injection mode (url_path and query_param modes).
    // When no credential is configured, the path is forwarded unchanged.
    let transformed_path: Zeroizing<String> = if let Some(cred) = cred {
        transform_path_for_mode(
            &cred.inject_mode,
            &upstream_path,
            cred.path_pattern.as_deref(),
            cred.path_replacement.as_deref(),
            cred.query_param_name.as_deref(),
            &cred.raw_credential,
        )?
    } else {
        exact_string(&[upstream_path.as_str()])?
    };

    // Parse upstream URL with potentially transformed path.
    // Upstream URL comes from the route, not the credential. In
    // url_path/query_param modes it embeds the credential, so it is built in
    // place in a Zeroizing buffer of exact capacity (R2-A-WR-03).
    let upstream_url = exact_string(&[route.upstream.trim_end_matches('/'), &transformed_path])?;
    // Never log `upstream_url`: in url_path/query_param modes it embeds the
    // real credential.
    debug!(
        "Forwarding to upstream: {} service '{}' via {}",
        method,
        service,
        strip_userinfo(&route.upstream)
    );

    // WR-01: the path put on the wire must equal the path the upstream URL was
    // built from. Runs before the host check and any credential use. In
    // url_path mode `transformed_path` is post-splice while the policy
    // evaluated the pre-splice `upstream_path`, so this gate cannot see the
    // splice; the load-time credential rejection (no '/', no dot segment, no
    // ambiguity atom; `validate_substituted_url_path`) is what keeps the two
    // structurally equal (CR-01).
    let Some((upstream_scheme, upstream_host, upstream_port, upstream_path_full)) =
        resolve_upstream_target(&route.upstream, &transformed_path, &upstream_url)?
    else {
        deny_forward_path_mismatch(stream, ctx, &service, &method).await?;
        return Ok(());
    };

    // DNS resolve + host check via the filter
    if !enforce_route_rate_limit(stream, ctx, &service).await? {
        return Ok(());
    }

    let check = ctx.filter.check_host(&upstream_host, upstream_port).await?;
    if !check.result.is_allowed() {
        let reason = check.result.reason();
        warn!("Upstream host denied by filter: {}", reason);
        send_error(stream, 403, "Forbidden").await?;
        audit::log_denied(
            ctx.audit_log,
            audit::ProxyMode::Reverse,
            nono::undo::NetworkAuditDenialCategory::HostDenied,
            &audit::EventContext {
                route_id: Some(&service),
                ..Default::default()
            },
            &service,
            0,
            &reason,
        );
        return Ok(());
    }

    // Collect remaining request headers (excluding Host, Content-Length,
    // and Proxy-Authorization which is proxy-hop-only).
    // When a credential is present, also strip the credential's auth header
    // (it contains the phantom token, not a real credential).
    // When no credential is present, pass all other headers through —
    // the caller may have a real Authorization header for the upstream.
    let strip_header = cred.map(|c| c.header_name.as_str()).unwrap_or("");
    let filtered_headers = filter_headers(
        headers,
        strip_header,
        ctx.route_store.is_session_route(&service),
    );
    let content_length = headers.content_length();

    // Read request body if present, with size limit and a deadline
    // (A-WR-04). `buffered_body` may contain bytes the BufReader read ahead
    // beyond headers; `read_request_body` uses those first. On a session
    // route the deadline is capped at the key's remaining TTL, and a TTL
    // already at zero is refused as expired before anything is read.
    let read_deadline = match session_deadline {
        Some(deadline) => match ctx.credential_store.seconds_until(deadline) {
            0 => {
                deny_session_expired(stream, ctx, &service).await?;
                return Ok(());
            }
            remaining => REQUEST_READ_TIMEOUT.min(Duration::from_secs(remaining)),
        },
        None => REQUEST_READ_TIMEOUT,
    };
    let read = read_request_body(
        stream,
        buffered_body,
        content_length,
        MAX_REQUEST_BODY,
        read_deadline,
    )
    .await?;
    let Some(body) = body_or_refuse(stream, read).await? else {
        return Ok(());
    };

    // OAuth capture egress resolution (SEC-02, D-02r, T-114-19b): closes
    // the mint-to-resolve loop. A phantom previously minted by
    // `relay_response_with_capture` and handed to the sandboxed client may
    // be presented back in a later request body (e.g. a `code_verifier` or
    // similar nonce field) — this route's own name (`service`) is the
    // admission scope, mirroring `relay_response_with_capture`'s own
    // `admitted_consumers: HashSet::from([route_id.to_string()])`.
    // `resolve_capture_request_body` never errors and never denies the
    // request: an unresolved/unadmitted phantom is left unchanged in the
    // forwarded body and is simply rejected by the real upstream as an
    // invalid credential (fail-closed on SUBSTITUTION only, not on the
    // request as a whole — see `resolve_capture_request_body`'s doc
    // comment). Shadows `body` so every downstream use (the
    // `Content-Length` header below and `tls_stream.write_all(&body)`)
    // automatically sees the resolved bytes with zero further changes.
    let body =
        resolve_capture_request_body(&body, route.capture.as_ref(), ctx.capture_store, &service);

    // Connect to upstream over TLS using pre-resolved addresses.
    // Use the per-route TLS connector (with custom CA) if configured,
    // otherwise fall back to the shared default connector.
    let connector = route.tls_connector.as_ref().unwrap_or(ctx.tls_connector);
    let upstream_result = connect_upstream(
        upstream_scheme,
        &upstream_host,
        upstream_port,
        &check.resolved_addrs,
        connector,
        ctx.bounds.connect,
    )
    .await;
    let tls_stream = match upstream_result {
        Ok(s) => s,
        Err(e) => {
            warn!("Upstream connection failed: {}", e);
            send_error(stream, 502, "Bad Gateway").await?;
            audit::log_denied(
                ctx.audit_log,
                audit::ProxyMode::Reverse,
                nono::undo::NetworkAuditDenialCategory::UpstreamConnectFailed,
                &audit::EventContext {
                    route_id: Some(&service),
                    ..Default::default()
                },
                &service,
                0,
                &e.to_string(),
            );
            return Ok(());
        }
    };

    // A-WR-04: re-check the session deadline immediately before the key is
    // written. The lookup above ran before the body read, the DNS check and
    // the upstream connect, any of which can outlast the key; an expired key
    // must never be injected (D-12). Same 401 + audit denial as the
    // lookup-time Expired branch, and no request bytes go upstream.
    if let Some(deadline) = session_deadline {
        if ctx.credential_store.deadline_passed(deadline) {
            drop(tls_stream);
            deny_session_expired(stream, ctx, &service).await?;
            return Ok(());
        }
    }

    // R2-A-WR-03: the whole head (credential header or credential-bearing
    // target included) is assembled in ONE Zeroizing buffer allocated at its
    // exact final size before any credential byte is written, so it is zeroed
    // on drop and no growth leaves a freed copy. The credential's auth header
    // was already stripped by filter_headers().
    //
    // R3-A-WR-03: every reverse upstream request carries `Connection:
    // close`. The reverse path opens a fresh upstream connection per request
    // and never reuses one, so this changes no pooling; it makes the upstream
    // end the response at its framing instead of holding the socket open
    // (a keep-alive upstream would otherwise pin the relay, and with it the
    // agent key's state, until the read bounds fired). For a capture-declared
    // route (CR-02) it is also the backstop to `read_capped_response`'s
    // framing-based termination.
    let host_header = format_host_header(upstream_scheme, &upstream_host, upstream_port);
    let cred_parts: [&str; 1] = [cred.map(|c| c.header_value.as_str()).unwrap_or("")];
    let request = assemble_upstream_request(&UpstreamRequestSpec {
        method: &method,
        target: &upstream_path_full,
        version: &version,
        host_header: &host_header,
        injected: cred.and_then(|c| injected_header_for_mode(c, &cred_parts)),
        headers: &filtered_headers,
        body_len: body.len(),
    })?;

    // R3-A-WR-03: one deadline for the whole exchange, started before the
    // upstream write. On a session route it is capped at the agent key's
    // remaining TTL, by the same `seconds_until` the body-read deadline uses.
    let session_remaining = session_deadline
        .map(|deadline| Duration::from_secs(ctx.credential_store.seconds_until(deadline)));
    let exchange = ctx.bounds.start_exchange(session_remaining)?;

    // A-WR-07: an agent-session route records no path (the path and query
    // are agent traffic content). Other routes keep the redacted path.
    let audit_path = if ctx.route_store.is_session_route(&service) {
        None
    } else {
        Some(path_target(&upstream_path, phantom).to_string())
    };
    // R6-A-WR-01 / R7-A-WR-01: the record is held by a drop guard built
    // BEFORE the first upstream write, so a handler cancelled (proxy
    // shutdown) at any await from the credential-bearing head write onward
    // still records the exchange once, with the status seen so far
    // (`STREAMING_STATUS_UNSEEN` before the first chunk). A capture route's
    // guard records the capture relay's own record shape with no
    // `capture_context` (nothing has been rewritten yet); the capture relay
    // disarms it before it emits the full record or a denial. A failed or
    // timed-out write disarms it before its denial.
    let capture_route = route.capture.is_some();
    let mut audit_guard = AuditOnDrop::new(|status_code| {
        if capture_route {
            audit::log_allowed(
                ctx.audit_log,
                audit::ProxyMode::Reverse,
                &audit::EventContext {
                    route_id: Some(&service),
                    capture_context: None,
                    ..Default::default()
                },
                &service,
                0,
                "",
            );
        } else {
            audit::log_reverse_proxy(
                ctx.audit_log,
                &service,
                &method,
                audit_path.as_deref(),
                status_code,
            );
        }
    });
    let Some(mut tls_stream) = write_upstream_or_deny(
        tls_stream,
        request.as_bytes(),
        &body,
        &exchange,
        &mut audit_guard,
        stream,
        ctx.audit_log,
        &service,
    )
    .await?
    else {
        return Ok(());
    };

    // OAuth capture (SEC-02, D-01r): a route with `capture` configured is
    // buffered and rewritten by `relay_response_with_capture` instead of
    // being streamed by the unbuffered loop below. This `if let` is the
    // ONLY fork in control flow between the two paths and it
    // unconditionally `return`s — a capture-declared route can never fall
    // through into the unbuffered streaming loop (D-06: streaming remains
    // the default for every OTHER route, unmodified). See this plan's
    // SUMMARY.md for the control-flow re-read confirming this.
    if let Some(capture) = &route.capture {
        return relay_response_with_capture(
            &mut tls_stream,
            stream,
            capture,
            ctx.capture_store,
            &service,
            ctx.audit_log,
            exchange,
            &mut audit_guard,
        )
        .await;
    }

    // Stream the response back to the client without buffering.
    // This handles SSE (text/event-stream), chunked transfer, and regular responses.
    relay_response_streaming(&mut tls_stream, stream, exchange, &mut audit_guard.status).await;
    drop(audit_guard);
    Ok(())
}

/// Handle a request to a route with a direct SPIFFE JWT-SVID auth source
/// (`route.spiffe`, D-01/D-04). Mirrors `handle_reverse_proxy`'s static_cred
/// flow step-by-step (auth gate -> acquire credential -> build/parse/filter/
/// connect upstream -> inject -> forward -> audit), substituting credential
/// acquisition with `route.managed_auth.acquire()` (a freshly fetched
/// JWT-SVID, injected as a bearer token) and audit emission with
/// `audit::log_l7_request` (SC2/D-08 — carries `spiffe_context`, unlike the
/// ctx-less `log_reverse_proxy`).
///
/// This is a REWRITE against this fork's own `parse_upstream_url()` /
/// `connect_upstream_tls()` upstream-connect primitives, not a port of
/// upstream's diffed body — the absent `crate::forward` module's spec/
/// strategy/request-forwarding types do not exist in this fork (D-01).
///
/// Fails closed (503 + `ManagedCredentialUnavailable`) if credential
/// acquisition fails, or if the `has_spiffe_source()` invariant that gated
/// dispatch to this function is somehow violated — never forwards
/// unauthenticated (T-113-17).
#[allow(clippy::too_many_arguments)]
async fn handle_spiffe_route(
    first_line: &str,
    stream: &mut TcpStream,
    headers: &RequestHeaders,
    ctx: &ReverseProxyCtx<'_>,
    buffered_body: &[u8],
    service: &str,
    upstream_path: &str,
    route: &LoadedRoute,
) -> Result<()> {
    let (method, _path, version) = parse_request_line(first_line)?;

    // Auth gate — IDENTICAL call to the existing no-credential branch's
    // session-token check (validate_proxy_auth via Proxy-Authorization).
    // SPIFFE routes have no phantom-token-in-client-header concept: the real
    // credential is fetched fresh per request, never supplied by the client,
    // so there is nothing for the client to prove possession of except the
    // session token itself (T-113-15: no bypass path — this is the SAME
    // code the static_cred/no-credential branches call, not a duplicate).
    if ctx.require_auth {
        if let Err(e) = token::validate_proxy_auth(headers, ctx.session_token) {
            audit::log_denied(
                ctx.audit_log,
                audit::ProxyMode::Reverse,
                nono::undo::NetworkAuditDenialCategory::AuthenticationFailed,
                &audit::EventContext {
                    route_id: Some(service),
                    auth_mechanism: Some(nono::undo::NetworkAuditAuthMechanism::ProxyAuthorization),
                    auth_outcome: Some(nono::undo::NetworkAuditAuthOutcome::Failed),
                    managed_credential_active: Some(false),
                    ..Default::default()
                },
                service,
                0,
                &e.to_string(),
            );
            send_error(stream, 407, "Proxy Authentication Required").await?;
            return Ok(());
        }
    }

    // Acquire a fresh JWT-SVID / bearer token. `has_spiffe_source()` (the
    // caller's dispatch condition) guarantees `managed_auth` is `Some` for
    // any route reaching this function per `RouteStore::load`'s invariant —
    // but CLAUDE.md forbids `.unwrap()`/`.expect()`, so a violated invariant
    // fails closed exactly like a genuine acquisition failure rather than
    // panicking.
    let Some(managed_auth) = route.managed_auth.as_ref() else {
        warn!(
            "handle_spiffe_route dispatched for service '{}' but managed_auth is None \
             (has_spiffe_source() invariant violated) — failing closed",
            service
        );
        audit::log_denied(
            ctx.audit_log,
            audit::ProxyMode::Reverse,
            nono::undo::NetworkAuditDenialCategory::ManagedCredentialUnavailable,
            &audit::EventContext {
                route_id: Some(service),
                managed_credential_active: Some(false),
                ..Default::default()
            },
            service,
            0,
            "managed_auth invariant violated",
        );
        send_error(stream, 503, "Service Unavailable").await?;
        return Ok(());
    };

    // No path transformation for SPIFFE bearer-token injection (unlike the
    // url_path/query_param static-credential modes) — the token is always
    // header-injected.
    debug!(
        "Forwarding to upstream (SPIFFE): {} service '{}' via {}",
        method,
        service,
        strip_userinfo(&route.upstream)
    );

    // WR-01 gate (see handle_reverse_proxy): before check_host and any mint.
    let Some((upstream_scheme, upstream_host, upstream_port, upstream_path_full)) =
        spiffe_route_forward_gate(
            stream,
            ctx,
            service,
            &method,
            &route.upstream,
            upstream_path,
        )
        .await?
    else {
        return Ok(());
    };

    // DNS resolve + host check via the filter — identical to the static_cred
    // path, and — D-17/DRAIN-06 — deliberately ordered BEFORE the credential
    // mint below (managed_auth's own acquire call). The host-check's inputs
    // (`upstream_url` from `route.upstream` + `upstream_path`, then
    // `parse_upstream_url`) do not depend on the acquired credential
    // material, so a deny_domain-blocked upstream is now rejected before any
    // live SPIRE Workload API fetch is attempted.
    //
    // This check-first shape is shared by every `HostDenied` site in this file:
    // the static-credential path, and — since the Phase 115 gap closure that
    // followed this hoist — `handle_spiffe_assertion_credential`'s RFC 7523
    // path too. (It was NOT true of the assertion path when this comment was
    // first written: the hoist landed on this function only, leaving the
    // sibling minting before its own check. Re-grep `check_host` / `HostDenied`
    // for the current sibling locations; do not trust line numbers.) Both
    // SPIFFE dispatch paths' ordering is now pinned structurally by
    // `spiffe_integration.rs::d17_spiffe_dispatch_host_check_precedes_mint_structurally`,
    // which enumerates the SPIFFE dispatch functions from this source rather
    // than naming one.
    if !enforce_route_rate_limit(stream, ctx, service).await? {
        return Ok(());
    }

    let check = ctx.filter.check_host(&upstream_host, upstream_port).await?;
    if !check.result.is_allowed() {
        let reason = check.result.reason();
        warn!("Upstream host denied by filter: {}", reason);
        send_error(stream, 403, "Forbidden").await?;
        audit::log_denied(
            ctx.audit_log,
            audit::ProxyMode::Reverse,
            nono::undo::NetworkAuditDenialCategory::HostDenied,
            &audit::EventContext {
                route_id: Some(service),
                ..Default::default()
            },
            service,
            0,
            &reason,
        );
        return Ok(());
    }

    if let Err(e) = http_scheme_gate(
        upstream_scheme,
        &upstream_host,
        upstream_port,
        &check.resolved_addrs,
    ) {
        warn!("Upstream connection refused: {}", e);
        send_error(stream, 502, "Bad Gateway").await?;
        audit::log_denied(
            ctx.audit_log,
            audit::ProxyMode::Reverse,
            nono::undo::NetworkAuditDenialCategory::UpstreamConnectFailed,
            &audit::EventContext {
                route_id: Some(service),
                ..Default::default()
            },
            service,
            0,
            &e.to_string(),
        );
        return Ok(());
    }

    let material = match managed_auth.acquire().await {
        Ok(m) => m,
        Err(e) => {
            // Fail closed: the SPIRE agent may have gone away after startup
            // (T-113-17) — never forward the request unauthenticated.
            warn!(
                "SPIFFE credential acquisition failed for service '{}': {}",
                service, e
            );
            audit::log_denied(
                ctx.audit_log,
                audit::ProxyMode::Reverse,
                nono::undo::NetworkAuditDenialCategory::ManagedCredentialUnavailable,
                &audit::EventContext {
                    route_id: Some(service),
                    auth_mechanism: Some(managed_auth.audit_mechanism()),
                    managed_credential_active: Some(false),
                    ..Default::default()
                },
                service,
                0,
                &e.to_string(),
            );
            send_error(stream, 503, "Service Unavailable").await?;
            return Ok(());
        }
    };

    let UpstreamAuthMaterial::BearerToken {
        header,
        token: svid_token,
        credential_format,
        ..
    } = &material;

    // Strip the client's own copy of the injection header (if any) — the
    // real bearer token is injected fresh below and must never be shadowed
    // or duplicated by a client-supplied value.
    let filtered_headers =
        filter_headers(headers, header, ctx.route_store.is_session_route(service));
    let content_length = headers.content_length();

    // Read request body if present, with size limit and deadline: the same
    // `read_request_body` the static_cred path uses (A-WR-04).
    let read = read_request_body(
        stream,
        buffered_body,
        content_length,
        MAX_REQUEST_BODY,
        REQUEST_READ_TIMEOUT,
    )
    .await?;
    let Some(body) = body_or_refuse(stream, read).await? else {
        return Ok(());
    };

    // Connect to upstream over TLS — reuses the per-route TLS connector
    // (custom CA) if configured, otherwise the shared default connector.
    let connector = route.tls_connector.as_ref().unwrap_or(ctx.tls_connector);
    let upstream_result = connect_upstream(
        upstream_scheme,
        &upstream_host,
        upstream_port,
        &check.resolved_addrs,
        connector,
        ctx.bounds.connect,
    )
    .await;
    let tls_stream = match upstream_result {
        Ok(s) => s,
        Err(e) => {
            warn!("Upstream connection failed: {}", e);
            send_error(stream, 502, "Bad Gateway").await?;
            audit::log_denied(
                ctx.audit_log,
                audit::ProxyMode::Reverse,
                nono::undo::NetworkAuditDenialCategory::UpstreamConnectFailed,
                &audit::EventContext {
                    route_id: Some(service),
                    ..Default::default()
                },
                service,
                0,
                &e.to_string(),
            );
            return Ok(());
        }
    };

    // R2-A-WR-03: one Zeroizing buffer at its exact final size, assembled with
    // push-only writes; the SVID token is spliced into the resolved credential
    // format as separate segments, never joined into a temporary String.
    let mut value_parts: Vec<&str> = Vec::new();
    for (i, piece) in credential_format.split("{}").enumerate() {
        if i > 0 {
            value_parts.push(svid_token.as_str());
        }
        value_parts.push(piece);
    }
    // R3-A-WR-03: `Connection: close` on every request; see site 1.
    let host_header = format_host_header(upstream_scheme, &upstream_host, upstream_port);
    let request = assemble_upstream_request(&UpstreamRequestSpec {
        method: &method,
        target: &upstream_path_full,
        version: &version,
        host_header: &host_header,
        injected: Some(InjectedHeader {
            name: header,
            value_parts: &value_parts,
        }),
        headers: &filtered_headers,
        body_len: body.len(),
    })?;

    let exchange = ctx.bounds.start_exchange(None)?;
    // SC2/D-08: log_l7_request (NOT log_reverse_proxy — the ctx-less function
    // kept untouched per Landmine L3), carrying structured spiffe_context.
    // The raw token never appears in this record (T-113-16) — only identity
    // metadata (`spiffe_audit_context()` reads workload_spiffe_id/trust_domain,
    // never the token field).
    // A-WR-07: an agent-session route never reaches this handler (session
    // routes are synthesised with `spiffe: None`), so the path kept in this
    // record is never agent traffic.
    // R6-A-WR-01 / R7-A-WR-01: held by a drop guard built BEFORE the first
    // upstream write, so a handler cancelled at any await from the
    // credential-bearing head write onward (the write, a capture read, a
    // client write) still records the exchange once. A failed or timed-out
    // write, and the capture relay, disarm it before their own record.
    let mut audit_guard = AuditOnDrop::new(|status_code| {
        audit::log_l7_request(
            ctx.audit_log,
            audit::ProxyMode::Reverse,
            &audit::EventContext {
                route_id: Some(service),
                auth_mechanism: Some(managed_auth.audit_mechanism()),
                auth_outcome: Some(nono::undo::NetworkAuditAuthOutcome::Succeeded),
                managed_credential_active: Some(true),
                injection_mode: managed_auth.audit_injection_mode(),
                spiffe_context: Some(material.spiffe_audit_context()),
                ..Default::default()
            },
            &audit::L7RequestInfo {
                host: &upstream_host,
                port: upstream_port,
                method: &method,
                path: &spiffe_audit_path(upstream_path, ctx.session_token.as_str()),
                status: status_code,
            },
        );
    });

    let Some(mut tls_stream) = write_upstream_or_deny(
        tls_stream,
        request.as_bytes(),
        &body,
        &exchange,
        &mut audit_guard,
        stream,
        ctx.audit_log,
        service,
    )
    .await?
    else {
        return Ok(());
    };

    // OAuth capture (SEC-02, D-01r, T-114-18): this route's SPIFFE-bearer
    // auth source must not determine whether its RESPONSE is buffered and
    // rewritten — the same enforcement point site 1 applies. Unconditional
    // `return` on `Some` so a capture-declared route can never fall through
    // into the unbuffered streaming loop below (D-06 for every other
    // route). See `relay_capture_if_declared`'s doc comment for why this is
    // a call to a shared function rather than inline duplication of site
    // 1's `if let`.
    if let Some(result) = relay_capture_if_declared(
        &mut tls_stream,
        stream,
        route.capture.as_ref(),
        ctx.capture_store,
        service,
        ctx.audit_log,
        exchange,
        &mut audit_guard,
    )
    .await
    {
        return result;
    }

    // Stream the response back to the client without buffering, under the
    // same idle and overall bounds as every other reverse route.
    relay_response_streaming(&mut tls_stream, stream, exchange, &mut audit_guard.status).await;
    drop(audit_guard);

    Ok(())
}

/// Handle a request to a route authenticated via the RFC 7523 jwt-bearer
/// OAuth2 `client_assertion` flow (D-01/OD-1,
/// `credential_store.spiffe_assertion_routes`, Plan 113-03).
///
/// Shares `handle_spiffe_route`'s security-relevant control-flow ORDER —
/// session-token auth gate, then the filter host-check and its `HostDenied`
/// deny branch, and only then any credential acquisition (D-17/DRAIN-06; the
/// two paths were brought back into agreement on this after the Phase 115
/// hoist was initially applied to `handle_spiffe_route` alone, and the
/// ordering is now pinned for BOTH by
/// `spiffe_integration.rs::d17_spiffe_dispatch_host_check_precedes_mint_structurally`).
///
/// It deliberately DIFFERS from `handle_spiffe_route` elsewhere: credential
/// acquisition is `spiffe_assertion.cache.get_or_refresh()` (an exchanged
/// OAuth2 access token, not a raw JWT-SVID); the SPIFFE audit context is built
/// inline rather than via `UpstreamAuthMaterial::spiffe_audit_context()`
/// because the assertion-cache path has no
/// `ManagedUpstreamAuth`/`UpstreamAuthMaterial` in its chain at all (Plan
/// 113-03's design: it goes straight from `SpiffeAssertionTokenCache` to an
/// injected header); it takes no `route: &LoadedRoute` (dispatching off
/// `SpiffeAssertionRoute`, so `capture` is looked up via `ctx.route_store`);
/// and it supports no per-route TLS connector.
///
/// Fails closed (503 + `ManagedCredentialUnavailable`) on exchange failure —
/// never forwards unauthenticated (T-113-17).
#[allow(clippy::too_many_arguments)]
async fn handle_spiffe_assertion_credential(
    first_line: &str,
    stream: &mut TcpStream,
    headers: &RequestHeaders,
    ctx: &ReverseProxyCtx<'_>,
    buffered_body: &[u8],
    service: &str,
    upstream_path: &str,
    spiffe_assertion: &SpiffeAssertionRoute,
) -> Result<()> {
    let (method, _path, version) = parse_request_line(first_line)?;

    // Auth gate — IDENTICAL call to handle_spiffe_route's / the
    // no-credential branch's session-token check.
    if ctx.require_auth {
        if let Err(e) = token::validate_proxy_auth(headers, ctx.session_token) {
            audit::log_denied(
                ctx.audit_log,
                audit::ProxyMode::Reverse,
                nono::undo::NetworkAuditDenialCategory::AuthenticationFailed,
                &audit::EventContext {
                    route_id: Some(service),
                    auth_mechanism: Some(nono::undo::NetworkAuditAuthMechanism::ProxyAuthorization),
                    auth_outcome: Some(nono::undo::NetworkAuditAuthOutcome::Failed),
                    managed_credential_active: Some(false),
                    ..Default::default()
                },
                service,
                0,
                &e.to_string(),
            );
            send_error(stream, 407, "Proxy Authentication Required").await?;
            return Ok(());
        }
    }

    // No path transformation — the exchanged access token is always
    // header-injected (Bearer), mirroring the OAuth2 injection mode.
    debug!(
        "Forwarding to upstream (SPIFFE OAuth2 assertion): {} service '{}' via {}",
        method,
        service,
        strip_userinfo(&spiffe_assertion.upstream)
    );

    // WR-01 gate (see handle_reverse_proxy): before check_host and any token
    // exchange.
    let Some((upstream_scheme, upstream_host, upstream_port, upstream_path_full)) =
        spiffe_assertion_forward_gate(
            stream,
            ctx,
            service,
            &method,
            &spiffe_assertion.upstream,
            upstream_path,
        )
        .await?
    else {
        return Ok(());
    };

    // DNS resolve + host check via the filter — D-17/DRAIN-06, second SPIFFE
    // dispatch path. Deliberately ordered BEFORE the token exchange below, for
    // the same reason and by the same mechanism as `handle_spiffe_route`: this
    // path's exchange (SpiffeAssertionTokenCache::get_or_refresh ->
    // exchange_jwt_assertion -> SpiffeJwtSource::fetch_token) mints a JWT-SVID
    // from the SPIRE Workload API and presents it to the IdP token endpoint, so
    // a deny_domain-blocked upstream must be rejected before it, not after.
    // The check's inputs (`spiffe_assertion.upstream` + `upstream_path`, then
    // parse_upstream_url) do not depend on the exchanged access token, so the
    // ordering is free — no deny that fired before still fires, only earlier.
    if !enforce_route_rate_limit(stream, ctx, service).await? {
        return Ok(());
    }

    let check = ctx.filter.check_host(&upstream_host, upstream_port).await?;
    if !check.result.is_allowed() {
        let reason = check.result.reason();
        warn!("Upstream host denied by filter: {}", reason);
        send_error(stream, 403, "Forbidden").await?;
        audit::log_denied(
            ctx.audit_log,
            audit::ProxyMode::Reverse,
            nono::undo::NetworkAuditDenialCategory::HostDenied,
            &audit::EventContext {
                route_id: Some(service),
                ..Default::default()
            },
            service,
            0,
            &reason,
        );
        return Ok(());
    }

    if let Err(e) = http_scheme_gate(
        upstream_scheme,
        &upstream_host,
        upstream_port,
        &check.resolved_addrs,
    ) {
        warn!("Upstream connection refused: {}", e);
        send_error(stream, 502, "Bad Gateway").await?;
        audit::log_denied(
            ctx.audit_log,
            audit::ProxyMode::Reverse,
            nono::undo::NetworkAuditDenialCategory::UpstreamConnectFailed,
            &audit::EventContext {
                route_id: Some(service),
                ..Default::default()
            },
            service,
            0,
            &e.to_string(),
        );
        return Ok(());
    }

    // Acquire (or refresh) the exchanged OAuth2 access token. Fails closed
    // on an SVID-fetch failure (workload identity gone, T-113-10/T-113-17) —
    // `get_or_refresh()` only falls back to a stale token for a
    // network/IdP-side exchange failure, never for a lost workload identity.
    let access_token = match spiffe_assertion.cache.get_or_refresh().await {
        Ok(t) => t,
        Err(e) => {
            warn!(
                "SPIFFE OAuth2 assertion exchange failed for service '{}': {}",
                service, e
            );
            audit::log_denied(
                ctx.audit_log,
                audit::ProxyMode::Reverse,
                nono::undo::NetworkAuditDenialCategory::ManagedCredentialUnavailable,
                &audit::EventContext {
                    route_id: Some(service),
                    auth_mechanism: Some(
                        nono::undo::NetworkAuditAuthMechanism::SpiffeOAuthAssertion,
                    ),
                    managed_credential_active: Some(false),
                    ..Default::default()
                },
                service,
                0,
                &e.to_string(),
            );
            send_error(stream, 503, "Service Unavailable").await?;
            return Ok(());
        }
    };

    // Strip the client's own copy of the injection header — the exchanged
    // access token is injected fresh below.
    let filtered_headers = filter_headers(
        headers,
        &spiffe_assertion.inject_header,
        ctx.route_store.is_session_route(service),
    );
    let content_length = headers.content_length();

    let read = read_request_body(
        stream,
        buffered_body,
        content_length,
        MAX_REQUEST_BODY,
        REQUEST_READ_TIMEOUT,
    )
    .await?;
    let Some(body) = body_or_refuse(stream, read).await? else {
        return Ok(());
    };

    // SpiffeAssertionRoute carries no per-route TLS connector (no `tls_ca`
    // support for this flow yet) — always the shared default connector.
    let upstream_result = connect_upstream(
        upstream_scheme,
        &upstream_host,
        upstream_port,
        &check.resolved_addrs,
        ctx.tls_connector,
        ctx.bounds.connect,
    )
    .await;
    let tls_stream = match upstream_result {
        Ok(s) => s,
        Err(e) => {
            warn!("Upstream connection failed: {}", e);
            send_error(stream, 502, "Bad Gateway").await?;
            audit::log_denied(
                ctx.audit_log,
                audit::ProxyMode::Reverse,
                nono::undo::NetworkAuditDenialCategory::UpstreamConnectFailed,
                &audit::EventContext {
                    route_id: Some(service),
                    ..Default::default()
                },
                service,
                0,
                &e.to_string(),
            );
            return Ok(());
        }
    };

    // OAuth capture (SEC-02, D-01r, T-114-18): this route's RFC 7523
    // jwt-bearer assertion auth source must not determine whether its
    // RESPONSE is buffered and rewritten — the same enforcement point sites
    // 1 and 2 apply. `handle_spiffe_assertion_credential` does not take a
    // `route: &LoadedRoute` parameter (it dispatches off
    // `SpiffeAssertionRoute`, a `credential.rs` type, not a route), so the
    // route's `capture` config is looked up here via `ctx.route_store`,
    // which is already cheaply in scope and already holds an entry for
    // this service (`RouteStore::load` inserts a `LoadedRoute` — carrying
    // `capture`, independent of `oauth2.client_assertion` — for every
    // configured route, not only `spiffe`-declared ones). Resolved BEFORE
    // the request is built (CR-02) so the request can carry `Connection:
    // close` when the response is going to be buffered.
    let route_capture = ctx
        .route_store
        .get(service)
        .and_then(|r| r.capture.as_ref());

    // R2-A-WR-03: see site 1 - exact-capacity push-only assembly.
    // CR-02: see site 1's identical comment.
    let host_header = format_host_header(upstream_scheme, &upstream_host, upstream_port);
    let bearer_parts: [&str; 2] = ["Bearer ", access_token.as_str()];
    let request = assemble_upstream_request(&UpstreamRequestSpec {
        method: &method,
        target: &upstream_path_full,
        version: &version,
        host_header: &host_header,
        injected: Some(InjectedHeader {
            name: &spiffe_assertion.inject_header,
            value_parts: &bearer_parts,
        }),
        headers: &filtered_headers,
        body_len: body.len(),
    })?;

    let exchange = ctx.bounds.start_exchange(None)?;
    // The assertion-cache path has no ManagedUpstreamAuth/UpstreamAuthMaterial
    // chain (Plan 113-03) — build the SpiffeAuditContext inline rather than
    // via UpstreamAuthMaterial::spiffe_audit_context(), which is specific to
    // the BearerToken variant handle_spiffe_route's chain produces. The
    // exchanged access token never appears in this record (T-113-16); nor
    // does the raw JWT-SVID the exchange consumed. A-WR-07: an agent-session
    // route never reaches this handler (no `oauth2`/SPIFFE source).
    let workload_spiffe_id = spiffe_assertion.cache.workload_spiffe_id.clone();
    let trust_domain = crate::auth::extract_trust_domain(&workload_spiffe_id);

    // R6-A-WR-01 / R7-A-WR-01: held by a drop guard built BEFORE the first
    // upstream write (see `handle_spiffe_route`); a failed or timed-out
    // write, and the capture relay, disarm it before their own record.
    let mut audit_guard = AuditOnDrop::new(|status_code| {
        audit::log_l7_request(
            ctx.audit_log,
            audit::ProxyMode::Reverse,
            &audit::EventContext {
                route_id: Some(service),
                auth_mechanism: Some(nono::undo::NetworkAuditAuthMechanism::SpiffeOAuthAssertion),
                auth_outcome: Some(nono::undo::NetworkAuditAuthOutcome::Succeeded),
                managed_credential_active: Some(true),
                injection_mode: Some(nono::undo::NetworkAuditInjectionMode::OAuth2),
                spiffe_context: Some(nono::undo::SpiffeAuditContext {
                    workload_spiffe_id,
                    trust_domain,
                    svid_type: "jwt".to_string(),
                    source: "spire-workload-api".to_string(),
                    upstream_spiffe_id: None,
                    delegation: None,
                }),
                ..Default::default()
            },
            &audit::L7RequestInfo {
                host: &upstream_host,
                port: upstream_port,
                method: &method,
                path: &spiffe_audit_path(upstream_path, ctx.session_token.as_str()),
                status: status_code,
            },
        );
    });

    let Some(mut tls_stream) = write_upstream_or_deny(
        tls_stream,
        request.as_bytes(),
        &body,
        &exchange,
        &mut audit_guard,
        stream,
        ctx.audit_log,
        service,
    )
    .await?
    else {
        return Ok(());
    };

    // Unconditional `return` on `Some` so a capture-declared route can
    // never fall through into the unbuffered streaming loop below (D-06 for
    // every other route). `route_capture` is resolved above, before the
    // request build — see its comment.
    if let Some(result) = relay_capture_if_declared(
        &mut tls_stream,
        stream,
        route_capture,
        ctx.capture_store,
        service,
        ctx.audit_log,
        exchange,
        &mut audit_guard,
    )
    .await
    {
        return result;
    }

    relay_response_streaming(&mut tls_stream, stream, exchange, &mut audit_guard.status).await;
    drop(audit_guard);

    Ok(())
}

/// Parse an HTTP request line into (method, path, version).
///
/// R2-A-IN-02: delegates to the single strict request-line parser; there is
/// no second, laxer request-line parser on a request path. The line normally
/// arrives already validated by `server::handle_connection`.
fn parse_request_line(line: &str) -> Result<(String, String, String)> {
    let terminated = format!(
        "{line}
"
    );
    // The error carries no token text: the line holds the request target,
    // which can embed secrets.
    let rl = crate::http_headers::parse_request_line_strict(terminated.as_bytes())
        .map_err(|_| ProxyError::HttpParse("malformed request line".to_string()))?;
    Ok((rl.method, rl.target, rl.version))
}

/// Phase 126.1 session routes: exactly `svc/<segment>` (literal, lowercase,
/// case-sensitive; the segment ends at the first `/` or `?`) selects the
/// two-segment service key `svc/<segment>`.
///
/// Returns `None` for anything else (`/SVC/x`, `/svc//x`, `/svc/x%2f..`, a
/// bare `/svc`), so hostile spellings fall back to first-segment parsing,
/// which resolves to a different (non-session) key. The caller additionally
/// requires the key to be a REGISTERED route before using it, so ordinary
/// routes whose own prefix happens to be `svc` are untouched.
fn parse_session_service(path: &str) -> Option<(String, String)> {
    let after = path.strip_prefix("/svc/")?;
    let end = after.find(['/', '?']).unwrap_or(after.len());
    let (segment, rest) = after.split_at(end);
    if segment.is_empty() {
        return None;
    }
    let upstream_path = if rest.is_empty() {
        "/".to_string()
    } else if rest.starts_with('?') {
        format!("/{rest}")
    } else {
        rest.to_string()
    };
    Some((format!("svc/{segment}"), upstream_path))
}

/// Extract service prefix from path.
///
/// "/openai/v1/chat/completions" -> ("openai", "/v1/chat/completions")
/// "/anthropic/v1/messages" -> ("anthropic", "/v1/messages")
fn parse_service_prefix(path: &str) -> Result<(String, String)> {
    let trimmed = path.strip_prefix('/').unwrap_or(path);
    if let Some((prefix, rest)) = trimmed.split_once('/') {
        Ok((prefix.to_string(), format!("/{}", rest)))
    } else {
        // No sub-path, just the prefix
        Ok((trimmed.to_string(), "/".to_string()))
    }
}

/// Validate the phantom token from the service's auth header.
///
/// The SDK sends the session token as its "API key" in the standard auth header
/// for that service (e.g., `Authorization: Bearer <token>` for OpenAI,
/// `x-api-key: <token>` for Anthropic). We validate the token matches the
/// session token before swapping in the real credential.
///
/// A-CR-01: reads the strictly parsed [`RequestHeaders`] by exact lowercase
/// name. A folded or `Name : value` spelling never reaches this function
/// (refused at the entry gate), and the credential header must appear
/// EXACTLY once: `Authorization` duplicates are refused by the parser, and a
/// repeated custom header (`x-api-key`) is refused here, so the field
/// authenticated is the only one that exists.
fn validate_phantom_token(
    headers: &RequestHeaders,
    header_name: &str,
    session_token: &Zeroizing<String>,
) -> Result<()> {
    let header_name_lower = header_name.to_ascii_lowercase();
    match headers.count(&header_name_lower) {
        0 => {
            warn!(
                "Missing {} header for phantom token validation",
                header_name
            );
            return Err(ProxyError::InvalidToken);
        }
        1 => {}
        _ => {
            warn!("Duplicate {} header refused", header_name);
            return Err(ProxyError::InvalidToken);
        }
    }
    let value = headers.get(&header_name_lower).unwrap_or("");

    // Handle "Bearer <token>" format (strip the scheme if present,
    // case-insensitively, with one or more SP/HTAB before the token).
    let token_value = match value.split_once([' ', '\t']) {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("bearer") => {
            rest.trim_matches([' ', '\t'])
        }
        _ => value,
    };

    if token::constant_time_eq(token_value.as_bytes(), session_token.as_bytes()) {
        return Ok(());
    }
    warn!("Invalid phantom token in {} header", header_name);
    Err(ProxyError::InvalidToken)
}

/// Hop-by-hop header names (RFC 9110 §7.6.1) that apply to a single
/// transport hop and MUST NOT be forwarded across a proxy.
///
/// CR-02 (114-REVIEW.md): `Connection` in particular was being forwarded
/// verbatim, so a normal client's `Connection: keep-alive` actively asked
/// the UPSTREAM to hold the connection open — on the capture path, whose
/// buffered read then had nothing to terminate on. Each of these describes
/// the client<->proxy hop, never the proxy<->upstream hop.
pub(crate) const HOP_BY_HOP_HEADER_NAMES: &[&str] = &[
    "connection",
    "keep-alive",
    "proxy-connection",
    "te",
    "trailer",
    "upgrade",
];

/// Request header names the reverse path always drops: the proxy writes its
/// own `Host` and `Content-Length`, `Transfer-Encoding` is refused at parse
/// time anyway (listed for defence in depth), and `Proxy-Authorization`
/// carries the session token.
const REQUEST_STRIP_NAMES: &[&str] = &[
    "host",
    "content-length",
    "transfer-encoding",
    "proxy-authorization",
];

/// Filter request headers, removing hop-by-hop and proxy-internal headers.
///
/// Always strips (exact lowercase name match, never a raw-line prefix,
/// A-CR-01):
/// - every [`REQUEST_STRIP_NAMES`] header
/// - every [`HOP_BY_HOP_HEADER_NAMES`] header (CR-02)
///
/// When `cred_header` is non-empty, also strips that header (it contains
/// the phantom token that must not be forwarded alongside the real credential).
/// When `cred_header` is empty (no-credential route), all other headers
/// including `Authorization` are passed through to the upstream, with their
/// original name casing and parsed (OWS-trimmed) value.
///
/// When `session_route` is true (a [`RouteStore::is_session_route`] route:
/// the proxy injects the agent key) the strip-list behaviour is replaced by
/// an ALLOWLIST: only [`SESSION_ROUTE_FORWARD_ALLOWLIST`] names survive
/// (R2-A-WR-04). The strip and hop-by-hop lists still apply on top of it as
/// defence in depth. Dropped header NAMES are logged at debug; values never.
///
/// On every route the headers the client's `Connection` header nominates are
/// dropped too, through the same shared filter the forward path uses
/// ([`crate::http_headers::connection_nominated_names`], R3-A-IN-03). This
/// only ever removes client headers: the proxy-written `Host`,
/// `Content-Length`, injected credential header and `Connection` are added by
/// the callers after this function, so a nomination cannot reach them.
fn filter_headers(
    headers: &RequestHeaders,
    cred_header: &str,
    session_route: bool,
) -> Vec<(String, String)> {
    let cred_header_lower = cred_header.to_ascii_lowercase();
    let nominated = crate::http_headers::connection_nominated_names(headers);
    let mut dropped: Vec<&str> = Vec::new();
    let kept: Vec<(String, String)> = headers
        .iter()
        .filter(|f| {
            let name = f.name_lower();
            let base = !REQUEST_STRIP_NAMES.contains(&name)
                && !HOP_BY_HOP_HEADER_NAMES.contains(&name)
                && !nominated.iter().any(|n| n == name)
                && (cred_header_lower.is_empty() || name != cred_header_lower);
            let keep = base && (!session_route || SESSION_ROUTE_FORWARD_ALLOWLIST.contains(&name));
            if session_route && !keep && !REQUEST_STRIP_NAMES.contains(&name) {
                dropped.push(f.name());
            }
            keep
        })
        .map(|f| (f.name().to_string(), f.value().to_string()))
        .collect();
    if session_route && !dropped.is_empty() {
        // Names only: header values may carry credentials.
        debug!(
            "session route: dropped non-allowlisted request headers: {}",
            dropped.join(", ")
        );
    }
    kept
}

/// Client request headers forwarded on a session route (a route where the
/// proxy injects the agent key), lowercase. Everything else is dropped,
/// including `Cookie`, `X-Api-Key`, `Forwarded`, `X-Forwarded-*`,
/// `X-Original-URL`, `X-Rewrite-URL` and `X-HTTP-Method-Override`, because
/// those carry alternative credentials or steer routing next to the agent key
/// (R2-A-WR-04). The proxy writes `Host`, `Content-Length` and the injected
/// `Authorization` itself.
///
/// This list is part of the contract: adding a header is a code change that
/// needs review (plan 126.1-34 copies the list into the contract document).
pub(crate) const SESSION_ROUTE_FORWARD_ALLOWLIST: &[&str] = &[
    "accept",
    "accept-encoding",
    "accept-language",
    "content-type",
    "content-encoding",
    "user-agent",
    "x-request-id",
    "idempotency-key",
];

/// Exact byte length of a sum of parts; an overflow is a refusal, not a panic.
pub(crate) fn checked_total(parts: &[usize]) -> Result<usize> {
    parts.iter().try_fold(0usize, |acc, n| {
        acc.checked_add(*n)
            .ok_or_else(|| ProxyError::HttpParse("request too large to assemble".to_string()))
    })
}

/// Number of decimal digits of `n`.
pub(crate) fn decimal_len(n: usize) -> usize {
    let mut digits = 1;
    let mut rest = n / 10;
    while rest > 0 {
        digits += 1;
        rest /= 10;
    }
    digits
}

/// Append `n` in decimal without a formatting temporary.
pub(crate) fn push_decimal(buf: &mut String, n: usize) {
    let mut tmp = [0u8; 20];
    let mut i = tmp.len();
    let mut rest = n;
    loop {
        i -= 1;
        tmp[i] = b'0' + (rest % 10) as u8;
        rest /= 10;
        if rest == 0 {
            break;
        }
    }
    for b in &tmp[i..] {
        buf.push(char::from(*b));
    }
}

/// The header the proxy injects: a name and a value given as segments so a
/// credential never has to be joined into a temporary `String`.
struct InjectedHeader<'a> {
    name: &'a str,
    value_parts: &'a [&'a str],
}

/// Everything that goes on the wire in the upstream request head.
struct UpstreamRequestSpec<'a> {
    method: &'a str,
    target: &'a str,
    version: &'a str,
    host_header: &'a str,
    injected: Option<InjectedHeader<'a>>,
    headers: &'a [(String, String)],
    body_len: usize,
}

/// Always-present `Connection: close` line of every reverse upstream request
/// (R3-A-WR-03).
const CONNECTION_CLOSE_LINE: &str = "Connection: close\r\n";

/// Exact final length of the request head (R2-A-WR-03). Checked arithmetic:
/// an overflow refuses the request.
fn upstream_request_len(spec: &UpstreamRequestSpec<'_>) -> Result<usize> {
    let mut total = checked_total(&[
        spec.method.len(),
        1,
        spec.target.len(),
        1,
        spec.version.len(),
        2,
        "Host: ".len(),
        spec.host_header.len(),
        2,
    ])?;
    if let Some(inj) = &spec.injected {
        let mut value = 0usize;
        for part in inj.value_parts {
            value = checked_total(&[value, part.len()])?;
        }
        total = checked_total(&[total, inj.name.len(), 2, value, 2])?;
    }
    for (name, value) in spec.headers {
        total = checked_total(&[total, name.len(), 2, value.len(), 2])?;
    }
    total = checked_total(&[total, CONNECTION_CLOSE_LINE.len()])?;
    if spec.body_len > 0 {
        total = checked_total(&[
            total,
            "Content-Length: ".len(),
            decimal_len(spec.body_len),
            2,
        ])?;
    }
    checked_total(&[total, 2])
}

/// Write the request head into `buf` with `push_str`/`push` only. `buf` must
/// have been allocated with [`upstream_request_len`] bytes so nothing grows.
fn write_upstream_request(spec: &UpstreamRequestSpec<'_>, buf: &mut Zeroizing<String>) {
    buf.push_str(spec.method);
    buf.push(' ');
    buf.push_str(spec.target);
    buf.push(' ');
    buf.push_str(spec.version);
    buf.push_str("\r\nHost: ");
    buf.push_str(spec.host_header);
    buf.push_str("\r\n");
    if let Some(inj) = &spec.injected {
        buf.push_str(inj.name);
        buf.push_str(": ");
        for part in inj.value_parts {
            buf.push_str(part);
        }
        buf.push_str("\r\n");
    }
    for (name, value) in spec.headers {
        buf.push_str(name);
        buf.push_str(": ");
        buf.push_str(value);
        buf.push_str("\r\n");
    }
    buf.push_str(CONNECTION_CLOSE_LINE);
    if spec.body_len > 0 {
        buf.push_str("Content-Length: ");
        push_decimal(buf, spec.body_len);
        buf.push_str("\r\n");
    }
    buf.push_str("\r\n");
}

/// Assemble the upstream request head in ONE `Zeroizing` buffer allocated at
/// its exact final size before any credential byte is written, so no growth
/// can leave a freed, unzeroed copy of the credential in heap (R2-A-WR-03).
fn assemble_upstream_request(spec: &UpstreamRequestSpec<'_>) -> Result<Zeroizing<String>> {
    let total = upstream_request_len(spec)?;
    let mut buf = Zeroizing::new(String::with_capacity(total));
    write_upstream_request(spec, &mut buf);
    Ok(buf)
}

/// The header to inject for `cred`'s mode: header/basic-auth modes inject the
/// formatted value; url_path/query_param already placed the credential in the
/// target.
fn injected_header_for_mode<'a>(
    cred: &'a LoadedCredential,
    value_parts: &'a [&'a str],
) -> Option<InjectedHeader<'a>> {
    match cred.inject_mode {
        InjectMode::Header | InjectMode::BasicAuth => Some(InjectedHeader {
            name: cred.header_name.as_str(),
            value_parts,
        }),
        InjectMode::UrlPath | InjectMode::QueryParam => None,
    }
}

/// Line-prefix forms of the names [`filter_response_headers`] drops.
const RESPONSE_STRIP_PREFIXES: &[&str] = &[
    "host:",
    "content-length:",
    "proxy-authorization:",
    "connection:",
    "keep-alive:",
    "proxy-connection:",
    "te:",
    "trailer:",
    "upgrade:",
];

/// Lenient header filter for an UPSTREAM RESPONSE header block (the capture
/// relay rebuilds the response it forwards to the child).
///
/// Never use this on request headers: requests go through the strict
/// `http_headers::parse_request_headers` gate and [`filter_headers`]. This
/// keeps the pre-A-CR-01 line-prefix behaviour for responses only, so the
/// strict request parser is never weakened to serve response parsing.
fn filter_response_headers(header_bytes: &[u8]) -> Vec<(String, String)> {
    let header_str = std::str::from_utf8(header_bytes).unwrap_or("");
    let mut headers = Vec::new();
    for line in header_str.lines() {
        let lower = line.to_lowercase();
        if RESPONSE_STRIP_PREFIXES
            .iter()
            .any(|prefix| lower.starts_with(prefix))
            || line.trim().is_empty()
        {
            continue;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_string(), value.trim().to_string()));
        }
    }
    headers
}

/// Lenient Content-Length lookup over an UPSTREAM RESPONSE header block
/// (first match wins), used only for response framing. Request bodies are
/// sized from [`RequestHeaders::content_length`], which the strict parser
/// validated; never use this on request headers.
fn response_content_length(header_bytes: &[u8]) -> Option<usize> {
    let header_str = std::str::from_utf8(header_bytes).ok()?;
    for line in header_str.lines() {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                return value.trim().parse().ok();
            }
        }
    }
    None
}

/// Scheme of a route upstream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UpstreamScheme {
    /// TLS-wrapped upstream (verified against the connector's roots).
    Https,
    /// Plaintext upstream; only ever dialled for loopback addresses.
    Http,
}

impl UpstreamScheme {
    fn default_port(self) -> u16 {
        match self {
            UpstreamScheme::Https => 443,
            UpstreamScheme::Http => 80,
        }
    }
}

/// Whether every address in a non-empty dial set is loopback.
///
/// Strict `IpAddr::is_loopback` on every entry: unspecified (`0.0.0.0`,
/// `::`), link-local, private, and mixed sets all fail. IPv4-mapped IPv6
/// (`::ffff:127.0.0.1`) is deliberately NOT canonicalised and therefore
/// fails: `Ipv6Addr::is_loopback` is false for it (fail closed).
fn is_local_only_target(addrs: &[SocketAddr]) -> bool {
    !addrs.is_empty() && addrs.iter().all(|a| a.ip().is_loopback())
}

/// Gate for plaintext upstreams. `https` is never gated here.
///
/// `addrs` MUST be the exact set that will be dialled, so validation and
/// connection cannot diverge (no re-resolution, no DNS-rebind window). The
/// refusal reason names the host only: no path, query, or credential.
fn validate_http_upstream_target(
    scheme: UpstreamScheme,
    host: &str,
    addrs: &[SocketAddr],
) -> Result<()> {
    if scheme == UpstreamScheme::Https || is_local_only_target(addrs) {
        return Ok(());
    }
    Err(ProxyError::UpstreamConnect {
        host: host.to_string(),
        reason: format!(
            "refusing insecure http upstream for non-local host '{}'; \
             http is only allowed for loopback addresses",
            host
        ),
    })
}

/// The address set a plaintext connect will dial.
///
/// The filter's single resolution when present; otherwise a literal-IP host
/// (brackets stripped, since `Url::host_str` yields `[::1]`) with the route
/// port. A hostname with no resolution yields `None` and is never
/// re-resolved.
fn http_dial_set(host: &str, port: u16, resolved: &[SocketAddr]) -> Option<Vec<SocketAddr>> {
    if !resolved.is_empty() {
        return Some(resolved.to_vec());
    }
    let bare = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    bare.parse::<std::net::IpAddr>()
        .ok()
        .map(|ip| vec![SocketAddr::new(ip, port)])
}

/// Refuse a non-loopback `http://` upstream from the filter's resolution,
/// without dialling.
///
/// Runs before any credential is minted on paths that mint per request, so a
/// route that connect would refuse never triggers a SPIRE fetch or token
/// exchange. `connect_upstream` repeats the same check on the same slice.
fn http_scheme_gate(
    scheme: UpstreamScheme,
    host: &str,
    port: u16,
    resolved_addrs: &[SocketAddr],
) -> Result<()> {
    let dial_set = http_dial_set(host, port, resolved_addrs).unwrap_or_default();
    validate_http_upstream_target(scheme, host, &dial_set)
}

/// `Host` header value for an upstream request (RFC 9110 section 7.2).
///
/// Omits the scheme-default port, keeps any other port, and brackets IPv6
/// literals exactly once.
fn format_host_header(scheme: UpstreamScheme, host: &str, port: u16) -> String {
    let host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    if port == scheme.default_port() {
        host
    } else {
        format!("{host}:{port}")
    }
}

/// An established upstream connection: TLS for `https`, raw TCP for
/// loopback-only `http`.
enum UpstreamStream {
    Tls(Box<tokio_rustls::client::TlsStream<TcpStream>>),
    Plain(TcpStream),
}

impl tokio::io::AsyncRead for UpstreamStream {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        match self.get_mut() {
            UpstreamStream::Tls(s) => std::pin::Pin::new(s.as_mut()).poll_read(cx, buf),
            UpstreamStream::Plain(s) => std::pin::Pin::new(s).poll_read(cx, buf),
        }
    }
}

impl tokio::io::AsyncWrite for UpstreamStream {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        match self.get_mut() {
            UpstreamStream::Tls(s) => std::pin::Pin::new(s.as_mut()).poll_write(cx, buf),
            UpstreamStream::Plain(s) => std::pin::Pin::new(s).poll_write(cx, buf),
        }
    }

    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        match self.get_mut() {
            UpstreamStream::Tls(s) => std::pin::Pin::new(s.as_mut()).poll_flush(cx),
            UpstreamStream::Plain(s) => std::pin::Pin::new(s).poll_flush(cx),
        }
    }

    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        match self.get_mut() {
            UpstreamStream::Tls(s) => std::pin::Pin::new(s.as_mut()).poll_shutdown(cx),
            UpstreamStream::Plain(s) => std::pin::Pin::new(s).poll_shutdown(cx),
        }
    }
}

/// Connect to a route upstream according to its scheme.
///
/// `https`: TLS via [`connect_upstream_tls`] (unchanged). `http`: plaintext
/// TCP, and ONLY when every address in the dialled set is loopback. The set
/// that is validated is the same slice that is dialled, and validation runs
/// before any socket is opened, so a refusal precedes every byte and every
/// credential write. The TLS connector is never touched on the plaintext
/// branch.
async fn connect_upstream(
    scheme: UpstreamScheme,
    host: &str,
    port: u16,
    resolved_addrs: &[SocketAddr],
    connector: &TlsConnector,
    handshake_timeout: Duration,
) -> Result<UpstreamStream> {
    match scheme {
        UpstreamScheme::Https => {
            let tls =
                connect_upstream_tls(host, port, resolved_addrs, connector, handshake_timeout)
                    .await?;
            Ok(UpstreamStream::Tls(Box::new(tls)))
        }
        UpstreamScheme::Http => {
            // An unresolved hostname yields an empty set, which validation
            // refuses; it is never re-resolved.
            let dial_set = http_dial_set(host, port, resolved_addrs).unwrap_or_default();
            validate_http_upstream_target(scheme, host, &dial_set)?;
            let tcp = connect_to_resolved(&dial_set, host).await?;
            Ok(UpstreamStream::Plain(tcp))
        }
    }
}

/// Parse the upstream URL and verify the forwarded path (WR-01).
///
/// The ONLY production caller of [`parse_upstream_url`]. Returns `Ok(None)`
/// when the path that would go on the wire does not normalize (via the
/// matcher's normalizer) to `request_path`; the caller must then fail closed
/// with a 403 and never contact the origin. `request_path` is what the policy
/// evaluated except in url_path/query_param inject mode, where it is the
/// post-transform path (see [`crate::config::forward_path_matches_policy`]).
fn resolve_upstream_target(
    route_upstream: &str,
    request_path: &str,
    upstream_url: &str,
) -> Result<Option<UpstreamTarget>> {
    let (scheme, host, port, wire_path) = parse_upstream_url(upstream_url)?;
    if !crate::config::forward_path_matches_policy(route_upstream, request_path, &wire_path) {
        return Ok(None);
    }
    Ok(Some((scheme, host, port, wire_path)))
}

/// Forward-path gate for the direct SPIFFE JWT-SVID route (D-21).
///
/// Builds the upstream URL from the route and the request path, runs
/// [`resolve_upstream_target`], and on a mismatch between the wire path and the
/// path the endpoint matcher evaluated writes the 403 plus the `EndpointPolicy`
/// audit denial and returns `Ok(None)`. Private to this module and called only
/// by `handle_spiffe_route` after its session-token auth step and before
/// `check_host` and any credential mint; it is not an auth bypass. Kept
/// separate from the assertion-route helper so each SPIFFE site has its own
/// gate that can be exercised on its own.
async fn spiffe_route_forward_gate(
    stream: &mut TcpStream,
    ctx: &ReverseProxyCtx<'_>,
    service: &str,
    method: &str,
    route_upstream: &str,
    upstream_path: &str,
) -> Result<Option<UpstreamTarget>> {
    let upstream_url = exact_string(&[route_upstream.trim_end_matches('/'), upstream_path])?;
    match resolve_upstream_target(route_upstream, upstream_path, &upstream_url)? {
        Some(target) => Ok(Some(target)),
        None => {
            deny_forward_path_mismatch(stream, ctx, service, method).await?;
            Ok(None)
        }
    }
}

/// Forward-path gate for the RFC 7523 SPIFFE assertion route (D-21).
///
/// Same contract as [`spiffe_route_forward_gate`], deliberately a distinct
/// function so removing the gate at one SPIFFE site cannot be masked by the
/// other. Called only by `handle_spiffe_assertion_credential`, after its
/// session-token auth step and before `check_host` and the token exchange.
async fn spiffe_assertion_forward_gate(
    stream: &mut TcpStream,
    ctx: &ReverseProxyCtx<'_>,
    service: &str,
    method: &str,
    route_upstream: &str,
    upstream_path: &str,
) -> Result<Option<UpstreamTarget>> {
    let upstream_url = exact_string(&[route_upstream.trim_end_matches('/'), upstream_path])?;
    match resolve_upstream_target(route_upstream, upstream_path, &upstream_url)? {
        Some(target) => Ok(Some(target)),
        None => {
            deny_forward_path_mismatch(stream, ctx, service, method).await?;
            Ok(None)
        }
    }
}

/// Audit path string for a successful SPIFFE request: the upstream path with
/// the session token and query values redacted (D-15).
fn spiffe_audit_path(upstream_path: &str, session_token: &str) -> String {
    RedactedTarget {
        upstream: "",
        path: upstream_path,
        phantom: session_token,
    }
    .to_string()
}

/// Per-route rate limit gate (Phase 122 NETH-05, #1428).
///
/// Runs after route resolution and the forward-path gate and BEFORE
/// `ctx.filter.check_host(`, so the host-check-before-credential-mint ordering
/// is preserved. Returns `Ok(true)` to proceed (sleeping first on a bounded
/// delay) and `Ok(false)` after answering 429. The audit reason and response
/// carry the route id only.
async fn enforce_route_rate_limit(
    stream: &mut TcpStream,
    ctx: &ReverseProxyCtx<'_>,
    service: &str,
) -> Result<bool> {
    use crate::rate_limit::RateLimitDecision;
    match ctx.rate_limiter.acquire(service).await {
        RateLimitDecision::Allowed => Ok(true),
        RateLimitDecision::Delayed(wait) => {
            tokio::time::sleep(wait).await;
            Ok(true)
        }
        RateLimitDecision::Denied { retry_after } => {
            let reason = format!("rate limited: route '{service}'");
            warn!("{}", reason);
            audit::log_denied(
                ctx.audit_log,
                audit::ProxyMode::Reverse,
                nono::undo::NetworkAuditDenialCategory::EndpointPolicy,
                &audit::EventContext {
                    route_id: Some(service),
                    ..Default::default()
                },
                service,
                0,
                &reason,
            );
            // Round up to whole seconds, minimum 1.
            let secs = retry_after
                .as_secs()
                .saturating_add(u64::from(retry_after.subsec_nanos() > 0))
                .max(1);
            let body = "{\"error\":\"Too Many Requests\"}";
            let response = format!(
                "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nRetry-After: {secs}\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).await?;
            stream.flush().await?;
            Ok(false)
        }
    }
}

/// Deny a request whose forwarded path differs from the evaluated path.
///
/// The reason carries only the method and the service name. No request path is
/// logged, transformed or not: in `url_path` inject mode the wire path embeds
/// the real credential, and the pre-transform path adds nothing the denial
/// needs.
async fn deny_forward_path_mismatch(
    stream: &mut TcpStream,
    ctx: &ReverseProxyCtx<'_>,
    service: &str,
    method: &str,
) -> Result<()> {
    let reason = format!(
        "endpoint_policy.forward_path_mismatch: {} on service '{}'",
        method, service
    );
    warn!("{}", reason);
    audit::log_denied(
        ctx.audit_log,
        audit::ProxyMode::Reverse,
        nono::undo::NetworkAuditDenialCategory::EndpointPolicy,
        &audit::EventContext {
            route_id: Some(service),
            ..Default::default()
        },
        service,
        0,
        &reason,
    );
    send_error(stream, 403, "Forbidden").await
}

/// Resolved upstream target: scheme, host, port and the wire path. The path is
/// `Zeroizing` because in url_path/query_param modes it embeds the credential.
type UpstreamTarget = (UpstreamScheme, String, u16, Zeroizing<String>);

/// Concatenate `parts` into a `Zeroizing` String allocated at its exact final
/// size (no growth, so no freed unzeroed copy; R2-A-WR-03). A length overflow
/// is a refusal.
fn exact_string(parts: &[&str]) -> Result<Zeroizing<String>> {
    let lens: Vec<usize> = parts.iter().map(|p| p.len()).collect();
    let mut out = Zeroizing::new(String::with_capacity(checked_total(&lens)?));
    for part in parts {
        out.push_str(part);
    }
    Ok(out)
}

/// Parse an upstream URL into (scheme, host, port, path).
///
/// Residual: the `url::Url` value and the `&str` it exposes are owned by the
/// `url` crate and are not zeroized; the returned wire path (which the proxy
/// owns and writes onto the wire) is.
fn parse_upstream_url(url_str: &str) -> Result<UpstreamTarget> {
    let parsed = url::Url::parse(url_str)
        .map_err(|e| ProxyError::HttpParse(format!("invalid upstream URL: {}", e)))?;

    let scheme = match parsed.scheme() {
        "https" => UpstreamScheme::Https,
        "http" => UpstreamScheme::Http,
        other => {
            return Err(ProxyError::HttpParse(format!(
                "unsupported URL scheme '{}'",
                other
            )));
        }
    };

    let host = parsed
        .host_str()
        .ok_or_else(|| ProxyError::HttpParse("missing host in URL".to_string()))?
        .to_string();

    let port = parsed.port().unwrap_or(scheme.default_port());

    let path = if parsed.path().is_empty() {
        "/"
    } else {
        parsed.path()
    };

    // Include query string if present
    let path_with_query = match parsed.query() {
        Some(query) => exact_string(&[path, "?", query])?,
        None => exact_string(&[path])?,
    };

    Ok((scheme, host, port, path_with_query))
}

/// Connect to an upstream host over TLS using pre-resolved addresses.
///
/// Uses the pre-resolved `SocketAddr`s from the filter check to prevent
/// DNS rebinding TOCTOU. Empty `resolved_addrs` is an error: there is no
/// fallback to hostname resolution (D-05).
///
/// The `TlsConnector` is shared across all connections (created once at
/// server startup with the system root certificate store).
async fn connect_upstream_tls(
    host: &str,
    _port: u16,
    resolved_addrs: &[SocketAddr],
    connector: &TlsConnector,
    handshake_timeout: Duration,
) -> Result<tokio_rustls::client::TlsStream<TcpStream>> {
    // D-05: never fall back to an implicit OS lookup of the raw host. Empty
    // `resolved_addrs` is a fail-secure error; the only dial is to addresses
    // that passed the filter.
    if resolved_addrs.is_empty() {
        return Err(ProxyError::UpstreamConnect {
            host: host.to_string(),
            reason: "no resolved addresses".to_string(),
        });
    }
    let tcp = connect_to_resolved(resolved_addrs, host).await?;

    let server_name = rustls::pki_types::ServerName::try_from(host.to_string()).map_err(|_| {
        ProxyError::UpstreamConnect {
            host: host.to_string(),
            reason: "invalid server name for TLS".to_string(),
        }
    })?;

    // R3-A-WR-03: the handshake is bounded like the TCP connect; an upstream
    // that accepts and never answers the ClientHello must not pin the task.
    // The reason is fixed text and carries no peer-supplied content.
    let tls_stream =
        match tokio::time::timeout(handshake_timeout, connector.connect(server_name, tcp)).await {
            Ok(Ok(tls)) => tls,
            Ok(Err(e)) => {
                return Err(ProxyError::UpstreamConnect {
                    host: host.to_string(),
                    reason: format!("TLS handshake failed: {}", e),
                });
            }
            Err(_) => {
                return Err(ProxyError::UpstreamConnect {
                    host: host.to_string(),
                    reason: "TLS handshake timed out".to_string(),
                });
            }
        };

    Ok(tls_stream)
}

/// Connect to one of the pre-resolved socket addresses with timeout.
///
/// `pub(crate)`: reused by the forward-proxy path (`server::handle_forward_http`,
/// #1335) as its plain-TCP (no-TLS) upstream connect — the DNS-rebinding-safe
/// connect-to-resolved-addresses mechanism is identical for both paths.
pub(crate) async fn connect_to_resolved(addrs: &[SocketAddr], host: &str) -> Result<TcpStream> {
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

/// Parse HTTP status code from the first response chunk.
///
/// Looks for the "HTTP/x.y NNN" pattern in the first line. Returns 502
/// if the response doesn't contain a valid status line (upstream sent
/// garbage or incomplete data).
/// `pub(crate)`: reused by the forward-proxy path (`server::handle_forward_http`,
/// #1335) to parse the upstream status code for its audit event, identically
/// to how the reverse-proxy path parses it here.
pub(crate) fn parse_response_status(data: &[u8]) -> u16 {
    // Find the end of the first line (or use full data if no newline)
    let line_end = data
        .iter()
        .position(|&b| b == b'\r' || b == b'\n')
        .unwrap_or(data.len());
    let first_line = &data[..line_end.min(64)];

    if let Ok(line) = std::str::from_utf8(first_line) {
        // Split on whitespace: ["HTTP/1.1", "200", "OK"]
        let mut parts = line.split_whitespace();
        if let Some(version) = parts.next() {
            if version.starts_with("HTTP/") {
                if let Some(code_str) = parts.next() {
                    if code_str.len() == 3 {
                        return code_str.parse().unwrap_or(502);
                    }
                }
            }
        }
    }
    502
}

/// Send an HTTP error response.
async fn send_error(stream: &mut TcpStream, status: u16, reason: &str) -> Result<()> {
    let body = format!("{{\"error\":\"{}\"}}", reason);
    let response = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        status,
        reason,
        body.len(),
        body
    );
    stream.write_all(response.as_bytes()).await?;
    stream.flush().await?;
    Ok(())
}

/// Relay an upstream response to the client byte-for-byte, unbuffered —
/// the pre-existing behavior for every route WITHOUT `capture` configured
/// (SSE, MCP Streamable HTTP, A2A JSON-RPC depend on this, D-06).
/// Extracted verbatim from site 1's inline loop (zero behavior change) so
/// it is independently testable: now that `relay_response_with_capture`
/// exists as a second dispatch path, proving a `capture: None` route
/// still forwards bytes as-is (no buffering, no rewrite processing) is a
/// meaningful regression test for D-06's "streaming stays the default"
/// property. Sites 2/3 (`handle_spiffe_route`,
/// `handle_spiffe_assertion_credential`) keep their own separate inline
/// copies of this same loop shape — out of this plan's scope (Plan
/// 114-06 wires capture into those) — so this extraction deliberately
/// does not touch them.
///
/// Writes the parsed HTTP status code into `status_code` at the first
/// chunk. The caller passes the field of its [`AuditOnDrop`] guard, which
/// starts at 502 (the value recorded when the response never produced a
/// valid status line, identical to the pre-extraction behavior).
///
/// R3-A-WR-03: every upstream read is bounded by `bounds.idle` and the whole
/// relay (client writes included) by `bounds.deadline`. On expiry or a client
/// write failure the relay stops, the caller closes both sides and audits the
/// status seen so far; nothing relayed is logged.
///
/// R6-A-WR-01: the status is written through `&mut u16`, not only returned,
/// so a caller cancelled at any await of this loop (a client stall raced
/// against proxy shutdown) still records the status seen so far through its
/// guard's `Drop`.
async fn relay_response_streaming<R: AsyncRead + Unpin>(
    tls_stream: &mut R,
    stream: &mut TcpStream,
    bounds: ExchangeBounds,
    status_code: &mut u16,
) {
    let mut response_buf = [0u8; 8192];
    let mut first_chunk = true;

    loop {
        let n =
            match tokio::time::timeout_at(bounds.next_wake(), tls_stream.read(&mut response_buf))
                .await
            {
                Ok(Ok(0)) => break,
                Ok(Ok(n)) => n,
                Ok(Err(e)) => {
                    debug!("Upstream read error: {}", e);
                    break;
                }
                Err(_) => {
                    debug!("Upstream read hit the idle or overall bound");
                    break;
                }
            };

        // Parse status from first chunk. The HTTP status line format is:
        // "HTTP/1.1 200 OK\r\n..." — we need the 3-digit code after the
        // first space. We scan up to 32 bytes (enough for any valid status line).
        if first_chunk {
            *status_code = parse_response_status(&response_buf[..n]);
            first_chunk = false;
        }

        let write = async {
            stream.write_all(&response_buf[..n]).await?;
            stream.flush().await
        };
        match tokio::time::timeout_at(bounds.deadline, write).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                debug!("Client write error: {}", e);
                break;
            }
            Err(_) => {
                debug!("Client write hit the overall bound");
                break;
            }
        }
    }
}

/// The status a streaming relay records when the upstream never produced a
/// valid status line (the value `relay_response_streaming` starts from).
pub(crate) const STREAMING_STATUS_UNSEEN: u16 = 502;

/// R6-A-WR-01: the audit record of a streaming exchange, emitted when the
/// guard is dropped. A streaming relay records "the upstream was contacted"
/// together with the status seen, and its client writes are awaits that a
/// client stall raced against proxy shutdown can cancel (the connection
/// task's `select!` drops the handler future at its current await).
///
/// R7-A-WR-01: built BEFORE the site's first upstream request write (the
/// head carries the injected credential and can reach the upstream before
/// any write await completes), with the site's own audit call in `record`;
/// `Drop` is the single emit point, so a completed relay, every early return
/// and a cancellation at any await from the write onward each emit exactly
/// once, with the status seen so far (`STREAMING_STATUS_UNSEEN` before the
/// first chunk). A site that emits its own record for the exchange (a write
/// or capture denial, the capture relay's full record) calls
/// [`AuditOnDrop::disarm`] immediately before it.
pub(crate) struct AuditOnDrop<F: FnOnce(u16)> {
    /// The status to record; the relay writes it at the first chunk.
    pub(crate) status: u16,
    record: Option<F>,
}

impl<F: FnOnce(u16)> AuditOnDrop<F> {
    pub(crate) fn new(record: F) -> Self {
        Self {
            status: STREAMING_STATUS_UNSEEN,
            record: Some(record),
        }
    }

    /// R7-A-WR-01: drop the record without emitting it. This is the only way
    /// to suppress the guard's record, and a site calls it only immediately
    /// before it emits its own record for the exchange (a denial, or the
    /// capture relay's full record), so every exchange records exactly once.
    pub(crate) fn disarm(&mut self) {
        self.record = None;
    }
}

impl<F: FnOnce(u16)> Drop for AuditOnDrop<F> {
    fn drop(&mut self) {
        if let Some(record) = self.record.take() {
            record(self.status);
        }
    }
}

// ============================================================================
// OAuth capture: response buffer-and-rewrite (SEC-02, D-01r)
// ============================================================================
//
// This is the fork-native enforcement point D-01r builds to replace the
// retracted decline (114-CONTEXT.md): the reverse proxy already has
// plaintext visibility into upstream responses (its own `tls_stream`), it
// previously lacked only BUFFERING (responses stream in 8 KiB chunks by
// deliberate design, D-06, for SSE / MCP Streamable HTTP / A2A JSON-RPC).
// Every function below is used ONLY on capture-declared routes — the
// unbuffered streaming loops elsewhere in this file are completely
// unmodified and remain the default.
//
// Fail-closed contract (non-negotiable, restated at each call site below):
// buffer cap exceeded -> deny; Content-Encoding present (any status code,
// Pitfall 2 / `3c59c62e`) -> deny; malformed/unparseable body -> deny; an
// unconfigured token-shaped field surviving rewrite -> deny. No branch
// releases a partially-processed or unrewritten body.

/// Per-read timeout while buffering an upstream response for OAuth-capture
/// rewrite (D-05). Bounds the time dimension of the DoS surface buffering
/// introduces (`read_capped_response`'s `cap` parameter bounds the memory
/// dimension). Mirrors upstream's `UPSTREAM_REWRITE_READ_TIMEOUT` (design
/// reference, D-07 — the constant is ported, not the surrounding
/// `ResponseRewrite` abstraction, which this fork does not have).
pub const CAPTURE_READ_TIMEOUT: Duration = Duration::from_secs(30);

/// Locate the `\r\n\r\n` header/body boundary in a buffered HTTP response.
/// Returns the byte offset where the FOUR-byte `\r\n\r\n` marker itself
/// begins (the body starts at `offset + 4`), or `None` if no complete
/// header block is present yet.
///
/// `pub`, not private: with Task 3's `relay_response_with_capture` landing
/// in this same plan's next commit, this is transiently true dead code
/// (only `#[cfg(test)]` call sites exist between this commit and the
/// next). `cargo clippy --lib` (no `--tests`) does not compile the `test`
/// cfg, so a private/`pub(crate)` item with zero non-test callers is
/// flagged `dead_code` under `-D warnings` — verified empirically:
/// `pub(crate)` alone does NOT suppress it, only full `pub` does (rustc
/// exempts externally-reachable API surface from this lint). Mirrors Plan
/// 114-03's `capture_declared_for_upstream` and Plan 114-04's
/// `rewrite_response_fields`/etc., the same not-yet-wired-in situation.
pub fn find_header_end(raw: &[u8]) -> Option<usize> {
    raw.windows(4).position(|window| window == b"\r\n\r\n")
}

/// Decode an HTTP/1.1 chunked-transfer-encoded body into its reassembled
/// bytes. Never panics on malformed input (non-hex chunk-size, missing
/// terminating CRLF, truncated chunk data, chunk-size overflow) — always
/// returns `Err` instead, per this enforcement point's fail-closed
/// contract. Ported from the upstream design reference cited in this
/// plan's `<interfaces>` section (D-07), including its `checked_add` use
/// for the chunk-size-overflow guard (CLAUDE.md's checked-arithmetic
/// mandate for security-critical math).
///
/// SECRET-HYGIENE INVARIANT (CR-01, 114-REVIEW.md): every `Err` this
/// function returns is built from FIXED text plus byte offsets/lengths
/// only — never from the response bytes themselves. An upstream that
/// declares `Transfer-Encoding: chunked` and then sends an identity JSON
/// body makes the "chunk-size line" literally the first line of that body
/// (i.e. `{"access_token":"<REAL TOKEN>",...`); interpolating it here put
/// a real OAuth token into `warn!` and into the on-disk audit ledger via
/// `relay_response_with_capture`'s deny path. Offsets and lengths are safe
/// (they carry no response content); the bytes are not, and are NEVER
/// truncated-and-included either — a truncated token prefix is still a
/// secret leak.
pub fn decode_chunked_body(body: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    // R4-A-WR-03: two passes, so the decoded body (which may carry a real
    // token) is never grown by reallocation, which would free unzeroed
    // partial copies. Pass 1 validates every chunk header and CRLF and sums
    // the chunk sizes with `checked_add`; pass 2 fills a `Zeroizing` buffer
    // reserved at exactly that total.
    let overflow =
        || ProxyError::HttpParse("malformed chunked response: chunk size overflow".to_string());
    let mut total = 0usize;
    walk_chunks(body, |chunk| {
        total = total.checked_add(chunk.len()).ok_or_else(overflow)?;
        Ok(())
    })?;
    let mut out: Zeroizing<Vec<u8>> = Zeroizing::new(Vec::new());
    out.try_reserve_exact(total)
        .map_err(|_| ProxyError::HttpParse("chunked response too large to buffer".to_string()))?;
    walk_chunks(body, |chunk| {
        out.extend_from_slice(chunk);
        Ok(())
    })?;
    if out.len() != total {
        return Err(ProxyError::HttpParse(
            "malformed chunked response: inconsistent chunk sizes".to_string(),
        ));
    }
    Ok(out)
}

/// The chunk framing parser behind [`decode_chunked_body`]: calls `on_chunk`
/// with each chunk's data, in order, and returns the first framing error.
/// Error texts carry byte offsets and lengths only (the SECRET-HYGIENE
/// INVARIANT on [`decode_chunked_body`]).
fn walk_chunks(body: &[u8], mut on_chunk: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
    let mut pos = 0usize;
    loop {
        let Some(line_end_rel) = body
            .get(pos..)
            .and_then(|rest| rest.windows(2).position(|w| w == b"\r\n"))
        else {
            return Err(ProxyError::HttpParse(
                "malformed chunked response: missing chunk-size line terminator".to_string(),
            ));
        };
        let line_end = pos + line_end_rel;
        let line_len = line_end.saturating_sub(pos);
        let size_hex = std::str::from_utf8(&body[pos..line_end])
            .map_err(|_| {
                ProxyError::HttpParse(format!(
                    "malformed chunked response: chunk-size line at byte offset {pos} \
                     ({line_len} bytes) is not valid UTF-8; value redacted"
                ))
            })?
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let size = usize::from_str_radix(size_hex, 16).map_err(|_| {
            ProxyError::HttpParse(format!(
                "malformed chunked response: chunk-size line at byte offset {pos} \
                 ({line_len} bytes) is not a valid hex chunk size; value redacted"
            ))
        })?;
        pos = line_end + 2;
        if size == 0 {
            break;
        }
        let end = pos.checked_add(size).ok_or_else(|| {
            ProxyError::HttpParse("malformed chunked response: chunk size overflow".to_string())
        })?;
        let end_plus_crlf = end.checked_add(2).ok_or_else(|| {
            ProxyError::HttpParse("malformed chunked response: chunk size overflow".to_string())
        })?;
        if end_plus_crlf > body.len() || &body[end..end_plus_crlf] != b"\r\n" {
            return Err(ProxyError::HttpParse(
                "malformed chunked response: missing terminating CRLF after chunk data".to_string(),
            ));
        }
        on_chunk(&body[pos..end])?;
        pos = end_plus_crlf;
    }
    Ok(())
}

/// Header facts relevant to OAuth-capture buffering, parsed from the raw
/// header block of a buffered upstream response.
pub struct CaptureResponseHeaders {
    /// `Transfer-Encoding: chunked` was present.
    pub chunked: bool,
    /// A non-empty `Content-Encoding` header was present. Detection is
    /// deliberately UNCONDITIONAL of status code — this struct has no
    /// status field to gate on — closing the exact narrower-gate defect
    /// class upstream's own `3c59c62e` fixed (Pitfall 2, 114-CONTEXT.md).
    pub content_encoded: bool,
}

/// Scan a raw HTTP header block (the bytes before the `\r\n\r\n` boundary,
/// NOT including the status line's own significance) for
/// `Transfer-Encoding: chunked` and a non-empty `Content-Encoding` header,
/// matched case-insensitively per HTTP header-name semantics. Pure,
/// side-effect-free, and independently unit-tested so the
/// content-encoding-is-unconditional property is provable without needing
/// the full `relay_response_with_capture` dispatch (this function never
/// looks at a status code at all).
pub fn parse_capture_response_headers(header_block: &[u8]) -> CaptureResponseHeaders {
    let header_str = std::str::from_utf8(header_block).unwrap_or("");
    let mut chunked = false;
    let mut content_encoded = false;
    for line in header_str.lines() {
        let lower = line.to_lowercase();
        if let Some(value) = lower.strip_prefix("transfer-encoding:") {
            if value.trim().contains("chunked") {
                chunked = true;
            }
        } else if let Some(value) = lower.strip_prefix("content-encoding:") {
            if !value.trim().is_empty() {
                content_encoded = true;
            }
        }
    }
    CaptureResponseHeaders {
        chunked,
        content_encoded,
    }
}

/// Scan a chunked-transfer-encoded body prefix and report whether the
/// whole body is present, so `read_capped_response` can stop reading at
/// the terminal (zero-size) chunk instead of waiting for EOF (CR-02,
/// 114-REVIEW.md).
///
/// Returns `true` when the body is COMPLETE **or MALFORMED**, `false` only
/// when more bytes are genuinely needed. Treating malformed framing as
/// "stop reading" is deliberate and fail-closed: `decode_chunked_body`
/// will then produce the deny, whereas continuing to read would block on a
/// keep-alive connection that is never going to send the terminator.
///
/// Chunk-framing semantics mirror `decode_chunked_body` exactly (including
/// its `checked_add` overflow guards and its "a zero-size chunk header
/// ends the body" break condition) so the two can never disagree about
/// where the body ends. Never interpolates response bytes anywhere — it
/// returns a bool.
fn chunked_body_complete(body: &[u8]) -> bool {
    let mut pos = 0usize;
    loop {
        let Some(line_end_rel) = body
            .get(pos..)
            .and_then(|rest| rest.windows(2).position(|w| w == b"\r\n"))
        else {
            // No complete chunk-size line yet — need more bytes.
            return false;
        };
        let line_end = pos + line_end_rel;
        let Ok(line) = std::str::from_utf8(&body[pos..line_end]) else {
            return true; // malformed -> stop; step 4 denies
        };
        let size_hex = line.split(';').next().unwrap_or("").trim();
        let Ok(size) = usize::from_str_radix(size_hex, 16) else {
            return true; // malformed -> stop; step 4 denies
        };
        pos = line_end + 2;
        if size == 0 {
            return true; // terminal chunk reached — body is complete
        }
        let (Some(end), Some(end_plus_crlf)) = (
            pos.checked_add(size),
            pos.checked_add(size).and_then(|e| e.checked_add(2)),
        ) else {
            return true; // overflow -> malformed -> stop; step 4 denies
        };
        if end_plus_crlf > body.len() {
            return false; // chunk data still arriving
        }
        if body.get(end..end_plus_crlf) != Some(b"\r\n".as_slice()) {
            return true; // malformed -> stop; step 4 denies
        }
        pos = end_plus_crlf;
    }
}

/// Decide whether a buffered response prefix is a COMPLETE HTTP message
/// according to its own framing, so the capture path can stop reading
/// without waiting for the upstream to close the connection (CR-02,
/// 114-REVIEW.md).
///
/// Precedence follows RFC 9112 §6.3: `Transfer-Encoding: chunked` wins
/// over `Content-Length` when both are present. When NEITHER framing is
/// present the response is connection-close-delimited by definition, so
/// this returns `false` and the caller falls back to reading until EOF.
///
/// Returns a bool — no response bytes are ever surfaced (CR-01).
fn response_framing_complete(raw: &[u8]) -> bool {
    let Some(marker_pos) = find_header_end(raw) else {
        return false; // header block still arriving
    };
    let header_block = &raw[..marker_pos];
    let body = &raw[marker_pos + 4..];

    if parse_capture_response_headers(header_block).chunked {
        return chunked_body_complete(body);
    }
    if let Some(len) = response_content_length(header_block) {
        return body.len() >= len;
    }
    false
}

/// Read an upstream response into memory, enforcing `cap` as a hard
/// ceiling on bytes held (D-05) and `read_timeout` as a hard ceiling on
/// time spent per read (bounds the DoS surface buffering introduces).
///
/// TERMINATION (CR-02, 114-REVIEW.md): stops on the response's OWN HTTP
/// framing — `Transfer-Encoding: chunked`'s terminal zero-size chunk, or
/// `Content-Length` bytes of body — and falls back to reading until EOF
/// ONLY when the response carries neither (i.e. is genuinely
/// connection-close-delimited).
///
/// This previously terminated on EOF alone. Every real OAuth token
/// endpoint (Okta, Auth0, Google, Entra, GitHub) is HTTP/1.1 with
/// persistent connections and does not close after a response, so every
/// capture request against a real provider blocked for the full
/// `CAPTURE_READ_TIMEOUT` and then returned 502 — the feature did not work
/// against any spec-compliant provider, and each attempt pinned a task, a
/// TLS connection and up to `cap` bytes for 30 s (an amplification lever a
/// sandboxed agent could drive in a loop). Every relay test masked this by
/// explicitly closing the upstream write half; see
/// `capture_relay_terminates_without_upstream_eof` for the regression
/// test that deliberately does not.
///
/// Still fail-closed in every direction: `cap` and `read_timeout` are
/// unchanged, and malformed chunk framing stops the read so the caller's
/// decode step denies rather than the read blocking forever.
///
/// Does NOT parse headers or write anything to the client — it only
/// bounds the read. The caller is responsible for converting an `Err`
/// into an actual denial response written to the client stream; this
/// function never writes partial data anywhere.
///
/// Generic over `AsyncRead + Unpin` rather than a concrete
/// `tokio_rustls::client::TlsStream<TcpStream>`: no TLS-server test
/// fixture exists anywhere in this crate, and building one solely for
/// this plan's 4 required behavior tests would be new, heavy machinery
/// unrelated to the security property under test. Genericity lets those
/// tests drive an in-memory `tokio::io::duplex()` pair instead; the real
/// call site's `TlsStream<TcpStream>` satisfies `AsyncRead + Unpin`
/// unchanged, so this is a pure testability improvement with zero
/// behavior difference at the production call site. `read_timeout` is
/// likewise a parameter (not `CAPTURE_READ_TIMEOUT` used inline) purely so
/// the timeout branch itself is unit-testable without a real 30-second
/// wait; the production call site always passes `CAPTURE_READ_TIMEOUT`.
pub async fn read_capped_response<R: AsyncRead + Unpin>(
    reader: &mut R,
    cap: usize,
    read_timeout: Duration,
    deadline: tokio::time::Instant,
) -> Result<Zeroizing<Vec<u8>>> {
    let mut raw: Zeroizing<Vec<u8>> = Zeroizing::new(Vec::new());
    // The read buffer holds response bytes that may carry a token: zeroize it.
    let mut buf = Zeroizing::new([0u8; 8192]);
    loop {
        // Framing-based termination is checked BEFORE each read, so a
        // response delivered in a single read never issues a second,
        // blocking read (CR-02).
        if response_framing_complete(&raw) {
            break;
        }
        // R3-A-WR-03: per-read idle bound, never past the overall deadline,
        // so a trickling upstream cannot hold the buffered read open.
        let wake = tokio::time::Instant::now()
            .checked_add(read_timeout)
            .map_or(deadline, |t| t.min(deadline));
        let n = match tokio::time::timeout_at(wake, reader.read(&mut buf[..])).await {
            Ok(Ok(0)) => break,
            Ok(Ok(n)) => n,
            Ok(Err(e)) => {
                debug!("Upstream read error during OAuth capture buffering: {}", e);
                return Err(ProxyError::HttpParse(format!(
                    "upstream read error during OAuth capture buffering: {e}"
                )));
            }
            Err(_) => {
                return Err(ProxyError::HttpParse(
                    "timed out reading response for OAuth capture rewrite".to_string(),
                ));
            }
        };
        append_zeroizing(&mut raw, &buf[..n])?;
        if raw.len() > cap {
            return Err(ProxyError::HttpParse(format!(
                "response exceeded {cap}-byte OAuth capture buffer cap; denying rather than \
                 releasing an unrewritten body"
            )));
        }
    }
    Ok(raw)
}

/// Append `chunk` to a zeroizing byte buffer, growing by allocating a NEW
/// zeroizing buffer and dropping (zeroizing) the old one. A plain
/// `Vec::extend_from_slice` growth would free the old allocation unzeroed,
/// leaving a copy of the buffered response (which may carry a token).
pub(crate) fn append_zeroizing(raw: &mut Zeroizing<Vec<u8>>, chunk: &[u8]) -> Result<()> {
    let too_large = || ProxyError::HttpParse("response too large to buffer".to_string());
    let needed = raw.len().checked_add(chunk.len()).ok_or_else(too_large)?;
    if needed > raw.capacity() {
        let target = needed.max(raw.capacity().saturating_mul(2));
        let mut grown: Zeroizing<Vec<u8>> = Zeroizing::new(Vec::new());
        grown.try_reserve_exact(target).map_err(|_| too_large())?;
        grown.extend_from_slice(raw);
        *raw = grown;
    }
    raw.extend_from_slice(chunk);
    Ok(())
}

/// Read a dot-separated JSON path's string value out of an ALREADY
/// REWRITTEN body, for audit purposes only — recording which phantom
/// value was minted at a rewritten path. Never called on unrewritten
/// data (the only caller is `relay_response_with_capture`, after
/// `rewrite_response_fields` has already replaced the real token with a
/// phantom at every path in `rewritten_paths`), so this can never surface
/// a real secret to the audit log. Mirrors `capture.rs`'s private
/// `value_at_path_mut` traversal shape but read-only and duplicated here
/// rather than exposed from `capture.rs`, since this is audit-only
/// plumbing, not security logic.
fn read_capture_body_path<'a>(body: &'a Value, path: &str) -> Option<&'a str> {
    let mut current = body;
    for part in path.split('.') {
        if part.is_empty() {
            return None;
        }
        current = current.as_object()?.get(part)?;
    }
    current.as_str()
}

/// Which arm the capture relay's client write ended in (R5-A-WR-03). The
/// single audit event is emitted before the write (R6-A-WR-01), so no arm
/// affects it; the arm is observable only to tests, through
/// [`CAPTURE_CLIENT_WRITE_ARM`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClientWriteArm {
    Written,
    IoError,
    Deadline,
}

#[cfg(test)]
thread_local! {
    /// Test-only hook: per-arm counts of the capture relay's client write on
    /// this thread, indexed `[Written, IoError, Deadline]`.
    static CAPTURE_CLIENT_WRITE_ARM: std::cell::Cell<[usize; 3]> =
        const { std::cell::Cell::new([0; 3]) };
}

/// Count `arm` on this thread (test builds only). A whole `#[cfg(test)]`
/// fn with a no-op twin, not a `#[cfg(test)]` statement, so production
/// bodies carry no test-only statements.
#[cfg(test)]
fn note_client_write_arm(arm: ClientWriteArm) {
    let i = match arm {
        ClientWriteArm::Written => 0,
        ClientWriteArm::IoError => 1,
        ClientWriteArm::Deadline => 2,
    };
    CAPTURE_CLIENT_WRITE_ARM.with(|c| {
        let mut v = c.get();
        v[i] = v[i].saturating_add(1);
        c.set(v);
    });
}

#[cfg(not(test))]
fn note_client_write_arm(_arm: ClientWriteArm) {}

/// The fork-native OAuth-capture response buffer-and-rewrite enforcement
/// point (SEC-02, D-01r/D-02r). Called ONLY for a route with `capture`
/// configured, in place of the unbuffered streaming loop the rest of this
/// file uses. Buffers the ENTIRE upstream response (bounded by
/// `read_capped_response`'s cap + timeout), and only ever releases it to
/// `stream` after every configured token field has been rewritten to a
/// sandbox-visible phantom and the fail-closed backstop
/// (`reject_unrewritten_token_fields`) has confirmed no unconfigured
/// token-shaped field survived.
///
/// FAIL-CLOSED CONTRACT (this is the property ADR-114 cites as proof SC2
/// is satisfied by construction): every branch below that cannot
/// guarantee a safe, fully-rewritten body denies the response with a 502
/// written to `stream` and returns `Ok(())` — it NEVER releases a
/// partially-processed, unrewritten, or unparseable body, and it never
/// panics. There is no path from this function back into the unbuffered
/// streaming loop in `handle_reverse_proxy` (see the call site's control-
/// flow comment and this plan's SUMMARY.md for the explicit re-read that
/// confirms this).
///
/// Generic over `AsyncRead + Unpin` for the same testability reason
/// `read_capped_response` is (see its doc comment) — the real call site's
/// `tokio_rustls::client::TlsStream<TcpStream>` satisfies the bound
/// unchanged.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn relay_response_with_capture<R: AsyncRead + Unpin, F: FnOnce(u16)>(
    tls_stream: &mut R,
    stream: &mut TcpStream,
    capture: &crate::config::CaptureConfig,
    capture_store: &crate::capture::CapturePhantomStore,
    route_id: &str,
    audit_log: Option<&audit::SharedAuditLog>,
    bounds: ExchangeBounds,
    guard: &mut AuditOnDrop<F>,
) -> Result<()> {
    let cap = capture
        .max_response_bytes
        .unwrap_or(crate::config::DEFAULT_CAPTURE_MAX_RESPONSE_BYTES);

    // SECRET-HYGIENE INVARIANT (CR-01, 114-REVIEW.md): `reason` is
    // `&'static str`, NOT `String`. This is a STRUCTURAL guarantee, not a
    // convention — it is impossible to interpolate an upstream-derived
    // value (a `format!` result, an `e.to_string()`, a body fragment) into
    // a deny reason, because such a value cannot coerce to `&'static str`.
    // The reason reaches BOTH `warn!` (the operator's log file) AND
    // `audit::log_denied` -> `NetworkAuditEvent.reason` -> the session
    // metadata PERSISTED ON DISK. Before this was tightened, an upstream
    // that declared `Transfer-Encoding: chunked` and sent an identity JSON
    // body wrote a real OAuth token into both (CR-01), falsifying D-08
    // ("never written to disk"), `capture.rs`'s module doc, and ADR-114.
    // Detailed, PROVABLY CONTENT-FREE diagnostics go to `debug!` at each
    // call site below; response-derived bytes go nowhere at all.
    //
    // Do NOT relax this to `String` or `impl Into<String>`.
    //
    // R7-A-WR-01: `deny` takes the caller's exchange guard and disarms it
    // BEFORE its `log_denied`, so a deny records exactly one event (the
    // denial). A cancellation before any deny or the step-10 record (for
    // example during the buffered read) leaves the guard armed, and its
    // `Drop` records the exchange once.
    let deny = move |guard: &mut AuditOnDrop<F>, reason: &'static str| {
        guard.disarm();
        warn!(
            "OAuth capture: denying response for route '{}': {}",
            route_id, reason
        );
        audit::log_denied(
            audit_log,
            audit::ProxyMode::Reverse,
            nono::undo::NetworkAuditDenialCategory::CaptureBufferOrRewriteFailed,
            &audit::EventContext {
                route_id: Some(route_id),
                ..Default::default()
            },
            route_id,
            0,
            reason,
        );
    };

    // Step 1: bounded read (D-05). Cap-exceeded, timeout, and upstream
    // read errors are ALL denied here — never a partial or unrewritten
    // body released. `raw` is the zeroizing read buffer: every view of the
    // body below borrows it, none copies it (R4-A-WR-03).
    let raw: Zeroizing<Vec<u8>> = match read_capped_response(
        tls_stream,
        cap,
        CAPTURE_READ_TIMEOUT.min(bounds.idle),
        bounds.deadline,
    )
    .await
    {
        Ok(raw) => raw,
        Err(e) => {
            // Safe to log: every error `read_capped_response` produces is
            // built from fixed text plus an `io::Error`/cap value — never
            // from response bytes.
            debug!("OAuth capture: buffered read failed for route '{route_id}': {e}");
            deny(
                guard,
                "upstream response could not be buffered within the OAuth capture cap or timeout",
            );
            send_error(stream, 502, "Bad Gateway").await?;
            return Ok(());
        }
    };

    // Step 2: header/body split. No complete header block -> deny.
    let Some(marker_pos) = find_header_end(&raw) else {
        deny(guard, "no complete header block in buffered response");
        send_error(stream, 502, "Bad Gateway").await?;
        return Ok(());
    };
    let body_start = marker_pos + 4;
    let header_block = &raw[..marker_pos];
    let raw_body = &raw[body_start..];

    let status_code = parse_response_status(&raw);
    let status_line_end = header_block
        .iter()
        .position(|&b| b == b'\r')
        .unwrap_or(header_block.len());
    let status_line =
        std::str::from_utf8(&header_block[..status_line_end]).unwrap_or("HTTP/1.1 502 Bad Gateway");

    // Step 3: Content-Encoding is denied UNCONDITIONALLY of status code
    // (Pitfall 2 / `3c59c62e`) — a compressed body cannot be
    // field-rewritten reliably, so it must never be forwarded from a
    // capture-declared route, 2xx or not.
    let header_facts = parse_capture_response_headers(header_block);
    if header_facts.content_encoded {
        // `status_code` is a parsed `u16`, not response bytes — safe to log.
        debug!(
            "OAuth capture: Content-Encoding present on route '{route_id}' (status {status_code})"
        );
        deny(
            guard,
            "Content-Encoding present on capture-declared route; a compressed body cannot be \
             field-rewritten reliably",
        );
        send_error(stream, 502, "Bad Gateway").await?;
        return Ok(());
    }

    // Step 4: chunked decode, if present. R4-A-WR-03: no plain-heap copy of
    // the body. A non-chunked body is parsed straight from the zeroizing
    // read buffer; a chunked one from the exact-size zeroizing decode.
    let decoded: Option<Zeroizing<Vec<u8>>> = if header_facts.chunked {
        match decode_chunked_body(raw_body) {
            Ok(decoded) => Some(decoded),
            Err(e) => {
                // Safe to log: `decode_chunked_body` guarantees every `Err`
                // it returns carries offsets/lengths only, never response
                // bytes (see its SECRET-HYGIENE INVARIANT).
                debug!("OAuth capture: chunked decode failed for route '{route_id}': {e}");
                deny(guard, "chunked response body could not be decoded");
                send_error(stream, 502, "Bad Gateway").await?;
                return Ok(());
            }
        }
    } else {
        None
    };
    let body_bytes: &[u8] = decoded.as_deref().map_or(raw_body, Vec::as_slice);

    // Step 5: parse as JSON. An unparseable body on a capture-declared
    // route cannot be safety-inspected, so it must not be forwarded.
    //
    // CR-01: the `serde_json::Error` is deliberately DISCARDED, not logged
    // even at `debug!` — serde_json error messages can echo fragments of
    // the offending input, and the offending input here is a response body
    // that may hold a real OAuth token.
    //
    // R4-A-WR-03: the parsed value holds the real tokens (and response-
    // derived object keys) until the rewrite; the guard zeroizes every
    // string and key on every exit path below, deny paths included.
    //
    // R5-A-WR-01: `parse_json_zeroizing` puts the value in the guard BEFORE
    // the trailing-data check, and zeroizes partial and duplicate-key
    // values, so a parse failure here frees no token unzeroed either.
    let mut body: crate::capture::ZeroizeOnDropJson =
        match crate::capture::parse_json_zeroizing(body_bytes) {
            Ok(guard) => guard,
            Err(()) => {
                deny(
                    guard,
                    "response body on a capture-declared route is not parseable JSON",
                );
                send_error(stream, 502, "Bad Gateway").await?;
                return Ok(());
            }
        };

    // Step 6: rewrite configured fields to phantoms. `admitted_consumers`
    // is the route's own name — the minimal viable admission scope for
    // this phase (live cross-consumer egress resolution is out of scope
    // per this phase's ADR / scope-limit note, 114-CONTEXT.md D-10).
    let admitted_consumers: HashSet<String> = HashSet::from([route_id.to_string()]);
    let rewritten_paths = match crate::capture::rewrite_response_fields(
        &mut body,
        &capture.response_fields,
        capture_store,
        admitted_consumers,
    ) {
        Ok(paths) => paths,
        Err(e) => {
            // Safe to log: `rewrite_response_fields` only errors on RNG
            // failure or phantom construction — never on body content.
            debug!("OAuth capture: field rewrite failed for route '{route_id}': {e}");
            deny(guard, "configured capture field rewrite failed");
            send_error(stream, 502, "Bad Gateway").await?;
            return Ok(());
        }
    };

    // Step 7: fail-closed backstop (D-07) — an unconfigured token-shaped
    // field surviving rewrite must never be forwarded (provider-config
    // drift is exactly the leak this backstop exists to close).
    if let Err(e) = crate::capture::reject_unrewritten_token_fields(&body, &rewritten_paths) {
        // Safe to log: `reject_unrewritten_token_fields` redacts the
        // enclosing JSON path (CR-01) — the enclosing object KEYS are
        // response-derived and a hostile upstream can put a real token in
        // one. It reports the matched field name (drawn from a fixed set)
        // and a depth only.
        debug!("OAuth capture: fail-closed backstop tripped for route '{route_id}': {e}");
        deny(
            guard,
            "an unconfigured token-shaped field survived rewrite on a capture-declared route; \
             declare it in this route's capture.response_fields",
        );
        send_error(stream, 502, "Bad Gateway").await?;
        return Ok(());
    }

    // Step 8: re-serialize and reassemble. Content-Length is recomputed
    // from the ACTUAL rewritten body, never the original.
    let rewritten_body = match serde_json::to_vec(&*body) {
        Ok(bytes) => bytes,
        Err(e) => {
            // Safe to log: a serialization failure on an already-parsed,
            // already-rewritten `Value` carries no response bytes.
            debug!("OAuth capture: re-serialization failed for route '{route_id}': {e}");
            deny(guard, "failed to re-serialize the rewritten response body");
            send_error(stream, 502, "Bad Gateway").await?;
            return Ok(());
        }
    };

    let mut response = format!("{status_line}\r\n");
    for (name, value) in filter_response_headers(header_block) {
        let lower = name.to_lowercase();
        if lower == "transfer-encoding" {
            continue;
        }
        response.push_str(&format!("{name}: {value}\r\n"));
    }
    response.push_str(&format!("Content-Length: {}\r\n\r\n", rewritten_body.len()));

    // Step 9: the audit record. Built BEFORE the client write from the
    // already-rewritten (phantom) values at each rewritten path; it never
    // touches unrewritten data, so it can never surface a real token.
    let phantom_ids: Vec<String> = rewritten_paths
        .iter()
        .filter_map(|path| read_capture_body_path(&body, path))
        .map(str::to_string)
        .collect();
    let capture_context = nono::undo::CaptureAuditContext {
        route_id: route_id.to_string(),
        rewritten_fields: rewritten_paths.clone(),
        phantom_ids,
    };

    // Step 10: emit the record, then release to the client, bounded by the
    // exchange deadline (R3-A-WR-03).
    //
    // R5-A-WR-03 / R6-A-WR-01: by now the credential reached the upstream,
    // the upstream answered, and the rewrite minted phantoms and stored the
    // real tokens. The audit is a record that the upstream was contacted,
    // not a delivery receipt, and nothing in it depends on the write. It is
    // therefore emitted BEFORE the release: every outcome of the write
    // (written, client I/O error, exchange deadline, and a cancellation of
    // this future at the write by proxy shutdown) leaves exactly one
    // `log_allowed` with the `capture_context`. The match below only notes
    // the arm (tests) and debug-logs it; every arm returns `Ok(())`.
    //
    // R7-A-WR-01: the guard held this exchange's record since before the
    // upstream write; it is disarmed here, immediately before the full
    // record replaces it, so the exchange records once.
    guard.disarm();
    audit::log_allowed(
        audit_log,
        audit::ProxyMode::Reverse,
        &audit::EventContext {
            route_id: Some(route_id),
            capture_context: Some(capture_context),
            ..Default::default()
        },
        route_id,
        0,
        "",
    );

    let release = async {
        stream.write_all(response.as_bytes()).await?;
        stream.write_all(&rewritten_body).await?;
        stream.flush().await
    };
    match tokio::time::timeout_at(bounds.deadline, release).await {
        Ok(Ok(())) => note_client_write_arm(ClientWriteArm::Written),
        Ok(Err(e)) => {
            note_client_write_arm(ClientWriteArm::IoError);
            debug!(
                "OAuth capture: client write failed for route '{route_id}': {:?}",
                e.kind()
            );
        }
        Err(_) => {
            note_client_write_arm(ClientWriteArm::Deadline);
            debug!("OAuth capture: client write hit the overall bound for route '{route_id}'");
        }
    }

    Ok(())
}

/// Shared capture-dispatch guard used by relay sites 2 and 3
/// (`handle_spiffe_route` / `handle_spiffe_assertion_credential`, Plan
/// 114-06, T-114-18): when `capture` is `Some`, forwards to
/// `relay_response_with_capture` and returns its result — the caller MUST
/// `return` this immediately, mirroring site 1's own unconditional `return`
/// in `handle_reverse_proxy` so a capture-declared route can never fall
/// through into that site's own unbuffered streaming relay loop (D-06).
/// Returns `None` when `capture` is `None`, telling the caller to proceed
/// to its own streaming loop unchanged.
///
/// Extracted into its own function — rather than 3 independent copies of
/// site 1's inline `if let` — specifically so sites 2/3's wiring is
/// directly testable. `ManagedUpstreamAuth`/`SpiffeAssertionTokenCache`
/// have no test-only constructor that bypasses a live SPIRE Workload API
/// connection (Plans 113-03/04/05's documented constraint — see this
/// file's `spiffe_route_denies_missing_session_token_before_credential_acquisition`
/// test's own doc comment for the same constraint applied to auth-gate
/// testing), so `handle_spiffe_route`/`handle_spiffe_assertion_credential`
/// cannot be driven end-to-end in a unit test. This function takes only
/// the parameters available at the exact point each site calls it —
/// none of which require credential acquisition or an upstream
/// connection — so the literal call each site makes in production is
/// independently, directly testable (see
/// `capture_rewrites_via_spiffe_route_site` and
/// `capture_rewrites_via_spiffe_assertion_site`).
#[allow(clippy::too_many_arguments)]
async fn relay_capture_if_declared<R: AsyncRead + Unpin, F: FnOnce(u16)>(
    tls_stream: &mut R,
    stream: &mut TcpStream,
    capture: Option<&crate::config::CaptureConfig>,
    capture_store: &crate::capture::CapturePhantomStore,
    route_id: &str,
    audit_log: Option<&audit::SharedAuditLog>,
    bounds: ExchangeBounds,
    guard: &mut AuditOnDrop<F>,
) -> Option<Result<()>> {
    let capture = capture?;
    Some(
        relay_response_with_capture(
            tls_stream,
            stream,
            capture,
            capture_store,
            route_id,
            audit_log,
            bounds,
            guard,
        )
        .await,
    )
}

/// Request-side mirror of [`relay_response_with_capture`]'s response
/// rewrite (SEC-02, D-02r): resolves any previously-minted phantom found
/// at a `capture.request_nonce_fields` dot-path in `body` back to its real
/// captured value via [`crate::capture::resolve_request_nonce_fields`],
/// before the request is forwarded to upstream. This is the mint-to-resolve
/// loop's production call site — before this function was wired into
/// `handle_reverse_proxy`, `CapturePhantomStore::resolve()` had no caller
/// outside `capture.rs`'s own tests, so a phantom handed to the sandboxed
/// client could never actually be redeemed (T-114-19b, plan-checker
/// blocker).
///
/// Returns `body` UNCHANGED (byte-for-byte) when `capture` is `None`, when
/// `capture.request_nonce_fields` is empty, or when `body` is not valid
/// JSON. This is the safe structural default: a capture-declared route
/// with no configured nonce fields is unaffected, and a malformed body is
/// forwarded as-is — matching the fork's existing behavior for every other
/// route, never a panic, never a dropped request. Also returns `body`
/// unchanged (skipping a needless re-serialize round-trip that could
/// reformat whitespace/field-order) when
/// `resolve_request_nonce_fields` resolves nothing.
///
/// # Fails closed on SUBSTITUTION, not on the request
///
/// An unresolved or unadmitted phantom is left UNCHANGED in the forwarded
/// body — never replaced by a real token for the wrong consumer. The
/// request still reaches upstream carrying the unresolved phantom, which
/// upstream rejects as an invalid credential — a functional no-op, not a
/// security gap. The phantom is shape-only (`alg: none` for JWT-shaped
/// phantoms) and was already exposed to this same consumer in the
/// response that minted it, so forwarding it leaks nothing new. See
/// `capture_egress_never_substitutes_real_token_for_unadmitted_consumer`
/// — do not read this as "the request is denied."
///
/// No call in this function's path ever logs, audits, or otherwise
/// records the real resolved value.
///
/// R4-A-WR-03: the result is a `Zeroizing` buffer at its exact size in every
/// arm. A resolved body is serialized by `json_to_vec_zeroizing` (never a
/// growing plain buffer) from a value held in `ZeroizeOnDropJson`; the caller
/// writes it upstream as-is and takes `Content-Length` from its length.
fn resolve_capture_request_body(
    body: &[u8],
    capture: Option<&crate::config::CaptureConfig>,
    capture_store: &crate::capture::CapturePhantomStore,
    consumer: &str,
) -> Zeroizing<Vec<u8>> {
    let Some(capture) = capture else {
        return zeroizing_copy(body);
    };
    if capture.request_nonce_fields.is_empty() {
        return zeroizing_copy(body);
    }
    let Ok(parsed) = serde_json::from_slice::<Value>(body) else {
        return zeroizing_copy(body);
    };
    // R4-A-WR-03: once resolved, the value holds the real secret. The guard
    // zeroizes it on every exit; the resolved bytes are serialized into an
    // exact-size zeroizing buffer, never a growing plain one.
    let mut value = crate::capture::ZeroizeOnDropJson::new(parsed);
    let resolved_count = crate::capture::resolve_request_nonce_fields(
        &mut value,
        &capture.request_nonce_fields,
        capture_store,
        consumer,
    );
    if resolved_count == 0 {
        return zeroizing_copy(body);
    }
    crate::capture::json_to_vec_zeroizing(&value).unwrap_or_else(|_| zeroizing_copy(body))
}

/// An exact-size zeroizing copy of a request body that was not resolved
/// (it carries phantoms at most, never a real captured token), so every
/// arm of [`resolve_capture_request_body`] returns the same zeroizing type.
fn zeroizing_copy(bytes: &[u8]) -> Zeroizing<Vec<u8>> {
    Zeroizing::new(bytes.to_vec())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod capture_relay_tests {
    use super::*;

    #[test]
    fn capture_find_header_end_locates_boundary() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"a\":1}";
        let pos = find_header_end(raw).expect("boundary must be found");
        assert_eq!(&raw[pos..pos + 4], b"\r\n\r\n");
    }

    #[test]
    fn capture_find_header_end_none_when_headers_incomplete() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n";
        assert!(find_header_end(raw).is_none());
    }

    #[test]
    fn capture_decode_chunked_body_reassembles_two_chunks() {
        let chunked = b"5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        let decoded = decode_chunked_body(chunked).expect("well-formed chunked body must decode");
        assert_eq!(decoded.as_slice(), b"hello world");
    }

    #[test]
    fn capture_decode_chunked_body_fails_closed_on_non_hex_chunk_size() {
        let chunked = b"zz\r\nhello\r\n0\r\n\r\n";
        assert!(decode_chunked_body(chunked).is_err());
    }

    #[test]
    fn capture_decode_chunked_body_fails_closed_on_missing_terminating_crlf() {
        // Chunk announces 5 bytes but the data + terminator are truncated —
        // must error, never panic on out-of-bounds indexing.
        let chunked = b"5\r\nhel";
        assert!(decode_chunked_body(chunked).is_err());
    }

    #[test]
    fn capture_decode_chunked_body_fails_closed_on_chunk_size_overflow() {
        let chunked = b"ffffffffffffffff\r\nhello\r\n0\r\n\r\n";
        assert!(decode_chunked_body(chunked).is_err());
    }

    /// The decoder before R4-A-WR-03 (one growing pass), kept verbatim as
    /// the reference for `decode_chunked_zeroizing_capacity_exact`.
    fn decode_chunked_body_previous(body: &[u8]) -> Result<Vec<u8>> {
        let mut pos = 0usize;
        let mut out = Vec::new();
        loop {
            let Some(line_end_rel) = body
                .get(pos..)
                .and_then(|rest| rest.windows(2).position(|w| w == b"\r\n"))
            else {
                return Err(ProxyError::HttpParse(
                    "malformed chunked response: missing chunk-size line terminator".to_string(),
                ));
            };
            let line_end = pos + line_end_rel;
            let line_len = line_end.saturating_sub(pos);
            let size_hex = std::str::from_utf8(&body[pos..line_end])
                .map_err(|_| {
                    ProxyError::HttpParse(format!(
                        "malformed chunked response: chunk-size line at byte offset {pos} \
                         ({line_len} bytes) is not valid UTF-8; value redacted"
                    ))
                })?
                .split(';')
                .next()
                .unwrap_or("")
                .trim();
            let size = usize::from_str_radix(size_hex, 16).map_err(|_| {
                ProxyError::HttpParse(format!(
                    "malformed chunked response: chunk-size line at byte offset {pos} \
                     ({line_len} bytes) is not a valid hex chunk size; value redacted"
                ))
            })?;
            pos = line_end + 2;
            if size == 0 {
                break;
            }
            let end = pos.checked_add(size).ok_or_else(|| {
                ProxyError::HttpParse("malformed chunked response: chunk size overflow".to_string())
            })?;
            let end_plus_crlf = end.checked_add(2).ok_or_else(|| {
                ProxyError::HttpParse("malformed chunked response: chunk size overflow".to_string())
            })?;
            if end_plus_crlf > body.len() || &body[end..end_plus_crlf] != b"\r\n" {
                return Err(ProxyError::HttpParse(
                    "malformed chunked response: missing terminating CRLF after chunk data"
                        .to_string(),
                ));
            }
            out.extend_from_slice(&body[pos..end]);
            pos = end_plus_crlf;
        }
        Ok(out)
    }

    /// Chunked encoding of `sizes` (chunk i filled with byte `b'a' + i % 26`),
    /// with an optional chunk extension on every size line.
    fn chunked_of(sizes: &[usize], ext: &str) -> Vec<u8> {
        let mut out = Vec::new();
        for (i, n) in sizes.iter().enumerate() {
            out.extend_from_slice(format!("{n:x}{ext}\r\n").as_bytes());
            let fill = b'a' + u8::try_from(i % 26).unwrap();
            out.extend(std::iter::repeat_n(fill, *n));
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(b"0\r\n\r\n");
        out
    }

    #[test]
    fn decode_chunked_zeroizing_capacity_exact() {
        let layouts: Vec<(&str, Vec<u8>)> = vec![
            ("one chunk", chunked_of(&[5], "")),
            ("two chunks", chunked_of(&[5, 6], "")),
            ("many small chunks", chunked_of(&[1; 50], "")),
            ("chunk extension", chunked_of(&[5, 3], ";x=y")),
            ("size 1", chunked_of(&[1], "")),
            ("size 255", chunked_of(&[255], "")),
            ("size 4096", chunked_of(&[4096], "")),
            ("size 70000", chunked_of(&[70000], "")),
            ("zero-length body", chunked_of(&[], "")),
            ("mixed sizes", chunked_of(&[3, 300, 7, 4096, 1], "")),
            ("ten 255-byte chunks", chunked_of(&[255; 10], "")),
            (
                "upper-case hex",
                b"1A\r\nabcdefghijklmnopqrstuvwxyz\r\n0\r\n\r\n".to_vec(),
            ),
            ("padded size", b" 5 \r\nhello\r\n0\r\n\r\n".to_vec()),
            (
                "trailer after last chunk",
                b"5\r\nhello\r\n0\r\nX-T: y\r\n\r\n".to_vec(),
            ),
        ];
        assert!(layouts.len() >= 12);
        for (name, body) in &layouts {
            let got = decode_chunked_body(body).unwrap();
            let want = decode_chunked_body_previous(body).unwrap();
            assert_eq!(got.as_slice(), want.as_slice(), "{name}: bytes differ");
            assert_eq!(got.capacity(), got.len(), "{name}: not exact-size");
        }
        let malformed: Vec<(&str, Vec<u8>)> = vec![
            ("non-hex size", b"zz\r\nhello\r\n0\r\n\r\n".to_vec()),
            ("truncated data", b"5\r\nhel".to_vec()),
            (
                "size overflow",
                b"ffffffffffffffff\r\nhello\r\n0\r\n\r\n".to_vec(),
            ),
            (
                "size too long",
                b"fffffffffffffffff\r\nhello\r\n0\r\n\r\n".to_vec(),
            ),
            ("no line terminator", b"5".to_vec()),
            (
                "non-UTF-8 size line",
                b"\xff\r\nhello\r\n0\r\n\r\n".to_vec(),
            ),
            ("bad CRLF after data", b"5\r\nhelloXX0\r\n\r\n".to_vec()),
            ("missing last chunk", chunked_of(&[5], "")[..10].to_vec()),
        ];
        for (name, body) in &malformed {
            let got = decode_chunked_body(body).unwrap_err().to_string();
            let want = decode_chunked_body_previous(body).unwrap_err().to_string();
            assert_eq!(got, want, "{name}: error text changed");
        }
    }

    #[test]
    fn capture_parse_response_headers_detects_chunked() {
        let headers = parse_capture_response_headers(b"Transfer-Encoding: chunked\r\n");
        assert!(headers.chunked);
        assert!(!headers.content_encoded);
    }

    /// Proves detection is UNCONDITIONAL of status code (Pitfall 2 /
    /// `3c59c62e`): this function has no status parameter at all, so a
    /// caller cannot narrow the check to only 2xx responses the way
    /// upstream's own pre-`3c59c62e` code did.
    #[test]
    fn capture_parse_response_headers_detects_content_encoding_regardless_of_status() {
        let headers_2xx = parse_capture_response_headers(b"Content-Encoding: gzip\r\n");
        assert!(headers_2xx.content_encoded);
        let headers_non_2xx_shaped_headers =
            parse_capture_response_headers(b"content-encoding: br\r\n");
        assert!(headers_non_2xx_shaped_headers.content_encoded);
    }

    #[test]
    fn capture_parse_response_headers_ignores_empty_content_encoding() {
        let headers = parse_capture_response_headers(b"Content-Encoding: \r\n");
        assert!(!headers.content_encoded);
    }

    #[tokio::test]
    async fn capture_read_capped_response_denies_when_cap_exceeded_with_no_content_length() {
        let (mut client, mut server) = tokio::io::duplex(4096);
        let cap = 16usize;
        let body = b"this response body is definitely longer than sixteen bytes and carries \
                      no Content-Length header at all";
        let write_task = tokio::spawn(async move {
            client.write_all(body).await.unwrap();
            // Close the write half to simulate connection-close-delimited framing.
            drop(client);
        });
        let result =
            read_capped_response(&mut server, cap, Duration::from_secs(5), far_deadline()).await;
        assert!(
            result.is_err(),
            "response exceeding the cap with no Content-Length must be denied, not released"
        );
        write_task.await.unwrap();
    }

    #[tokio::test]
    async fn capture_read_capped_response_succeeds_within_cap() {
        let (mut client, mut server) = tokio::io::duplex(4096);
        let write_task = tokio::spawn(async move {
            client.write_all(b"short body").await.unwrap();
            drop(client);
        });
        let result =
            read_capped_response(&mut server, 4096, Duration::from_secs(5), far_deadline()).await;
        assert_eq!(
            result.expect("within-cap read must succeed").as_slice(),
            b"short body"
        );
        write_task.await.unwrap();
    }

    #[tokio::test]
    async fn capture_read_capped_response_denies_on_timeout() {
        // Never write anything and never close — read_capped_response must
        // deny via the timeout branch rather than hang forever.
        let (client, mut server) = tokio::io::duplex(64);
        let result =
            read_capped_response(&mut server, 4096, Duration::from_millis(20), far_deadline())
                .await;
        assert!(
            result.is_err(),
            "a stalled upstream must be denied via timeout, not hung on forever"
        );
        drop(client);
    }

    // ========================================================================
    // relay_response_with_capture end-to-end behavior tests (Task 3). These
    // are the plan's 4 required VALIDATION.md behaviors, driven through the
    // real dispatch function with an in-memory `tokio::io::duplex()` pair
    // standing in for the upstream `tls_stream` (see `read_capped_response`'s
    // doc comment for why: no TLS-server test fixture exists anywhere in
    // this crate) and a real loopback `TcpStream` pair for the client-facing
    // `stream` (mirroring the pattern this file's pre-existing
    // `handle_reverse_proxy` tests already use for that side).
    // ========================================================================

    use tokio::net::TcpListener;

    fn capture_config_with_field(path: &str) -> crate::config::CaptureConfig {
        capture_config_with_field_and_cap(path, None)
    }

    fn capture_config_with_field_and_cap(
        path: &str,
        max_response_bytes: Option<usize>,
    ) -> crate::config::CaptureConfig {
        crate::config::CaptureConfig {
            response_fields: vec![crate::config::CaptureResponseField {
                path: path.to_string(),
                kind: crate::config::CaptureResponseFieldKind::Opaque,
            }],
            request_nonce_fields: vec![],
            max_response_bytes,
        }
    }

    /// A real loopback `TcpStream` pair standing in for the client-facing
    /// `stream` parameter — `relay_response_with_capture` requires a
    /// concrete `&mut TcpStream` there (only the upstream side is
    /// genericized), so this mirrors the exact pattern this file's
    /// pre-existing `handle_reverse_proxy` tests already use.
    async fn client_stream_pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (connect_result, accept_result) =
            tokio::join!(TcpStream::connect(addr), listener.accept());
        (connect_result.unwrap(), accept_result.unwrap().0)
    }

    /// Drive `relay_response_with_capture` with `upstream_response_bytes`
    /// as the raw bytes an upstream would have sent, returning everything
    /// written to the client-facing side. Shuts down the server-side
    /// stream's write half after the relay function returns so the
    /// client's `read_to_end` observes EOF instead of hanging.
    /// R7-A-WR-01: the exchange guard a capture caller builds before its
    /// upstream write, recording the production capture-guard shape (an
    /// allow with the route id and no `capture_context`) into `audit_log`.
    /// The relay disarms it on every deny and before its full record.
    pub(super) fn test_capture_guard<'a>(
        audit_log: Option<&'a audit::SharedAuditLog>,
        route_id: &'a str,
    ) -> AuditOnDrop<impl FnOnce(u16) + 'a> {
        AuditOnDrop::new(move |_status_code| {
            audit::log_allowed(
                audit_log,
                audit::ProxyMode::Reverse,
                &audit::EventContext {
                    route_id: Some(route_id),
                    capture_context: None,
                    ..Default::default()
                },
                route_id,
                0,
                "",
            );
        })
    }

    async fn run_relay_with_capture(
        upstream_response_bytes: &'static [u8],
        capture: &crate::config::CaptureConfig,
        store: &crate::capture::CapturePhantomStore,
        route_id: &str,
    ) -> (Result<()>, Vec<u8>) {
        run_relay_with_capture_audited(upstream_response_bytes, capture, store, route_id, None)
            .await
    }

    /// `run_relay_with_capture` with an optional in-memory audit log, so a
    /// test can assert on what the relay actually WROTE to the audit
    /// ledger — not just on what it wrote to the client (CR-01,
    /// 114-REVIEW.md: the leak was in the audit record, which every
    /// pre-existing relay test passed `None` for and therefore could not
    /// see).
    async fn run_relay_with_capture_audited(
        upstream_response_bytes: &'static [u8],
        capture: &crate::config::CaptureConfig,
        store: &crate::capture::CapturePhantomStore,
        route_id: &str,
        audit_log: Option<&audit::SharedAuditLog>,
    ) -> (Result<()>, Vec<u8>) {
        let (mut upstream_client, mut upstream_server) = tokio::io::duplex(1 << 20);
        let (mut client_stream, mut server_stream) = client_stream_pair().await;

        let upstream_write = async move {
            upstream_client
                .write_all(upstream_response_bytes)
                .await
                .unwrap();
            drop(upstream_client);
        };

        let relay = async {
            let result = relay_response_with_capture(
                &mut upstream_server,
                &mut server_stream,
                capture,
                store,
                route_id,
                audit_log,
                test_bounds(),
                &mut test_capture_guard(audit_log, route_id),
            )
            .await;
            // Close the write half so the client's read_to_end below sees
            // EOF instead of hanging (server_stream itself stays alive
            // until this async block's scope ends, so it never
            // auto-closes on its own).
            let _ = server_stream.shutdown().await;
            result
        };

        let read_client = async {
            let mut buf = Vec::new();
            client_stream.read_to_end(&mut buf).await.unwrap();
            buf
        };

        let (relay_result, received, ()) = tokio::join!(relay, read_client, upstream_write);
        (relay_result, received)
    }

    #[tokio::test]
    async fn capture_rewrites_configured_fields() {
        let capture = capture_config_with_field("access_token");
        let store = crate::capture::CapturePhantomStore::new();
        let body: &'static [u8] =
            br#"{"access_token":"real-secret-token-value","unrelated":"leave-me-alone"}"#;
        let upstream_response: &'static [u8] = Box::leak(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                body.len(),
                std::str::from_utf8(body).unwrap()
            )
            .into_bytes()
            .into_boxed_slice(),
        );

        let (relay_result, received) =
            run_relay_with_capture(upstream_response, &capture, &store, "testroute").await;
        relay_result.expect("relay must succeed for a well-formed, fully-configured response");

        let received_str = String::from_utf8(received).expect("response must be valid UTF-8");
        assert!(
            received_str.starts_with("HTTP/1.1 200"),
            "expected 200 OK to be forwarded; got: {received_str}"
        );
        assert!(
            !received_str.contains("real-secret-token-value"),
            "the real token must never reach the client; got: {received_str}"
        );
        assert!(
            received_str.contains("leave-me-alone"),
            "an unrelated field must be forwarded unchanged; got: {received_str}"
        );
        assert!(
            received_str.to_lowercase().contains("content-length:"),
            "Content-Length must be present and recomputed for the rewritten body; got: {received_str}"
        );
    }

    fn leak_response(head: &str, body: &[u8]) -> &'static [u8] {
        let mut out = head.as_bytes().to_vec();
        out.extend_from_slice(body);
        Box::leak(out.into_boxed_slice())
    }

    fn json_walks() -> usize {
        crate::capture::JSON_ZEROIZE_WALKS.with(std::cell::Cell::get)
    }

    /// R4-A-WR-03: the capture relay parses the body from the zeroizing read
    /// buffer (identity) or the zeroizing decode (chunked), holds the parsed
    /// value in a `ZeroizeOnDropJson`, and the guard runs exactly once per
    /// parsed response, on the success path and on the deny paths. The
    /// forwarded bytes are unchanged in shape: phantoms in, real token only
    /// in the store.
    #[tokio::test]
    async fn capture_relay_no_plain_body_copy() {
        let body: &[u8] = br#"{"access_token":"real-secret-token-value","unrelated":"keep"}"#;
        let identity = leak_response(
            &format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                body.len()
            ),
            body,
        );
        let mut chunked_body = Vec::new();
        chunked_body.extend_from_slice(format!("{:x}\r\n", 20).as_bytes());
        chunked_body.extend_from_slice(&body[..20]);
        chunked_body.extend_from_slice(format!("\r\n{:x}\r\n", body.len() - 20).as_bytes());
        chunked_body.extend_from_slice(&body[20..]);
        chunked_body.extend_from_slice(b"\r\n0\r\n\r\n");
        let chunked = leak_response(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n",
            &chunked_body,
        );
        for (name, upstream) in [("identity", identity), ("chunked", chunked)] {
            let capture = capture_config_with_field("access_token");
            let store = crate::capture::CapturePhantomStore::new();
            let before = json_walks();
            let (result, received) =
                run_relay_with_capture(upstream, &capture, &store, "testroute").await;
            result.unwrap();
            assert_eq!(json_walks() - before, 1, "{name}: the guard must run once");
            let text = String::from_utf8(received).unwrap();
            assert!(text.starts_with("HTTP/1.1 200"), "{name}: {text}");
            assert!(!text.contains("real-secret-token-value"), "{name}: {text}");
            assert!(
                !text.to_ascii_lowercase().contains("transfer-encoding"),
                "{name}: {text}"
            );
            let (_, forwarded) = text.split_once("\r\n\r\n").unwrap();
            let v: Value = serde_json::from_str(forwarded).unwrap();
            assert_eq!(v["unrelated"], serde_json::json!("keep"), "{name}");
            let phantom = v["access_token"].as_str().unwrap();
            let real = store.resolve(phantom, "testroute").unwrap();
            assert_eq!(real.as_slice(), b"real-secret-token-value", "{name}");
        }

        // Deny path after parsing: an unconfigured token field. The guard
        // still runs once.
        let capture = crate::config::CaptureConfig {
            response_fields: vec![],
            request_nonce_fields: vec![],
            max_response_bytes: None,
        };
        let store = crate::capture::CapturePhantomStore::new();
        let before = json_walks();
        let (result, received) =
            run_relay_with_capture(identity, &capture, &store, "testroute").await;
        result.unwrap();
        assert_eq!(
            json_walks() - before,
            1,
            "backstop deny: the guard must run"
        );
        assert!(String::from_utf8(received)
            .unwrap()
            .starts_with("HTTP/1.1 502"));

        // Deny paths that fail before any value is built: "not json" fails
        // at its first literal (no string was allocated) and the bad chunked
        // body fails at decode, so there is no value to zeroize (the bytes
        // are in the zeroizing read buffer). A body that IS parsed and then
        // fails (trailing data, a later entry) is zeroized: see
        // capture_relay_trailing_data_zeroized.
        let not_json = leak_response("HTTP/1.1 200 OK\r\nContent-Length: 8\r\n\r\n", b"not json");
        let bad_chunks = leak_response(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n",
            b"zz\r\nhello\r\n0\r\n\r\n",
        );
        for (name, upstream) in [("unparseable", not_json), ("bad chunked", bad_chunks)] {
            let capture = capture_config_with_field("access_token");
            let store = crate::capture::CapturePhantomStore::new();
            let before = json_walks();
            let (result, received) =
                run_relay_with_capture(upstream, &capture, &store, "testroute").await;
            result.unwrap();
            assert_eq!(json_walks() - before, 0, "{name}");
            assert!(
                String::from_utf8(received)
                    .unwrap()
                    .starts_with("HTTP/1.1 502"),
                "{name}"
            );
        }
    }

    /// R5-A-WR-01: a valid token body followed by one trailing byte IS
    /// parsed in full before the trailing-data check fails. The relay denies
    /// once with a 502, and the parsed value is zeroized (the walk hook runs)
    /// instead of being dropped unzeroed inside serde_json.
    #[tokio::test]
    async fn capture_relay_trailing_data_zeroized() {
        let body: &[u8] = b"{\"access_token\":\"real-secret-token-value\",\"expires_in\":3600}\0";
        let upstream = leak_response(
            &format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                body.len()
            ),
            body,
        );
        let capture = capture_config_with_field("access_token");
        let store = crate::capture::CapturePhantomStore::new();
        let audit_log: audit::SharedAuditLog =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let before = json_walks();
        let (result, received) = run_relay_with_capture_audited(
            upstream,
            &capture,
            &store,
            "testroute",
            Some(&audit_log),
        )
        .await;
        result.unwrap();
        assert!(
            json_walks() - before >= 1,
            "the parsed value must be zeroized on the trailing-data deny"
        );
        let text = String::from_utf8(received).unwrap();
        assert!(text.starts_with("HTTP/1.1 502"), "{text}");
        assert!(!text.contains("real-secret-token-value"), "{text}");
        let events = audit::drain_audit_events(&audit_log);
        assert_eq!(events.len(), 1, "exactly one denial: {events:?}");
        let reason = events[0].reason.clone().unwrap_or_default();
        assert!(reason.contains("is not parseable JSON"), "{reason}");
        assert!(!reason.contains("real-secret-token-value"), "{reason}");
    }

    fn client_write_arms() -> [usize; 3] {
        super::CAPTURE_CLIENT_WRITE_ARM.with(std::cell::Cell::get)
    }

    /// A token response whose body carries `pad_len` bytes of padding in a
    /// non-token field, so the rewritten body spans many TCP segments.
    fn padded_token_response(pad_len: usize) -> &'static [u8] {
        let body = format!(
            "{{\"access_token\":\"real-secret-token-value\",\"pad\":\"{}\"}}",
            "p".repeat(pad_len)
        );
        leak_response(
            &format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                body.len()
            ),
            body.as_bytes(),
        )
    }

    /// Exactly one audit event: an allow carrying the route's
    /// `capture_context` with a phantom for `access_token`, and no real
    /// token anywhere in the record.
    fn assert_single_capture_allow(audit_log: &audit::SharedAuditLog) {
        let events = audit::drain_audit_events(audit_log);
        assert_eq!(events.len(), 1, "exactly one audit event: {events:?}");
        let ev = &events[0];
        assert!(
            matches!(ev.decision, nono::undo::NetworkAuditDecision::Allow),
            "{ev:?}"
        );
        let ctx = ev
            .capture_context
            .as_ref()
            .expect("the allow event carries the capture_context");
        assert_eq!(ctx.route_id, "testroute");
        assert_eq!(ctx.rewritten_fields, vec!["access_token".to_string()]);
        assert_eq!(ctx.phantom_ids.len(), 1, "{ctx:?}");
        assert!(!ctx.phantom_ids[0].is_empty());
        let record = format!("{ev:?}");
        assert!(
            !record.contains("real-secret-token-value"),
            "the audit record must hold no real token: {record}"
        );
    }

    /// R5-A-WR-03: a client that resets the connection after the upstream
    /// answered still leaves exactly one audit record of the exchange (the
    /// credential was used and a token captured). The reset is forced: the
    /// client peer closes with `SO_LINGER(0)` (RST) before the relay writes,
    /// and the rewritten body (~128 KiB) spans many segments, so the write
    /// fails with an I/O error. The per-arm counter proves the IoError arm ran.
    #[tokio::test]
    async fn capture_relay_client_reset_audited_once() {
        let upstream_bytes = padded_token_response(128 * 1024);
        let capture = capture_config_with_field("access_token");
        let store = crate::capture::CapturePhantomStore::new();
        let audit_log: audit::SharedAuditLog =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));

        let (client_stream, mut server_stream) = client_stream_pair().await;
        client_stream.set_zero_linger().unwrap();
        drop(client_stream);
        // Let the RST reach the relay-side socket before the relay writes.
        tokio::time::sleep(Duration::from_millis(100)).await;

        let (mut upstream_client, mut upstream_server) = tokio::io::duplex(1 << 20);
        upstream_client.write_all(upstream_bytes).await.unwrap();
        drop(upstream_client);

        let before = client_write_arms();
        let result = tokio::time::timeout(
            Duration::from_secs(10),
            relay_response_with_capture(
                &mut upstream_server,
                &mut server_stream,
                &capture,
                &store,
                "testroute",
                Some(&audit_log),
                test_bounds(),
                &mut test_capture_guard(Some(&audit_log), "testroute"),
            ),
        )
        .await
        .expect("the relay must end on the client reset");
        let after = client_write_arms();
        assert_eq!(
            [
                after[0] - before[0],
                after[1] - before[1],
                after[2] - before[2]
            ],
            [0, 1, 0],
            "the IoError arm must be the one that ran ([Written, IoError, Deadline])"
        );
        // The audit is the property; it is checked before the return value.
        assert_single_capture_allow(&audit_log);
        assert!(
            result.is_ok(),
            "a client write error returns Ok: {result:?}"
        );
    }

    /// R5-A-WR-03: a client that stops reading until the exchange deadline
    /// still leaves exactly one audit record. The write is made to block:
    /// the relay-side socket's `SO_SNDBUF` and the client's `SO_RCVBUF` are
    /// shrunk to 4 KiB (the values the OS applied are printed), the path is
    /// pre-filled until the relay-side socket stops being writable, the
    /// client never reads, and the rewritten body (~256 KiB) stays under the
    /// route's `max_response_bytes` (set to the 1 MiB ceiling) so the body
    /// is not denied before the write. `timeout_at` polls the write first,
    /// so a write that could complete would take the Written arm; the
    /// per-arm counter rules that out.
    #[tokio::test]
    async fn capture_relay_client_deadline_audited_once() {
        let upstream_bytes = padded_token_response(256 * 1024);
        assert!(upstream_bytes.len() <= crate::config::CAPTURE_MAX_RESPONSE_BYTES_CEILING);
        let capture = capture_config_with_field_and_cap(
            "access_token",
            Some(crate::config::CAPTURE_MAX_RESPONSE_BYTES_CEILING),
        );
        let store = crate::capture::CapturePhantomStore::new();
        let audit_log: audit::SharedAuditLog =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));

        let (client_stream, mut server_stream, info) = super::stalled_client_pair().await;
        eprintln!(
            "capture_relay_client_deadline_audited_once: {info} response={} bytes",
            upstream_bytes.len()
        );

        let (mut upstream_client, mut upstream_server) = tokio::io::duplex(2 << 20);
        upstream_client.write_all(upstream_bytes).await.unwrap();
        drop(upstream_client);

        let bounds = ExchangeBounds {
            idle: Duration::from_secs(60),
            deadline: tokio::time::Instant::now() + Duration::from_millis(500),
        };
        let before = client_write_arms();
        let result = tokio::time::timeout(
            Duration::from_secs(10),
            relay_response_with_capture(
                &mut upstream_server,
                &mut server_stream,
                &capture,
                &store,
                "testroute",
                Some(&audit_log),
                bounds,
                &mut test_capture_guard(Some(&audit_log), "testroute"),
            ),
        )
        .await
        .expect("the relay must end at the exchange deadline");
        let after = client_write_arms();
        assert_eq!(
            [
                after[0] - before[0],
                after[1] - before[1],
                after[2] - before[2]
            ],
            [0, 0, 1],
            "the Deadline arm must be the one that ran ([Written, IoError, Deadline])"
        );
        // The audit is the property; it is checked before the return value.
        assert_single_capture_allow(&audit_log);
        assert!(
            result.is_ok(),
            "a client write deadline returns Ok: {result:?}"
        );
        // The client stayed open, never reading, for the whole exchange.
        drop(client_stream);
    }

    /// R6-A-WR-01: the capture relay against a client that never reads,
    /// raced in `select!` against a shutdown signal, as
    /// `spawn_connection_with` races every handler against
    /// `wait_for_shutdown`. The upstream response is read and rewritten at
    /// once (an in-memory duplex), then the release blocks on the stalled
    /// client, far from its deadline; the shutdown branch wins and drops the
    /// relay future at the write. The arm counter shows that no write arm
    /// ran (the relay was cancelled inside the write, not after it), and the
    /// audit log still holds exactly one allow with the `capture_context`.
    #[tokio::test]
    async fn capture_audit_survives_shutdown() {
        let upstream_bytes = padded_token_response(64 * 1024);
        let capture = capture_config_with_field_and_cap(
            "access_token",
            Some(crate::config::CAPTURE_MAX_RESPONSE_BYTES_CEILING),
        );
        let store = crate::capture::CapturePhantomStore::new();
        let audit_log: audit::SharedAuditLog =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let (client_stream, mut server_stream, info) = super::stalled_client_pair().await;
        eprintln!("capture_audit_survives_shutdown: {info}");
        let (mut upstream_client, mut upstream_server) = tokio::io::duplex(1 << 20);
        upstream_client.write_all(upstream_bytes).await.unwrap();
        drop(upstream_client);

        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
        let fire = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let _ = shutdown_tx.send(());
        });
        let before = client_write_arms();
        let finished = tokio::select! {
            biased;
            // The guard lives in the relay future, as it does in the
            // production handler, so the cancel drops both together.
            r = async {
                let mut guard = test_capture_guard(Some(&audit_log), "testroute");
                relay_response_with_capture(
                    &mut upstream_server,
                    &mut server_stream,
                    &capture,
                    &store,
                    "testroute",
                    Some(&audit_log),
                    test_bounds(),
                    &mut guard,
                )
                .await
            } => Some(r),
            _ = shutdown_rx => None,
        };
        let after = client_write_arms();
        fire.await.unwrap();
        assert!(
            finished.is_none(),
            "non-vacuity: the release must still be blocked when shutdown fires: {finished:?}"
        );
        assert_eq!(
            [
                after[0] - before[0],
                after[1] - before[1],
                after[2] - before[2]
            ],
            [0, 0, 0],
            "no write arm may have run: the relay was cancelled inside the write"
        );
        assert_single_capture_allow(&audit_log);
        drop(client_stream);
    }

    /// R6-A-WR-01 (T-126.1-312): the normal, fully written capture exchange
    /// records exactly once; moving the record before the release must not
    /// add a second one.
    #[tokio::test]
    async fn capture_audit_exactly_once_on_written() {
        let upstream_bytes = padded_token_response(1024);
        let capture = capture_config_with_field("access_token");
        let store = crate::capture::CapturePhantomStore::new();
        let audit_log: audit::SharedAuditLog =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let (mut client_stream, mut server_stream) = client_stream_pair().await;
        let (mut upstream_client, mut upstream_server) = tokio::io::duplex(1 << 20);
        upstream_client.write_all(upstream_bytes).await.unwrap();
        drop(upstream_client);

        let before = client_write_arms();
        let relay = async {
            let r = relay_response_with_capture(
                &mut upstream_server,
                &mut server_stream,
                &capture,
                &store,
                "testroute",
                Some(&audit_log),
                test_bounds(),
                &mut test_capture_guard(Some(&audit_log), "testroute"),
            )
            .await;
            let _ = server_stream.shutdown().await;
            r
        };
        let read_client = async {
            let mut buf = Vec::new();
            client_stream.read_to_end(&mut buf).await.unwrap();
            buf
        };
        let (result, received) = tokio::time::timeout(Duration::from_secs(10), async {
            tokio::join!(relay, read_client)
        })
        .await
        .expect("the written exchange must finish");
        let after = client_write_arms();
        assert_eq!(
            [
                after[0] - before[0],
                after[1] - before[1],
                after[2] - before[2]
            ],
            [1, 0, 0],
            "the Written arm must be the one that ran ([Written, IoError, Deadline])"
        );
        assert!(
            String::from_utf8_lossy(&received).starts_with("HTTP/1.1 200"),
            "non-vacuity: the client received the rewritten response"
        );
        assert_single_capture_allow(&audit_log);
        assert!(result.is_ok(), "{result:?}");
    }

    /// R6-A-WR-01, SPIFFE class (plan check W7): the SPIFFE handlers record
    /// through `audit::log_l7_request` with their `spiffe_context`, now from
    /// inside an `AuditOnDrop` closure. The handlers cannot be driven end to
    /// end here (no SPIRE Workload API, see `relay_capture_if_declared`), so
    /// this test (1) drives the guard and the real `relay_response_streaming`
    /// with `handle_spiffe_route`'s own closure shape (a real
    /// `UpstreamAuthMaterial::spiffe_audit_context()`), cancelled mid-write
    /// against a stalled client, and requires exactly one record carrying
    /// the SPIFFE fields and the status seen; and (2) reads both production
    /// handlers and requires their guard closure to hold `log_l7_request`
    /// with `spiffe_context: Some(` and the guard's status, built before the
    /// relay.
    #[tokio::test]
    async fn spiffe_streaming_audit_keeps_context() {
        let audit_log: audit::SharedAuditLog =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let material = crate::auth::UpstreamAuthMaterial::BearerToken {
            header: "Authorization".to_string(),
            token: Zeroizing::new("not-a-jwt".to_string()),
            workload_spiffe_id: "spiffe://example.org/agent".to_string(),
            credential_format: "Bearer {}".to_string(),
        };
        let (client_stream, mut server_stream, info) = super::stalled_client_pair().await;
        eprintln!("spiffe_streaming_audit_keeps_context: {info}");
        let (mut upstream_client, mut upstream_server) = tokio::io::duplex(1 << 20);
        upstream_client
            .write_all(b"HTTP/1.1 207 Multi-Status\r\nContent-Length: 1000000\r\n\r\n")
            .await
            .unwrap();
        let service = "spiffe-route";
        let method = "GET".to_string();
        let upstream_host = "127.0.0.1".to_string();
        let upstream_port = 443u16;
        let relay = async {
            let mut audit_guard = AuditOnDrop::new(|status_code| {
                audit::log_l7_request(
                    Some(&audit_log),
                    audit::ProxyMode::Reverse,
                    &audit::EventContext {
                        route_id: Some(service),
                        auth_mechanism: Some(
                            nono::undo::NetworkAuditAuthMechanism::SpiffeJwtBearer,
                        ),
                        auth_outcome: Some(nono::undo::NetworkAuditAuthOutcome::Succeeded),
                        managed_credential_active: Some(true),
                        injection_mode: Some(nono::undo::NetworkAuditInjectionMode::SpiffeJwt),
                        spiffe_context: Some(material.spiffe_audit_context()),
                        ..Default::default()
                    },
                    &audit::L7RequestInfo {
                        host: &upstream_host,
                        port: upstream_port,
                        method: &method,
                        path: "/v1/x",
                        status: status_code,
                    },
                );
            });
            relay_response_streaming(
                &mut upstream_server,
                &mut server_stream,
                test_bounds(),
                &mut audit_guard.status,
            )
            .await;
            drop(audit_guard);
        };
        let finished = tokio::select! {
            biased;
            () = relay => true,
            () = tokio::time::sleep(Duration::from_millis(500)) => false,
        };
        assert!(
            !finished,
            "non-vacuity: the relay must be blocked mid-write"
        );
        let events = audit::drain_audit_events(&audit_log);
        assert_eq!(events.len(), 1, "exactly one record: {events:?}");
        let ev = &events[0];
        assert_eq!(ev.status, Some(207), "the status seen at the first chunk");
        assert_eq!(ev.route_id.as_deref(), Some(service));
        let spiffe = ev
            .spiffe_context
            .as_ref()
            .expect("the cancelled SPIFFE record keeps its spiffe_context");
        assert_eq!(spiffe.workload_spiffe_id, "spiffe://example.org/agent");
        assert_eq!(spiffe.trust_domain, "example.org");
        assert_eq!(spiffe.svid_type, "jwt");
        assert_eq!(spiffe.source, "spire-workload-api");
        drop(client_stream);
        drop(upstream_client);

        // (2) The production SPIFFE handlers hold the same shape.
        let prod = super::reverse_close_tests::production_text_of("reverse.rs");
        for handler in [
            "async fn handle_spiffe_route(",
            "async fn handle_spiffe_assertion_credential(",
        ] {
            let body = super::reverse_close_tests::fn_text(&prod, handler);
            let guard_at = body
                .find("let mut audit_guard = AuditOnDrop::new(|status_code| \x7b")
                .unwrap_or_else(|| panic!("{handler} builds no AuditOnDrop guard"));
            let relay_at = body
                .find("relay_response_streaming(&mut tls_stream, stream, exchange, &mut audit_guard.status)")
                .unwrap_or_else(|| panic!("{handler} has no guarded streaming relay"));
            assert!(guard_at < relay_at, "{handler}: guard after the relay");
            let closure = &body[guard_at..relay_at];
            for needle in [
                "audit::log_l7_request(",
                "spiffe_context: Some(",
                "status: status_code,",
            ] {
                assert!(
                    closure.contains(needle),
                    "{handler}: the guard closure lacks `{needle}`"
                );
            }
            assert!(
                !body[relay_at..].contains("audit::log_l7_request("),
                "{handler}: a second record after the relay"
            );
        }
    }

    #[tokio::test]
    async fn capture_fails_closed_on_unrewritten_token_field() {
        // No response_fields configured at all — access_token is an
        // unconfigured token-shaped field and must be denied, never
        // forwarded, by the reject_unrewritten_token_fields backstop.
        let capture = crate::config::CaptureConfig {
            response_fields: vec![],
            request_nonce_fields: vec![],
            max_response_bytes: None,
        };
        let store = crate::capture::CapturePhantomStore::new();
        let body: &'static [u8] = br#"{"access_token":"leaked-real-token"}"#;
        let upstream_response: &'static [u8] = Box::leak(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                body.len(),
                std::str::from_utf8(body).unwrap()
            )
            .into_bytes()
            .into_boxed_slice(),
        );

        let (relay_result, received) =
            run_relay_with_capture(upstream_response, &capture, &store, "testroute").await;
        relay_result.expect("relay must return Ok(()) even on a fail-closed deny");

        let received_str = String::from_utf8(received).expect("response must be valid UTF-8");
        assert!(
            received_str.starts_with("HTTP/1.1 502"),
            "an unconfigured token-shaped field must be denied (502); got: {received_str}"
        );
        assert!(
            !received_str.contains("leaked-real-token"),
            "the real token must never reach the client even in the deny response; got: {received_str}"
        );
    }

    #[tokio::test]
    async fn capture_denies_content_encoded_response() {
        let capture = capture_config_with_field("access_token");
        let store = crate::capture::CapturePhantomStore::new();

        // Proven for BOTH a 2xx and a non-2xx status — unconditional
        // rejection (Pitfall 2 / 3c59c62e), not narrowed to 2xx only.
        for status_line in ["HTTP/1.1 200 OK", "HTTP/1.1 401 Unauthorized"] {
            let upstream_response: &'static [u8] = Box::leak(
                format!(
                    "{status_line}\r\nContent-Encoding: gzip\r\nContent-Length: 5\r\n\r\nabcde"
                )
                .into_bytes()
                .into_boxed_slice(),
            );

            let (relay_result, received) =
                run_relay_with_capture(upstream_response, &capture, &store, "testroute").await;
            relay_result.expect("relay must return Ok(()) even on a fail-closed deny");

            let received_str = String::from_utf8(received).expect("response must be valid UTF-8");
            assert!(
                received_str.starts_with("HTTP/1.1 502"),
                "Content-Encoding must be denied unconditionally of status (status line was \
                 '{status_line}'); got: {received_str}"
            );
        }
    }

    #[tokio::test]
    async fn capture_buffer_cap_exceeded_denies_response() {
        let capture = capture_config_with_field_and_cap("access_token", Some(16));
        let store = crate::capture::CapturePhantomStore::new();
        // No Content-Length header at all — proves the cap is enforced
        // against actual bytes read, not a Content-Length pre-check.
        let upstream_response: &'static [u8] = b"HTTP/1.1 200 OK\r\n\r\n{\"access_token\":\"this body is definitely longer than the sixteen byte cap\"}";

        let (relay_result, received) =
            run_relay_with_capture(upstream_response, &capture, &store, "testroute").await;
        relay_result.expect("relay must return Ok(()) even on a fail-closed deny");

        let received_str = String::from_utf8(received).expect("response must be valid UTF-8");
        assert!(
            received_str.starts_with("HTTP/1.1 502"),
            "a response exceeding the buffer cap must be denied, never released unrewritten; \
             got: {received_str}"
        );
    }

    /// CR-02 regression proof (114-REVIEW.md): the capture relay must
    /// terminate on the response's OWN HTTP framing, NOT on upstream EOF.
    ///
    /// This is the one test in this module that deliberately does NOT close
    /// the upstream write half. Every pre-existing relay test
    /// (`run_relay_with_capture`, `run_relay_capture_if_declared`,
    /// `spawn_hermetic_tls_upstream`, `non_capture_route_still_streams_unbuffered`)
    /// forces EOF with `drop(upstream_client)` / `tls.shutdown()`, so none
    /// of them could fail on the original defect: `read_capped_response`
    /// looped until `Ok(0)` and nothing else terminated it. Every real
    /// OAuth token endpoint (Okta, Auth0, Google, Entra, GitHub) is
    /// HTTP/1.1 with persistent connections, so against a real provider
    /// every capture request blocked for the full `CAPTURE_READ_TIMEOUT`
    /// (30 s) and then returned 502 — the feature did not work at all.
    ///
    /// Both framings are proven: `Content-Length` and chunked's terminal
    /// `0\r\n\r\n`. The whole relay is wrapped in a 5-second timeout, far
    /// below `CAPTURE_READ_TIMEOUT`, so the test fails (rather than hangs)
    /// if framing-based termination regresses.
    #[tokio::test]
    async fn capture_relay_terminates_without_upstream_eof() {
        let json = r#"{"access_token":"real-secret-token-value","unrelated":"keep-me"}"#;
        let content_length_response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            json.len(),
            json
        );
        let chunked_response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
             Transfer-Encoding: chunked\r\n\r\n{:x}\r\n{}\r\n0\r\n\r\n",
            json.len(),
            json
        );

        for (label, upstream_response) in [
            ("content-length", content_length_response),
            ("chunked", chunked_response),
        ] {
            let capture = capture_config_with_field("access_token");
            let store = crate::capture::CapturePhantomStore::new();

            let (mut upstream_client, mut upstream_server) = tokio::io::duplex(1 << 20);
            let (mut client_stream, mut server_stream) = client_stream_pair().await;

            upstream_client
                .write_all(upstream_response.as_bytes())
                .await
                .unwrap();
            // DELIBERATELY NOT dropped/shutdown: `upstream_client` stays
            // alive for the whole test, exactly like a keep-alive HTTP/1.1
            // token endpoint that does not close after responding. This is
            // the entire point of the test.

            let relay = async {
                let result = relay_response_with_capture(
                    &mut upstream_server,
                    &mut server_stream,
                    &capture,
                    &store,
                    "testroute",
                    None,
                    test_bounds(),
                    &mut test_capture_guard(None, "testroute"),
                )
                .await;
                let _ = server_stream.shutdown().await;
                result
            };
            let read_client = async {
                let mut buf = Vec::new();
                client_stream.read_to_end(&mut buf).await.unwrap();
                buf
            };

            let (relay_result, received) = tokio::time::timeout(Duration::from_secs(5), async {
                tokio::join!(relay, read_client)
            })
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "[{label}] the capture relay must terminate on HTTP framing, not on upstream \
                     EOF — it blocked with the upstream connection still open, which is what \
                     every real keep-alive token endpoint does"
                )
            });

            relay_result.expect("relay must succeed for a well-formed, fully-configured response");
            let received_str = String::from_utf8(received).expect("response must be valid UTF-8");
            assert!(
                received_str.starts_with("HTTP/1.1 200"),
                "[{label}] expected the rewritten 200 to be relayed promptly; got: {received_str}"
            );
            assert!(
                !received_str.contains("real-secret-token-value"),
                "[{label}] the real token must never reach the client; got: {received_str}"
            );
            assert!(
                received_str.contains("keep-me"),
                "[{label}] unrelated fields must survive the rewrite; got: {received_str}"
            );

            // Keep the upstream write half alive to the very end of the
            // iteration so nothing can accidentally supply the EOF this
            // test proves is unnecessary.
            drop(upstream_client);
        }
    }

    /// CR-01 regression proof (114-REVIEW.md): NO deny branch of the
    /// enforcement point may put upstream-response-derived bytes into the
    /// operator's log or the persisted audit ledger.
    ///
    /// The original defect: `decode_chunked_body` interpolated the raw
    /// "chunk-size line" into its error, and `relay_response_with_capture`
    /// forwarded that error verbatim into `deny()` -> `warn!` AND
    /// `audit::log_denied` -> `NetworkAuditEvent.reason` -> session
    /// metadata ON DISK. An upstream that declares `Transfer-Encoding:
    /// chunked` but sends an identity JSON body makes the chunk-size line
    /// literally `{"access_token":"<REAL TOKEN>"...`, so a real OAuth token
    /// was written to disk — falsifying D-08, `capture.rs`'s module doc,
    /// and ADR-114 Consequence 2. Because the session audit directory is
    /// readable by the sandboxed child, that is a route for the confined
    /// agent to read the real token back out.
    ///
    /// This drives three distinct deny branches (chunked decode, JSON
    /// parse, fail-closed backstop), each with the token placed exactly
    /// where that branch used to echo it, and asserts the token appears in
    /// NEITHER the bytes sent to the client NOR any audit event's `reason`.
    /// `capture_store_holds_only_in_memory` could not catch this: it
    /// string-scans `capture.rs`, and the write happens in `reverse.rs`.
    #[tokio::test]
    async fn capture_deny_reason_never_contains_response_derived_bytes() {
        const REAL_TOKEN: &str = "REAL-OAUTH-TOKEN-ce7b1a2d-MUST-NEVER-BE-LOGGED";

        // (a) chunked declared, identity body sent -> the whole first line
        //     of the JSON body becomes the "chunk-size line".
        let chunked_lie: &'static [u8] = Box::leak(
            format!(
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n\
                 {{\"access_token\":\"{REAL_TOKEN}\"}}\r\n"
            )
            .into_bytes()
            .into_boxed_slice(),
        );
        // (b) unparseable body -> the serde_json error path.
        let unparseable: &'static [u8] = Box::leak(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n\
                 not-json {{\"access_token\":\"{REAL_TOKEN}\"}}"
            )
            .into_bytes()
            .into_boxed_slice(),
        );
        // (c) the token embedded in an enclosing object KEY, with an
        //     unconfigured token-shaped field inside it -> the fail-closed
        //     backstop's JSON-path echo.
        let token_in_key: &'static [u8] = Box::leak(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n\
                 {{\"{REAL_TOKEN}\":{{\"access_token\":\"nested\"}}}}"
            )
            .into_bytes()
            .into_boxed_slice(),
        );

        let no_fields = crate::config::CaptureConfig {
            response_fields: vec![],
            request_nonce_fields: vec![],
            max_response_bytes: None,
        };
        let with_field = capture_config_with_field("access_token");

        // The expected reason fragment per case is asserted too: it proves
        // each case really reached the deny branch it was constructed for,
        // rather than short-circuiting on some earlier branch and passing
        // the "no token in the reason" assertion vacuously.
        for (label, response, capture, expected_reason) in [
            (
                "chunked-size-line",
                chunked_lie,
                &with_field,
                "chunked response body could not be decoded",
            ),
            (
                "unparseable-json",
                unparseable,
                &with_field,
                "is not parseable JSON",
            ),
            (
                "token-in-json-key",
                token_in_key,
                &no_fields,
                "unconfigured token-shaped field survived rewrite",
            ),
        ] {
            let store = crate::capture::CapturePhantomStore::new();
            let audit_log: audit::SharedAuditLog =
                std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));

            let (relay_result, received) = run_relay_with_capture_audited(
                response,
                capture,
                &store,
                "testroute",
                Some(&audit_log),
            )
            .await;
            relay_result.expect("relay must return Ok(()) even on a fail-closed deny");

            let received_str = String::from_utf8_lossy(&received).to_string();
            assert!(
                received_str.starts_with("HTTP/1.1 502"),
                "[{label}] this case must take a deny branch (502); got: {received_str}"
            );
            assert!(
                !received_str.contains(REAL_TOKEN),
                "[{label}] the real token must never reach the client; got: {received_str}"
            );

            let events = audit::drain_audit_events(&audit_log);
            assert!(
                !events.is_empty(),
                "[{label}] the deny must have produced an audit event to assert on"
            );
            let mut saw_expected_branch = false;
            for event in &events {
                let reason = event.reason.clone().unwrap_or_default();
                assert!(
                    !reason.contains(REAL_TOKEN),
                    "[{label}] the real token must never reach the persisted audit ledger's \
                     `reason` field; got: {reason}"
                );
                if reason.contains(expected_reason) {
                    saw_expected_branch = true;
                }
            }
            assert!(
                saw_expected_branch,
                "[{label}] expected the deny to come from the branch containing \
                 '{expected_reason}', so this case is not passing vacuously; got: {events:?}"
            );
        }
    }

    /// D-06 regression proof: `relay_response_streaming` (the unbuffered
    /// path used when `route.capture` is `None`) forwards bytes verbatim —
    /// no rewrite/buffering processing — proving streaming truly stays the
    /// default now that `relay_response_with_capture` exists as a second
    /// dispatch path.
    #[tokio::test]
    async fn non_capture_route_still_streams_unbuffered() {
        let (mut upstream_client, mut upstream_server) = tokio::io::duplex(1 << 16);
        let (mut client_stream, mut server_stream) = client_stream_pair().await;

        let body = br#"{"access_token":"this field is NOT rewritten on the streaming path"}"#;
        let upstream_response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            body.len(),
            std::str::from_utf8(body).unwrap()
        );

        let upstream_write = async move {
            upstream_client
                .write_all(upstream_response.as_bytes())
                .await
                .unwrap();
            drop(upstream_client);
        };

        let relay = async {
            let mut status = STREAMING_STATUS_UNSEEN;
            relay_response_streaming(
                &mut upstream_server,
                &mut server_stream,
                test_bounds(),
                &mut status,
            )
            .await;
            let _ = server_stream.shutdown().await;
            status
        };

        let read_client = async {
            let mut buf = Vec::new();
            client_stream.read_to_end(&mut buf).await.unwrap();
            buf
        };

        let (status, received, ()) = tokio::join!(relay, read_client, upstream_write);
        assert_eq!(status, 200);
        let received_str = String::from_utf8(received).unwrap();
        // Verbatim passthrough: the real "token" value survives unchanged
        // on the streaming path, unlike the capture path's rewrite.
        assert!(
            received_str.contains("this field is NOT rewritten on the streaming path"),
            "streaming path must forward bytes verbatim, not rewrite them; got: {received_str}"
        );
    }

    // ========================================================================
    // Plan 114-06 — relay sites 2/3 (`handle_spiffe_route` /
    // `handle_spiffe_assertion_credential`) capture-dispatch wiring (T-114-18,
    // WR-13). Both handlers call `relay_capture_if_declared` at the exact
    // point these tests drive — see that function's doc comment for why a
    // full end-to-end drive of either handler is impossible without a live
    // SPIRE Workload API connection.
    // ========================================================================

    /// Drive `relay_capture_if_declared` exactly as `handle_spiffe_route` and
    /// `handle_spiffe_assertion_credential` each call it at their own call
    /// site — proving the function each site actually invokes rewrites the
    /// response when `capture` is configured, independent of
    /// `relay_response_with_capture`'s own already-proven behavior (114-05)
    /// and independent of site 1's `capture_rewrites_configured_fields`.
    async fn run_relay_capture_if_declared(
        upstream_response_bytes: &'static [u8],
        capture: Option<&crate::config::CaptureConfig>,
        store: &crate::capture::CapturePhantomStore,
        route_id: &str,
    ) -> (Option<Result<()>>, Vec<u8>) {
        let (mut upstream_client, mut upstream_server) = tokio::io::duplex(1 << 20);
        let (mut client_stream, mut server_stream) = client_stream_pair().await;

        let upstream_write = async move {
            upstream_client
                .write_all(upstream_response_bytes)
                .await
                .unwrap();
            drop(upstream_client);
        };

        let relay = async {
            let result = relay_capture_if_declared(
                &mut upstream_server,
                &mut server_stream,
                capture,
                store,
                route_id,
                None,
                test_bounds(),
                &mut test_capture_guard(None, route_id),
            )
            .await;
            let _ = server_stream.shutdown().await;
            result
        };

        let read_client = async {
            let mut buf = Vec::new();
            client_stream.read_to_end(&mut buf).await.unwrap();
            buf
        };

        let (relay_result, received, ()) = tokio::join!(relay, read_client, upstream_write);
        (relay_result, received)
    }

    /// Site 2 (`handle_spiffe_route`) proof: a route reachable via the
    /// direct JWT-SVID bearer dispatch path that ALSO declares `capture`
    /// gets its response buffered and rewritten — the real OAuth token
    /// never reaches the sandboxed client, even though request-side auth
    /// for this route is SPIFFE, not the static-credential path site 1
    /// covers.
    #[tokio::test]
    async fn capture_rewrites_via_spiffe_route_site() {
        let capture = capture_config_with_field("access_token");
        let store = crate::capture::CapturePhantomStore::new();
        let body: &'static [u8] =
            br#"{"access_token":"real-secret-token-value-site2","unrelated":"leave-me-alone"}"#;
        let upstream_response: &'static [u8] = Box::leak(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                body.len(),
                std::str::from_utf8(body).unwrap()
            )
            .into_bytes()
            .into_boxed_slice(),
        );

        let (relay_result, received) = run_relay_capture_if_declared(
            upstream_response,
            Some(&capture),
            &store,
            "spiffe-route-svc",
        )
        .await;
        let relay_result = relay_result.expect(
            "relay_capture_if_declared must return Some(..) when capture is configured — this \
             is exactly what handle_spiffe_route's own call site does with \
             route.capture.as_ref()",
        );
        relay_result.expect("relay must succeed for a well-formed, fully-configured response");

        let received_str = String::from_utf8(received).expect("response must be valid UTF-8");
        assert!(
            received_str.starts_with("HTTP/1.1 200"),
            "expected 200 OK to be forwarded; got: {received_str}"
        );
        assert!(
            !received_str.contains("real-secret-token-value-site2"),
            "the real token must never reach the client via the SPIFFE-bearer dispatch path \
             (site 2); got: {received_str}"
        );
        assert!(
            received_str.contains("leave-me-alone"),
            "an unrelated field must be forwarded unchanged; got: {received_str}"
        );
    }

    /// Site 3 (`handle_spiffe_assertion_credential`) proof: a route
    /// reachable via the RFC 7523 jwt-bearer assertion-exchange dispatch
    /// path that ALSO declares `capture` gets its response buffered and
    /// rewritten — independent of sites 1 and 2's tests (different test
    /// function, different route_id, different token value).
    #[tokio::test]
    async fn capture_rewrites_via_spiffe_assertion_site() {
        let capture = capture_config_with_field("access_token");
        let store = crate::capture::CapturePhantomStore::new();
        let body: &'static [u8] =
            br#"{"access_token":"real-secret-token-value-site3","unrelated":"leave-me-alone"}"#;
        let upstream_response: &'static [u8] = Box::leak(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                body.len(),
                std::str::from_utf8(body).unwrap()
            )
            .into_bytes()
            .into_boxed_slice(),
        );

        let (relay_result, received) = run_relay_capture_if_declared(
            upstream_response,
            Some(&capture),
            &store,
            "spiffe-assertion-svc",
        )
        .await;
        let relay_result = relay_result.expect(
            "relay_capture_if_declared must return Some(..) when capture is configured — this \
             is exactly what handle_spiffe_assertion_credential's own call site does with \
             ctx.route_store.get(service).and_then(|r| r.capture.as_ref())",
        );
        relay_result.expect("relay must succeed for a well-formed, fully-configured response");

        let received_str = String::from_utf8(received).expect("response must be valid UTF-8");
        assert!(
            received_str.starts_with("HTTP/1.1 200"),
            "expected 200 OK to be forwarded; got: {received_str}"
        );
        assert!(
            !received_str.contains("real-secret-token-value-site3"),
            "the real token must never reach the client via the SPIFFE-assertion dispatch path \
             (site 3); got: {received_str}"
        );
        assert!(
            received_str.contains("leave-me-alone"),
            "an unrelated field must be forwarded unchanged; got: {received_str}"
        );
    }

    /// Regression guard: `relay_capture_if_declared` returns `None` when the
    /// route/service has no capture config — proving the caller (either
    /// site 2 or site 3) correctly falls through to its own unmodified
    /// streaming loop rather than being silently swallowed by this shared
    /// helper. Mirrors `non_capture_route_still_streams_unbuffered`'s D-06
    /// regression intent at this function's own level.
    #[tokio::test]
    async fn relay_capture_if_declared_returns_none_when_capture_absent() {
        let store = crate::capture::CapturePhantomStore::new();
        let (relay_result, _received) =
            run_relay_capture_if_declared(b"unused", None, &store, "no-capture-svc").await;
        assert!(
            relay_result.is_none(),
            "relay_capture_if_declared must return None when capture is None, so the caller \
             falls through to its own streaming loop unchanged (D-06)"
        );
    }
}

// ============================================================================
// Plan 114-06 Task 3 — mint-to-resolve loop closure
// (`resolve_capture_request_body`, wired into `handle_reverse_proxy`'s real
// outbound request-body path). SEC-02, D-02r, T-114-19b/T-114-19c.
// ============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod capture_egress_tests {
    use super::*;
    use std::collections::HashSet;
    use zeroize::Zeroizing;

    fn capture_with_nonce_field(path: &str) -> crate::config::CaptureConfig {
        crate::config::CaptureConfig {
            response_fields: vec![],
            request_nonce_fields: vec![path.to_string()],
            max_response_bytes: None,
        }
    }

    /// (i) A minted phantom, admitted for `consumer`, resolves to the real
    /// captured token in the request body — the mint-to-resolve loop's
    /// core behavior, exercised via the same pure function
    /// `handle_reverse_proxy` calls in production.
    #[test]
    fn capture_egress_resolves_admitted_phantom_in_request_body() {
        let store = crate::capture::CapturePhantomStore::new();
        let mut admitted = HashSet::new();
        admitted.insert("testservice".to_string());
        let phantom = store
            .mint(Zeroizing::new(b"real-nonce-value".to_vec()), admitted)
            .unwrap();
        let capture = capture_with_nonce_field("code_verifier");
        let body = serde_json::json!({ "code_verifier": phantom, "unrelated": "leave-me-alone" })
            .to_string()
            .into_bytes();

        let resolved = resolve_capture_request_body(&body, Some(&capture), &store, "testservice");
        let resolved_value: Value = serde_json::from_slice(&resolved).unwrap();
        assert_eq!(
            resolved_value["code_verifier"],
            serde_json::json!("real-nonce-value"),
            "an admitted phantom must resolve to the real captured token in the outbound \
             request body"
        );
        assert_eq!(
            resolved_value["unrelated"],
            serde_json::json!("leave-me-alone")
        );
    }

    /// (ii) A phantom minted for a DIFFERENT consumer, or an unknown value,
    /// is left UNCHANGED — never substituted with a real token for an
    /// unauthorized/unknown presenter. This is fail-closed on
    /// SUBSTITUTION, not on the request: the request is still forwarded
    /// (see this function's doc comment); upstream rejects the
    /// still-phantom value as an invalid credential.
    #[test]
    fn capture_egress_never_substitutes_real_token_for_unadmitted_consumer() {
        let store = crate::capture::CapturePhantomStore::new();
        let mut admitted = HashSet::new();
        admitted.insert("testservice".to_string());
        let phantom = store
            .mint(Zeroizing::new(b"real-nonce-value".to_vec()), admitted)
            .unwrap();
        let capture = capture_with_nonce_field("code_verifier");

        // Case A: consumer not admitted for this phantom.
        let body_a = serde_json::json!({ "code_verifier": phantom.clone() })
            .to_string()
            .into_bytes();
        let resolved_a =
            resolve_capture_request_body(&body_a, Some(&capture), &store, "not-admitted");
        let resolved_value_a: Value = serde_json::from_slice(&resolved_a).unwrap();
        assert_eq!(
            resolved_value_a["code_verifier"],
            serde_json::json!(phantom),
            "an unadmitted consumer must never receive the real token — the phantom must be \
             forwarded unchanged"
        );

        // Case B: value is not a known phantom at all.
        let body_b = serde_json::json!({ "code_verifier": "not-a-known-phantom" })
            .to_string()
            .into_bytes();
        let resolved_b =
            resolve_capture_request_body(&body_b, Some(&capture), &store, "testservice");
        let resolved_value_b: Value = serde_json::from_slice(&resolved_b).unwrap();
        assert_eq!(
            resolved_value_b["code_verifier"],
            serde_json::json!("not-a-known-phantom"),
            "an unknown value must never be substituted — forwarded unchanged"
        );
    }

    /// Structural default: `capture: None`, empty `request_nonce_fields`,
    /// and a non-JSON body are all forwarded byte-for-byte unchanged — no
    /// route without configured nonce fields is ever affected, and a
    /// malformed body is never dropped or panicked on.
    #[test]
    fn resolve_capture_request_body_forwards_unchanged_when_not_applicable() {
        let store = crate::capture::CapturePhantomStore::new();
        let capture_no_fields = crate::config::CaptureConfig {
            response_fields: vec![],
            request_nonce_fields: vec![],
            max_response_bytes: None,
        };
        let json_body = br#"{"code_verifier":"whatever"}"#.to_vec();
        assert_eq!(
            *resolve_capture_request_body(&json_body, None, &store, "testservice"),
            json_body,
            "capture: None must forward the body unchanged"
        );
        assert_eq!(
            *resolve_capture_request_body(
                &json_body,
                Some(&capture_no_fields),
                &store,
                "testservice"
            ),
            json_body,
            "empty request_nonce_fields must forward the body unchanged"
        );
        let non_json_body = b"not json at all".to_vec();
        let capture_with_fields = capture_with_nonce_field("code_verifier");
        assert_eq!(
            *resolve_capture_request_body(
                &non_json_body,
                Some(&capture_with_fields),
                &store,
                "testservice"
            ),
            non_json_body,
            "a non-JSON body must be forwarded unchanged, never dropped or panicked on"
        );
    }

    /// R4-A-WR-03: a resolved body is serialized into an exact-size
    /// zeroizing buffer whose bytes equal serde_json's own output; an
    /// unresolved body comes back byte-for-byte, also exact-size.
    #[test]
    fn resolve_capture_request_body_zeroizing() {
        let store = crate::capture::CapturePhantomStore::new();
        let mut admitted = HashSet::new();
        admitted.insert("testservice".to_string());
        let real = "real-nonce-value-".repeat(9);
        let phantom = store
            .mint(Zeroizing::new(real.clone().into_bytes()), admitted)
            .unwrap();
        let capture = capture_with_nonce_field("code_verifier");
        for extra in [
            "",
            "x",
            "a much longer unrelated value to change the size class",
        ] {
            let body = serde_json::json!({
                "code_verifier": phantom,
                "unrelated": extra,
                "n": [1, 2, 3]
            })
            .to_string()
            .into_bytes();
            let resolved =
                resolve_capture_request_body(&body, Some(&capture), &store, "testservice");
            let expected = serde_json::to_vec(&serde_json::json!({
                "code_verifier": real,
                "unrelated": extra,
                "n": [1, 2, 3]
            }))
            .unwrap();
            assert_eq!(resolved.as_slice(), expected.as_slice());
            assert_eq!(resolved.capacity(), resolved.len(), "not exact-size");
        }
        // Unresolved: the original bytes, exact-size.
        let body = br#"{"code_verifier":"not-a-known-phantom"}"#.to_vec();
        let unchanged = resolve_capture_request_body(&body, Some(&capture), &store, "testservice");
        assert_eq!(unchanged.as_slice(), body.as_slice());
        assert_eq!(unchanged.capacity(), unchanged.len());
        let none = resolve_capture_request_body(&body, None, &store, "testservice");
        assert_eq!(none.as_slice(), body.as_slice());
        assert_eq!(none.capacity(), none.len());
    }

    // ========================================================================
    // capture_egress_resolution_reaches_upstream_on_live_dispatch_path — the
    // end-to-end wiring proof. Drives a real request through
    // `handle_reverse_proxy` against a real (self-signed, hermetic) TLS
    // upstream and asserts the bytes upstream actually receives contain the
    // REAL token, not the phantom. The two tests above prove
    // `resolve_capture_request_body` computes correctly in isolation; this
    // is the only test in this file that proves the wired call fires with
    // the correct `route.capture` / `ctx.capture_store` / `consumer`
    // arguments on a live request path — a grep proves only that the call
    // was written.
    //
    // `connect_upstream_tls` is unconditional (every reverse-proxy request,
    // capture or not, dials upstream over real TLS), and no TLS-server test
    // fixture existed anywhere in this crate before this plan
    // (`read_capped_response`'s own doc comment, Plan 114-05, explicitly
    // deferred building one as "new, heavy machinery unrelated to the
    // security property under test" for ITS narrower cap-enforcement
    // proof). This plan's Task 3 is a different, wider claim — that the
    // wiring fires correctly on a live dispatch path — which cannot be
    // proven without one. `rcgen` (already a vetted, already-resolved
    // workspace dependency via `nono-cli`) mints a hermetic self-signed
    // cert entirely in-process; no network access, no filesystem
    // certificate fixtures.
    // ========================================================================

    use tokio::net::TcpListener;

    /// Spin up a real, hermetic TLS "upstream" on loopback: accepts exactly
    /// one connection, reads a full HTTP/1.1 request (headers + a
    /// Content-Length-bounded body), replies with a minimal 200 OK JSON
    /// response, and returns the raw bytes it received (for the test to
    /// assert against) via the returned `JoinHandle`.
    pub(super) async fn spawn_hermetic_tls_upstream() -> (
        u16,
        rustls::pki_types::CertificateDer<'static>,
        tokio::task::JoinHandle<Vec<u8>>,
    ) {
        let key_pair = rcgen::KeyPair::generate().expect("rcgen key generation");
        let params = rcgen::CertificateParams::new(vec!["127.0.0.1".to_string()])
            .expect("rcgen params for IP SAN 127.0.0.1");
        let cert = params
            .self_signed(&key_pair)
            .expect("rcgen self-signed cert");
        let cert_der = cert.der().clone();
        let key_der = rustls::pki_types::PrivateKeyDer::Pkcs8(
            rustls::pki_types::PrivatePkcs8KeyDer::from(key_pair.serialize_der()),
        );
        let server_config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert_der.clone()], key_der)
        .expect("hermetic self-signed server config");

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_config));

        let handle = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut tls = acceptor.accept(tcp).await.unwrap();

            // Read until the headers are complete AND the Content-Length-
            // declared body has fully arrived (or there is no body at all).
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            loop {
                if let Some(marker_pos) = find_header_end(&buf) {
                    let content_length = response_content_length(&buf[..marker_pos]).unwrap_or(0);
                    if buf.len() >= marker_pos + 4 + content_length {
                        break;
                    }
                }
                let n = tls.read(&mut tmp).await.unwrap();
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
            }

            let response_body = b"{\"ok\":true}";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                response_body.len(),
                std::str::from_utf8(response_body).unwrap()
            );
            let _ = tls.write_all(response.as_bytes()).await;
            let _ = tls.flush().await;
            let _ = tls.shutdown().await;

            buf
        });

        (port, cert_der, handle)
    }

    /// The end-to-end wiring proof (plan-checker warning, iteration 2):
    /// a real request carrying a previously-minted, admitted phantom in its
    /// JSON body flows through `handle_reverse_proxy` to a real (hermetic)
    /// TLS upstream. Asserts the bytes upstream actually received contain
    /// the REAL token and do NOT contain the phantom string — proving
    /// `resolve_capture_request_body` fires with the correct
    /// `route.capture` / `ctx.capture_store` / `consumer` arguments on this
    /// live dispatch path, not merely that the call was written.
    #[tokio::test]
    async fn capture_egress_resolution_reaches_upstream_on_live_dispatch_path() {
        let (port, cert_der, upstream_handle) = spawn_hermetic_tls_upstream().await;

        // Client-side TLS trust: trust ONLY this hermetic self-signed cert.
        let mut root_store = rustls::RootCertStore::empty();
        root_store.add(cert_der).unwrap();
        let client_tls_config = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(root_store)
        .with_no_client_auth();
        let client_tls_config_arc = Arc::new(client_tls_config);
        let test_tls_connector =
            tokio_rustls::TlsConnector::from(Arc::clone(&client_tls_config_arc));
        let upstream_pool =
            crate::pool::UpstreamPool::new(Arc::clone(&client_tls_config_arc), false);

        // Seed a phantom admitted for this route's own name ("liveservice"),
        // mirroring `relay_response_with_capture`'s own admission scope
        // (`admitted_consumers: HashSet::from([route_id.to_string()])`).
        let capture_store = crate::capture::CapturePhantomStore::new();
        let mut admitted = HashSet::new();
        admitted.insert("liveservice".to_string());
        let phantom = capture_store
            .mint(Zeroizing::new(b"real-nonce-value-e2e".to_vec()), admitted)
            .unwrap();
        assert!(
            !phantom.contains("real-nonce-value-e2e"),
            "sanity: the minted phantom must not itself contain the real value"
        );

        let capture = crate::config::CaptureConfig {
            response_fields: vec![],
            request_nonce_fields: vec!["code_verifier".to_string()],
            max_response_bytes: None,
        };

        let loaded_route = LoadedRoute {
            upstream: format!("https://127.0.0.1:{port}"),
            upstream_host_port: Some(format!("127.0.0.1:{port}")),
            endpoint_rules: crate::config::CompiledEndpointRules::compile(&[]).unwrap(),
            endpoint_policy: crate::config::CompiledEndpointPolicy::compile(None, &[]).unwrap(),
            tls_connector: None,
            tls_client_config: None,
            tls_config_key: None,
            managed_auth: None,
            declares_spiffe: false,
            declares_capture: true,
            capture: Some(capture),
        };
        let mut routes = std::collections::HashMap::new();
        routes.insert("liveservice".to_string(), loaded_route);
        let route_store = RouteStore::from_loaded_routes(routes);

        let credential_store = CredentialStore::empty();
        let session_token = Zeroizing::new("unused-session-token".to_string());
        let filter = ProxyFilter::allow_all();

        let ctx = ReverseProxyCtx {
            route_store: &route_store,
            credential_store: &credential_store,
            session_token: &session_token,
            filter: &filter,
            tls_connector: &test_tls_connector,
            default_tls_config: &client_tls_config_arc,
            upstream_pool: &upstream_pool,
            audit_log: None,
            capture_store: &capture_store,
            // Skip the session-token/phantom-token auth gate entirely — this
            // test's focus is request-body egress resolution, not the
            // (already independently tested) auth boundary.
            require_auth: false,
            rate_limiter: &crate::rate_limit::RouteRateLimiter::default(),
            bounds: ReverseBounds::PRODUCTION,
        };

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (connect_result, accept_result) =
            tokio::join!(tokio::net::TcpStream::connect(addr), listener.accept());
        let mut server_stream = accept_result.unwrap().0;
        let mut client_conn = connect_result.unwrap();

        let request_body = serde_json::json!({ "code_verifier": phantom.clone() })
            .to_string()
            .into_bytes();
        let first_line = "POST /liveservice/token HTTP/1.1";
        let remaining_header = format!(
            "Host: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            request_body.len()
        );

        let result = handle_reverse_proxy(
            first_line,
            &mut server_stream,
            &crate::http_headers::parse_request_headers(remaining_header.as_bytes()).unwrap(),
            &ctx,
            &request_body,
        )
        .await;
        result.expect("handle_reverse_proxy must succeed for a well-formed live request");

        drop(server_stream);
        let mut client_response_buf = Vec::new();
        client_conn
            .read_to_end(&mut client_response_buf)
            .await
            .unwrap();

        let upstream_received = upstream_handle
            .await
            .expect("hermetic upstream task must not panic");
        let upstream_received_str =
            String::from_utf8(upstream_received).expect("upstream must receive valid UTF-8");

        assert!(
            upstream_received_str.contains("real-nonce-value-e2e"),
            "the REAL token must reach upstream once the admitted phantom is resolved on the \
             live dispatch path; upstream received: {upstream_received_str}"
        );
        assert!(
            !upstream_received_str.contains(&phantom),
            "the phantom must NOT reach upstream unresolved — resolve_capture_request_body must \
             have substituted it; upstream received: {upstream_received_str}"
        );
    }
}

// ============================================================================
// Injection mode helpers
// ============================================================================

/// Validate phantom token based on injection mode.
///
/// Different modes extract the phantom token from different locations:
/// - `Header`/`BasicAuth`: From the auth header (Authorization, x-api-key, etc.)
/// - `UrlPath`: From the URL path pattern (e.g., `/bot<token>/getMe`)
/// - `QueryParam`: From the query parameter (e.g., `?api_key=<token>`)
fn validate_phantom_token_for_mode(
    mode: &InjectMode,
    headers: &RequestHeaders,
    path: &str,
    header_name: &str,
    path_pattern: Option<&str>,
    query_param_name: Option<&str>,
    session_token: &Zeroizing<String>,
) -> Result<()> {
    match mode {
        InjectMode::Header | InjectMode::BasicAuth => {
            // Validate from header (existing behavior)
            validate_phantom_token(headers, header_name, session_token)
        }
        InjectMode::UrlPath => {
            // Validate from URL path
            let pattern = path_pattern.ok_or_else(|| {
                ProxyError::HttpParse("url_path mode requires path_pattern".to_string())
            })?;
            validate_phantom_token_in_path(path, pattern, session_token)
        }
        InjectMode::QueryParam => {
            // Validate from query parameter
            let param_name = query_param_name.ok_or_else(|| {
                ProxyError::HttpParse("query_param mode requires query_param_name".to_string())
            })?;
            validate_phantom_token_in_query(path, param_name, session_token)
        }
    }
}

/// Validate phantom token embedded in URL path.
///
/// Extracts the token from the path using the pattern (e.g., `/bot{}/` matches
/// `/bot<token>/getMe` and extracts `<token>`).
fn validate_phantom_token_in_path(
    path: &str,
    pattern: &str,
    session_token: &Zeroizing<String>,
) -> Result<()> {
    // Split pattern on {} to get prefix and suffix
    let parts: Vec<&str> = pattern.split("{}").collect();
    if parts.len() != 2 {
        return Err(ProxyError::HttpParse(format!(
            "invalid path_pattern '{}': must contain exactly one {{}}",
            pattern
        )));
    }
    let (prefix, suffix) = (parts[0], parts[1]);

    // Find the token in the path
    if let Some(start) = path.find(prefix) {
        let after_prefix = start + prefix.len();

        // Handle empty suffix case (token extends to end of path or next '/' or '?')
        let end_offset = if suffix.is_empty() {
            path[after_prefix..]
                .find(['/', '?'])
                .unwrap_or(path[after_prefix..].len())
        } else {
            match path[after_prefix..].find(suffix) {
                Some(offset) => offset,
                None => {
                    warn!("Missing phantom token in URL path (pattern: {})", pattern);
                    return Err(ProxyError::InvalidToken);
                }
            }
        };

        let token = &path[after_prefix..after_prefix + end_offset];
        if token::constant_time_eq(token.as_bytes(), session_token.as_bytes()) {
            return Ok(());
        }
        warn!("Invalid phantom token in URL path");
        return Err(ProxyError::InvalidToken);
    }

    warn!("Missing phantom token in URL path (pattern: {})", pattern);
    Err(ProxyError::InvalidToken)
}

/// Validate phantom token in query parameter.
fn validate_phantom_token_in_query(
    path: &str,
    param_name: &str,
    session_token: &Zeroizing<String>,
) -> Result<()> {
    // Parse query string from path
    if let Some(query_start) = path.find('?') {
        let query = &path[query_start + 1..];
        for pair in query.split('&') {
            if let Some((name, value)) = pair.split_once('=') {
                if name == param_name {
                    // URL-decode the value
                    let decoded = urlencoding::decode(value).unwrap_or_else(|_| value.into());
                    if token::constant_time_eq(decoded.as_bytes(), session_token.as_bytes()) {
                        return Ok(());
                    }
                    warn!("Invalid phantom token in query parameter '{}'", param_name);
                    return Err(ProxyError::InvalidToken);
                }
            }
        }
    }

    warn!("Missing phantom token in query parameter '{}'", param_name);
    Err(ProxyError::InvalidToken)
}

/// Transform URL path based on injection mode.
///
/// - `UrlPath`: Replace phantom token with real credential in path
/// - `QueryParam`: Add/replace query parameter with real credential
/// - `Header`/`BasicAuth`: No path transformation needed
fn transform_path_for_mode(
    mode: &InjectMode,
    path: &str,
    path_pattern: Option<&str>,
    path_replacement: Option<&str>,
    query_param_name: Option<&str>,
    credential: &Zeroizing<String>,
) -> Result<Zeroizing<String>> {
    match mode {
        InjectMode::Header | InjectMode::BasicAuth => {
            // No path transformation needed
            exact_string(&[path])
        }
        InjectMode::UrlPath => {
            let pattern = path_pattern.ok_or_else(|| {
                ProxyError::HttpParse("url_path mode requires path_pattern".to_string())
            })?;
            let replacement = path_replacement.unwrap_or(pattern);
            transform_url_path(path, pattern, replacement, credential)
        }
        InjectMode::QueryParam => {
            let param_name = query_param_name.ok_or_else(|| {
                ProxyError::HttpParse("query_param mode requires query_param_name".to_string())
            })?;
            transform_query_param(path, param_name, credential)
        }
    }
}

/// Transform URL path by replacing phantom token pattern with real credential.
///
/// Example: `/bot<phantom>/getMe` with pattern `/bot{}/` becomes `/bot<real>/getMe`
fn transform_url_path(
    path: &str,
    pattern: &str,
    replacement: &str,
    credential: &Zeroizing<String>,
) -> Result<Zeroizing<String>> {
    // Split pattern on {} to get prefix and suffix
    let parts: Vec<&str> = pattern.split("{}").collect();
    if parts.len() != 2 {
        return Err(ProxyError::HttpParse(format!(
            "invalid path_pattern '{}': must contain exactly one {{}}",
            pattern
        )));
    }
    let (pattern_prefix, pattern_suffix) = (parts[0], parts[1]);

    // Split replacement on {}
    let repl_parts: Vec<&str> = replacement.split("{}").collect();
    if repl_parts.len() != 2 {
        return Err(ProxyError::HttpParse(format!(
            "invalid path_replacement '{}': must contain exactly one {{}}",
            replacement
        )));
    }
    let (repl_prefix, repl_suffix) = (repl_parts[0], repl_parts[1]);

    // Find and replace the token in the path
    if let Some(start) = path.find(pattern_prefix) {
        let after_prefix = start + pattern_prefix.len();

        // Handle empty suffix case (token extends to end of path or next '/' or '?')
        let end_offset = if pattern_suffix.is_empty() {
            // Find the next path segment delimiter or end of path
            path[after_prefix..]
                .find(['/', '?'])
                .unwrap_or(path[after_prefix..].len())
        } else {
            // Find the suffix in the remaining path
            match path[after_prefix..].find(pattern_suffix) {
                Some(offset) => offset,
                None => {
                    return Err(ProxyError::HttpParse(format!(
                        "request path does not match pattern '{}'",
                        pattern
                    )));
                }
            }
        };

        let before = &path[..start];
        let after = &path[after_prefix + end_offset + pattern_suffix.len()..];
        // R2-A-WR-03: built in place at exact capacity, no format! temporary
        // holding the credential.
        return exact_string(&[before, repl_prefix, credential.as_str(), repl_suffix, after]);
    }

    Err(ProxyError::HttpParse(format!(
        "request path does not match pattern '{}'",
        pattern
    )))
}

/// Percent-encoded length of `value` under [`push_percent_encoded`].
pub(crate) fn percent_encoded_len(value: &str) -> usize {
    value
        .bytes()
        .map(|b| if is_unreserved(b) { 1 } else { 3 })
        .fold(0usize, usize::saturating_add)
}

fn is_unreserved(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~')
}

/// Percent-encode `value` into `out` in place (same alphabet as
/// `urlencoding::encode`: unreserved bytes pass, everything else is `%XX`
/// with uppercase hex). Replaces `urlencoding::encode`, whose owned result is
/// a plain, unzeroized copy of the credential.
pub(crate) fn push_percent_encoded(out: &mut String, value: &str) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for b in value.bytes() {
        if is_unreserved(b) {
            out.push(char::from(b));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(b >> 4)]));
            out.push(char::from(HEX[usize::from(b & 0x0f)]));
        }
    }
}

/// Transform query string by adding or replacing a parameter with the credential.
///
/// R2-A-WR-03: the result and the encoded value are built in place in one
/// `Zeroizing` buffer of exact capacity; no temporary holds the credential.
fn transform_query_param(
    path: &str,
    param_name: &str,
    credential: &Zeroizing<String>,
) -> Result<Zeroizing<String>> {
    let enc_len = percent_encoded_len(credential.as_str());
    // "<param>=<encoded>"
    let assignment_len = checked_total(&[param_name.len(), 1, enc_len])?;

    let (base_path, query) = match path.split_once('?') {
        Some((base, query)) => (base, Some(query)),
        None => (path, None),
    };

    let replace_existing = query.is_some_and(|q| {
        q.split('&').any(|pair| {
            pair.split_once('=')
                .is_some_and(|(name, _)| name == param_name)
        })
    });

    let total = match query {
        None => checked_total(&[path.len(), 1, assignment_len])?,
        Some(q) if replace_existing => {
            let mut total = checked_total(&[base_path.len(), 1])?;
            for (i, pair) in q.split('&').enumerate() {
                let is_target = pair
                    .split_once('=')
                    .is_some_and(|(name, _)| name == param_name);
                let piece = if is_target {
                    assignment_len
                } else {
                    pair.len()
                };
                let sep = usize::from(i > 0);
                total = checked_total(&[total, sep, piece])?;
            }
            total
        }
        Some(q) => checked_total(&[base_path.len(), 1, q.len(), 1, assignment_len])?,
    };

    let mut out = Zeroizing::new(String::with_capacity(total));
    out.push_str(base_path);
    match query {
        None => {
            out.push('?');
            out.push_str(param_name);
            out.push('=');
            push_percent_encoded(&mut out, credential.as_str());
        }
        Some(q) if replace_existing => {
            out.push('?');
            for (i, pair) in q.split('&').enumerate() {
                if i > 0 {
                    out.push('&');
                }
                if pair
                    .split_once('=')
                    .is_some_and(|(name, _)| name == param_name)
                {
                    out.push_str(param_name);
                    out.push('=');
                    push_percent_encoded(&mut out, credential.as_str());
                } else {
                    out.push_str(pair);
                }
            }
        }
        Some(q) => {
            out.push('?');
            out.push_str(q);
            out.push('&');
            out.push_str(param_name);
            out.push('=');
            push_percent_encoded(&mut out, credential.as_str());
        }
    }
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_request_line() {
        let (method, path, version) = parse_request_line("POST /openai/v1/chat HTTP/1.1").unwrap();
        assert_eq!(method, "POST");
        assert_eq!(path, "/openai/v1/chat");
        assert_eq!(version, "HTTP/1.1");
    }

    #[test]
    fn test_parse_request_line_malformed() {
        assert!(parse_request_line("GET").is_err());
    }

    #[test]
    fn test_parse_service_prefix() {
        let (service, path) = parse_service_prefix("/openai/v1/chat/completions").unwrap();
        assert_eq!(service, "openai");
        assert_eq!(path, "/v1/chat/completions");
    }

    #[test]
    fn test_parse_service_prefix_no_subpath() {
        let (service, path) = parse_service_prefix("/anthropic").unwrap();
        assert_eq!(service, "anthropic");
        assert_eq!(path, "/");
    }

    fn ph(raw: &[u8]) -> crate::http_headers::RequestHeaders {
        crate::http_headers::parse_request_headers(raw).unwrap()
    }

    #[test]
    fn test_validate_phantom_token_bearer_valid() {
        let token = Zeroizing::new("secret123".to_string());
        let header = b"Authorization: Bearer secret123\r\nContent-Type: application/json\r\n\r\n";
        assert!(validate_phantom_token(&ph(header), "Authorization", &token).is_ok());
    }

    #[test]
    fn test_validate_phantom_token_bearer_invalid() {
        let token = Zeroizing::new("secret123".to_string());
        let header = b"Authorization: Bearer wrong\r\n\r\n";
        assert!(validate_phantom_token(&ph(header), "Authorization", &token).is_err());
    }

    #[test]
    fn test_validate_phantom_token_x_api_key_valid() {
        let token = Zeroizing::new("secret123".to_string());
        let header = b"x-api-key: secret123\r\nContent-Type: application/json\r\n\r\n";
        assert!(validate_phantom_token(&ph(header), "x-api-key", &token).is_ok());
    }

    #[test]
    fn test_validate_phantom_token_x_goog_api_key_valid() {
        let token = Zeroizing::new("secret123".to_string());
        let header = b"x-goog-api-key: secret123\r\nContent-Type: application/json\r\n\r\n";
        assert!(validate_phantom_token(&ph(header), "x-goog-api-key", &token).is_ok());
    }

    #[test]
    fn test_validate_phantom_token_missing() {
        let token = Zeroizing::new("secret123".to_string());
        let header = b"Content-Type: application/json\r\n\r\n";
        assert!(validate_phantom_token(&ph(header), "Authorization", &token).is_err());
    }

    #[test]
    fn test_validate_phantom_token_case_insensitive_header() {
        let token = Zeroizing::new("secret123".to_string());
        let header = b"AUTHORIZATION: Bearer secret123\r\n\r\n";
        assert!(validate_phantom_token(&ph(header), "Authorization", &token).is_ok());
    }

    /// A-CR-01: the credential header is found by exact lowercase name, and
    /// it must be the ONLY one. The smuggling shapes from the finding are
    /// unrepresentable: the parser refuses them before this function runs.
    #[test]
    fn header_strict_phantom_exact_name() {
        let token = Zeroizing::new("secret123".to_string());
        // Exact name, any case.
        assert!(
            validate_phantom_token(&ph(b"x-API-key: secret123\r\n"), "X-Api-Key", &token).is_ok()
        );
        // A name that merely starts with the credential header's name is a
        // different header.
        assert!(validate_phantom_token(
            &ph(b"x-api-key-extra: secret123\r\n"),
            "x-api-key",
            &token
        )
        .is_err());
        // A repeated custom credential header is refused, whichever copy
        // carries the phantom token.
        assert!(validate_phantom_token(
            &ph(b"x-api-key: secret123\r\nx-api-key: other\r\n"),
            "x-api-key",
            &token
        )
        .is_err());
        assert!(validate_phantom_token(
            &ph(b"x-api-key: other\r\nX-API-KEY: secret123\r\n"),
            "x-api-key",
            &token
        )
        .is_err());
        // OWS between the Bearer scheme and the token.
        assert!(validate_phantom_token(
            &ph(b"Authorization: bearer \t secret123\r\n"),
            "Authorization",
            &token
        )
        .is_ok());
        // The A-CR-01 smuggling shapes never parse.
        for raw in [
            &b"Authorization: Bearer secret123\r\n Authorization: Bearer evil\r\n"[..],
            b"Authorization: Bearer secret123\r\nAuthorization : Bearer evil\r\n",
            b"Authorization: Bearer secret123\r\nAuthorization: Bearer evil\r\n",
        ] {
            assert!(crate::http_headers::parse_request_headers(raw).is_err());
        }
    }

    #[test]
    fn test_filter_headers_removes_host_auth() {
        let header = b"Host: localhost:8080\r\nAuthorization: Bearer old\r\nContent-Type: application/json\r\nAccept: */*\r\n\r\n";
        let filtered = filter_headers(&ph(header), "Authorization", false);
        assert_eq!(filtered.len(), 2);
        assert_eq!(filtered[0].0, "Content-Type");
        assert_eq!(filtered[1].0, "Accept");
    }

    #[test]
    fn test_filter_headers_removes_x_api_key() {
        let header = b"x-api-key: sk-old\r\nContent-Type: application/json\r\n\r\n";
        let filtered = filter_headers(&ph(header), "x-api-key", false);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].0, "Content-Type");
    }

    #[test]
    fn test_filter_headers_removes_custom_header() {
        let header = b"PRIVATE-TOKEN: phantom123\r\nContent-Type: application/json\r\n\r\n";
        let filtered = filter_headers(&ph(header), "PRIVATE-TOKEN", false);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].0, "Content-Type");
    }

    #[test]
    fn header_strict_filter_drops_by_exact_name() {
        let header = b"Host: h\r\nContent-Length: 0\r\nProxy-Authorization: Bearer t\r\n\
Connection: keep-alive\r\nKeep-Alive: timeout=5\r\nProxy-Connection: keep-alive\r\nTE: trailers\r\n\
Trailer: X\r\nUpgrade: h2c\r\nX-Api-Key: phantom\r\nX-Api-Key-Extra: kept\r\nTEX: kept\r\n\
Content-Type: application/json\r\nX-MiXeD: v\r\n";
        let filtered = filter_headers(&ph(header), "x-api-key", false);
        let names: Vec<&str> = filtered.iter().map(|(n, _)| n.as_str()).collect();
        // Names that only START with a stripped name are different headers
        // and pass through; original casing is preserved.
        assert_eq!(names, ["X-Api-Key-Extra", "TEX", "Content-Type", "X-MiXeD"]);
        for (name, _) in &filtered {
            let lower = name.to_ascii_lowercase();
            for dropped in REQUEST_STRIP_NAMES.iter().chain(HOP_BY_HOP_HEADER_NAMES) {
                assert_ne!(&lower, dropped);
            }
            assert_ne!(lower, "x-api-key");
        }
        // No-credential route: Authorization passes, framing still dropped.
        let filtered = filter_headers(&ph(b"Authorization: Bearer real\r\nHost: h\r\n"), "", false);
        assert_eq!(
            filtered,
            [("Authorization".to_string(), "Bearer real".to_string())]
        );
    }

    #[test]
    fn test_request_content_length_from_parsed_headers() {
        let header = b"Content-Type: application/json\r\nContent-Length: 42\r\n\r\n";
        assert_eq!(ph(header).content_length(), Some(42));
        assert_eq!(
            ph(b"Content-Type: application/json\r\n\r\n").content_length(),
            None
        );
    }

    #[test]
    fn test_response_content_length_and_filter_stay_lenient() {
        let block = b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\nX-A: b\r\n";
        assert_eq!(response_content_length(block), Some(7));
        let kept = filter_response_headers(block);
        assert!(kept.iter().any(|(n, _)| n == "X-A"));
        assert!(!kept
            .iter()
            .any(|(n, _)| n.eq_ignore_ascii_case("connection")));
    }

    #[test]
    fn test_parse_upstream_url_https() {
        let (_scheme, host, port, path) =
            parse_upstream_url("https://api.openai.com/v1/chat/completions").unwrap();
        assert_eq!(host, "api.openai.com");
        assert_eq!(port, 443);
        assert_eq!(path.as_str(), "/v1/chat/completions");
    }

    #[test]
    fn test_parse_upstream_url_http_with_port() {
        let (_scheme, host, port, path) = parse_upstream_url("http://localhost:8080/api").unwrap();
        assert_eq!(host, "localhost");
        assert_eq!(port, 8080);
        assert_eq!(path.as_str(), "/api");
    }

    #[test]
    fn test_parse_upstream_url_no_path() {
        let (_scheme, host, port, path) = parse_upstream_url("https://api.anthropic.com").unwrap();
        assert_eq!(host, "api.anthropic.com");
        assert_eq!(port, 443);
        assert_eq!(path.as_str(), "/");
    }

    #[test]
    fn test_parse_upstream_url_invalid_scheme() {
        assert!(parse_upstream_url("ftp://example.com").is_err());
    }

    #[test]
    fn test_parse_response_status_200() {
        let data = b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n\r\n";
        assert_eq!(parse_response_status(data), 200);
    }

    #[test]
    fn test_parse_response_status_404() {
        let data = b"HTTP/1.1 404 Not Found\r\n\r\n";
        assert_eq!(parse_response_status(data), 404);
    }

    #[test]
    fn test_parse_response_status_garbage() {
        let data = b"not an http response";
        assert_eq!(parse_response_status(data), 502);
    }

    #[test]
    fn test_parse_response_status_empty() {
        assert_eq!(parse_response_status(b""), 502);
    }

    #[test]
    fn test_parse_response_status_partial() {
        let data = b"HTTP/1.1 ";
        assert_eq!(parse_response_status(data), 502);
    }

    // ============================================================================
    // URL Path Injection Mode Tests
    // ============================================================================

    #[test]
    fn test_validate_phantom_token_in_path_valid() {
        let token = Zeroizing::new("session123".to_string());
        let path = "/bot/session123/getMe";
        let pattern = "/bot/{}/";
        assert!(validate_phantom_token_in_path(path, pattern, &token).is_ok());
    }

    #[test]
    fn test_validate_phantom_token_in_path_invalid() {
        let token = Zeroizing::new("session123".to_string());
        let path = "/bot/wrong_token/getMe";
        let pattern = "/bot/{}/";
        assert!(validate_phantom_token_in_path(path, pattern, &token).is_err());
    }

    #[test]
    fn test_validate_phantom_token_in_path_missing() {
        let token = Zeroizing::new("session123".to_string());
        let path = "/api/getMe";
        let pattern = "/bot/{}/";
        assert!(validate_phantom_token_in_path(path, pattern, &token).is_err());
    }

    #[test]
    fn test_transform_url_path_basic() {
        let credential = Zeroizing::new("real_token".to_string());
        let path = "/bot/phantom_token/getMe";
        let pattern = "/bot/{}/";
        let replacement = "/bot/{}/";
        let result = transform_url_path(path, pattern, replacement, &credential).unwrap();
        assert_eq!(result.as_str(), "/bot/real_token/getMe");
    }

    #[test]
    fn test_transform_url_path_different_replacement() {
        let credential = Zeroizing::new("real_token".to_string());
        let path = "/api/v1/phantom_token/chat";
        let pattern = "/api/v1/{}/";
        let replacement = "/v2/bot/{}/";
        let result = transform_url_path(path, pattern, replacement, &credential).unwrap();
        assert_eq!(result.as_str(), "/v2/bot/real_token/chat");
    }

    #[test]
    fn test_transform_url_path_no_trailing_slash() {
        let credential = Zeroizing::new("real_token".to_string());
        let path = "/bot/phantom_token";
        let pattern = "/bot/{}";
        let replacement = "/bot/{}";
        let result = transform_url_path(path, pattern, replacement, &credential).unwrap();
        assert_eq!(result.as_str(), "/bot/real_token");
    }

    // ============================================================================
    // Query Param Injection Mode Tests
    // ============================================================================

    #[test]
    fn test_validate_phantom_token_in_query_valid() {
        let token = Zeroizing::new("session123".to_string());
        let path = "/api/data?api_key=session123&other=value";
        assert!(validate_phantom_token_in_query(path, "api_key", &token).is_ok());
    }

    #[test]
    fn test_validate_phantom_token_in_query_invalid() {
        let token = Zeroizing::new("session123".to_string());
        let path = "/api/data?api_key=wrong_token";
        assert!(validate_phantom_token_in_query(path, "api_key", &token).is_err());
    }

    #[test]
    fn test_validate_phantom_token_in_query_missing_param() {
        let token = Zeroizing::new("session123".to_string());
        let path = "/api/data?other=value";
        assert!(validate_phantom_token_in_query(path, "api_key", &token).is_err());
    }

    #[test]
    fn test_validate_phantom_token_in_query_no_query_string() {
        let token = Zeroizing::new("session123".to_string());
        let path = "/api/data";
        assert!(validate_phantom_token_in_query(path, "api_key", &token).is_err());
    }

    #[test]
    fn test_validate_phantom_token_in_query_url_encoded() {
        let token = Zeroizing::new("token with spaces".to_string());
        let path = "/api/data?api_key=token%20with%20spaces";
        assert!(validate_phantom_token_in_query(path, "api_key", &token).is_ok());
    }

    #[test]
    fn test_transform_query_param_add_to_no_query() {
        let credential = Zeroizing::new("real_key".to_string());
        let path = "/api/data";
        let result = transform_query_param(path, "api_key", &credential).unwrap();
        assert_eq!(result.as_str(), "/api/data?api_key=real_key");
    }

    #[test]
    fn test_transform_query_param_add_to_existing_query() {
        let credential = Zeroizing::new("real_key".to_string());
        let path = "/api/data?other=value";
        let result = transform_query_param(path, "api_key", &credential).unwrap();
        assert_eq!(result.as_str(), "/api/data?other=value&api_key=real_key");
    }

    #[test]
    fn test_transform_query_param_replace_existing() {
        let credential = Zeroizing::new("real_key".to_string());
        let path = "/api/data?api_key=phantom&other=value";
        let result = transform_query_param(path, "api_key", &credential).unwrap();
        assert_eq!(result.as_str(), "/api/data?api_key=real_key&other=value");
    }

    #[test]
    fn test_transform_query_param_url_encodes_special_chars() {
        let credential = Zeroizing::new("key with spaces".to_string());
        let path = "/api/data";
        let result = transform_query_param(path, "api_key", &credential).unwrap();
        assert_eq!(result.as_str(), "/api/data?api_key=key%20with%20spaces");
    }

    // ============================================================================
    // D-09 / #1077 — 403 + EndpointPolicy audit equivalence test
    // ============================================================================
    //
    // Async harness imports copied from connect.rs tests (lines 276-285).
    use nono::undo::{NetworkAuditDecision, NetworkAuditDenialCategory};
    use tokio::io::AsyncReadExt;

    /// Drain a reader to end-of-stream and return the bytes as a String.
    async fn read_to_string<R: tokio::io::AsyncRead + Unpin>(mut reader: R) -> String {
        let mut buf = Vec::new();
        reader.read_to_end(&mut buf).await.unwrap();
        String::from_utf8(buf).unwrap()
    }

    /// D-09 / #1077 403+audit equivalence test.
    ///
    /// Drives `handle_reverse_proxy` with a route that allows only `GET /v1/models`
    /// via endpoint_rules (default-deny). The request asks for `GET /forbidden`, which
    /// the endpoint rules deny. Asserts:
    ///   1. The client receives `HTTP/1.1 403 Forbidden`.
    ///   2. `audit::drain_audit_events` yields one event with
    ///      `decision == NetworkAuditDecision::Deny` and
    ///      `denial_category == Some(NetworkAuditDenialCategory::EndpointPolicy)`.
    ///
    /// The 403 is sent BEFORE any credential operation (reverse.rs:96-116), which IS
    /// #1077's intent. Cherry-pick of a5d623fd skipped (equivalence confirmed); non-test
    /// code is unchanged.
    #[tokio::test]
    async fn denied_endpoint_returns_403_and_audit() {
        use crate::config::{EndpointRule, RouteConfig};
        use std::sync::Arc;
        use tokio::net::TcpListener;

        // Build a RouteStore with one route: service prefix "testservice", allowing
        // only GET /v1/models. Any other path is endpoint-denied.
        let routes = vec![RouteConfig {
            spiffe: None,
            prefix: "testservice".to_string(),
            upstream: "https://example.invalid".to_string(),
            credential_key: None,
            inject_mode: Default::default(),
            inject_header: "Authorization".to_string(),
            credential_format: None,
            path_pattern: None,
            path_replacement: None,
            query_param_name: None,
            env_var: None,
            endpoint_rules: vec![EndpointRule {
                method: "GET".to_string(),
                path: "/v1/models".to_string(),
            }],
            tls_ca: None,
            oauth2: None,
            aws_auth: None,
            capture: None,
            endpoint_policy: None,
        }];

        let route_store = RouteStore::load(&routes).await.unwrap();
        let credential_store = CredentialStore::empty();
        let session_token = Zeroizing::new("test-session-token".to_string());
        let filter = ProxyFilter::allow_all();

        // Build a minimal TLS connector. It is required by ReverseProxyCtx but will
        // NOT be exercised because the endpoint-deny path returns before any upstream
        // TLS connection is attempted.
        let root_store = crate::route::build_base_root_store();
        let tls_config = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(root_store)
        .with_no_client_auth();
        let tls_config_arc = Arc::new(tls_config);
        let tls_connector = tokio_rustls::TlsConnector::from(Arc::clone(&tls_config_arc));
        let upstream_pool = crate::pool::UpstreamPool::new(Arc::clone(&tls_config_arc), false);

        let audit_log = audit::new_audit_log();
        let capture_store = crate::capture::CapturePhantomStore::new();

        let ctx = ReverseProxyCtx {
            route_store: &route_store,
            credential_store: &credential_store,
            session_token: &session_token,
            filter: &filter,
            tls_connector: &tls_connector,
            default_tls_config: &tls_config_arc,
            upstream_pool: &upstream_pool,
            audit_log: Some(&audit_log),
            capture_store: &capture_store,
            require_auth: true,
            rate_limiter: &crate::rate_limit::RouteRateLimiter::default(),
            bounds: ReverseBounds::PRODUCTION,
        };

        // Bind a loopback listener so we have a real TcpStream pair (handle_reverse_proxy
        // requires &mut TcpStream, not a generic AsyncWrite).
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let (connect_result, accept_result) =
            tokio::join!(tokio::net::TcpStream::connect(addr), listener.accept());
        let mut server_stream = accept_result.unwrap().0;
        let mut client_conn = connect_result.unwrap();

        // Request: GET /testservice/forbidden — endpoint rules deny /forbidden on this route.
        let first_line = "GET /testservice/forbidden HTTP/1.1";
        let remaining_header = b"Host: example.invalid\r\n\r\n";

        let _result = handle_reverse_proxy(
            first_line,
            &mut server_stream,
            &crate::http_headers::parse_request_headers(remaining_header).unwrap(),
            &ctx,
            &[],
        )
        .await;

        // Drop the server side so the client reader can drain to EOF.
        drop(server_stream);

        // Read what was written to the "client" side.
        let response = read_to_string(&mut client_conn).await;

        // ASSERTION 1 (core equivalence): 403 Forbidden returned.
        assert!(
            response.starts_with("HTTP/1.1 403"),
            "D-09: expected HTTP/1.1 403 response; got: {:?}",
            response
        );

        // ASSERTION 2: audit event carries Deny + EndpointPolicy.
        let events = audit::drain_audit_events(&audit_log);
        assert!(
            !events.is_empty(),
            "D-09: expected at least one audit event; got none"
        );
        let event = &events[0];
        assert_eq!(
            event.decision,
            NetworkAuditDecision::Deny,
            "D-09: expected Deny decision; got: {:?}",
            event.decision
        );
        assert_eq!(
            event.denial_category,
            Some(NetworkAuditDenialCategory::EndpointPolicy),
            "D-09: expected EndpointPolicy denial_category; got: {:?}",
            event.denial_category
        );
    }

    // ============================================================================
    // Plan 113-06 — SPIFFE dispatch: auth-gate denial before credential acquisition
    // ============================================================================
    //
    // `SpiffeJwtSource`/`SpiffeAssertionTokenCache` have no test-only constructor
    // bypassing a live SPIRE Workload API connection (documented constraint,
    // Plans 113-03/113-04/113-05), so a full end-to-end proof of a SUCCESSFUL
    // SPIFFE-authenticated forward is deferred to Plan 113-07's SPIRE-gated
    // `spiffe_integration.rs` lane. This test instead proves the narrower,
    // fully-unit-testable half of T-113-15/T-113-17: `handle_spiffe_route`'s
    // auth gate runs and denies BEFORE any `managed_auth` access is attempted.
    //
    // `RouteStore::from_loaded_routes` (Plan 113-05, `#[cfg(test)] pub(crate)`)
    // lets this test build a `declares_spiffe: true` route with `managed_auth:
    // None` — an invariant intentionally NOT upheld here. If the auth gate were
    // ever bypassed, the request would reach the `managed_auth: None` fail-closed
    // branch and still be denied, but with 503, not 407 — the exact status code
    // returned is what proves WHICH guard fired.

    /// A `LoadedRoute` with `declares_spiffe: true` and `managed_auth: None`
    /// dispatches to `handle_spiffe_route` via `has_spiffe_source()`. An
    /// invalid/missing session token is denied 407 by the auth gate — the same
    /// `validate_proxy_auth` call the no-credential branch already uses — before
    /// `route.managed_auth` is ever read.
    #[tokio::test]
    async fn spiffe_route_denies_missing_session_token_before_credential_acquisition() {
        use crate::config::{CompiledEndpointPolicy, CompiledEndpointRules};
        use std::collections::HashMap;
        use std::sync::Arc;
        use tokio::net::TcpListener;

        let loaded_route = LoadedRoute {
            upstream: "https://example.invalid".to_string(),
            upstream_host_port: Some("example.invalid:443".to_string()),
            endpoint_rules: CompiledEndpointRules::compile(&[]).unwrap(),
            endpoint_policy: CompiledEndpointPolicy::compile(None, &[]).unwrap(),
            tls_connector: None,
            tls_client_config: None,
            tls_config_key: None,
            managed_auth: None,
            declares_spiffe: true,
            declares_capture: false,
            capture: None,
        };
        let mut routes = HashMap::new();
        routes.insert("spiffesvc".to_string(), loaded_route);
        let route_store = RouteStore::from_loaded_routes(routes);

        let credential_store = CredentialStore::empty();
        let session_token = Zeroizing::new("correct-session-token".to_string());
        let filter = ProxyFilter::allow_all();

        let root_store = crate::route::build_base_root_store();
        let tls_config = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(root_store)
        .with_no_client_auth();
        let tls_config_arc = Arc::new(tls_config);
        let tls_connector = tokio_rustls::TlsConnector::from(Arc::clone(&tls_config_arc));
        let upstream_pool = crate::pool::UpstreamPool::new(Arc::clone(&tls_config_arc), false);

        let audit_log = audit::new_audit_log();
        let capture_store = crate::capture::CapturePhantomStore::new();

        let ctx = ReverseProxyCtx {
            route_store: &route_store,
            credential_store: &credential_store,
            session_token: &session_token,
            filter: &filter,
            tls_connector: &tls_connector,
            default_tls_config: &tls_config_arc,
            upstream_pool: &upstream_pool,
            audit_log: Some(&audit_log),
            capture_store: &capture_store,
            require_auth: true,
            rate_limiter: &crate::rate_limit::RouteRateLimiter::default(),
            bounds: ReverseBounds::PRODUCTION,
        };

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let (connect_result, accept_result) =
            tokio::join!(tokio::net::TcpStream::connect(addr), listener.accept());
        let mut server_stream = accept_result.unwrap().0;
        let mut client_conn = connect_result.unwrap();

        // No Proxy-Authorization header at all -> validate_proxy_auth fails.
        let first_line = "GET /spiffesvc/v1/models HTTP/1.1";
        let remaining_header = b"Host: example.invalid\r\n\r\n";

        let _result = handle_reverse_proxy(
            first_line,
            &mut server_stream,
            &crate::http_headers::parse_request_headers(remaining_header).unwrap(),
            &ctx,
            &[],
        )
        .await;

        drop(server_stream);
        let response = read_to_string(&mut client_conn).await;

        assert!(
            response.starts_with("HTTP/1.1 407"),
            "expected 407 Proxy Authentication Required from the SPIFFE route's auth gate \
             (proves the gate ran before managed_auth was ever accessed — a bypass or an \
             invariant-violation fail-closed would both have produced a DIFFERENT status); \
             got: {:?}",
            response
        );

        let events = audit::drain_audit_events(&audit_log);
        assert!(
            !events.is_empty(),
            "expected at least one audit event; got none"
        );
        let event = &events[0];
        assert_eq!(
            event.decision,
            NetworkAuditDecision::Deny,
            "expected Deny decision; got: {:?}",
            event.decision
        );
        assert_eq!(
            event.denial_category,
            Some(NetworkAuditDenialCategory::AuthenticationFailed),
            "expected AuthenticationFailed denial_category (auth gate, not credential \
             acquisition); got: {:?}",
            event.denial_category
        );
    }

    // ============================================================================
    // GHSA-8r33-hr9m-69wh — end-to-end gate: ambiguous / dot-segment paths are
    // denied (403) and NEVER reach the upstream origin.
    // ============================================================================
    //
    // The upstream is a real local `127.0.0.1` listener (not `example.invalid`)
    // so a 403 is distinguishable from a connect failure: a background thread
    // records whether the proxy ever opened a connection to the origin.

    /// Which L7 gate the route is configured with.
    #[derive(Clone, Copy)]
    enum GhsaGate {
        /// Legacy `endpoint_rules`: GET `allow_glob`.
        Legacy,
        /// Explicit `endpoint_policy`: default deny, deny `/v1/secrets/**`,
        /// allow `allow_glob`.
        Policy,
        /// No endpoint constraint at all.
        None,
    }

    /// Drive one request through `handle_reverse_proxy` against a local
    /// listener upstream. Returns `(client_response, listener_accepted)`.
    ///
    /// `expect_origin` selects the evidence: a request expected to be
    /// forwarded waits up to 5 s for the accept signal from an acceptor
    /// thread; a request expected to be blocked uses no timing at all. After
    /// the handler returned and the client response was read, the test-owned
    /// nonblocking listener is polled once: loopback connects complete into
    /// the backlog before `connect()` returns, so any dial that happened is
    /// already visible and `WouldBlock` means zero accepts.
    async fn ghsa_8r33_drive(
        gate: GhsaGate,
        allow_glob: &str,
        upstream_base_path: &str,
        request_path: &str,
        expect_origin: bool,
    ) -> (String, bool) {
        use crate::config::{
            EndpointPolicyConfig, EndpointPolicyDecision, EndpointPolicyDefault,
            EndpointPolicyRule, EndpointRule, RouteConfig,
        };
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        use tokio::net::TcpListener;

        // Local "origin": records whether it was ever contacted.
        let origin = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        origin.set_nonblocking(true).unwrap();
        let origin_port = origin.local_addr().unwrap().port();
        let (accept_tx, accept_rx) = std::sync::mpsc::channel::<()>();
        let stop = Arc::new(AtomicBool::new(false));
        // Positive case only: the acceptor owns the listener. In the negative
        // case the listener stays here and is polled after the handler.
        let (acceptor, origin) = if expect_origin {
            let stop = Arc::clone(&stop);
            let handle = std::thread::spawn(move || {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                while !stop.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
                    match origin.accept() {
                        Ok((conn, _)) => {
                            let _ = accept_tx.send(());
                            drop(conn);
                            return;
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(std::time::Duration::from_millis(10));
                        }
                        Err(_) => return,
                    }
                }
            });
            (Some(handle), None)
        } else {
            (None, Some(origin))
        };

        let rule = |path: &str| EndpointPolicyRule {
            method: "GET".to_string(),
            path: path.to_string(),
            backend: None,
            reason: None,
            timeout_secs: None,
        };
        let (endpoint_rules, endpoint_policy) = match gate {
            GhsaGate::None => (Vec::new(), None),
            GhsaGate::Legacy => (
                vec![EndpointRule {
                    method: "GET".to_string(),
                    path: allow_glob.to_string(),
                }],
                None,
            ),
            GhsaGate::Policy => (
                Vec::new(),
                Some(EndpointPolicyConfig {
                    default: EndpointPolicyDefault {
                        decision: EndpointPolicyDecision::Deny,
                        backend: None,
                        timeout_secs: None,
                    },
                    deny: vec![rule("/v1/secrets/**")],
                    approve: Vec::new(),
                    allow: vec![rule(allow_glob)],
                }),
            ),
        };
        let routes = vec![RouteConfig {
            spiffe: None,
            prefix: "svc".to_string(),
            upstream: format!("http://127.0.0.1:{origin_port}{upstream_base_path}"),
            credential_key: None,
            inject_mode: Default::default(),
            inject_header: "Authorization".to_string(),
            credential_format: None,
            path_pattern: None,
            path_replacement: None,
            query_param_name: None,
            env_var: None,
            endpoint_rules,
            tls_ca: None,
            oauth2: None,
            aws_auth: None,
            capture: None,
            endpoint_policy,
        }];

        let route_store = RouteStore::load(&routes).await.unwrap();
        let credential_store = CredentialStore::empty();
        let session_token = Zeroizing::new("test-session-token".to_string());
        let filter = ProxyFilter::allow_all();
        let root_store = crate::route::build_base_root_store();
        let tls_config = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(root_store)
        .with_no_client_auth();
        let tls_config_arc = Arc::new(tls_config);
        let tls_connector = tokio_rustls::TlsConnector::from(Arc::clone(&tls_config_arc));
        let upstream_pool = crate::pool::UpstreamPool::new(Arc::clone(&tls_config_arc), false);
        let audit_log = audit::new_audit_log();
        let capture_store = crate::capture::CapturePhantomStore::new();
        let ctx = ReverseProxyCtx {
            route_store: &route_store,
            credential_store: &credential_store,
            session_token: &session_token,
            filter: &filter,
            tls_connector: &tls_connector,
            default_tls_config: &tls_config_arc,
            upstream_pool: &upstream_pool,
            audit_log: Some(&audit_log),
            capture_store: &capture_store,
            require_auth: false,
            rate_limiter: &crate::rate_limit::RouteRateLimiter::default(),
            bounds: ReverseBounds::PRODUCTION,
        };

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (connect_result, accept_result) =
            tokio::join!(tokio::net::TcpStream::connect(addr), listener.accept());
        let mut server_stream = accept_result.unwrap().0;
        let mut client_conn = connect_result.unwrap();

        let first_line = format!("GET {request_path} HTTP/1.1");
        let remaining_header = b"Host: localhost\r\n\r\n";
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(8),
            handle_reverse_proxy(
                &first_line,
                &mut server_stream,
                &crate::http_headers::parse_request_headers(remaining_header).unwrap(),
                &ctx,
                &[],
            ),
        )
        .await;
        drop(server_stream);
        let response = read_to_string(&mut client_conn).await;

        let was_accepted = match (acceptor, origin) {
            (Some(acceptor), _) => {
                // Signal-based observation: the acceptor sends the moment the
                // origin sees a connection.
                let seen = accept_rx
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .is_ok();
                stop.store(true, Ordering::SeqCst);
                acceptor.join().unwrap();
                seen
            }
            (None, Some(origin)) => match origin.accept() {
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => false,
                Ok(_) => true,
                Err(e) => panic!("origin accept failed unexpectedly: {e}"),
            },
            (None, None) => unreachable!("one of acceptor/origin is always set"),
        };
        (response, was_accepted)
    }

    async fn ghsa_8r33_assert_blocked(
        gate: GhsaGate,
        allow_glob: &str,
        base: &str,
        request_path: &str,
    ) {
        let (response, accepted) =
            ghsa_8r33_drive(gate, allow_glob, base, request_path, false).await;
        assert!(
            response.starts_with("HTTP/1.1 403"),
            "{request_path} (base '{base}'): expected 403, got {response:?}"
        );
        assert!(
            !accepted,
            "{request_path} (base '{base}'): request reached the upstream origin"
        );
    }

    #[tokio::test]
    async fn ghsa_8r33_gate_denies_exploit_paths_and_never_forwards() {
        for gate in [GhsaGate::Legacy, GhsaGate::Policy] {
            for p in [
                "/svc/v1/public/../secrets/token",
                "/svc/v1/public/..;x/secrets/token",
                "/svc/v1/public/%2e%2e/secrets/token",
                "/svc/v1/public/%252e%252e/secrets/token",
                "/svc/v1/public/..%5csecrets/token",
                "/svc/v1/secrets#/../public/token",
                "/svc/v1/secrets//../public/x",
            ] {
                ghsa_8r33_assert_blocked(gate, "/v1/public/**", "", p).await;
            }
        }
    }

    #[tokio::test]
    async fn ghsa_8r33_gate_denies_above_root_escape_incl_base_path_upstream() {
        for gate in [GhsaGate::Legacy, GhsaGate::Policy] {
            for base in ["", "/api"] {
                ghsa_8r33_assert_blocked(gate, "/v1/**", base, "/svc/x/../../v1/y").await;
            }
        }
    }

    #[tokio::test]
    async fn ghsa_8r33_gate_clean_path_reaches_origin() {
        for gate in [GhsaGate::Legacy, GhsaGate::Policy] {
            let (response, accepted) =
                ghsa_8r33_drive(gate, "/v1/public/**", "", "/svc/v1/public/info", true).await;
            assert!(
                !response.starts_with("HTTP/1.1 403"),
                "clean path must not be gate-denied; got {response:?}"
            );
            assert!(accepted, "clean allowed path must reach the origin");
        }
    }

    // ============================================================================
    // WR-01 — forwarded-path equality gate
    // ============================================================================

    #[tokio::test]
    async fn wr01_e2e_interior_empty_dotdot_blocked() {
        for gate in [GhsaGate::Legacy, GhsaGate::Policy] {
            ghsa_8r33_assert_blocked(gate, "/v1/public/**", "", "/svc/v1/secrets//../public/x")
                .await;
        }
    }

    #[tokio::test]
    async fn wr01_e2e_fragment_blocked() {
        for gate in [GhsaGate::Legacy, GhsaGate::Policy] {
            ghsa_8r33_assert_blocked(gate, "/v1/public/**", "", "/svc/v1/secrets#/../public/x")
                .await;
        }
    }

    #[tokio::test]
    async fn wr01_e2e_benign_encoded_path_and_query_reach_origin() {
        for base in ["", "/api"] {
            let (response, accepted) = ghsa_8r33_drive(
                GhsaGate::None,
                "",
                base,
                "/svc/v1/a%20b/%69?x=1&y=/../",
                true,
            )
            .await;
            assert!(
                !response.starts_with("HTTP/1.1 403"),
                "benign path must not be gate-denied (base '{base}'); got {response:?}"
            );
            assert!(accepted, "benign path must reach origin (base '{base}')");
        }
    }

    /// A route with no endpoint constraint never runs the ambiguity check, so
    /// here the forwarded-path gate is the only control: a `#` (which the URL
    /// parser would truncate at) must be refused, not forwarded truncated.
    #[tokio::test]
    async fn wr01_e2e_gate_alone_blocks_on_unconstrained_route() {
        for p in [
            "/svc/v1/secrets#/../public/x",
            "/svc/v1/secrets//../public/x",
        ] {
            let (response, accepted) = ghsa_8r33_drive(GhsaGate::None, "", "", p, false).await;
            // For `//..` the matcher resolves to `/v1/public/x` while the wire
            // path is `/v1/secrets/public/x`, so the gate refuses it too.
            assert!(
                response.starts_with("HTTP/1.1 403"),
                "{p}: expected 403, got {response:?}"
            );
            assert!(!accepted, "{p}: reached the origin");
        }
    }

    #[test]
    fn wr01_differential_hard_coded_exploits_rejected() {
        use crate::config::forward_path_matches_policy;
        for (req, wire) in [
            ("/v1/secrets#/../public/x", "/v1/secrets"),
            ("/v1/secrets//../public/x", "/v1/secrets/public/x"),
            ("/v1/public\\..\\secrets/x", "/v1/secrets/x"),
        ] {
            assert!(
                !forward_path_matches_policy("http://127.0.0.1:9", req, wire),
                "{req} vs {wire} must be rejected"
            );
        }
        // And via the real url crate, not a hand-written wire path.
        for req in [
            "/v1/secrets#/../public/x",
            "/v1/secrets//../public/x",
            "/v1/public\\..\\secrets/x",
        ] {
            let url = format!("http://127.0.0.1:9{req}");
            let (_, _, _, wire) = parse_upstream_url(&url).unwrap();
            assert!(
                !forward_path_matches_policy("http://127.0.0.1:9", req, &wire),
                "{req} (wire {}) must be rejected",
                wire.as_str()
            );
        }
    }

    /// `resolve_upstream_target` is the single forward-gate used by all three
    /// forwarding sites: equal paths pass, any normalization mismatch yields
    /// `None` (the caller then fails closed with 403).
    #[test]
    fn wr01_resolve_upstream_target_behavior_literal_rows() {
        // (route_upstream, request_path, expect_forwarded)
        let rows: [(&str, &str, bool); 8] = [
            ("http://127.0.0.1:1", "/v1/public/info", true),
            ("http://127.0.0.1:1", "/v1/a%20b/%69?x=1", true),
            ("http://127.0.0.1:1/api", "/v1/public/info", true),
            ("http://127.0.0.1:1", "/v1/secrets#/../public/x", false),
            ("http://127.0.0.1:1", "/v1/secrets//../public/x", false),
            ("http://127.0.0.1:1", "/v1/public\\..\\secrets/x", false),
            ("http://127.0.0.1:1/api", "/v1/secrets#/../public/x", false),
            ("http://127.0.0.1:1", "/v1/secrets#frag", false),
        ];
        for (route, req, expect) in rows {
            let url = format!("{}{}", route.trim_end_matches('/'), req);
            let got = resolve_upstream_target(route, req, &url)
                .unwrap_or_else(|e| panic!("{req}: parse failed: {e}"));
            assert_eq!(
                got.is_some(),
                expect,
                "{req} (route {route}): forwarded={:?}",
                got
            );
        }
        // On a pass the parsed scheme/host/port/wire path are returned intact.
        let (scheme, host, port, wire) = resolve_upstream_target(
            "http://127.0.0.1:1",
            "/v1/public/info",
            "http://127.0.0.1:1/v1/public/info",
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            (scheme, host.as_str(), port, wire.as_str()),
            (UpstreamScheme::Http, "127.0.0.1", 1, "/v1/public/info")
        );
    }

    /// Production text of a source file: every top-level `#[cfg(test)]` item
    /// removed (item-aware, the whole file; 126.1-65), comment-only lines
    /// removed.
    fn wr01_production_text(file: &str) -> String {
        super::reverse_close_tests::production_text_of(file)
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn wr01_structural_all_upstream_parses_are_gated() {
        let prod = wr01_production_text("reverse.rs");
        super::reverse_close_tests::assert_full_reverse_production(&prod);
        let direct = prod
            .lines()
            .filter(|l| l.contains("parse_upstream_url(") && !l.contains("fn parse_upstream_url"))
            .count();
        assert_eq!(
            direct, 1,
            "parse_upstream_url must be called only by resolve_upstream_target"
        );
        assert_eq!(
            prod.matches("Url::parse").count(),
            1,
            "reverse.rs must contain exactly one Url::parse (inside parse_upstream_url)"
        );

        // Each call site is followed by a check_host before the next site.
        let needle = "resolve_upstream_target(";
        let mut sites = 0usize;
        let mut rest = prod.as_str();
        while let Some(i) = rest.find(needle) {
            let line_start = rest[..i].rfind('\n').map_or(0, |n| n + 1);
            let is_def = rest[line_start..i].contains("fn ");
            let after = &rest[i + needle.len()..];
            if !is_def {
                sites += 1;
                // The two SPIFFE gate helpers hold their own call; their
                // handlers are checked for helper-then-check_host below.
                let abs = prod.len() - rest.len() + i;
                let enclosing_fn = prod[..abs].rfind("\nasync fn ").map(|n| &prod[n + 1..abs]);
                let in_helper = enclosing_fn.is_some_and(|f| {
                    f.starts_with("async fn spiffe_route_forward_gate(")
                        || f.starts_with("async fn spiffe_assertion_forward_gate(")
                });
                if !in_helper {
                    let next_check = after.find("check_host");
                    let next_site = after.find(needle).unwrap_or(usize::MAX);
                    assert!(
                        next_check.is_some_and(|c| c < next_site),
                        "call site {sites} must be followed by check_host before the next site"
                    );
                }
            }
            rest = after;
        }
        assert!(sites >= 3, "expected >= 3 gated call sites, got {sites}");

        // Each SPIFFE helper body holds both the gate and the denial.
        for helper in [
            "async fn spiffe_route_forward_gate(",
            "async fn spiffe_assertion_forward_gate(",
        ] {
            let start = prod
                .find(helper)
                .unwrap_or_else(|| panic!("missing {helper}"));
            let body = &prod[start..];
            let end = body.find("\n\x7d").unwrap_or(body.len());
            let body = &body[..end];
            assert!(
                body.contains("resolve_upstream_target(")
                    && body.contains("deny_forward_path_mismatch("),
                "{helper} must contain the gate and the denial"
            );
        }
    }

    #[test]
    fn wr01_structural_url_parse_allowlist() {
        // agent_key.rs parses only the supervisor's own popeye base URL (never a
        // request-derived or route-upstream URL), so it is not a forward-gate site.
        // config.rs (added 126.1-65, once the scan read the whole file and not
        // the prefix before its first `#[cfg(test)]`): its one production
        // parse is in `forward_path_matches_policy`, the forward-path gate's
        // own comparison, called from reverse.rs's `resolve_upstream_target`; it
        // parses the configured route upstream and fails closed on error.
        let allow = [
            "oauth2.rs",
            "route.rs",
            "server.rs",
            "reverse.rs",
            "agent_key.rs",
            "config.rs",
        ];
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        for entry in std::fs::read_dir(&dir).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            if !name.ends_with(".rs") || allow.contains(&name.as_str()) {
                continue;
            }
            let prod = wr01_production_text(&name);
            assert!(
                !prod.contains("Url::parse"),
                "{name} parses URLs but is not on the WR-01 allowlist; gate it or review"
            );
        }
    }

    /// Production source of a file: every top-level `#[cfg(test)]` module is
    /// removed (they are interleaved with production code in reverse.rs).
    fn production_source(src: &str) -> String {
        let lines: Vec<&str> = src.lines().collect();
        let mut out = String::new();
        let mut i = 0;
        while i < lines.len() {
            let opens_test_mod = lines[i] == "#[cfg(test)]"
                && lines[i + 1..]
                    .iter()
                    .take(3)
                    .find(|l| !l.starts_with("#["))
                    .is_some_and(|l| l.starts_with("mod ") || l.starts_with("pub(crate) mod "));
            if opens_test_mod {
                // `\x7d` is a closing brace, spelled so the brace-depth
                // heuristic in tests/payload_surface_scan.rs stays balanced.
                while i < lines.len() && lines[i] != "\x7d" {
                    i += 1;
                }
                i += 1;
                continue;
            }
            out.push_str(lines[i]);
            out.push('\n');
            i += 1;
        }
        out
    }

    /// A-WR-04: every request-body read goes through `read_request_body`
    /// (three reverse handlers + the forward path) and no other
    /// `read_exact` remains in production code of either file.
    #[test]
    fn body_read_helper_used_everywhere() {
        let reverse = production_source(include_str!("reverse.rs"));
        let server = production_source(include_str!("server.rs"));
        let calls = |s: &str| {
            s.matches("read_request_body(").count() - s.matches("fn read_request_body(").count()
        };
        assert_eq!(calls(&reverse), 3, "reverse.rs body-read call sites");
        assert_eq!(calls(&server), 1, "server.rs body-read call sites");
        assert_eq!(
            reverse.matches(".read_exact(").count(),
            1,
            "the only read_exact in reverse.rs is the one inside read_request_body"
        );
        let helper_start = reverse.find("fn read_request_body(").unwrap();
        let helper_end = helper_start + reverse[helper_start..].find("\n\x7d\n").unwrap();
        let in_helper = reverse[helper_start..helper_end]
            .matches(".read_exact(")
            .count();
        assert_eq!(in_helper, 1, "read_exact must sit inside read_request_body");
        assert_eq!(server.matches(".read_exact(").count(), 0, "server.rs");
        // Non-vacuity: the stripper keeps production code and drops tests.
        assert!(reverse.contains("async fn handle_reverse_proxy("));
        assert!(!reverse.contains("fn body_read_helper_used_everywhere("));
        assert!(server.contains("async fn handle_forward_http("));
        assert!(!server.contains("fn header_read_deadline_idle_connection("));
    }

    /// A-WR-04: `read_request_body` returns `TimedOut` (not an error, not a
    /// short body) when the declared body does not arrive in time, uses the
    /// pre-buffered bytes first, and refuses an oversized declared length
    /// without reading.
    #[tokio::test]
    async fn body_read_helper_deadline_and_limits() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (c, a) = tokio::join!(TcpStream::connect(addr), listener.accept());
        let mut server = a.unwrap().0;
        let mut client = c.unwrap();

        let r = read_request_body(&mut server, b"abc", None, 10, Duration::from_secs(1))
            .await
            .unwrap();
        assert!(matches!(r, BodyRead::Complete(ref b) if b.is_empty()));

        let r = read_request_body(&mut server, b"", Some(11), 10, Duration::from_secs(1))
            .await
            .unwrap();
        assert!(matches!(r, BodyRead::TooLarge));

        client.write_all(b"de").await.unwrap();
        let r = read_request_body(&mut server, b"abc", Some(5), 10, Duration::from_secs(5))
            .await
            .unwrap();
        assert!(
            matches!(r, BodyRead::Complete(ref b) if b == b"abcde"),
            "{r:?}"
        );

        let start = std::time::Instant::now();
        let r = read_request_body(&mut server, b"", Some(4), 10, Duration::from_millis(200))
            .await
            .unwrap();
        assert!(matches!(r, BodyRead::TimedOut), "{r:?}");
        assert!(start.elapsed() < Duration::from_secs(3));
    }
}

// ============================================================================
// WR-02 / IN-03 — log and error redaction tests
// ============================================================================

/// Minimal in-process `tracing` capture used by the `wr02_` tests across the
/// crate. Records every event (message and fields) at TRACE, so a test can
/// assert that no secret appears in any event at any level.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod wr02_capture {
    use std::fmt::Write as _;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use tracing::field::{Field, Visit};

    /// Shared list of formatted events.
    pub(crate) type Events = Arc<Mutex<Vec<String>>>;

    struct FieldWriter<'a>(&'a mut String);

    impl Visit for FieldWriter<'_> {
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            let _ = write!(self.0, " {}={:?}", field.name(), value);
        }
    }

    struct Recorder {
        events: Events,
        next_id: AtomicU64,
    }

    impl tracing::Subscriber for Recorder {
        fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(self.next_id.fetch_add(1, Ordering::SeqCst))
        }
        fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
        fn event(&self, event: &tracing::Event<'_>) {
            let mut line = format!("{} {}", event.metadata().level(), event.metadata().target());
            event.record(&mut FieldWriter(&mut line));
            self.events.lock().unwrap().push(line);
        }
        fn enter(&self, _: &tracing::span::Id) {}
        fn exit(&self, _: &tracing::span::Id) {}
    }

    /// Install a thread-local recorder. Use only on a current-thread runtime
    /// (the `#[tokio::test]` default) so every event stays on this thread.
    pub(crate) fn install() -> (Events, tracing::subscriber::DefaultGuard) {
        let events: Events = Arc::new(Mutex::new(Vec::new()));
        let guard = tracing::subscriber::set_default(Recorder {
            events: Arc::clone(&events),
            next_id: AtomicU64::new(1),
        });
        (events, guard)
    }

    /// Snapshot of the captured events.
    pub(crate) fn snapshot(events: &Events) -> Vec<String> {
        events.lock().unwrap().clone()
    }

    /// Assert the capture is non-empty and no event contains any needle.
    pub(crate) fn assert_clean(events: &Events, needles: &[&str]) {
        let captured = snapshot(events);
        assert!(!captured.is_empty(), "log capture was empty (vacuous)");
        for needle in needles {
            assert!(!needle.is_empty());
            for line in &captured {
                assert!(
                    !line.to_lowercase().contains(&needle.to_lowercase()),
                    "secret {needle:?} leaked into a tracing event: {line}"
                );
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod wr02_tests {
    use super::*;
    use crate::config::{EndpointRule, RouteConfig};
    use crate::reverse::wr02_capture as cap;

    const PHANTOM: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";
    const REAL: &str = "R3alS3cretCredentialValue";

    fn pct_all(s: &str, upper: bool) -> String {
        s.bytes()
            .map(|b| {
                if upper {
                    format!("%{b:02X}")
                } else {
                    format!("%{b:02x}")
                }
            })
            .collect()
    }

    fn target(upstream: &str, path: &str, phantom: &str) -> String {
        RedactedTarget {
            upstream,
            path,
            phantom,
        }
        .to_string()
    }

    // ---- RedactedTarget rule ------------------------------------------------

    #[test]
    fn wr02_redacted_target_masks_secrets() {
        // raw phantom segment
        let out = target("", &format!("/bot{PHANTOM}/getMe"), PHANTOM);
        assert_eq!(out, "/[phantom]/getMe");
        // percent-encoded phantom, upper and lower hex digits
        for upper in [true, false] {
            let out = target("", &format!("/v1/{}/x", pct_all(PHANTOM, upper)), PHANTOM);
            assert_eq!(out, "/v1/[phantom]/x", "encoded (upper={upper})");
        }
        // case-insensitive on the decoded form
        let out = target("", &format!("/BOT{}/x", PHANTOM.to_uppercase()), PHANTOM);
        assert_eq!(out, "/[phantom]/x");
        // query values never shown
        let out = target(
            "",
            &format!("/v1/models?api_key={PHANTOM}&q=secret"),
            PHANTOM,
        );
        assert_eq!(out, "/v1/models?[redacted]");
        assert!(!out.contains("secret"));
        // nothing secret: unchanged
        assert_eq!(
            target("", "/v1/chat/completions", PHANTOM),
            "/v1/chat/completions"
        );
        // empty path
        assert_eq!(target("", "", PHANTOM), "");
        // upstream userinfo stripped
        let out = target(
            "https://user:PASSWORD@api.example.com:8443",
            "/v1/x",
            PHANTOM,
        );
        assert_eq!(out, "https://api.example.com:8443/v1/x");
        assert!(!out.contains("PASSWORD") && !out.contains("user"));
        assert_eq!(
            strip_userinfo("https://u:p@host/base?k=SECRET#frag"),
            "https://host/base?[redacted]"
        );
    }

    #[test]
    fn wr02_redacted_target_edge_cases() {
        // Empty session token: phantom redaction skipped, query still redacted,
        // nothing inserted between characters.
        let out = target("", "/v1/abc/x?k=SECRET", "");
        assert_eq!(out, "/v1/abc/x?[redacted]");
        // Embedded phantom: whole segment replaced.
        let out = target("", &format!("/prefix{PHANTOM}suffix/x"), PHANTOM);
        assert_eq!(out, "/[phantom]/x");
        // Invalid UTF-8 and malformed % sequences never panic (lossy decode).
        for raw in ["/%", "/%G1", "/%FF%FE", "/a%2", "/%ZZ%", "/%C3%28"] {
            let out = target("", raw, PHANTOM);
            assert!(out.starts_with('/'), "{raw}: {out}");
        }
        // Malformed encoding next to a phantom still redacts the phantom.
        let out = target("", &format!("/%FF/{PHANTOM}"), PHANTOM);
        assert!(!out.contains(PHANTOM), "{out}");
    }

    // ---- harness ------------------------------------------------------------

    struct Run {
        result: Result<()>,
        response: String,
        upstream_received: String,
        audit: Vec<nono::undo::NetworkAuditEvent>,
    }

    fn cred(mode: InjectMode) -> crate::credential::LoadedCredential {
        crate::credential::LoadedCredential {
            inject_mode: mode.clone(),
            raw_credential: Zeroizing::new(REAL.to_string()),
            header_name: "Authorization".to_string(),
            header_value: Zeroizing::new(format!("Bearer {REAL}")),
            path_pattern: matches!(mode, InjectMode::UrlPath).then(|| "/bot{}/".to_string()),
            path_replacement: None,
            query_param_name: matches!(mode, InjectMode::QueryParam).then(|| "api_key".to_string()),
        }
    }

    /// Request header block used by every test that does not supply its own.
    const DEFAULT_HEADER: &[u8] = b"Host: localhost\r\n\r\n";

    async fn drive(
        mode: InjectMode,
        request_path: &str,
        require_auth: bool,
        endpoint_rules: Vec<EndpointRule>,
    ) -> Run {
        drive_with_header(
            Some(mode),
            request_path,
            require_auth,
            endpoint_rules,
            DEFAULT_HEADER,
        )
        .await
    }

    /// Like `drive`, with a caller-chosen request header block and an optional
    /// credential (`None` = a no-credential, L7-filter-only route).
    async fn drive_with_header(
        mode: Option<InjectMode>,
        request_path: &str,
        require_auth: bool,
        endpoint_rules: Vec<EndpointRule>,
        remaining_header: &[u8],
    ) -> Run {
        drive_with_limiter(
            mode,
            request_path,
            require_auth,
            endpoint_rules,
            remaining_header,
            &crate::rate_limit::RouteRateLimiter::default(),
        )
        .await
    }

    /// Like `drive_with_header`, sharing a caller-owned rate limiter across
    /// calls so a test can exhaust a route's bucket (NETH-05).
    async fn drive_with_limiter(
        mode: Option<InjectMode>,
        request_path: &str,
        require_auth: bool,
        endpoint_rules: Vec<EndpointRule>,
        remaining_header: &[u8],
        rate_limiter: &crate::rate_limit::RouteRateLimiter,
    ) -> Run {
        let (origin_port, cert_der, origin_handle) =
            capture_egress_tests::spawn_hermetic_tls_upstream().await;

        let routes = vec![RouteConfig {
            spiffe: None,
            prefix: "svc".to_string(),
            upstream: format!("https://127.0.0.1:{origin_port}"),
            credential_key: None,
            inject_mode: Default::default(),
            inject_header: "Authorization".to_string(),
            credential_format: None,
            path_pattern: None,
            path_replacement: None,
            query_param_name: None,
            env_var: None,
            endpoint_rules,
            tls_ca: None,
            oauth2: None,
            aws_auth: None,
            capture: None,
            endpoint_policy: None,
        }];
        let route_store = RouteStore::load(&routes).await.unwrap();
        let mut credential_store = CredentialStore::empty();
        if let Some(mode) = mode {
            credential_store.insert_for_test("svc".to_string(), cred(mode));
        }
        let session_token = Zeroizing::new(PHANTOM.to_string());
        let filter = ProxyFilter::allow_all();
        let mut root_store = rustls::RootCertStore::empty();
        root_store.add(cert_der).unwrap();
        let tls_config = Arc::new(
            rustls::ClientConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(root_store)
            .with_no_client_auth(),
        );
        let tls_connector = tokio_rustls::TlsConnector::from(Arc::clone(&tls_config));
        let upstream_pool = crate::pool::UpstreamPool::new(Arc::clone(&tls_config), false);
        let audit_log = audit::new_audit_log();
        let capture_store = crate::capture::CapturePhantomStore::new();
        let ctx = ReverseProxyCtx {
            route_store: &route_store,
            credential_store: &credential_store,
            session_token: &session_token,
            filter: &filter,
            tls_connector: &tls_connector,
            default_tls_config: &tls_config,
            upstream_pool: &upstream_pool,
            audit_log: Some(&audit_log),
            capture_store: &capture_store,
            require_auth,
            rate_limiter,
            bounds: ReverseBounds::PRODUCTION,
        };

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (connect_result, accept_result) =
            tokio::join!(tokio::net::TcpStream::connect(addr), listener.accept());
        let mut server_stream = accept_result.unwrap().0;
        let mut client_conn = connect_result.unwrap();

        let first_line = format!("GET {request_path} HTTP/1.1");
        let result = tokio::time::timeout(
            Duration::from_secs(8),
            handle_reverse_proxy(
                &first_line,
                &mut server_stream,
                &crate::http_headers::parse_request_headers(remaining_header).unwrap(),
                &ctx,
                &[],
            ),
        )
        .await
        .expect("handler timed out");
        if let Err(e) = &result {
            // Mirrors the server's connection-handler sink.
            debug!("Connection handler error: {}", e);
        }
        drop(server_stream);
        let mut buf = Vec::new();
        client_conn.read_to_end(&mut buf).await.unwrap();
        let upstream_received =
            match tokio::time::timeout(Duration::from_millis(500), origin_handle).await {
                Ok(joined) => String::from_utf8_lossy(&joined.unwrap()).to_string(),
                Err(_) => String::new(),
            };
        Run {
            result,
            response: String::from_utf8_lossy(&buf).to_string(),
            upstream_received,
            audit: audit::drain_audit_events(&audit_log),
        }
    }

    fn assert_run_clean(run: &Run, events: &cap::Events, needles: &[&str]) {
        cap::assert_clean(events, needles);
        let audit_dump = format!("{:?}", run.audit);
        let mut checked: Vec<String> = needles.iter().map(|n| (*n).to_string()).collect();
        if needles.contains(&PHANTOM) {
            // The phantom may be logged percent-encoded; check both hex cases.
            checked.push(pct_all(PHANTOM, true));
            checked.push(pct_all(PHANTOM, false));
        }
        // Tracing events are checked for the encoded forms too (the base
        // needles were already checked by assert_clean above).
        let extra: Vec<&str> = checked
            .iter()
            .skip(needles.len())
            .map(String::as_str)
            .collect();
        if !extra.is_empty() {
            cap::assert_clean(events, &extra);
        }
        for n in &checked {
            assert!(
                !audit_dump.contains(n.as_str()),
                "{n:?} leaked into audit: {audit_dump}"
            );
            assert!(!run.response.contains(n.as_str()), "{n:?} leaked to client");
            if let Err(e) = &run.result {
                assert!(
                    !e.to_string().contains(n.as_str()),
                    "{n:?} leaked in error: {e}"
                );
            }
        }
    }

    // ---- NETH-05 per-route rate limiting (D-14) ------------------------------

    fn svc_limiter(rpm: u32, burst: u32) -> crate::rate_limit::RouteRateLimiter {
        let mut m = std::collections::BTreeMap::new();
        m.insert(
            "svc".to_string(),
            crate::rate_limit::RouteRateLimitConfig {
                requests_per_minute: rpm,
                burst,
            },
        );
        crate::rate_limit::RouteRateLimiter::new(&m)
    }

    /// Beyond burst on a limited route: 429 + Retry-After, an audit entry whose
    /// reason is "rate limited" naming the route only, and no upstream contact.
    #[tokio::test]
    async fn neth05_limited_route_beyond_burst_gets_429_without_upstream() {
        // 1 rpm = 60 s per token: far beyond MAX_RATE_LIMIT_DELAY, so Denied.
        let limiter = svc_limiter(1, 1);
        let path = format!("/svc/v1/models?api_key={PHANTOM}");
        let first = drive_with_limiter(
            Some(InjectMode::QueryParam),
            &path,
            true,
            vec![],
            DEFAULT_HEADER,
            &limiter,
        )
        .await;
        first
            .result
            .as_ref()
            .expect("first request is within burst");
        assert!(
            !first.response.starts_with("HTTP/1.1 429"),
            "{}",
            first.response
        );
        let second = drive_with_limiter(
            Some(InjectMode::QueryParam),
            &path,
            true,
            vec![],
            DEFAULT_HEADER,
            &limiter,
        )
        .await;
        assert!(
            second.response.starts_with("HTTP/1.1 429"),
            "{}",
            second.response
        );
        assert!(
            second.response.contains("\r\nRetry-After: "),
            "{}",
            second.response
        );
        assert!(
            second.upstream_received.is_empty(),
            "no upstream connection on a rate-limited request: {}",
            second.upstream_received
        );
        let reasons: Vec<String> = second
            .audit
            .iter()
            .filter_map(|e| e.reason.clone())
            .collect();
        assert!(
            reasons
                .iter()
                .any(|r| r.starts_with("rate limited") && r.contains("svc")),
            "{reasons:?}"
        );
    }

    /// A request past burst whose token arrives within the bounded delay is
    /// held, then forwarded (not denied).
    #[tokio::test]
    async fn neth05_delayed_request_waits_then_is_forwarded() {
        // 120 rpm = one token per 500 ms, inside MAX_RATE_LIMIT_DELAY.
        let limiter = svc_limiter(120, 1);
        let path = "/svc/v1/models";
        let _ = drive_with_limiter(
            Some(InjectMode::Header),
            path,
            false,
            vec![],
            DEFAULT_HEADER,
            &limiter,
        )
        .await;
        let started = std::time::Instant::now();
        let run = drive_with_limiter(
            Some(InjectMode::Header),
            path,
            false,
            vec![],
            DEFAULT_HEADER,
            &limiter,
        )
        .await;
        assert!(
            !run.response.starts_with("HTTP/1.1 429"),
            "{}",
            run.response
        );
        assert!(
            started.elapsed() >= Duration::from_millis(400),
            "second request must have waited for its token: {:?}",
            started.elapsed()
        );
    }

    #[tokio::test]
    async fn neth05_unlimited_route_is_unaffected() {
        // A limit keyed to a different route must not touch "svc".
        let mut m = std::collections::BTreeMap::new();
        m.insert(
            "other".to_string(),
            crate::rate_limit::RouteRateLimitConfig {
                requests_per_minute: 1,
                burst: 1,
            },
        );
        let other_only = crate::rate_limit::RouteRateLimiter::new(&m);
        for _ in 0..3 {
            let run = drive_with_limiter(
                Some(InjectMode::Header),
                "/svc/v1/models",
                true,
                vec![],
                DEFAULT_HEADER,
                &other_only,
            )
            .await;
            assert!(
                !run.response.starts_with("HTTP/1.1 429"),
                "{}",
                run.response
            );
        }
    }

    /// The 429 body, headers and audit entry never carry the credential,
    /// phantom token or Authorization value, in any inject mode.
    #[tokio::test]
    async fn neth05_rate_limited_response_leaks_nothing_in_every_mode() {
        for (mode, path) in [
            (InjectMode::Header, "/svc/v1/models".to_string()),
            (InjectMode::UrlPath, format!("/svc/bot{PHANTOM}/getMe")),
            (
                InjectMode::QueryParam,
                format!("/svc/v1/models?api_key={PHANTOM}"),
            ),
            (InjectMode::BasicAuth, "/svc/v1/models".to_string()),
        ] {
            let (events, _guard) = cap::install();
            let limiter = svc_limiter(1, 1);
            let hdr = format!(
                "Host: localhost
Authorization: Bearer {PHANTOM}

"
            );
            let _ = drive_with_limiter(
                Some(mode.clone()),
                &path,
                true,
                vec![],
                hdr.as_bytes(),
                &limiter,
            )
            .await;
            let run = drive_with_limiter(
                Some(mode.clone()),
                &path,
                true,
                vec![],
                hdr.as_bytes(),
                &limiter,
            )
            .await;
            assert!(
                run.response.starts_with("HTTP/1.1 429"),
                "{mode:?}: {}",
                run.response
            );
            assert!(
                run.audit.iter().any(|e| e
                    .reason
                    .as_deref()
                    .is_some_and(|r| r.starts_with("rate limited"))),
                "{mode:?}: {:?}",
                run.audit
            );
            assert_run_clean(&run, &events, &[REAL, PHANTOM]);
        }
    }

    // ---- forwarding / audit sinks -------------------------------------------

    #[tokio::test]
    async fn wr02_log_capture_url_path() {
        let (events, _guard) = cap::install();
        let run = drive(
            InjectMode::UrlPath,
            &format!("/svc/bot{PHANTOM}/getMe"),
            true,
            vec![],
        )
        .await;
        run.result.as_ref().expect("request must succeed");
        assert!(
            run.upstream_received.contains(REAL),
            "sanity: the real credential must have been injected: {}",
            run.upstream_received
        );
        assert!(cap::snapshot(&events)
            .iter()
            .any(|l| l.contains("Forwarding to upstream")));
        assert_run_clean(&run, &events, &[REAL, PHANTOM]);
        assert!(
            run.audit.iter().any(|e| e.path.is_some()),
            "expected an audited request path: {:?}",
            run.audit
        );
    }

    /// An encoded phantom in the url_path request: the endpoint-rule denial
    /// must leak neither the real credential nor the raw / percent-encoded
    /// (either hex case) phantom into audit, response, error or tracing.
    #[tokio::test]
    async fn wr02_encoded_phantom_denial_leaks_nothing() {
        let (events, _guard) = cap::install();
        let run = drive(
            InjectMode::UrlPath,
            &format!("/svc/bot{}/getMe", pct_all(PHANTOM, true)),
            true,
            vec![EndpointRule {
                method: "GET".to_string(),
                path: "/v1/allowed/**".to_string(),
            }],
        )
        .await;
        assert!(run.response.starts_with("HTTP/1.1 403"), "{}", run.response);
        assert!(
            run.audit.iter().any(|e| e.reason.is_some()),
            "denial must be audited: {:?}",
            run.audit
        );
        assert!(
            !run.upstream_received.contains(REAL),
            "real credential reached origin on a denied request"
        );
        assert_run_clean(&run, &events, &[REAL, PHANTOM]);
    }

    #[tokio::test]
    async fn wr02_log_capture_query_param() {
        let (events, _guard) = cap::install();
        let run = drive(
            InjectMode::QueryParam,
            &format!("/svc/v1/models?api_key={PHANTOM}&x=1"),
            true,
            vec![],
        )
        .await;
        run.result.as_ref().expect("request must succeed");
        assert!(run.upstream_received.contains(REAL), "sanity: injected");
        assert!(cap::snapshot(&events)
            .iter()
            .any(|l| l.contains("Forwarding to upstream")));
        assert_run_clean(&run, &events, &[REAL, PHANTOM]);
    }

    #[tokio::test]
    async fn wr02_pattern_mismatch_error_lacks_phantom() {
        // Auth skipped so the transform (not the validator) reports the
        // mismatch, as in the standalone no-auth flow.
        let (events, _guard) = cap::install();
        let run = drive(
            InjectMode::UrlPath,
            &format!("/svc/other/{PHANTOM}?k={PHANTOM}"),
            false,
            vec![],
        )
        .await;
        let err = run.result.as_ref().expect_err("pattern must not match");
        assert!(err.to_string().contains("pattern"), "{err}");
        assert_run_clean(&run, &events, &[PHANTOM, REAL]);
    }

    #[tokio::test]
    async fn wr02_unknown_service_error_lacks_query() {
        let (events, _guard) = cap::install();
        let run = drive(
            InjectMode::UrlPath,
            &format!("/nosuch?api_key={PHANTOM}"),
            true,
            vec![],
        )
        .await;
        assert!(run.result.is_err());
        assert_run_clean(&run, &events, &[PHANTOM, "api_key"]);
    }

    #[tokio::test]
    async fn wr02_audit_reason_lacks_phantom() {
        for request_path in [
            format!("/svc/bot{PHANTOM}/getMe"),
            format!("/svc/bot{}/getMe", pct_all(PHANTOM, true)),
            format!("/svc/v1/x?api_key={PHANTOM}"),
        ] {
            let (events, _guard) = cap::install();
            let run = drive(
                InjectMode::UrlPath,
                &request_path,
                true,
                vec![EndpointRule {
                    method: "GET".to_string(),
                    path: "/v1/allowed/**".to_string(),
                }],
            )
            .await;
            assert!(run.response.starts_with("HTTP/1.1 403"), "{}", run.response);
            let reasons: Vec<&str> = run
                .audit
                .iter()
                .filter_map(|e| e.reason.as_deref())
                .collect();
            assert!(!reasons.is_empty(), "denial must be audited");
            for r in reasons {
                assert!(!r.contains(PHANTOM), "phantom in audit reason: {r}");
                assert!(
                    !r.to_lowercase()
                        .contains(&pct_all(PHANTOM, true).to_lowercase()),
                    "encoded phantom in audit reason: {r}"
                );
            }
            assert_run_clean(&run, &events, &[PHANTOM]);
        }
    }

    // ---- WR-D: auth-failure sinks and the shared SPIFFE audit path --------------

    /// A wrong client token, distinct from every other needle.
    const WRONG: &str = "Wr0ngClientTokenValue";

    fn assert_auth_failure(run: &Run, status: &str) {
        assert!(
            run.response.starts_with(&format!("HTTP/1.1 {status}")),
            "expected {status}, got: {}",
            run.response
        );
        assert!(
            run.audit.iter().any(|e| matches!(
                e.denial_category,
                Some(nono::undo::NetworkAuditDenialCategory::AuthenticationFailed)
            ) && e.reason.is_some()),
            "authentication failure must be audited with a reason: {:?}",
            run.audit
        );
        assert!(
            run.upstream_received.is_empty(),
            "upstream must not be contacted on an auth failure"
        );
    }

    #[test]
    fn wr02_spiffe_audit_path_masks_secrets() {
        let out = spiffe_audit_path(&format!("/v1/{PHANTOM}/x?token={REAL}"), PHANTOM);
        assert_eq!(out, "/v1/[phantom]/x?[redacted]");
        for upper in [true, false] {
            let out = spiffe_audit_path(&format!("/v1/{}/x", pct_all(PHANTOM, upper)), PHANTOM);
            assert_eq!(out, "/v1/[phantom]/x", "encoded (upper={upper})");
        }
        assert_eq!(spiffe_audit_path("/v1/ok", PHANTOM), "/v1/ok");
    }

    #[tokio::test]
    async fn wr02_header_mode_auth_failure_leaks_nothing() {
        for header in [
            format!("Host: localhost\r\nAuthorization: Bearer {WRONG}\r\n\r\n"),
            "Host: localhost\r\n\r\n".to_string(),
        ] {
            let (events, _guard) = cap::install();
            let run = drive_with_header(
                Some(InjectMode::Header),
                "/svc/v1/models",
                true,
                vec![],
                header.as_bytes(),
            )
            .await;
            assert_auth_failure(&run, "401");
            assert_run_clean(&run, &events, &[REAL, PHANTOM, WRONG]);
        }
    }

    #[tokio::test]
    async fn wr02_basic_auth_mode_auth_failure_leaks_nothing() {
        use base64::Engine as _;
        let basic = base64::engine::general_purpose::STANDARD.encode(format!("user:{WRONG}"));
        for header in [
            format!("Host: localhost\r\nAuthorization: Basic {basic}\r\n\r\n"),
            "Host: localhost\r\n\r\n".to_string(),
        ] {
            let (events, _guard) = cap::install();
            let run = drive_with_header(
                Some(InjectMode::BasicAuth),
                "/svc/v1/models",
                true,
                vec![],
                header.as_bytes(),
            )
            .await;
            assert_auth_failure(&run, "401");
            assert_run_clean(&run, &events, &[REAL, PHANTOM, WRONG, &basic]);
        }
    }

    #[tokio::test]
    async fn wr02_require_auth_failure_leaks_nothing() {
        for header in [
            format!("Host: localhost\r\nProxy-Authorization: Bearer {WRONG}\r\n\r\n"),
            "Host: localhost\r\n\r\n".to_string(),
        ] {
            let (events, _guard) = cap::install();
            let run =
                drive_with_header(None, "/svc/v1/models", true, vec![], header.as_bytes()).await;
            assert_auth_failure(&run, "407");
            assert_run_clean(&run, &events, &[REAL, PHANTOM, WRONG]);
        }
    }

    // ---- parse errors ---------------------------------------------------------

    #[test]
    fn wr02_parse_error_lacks_url() {
        for bad in [
            "https://user:SECRET@host:notaport/p?key=SECRET",
            "ftp://user:SECRET@host/p?key=SECRET",
            "file:///p?key=SECRET",
        ] {
            let err = parse_upstream_url(bad).expect_err(bad);
            assert!(!err.to_string().contains("SECRET"), "{bad}: {err}");
        }
        let err = parse_request_line("SECRET-METHOD").expect_err("short line");
        assert!(!err.to_string().contains("SECRET"), "{err}");
        // url::ParseError Display is a fixed phrase and never echoes input.
        for bad in ["https://u:SECRET@h:99999999/p", "http://[SECRET/"] {
            let e = url::Url::parse(bad).expect_err(bad);
            assert!(!e.to_string().contains("SECRET"), "{e}");
        }
        // The transform errors never echo the request path.
        let cred = Zeroizing::new(REAL.to_string());
        let e = transform_url_path("/SECRET/x?k=SECRET", "/bot{}/", "/bot{}/", &cred)
            .expect_err("no match");
        assert!(!e.to_string().contains("SECRET"), "{e}");
    }
}

// ============================================================================
// D-21 — per-site SPIFFE forward-path gate behavior tests
// ============================================================================

/// The two SPIFFE forwarding sites each delegate their forward-path gate to a
/// private helper. These tests drive each helper with a real socket pair,
/// context, and audit log. They cannot drive `handle_spiffe_route` /
/// `handle_spiffe_assertion_credential` themselves: those require a
/// `SpiffeJwtSource` (a live SPIRE Workload API connection) with no test-only
/// constructor, and adding one would change a production type.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod spiffe_gate_tests {
    use super::*;
    use crate::reverse::wr02_capture as cap;

    const SESSION: &str = "5e55105e55105e55105e55105e55105e55105e55105e55105e55105e55105e55";

    #[derive(Clone, Copy)]
    enum Site {
        Route,
        Assertion,
    }

    struct GateRun {
        outcome: Option<UpstreamTarget>,
        response: String,
        audit: Vec<nono::undo::NetworkAuditEvent>,
    }

    async fn run_gate(site: Site, route_upstream: &str, request_path: &str) -> GateRun {
        let route_store = RouteStore::empty();
        let credential_store = CredentialStore::empty();
        let session_token = Zeroizing::new(SESSION.to_string());
        let filter = ProxyFilter::allow_all();
        let tls_config = Arc::new(
            rustls::ClientConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(rustls::RootCertStore::empty())
            .with_no_client_auth(),
        );
        let tls_connector = tokio_rustls::TlsConnector::from(Arc::clone(&tls_config));
        let upstream_pool = crate::pool::UpstreamPool::new(Arc::clone(&tls_config), false);
        let audit_log = audit::new_audit_log();
        let capture_store = crate::capture::CapturePhantomStore::new();
        let ctx = ReverseProxyCtx {
            route_store: &route_store,
            credential_store: &credential_store,
            session_token: &session_token,
            filter: &filter,
            tls_connector: &tls_connector,
            default_tls_config: &tls_config,
            upstream_pool: &upstream_pool,
            audit_log: Some(&audit_log),
            capture_store: &capture_store,
            require_auth: true,
            rate_limiter: &crate::rate_limit::RouteRateLimiter::default(),
            bounds: ReverseBounds::PRODUCTION,
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (connect_result, accept_result) =
            tokio::join!(tokio::net::TcpStream::connect(addr), listener.accept());
        let mut server_stream = accept_result.unwrap().0;
        let mut client_conn = connect_result.unwrap();

        let outcome = match site {
            Site::Route => {
                spiffe_route_forward_gate(
                    &mut server_stream,
                    &ctx,
                    "svc",
                    "GET",
                    route_upstream,
                    request_path,
                )
                .await
            }
            Site::Assertion => {
                spiffe_assertion_forward_gate(
                    &mut server_stream,
                    &ctx,
                    "svc",
                    "GET",
                    route_upstream,
                    request_path,
                )
                .await
            }
        }
        .unwrap();
        drop(server_stream);
        let mut buf = Vec::new();
        client_conn.read_to_end(&mut buf).await.unwrap();
        GateRun {
            outcome,
            response: String::from_utf8_lossy(&buf).to_string(),
            audit: audit::drain_audit_events(&audit_log),
        }
    }

    const ROUTE: &str = "http://127.0.0.1:1";

    /// Request paths whose wire form diverges from what the matcher evaluated.
    fn diverging_paths() -> Vec<String> {
        vec![
            "/v1/secrets#/../public/x".to_string(),
            "/v1/secrets//../public/x".to_string(),
            "/v1/public\\..\\secrets/x".to_string(),
            format!("/v1/{SESSION}#/../public/x"),
        ]
    }

    async fn assert_denies_diverging(site: Site) {
        for path in diverging_paths() {
            let (events, _guard) = cap::install();
            let run = run_gate(site, ROUTE, &path).await;
            assert!(run.outcome.is_none(), "{path}: gate must not pass");
            assert!(
                run.response.starts_with("HTTP/1.1 403"),
                "{path}: expected 403, got {}",
                run.response
            );
            let denial = run
                .audit
                .iter()
                .find(|e| {
                    matches!(
                        e.denial_category,
                        Some(nono::undo::NetworkAuditDenialCategory::EndpointPolicy)
                    )
                })
                .unwrap_or_else(|| panic!("{path}: no EndpointPolicy denial: {:?}", run.audit));
            let reason = denial.reason.as_deref().unwrap_or("");
            assert!(
                reason.starts_with("endpoint_policy.forward_path_mismatch"),
                "{path}: reason {reason}"
            );
            let dump = format!("{:?} {}", run.audit, run.response);
            assert!(!dump.contains(SESSION), "{path}: session token leaked");
            cap::assert_clean(&events, &[SESSION]);
        }
    }

    async fn assert_passes_matching(site: Site) {
        for (upstream, path) in [
            (ROUTE, "/v1/public/info"),
            ("http://127.0.0.1:1/api", "/v1/public/info?x=1"),
        ] {
            let run = run_gate(site, upstream, path).await;
            let (scheme, host, port, wire) = run
                .outcome
                .unwrap_or_else(|| panic!("{path}: gate must pass"));
            assert_eq!(
                (scheme, host.as_str(), port),
                (UpstreamScheme::Http, "127.0.0.1", 1)
            );
            assert!(wire.ends_with(path), "wire {} vs {path}", wire.as_str());
            assert!(run.response.is_empty(), "nothing written on a pass");
            assert!(run.audit.is_empty(), "no audit event on a pass");
        }
    }

    #[tokio::test]
    async fn spiffe_route_forward_gate_denies_diverging_wire_path() {
        assert_denies_diverging(Site::Route).await;
    }

    #[tokio::test]
    async fn spiffe_assertion_forward_gate_denies_diverging_wire_path() {
        assert_denies_diverging(Site::Assertion).await;
    }

    #[tokio::test]
    async fn spiffe_route_forward_gate_passes_matching_path() {
        assert_passes_matching(Site::Route).await;
    }

    #[tokio::test]
    async fn spiffe_assertion_forward_gate_passes_matching_path() {
        assert_passes_matching(Site::Assertion).await;
    }

    /// Each handler must call its own helper, after its auth step and before
    /// `check_host` and the credential mint. This is a source-level pin for the
    /// call itself, since the handlers cannot be driven without a SPIRE source.
    #[test]
    fn spiffe_handlers_call_their_gate_before_check_host_and_mint() {
        // Item-aware production text of the whole file (126.1-65), not the
        // prefix before the first `#[cfg(test)]` substring.
        let prod = super::reverse_close_tests::production_text_of("reverse.rs");
        super::reverse_close_tests::assert_full_reverse_production(&prod);
        for (handler, helper, mint) in [
            (
                "async fn handle_spiffe_route(",
                "spiffe_route_forward_gate(",
                "managed_auth.acquire()",
            ),
            (
                "async fn handle_spiffe_assertion_credential(",
                "spiffe_assertion_forward_gate(",
                "cache.get_or_refresh()",
            ),
        ] {
            let start = prod.find(handler).unwrap();
            let body = &prod[start..];
            let end = body[1..].find("\n\x7d\n").unwrap();
            let body = &body[..end];
            let auth = body.find("validate_proxy_auth(").unwrap();
            let gate = body
                .find(helper)
                .unwrap_or_else(|| panic!("{handler}: no {helper}"));
            let check = body.find("check_host(").unwrap();
            let mint_at = body.find(mint).unwrap();
            assert!(
                auth < gate && gate < check && check < mint_at,
                "{handler}: order must be auth < gate < check_host < mint"
            );
        }
    }

    /// Each handler must pass the scheme its forward-path helper parsed from the
    /// configured upstream to `http_scheme_gate`, exactly once, after
    /// `check_host` (whose resolved addresses it consumes) and before the
    /// credential mint, and must answer 502 and return on refusal before the
    /// mint. Source-level pin for the same reason as the test above; without it
    /// no test sees this call site. Unbalanced braces in the needles are written
    /// as `\x7b`/`\x7d` to keep the payload surface scan's brace counter sound.
    #[test]
    fn spiffe_handlers_scheme_gate_parsed_scheme_before_mint() {
        // Item-aware production text of the whole file (126.1-65), not the
        // prefix before the first `#[cfg(test)]` substring.
        let prod = super::reverse_close_tests::production_text_of("reverse.rs");
        super::reverse_close_tests::assert_full_reverse_production(&prod);
        let gate_call = "if let Err(e) = http_scheme_gate( upstream_scheme, &upstream_host, \
                         upstream_port, &check.resolved_addrs, ) \x7b";
        let refusal_return = "return Ok(()); \x7d";
        for (handler, helper, mint) in [
            (
                "async fn handle_spiffe_route(",
                "spiffe_route_forward_gate(",
                "managed_auth.acquire()",
            ),
            (
                "async fn handle_spiffe_assertion_credential(",
                "spiffe_assertion_forward_gate(",
                "cache.get_or_refresh()",
            ),
        ] {
            let start = prod.find(handler).unwrap();
            let raw = &prod[start..];
            let end = raw[1..].find("\n\x7d\n").unwrap();
            let body = raw[..end].split_whitespace().collect::<Vec<_>>().join(" ");

            let bind_stmt = format!(
                "let Some((upstream_scheme, upstream_host, upstream_port, \
                 upstream_path_full)) = {helper}"
            );
            let bind = body
                .find(&bind_stmt)
                .unwrap_or_else(|| panic!("{handler}: scheme not bound from {helper}"));
            assert_eq!(
                body.matches("http_scheme_gate(").count(),
                1,
                "{handler}: expected exactly one http_scheme_gate call"
            );
            let gate = body.find(gate_call).unwrap_or_else(|| {
                panic!("{handler}: http_scheme_gate not fed the parsed scheme and resolved addrs")
            });
            assert!(
                !body[bind + bind_stmt.len()..gate].contains("upstream_scheme"),
                "{handler}: upstream_scheme rebound or shadowed before the scheme gate"
            );
            let check = body.find("check_host(").unwrap();
            let mint_at = body.find(mint).unwrap();
            assert!(
                bind < check && check < gate && gate < mint_at,
                "{handler}: order must be bind < check_host < scheme gate < mint"
            );
            let refusal = &body[gate..mint_at];
            let ret = refusal
                .find(refusal_return)
                .unwrap_or_else(|| panic!("{handler}: scheme-gate refusal does not return"));
            assert!(
                refusal[..ret].contains("send_error(stream, 502"),
                "{handler}: scheme-gate refusal must answer 502 before returning"
            );
        }
    }

    /// NETH-05: every reverse handler must call the rate-limit gate after its
    /// forward-path gate and BEFORE `check_host(` (and therefore before any
    /// credential mint), and must be the only caller shape (one call each).
    /// Source-level pin: no behavioural test drives the SPIFFE handlers
    /// without a live SPIRE agent.
    #[test]
    fn reverse_handlers_rate_limit_after_gate_before_check_host() {
        // Item-aware production text of the whole file (126.1-65), not the
        // prefix before the first `#[cfg(test)]` substring.
        let prod = super::reverse_close_tests::production_text_of("reverse.rs");
        super::reverse_close_tests::assert_full_reverse_production(&prod);
        for (handler, gate_helper) in [
            (
                "pub(crate) async fn handle_reverse_proxy(",
                "resolve_upstream_target(",
            ),
            (
                "async fn handle_spiffe_route(",
                "spiffe_route_forward_gate(",
            ),
            (
                "async fn handle_spiffe_assertion_credential(",
                "spiffe_assertion_forward_gate(",
            ),
        ] {
            let start = prod.find(handler).unwrap();
            let body = &prod[start..];
            let end = body[1..].find("\n\x7d\n").unwrap();
            let body = &body[..end];
            assert_eq!(
                body.matches("enforce_route_rate_limit(").count(),
                1,
                "{handler}: expected exactly one rate-limit gate call"
            );
            let limit = body.find("enforce_route_rate_limit(").unwrap();
            let gate = body.find(gate_helper).unwrap();
            let check = body.find("check_host(").unwrap();
            assert!(
                gate < limit && limit < check,
                "{handler}: order must be forward-path gate < rate limit < check_host"
            );
        }
    }
}

// ============================================================================
// s2p: scheme-aware upstream connect (loopback-only plaintext http)
// ============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod s2p_tests {
    use super::*;
    use nono::undo::NetworkAuditDenialCategory;
    use tokio::net::TcpListener;

    const REAL: &str = "S2pR3alSecretCredentialValue";
    /// Hang guard: every e2e bounds its accept/read/handler waits so a broken
    /// implementation FAILS instead of hanging `cargo test`.
    const GUARD: Duration = Duration::from_secs(10);

    fn sa(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    /// A connector with an EMPTY root store: it can never complete a TLS
    /// handshake, and the unit tests below never dial anything.
    fn empty_connector() -> TlsConnector {
        let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(rustls::RootCertStore::empty())
        .with_no_client_auth();
        TlsConnector::from(Arc::new(cfg))
    }

    // ---- units --------------------------------------------------------------

    /// W4 / D-05: empty `resolved_addrs` must never fall back to an implicit
    /// OS DNS lookup of the raw host. A bound loopback listener addressed as
    /// "localhost" must see ZERO accepted connections.
    #[tokio::test]
    async fn connect_upstream_tls_with_no_resolved_addrs_never_dials() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let accepted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = Arc::clone(&accepted);
        let accept_task = tokio::spawn(async move {
            while listener.accept().await.is_ok() {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        });

        let res = connect_upstream_tls(
            "localhost",
            port,
            &[],
            &empty_connector(),
            Duration::from_secs(5),
        )
        .await;
        assert!(
            matches!(res, Err(ProxyError::UpstreamConnect { .. })),
            "empty resolved_addrs must be a fail-secure UpstreamConnect error"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            accepted.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "empty resolved_addrs reached the OS resolver / socket"
        );
        accept_task.abort();

        let res = connect_to_resolved(&[], "localhost").await;
        assert!(matches!(res, Err(ProxyError::UpstreamConnect { .. })));
    }

    #[test]
    fn s2p_parse_upstream_url_returns_scheme() {
        let (s, h, p, _) = parse_upstream_url("http://127.0.0.1:9000/x").unwrap();
        assert_eq!(
            (s, h.as_str(), p),
            (UpstreamScheme::Http, "127.0.0.1", 9000)
        );
        let (s, _, p, _) = parse_upstream_url("http://127.0.0.1/x").unwrap();
        assert_eq!((s, p), (UpstreamScheme::Http, 80));
        let (s, _, p, _) = parse_upstream_url("https://example.com/x").unwrap();
        assert_eq!((s, p), (UpstreamScheme::Https, 443));
    }

    /// Literal verdict table for the loopback-only classifier. An empty set
    /// is NOT loopback-only (an unresolved hostname must be refused, never
    /// vacuously accepted).
    #[test]
    fn s2p_is_local_only_target_literal_rows() {
        let rows: [(&[&str], bool); 10] = [
            (&["127.0.0.1:80"], true),
            (&["127.0.0.2:80"], true),
            (&["[::1]:80"], true),
            (&["127.0.0.1:80", "[::1]:80"], true),
            (&["[::ffff:127.0.0.1]:80"], false),
            (&["192.0.2.1:80"], false),
            (&["127.0.0.1:80", "192.0.2.1:80"], false),
            (&["192.0.2.1:80", "127.0.0.1:80"], false),
            (&["0.0.0.0:80"], false),
            (&[], false),
        ];
        for (addrs, expect) in rows {
            let set: Vec<SocketAddr> = addrs.iter().map(|a| sa(a)).collect();
            assert_eq!(is_local_only_target(&set), expect, "{addrs:?}");
        }
    }

    #[test]
    fn s2p_http_rejects_non_local_hostname() {
        assert!(
            validate_http_upstream_target(UpstreamScheme::Http, "api.example.com", &[]).is_err()
        );
    }

    #[test]
    fn s2p_http_accepts_loopback() {
        for (host, addr) in [
            ("127.0.0.1", "127.0.0.1:80"),
            ("127.0.0.2", "127.0.0.2:80"),
            ("::1", "[::1]:80"),
            ("[::1]", "[::1]:80"),
        ] {
            validate_http_upstream_target(UpstreamScheme::Http, host, &[sa(addr)])
                .unwrap_or_else(|e| panic!("{host} must be accepted: {e}"));
        }
        validate_http_upstream_target(
            UpstreamScheme::Http,
            "localhost",
            &[sa("127.0.0.1:80"), sa("[::1]:80")],
        )
        .unwrap();
    }

    #[test]
    fn s2p_http_rejects_unspecified() {
        assert!(validate_http_upstream_target(
            UpstreamScheme::Http,
            "0.0.0.0",
            &[sa("0.0.0.0:80")]
        )
        .is_err());
        assert!(validate_http_upstream_target(
            UpstreamScheme::Http,
            "localhost",
            &[sa("0.0.0.0:80")]
        )
        .is_err());
        assert!(
            validate_http_upstream_target(UpstreamScheme::Http, "localhost", &[sa("[::]:80")])
                .is_err()
        );
    }

    #[test]
    fn s2p_http_rejects_poisoned_mixed_resolution() {
        // TEST-NET-1 only: never a real public address.
        assert!(validate_http_upstream_target(
            UpstreamScheme::Http,
            "localhost",
            &[sa("127.0.0.1:80"), sa("192.0.2.1:80")]
        )
        .is_err());
    }

    #[test]
    fn s2p_http_rejects_link_local() {
        assert!(validate_http_upstream_target(
            UpstreamScheme::Http,
            "169.254.169.254",
            &[sa("169.254.169.254:80")]
        )
        .is_err());
        assert!(validate_http_upstream_target(
            UpstreamScheme::Http,
            "fe80::1",
            &[sa("[fe80::1]:80")]
        )
        .is_err());
    }

    #[test]
    fn s2p_http_rejects_v4_mapped_loopback() {
        // Documented fail-closed: Ipv6Addr::is_loopback is false for
        // ::ffff:127.0.0.1 and no canonicalisation is applied.
        assert!(validate_http_upstream_target(
            UpstreamScheme::Http,
            "::ffff:127.0.0.1",
            &[sa("[::ffff:127.0.0.1]:80")]
        )
        .is_err());
    }

    #[test]
    fn s2p_https_never_gated() {
        validate_http_upstream_target(UpstreamScheme::Https, "api.example.com", &[]).unwrap();
        validate_http_upstream_target(UpstreamScheme::Https, "x", &[sa("192.0.2.1:443")]).unwrap();
    }

    #[test]
    fn s2p_scheme_gate_before_mint() {
        use UpstreamScheme::{Http, Https};
        let err = http_scheme_gate(Http, "api.example.com", 80, &[sa("192.0.2.1:80")])
            .unwrap_err()
            .to_string();
        assert!(err.contains("refusing insecure http upstream"), "{err}");
        // Unresolved hostname: refused, never dialled or re-resolved.
        assert!(http_scheme_gate(Http, "api.example.com", 80, &[]).is_err());
        http_scheme_gate(Http, "localhost", 8080, &[sa("127.0.0.1:8080")]).unwrap();
        http_scheme_gate(Http, "[::1]", 8080, &[]).unwrap();
        http_scheme_gate(Https, "api.example.com", 443, &[]).unwrap();
    }

    #[test]
    fn s2p_host_header() {
        use UpstreamScheme::{Http, Https};
        assert_eq!(format_host_header(Http, "example.com", 80), "example.com");
        assert_eq!(
            format_host_header(Http, "example.com", 8080),
            "example.com:8080"
        );
        assert_eq!(format_host_header(Https, "example.com", 443), "example.com");
        assert_eq!(
            format_host_header(Https, "example.com", 8443),
            "example.com:8443"
        );
        assert_eq!(format_host_header(Http, "::1", 8080), "[::1]:8080");
        assert_eq!(format_host_header(Http, "::1", 80), "[::1]");
        // Pre-bracketed (Url::host_str form) is not double-bracketed.
        assert_eq!(format_host_header(Http, "[::1]", 8080), "[::1]:8080");
        assert_eq!(format_host_header(Http, "[::1]", 80), "[::1]");
    }

    // ---- connect units (no dialling) ----------------------------------------

    async fn connect_err(
        scheme: UpstreamScheme,
        host: &str,
        port: u16,
        addrs: &[SocketAddr],
    ) -> ProxyError {
        let connector = empty_connector();
        let res = tokio::time::timeout(
            Duration::from_secs(5),
            connect_upstream(
                scheme,
                host,
                port,
                addrs,
                &connector,
                Duration::from_secs(5),
            ),
        )
        .await
        .expect("connect_upstream must refuse promptly, not dial");
        match res {
            Ok(_) => panic!("connect_upstream must refuse"),
            Err(e) => e,
        }
    }

    #[tokio::test]
    async fn s2p_connect_http_refuses_non_loopback_resolved_set() {
        let err = connect_err(UpstreamScheme::Http, "192.0.2.1", 80, &[sa("192.0.2.1:80")]).await;
        assert!(matches!(err, ProxyError::UpstreamConnect { .. }), "{err:?}");
        assert!(
            err.to_string().contains("refusing insecure http upstream"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn s2p_connect_http_refuses_hostname_without_resolution() {
        let err = connect_err(UpstreamScheme::Http, "api.example.com", 80, &[]).await;
        assert!(
            err.to_string().contains("refusing insecure http upstream"),
            "{err}"
        );
    }

    /// A resolved set mixing a live loopback listener with a non-loopback
    /// address must be refused as a whole: the listener must record zero
    /// accepts (nothing was dialled, not even the loopback member).
    #[tokio::test]
    async fn s2p_connect_http_mixed_resolution_dials_nothing() {
        let origin = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        origin.set_nonblocking(true).unwrap();
        let live = origin.local_addr().unwrap();
        let err = connect_err(
            UpstreamScheme::Http,
            "localhost",
            live.port(),
            &[live, sa("192.0.2.1:80")],
        )
        .await;
        assert!(
            err.to_string().contains("refusing insecure http upstream"),
            "{err}"
        );
        // Loopback connects complete into the backlog before connect()
        // returns, so any dial would already be visible to accept().
        match origin.accept() {
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            other => panic!("origin saw a connection (or accept failed): {other:?}"),
        }
    }

    #[test]
    fn s2p_connect_http_bracketed_ipv6_literal_is_loopback_dialable() {
        let set = http_dial_set("[::1]", 8080, &[]).expect("literal ::1 is dialable");
        assert_eq!(set, vec![sa("[::1]:8080")]);
        validate_http_upstream_target(UpstreamScheme::Http, "[::1]", &set).unwrap();
        // A resolved set always wins over the literal fallback.
        let set = http_dial_set("localhost", 80, &[sa("127.0.0.1:80")]).unwrap();
        assert_eq!(set, vec![sa("127.0.0.1:80")]);
        // Unresolved hostname: never re-resolved.
        assert!(http_dial_set("api.example.com", 80, &[]).is_none());
    }

    // ---- e2e ----------------------------------------------------------------

    struct S2pRun {
        result: Result<()>,
        response: String,
        audit: Vec<nono::undo::NetworkAuditEvent>,
    }

    fn s2p_route_store(upstream: &str) -> RouteStore {
        let loaded = LoadedRoute {
            upstream: upstream.to_string(),
            upstream_host_port: None,
            endpoint_rules: crate::config::CompiledEndpointRules::compile(&[]).unwrap(),
            endpoint_policy: crate::config::CompiledEndpointPolicy::compile(None, &[]).unwrap(),
            tls_connector: None,
            tls_client_config: None,
            tls_config_key: None,
            managed_auth: None,
            declares_spiffe: false,
            declares_capture: false,
            capture: None,
        };
        let mut routes = std::collections::HashMap::new();
        routes.insert("svc".to_string(), loaded);
        RouteStore::from_loaded_routes(routes)
    }

    async fn s2p_drive(upstream: &str) -> S2pRun {
        let route_store = s2p_route_store(upstream);
        let mut credential_store = CredentialStore::empty();
        credential_store.insert_for_test(
            "svc".to_string(),
            crate::credential::LoadedCredential {
                inject_mode: InjectMode::Header,
                raw_credential: Zeroizing::new(REAL.to_string()),
                header_name: "Authorization".to_string(),
                header_value: Zeroizing::new(format!("Bearer {REAL}")),
                path_pattern: None,
                path_replacement: None,
                query_param_name: None,
            },
        );
        let session_token = Zeroizing::new("s2p-session-token".to_string());
        let filter = ProxyFilter::allow_all();
        let cfg = Arc::new(
            rustls::ClientConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(rustls::RootCertStore::empty())
            .with_no_client_auth(),
        );
        let tls_connector = TlsConnector::from(Arc::clone(&cfg));
        let upstream_pool = crate::pool::UpstreamPool::new(Arc::clone(&cfg), false);
        let audit_log = audit::new_audit_log();
        let capture_store = crate::capture::CapturePhantomStore::new();
        let ctx = ReverseProxyCtx {
            route_store: &route_store,
            credential_store: &credential_store,
            session_token: &session_token,
            filter: &filter,
            tls_connector: &tls_connector,
            default_tls_config: &cfg,
            upstream_pool: &upstream_pool,
            audit_log: Some(&audit_log),
            capture_store: &capture_store,
            require_auth: false,
            rate_limiter: &crate::rate_limit::RouteRateLimiter::default(),
            bounds: ReverseBounds::PRODUCTION,
        };

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (connect_result, accept_result) =
            tokio::join!(tokio::net::TcpStream::connect(addr), listener.accept());
        let mut server_stream = accept_result.unwrap().0;
        let mut client_conn = connect_result.unwrap();

        let result = tokio::time::timeout(
            GUARD,
            handle_reverse_proxy(
                "GET /svc/v1/x HTTP/1.1",
                &mut server_stream,
                &crate::http_headers::parse_request_headers(b"Host: localhost\r\n\r\n").unwrap(),
                &ctx,
                &[],
            ),
        )
        .await
        .expect("s2p: handler timed out (hang guard)");
        drop(server_stream);
        let mut buf = Vec::new();
        tokio::time::timeout(GUARD, client_conn.read_to_end(&mut buf))
            .await
            .expect("s2p: client read timed out (hang guard)")
            .unwrap();
        S2pRun {
            result,
            response: String::from_utf8_lossy(&buf).to_string(),
            audit: audit::drain_audit_events(&audit_log),
        }
    }

    /// Plaintext origin: accept one connection, read the request head, reply
    /// 200. Every wait is bounded; returns whatever bytes were received.
    fn spawn_plain_origin(listener: TcpListener) -> tokio::task::JoinHandle<String> {
        tokio::spawn(async move {
            let Ok(Ok((mut conn, _))) = tokio::time::timeout(GUARD, listener.accept()).await else {
                return String::new();
            };
            let mut got = Vec::new();
            let mut chunk = [0u8; 4096];
            let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
            while !got.windows(4).any(|w| w == b"\r\n\r\n") {
                match tokio::time::timeout_at(deadline, conn.read(&mut chunk)).await {
                    Ok(Ok(n)) if n > 0 => got.extend_from_slice(&chunk[..n]),
                    _ => break,
                }
            }
            let _ = conn
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await;
            let _ = conn.flush().await;
            String::from_utf8_lossy(&got).to_string()
        })
    }

    async fn assert_plain_origin_served(listener: TcpListener, upstream_host: &str) {
        let port = listener.local_addr().unwrap().port();
        let origin = spawn_plain_origin(listener);
        let run = s2p_drive(&format!("http://{upstream_host}:{port}")).await;
        let received = tokio::time::timeout(GUARD, origin)
            .await
            .expect("s2p: origin join timed out")
            .unwrap();
        assert!(
            received.starts_with("GET /v1/x HTTP/1.1\r\n"),
            "origin saw: {received:?} (client got {:?})",
            run.response
        );
        assert!(
            received.contains(&format!("Host: {upstream_host}:{port}\r\n")),
            "origin saw: {received:?}"
        );
        assert!(
            received.contains(&format!("Authorization: Bearer {REAL}\r\n")),
            "injected credential missing: {received:?}"
        );
        assert!(run.result.is_ok(), "{:?}", run.result);
        assert!(
            run.response.starts_with("HTTP/1.1 200"),
            "{:?}",
            run.response
        );
    }

    #[tokio::test]
    async fn s2p_e2e_http_loopback_route_reaches_plaintext_origin() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        assert_plain_origin_served(listener, "127.0.0.1").await;
    }

    #[tokio::test]
    async fn s2p_e2e_http_ipv6_loopback_route() {
        let listener = match TcpListener::bind("[::1]:0").await {
            Ok(l) => l,
            Err(e) => {
                if std::env::var_os("NONO_TEST_SKIP_IPV6").is_some() {
                    eprintln!(
                        "SKIPPED s2p_e2e_http_ipv6_loopback_route: cannot bind [::1] ({e}); \
                         NONO_TEST_SKIP_IPV6 is set, so the IPv6 loopback route is NOT verified"
                    );
                    return;
                }
                panic!(
                    "cannot bind [::1] ({e}); the IPv6 loopback route would go unverified. \
                     Set NONO_TEST_SKIP_IPV6=1 to opt out on hosts without IPv6 loopback"
                );
            }
        };
        assert_plain_origin_served(listener, "[::1]").await;
    }

    #[tokio::test]
    async fn s2p_e2e_http_non_loopback_literal_refused_before_connect() {
        // 192.0.2.1 is TEST-NET-1: allowed by the host filter, never routable.
        let run = s2p_drive("http://192.0.2.1").await;
        assert!(
            run.response.starts_with("HTTP/1.1 502"),
            "{:?}",
            run.response
        );
        let event = run
            .audit
            .iter()
            .find(|e| e.denial_category == Some(NetworkAuditDenialCategory::UpstreamConnectFailed))
            .unwrap_or_else(|| panic!("no UpstreamConnectFailed event: {:?}", run.audit));
        let reason = event.reason.clone().unwrap_or_default();
        assert!(
            reason.contains("refusing insecure http upstream"),
            "reason: {reason}"
        );
        let dump = format!("{:?}|{}|{:?}", run.audit, run.response, run.result);
        assert!(!dump.contains(REAL), "credential leaked: {dump}");
    }
}

// ============================================================================
// R2-A-WR-03 / R2-A-WR-04 (plan 126.1-32): pre-sized, format-free assembly of
// every credential-carrying request, and the session-route header allowlist.
// ============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod session_key_zeroize_tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    const KEY: &str = "agentkey-AAAA-1111-secret";

    fn hdrs(n: usize) -> Vec<(String, String)> {
        (0..n)
            .map(|i| (format!("X-Hdr-{i}"), format!("value-number-{i}")))
            .collect()
    }

    fn spec<'a>(
        target: &'a str,
        parts: &'a [&'a str],
        headers: &'a [(String, String)],
        body_len: usize,
    ) -> UpstreamRequestSpec<'a> {
        UpstreamRequestSpec {
            method: "POST",
            target,
            version: "HTTP/1.1",
            host_header: "api.example.com",
            injected: Some(InjectedHeader {
                name: "Authorization",
                value_parts: parts,
            }),
            headers,
            body_len,
        }
    }

    /// The pre-change layout, built from the parts with format!, so the
    /// rewrite is proven to change memory behaviour only.
    fn golden(s: &UpstreamRequestSpec<'_>) -> String {
        let mut out = format!(
            "{} {} {}\r\nHost: {}\r\n",
            s.method, s.target, s.version, s.host_header
        );
        if let Some(inj) = &s.injected {
            out.push_str(&format!("{}: {}\r\n", inj.name, inj.value_parts.concat()));
        }
        for (n, v) in s.headers {
            out.push_str(&format!("{}: {}\r\n", n, v));
        }
        out.push_str("Connection: close\r\n");
        if s.body_len > 0 {
            out.push_str(&format!("Content-Length: {}\r\n", s.body_len));
        }
        out.push_str("\r\n");
        out
    }

    #[test]
    fn session_key_zeroize_capacity_stable() {
        let long_target = format!("/{}?q=1", "a".repeat(3000));
        let bearer = format!("Bearer {KEY}");
        let basic = "Basic dXNlcjpwYXNz".to_string();
        for (mode, value) in [("header", bearer.as_str()), ("basic", basic.as_str())] {
            for n in [0usize, 1, 20] {
                for target in ["/v1/x", long_target.as_str()] {
                    for body in [0usize, 12345] {
                        let headers = hdrs(n);
                        let parts = [value];
                        let s = spec(target, &parts, &headers, body);
                        let total = upstream_request_len(&s).unwrap();
                        let mut buf = Zeroizing::new(String::with_capacity(total));
                        let cap0 = buf.capacity();
                        write_upstream_request(&s, &mut buf);
                        assert_eq!(buf.capacity(), cap0, "{mode} n={n} reallocated");
                        assert_eq!(buf.len(), total, "{mode} n={n} estimate not exact");
                        let assembled = assemble_upstream_request(&s).unwrap();
                        assert_eq!(assembled.capacity(), total);
                        assert_eq!(assembled.len(), total);
                    }
                }
            }
        }
    }

    #[test]
    fn session_key_zeroize_capacity_stable_url_path_and_query_param() {
        let cred = Zeroizing::new("tok en/with+odd&chars=é".to_string());
        // url_path
        let p = transform_url_path("/bot0/getMe", "/bot{}/", "/bot{}/", &cred).unwrap();
        assert_eq!(p.capacity(), p.len());
        let p = transform_url_path("/bot0/x/y?z=1", "/bot{}/", "/k/{}/end/", &cred).unwrap();
        assert_eq!(p.capacity(), p.len());
        // query_param: no query, appended, replaced (twice present)
        for path in [
            "/v1/models",
            "/v1/models?q=1",
            "/v1/models?",
            "/v1/models?api_key=old&q=1&api_key=again",
        ] {
            let t = transform_query_param(path, "api_key", &cred).unwrap();
            assert_eq!(t.capacity(), t.len(), "{path}");
        }
        // The credential-bearing target also travels through the assembler.
        let target = transform_query_param("/v1/models", "api_key", &cred).unwrap();
        let headers = hdrs(3);
        let s = UpstreamRequestSpec {
            method: "GET",
            target: &target,
            version: "HTTP/1.1",
            host_header: "h",
            injected: None,
            headers: &headers,
            body_len: 0,
        };
        let total = upstream_request_len(&s).unwrap();
        let mut buf = Zeroizing::new(String::with_capacity(total));
        write_upstream_request(&s, &mut buf);
        assert_eq!((buf.capacity(), buf.len()), (total, total));
    }

    #[test]
    fn session_key_zeroize_capacity_stable_spiffe_builder() {
        // Site 2: resolved credential format with the token spliced in.
        let token = "svid-token-value";
        for format in ["Bearer {}", "{}", "X {} Y {}"] {
            let mut parts: Vec<&str> = Vec::new();
            for (i, piece) in format.split("{}").enumerate() {
                if i > 0 {
                    parts.push(token);
                }
                parts.push(piece);
            }
            let headers = hdrs(2);
            let s = spec("/v1/x", &parts, &headers, 7);
            let total = upstream_request_len(&s).unwrap();
            let mut buf = Zeroizing::new(String::with_capacity(total));
            write_upstream_request(&s, &mut buf);
            assert_eq!((buf.capacity(), buf.len()), (total, total), "{format}");
            assert!(buf.contains(&format.replace("{}", token)));
        }
        // Site 3: "Bearer " + access token.
        let parts = ["Bearer ", "access-token-value"];
        let headers = hdrs(0);
        let s = spec("/v1/x", &parts, &headers, 0);
        let total = upstream_request_len(&s).unwrap();
        let mut buf = Zeroizing::new(String::with_capacity(total));
        write_upstream_request(&s, &mut buf);
        assert_eq!((buf.capacity(), buf.len()), (total, total));
    }

    #[test]
    fn session_key_zeroize_bytes_identical() {
        let bearer = format!("Bearer {KEY}");
        for n in [0usize, 1, 20] {
            for body in [0usize, 1, 99_999] {
                let headers = hdrs(n);
                let parts = [bearer.as_str()];
                let s = spec("/v1/x?q=1", &parts, &headers, body);
                assert_eq!(assemble_upstream_request(&s).unwrap().as_str(), golden(&s));
            }
        }
        // Multi-segment value and no injected header.
        let parts = ["Bearer ", KEY];
        let headers = hdrs(2);
        let s = spec("/", &parts, &headers, 3);
        assert_eq!(assemble_upstream_request(&s).unwrap().as_str(), golden(&s));
        let mut none = spec("/", &parts, &headers, 0);
        none.injected = None;
        assert_eq!(
            assemble_upstream_request(&none).unwrap().as_str(),
            golden(&none)
        );
    }

    #[test]
    fn session_key_zeroize_append_zeroizing_matches_concatenation() {
        let mut raw: Zeroizing<Vec<u8>> = Zeroizing::new(Vec::new());
        let mut want = Vec::new();
        for n in [1usize, 7, 8192, 3, 20_000] {
            let chunk: Vec<u8> = (0..n).map(|i| (i % 251) as u8).collect();
            append_zeroizing(&mut raw, &chunk).unwrap();
            want.extend_from_slice(&chunk);
            assert_eq!(&raw[..], &want[..]);
        }
    }

    #[test]
    fn session_key_zeroize_length_overflow_is_a_refusal() {
        assert!(checked_total(&[usize::MAX, 1]).is_err());
        assert_eq!(checked_total(&[1, 2, 3]).unwrap(), 6);
        for n in [0usize, 9, 10, 99, 100, 123_456_789, usize::MAX] {
            assert_eq!(decimal_len(n), n.to_string().len());
            let mut s = String::new();
            push_decimal(&mut s, n);
            assert_eq!(s, n.to_string());
        }
    }

    #[test]
    fn session_key_zeroize_percent_encoding_matches_urlencoding() {
        for value in [
            "plain",
            "with space",
            "a/b?c=d&e",
            "é日本語",
            "~-_.",
            "100%",
            "",
        ] {
            let mut out = String::new();
            push_percent_encoded(&mut out, value);
            assert_eq!(out, urlencoding::encode(value).as_ref(), "{value}");
            assert_eq!(out.len(), percent_encoded_len(value), "{value}");
        }
        let every: String = (0x20u8..0x7f).map(char::from).collect();
        let mut out = String::new();
        push_percent_encoded(&mut out, &every);
        assert_eq!(out, urlencoding::encode(&every).as_ref());
    }

    #[test]
    fn session_key_zeroize_query_transform_matches_previous_behaviour() {
        let cred = Zeroizing::new("k e/y".to_string());
        let enc = urlencoding::encode(cred.as_str()).into_owned();
        for (path, want) in [
            ("/p", format!("/p?api_key={enc}")),
            ("/p?", format!("/p?&api_key={enc}")),
            ("/p?a=1", format!("/p?a=1&api_key={enc}")),
            ("/p?api_key=old", format!("/p?api_key={enc}")),
            (
                "/p?a=1&api_key=old&api_key=older",
                format!("/p?a=1&api_key={enc}&api_key={enc}"),
            ),
            ("/p?api_key", format!("/p?api_key&api_key={enc}")),
        ] {
            let got = transform_query_param(path, "api_key", &cred).unwrap();
            assert_eq!(got.as_str(), want, "{path}");
        }
    }

    // ------------------------------------------------------------------
    // Structural scan (R3-A-WR-05, R4-A-WR-02): no copy of a credential
    // outside an exact-size builder, in the fn that holds it OR in any fn it
    // is passed to.
    //
    // This scanner is a SECONDARY guard. A scan can never prove the absence
    // of copies (a binding can be renamed through a path it does not follow);
    // the behavioural capacity tests (`credential_load_zeroize_*`,
    // `session_key_zeroize_capacity_*`) and the differential tests are the
    // primary guard. The scan is built to the property rather than to field
    // names:
    //
    // * terms: a fixed set of credential-carrying names, plus, per function,
    //   every binding initialised from a term (renames), every binding whose
    //   declaration mentions `Zeroizing<`/`KeyMaterial`/`load_secret(`, and
    //   every binding and parameter of a function that RETURNS `Zeroizing`
    //   memory (so a plain copy made while building a zeroizing buffer is seen
    //   whatever it is called); a `ZeroizeOnDropJson` binding is a term too
    //   (R4-A-WR-03: a parsed body holding real captured tokens), and a
    //   `let` pattern is split from its type at a single `:` only, so
    //   `let Value::String(s) = slot` binds `s`;
    // * interprocedural: a call `f(.., a_i, ..)` (free, `Self::`/`Type::`
    //   qualified, or a method call whose receiver is parameter 0) to a fn
    //   defined in a scanned file, where `a_i` mentions a PROPAGATION term of
    //   the caller, makes `f`'s parameter i a term inside `f`, iterated to a
    //   fixpoint across all scanned files (cap 64 rounds, then panic). The
    //   propagation terms are the fixed strong terms, the type-derived ones
    //   (declared Zeroizing/KeyMaterial/load_secret, or any binding of a fn
    //   returning zeroizing memory), propagated parameters, and bindings
    //   whose initializer's VALUE is one of those (`let p = probe;`,
    //   `let v = x.header_value.as_str();`, `let path = path.split('?')..`)
    //   or is a FUNCTION call with such an argument (`let d =
    //   decode_path_zeroizing(path)?;`: the callee may return the value or a
    //   view of it; every part of a destructured result is a term).
    //   A binding that only MENTIONS a term (`let state = Arc::new(ProxyState
    //   { session_token, .. })`, `let host = upstream_url.host_str()`) is a
    //   detection term in its own fn but does not propagate: a struct that
    //   merely contains a credential made every request handler a credential
    //   holder (measured: 120 receivers, 133 findings, all false). Each
    //   finding names the call chain that made the copied binding a term.
    //   A callee name with several candidates propagates to all of them.
    // * forms: format!/format_args!, the receiver AND arguments of
    //   .replace/.replacen/.join, the receiver of .to_string/.to_owned/
    //   .clone/.to_vec/.into/.into_owned/.concat/.repeat and of the case maps
    //   (.to_ascii_lowercase/.to_lowercase/.to_uppercase/.to_ascii_uppercase)
    //   and the per-element path forms (.map(str::to_string)/
    //   .map(String::from)/.map(ToString::to_string)/.map(ToOwned::to_owned)),
    //   String::from/Vec::from/Box::from/urlencoding::encode/from_utf8_lossy/
    //   decode_binary/serde_json::to_vec/serde_json::to_string arguments
    //   (decode_binary is allowed only in the zeroizing wrapper), and push_str/extend_from_slice/extend/insert_str
    //   with a term as argument or receiver, which is a finding unless the
    //   enclosing fn is an allowlisted exact-size builder.
    //
    // Limits: closures and trait-object / generic dispatch are not followed
    // (a call is resolved by name only), nor turbofish calls `f::<T>(..)`,
    // `for` loop bindings, `match` arm bindings (a JSON value's
    // `Value::Object(map)` arm), or the result of a non-view METHOD call on a term
    // (`url.host_str()`); macros are text
    // (call sites and forms inside macro arguments are read like code, no
    // macro body is expanded). An `if let` / `while let` binding derives
    // only from its scrutinee, a `let .. else` only from its initializer.
    //
    // Enclosing fn = the innermost fn whose `fn` header line starts at a lower
    // indent than the finding and whose closing brace line (same indent as the
    // header) comes after it. Limit: code that is not rustfmt-shaped (a
    // one-line closing brace on a body line) can be attributed to the wrong fn.
    // ------------------------------------------------------------------

    /// Identifiers that carry a credential or the assembled request.
    const SECRET_TERMS: &[&str] = &[
        "header_value",
        "raw_credential",
        "expose()",
        "svid_token",
        "access_token",
        "transformed_path",
        "upstream_path_full",
        "upstream_url",
        "value_parts",
        "cred_parts",
        "bearer_parts",
        "request",
        "secret",
        "encoded",
        "credential",
        "token",
        "probe",
    ];

    /// Declaration text that makes the bound name a term. `ZeroizeOnDropJson`
    /// (R4-A-WR-03) holds a parsed body that carries real captured tokens:
    /// its binding propagates into the capture.rs functions it is passed to,
    /// and through `value_at_path_mut(body, ..)` to the token slot.
    const SECRET_DECLS: &[&str] = &[
        "Zeroizing<",
        "KeyMaterial",
        "load_secret(",
        "ZeroizeOnDropJson",
    ];

    /// Reviewed sites. Each entry is `(file, fn, form, count, reason)`. A
    /// finding group `(file, fn, form)` is allowed only when its size equals
    /// `count` exactly, so one more copy in an allowlisted fn still fails, and
    /// an entry that matches nothing fails the test (stale).
    ///
    /// Exact-size builders (`push_str` etc. into a `Zeroizing` buffer
    /// reserved at its final length first; the capacity tests prove it):
    /// `build_*`/`copy_secret_exact` (credential.rs), `exact_string` and
    /// `write_upstream_request` and `transform_query_param` (reverse.rs),
    /// `normalize_path_zeroizing` (config.rs), `read_ahead_copy` (server.rs),
    /// `request` (agent_key.rs).
    const COPY_ALLOWLIST: &[Allow] = &[
        ("credential.rs", "copy_secret_exact", ".push_str(", 1, "exact-size Zeroizing copy"),
        ("credential.rs", "build_bearer_value", ".push_str(", 2, "exact-size Zeroizing builder"),
        ("credential.rs", "build_header_value", ".push_str(", 2, "exact-size Zeroizing builder"),
        ("credential.rs", "build_basic_auth_value", ".push_str(", 2, "exact-size Zeroizing builder"),
        ("config.rs", "normalize_path_zeroizing", ".push_str(", 1, "exact-size Zeroizing builder"),
        ("config.rs", "decode_path_zeroizing", "decode_binary(", 1, "exact-capacity buffer wrapped in Zeroizing at once (contract 3(e) item 6)"),
        ("reverse.rs", "exact_string", ".push_str(", 1, "exact-size Zeroizing builder"),
        ("reverse.rs", "write_upstream_request", ".push_str(", 18, "request head assembled into a buffer reserved at upstream_request_len"),
        ("reverse.rs", "transform_query_param", ".push_str(", 6, "exact-size Zeroizing builder (total precomputed)"),
        ("reverse.rs", "append_zeroizing", ".extend_from_slice(", 2, "growth by a NEW Zeroizing buffer; the old one is zeroized on drop"),
        ("reverse.rs", "decode_chunked_body", ".extend_from_slice(", 1, "second pass fills a Zeroizing buffer reserved at the first pass's checked chunk total (decode_chunked_zeroizing_capacity_exact)"),
        ("reverse.rs", "relay_response_with_capture", "serde_json::to_vec(", 1, "re-serialized forwarded response: after rewrite and the backstop it holds phantoms, never a real token (named residual, contract by 126.1-53)"),
        ("reverse.rs", "relay_response_with_capture", "format!(", 2, "response head: the upstream status line (header text, not the body) and the rewritten body's integer length"),
        ("reverse.rs", "relay_response_with_capture", ".push_str(", 1, "appends the Content-Length line, whose only body-derived part is the integer length"),
        ("reverse.rs", "relay_response_with_capture", ".clone()", 1, "rewritten_paths: the route's configured dot-paths returned by rewrite_response_fields, config text, never response bytes"),
        ("reverse.rs", "zeroizing_copy", ".to_vec()", 1, "exact-size Zeroizing copy (to_vec allocates len) of an unresolved request body, which holds phantoms at most"),
        ("reverse.rs", "walk_chunks", "format!(", 2, "error text formats byte offsets and lengths only, never chunk bytes (SECRET-HYGIENE INVARIANT; decode_chunked_zeroizing_capacity_exact pins the texts)"),
        ("reverse.rs", "transform_url_path", "format!(", 4, "error text formats the path_pattern/replacement TEMPLATES, never the credential"),
        ("reverse.rs", "read_capped_response", "format!(", 1, "error text formats the integer cap"),
        ("agent_key.rs", "request", ".extend_from_slice(", 2, "Authorization value built in a Zeroizing buffer reserved at scheme+1+key"),
        ("agent_key.rs", "send", ".to_vec()", 1, "exact-size Zeroizing copy of the mint response body; the hyper Bytes it is copied from is the T-126.1-144 residual"),
        ("server.rs", "read_ahead_copy", ".extend_from_slice(", 1, "exact-size Zeroizing copy (capacity == read_ahead.len())"),
        ("reverse.rs", "validate_http_upstream_target", ".to_string()", 1, "host text: `upstream_host` is one part of the resolve_upstream_target(.., &transformed_path, &upstream_url) tuple, so the call result propagates to every part; the credential rides only in the path/query part (upstream_path_full), never the host"),
        ("reverse.rs", "validate_http_upstream_target", "format!(", 1, "host text: `upstream_host` is one part of the resolve_upstream_target(.., &transformed_path, &upstream_url) tuple, so the call result propagates to every part; the credential rides only in the path/query part (upstream_path_full), never the host"),
        ("reverse.rs", "format_host_header", "format!(", 2, "host text: `upstream_host` is one part of the resolve_upstream_target(.., &transformed_path, &upstream_url) tuple, so the call result propagates to every part; the credential rides only in the path/query part (upstream_path_full), never the host"),
        ("reverse.rs", "format_host_header", ".to_string()", 1, "host text: `upstream_host` is one part of the resolve_upstream_target(.., &transformed_path, &upstream_url) tuple, so the call result propagates to every part; the credential rides only in the path/query part (upstream_path_full), never the host"),
        ("reverse.rs", "connect_upstream_tls", ".to_string()", 5, "host text: `upstream_host` is one part of the resolve_upstream_target(.., &transformed_path, &upstream_url) tuple, so the call result propagates to every part; the credential rides only in the path/query part (upstream_path_full), never the host"),
        ("reverse.rs", "connect_to_resolved", ".to_string()", 1, "host text: `upstream_host` is one part of the resolve_upstream_target(.., &transformed_path, &upstream_url) tuple, so the call result propagates to every part; the credential rides only in the path/query part (upstream_path_full), never the host"),
        ("agent_key.rs", "duplicate_for_route", ".to_owned()", 1, "documented residual: str::to_owned into a Zeroizing<String>, exact size (to_owned allocates len), one per injecting route"),
        ("server.rs", "start_inner", ".clone()", 1, "Zeroizing<String> clone of the proxy session token into shared state: exact-size, zeroizing"),
        ("server.rs", "env_vars", "format!(", 1, "proxy session token delivered to the sandboxed child in HTTP_PROXY: the child's own credential, plain String by design (residual)"),
        ("server.rs", "env_vars", ".clone()", 3, "copies of the proxy URL (carries the session token) for the child's env: by design (residual)"),
        ("server.rs", "env_vars", ".to_string()", 1, "session token value for NONO_PROXY_TOKEN in the child's env: by design (residual)"),
        ("server.rs", "credential_env_vars", ".to_string()", 2, "session token value placed in the child's env: by design (residual)"),
        ("oauth2.rs", "build_form_body", ".push_str(", 1, "exact-size Zeroizing builder: literal form text into a buffer reserved at the checked total (oauth2_request_body_exact_and_identical)"),
        ("oauth2.rs", "build_token_http_request", ".push_str(", 3, "exact-size Zeroizing builder: request head and body into a buffer reserved at the checked total (oauth2_request_head_exact)"),
        ("oauth2.rs", "get_or_refresh", ".clone()", 8, "TokenCache and SpiffeAssertionTokenCache (one name, both fns): Zeroizing<String> clones of the cached access token, exact size (String::clone allocates len), returned as Zeroizing to the injector"),
        ("oauth2.rs", "token_response_body", "format!(", 1, "error text formats the integer HTTP status only, never the body"),
        ("oauth2.rs", "connect_and_send", "format!(", 9, "host text: `host` is the token_url host (the scanner over-approximates every parameter of a Zeroizing-returning fn as a term); the credential rides only in `request`, which is never formatted"),
        ("oauth2.rs", "connect_and_send", ".to_string()", 1, "host text for the TLS ServerName (token_url host, not a credential)"),
        ("spiffe.rs", "expired_error", "format!(", 1, "error text formats integer seconds (the SVID's remaining lifetime, unsigned_abs) only; factored out of fetch_token in 126.1-65"),
        ("spiffe.rs", "fetch_token", ".to_string()", 2, "one is the SPIFFE ID (identity text, not a credential); one copies the JWT-SVID out of spiffe_workload's SVID value straight into Zeroizing<String> at exact size (str::to_string allocates len); the SVID value itself is the crate-external residual"),
        ("spiffe.rs", "check_nbf", "format!(", 1, "error text formats the integer nbf and now timestamps only"),
        ("spiffe.rs", "delegation_from_jwt", ".to_string()", 1, "the act.sub claim (a SPIFFE ID for audit), not the token; the decoded claims segment is not a bearer credential (no signature)"),
    ];

    type Allow = (
        &'static str,
        &'static str,
        &'static str,
        usize,
        &'static str,
    );

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct Finding {
        file: String,
        func: String,
        form: String,
        line: usize,
        /// The call chain that made the copied binding a term (empty when
        /// the term is local to the fn).
        chain: String,
    }

    /// Production source: every top-level `#[cfg(test)]` item is removed,
    /// comment-only lines are dropped.
    fn production_region(src: &str) -> String {
        let lines: Vec<&str> = src.lines().collect();
        let mut out = String::new();
        let mut i = 0;
        while i < lines.len() {
            if lines[i] == "#[cfg(test)]" {
                // Skip further attributes, then the item itself: through the
                // line ending in `;` / the one-line item, or to the closing
                // brace in column 0.
                let mut j = i + 1;
                while j < lines.len() && lines[j].starts_with("#[") {
                    j += 1;
                }
                if j < lines.len() {
                    let head = lines[j].trim_end();
                    if head.ends_with(';') || head.ends_with('\x7d') {
                        i = j + 1;
                    } else {
                        // `\x7d` is a closing brace, spelled so brace-depth
                        // heuristics over this file stay balanced.
                        while j < lines.len() && lines[j] != "\x7d" {
                            j += 1;
                        }
                        i = j + 1;
                    }
                    continue;
                }
            }
            if !lines[i].trim_start().starts_with("//") {
                out.push_str(lines[i]);
                out.push('\n');
            }
            i += 1;
        }
        out
    }

    fn is_ident_byte(b: u8) -> bool {
        b.is_ascii_alphanumeric() || b == b'_'
    }

    /// First term of `terms` (fixed plus extra) that occurs in `text` with
    /// word boundaries.
    fn has_term(text: &str, extra: &[String]) -> Option<String> {
        let bytes = text.as_bytes();
        let fixed = SECRET_TERMS.iter().map(|t| (*t).to_string());
        for term in fixed.chain(extra.iter().cloned()) {
            let mut from = 0;
            while let Some(pos) = text[from..].find(term.as_str()) {
                let at = from + pos;
                let before_ok = at == 0 || !is_ident_byte(bytes[at - 1]);
                let end = at + term.len();
                let after_ok =
                    term.ends_with(')') || end >= bytes.len() || !is_ident_byte(bytes[end]);
                if before_ok && after_ok {
                    return Some(term);
                }
                from = at + term.len();
            }
        }
        None
    }

    /// Drop the contents of string literals (keeping the quotes) so prose
    /// that merely names an identifier is not flagged; inline-captured
    /// identifiers inside a literal are reported separately.
    fn blank_literals(args: &str) -> (String, Vec<String>) {
        let mut out = String::new();
        let mut literals = Vec::new();
        let mut cur: Option<String> = None;
        let mut escaped = false;
        for c in args.chars() {
            match (&mut cur, c) {
                (None, '"') => {
                    cur = Some(String::new());
                    out.push('"');
                }
                (None, _) => out.push(c),
                (Some(_), _) if escaped => {
                    escaped = false;
                    if let Some(l) = cur.as_mut() {
                        l.push(c);
                    }
                }
                (Some(_), '\\') => {
                    escaped = true;
                    if let Some(l) = cur.as_mut() {
                        l.push(c);
                    }
                }
                (Some(_), '"') => {
                    literals.push(cur.take().unwrap_or_default());
                    out.push('"');
                }
                (Some(l), _) => l.push(c),
            }
        }
        (out, literals)
    }

    /// Text between the parenthesis opening at `open` and its match.
    fn balanced(src: &str, open: usize) -> &str {
        let bytes = src.as_bytes();
        let mut depth = 0usize;
        let mut in_str = false;
        let mut esc = false;
        for (i, &b) in bytes.iter().enumerate().skip(open) {
            if in_str {
                if esc {
                    esc = false;
                } else if b == b'\\' {
                    esc = true;
                } else if b == b'"' {
                    in_str = false;
                }
                continue;
            }
            match b {
                b'"' => in_str = true,
                b'(' => depth += 1,
                b')' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return &src[open + 1..i];
                    }
                }
                _ => {}
            }
        }
        &src[open + 1..]
    }

    /// Start of the receiver expression that ends at byte `end`: walks back
    /// over one method-call chain (idents, paths, calls with balanced
    /// parentheses, `&`, and chain continuations across newlines), stopping
    /// at a delimiter such as `,`, `;`, `=`, `:`-then-space or an unmatched
    /// open bracket.
    fn receiver_start(src: &str, end: usize) -> usize {
        let bytes = src.as_bytes();
        let mut i = end;
        let mut depth = 0usize;
        while i > 0 {
            let b = bytes[i - 1];
            match b {
                // A string literal is one atom: skip back to its opening
                // quote so the words inside it are never read as receiver.
                b'"' => {
                    let mut j = i - 1;
                    while j > 0 && !(bytes[j - 1] == b'"' && (j < 2 || bytes[j - 2] != b'\\')) {
                        j -= 1;
                    }
                    i = j.saturating_sub(1);
                    continue;
                }
                b')' | b']' => depth += 1,
                b'(' | b'[' => {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                }
                b',' | b';' | b'=' | b'{' | b'}' if depth == 0 => break,
                _ if b.is_ascii_whitespace() && depth == 0 => {
                    // Whitespace ends the receiver unless the chain
                    // continues on the line above (a leading-dot chain link).
                    let mut j = i;
                    while j > 0 && bytes[j - 1].is_ascii_whitespace() {
                        j -= 1;
                    }
                    if i < end && bytes[i] == b'.' && j > 0 {
                        i = j;
                        continue;
                    }
                    break;
                }
                _ => {}
            }
            i -= 1;
        }
        i
    }

    struct FnInfo {
        name: String,
        start: usize,
        end: usize,
        indent: usize,
        /// Parameter idents by position. A `self` receiver is position 0
        /// (`["self"]`), so a method call's receiver maps to it.
        params: Vec<Vec<String>>,
        has_self: bool,
        /// Type of the enclosing `impl` block, if any.
        impl_type: Option<String>,
        zero_fn: bool,
        /// Terms before let-derivation: declared parameters plus the
        /// parameters made terms by interprocedural propagation.
        seed: Vec<String>,
        /// Terms that propagate into callees: `seed`, type-derived bindings
        /// and value-flow renames of them ([`propagation_terms`]).
        prop: Vec<String>,
        /// Terms for copy detection: `prop` plus every binding initialised
        /// from an expression that mentions a term (the plan-40 rule).
        terms: Vec<String>,
        /// Term -> the call chains that made it a term (propagated
        /// parameters and the bindings derived from them).
        chains: BTreeMap<String, Vec<String>>,
    }

    /// Identifiers (lowercase-initial) in a pattern or parameter name text.
    fn pattern_idents(pat: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut cur = String::new();
        for c in pat.chars().chain(std::iter::once(' ')) {
            if c.is_ascii_alphanumeric() || c == '_' {
                cur.push(c);
            } else {
                let ok = cur
                    .chars()
                    .next()
                    .is_some_and(|f| f.is_ascii_lowercase() || f == '_');
                if ok && cur != "mut" && cur != "ref" && cur != "self" && cur != "_" {
                    out.push(cur.clone());
                }
                cur.clear();
            }
        }
        out
    }

    /// End of the statement starting at `from` (the byte of its `;` at
    /// bracket depth zero), or the end of `text`.
    fn statement_end(text: &str, from: usize) -> usize {
        let bytes = text.as_bytes();
        let mut depth = 0i32;
        let mut in_str = false;
        let mut esc = false;
        for (i, &b) in bytes.iter().enumerate().skip(from) {
            if in_str {
                if esc {
                    esc = false;
                } else if b == b'\\' {
                    esc = true;
                } else if b == b'"' {
                    in_str = false;
                }
                continue;
            }
            match b {
                b'"' => in_str = true,
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                b';' if depth <= 0 => return i,
                _ => {}
            }
        }
        text.len()
    }

    /// End of the `let` starting at `at`: the scrutinee of an `if let` /
    /// `while let` ends at its block's `{`, a `let .. else` initializer at
    /// the `else`, any other `let` at its `;`. (Reading to the `;` after an
    /// `if let` block made every binding of the pattern derive from the
    /// whole block.)
    fn let_end(text: &str, at: usize) -> usize {
        let line_start = text[..at].rfind('\n').map_or(0, |p| p + 1);
        let lead = text[line_start..at].trim();
        let cond = lead.ends_with("if") || lead.ends_with("while");
        let plain_end = statement_end(text, at);
        let bytes = text.as_bytes();
        let rhs_is_if = text[at..plain_end]
            .split_once('=')
            .is_some_and(|(_, r)| r.trim_start().starts_with("if "));
        let mut depth = 0i32;
        let mut in_str = false;
        let mut esc = false;
        for i in at..plain_end {
            let b = bytes[i];
            if in_str {
                if esc {
                    esc = false;
                } else if b == b'\\' {
                    esc = true;
                } else if b == b'"' {
                    in_str = false;
                }
                continue;
            }
            match b {
                b'"' => in_str = true,
                b'(' | b'[' => depth += 1,
                b')' | b']' => depth -= 1,
                // `\x7b`: an opening brace, spelled so brace-depth scans of
                // this file stay balanced.
                b'\x7b' if depth <= 0 && cond => return i,
                b'{' => depth += 1,
                b'}' => depth -= 1,
                b'e' if depth <= 0
                    && !cond
                    && !rhs_is_if
                    && text[i..].starts_with("else")
                    && i > 0
                    && !is_ident_byte(bytes[i - 1])
                    && !text[i + 4..]
                        .starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_') =>
                {
                    return i;
                }
                _ => {}
            }
        }
        plain_end
    }

    /// Split `text` at commas outside brackets and string literals.
    fn split_top_level(text: &str) -> Vec<String> {
        let mut parts = Vec::new();
        let mut cur = String::new();
        let mut depth = 0i32;
        let mut in_str = false;
        let mut esc = false;
        for c in text.chars() {
            if in_str {
                if esc {
                    esc = false;
                } else if c == '\\' {
                    esc = true;
                } else if c == '"' {
                    in_str = false;
                }
                cur.push(c);
                continue;
            }
            match c {
                '"' => in_str = true,
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth -= 1,
                ',' if depth <= 0 => {
                    parts.push(std::mem::take(&mut cur));
                    continue;
                }
                _ => {}
            }
            cur.push(c);
        }
        parts.push(cur);
        if parts.last().is_some_and(|p| p.trim().is_empty()) {
            parts.pop();
        }
        parts
    }

    /// `true` for every byte inside a string literal (quotes included) or
    /// a one-character char literal, so text inside literals is never read
    /// as a call.
    fn literal_mask(src: &str) -> Vec<bool> {
        let bytes = src.as_bytes();
        let mut mask = vec![false; bytes.len()];
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'"' => {
                    let mut j = i + 1;
                    while j < bytes.len() && bytes[j] != b'"' {
                        if bytes[j] == b'\\' {
                            j += 1;
                        }
                        j += 1;
                    }
                    let stop = (j + 1).min(bytes.len());
                    for m in &mut mask[i..stop] {
                        *m = true;
                    }
                    i = stop;
                }
                b'\'' if i + 2 < bytes.len() && bytes[i + 2] == b'\'' => {
                    for m in &mut mask[i..i + 3] {
                        *m = true;
                    }
                    i += 3;
                }
                b'\'' if i + 3 < bytes.len() && bytes[i + 1] == b'\\' && bytes[i + 3] == b'\'' => {
                    for m in &mut mask[i..i + 4] {
                        *m = true;
                    }
                    i += 4;
                }
                _ => i += 1,
            }
        }
        mask
    }

    /// `impl` blocks of `prod`: (header indent, start, end, self type).
    fn collect_impls(prod: &str) -> Vec<(usize, usize, usize, String)> {
        let mut out = Vec::new();
        let lines: Vec<&str> = prod.split_inclusive('\n').collect();
        let mut off = 0usize;
        for (li, line) in lines.iter().enumerate() {
            let line_off = off;
            off += line.len();
            let trimmed = line.trim_start();
            let indent = line.len() - trimmed.len();
            let Some(rest) = trimmed
                .strip_prefix("impl ")
                .or_else(|| trimmed.strip_prefix("impl<"))
            else {
                continue;
            };
            // Drop the impl's own generics, then take the self type.
            let rest = if trimmed.starts_with("impl<") {
                let mut depth = 1i32;
                let mut cut = rest.len();
                for (k, c) in rest.char_indices() {
                    match c {
                        '<' => depth += 1,
                        '>' => {
                            depth -= 1;
                            if depth == 0 {
                                cut = k + 1;
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                &rest[cut..]
            } else {
                rest
            };
            let head = rest.split(['\x7b', '\n']).next().unwrap_or("");
            let head = head.split(" where").next().unwrap_or(head);
            let ty_text = head.rsplit(" for ").next().unwrap_or(head);
            let ty_path = ty_text.trim().split('<').next().unwrap_or("");
            let ty = ty_path.rsplit("::").next().unwrap_or(ty_path).trim();
            if ty.is_empty() {
                continue;
            }
            let closer = format!("{}{}", " ".repeat(indent), '\x7d');
            let mut end = prod.len();
            let mut o2 = off;
            for l in &lines[li + 1..] {
                o2 += l.len();
                if l.trim_end() == closer {
                    end = o2;
                    break;
                }
            }
            out.push((indent, line_off, end, ty.to_string()));
        }
        out
    }

    /// Does `term` occur in `text` with identifier boundaries?
    fn occurs(text: &str, term: &str) -> bool {
        let bytes = text.as_bytes();
        let mut from = 0;
        while let Some(pos) = text[from..].find(term) {
            let at = from + pos;
            let before_ok = at == 0 || !is_ident_byte(bytes[at - 1]);
            let end = at + term.len();
            let after_ok = term.ends_with(')') || end >= bytes.len() || !is_ident_byte(bytes[end]);
            if before_ok && after_ok {
                return true;
            }
            from = at + term.len();
        }
        false
    }

    /// Every STRONG term (fixed plus `extra`) occurring in `text`.
    /// Propagation runs from strong terms only: `request` is the whole parsed
    /// request, and a value derived from it is not thereby a credential.
    fn strong_terms(text: &str, extra: &[String]) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for t in SECRET_TERMS
            .iter()
            .map(|t| (*t).to_string())
            .chain(extra.iter().cloned())
        {
            if t != "request" && occurs(text, &t) && !out.contains(&t) {
                out.push(t);
            }
        }
        out
    }

    /// Methods that return the receiver's own bytes (a view or a copy of
    /// them). A term followed only by these still IS the term's value.
    const VIEW_METHODS: &[&str] = &[
        "as_str",
        "as_bytes",
        "as_ref",
        "as_deref",
        "as_slice",
        "as_mut",
        "as_mut_str",
        "expose",
        "borrow",
        "deref",
        "trim",
        "trim_start",
        "trim_end",
        "clone",
        "to_owned",
        "to_string",
        "to_vec",
        "into",
        "into_owned",
        "split",
        "splitn",
        "rsplit",
        "split_once",
        "rsplit_once",
        "next",
        "unwrap_or",
        "unwrap_or_default",
        "strip_prefix",
        "strip_suffix",
    ];

    /// Strong terms (fixed plus `extra`) whose VALUE `expr` is: the term
    /// itself, behind `&` / `&mut` / `*` and an optional place prefix such
    /// as `self.` or `cred.`, followed only by [`VIEW_METHODS`], `?` and
    /// indexing. A term that is merely mentioned (a field projection
    /// `term.other_field`, an argument of another call, a struct literal
    /// field) does not make `expr` its value.
    fn value_flow_terms(expr: &str, extra: &[String]) -> Vec<String> {
        let code = expr.trim().trim_end_matches(';').trim_end();
        let bytes = code.as_bytes();
        let mut out = Vec::new();
        let candidates = SECRET_TERMS
            .iter()
            .map(|t| (*t).to_string())
            .chain(extra.iter().cloned())
            .filter(|t| t != "request");
        for term in candidates {
            let mut from = 0;
            let mut hit = false;
            while let Some(pos) = code[from..].find(term.as_str()) {
                let at = from + pos;
                from = at + term.len();
                let end = at + term.len();
                let before_ok = at == 0 || !is_ident_byte(bytes[at - 1]);
                let after_ok =
                    term.ends_with(')') || end >= bytes.len() || !is_ident_byte(bytes[end]);
                if !(before_ok && after_ok) {
                    continue;
                }
                if place_prefix(&code[..at]) && view_suffix(&code[end..]) {
                    hit = true;
                    break;
                }
            }
            if hit && !out.contains(&term) {
                out.push(term);
            }
        }
        out
    }

    /// `prefix` is only `&`, `&mut `, `*`, `(` and a dotted place path
    /// ending in `.` (`self.`, `cred.inner.`).
    fn place_prefix(prefix: &str) -> bool {
        let mut p = prefix.trim_start();
        loop {
            let q = p.trim_start_matches(['&', '*', '(']).trim_start();
            let q = q.strip_prefix("mut ").unwrap_or(q).trim_start();
            if q.len() == p.len() {
                break;
            }
            p = q;
        }
        if p.is_empty() {
            return true;
        }
        let Some(path) = p.strip_suffix('.') else {
            return false;
        };
        path.split('.')
            .all(|seg| !seg.is_empty() && seg.bytes().all(is_ident_byte))
    }

    /// `suffix` is only a chain of [`VIEW_METHODS`] calls, `?`, closing
    /// parentheses and index expressions.
    fn view_suffix(suffix: &str) -> bool {
        let mut s = suffix.trim_start();
        loop {
            if s.is_empty() {
                return true;
            }
            if let Some(r) = s
                .strip_prefix('?')
                .or_else(|| s.strip_prefix(')'))
                .or_else(|| s.strip_prefix(".await"))
            {
                s = r.trim_start();
                continue;
            }
            if s.starts_with('[') {
                let mut depth = 0i32;
                let mut cut = None;
                for (k, c) in s.char_indices() {
                    match c {
                        '[' => depth += 1,
                        ']' => {
                            depth -= 1;
                            if depth == 0 {
                                cut = Some(k + 1);
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                let Some(cut) = cut else {
                    return false;
                };
                s = s[cut..].trim_start();
                continue;
            }
            let Some(r) = s.strip_prefix('.') else {
                return false;
            };
            let name: String = r
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if !VIEW_METHODS.contains(&name.as_str()) {
                return false;
            }
            let r = &r[name.len()..];
            if r.starts_with('(') {
                let inner = balanced(r, 0);
                s = r[inner.len() + 2..].trim_start();
            } else {
                // A field, not a method: a projection.
                return false;
            }
        }
    }

    /// Strong terms (fixed plus `extra`) that reach the value of `expr`
    /// through a FUNCTION call: `expr` is `path::to::f(args)` (behind `&` /
    /// `*`, optionally followed by [`VIEW_METHODS`], `?` and `.await`) and an
    /// argument's value is a term. The callee may hand back the credential
    /// or a view of it (`decode_path_zeroizing(path)?`), so the result
    /// propagates. A method call on a term (`url.host_str()`) is not this
    /// form: only [`VIEW_METHODS`] keep the receiver's value.
    fn call_flow_terms(expr: &str, extra: &[String]) -> Vec<String> {
        let code = expr.trim().trim_end_matches(';').trim_end();
        let code = code.trim_start_matches(['&', '*']).trim_start();
        let bytes = code.as_bytes();
        let mut i = 0;
        loop {
            let s = i;
            while i < bytes.len() && is_ident_byte(bytes[i]) {
                i += 1;
            }
            if i == s {
                return Vec::new();
            }
            if code[i..].starts_with("::") {
                i += 2;
                continue;
            }
            break;
        }
        if i >= bytes.len() || bytes[i] != b'(' {
            return Vec::new();
        }
        let inner = balanced(code, i);
        let after = &code[i + inner.len() + 2..];
        if !view_suffix(after) {
            return Vec::new();
        }
        let (inner, _) = blank_literals(inner);
        let mut out = Vec::new();
        for arg in split_top_level(&inner) {
            for t in value_flow_terms(&arg, extra) {
                if !out.contains(&t) {
                    out.push(t);
                }
            }
        }
        out
    }

    /// Split a `let` pattern from its type annotation at the first single
    /// `:`. A path pattern's `::` is not an annotation: splitting there read
    /// `let Value::String(real_str) = slot` as pattern `Value`, so the
    /// binding was never a term (found by plan 126.1-49).
    fn split_type_annotation(pat_ty: &str) -> (&str, &str) {
        let bytes = pat_ty.as_bytes();
        for (k, &b) in bytes.iter().enumerate() {
            let double = bytes.get(k + 1) == Some(&b':') || (k > 0 && bytes[k - 1] == b':');
            if b == b':' && !double {
                return (&pat_ty[..k], &pat_ty[k + 1..]);
            }
        }
        (pat_ty, "")
    }

    /// The propagation set of a fn: `seed` (declared and propagated
    /// parameters) plus every binding that is type-derived (declared
    /// `Zeroizing<`/`KeyMaterial`/`load_secret(`, or any binding of a fn
    /// that returns zeroizing memory) or whose initializer's VALUE is a
    /// propagation term ([`value_flow_terms`]). Grown until stable; a
    /// binding inherits the call chains of the term it renames.
    fn propagation_terms(
        text: &str,
        seed: &[String],
        zero_fn: bool,
        chains: &mut BTreeMap<String, Vec<String>>,
    ) -> Vec<String> {
        let mut terms: Vec<String> = seed.to_vec();
        loop {
            let before = terms.len();
            let mut from = 0;
            while let Some(pos) = text[from..].find("let ") {
                let at = from + pos;
                from = at + 4;
                if at > 0 && is_ident_byte(text.as_bytes()[at - 1]) {
                    continue;
                }
                let stmt = &text[at..let_end(text, at)];
                let (pat_ty, rhs) = stmt.split_once('=').unwrap_or((stmt, ""));
                let (pat, ty) = split_type_annotation(&pat_ty[4..]);
                if pat.contains("Err(") {
                    continue;
                }
                let (rhs_code, _) = blank_literals(rhs);
                let mut flow = value_flow_terms(&rhs_code, &terms);
                flow.extend(call_flow_terms(&rhs_code, &terms));
                let typed = zero_fn
                    || SECRET_DECLS
                        .iter()
                        .any(|d| stmt.contains(d) || ty.contains(d));
                if typed || !flow.is_empty() {
                    let inherited = flow.iter().find_map(|t| chains.get(t).cloned());
                    for id in pattern_idents(pat) {
                        if !terms.contains(&id) {
                            terms.push(id.clone());
                        }
                        if let Some(ch) = &inherited {
                            chains.entry(id).or_insert_with(|| ch.clone());
                        }
                    }
                }
            }
            if terms.len() == before {
                break;
            }
        }
        terms.sort();
        terms.dedup();
        terms
    }

    /// Let-binding terms of `text`, grown from `seed` until stable. A binding
    /// derived from a term inherits that term's call chains.
    fn derive_terms(
        text: &str,
        seed: &[String],
        zero_fn: bool,
        chains: &mut BTreeMap<String, Vec<String>>,
    ) -> Vec<String> {
        let mut terms: Vec<String> = seed.to_vec();
        loop {
            let before = terms.len();
            let mut from = 0;
            while let Some(pos) = text[from..].find("let ") {
                let at = from + pos;
                from = at + 4;
                if at > 0 && is_ident_byte(text.as_bytes()[at - 1]) {
                    continue;
                }
                let stmt_end = let_end(text, at);
                let stmt = &text[at..stmt_end];
                let (pat_ty, rhs) = stmt.split_once('=').unwrap_or((stmt, ""));
                let (pat, ty) = split_type_annotation(&pat_ty[4..]);
                let (rhs_code, _) = blank_literals(rhs);
                let derived = strong_terms(&rhs_code, &terms);
                // A refutable `Err(..)` pattern binds an error, not the value.
                let tainted = !pat.contains("Err(")
                    && (zero_fn
                        || SECRET_DECLS
                            .iter()
                            .any(|d| stmt.contains(d) || ty.contains(d))
                        || !derived.is_empty());
                if tainted {
                    let inherited = derived.iter().find_map(|t| chains.get(t).cloned());
                    for id in pattern_idents(pat) {
                        if !terms.contains(&id) {
                            terms.push(id.clone());
                        }
                        if let Some(ch) = &inherited {
                            chains.entry(id).or_insert_with(|| ch.clone());
                        }
                    }
                }
            }
            if terms.len() == before {
                break;
            }
        }
        terms.sort();
        terms.dedup();
        terms
    }

    fn collect_fns(prod: &str) -> Vec<FnInfo> {
        let impls = collect_impls(prod);
        let mut fns = Vec::new();
        let mut off = 0usize;
        let lines: Vec<&str> = prod.split_inclusive('\n').collect();
        for (li, line) in lines.iter().enumerate() {
            let line_off = off;
            off += line.len();
            let trimmed = line.trim_start();
            let indent = line.len() - trimmed.len();
            let mut rest = trimmed;
            loop {
                let mut changed = false;
                for p in [
                    "pub(crate) ",
                    "pub(super) ",
                    "pub ",
                    "async ",
                    "const ",
                    "unsafe ",
                ] {
                    if let Some(r) = rest.strip_prefix(p) {
                        rest = r;
                        changed = true;
                    }
                }
                if !changed {
                    break;
                }
            }
            let Some(after_fn) = rest.strip_prefix("fn ") else {
                continue;
            };
            let name: String = after_fn
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if name.is_empty() {
                continue;
            }
            // Body: from the first `{` after the header to the closing line.
            // First `{` or `;` at bracket depth zero (a `;` inside `[u8; 32]`
            // is not a bodyless fn).
            let mut depth = 0i32;
            let mut open_rel = None;
            for (k, b) in prod.as_bytes()[line_off..].iter().enumerate() {
                match b {
                    b'(' | b'[' => depth += 1,
                    b')' | b']' => depth -= 1,
                    b'{' if depth <= 0 => {
                        open_rel = Some(k);
                        break;
                    }
                    b';' if depth <= 0 => break,
                    _ => {}
                }
            }
            let Some(open_rel) = open_rel else {
                continue;
            };
            let header = &prod[line_off..line_off + open_rel];
            let one_line = line.trim_end().ends_with('}');
            let end = if one_line {
                off
            } else {
                let closer = format!("{}{}", " ".repeat(indent), '\x7d');
                let mut e = prod.len();
                let mut o2 = off;
                for l in &lines[li + 1..] {
                    o2 += l.len();
                    if l.trim_end() == closer {
                        e = o2;
                        break;
                    }
                }
                e
            };
            let text = &prod[line_off..end];
            // A fn that RETURNS zeroizing memory builds a credential-bearing
            // buffer: every one of its parameters and bindings is held to the
            // property, whatever it is called.
            let zero_fn = header
                .split_once("->")
                .is_some_and(|(_, ret)| ret.contains("Zeroizing") || ret.contains("KeyMaterial"));
            let mut seed: Vec<String> = Vec::new();
            let mut params: Vec<Vec<String>> = Vec::new();
            let mut has_self = false;
            // The parameter list opens after `fn name`: the first `(` of the
            // header is `pub(crate)`'s for a crate-visible fn (that read
            // `crate` as the parameter list, so no such fn ever had a
            // parameter term).
            let sig = header.find("fn ").map_or(header, |k| &header[k..]);
            if let (Some(po), Some(_)) = (sig.find('('), sig.rfind(')')) {
                let list = balanced(sig, po);
                let mut depth = 0i32;
                let mut cur = String::new();
                let mut parts = Vec::new();
                let mut prev = ' ';
                for c in list.chars() {
                    match c {
                        '<' | '(' | '[' => depth += 1,
                        '>' if prev != '-' => depth -= 1,
                        ')' | ']' => depth -= 1,
                        ',' if depth <= 0 => {
                            parts.push(std::mem::take(&mut cur));
                            prev = c;
                            continue;
                        }
                        _ => {}
                    }
                    prev = c;
                    cur.push(c);
                }
                parts.push(cur);
                for part in parts {
                    let part = part.trim();
                    if part.is_empty() {
                        continue;
                    }
                    let recv = part
                        .split(':')
                        .next()
                        .unwrap_or(part)
                        .trim()
                        .replace("mut ", "");
                    let is_self = recv == "self"
                        || recv == "&self"
                        || (recv.starts_with("&'") && recv.ends_with(" self"));
                    if params.is_empty() && is_self {
                        has_self = true;
                        params.push(vec!["self".to_string()]);
                        continue;
                    }
                    match part.split_once(':') {
                        Some((n, ty)) => {
                            let idents = pattern_idents(n);
                            if zero_fn || SECRET_DECLS.iter().any(|d| ty.contains(d)) {
                                seed.extend(idents.iter().cloned());
                            }
                            params.push(idents);
                        }
                        None => params.push(Vec::new()),
                    }
                }
            }
            let impl_type = impls
                .iter()
                .filter(|(i_indent, s, e, _)| *i_indent < indent && *s <= line_off && line_off < *e)
                .max_by_key(|(_, s, _, _)| *s)
                .map(|(_, _, _, t)| t.clone());
            let mut chains = BTreeMap::new();
            let prop = propagation_terms(text, &seed, zero_fn, &mut chains);
            let terms = derive_terms(text, &prop, zero_fn, &mut chains);
            fns.push(FnInfo {
                name,
                start: line_off,
                end,
                indent,
                params,
                has_self,
                impl_type,
                zero_fn,
                seed,
                prop,
                terms,
                chains,
            });
        }
        fns
    }

    /// Innermost fn containing `at` whose header indent is below the
    /// indent of the line holding `at`.
    fn enclosing_fn(fns: &[FnInfo], prod: &str, at: usize) -> Option<usize> {
        let line_start = prod[..at].rfind('\n').map_or(0, |p| p + 1);
        let indent = prod[line_start..].len() - prod[line_start..].trim_start().len();
        fns.iter()
            .enumerate()
            .filter(|(_, f)| f.start <= at && at < f.end && f.indent < indent.max(1))
            .max_by_key(|(_, f)| f.start)
            .map(|(i, _)| i)
    }

    enum CallKind {
        /// `name(..)`
        Free,
        /// `Qual::name(..)`; the qualifier's last segment.
        Path(String),
        /// `recv.name(..)`; the receiver is argument 0.
        Method,
    }

    /// A call to a function defined in a scanned file. `args` are aligned
    /// with the callee's parameter positions (a method call's receiver is
    /// position 0, as `self`).
    struct CallSite {
        caller: usize,
        name: String,
        kind: CallKind,
        args: Vec<String>,
    }

    fn call_sites(prod: &str, fns: &[FnInfo], names: &BTreeSet<String>) -> Vec<CallSite> {
        let mask = literal_mask(prod);
        let bytes = prod.as_bytes();
        let mut out = Vec::new();
        let mut i = 0;
        while i < bytes.len() {
            let b = bytes[i];
            if mask[i]
                || !(b.is_ascii_alphabetic() || b == b'_')
                || (i > 0 && is_ident_byte(bytes[i - 1]))
            {
                i += 1;
                continue;
            }
            let mut j = i;
            while j < bytes.len() && is_ident_byte(bytes[j]) {
                j += 1;
            }
            let name = &prod[i..j];
            let is_call = j < bytes.len() && bytes[j] == b'(';
            if is_call && names.contains(name) && !prod[..i].ends_with("fn ") {
                if let Some(caller) = enclosing_fn(fns, prod, i) {
                    let kind = if i > 0 && bytes[i - 1] == b'.' {
                        CallKind::Method
                    } else if prod[..i].ends_with("::") {
                        let q_end = i - 2;
                        let mut q_start = q_end;
                        while q_start > 0 && is_ident_byte(bytes[q_start - 1]) {
                            q_start -= 1;
                        }
                        CallKind::Path(prod[q_start..q_end].to_string())
                    } else {
                        CallKind::Free
                    };
                    let (inner, _) = blank_literals(balanced(prod, j));
                    let mut args = split_top_level(&inner);
                    if matches!(kind, CallKind::Method) {
                        let rs = receiver_start(prod, i - 1);
                        let (recv, _) = blank_literals(&prod[rs..i - 1]);
                        args.insert(0, recv);
                    }
                    out.push(CallSite {
                        caller,
                        name: name.to_string(),
                        kind,
                        args,
                    });
                }
            }
            i = j;
        }
        out
    }

    /// A call site with its caller file and its candidate callees
    /// `(file, fn)`.
    type ResolvedSite = (usize, CallSite, Vec<(usize, usize)>);

    /// What interprocedural propagation did, for the blindness check.
    struct Propagation {
        rounds: usize,
        /// Functions that received at least one propagated term.
        receivers: Vec<String>,
        /// Callee names that resolved to more than one candidate (every
        /// candidate is propagated to: an over-approximation).
        collisions: Vec<String>,
    }

    /// Maximum propagation rounds before the scanner gives up (a panic,
    /// never a silent partial result).
    const PROPAGATION_ROUND_CAP: usize = 64;

    /// Interprocedural term propagation (R4-A-WR-02). A call `f(.., a_i, ..)`
    /// to a function `f` defined in a scanned file, where `a_i` mentions a
    /// strong term of the caller, makes `f`'s parameter `i` a term inside `f`
    /// (and every binding derived from it), iterated to a fixpoint across
    /// all files.
    fn propagate(files: &[(&str, &str)], fns: &mut [Vec<FnInfo>]) -> Propagation {
        let names: BTreeSet<String> = fns.iter().flatten().map(|f| f.name.clone()).collect();
        // (caller file, site, candidates as (file, fn)).
        let mut sites: Vec<ResolvedSite> = Vec::new();
        let mut collisions = BTreeSet::new();
        for (k, (_, prod)) in files.iter().enumerate() {
            for site in call_sites(prod, &fns[k], &names) {
                let caller_impl = fns[k][site.caller].impl_type.clone();
                let mut cands = Vec::new();
                for (cf, list) in fns.iter().enumerate() {
                    for (ci, f) in list.iter().enumerate() {
                        if f.name != site.name {
                            continue;
                        }
                        let ok = match &site.kind {
                            CallKind::Method => f.has_self,
                            CallKind::Free => f.impl_type.is_none(),
                            CallKind::Path(q) if q == "Self" => {
                                f.impl_type.is_some() && f.impl_type == caller_impl
                            }
                            CallKind::Path(q)
                                if q.starts_with(|c: char| c.is_ascii_uppercase()) =>
                            {
                                f.impl_type.as_deref() == Some(q.as_str())
                            }
                            CallKind::Path(_) => f.impl_type.is_none(),
                        };
                        if ok {
                            cands.push((cf, ci));
                        }
                    }
                }
                if cands.len() > 1 {
                    collisions.insert(format!("{} x{}", site.name, cands.len()));
                }
                if !cands.is_empty() {
                    sites.push((k, site, cands));
                }
            }
        }
        let mut rounds = 0;
        loop {
            assert!(
                rounds < PROPAGATION_ROUND_CAP,
                "interprocedural propagation did not converge in {PROPAGATION_ROUND_CAP} rounds"
            );
            rounds += 1;
            // (callee file, callee fn, param ident, chain)
            let mut updates: Vec<(usize, usize, String, String)> = Vec::new();
            for (k, site, cands) in &sites {
                let caller = &fns[*k][site.caller];
                for (pos, arg) in site.args.iter().enumerate() {
                    let hits = strong_terms(arg, &caller.prop);
                    if hits.is_empty() {
                        continue;
                    }
                    let bases: Vec<String> = hits
                        .iter()
                        .find_map(|t| caller.chains.get(t).cloned())
                        .unwrap_or_else(|| vec![format!("{} {}", files[*k].0, caller.name)]);
                    for (cf, ci) in cands {
                        let callee = &fns[*cf][*ci];
                        let Some(idents) = callee.params.get(pos) else {
                            continue;
                        };
                        for ident in idents {
                            let hop = format!("{} {}({ident})", files[*cf].0, callee.name);
                            for base in &bases {
                                // A cycle (recursion) adds no new chain.
                                if base.contains(&hop) {
                                    updates.push((*cf, *ci, ident.clone(), base.clone()));
                                    continue;
                                }
                                updates.push((
                                    *cf,
                                    *ci,
                                    ident.clone(),
                                    format!(
                                        "{base} -[{}: `{}`]-> {hop}",
                                        hits.join(","),
                                        arg.trim()
                                    ),
                                ));
                            }
                        }
                    }
                }
            }
            let mut touched = BTreeSet::new();
            for (cf, ci, ident, chain) in updates {
                let f = &mut fns[cf][ci];
                let mut grew = false;
                if !f.seed.contains(&ident) {
                    f.seed.push(ident.clone());
                    grew = true;
                }
                let list = f.chains.entry(ident).or_default();
                if list.len() < 4 && !list.contains(&chain) {
                    list.push(chain);
                    grew = true;
                }
                if grew {
                    touched.insert((cf, ci));
                }
            }
            if touched.is_empty() {
                break;
            }
            for (cf, ci) in touched {
                let prod = files[cf].1;
                let f = &mut fns[cf][ci];
                let text = &prod[f.start..f.end];
                let mut chains = std::mem::take(&mut f.chains);
                f.prop = propagation_terms(text, &f.seed, f.zero_fn, &mut chains);
                f.terms = derive_terms(text, &f.prop, f.zero_fn, &mut chains);
                f.chains = chains;
            }
        }
        let receivers = fns
            .iter()
            .enumerate()
            .flat_map(|(k, list)| {
                list.iter()
                    .filter(|f| !f.chains.is_empty())
                    .map(move |f| format!("{} {}", files[k].0, f.name))
            })
            .collect();
        Propagation {
            rounds,
            receivers,
            collisions: collisions.into_iter().collect(),
        }
    }

    /// Every credential copy form across `files` (name, production text),
    /// with interprocedural propagation, before the allowlist.
    fn copy_findings(files: &[(&str, &str)]) -> (Vec<Finding>, Propagation) {
        let mut fns: Vec<Vec<FnInfo>> = files.iter().map(|(_, p)| collect_fns(p)).collect();
        let stats = propagate(files, &mut fns);
        let mut all = Vec::new();
        for (k, (file, prod)) in files.iter().enumerate() {
            all.extend(findings_in(file, prod, &fns[k]));
        }
        (all, stats)
    }

    /// [`copy_findings`] over one file.
    fn secret_copy_findings(file: &str, prod: &str) -> Vec<Finding> {
        copy_findings(&[(file, prod)]).0
    }

    /// Copy forms in one file, given its (propagated) fns.
    fn findings_in(file: &str, prod: &str, fns: &[FnInfo]) -> Vec<Finding> {
        let mut found = Vec::new();
        let line_of = |at: usize| prod[..at].matches('\n').count() + 1;
        let mut push = |at: usize, form: &str, text: &str| {
            let idx = enclosing_fn(fns, prod, at);
            let func = idx.map_or("<item>".to_string(), |i| fns[i].name.clone());
            // The chain of a propagated term in the copied text, else the
            // local term that matched.
            let chain = idx
                .and_then(|i| {
                    fns[i]
                        .chains
                        .iter()
                        .find(|(t, _)| occurs(text, t))
                        .map(|(_, c)| c.join(" | "))
                        .or_else(|| {
                            SECRET_TERMS
                                .iter()
                                .map(|t| (*t).to_string())
                                .chain(fns[i].terms.iter().cloned())
                                .find(|t| occurs(text, t))
                                .map(|t| ["local term `", t.as_str(), "`"].concat())
                        })
                })
                .unwrap_or_default();
            found.push(Finding {
                file: file.to_string(),
                func,
                form: form.to_string(),
                line: line_of(at),
                chain,
            });
        };
        let terms_at = |at: usize| -> Vec<String> {
            enclosing_fn(fns, prod, at).map_or_else(Vec::new, |i| fns[i].terms.clone())
        };
        // format! / format_args!: arguments and inline captures.
        for mac in ["format!(", "format_args!("] {
            let mut from = 0;
            while let Some(pos) = prod[from..].find(mac) {
                let at = from + pos;
                from = at + mac.len();
                let terms = terms_at(at);
                let args = balanced(prod, at + mac.len() - 1);
                let (code, literals) = blank_literals(args);
                let inline = literals.iter().any(|l| {
                    SECRET_TERMS
                        .iter()
                        .map(|t| (*t).to_string())
                        .chain(terms.iter().cloned())
                        .filter(|t| !t.ends_with(')'))
                        .any(|t| {
                            l.contains(["\x7b", t.as_str(), "\x7d"].concat().as_str())
                                || l.contains(["\x7b", t.as_str(), ":"].concat().as_str())
                        })
                });
                if has_term(&code, &terms).is_some() || inline {
                    push(at, mac, args);
                }
            }
        }
        // Receiver-only methods, including the case-mapping copies and the
        // path-form `map(..)` copies of every element.
        for call in [
            ".to_string()",
            ".to_owned()",
            ".clone()",
            ".to_vec()",
            ".into()",
            ".into_owned()",
            ".concat()",
            ".to_ascii_lowercase()",
            ".to_lowercase()",
            ".to_uppercase()",
            ".to_ascii_uppercase()",
            ".map(str::to_string)",
            ".map(String::from)",
            ".map(ToString::to_string)",
            ".map(ToOwned::to_owned)",
            ".repeat(",
        ] {
            let mut from = 0;
            while let Some(pos) = prod[from..].find(call) {
                let at = from + pos;
                from = at + call.len();
                let start = receiver_start(prod, at);
                let (receiver, _) = blank_literals(&prod[start..at]);
                if has_term(&receiver, &terms_at(at)).is_some() {
                    push(at, call, &receiver);
                }
            }
        }
        // Receiver and arguments.
        for call in [".replace(", ".replacen(", ".join("] {
            let mut from = 0;
            while let Some(pos) = prod[from..].find(call) {
                let at = from + pos;
                from = at + call.len();
                let terms = terms_at(at);
                let start = receiver_start(prod, at);
                let (receiver, _) = blank_literals(&prod[start..at]);
                if has_term(&receiver, &terms).is_some() {
                    push(at, &format!("{call} receiver"), &receiver);
                }
                let (args, _) = blank_literals(balanced(prod, at + call.len() - 1));
                if has_term(&args, &terms).is_some() {
                    push(at, &format!("{call} argument"), &args);
                }
            }
        }
        // Free functions copying their argument. `decode_binary` returns its
        // own buffer: a copy unless wrapped in Zeroizing at once (allowlist).
        for call in [
            "String::from(",
            "Vec::from(",
            "Box::from(",
            "urlencoding::encode(",
            "from_utf8_lossy(",
            "decode_binary(",
            "serde_json::to_vec(",
            "serde_json::to_string(",
        ] {
            let mut from = 0;
            while let Some(pos) = prod[from..].find(call) {
                let at = from + pos;
                from = at + call.len();
                let (args, _) = blank_literals(balanced(prod, at + call.len() - 1));
                if has_term(&args, &terms_at(at)).is_some() {
                    push(at, call, &args);
                }
            }
        }
        // Appends: a term as the argument OR the receiver (a credential
        // buffer that may grow) is a finding outside an allowlisted builder.
        for call in [
            ".push_str(",
            ".extend_from_slice(",
            ".extend(",
            ".insert_str(",
        ] {
            let mut from = 0;
            while let Some(pos) = prod[from..].find(call) {
                let at = from + pos;
                from = at + call.len();
                let terms = terms_at(at);
                let start = receiver_start(prod, at);
                let (receiver, _) = blank_literals(&prod[start..at]);
                let (args, _) = blank_literals(balanced(prod, at + call.len() - 1));
                if has_term(&receiver, &terms).is_some() || has_term(&args, &terms).is_some() {
                    let both = [receiver.as_str(), args.as_str()].join(" ");
                    push(at, call, &both);
                }
            }
        }
        found.sort_by(|a, b| (a.line, &a.form).cmp(&(b.line, &b.form)));
        found.dedup();
        found
    }

    /// Problems of `found` against `list`: a group `(file, fn, form)` that is
    /// not allowed, or allowed with a different count.
    fn allowlist_problems(found: &[Finding], list: &[Allow]) -> Vec<String> {
        let mut groups: Vec<(&Finding, usize)> = Vec::new();
        for f in found {
            match groups
                .iter_mut()
                .find(|(g, _)| g.file == f.file && g.func == f.func && g.form == f.form)
            {
                Some((_, n)) => *n += 1,
                None => groups.push((f, 1)),
            }
        }
        let mut problems = Vec::new();
        for (g, n) in groups {
            let allowed = list.iter().find(|(file, func, form, _, _)| {
                *file == g.file && *func == g.func && *form == g.form
            });
            match allowed {
                None => problems.push(format!(
                    "unallowed: {} fn {} {} x{n} (first at prod line {}){}",
                    g.file,
                    g.func,
                    g.form,
                    g.line,
                    if g.chain.is_empty() {
                        String::new()
                    } else {
                        format!(" via {}", g.chain)
                    }
                )),
                Some((_, _, _, count, _)) if *count != n => problems.push(format!(
                    "count changed: {} fn {} {} allowed {count}, found {n}",
                    g.file, g.func, g.form
                )),
                Some(_) => {}
            }
        }
        problems
    }

    /// Allowlist entries that no finding matches (or without a reason).
    fn stale_entries(found: &[Finding], list: &[Allow]) -> Vec<String> {
        list.iter()
            .filter(|(file, func, form, _, reason)| {
                reason.is_empty()
                    || !found
                        .iter()
                        .any(|f| f.file == *file && f.func == *func && f.form == *form)
            })
            .map(|(file, func, form, _, _)| {
                format!("stale or unexplained ({file}, {func}, {form})")
            })
            .collect()
    }

    /// Wrap one or more probe lines in a fn named `name`.
    fn probe_src(name: &str, lines: &[&str]) -> String {
        let mut s = ["fn ", name, "() \x7b\n"].concat();
        for l in lines {
            s.push_str("    ");
            s.push_str(l);
            s.push('\n');
        }
        s.push_str("\x7d\n");
        s
    }

    const SCANNED: &[(&str, &str)] = &[
        ("reverse.rs", include_str!("reverse.rs")),
        ("credential.rs", include_str!("credential.rs")),
        ("session_route.rs", include_str!("session_route.rs")),
        ("config.rs", include_str!("config.rs")),
        ("agent_key.rs", include_str!("agent_key.rs")),
        ("server.rs", include_str!("server.rs")),
        ("capture.rs", include_str!("capture.rs")),
        ("oauth2.rs", include_str!("oauth2.rs")),
        ("spiffe.rs", include_str!("spiffe.rs")),
        // R5-A-IN-05: auth.rs holds the JWT-SVID
        // (`UpstreamAuthMaterial::BearerToken`) and hands it on.
        ("auth.rs", include_str!("auth.rs")),
    ];

    /// R5-A-IN-05: auth.rs (the JWT-SVID holder) is in the scanned set, its
    /// production region is real code, and a copy of the token added there
    /// is found by the same interprocedural scan the main test runs.
    /// Secondary guard (structural).
    #[test]
    fn session_key_zeroize_scans_auth_rs() {
        let auth = SCANNED
            .iter()
            .find(|(f, _)| *f == "auth.rs")
            .map(|(_, s)| *s)
            .expect("auth.rs is in SCANNED");
        let prod = production_region(auth);
        assert!(
            prod.lines().count() > 50,
            "auth.rs production region is empty"
        );
        assert!(
            !prod.contains("#[test]"),
            "auth.rs: test code in prod region"
        );
        let anchor = "delegation: crate::spiffe::delegation_from_jwt(token.as_str()),";
        assert!(prod.contains(anchor), "probe anchor missing from auth.rs");
        let clean: Vec<(&str, String)> = SCANNED
            .iter()
            .map(|(f, s)| (*f, production_region(s)))
            .collect();
        let files = |set: &[(&str, String)]| -> Vec<Finding> {
            let refs: Vec<(&str, &str)> = set.iter().map(|(f, p)| (*f, p.as_str())).collect();
            copy_findings(&refs).0
        };
        let in_auth = |found: &[Finding]| found.iter().filter(|f| f.file == "auth.rs").count();
        let baseline = in_auth(&files(&clean));
        let perturbed: Vec<(&str, String)> = clean
            .iter()
            .map(|(f, p)| {
                let p = if *f == "auth.rs" {
                    p.replace(
                        anchor,
                        "delegation: crate::spiffe::delegation_from_jwt(&token.to_string()),",
                    )
                } else {
                    p.clone()
                };
                (*f, p)
            })
            .collect();
        let found = files(&perturbed);
        assert!(
            in_auth(&found) > baseline,
            "a token copy added to auth.rs was not found: {:#?}",
            found
                .iter()
                .filter(|f| f.file == "auth.rs")
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn session_key_zeroize_no_format_with_secret() {
        let mut scanned_lines = 0usize;
        let mut prods: Vec<(&str, String)> = Vec::new();
        for (file, src) in SCANNED {
            let prod = production_region(src);
            let lines = prod.lines().count();
            assert!(lines > 50, "{file}: production region is empty (vacuous)");
            scanned_lines += lines;
            // A truncated skip of a test module would leave test fns in the
            // "production" text and silently scan the wrong code.
            assert!(
                !prod.contains("#[test]"),
                "{file}: test code in prod region"
            );
            prods.push((file, prod));
        }
        assert!(scanned_lines > 3000);
        let files: Vec<(&str, &str)> = prods.iter().map(|(f, p)| (*f, p.as_str())).collect();
        // Interprocedural: terms propagate across every scanned file.
        let (all, stats) = copy_findings(&files);
        eprintln!(
            "interprocedural propagation: {} fns received a term in {} rounds; \
             name collisions (over-approximated): {:?}",
            stats.receivers.len(),
            stats.rounds,
            stats.collisions
        );
        // Blindness check: propagation must reach the known credential
        // consumer, or the interprocedural half is not running.
        assert!(!stats.receivers.is_empty(), "propagation is blind");
        assert!(
            stats
                .receivers
                .iter()
                .any(|r| r == "config.rs path_is_ambiguous"),
            "the url_path probe consumer received no term: {:?}",
            stats.receivers
        );
        // R4-A-WR-03: the capture path's token holders receive terms.
        for consumer in [
            "capture.rs rewrite_response_fields",
            "capture.rs value_at_path_mut",
            "capture.rs resolve_request_nonce_fields",
            "capture.rs json_to_vec_zeroizing",
            // Plan 126.1-50: the OAuth2 / jwt-bearer exchange's credential
            // holders receive terms (the client secret / assertion into the
            // form builder, the body into the request builder, the response
            // into the body and JSON helpers).
            "oauth2.rs build_form_body",
            "oauth2.rs build_token_http_request",
            "oauth2.rs token_response_body",
            "oauth2.rs parse_token_response",
            "oauth2.rs take_access_token",
        ] {
            assert!(
                stats.receivers.iter().any(|r| r == consumer),
                "{consumer} received no term: {:?}",
                stats.receivers
            );
        }
        let problems = allowlist_problems(&all, COPY_ALLOWLIST);
        assert!(problems.is_empty(), "secret copies: {problems:#?}");
        let stale = stale_entries(&all, COPY_ALLOWLIST);
        assert!(stale.is_empty(), "{stale:#?}");
    }

    #[test]
    fn session_key_zeroize_scanner_detects_every_shape() {
        // One probe per entry, each on its own line (a shared line let the
        // earlier self-test pass vacuously). Each must yield exactly ONE
        // finding, of the expected form.
        let probes: &[(&[&str], &str)] = &[
            (
                &["let a = fmt.replace(\"\x7b\x7d\", secret);"],
                ".replace( argument",
            ),
            (
                &["let a = secret.replace(\"a\", \"b\");"],
                ".replace( receiver",
            ),
            (
                &[
                    "let v = cred.header_value.as_str();",
                    "let w = format!(\"\x7bv\x7d\");",
                ],
                "format!(",
            ),
            (&["let a = format!(\"\x7b\x7d\", secret);"], "format!("),
            (&["let a = String::from(secret);"], "String::from("),
            (&["let a: String = secret.into();"], ".into()"),
            (&["let a = secret.as_bytes().to_vec();"], ".to_vec()"),
            (&["let a = [x, secret].concat();"], ".concat()"),
            (&["let a = parts.join(secret);"], ".join( argument"),
            (
                &["let a = urlencoding::encode(secret);"],
                "urlencoding::encode(",
            ),
            (&["buf.push_str(secret);"], ".push_str("),
            (
                &["buf.extend_from_slice(secret.as_bytes());"],
                ".extend_from_slice(",
            ),
            (&["buf.extend(secret.bytes());"], ".extend("),
            (
                &["let p: Zeroizing<String> = make();", "let a = p.clone();"],
                ".clone()",
            ),
            (
                &["let renamed = secret;", "let a = renamed.to_string();"],
                ".to_string()",
            ),
            (&["let b = probe.to_owned();"], ".to_owned()"),
            (&["let a = secret.into_owned();"], ".into_owned()"),
            (
                &["let a = fmt.replacen(\"x\", secret, 1);"],
                ".replacen( argument",
            ),
        ];
        for (lines, form) in probes {
            let src = probe_src("not_a_builder", lines);
            let found = secret_copy_findings("probe.rs", &src);
            assert_eq!(
                found.len(),
                1,
                "expected exactly one finding for {lines:?}, got {found:#?}"
            );
            assert_eq!(found[0].form, *form, "{lines:?}");
            assert_eq!(found[0].func, "not_a_builder");
        }
        let good: &[&[&str]] = &[
            &["let a = format!(\"\x7b\x7d\", cred.header_name);"],
            &["let msg = \"header_value is hidden\".to_string();"],
            &["request_line.clone();"],
            &["let a = path.split('?').next();"],
        ];
        for lines in good {
            let src = probe_src("not_a_builder", lines);
            assert!(
                secret_copy_findings("probe.rs", &src).is_empty(),
                "scanner flagged innocent: {lines:?}"
            );
        }
    }

    #[test]
    fn session_key_zeroize_builders_allowlisted() {
        let list: &[Allow] = &[(
            "credential.rs",
            "build_header_value",
            ".push_str(",
            1,
            "test builder",
        )];
        // An allowlisted (file, fn, form, count) is clean.
        let src = probe_src("build_header_value", &["out.push_str(secret);"]);
        let found = secret_copy_findings("credential.rs", &src);
        assert_eq!(found.len(), 1);
        assert!(allowlist_problems(&found, list).is_empty());
        assert!(stale_entries(&found, list).is_empty());
        // Another fn name, another file, another form, a second copy: all fail.
        let other = probe_src("build_header_value_copy", &["out.push_str(secret);"]);
        let found = secret_copy_findings("credential.rs", &other);
        assert_eq!(allowlist_problems(&found, list).len(), 1);
        assert_eq!(stale_entries(&found, list).len(), 1);
        let found = secret_copy_findings("config.rs", &src);
        assert_eq!(allowlist_problems(&found, list).len(), 1);
        let clone = probe_src("build_header_value", &["let a = secret.clone();"]);
        let found = secret_copy_findings("credential.rs", &clone);
        assert_eq!(allowlist_problems(&found, list).len(), 1);
        let two = probe_src(
            "build_header_value",
            &["out.push_str(secret);", "out.push_str(secret);"],
        );
        let found = secret_copy_findings("credential.rs", &two);
        assert_eq!(found.len(), 2);
        assert_eq!(allowlist_problems(&found, list).len(), 1);
    }

    /// Source text from lines (a closing brace is written `\x7d`).
    fn src_lines(lines: &[&str]) -> String {
        let mut s = lines.join("\n");
        s.push('\n');
        s
    }

    /// R4-A-WR-02: a copy made one or two calls away from the credential is
    /// a finding in the callee, and the finding names the call chain.
    #[test]
    fn session_key_zeroize_scanner_detects_callee_copy() {
        // Two calls deep: caller -> mid -> helper.
        let src = src_lines(&[
            "fn helper(p: &str) \x7b",
            "    let l = p.to_ascii_lowercase();",
            "\x7d",
            "fn mid(q: &str) \x7b",
            "    helper(q);",
            "\x7d",
            "fn caller() \x7b",
            "    mid(&secret);",
            "\x7d",
        ]);
        let found = secret_copy_findings("probe.rs", &src);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(found[0].func, "helper");
        assert_eq!(found[0].form, ".to_ascii_lowercase()");
        let chain = &found[0].chain;
        assert!(chain.contains("probe.rs caller"), "{chain}");
        assert!(chain.contains("probe.rs mid(q)"), "{chain}");
        assert!(chain.contains("probe.rs helper(p)"), "{chain}");
        // The same shape with a non-credential argument is clean.
        let clean = src.replace("mid(&secret)", "mid(&plain)");
        assert!(secret_copy_findings("probe.rs", &clean).is_empty());

        // One call deep, through a rename.
        let src = src_lines(&[
            "fn h1(p: &str) \x7b",
            "    let l = p.to_lowercase();",
            "\x7d",
            "fn c1() \x7b",
            "    let renamed = probe;",
            "    h1(renamed);",
            "\x7d",
        ]);
        let found = secret_copy_findings("probe.rs", &src);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(found[0].func, "h1");
        assert!(found[0].chain.contains("probe.rs c1"), "{found:#?}");

        // Method form: `self.helper2(&probe)`; the receiver is parameter 0,
        // so `&probe` reaches `p`, not `self`.
        let src = src_lines(&[
            "struct S;",
            "impl S \x7b",
            "    fn helper2(&self, p: &str) \x7b",
            "        let l = p.to_ascii_lowercase();",
            "        let n = self.name.to_string();",
            "    \x7d",
            "    fn run(&self) \x7b",
            "        self.helper2(&probe);",
            "    \x7d",
            "\x7d",
        ]);
        let found = secret_copy_findings("probe.rs", &src);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(found[0].func, "helper2");
        assert_eq!(found[0].form, ".to_ascii_lowercase()");
        assert!(found[0].chain.contains("probe.rs run"), "{found:#?}");

        // `Type::name(..)` resolves to that type's fn only.
        let src = src_lines(&[
            "struct A;",
            "struct B;",
            "impl A \x7b",
            "    fn h(p: &str) \x7b",
            "        let l = p.to_uppercase();",
            "    \x7d",
            "\x7d",
            "impl B \x7b",
            "    fn h(p: &str) \x7b",
            "        let n = p.len();",
            "    \x7d",
            "    fn run() \x7b",
            "        B::h(&secret);",
            "    \x7d",
            "\x7d",
        ]);
        assert!(secret_copy_findings("probe.rs", &src).is_empty());
        let to_a = src.replace("B::h(&secret)", "A::h(&secret)");
        let found = secret_copy_findings("probe.rs", &to_a);
        assert_eq!(found.len(), 1, "{found:#?}");
        let to_self = src.replace("B::h(&secret)", "Self::h(&secret)");
        assert!(secret_copy_findings("probe.rs", &to_self).is_empty());

        // The R4-A-WR-02 shape: the copy happens in a helper reached through
        // the RESULT of a call on the credential (a decode), then a view.
        let src = src_lines(&[
            "fn seg_copy(t: &str) \x7b",
            "    let v: Vec<String> = t.split('/').map(str::to_string).collect();",
            "\x7d",
            "fn check(path: &str) \x7b",
            "    let decoded = decode(path)?;",
            "    let text = decoded.as_str();",
            "    seg_copy(text);",
            "\x7d",
            "fn load() \x7b",
            "    check(&probe);",
            "\x7d",
        ]);
        let found = secret_copy_findings("probe.rs", &src);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(found[0].func, "seg_copy");
        assert_eq!(found[0].form, ".map(str::to_string)");
        assert!(found[0].chain.contains("probe.rs load"), "{found:#?}");
        assert!(
            found[0].chain.contains("probe.rs check(path)"),
            "{found:#?}"
        );

        // Across files, and recursion converges.
        let caller = src_lines(&["fn c2() \x7b", "    r(&secret);", "\x7d"]);
        let callee = src_lines(&[
            "fn r(p: &str) \x7b",
            "    r(p);",
            "    let u = p.to_ascii_uppercase();",
            "\x7d",
        ]);
        let (found, stats) = copy_findings(&[("a.rs", &caller), ("b.rs", &callee)]);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(found[0].file, "b.rs");
        assert_eq!(
            found[0].chain, "a.rs c2 -[secret: `&secret`]-> b.rs r(p)",
            "{found:#?}"
        );
        assert_eq!(stats.receivers, vec!["b.rs r".to_string()]);
    }

    /// One probe per new copy form (R4-A-WR-02), each on its own line, each
    /// giving exactly one finding of that form.
    /// R4-A-WR-03: the capture path's bytes are terms. A `Zeroizing<` read
    /// buffer makes its slices terms (value flow through indexing), and a
    /// `ZeroizeOnDropJson` binding propagates into the fn it is passed to and
    /// through a function call's result to the token slot it returns.
    #[test]
    fn session_key_zeroize_scanner_follows_capture_bytes() {
        // Response body: a slice of the zeroizing read buffer, copied.
        let src = probe_src(
            "relay",
            &[
                "let raw: Zeroizing<Vec<u8>> = read(stream);",
                "let raw_body = &raw[start..];",
                "let copied = raw_body.to_vec();",
            ],
        );
        let found = secret_copy_findings("probe.rs", &src);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(found[0].form, ".to_vec()");
        assert_eq!(found[0].func, "relay");
        // Without the zeroizing type the read buffer is not a term.
        let plain = src.replace(": Zeroizing<Vec<u8>>", "");
        assert!(secret_copy_findings("probe.rs", &plain).is_empty());

        // Token slot: guard -> rewrite(body) -> slot_at(body, ..) -> clone.
        let src = src_lines(&[
            "fn slot_at<'a>(root: &'a mut Value, path: &str) -> Option<&'a mut Value> \x7b",
            "    Some(root)",
            "\x7d",
            "fn rewrite(body: &mut Value, path: &str) \x7b",
            "    let Some(slot) = slot_at(body, path) else \x7b",
            "        return;",
            "    \x7d;",
            "    let Value::String(real_str) = slot else \x7b",
            "        return;",
            "    \x7d;",
            "    let real = Zeroizing::new(real_str.clone().into_bytes());",
            "\x7d",
            "fn relay(v: Value) \x7b",
            "    let mut body = ZeroizeOnDropJson::new(v);",
            "    rewrite(&mut body, path);",
            "\x7d",
        ]);
        let found = secret_copy_findings("probe.rs", &src);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(found[0].form, ".clone()");
        assert_eq!(found[0].func, "rewrite");
        assert!(
            found[0].chain.contains("probe.rs relay")
                && found[0].chain.contains("probe.rs rewrite(body)"),
            "{found:#?}"
        );
        // The move is clean, and so is a value that is not in the guard.
        let moved = src.replace("real_str.clone()", "std::mem::take(real_str)");
        assert!(secret_copy_findings("probe.rs", &moved).is_empty());
        let unguarded = src.replace("ZeroizeOnDropJson::new(v)", "v");
        assert!(secret_copy_findings("probe.rs", &unguarded).is_empty());

        // Serializing a guarded value with serde_json is a copy.
        let src = probe_src(
            "resolve",
            &[
                "let value = ZeroizeOnDropJson::new(parsed);",
                "let out = serde_json::to_vec(&*value);",
            ],
        );
        let found = secret_copy_findings("probe.rs", &src);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(found[0].form, "serde_json::to_vec(");
    }

    #[test]
    fn session_key_zeroize_scanner_detects_new_forms() {
        let probes: &[(&str, &str)] = &[
            (
                "let a = secret.to_ascii_lowercase();",
                ".to_ascii_lowercase()",
            ),
            ("let a = secret.to_lowercase();", ".to_lowercase()"),
            ("let a = secret.to_uppercase();", ".to_uppercase()"),
            (
                "let a = secret.to_ascii_uppercase();",
                ".to_ascii_uppercase()",
            ),
            (
                "let a = String::from_utf8_lossy(secret.as_bytes());",
                "from_utf8_lossy(",
            ),
            (
                "let a = urlencoding::decode_binary(secret.as_bytes());",
                "decode_binary(",
            ),
            ("let a = secret.into_owned();", ".into_owned()"),
            ("let a = secret.repeat(2);", ".repeat("),
            (
                "let a: Vec<String> = secret.split('/').map(str::to_string).collect();",
                ".map(str::to_string)",
            ),
            (
                "let a: Vec<String> = secret.split('/').map(String::from).collect();",
                ".map(String::from)",
            ),
            (
                "let a: Vec<String> = secret.split('/').map(ToString::to_string).collect();",
                ".map(ToString::to_string)",
            ),
            (
                "let a: Vec<String> = secret.split('/').map(ToOwned::to_owned).collect();",
                ".map(ToOwned::to_owned)",
            ),
            (
                "let a = serde_json::to_vec(&secret);",
                "serde_json::to_vec(",
            ),
            (
                "let a = serde_json::to_string(&secret);",
                "serde_json::to_string(",
            ),
        ];
        for (line, form) in probes {
            let src = probe_src("not_a_builder", &[line]);
            let found = secret_copy_findings("probe.rs", &src);
            assert_eq!(found.len(), 1, "{line}: {found:#?}");
            assert_eq!(found[0].form, *form, "{line}");
            assert_eq!(found[0].func, "not_a_builder");
        }
        // The same forms on a non-credential binding are clean.
        for (line, _) in probes {
            let innocent = line.replace("secret", "plain");
            let src = probe_src("not_a_builder", &[innocent.as_str()]);
            assert!(
                secret_copy_findings("probe.rs", &src).is_empty(),
                "{innocent}"
            );
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod session_header_filter_tests {
    use super::*;

    fn ph(raw: &[u8]) -> crate::http_headers::RequestHeaders {
        crate::http_headers::parse_request_headers(raw).unwrap()
    }

    #[test]
    fn session_header_allowlist_contents_are_exact() {
        assert_eq!(
            SESSION_ROUTE_FORWARD_ALLOWLIST,
            [
                "accept",
                "accept-encoding",
                "accept-language",
                "content-type",
                "content-encoding",
                "user-agent",
                "x-request-id",
                "idempotency-key",
            ]
        );
        for name in SESSION_ROUTE_FORWARD_ALLOWLIST {
            assert_eq!(*name, name.to_ascii_lowercase());
            assert!(!REQUEST_STRIP_NAMES.contains(name));
            assert!(!HOP_BY_HOP_HEADER_NAMES.contains(name));
        }
    }

    #[test]
    fn session_header_allowlist_filter_drops_others() {
        let raw = b"Cookie: c=1\r\nX-Api-Key: k\r\nForwarded: for=1\r\nX-Forwarded-Host: evil\r\n\
X-Forwarded-For: 1.2.3.4\r\nX-Original-URL: /a\r\nX-Rewrite-URL: /b\r\nX-HTTP-Method-Override: DELETE\r\n\
X-Foo: bar\r\nAccept: */*\r\nContent-Type: text/plain\r\nHost: h\r\nProxy-Authorization: x\r\n";
        let kept = filter_headers(&ph(raw), "Authorization", true);
        let names: Vec<&str> = kept.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["Accept", "Content-Type"]);
    }

    #[test]
    fn session_header_allowlist_non_session_unchanged() {
        let raw = b"Cookie: c=1\r\nX-Forwarded-Host: h2\r\nX-Foo: bar\r\nHost: h\r\n\
Content-Length: 0\r\nProxy-Authorization: x\r\nConnection: close\r\n";
        let kept = filter_headers(&ph(raw), "Authorization", false);
        let names: Vec<&str> = kept.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["Cookie", "X-Forwarded-Host", "X-Foo"]);
    }

    #[test]
    fn session_header_allowlist_every_allowed_name_passes_mixed_case() {
        let raw = b"aCcEpT: a\r\nACCEPT-Encoding: b\r\nAccept-LANGUAGE: c\r\nContent-TYPE: d\r\n\
content-ENCODING: e\r\nUSER-agent: f\r\nX-Request-ID: g\r\nIdempotency-KEY: h\r\n";
        let kept = filter_headers(&ph(raw), "Authorization", true);
        let names: Vec<&str> = kept.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names,
            [
                "aCcEpT",
                "ACCEPT-Encoding",
                "Accept-LANGUAGE",
                "Content-TYPE",
                "content-ENCODING",
                "USER-agent",
                "X-Request-ID",
                "Idempotency-KEY"
            ]
        );
    }
}

/// Test helper: an overall deadline far enough away never to fire.
#[cfg(test)]
fn far_deadline() -> tokio::time::Instant {
    tokio::time::Instant::now() + Duration::from_secs(3600)
}

/// Test helper: generous bounds for tests exercising unrelated behaviour.
#[cfg(test)]
fn test_bounds() -> ExchangeBounds {
    ExchangeBounds {
        idle: Duration::from_secs(60),
        deadline: far_deadline(),
    }
}

/// Test helper: a loopback pair `(client, relay_side)` on which a write from
/// `relay_side` blocks, because the client never reads (R5-A-WR-03,
/// R5-A-IN-01). The relay side's `SO_SNDBUF` and the client's `SO_RCVBUF` are
/// shrunk to 4 KiB, then the path is filled until `relay_side` stays
/// unwritable for 300 ms: Windows accepts a single send larger than
/// `SO_SNDBUF` whole while the buffered bytes are below it, so small buffers
/// alone do not make a write block there. The third value describes the
/// applied buffer sizes and the bytes pre-filled.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) async fn stalled_client_pair() -> (TcpStream, TcpStream, String) {
    use tokio::net::TcpSocket;
    const SMALL_BUF: u32 = 4096;
    let listener_socket = TcpSocket::new_v4().unwrap();
    listener_socket.set_send_buffer_size(SMALL_BUF).unwrap();
    listener_socket
        .bind("127.0.0.1:0".parse().unwrap())
        .unwrap();
    let listener = listener_socket.listen(1).unwrap();
    let addr = listener.local_addr().unwrap();
    let client_socket = TcpSocket::new_v4().unwrap();
    client_socket.set_recv_buffer_size(SMALL_BUF).unwrap();
    let client_rcvbuf = client_socket.recv_buffer_size().unwrap();
    let (connect, accept) = tokio::join!(client_socket.connect(addr), listener.accept());
    let client = connect.unwrap();
    let accepted = accept.unwrap().0.into_std().unwrap();
    // Set and read SO_SNDBUF on the accepted socket itself, through a
    // duplicate handle (the option belongs to the shared socket).
    let dup = TcpSocket::from_std_stream(accepted.try_clone().unwrap());
    dup.set_send_buffer_size(SMALL_BUF).unwrap();
    let relay_sndbuf = dup.send_buffer_size().unwrap();
    drop(dup);
    let relay_side = TcpStream::from_std(accepted).unwrap();
    let chunk = [0u8; 4096];
    let mut prefilled = 0usize;
    loop {
        assert!(prefilled < 64 << 20, "the socket never filled");
        match tokio::time::timeout(Duration::from_millis(300), relay_side.writable()).await {
            Err(_) => break,
            Ok(ready) => ready.unwrap(),
        }
        match relay_side.try_write(&chunk) {
            Ok(n) => prefilled += n,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => panic!("prefill write failed: {e}"),
        }
    }
    let info = format!(
        "applied SO_SNDBUF(relay)={relay_sndbuf} SO_RCVBUF(client)={client_rcvbuf} \
         prefilled={prefilled}"
    );
    (client, relay_side, info)
}

/// R3-A-WR-03: every reverse upstream request closes the connection, and every
/// reverse upstream exchange is bounded in time. The upstreams here never
/// close their socket (keep-alive, trickling, stalled, or never reading), the
/// shape the older tests, whose upstream shuts down after responding, hid.
/// Each handler call runs under a test-level timeout so a regression FAILS in
/// bounded time instead of hanging.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod reverse_close_tests {
    use super::*;
    use crate::config::RouteConfig;
    use std::sync::Mutex;

    #[derive(Clone, Copy)]
    enum Shape {
        /// Answer with a Content-Length body, then hold the socket open.
        KeepAlive,
        /// Accept TCP and never answer the TLS ClientHello.
        NoHandshake,
        /// Send headers promising 1 MB, then one byte every 100 ms forever.
        Trickle,
        /// Send a status line only, then stall.
        StallAfterStatus,
        /// Complete the handshake and never read the request.
        NeverRead,
        /// Read the request head, then reset the TCP connection (zero linger
        /// and drop) while the proxy is still writing the body.
        ResetAfterHead,
        /// Read the whole request (a bodyless GET is its head), then never
        /// answer and hold the socket open.
        Silent,
        /// Answer 200 with a 320 KiB JSON-typed body, past the default
        /// capture cap (256 KiB), then hold the socket open.
        Oversize,
    }

    struct Up {
        port: u16,
        cert: rustls::pki_types::CertificateDer<'static>,
        heads: Arc<Mutex<Vec<String>>>,
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for Up {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    async fn spawn_up(shape: Shape) -> Up {
        let key_pair = rcgen::KeyPair::generate().unwrap();
        let params = rcgen::CertificateParams::new(vec!["127.0.0.1".to_string()]).unwrap();
        let cert = params.self_signed(&key_pair).unwrap();
        let cert_der = cert.der().clone();
        let key_der = rustls::pki_types::PrivateKeyDer::Pkcs8(
            rustls::pki_types::PrivatePkcs8KeyDer::from(key_pair.serialize_der()),
        );
        let server_config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert_der.clone()], key_der)
        .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_config));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let heads = Arc::new(Mutex::new(Vec::new()));
        let heads_task = Arc::clone(&heads);
        let task = tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = listener.accept().await else {
                    return;
                };
                let acceptor = acceptor.clone();
                let heads = Arc::clone(&heads_task);
                tokio::spawn(async move {
                    if matches!(shape, Shape::NoHandshake) {
                        let _hold = tcp;
                        std::future::pending::<()>().await;
                        return;
                    }
                    let Ok(mut tls) = acceptor.accept(tcp).await else {
                        return;
                    };
                    if matches!(shape, Shape::NeverRead) {
                        std::future::pending::<()>().await;
                        return;
                    }
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match tls.read(&mut tmp).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&tmp[..n]),
                        }
                    }
                    heads
                        .lock()
                        .unwrap()
                        .push(String::from_utf8_lossy(&buf).into_owned());
                    if matches!(shape, Shape::ResetAfterHead) {
                        let _ = tls.get_ref().0.set_zero_linger();
                        drop(tls);
                        return;
                    }
                    match shape {
                        Shape::KeepAlive => {
                            let _ = tls
                                .write_all(
                                    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\n\r\n{\"ok\":true}",
                                )
                                .await;
                            let _ = tls.flush().await;
                        }
                        Shape::Trickle => {
                            let _ = tls
                                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000000\r\n\r\n")
                                .await;
                            let _ = tls.flush().await;
                            loop {
                                tokio::time::sleep(Duration::from_millis(100)).await;
                                if tls.write_all(b"x").await.is_err() || tls.flush().await.is_err()
                                {
                                    return;
                                }
                            }
                        }
                        Shape::StallAfterStatus => {
                            let _ = tls.write_all(b"HTTP/1.1 200 OK\r\n").await;
                            let _ = tls.flush().await;
                        }
                        Shape::Oversize => {
                            let len = 320 * 1024;
                            let head = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {len}\r\n\r\n"
                            );
                            let _ = tls.write_all(head.as_bytes()).await;
                            let _ = tls.write_all(&vec![b' '; len]).await;
                            let _ = tls.flush().await;
                        }
                        Shape::NoHandshake
                        | Shape::NeverRead
                        | Shape::ResetAfterHead
                        | Shape::Silent => {}
                    }
                    // Hold the socket open: this is the keep-alive shape.
                    std::future::pending::<()>().await;
                });
            }
        });
        Up {
            port,
            cert: cert_der,
            heads,
            task,
        }
    }

    struct Out {
        elapsed: Duration,
        response: String,
        heads: Vec<String>,
        audit: Vec<nono::undo::NetworkAuditEvent>,
        /// The handler future was dropped by the cancel branch
        /// (`run_with(.., Some(_))` only).
        cancelled: bool,
    }

    /// Drive one request through `handle_reverse_proxy` against `shape`, with
    /// the given bounds and an optional request body.
    async fn run(shape: Shape, capture: bool, bounds: ReverseBounds, body: &[u8]) -> Out {
        run_with(shape, capture, bounds, body, None).await
    }

    /// `run`, or with `cancel_after: Some(d)`: the proxy-side client socket is
    /// a `stalled_client_pair` (the client never reads), and the handler is
    /// raced in `select!` against a `d` timer, the shape of
    /// `spawn_connection_with` racing a handler against proxy shutdown. When
    /// the timer wins, the handler future is dropped at its current await.
    async fn run_with(
        shape: Shape,
        capture: bool,
        bounds: ReverseBounds,
        body: &[u8],
        cancel_after: Option<Duration>,
    ) -> Out {
        let up = spawn_up(shape).await;
        let routes = vec![RouteConfig {
            spiffe: None,
            prefix: "svc".to_string(),
            upstream: format!("https://127.0.0.1:{}", up.port),
            credential_key: None,
            inject_mode: Default::default(),
            inject_header: "Authorization".to_string(),
            credential_format: None,
            path_pattern: None,
            path_replacement: None,
            query_param_name: None,
            env_var: None,
            endpoint_rules: vec![],
            tls_ca: None,
            oauth2: None,
            aws_auth: None,
            capture: capture.then(|| crate::config::CaptureConfig {
                response_fields: vec![crate::config::CaptureResponseField {
                    path: "access_token".to_string(),
                    kind: crate::config::CaptureResponseFieldKind::Opaque,
                }],
                request_nonce_fields: vec![],
                max_response_bytes: None,
            }),
            endpoint_policy: None,
        }];
        let route_store = RouteStore::load(&routes).await.unwrap();
        let mut credential_store = CredentialStore::empty();
        credential_store.insert_for_test(
            "svc".to_string(),
            LoadedCredential {
                inject_mode: InjectMode::Header,
                raw_credential: Zeroizing::new("closeTestCredential".to_string()),
                header_name: "Authorization".to_string(),
                header_value: Zeroizing::new("Bearer closeTestCredential".to_string()),
                path_pattern: None,
                path_replacement: None,
                query_param_name: None,
            },
        );
        let session_token = Zeroizing::new("closeTestSessionToken".to_string());
        let filter = ProxyFilter::allow_all();
        let mut root_store = rustls::RootCertStore::empty();
        root_store.add(up.cert.clone()).unwrap();
        let tls_config = Arc::new(
            rustls::ClientConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(root_store)
            .with_no_client_auth(),
        );
        let tls_connector = tokio_rustls::TlsConnector::from(Arc::clone(&tls_config));
        let upstream_pool = crate::pool::UpstreamPool::new(Arc::clone(&tls_config), false);
        let audit_log = audit::new_audit_log();
        let capture_store = crate::capture::CapturePhantomStore::new();
        let limiter = crate::rate_limit::RouteRateLimiter::default();
        let ctx = ReverseProxyCtx {
            route_store: &route_store,
            credential_store: &credential_store,
            session_token: &session_token,
            filter: &filter,
            tls_connector: &tls_connector,
            default_tls_config: &tls_config,
            upstream_pool: &upstream_pool,
            audit_log: Some(&audit_log),
            capture_store: &capture_store,
            require_auth: false,
            rate_limiter: &limiter,
            bounds,
        };
        let (mut client, mut server_stream) = if cancel_after.is_some() {
            let (client, relay_side, info) = super::stalled_client_pair().await;
            eprintln!("run_with: stalled client: {info}");
            (client, relay_side)
        } else {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let (c, a) = tokio::join!(tokio::net::TcpStream::connect(addr), listener.accept());
            (c.unwrap(), a.unwrap().0)
        };
        let (method, header) = if body.is_empty() {
            ("GET", "Host: localhost\r\n\r\n".to_string())
        } else {
            (
                "POST",
                format!("Host: localhost\r\nContent-Length: {}\r\n\r\n", body.len()),
            )
        };
        let first_line = format!("{method} /svc/v1/x HTTP/1.1");
        let start = std::time::Instant::now();
        let headers = crate::http_headers::parse_request_headers(header.as_bytes()).unwrap();
        let handler = handle_reverse_proxy(&first_line, &mut server_stream, &headers, &ctx, body);
        let (result, cancelled) = match cancel_after {
            None => (
                tokio::time::timeout(Duration::from_secs(8), handler)
                    .await
                    .expect(
                        "reverse handler hung past the test-level timeout: exchange is unbounded",
                    ),
                false,
            ),
            Some(after) => tokio::select! {
                biased;
                r = handler => (r, false),
                () = tokio::time::sleep(after) => (Ok(()), true),
            },
        };
        let elapsed = start.elapsed();
        assert!(result.is_ok(), "handler error: {result:?}");
        drop(server_stream);
        let mut buf = Vec::new();
        let _ = client.read_to_end(&mut buf).await;
        let heads = up.heads.lock().unwrap().clone();
        Out {
            elapsed,
            response: String::from_utf8_lossy(&buf).into_owned(),
            heads,
            audit: audit::drain_audit_events(&audit_log),
            cancelled,
        }
    }

    fn quick(connect_ms: u64, idle_ms: u64, deadline_ms: u64) -> ReverseBounds {
        ReverseBounds {
            connect: Duration::from_millis(connect_ms),
            idle: Duration::from_millis(idle_ms),
            response_deadline: Duration::from_millis(deadline_ms),
        }
    }

    fn connection_lines(head: &str) -> Vec<&str> {
        head.split("\r\n")
            .filter(|l| l.to_ascii_lowercase().starts_with("connection:"))
            .collect()
    }

    #[tokio::test]
    async fn reverse_close_every_route_sends_connection_close() {
        // Plain header-credential route and capture route, each against an
        // upstream that keeps the socket open.
        for capture in [false, true] {
            let out = run(Shape::KeepAlive, capture, quick(5_000, 400, 10_000), b"").await;
            assert_eq!(out.heads.len(), 1, "capture={capture}");
            assert_eq!(
                connection_lines(&out.heads[0]),
                ["Connection: close"],
                "capture={capture}: {:?}",
                out.heads[0]
            );
            if !capture {
                assert!(out.response.contains("{\"ok\":true}"), "{:?}", out.response);
            }
        }
        // The SPIFFE request shapes assemble through the same builder.
        let parts = ["Bearer ", "svid-or-access-token"];
        let headers: Vec<(String, String)> = vec![("X-A".to_string(), "1".to_string())];
        let head = assemble_upstream_request(&UpstreamRequestSpec {
            method: "POST",
            target: "/v1/x",
            version: "HTTP/1.1",
            host_header: "h",
            injected: Some(InjectedHeader {
                name: "Authorization",
                value_parts: &parts,
            }),
            headers: &headers,
            body_len: 5,
        })
        .unwrap();
        assert_eq!(connection_lines(head.as_str()), ["Connection: close"]);
    }

    #[tokio::test]
    async fn reverse_close_tls_handshake_bounded() {
        let out = run(Shape::NoHandshake, false, quick(500, 5_000, 10_000), b"").await;
        assert!(
            out.response.starts_with("HTTP/1.1 502"),
            "{:?}",
            out.response
        );
        assert!(
            out.elapsed < Duration::from_millis(500 + 2_000),
            "handshake not bounded by the connect timeout: {:?}",
            out.elapsed
        );
        assert!(
            out.audit.iter().any(|e| e.denial_category
                == Some(nono::undo::NetworkAuditDenialCategory::UpstreamConnectFailed)),
            "{:?}",
            out.audit
        );
    }

    #[tokio::test]
    async fn reverse_close_trickle_deadline() {
        // One byte every 100 ms keeps the idle bound (5 s) satisfied; only the
        // overall deadline (1 s) can end the relay.
        let out = run(Shape::Trickle, false, quick(5_000, 5_000, 1_000), b"").await;
        assert!(
            out.elapsed >= Duration::from_millis(900),
            "{:?}",
            out.elapsed
        );
        assert!(
            out.elapsed < Duration::from_millis(1_000 + 2_000),
            "relay outlived the overall deadline: {:?}",
            out.elapsed
        );
        assert!(
            out.response.starts_with("HTTP/1.1 200"),
            "{:?}",
            out.response
        );
        assert!(
            out.audit.iter().any(|e| e.status == Some(200)),
            "the status seen so far must be audited: {:?}",
            out.audit
        );
    }

    #[tokio::test]
    async fn reverse_close_idle_bound_ends_stalled_response() {
        // Headers then silence: only the idle bound (500 ms) can end it.
        let out = run(
            Shape::StallAfterStatus,
            false,
            quick(5_000, 500, 10_000),
            b"",
        )
        .await;
        assert!(
            out.elapsed < Duration::from_millis(500 + 2_000),
            "idle bound not applied: {:?}",
            out.elapsed
        );
        assert!(
            out.audit.iter().any(|e| e.status == Some(200)),
            "{:?}",
            out.audit
        );
    }

    #[tokio::test]
    async fn reverse_close_capture_bounded() {
        let out = run(
            Shape::StallAfterStatus,
            true,
            quick(5_000, 500, 10_000),
            b"",
        )
        .await;
        assert!(
            out.elapsed < Duration::from_millis(500 + 2_000),
            "capture read not bounded: {:?}",
            out.elapsed
        );
        assert!(
            out.response.starts_with("HTTP/1.1 502"),
            "{:?}",
            out.response
        );
        assert!(
            out.audit.iter().any(|e| e.denial_category
                == Some(nono::undo::NetworkAuditDenialCategory::CaptureBufferOrRewriteFailed)),
            "{:?}",
            out.audit
        );
    }

    #[tokio::test]
    async fn reverse_close_capture_trickle_deadline() {
        // A byte every 100 ms satisfies the idle bound; only the overall
        // deadline can end the buffered capture read.
        let out = run(Shape::Trickle, true, quick(5_000, 5_000, 1_000), b"").await;
        assert!(
            out.elapsed < Duration::from_millis(1_000 + 2_000),
            "capture read outlived the overall deadline: {:?}",
            out.elapsed
        );
        assert!(
            out.response.starts_with("HTTP/1.1 502"),
            "{:?}",
            out.response
        );
        assert!(
            out.audit.iter().any(|e| e.denial_category
                == Some(nono::undo::NetworkAuditDenialCategory::CaptureBufferOrRewriteFailed)),
            "{:?}",
            out.audit
        );
    }

    #[tokio::test]
    async fn reverse_close_upstream_write_bounded() {
        // An upstream that completes the handshake and never reads: a 15 MiB
        // request body cannot be absorbed, so only the write deadline ends it.
        let body = vec![b'a'; 15 * 1024 * 1024];
        let out = run(Shape::NeverRead, false, quick(5_000, 5_000, 1_000), &body).await;
        assert!(
            out.elapsed < Duration::from_millis(1_000 + 3_000),
            "upstream write not bounded: {:?}",
            out.elapsed
        );
        assert!(
            out.response.starts_with("HTTP/1.1 502"),
            "{:?}",
            out.response
        );
        assert_single_write_denial(&out, "upstream request write timed out");
    }

    /// Exactly one audit event, an `UpstreamConnectFailed` denial carrying
    /// the fixed `reason`.
    fn assert_single_write_denial(out: &Out, reason: &str) {
        assert_eq!(
            out.audit.len(),
            1,
            "exactly one audit event: {:?}",
            out.audit
        );
        let e = &out.audit[0];
        assert_eq!(
            e.denial_category,
            Some(nono::undo::NetworkAuditDenialCategory::UpstreamConnectFailed),
            "{e:?}"
        );
        assert_eq!(e.reason.as_deref(), Some(reason), "{e:?}");
    }

    /// R4-A-WR-01: an upstream that reads the head (which carries the injected
    /// credential) and then resets the connection mid-body is audited once
    /// and the client is answered 502; the handler does not error out.
    #[tokio::test]
    async fn reverse_upstream_write_error_audited() {
        let body = vec![b'a'; 10 * 1024 * 1024];
        let out = run(
            Shape::ResetAfterHead,
            false,
            quick(5_000, 5_000, 10_000),
            &body,
        )
        .await;
        assert_eq!(out.heads.len(), 1, "non-vacuity: the head reached upstream");
        assert!(
            out.response.starts_with("HTTP/1.1 502"),
            "{:?}",
            out.response
        );
        assert_single_write_denial(&out, "upstream request write failed");
    }

    /// R5-A-IN-01: the reverse 502 after a failed upstream write is bounded
    /// by the shared `DENY_WRITE_BOUND`. Against a client that never reads
    /// (its socket path pre-filled, so the 502 cannot be written),
    /// `deny_upstream_write` returns within the bound plus 1 s, `Ok`, with
    /// exactly one denial recorded before the write.
    #[tokio::test]
    async fn reverse_upstream_write_denial_bounded() {
        let (client, mut relay_side, info) = super::stalled_client_pair().await;
        eprintln!("reverse_upstream_write_denial_bounded: {info}");
        let audit_log: audit::SharedAuditLog =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let started = std::time::Instant::now();
        let result = tokio::time::timeout(
            crate::server::DENY_WRITE_BOUND + Duration::from_secs(1),
            deny_upstream_write(
                &mut relay_side,
                Some(&audit_log),
                "svc",
                UPSTREAM_WRITE_FAILED_REASON,
            ),
        )
        .await
        .expect("the reverse 502 write must be bounded by DENY_WRITE_BOUND");
        let elapsed = started.elapsed();
        assert!(result.is_ok(), "{result:?}");
        assert!(
            elapsed >= crate::server::DENY_WRITE_BOUND,
            "non-vacuity: the 502 write must have blocked until the bound ({elapsed:?})"
        );
        let events = audit::drain_audit_events(&audit_log);
        assert_eq!(events.len(), 1, "exactly one denial: {events:?}");
        assert_eq!(
            events[0].denial_category,
            Some(nono::undo::NetworkAuditDenialCategory::UpstreamConnectFailed),
            "{:?}",
            events[0]
        );
        assert_eq!(
            events[0].reason.as_deref(),
            Some(UPSTREAM_WRITE_FAILED_REASON)
        );
        drop(client);
    }

    /// R6-A-WR-01: a reverse streaming relay against a client that never
    /// reads, cancelled while it is blocked writing the first chunk (the
    /// `select!` shape of proxy shutdown), still records the exchange
    /// exactly once through `handle_reverse_proxy`'s `AuditOnDrop` guard,
    /// with the status parsed from that chunk.
    #[tokio::test]
    async fn streaming_audit_on_cancel() {
        let bounds = ReverseBounds {
            connect: Duration::from_secs(5),
            idle: Duration::from_secs(30),
            response_deadline: Duration::from_secs(60),
        };
        let out = run_with(
            Shape::Trickle,
            false,
            bounds,
            &[],
            Some(Duration::from_millis(1500)),
        )
        .await;
        assert!(
            out.cancelled,
            "non-vacuity: the relay must still be running when the cancel fires"
        );
        assert_eq!(
            out.heads.len(),
            1,
            "non-vacuity: the upstream was contacted"
        );
        assert_eq!(out.audit.len(), 1, "exactly one record: {:?}", out.audit);
        let ev = &out.audit[0];
        assert!(
            matches!(ev.decision, nono::undo::NetworkAuditDecision::Allow),
            "{ev:?}"
        );
        assert_eq!(ev.route_id.as_deref(), Some("svc"));
        assert_eq!(ev.status, Some(200), "the status seen at the first chunk");
    }

    /// R6-A-WR-01 (T-126.1-312): the same relay completing normally records
    /// exactly once (the guard's `Drop` is the single emit point).
    #[tokio::test]
    async fn streaming_audit_exactly_once_on_complete() {
        let out = run(Shape::KeepAlive, false, quick(5_000, 300, 10_000), &[]).await;
        assert!(!out.cancelled);
        assert!(
            out.response.starts_with("HTTP/1.1 200"),
            "non-vacuity: the response was relayed: {}",
            out.response
        );
        assert_eq!(out.audit.len(), 1, "exactly one record: {:?}", out.audit);
        assert_eq!(out.audit[0].status, Some(200));
    }

    /// Bounds far from firing within a 300 ms cancel window.
    fn far_bounds() -> ReverseBounds {
        ReverseBounds {
            connect: Duration::from_secs(5),
            idle: Duration::from_secs(30),
            response_deadline: Duration::from_secs(60),
        }
    }

    /// R7-A-WR-01: an upstream that completes the TLS handshake and never
    /// reads, a 16 MiB request body, and the handler cancelled after 300 ms
    /// (the `select!` shape of proxy shutdown) while it is blocked in the
    /// credential-bearing upstream write. The exchange is recorded exactly
    /// once, by the guard built before the write: an allow with the unseen
    /// status (502).
    #[tokio::test]
    async fn cancel_during_upstream_write() {
        let body = vec![b'a'; MAX_REQUEST_BODY];
        let out = run_with(
            Shape::NeverRead,
            false,
            far_bounds(),
            &body,
            Some(Duration::from_millis(300)),
        )
        .await;
        assert!(
            out.cancelled,
            "non-vacuity: the handler must still be blocked in the write when the cancel fires"
        );
        assert_eq!(out.audit.len(), 1, "exactly one record: {:?}", out.audit);
        let ev = &out.audit[0];
        assert!(
            matches!(ev.decision, nono::undo::NetworkAuditDecision::Allow),
            "{ev:?}"
        );
        assert_eq!(ev.route_id.as_deref(), Some("svc"));
        assert_eq!(ev.status, Some(STREAMING_STATUS_UNSEEN), "{ev:?}");
    }

    /// R7-A-WR-01: a capture route whose upstream reads the whole request and
    /// never answers, cancelled after 300 ms inside the buffered capture
    /// read. Exactly one record: the capture guard's allow with the route id
    /// and no `capture_context` (nothing was rewritten).
    #[tokio::test]
    async fn capture_cancel_during_upstream_read() {
        let out = run_with(
            Shape::Silent,
            true,
            far_bounds(),
            &[],
            Some(Duration::from_millis(300)),
        )
        .await;
        assert!(
            out.cancelled,
            "non-vacuity: the capture read must still be pending when the cancel fires"
        );
        assert_eq!(
            out.heads.len(),
            1,
            "non-vacuity: the request reached the upstream"
        );
        assert_eq!(out.audit.len(), 1, "exactly one record: {:?}", out.audit);
        let ev = &out.audit[0];
        assert!(
            matches!(ev.decision, nono::undo::NetworkAuditDecision::Allow),
            "{ev:?}"
        );
        assert_eq!(ev.route_id.as_deref(), Some("svc"));
        assert!(ev.capture_context.is_none(), "{ev:?}");
    }

    /// R7-A-WR-01: a write that fails after the head reached the upstream
    /// records exactly one event, the `UpstreamConnectFailed` denial: the
    /// guard built before the write is disarmed before the denial, so no
    /// allowed record joins it.
    #[tokio::test]
    async fn failed_write_records_once() {
        let body = vec![b'a'; 10 * 1024 * 1024];
        let out = run(
            Shape::ResetAfterHead,
            false,
            quick(5_000, 5_000, 10_000),
            &body,
        )
        .await;
        assert_eq!(out.heads.len(), 1, "non-vacuity: the head reached upstream");
        assert!(
            out.audit
                .iter()
                .all(|e| !matches!(e.decision, nono::undo::NetworkAuditDecision::Allow)),
            "no allowed record may join the denial: {:?}",
            out.audit
        );
        assert_single_write_denial(&out, UPSTREAM_WRITE_FAILED_REASON);
    }

    /// R7-A-WR-01: a capture deny (the response exceeds the capture cap)
    /// records exactly one event, the denial: the relay disarms the capture
    /// guard before its `log_denied`.
    #[tokio::test]
    async fn capture_deny_records_once() {
        let out = run(Shape::Oversize, true, quick(5_000, 5_000, 10_000), &[]).await;
        assert_eq!(
            out.heads.len(),
            1,
            "non-vacuity: the request reached upstream"
        );
        assert!(
            out.response.starts_with("HTTP/1.1 502"),
            "{:?}",
            out.response
        );
        assert_eq!(out.audit.len(), 1, "exactly one event: {:?}", out.audit);
        assert_eq!(
            out.audit[0].denial_category,
            Some(nono::undo::NetworkAuditDenialCategory::CaptureBufferOrRewriteFailed),
            "{:?}",
            out.audit[0]
        );
    }

    /// Production source of reverse.rs (see [`production_text_of`]).
    fn production_text() -> String {
        production_text_of("reverse.rs")
    }

    /// Production source of `src/<file>` (see [`production_text_of_source`]).
    pub(crate) fn production_text_of(file: &str) -> String {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join(file);
        let text = std::fs::read_to_string(path).unwrap().replace("\r\n", "\n");
        production_text_of_source(&text, file)
    }

    /// Lexer state carried from one line to the next by [`split_code_line`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Lx {
        Code,
        /// Inside a `"..."` (or `b"..."`) string literal.
        Str,
        /// Inside a raw string literal closed by `"` and this many `#`.
        RawStr(usize),
        /// Inside a block comment of this nesting depth.
        Block(usize),
    }

    /// One source line as `(kept, blank)`: `kept` is the line with comments
    /// removed and literals intact (the production text); `blank` is the
    /// same with the CONTENTS of string, raw string, byte string and char
    /// literals removed (the quotes stay), so a quoted brace, bracket or
    /// `;` can never move a region decision (R6-A-IN-01).
    fn split_code_line(line: &str, st: &mut Lx) -> (String, String) {
        let chars: Vec<char> = line.chars().collect();
        let ident = |c: char| c.is_alphanumeric() || c == '_';
        let mut kept = String::with_capacity(line.len());
        let mut blank = String::with_capacity(line.len());
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            let next = chars.get(i + 1).copied();
            match *st {
                Lx::Str => {
                    kept.push(c);
                    if c == '\\' {
                        if let Some(n) = next {
                            kept.push(n);
                        }
                        i += 2;
                        continue;
                    }
                    if c == '"' {
                        blank.push('"');
                        *st = Lx::Code;
                    }
                    i += 1;
                }
                Lx::RawStr(hashes) => {
                    if c == '"' && (1..=hashes).all(|k| chars.get(i + k) == Some(&'#')) {
                        kept.extend(&chars[i..=i + hashes]);
                        blank.push('"');
                        *st = Lx::Code;
                        i += 1 + hashes;
                    } else {
                        kept.push(c);
                        i += 1;
                    }
                }
                Lx::Block(d) => {
                    if c == '/' && next == Some('*') {
                        *st = Lx::Block(d + 1);
                        i += 2;
                    } else if c == '*' && next == Some('/') {
                        *st = if d <= 1 { Lx::Code } else { Lx::Block(d - 1) };
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                Lx::Code => {
                    if c == '/' && next == Some('/') {
                        break;
                    }
                    if c == '/' && next == Some('*') {
                        *st = Lx::Block(1);
                        i += 2;
                        continue;
                    }
                    if c == '"' {
                        kept.push('"');
                        blank.push('"');
                        *st = Lx::Str;
                        i += 1;
                        continue;
                    }
                    if c == 'r' {
                        let prev = i.checked_sub(1).map(|p| chars[p]);
                        let prev2 = i.checked_sub(2).map(|p| chars[p]);
                        let starts_token = match prev {
                            None => true,
                            Some('b') => !prev2.is_some_and(ident),
                            Some(p) => !ident(p),
                        };
                        if starts_token {
                            let mut j = i + 1;
                            while chars.get(j) == Some(&'#') {
                                j += 1;
                            }
                            if chars.get(j) == Some(&'"') {
                                kept.extend(&chars[i..=j]);
                                blank.push('"');
                                *st = Lx::RawStr(j - i - 1);
                                i = j + 1;
                                continue;
                            }
                        }
                    }
                    if c == '\x27' {
                        // A char literal (`'x'`, `'\n'`, `'\x27'`) or a
                        // lifetime (`'a`). Only a literal is blanked.
                        let close = if next == Some('\\') {
                            (i + 3..chars.len()).find(|&k| chars[k] == '\x27')
                        } else if chars.get(i + 2) == Some(&'\x27') {
                            Some(i + 2)
                        } else {
                            None
                        };
                        if let Some(k) = close {
                            kept.extend(&chars[i..=k]);
                            blank.push_str("' '");
                            i = k + 1;
                            continue;
                        }
                    }
                    kept.push(c);
                    blank.push(c);
                    i += 1;
                }
            }
        }
        (kept, blank)
    }

    /// Three-valued `cfg` truth in a NON-test build: `test` is false, every
    /// other predicate is unknown.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Tri {
        True,
        False,
        Unknown,
    }

    /// Parses one `cfg` predicate from compacted (whitespace-free) `s`,
    /// returning its truth and the rest. `None` when unparseable.
    fn cfg_pred(s: &str) -> Option<(Tri, &str)> {
        let name_len = s
            .find(|c: char| !(c.is_alphanumeric() || c == '_'))
            .unwrap_or(s.len());
        let (name, rest) = s.split_at(name_len);
        if name.is_empty() {
            return None;
        }
        if let Some(mut rest) = rest.strip_prefix('(') {
            let mut ops = Vec::new();
            if let Some(r) = rest.strip_prefix(')') {
                rest = r;
            } else {
                loop {
                    let (v, r) = cfg_pred(rest)?;
                    ops.push(v);
                    if let Some(r) = r.strip_prefix(',') {
                        if let Some(r) = r.strip_prefix(')') {
                            rest = r;
                            break;
                        }
                        rest = r;
                    } else {
                        rest = r.strip_prefix(')')?;
                        break;
                    }
                }
            }
            let v = match name {
                "all" if ops.contains(&Tri::False) => Tri::False,
                "all" if ops.iter().all(|o| *o == Tri::True) => Tri::True,
                "all" => Tri::Unknown,
                "any" if ops.contains(&Tri::True) => Tri::True,
                "any" if ops.iter().all(|o| *o == Tri::False) => Tri::False,
                "any" => Tri::Unknown,
                "not" => match ops.as_slice() {
                    [Tri::True] => Tri::False,
                    [Tri::False] => Tri::True,
                    [Tri::Unknown] => Tri::Unknown,
                    _ => return None,
                },
                _ => return None,
            };
            return Some((v, rest));
        }
        if let Some(rest) = rest.strip_prefix('=') {
            let rest = rest.strip_prefix('"')?;
            let close = rest.find('"')?;
            return Some((Tri::Unknown, &rest[close + 1..]));
        }
        let v = if name == "test" {
            Tri::False
        } else {
            Tri::Unknown
        };
        Some((v, rest))
    }

    /// Whether the attribute `attr` (`#[..]`, literal contents blanked)
    /// removes its item from a non-test build: a `cfg` predicate that is
    /// FALSE when `test` is false. `cfg(any(test, feature = ".."))` and
    /// `cfg(not(test))` are production; `cfg(all(test, ..))` is a gate.
    fn is_test_gate(attr: &str) -> bool {
        let compact: String = attr.chars().filter(|c| !c.is_whitespace()).collect();
        let Some(inner) = compact
            .strip_prefix("#[cfg(")
            .and_then(|s| s.strip_suffix(")]"))
        else {
            return false;
        };
        matches!(cfg_pred(inner), Some((Tri::False, "")))
    }

    /// Byte length of the attribute starting `s` (`#[` .. its matching
    /// `]`), or `None` when it continues past the end of `s`.
    fn attr_len(s: &str) -> Option<usize> {
        let mut depth = 0i32;
        for (i, c) in s.char_indices() {
            match c {
                '[' => depth += 1,
                ']' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(i + 1);
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// Whether `code` (trimmed) starts an item, after visibility and
    /// qualifiers. Used by the sibling-item invariant.
    fn starts_item(code: &str) -> bool {
        let mut s = code.trim_start();
        loop {
            if let Some(rest) = s.strip_prefix("pub(") {
                match rest.find(')') {
                    Some(close) => s = rest[close + 1..].trim_start(),
                    None => return false,
                }
            } else if let Some(rest) = ["pub ", "async ", "unsafe ", "default "]
                .iter()
                .find_map(|q| s.strip_prefix(q))
            {
                s = rest.trim_start();
            } else {
                break;
            }
        }
        [
            "fn ",
            "struct ",
            "enum ",
            "union ",
            "impl ",
            "impl<",
            "mod ",
            "trait ",
            "type ",
            "const ",
            "static ",
            "use ",
            "extern ",
            "macro_rules!",
            "thread_local!",
        ]
        .iter()
        .any(|k| s.starts_with(k))
    }

    /// An open `#[cfg(test)]` region.
    struct GateRegion {
        /// First excluded line (the attribute run's first line).
        start: usize,
        /// The gated item's (or statement's) own line.
        item_line: usize,
        /// Brace and paren/bracket depth at the attribute.
        depth: i32,
        nest: i32,
        /// Indent of the gated item's line.
        indent: usize,
        /// The item's own block has opened.
        entered: bool,
        /// The target starts an item ([`starts_item`]). Plan 126.1-95
        /// (R7-A-IN-03): an item's brace-less close is `;` only, never `,`,
        /// so a multi-line `where` clause (`    T: Clone,`) cannot end the
        /// region before the item's body opens.
        item: bool,
    }

    /// Production text of `text` (`label` names it in panics). Comments are
    /// removed; literals are kept. Every `#[cfg(..)]`-gated item or
    /// statement whose predicate is false in a non-test build (see
    /// [`is_test_gate`]) is removed together with its attribute lines, at
    /// any indent: the attribute's target is the code after it on the same
    /// line or on the next line that is not blank, a comment or another
    /// attribute. The rule is the one the shared table
    /// `crates/nono-cli/src/cfg_test_region_cases.txt` pins (plans 126.1-82
    /// and 126.1-83):
    /// - braces, brackets and the trailing `;`/`,` are read over code with
    ///   literal CONTENTS blanked (R6-A-IN-01: `const OPEN: &str = "{";`);
    /// - a region whose depth ROSE anywhere on a line has opened its block,
    ///   and closes when the depth is back at the attribute's (so a one-line
    ///   `fn hook() {}` closes on its own line);
    /// - a region that never opened a block closes at the first line ending
    ///   in `;` or `,` at the attribute's brace and paren depth; when the
    ///   target starts an item ([`starts_item`]) only `;` closes it (plan
    ///   126.1-95, R7-A-IN-03: a `where` clause's `T: Clone,` must not end a
    ///   gated fn or impl before its body);
    /// - sibling-item invariant: a line inside an open region, at the gated
    ///   item's own indent, that starts an item panics ("swallowed a sibling
    ///   item"), as do a region that runs out of its enclosing scope, an
    ///   attribute with no target, and a source that does not end in plain
    ///   code at depth 0.
    ///
    /// A test attribute surviving into the output panics too (the
    /// under-claim direction, plan 126.1-69).
    pub(crate) fn production_text_of_source(text: &str, label: &str) -> String {
        let lines: Vec<&str> = text.lines().collect();
        let indent_of = |l: &str| l.len() - l.trim_start().len();
        let mut st = Lx::Code;
        let mut kept_lines: Vec<String> = Vec::with_capacity(lines.len());
        let mut excluded = vec![false; lines.len()];
        let (mut depth, mut nest) = (0i32, 0i32);
        let mut attr_buf: Option<String> = None;
        // (first line, depth, nest) of the current attribute run.
        let mut run: Option<(usize, i32, i32)> = None;
        // A gate whose target has not been seen: (first line, depth, nest).
        let mut pending: Option<(usize, i32, i32)> = None;
        let mut region: Option<GateRegion> = None;
        for (idx, line) in lines.iter().enumerate() {
            let in_code = st == Lx::Code;
            let (kept, blank) = split_code_line(line, &mut st);
            kept_lines.push(kept);
            let t = blank.trim();
            let mut opened_here = false;
            if region.is_none() {
                let mut rest = match attr_buf.take() {
                    Some(mut b) => {
                        b.push(' ');
                        b.push_str(t);
                        b
                    }
                    None => t.to_string(),
                };
                if rest.starts_with("#[") && run.is_none() {
                    run = Some((idx, depth, nest));
                }
                while rest.starts_with("#[") {
                    match attr_len(&rest) {
                        Some(n) => {
                            if is_test_gate(&rest[..n]) && pending.is_none() {
                                pending = run;
                            }
                            rest = rest[n..].trim_start().to_string();
                        }
                        None => {
                            attr_buf = Some(rest.clone());
                            break;
                        }
                    }
                }
                if attr_buf.is_none() && !rest.is_empty() {
                    if let Some((start, d, n)) = pending.take() {
                        assert!(
                            !rest.starts_with(['\x7d', ')', ']']),
                            "{label}:{}: #[cfg(test)] attribute has no item",
                            start + 1
                        );
                        region = Some(GateRegion {
                            start,
                            item_line: idx,
                            depth: d,
                            nest: n,
                            indent: indent_of(line),
                            entered: false,
                            item: starts_item(&rest),
                        });
                        opened_here = true;
                    }
                    run = None;
                }
            }
            let mut max_depth = depth;
            for ch in blank.chars() {
                match ch {
                    '\x7b' => {
                        depth += 1;
                        max_depth = max_depth.max(depth);
                    }
                    '\x7d' => depth -= 1,
                    '(' | '[' => nest += 1,
                    ')' | ']' => nest -= 1,
                    _ => {}
                }
            }
            if let Some(mut r) = region.take() {
                if !opened_here && in_code && indent_of(line) == r.indent && starts_item(t) {
                    panic!(
                        "{label}: the #[cfg(test)] region of line {} swallowed a sibling item \
                         at its own indent on line {}",
                        r.item_line + 1,
                        idx + 1
                    );
                }
                let from = if opened_here { r.start } else { idx };
                for e in &mut excluded[from..=idx] {
                    *e = true;
                }
                if max_depth > r.depth {
                    r.entered = true;
                }
                let closes = (r.entered && depth <= r.depth)
                    || (!r.entered
                        && depth == r.depth
                        && nest == r.nest
                        && (t.ends_with(';') || (!r.item && t.ends_with(','))));
                assert!(
                    closes || depth >= r.depth,
                    "{label}:{}: #[cfg(test)] item ran out of its enclosing scope",
                    r.item_line + 1
                );
                if !closes {
                    region = Some(r);
                }
            }
        }
        if let Some(r) = &region {
            panic!(
                "{label}:{}: #[cfg(test)] item never closes",
                r.item_line + 1
            );
        }
        if let Some((start, _, _)) = pending {
            panic!("{label}:{}: #[cfg(test)] at EOF", start + 1);
        }
        assert!(
            st == Lx::Code && depth == 0 && nest == 0 && attr_buf.is_none(),
            "{label}: source ended inside {st:?} at brace depth {depth}, paren depth {nest}: \
             the stripper is out of step with this source"
        );
        let mut out = String::new();
        for (kept, skip) in kept_lines.iter().zip(&excluded) {
            if !skip {
                out.push_str(kept.trim_end());
                out.push('\n');
            }
        }
        // Plan 126.1-69: the under-claim direction fails loudly too. A test
        // module the stripper did not remove brings its test attributes
        // with it.
        if let Some(leak) = out.lines().position(|l| {
            let t = l.trim_start();
            t.starts_with("#[test]") || t.starts_with("#[tokio::test")
        }) {
            panic!(
                "{label}: a test attribute survived into the production text (output line {}): \
                 a #[cfg(test)] module was not removed",
                leak + 1
            );
        }
        out
    }

    /// The shared case table, read at test time from the CLI crate's source
    /// (`CARGO_MANIFEST_DIR/../nono-cli/src`). Not `include_str!`: this crate
    /// is published, and a packaged copy has no sibling `nono-cli`; there
    /// the table tests fail loudly with the path (plan 126.1-81's
    /// `compare_forms_parity` precedent), never pass vacuously.
    pub(crate) fn read_case_table_at(path: &std::path::Path) -> String {
        std::fs::read_to_string(path).unwrap_or_else(|e| {
            panic!(
                "{}: the shared cfg-test case table is missing ({e}); the proxy's \
                 classifier tests need the workspace checkout",
                path.display()
            )
        })
    }

    /// One case of the shared table: `(name, source, present, absent)`.
    type RegionCase = (String, String, Vec<String>, Vec<String>);

    /// Parses the shared table (format in its header).
    pub(crate) fn parse_region_cases(text: &str) -> Vec<RegionCase> {
        assert!(!text.contains('\r'), "the case table must be LF-only");
        let mut cases: Vec<RegionCase> = Vec::new();
        let mut directives = false;
        for line in text.lines() {
            if let Some(name) = line.strip_prefix("=== case ") {
                cases.push((name.trim().to_string(), String::new(), vec![], vec![]));
                directives = false;
                continue;
            }
            let Some(case) = cases.last_mut() else {
                continue;
            };
            if let Some(d) = line.strip_prefix("--- ") {
                let (key, list) = d
                    .split_once(':')
                    .unwrap_or_else(|| panic!("case {}: malformed directive {line}", case.0));
                let syms: Vec<String> = list
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
                match key {
                    "present" => case.2 = syms,
                    "absent" => case.3 = syms,
                    other => panic!("case {}: unknown directive {other}", case.0),
                }
                directives = true;
            } else if !directives {
                case.1.push_str(line);
                case.1.push('\n');
            } else {
                assert!(
                    line.trim().is_empty(),
                    "case {}: stray line after the directives: {line}",
                    case.0
                );
            }
        }
        for case in &cases {
            assert!(!case.1.trim().is_empty(), "case {} has no source", case.0);
        }
        cases
    }

    /// Plan 126.1-83 (R6-A-IN-01): this stripper passes every case of the
    /// shared table, with "no misclassification" semantics (several cases
    /// have no gated region): each present symbol is in the production
    /// text, each absent one is not.
    #[test]
    fn production_text_of_passes_case_table() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("nono-cli")
            .join("src")
            .join("cfg_test_region_cases.txt");
        let cases = parse_region_cases(&read_case_table_at(&path));
        assert!(cases.len() >= 29, "only {} cases", cases.len());
        for (name, src, present, absent) in &cases {
            let prod = production_text_of_source(src, &format!("case {name}"));
            for p in present {
                assert!(
                    prod.contains(p.as_str()),
                    "case {name}: present symbol {p} is missing from the production text:\n{prod}"
                );
            }
            for a in absent {
                assert!(
                    !prod.contains(a.as_str()),
                    "case {name}: absent symbol {a} is in the production text:\n{prod}"
                );
            }
        }
        println!(
            "production_text_of_passes_case_table: {} cases",
            cases.len()
        );
    }

    /// A missing case table fails loudly with its path (the packaged-crate
    /// shape), never as a vacuous pass.
    #[test]
    #[should_panic(expected = "the shared cfg-test case table is missing")]
    fn case_table_missing_fails_loudly() {
        let _ = read_case_table_at(std::path::Path::new(
            "no_such_dir/cfg_test_region_cases.txt",
        ));
    }

    /// The sibling-item invariant fires: a gated fn whose body closer is
    /// not at its own indent runs past the next item at that indent.
    #[test]
    #[should_panic(expected = "swallowed a sibling item")]
    fn production_text_of_sibling_invariant_fires() {
        let src =
            "#[cfg(test)]\nfn gated() \x7b\nfn sibling() \x7b\x7d\n  \x7d\nfn tail() \x7b\x7d\n";
        let _ = production_text_of_source(src, "planted swallow");
    }

    /// The `cfg` predicate rule: false-without-test is a gate.
    #[test]
    fn is_test_gate_follows_cfg_truth() {
        for gate in [
            "#[cfg(test)]",
            "#[cfg( test )]",
            "#[cfg(all(test, target_os = \"\"))]",
            "#[cfg(any(all(test, unix), all(test, windows)))]",
            "#[cfg(not(not(test)))]",
        ] {
            assert!(is_test_gate(gate), "{gate} must be a gate");
        }
        for prod in [
            "#[cfg(not(test))]",
            "#[cfg(any(test, feature = \"\"))]",
            "#[cfg(target_os = \"\")]",
            "#[cfg(all(test)",
            "#[cfg_attr(test, allow(x))]",
            "#[allow(dead_code)]",
        ] {
            assert!(!is_test_gate(prod), "{prod} must not be a gate");
        }
    }

    /// The text of the top-level fn whose signature starts with `sig`, from
    /// `sig` to its column-0 closing brace (exclusive). Panics when either
    /// is missing, so a renamed fn fails loudly.
    pub(crate) fn fn_text(prod: &str, sig: &str) -> String {
        let start = prod
            .find(sig)
            .unwrap_or_else(|| panic!("fn not found in production text: {sig}"));
        let rest = &prod[start..];
        let end = rest
            .find("\n\x7d\n")
            .unwrap_or_else(|| panic!("no end of body: {sig}"));
        rest[..end].to_string()
    }

    /// Anti-vacuity for a reverse.rs production text: it holds production
    /// items from the start, the middle and the END of the file (below the
    /// doc comment near `find_header_end` that quotes `#[cfg(test)]`, where
    /// the old `split("#[cfg(test)]")` cut stopped), and no test module.
    pub(super) fn assert_full_reverse_production(prod: &str) {
        for symbol in [
            "pub(crate) async fn handle_reverse_proxy(",
            "pub fn find_header_end(",
            "pub(crate) async fn relay_response_with_capture<",
            "fn transform_query_param(",
        ] {
            assert!(
                prod.contains(symbol),
                "non-vacuity: production text lacks {symbol}"
            );
        }
        for test_mod in [
            "mod tests ",
            "mod spiffe_gate_tests",
            "mod reverse_close_tests",
            "mod capture_relay_tests",
        ] {
            assert!(
                !prod.contains(test_mod),
                "production text holds test code: {test_mod}"
            );
        }
    }

    /// The item-aware stripper keeps everything the old
    /// `split("#[cfg(test)]")` prefix kept, plus production code below it,
    /// and removes every kind of top-level test item.
    #[test]
    fn production_text_of_is_item_aware() {
        let prod = production_text();
        assert_full_reverse_production(&prod);
        let raw = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("src")
                .join("reverse.rs"),
        )
        .unwrap()
        .replace("\r\n", "\n");
        let old_prefix = raw.split("#[cfg(test)]").next().unwrap();
        // The output drops comments, so compare against the old prefix's
        // own production text (whole lines: the cut sits in a doc comment).
        let prefix_lines = old_prefix.lines().count().saturating_sub(1);
        let old_prefix_text: String = old_prefix
            .lines()
            .take(prefix_lines)
            .map(|l| format!("{l}\n"))
            .collect();
        let old_prefix_prod = production_text_of_source(&old_prefix_text, "old prefix");
        assert!(
            old_prefix_prod.contains("pub fn find_header_end(")
                || old_prefix_prod.lines().count() > 100,
            "non-vacuity: the old prefix holds production code"
        );
        assert!(
            prod.starts_with(&old_prefix_prod),
            "the old prefix is production text"
        );
        assert!(
            prod.len() > old_prefix_prod.len() + 10_000,
            "production code below the old cut is scanned"
        );
        // The test-only items between production code are removed.
        for test_item in [
            "fn note_client_write_arm(arm: ClientWriteArm) \x7b",
            "async fn stalled_client_pair()",
            "fn far_deadline()",
        ] {
            assert!(!prod.contains(test_item), "{test_item} kept");
        }
        // The cfg(not(test)) twin is production.
        assert!(prod.contains("fn note_client_write_arm(_arm: ClientWriteArm)"));
    }

    /// `body` with `//` comments removed (whole-line and trailing ` //`) and
    /// whitespace collapsed, so a comment quoting a call is not a call.
    fn flat_code(body: &str) -> String {
        body.lines()
            .map(|l| {
                let t = l.trim_start();
                if t.starts_with("//") {
                    ""
                } else {
                    l.split(" // ").next().unwrap_or(l)
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Names in `body` bound, directly or through other `let` bindings, from
    /// a `connect_upstream(` call: the upstream connection and everything
    /// derived from it (`upstream_result`, `tls_stream`, ...). Discovered
    /// from the let-bindings to a fixed point, not from a fixed list, so a
    /// renamed binding is still found. Over-approximates (a value computed
    /// from the stream, such as a status code, is included), which can only
    /// add names to check.
    fn upstream_bindings(body: &str) -> Vec<String> {
        let flat = flat_code(body);
        // (pattern names, right-hand side) of every `let`.
        let mut lets: Vec<(Vec<String>, String)> = Vec::new();
        for piece in flat.split("let ").skip(1) {
            let Some((pat, rhs)) = piece.split_once(" = ") else {
                continue;
            };
            let names: Vec<String> = pat
                .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                .filter(|w| {
                    !w.is_empty()
                        && !["mut", "ref", "Some", "Ok", "Err", "None"].contains(w)
                        && w.starts_with(|c: char| c.is_lowercase() || c == '_')
                })
                .map(str::to_string)
                .collect();
            let rhs_end = rhs.find(';').unwrap_or(rhs.len()).min(400);
            let rhs = rhs.get(..rhs_end).unwrap_or(rhs).to_string();
            lets.push((names, rhs));
        }
        let mut found: Vec<String> = Vec::new();
        loop {
            let before = found.len();
            for (names, rhs) in &lets {
                let derived = rhs.starts_with("connect_upstream(")
                    || found.iter().any(|n| {
                        rhs.match_indices(n.as_str()).any(|(i, _)| {
                            let b = rhs[..i].chars().next_back();
                            let a = rhs[i + n.len()..].chars().next();
                            let ident = |c: char| c.is_alphanumeric() || c == '_';
                            !b.is_some_and(ident) && !a.is_some_and(ident)
                        })
                    });
                if derived {
                    for n in names {
                        if !found.contains(n) {
                            found.push(n.clone());
                        }
                    }
                }
            }
            if found.len() == before {
                return found;
            }
        }
    }

    /// Direct writes to an upstream binding in `body`: a method call
    /// (`tls_stream.write_all(`, `.write(`, `.flush(`, `.write_buf(`,
    /// `.write_all_buf(`, `.write_vectored(`) or a path call taking it
    /// (`write_all(&mut tls_stream`).
    fn direct_upstream_writes(body: &str) -> Vec<String> {
        let flat = flat_code(body);
        let ident = |c: char| c.is_alphanumeric() || c == '_';
        let mut hits = Vec::new();
        for name in upstream_bindings(body) {
            for method in [
                "write_all(",
                "write(",
                "flush(",
                "write_buf(",
                "write_all_buf(",
                "write_vectored(",
            ] {
                // `name.method(`: `name` must start a word.
                let call = format!("{name}.{method}");
                if flat
                    .match_indices(call.as_str())
                    .any(|(i, _)| !flat[..i].chars().next_back().is_some_and(ident))
                {
                    hits.push(call);
                }
                // `method(&mut name`: `name` must end a word.
                for arg in [
                    format!("{method}&mut {name}"),
                    format!("{method}&mut *{name}"),
                ] {
                    if flat
                        .match_indices(arg.as_str())
                        .any(|(i, _)| !flat[i + arg.len()..].chars().next().is_some_and(ident))
                    {
                        hits.push(arg);
                    }
                }
            }
        }
        hits
    }

    /// R4-A-WR-01 structural pin: the only `send_upstream_request(` call in
    /// production code is the one inside `write_upstream_or_deny`, and each
    /// of the three reverse handlers sends through that helper and writes to
    /// its upstream binding nowhere else (R5-A-IN-03). Secondary guard
    /// (structural): the SPIFFE handlers cannot be driven end to end, so
    /// their write-failure audit rests on this test plus reading the code.
    #[test]
    fn reverse_every_upstream_send_goes_through_helper() {
        let prod = production_text();
        assert!(
            prod.contains("async fn handle_reverse_proxy(")
                && !prod.contains("mod reverse_close_tests"),
            "non-vacuity: the stripper keeps production code and drops tests"
        );
        let body_of = |sig: &str| -> String {
            let start = prod
                .find(sig)
                .unwrap_or_else(|| panic!("handler or helper not found: {sig}"));
            let rest = &prod[start..];
            let end = rest
                .find("\n\x7d\n")
                .unwrap_or_else(|| panic!("no end of body: {sig}"));
            rest[..end].to_string()
        };
        let needle = "send_upstream_request(";
        let helper = body_of("async fn write_upstream_or_deny<");
        assert_eq!(helper.matches(needle).count(), 1, "the helper sends once");
        assert_eq!(
            prod.matches(needle).count(),
            helper.matches(needle).count(),
            "every production send_upstream_request call must be the helper's"
        );
        let handlers = [
            "pub(crate) async fn handle_reverse_proxy(",
            "async fn handle_spiffe_route(",
            "async fn handle_spiffe_assertion_credential(",
        ];
        let mut found = 0usize;
        for h in handlers {
            let body = body_of(h);
            assert!(
                body.contains("write_upstream_or_deny("),
                "{h} must send through write_upstream_or_deny"
            );
            // Non-vacuity: the upstream bindings are discovered.
            let names = upstream_bindings(&body);
            for expected in ["upstream_result", "tls_stream"] {
                assert!(
                    names.iter().any(|n| n == expected),
                    "{h}: binding {expected} not discovered: {names:?}"
                );
            }
            let direct = direct_upstream_writes(&body);
            assert!(
                direct.is_empty(),
                "{h} writes to its upstream outside write_upstream_or_deny: {direct:?}"
            );
            // The check can fail: a direct write added to this handler,
            // before or after the helper, is found.
            for probe in [
                "tls_stream.write_all(&body).await?;",
                "tokio::io::AsyncWriteExt::flush(&mut tls_stream).await?;",
            ] {
                let perturbed = body.replacen(
                    "let Some(mut tls_stream) = write_upstream_or_deny(",
                    &format!("{probe}\n    let Some(mut tls_stream) = write_upstream_or_deny("),
                    1,
                );
                assert_ne!(perturbed, body, "{h}: probe anchor not found");
                assert!(
                    !direct_upstream_writes(&perturbed).is_empty(),
                    "{h}: the probe {probe} was not caught"
                );
            }
            found += 1;
        }
        assert_eq!(found, 3, "no handler found");
    }

    /// Where a production exchange record is emitted relative to the client
    /// write (R6-A-WR-01).
    #[derive(Clone, Copy, Debug)]
    enum RecordClass {
        /// Emitted before the client write: the `contact` anchor (the
        /// upstream contact) precedes the call, and the call precedes the
        /// first `client_write` anchor after the contact.
        RecordFirst {
            contact: &'static str,
            client_write: &'static str,
        },
        /// Held by an `AuditOnDrop` closure that is built, and closed, before
        /// the site's FIRST `upstream_write` anchor (R7-A-WR-01: the head
        /// carries the credential and can reach the upstream before the write
        /// await completes), and the write before the `relay` anchor. When the
        /// write goes through `write_upstream_or_deny(` it must be handed the
        /// guard. With `status`, the call passes the guard's status.
        DropGuard {
            upstream_write: &'static str,
            relay: &'static str,
            status: bool,
        },
        /// The capture relay (R7-A-WR-01): it takes the caller's guard
        /// (`guard_param` in its signature), so the exchange is covered during
        /// its buffered `read`. Every `log_denied(` and the record call are
        /// each preceded by their own `guard.disarm();`, the record call
        /// follows the `read` and precedes the client `release`, and no
        /// record is emitted before the `read` except through the guard.
        GuardHandoff {
            guard_param: &'static str,
            read: &'static str,
            release: &'static str,
        },
    }

    /// The record calls the class covers (word-bounded, with or without the
    /// `audit::` path). Deny-path `log_denied` sites are outside it: they
    /// audit before their write (plans 64/65).
    const RECORD_CALLS: [&str; 3] = ["log_allowed(", "log_reverse_proxy(", "log_l7_request("];

    /// The files scanned, each with a late production symbol (anti-vacuity:
    /// the stripper kept the whole file).
    const RECORD_FILES: [(&str, &str); 4] = [
        ("reverse.rs", "fn transform_query_param("),
        ("server.rs", "async fn handle_connection("),
        ("connect.rs", "async fn write_upstream_failure<"),
        ("external.rs", "async fn send_response("),
    ];

    /// Every production exchange-record site, classified: (file, fn, call,
    /// class). A site found and not listed fails, and so does a row whose
    /// site is gone.
    ///
    /// R7-A-WR-01: 8 rows, one more than plan 80's 7. `handle_reverse_proxy`'s
    /// guard closure gained the capture-route record (`log_allowed(`, no
    /// `capture_context`), the record of a capture exchange cancelled before
    /// the capture relay's own full record.
    const EXCHANGE_RECORD_SITES: [(&str, &str, &str, RecordClass); 8] = [
        (
            "reverse.rs",
            "handle_reverse_proxy",
            "log_reverse_proxy(",
            RecordClass::DropGuard {
                upstream_write: "write_upstream_or_deny(",
                relay: "relay_response_streaming(",
                status: true,
            },
        ),
        (
            "reverse.rs",
            "handle_reverse_proxy",
            "log_allowed(",
            RecordClass::DropGuard {
                upstream_write: "write_upstream_or_deny(",
                relay: "relay_response_with_capture(",
                status: false,
            },
        ),
        (
            "reverse.rs",
            "handle_spiffe_route",
            "log_l7_request(",
            RecordClass::DropGuard {
                upstream_write: "write_upstream_or_deny(",
                relay: "relay_response_streaming(",
                status: true,
            },
        ),
        (
            "reverse.rs",
            "handle_spiffe_assertion_credential",
            "log_l7_request(",
            RecordClass::DropGuard {
                upstream_write: "write_upstream_or_deny(",
                relay: "relay_response_streaming(",
                status: true,
            },
        ),
        (
            "reverse.rs",
            "relay_response_with_capture",
            "log_allowed(",
            RecordClass::GuardHandoff {
                guard_param: "guard: &mut AuditOnDrop<F>",
                read: "read_capped_response(",
                release: "stream.write_all(response.as_bytes())",
            },
        ),
        (
            "server.rs",
            "handle_forward_http",
            "log_l7_request(",
            RecordClass::DropGuard {
                upstream_write: "write_upstream_request(&mut upstream",
                relay: "upstream.read(&mut response_buf)",
                status: true,
            },
        ),
        (
            "connect.rs",
            "handle_connect",
            "log_allowed(",
            RecordClass::RecordFirst {
                contact: "connect_to_resolved(",
                client_write: "send_response(stream, 200,",
            },
        ),
        (
            "external.rs",
            "handle_external_proxy",
            "log_allowed(",
            RecordClass::RecordFirst {
                contact: "TcpStream::connect(&external_config.address)",
                client_write: "send_response(stream, 200,",
            },
        ),
    ];

    /// `prod` with whole-line `//` comments blanked and trailing ` // `
    /// comments cut, line count kept, so a comment quoting a call or an
    /// anchor is neither a site nor an anchor.
    fn record_code(prod: &str) -> String {
        prod.lines()
            .map(|l| {
                if l.trim_start().starts_with("//") {
                    ""
                } else {
                    l.split(" // ").next().unwrap_or(l)
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The fn a line declares, if any (`pub(crate) async fn name(` ..).
    fn declared_fn(line: &str) -> Option<String> {
        let mut t = line.trim_start();
        loop {
            let before = t;
            for prefix in [
                "pub(crate) ",
                "pub(super) ",
                "pub ",
                "async ",
                "unsafe ",
                "const ",
            ] {
                t = t.strip_prefix(prefix).unwrap_or(t);
            }
            if t == before {
                break;
            }
        }
        let rest = t.strip_prefix("fn ")?;
        let name: String = rest
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        (!name.is_empty()).then_some(name)
    }

    /// Byte offsets of word-bounded `call` in `text` (the char before it is
    /// not part of an identifier; `audit::` is allowed).
    fn call_offsets(text: &str, call: &str) -> Vec<usize> {
        text.match_indices(call)
            .filter(|(i, _)| {
                !text[..*i]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_alphanumeric() || c == '_')
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// Every record call in `code` with its enclosing fn.
    fn record_sites(code: &str) -> Vec<(String, &'static str)> {
        let mut current = String::from("<file scope>");
        let mut sites = Vec::new();
        for line in code.lines() {
            if let Some(name) = declared_fn(line) {
                current = name;
            }
            for call in RECORD_CALLS {
                for _ in call_offsets(line, call) {
                    sites.push((current.clone(), call));
                }
            }
        }
        sites
    }

    /// The body of top-level fn `name` in `code`.
    fn record_fn_body(code: &str, name: &str) -> String {
        for sig in [format!("fn {name}("), format!("fn {name}<")] {
            if code.contains(&sig) {
                return fn_text(code, &sig);
            }
        }
        panic!("fn {name} not found")
    }

    /// The class rule for one site, over its fn body.
    fn check_record_site(
        body: &str,
        call: &str,
        class: RecordClass,
    ) -> std::result::Result<(), String> {
        let calls = call_offsets(body, call);
        let [at] = calls[..] else {
            return Err(format!("{call} appears {} times, not once", calls.len()));
        };
        match class {
            RecordClass::RecordFirst {
                contact,
                client_write,
            } => {
                let c = body
                    .find(contact)
                    .ok_or_else(|| format!("contact anchor `{contact}` missing"))?;
                let w = body[c..]
                    .find(client_write)
                    .map(|w| w + c)
                    .ok_or_else(|| format!("client-write anchor `{client_write}` missing"))?;
                if !(c < at && at < w) {
                    return Err(format!(
                        "{call} at {at} is not between the contact ({c}) and the client write ({w})"
                    ));
                }
            }
            RecordClass::DropGuard {
                upstream_write,
                relay,
                status,
            } => {
                let g = body
                    .find("AuditOnDrop::new(|status_code| \x7b")
                    .ok_or("no AuditOnDrop guard")?;
                let end = body[g..]
                    .find("\n    \x7d);")
                    .map(|e| e + g)
                    .ok_or("the guard closure never closes")?;
                let w = body
                    .find(upstream_write)
                    .ok_or_else(|| format!("upstream-write anchor `{upstream_write}` missing"))?;
                let r = body
                    .find(relay)
                    .ok_or_else(|| format!("relay anchor `{relay}` missing"))?;
                if !(g < at && at < end && end < w && w < r) {
                    return Err(format!(
                        "{call} at {at} is not inside a guard closure ({g}..{end}) built before \
                         the first upstream write `{upstream_write}` ({w}) and the relay ({r})"
                    ));
                }
                if upstream_write == "write_upstream_or_deny(" {
                    let args_end = body[w..]
                        .find("\n    .await")
                        .map(|e| e + w)
                        .ok_or("the upstream write call never closes")?;
                    if !body[w..args_end].contains("&mut audit_guard,") {
                        return Err(format!(
                            "the first upstream write `{upstream_write}` is not handed the guard"
                        ));
                    }
                }
                if status && !body[at..end].contains("status_code") {
                    return Err(format!("{call} does not record the guard's status"));
                }
            }
            RecordClass::GuardHandoff {
                guard_param,
                read,
                release,
            } => {
                let sig_end = body
                    .find(") -> ")
                    .ok_or("the relay signature never closes")?;
                if !body[..sig_end].contains(guard_param) {
                    return Err(format!("the relay signature does not take `{guard_param}`"));
                }
                let rd = body
                    .find(read)
                    .ok_or_else(|| format!("read anchor `{read}` missing"))?;
                let rel = body
                    .find(release)
                    .ok_or_else(|| format!("release anchor `{release}` missing"))?;
                if !(rd < at && at < rel) {
                    return Err(format!(
                        "{call} at {at} is not between the read `{read}` ({rd}) and the release ({rel})"
                    ));
                }
                // Each record (every denial, then the full record) has its
                // own disarm after the previous record.
                let mut records = call_offsets(body, "log_denied(");
                records.push(at);
                records.sort_unstable();
                let mut prev = sig_end;
                for o in records {
                    let disarmed = body[prev..o].contains("guard.disarm();");
                    if !disarmed {
                        return Err(format!(
                            "the record at {o} is not preceded by its own `guard.disarm();`"
                        ));
                    }
                    prev = o;
                }
            }
        }
        Ok(())
    }

    /// Sites of `code` (file `file`) that no table row names.
    fn unclassified_record_sites(file: &str, code: &str) -> Vec<String> {
        record_sites(code)
            .into_iter()
            .filter(|(f, call)| {
                !EXCHANGE_RECORD_SITES
                    .iter()
                    .any(|(rf, rfn, rc, _)| *rf == file && rfn == f && rc == call)
            })
            .map(|(f, call)| format!("{file}: fn {f}: {call}"))
            .collect()
    }

    /// R6-A-WR-01 discovery: every production `log_allowed` /
    /// `log_reverse_proxy` / `log_l7_request` call in reverse.rs, server.rs,
    /// connect.rs and external.rs is classified (record first, held by a
    /// drop guard, or held by the caller's guard handed to the capture
    /// relay), and each classified site obeys its class rule. A new site
    /// fails until classified.
    ///
    /// R7-A-WR-01: a drop-guard site's guard must be built and closed before
    /// the site's FIRST upstream request write (`write_upstream_or_deny(`
    /// in the three reverse relays, `write_upstream_request(&mut upstream`
    /// in the forward one), not merely before the relay or the client write,
    /// and the reverse write must be handed that guard. The capture relay is
    /// anchored on its buffered `read_capped_response(`: it takes the guard,
    /// and every denial and its full record disarm it first. CONNECT and
    /// external are RecordFirst sites with no upstream request write before
    /// their record. In-memory probes show that the rule catches a record
    /// moved after the client write's await, a record moved out of its
    /// guard to after the relay, and an unclassified site; the
    /// `classifier_*` tests probe the upstream-write anchor.
    #[test]
    fn every_exchange_record_is_classified() {
        let mut found = 0usize;
        let mut unclassified = Vec::new();
        let mut violations = Vec::new();
        for (file, late_symbol) in RECORD_FILES {
            let prod = production_text_of(file);
            assert!(
                prod.contains(late_symbol),
                "non-vacuity: {file} production text lacks {late_symbol}"
            );
            let code = record_code(&prod);
            let sites = record_sites(&code);
            found += sites.len();
            unclassified.extend(unclassified_record_sites(file, &code));
            for (rf, rfn, call, class) in EXCHANGE_RECORD_SITES {
                if rf != file {
                    continue;
                }
                let n = sites.iter().filter(|(f, c)| f == rfn && *c == call).count();
                assert_eq!(
                    n, 1,
                    "{file}: fn {rfn}: {call} found {n} times (stale row?)"
                );
                if let Err(e) = check_record_site(&record_fn_body(&code, rfn), call, class) {
                    violations.push(format!("{file}: fn {rfn}: {e}"));
                }
            }
        }
        assert!(
            unclassified.is_empty(),
            "unclassified exchange-record sites: {unclassified:?}"
        );
        assert!(
            violations.is_empty(),
            "class rule violations: {violations:?}"
        );
        // Anti-vacuity: the 7 sites recorded at plan 80.
        assert!(found >= 7, "only {found} record sites found");
        assert_eq!(found, EXCHANGE_RECORD_SITES.len());

        // Probe 1: a record moved after the client write's await fails the
        // RecordFirst rule (connect.rs).
        let connect = record_code(&production_text_of("connect.rs"));
        let body = record_fn_body(&connect, "handle_connect");
        let start = body.find("audit::log_allowed(").unwrap();
        let len = body[start..].find("\n    );").unwrap() + "\n    );".len();
        let stmt = body[start..start + len].to_string();
        let without = format!("{}{}", &body[..start], &body[start + len..]);
        let w = without.find("send_response(stream, 200,").unwrap();
        let eol = w + without[w..].find('\n').unwrap();
        let moved = format!("{}\n    {stmt}{}", &without[..eol], &without[eol..]);
        let class = EXCHANGE_RECORD_SITES[6].3;
        assert!(matches!(class, RecordClass::RecordFirst { .. }));
        assert!(check_record_site(&body, "log_allowed(", class).is_ok());
        assert!(
            check_record_site(&moved, "log_allowed(", class).is_err(),
            "probe: a record after `send_response(..).await?` must be caught"
        );

        // Probe 2: a record moved out of its guard, after the relay, fails
        // the DropGuard rule (handle_reverse_proxy).
        let reverse = record_code(&production_text_of("reverse.rs"));
        let body = record_fn_body(&reverse, "handle_reverse_proxy");
        let class = EXCHANGE_RECORD_SITES[0].3;
        let moved = format!(
            "{}\n    audit::log_reverse_proxy(ctx.audit_log, &service, &method, None, 0);\n",
            body.replacen("audit::log_reverse_proxy(", "let _ = (", 1)
        );
        assert!(
            check_record_site(&moved, "log_reverse_proxy(", class).is_err(),
            "probe: a record after the relay must be caught"
        );

        // Probe 3: a new production record call in an unlisted fn is
        // reported with its file and fn.
        let probe = connect.clone()
            + "\nasync fn probe_new_exchange() \x7b\n"
            + "    audit::log_allowed(None, audit::ProxyMode::Connect, \
               &audit::EventContext::default(), \"h\", 1, \"CONNECT\");\n\x7d\n";
        let hits = unclassified_record_sites("connect.rs", &probe);
        assert_eq!(
            hits,
            vec!["connect.rs: fn probe_new_exchange: log_allowed(".to_string()],
            "probe: an unclassified site must be reported"
        );
    }

    /// The class of the table row for (`file`, `fn`, `call`).
    fn record_class(file: &str, func: &str, call: &str) -> RecordClass {
        EXCHANGE_RECORD_SITES
            .iter()
            .find(|(f, n, c, _)| *f == file && *n == func && *c == call)
            .map(|row| row.3)
            .unwrap_or_else(|| panic!("no row for {file}: fn {func}: {call}"))
    }

    /// `body` with `handle_reverse_proxy`'s guard statement (from the
    /// `capture_route` binding through the closure's close) moved to right
    /// after the upstream write's `let .. else` (the round-7 ordering).
    fn move_reverse_guard_after_write(body: &str) -> String {
        let gs = body
            .find("    let capture_route = route.capture.is_some();")
            .expect("guard statement start");
        let ge =
            gs + body[gs..].find("\n    \x7d);\n").expect("guard close") + "\n    \x7d);\n".len();
        let guard = &body[gs..ge];
        let without = format!("{}{}", &body[..gs], &body[ge..]);
        let w = without.find("write_upstream_or_deny(").expect("write");
        let after =
            w + without[w..].find("\n    \x7d;\n").expect("let-else close") + "\n    \x7d;\n".len();
        format!("{}{guard}{}", &without[..after], &without[after..])
    }

    /// The round-7 drop-guard rule, kept ONLY as the counter-proof for
    /// `classifier_red_on_round7_ordering`: guard < call < close < relay,
    /// with no upstream-write anchor.
    fn round7_drop_guard_rule(
        body: &str,
        call: &str,
        relay: &str,
    ) -> std::result::Result<(), String> {
        let calls = call_offsets(body, call);
        let [at] = calls[..] else {
            return Err(format!("{call} appears {} times, not once", calls.len()));
        };
        let g = body
            .find("AuditOnDrop::new(|status_code| \x7b")
            .ok_or("no AuditOnDrop guard")?;
        let end = body[g..]
            .find("\n    \x7d);")
            .map(|e| e + g)
            .ok_or("the guard closure never closes")?;
        let r = body.find(relay).ok_or("relay anchor missing")?;
        if !(g < at && at < end && end < r) {
            return Err(format!("{call} is not in a guard built before the relay"));
        }
        if !body[at..end].contains("status_code") {
            return Err(format!("{call} does not record the guard's status"));
        }
        Ok(())
    }

    /// R7-A-WR-01: every drop-guard site passes the re-ruled class (guard
    /// before the first upstream write) on the production tree, and each
    /// site's upstream-write anchor is present (non-vacuity).
    #[test]
    fn classifier_guard_before_upstream_write() {
        let mut checked = 0usize;
        for (file, func, call, class) in EXCHANGE_RECORD_SITES {
            let RecordClass::DropGuard { upstream_write, .. } = class else {
                continue;
            };
            let code = record_code(&production_text_of(file));
            let body = record_fn_body(&code, func);
            assert!(
                body.contains(upstream_write),
                "{file}: fn {func}: anchor {upstream_write} missing"
            );
            if let Err(e) = check_record_site(&body, call, class) {
                panic!("{file}: fn {func}: {e}");
            }
            checked += 1;
        }
        assert_eq!(checked, 5, "the five drop-guard rows");
    }

    /// R7-A-WR-01: the round-7 ordering (the guard built after the
    /// credential-bearing upstream write returns) is REJECTED by the re-ruled
    /// class, naming the upstream-write anchor, while the round-7 rule
    /// ACCEPTED it: the old rule certified the cancellation window.
    #[test]
    fn classifier_red_on_round7_ordering() {
        let code = record_code(&production_text_of("reverse.rs"));
        let body = record_fn_body(&code, "handle_reverse_proxy");
        let moved = move_reverse_guard_after_write(&body);
        assert_ne!(moved, body, "non-vacuity: the probe moved the guard");
        let gm = moved.find("AuditOnDrop::new(|status_code|").unwrap();
        assert!(
            moved.find("write_upstream_or_deny(").unwrap() < gm,
            "non-vacuity: the moved guard follows the write"
        );
        let class = record_class("reverse.rs", "handle_reverse_proxy", "log_reverse_proxy(");
        assert!(check_record_site(&body, "log_reverse_proxy(", class).is_ok());
        let err = check_record_site(&moved, "log_reverse_proxy(", class)
            .map(|()| "handle_reverse_proxy: the round-7 ordering was accepted".to_string())
            .expect_err("the re-ruled class must reject the round-7 ordering");
        assert!(err.contains("write_upstream_or_deny("), "{err}");
        let err = format!("reverse.rs: fn handle_reverse_proxy: {err}");
        assert!(err.contains("handle_reverse_proxy"), "{err}");
        assert!(
            round7_drop_guard_rule(&moved, "log_reverse_proxy(", "relay_response_streaming(")
                .is_ok(),
            "counter-proof: the round-7 rule accepted the moved guard"
        );
    }

    /// R7-A-WR-01: a capture relay that no longer takes the guard (the full
    /// record emitted after `read_capped_response(` with no guard in scope
    /// during the read) is REJECTED, and so is one that keeps the guard but
    /// emits its record without disarming it.
    #[test]
    fn classifier_capture_guard_before_read() {
        let code = record_code(&production_text_of("reverse.rs"));
        let body = record_fn_body(&code, "relay_response_with_capture");
        let class = record_class("reverse.rs", "relay_response_with_capture", "log_allowed(");
        assert!(check_record_site(&body, "log_allowed(", class).is_ok());
        let unguarded = body
            .replacen("    guard: &mut AuditOnDrop<F>,\n", "", 1)
            .replace("guard.disarm();", "");
        assert_ne!(unguarded, body, "non-vacuity: the probe removed the guard");
        let err = check_record_site(&unguarded, "log_allowed(", class)
            .expect_err("a capture relay without the guard must be rejected");
        assert!(err.contains("guard"), "{err}");
        let at = body.find("audit::log_allowed(").unwrap();
        let d = body[..at].rfind("guard.disarm();").unwrap();
        let undisarmed = format!("{}{}", &body[..d], &body[d + "guard.disarm();".len()..]);
        assert!(
            check_record_site(&undisarmed, "log_allowed(", class).is_err(),
            "a full record emitted without disarming must be rejected"
        );
    }

    #[test]
    fn reverse_close_exchange_window_is_capped_and_checked() {
        let b = ReverseBounds::PRODUCTION;
        // No session cap -> the full production window.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        rt.block_on(async {
            let full = b.start_exchange(None).unwrap();
            let capped = b.start_exchange(Some(Duration::from_secs(2))).unwrap();
            assert!(capped.deadline < full.deadline);
            assert!(
                capped.deadline
                    <= tokio::time::Instant::now()
                        + Duration::from_secs(2)
                        + Duration::from_millis(50)
            );
            // An unrepresentable window is refused, not wrapped.
            let huge = ReverseBounds {
                response_deadline: Duration::MAX,
                ..b
            };
            assert!(huge.start_exchange(None).is_err());
        });
    }
}
