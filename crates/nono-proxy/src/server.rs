//! Proxy server: TCP listener, connection dispatch, and lifecycle.
//!
//! The server binds to `127.0.0.1:0` (OS-assigned port), accepts TCP
//! connections, reads the first HTTP line to determine the mode, and
//! dispatches to the appropriate handler.
//!
//! CONNECT method -> [`connect`] or [`external`] handler
//! Other methods  -> [`reverse`] handler (credential injection)
//!
//! Head-byte zeroization (R3-A-IN-02): the request-line buffer, the header
//! block buffer and the copied read-ahead are `Zeroizing<Vec<u8>>`, allocated
//! at their cap so they never reallocate, and zeroed when dropped. Residual
//! (T-126.1-173): the `BufReader`'s internal buffer can hold
//! `Proxy-Authorization` bytes and is not zeroized, because tokio exposes no
//! mutable access to it; the session token is known to the child, so this is
//! the same class as T-126.1-144.

use crate::audit;
use crate::config::ProxyConfig;
use crate::connect;
use crate::credential::CredentialStore;
use crate::error::{ProxyError, Result};
use crate::external;
use crate::filter::ProxyFilter;
use crate::http_headers::{self, RequestHeaders};
use crate::reverse;
use crate::route::{self, RouteStore};
use crate::token;
use rustls::ClientConfig;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tracing::{debug, info, warn};
use url::Url;
use zeroize::Zeroizing;

/// Maximum forward-proxy request body size (16 MiB), mirroring
/// `reverse::MAX_REQUEST_BODY`. Prevents DoS from a malicious Content-Length
/// on the plain-HTTP forward path (#1335).
const MAX_FORWARD_BODY: usize = 16 * 1024 * 1024;

/// Maximum total size of HTTP headers (64 KiB). Prevents OOM from
/// malicious clients sending unbounded header data.
const MAX_HEADER_SIZE: usize = 64 * 1024;

/// Handle returned when the proxy server starts.
///
/// Contains the assigned port, session token, and a shutdown channel.
/// Drop the handle or send to `shutdown_tx` to stop the proxy.
pub struct ProxyHandle {
    /// The actual port the proxy is listening on
    pub port: u16,
    /// Session token for client authentication
    pub token: Zeroizing<String>,
    /// Shared in-memory network audit log; `None` when
    /// `ProxyConfig::enable_network_audit` is false.
    audit_log: Option<audit::SharedAuditLog>,
    /// Send `true` to trigger graceful shutdown
    shutdown_tx: watch::Sender<bool>,
    /// Route prefixes that have credentials actually loaded.
    /// Routes whose credentials were unavailable are excluded so we
    /// don't inject phantom tokens that shadow valid external credentials.
    ///
    /// WR-01 fix: this also includes prefixes whose only credential is a
    /// direct `route.spiffe` (JWT-SVID) source. That flow is dispatched
    /// entirely via `RouteStore`/`LoadedRoute.managed_auth` (see
    /// `route.rs`'s D-04 doc comment), never through `CredentialStore`, so
    /// `credential_store.loaded_prefixes()` alone would omit it — see
    /// `spiffe_routes` below for the subset used to distinguish it in
    /// diagnostics.
    loaded_routes: std::collections::HashSet<String>,
    /// Subset of `loaded_routes` whose credential is a live managed
    /// SPIFFE/SPIRE source (`route.spiffe`) rather than a static
    /// keystore/AWS/OAuth2 credential. Used only by `route_diagnostics()`
    /// to report a distinct `"cred: spiffe"` status instead of conflating
    /// it with a static `"cred: ok"` credential or misreporting
    /// `"cred: none"` (WR-01). Never contains a real SVID/token — only the
    /// route's prefix string, same as `loaded_routes`.
    spiffe_routes: std::collections::HashSet<String>,
    /// Client-side proxy bypass entries appended after loopback defaults.
    /// Computed at startup from direct-connect bypasses and profile-declared
    /// `no_proxy` entries, excluding route upstreams.
    no_proxy_hosts: Vec<String>,
    /// When true, loopback must not appear in `NO_PROXY` because a managed
    /// credential route targets a loopback upstream host. This fork does not
    /// yet detect that condition (no loopback-credential-route mechanism has
    /// been absorbed) so `start()` always sets this `false`; the field
    /// exists so `env_vars()` carries the same semantics upstream does and
    /// so a future absorb can wire detection without another env_vars()
    /// rewrite.
    managed_loopback_upstream: bool,
    /// Canonical nono-owned bypass patterns for wrappers/SDKs that need to
    /// translate profile intent to non-env proxy surfaces such as Java
    /// `http.nonProxyHosts`. Emitted as `NONO_NO_PROXY`.
    canonical_no_proxy_hosts: Vec<String>,
    /// Startup diagnostics from credential loading (empty in this fork — no
    /// load_with_diagnostics integration yet).
    diagnostics: Vec<crate::diagnostic::ProxyDiagnostic>,
    /// Services with an injecting session route (empty for non-agent
    /// sessions). Drives [`ProxyHandle::session_env_vars`].
    session_services: Vec<nono::ServiceId>,
    /// Test-only observer of the server state's lifetime (A-WR-03): proves
    /// the state, and every session `LoadedCredential` in it, is dropped
    /// once the accept loop and the last connection task have ended.
    #[cfg(test)]
    state_weak: std::sync::Weak<ProxyState>,
}

impl Drop for ProxyHandle {
    /// Dropping the handle without calling [`ProxyHandle::shutdown`] is a
    /// shutdown: the proxy must not keep serving, or keep session credentials
    /// alive, once nothing owns it.
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
    }
}

impl ProxyHandle {
    /// The `NONO_SERVICE_<NAME>_URL` variables for this proxy's session
    /// routes (D-04): one per injected service, nothing else.
    #[must_use]
    pub fn session_env_vars(&self) -> Vec<(String, String)> {
        crate::session_route::session_service_env_vars(self.port, &self.session_services)
    }

    /// Number of injecting session routes this proxy actually installed (0
    /// for a non-agent session). `session_services` is assigned only after
    /// the session routes were merged into the route store, so this counts
    /// enforcing-component state, not the requested configuration. The
    /// supervisor compares it with the profile's `inject_on` length before it
    /// classifies the `AgentKeyInjection` row `Confirmed` (Phase 126.1 B-IN-06).
    #[must_use]
    pub fn session_route_count(&self) -> usize {
        self.session_services.len()
    }

    /// Startup diagnostics from credential loading.
    #[must_use]
    pub fn diagnostics(&self) -> &[crate::diagnostic::ProxyDiagnostic] {
        &self.diagnostics
    }

    /// Path to the TLS interception CA bundle, if TLS intercept is active.
    /// Returns `None` in this fork (TLS interception not implemented).
    #[must_use]
    pub fn intercept_ca_path(&self) -> Option<&std::path::Path> {
        None
    }

    /// Per-route summary rows for the proxy startup banner.
    ///
    /// Returns `(prefix, summary)` pairs. This is a simplified implementation
    /// that omits OAuth2/TLS intercept fields not present in this fork.
    #[must_use]
    pub fn route_diagnostics(&self, config: &crate::config::ProxyConfig) -> Vec<(String, String)> {
        let mut rows = Vec::with_capacity(config.routes.len());
        for route in &config.routes {
            let prefix = route.prefix.trim_matches('/').to_string();
            let cred_status = if self.spiffe_routes.contains(&prefix) {
                // WR-01: a direct `route.spiffe` route has a live, working
                // managed credential (a fresh SVID fetched per request), but
                // it is not a static keystore/AWS/OAuth2 credential — report
                // it distinctly rather than folding it into "cred: ok" or
                // falling through to the misleading "cred: none".
                "cred: spiffe"
            } else if self.loaded_routes.contains(&prefix) {
                "cred: ok"
            } else if route.credential_key.is_some() {
                "cred: missing"
            } else {
                "cred: none"
            };
            let summary = format!(
                "→ {} | {}",
                crate::redact::strip_userinfo(&route.upstream),
                cred_status
            );
            rows.push((prefix, summary));
        }
        rows
    }

    /// Signal the proxy to shut down.
    ///
    /// Stops the accept loop AND cancels every in-flight connection task
    /// (CONNECT and external-proxy tunnels, forward relays, reverse and
    /// session routes), dropping their futures and sockets. No session
    /// credential held by the server state outlives this call beyond the
    /// cancellation latency, whatever the peers are doing.
    pub fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
    }

    /// Test-only: a weak reference to the server state (A-WR-03 drop proof).
    #[cfg(test)]
    fn state_weak(&self) -> std::sync::Weak<ProxyState> {
        self.state_weak.clone()
    }

    /// Test-only: shorten the header-read deadline for connections accepted
    /// after this call (A-WR-04), so tests never sleep the production value.
    #[cfg(test)]
    fn set_header_read_timeout_for_test(&self, timeout: std::time::Duration) {
        if let Some(state) = self.state_weak.upgrade() {
            let ms = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
            state.header_read_timeout_ms.store(ms, Ordering::SeqCst);
        }
    }

    /// Test-only: shorten the forward-path idle and overall response bounds
    /// for connections accepted after this call (R2-A-WR-05).
    #[cfg(test)]
    fn set_forward_timeouts_for_test(
        &self,
        idle: std::time::Duration,
        deadline: std::time::Duration,
    ) {
        if let Some(state) = self.state_weak.upgrade() {
            let ms = |d: std::time::Duration| u64::try_from(d.as_millis()).unwrap_or(u64::MAX);
            state
                .forward_idle_timeout_ms
                .store(ms(idle), Ordering::SeqCst);
            state
                .forward_deadline_ms
                .store(ms(deadline), Ordering::SeqCst);
        }
    }

    /// Drain and return collected network audit events.
    #[must_use]
    pub fn drain_audit_events(&self) -> Vec<nono::undo::NetworkAuditEvent> {
        self.audit_log
            .as_ref()
            .map(audit::drain_audit_events)
            .unwrap_or_default()
    }

    /// Environment variables to inject into the child process.
    ///
    /// The proxy URL includes `nono:<token>@` userinfo so that standard HTTP
    /// clients (curl, Python requests, etc.) automatically send
    /// `Proxy-Authorization: Basic ...` on every request. The raw token is
    /// also provided via `NONO_PROXY_TOKEN` for nono-aware clients that
    /// prefer Bearer auth.
    #[must_use]
    pub fn env_vars(&self) -> Vec<(String, String)> {
        let proxy_url = format!("http://nono:{}@127.0.0.1:{}", *self.token, self.port);

        // Build NO_PROXY: include loopback unless a managed credential route
        // targets a loopback upstream (those must traverse the proxy). Add
        // startup-filtered bypass entries via the push_no_proxy_entry
        // pipeline (D-07: replaces the static
        // `vec!["localhost", "127.0.0.1"]` seed — see
        // no_proxy_pipeline_preserves_localhost_and_loopback_bypass for the
        // regression proof that localhost/127.0.0.1 still reach NO_PROXY).
        let mut no_proxy_parts = Vec::new();
        let mut canonical_no_proxy_parts = Vec::new();
        push_no_proxy_entry(&mut no_proxy_parts, "localhost");
        push_no_proxy_entry(&mut no_proxy_parts, "127.0.0.1");
        push_canonical_no_proxy_entry(&mut canonical_no_proxy_parts, "localhost");
        push_canonical_no_proxy_entry(&mut canonical_no_proxy_parts, "127.0.0.1");
        if self.managed_loopback_upstream {
            no_proxy_parts.clear();
            canonical_no_proxy_parts.clear();
        }
        for host in &self.no_proxy_hosts {
            push_no_proxy_entry(&mut no_proxy_parts, host);
        }
        for host in &self.canonical_no_proxy_hosts {
            push_canonical_no_proxy_entry(&mut canonical_no_proxy_parts, host);
        }
        let no_proxy = no_proxy_parts.join(",");
        let nono_no_proxy = canonical_no_proxy_parts.join(",");

        let mut vars = vec![
            ("HTTP_PROXY".to_string(), proxy_url.clone()),
            ("HTTPS_PROXY".to_string(), proxy_url.clone()),
            ("NO_PROXY".to_string(), no_proxy.clone()),
            ("NONO_NO_PROXY".to_string(), nono_no_proxy),
            ("NONO_PROXY_TOKEN".to_string(), self.token.to_string()),
        ];

        // Lowercase variants for compatibility
        vars.push(("http_proxy".to_string(), proxy_url.clone()));
        vars.push(("https_proxy".to_string(), proxy_url));
        vars.push(("no_proxy".to_string(), no_proxy));

        // Node.js 20.6+ needs an explicit hint to use HTTPS_PROXY for built-in
        // fetch(). Without it, Node-based clients can bypass the proxy and hit
        // the sandboxed network directly.
        // NODE_USE_ENV_PROXY tells Node's built-in fetch() to read HTTPS_PROXY
        // from the environment.
        // Harmless to non-Node runtimes — they ignore unknown env vars.
        vars.push(("NODE_USE_ENV_PROXY".to_string(), "1".to_string()));

        vars
    }

    /// Environment variables for reverse proxy credential routes.
    ///
    /// Returns two types of env vars per route:
    /// 1. SDK base URL overrides (e.g., `OPENAI_BASE_URL=http://127.0.0.1:PORT/openai`)
    /// 2. SDK API key vars set to the session token (e.g., `OPENAI_API_KEY=<token>`)
    ///
    /// The SDK sends the session token as its "API key" (phantom token pattern).
    /// The proxy validates this token and swaps it for the real credential.
    #[must_use]
    pub fn credential_env_vars(&self, config: &ProxyConfig) -> Vec<(String, String)> {
        let mut vars = Vec::new();
        for route in &config.routes {
            // Strip any leading or trailing '/' from the prefix — prefix should
            // be a bare service name (e.g., "anthropic"), not a URL path.
            // Defensively handle both forms to prevent malformed env var names
            // and double-slashed URLs.
            let prefix = route.prefix.trim_matches('/');

            // Base URL override (e.g., OPENAI_BASE_URL)
            let base_url_name = format!("{}_BASE_URL", prefix.to_uppercase());
            let url = format!("http://127.0.0.1:{}/{}", self.port, prefix);
            vars.push((base_url_name, url));

            // Only inject phantom token env vars for routes whose credentials
            // were actually loaded. If a credential was unavailable (e.g.,
            // GITHUB_TOKEN env var not set), injecting a phantom token would
            // shadow valid credentials from other sources (keyring, gh auth).
            if !self.loaded_routes.contains(prefix) {
                continue;
            }

            // API key set to session token (phantom token pattern).
            // Use explicit env_var if set (required for URI manager refs), otherwise
            // fall back to uppercasing the credential_key (e.g., "openai_api_key" -> "OPENAI_API_KEY").
            if let Some(ref env_var) = route.env_var {
                vars.push((env_var.clone(), self.token.to_string()));
            } else if let Some(ref cred_key) = route.credential_key {
                let api_key_name = cred_key.to_uppercase();
                vars.push((api_key_name, self.token.to_string()));
            }
        }
        vars
    }
}

// ============================================================================
// no_proxy (#1415, D-06/D-07) — push-based NO_PROXY/NONO_NO_PROXY pipeline,
// route-conflict guards, and startup validation. Ported from upstream
// 1619275c and adapted to this fork's `ProxyHandle`/`RouteStore` shape (no
// TLS intercept — see ADR-113/D-01 — but now with SPIFFE-route support and
// async `RouteStore::load`, absorbed in Phase 113 per 113-CONTEXT.md D-04,
// which overturns the "no SPIFFE, no async RouteStore::load" clauses this
// comment previously asserted).
// ============================================================================

/// Append `entry` to `entries` (normalised, deduped) for the client-facing
/// `NO_PROXY`/`no_proxy` env vars.
fn push_no_proxy_entry(entries: &mut Vec<String>, entry: &str) {
    let env_entry = crate::config::normalise_no_proxy_env_entry(entry);
    let normalised = crate::config::normalise_no_proxy_host_pattern(&env_entry);
    if !entries
        .iter()
        .any(|existing| crate::config::normalise_no_proxy_host_pattern(existing) == normalised)
    {
        entries.push(env_entry);
    }
}

/// Append `entry` to `entries` (normalised, deduped) for the nono-owned
/// `NONO_NO_PROXY` env var consumed by wrappers/SDKs that need a canonical
/// (non-CSV, non-`.`-prefixed) bypass pattern representation.
fn push_canonical_no_proxy_entry(entries: &mut Vec<String>, entry: &str) {
    let canonical = canonical_no_proxy_entry(entry);
    let normalised = crate::config::normalise_no_proxy_host_pattern(&canonical);
    if !entries
        .iter()
        .any(|existing| crate::config::normalise_no_proxy_host_pattern(existing) == normalised)
    {
        entries.push(canonical);
    }
}

fn canonical_no_proxy_entry(entry: &str) -> String {
    let host = crate::config::strip_no_proxy_port(entry);
    let normalised = host.trim().to_ascii_lowercase();
    if let Some(suffix) = normalised.strip_prefix("*.") {
        format!("*.{suffix}")
    } else {
        crate::config::normalise_no_proxy_env_entry(&normalised)
    }
}

/// Validate a smart-derived (direct-connect-port) NO_PROXY candidate before
/// it is emitted. Smart entries are inferred from the sandbox's own
/// direct-connect grants, not operator-authored, but must still satisfy the
/// same grammar as a profile `no_proxy` entry — a wildcard allowlist host
/// (e.g. `*.example.com` in `allowed_hosts`) cannot be turned into a NO_PROXY
/// bypass without silently broadening it to a bare-domain suffix match.
fn smart_no_proxy_entry(host: &str) -> Option<String> {
    let entry = crate::config::strip_no_proxy_port(host);
    if entry.trim().to_ascii_lowercase().starts_with("*.") {
        debug!(
            "Skipping smart no_proxy entry {:?}: wildcard allowlist entries cannot be emitted without broadening to a bare-domain NO_PROXY bypass",
            host
        );
        return None;
    }
    if crate::config::validate_no_proxy_entry(&entry).is_ok() {
        Some(crate::config::normalise_no_proxy_env_entry(&entry))
    } else {
        debug!(
            "Skipping smart no_proxy entry {:?}: unsafe or ambiguous NO_PROXY bypass semantics",
            host
        );
        None
    }
}

/// Merge smart-derived and profile-declared no_proxy entries into the final
/// `NO_PROXY` bypass list, dropping any entry that overlaps a route upstream
/// (route traffic must stay on the proxy path for L7 filtering / credential
/// injection — a route entry here would be a bypass of that protection).
fn merge_no_proxy_hosts(
    smart_no_proxy_hosts: &[String],
    profile_no_proxy: &[String],
    route_hosts: &std::collections::HashSet<String>,
) -> Vec<String> {
    let mut merged = Vec::new();
    for entry in smart_no_proxy_hosts {
        if no_proxy_entry_matches_any_route(entry, route_hosts) {
            debug!(
                "Skipping smart no_proxy entry {:?}: it matches a proxy route upstream",
                entry
            );
            continue;
        }
        push_no_proxy_entry(&mut merged, entry);
    }

    for entry in profile_no_proxy {
        if no_proxy_entry_matches_any_route(entry, route_hosts) {
            debug!(
                "Skipping no_proxy entry {:?}: it matches a proxy route upstream",
                entry
            );
            continue;
        }
        push_no_proxy_entry(&mut merged, entry);
    }

    merged
}

/// Canonical-form counterpart to `merge_no_proxy_hosts`, feeding
/// `NONO_NO_PROXY`.
fn merge_canonical_no_proxy_hosts(
    smart_no_proxy_hosts: &[String],
    profile_no_proxy: &[String],
    route_hosts: &std::collections::HashSet<String>,
) -> Vec<String> {
    let mut merged = Vec::new();
    for entry in smart_no_proxy_hosts {
        if no_proxy_entry_matches_any_route(entry, route_hosts) {
            continue;
        }
        push_canonical_no_proxy_entry(&mut merged, entry);
    }

    for entry in profile_no_proxy {
        if no_proxy_entry_matches_any_route(entry, route_hosts) {
            continue;
        }
        push_canonical_no_proxy_entry(&mut merged, entry);
    }

    merged
}

/// Reject `require_auth = false` paired with a non-loopback `bind_addr`.
///
/// WR-04 / defense in depth. `nono proxy`'s CLI guard already refuses
/// `--no-auth` with a non-loopback `--listen`, but that guard is one caller
/// away from the enforcement boundary. `ProxyConfig` is `Deserialize`
/// (`require_auth` via `default_require_auth`, `strict_connect_auth` via
/// `#[serde(default)]`), so *any* config deserialization — and any external
/// embedder of the published `nono-proxy` crate — could previously stand up
/// an unauthenticated proxy reachable from other hosts, with
/// credential-injection routes attached. The invariant belongs where it is
/// enforced, not only where it is currently configured.
#[must_use = "auth/bind pairing validation result must be handled"]
fn validate_auth_bind_pairing(config: &ProxyConfig) -> Result<()> {
    if !config.require_auth && !config.bind_addr.is_loopback() {
        return Err(ProxyError::Config(format!(
            "require_auth=false requires a loopback bind_addr (got {}); refusing to start \
             an open proxy reachable from other hosts",
            config.bind_addr
        )));
    }
    Ok(())
}

/// Validate `config.no_proxy` before any `ProxyHandle` is constructed:
/// every entry must be a well-formed host pattern (D-06
/// `validate_no_proxy_entry`) and must not overlap `allowed_hosts` (a
/// no_proxy entry overlapping an allowed host would let a client silently
/// skip the proxy filter for traffic the operator explicitly allowlisted).
#[must_use = "no_proxy proxy config validation result must be handled"]
fn validate_no_proxy_config(config: &ProxyConfig) -> Result<()> {
    for entry in &config.no_proxy {
        crate::config::validate_no_proxy_entry(entry).map_err(|err| match err {
            ProxyError::Config(message) => {
                ProxyError::Config(format!("invalid no_proxy entry '{entry}': {message}"))
            }
            other => other,
        })?;
    }
    validate_no_proxy_allowed_host_conflicts(&config.no_proxy, &config.allowed_hosts)
}

/// Reject any `no_proxy` entry that overlaps a configured route upstream:
/// route traffic must go through the proxy for L7 filtering and/or
/// credential injection, so bypassing it is never valid regardless of what
/// the operator intended.
#[must_use = "no_proxy route conflict validation result must be handled"]
fn validate_no_proxy_route_conflicts(
    no_proxy: &[String],
    route_hosts: &std::collections::HashSet<String>,
) -> Result<()> {
    for no_proxy_entry in no_proxy {
        for route_host in route_hosts {
            if no_proxy_entry_matches_route(no_proxy_entry, route_host) {
                return Err(ProxyError::Config(format!(
                    "no_proxy entry '{no_proxy_entry}' conflicts with route upstream '{route_host}': configured route traffic must go through the proxy, not bypass it"
                )));
            }
        }
    }
    Ok(())
}

/// Reject any `no_proxy` entry that overlaps an `allowed_hosts` entry (D-06):
/// without this guard a `no_proxy` value could silently defeat the
/// allow_domain filter, which is exactly the security regression D-06 exists
/// to prevent.
#[must_use = "no_proxy allowed_host conflict validation result must be handled"]
fn validate_no_proxy_allowed_host_conflicts(
    no_proxy: &[String],
    allowed_hosts: &[String],
) -> Result<()> {
    for no_proxy_entry in no_proxy {
        for allowed_host in allowed_hosts {
            if crate::config::no_proxy_entry_overlaps_host_pattern(no_proxy_entry, allowed_host) {
                return Err(ProxyError::Config(format!(
                    "no_proxy entry '{no_proxy_entry}' conflicts with allowed_host '{allowed_host}': proxy-allowed traffic must go through the proxy filter, not bypass it"
                )));
            }
        }
    }
    Ok(())
}

fn no_proxy_entry_matches_any_route(
    entry: &str,
    route_hosts: &std::collections::HashSet<String>,
) -> bool {
    route_hosts
        .iter()
        .any(|route_host| no_proxy_entry_matches_route(entry, route_host))
}

fn no_proxy_entry_matches_route(entry: &str, route_host_port: &str) -> bool {
    let Some(route_host) = route_host_from_host_port(route_host_port) else {
        return true;
    };
    crate::config::no_proxy_entry_overlaps_host_pattern(entry, route_host)
}

/// Extract the host portion from a pre-normalised `host:port` string
/// (`route_store.route_upstream_hosts()` output). Returns `None` on a
/// malformed `host:port` — callers treat that as "matches everything" (fail
/// closed: an unparseable route host must not be silently excluded from
/// route-conflict protection).
fn route_host_from_host_port(route_host_port: &str) -> Option<&str> {
    if let Some(rest) = route_host_port.strip_prefix('[') {
        let end = rest.find(']')?;
        let host_end = end.checked_add(2)?;
        let port = route_host_port[host_end..].strip_prefix(':')?;
        if port.parse::<u16>().is_err() {
            return None;
        }
        return Some(&route_host_port[..host_end]);
    }

    let (host, port) = route_host_port.rsplit_once(':')?;
    if host.is_empty() || host.contains(':') || port.parse::<u16>().is_err() {
        return None;
    }
    Some(host)
}

/// Shared state for the proxy server.
struct ProxyState {
    filter: ProxyFilter,
    session_token: Zeroizing<String>,
    /// Route-level configuration (upstream, L7 filtering, custom TLS CA) for all routes.
    route_store: RouteStore,
    /// Credential-specific configuration (inject mode, headers, secrets) for routes with credentials.
    credential_store: CredentialStore,
    config: ProxyConfig,
    /// Shared TLS connector for upstream connections (reverse proxy mode).
    /// Created once at startup to avoid rebuilding the root cert store per request.
    tls_connector: tokio_rustls::TlsConnector,
    /// Default TLS client configuration backing `tls_connector`.
    /// Stored separately so `UpstreamPool` can create per-route clients keyed
    /// by `Arc<ClientConfig>` pointer identity.
    /// Upstream cdeeb5b9 (#983): pool infrastructure absorbed.
    default_tls_config: Arc<rustls::ClientConfig>,
    /// HTTP connection pool for upstream requests (HTTP/1.1 keep-alive + optional HTTP/2).
    /// Upstream cdeeb5b9 (#983): pool infrastructure absorbed; direct-TLS path retained.
    upstream_pool: crate::pool::UpstreamPool,
    /// Active connection count for connection limiting.
    active_connections: AtomicUsize,
    /// Shared network audit log for this proxy session.
    audit_log: Option<audit::SharedAuditLog>,
    /// In-memory, session-scoped OAuth-capture phantom store (SEC-02,
    /// D-01r/D-08). Always present (no `Option`) — an empty store costs
    /// nothing when no route declares `capture`. Shared by every
    /// capture-declared reverse-proxy relay site via `ReverseProxyCtx`.
    capture_store: crate::capture::CapturePhantomStore,
    /// Per-route rate limiter built from `ProxyConfig::route_rate_limits`
    /// (Phase 122 NETH-05, #1428). Empty = no route limited.
    rate_limiter: crate::rate_limit::RouteRateLimiter,
    /// Matcher for hosts that bypass the external proxy and route direct.
    /// Built once at startup from `ExternalProxyConfig.bypass_hosts`.
    bypass_matcher: external::BypassMatcher,
    /// Actual bound port (OS-assigned when `config.bind_port` is 0), i.e.
    /// `ProxyHandle.port`'s server-side twin. Used by `handle_forward_http`
    /// to detect requests whose absolute-form target is the proxy's own
    /// bound port on a loopback host (a self-request — e.g. an SDK base URL
    /// like `OPENAI_BASE_URL=http://127.0.0.1:{port}/openai` sent through an
    /// `HTTP_PROXY`-aware client). Matches upstream `c831dade`'s
    /// `ProxyState.bound_port` field (113-RESEARCH.md's Symbol-Level
    /// Disposition Table); this fork's self-request handling is
    /// observability-only (see the call site) rather than upstream's
    /// re-route-to-`handle_reverse_proxy` behavior, since this fork has no
    /// `ReverseProxyCtx.approval_backends`/`credential_capture_backend`
    /// fields for that call shape to build against.
    bound_port: u16,
    /// Test-only override of the header-read deadline in milliseconds
    /// (A-WR-04). Production always uses `reverse::REQUEST_READ_TIMEOUT`.
    #[cfg(test)]
    header_read_timeout_ms: std::sync::atomic::AtomicU64,
    /// Test-only override of [`FORWARD_UPSTREAM_IDLE_TIMEOUT`] in
    /// milliseconds (R2-A-WR-05). Never reachable from production config.
    #[cfg(test)]
    forward_idle_timeout_ms: std::sync::atomic::AtomicU64,
    /// Test-only override of [`FORWARD_RESPONSE_DEADLINE`] in milliseconds
    /// (R2-A-WR-05). Never reachable from production config.
    #[cfg(test)]
    forward_deadline_ms: std::sync::atomic::AtomicU64,
}

impl ProxyState {
    /// Deadline for reading one request's line and header block (A-WR-04).
    fn header_read_timeout(&self) -> std::time::Duration {
        #[cfg(test)]
        {
            std::time::Duration::from_millis(self.header_read_timeout_ms.load(Ordering::SeqCst))
        }
        #[cfg(not(test))]
        {
            reverse::REQUEST_READ_TIMEOUT
        }
    }

    /// Idle bound for each forward-path upstream read (R2-A-WR-05).
    fn forward_idle_timeout(&self) -> std::time::Duration {
        #[cfg(test)]
        {
            test_override_duration(self.forward_idle_timeout_ms.load(Ordering::SeqCst))
        }
        #[cfg(not(test))]
        {
            FORWARD_UPSTREAM_IDLE_TIMEOUT
        }
    }

    /// Overall bound for the forward-path response relay (R2-A-WR-05).
    fn forward_response_deadline(&self) -> std::time::Duration {
        #[cfg(test)]
        {
            test_override_duration(self.forward_deadline_ms.load(Ordering::SeqCst))
        }
        #[cfg(not(test))]
        {
            FORWARD_RESPONSE_DEADLINE
        }
    }
}

/// Test-only: read back a forward timeout override. `u64::MAX` is what
/// `set_forward_timeouts_for_test` stores for a duration it cannot express
/// in milliseconds, so it reads back as `Duration::MAX` (R4-A-IN-04): a
/// `Duration::MAX` override must reach the `checked_add` refusal instead of
/// silently becoming a far but representable bound.
#[cfg(test)]
fn test_override_duration(ms: u64) -> std::time::Duration {
    if ms == u64::MAX {
        std::time::Duration::MAX
    } else {
        std::time::Duration::from_millis(ms)
    }
}

/// Longest the forward path waits for the upstream to send the next chunk of
/// a response (R2-A-WR-05). Matches `reverse::REQUEST_READ_TIMEOUT`.
const FORWARD_UPSTREAM_IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Longest the forward path keeps one response relay alive overall
/// (R2-A-WR-05), so a trickling upstream cannot pin a connection slot.
const FORWARD_RESPONSE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(300);

/// Bound on writing a 502 to the client after the upstream request was not
/// written, on both the forward path (R4-A-WR-01) and the reverse path
/// (`reverse::deny_upstream_write`, R5-A-IN-01), so a client that never reads
/// cannot pin the task on the denial itself. The denial is audited before
/// the write.
pub(crate) const DENY_WRITE_BOUND: std::time::Duration = std::time::Duration::from_secs(5);

/// Fixed audit reason when the forward relay deadline cannot be represented
/// as an `Instant` (R4-A-IN-04). Reachable only through the test override.
const FORWARD_DEADLINE_OUT_OF_RANGE_REASON: &str = "forward response deadline out of range";

/// Start the proxy server.
///
/// Binds to `config.bind_addr:config.bind_port` (port 0 = OS-assigned),
/// generates a session token, and begins accepting connections.
///
/// Returns a `ProxyHandle` with the assigned port and session token.
/// The server runs until the handle is dropped or `shutdown()` is called.
pub async fn start(config: ProxyConfig) -> Result<ProxyHandle> {
    start_inner(config, None).await
}

/// Shared start path. `session` is `Some` only for
/// [`crate::session_route::start_with_session_routes`].
pub(crate) async fn start_inner(
    config: ProxyConfig,
    session: Option<crate::session_route::SessionSetup>,
) -> Result<ProxyHandle> {
    // WR-04: an unauthenticated proxy must never be reachable from another
    // host. Checked first, before anything is bound.
    validate_auth_bind_pairing(&config)?;

    // D-06: validate config.no_proxy (grammar + allowed_hosts overlap)
    // before doing any other startup work — an invalid or bypass-widening
    // no_proxy list must fail the whole proxy, not just be silently dropped
    // or partially applied.
    validate_no_proxy_config(&config)?;

    // Phase 122 NETH-05 (D-14): a bad rate-limit config fails start closed.
    crate::config::validate_route_rate_limits(&config)?;

    // Generate session token
    let session_token = token::generate_session_token()?;

    // Bind listener
    let bind_addr = SocketAddr::new(config.bind_addr, config.bind_port);
    let listener = TcpListener::bind(bind_addr)
        .await
        .map_err(|e| ProxyError::Bind {
            addr: bind_addr.to_string(),
            source: e,
        })?;

    let local_addr = listener.local_addr().map_err(|e| ProxyError::Bind {
        addr: bind_addr.to_string(),
        source: e,
    })?;
    let port = local_addr.port();

    info!("Proxy server listening on {}", local_addr);

    // Load route-level configuration (upstream, L7 filtering, custom TLS CA)
    // for ALL routes, regardless of credential presence. This happens before
    // the no_proxy/route-conflict check below so a route/no_proxy conflict
    // fails configuration instead of being silently omitted.
    let mut route_store = if config.routes.is_empty() {
        RouteStore::empty()
    } else {
        RouteStore::load(&config.routes).await?
    };
    // Phase 126.1: merge the session's injecting routes (and record their
    // FQDNs for the host-only refusal) before route hosts are computed.
    let mut session_services = Vec::new();
    if let Some(sess) = session.as_ref() {
        sess.install_routes(&mut route_store).await?;
        session_services = sess.services();
    }
    let route_hosts = route_store.route_upstream_hosts();
    validate_no_proxy_route_conflicts(&config.no_proxy, &route_hosts)?;

    // Load credentials for reverse proxy routes (only routes with credential_key)
    let mut credential_store = if config.routes.is_empty() {
        CredentialStore::empty()
    } else {
        CredentialStore::load(&config.routes).await?
    };
    if let Some(sess) = session {
        // R2-B-CR-03 (value half): refuse BEFORE the session key is installed
        // and before the accept loop starts. Only credentials loaded from a
        // source are compared; the agent-key route is added right after.
        sess.refuse_user_key_credentials(&credential_store)?;
        sess.install_credentials(&mut credential_store)?;
    }
    // WR-01: `loaded_prefixes()` now includes routes that declare a direct
    // `route.spiffe` (JWT-SVID) auth source alongside static/AWS/OAuth2
    // credentials — see `CredentialStore::declared_spiffe_routes`'s doc
    // comment. `spiffe_routes` is the distinct subset used only by
    // `route_diagnostics()` to report `"cred: spiffe"` instead of folding
    // it into the generic `"cred: ok"` static-credential status.
    let loaded_routes = credential_store.loaded_prefixes();
    let spiffe_routes = credential_store.declared_spiffe_prefixes().clone();

    // Build filter. Strict mode treats an empty allowlist as deny-all.
    // `with_denied_hosts` layers caller-supplied deny entries (deny_domain,
    // ADR-108) on top — deny is always evaluated before the allowlist and
    // never activates the proxy or widens it on its own.
    // Phase 122 D-06/D-12: last choke point. A malformed entry or a host:port
    // allow entry aborts startup (also reached by callers that bypass the CLI).
    let filter = if config.strict_filter {
        ProxyFilter::try_new_strict(&config.allowed_hosts)?
    } else if config.allowed_hosts.is_empty() {
        ProxyFilter::allow_all()
    } else {
        ProxyFilter::try_new(&config.allowed_hosts)?
    }
    .try_with_denied_hosts(&config.denied_hosts)?;

    // Build shared TLS connector (root cert store is expensive to construct).
    // Use the ring provider explicitly to avoid ambiguity when multiple
    // crypto providers are in the dependency tree.
    //
    // Combines webpki roots with the OS trust store via the shared
    // `route::build_base_root_store()` helper. This replays the security
    // intent of upstream 8ddb143 (TLS trust on corporate networks with
    // MITM inspection) WITHOUT pulling in the tls_intercept module
    // (per D-40-B2 fork-preserve lock; fork has no tls_intercept).
    let root_store = route::build_base_root_store();
    let tls_config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| ProxyError::Config(format!("TLS config error: {}", e)))?
    .with_root_certificates(root_store)
    .with_no_client_auth();
    // Store the Arc<ClientConfig> separately so UpstreamPool can key per-route
    // clients by pointer identity without re-building the root cert store.
    let tls_config_arc: Arc<ClientConfig> = Arc::new(tls_config);
    let tls_connector = tokio_rustls::TlsConnector::from(Arc::clone(&tls_config_arc));
    let upstream_pool =
        crate::pool::UpstreamPool::new(Arc::clone(&tls_config_arc), config.enable_h2);

    // Build bypass matcher from external proxy config (once, not per-request)
    let bypass_matcher = config
        .external_proxy
        .as_ref()
        .map(|ext| external::BypassMatcher::new(&ext.bypass_hosts))
        .unwrap_or_else(|| external::BypassMatcher::new(&[]));

    // Shutdown channel
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let audit_log = config.enable_network_audit.then(audit::new_audit_log);

    // Compute smart NO_PROXY hosts: allowed_hosts that can be reached via
    // direct TCP connections (i.e. their port is in direct_connect_ports).
    // Hosts without a direct TCP grant MUST go through the proxy —
    // adding them to NO_PROXY would cause clients to attempt direct
    // connections that the sandbox (Landlock / Seatbelt) denies.
    //
    // Route upstreams are always excluded so their traffic goes through
    // the proxy for L7 path filtering and/or credential injection.
    //
    // On macOS this MUST be empty regardless: Seatbelt's ProxyOnly mode
    // blocks ALL direct outbound. See #580.
    let smart_no_proxy_hosts: Vec<String> = if cfg!(target_os = "macos") {
        Vec::new()
    } else {
        config
            .allowed_hosts
            .iter()
            .filter_map(|host| {
                let normalised = {
                    let h = host.to_lowercase();
                    if h.starts_with('[') {
                        // IPv6 literal: "[::1]:443" has port, "[::1]" needs default
                        if h.contains("]:") {
                            h
                        } else {
                            format!("{}:443", h)
                        }
                    } else if h.contains(':') {
                        h
                    } else {
                        format!("{}:443", h)
                    }
                };
                // Use is_route_upstream (wildcard-aware) so that wildcard route upstreams
                // like "*.api.example.com:443" correctly exclude matching allowed_hosts.
                // Upstream 08ca19a8 (#1243): updated from HashSet::contains exact match.
                if route_store.is_route_upstream(&normalised) {
                    return None;
                }
                // Only bypass the proxy if the sandbox grants direct
                // TCP on this host's port (via --allow-connect-port).
                let port = normalised
                    .rsplit_once(':')
                    .and_then(|(_, p)| p.parse::<u16>().ok())
                    .unwrap_or(443);
                if config.direct_connect_ports.contains(&port) {
                    smart_no_proxy_entry(host)
                } else {
                    None
                }
            })
            .collect()
    };

    // No credential-loopback-route detection is absorbed in this fork yet
    // (see the ProxyHandle.managed_loopback_upstream doc comment) — always
    // false here.
    let managed_loopback_upstream = false;

    let no_proxy_hosts =
        merge_no_proxy_hosts(&smart_no_proxy_hosts, &config.no_proxy, &route_hosts);
    let canonical_no_proxy_hosts =
        merge_canonical_no_proxy_hosts(&smart_no_proxy_hosts, &config.no_proxy, &route_hosts);

    if !no_proxy_hosts.is_empty() {
        debug!("NO_PROXY bypass hosts: {:?}", no_proxy_hosts);
    }

    let state = Arc::new(ProxyState {
        filter,
        session_token: session_token.clone(),
        route_store,
        credential_store,
        rate_limiter: crate::rate_limit::RouteRateLimiter::new(&config.route_rate_limits),
        config,
        tls_connector,
        default_tls_config: tls_config_arc,
        upstream_pool,
        active_connections: AtomicUsize::new(0),
        audit_log: audit_log.clone(),
        capture_store: crate::capture::CapturePhantomStore::new(),
        bypass_matcher,
        bound_port: port,
        #[cfg(test)]
        header_read_timeout_ms: std::sync::atomic::AtomicU64::new(
            u64::try_from(reverse::REQUEST_READ_TIMEOUT.as_millis()).unwrap_or(u64::MAX),
        ),
        #[cfg(test)]
        forward_idle_timeout_ms: std::sync::atomic::AtomicU64::new(
            u64::try_from(FORWARD_UPSTREAM_IDLE_TIMEOUT.as_millis()).unwrap_or(u64::MAX),
        ),
        #[cfg(test)]
        forward_deadline_ms: std::sync::atomic::AtomicU64::new(
            u64::try_from(FORWARD_RESPONSE_DEADLINE.as_millis()).unwrap_or(u64::MAX),
        ),
    });
    #[cfg(test)]
    let state_weak = Arc::downgrade(&state);

    // Spawn accept loop as a task within the current runtime.
    // The caller MUST ensure this runtime is being driven (e.g., via
    // a dedicated thread calling block_on or a multi-thread runtime).
    tokio::spawn(accept_loop(listener, state, shutdown_rx));

    Ok(ProxyHandle {
        port,
        token: session_token,
        audit_log,
        shutdown_tx,
        loaded_routes,
        spiffe_routes,
        no_proxy_hosts,
        managed_loopback_upstream,
        canonical_no_proxy_hosts,
        diagnostics: vec![],
        session_services,
        #[cfg(test)]
        state_weak,
    })
}

/// Pause after a failed `accept()` (R4-A-IN-02). `EMFILE`/`ENFILE` leave the
/// listener readable, so without a pause the loop would spin at full CPU.
const ACCEPT_ERROR_BACKOFF: std::time::Duration = std::time::Duration::from_millis(100);

/// At most one accept-error warning per interval; the rest are counted and
/// reported in the next warning (R4-A-IN-02), so a persistent error cannot
/// flood the log (or an on-disk `--log-file`).
const ACCEPT_ERROR_LOG_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);

/// Rate limiter for the accept-error warning.
#[derive(Default)]
struct AcceptErrorLog {
    last_warn: Option<tokio::time::Instant>,
    suppressed: u64,
}

impl AcceptErrorLog {
    /// Record one accept error at `now`. Returns `Some(suppressed)` when a
    /// warning is due (with the count suppressed since the last one), `None`
    /// when this error is only counted.
    fn record(&mut self, now: tokio::time::Instant) -> Option<u64> {
        let due = self
            .last_warn
            .is_none_or(|t| now.saturating_duration_since(t) >= ACCEPT_ERROR_LOG_INTERVAL);
        if due {
            self.last_warn = Some(now);
            Some(std::mem::take(&mut self.suppressed))
        } else {
            self.suppressed = self.suppressed.saturating_add(1);
            None
        }
    }
}

/// One `active_connections` slot, released when the guard drops (R4-A-IN-03),
/// so a connection task that panics cannot leak it. The guard owns the
/// task's `Arc<ProxyState>`, which satisfies `tokio::spawn`'s `'static`.
struct ConnectionSlot(Arc<ProxyState>);

impl ConnectionSlot {
    /// Take a slot: the increment and the guard are created together.
    fn acquire(state: Arc<ProxyState>) -> Self {
        state.active_connections.fetch_add(1, Ordering::Relaxed);
        ConnectionSlot(state)
    }

    fn state(&self) -> &Arc<ProxyState> {
        &self.0
    }
}

impl Drop for ConnectionSlot {
    fn drop(&mut self) {
        self.0.active_connections.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Accept loop: listen for connections until shutdown.
async fn accept_loop(
    listener: TcpListener,
    state: Arc<ProxyState>,
    shutdown_rx: watch::Receiver<bool>,
) {
    let listener = &listener;
    let conn_rx = shutdown_rx.clone();
    run_accept_loop(
        move || listener.accept(),
        |stream, addr| spawn_connection(stream, addr, &state, &conn_rx),
        shutdown_rx,
    )
    .await;
}

/// The accept loop over an injected `accept` (the test seam for R4-A-IN-02).
/// Every accepted connection goes to `on_accept`. After an accept error the
/// loop waits [`ACCEPT_ERROR_BACKOFF`] (or until shutdown) before accepting
/// again, and warns at most once per [`ACCEPT_ERROR_LOG_INTERVAL`].
async fn run_accept_loop<A, F, S, H>(
    mut accept: A,
    mut on_accept: H,
    mut shutdown_rx: watch::Receiver<bool>,
) where
    A: FnMut() -> F,
    F: std::future::Future<Output = std::io::Result<(S, std::net::SocketAddr)>>,
    H: FnMut(S, std::net::SocketAddr),
{
    let mut errors = AcceptErrorLog::default();
    loop {
        tokio::select! {
            result = accept() => {
                match result {
                    Ok((stream, addr)) => on_accept(stream, addr),
                    Err(e) => {
                        if let Some(suppressed) = errors.record(tokio::time::Instant::now()) {
                            warn!(
                                "Accept error: {} ({} similar errors suppressed)",
                                e, suppressed
                            );
                        }
                        tokio::select! {
                            () = tokio::time::sleep(ACCEPT_ERROR_BACKOFF) => {}
                            () = wait_for_shutdown(&mut shutdown_rx) => {
                                info!("Proxy server shutting down");
                                return;
                            }
                        }
                    }
                }
            }
            () = wait_for_shutdown(&mut shutdown_rx) => {
                info!("Proxy server shutting down");
                return;
            }
        }
    }
}

/// Enforce the connection limit and spawn the task serving one accepted
/// connection with [`handle_connection`]. The task holds a
/// [`ConnectionSlot`] for its whole life.
fn spawn_connection(
    stream: tokio::net::TcpStream,
    addr: std::net::SocketAddr,
    state: &Arc<ProxyState>,
    shutdown_rx: &watch::Receiver<bool>,
) {
    spawn_connection_with(stream, addr, state, shutdown_rx, |s, st| async move {
        handle_connection(s, &st).await
    });
}

/// [`spawn_connection`] over an injected `handler` (the test seam for
/// R5-A-IN-03: a test drives this exact function with a handler that
/// panics). The limit check and the slot acquire run here on the accept
/// task; the slot is moved into the spawned future, so it is released when
/// that future is dropped: on return, on shutdown cancellation, or on a
/// panic.
fn spawn_connection_with<H, Fut>(
    stream: tokio::net::TcpStream,
    addr: std::net::SocketAddr,
    state: &Arc<ProxyState>,
    shutdown_rx: &watch::Receiver<bool>,
    handler: H,
) where
    H: FnOnce(tokio::net::TcpStream, Arc<ProxyState>) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<()>> + Send + 'static,
{
    // Connection limit enforcement
    let max = state.config.max_connections;
    if max > 0 {
        let current = state.active_connections.load(Ordering::Relaxed);
        if current >= max {
            warn!(
                "Connection limit reached ({}/{}), rejecting {}",
                current, max, addr
            );
            // Drop the stream (connection refused)
            drop(stream);
            return;
        }
    }
    let slot = ConnectionSlot::acquire(Arc::clone(state));

    debug!("Accepted connection from {}", addr);
    let mut conn_shutdown = shutdown_rx.clone();
    tokio::spawn(async move {
        // Shutdown cancels this connection on whatever path it is on
        // (tunnel, relay, session route): the losing future is dropped,
        // which closes its sockets; dropping `slot` then releases the slot
        // and this task's `Arc<ProxyState>`, also on a panic (the handler is
        // called inside the task, so a panic while it builds its future is
        // covered too).
        tokio::select! {
            result = handler(stream, Arc::clone(slot.state())) => {
                if let Err(e) = result {
                    debug!("Connection handler error: {}", e);
                }
            }
            () = wait_for_shutdown(&mut conn_shutdown) => {
                debug!("Connection cancelled by proxy shutdown");
            }
        }
        drop(slot);
    });
}

/// Resolve when shutdown is signalled: the value is `true`, or the sender is
/// gone (a dropped `ProxyHandle` is a shutdown). A closed channel must never
/// be treated as "keep serving": `changed()` then resolves immediately with
/// `Err` on every poll and the caller would spin.
async fn wait_for_shutdown(rx: &mut watch::Receiver<bool>) {
    loop {
        if *rx.borrow_and_update() {
            return;
        }
        if rx.changed().await.is_err() {
            return;
        }
    }
}

/// Audit category and reason for a session-gate denial (Phase 126.1 D-02,
/// A-IN-03). Only called when `m.denies()`: `Injected` is a session bypass
/// attempt; `Unparseable` is a malformed host that names no injected service,
/// so it is recorded as a plain host denial. Neither carries the raw host.
fn session_gate_denial(
    m: route::SessionHostMatch,
) -> (nono::undo::NetworkAuditDenialCategory, &'static str) {
    match m {
        route::SessionHostMatch::Injected => (
            nono::undo::NetworkAuditDenialCategory::SessionInjectedHostBypass,
            "session-injected service host: reachable only through its injecting route",
        ),
        route::SessionHostMatch::Unparseable | route::SessionHostMatch::NotInjected => (
            nono::undo::NetworkAuditDenialCategory::HostDenied,
            "malformed host in an agent session: cannot be proven not to be an injected service",
        ),
    }
}

/// Host part of a CONNECT authority (`host`, `host:port`, `[v6]`, `[v6]:port`),
/// split the same way `connect::parse_connect_target` does (last `:`), with
/// bracketed IPv6 kept whole. Anything odd is returned as-is so the caller's
/// normaliser rejects it rather than this function guessing.
fn connect_authority_host(authority: &str) -> &str {
    if authority.starts_with('[') {
        return match authority.find(']') {
            Some(i) => &authority[..=i],
            None => authority,
        };
    }
    authority
        .rsplit_once(':')
        .map(|(h, _)| h)
        .unwrap_or(authority)
}

/// Parse host and port from a non-CONNECT request line's absolute-form
/// target (e.g. `GET http://host:port/path HTTP/1.1`).
///
/// Ported from upstream `726ac1f1` (#1335). Not previously present in this
/// fork's `server.rs` (verified absent before this plan — no prior caller
/// needed it, since absolute-form requests fell through to a flat 400).
/// Used by `handle_forward_http` to resolve the target for both the
/// host-filter check and audit records.
fn parse_non_connect_target(line: &str) -> Result<(String, u16)> {
    let mut parts = line.split_whitespace();
    let _method = parts.next();
    let url = parts
        .next()
        .ok_or_else(|| ProxyError::HttpParse("malformed request line".to_string()))?;
    // Client URLs routinely carry userinfo or API keys in the query, so the
    // URL itself is never echoed into the error.
    let parsed = Url::parse(url)
        .map_err(|e| ProxyError::HttpParse(format!("invalid URL in request: {}", e)))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| ProxyError::HttpParse("no host in URL".to_string()))?
        .to_string();
    let port = parsed.port_or_known_default().unwrap_or(80);
    Ok((host, port))
}

/// Request-target form of a non-CONNECT proxy request line, used to
/// discriminate forward-proxy (absolute-form) requests from reverse-proxy
/// (origin-form) ones.
///
/// A forward-proxy client (one honoring `HTTP_PROXY`) sends the *absolute*
/// URL in the request line: `GET http://example.com/path HTTP/1.1`. A
/// reverse-proxy client sends *origin-form*: `GET /service/path HTTP/1.1`.
/// Discriminating on the target's form (not the method) is what lets nono
/// act as a drop-in `HTTP_PROXY` target without disturbing the existing
/// origin-form reverse-proxy routing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RequestTargetForm {
    /// Absolute-form `http://…` — plain HTTP forward proxy.
    AbsoluteHttp,
    /// Absolute-form `https://…` — must be tunneled via CONNECT, not forwarded.
    AbsoluteHttps,
    /// Origin-form (`/path`) or anything else — reverse-proxy / inline path.
    Origin,
}

/// Classify the request-target of a non-CONNECT request line.
///
/// Only the scheme prefix of the request target is inspected. The check is
/// ASCII-case-insensitive per RFC 3986 (schemes are case-insensitive) and
/// deliberately conservative: anything that is not an `http://` or `https://`
/// absolute URL is treated as origin-form so existing reverse-proxy and
/// inline flows are completely unaffected.
fn classify_request_target(line: &str) -> RequestTargetForm {
    // Request line: METHOD SP request-target SP HTTP-version
    let Some(target) = line.split_whitespace().nth(1) else {
        return RequestTargetForm::Origin;
    };
    // Case-insensitive scheme match without allocating a lowercase copy of
    // the whole (possibly long) URL.
    let lower_starts_with = |s: &str, prefix: &str| {
        s.len() >= prefix.len()
            && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
    };
    if lower_starts_with(target, "http://") {
        RequestTargetForm::AbsoluteHttp
    } else if lower_starts_with(target, "https://") {
        RequestTargetForm::AbsoluteHttps
    } else {
        RequestTargetForm::Origin
    }
}

/// Rewrite an absolute-form request line into origin-form for forwarding.
///
/// `GET http://host/p?q HTTP/1.1` -> `GET /p?q HTTP/1.1`
/// `GET http://host HTTP/1.1`     -> `GET /`      (empty path becomes `/`)
///
/// The method and HTTP-version tokens are preserved verbatim. Returns the
/// rewritten first line (with trailing CRLF) so it can be prepended to the
/// forwarded header block.
fn rewrite_absolute_to_origin_form(line: &str) -> Result<String> {
    let mut parts = line.split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| ProxyError::HttpParse("malformed request line".to_string()))?;
    let target = parts
        .next()
        .ok_or_else(|| ProxyError::HttpParse("malformed request line".to_string()))?;
    // Preserve the version if present; default to HTTP/1.1 otherwise.
    let version = parts.next().unwrap_or("HTTP/1.1");

    let parsed = Url::parse(target)
        .map_err(|e| ProxyError::HttpParse(format!("invalid URL in request: {}", e)))?;

    let mut origin = parsed.path().to_string();
    if origin.is_empty() {
        origin.push('/');
    }
    if let Some(query) = parsed.query() {
        origin.push('?');
        origin.push_str(query);
    }

    // Defence in depth: the method/version tokens come from the client's
    // request line and are echoed into the forwarded request line, which is
    // itself a protocol-formatting boundary. `Url` already rejects control
    // characters in the target, but strip CR/LF from the surrounding tokens
    // so a crafted method/version can never split the forwarded request.
    let sanitise = |s: &str| s.replace(['\r', '\n'], "");
    Ok(format!(
        "{} {} {}\r\n",
        sanitise(method),
        origin,
        sanitise(version)
    ))
}

/// Rebuild the forward-path header block from the strictly parsed
/// [`RequestHeaders`] (A-CR-01): every field is re-emitted as
/// `name: value\r\n`, never copied from a raw client line.
///
/// Dropped:
/// - `Proxy-Authorization` (carries the session token) and
///   `Proxy-Connection` (client<->proxy hop only);
/// - every [`reverse::HOP_BY_HOP_HEADER_NAMES`] header (the same list the
///   reverse path uses) and every header the client named in its
///   `Connection` header (RFC 9110 7.6.1), since they describe the
///   client<->proxy hop only (R2-A-WR-05);
/// - `Content-Length`: the caller appends the proxy's own length of the
///   body it actually read;
/// - `Transfer-Encoding` (refused at parse time; listed for defence in
///   depth).
///
/// `Host` is ALWAYS written by the proxy, first, from `authority` (the value
/// the caller pinned against the request-target), and the client's own
/// `Host` is always dropped. A `Connection: host` nomination, an absent Host
/// or any other spelling therefore cannot remove or replace it (R3-A-WR-01).
/// Nominated names are only ever dropped from the client's set (shared
/// [`http_headers::connection_nominated_names`]); the proxy-written `Host`
/// and `Connection: close` are emitted outside that filter, so a nomination
/// cannot reach them.
/// A single `Connection: close` is appended so the upstream ends the
/// exchange instead of holding the connection open.
fn forward_headers(headers: &RequestHeaders, authority: &str) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"Host: ");
    out.extend_from_slice(authority.as_bytes());
    out.extend_from_slice(b"\r\n");
    let nominated = http_headers::connection_nominated_names(headers);
    for field in headers.iter() {
        let name = field.name_lower();
        if matches!(
            name,
            "host"
                | "proxy-authorization"
                | "proxy-connection"
                | "content-length"
                | "transfer-encoding"
        ) || reverse::HOP_BY_HOP_HEADER_NAMES.contains(&name)
            || nominated.iter().any(|n| n == name)
        {
            continue;
        }
        out.extend_from_slice(field.name().as_bytes());
        out.extend_from_slice(b": ");
        out.extend_from_slice(field.value().as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"Connection: close\r\n");
    out
}

/// Whether a forward-path `Host` header value names the same origin as the
/// absolute-form request-target (`uri_host` from `Url::host_str`,
/// `uri_port` with the scheme default already applied).
///
/// Hosts are compared after `nono::net_filter::normalize_host` (case,
/// trailing dot, IDNA, numeric IPv4 spellings); a missing Host port means
/// 80 (this path is `http://` only). Anything un-normalisable or with a
/// non-digit / out-of-range port does not match (fail closed).
fn forward_host_matches_authority(host_value: &str, uri_host: &str, uri_port: u16) -> bool {
    fn port_of(digits: &str) -> Option<u16> {
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        digits.parse::<u16>().ok()
    }
    let (host, port) = if let Some(rest) = host_value.strip_prefix('[') {
        let Some((inner, after)) = rest.split_once(']') else {
            return false;
        };
        let port = if after.is_empty() {
            80
        } else {
            match after.strip_prefix(':').and_then(port_of) {
                Some(p) => p,
                None => return false,
            }
        };
        (format!("[{inner}]"), port)
    } else {
        match host_value.rsplit_once(':') {
            Some((h, p)) => match port_of(p) {
                Some(port) => (h.to_string(), port),
                None => return false,
            },
            None => (host_value.to_string(), 80),
        }
    };
    match (
        nono::net_filter::normalize_host(&host),
        nono::net_filter::normalize_host(uri_host),
    ) {
        (Ok(a), Ok(b)) => a == b && port == uri_port,
        _ => false,
    }
}

/// Handle an absolute-form `http://` forward-proxy request.
///
/// This is the plain-HTTP counterpart to the CONNECT tunnel: a client that
/// honors `HTTP_PROXY` sends `GET http://host/path HTTP/1.1` for cleartext
/// HTTP, and nono forwards it after applying the same trust boundary the
/// tunnel path uses (session-token auth + host filter).
///
/// Steps:
/// 1. Enforce `Proxy-Authorization` (same session-token gate as CONNECT /
///    reverse). On failure: 407 + audit denial, matching the reverse path's
///    no-credential branch.
/// 2. Parse host+port from the absolute URL and run the host filter. On deny:
///    403 + `HostDenied` audit event, mirroring the no-routes inline `else`.
/// 3. Rewrite the request line to origin-form and strip hop-by-hop proxy
///    headers, then forward directly to the DNS-rebinding-safe resolved
///    addresses `check_host` already returned.
///
/// SAFETY / SECURITY: this path intentionally does NOT restrict itself to
/// loopback-only upstreams. Upstream nono (`726ac1f1`) documents this as not
/// calling a `validate_http_upstream_target` loopback-only guard; this fork's
/// `reverse.rs` has no function by that name (the reverse-proxy path here
/// accepts any route-configured upstream without a loopback restriction), but
/// the underlying rationale still applies and is preserved: a general forward
/// proxy exists precisely to reach arbitrary ALLOWED `http://` hosts on
/// behalf of the agent, unlike a reverse-proxy route (operator-configured,
/// where an accidental non-local plain-HTTP upstream would be a
/// credential-leak footgun). Here the host filter (`check_host`) is the
/// sufficient and authoritative trust boundary: it applies the allowlist and
/// the cloud-metadata / link-local SSRF guards, and returns the exact
/// resolved addresses this function then connects to. Do NOT add a
/// loopback-only restriction to this path — that would defeat its purpose.
async fn handle_forward_http(
    first_line: &str,
    stream: &mut tokio::net::TcpStream,
    headers: &RequestHeaders,
    buffered: &[u8],
    state: &ProxyState,
) -> Result<()> {
    // 1. Proxy-Authorization gate — identical to the reverse-proxy
    //    no-credential branch: 407 on missing/invalid auth, with an audit
    //    denial recording the authentication failure. No auth bypass.
    //
    //    WR-13: gated on `require_auth`, matching every other request path in
    //    `handle_connection` (external chain, external bypass, both CONNECT
    //    arms, reverse proxy) and matching what `--no-auth` and
    //    `ProxyConfig.require_auth` both document — "every request on the
    //    bind address is accepted without validating the session token".
    //    Validating unconditionally here made that documentation false for
    //    absolute-form `http://` requests only. The old behaviour failed
    //    closed, so this was never an exploit, but one path silently
    //    disagreeing with five others invites a future "fix" that deletes the
    //    check outright without noticing it is load-bearing whenever
    //    `require_auth` is true. `require_auth = false` is itself constrained
    //    to loopback bind addresses, so this path is never reachable from
    //    another host unauthenticated.
    if state.config.require_auth {
        if let Err(e) = token::validate_proxy_auth(headers, &state.session_token) {
            // Parse the target host for the audit record where possible; fall
            // back to a placeholder so a malformed line still audits.
            let (host, port) =
                parse_non_connect_target(first_line).unwrap_or_else(|_| ("unknown".to_string(), 0));
            audit::log_denied(
                state.audit_log.as_ref(),
                audit::ProxyMode::Reverse,
                nono::undo::NetworkAuditDenialCategory::AuthenticationFailed,
                &audit::EventContext {
                    auth_mechanism: Some(nono::undo::NetworkAuditAuthMechanism::ProxyAuthorization),
                    auth_outcome: Some(nono::undo::NetworkAuditAuthOutcome::Failed),
                    ..audit::EventContext::default()
                },
                &host,
                port,
                &e.to_string(),
            );
            let response = "HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"nono\"\r\nContent-Length: 0\r\n\r\n";
            stream.write_all(response.as_bytes()).await?;
            return Ok(());
        }
    }

    // 2. Parse host+port and run the host filter (DNS resolution + SSRF guard).
    let (host, port) = parse_non_connect_target(first_line)?;

    // D-03 (113-CONTEXT.md): this forward-HTTP path has no SPIFFE
    // implementation of its own — the fork carries no `tls_intercept`
    // module (D-01), so there is nowhere for a JWT-SVID to be fetched or
    // injected on this code path. A request whose absolute-form target
    // matches a SPIFFE-declared route's upstream must never be silently
    // forwarded unauthenticated here, since that would bypass the route's
    // only auth mechanism entirely. Unconditional — NOT gated on
    // `state.config.require_auth` (mirroring the WR-13 guard's structural
    // shape above but for an orthogonal condition): a SPIFFE-declared
    // route's auth requirement does not depend on whether session-token
    // auth happens to be enabled for this proxy instance.
    let host_port = format!("{}:{}", host, port);

    // Phase 126.1 D-02: an agent session's injected service FQDNs are
    // reachable ONLY through their injecting reverse route. Host-only
    // predicate (any port/case/trailing dot/IDNA spelling), applied here and
    // at the CONNECT gate. Unconditional - not gated on `require_auth`.
    // A-IN-03: three-state; an un-normalisable host is denied too (fail
    // closed) but audited as a generic host denial, not a session bypass.
    let session_match = state.route_store.session_host_match(&host);
    if session_match.denies() {
        warn!("Blocked forward-HTTP request to a session-injected service host");
        let (category, reason) = session_gate_denial(session_match);
        audit::log_denied(
            state.audit_log.as_ref(),
            audit::ProxyMode::Reverse,
            category,
            &audit::EventContext::default(),
            &host,
            port,
            reason,
        );
        let response = "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n";
        stream.write_all(response.as_bytes()).await?;
        return Ok(());
    }

    if state.route_store.spiffe_declared_for_upstream(&host_port) {
        warn!(
            "Blocked forward-HTTP request to SPIFFE-declared route upstream {} — this path has \
             no SPIFFE implementation (D-01); use the reverse-proxy path instead",
            host_port
        );
        audit::log_denied(
            state.audit_log.as_ref(),
            audit::ProxyMode::Reverse,
            nono::undo::NetworkAuditDenialCategory::SpiffeUnsupportedPath,
            &audit::EventContext::default(),
            &host,
            port,
            "SPIFFE-declared route upstream: forward-HTTP path has no SPIFFE implementation",
        );
        let response = "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n";
        stream.write_all(response.as_bytes()).await?;
        return Ok(());
    }

    // D-06 (114-CONTEXT.md): mirrors the SPIFFE guard immediately above —
    // this forward-HTTP path has no buffer-and-rewrite enforcement point of
    // its own (Plans 114-05/114-06 only wire the reverse-proxy relay sites).
    // A request whose absolute-form target matches a capture-declared
    // route's upstream must never be silently forwarded, since the real
    // OAuth token would reach the sandboxed client unrewritten — exactly
    // the WR-13 defect shape (112-REVIEW.md). Unconditional — NOT gated on
    // `state.config.require_auth`, for the same reason as the SPIFFE guard:
    // "this route only makes sense through the reverse-proxy path" does not
    // depend on whether session-token auth happens to be enabled for this
    // proxy instance.
    if state.route_store.capture_declared_for_upstream(&host_port) {
        warn!(
            "Blocked forward-HTTP request to OAuth-capture-declared route upstream {} — this \
             path has no buffer-and-rewrite enforcement point; use the reverse-proxy path instead",
            host_port
        );
        audit::log_denied(
            state.audit_log.as_ref(),
            audit::ProxyMode::Reverse,
            nono::undo::NetworkAuditDenialCategory::CaptureUnsupportedPath,
            &audit::EventContext::default(),
            &host,
            port,
            "OAuth-capture-declared route upstream: forward-HTTP path has no buffer-and-rewrite \
             enforcement point — real token would leak unrewritten",
        );
        let response = "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n";
        stream.write_all(response.as_bytes()).await?;
        return Ok(());
    }

    // Self-request detection: absolute-form URL targeting the proxy's own
    // bound port on a loopback host (e.g. an SDK configured with
    // `OPENAI_BASE_URL=http://127.0.0.1:{proxy_port}/openai` sent via an
    // `HTTP_PROXY`-aware client — matches upstream `c831dade`'s
    // `ProxyState.bound_port` self-request check). Upstream re-routes this
    // case to `handle_reverse_proxy` for credential injection; this fork's
    // `ReverseProxyCtx` has no equivalent call shape to build against
    // out-of-scope for this plan (see `ProxyState.bound_port`'s doc
    // comment), so this is observability-only: the request is logged and
    // still forwarded transparently, unchanged from this function's
    // existing "no credential injection" transparent pass-through contract
    // (T-109-12) — no new denial or re-routing semantics are introduced.
    if port == state.bound_port
        && (host == "127.0.0.1" || host == "localhost" || host == "[::1]" || host == "::1")
    {
        debug!(
            "forward-http: absolute-form request targets the proxy's own bound port ({}) — \
             self-request, forwarding transparently (no route re-routing in this fork)",
            state.bound_port
        );
    }

    // A-CR-01 / A-WR-01 (forward sub-item): the Host header must name the
    // same origin as the absolute-form request-target, so a shared frontend
    // cannot be steered to another virtual host. Refused with 400 before any
    // DNS lookup or upstream connect. An absent Host is added below.
    if let Some(host_value) = headers.get("host") {
        if !forward_host_matches_authority(host_value, &host, port) {
            warn!("Refused forward-HTTP request whose Host differs from the request-target");
            audit::log_denied(
                state.audit_log.as_ref(),
                audit::ProxyMode::Reverse,
                nono::undo::NetworkAuditDenialCategory::MalformedRequest,
                &audit::EventContext::default(),
                &host,
                port,
                "Host header does not match the request-target authority",
            );
            let response =
                "HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            stream.write_all(response.as_bytes()).await?;
            return Ok(());
        }
    }

    let check = state.filter.check_host(&host, port).await?;
    if !check.result.is_allowed() {
        let reason = check.result.reason();
        audit::log_denied(
            state.audit_log.as_ref(),
            audit::ProxyMode::Reverse,
            nono::undo::NetworkAuditDenialCategory::HostDenied,
            &audit::EventContext::default(),
            &host,
            port,
            &reason,
        );
        let sanitised = reason.replace(['\r', '\n'], " ");
        let response = format!("HTTP/1.1 403 Forbidden: {}\r\n\r\n", sanitised);
        stream.write_all(response.as_bytes()).await?;
        return Ok(());
    }

    // 3. Build the origin-form request: rewritten request line + a header
    //    block rebuilt from the parsed fields (A-CR-01), then read the body
    //    honoring the validated Content-Length. The client's Content-Length
    //    is dropped by `forward_headers` and replaced by the proxy's own
    //    length of the body it actually read.
    let origin_line = rewrite_absolute_to_origin_form(first_line)?;
    let inbound_path = origin_line
        .split_whitespace()
        .nth(1)
        .unwrap_or("/")
        .to_string();
    let method = first_line
        .split_whitespace()
        .next()
        .unwrap_or("GET")
        .to_string();

    let authority = if port == 80 {
        host.clone()
    } else {
        format!("{host}:{port}")
    };
    let filtered_headers = forward_headers(headers, &authority);

    let content_length = headers.content_length();
    // A-WR-04: the shared bounded body read (no unbounded read_exact).
    let body = match reverse::read_request_body(
        stream,
        buffered,
        content_length,
        MAX_FORWARD_BODY,
        reverse::REQUEST_READ_TIMEOUT,
    )
    .await?
    {
        reverse::BodyRead::Complete(body) => body,
        reverse::BodyRead::TooLarge => {
            let response = "HTTP/1.1 413 Payload Too Large\r\nContent-Length: 0\r\n\r\n";
            stream.write_all(response.as_bytes()).await?;
            return Ok(());
        }
        reverse::BodyRead::TimedOut => {
            warn!("forward-http request body not received within the read deadline");
            stream
                .write_all(REQUEST_TIMEOUT_RESPONSE.as_bytes())
                .await?;
            return Ok(());
        }
    };

    let mut request_bytes =
        Vec::with_capacity(origin_line.len() + filtered_headers.len() + body.len() + 2);
    request_bytes.extend_from_slice(origin_line.as_bytes());
    request_bytes.extend_from_slice(&filtered_headers);
    if content_length.is_some() {
        request_bytes.extend_from_slice(format!("Content-Length: {}\r\n", body.len()).as_bytes());
    }
    request_bytes.extend_from_slice(b"\r\n");
    if !body.is_empty() {
        request_bytes.extend_from_slice(&body);
    }

    // 4. Connect directly to the resolved addresses (DNS-rebinding-safe) and
    //    forward. Fork scope note: upstream `726ac1f1` additionally chains
    //    through an external/enterprise proxy via a `forward.rs`/
    //    `UpstreamSpec`/`UpstreamStrategy` abstraction this fork does not
    //    have (verified absent — the same class of miss the plan's
    //    execution_notes flagged for `<interfaces>` blocks in this
    //    milestone). External-proxy chaining for this specific forward-http
    //    path is out of scope here; the security-critical part — connecting
    //    only to the DNS-rebinding-safe resolved addresses `check_host`
    //    returned, never re-resolving the hostname — is fully implemented.
    let mut upstream = match reverse::connect_to_resolved(&check.resolved_addrs, &host).await {
        Ok(s) => s,
        Err(e) => {
            warn!("forward-http upstream connection failed: {}", e);
            audit::log_denied(
                state.audit_log.as_ref(),
                audit::ProxyMode::Reverse,
                nono::undo::NetworkAuditDenialCategory::UpstreamConnectFailed,
                &audit::EventContext::default(),
                &host,
                port,
                &e.to_string(),
            );
            let response = "HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n";
            stream.write_all(response.as_bytes()).await?;
            return Ok(());
        }
    };

    // R2-A-WR-05 / R3-A-WR-02: the whole exchange, upstream WRITE included, is
    // bounded by one overall deadline that starts BEFORE the write, and every
    // upstream read by an idle timeout. An origin that accepts and never reads
    // therefore cannot pin this task through a blocked write. No content is
    // logged. R4-A-IN-04: the deadline is computed with `checked_add`; an
    // unrepresentable one is refused (502 + one denial), never a panic.
    let idle = state.forward_idle_timeout();
    let Some(relay_deadline) =
        tokio::time::Instant::now().checked_add(state.forward_response_deadline())
    else {
        drop(upstream);
        return deny_forward_upstream(
            stream,
            state.audit_log.as_ref(),
            &host,
            port,
            FORWARD_DEADLINE_OUT_OF_RANGE_REASON,
        )
        .await;
    };

    // The forward path is transparent pass-through: no managed credential is
    // ever consulted or injected, so the audit record positively asserts
    // managed_credential_active = false (not merely omitted) — this is the
    // T-109-12 mitigation the plan's threat model requires.
    // R6-A-WR-01 / R7-A-WR-01: the record is held by a drop guard built
    // BEFORE the upstream write: a handler cancelled (proxy shutdown) at any
    // await from the first request byte toward the origin onward (the write,
    // an upstream read, a client write) still records the exchange once,
    // with the status seen so far (502 before the first chunk). A failed or
    // timed-out write disarms it before its denial. The deadline refusal
    // above runs before the guard exists and before any byte is written.
    let mut audit_guard = reverse::AuditOnDrop::new(|status_code| {
        audit::log_l7_request(
            state.audit_log.as_ref(),
            audit::ProxyMode::Reverse,
            &audit::EventContext {
                auth_mechanism: Some(nono::undo::NetworkAuditAuthMechanism::ProxyAuthorization),
                auth_outcome: Some(nono::undo::NetworkAuditAuthOutcome::Succeeded),
                managed_credential_active: Some(false),
                ..audit::EventContext::default()
            },
            &audit::L7RequestInfo {
                host: &host,
                port,
                method: &method,
                path: &crate::redact::RedactedTarget {
                    upstream: "",
                    path: &inbound_path,
                    phantom: state.session_token.as_str(),
                }
                .to_string(),
                status: status_code,
            },
        );
    });

    // R4-A-WR-01: an upstream write I/O error is handled like its timeout.
    // The head may already have reached the origin, so both are audited as an
    // `UpstreamConnectFailed` denial with fixed text and answered 502. The
    // early upstream response of a failed write is not read (T-126.1-222).
    let outcome = match tokio::time::timeout_at(
        relay_deadline,
        write_upstream_request(&mut upstream, &request_bytes),
    )
    .await
    {
        Ok(Ok(())) => reverse::WriteOutcome::Written,
        Ok(Err(e)) => {
            debug!("forward-http upstream request write failed: {:?}", e.kind());
            reverse::WriteOutcome::Failed
        }
        Err(_) => {
            debug!("forward-http response deadline reached while writing to upstream");
            reverse::WriteOutcome::TimedOut
        }
    };
    if let Some(reason) = outcome.denial_reason() {
        drop(upstream);
        audit_guard.disarm();
        return deny_forward_upstream(stream, state.audit_log.as_ref(), &host, port, reason).await;
    }

    // Stream the response back to the client without buffering, tracking the
    // upstream status code for the audit record (mirrors the reverse-proxy
    // streaming loop in reverse.rs).
    let mut response_buf = [0u8; 8192];
    let mut first_chunk = true;

    loop {
        let wake = tokio::time::Instant::now()
            .checked_add(idle)
            .map_or(relay_deadline, |t| t.min(relay_deadline));
        let read = tokio::time::timeout_at(wake, upstream.read(&mut response_buf)).await;
        let n = match read {
            Ok(Ok(0)) => break,
            Ok(Ok(n)) => n,
            Ok(Err(e)) => {
                debug!("forward-http upstream read error: {:?}", e.kind());
                break;
            }
            Err(_) => {
                debug!("forward-http upstream idle timeout or response deadline reached");
                break;
            }
        };

        if first_chunk {
            audit_guard.status = reverse::parse_response_status(&response_buf[..n]);
            first_chunk = false;
        }

        let write = tokio::time::timeout_at(relay_deadline, async {
            stream.write_all(&response_buf[..n]).await?;
            stream.flush().await
        })
        .await;
        match write {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                // The client went away mid-response. The request was already
                // sent upstream, so it must still be audited (R3-A-IN-07).
                debug!("forward-http client write error: {:?}", e.kind());
                break;
            }
            Err(_) => {
                debug!("forward-http response deadline reached while writing to client");
                break;
            }
        }
    }
    drop(audit_guard);

    Ok(())
}

/// Refuse a forward exchange whose request was not (fully) written upstream,
/// or whose deadline is unrepresentable: one `UpstreamConnectFailed` denial
/// with the fixed `reason`, then a 502 written under
/// [`DENY_WRITE_BOUND`]. A client write failure here is only logged
/// by kind; the denial is already recorded.
async fn deny_forward_upstream(
    stream: &mut tokio::net::TcpStream,
    audit_log: Option<&audit::SharedAuditLog>,
    host: &str,
    port: u16,
    reason: &'static str,
) -> Result<()> {
    warn!("forward-http: {} for {}:{}", reason, host, port);
    audit::log_denied(
        audit_log,
        audit::ProxyMode::Reverse,
        nono::undo::NetworkAuditDenialCategory::UpstreamConnectFailed,
        &audit::EventContext::default(),
        host,
        port,
        reason,
    );
    let response = "HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let write = tokio::time::timeout(DENY_WRITE_BOUND, async {
        stream.write_all(response.as_bytes()).await?;
        stream.flush().await
    })
    .await;
    match write {
        Ok(Ok(())) => {}
        Ok(Err(e)) => debug!("forward-http 502 write failed: {:?}", e.kind()),
        Err(_) => debug!("forward-http 502 write timed out"),
    }
    Ok(())
}

/// Largest single write to the upstream. Writing in bounded chunks makes the
/// relay deadline apply at buffer-full backpressure on every platform (a
/// single huge `write_all` can be absorbed whole by the OS on Windows).
const UPSTREAM_WRITE_CHUNK: usize = 64 * 1024;

/// Write the forwarded request (head and body) to the upstream, chunk by
/// chunk, then flush. The caller bounds this with the relay deadline.
async fn write_upstream_request<W: tokio::io::AsyncWrite + Unpin>(
    upstream: &mut W,
    request_bytes: &[u8],
) -> std::io::Result<()> {
    for chunk in request_bytes.chunks(UPSTREAM_WRITE_CHUNK) {
        upstream.write_all(chunk).await?;
    }
    upstream.flush().await
}

/// Response for a request whose line, headers or body missed the read
/// deadline (A-WR-04).
const REQUEST_TIMEOUT_RESPONSE: &str =
    "HTTP/1.1 408 Request Timeout\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

/// Maximum request-line length (8 KiB, terminator included). A line that
/// reaches this cap without an LF is refused with 414 before anything more
/// is buffered (R2-A-WR-02).
const MAX_REQUEST_LINE: usize = 8 * 1024;

/// Response for a request line over [`MAX_REQUEST_LINE`].
const URI_TOO_LONG_RESPONSE: &str =
    "HTTP/1.1 414 URI Too Long\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

/// Response for a header block over [`MAX_HEADER_SIZE`].
const HEADER_TOO_LARGE_RESPONSE: &str =
    "HTTP/1.1 431 Request Header Fields Too Large\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

/// Outcome of reading a request line and header block.
enum RequestHead {
    /// The client closed the connection before sending a request line.
    Disconnected,
    /// The request line reached `MAX_REQUEST_LINE` without finishing. Carries
    /// the audit mode derived from the raw line bytes read so far.
    LineTooLong(audit::ProxyMode),
    /// The header block exceeded `MAX_HEADER_SIZE`. Carries the audit mode
    /// derived from the raw request line.
    TooLarge(audit::ProxyMode),
    /// The client closed the connection (EOF) before the blank line that ends
    /// the header block, or the request line had no terminator. Carries the
    /// audit mode derived from the raw request line (R3-A-IN-01).
    Truncated(audit::ProxyMode),
    /// The raw request line (terminator included) and the raw header block
    /// (without the terminator). Both are bytes: classification, including
    /// non-UTF-8, belongs to the strict parsers. Both are `Zeroizing`
    /// buffers allocated at their cap, so they never reallocate (no freed,
    /// unzeroed copy of a `Proxy-Authorization` / `Authorization` value) and
    /// are zeroed on drop (R3-A-IN-02).
    Complete {
        first_line: Zeroizing<Vec<u8>>,
        header_bytes: Zeroizing<Vec<u8>>,
    },
}

/// Capacity of the request-line buffer: the cap plus one detection byte.
const REQUEST_LINE_BUF_CAP: usize = MAX_REQUEST_LINE + 1;

/// Capacity of the header-block buffer: the header budget plus room for the
/// terminating CRLF and one detection byte of the last line read.
const HEADER_BLOCK_BUF_CAP: usize = MAX_HEADER_SIZE + 3;

/// Audit mode for a request head, derived from the RAW request-line bytes so
/// it is available for rejections that happen before (or instead of) the
/// strict parse: `CONNECT ` is a tunnel request, anything else is treated as
/// reverse/forward HTTP (R3-A-IN-04).
fn head_mode(first_line: &[u8]) -> audit::ProxyMode {
    if first_line.starts_with(b"CONNECT ") {
        audit::ProxyMode::Connect
    } else {
        audit::ProxyMode::Reverse
    }
}

/// Read the request line and the header block up to the empty line, never
/// buffering more than the budget. The caller bounds this with the read
/// deadline.
///
/// R2-A-WR-02: every read goes through a `take` cap (the request line at
/// `MAX_REQUEST_LINE + 1`, each header line at the REMAINING header budget
/// plus room for the terminator and one detection byte), so an LF-less line
/// stops at the cap instead of growing without bound. R2-A-IN-01: lines are
/// read as bytes, so a non-UTF-8 byte reaches the strict classifier (400 +
/// audit) instead of surfacing as an I/O error with no response.
///
/// Phase 126.1 A-CR-01: only a truly empty line (`\r\n` or `\n`) ends the
/// block. A whitespace-only line is NOT a terminator: it is kept and refused
/// by the strict parser as obs-fold, so the proxy never disagrees with an
/// upstream about where the header block ends.
async fn read_request_head<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
) -> Result<RequestHead> {
    let mut first_line: Zeroizing<Vec<u8>> =
        Zeroizing::new(Vec::with_capacity(REQUEST_LINE_BUF_CAP));
    let line_cap = u64::try_from(REQUEST_LINE_BUF_CAP).unwrap_or(u64::MAX);
    (&mut *reader)
        .take(line_cap)
        .read_until(b'\n', &mut first_line)
        .await?;
    if first_line.is_empty() {
        return Ok(RequestHead::Disconnected);
    }
    if first_line.len() > MAX_REQUEST_LINE {
        return Ok(RequestHead::LineTooLong(head_mode(&first_line)));
    }
    if first_line.last() != Some(&b'\n') {
        // EOF inside the request line.
        return Ok(RequestHead::Truncated(head_mode(&first_line)));
    }
    // Header lines are read straight into the one pre-sized block buffer
    // (the line under test is the tail `header_bytes[start..]`), so no second
    // buffer ever holds a copy of a credential-bearing line. The `take` cap
    // never lets the block exceed `HEADER_BLOCK_BUF_CAP`, so it cannot grow.
    let mut header_bytes: Zeroizing<Vec<u8>> =
        Zeroizing::new(Vec::with_capacity(HEADER_BLOCK_BUF_CAP));
    loop {
        // Remaining budget for header content; the terminating empty line
        // (at most CRLF) is not counted against it, and one extra byte
        // detects an over-budget line.
        let start = header_bytes.len();
        let remaining = MAX_HEADER_SIZE.saturating_sub(start);
        let cap = u64::try_from(remaining.saturating_add(3)).unwrap_or(u64::MAX);
        let n = (&mut *reader)
            .take(cap)
            .read_until(b'\n', &mut header_bytes)
            .await?;
        if n == 0 {
            // EOF before the blank line: the head is incomplete (R3-A-IN-01).
            return Ok(RequestHead::Truncated(head_mode(&first_line)));
        }
        let line = &header_bytes[start..];
        if line == b"\r\n" || line == b"\n" {
            header_bytes.truncate(start);
            break;
        }
        if line.len() > remaining {
            return Ok(RequestHead::TooLarge(head_mode(&first_line)));
        }
    }
    Ok(RequestHead::Complete {
        first_line,
        header_bytes,
    })
}

/// Copy the bytes a `BufReader` read ahead past the head into an exactly
/// sized `Zeroizing` buffer (R3-A-IN-02). The tokio `BufReader`'s own
/// internal buffer is the one head-byte buffer that is NOT zeroized: it
/// exposes no mutable access, and replacing it would mean re-implementing the
/// per-line bounds of [`read_request_head`]. That residual is accepted: the
/// session token is known to the child (same class as T-126.1-144).
fn read_ahead_copy(read_ahead: &[u8]) -> Zeroizing<Vec<u8>> {
    let mut copy = Zeroizing::new(Vec::with_capacity(read_ahead.len()));
    copy.extend_from_slice(read_ahead);
    copy
}

/// Maximum bytes drained after an over-cap rejection, and how long to drain.
const REJECT_DRAIN_BYTES: usize = 256 * 1024;
const REJECT_DRAIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(1);

/// Send a final response, half-close, and drain a bounded amount of unread
/// input so the close does not turn into a TCP reset that destroys the
/// response in flight. Memory use is a fixed buffer.
async fn reject_and_drain(stream: &mut tokio::net::TcpStream, response: &str) -> Result<()> {
    stream.write_all(response.as_bytes()).await?;
    let _ = stream.shutdown().await;
    let drain = async {
        let mut sink = [0u8; 4096];
        let mut total = 0usize;
        while total < REJECT_DRAIN_BYTES {
            match stream.read(&mut sink).await {
                Ok(0) | Err(_) => break,
                Ok(n) => total = total.saturating_add(n),
            }
        }
    };
    let _ = tokio::time::timeout(REJECT_DRAIN_TIMEOUT, drain).await;
    Ok(())
}

/// Refuse a request whose line or header block failed the strict parsers:
/// audit it as `MalformedRequest`, answer 400 and close. Forwards nothing.
async fn refuse_malformed(
    stream: &mut tokio::net::TcpStream,
    state: &ProxyState,
    mode: audit::ProxyMode,
    err: &http_headers::HeaderParseError,
) -> Result<()> {
    warn!("Refused malformed request: {}", err);
    audit::log_denied(
        state.audit_log.as_ref(),
        mode,
        nono::undo::NetworkAuditDenialCategory::MalformedRequest,
        &audit::EventContext::default(),
        "unknown",
        0,
        &err.to_string(),
    );
    let response = "HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    // Drain unread input so the close cannot become a reset that destroys the
    // 400 in flight (R3-A-IN-04).
    reject_and_drain(stream, response).await
}

/// Handle a single client connection.
///
/// Reads the first HTTP line to determine the proxy mode:
/// - CONNECT method -> tunnel (Mode 1 or 3)
/// - Other methods  -> reverse proxy (Mode 2)
async fn handle_connection(mut stream: tokio::net::TcpStream, state: &ProxyState) -> Result<()> {
    // Read the first line and headers through a BufReader.
    // We keep the BufReader alive until we've consumed the full header
    // to prevent data loss (BufReader may read ahead into the body).
    let mut buf_reader = BufReader::new(&mut stream);
    // A-WR-04: the request line and header block are read under one
    // deadline, so an idle or trickling client cannot hold this task (and
    // the `ProxyState` with every session credential it owns) open
    // indefinitely. On expiry: 408 and close.
    let head = tokio::time::timeout(
        state.header_read_timeout(),
        read_request_head(&mut buf_reader),
    )
    .await;
    let (raw_first_line, header_bytes) = match head {
        Err(_elapsed) => {
            drop(buf_reader);
            debug!("Request head not received within the read deadline");
            return reject_and_drain(&mut stream, REQUEST_TIMEOUT_RESPONSE).await;
        }
        Ok(read) => match read? {
            RequestHead::Disconnected => return Ok(()),
            RequestHead::Truncated(mode) => {
                drop(buf_reader);
                warn!("Refused request head that ended before the blank line");
                audit::log_denied(
                    state.audit_log.as_ref(),
                    mode,
                    nono::undo::NetworkAuditDenialCategory::MalformedRequest,
                    &audit::EventContext::default(),
                    "unknown",
                    0,
                    "request head ended before the blank line",
                );
                let response =
                    "HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                return reject_and_drain(&mut stream, response).await;
            }
            over @ (RequestHead::LineTooLong(_) | RequestHead::TooLarge(_)) => {
                let (response, reason, mode) = match over {
                    RequestHead::LineTooLong(mode) => {
                        (URI_TOO_LONG_RESPONSE, "request line too long", mode)
                    }
                    RequestHead::TooLarge(mode) => {
                        (HEADER_TOO_LARGE_RESPONSE, "request headers too large", mode)
                    }
                    RequestHead::Disconnected
                    | RequestHead::Truncated(_)
                    | RequestHead::Complete { .. } => {
                        return Ok(());
                    }
                };
                drop(buf_reader);
                warn!("Refused oversize request head: {}", reason);
                audit::log_denied(
                    state.audit_log.as_ref(),
                    mode,
                    nono::undo::NetworkAuditDenialCategory::MalformedRequest,
                    &audit::EventContext::default(),
                    "unknown",
                    0,
                    reason,
                );
                return reject_and_drain(&mut stream, response).await;
            }
            RequestHead::Complete {
                first_line,
                header_bytes,
            } => (first_line, header_bytes),
        },
    };

    // Extract any data buffered beyond headers before dropping BufReader.
    // BufReader may have read ahead into the request body. We capture
    // those bytes and pass them to the reverse proxy handler so no body
    // data is lost. For CONNECT requests this is always empty (no body).
    // Zeroizing: the read-ahead can include credential-bearing bytes.
    let buffered = read_ahead_copy(buf_reader.buffer());
    drop(buf_reader);

    // R2-A-IN-02: the ONE strict request-line gate, before the header gate
    // and method dispatch, so CONNECT, forward and reverse all see only a
    // validated line (method all tchar, no control bytes, HTTP/1.0 or 1.1).
    // Non-UTF-8 request lines (R2-A-IN-01) land here as well.
    let req_mode = head_mode(&raw_first_line);
    let request_line = match http_headers::parse_request_line_strict(&raw_first_line) {
        Ok(rl) => rl,
        Err(e) => return refuse_malformed(&mut stream, state, req_mode, &e).await,
    };
    // The raw line buffer is no longer needed; free (and zero) it now rather
    // than at the end of the connection.
    drop(raw_first_line);
    let first_line = format!(
        "{} {} {}",
        request_line.method, request_line.target, request_line.version
    );
    let first_line = first_line.as_str();

    // A-CR-01 (126.1-REVIEW-part-A.md): the ONE strict parse of the client's
    // header block, before method dispatch, so every entry path (CONNECT,
    // external chain, forward HTTP, reverse) sees the same fields and every
    // ambiguous shape is refused with 400 before anything goes upstream.
    // Callees receive only the parsed `RequestHeaders`, never raw lines.
    let headers = match http_headers::parse_request_headers(&header_bytes) {
        Ok(h) => h,
        Err(e) => return refuse_malformed(&mut stream, state, req_mode, &e).await,
    };
    // Parsed fields hold their own `Zeroizing` values; zero the raw block now.
    drop(header_bytes);
    // Dispatch by method
    if first_line.starts_with("CONNECT ") {
        // Block CONNECT tunnels to route upstreams. These must go
        // through the reverse proxy path so L7 path filtering and
        // credential injection are enforced. A CONNECT tunnel would
        // bypass both (raw TLS pipe, proxy never sees HTTP method/path).
        //
        // D-03 (113-CONTEXT.md): this check is also the fail-closed guard
        // for all three CONNECT dispatch arms below (external-proxy chain,
        // bypass-route direct, non-bypass) — it runs unconditionally,
        // before `use_external` is even computed and before any
        // `require_auth`/`strict_connect_auth` check, using the exact same
        // `first_line`-derived authority every arm's own
        // `parse_connect_target` would parse (`connect.rs::parse_connect_target`
        // — verified identical `parts[1]` derivation). A SPIFFE-declared
        // route's upstream is therefore already unreachable via any CONNECT
        // arm by the time dispatch happens; `spiffe_declared_for_upstream`
        // matches the same exact `host:port` as `is_route_upstream`, so it
        // genuinely adds no deny surface and only refines the audit
        // `denial_category` so a SPIFFE-route denial is distinguishable from
        // a plain route-upstream CONNECT-bypass denial.
        //
        // `capture_declared_for_upstream` is DIFFERENT: it matches host-only
        // and therefore DOES add deny surface (CR-03, 114-REVIEW.md — see the
        // gate's own comment below). Do not restate the SPIFFE "no new deny
        // surface" property for it; it was false, and the sandboxed agent
        // could reach a capture-declared token endpoint on any other port.
        if !state.route_store.is_empty() {
            if let Some(authority) = first_line.split_whitespace().nth(1) {
                // Normalise authority to host:port. Handle IPv6 brackets:
                // "[::1]:443" already has port, "[::1]" needs default, "host:443" has port.
                let host_port = if authority.starts_with('[') {
                    // IPv6 literal
                    if authority.contains("]:") {
                        authority.to_lowercase()
                    } else {
                        format!("{}:443", authority.to_lowercase())
                    }
                } else if authority.contains(':') {
                    authority.to_lowercase()
                } else {
                    format!("{}:443", authority.to_lowercase())
                };
                // D-06 (114-CONTEXT.md), corrected by CR-03 (114-REVIEW.md):
                // all three predicates are evaluated BEFORE the gate and the
                // gate is their OR, so each one can actually DENY.
                //
                // `capture_declared_for_upstream` matches HOST-ONLY, by
                // deliberate design (see its doc comment's "do NOT narrow
                // this" note — narrowing re-opens the bypass class upstream's
                // `3c59c62e` closed). It used to be evaluated INSIDE the
                // exact-`host:port` `is_route_upstream` gate, so its widening
                // was dead on this path: it could only ever be true where the
                // exact match had already fired, and therefore only relabelled
                // the audit `denial_category`. `CONNECT capture-host:8443`
                // against a route declaring `capture-host:9443` tunnelled
                // through to `connect::handle_connect`, got a raw TLS tunnel,
                // and the sandboxed agent completed the token exchange itself
                // and received the REAL OAuth token unrewritten. That is the
                // bypass that matters most: a token endpoint is `https`, so
                // CONNECT is how an agent actually reaches it, and the
                // forward-HTTP guard (which does apply the wide predicate)
                // cannot reach an https upstream at all.
                //
                // Nothing is narrowed: `is_route_upstream` still denies every
                // exact route upstream on its own, so the pre-existing deny
                // surface is a strict subset of this one.
                //
                // Precedence: SPIFFE checked first — a route declaring BOTH
                // `spiffe` and `capture` should not happen given route config,
                // but if it ever does, the SPIFFE category has the established
                // precedent (Plan 113-05) and takes priority.
                let is_spiffe_route = state.route_store.spiffe_declared_for_upstream(&host_port);
                let is_capture_route = state.route_store.capture_declared_for_upstream(&host_port);
                // Phase 126.1 D-02: HOST-ONLY predicate over the normalised
                // host (any port, case, trailing dot, IDNA spelling). Placed
                // in the OR so it can actually deny; it is NOT nested inside
                // the exact `host:port` `is_route_upstream` match.
                // A-IN-03: three-state. `Unparseable` is denied as well (it
                // cannot be proven not to be an injected host) but audited as
                // HostDenied, not as a session bypass.
                let session_match = state
                    .route_store
                    .session_host_match(connect_authority_host(authority));
                let is_session_injected = session_match.denies();
                if is_session_injected
                    || state.route_store.is_route_upstream(&host_port)
                    || is_spiffe_route
                    || is_capture_route
                {
                    let (host, port) = host_port
                        .rsplit_once(':')
                        .map(|(h, p)| (h, p.parse::<u16>().unwrap_or(443)))
                        .unwrap_or((&host_port, 443));
                    let denial_category = if is_session_injected {
                        session_gate_denial(session_match).0
                    } else if is_spiffe_route {
                        nono::undo::NetworkAuditDenialCategory::SpiffeUnsupportedPath
                    } else if is_capture_route {
                        nono::undo::NetworkAuditDenialCategory::CaptureUnsupportedPath
                    } else {
                        nono::undo::NetworkAuditDenialCategory::ConnectBypassesL7
                    };
                    let denial_reason = if is_session_injected {
                        session_gate_denial(session_match).1
                    } else if is_spiffe_route {
                        "SPIFFE-declared route upstream: CONNECT path has no SPIFFE implementation"
                    } else if is_capture_route {
                        "OAuth-capture-declared route upstream: CONNECT path has no \
                         buffer-and-rewrite enforcement point — real token would leak unrewritten"
                    } else {
                        "route upstream: CONNECT bypasses L7 filtering"
                    };
                    warn!(
                        "Blocked CONNECT to route upstream {} — use reverse proxy path instead",
                        authority
                    );
                    audit::log_denied(
                        state.audit_log.as_ref(),
                        audit::ProxyMode::Connect,
                        denial_category,
                        &audit::EventContext::default(),
                        host,
                        port,
                        denial_reason,
                    );
                    let response = "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n";
                    stream.write_all(response.as_bytes()).await?;
                    return Ok(());
                }
            }
        }

        // Check if external proxy is configured and host is not bypassed
        let use_external = if let Some(ref ext_config) = state.config.external_proxy {
            if state.bypass_matcher.is_empty() {
                Some(ext_config)
            } else {
                // Parse host from CONNECT line to check bypass
                let host = first_line
                    .split_whitespace()
                    .nth(1)
                    .and_then(|authority| {
                        authority
                            .rsplit_once(':')
                            .map(|(h, _)| h)
                            .or(Some(authority))
                    })
                    .unwrap_or("");
                if state.bypass_matcher.matches(host) {
                    debug!("Bypassing external proxy for {}", host);
                    None
                } else {
                    Some(ext_config)
                }
            }
        } else {
            None
        };

        if let Some(ext_config) = use_external {
            let ext_ctx = external::ExternalProxyCtx {
                filter: &state.filter,
                session_token: &state.session_token,
                audit_log: state.audit_log.as_ref(),
                require_auth: state.config.require_auth,
            };
            external::handle_external_proxy(first_line, &mut stream, &headers, &ext_ctx, ext_config)
                .await
        } else if state.config.external_proxy.is_some() {
            // Bypass route: enforce strict session token validation before
            // routing direct. Without this, bypassed hosts would inherit
            // connect::handle_connect()'s lenient auth (which tolerates
            // missing Proxy-Authorization for Node.js undici compat).
            // Phase 112 SEC-07: skipped entirely when require_auth is false
            // (standalone `nono proxy --no-auth`).
            if state.config.require_auth {
                token::validate_proxy_auth(&headers, &state.session_token)?;
            }
            connect::handle_connect(
                first_line,
                &mut stream,
                &state.filter,
                &state.session_token,
                &headers,
                state.audit_log.as_ref(),
                state.config.require_auth && state.config.strict_connect_auth,
            )
            .await
        } else {
            connect::handle_connect(
                first_line,
                &mut stream,
                &state.filter,
                &state.session_token,
                &headers,
                state.audit_log.as_ref(),
                state.config.require_auth && state.config.strict_connect_auth,
            )
            .await
        }
    } else if classify_request_target(first_line) == RequestTargetForm::AbsoluteHttp {
        // Absolute-form `http://…` request from an HTTP_PROXY-honoring client.
        // Forward it as a plain-HTTP forward proxy (see handle_forward_http).
        // This branch is checked BEFORE the origin-form reverse-proxy path so
        // that absolute-form URLs never reach parse_service_prefix (which
        // would misread the scheme as a service name — see issue #1334).
        handle_forward_http(first_line, &mut stream, &headers, &buffered, state).await
    } else if classify_request_target(first_line) == RequestTargetForm::AbsoluteHttps {
        // Absolute-form `https://…` cannot be forwarded as cleartext: the
        // proxy would have to originate TLS to the upstream on the client's
        // behalf, which no standard HTTP_PROXY client expects. Such clients
        // use CONNECT for HTTPS. Reject with explicit guidance rather than a
        // confusing 502.
        let response = "HTTP/1.1 400 Bad Request\r\nContent-Type: text/plain\r\nContent-Length: 62\r\n\r\nhttps forward-proxying is not supported; use CONNECT for https";
        stream.write_all(response.as_bytes()).await?;
        Ok(())
    } else if !state.route_store.is_empty() {
        // Non-CONNECT request with routes configured -> reverse proxy
        let ctx = reverse::ReverseProxyCtx {
            route_store: &state.route_store,
            credential_store: &state.credential_store,
            session_token: &state.session_token,
            filter: &state.filter,
            tls_connector: &state.tls_connector,
            default_tls_config: &state.default_tls_config,
            upstream_pool: &state.upstream_pool,
            audit_log: state.audit_log.as_ref(),
            capture_store: &state.capture_store,
            require_auth: state.config.require_auth,
            rate_limiter: &state.rate_limiter,
            // R3-A-WR-03: the production bounds, fixed. Tests inject
            // shorter ones by building the context directly.
            bounds: reverse::ReverseBounds::PRODUCTION,
        };
        reverse::handle_reverse_proxy(first_line, &mut stream, &headers, &ctx, &buffered).await
    } else {
        // No routes configured, reject non-CONNECT requests
        let response = "HTTP/1.1 400 Bad Request\r\n\r\n";
        stream.write_all(response.as_bytes()).await?;
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// NETH-05 (D-14): `ProxyConfig::route_rate_limits` reaches the reverse
    /// handler through `start` (config -> state limiter -> handler ctx): the
    /// second request on a 1-per-minute route is answered 429.
    #[tokio::test]
    async fn route_rate_limits_reach_the_reverse_handler_through_start() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpStream;

        let mut config = ProxyConfig {
            routes: vec![crate::config::RouteConfig {
                spiffe: None,
                prefix: "svc".to_string(),
                upstream: "http://127.0.0.1:1".to_string(),
                credential_key: None,
                inject_mode: Default::default(),
                inject_header: "Authorization".to_string(),
                credential_format: None,
                path_pattern: None,
                path_replacement: None,
                query_param_name: None,
                env_var: None,
                endpoint_rules: vec![],
                capture: None,
                endpoint_policy: None,
                tls_ca: None,
                oauth2: None,
                aws_auth: None,
            }],
            ..Default::default()
        };
        config.route_rate_limits.insert(
            "svc".to_string(),
            crate::rate_limit::RouteRateLimitConfig {
                requests_per_minute: 1,
                burst: 1,
            },
        );
        let handle = start(config).await.unwrap();
        let creds = {
            use base64::Engine;
            base64::engine::general_purpose::STANDARD
                .encode(format!("nono:{}", handle.token.as_str()))
        };
        let mut statuses = Vec::new();
        for _ in 0..2 {
            let mut stream = TcpStream::connect(("127.0.0.1", handle.port))
                .await
                .unwrap();
            let request = format!(
                "GET /svc/x HTTP/1.1\r\nHost: 127.0.0.1\r\nProxy-Authorization: Basic {creds}\r\n\r\n"
            );
            stream.write_all(request.as_bytes()).await.unwrap();
            let mut response = Vec::new();
            stream.read_to_end(&mut response).await.unwrap();
            let text = String::from_utf8_lossy(&response).to_string();
            statuses.push(text.lines().next().unwrap_or("").to_string());
        }
        assert!(
            !statuses[0].contains(" 429"),
            "first within burst: {statuses:?}"
        );
        assert!(
            statuses[1].contains(" 429"),
            "second must be limited: {statuses:?}"
        );
        handle.shutdown();
    }

    /// NETH-05 (D-14): a bad `route_rate_limits` entry fails `start` closed.
    #[tokio::test]
    async fn start_rejects_bad_route_rate_limits() {
        let mut config = ProxyConfig::default();
        config.route_rate_limits.insert(
            "nosuch".to_string(),
            crate::rate_limit::RouteRateLimitConfig {
                requests_per_minute: 10,
                burst: 1,
            },
        );
        let err = start(config).await.err().expect("must fail closed");
        assert!(err.to_string().contains("nosuch"), "{err}");
    }

    #[tokio::test]
    async fn test_proxy_starts_and_binds() {
        let config = ProxyConfig::default();
        let handle = start(config).await.unwrap();

        // Port should be non-zero (OS-assigned)
        assert!(handle.port > 0);
        // Token should be 64 hex chars
        assert_eq!(handle.token.len(), 64);

        // Shutdown
        handle.shutdown();
    }

    // ========================================================================
    // Forward-proxy (absolute-form http://) tests — issue #1334 (#1335)
    // ========================================================================

    #[test]
    fn classify_request_target_detects_absolute_and_origin_forms() {
        assert_eq!(
            classify_request_target("GET http://example.com/path HTTP/1.1"),
            RequestTargetForm::AbsoluteHttp
        );
        // Scheme match is case-insensitive.
        assert_eq!(
            classify_request_target("GET HTTP://example.com/ HTTP/1.1"),
            RequestTargetForm::AbsoluteHttp
        );
        assert_eq!(
            classify_request_target("CONNECT https://example.com/ HTTP/1.1"),
            RequestTargetForm::AbsoluteHttps
        );
        assert_eq!(
            classify_request_target("GET /openai/v1/chat HTTP/1.1"),
            RequestTargetForm::Origin
        );
        // Malformed / empty lines are treated as origin-form (unaffected).
        assert_eq!(classify_request_target("GET"), RequestTargetForm::Origin);
        assert_eq!(classify_request_target(""), RequestTargetForm::Origin);
    }

    #[test]
    fn rewrite_absolute_to_origin_form_produces_origin_line() {
        assert_eq!(
            rewrite_absolute_to_origin_form("GET http://host.example/p/q?a=1 HTTP/1.1").unwrap(),
            "GET /p/q?a=1 HTTP/1.1\r\n"
        );
        // Bare authority with no path becomes "/".
        assert_eq!(
            rewrite_absolute_to_origin_form("GET http://host.example HTTP/1.1").unwrap(),
            "GET / HTTP/1.1\r\n"
        );
        // Method and version are preserved verbatim.
        assert_eq!(
            rewrite_absolute_to_origin_form("POST http://host.example:8080/x HTTP/1.0").unwrap(),
            "POST /x HTTP/1.0\r\n"
        );
    }

    #[test]
    fn header_strict_forward_reemits_parsed_fields() {
        let parsed = crate::http_headers::parse_request_headers(
            b"Host: example.com\r\nProxy-Connection: keep-alive\r\nProxy-Authorization: Basic abc\r\nAccept:   */*  \r\nContent-Length: 5\r\nX-MiXeD: v\r\n",
        )
        .unwrap();
        let out = String::from_utf8(forward_headers(&parsed, "example.com")).unwrap();
        assert_eq!(
            out,
            "Host: example.com\r\nAccept: */*\r\nX-MiXeD: v\r\nConnection: close\r\n"
        );
        // No Host from the client: the proxy adds the authority.
        let parsed = crate::http_headers::parse_request_headers(b"Accept: */*\r\n").unwrap();
        let out = String::from_utf8(forward_headers(&parsed, "example.com:8080")).unwrap();
        assert_eq!(
            out,
            "Host: example.com:8080\r\nAccept: */*\r\nConnection: close\r\n"
        );
    }

    #[test]
    fn header_strict_forward_host_matcher_table() {
        for (value, ok) in [
            ("allowed.example", true),
            ("ALLOWED.example", true),
            ("allowed.example.", true),
            ("allowed.example:80", true),
            ("allowed.example:8080", false),
            ("allowed.example:", false),
            ("allowed.example:+80", false),
            ("allowed.example:99999", false),
            ("gateway.example.com", false),
            ("allowed.example@gateway.example.com", false),
            ("", false),
        ] {
            assert_eq!(
                forward_host_matches_authority(value, "allowed.example", 80),
                ok,
                "{value:?}"
            );
        }
        assert!(forward_host_matches_authority("[::1]:8080", "[::1]", 8080));
        assert!(forward_host_matches_authority("[::1]", "[::1]", 80));
        assert!(!forward_host_matches_authority("[::1]:80", "[::2]", 80));
        assert!(!forward_host_matches_authority("[::1", "[::1]", 80));
        assert!(forward_host_matches_authority(
            "127.0.0.1:9",
            "127.0.0.1",
            9
        ));
    }

    /// Spawn a one-shot local HTTP/1.1 origin server that echoes the received
    /// request line back in the body and returns 200. Returns its address and
    /// a receiver that yields the raw request bytes it saw.
    async fn spawn_echo_origin() -> (std::net::SocketAddr, tokio::sync::oneshot::Receiver<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let received = String::from_utf8_lossy(&buf[..n]).to_string();
                let body = "ok";
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(response.as_bytes()).await;
                let _ = sock.flush().await;
                let _ = tx.send(received);
            }
        });
        (addr, rx)
    }

    /// Absolute-form http:// to an ALLOWED host is forwarded and returns the
    /// upstream status. Also asserts the upstream saw an origin-form request
    /// line with the proxy headers stripped.
    #[tokio::test]
    async fn forward_http_allowed_host_is_forwarded() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpStream;

        let (origin_addr, origin_rx) = spawn_echo_origin().await;

        let config = ProxyConfig {
            allowed_hosts: vec!["127.0.0.1".to_string()],
            ..ProxyConfig::default()
        };
        let handle = start(config).await.unwrap();
        let token = handle.token.to_string();

        let mut stream = TcpStream::connect(("127.0.0.1", handle.port))
            .await
            .unwrap();
        let creds = {
            use base64::Engine;
            base64::engine::general_purpose::STANDARD.encode(format!("nono:{}", token))
        };
        let request = format!(
            "GET http://127.0.0.1:{}/hello?x=1 HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nProxy-Connection: keep-alive\r\nProxy-Authorization: Basic {}\r\nAccept: */*\r\n\r\n",
            origin_addr.port(),
            origin_addr.port(),
            creds
        );
        stream.write_all(request.as_bytes()).await.unwrap();

        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        let response_str = String::from_utf8_lossy(&response);
        assert!(
            response_str.starts_with("HTTP/1.1 200"),
            "expected upstream 200 status, got: {}",
            response_str
        );

        // The upstream must have seen an origin-form request line with the
        // proxy headers stripped.
        let received = origin_rx.await.unwrap();
        assert!(
            received.starts_with("GET /hello?x=1 HTTP/1.1"),
            "upstream should see origin-form request line, got: {received:?}"
        );
        assert!(
            !received.to_lowercase().contains("proxy-connection"),
            "Proxy-Connection must not reach upstream: {received:?}"
        );
        assert!(
            !received.to_lowercase().contains("proxy-authorization"),
            "Proxy-Authorization must not reach upstream: {received:?}"
        );
        assert!(
            received.contains("Accept: */*"),
            "non-proxy headers must be preserved: {received:?}"
        );

        // An L7 audit event should have been recorded for the allowed request.
        let events = handle.drain_audit_events();
        assert!(
            events
                .iter()
                .any(|e| e.decision == nono::undo::NetworkAuditDecision::Allow
                    && e.target == "127.0.0.1"
                    && e.status == Some(200)),
            "expected an allow L7 audit event, got: {events:?}"
        );

        handle.shutdown();
    }

    /// Start a proxy allowing 127.0.0.1 and return it with its Basic creds.
    async fn forward_close_proxy() -> (ProxyHandle, String) {
        let config = ProxyConfig {
            allowed_hosts: vec!["127.0.0.1".to_string()],
            ..ProxyConfig::default()
        };
        let handle = start(config).await.unwrap();
        let creds = {
            use base64::Engine;
            base64::engine::general_purpose::STANDARD
                .encode(format!("nono:{}", handle.token.as_str()))
        };
        (handle, creds)
    }

    /// R2-A-WR-05: hop-by-hop and Connection-nominated headers never reach the
    /// upstream and exactly one `Connection: close` does.
    #[tokio::test]
    async fn forward_close_hop_by_hop_stripped() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (origin_addr, origin_rx) = spawn_echo_origin().await;
        let (handle, creds) = forward_close_proxy().await;
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", handle.port))
            .await
            .unwrap();
        let port = origin_addr.port();
        let request = format!(
            "GET http://127.0.0.1:{port}/h HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nProxy-Authorization: Basic {creds}\r\nConnection: keep-alive, X-Secret-Hop\r\nKeep-Alive: timeout=5\r\nUpgrade: websocket\r\nTE: trailers\r\nX-Secret-Hop: 1\r\nX-Normal: 1\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = Vec::new();
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            stream.read_to_end(&mut response),
        )
        .await
        .expect("client read must finish")
        .unwrap();
        let received = origin_rx.await.unwrap().to_lowercase();
        let lines: Vec<&str> = received.split("\r\n").collect();
        for banned in ["keep-alive:", "upgrade:", "te:", "x-secret-hop:"] {
            assert!(
                !lines.iter().any(|l| l.starts_with(banned)),
                "{banned} must not reach upstream: {received:?}"
            );
        }
        assert!(lines.contains(&"x-normal: 1"), "{received:?}");
        let conn: Vec<&&str> = lines
            .iter()
            .filter(|l| l.starts_with("connection:"))
            .collect();
        assert_eq!(conn, vec![&"connection: close"], "{received:?}");
        handle.shutdown();
    }

    /// Send `request` through a forward proxy to the echo origin and return
    /// the origin's port and what the origin received (lowercase-insensitive
    /// callers split lines).
    async fn forward_pin_roundtrip(build: impl FnOnce(u16, &str) -> String) -> (u16, String) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (origin_addr, origin_rx) = spawn_echo_origin().await;
        let (handle, creds) = forward_close_proxy().await;
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", handle.port))
            .await
            .unwrap();
        let origin_port = origin_addr.port();
        let request = build(origin_port, &creds);
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = Vec::new();
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            stream.read_to_end(&mut response),
        )
        .await
        .expect("client read must finish")
        .unwrap();
        let received = tokio::time::timeout(std::time::Duration::from_secs(10), origin_rx)
            .await
            .expect("origin must see the request")
            .unwrap();
        handle.shutdown();
        (origin_port, received)
    }

    fn lines_named(received: &str, name_lower: &str) -> Vec<String> {
        received
            .split("\r\n")
            .filter(|l| {
                l.to_ascii_lowercase()
                    .strip_prefix(name_lower)
                    .is_some_and(|rest| rest.starts_with(':'))
            })
            .map(str::to_string)
            .collect()
    }

    /// R3-A-WR-01: `Connection: host` cannot remove the pinned Host on the
    /// forward path (HTTP/1.0 included).
    #[tokio::test]
    async fn forward_close_connection_host_nominated() {
        let (port, received) = forward_pin_roundtrip(|port, creds| {
            format!(
                "GET http://127.0.0.1:{port}/n HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nConnection: host\r\nProxy-Authorization: Basic {creds}\r\n\r\n"
            )
        })
        .await;
        // R4-A-IN-07: exactly the pinned origin's Host, its real port
        // included, not just the `127.0.0.1:` prefix.
        let hosts = lines_named(&received, "host");
        assert_eq!(
            hosts,
            vec![format!("Host: 127.0.0.1:{port}")],
            "{received:?}"
        );
        assert!(
            received.contains(&format!("\r\nHost: 127.0.0.1:{port}\r\n")),
            "{received:?}"
        );
        assert!(received.starts_with("GET /n HTTP/1.0"), "{received:?}");
    }

    /// R3-A-WR-01: an absent Host and any case/list spelling of a nomination
    /// still give exactly one pinned Host and correct framing.
    #[tokio::test]
    async fn forward_close_host_absent_and_case() {
        let (port, received) = forward_pin_roundtrip(|port, creds| {
            format!(
                "POST http://127.0.0.1:{port}/a HTTP/1.1\r\nConnection: HOST, Content-Length\r\nProxy-Authorization: Basic {creds}\r\nContent-Length: 3\r\n\r\nabc"
            )
        })
        .await;
        let hosts = lines_named(&received, "host");
        assert_eq!(
            hosts,
            vec![format!("Host: 127.0.0.1:{port}")],
            "{received:?}"
        );
        assert_eq!(
            lines_named(&received, "content-length"),
            vec!["Content-Length: 3".to_string()],
            "{received:?}"
        );

        let (_, received) = forward_pin_roundtrip(|port, creds| {
            format!(
                "GET http://127.0.0.1:{port}/b HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCONNECTION: hOsT\r\nProxy-Authorization: Basic {creds}\r\n\r\n"
            )
        })
        .await;
        assert_eq!(lines_named(&received, "host").len(), 1, "{received:?}");
    }

    /// Spawn an origin that answers with a Content-Length body and then keeps
    /// the socket open (never closes) until the test ends.
    async fn spawn_keepalive_origin() -> std::net::SocketAddr {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let _ = sock.read(&mut buf).await;
                let _ = sock
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                    .await;
                let _ = sock.flush().await;
                tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            }
        });
        addr
    }

    /// R2-A-WR-05: a keep-alive upstream cannot pin the relay; the client gets
    /// the full response and the proxy closes within the idle bound.
    #[tokio::test]
    async fn forward_close_keepalive_origin_finishes() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let origin_addr = spawn_keepalive_origin().await;
        let (handle, creds) = forward_close_proxy().await;
        handle.set_forward_timeouts_for_test(
            std::time::Duration::from_millis(500),
            std::time::Duration::from_secs(60),
        );
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", handle.port))
            .await
            .unwrap();
        let port = origin_addr.port();
        let request = format!(
            "GET http://127.0.0.1:{port}/k HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nProxy-Authorization: Basic {creds}\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let start = std::time::Instant::now();
        let mut response = Vec::new();
        let read = tokio::time::timeout(
            std::time::Duration::from_millis(1500),
            stream.read_to_end(&mut response),
        )
        .await;
        assert!(read.is_ok(), "proxy must close within idle timeout + 1 s");
        assert!(start.elapsed() >= std::time::Duration::from_millis(400));
        let text = String::from_utf8_lossy(&response);
        assert!(text.starts_with("HTTP/1.1 200"), "{text:?}");
        assert!(text.ends_with("ok"), "{text:?}");
        handle.shutdown();
    }

    /// R2-A-WR-05: an origin trickling one byte at a time hits the overall
    /// deadline, and the audit event is still recorded.
    #[tokio::test]
    async fn forward_close_trickle_origin_deadline() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin_port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let _ = sock.read(&mut buf).await;
                let _ = sock.write_all(b"HTTP/1.1 200 OK\r\n").await;
                for _ in 0..600 {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    if sock.write_all(b"x").await.is_err() {
                        return;
                    }
                }
            }
        });
        let (handle, creds) = forward_close_proxy().await;
        handle.set_forward_timeouts_for_test(
            std::time::Duration::from_secs(30),
            std::time::Duration::from_secs(1),
        );
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", handle.port))
            .await
            .unwrap();
        let request = format!(
            "GET http://127.0.0.1:{origin_port}/t HTTP/1.1\r\nHost: 127.0.0.1:{origin_port}\r\nProxy-Authorization: Basic {creds}\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = Vec::new();
        let read = tokio::time::timeout(
            std::time::Duration::from_secs(4),
            stream.read_to_end(&mut response),
        )
        .await;
        assert!(read.is_ok(), "trickle relay must stop at the deadline");
        let events = handle.drain_audit_events();
        assert!(
            events.iter().any(|e| e.target == "127.0.0.1"
                && e.decision == nono::undo::NetworkAuditDecision::Allow
                && e.status == Some(200)),
            "audit event with the status seen so far: {events:?}"
        );
        handle.shutdown();
    }

    /// R2-A-WR-05: every name in the reverse path's shared list is dropped by
    /// the forward path (so the two cannot drift apart).
    #[test]
    fn forward_close_shares_hop_by_hop_list() {
        for name in reverse::HOP_BY_HOP_HEADER_NAMES {
            let raw = format!("Host: example.com\r\n{name}: v\r\nX-Keep: 1\r\n");
            let parsed = crate::http_headers::parse_request_headers(raw.as_bytes()).unwrap();
            let out = String::from_utf8(forward_headers(&parsed, "example.com")).unwrap();
            assert_eq!(
                out, "Host: example.com\r\nX-Keep: 1\r\nConnection: close\r\n",
                "{name}"
            );
        }
    }

    /// The forward path is a TRANSPARENT proxy: it must never inject a managed
    /// credential, even when credential-injecting routes are configured.
    /// Credential injection is reserved for the reverse path (HTTPS or
    /// http-loopback upstreams).
    ///
    /// The configured route carries an UNRESOLVABLE credential key. If the
    /// forward path ever attempted injection it would fail credential
    /// resolution and return 503 (the reverse path's missing-credential
    /// behavior) — so a 200 with the client's own Authorization header intact
    /// proves the forward path bypasses routing/injection entirely. We also
    /// assert the audit event reports `managed_credential_active = false`.
    #[tokio::test]
    async fn forward_http_does_not_inject_managed_credential() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpStream;

        let (origin_addr, origin_rx) = spawn_echo_origin().await;

        // A credential-injecting route whose key cannot resolve. The forward
        // path must ignore it entirely rather than fail resolving it.
        let config = ProxyConfig {
            allowed_hosts: vec!["127.0.0.1".to_string()],
            routes: vec![crate::config::RouteConfig {
                spiffe: None,
                prefix: "svc".to_string(),
                upstream: "https://api.example.com".to_string(),
                credential_key: Some("env://NONO_TEST_TOTALLY_MISSING".to_string()),
                inject_mode: Default::default(),
                inject_header: "Authorization".to_string(),
                credential_format: Some("Bearer {}".to_string()),
                path_pattern: None,
                path_replacement: None,
                query_param_name: None,
                env_var: None,
                endpoint_rules: vec![],
                capture: None,
                endpoint_policy: None,
                tls_ca: None,
                oauth2: None,
                aws_auth: None,
            }],
            ..ProxyConfig::default()
        };
        let handle = start(config).await.unwrap();
        let token = handle.token.to_string();

        let mut stream = TcpStream::connect(("127.0.0.1", handle.port))
            .await
            .unwrap();
        let creds = {
            use base64::Engine;
            base64::engine::general_purpose::STANDARD.encode(format!("nono:{}", token))
        };
        // The client sends its own Authorization header. A transparent proxy
        // forwards it unchanged.
        let request = format!(
            "GET http://127.0.0.1:{}/data HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nProxy-Authorization: Basic {}\r\nAuthorization: Bearer client-token\r\n\r\n",
            origin_addr.port(),
            origin_addr.port(),
            creds
        );
        stream.write_all(request.as_bytes()).await.unwrap();

        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        let response_str = String::from_utf8_lossy(&response);
        // 200 (not 503) proves no credential resolution/injection was attempted.
        assert!(
            response_str.starts_with("HTTP/1.1 200"),
            "expected upstream 200 (no injection attempt), got: {}",
            response_str
        );

        let received = origin_rx.await.unwrap();
        // The client's own credential must survive verbatim, unmodified.
        assert!(
            received.contains("Authorization: Bearer client-token"),
            "client Authorization must be forwarded verbatim: {received:?}"
        );

        // The audit event must record that no managed credential was active.
        let events = handle.drain_audit_events();
        let l7 = events
            .iter()
            .find(|e| e.status == Some(200))
            .expect("expected an L7 audit event for the forwarded request");
        assert_eq!(
            l7.managed_credential_active,
            Some(false),
            "forward path must audit managed_credential_active=false: {l7:?}"
        );

        handle.shutdown();
    }

    /// Absolute-form http:// to a DENIED host returns 403 with an audit denial.
    #[tokio::test]
    async fn forward_http_denied_host_returns_403_and_audits() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpStream;

        // Allowlist a different host so 127.0.0.1 is denied.
        let config = ProxyConfig {
            allowed_hosts: vec!["example.com".to_string()],
            ..ProxyConfig::default()
        };
        let handle = start(config).await.unwrap();
        let token = handle.token.to_string();

        let mut stream = TcpStream::connect(("127.0.0.1", handle.port))
            .await
            .unwrap();
        let creds = {
            use base64::Engine;
            base64::engine::general_purpose::STANDARD.encode(format!("nono:{}", token))
        };
        let request = format!(
            "GET http://denied.example.org/secret HTTP/1.1\r\nHost: denied.example.org\r\nProxy-Authorization: Basic {}\r\n\r\n",
            creds
        );
        stream.write_all(request.as_bytes()).await.unwrap();

        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        let response_str = String::from_utf8_lossy(&response);
        assert!(
            response_str.starts_with("HTTP/1.1 403"),
            "expected 403 for denied host, got: {}",
            response_str
        );

        let events = handle.drain_audit_events();
        assert!(
            events
                .iter()
                .any(|e| e.decision == nono::undo::NetworkAuditDecision::Deny
                    && e.target == "denied.example.org"
                    && e.denial_category
                        == Some(nono::undo::NetworkAuditDenialCategory::HostDenied)),
            "expected a HostDenied audit event, got: {events:?}"
        );

        handle.shutdown();
    }

    /// Send one denied absolute-form request through a freshly started proxy
    /// and return the drained audit events.
    async fn denied_request_audit_events(
        enable_network_audit: bool,
    ) -> Vec<nono::undo::NetworkAuditEvent> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpStream;

        let config = ProxyConfig {
            allowed_hosts: vec!["example.com".to_string()],
            enable_network_audit,
            ..ProxyConfig::default()
        };
        let handle = start(config).await.unwrap();
        let token = handle.token.to_string();
        let mut stream = TcpStream::connect(("127.0.0.1", handle.port))
            .await
            .unwrap();
        let creds = {
            use base64::Engine;
            base64::engine::general_purpose::STANDARD.encode(format!("nono:{}", token))
        };
        let request = format!(
            "GET http://denied.example.org/secret HTTP/1.1\r\nHost: denied.example.org\r\nProxy-Authorization: Basic {}\r\n\r\n",
            creds
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        assert!(
            String::from_utf8_lossy(&response).starts_with("HTTP/1.1 403"),
            "the request must still be denied regardless of the audit toggle"
        );
        let events = handle.drain_audit_events();
        handle.shutdown();
        events
    }

    /// D-26 / #1682: `enable_network_audit = false` allocates no audit log,
    /// while the enforcement decision (403) is unchanged; `true` keeps the log.
    #[tokio::test]
    async fn network_audit_toggle_controls_audit_log_allocation() {
        let on = denied_request_audit_events(true).await;
        assert!(
            !on.is_empty(),
            "enable_network_audit=true must record the denial"
        );
        let off = denied_request_audit_events(false).await;
        assert!(
            off.is_empty(),
            "enable_network_audit=false must hold no audit log, got: {off:?}"
        );
    }

    /// Absolute-form https:// is rejected with guidance to use CONNECT.
    #[tokio::test]
    async fn forward_https_absolute_form_is_rejected_with_connect_guidance() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpStream;

        let config = ProxyConfig {
            allowed_hosts: vec!["example.com".to_string()],
            ..ProxyConfig::default()
        };
        let handle = start(config).await.unwrap();

        let mut stream = TcpStream::connect(("127.0.0.1", handle.port))
            .await
            .unwrap();
        let request = b"GET https://example.com/ HTTP/1.1\r\nHost: example.com\r\n\r\n";
        stream.write_all(request).await.unwrap();

        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        let response_str = String::from_utf8_lossy(&response);
        assert!(
            response_str.starts_with("HTTP/1.1 400"),
            "expected 400 for absolute-form https, got: {}",
            response_str
        );
        assert!(
            response_str.to_lowercase().contains("connect"),
            "response should direct the client to use CONNECT, got: {}",
            response_str
        );

        handle.shutdown();
    }

    /// Missing/invalid Proxy-Authorization with the strict filter active is
    /// rejected with 407 (matching the reverse-proxy no-credential branch).
    #[tokio::test]
    async fn forward_http_missing_proxy_auth_is_rejected_407() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpStream;

        let config = ProxyConfig {
            allowed_hosts: vec!["127.0.0.1".to_string()],
            ..ProxyConfig::default()
        };
        let handle = start(config).await.unwrap();

        let mut stream = TcpStream::connect(("127.0.0.1", handle.port))
            .await
            .unwrap();
        // No Proxy-Authorization header at all.
        let request = b"GET http://127.0.0.1:9/hello HTTP/1.1\r\nHost: 127.0.0.1:9\r\n\r\n";
        stream.write_all(request).await.unwrap();

        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        let response_str = String::from_utf8_lossy(&response);
        assert!(
            response_str.starts_with("HTTP/1.1 407"),
            "expected 407 for missing proxy auth, got: {}",
            response_str
        );

        let events = handle.drain_audit_events();
        assert!(
            events
                .iter()
                .any(|e| e.decision == nono::undo::NetworkAuditDecision::Deny
                    && e.denial_category
                        == Some(nono::undo::NetworkAuditDenialCategory::AuthenticationFailed)),
            "expected an AuthenticationFailed audit event, got: {events:?}"
        );

        handle.shutdown();
    }

    /// Regression guard: origin-form requests with routes configured still
    /// route to the reverse proxy (unaffected by the forward-proxy dispatch).
    ///
    /// Fork adaptation of upstream's assertion: upstream's `CredentialStore`
    /// returns a request-time 503 when a route's `credential_key` fails to
    /// resolve. This fork's `CredentialStore` resolves credentials once at
    /// startup and silently excludes routes whose credential could not be
    /// loaded (`ProxyHandle.loaded_routes`, documented in this file) rather
    /// than surfacing a 503 per-request — so the route falls back to
    /// `handle_reverse_proxy`'s no-credential branch (session-token-only L7
    /// filtering via `Proxy-Authorization`), which this request omits,
    /// yielding 407. The regression this test actually guards — that an
    /// origin-form request reaches the REVERSE handler, not the new
    /// forward-http path — is proven positively by the audit event's
    /// `route_id = Some("openai")`: only `handle_reverse_proxy`'s audit calls
    /// ever set `route_id`; `handle_forward_http` never does.
    #[tokio::test]
    async fn origin_form_request_still_routes_to_reverse_proxy() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpStream;

        let config = ProxyConfig {
            routes: vec![crate::config::RouteConfig {
                spiffe: None,
                prefix: "openai".to_string(),
                upstream: "https://api.openai.com".to_string(),
                credential_key: Some("env://NONO_TEST_TOTALLY_MISSING".to_string()),
                inject_mode: Default::default(),
                inject_header: "Authorization".to_string(),
                credential_format: Some("Bearer {}".to_string()),
                path_pattern: None,
                path_replacement: None,
                query_param_name: None,
                env_var: None,
                endpoint_rules: vec![],
                capture: None,
                endpoint_policy: None,
                tls_ca: None,
                oauth2: None,
                aws_auth: None,
            }],
            ..Default::default()
        };
        let handle = start(config).await.unwrap();

        let mut stream = TcpStream::connect(("127.0.0.1", handle.port))
            .await
            .unwrap();
        let request = b"GET /openai/v1/models HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer whatever\r\n\r\n";
        stream.write_all(request).await.unwrap();

        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        let response_str = String::from_utf8_lossy(&response);
        // Any structured HTTP answer (not a dropped socket / raw forward
        // failure) proves *a* handler answered; the audit event below proves
        // it was specifically the reverse handler.
        assert!(
            response_str.starts_with("HTTP/1.1 407"),
            "origin-form request must reach the reverse proxy (407 for this fork's \
             unresolved-credential-falls-back-to-no-credential-L7-auth behavior), \
             got: {}",
            response_str
        );

        let events = handle.drain_audit_events();
        assert!(
            events
                .iter()
                .any(|e| e.mode == nono::undo::NetworkAuditMode::Reverse
                    && e.route_id.as_deref() == Some("openai")),
            "expected a Reverse-mode audit event with route_id=openai — proves the \
             reverse handler, not handle_forward_http, handled this request \
             (handle_forward_http never sets route_id), got: {events:?}"
        );

        handle.shutdown();
    }

    // Fork divergence: test_intercept_lifecycle_end_to_end,
    // test_intercept_skipped_for_purely_declarative_routes,
    // test_intercept_setup_failure_degrades_without_aborting_proxy,
    // test_route_diagnostics_summarises_each_route omitted.
    // These tests require ProxyConfig::intercept_ca_dir, ProxyHandle::intercept_ca_path(),
    // ProxyHandle::route_diagnostics(), and RouteConfig fields
    // (proxy, tls_client_cert, tls_client_key) not present in this fork.
    // Deferred to a future plan porting the intercept surface.

    #[tokio::test]
    async fn test_proxy_env_vars() {
        let config = ProxyConfig::default();
        let handle = start(config).await.unwrap();

        let vars = handle.env_vars();
        let http_proxy = vars.iter().find(|(k, _)| k == "HTTP_PROXY");
        assert!(http_proxy.is_some());
        assert!(http_proxy.unwrap().1.starts_with("http://nono:"));

        let token_var = vars.iter().find(|(k, _)| k == "NONO_PROXY_TOKEN");
        assert!(token_var.is_some());
        assert_eq!(token_var.unwrap().1.len(), 64);

        let node_proxy_flag = vars.iter().find(|(k, _)| k == "NODE_USE_ENV_PROXY");
        assert!(
            node_proxy_flag.is_some(),
            "proxy env must set NODE_USE_ENV_PROXY for Node 20.6+ (undici 5.22+) built-in fetch()"
        );
        assert_eq!(
            node_proxy_flag.unwrap().1,
            "1",
            "NODE_USE_ENV_PROXY must be '1'"
        );

        handle.shutdown();
    }

    #[tokio::test]
    async fn test_proxy_credential_env_vars() {
        let config = ProxyConfig {
            routes: vec![crate::config::RouteConfig {
                spiffe: None,
                prefix: "openai".to_string(),
                upstream: "https://api.openai.com".to_string(),
                credential_key: None,
                inject_mode: crate::config::InjectMode::Header,
                inject_header: "Authorization".to_string(),
                credential_format: Some("Bearer {}".to_string()),
                path_pattern: None,
                path_replacement: None,
                query_param_name: None,
                env_var: None,
                endpoint_rules: vec![],
                tls_ca: None,
                oauth2: None,
                aws_auth: None,
                capture: None,
                endpoint_policy: None,
            }],
            ..Default::default()
        };
        let handle = start(config.clone()).await.unwrap();

        let vars = handle.credential_env_vars(&config);
        assert_eq!(vars.len(), 1);
        assert_eq!(vars[0].0, "OPENAI_BASE_URL");
        assert!(vars[0].1.contains("/openai"));

        handle.shutdown();
    }

    #[test]
    fn test_proxy_credential_env_vars_fallback_to_uppercase_key() {
        // When env_var is None and credential_key is set, the env var name
        // should be derived from uppercasing credential_key. This is the
        // backward-compatible path for keyring-backed credentials.
        let (shutdown_tx, _) = tokio::sync::watch::channel(false);
        let handle = ProxyHandle {
            state_weak: std::sync::Weak::new(),
            port: 12345,
            token: Zeroizing::new("test_token".to_string()),
            audit_log: Some(audit::new_audit_log()),
            shutdown_tx,
            loaded_routes: ["openai".to_string()].into_iter().collect(),
            no_proxy_hosts: Vec::new(),
            managed_loopback_upstream: false,
            canonical_no_proxy_hosts: Vec::new(),
            diagnostics: vec![],
            session_services: vec![],
            spiffe_routes: std::collections::HashSet::new(),
        };
        let config = ProxyConfig {
            routes: vec![crate::config::RouteConfig {
                spiffe: None,
                prefix: "openai".to_string(),
                upstream: "https://api.openai.com".to_string(),
                credential_key: Some("openai_api_key".to_string()),
                inject_mode: crate::config::InjectMode::Header,
                inject_header: "Authorization".to_string(),
                credential_format: Some("Bearer {}".to_string()),
                path_pattern: None,
                path_replacement: None,
                query_param_name: None,
                env_var: None, // No explicit env_var — should fall back to uppercase
                endpoint_rules: vec![],
                tls_ca: None,
                oauth2: None,
                aws_auth: None,
                capture: None,
                endpoint_policy: None,
            }],
            ..Default::default()
        };

        let vars = handle.credential_env_vars(&config);
        assert_eq!(vars.len(), 2); // BASE_URL + API_KEY

        // Should derive OPENAI_API_KEY from uppercasing "openai_api_key"
        let api_key_var = vars.iter().find(|(k, _)| k == "OPENAI_API_KEY");
        assert!(
            api_key_var.is_some(),
            "Should derive env var name from credential_key.to_uppercase()"
        );

        let (_, val) = api_key_var.expect("OPENAI_API_KEY should exist");
        assert_eq!(val, "test_token");
    }

    #[test]
    fn test_proxy_credential_env_vars_with_explicit_env_var() {
        // When env_var is set on a route, it should be used instead of
        // deriving from credential_key. This is essential for URI manager
        // credential refs (e.g., op://, apple-password://)
        // where uppercasing produces nonsensical env var names.
        //
        // We construct a ProxyHandle directly to test env var generation
        // without starting a real proxy (which would try to load credentials).
        let (shutdown_tx, _) = tokio::sync::watch::channel(false);
        let handle = ProxyHandle {
            state_weak: std::sync::Weak::new(),
            port: 12345,
            token: Zeroizing::new("test_token".to_string()),
            audit_log: Some(audit::new_audit_log()),
            shutdown_tx,
            loaded_routes: ["openai".to_string()].into_iter().collect(),
            no_proxy_hosts: Vec::new(),
            managed_loopback_upstream: false,
            canonical_no_proxy_hosts: Vec::new(),
            diagnostics: vec![],
            session_services: vec![],
            spiffe_routes: std::collections::HashSet::new(),
        };
        let config = ProxyConfig {
            routes: vec![crate::config::RouteConfig {
                spiffe: None,
                prefix: "openai".to_string(),
                upstream: "https://api.openai.com".to_string(),
                credential_key: Some("op://Development/OpenAI/credential".to_string()),
                inject_mode: crate::config::InjectMode::Header,
                inject_header: "Authorization".to_string(),
                credential_format: Some("Bearer {}".to_string()),
                path_pattern: None,
                path_replacement: None,
                query_param_name: None,
                env_var: Some("OPENAI_API_KEY".to_string()),
                endpoint_rules: vec![],
                tls_ca: None,
                oauth2: None,
                aws_auth: None,
                capture: None,
                endpoint_policy: None,
            }],
            ..Default::default()
        };

        let vars = handle.credential_env_vars(&config);
        assert_eq!(vars.len(), 2); // BASE_URL + API_KEY

        let api_key_var = vars.iter().find(|(k, _)| k == "OPENAI_API_KEY");
        assert!(
            api_key_var.is_some(),
            "Should use explicit env_var name, not derive from credential_key"
        );

        // Verify the value is the phantom token, not the real credential
        let (_, val) = api_key_var.expect("OPENAI_API_KEY var should exist");
        assert_eq!(val, "test_token");

        // Verify no nonsensical OP:// env var was generated
        let bad_var = vars.iter().find(|(k, _)| k.starts_with("OP://"));
        assert!(
            bad_var.is_none(),
            "Should not generate env var from op:// URI uppercase"
        );
    }

    // ── WR-01: direct `route.spiffe` (JWT) routes must not be invisible to
    //    `credential_env_vars()` / `route_diagnostics()` ────────────────────

    /// A route whose only credential is a direct `route.spiffe` (JWT-SVID)
    /// source — visible to `ProxyHandle` via `loaded_routes`/`spiffe_routes`
    /// (both populated from `CredentialStore::loaded_prefixes()`/
    /// `declared_spiffe_prefixes()` in `start()`) — must:
    /// 1. Still get its phantom API-key env var from `credential_env_vars()`
    ///    (the route is "loaded" even though no static credential exists).
    /// 2. Report a distinct `"cred: spiffe"` status from `route_diagnostics()`,
    ///    not the misleading `"cred: none"` (pre-fix) or the generic
    ///    `"cred: ok"` used for static credentials.
    ///
    /// Constructs `ProxyHandle` directly (mirroring the other tests in this
    /// module) rather than calling `start()`, since `start()` would drive
    /// `RouteStore::load()`'s live SPIRE Workload API connect for a real
    /// `route.spiffe` route — this test needs no live SPIRE agent.
    #[test]
    fn test_route_spiffe_visible_in_env_vars_and_diagnostics() {
        let (shutdown_tx, _) = tokio::sync::watch::channel(false);
        let handle = ProxyHandle {
            state_weak: std::sync::Weak::new(),
            port: 12345,
            token: Zeroizing::new("test_token".to_string()),
            audit_log: Some(audit::new_audit_log()),
            shutdown_tx,
            loaded_routes: ["inventory".to_string()].into_iter().collect(),
            spiffe_routes: ["inventory".to_string()].into_iter().collect(),
            no_proxy_hosts: Vec::new(),
            managed_loopback_upstream: false,
            canonical_no_proxy_hosts: Vec::new(),
            diagnostics: vec![],
            session_services: vec![],
        };
        let config = ProxyConfig {
            routes: vec![crate::config::RouteConfig {
                spiffe: Some(crate::config::SpiffeAuthConfig::Jwt {
                    workload_api_socket: "/tmp/nono-test-nonexistent-spire-agent-wr01-server.sock"
                        .to_string(),
                    audience: vec!["inventory.internal.example".to_string()],
                    inject_header: "Authorization".to_string(),
                    credential_format: None,
                    svid_hint: None,
                }),
                prefix: "inventory".to_string(),
                upstream: "https://inventory.internal.example".to_string(),
                credential_key: None,
                inject_mode: crate::config::InjectMode::Header,
                inject_header: "Authorization".to_string(),
                credential_format: None,
                path_pattern: None,
                path_replacement: None,
                query_param_name: None,
                env_var: Some("INVENTORY_API_KEY".to_string()),
                endpoint_rules: vec![],
                tls_ca: None,
                oauth2: None,
                aws_auth: None,
                capture: None,
                endpoint_policy: None,
            }],
            ..Default::default()
        };

        // 1. credential_env_vars() must emit BOTH the base URL and the
        //    phantom API-key env var — pre-fix, only BASE_URL was emitted
        //    because `loaded_routes` (sourced from `CredentialStore::
        //    loaded_prefixes()`) omitted a route.spiffe-only prefix.
        let vars = handle.credential_env_vars(&config);
        assert!(
            vars.iter().any(|(k, _)| k == "INVENTORY_BASE_URL"),
            "BASE_URL must always be set for a declared route: {vars:?}"
        );
        let api_key_var = vars.iter().find(|(k, _)| k == "INVENTORY_API_KEY");
        assert!(
            api_key_var.is_some(),
            "WR-01: a route.spiffe route must still get its phantom API-key env var: {vars:?}"
        );
        // The phantom value is the session token, never a real SVID/secret.
        assert_eq!(api_key_var.unwrap().1, "test_token");

        // 2. route_diagnostics() must report a distinct "cred: spiffe"
        //    status — not "cred: none" (the pre-fix bug) and not "cred: ok"
        //    (which would conflate it with a static credential).
        let rows = handle.route_diagnostics(&config);
        let (_, summary) = rows
            .iter()
            .find(|(prefix, _)| prefix == "inventory")
            .expect("inventory route must appear in route_diagnostics()");
        assert!(
            summary.contains("cred: spiffe"),
            "WR-01: route_diagnostics() must report \"cred: spiffe\" for a \
             direct-SPIFFE route, got: {summary}"
        );
        assert!(
            !summary.contains("cred: none"),
            "must not misreport a live managed credential as \"cred: none\": {summary}"
        );
    }

    #[test]
    fn test_proxy_credential_env_vars_skips_unloaded_routes() {
        // When a credential is unavailable (e.g., GITHUB_TOKEN not set),
        // the route should NOT inject a phantom token env var. Otherwise
        // the phantom token shadows valid credentials from other sources
        // like the system keyring. See: #234
        let (shutdown_tx, _) = tokio::sync::watch::channel(false);
        let handle = ProxyHandle {
            state_weak: std::sync::Weak::new(),
            port: 12345,
            token: Zeroizing::new("test_token".to_string()),
            audit_log: Some(audit::new_audit_log()),
            shutdown_tx,
            // Only "openai" was loaded; "github" credential was unavailable
            loaded_routes: ["openai".to_string()].into_iter().collect(),
            no_proxy_hosts: Vec::new(),
            managed_loopback_upstream: false,
            canonical_no_proxy_hosts: Vec::new(),
            diagnostics: vec![],
            session_services: vec![],
            spiffe_routes: std::collections::HashSet::new(),
        };
        let config = ProxyConfig {
            routes: vec![
                crate::config::RouteConfig {
                    spiffe: None,
                    prefix: "openai".to_string(),
                    upstream: "https://api.openai.com".to_string(),
                    credential_key: Some("openai_api_key".to_string()),
                    inject_mode: crate::config::InjectMode::Header,
                    inject_header: "Authorization".to_string(),
                    credential_format: Some("Bearer {}".to_string()),
                    path_pattern: None,
                    path_replacement: None,
                    query_param_name: None,
                    env_var: None,
                    endpoint_rules: vec![],
                    tls_ca: None,
                    oauth2: None,
                    aws_auth: None,
                    capture: None,
                    endpoint_policy: None,
                },
                crate::config::RouteConfig {
                    spiffe: None,
                    prefix: "github".to_string(),
                    upstream: "https://api.github.com".to_string(),
                    credential_key: Some("env://GITHUB_TOKEN".to_string()),
                    inject_mode: crate::config::InjectMode::Header,
                    inject_header: "Authorization".to_string(),
                    credential_format: Some("token {}".to_string()),
                    path_pattern: None,
                    path_replacement: None,
                    query_param_name: None,
                    env_var: Some("GITHUB_TOKEN".to_string()),
                    endpoint_rules: vec![],
                    tls_ca: None,
                    oauth2: None,
                    aws_auth: None,
                    capture: None,
                    endpoint_policy: None,
                },
            ],
            ..Default::default()
        };

        let vars = handle.credential_env_vars(&config);

        // openai should have BASE_URL + API_KEY (credential loaded)
        let openai_base = vars.iter().find(|(k, _)| k == "OPENAI_BASE_URL");
        assert!(openai_base.is_some(), "loaded route should have BASE_URL");
        let openai_key = vars.iter().find(|(k, _)| k == "OPENAI_API_KEY");
        assert!(openai_key.is_some(), "loaded route should have API key");

        // github should have BASE_URL (always set for declared routes) but
        // must NOT have GITHUB_TOKEN (credential was not loaded)
        let github_base = vars.iter().find(|(k, _)| k == "GITHUB_BASE_URL");
        assert!(
            github_base.is_some(),
            "declared route should still have BASE_URL"
        );
        let github_token = vars.iter().find(|(k, _)| k == "GITHUB_TOKEN");
        assert!(
            github_token.is_none(),
            "unloaded route must not inject phantom GITHUB_TOKEN"
        );
    }

    #[test]
    fn test_proxy_credential_env_vars_strips_slashes() {
        // When prefix includes leading/trailing slashes, the env var name
        // must not contain slashes and the URL must not double-slash.
        // Regression test for user-reported bug where "/anthropic" produced
        // "/ANTHROPIC_BASE_URL=http://127.0.0.1:PORT//anthropic".
        let (shutdown_tx, _) = tokio::sync::watch::channel(false);
        let handle = ProxyHandle {
            state_weak: std::sync::Weak::new(),
            port: 58406,
            token: Zeroizing::new("test_token".to_string()),
            audit_log: Some(audit::new_audit_log()),
            shutdown_tx,
            loaded_routes: std::collections::HashSet::new(),
            no_proxy_hosts: Vec::new(),
            managed_loopback_upstream: false,
            canonical_no_proxy_hosts: Vec::new(),
            diagnostics: vec![],
            session_services: vec![],
            spiffe_routes: std::collections::HashSet::new(),
        };

        // Test leading slash
        let config = ProxyConfig {
            routes: vec![crate::config::RouteConfig {
                spiffe: None,
                prefix: "/anthropic".to_string(),
                upstream: "https://api.anthropic.com".to_string(),
                credential_key: None,
                inject_mode: crate::config::InjectMode::Header,
                inject_header: "Authorization".to_string(),
                credential_format: Some("Bearer {}".to_string()),
                path_pattern: None,
                path_replacement: None,
                query_param_name: None,
                env_var: None,
                endpoint_rules: vec![],
                tls_ca: None,
                oauth2: None,
                aws_auth: None,
                capture: None,
                endpoint_policy: None,
            }],
            ..Default::default()
        };

        let vars = handle.credential_env_vars(&config);
        assert_eq!(vars.len(), 1);
        assert_eq!(
            vars[0].0, "ANTHROPIC_BASE_URL",
            "env var name must not have leading slash"
        );
        assert_eq!(
            vars[0].1, "http://127.0.0.1:58406/anthropic",
            "URL must not have double slash"
        );

        // Test trailing slash
        let config = ProxyConfig {
            routes: vec![crate::config::RouteConfig {
                spiffe: None,
                prefix: "openai/".to_string(),
                upstream: "https://api.openai.com".to_string(),
                credential_key: None,
                inject_mode: crate::config::InjectMode::Header,
                inject_header: "Authorization".to_string(),
                credential_format: Some("Bearer {}".to_string()),
                path_pattern: None,
                path_replacement: None,
                query_param_name: None,
                env_var: None,
                endpoint_rules: vec![],
                tls_ca: None,
                oauth2: None,
                aws_auth: None,
                capture: None,
                endpoint_policy: None,
            }],
            ..Default::default()
        };

        let vars = handle.credential_env_vars(&config);
        assert_eq!(
            vars[0].0, "OPENAI_BASE_URL",
            "env var name must not have trailing slash"
        );
        assert_eq!(
            vars[0].1, "http://127.0.0.1:58406/openai",
            "URL must not have trailing slash in path"
        );
    }

    #[test]
    fn test_anthropic_credential_phantom_token_regression() {
        // Regression test for issue #624: the built-in anthropic credential
        // entry had no env_var or credential_key, so ANTHROPIC_API_KEY was
        // never set to the phantom token. Only ANTHROPIC_BASE_URL was injected,
        // leaving the sandbox to send the host's real key directly.
        //
        // Fork adaptation: removed intercept_ca_path (not in fork's ProxyHandle),
        // proxy, tls_client_cert, tls_client_key (not in fork's RouteConfig).
        //
        // Pre-fix state: route in loaded_routes but no env_var / credential_key
        // => ANTHROPIC_API_KEY must NOT appear (demonstrates the bug).
        let (shutdown_tx, _) = tokio::sync::watch::channel(false);
        let handle_no_env_var = ProxyHandle {
            state_weak: std::sync::Weak::new(),
            port: 12345,
            token: Zeroizing::new("phantom".to_string()),
            audit_log: Some(audit::new_audit_log()),
            shutdown_tx: shutdown_tx.clone(),
            loaded_routes: ["anthropic".to_string()].into_iter().collect(),
            no_proxy_hosts: Vec::new(),
            managed_loopback_upstream: false,
            canonical_no_proxy_hosts: Vec::new(),
            diagnostics: vec![],
            session_services: vec![],
            spiffe_routes: std::collections::HashSet::new(),
        };
        let config_no_env_var = ProxyConfig {
            routes: vec![crate::config::RouteConfig {
                spiffe: None,
                prefix: "anthropic".to_string(),
                upstream: "https://api.anthropic.com".to_string(),
                credential_key: None,
                inject_mode: crate::config::InjectMode::Header,
                inject_header: "x-api-key".to_string(),
                credential_format: Some("{}".to_string()),
                path_pattern: None,
                path_replacement: None,
                query_param_name: None,
                env_var: None,
                endpoint_rules: vec![],
                tls_ca: None,
                oauth2: None,
                aws_auth: None,
                capture: None,
                endpoint_policy: None,
            }],
            ..Default::default()
        };
        let vars_no_env_var = handle_no_env_var.credential_env_vars(&config_no_env_var);
        assert!(
            vars_no_env_var
                .iter()
                .all(|(k, _)| k != "ANTHROPIC_API_KEY"),
            "pre-fix: ANTHROPIC_API_KEY must not be set when neither env_var nor credential_key is defined (bug reproduced)"
        );

        // Post-fix state: route has env_var = "ANTHROPIC_API_KEY"
        // => ANTHROPIC_API_KEY must be set to the phantom token.
        let (shutdown_tx2, _) = tokio::sync::watch::channel(false);
        let handle_fixed = ProxyHandle {
            state_weak: std::sync::Weak::new(),
            port: 12345,
            token: Zeroizing::new("phantom".to_string()),
            audit_log: Some(audit::new_audit_log()),
            shutdown_tx: shutdown_tx2,
            loaded_routes: ["anthropic".to_string()].into_iter().collect(),
            no_proxy_hosts: Vec::new(),
            managed_loopback_upstream: false,
            canonical_no_proxy_hosts: Vec::new(),
            diagnostics: vec![],
            session_services: vec![],
            spiffe_routes: std::collections::HashSet::new(),
        };
        let config_fixed = ProxyConfig {
            routes: vec![crate::config::RouteConfig {
                spiffe: None,
                prefix: "anthropic".to_string(),
                upstream: "https://api.anthropic.com".to_string(),
                credential_key: Some("ANTHROPIC_API_KEY".to_string()),
                inject_mode: crate::config::InjectMode::Header,
                inject_header: "x-api-key".to_string(),
                credential_format: Some("{}".to_string()),
                path_pattern: None,
                path_replacement: None,
                query_param_name: None,
                env_var: Some("ANTHROPIC_API_KEY".to_string()),
                endpoint_rules: vec![],
                tls_ca: None,
                oauth2: None,
                aws_auth: None,
                capture: None,
                endpoint_policy: None,
            }],
            ..Default::default()
        };
        let vars_fixed = handle_fixed.credential_env_vars(&config_fixed);
        let api_key_var = vars_fixed.iter().find(|(k, _)| k == "ANTHROPIC_API_KEY");
        assert!(
            api_key_var.is_some(),
            "post-fix: ANTHROPIC_API_KEY must be set to the phantom token"
        );
        assert_eq!(api_key_var.unwrap().1, "phantom");
    }

    #[test]
    fn test_no_proxy_excludes_credential_upstreams() {
        let (shutdown_tx, _) = tokio::sync::watch::channel(false);
        let handle = ProxyHandle {
            state_weak: std::sync::Weak::new(),
            port: 12345,
            token: Zeroizing::new("test_token".to_string()),
            audit_log: Some(audit::new_audit_log()),
            shutdown_tx,
            loaded_routes: std::collections::HashSet::new(),
            no_proxy_hosts: vec![
                "nats.internal:4222".to_string(),
                "opencode.internal:4096".to_string(),
            ],
            managed_loopback_upstream: false,
            canonical_no_proxy_hosts: Vec::new(),
            diagnostics: vec![],
            session_services: vec![],
            spiffe_routes: std::collections::HashSet::new(),
        };

        let vars = handle.env_vars();
        let no_proxy = vars.iter().find(|(k, _)| k == "NO_PROXY").unwrap();
        assert!(
            no_proxy.1.contains("nats.internal"),
            "non-credential host should be in NO_PROXY"
        );
        assert!(
            no_proxy.1.contains("opencode.internal"),
            "non-credential host should be in NO_PROXY"
        );
        assert!(
            no_proxy.1.contains("localhost"),
            "localhost should always be in NO_PROXY"
        );
    }

    #[test]
    fn test_no_proxy_empty_when_no_non_credential_hosts() {
        let (shutdown_tx, _) = tokio::sync::watch::channel(false);
        let handle = ProxyHandle {
            state_weak: std::sync::Weak::new(),
            port: 12345,
            token: Zeroizing::new("test_token".to_string()),
            audit_log: Some(audit::new_audit_log()),
            shutdown_tx,
            loaded_routes: std::collections::HashSet::new(),
            no_proxy_hosts: Vec::new(),
            managed_loopback_upstream: false,
            canonical_no_proxy_hosts: Vec::new(),
            diagnostics: vec![],
            session_services: vec![],
            spiffe_routes: std::collections::HashSet::new(),
        };

        let vars = handle.env_vars();
        let no_proxy = vars.iter().find(|(k, _)| k == "NO_PROXY").unwrap();
        assert_eq!(
            no_proxy.1, "localhost,127.0.0.1",
            "NO_PROXY should only contain loopback when no bypass hosts"
        );
    }

    // ========================================================================
    // #1415 (D-06/D-07) — push_no_proxy_entry pipeline regression coverage
    // ========================================================================

    /// D-07 regression proof: `#1415` replaces the fork's static
    /// `vec!["localhost", "127.0.0.1"]` NO_PROXY seed with the
    /// `push_no_proxy_entry` pipeline. This test proves that replacement did
    /// not silently drop the fork's pre-existing loopback-bypass behavior —
    /// with no profile-declared `no_proxy` entries and
    /// `managed_loopback_upstream: false`, both `localhost` and `127.0.0.1`
    /// must still appear in the child's `NO_PROXY` env var.
    #[test]
    fn no_proxy_pipeline_preserves_localhost_and_loopback_bypass() {
        let (shutdown_tx, _) = tokio::sync::watch::channel(false);
        let handle = ProxyHandle {
            state_weak: std::sync::Weak::new(),
            port: 12345,
            token: Zeroizing::new("test_token".to_string()),
            audit_log: Some(audit::new_audit_log()),
            shutdown_tx,
            loaded_routes: std::collections::HashSet::new(),
            no_proxy_hosts: Vec::new(),
            managed_loopback_upstream: false,
            canonical_no_proxy_hosts: Vec::new(),
            diagnostics: vec![],
            session_services: vec![],
            spiffe_routes: std::collections::HashSet::new(),
        };

        let vars = handle.env_vars();
        let no_proxy = vars.iter().find(|(k, _)| k == "NO_PROXY").unwrap();
        let entries: Vec<&str> = no_proxy.1.split(',').collect();
        assert!(
            entries.contains(&"localhost"),
            "localhost must survive the push_no_proxy_entry pipeline replacement (D-07): {}",
            no_proxy.1
        );
        assert!(
            entries.contains(&"127.0.0.1"),
            "127.0.0.1 must survive the push_no_proxy_entry pipeline replacement (D-07): {}",
            no_proxy.1
        );

        // lowercase `no_proxy` variant must carry the same value.
        let no_proxy_lower = vars.iter().find(|(k, _)| k == "no_proxy").unwrap();
        assert_eq!(no_proxy_lower.1, no_proxy.1);
    }

    /// Existing behavior must not regress: when a managed credential route
    /// targets a loopback upstream, loopback must be ABSENT from `NO_PROXY`
    /// so that traffic still traverses the proxy (for L7 filtering /
    /// credential injection) instead of connecting directly.
    #[test]
    fn no_proxy_pipeline_clears_loopback_when_managed_loopback_upstream() {
        let (shutdown_tx, _) = tokio::sync::watch::channel(false);
        let handle = ProxyHandle {
            state_weak: std::sync::Weak::new(),
            port: 12345,
            token: Zeroizing::new("test_token".to_string()),
            audit_log: Some(audit::new_audit_log()),
            shutdown_tx,
            loaded_routes: std::collections::HashSet::new(),
            no_proxy_hosts: Vec::new(),
            managed_loopback_upstream: true,
            canonical_no_proxy_hosts: Vec::new(),
            diagnostics: vec![],
            session_services: vec![],
            spiffe_routes: std::collections::HashSet::new(),
        };

        let vars = handle.env_vars();
        let no_proxy = vars.iter().find(|(k, _)| k == "NO_PROXY").unwrap();
        assert!(
            no_proxy.1.is_empty(),
            "NO_PROXY must be empty when managed_loopback_upstream is true: {}",
            no_proxy.1
        );
    }

    /// A no_proxy entry that survives the D-06 validators (Task 1) is
    /// appended to `NO_PROXY` via `push_no_proxy_entry`, and `NONO_NO_PROXY`
    /// (the canonical form) is present alongside `NO_PROXY` in the child env.
    #[test]
    fn no_proxy_pipeline_appends_validated_entry_and_emits_canonical_var() {
        let (shutdown_tx, _) = tokio::sync::watch::channel(false);
        let handle = ProxyHandle {
            state_weak: std::sync::Weak::new(),
            port: 12345,
            token: Zeroizing::new("test_token".to_string()),
            audit_log: Some(audit::new_audit_log()),
            shutdown_tx,
            loaded_routes: std::collections::HashSet::new(),
            no_proxy_hosts: vec!["redis".to_string()],
            managed_loopback_upstream: false,
            canonical_no_proxy_hosts: vec!["redis".to_string()],
            diagnostics: vec![],
            session_services: vec![],
            spiffe_routes: std::collections::HashSet::new(),
        };

        let vars = handle.env_vars();
        let no_proxy = vars.iter().find(|(k, _)| k == "NO_PROXY").unwrap();
        assert!(
            no_proxy.1.split(',').any(|h| h == "redis"),
            "validated no_proxy entry must be appended to NO_PROXY via push_no_proxy_entry: {}",
            no_proxy.1
        );

        let nono_no_proxy = vars
            .iter()
            .find(|(k, _)| k == "NONO_NO_PROXY")
            .expect("NONO_NO_PROXY must be present alongside NO_PROXY");
        assert!(
            nono_no_proxy.1.split(',').any(|h| h == "redis"),
            "canonical no_proxy var must also carry the validated entry: {}",
            nono_no_proxy.1
        );
    }

    /// WR-04 defense in depth: `start()` itself must refuse an
    /// unauthenticated proxy on a non-loopback bind address, not rely on
    /// `nono proxy`'s CLI guard. `ProxyConfig` is `Deserialize` and the crate
    /// is published, so the invariant has to live at the enforcement
    /// boundary.
    #[tokio::test]
    async fn start_rejects_no_auth_on_non_loopback_bind() {
        let config = ProxyConfig {
            bind_addr: std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
            bind_port: 0,
            require_auth: false,
            ..Default::default()
        };
        match start(config).await {
            Err(ProxyError::Config(msg)) => {
                assert!(
                    msg.contains("loopback"),
                    "error must name the loopback requirement: {msg}"
                );
            }
            Err(other) => panic!("expected ProxyError::Config, got: {other:?}"),
            Ok(handle) => {
                handle.shutdown();
                panic!("start() must refuse an open proxy reachable from other hosts");
            }
        }
    }

    /// The guard must not over-reach: `--no-auth` on loopback, and an
    /// authenticated non-loopback bind, both remain permitted.
    #[tokio::test]
    async fn start_allows_no_auth_on_loopback_and_auth_on_any_bind() {
        let loopback_no_auth = ProxyConfig {
            bind_addr: std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            bind_port: 0,
            require_auth: false,
            ..Default::default()
        };
        assert!(validate_auth_bind_pairing(&loopback_no_auth).is_ok());

        let remote_with_auth = ProxyConfig {
            bind_addr: std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
            bind_port: 0,
            require_auth: true,
            ..Default::default()
        };
        assert!(validate_auth_bind_pairing(&remote_with_auth).is_ok());
    }

    /// Drive one absolute-form `http://` forward-proxy request with no
    /// `Proxy-Authorization` header and return whatever the proxy wrote back
    /// (possibly nothing, if it closed the connection).
    async fn forward_http_reply_without_auth(require_auth: bool) -> String {
        use tokio::io::AsyncReadExt;

        let config = ProxyConfig {
            bind_addr: std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            bind_port: 0,
            require_auth,
            ..Default::default()
        };
        let handle = match start(config).await {
            Ok(handle) => handle,
            Err(e) => panic!("proxy must start: {e:?}"),
        };

        let mut stream = match tokio::net::TcpStream::connect(("127.0.0.1", handle.port)).await {
            Ok(stream) => stream,
            Err(e) => {
                handle.shutdown();
                panic!("must connect to the proxy: {e}");
            }
        };
        let request = b"GET http://nono-wr13.invalid/ HTTP/1.1\r\nHost: nono-wr13.invalid\r\n\r\n";
        if let Err(e) = stream.write_all(request).await {
            handle.shutdown();
            panic!("must write the request: {e}");
        }

        let mut buf = vec![0u8; 512];
        let n = stream.read(&mut buf).await.unwrap_or(0);
        handle.shutdown();
        String::from_utf8_lossy(&buf[..n]).into_owned()
    }

    /// WR-13 control: with auth required (the default, and every sandboxed
    /// `run`/`shell`/`wrap` invocation), an unauthenticated forward-proxy
    /// request is still rejected with 407.
    #[tokio::test]
    async fn forward_http_requires_auth_by_default() {
        let reply = forward_http_reply_without_auth(true).await;
        assert!(
            reply.contains("407"),
            "forward-HTTP must still 407 when require_auth is true: {reply:?}"
        );
    }

    /// WR-13: `handle_forward_http` validated `Proxy-Authorization`
    /// unconditionally, so `--no-auth` — documented as "every request on the
    /// bind address is accepted without validating the session token" — did
    /// not apply to absolute-form `http://` forward-proxied requests. It is
    /// now gated on `require_auth`, like the other five request paths.
    #[tokio::test]
    async fn forward_http_honours_no_auth() {
        let reply = forward_http_reply_without_auth(false).await;
        assert!(
            !reply.contains("407"),
            "require_auth=false must not 407 a forward-HTTP request: {reply:?}"
        );
    }

    /// D-06 fail-closed proof: `start()` must reject a config whose
    /// `no_proxy` entry does not satisfy `validate_no_proxy_entry`'s
    /// grammar, before any listener is bound or `ProxyHandle` constructed.
    #[tokio::test]
    async fn start_rejects_no_proxy_entry_with_invalid_grammar() {
        let config = ProxyConfig {
            no_proxy: vec!["evil.com/path".to_string()],
            ..Default::default()
        };
        match start(config).await {
            Err(ProxyError::Config(_)) => {}
            Err(other) => panic!("expected ProxyError::Config, got: {other:?}"),
            Ok(handle) => {
                handle.shutdown();
                panic!("start() must reject a malformed no_proxy entry, not succeed");
            }
        }
    }

    /// Phase 122 NETH-03 / D-12 last choke point: `start()` must reject a
    /// `host:port` allow entry and a malformed deny entry before binding.
    #[tokio::test]
    async fn start_rejects_host_port_allow_and_malformed_deny_entries() {
        for config in [
            ProxyConfig {
                allowed_hosts: vec!["x.com:443".to_string()],
                ..Default::default()
            },
            ProxyConfig {
                allowed_hosts: vec!["*evil.com".to_string()],
                ..Default::default()
            },
            ProxyConfig {
                denied_hosts: vec!["evil.com:80-90".to_string()],
                ..Default::default()
            },
            ProxyConfig {
                strict_filter: true,
                allowed_hosts: vec!["x.com:443".to_string()],
                ..Default::default()
            },
        ] {
            match start(config).await {
                Err(ProxyError::Config(_)) => {}
                Err(other) => panic!("expected ProxyError::Config, got: {other:?}"),
                Ok(handle) => {
                    handle.shutdown();
                    panic!("start() must reject a malformed host entry, not succeed");
                }
            }
        }
    }

    /// D-06 fail-closed proof: `start()` must reject a `no_proxy` entry that
    /// overlaps `allowed_hosts` — without this guard the entry would
    /// silently defeat the allow_domain filter for the overlapping host.
    #[tokio::test]
    async fn start_rejects_no_proxy_entry_overlapping_allowed_host() {
        let config = ProxyConfig {
            allowed_hosts: vec!["api.example.com".to_string()],
            no_proxy: vec!["*.example.com".to_string()],
            ..Default::default()
        };
        match start(config).await {
            Err(ProxyError::Config(_)) => {}
            Err(other) => panic!("expected ProxyError::Config, got: {other:?}"),
            Ok(handle) => {
                handle.shutdown();
                panic!("start() must reject a no_proxy entry that overlaps an allowed_hosts entry");
            }
        }
    }

    /// D-06 fail-closed proof: `start()` must reject a `no_proxy` entry that
    /// overlaps a configured route upstream — route traffic must go through
    /// the proxy for L7 filtering / credential injection, so a bypass here
    /// is never valid.
    #[tokio::test]
    async fn start_rejects_no_proxy_entry_conflicting_with_route_upstream() {
        let config = ProxyConfig {
            no_proxy: vec!["*.openai.com".to_string()],
            routes: vec![crate::config::RouteConfig {
                spiffe: None,
                prefix: "openai".to_string(),
                upstream: "https://api.openai.com".to_string(),
                credential_key: Some("openai".to_string()),
                inject_mode: crate::config::InjectMode::Header,
                inject_header: "Authorization".to_string(),
                credential_format: Some("Bearer {}".to_string()),
                path_pattern: None,
                path_replacement: None,
                query_param_name: None,
                env_var: None,
                endpoint_rules: vec![],
                tls_ca: None,
                oauth2: None,
                aws_auth: None,
                capture: None,
                endpoint_policy: None,
            }],
            ..Default::default()
        };
        match start(config).await {
            Err(ProxyError::Config(_)) => {}
            Err(other) => panic!("expected ProxyError::Config, got: {other:?}"),
            Ok(handle) => {
                handle.shutdown();
                panic!("start() must reject a no_proxy entry that conflicts with a route upstream");
            }
        }
    }

    #[tokio::test]
    async fn test_no_proxy_empty_without_direct_connect_ports() {
        // When direct_connect_ports is empty (no --allow-connect-port),
        // allowed_hosts should NOT appear in NO_PROXY because the sandbox
        // blocks direct TCP and clients would fail to connect. See #760.
        let config = ProxyConfig {
            allowed_hosts: vec!["github.com".to_string()],
            ..Default::default()
        };
        let handle = start(config).await.unwrap();

        let vars = handle.env_vars();
        let no_proxy = vars.iter().find(|(k, _)| k == "NO_PROXY").unwrap();
        assert_eq!(
            no_proxy.1, "localhost,127.0.0.1",
            "allowed_hosts must not appear in NO_PROXY without direct_connect_ports"
        );

        handle.shutdown();
    }

    #[cfg(not(target_os = "macos"))]
    #[tokio::test]
    async fn test_no_proxy_includes_hosts_with_matching_connect_port() {
        // When direct_connect_ports includes port 443, allowed_hosts on
        // that port SHOULD appear in NO_PROXY (direct TCP is permitted).
        // macOS always returns empty NO_PROXY (Seatbelt blocks all direct outbound).
        //
        // #1415 (D-06) tightened smart-derived NO_PROXY entries to go
        // through the same `validate_no_proxy_entry` grammar as
        // operator-declared entries: a bare multi-label domain like
        // "github.com" is now filtered out as ambiguous (common HTTP
        // clients treat bare NO_PROXY domains as suffix matches), so this
        // test uses an IP literal — which the grammar accepts unambiguously
        // — to prove the "matching connect port bypasses the proxy"
        // mechanism still works post-absorb. See
        // `test_smart_no_proxy_entry_filters_ambiguous_bare_domains` for the
        // direct grammar-tightening coverage.
        let config = ProxyConfig {
            // Phase 122 D-12: a `host:port` allow entry is now a fatal load error
            // (see start_rejects_host_port_allow_and_malformed_deny_entries), so
            // the former `server.internal:4222` fixture is gone; ports reach the
            // smart-NO_PROXY derivation only via the implicit default of 443.
            allowed_hosts: vec!["203.0.113.5".to_string()],
            direct_connect_ports: vec![443],
            ..Default::default()
        };
        let handle = start(config).await.unwrap();

        let vars = handle.env_vars();
        let no_proxy = vars.iter().find(|(k, _)| k == "NO_PROXY").unwrap();
        assert!(
            no_proxy.1.contains("203.0.113.5"),
            "IP-literal host on port 443 should be in NO_PROXY when 443 is in direct_connect_ports"
        );

        handle.shutdown();
    }

    /// #1415 (D-06): smart-derived NO_PROXY candidates go through the same
    /// `validate_no_proxy_entry` grammar as operator-declared entries. Bare
    /// multi-label domains are filtered as ambiguous; single-label aliases,
    /// IP literals, and bracketed IPv6 literals survive; wildcard-prefixed
    /// entries are always filtered (a smart entry cannot safely widen to a
    /// bare-domain suffix bypass).
    #[test]
    fn test_smart_no_proxy_entry_filters_ambiguous_bare_domains() {
        assert_eq!(smart_no_proxy_entry("github.com"), None);
        assert_eq!(smart_no_proxy_entry("api.github.com:443"), None);
        assert_eq!(smart_no_proxy_entry("redis"), Some("redis".to_string()));
        assert_eq!(
            smart_no_proxy_entry("127.0.0.1"),
            Some("127.0.0.1".to_string())
        );
        assert_eq!(smart_no_proxy_entry("[::1]:443"), Some("::1".to_string()));
        assert_eq!(smart_no_proxy_entry("*.internal.example:443"), None);
    }

    /// Regression test: when `strict_filter` is true and `allowed_hosts` is
    /// empty, the proxy must deny CONNECT instead of falling back to allow-all.
    #[tokio::test]
    async fn test_strict_filter_with_empty_allowlist_denies_connect() {
        use tokio::io::AsyncReadExt;
        use tokio::net::TcpStream;

        let config = ProxyConfig {
            strict_filter: true,
            allowed_hosts: Vec::new(),
            ..ProxyConfig::default()
        };
        let handle = start(config).await.unwrap();
        let addr = format!("127.0.0.1:{}", handle.port);

        let mut stream = TcpStream::connect(&addr).await.unwrap();
        let request = b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\n";
        tokio::io::AsyncWriteExt::write_all(&mut stream, request)
            .await
            .unwrap();

        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        let response_str = String::from_utf8_lossy(&response);
        assert!(
            response_str.starts_with("HTTP/1.1 403"),
            "strict filter with empty allowlist must deny CONNECT, got: {}",
            response_str
        );

        let events = handle.drain_audit_events();
        assert!(
            events
                .iter()
                .any(|e| e.decision == nono::undo::NetworkAuditDecision::Deny
                    && e.target == "example.com"),
            "expected a Deny audit event for example.com, got: {:?}",
            events
        );

        handle.shutdown();
    }

    // ========================================================================
    // D-04/D-03 (113-CONTEXT.md, Plan 113-05): async RouteStore::load
    // call-site behavior + the fail-closed guard on non-SPIFFE-implementing
    // dispatch paths.
    // ========================================================================

    /// D-04 fail-closed proof at the `nono_proxy::server::start` call site
    /// (the production caller of `RouteStore::load`, distinct from
    /// `route.rs`'s own `test_load_spiffe_route_unreachable_socket_fails_whole_load`
    /// which exercises `RouteStore::load` directly): a SPIFFE-declared route
    /// pointing at an unreachable Workload API socket must make `start()`
    /// itself return `Err` — not panic, not hang, not silently start with a
    /// broken route — within `SpiffeJwtSource::connect`'s own bounded
    /// `initial_sync_timeout` (10s), proving the two new `.await`s
    /// (`RouteStore::load(&config.routes).await?`,
    /// `CredentialStore::load(&config.routes).await?`) propagate a real
    /// connect failure end-to-end rather than the async conversion having
    /// silently swallowed it.
    #[tokio::test]
    async fn start_fails_closed_on_unreachable_spiffe_socket() {
        use crate::config::SpiffeAuthConfig;

        let config = ProxyConfig {
            routes: vec![crate::config::RouteConfig {
                spiffe: Some(SpiffeAuthConfig::Jwt {
                    workload_api_socket: "/tmp/nono-test-113-05-nonexistent-spire-agent.sock"
                        .to_string(),
                    audience: vec!["test-audience".to_string()],
                    inject_header: "Authorization".to_string(),
                    credential_format: None,
                    svid_hint: None,
                }),
                prefix: "spiffe-svc".to_string(),
                upstream: "https://spiffe-upstream.invalid".to_string(),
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
                capture: None,
                endpoint_policy: None,
            }],
            ..Default::default()
        };

        let result = tokio::time::timeout(std::time::Duration::from_secs(30), start(config)).await;

        match result {
            Err(_) => panic!(
                "start() must not hang on an unreachable SPIFFE Workload API socket — timed \
                 out waiting for a bounded-time Err"
            ),
            Ok(Ok(handle)) => {
                handle.shutdown();
                panic!(
                    "start() must fail closed (Err) on an unreachable SPIFFE Workload API \
                     socket, not succeed"
                );
            }
            Ok(Err(_)) => {
                // Expected: RouteStore::load propagates the connect failure
                // and start() returns Err — no listener left bound, no
                // partially-initialized ProxyHandle escapes.
            }
        }
    }

    /// Test helper (D-03, Plan 113-05): spins up a live listener + dispatch
    /// loop directly against a caller-supplied `RouteStore`, bypassing
    /// `start()`'s `RouteStore::load()` call — the only way to exercise a
    /// `declares_spiffe: true` route's dispatch-time behavior end-to-end
    /// without a live SPIRE Workload API (`RouteStore::load` would
    /// otherwise await a real connect for any `spiffe`-declared route, see
    /// `start_fails_closed_on_unreachable_spiffe_socket` above). Mirrors
    /// `start()`'s TLS/pool/audit-log construction so the dispatch code
    /// under test runs against a `ProxyState` shaped identically to
    /// production.
    async fn spawn_state_for_d03_dispatch_test(
        config: ProxyConfig,
        route_store: RouteStore,
    ) -> (std::net::SocketAddr, audit::SharedAuditLog) {
        let (listener, addr, state, audit_log) = d03_listener_and_state(config, route_store).await;
        // Hold the sender for the life of the runtime: a closed shutdown
        // channel is a shutdown (126.1-37), and this helper has no handle.
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        tokio::spawn(async move {
            let _keep_alive = shutdown_tx;
            std::future::pending::<()>().await;
        });
        tokio::spawn(accept_loop(listener, state, shutdown_rx));

        (addr, audit_log)
    }

    /// Build the listener and a production-shaped `ProxyState` without
    /// starting an accept loop.
    async fn d03_listener_and_state(
        config: ProxyConfig,
        route_store: RouteStore,
    ) -> (
        TcpListener,
        std::net::SocketAddr,
        Arc<ProxyState>,
        audit::SharedAuditLog,
    ) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let session_token = token::generate_session_token().unwrap();
        let filter = ProxyFilter::allow_all();
        let root_store = route::build_base_root_store();
        let tls_config = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(root_store)
        .with_no_client_auth();
        let tls_config_arc: Arc<rustls::ClientConfig> = Arc::new(tls_config);
        let tls_connector = tokio_rustls::TlsConnector::from(Arc::clone(&tls_config_arc));
        let upstream_pool =
            crate::pool::UpstreamPool::new(Arc::clone(&tls_config_arc), config.enable_h2);
        let bypass_matcher = config
            .external_proxy
            .as_ref()
            .map(|ext| external::BypassMatcher::new(&ext.bypass_hosts))
            .unwrap_or_else(|| external::BypassMatcher::new(&[]));
        let audit_log = audit::new_audit_log();

        let state = Arc::new(ProxyState {
            header_read_timeout_ms: std::sync::atomic::AtomicU64::new(30_000),
            forward_idle_timeout_ms: std::sync::atomic::AtomicU64::new(30_000),
            forward_deadline_ms: std::sync::atomic::AtomicU64::new(300_000),
            filter,
            session_token,
            route_store,
            credential_store: CredentialStore::empty(),
            rate_limiter: crate::rate_limit::RouteRateLimiter::default(),
            config,
            tls_connector,
            default_tls_config: tls_config_arc,
            upstream_pool,
            active_connections: AtomicUsize::new(0),
            audit_log: Some(Arc::clone(&audit_log)),
            capture_store: crate::capture::CapturePhantomStore::new(),
            bypass_matcher,
            bound_port: addr.port(),
        });

        (listener, addr, state, audit_log)
    }

    /// Test helper: a `RouteStore` with exactly one `declares_spiffe: true`
    /// route at a known upstream `host:port`, built via
    /// `RouteStore::from_loaded_routes` (no live SPIRE agent required).
    fn spiffe_declared_route_store(upstream_host_port: &str) -> RouteStore {
        let mut routes = std::collections::HashMap::new();
        routes.insert(
            "spiffe-svc".to_string(),
            route::LoadedRoute {
                upstream: format!("https://{upstream_host_port}"),
                upstream_host_port: Some(upstream_host_port.to_string()),
                endpoint_rules: crate::config::CompiledEndpointRules::compile(&[]).unwrap(),
                endpoint_policy: crate::config::CompiledEndpointPolicy::compile(None, &[]).unwrap(),
                tls_connector: None,
                tls_client_config: None,
                tls_config_key: None,
                managed_auth: None,
                declares_spiffe: true,
                declares_capture: false,
                capture: None,
            },
        );
        RouteStore::from_loaded_routes(routes)
    }

    /// Test helper (D-06, Plan 114-07): a `RouteStore` with exactly one
    /// `declares_capture: true` route at a known upstream `host:port`.
    /// Unlike `spiffe_declared_route_store`, capture has zero live external
    /// dependency, so this could also be built via `RouteStore::load()` —
    /// `from_loaded_routes` is used anyway to mirror the SPIFFE helper's
    /// shape exactly and to reuse the same `spawn_state_for_d03_dispatch_test`
    /// fixture.
    fn capture_declared_route_store(upstream_host_port: &str) -> RouteStore {
        let mut routes = std::collections::HashMap::new();
        routes.insert(
            "capture-svc".to_string(),
            route::LoadedRoute {
                upstream: format!("https://{upstream_host_port}"),
                upstream_host_port: Some(upstream_host_port.to_string()),
                endpoint_rules: crate::config::CompiledEndpointRules::compile(&[]).unwrap(),
                endpoint_policy: crate::config::CompiledEndpointPolicy::compile(None, &[]).unwrap(),
                tls_connector: None,
                tls_client_config: None,
                tls_config_key: None,
                managed_auth: None,
                declares_spiffe: false,
                declares_capture: true,
                capture: Some(crate::config::CaptureConfig {
                    response_fields: vec![],
                    request_nonce_fields: vec![],
                    max_response_bytes: None,
                }),
            },
        );
        RouteStore::from_loaded_routes(routes)
    }

    /// D-03: a CONNECT tunnel targeting a SPIFFE-declared route's upstream
    /// is denied (403) with `denial_category: SpiffeUnsupportedPath`, never
    /// silently tunneled — on this fork's CONNECT path, which has no SPIFFE
    /// implementation of its own (D-01). `require_auth: false` proves the
    /// guard is unconditional: it fires even when session-token auth is
    /// disabled (`--no-auth`), and `external_proxy` is configured to prove
    /// the guard preempts all three CONNECT dispatch arms (external-proxy
    /// chain, bypass-route direct, non-bypass) — it runs before any of them
    /// are selected, using the same `first_line`-derived host:port every
    /// arm's own `parse_connect_target` would parse.
    #[tokio::test]
    async fn d03_connect_denies_spiffe_declared_route_upstream() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpStream;

        let upstream_host_port = "spiffe-upstream.invalid:9443";
        let route_store = spiffe_declared_route_store(upstream_host_port);
        let config = ProxyConfig {
            require_auth: false,
            external_proxy: Some(crate::config::ExternalProxyConfig {
                address: "127.0.0.1:1".to_string(),
                auth: None,
                bypass_hosts: vec![],
            }),
            ..Default::default()
        };
        let (addr, audit_log) = spawn_state_for_d03_dispatch_test(config, route_store).await;

        let mut stream = TcpStream::connect(addr).await.unwrap();
        let request =
            format!("CONNECT {upstream_host_port} HTTP/1.1\r\nHost: {upstream_host_port}\r\n\r\n");
        stream.write_all(request.as_bytes()).await.unwrap();

        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        let response_str = String::from_utf8_lossy(&response);
        assert!(
            response_str.starts_with("HTTP/1.1 403"),
            "CONNECT to a SPIFFE-declared route upstream must be denied (403), \
             even with require_auth=false and an external_proxy configured, got: {}",
            response_str
        );

        let events = audit::drain_audit_events(&audit_log);
        assert!(
            events
                .iter()
                .any(|e| e.decision == nono::undo::NetworkAuditDecision::Deny
                    && e.denial_category
                        == Some(nono::undo::NetworkAuditDenialCategory::SpiffeUnsupportedPath)),
            "expected a Deny audit event with denial_category=SpiffeUnsupportedPath, got: {:?}",
            events
        );
    }

    /// D-03: an absolute-form `http://` forward-proxy request targeting a
    /// SPIFFE-declared route's upstream is denied (403) with
    /// `denial_category: SpiffeUnsupportedPath`, never silently forwarded —
    /// `handle_forward_http` has no SPIFFE implementation of its own (D-01;
    /// this is the exact WR-13 defect shape D-03 exists to prevent, for an
    /// orthogonal check). `require_auth: false` proves the guard is
    /// unconditional — it fires even when session-token auth is disabled.
    #[tokio::test]
    async fn d03_forward_http_denies_spiffe_declared_route_upstream() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpStream;

        let upstream_host_port = "spiffe-upstream.invalid:9443";
        let route_store = spiffe_declared_route_store(upstream_host_port);
        let config = ProxyConfig {
            require_auth: false,
            ..Default::default()
        };
        let (addr, audit_log) = spawn_state_for_d03_dispatch_test(config, route_store).await;

        let mut stream = TcpStream::connect(addr).await.unwrap();
        let request = format!(
            "GET http://{upstream_host_port}/v1/models HTTP/1.1\r\nHost: {upstream_host_port}\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).await.unwrap();

        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        let response_str = String::from_utf8_lossy(&response);
        assert!(
            response_str.starts_with("HTTP/1.1 403"),
            "forward-HTTP to a SPIFFE-declared route upstream must be denied (403), \
             even with require_auth=false, got: {}",
            response_str
        );

        let events = audit::drain_audit_events(&audit_log);
        assert!(
            events
                .iter()
                .any(|e| e.decision == nono::undo::NetworkAuditDecision::Deny
                    && e.denial_category
                        == Some(nono::undo::NetworkAuditDenialCategory::SpiffeUnsupportedPath)),
            "expected a Deny audit event with denial_category=SpiffeUnsupportedPath, got: {:?}",
            events
        );
    }

    /// D-06 (114-CONTEXT.md): the ONE genuinely new guard this phase needs.
    /// An absolute-form `http://` forward-proxy request targeting an
    /// OAuth-capture-declared route's upstream is denied (403) with
    /// `denial_category: CaptureUnsupportedPath`, never silently forwarded —
    /// `handle_forward_http` has no buffer-and-rewrite enforcement point of
    /// its own (only the reverse-proxy relay sites do, Plans 114-05/114-06).
    /// `require_auth: false` proves the guard is unconditional — it fires
    /// even when session-token auth is disabled, mirroring
    /// `d03_forward_http_denies_spiffe_declared_route_upstream` exactly.
    #[tokio::test]
    async fn forward_http_denies_capture_declared_route_upstream() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpStream;

        let upstream_host_port = "capture-upstream.invalid:9443";
        let route_store = capture_declared_route_store(upstream_host_port);
        let config = ProxyConfig {
            require_auth: false,
            ..Default::default()
        };
        let (addr, audit_log) = spawn_state_for_d03_dispatch_test(config, route_store).await;

        let mut stream = TcpStream::connect(addr).await.unwrap();
        let request = format!(
            "GET http://{upstream_host_port}/token HTTP/1.1\r\nHost: {upstream_host_port}\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).await.unwrap();

        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        let response_str = String::from_utf8_lossy(&response);
        assert!(
            response_str.starts_with("HTTP/1.1 403"),
            "forward-HTTP to a capture-declared route upstream must be denied (403), \
             even with require_auth=false, got: {}",
            response_str
        );

        let events = audit::drain_audit_events(&audit_log);
        assert!(
            events
                .iter()
                .any(|e| e.decision == nono::undo::NetworkAuditDecision::Deny
                    && e.denial_category
                        == Some(nono::undo::NetworkAuditDenialCategory::CaptureUnsupportedPath)),
            "expected a Deny audit event with denial_category=CaptureUnsupportedPath, got: {:?}",
            events
        );
    }

    /// D-06's LOAD-BEARING PROPERTY, proven at the guard layer.
    ///
    /// `capture_declared_for_upstream()` matches HOST-ONLY, deliberately
    /// diverging from the SPIFFE sibling's exact `host:port` matching. This
    /// test is the reason that divergence exists: the route declares its
    /// upstream on port 9443, but the forward-HTTP request reaches the SAME
    /// HOST on a DIFFERENT port (443) and must STILL be denied.
    ///
    /// Without host-only matching this request would sail past the guard and
    /// the real OAuth token would reach the sandboxed client unrewritten —
    /// the exact bypass class upstream's `3c59c62e` hardening commit closed.
    /// The property is separately unit-tested one layer down
    /// (`route.rs::test_capture_declared_for_upstream_true_across_different_port`),
    /// but that proves the predicate, not that the GUARD consults it; a guard
    /// that narrowed the match to `host:port` would still pass that test while
    /// being fail-open here.
    ///
    /// `require_auth: false` again proves the guard is unconditional.
    #[tokio::test]
    async fn forward_http_denies_capture_declared_route_upstream_on_different_port() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpStream;

        // Route declares its upstream on :9443 ...
        let declared_host_port = "capture-upstream.invalid:9443";
        let route_store = capture_declared_route_store(declared_host_port);
        let config = ProxyConfig {
            require_auth: false,
            ..Default::default()
        };
        let (addr, audit_log) = spawn_state_for_d03_dispatch_test(config, route_store).await;

        // ... but the request reaches the same host on :443.
        let requested_host_port = "capture-upstream.invalid:443";
        assert_ne!(
            declared_host_port, requested_host_port,
            "sanity: this test is meaningless unless the ports genuinely differ"
        );

        let mut stream = TcpStream::connect(addr).await.unwrap();
        let request = format!(
            "GET http://{requested_host_port}/token HTTP/1.1\r\nHost: {requested_host_port}\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).await.unwrap();

        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        let response_str = String::from_utf8_lossy(&response);
        assert!(
            response_str.starts_with("HTTP/1.1 403"),
            "forward-HTTP to a capture-declared route's HOST on a DIFFERENT port must still be \
             denied (403) — host-only matching (D-06) is what makes this fail closed; got: {}",
            response_str
        );

        let events = audit::drain_audit_events(&audit_log);
        assert!(
            events
                .iter()
                .any(|e| e.decision == nono::undo::NetworkAuditDecision::Deny
                    && e.denial_category
                        == Some(nono::undo::NetworkAuditDenialCategory::CaptureUnsupportedPath)),
            "expected a Deny audit event with denial_category=CaptureUnsupportedPath, got: {:?}",
            events
        );
    }

    /// D-06: a negative control proving the new capture guard doesn't
    /// over-match. A route that declares neither `capture` nor `spiffe` must
    /// still be forwarded normally through `handle_forward_http` — the guard
    /// added in this plan must check `declares_capture` specifically, not
    /// merely "some route exists at this upstream" (which would regress
    /// `forward_http_allowed_host_is_forwarded`'s existing contract).
    #[tokio::test]
    async fn forward_http_non_capture_route_still_forwards() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpStream;

        let (origin_addr, origin_rx) = spawn_echo_origin().await;
        let origin_host_port = format!("127.0.0.1:{}", origin_addr.port());

        // A route IS configured at this exact upstream, but declares neither
        // capture nor spiffe — this is the over-match the negative control
        // guards against.
        let mut routes = std::collections::HashMap::new();
        routes.insert(
            "plain-svc".to_string(),
            route::LoadedRoute {
                upstream: format!("http://{origin_host_port}"),
                upstream_host_port: Some(origin_host_port.clone()),
                endpoint_rules: crate::config::CompiledEndpointRules::compile(&[]).unwrap(),
                endpoint_policy: crate::config::CompiledEndpointPolicy::compile(None, &[]).unwrap(),
                tls_connector: None,
                tls_client_config: None,
                tls_config_key: None,
                managed_auth: None,
                declares_spiffe: false,
                declares_capture: false,
                capture: None,
            },
        );
        let route_store = RouteStore::from_loaded_routes(routes);

        let config = ProxyConfig {
            require_auth: false,
            ..Default::default()
        };
        let (addr, _audit_log) = spawn_state_for_d03_dispatch_test(config, route_store).await;

        let mut stream = TcpStream::connect(addr).await.unwrap();
        let request = format!(
            "GET http://{origin_host_port}/hello HTTP/1.1\r\nHost: {origin_host_port}\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).await.unwrap();

        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        let response_str = String::from_utf8_lossy(&response);
        assert!(
            !response_str.starts_with("HTTP/1.1 403"),
            "a non-capture, non-SPIFFE route's upstream must still forward normally, got: {}",
            response_str
        );

        // The echo origin must have actually received the request — proof
        // the connection was forwarded, not just answered locally.
        let received = origin_rx.await.unwrap();
        assert!(
            received.starts_with("GET /hello HTTP/1.1"),
            "upstream should see the forwarded request, got: {received:?}"
        );
    }

    /// D-06: a CONNECT tunnel targeting a capture-declared route's upstream
    /// on its EXACT configured `host:port` is denied (403). This case is
    /// covered by the pre-existing `is_route_upstream` block on its own; the
    /// obligation this test proves is audit fidelity: the resulting denial's
    /// `denial_category` is `CaptureUnsupportedPath`, not the generic
    /// `ConnectBypassesL7` a non-capture route upstream would get — mirrors
    /// `d03_connect_denies_spiffe_declared_route_upstream`.
    ///
    /// The DIFFERENT-port case — the one that was actually fail-open — is
    /// `connect_denies_capture_declared_route_upstream_on_different_port`.
    #[tokio::test]
    async fn connect_denies_capture_declared_route_upstream() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpStream;

        let upstream_host_port = "capture-upstream.invalid:9443";
        let route_store = capture_declared_route_store(upstream_host_port);
        let config = ProxyConfig {
            require_auth: false,
            external_proxy: Some(crate::config::ExternalProxyConfig {
                address: "127.0.0.1:1".to_string(),
                auth: None,
                bypass_hosts: vec![],
            }),
            ..Default::default()
        };
        let (addr, audit_log) = spawn_state_for_d03_dispatch_test(config, route_store).await;

        let mut stream = TcpStream::connect(addr).await.unwrap();
        let request =
            format!("CONNECT {upstream_host_port} HTTP/1.1\r\nHost: {upstream_host_port}\r\n\r\n");
        stream.write_all(request.as_bytes()).await.unwrap();

        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        let response_str = String::from_utf8_lossy(&response);
        assert!(
            response_str.starts_with("HTTP/1.1 403"),
            "CONNECT to a capture-declared route upstream must be denied (403), \
             even with require_auth=false and an external_proxy configured, got: {}",
            response_str
        );

        let events = audit::drain_audit_events(&audit_log);
        assert!(
            events
                .iter()
                .any(|e| e.decision == nono::undo::NetworkAuditDecision::Deny
                    && e.denial_category
                        == Some(nono::undo::NetworkAuditDenialCategory::CaptureUnsupportedPath)),
            "expected a Deny audit event with denial_category=CaptureUnsupportedPath, got: {:?}",
            events
        );
    }

    /// CR-03 regression proof (114-REVIEW.md): the CONNECT arm's
    /// capture guard must be able to DENY, not merely relabel.
    ///
    /// `capture_declared_for_upstream()` matches HOST-ONLY by deliberate
    /// design (D-06), but it used to be evaluated INSIDE the exact-`host:port`
    /// `is_route_upstream()` gate, so its widening was dead on this path: it
    /// could only ever be true where the exact match had already fired. A
    /// `CONNECT` to a capture-declared host on ANY OTHER PORT fell through to
    /// `connect::handle_connect`, got a raw TLS tunnel, and the sandboxed
    /// agent completed the token exchange itself and received the REAL OAuth
    /// token with no rewrite.
    ///
    /// This is the bypass that mattered most: a token endpoint is `https`, so
    /// CONNECT is how an agent actually reaches it, and the forward-HTTP
    /// guard (`forward_http_denies_capture_declared_route_upstream_on_different_port`,
    /// which DOES apply the wide predicate) cannot reach an `https` upstream
    /// at all.
    ///
    /// `external_proxy` is configured and `require_auth: false`, so the guard
    /// is proven unconditional across the CONNECT dispatch arms, mirroring
    /// `connect_denies_capture_declared_route_upstream`.
    #[tokio::test]
    async fn connect_denies_capture_declared_route_upstream_on_different_port() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpStream;

        // The route declares its upstream on :9443 ...
        let declared_host_port = "capture-upstream.invalid:9443";
        let route_store = capture_declared_route_store(declared_host_port);
        let config = ProxyConfig {
            require_auth: false,
            external_proxy: Some(crate::config::ExternalProxyConfig {
                address: "127.0.0.1:1".to_string(),
                auth: None,
                bypass_hosts: vec![],
            }),
            ..Default::default()
        };
        let (addr, audit_log) = spawn_state_for_d03_dispatch_test(config, route_store).await;

        // ... but CONNECT targets the same host on :443. `is_route_upstream`
        // (exact port) is FALSE here — only the host-only capture predicate
        // can deny this, which is exactly the property under test.
        let requested_host_port = "capture-upstream.invalid:443";
        assert_ne!(
            declared_host_port, requested_host_port,
            "sanity: this test is meaningless unless the ports genuinely differ"
        );

        let mut stream = TcpStream::connect(addr).await.unwrap();
        let request = format!(
            "CONNECT {requested_host_port} HTTP/1.1\r\nHost: {requested_host_port}\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).await.unwrap();

        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        let response_str = String::from_utf8_lossy(&response);
        assert!(
            response_str.starts_with("HTTP/1.1 403"),
            "CONNECT to a capture-declared route's HOST on a DIFFERENT port must be denied \
             (403) — otherwise the agent gets a raw TLS tunnel to the token endpoint and \
             receives the real OAuth token unrewritten; got: {}",
            response_str
        );

        let events = audit::drain_audit_events(&audit_log);
        assert!(
            events
                .iter()
                .any(|e| e.decision == nono::undo::NetworkAuditDecision::Deny
                    && e.denial_category
                        == Some(nono::undo::NetworkAuditDenialCategory::CaptureUnsupportedPath)),
            "expected a Deny audit event with denial_category=CaptureUnsupportedPath, got: {:?}",
            events
        );
    }

    /// CR-03 negative control: widening the CONNECT gate to an OR of the
    /// three predicates must not over-match. A route declaring neither
    /// `capture` nor `spiffe` must still be reachable by CONNECT on a port it
    /// does NOT declare — `is_route_upstream` is exact-port and stays exact,
    /// so nothing was narrowed and nothing new was blocked for plain routes.
    #[tokio::test]
    async fn connect_non_capture_route_on_different_port_is_not_blocked_by_the_guard() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpStream;

        let mut routes = std::collections::HashMap::new();
        routes.insert(
            "plain-svc".to_string(),
            route::LoadedRoute {
                upstream: "https://plain-upstream.invalid:9443".to_string(),
                upstream_host_port: Some("plain-upstream.invalid:9443".to_string()),
                endpoint_rules: crate::config::CompiledEndpointRules::compile(&[]).unwrap(),
                endpoint_policy: crate::config::CompiledEndpointPolicy::compile(None, &[]).unwrap(),
                tls_connector: None,
                tls_client_config: None,
                tls_config_key: None,
                managed_auth: None,
                declares_spiffe: false,
                declares_capture: false,
                capture: None,
            },
        );
        let route_store = RouteStore::from_loaded_routes(routes);
        let config = ProxyConfig {
            require_auth: false,
            ..Default::default()
        };
        let (addr, audit_log) = spawn_state_for_d03_dispatch_test(config, route_store).await;

        let mut stream = TcpStream::connect(addr).await.unwrap();
        // Same host, DIFFERENT port from the declared :9443.
        let request = "CONNECT plain-upstream.invalid:443 HTTP/1.1\r\n\
                       Host: plain-upstream.invalid:443\r\n\r\n";
        stream.write_all(request.as_bytes()).await.unwrap();

        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        let response_str = String::from_utf8_lossy(&response);

        let events = audit::drain_audit_events(&audit_log);
        assert!(
            !events.iter().any(|e| e.denial_category
                == Some(nono::undo::NetworkAuditDenialCategory::CaptureUnsupportedPath)
                || e.denial_category
                    == Some(nono::undo::NetworkAuditDenialCategory::ConnectBypassesL7)),
            "a plain route's host on a non-declared port must not be caught by the \
             route-upstream CONNECT guard (that guard stays exact-port); got: {:?} / {}",
            events,
            response_str
        );
    }

    // ---- WR-02: forward-HTTP error sinks (T-ovs-09) ---------------------------

    /// Client-supplied URLs commonly carry API keys in userinfo or the query.
    /// None of that may reach an error Display or a tracing event (the
    /// `Connection handler error` sink prints the error verbatim).
    #[tokio::test]
    #[allow(clippy::unwrap_used)]
    async fn wr02_forward_http_error_lacks_url_secret() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpStream;

        let (events, _guard) = crate::reverse::wr02_capture::install();

        // Direct: every error constructor in the two forward-HTTP parsers.
        for line in [
            "SECRET",
            "GET http://user:SECRET@host:99999/p?k=SECRET HTTP/1.1",
            "GET http://?k=SECRET HTTP/1.1",
            "GET http://[SECRET/ HTTP/1.1",
        ] {
            let e1 = parse_non_connect_target(line).err();
            let e2 = rewrite_absolute_to_origin_form(line).err();
            assert!(e1.is_some() && e2.is_some(), "{line}: both must fail");
            for e in [e1.unwrap(), e2.unwrap()] {
                assert!(
                    !e.to_string().contains("SECRET"),
                    "{line}: error leaked: {e}"
                );
            }
        }

        // Live: the server's own sink, over a real connection.
        let handle = start(ProxyConfig::default()).await.unwrap();
        let creds = {
            use base64::Engine;
            base64::engine::general_purpose::STANDARD.encode(format!("nono:{}", *handle.token))
        };
        let mut stream = TcpStream::connect(("127.0.0.1", handle.port))
            .await
            .unwrap();
        let request = format!(
            "GET http://user:SECRET@host:99999/p?k=SECRET HTTP/1.1\r\nProxy-Authorization: Basic {creds}\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut sink = Vec::new();
        let _ = stream.read_to_end(&mut sink).await;
        assert!(!String::from_utf8_lossy(&sink).contains("SECRET"));

        // The handler task logs after the stream closes; wait for that event so
        // the assertion below is not vacuous.
        let mut saw_sink = false;
        for _ in 0..100 {
            if crate::reverse::wr02_capture::snapshot(&events)
                .iter()
                .any(|l| l.contains("Connection handler error"))
            {
                saw_sink = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(saw_sink, "server error sink was never exercised");
        handle.shutdown();
        crate::reverse::wr02_capture::assert_clean(&events, &["SECRET"]);
    }

    /// Route upstreams may be configured with userinfo; neither the startup
    /// banner rows nor the route-load logs may print it (T-ovs-07).
    #[tokio::test]
    #[allow(clippy::unwrap_used)]
    async fn wr02_route_upstream_userinfo_not_logged() {
        let (events, _guard) = crate::reverse::wr02_capture::install();
        let config = ProxyConfig {
            routes: vec![crate::config::RouteConfig {
                spiffe: None,
                prefix: "svc".to_string(),
                upstream: "https://user:SECRET@api.example.com".to_string(),
                credential_key: None,
                inject_mode: crate::config::InjectMode::Header,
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
                capture: None,
                endpoint_policy: None,
            }],
            ..Default::default()
        };
        let handle = start(config.clone()).await.unwrap();
        let rows = handle.route_diagnostics(&config);
        assert!(!rows.is_empty(), "expected a summary row");
        for (prefix, summary) in &rows {
            assert!(
                !summary.contains("SECRET") && !prefix.contains("SECRET"),
                "banner row leaked userinfo: {summary}"
            );
        }
        handle.shutdown();
        crate::reverse::wr02_capture::assert_clean(&events, &["SECRET"]);
    }

    // ------------------------------------------------------------------
    // Phase 126.1 A-CR-01: strict request-header entry gate
    // ------------------------------------------------------------------

    /// A plain-TCP upstream that counts accepted connections and received
    /// bytes, so "nothing reached the upstream" is an observation.
    struct TcpRecorder {
        port: u16,
        accepted: Arc<AtomicUsize>,
        bytes: Arc<AtomicUsize>,
        requests: Arc<std::sync::Mutex<Vec<String>>>,
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for TcpRecorder {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    /// Accept loop: record each request header block, answer 200 with
    /// `Connection: close`. For a CONNECT tunnel the recorder sees the
    /// tunnelled bytes instead and answers the same way.
    async fn spawn_tcp_recorder() -> TcpRecorder {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let accepted = Arc::new(AtomicUsize::new(0));
        let bytes = Arc::new(AtomicUsize::new(0));
        let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (acc, byt, reqs) = (
            Arc::clone(&accepted),
            Arc::clone(&bytes),
            Arc::clone(&requests),
        );
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                acc.fetch_add(1, Ordering::SeqCst);
                let (byt, reqs) = (Arc::clone(&byt), Arc::clone(&reqs));
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match sock.read(&mut tmp).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                byt.fetch_add(n, Ordering::SeqCst);
                                buf.extend_from_slice(&tmp[..n]);
                            }
                        }
                    }
                    reqs.lock()
                        .unwrap()
                        .push(String::from_utf8_lossy(&buf).into_owned());
                    let _ = sock
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                        )
                        .await;
                    let _ = sock.flush().await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        TcpRecorder {
            port,
            accepted,
            bytes,
            requests,
            task,
        }
    }

    async fn send_raw(port: u16, request: &[u8]) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        s.write_all(request).await.unwrap();
        let mut buf = Vec::new();
        let _ =
            tokio::time::timeout(std::time::Duration::from_secs(10), s.read_to_end(&mut buf)).await;
        String::from_utf8_lossy(&buf).into_owned()
    }

    fn basic_creds(token: &str) -> String {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(format!("nono:{token}"))
    }

    /// The gate in `handle_connection` answers 400 to an obs-fold line and
    /// nothing reaches the upstream; the same well-formed request does.
    #[tokio::test]
    async fn header_strict_entry_gate_returns_400() {
        let up = spawn_tcp_recorder().await;
        let handle = start(ProxyConfig {
            allowed_hosts: vec!["127.0.0.1".to_string()],
            enable_network_audit: true,
            ..ProxyConfig::default()
        })
        .await
        .unwrap();
        let creds = basic_creds(&handle.token);
        let base = format!(
            "GET http://127.0.0.1:{p}/x HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nProxy-Authorization: Basic {creds}\r\n",
            p = up.port
        );
        let bad = format!("{base} Authorization: Bearer smuggled\r\n\r\n");
        let resp = send_raw(handle.port, bad.as_bytes()).await;
        assert!(resp.starts_with("HTTP/1.1 400"), "{resp:?}");
        assert_eq!(up.accepted.load(Ordering::SeqCst), 0);
        assert_eq!(up.bytes.load(Ordering::SeqCst), 0);
        let events = handle.drain_audit_events();
        assert!(
            events.iter().any(|e| e.denial_category
                == Some(nono::undo::NetworkAuditDenialCategory::MalformedRequest)),
            "{events:?}"
        );
        assert!(
            !format!("{events:?}").contains("smuggled"),
            "audit must not carry header values"
        );

        // Control: the same request without the fold reaches the upstream.
        let good = format!("{base}\r\n");
        let resp = send_raw(handle.port, good.as_bytes()).await;
        assert!(resp.starts_with("HTTP/1.1 200"), "{resp:?}");
        assert_eq!(up.accepted.load(Ordering::SeqCst), 1);
        let seen = up.requests.lock().unwrap().clone();
        assert!(seen[0].starts_with("GET /x HTTP/1.1"), "{seen:?}");
        handle.shutdown();
    }

    /// A-WR-01 forward sub-item: the forward path pins Host to the
    /// request-target authority (400, no upstream connect, on mismatch), adds
    /// Host when absent, and replaces the client's Content-Length with its own.
    #[tokio::test]
    async fn header_strict_forward_host_must_match_authority() {
        let up = spawn_tcp_recorder().await;
        let handle = start(ProxyConfig {
            allowed_hosts: vec!["127.0.0.1".to_string()],
            enable_network_audit: true,
            ..ProxyConfig::default()
        })
        .await
        .unwrap();
        let creds = basic_creds(&handle.token);
        let p = up.port;
        let req = |host_line: &str| {
            format!(
                "GET http://127.0.0.1:{p}/x HTTP/1.1\r\n{host_line}Proxy-Authorization: Basic {creds}\r\n\r\n"
            )
        };

        for bad in [
            "Host: gateway.example.com\r\n".to_string(),
            format!("Host: 127.0.0.1:{}\r\n", p.wrapping_add(1)),
            "Host: 127.0.0.1\r\n".to_string(),
            format!("Host: 127.0.0.1:{p}@gateway.example.com\r\n"),
        ] {
            let resp = send_raw(handle.port, req(&bad).as_bytes()).await;
            assert!(resp.starts_with("HTTP/1.1 400"), "{bad:?}: {resp:?}");
        }
        assert_eq!(
            up.accepted.load(Ordering::SeqCst),
            0,
            "a Host mismatch must never reach the upstream"
        );
        assert!(handle
            .drain_audit_events()
            .iter()
            .any(|e| e.denial_category
                == Some(nono::undo::NetworkAuditDenialCategory::MalformedRequest)));

        // Matching Host (case / default-port normalisation is covered by
        // header_strict_forward_host_matcher_table): forwarded unchanged.
        let resp = send_raw(
            handle.port,
            req(&format!("Host: 127.0.0.1:{p}\r\n")).as_bytes(),
        )
        .await;
        assert!(resp.starts_with("HTTP/1.1 200"), "{resp:?}");
        // Absent Host: the proxy adds exactly one, naming the authority.
        let resp = send_raw(handle.port, req("").as_bytes()).await;
        assert!(resp.starts_with("HTTP/1.1 200"), "{resp:?}");
        // Client Content-Length is replaced by the proxy's own.
        let post = format!(
            "POST http://127.0.0.1:{p}/x HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nContent-Length: 5\r\nProxy-Authorization: Basic {creds}\r\n\r\nhello"
        );
        let resp = send_raw(handle.port, post.as_bytes()).await;
        assert!(resp.starts_with("HTTP/1.1 200"), "{resp:?}");

        let seen = up.requests.lock().unwrap().clone();
        assert_eq!(seen.len(), 3, "{seen:?}");
        for r in &seen {
            let lower = r.to_ascii_lowercase();
            assert_eq!(lower.matches("\r\nhost:").count(), 1, "{r:?}");
            assert!(r.contains(&format!("\r\nHost: 127.0.0.1:{p}\r\n")), "{r:?}");
            assert!(!lower.contains("proxy-authorization"), "{r:?}");
        }
        assert_eq!(
            seen[2]
                .to_ascii_lowercase()
                .matches("content-length:")
                .count(),
            1,
            "{:?}",
            seen[2]
        );
        assert!(seen[2].contains("Content-Length: 5\r\n"), "{:?}", seen[2]);
        handle.shutdown();
    }

    // ------------------------------------------------------------------
    // Phase 126.1 A-CR-01 Task 3: entry-path matrix
    // ------------------------------------------------------------------

    /// TLS upstream for the reverse routes: certificate names `127.0.0.1`
    /// only; counts TCP accepts and decrypted request bytes, records every
    /// request header block, answers 200 and closes.
    struct TlsRecorder {
        port: u16,
        cert: rustls::pki_types::CertificateDer<'static>,
        accepted: Arc<AtomicUsize>,
        bytes: Arc<AtomicUsize>,
        requests: Arc<std::sync::Mutex<Vec<String>>>,
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for TlsRecorder {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    async fn spawn_tls_recorder() -> TlsRecorder {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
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
        let accepted = Arc::new(AtomicUsize::new(0));
        let bytes = Arc::new(AtomicUsize::new(0));
        let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (acc, byt, reqs) = (
            Arc::clone(&accepted),
            Arc::clone(&bytes),
            Arc::clone(&requests),
        );
        let task = tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = listener.accept().await else {
                    return;
                };
                acc.fetch_add(1, Ordering::SeqCst);
                let acceptor = acceptor.clone();
                let (byt, reqs) = (Arc::clone(&byt), Arc::clone(&reqs));
                tokio::spawn(async move {
                    let Ok(mut tls) = acceptor.accept(tcp).await else {
                        return;
                    };
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match tls.read(&mut tmp).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                byt.fetch_add(n, Ordering::SeqCst);
                                buf.extend_from_slice(&tmp[..n]);
                            }
                        }
                    }
                    reqs.lock()
                        .unwrap()
                        .push(String::from_utf8_lossy(&buf).into_owned());
                    let _ = tls
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                        )
                        .await;
                    let _ = tls.flush().await;
                    let _ = tls.shutdown().await;
                });
            }
        });
        TlsRecorder {
            port,
            cert: cert_der,
            accepted,
            bytes,
            requests,
            task,
        }
    }

    const MATRIX_AGENT_KEY: &str = "agentkey-MATRIX-1111-secret";

    /// A live proxy (the real `handle_connection` accept path) with a session
    /// injecting route `/svc/hometown`, a no-credential route `/plain`, and an
    /// upstream TLS trust that accepts the recorders' self-signed certs.
    struct MatrixProxy {
        port: u16,
        token: String,
        audit_log: audit::SharedAuditLog,
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for MatrixProxy {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    async fn spawn_matrix_proxy(session_up: &TlsRecorder, plain_up: &TlsRecorder) -> MatrixProxy {
        let route = |prefix: &str, port: u16| crate::config::RouteConfig {
            spiffe: None,
            prefix: prefix.to_string(),
            upstream: format!("https://127.0.0.1:{port}"),
            credential_key: None,
            inject_mode: crate::config::InjectMode::Header,
            inject_header: "Authorization".to_string(),
            credential_format: None,
            path_pattern: None,
            path_replacement: None,
            query_param_name: None,
            env_var: None,
            endpoint_rules: vec![],
            capture: None,
            endpoint_policy: None,
            tls_ca: None,
            oauth2: None,
            aws_auth: None,
        };
        let mut route_store = RouteStore::load(&[route("plain", plain_up.port)])
            .await
            .unwrap();
        let session_routes = RouteStore::load(&[route("svc/hometown", session_up.port)])
            .await
            .unwrap();
        route_store
            .merge_session_routes(
                session_routes,
                ["hometown.example.com".to_string()].into_iter().collect(),
            )
            .unwrap();
        let mut credential_store = CredentialStore::empty();
        let key = crate::agent_key::KeyMaterial::new(Zeroizing::new(MATRIX_AGENT_KEY.to_string()))
            .unwrap();
        credential_store
            .insert_session("svc/hometown", &key, "Authorization", 4_000_000_000)
            .unwrap();

        let mut roots = rustls::RootCertStore::empty();
        roots.add(session_up.cert.clone()).unwrap();
        roots.add(plain_up.cert.clone()).unwrap();
        let client_cfg = Arc::new(
            rustls::ClientConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth(),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let token = "matrix-session-token-7777".to_string();
        let audit_log = audit::new_audit_log();
        let state = Arc::new(ProxyState {
            header_read_timeout_ms: std::sync::atomic::AtomicU64::new(30_000),
            forward_idle_timeout_ms: std::sync::atomic::AtomicU64::new(30_000),
            forward_deadline_ms: std::sync::atomic::AtomicU64::new(300_000),
            filter: ProxyFilter::allow_all(),
            session_token: Zeroizing::new(token.clone()),
            route_store,
            credential_store,
            config: ProxyConfig::default(),
            tls_connector: tokio_rustls::TlsConnector::from(Arc::clone(&client_cfg)),
            default_tls_config: Arc::clone(&client_cfg),
            upstream_pool: crate::pool::UpstreamPool::new(Arc::clone(&client_cfg), false),
            active_connections: AtomicUsize::new(0),
            audit_log: Some(audit_log.clone()),
            capture_store: crate::capture::CapturePhantomStore::new(),
            rate_limiter: crate::rate_limit::RouteRateLimiter::default(),
            bypass_matcher: external::BypassMatcher::new(&[]),
            bound_port: port,
        });
        assert!(state.config.require_auth, "matrix runs with auth on");
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let state = Arc::clone(&state);
                tokio::spawn(async move {
                    let _ = handle_connection(stream, &state).await;
                });
            }
        });
        MatrixProxy {
            port,
            token,
            audit_log,
            task,
        }
    }

    /// What one (variant, entry path) cell observed.
    #[derive(Debug, Clone, PartialEq, Eq)]
    struct Cell {
        status: String,
        upstream_accepts: usize,
        upstream_bytes: usize,
        malformed_audit: bool,
    }

    /// The four entry paths, as a well-formed request head WITHOUT the final
    /// empty line, plus which recorder the path would reach.
    fn matrix_paths(proxy: &MatrixProxy, tcp_port: u16) -> Vec<(&'static str, String, usize)> {
        let tok = &proxy.token;
        let basic = basic_creds(tok);
        vec![
            (
                "reverse-session /svc/hometown (injected credential)",
                format!("GET /svc/hometown/v1/x HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {tok}\r\n"),
                0,
            ),
            (
                "reverse no-credential /plain",
                format!("GET /plain/v1/x HTTP/1.1\r\nHost: 127.0.0.1\r\nProxy-Authorization: Basic {basic}\r\n"),
                1,
            ),
            (
                "forward http://",
                format!("GET http://127.0.0.1:{tcp_port}/x HTTP/1.1\r\nHost: 127.0.0.1:{tcp_port}\r\nProxy-Authorization: Basic {basic}\r\n"),
                2,
            ),
            (
                "CONNECT",
                format!("CONNECT 127.0.0.1:{tcp_port} HTTP/1.1\r\nHost: 127.0.0.1:{tcp_port}\r\nProxy-Authorization: Basic {basic}\r\n"),
                2,
            ),
        ]
    }

    /// Request-head framing defects applied to a matrix path's head.
    #[derive(Debug, Clone, Copy)]
    enum FramingDefect {
        LfLessHeader,
        LongRequestLine,
        NonUtf8Header,
        NonUtf8Target,
        NulMethod,
        BadVersion,
    }

    /// Build the raw bytes for `defect` from a matrix path head
    /// (`METHOD TARGET HTTP/1.1\r\n<headers>`, no final empty line).
    fn framing_request(head: &str, defect: FramingDefect) -> Vec<u8> {
        let (line, rest) = head.split_once("\r\n").unwrap();
        let mut it = line.splitn(3, ' ');
        let (method, target, version) =
            (it.next().unwrap(), it.next().unwrap(), it.next().unwrap());
        match defect {
            FramingDefect::LfLessHeader => {
                let mut v = format!("{line}\r\n{rest}X: ").into_bytes();
                v.resize(v.len() + (128 * 1024), b'a');
                v
            }
            FramingDefect::LongRequestLine => {
                let mut v = format!("{method} /").into_bytes();
                v.resize(v.len() + (16 * 1024), b'a');
                v
            }
            FramingDefect::NonUtf8Header => {
                let mut v = format!("{line}\r\n{rest}X: ").into_bytes();
                v.extend_from_slice(b"\xff\r\n\r\n");
                v
            }
            FramingDefect::NonUtf8Target => {
                let mut v = format!("{method} {target}").into_bytes();
                v.push(0xff);
                v.extend_from_slice(format!(" {version}\r\n{rest}\r\n").as_bytes());
                v
            }
            FramingDefect::NulMethod => {
                format!("{method}\0X {target} {version}\r\n{rest}\r\n").into_bytes()
            }
            FramingDefect::BadVersion => {
                format!("{method} {target} HTTP/2.0\r\n{rest}\r\n").into_bytes()
            }
        }
    }

    /// Like `send_raw`, but tolerant of the proxy closing before the whole
    /// (deliberately oversize) request is written.
    async fn send_raw_lenient(port: u16, request: &[u8]) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        let _ = s.write_all(request).await;
        let mut buf = Vec::new();
        let _ =
            tokio::time::timeout(std::time::Duration::from_secs(10), s.read_to_end(&mut buf)).await;
        String::from_utf8_lossy(&buf).into_owned()
    }

    #[derive(Debug, PartialEq, Eq)]
    enum RequestHeadKind {
        Disconnected,
        LineTooLong,
        TooLarge,
        Truncated,
        Complete,
    }

    /// Run `read_request_head` over an in-memory slice (an exact byte
    /// counter): returns the outcome kind and the bytes consumed.
    async fn head_of(data: &[u8]) -> (RequestHeadKind, usize) {
        let mut r: &[u8] = data;
        let head = read_request_head(&mut r).await.unwrap();
        let kind = match head {
            RequestHead::Disconnected => RequestHeadKind::Disconnected,
            RequestHead::LineTooLong(_) => RequestHeadKind::LineTooLong,
            RequestHead::TooLarge(_) => RequestHeadKind::TooLarge,
            RequestHead::Truncated(_) => RequestHeadKind::Truncated,
            RequestHead::Complete { .. } => RequestHeadKind::Complete,
        };
        (kind, data.len() - r.len())
    }

    #[tokio::test]
    async fn header_line_bound_lf_less_header() {
        let mut data = b"GET /svc/x/ HTTP/1.1\r\nX: ".to_vec();
        let first = data.len();
        data.resize(data.len() + (1024 * 1024), b'a');
        let (kind, consumed) = head_of(&data).await;
        assert_eq!(kind, RequestHeadKind::TooLarge);
        // request line + header budget + terminator/detection slack.
        assert!(
            consumed <= first + MAX_HEADER_SIZE + 3,
            "consumed {consumed}"
        );
    }

    #[tokio::test]
    async fn header_line_bound_lf_less_request_line() {
        let data = vec![b'G'; 1024 * 1024];
        let (kind, consumed) = head_of(&data).await;
        assert_eq!(kind, RequestHeadKind::LineTooLong);
        assert!(consumed <= MAX_REQUEST_LINE + 1, "consumed {consumed}");
    }

    #[tokio::test]
    async fn header_line_bound_exact_budget() {
        // Header lines of 1000 bytes (incl. CRLF) plus one filler line sized
        // so the block is exactly `total` bytes.
        let build = |total: usize| {
            let mut block = Vec::new();
            while total - block.len() > 1000 {
                block.extend_from_slice(format!("X: {}\r\n", "a".repeat(1000 - 5)).as_bytes());
            }
            let left = total - block.len();
            block.extend_from_slice(format!("Y: {}\r\n", "b".repeat(left - 5)).as_bytes());
            assert_eq!(block.len(), total);
            let mut data = b"GET / HTTP/1.1\r\n".to_vec();
            data.extend_from_slice(&block);
            data.extend_from_slice(b"\r\n");
            data
        };
        let (kind, _) = head_of(&build(MAX_HEADER_SIZE)).await;
        assert_eq!(kind, RequestHeadKind::Complete, "exactly the budget");
        let (kind, _) = head_of(&build(MAX_HEADER_SIZE + 1)).await;
        assert_eq!(kind, RequestHeadKind::TooLarge, "one byte over");
    }

    /// R3-A-IN-01: EOF before the blank line (including an LF-less final
    /// fragment and an LF-less request line) is `Truncated`, never `Complete`.
    #[tokio::test]
    async fn head_truncated_kinds() {
        for data in [
            &b"GET / HTTP/1.1\r\nHost: a\r\n"[..],
            b"GET / HTTP/1.1\r\nHost: a\r\nX-Partial",
            b"GET / HTTP/1.1\r\nHost: a\r\nX-Partial: v\r\n",
            b"GET / HTTP/1.1",
            b"GET / HTTP/1.1\r\n",
        ] {
            let (kind, _) = head_of(data).await;
            assert_eq!(kind, RequestHeadKind::Truncated, "{data:?}");
        }
        let (kind, _) = head_of(b"").await;
        assert_eq!(kind, RequestHeadKind::Disconnected);
    }

    /// R3-A-IN-01 end to end: a client that half-closes before the blank line
    /// gets a 400 and one MalformedRequest audit event; nothing goes upstream.
    #[tokio::test]
    async fn head_truncated_refused() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let session_up = spawn_tls_recorder().await;
        let plain_up = spawn_tls_recorder().await;
        let tcp_up = spawn_tcp_recorder().await;
        let proxy = spawn_matrix_proxy(&session_up, &plain_up).await;
        let creds = basic_creds(&proxy.token);
        let p = tcp_up.port;
        let complete = format!(
            "GET http://127.0.0.1:{p}/x HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nProxy-Authorization: Basic {creds}\r\n"
        );
        for tail in ["", "X-Partial"] {
            let _ = audit::drain_audit_events(&proxy.audit_log);
            let mut s = tokio::net::TcpStream::connect(("127.0.0.1", proxy.port))
                .await
                .unwrap();
            s.write_all(format!("{complete}{tail}").as_bytes())
                .await
                .unwrap();
            s.shutdown().await.unwrap();
            let mut buf = Vec::new();
            tokio::time::timeout(std::time::Duration::from_secs(10), s.read_to_end(&mut buf))
                .await
                .expect("proxy must answer a truncated head")
                .unwrap();
            let resp = String::from_utf8_lossy(&buf).into_owned();
            assert!(resp.starts_with("HTTP/1.1 400"), "{tail:?}: {resp:?}");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            let events = audit::drain_audit_events(&proxy.audit_log);
            let n = events
                .iter()
                .filter(|e| {
                    e.denial_category
                        == Some(nono::undo::NetworkAuditDenialCategory::MalformedRequest)
                })
                .count();
            assert_eq!(n, 1, "{tail:?}: {events:?}");
            assert_eq!(tcp_up.accepted.load(Ordering::SeqCst), 0, "{tail:?}");
            assert_eq!(tcp_up.bytes.load(Ordering::SeqCst), 0, "{tail:?}");
        }
    }

    /// A complete head with a body is unchanged: the same line and block
    /// bytes, and the body is left in the reader.
    #[tokio::test]
    async fn head_complete_still_ok() {
        let data = b"POST /a HTTP/1.1\r\nHost: a\r\nContent-Length: 3\r\n\r\nabc";
        let mut r: &[u8] = data;
        let RequestHead::Complete {
            first_line,
            header_bytes,
        } = read_request_head(&mut r).await.unwrap()
        else {
            panic!("expected a complete head");
        };
        assert_eq!(&first_line[..], b"POST /a HTTP/1.1\r\n");
        assert_eq!(&header_bytes[..], b"Host: a\r\nContent-Length: 3\r\n");
        assert_eq!(r, b"abc");
        // Bare-LF terminators are still complete.
        let mut r: &[u8] = b"GET / HTTP/1.1\nHost: a\n\n";
        assert!(matches!(
            read_request_head(&mut r).await.unwrap(),
            RequestHead::Complete { .. }
        ));
    }

    /// R3-A-IN-02: the head buffers are `Zeroizing`, allocated at their caps,
    /// and keep exactly that capacity after a maximal head (no reallocation
    /// can leave a freed copy of a credential-bearing line).
    #[tokio::test]
    async fn head_buffers_presized_no_realloc() {
        let mut data = b"GET /".to_vec();
        data.resize(MAX_REQUEST_LINE - 2, b'a');
        data.extend_from_slice(b"\r\n");
        let mut block = Vec::new();
        while MAX_HEADER_SIZE - block.len() > 1000 {
            block.extend_from_slice(format!("X: {}\r\n", "a".repeat(1000 - 5)).as_bytes());
        }
        let left = MAX_HEADER_SIZE - block.len();
        block.extend_from_slice(format!("Y: {}\r\n", "b".repeat(left - 5)).as_bytes());
        assert_eq!(block.len(), MAX_HEADER_SIZE);
        data.extend_from_slice(&block);
        data.extend_from_slice(b"\r\n");
        let mut r: &[u8] = &data;
        let RequestHead::Complete {
            first_line,
            header_bytes,
        } = read_request_head(&mut r).await.unwrap()
        else {
            panic!("expected a complete head");
        };
        let first_line: &Zeroizing<Vec<u8>> = &first_line;
        let header_bytes: &Zeroizing<Vec<u8>> = &header_bytes;
        assert_eq!(first_line.len(), MAX_REQUEST_LINE);
        assert_eq!(first_line.capacity(), REQUEST_LINE_BUF_CAP);
        assert_eq!(REQUEST_LINE_BUF_CAP, MAX_REQUEST_LINE + 1);
        assert_eq!(header_bytes.len(), MAX_HEADER_SIZE);
        assert_eq!(header_bytes.capacity(), HEADER_BLOCK_BUF_CAP);
        assert_eq!(HEADER_BLOCK_BUF_CAP, MAX_HEADER_SIZE + 3);

        // The read-ahead copy is exactly sized and zeroizing.
        let copy: Zeroizing<Vec<u8>> = read_ahead_copy(b"abc");
        assert_eq!(&copy[..], b"abc");
        assert_eq!(copy.capacity(), 3);
    }

    #[tokio::test]
    async fn request_line_strict_non_utf8_header_audited() {
        let up = spawn_tcp_recorder().await;
        let session_up = spawn_tls_recorder().await;
        let plain_up = spawn_tls_recorder().await;
        let proxy = spawn_matrix_proxy(&session_up, &plain_up).await;
        let creds = basic_creds(&proxy.token);
        let mut req = format!(
            "GET http://127.0.0.1:{p}/x HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nProxy-Authorization: Basic {creds}\r\nX: ",
            p = up.port
        )
        .into_bytes();
        req.extend_from_slice(b"\xff\r\n\r\n");
        let _ = audit::drain_audit_events(&proxy.audit_log);
        let resp = send_raw_lenient(proxy.port, &req).await;
        assert!(resp.starts_with("HTTP/1.1 400"), "{resp:?}");
        let events = audit::drain_audit_events(&proxy.audit_log);
        let n = events
            .iter()
            .filter(|e| {
                e.denial_category == Some(nono::undo::NetworkAuditDenialCategory::MalformedRequest)
            })
            .count();
        assert_eq!(n, 1, "{events:?}");
        assert_eq!(up.accepted.load(Ordering::SeqCst), 0);
    }

    /// Every malformed variant through every entry path: the SAME 400
    /// classification in all four cells, and nothing reaches any upstream.
    #[tokio::test]
    async fn header_strict_matrix_every_entry_path() {
        let session_up = spawn_tls_recorder().await;
        let plain_up = spawn_tls_recorder().await;
        let tcp_up = spawn_tcp_recorder().await;
        let proxy = spawn_matrix_proxy(&session_up, &plain_up).await;
        let tok = proxy.token.clone();

        let variants: Vec<(&str, String)> = vec![
            (
                "obs-fold Authorization",
                " Authorization: Bearer smuggled-user-cred\r\n".to_string(),
            ),
            (
                "Authorization : x",
                "Authorization : Bearer smuggled-user-cred\r\n".to_string(),
            ),
            (
                "duplicate Authorization",
                "Authorization: Bearer a\r\nAuthorization: Bearer smuggled-user-cred\r\n"
                    .to_string(),
            ),
            (
                "obs-fold Proxy-Authorization",
                format!(" Proxy-Authorization: Bearer {tok}\r\n"),
            ),
            (
                "duplicate Host",
                "Host: other-vhost.example\r\n".to_string(),
            ),
            (
                "duplicate Content-Length",
                "Content-Length: 0\r\nContent-Length: 0\r\n".to_string(),
            ),
            (
                "CL+TE",
                "Content-Length: 0\r\nTransfer-Encoding: chunked\r\n".to_string(),
            ),
            ("TE alone", "Transfer-Encoding: chunked\r\n".to_string()),
            ("Content-Length: +5", "Content-Length: +5\r\n".to_string()),
        ];
        let expected = Cell {
            status: "HTTP/1.1 400".to_string(),
            upstream_accepts: 0,
            upstream_bytes: 0,
            malformed_audit: true,
        };
        let recorders: [(&Arc<AtomicUsize>, &Arc<AtomicUsize>); 3] = [
            (&session_up.accepted, &session_up.bytes),
            (&plain_up.accepted, &plain_up.bytes),
            (&tcp_up.accepted, &tcp_up.bytes),
        ];

        let mut failures = Vec::new();
        for (variant, extra) in &variants {
            let mut row = Vec::new();
            for (path, head, rec) in matrix_paths(&proxy, tcp_up.port) {
                let (acc, byt) = recorders[rec];
                let (acc0, byt0) = (acc.load(Ordering::SeqCst), byt.load(Ordering::SeqCst));
                let _ = audit::drain_audit_events(&proxy.audit_log);
                let resp = send_raw(proxy.port, format!("{head}{extra}\r\n").as_bytes()).await;
                // Let any (wrongly) dispatched upstream leg land before
                // sampling the recorder.
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                let events = audit::drain_audit_events(&proxy.audit_log);
                let cell = Cell {
                    status: resp.chars().take(12).collect(),
                    upstream_accepts: acc.load(Ordering::SeqCst) - acc0,
                    upstream_bytes: byt.load(Ordering::SeqCst) - byt0,
                    malformed_audit: events.iter().any(|e| {
                        e.denial_category
                            == Some(nono::undo::NetworkAuditDenialCategory::MalformedRequest)
                    }),
                };
                row.push((path, cell));
            }
            let first = row[0].1.clone();
            if row.iter().any(|(_, c)| *c != first) || first != expected {
                failures.push(format!("{variant}: {row:?}"));
            }
        }
        // R2-A-WR-02 / IN-01 / IN-02 framing rows: the request line and the
        // byte-level head, through the same four paths. Each row must give
        // the SAME status on every path, an audit, and zero upstream bytes.
        let framing: Vec<(&str, &str, FramingDefect)> = vec![
            (
                "LF-less 128 KiB header line",
                "HTTP/1.1 431",
                FramingDefect::LfLessHeader,
            ),
            (
                "LF-less 16 KiB request line",
                "HTTP/1.1 414",
                FramingDefect::LongRequestLine,
            ),
            (
                "0xFF in a header value",
                "HTTP/1.1 400",
                FramingDefect::NonUtf8Header,
            ),
            (
                "0xFF in the target",
                "HTTP/1.1 400",
                FramingDefect::NonUtf8Target,
            ),
            (
                "NUL in the method",
                "HTTP/1.1 400",
                FramingDefect::NulMethod,
            ),
            (
                "HTTP/2.0 version",
                "HTTP/1.1 400",
                FramingDefect::BadVersion,
            ),
        ];
        for (variant, status, defect) in &framing {
            let expected = Cell {
                status: (*status).to_string(),
                upstream_accepts: 0,
                upstream_bytes: 0,
                malformed_audit: true,
            };
            let mut row = Vec::new();
            for (path, head, rec) in matrix_paths(&proxy, tcp_up.port) {
                let (acc, byt) = recorders[rec];
                let (acc0, byt0) = (acc.load(Ordering::SeqCst), byt.load(Ordering::SeqCst));
                let _ = audit::drain_audit_events(&proxy.audit_log);
                let resp = send_raw_lenient(proxy.port, &framing_request(&head, *defect)).await;
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                let events = audit::drain_audit_events(&proxy.audit_log);
                let cell = Cell {
                    status: resp.chars().take(12).collect(),
                    upstream_accepts: acc.load(Ordering::SeqCst) - acc0,
                    upstream_bytes: byt.load(Ordering::SeqCst) - byt0,
                    malformed_audit: events.iter().any(|e| {
                        e.denial_category
                            == Some(nono::undo::NetworkAuditDenialCategory::MalformedRequest)
                    }),
                };
                row.push((path, cell));
            }
            if row.iter().any(|(_, c)| *c != expected) {
                failures.push(format!("framing {variant}: {row:?}"));
            }
        }
        // Nothing reached any upstream across the whole matrix.
        let totals = (
            session_up.accepted.load(Ordering::SeqCst),
            plain_up.accepted.load(Ordering::SeqCst),
            tcp_up.accepted.load(Ordering::SeqCst),
        );
        assert!(
            failures.is_empty(),
            "classification must be the same 400 on every entry path:\n{}",
            failures.join("\n")
        );
        assert_eq!(
            totals,
            (0, 0, 0),
            "no malformed request may reach an upstream"
        );
    }

    /// Control rows: the same four paths with a well-formed block succeed,
    /// so the matrix's 400s come from the header rule, not from a broken
    /// harness.
    #[tokio::test]
    async fn header_strict_matrix_control_rows() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let session_up = spawn_tls_recorder().await;
        let plain_up = spawn_tls_recorder().await;
        let tcp_up = spawn_tcp_recorder().await;
        let proxy = spawn_matrix_proxy(&session_up, &plain_up).await;
        let paths = matrix_paths(&proxy, tcp_up.port);

        // Reverse session route: exactly one Authorization, the injected key.
        let resp = send_raw(proxy.port, format!("{}\r\n", paths[0].1).as_bytes()).await;
        assert!(resp.starts_with("HTTP/1.1 200"), "{resp:?}");
        let seen = session_up.requests.lock().unwrap().clone();
        assert_eq!(seen.len(), 1, "{seen:?}");
        let auth_lines: Vec<&str> = seen[0]
            .split("\r\n")
            .filter(|l| l.to_ascii_lowercase().starts_with("authorization:"))
            .collect();
        assert_eq!(
            auth_lines,
            [format!("Authorization: Bearer {MATRIX_AGENT_KEY}")]
        );
        assert!(
            !seen[0].contains(&proxy.token),
            "session token leaked upstream"
        );

        // Reverse no-credential route: the client's own Authorization passes
        // exactly once; the Proxy-Authorization does not.
        let resp = send_raw(
            proxy.port,
            format!("{}Authorization: Bearer client-real\r\n\r\n", paths[1].1).as_bytes(),
        )
        .await;
        assert!(resp.starts_with("HTTP/1.1 200"), "{resp:?}");
        let seen = plain_up.requests.lock().unwrap().clone();
        assert_eq!(seen.len(), 1, "{seen:?}");
        let auth_lines: Vec<&str> = seen[0]
            .split("\r\n")
            .filter(|l| l.to_ascii_lowercase().starts_with("authorization:"))
            .collect();
        assert_eq!(auth_lines, ["Authorization: Bearer client-real"]);
        assert!(!seen[0].to_ascii_lowercase().contains("proxy-authorization"));
        assert!(
            !seen[0].contains(&proxy.token),
            "session token leaked upstream"
        );

        // Forward: reaches the upstream with exactly one Host.
        let resp = send_raw(proxy.port, format!("{}\r\n", paths[2].1).as_bytes()).await;
        assert!(resp.starts_with("HTTP/1.1 200"), "{resp:?}");
        let seen = tcp_up.requests.lock().unwrap().clone();
        assert_eq!(seen.len(), 1, "{seen:?}");
        assert_eq!(
            seen[0]
                .split("\r\n")
                .filter(|l| l.to_ascii_lowercase().starts_with("host:"))
                .count(),
            1,
            "{seen:?}"
        );

        // CONNECT: tunnel established and bytes reach the upstream.
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", proxy.port))
            .await
            .unwrap();
        s.write_all(format!("{}\r\n", paths[3].1).as_bytes())
            .await
            .unwrap();
        let mut head = [0u8; 12];
        s.read_exact(&mut head).await.unwrap();
        assert_eq!(
            &head,
            b"HTTP/1.1 200",
            "{:?}",
            String::from_utf8_lossy(&head)
        );
        let mut rest = [0u8; 256];
        let _ = s.read(&mut rest).await.unwrap();
        s.write_all(b"GET /tunnelled HTTP/1.1\r\nHost: x\r\n\r\n")
            .await
            .unwrap();
        let mut buf = Vec::new();
        let _ =
            tokio::time::timeout(std::time::Duration::from_secs(10), s.read_to_end(&mut buf)).await;
        assert_eq!(tcp_up.accepted.load(Ordering::SeqCst), 2);
        let seen = tcp_up.requests.lock().unwrap().clone();
        assert!(seen[1].starts_with("GET /tunnelled"), "{seen:?}");
    }

    /// R3-A-WR-01 / R3-A-IN-03: a `Connection` nomination never removes a
    /// header the proxy writes itself, on the session route (injected
    /// Authorization) and on a plain reverse route.
    #[tokio::test]
    async fn header_pin_nomination_never_removes_proxy_owned() {
        let session_up = spawn_tls_recorder().await;
        let plain_up = spawn_tls_recorder().await;
        let tcp_up = spawn_tcp_recorder().await;
        let proxy = spawn_matrix_proxy(&session_up, &plain_up).await;
        let paths = matrix_paths(&proxy, tcp_up.port);
        let extra = "Connection: authorization, host, content-length\r\nContent-Length: 3\r\n";
        let post = |head: &str| {
            format!("{}{extra}\r\nabc", head.replacen("GET ", "POST ", 1)).into_bytes()
        };

        let resp = send_raw(proxy.port, &post(&paths[0].1)).await;
        assert!(resp.starts_with("HTTP/1.1 200"), "{resp:?}");
        let seen = session_up.requests.lock().unwrap().clone();
        assert_eq!(seen.len(), 1, "{seen:?}");
        assert_eq!(
            lines_named(&seen[0], "authorization"),
            vec![format!("Authorization: Bearer {MATRIX_AGENT_KEY}")],
            "{seen:?}"
        );
        assert_eq!(lines_named(&seen[0], "host").len(), 1, "{seen:?}");
        assert_eq!(
            lines_named(&seen[0], "content-length"),
            vec!["Content-Length: 3".to_string()],
            "{seen:?}"
        );
        assert!(!seen[0].contains(&proxy.token), "token leaked upstream");

        let resp = send_raw(proxy.port, &post(&paths[1].1)).await;
        assert!(resp.starts_with("HTTP/1.1 200"), "{resp:?}");
        let seen = plain_up.requests.lock().unwrap().clone();
        assert_eq!(seen.len(), 1, "{seen:?}");
        assert_eq!(lines_named(&seen[0], "host").len(), 1, "{seen:?}");
        assert_eq!(
            lines_named(&seen[0], "content-length"),
            vec!["Content-Length: 3".to_string()],
            "{seen:?}"
        );
    }

    /// R3-A-IN-03: on a non-session reverse route a header the client's
    /// `Connection` header nominates is dropped; other headers pass.
    #[tokio::test]
    async fn header_pin_reverse_drops_nominated() {
        let session_up = spawn_tls_recorder().await;
        let plain_up = spawn_tls_recorder().await;
        let tcp_up = spawn_tcp_recorder().await;
        let proxy = spawn_matrix_proxy(&session_up, &plain_up).await;
        let paths = matrix_paths(&proxy, tcp_up.port);
        let extra = "Connection: x-secret-hop\r\nX-Secret-Hop: 1\r\nX-Normal: 1\r\n";
        let resp = send_raw(proxy.port, format!("{}{extra}\r\n", paths[1].1).as_bytes()).await;
        assert!(resp.starts_with("HTTP/1.1 200"), "{resp:?}");
        let seen = plain_up.requests.lock().unwrap().clone();
        assert_eq!(seen.len(), 1, "{seen:?}");
        assert!(lines_named(&seen[0], "x-secret-hop").is_empty(), "{seen:?}");
        assert_eq!(
            lines_named(&seen[0], "x-normal"),
            vec!["X-Normal: 1".to_string()],
            "{seen:?}"
        );
    }

    // ------------------------------------------------------------------
    // Phase 126.1 plan 16: read deadlines (A-WR-04) and the state drop
    // proof (A-WR-03 runtime-leak sub-item)
    // ------------------------------------------------------------------

    /// A session proxy for the A-WR-03 / A-WR-04 lifetime tests. The key is
    /// never used: these tests only open idle connections.
    async fn plan16_session_proxy() -> ProxyHandle {
        crate::session_route::start_with_session_routes(
            ProxyConfig {
                allowed_hosts: vec!["hometown.example.com".to_string()],
                ..ProxyConfig::default()
            },
            crate::agent_key::KeyMaterial::new(Zeroizing::new(
                "agentkey-PLAN16-secret".to_string(),
            ))
            .unwrap(),
            4_000_000_000,
            &[0u8; 32],
            vec![crate::session_route::SessionRouteSpec {
                service: nono::ServiceId::Hometown,
                fqdn: "hometown.example.com".to_string(),
            }],
        )
        .await
        .unwrap()
    }

    /// Poll `weak` until the state is gone or `within` elapses.
    async fn state_gone_within(
        weak: &std::sync::Weak<ProxyState>,
        within: std::time::Duration,
    ) -> bool {
        let start = std::time::Instant::now();
        while start.elapsed() < within {
            if weak.upgrade().is_none() {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        weak.upgrade().is_none()
    }

    /// R3-A-WR-03: a session-route request held open by a stalling upstream
    /// (accepts TCP, never answers the TLS ClientHello; production bounds, no
    /// override) does not pin the agent key's `ProxyState` past `shutdown()`.
    #[tokio::test]
    async fn session_route_keepalive_state_dropped_after_shutdown() {
        use tokio::io::AsyncWriteExt;
        let stall = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let stall_port = stall.local_addr().unwrap().port();
        let accepted = Arc::new(AtomicUsize::new(0));
        let accepted_task = Arc::clone(&accepted);
        let stall_task = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((tcp, _)) = stall.accept().await {
                accepted_task.fetch_add(1, Ordering::SeqCst);
                held.push(tcp);
            }
        });

        let (routes, creds) =
            crate::session_route::session_stores_for_test(stall_port, 4_000_000_000).await;
        let (listener, addr, mut state, _audit) =
            d03_listener_and_state(ProxyConfig::default(), routes).await;
        Arc::get_mut(&mut state)
            .expect("state is not shared yet")
            .credential_store = creds;
        let token = state.session_token.to_string();
        let weak = Arc::downgrade(&state);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        tokio::spawn(accept_loop(listener, state, shutdown_rx));

        let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
        client
            .write_all(
                format!(
                    "GET /svc/hometown/v1/x HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\n\r\n"
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        // Wait until the proxy has dialled the upstream: the request is now
        // parked in the TLS handshake.
        let start = std::time::Instant::now();
        while accepted.load(Ordering::SeqCst) == 0 && start.elapsed().as_secs() < 5 {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(
            accepted.load(Ordering::SeqCst),
            1,
            "the session route must reach the stalling upstream"
        );
        assert!(
            weak.upgrade().is_some(),
            "non-vacuity: the held request pins the state while serving"
        );
        shutdown_tx.send(true).unwrap();
        assert!(
            state_gone_within(&weak, std::time::Duration::from_secs(2)).await,
            "ProxyState must be released by shutdown with a session request in flight"
        );
        drop(client);
        stall_task.abort();
    }

    /// A-WR-04: a client that connects and sends nothing is answered 408 and
    /// closed once the (test-shortened) header-read deadline fires.
    #[tokio::test]
    async fn header_read_deadline_idle_connection() {
        use tokio::io::AsyncReadExt;
        let handle = plan16_session_proxy().await;
        let timeout = std::time::Duration::from_millis(300);
        handle.set_header_read_timeout_for_test(timeout);
        let mut client = tokio::net::TcpStream::connect(("127.0.0.1", handle.port))
            .await
            .unwrap();
        let start = std::time::Instant::now();
        let mut buf = Vec::new();
        let read = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            client.read_to_end(&mut buf),
        )
        .await;
        let elapsed = start.elapsed();
        assert!(
            read.is_ok(),
            "an idle connection must be closed by the proxy, not left open"
        );
        let resp = String::from_utf8_lossy(&buf);
        assert!(
            resp.starts_with("HTTP/1.1 408"),
            "idle connection must get 408 at the deadline: {resp:?}"
        );
        assert!(
            elapsed >= std::time::Duration::from_millis(250),
            "closed before the deadline: {elapsed:?}"
        );
        assert!(
            elapsed < std::time::Duration::from_secs(3),
            "closed long after the deadline: {elapsed:?}"
        );
        handle.shutdown();
    }

    /// A-WR-03: with no client connection, shutdown drops the `ProxyState`
    /// (and every session `LoadedCredential` it owns, whose `Zeroizing`
    /// destructors then run). Disproves "the state is never dropped".
    #[tokio::test]
    async fn proxy_state_dropped_after_shutdown() {
        let handle = plan16_session_proxy().await;
        let weak = handle.state_weak();
        assert!(weak.upgrade().is_some(), "state is alive while serving");
        handle.shutdown();
        assert!(
            state_gone_within(&weak, std::time::Duration::from_secs(2)).await,
            "ProxyState must be dropped after shutdown"
        );
    }

    /// A-WR-03 / A-WR-04 (updated by 126.1-37): an idle client connection
    /// pins the state while the proxy runs, but no longer after shutdown: the
    /// shutdown cancels the connection task instead of waiting for the
    /// header-read deadline (set here to 30 s so a regression cannot pass by
    /// the deadline firing inside the bound).
    #[tokio::test]
    async fn proxy_state_dropped_after_idle_connection_deadline() {
        let handle = plan16_session_proxy().await;
        handle.set_header_read_timeout_for_test(std::time::Duration::from_secs(30));
        let weak = handle.state_weak();
        let client = tokio::net::TcpStream::connect(("127.0.0.1", handle.port))
            .await
            .unwrap();
        // Let the accept loop hand the connection to its task.
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        assert!(
            weak.upgrade().is_some(),
            "non-vacuity: the idle connection pins the state while serving"
        );
        handle.shutdown();
        assert!(
            state_gone_within(&weak, std::time::Duration::from_secs(2)).await,
            "ProxyState must be dropped by shutdown, long before the header deadline"
        );
        drop(client);
    }

    // ------------------------------------------------------------------
    // Phase 126.1 plan 37: shutdown cancels every connection task
    // ------------------------------------------------------------------

    /// R3-A (planner-found): a closed shutdown channel is a shutdown. The
    /// accept loop must end when the sender is dropped instead of looping on
    /// the immediately-ready `changed()` error.
    #[tokio::test]
    async fn proxy_lifetime_closed_channel_no_spin() {
        let (listener, _addr, state, _audit) =
            d03_listener_and_state(ProxyConfig::default(), RouteStore::empty()).await;
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let mut task = tokio::spawn(accept_loop(listener, state, shutdown_rx));
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(!task.is_finished(), "non-vacuity: loop serves while open");
        drop(shutdown_tx);
        let ended = tokio::time::timeout(std::time::Duration::from_secs(2), &mut task).await;
        if ended.is_err() {
            task.abort();
        }
        assert!(
            ended.is_ok(),
            "accept loop must end when the shutdown sender is dropped"
        );
    }

    /// R3-A: dropping the handle without `shutdown()` is a shutdown.
    #[tokio::test]
    async fn proxy_lifetime_handle_drop_is_shutdown() {
        let (handle, _creds) = forward_close_proxy().await;
        let weak = handle.state_weak();
        let port = handle.port;
        assert!(weak.upgrade().is_some());
        drop(handle);
        assert!(
            state_gone_within(&weak, std::time::Duration::from_secs(2)).await,
            "dropping the handle must end the accept loop and release the state"
        );
        let mut refused = false;
        for _ in 0..50 {
            if tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .is_err()
            {
                refused = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        }
        assert!(
            refused,
            "the listener must be closed after the handle drops"
        );
    }

    /// R3-A: a live CONNECT tunnel does not outlive `shutdown()`.
    #[tokio::test]
    async fn proxy_lifetime_shutdown_ends_connect_tunnel() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let echo = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let echo_port = echo.local_addr().unwrap().port();
        tokio::spawn(async move {
            if let Ok((mut sock, _)) = echo.accept().await {
                let mut buf = [0u8; 1024];
                while let Ok(n) = sock.read(&mut buf).await {
                    if n == 0 || sock.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            }
        });
        let (handle, creds) = forward_close_proxy().await;
        let weak = handle.state_weak();
        let mut client = tokio::net::TcpStream::connect(("127.0.0.1", handle.port))
            .await
            .unwrap();
        let request = format!(
            "CONNECT 127.0.0.1:{echo_port} HTTP/1.1\r\nHost: 127.0.0.1:{echo_port}\r\nProxy-Authorization: Basic {creds}\r\n\r\n"
        );
        client.write_all(request.as_bytes()).await.unwrap();
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            let n = tokio::time::timeout(std::time::Duration::from_secs(5), client.read(&mut byte))
                .await
                .expect("CONNECT reply must arrive")
                .unwrap();
            assert_eq!(n, 1, "unexpected EOF: {head:?}");
            head.push(byte[0]);
        }
        assert!(
            String::from_utf8_lossy(&head).starts_with("HTTP/1.1 200"),
            "{head:?}"
        );
        client.write_all(b"ping").await.unwrap();
        let mut echoed = [0u8; 4];
        client.read_exact(&mut echoed).await.unwrap();
        assert!(weak.upgrade().is_some(), "non-vacuity: tunnel pins state");
        handle.shutdown();
        assert!(
            state_gone_within(&weak, std::time::Duration::from_secs(2)).await,
            "a live CONNECT tunnel must not outlive shutdown"
        );
        let mut rest = Vec::new();
        let eof = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            client.read_to_end(&mut rest),
        )
        .await;
        assert!(eof.is_ok(), "client must see the tunnel closed");
    }

    /// R3-A: a forward request stalled on a silent origin does not outlive
    /// `shutdown()` (production-length timeouts, no override).
    #[tokio::test]
    async fn proxy_lifetime_shutdown_ends_stalled_forward() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let origin = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin_port = origin.local_addr().unwrap().port();
        tokio::spawn(async move {
            if let Ok((mut sock, _)) = origin.accept().await {
                let mut buf = [0u8; 4096];
                let _ = sock.read(&mut buf).await;
                tokio::time::sleep(std::time::Duration::from_secs(120)).await;
            }
        });
        let (handle, creds) = forward_close_proxy().await;
        let weak = handle.state_weak();
        let mut client = tokio::net::TcpStream::connect(("127.0.0.1", handle.port))
            .await
            .unwrap();
        let request = format!(
            "GET http://127.0.0.1:{origin_port}/s HTTP/1.1\r\nHost: 127.0.0.1:{origin_port}\r\nProxy-Authorization: Basic {creds}\r\n\r\n"
        );
        client.write_all(request.as_bytes()).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(weak.upgrade().is_some(), "non-vacuity: relay pins state");
        handle.shutdown();
        assert!(
            state_gone_within(&weak, std::time::Duration::from_secs(2)).await,
            "a stalled forward relay must not outlive shutdown"
        );
    }

    // ------------------------------------------------------------------
    // Phase 126.1 plan 37 task 2: forward write deadline, audited client
    // write error, mode-correct drained head rejections
    // ------------------------------------------------------------------

    /// R3-A-WR-02: an origin that accepts and never reads cannot pin the
    /// forward relay through the upstream WRITE; the deadline covers it.
    #[tokio::test]
    async fn forward_close_upstream_never_reads_deadline() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        // Tiny receive buffer so the proxy's write of a large body blocks.
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.set_recv_buffer_size(4096).unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let origin = socket.listen(8).unwrap();
        let origin_port = origin.local_addr().unwrap().port();
        tokio::spawn(async move {
            if let Ok((sock, _)) = origin.accept().await {
                // Hold the socket open and never read from it.
                tokio::time::sleep(std::time::Duration::from_secs(120)).await;
                drop(sock);
            }
        });
        let (handle, creds) = forward_close_proxy().await;
        handle.set_forward_timeouts_for_test(
            std::time::Duration::from_secs(30),
            std::time::Duration::from_secs(1),
        );
        let weak = handle.state_weak();
        let mut client = tokio::net::TcpStream::connect(("127.0.0.1", handle.port))
            .await
            .unwrap();
        let body_len = 15 * 1024 * 1024;
        let head = format!(
            "POST http://127.0.0.1:{origin_port}/w HTTP/1.1\r\nHost: 127.0.0.1:{origin_port}\r\nProxy-Authorization: Basic {creds}\r\nContent-Length: {body_len}\r\n\r\n"
        );
        client.write_all(head.as_bytes()).await.unwrap();
        let body = vec![b'a'; 64 * 1024];
        let mut sent = 0usize;
        let sending = async {
            while sent < body_len {
                client.write_all(&body).await?;
                sent += body.len();
            }
            Ok::<(), std::io::Error>(())
        };
        tokio::time::timeout(std::time::Duration::from_secs(20), sending)
            .await
            .expect("client body must be accepted by the proxy")
            .unwrap();
        let mut response = Vec::new();
        let start = std::time::Instant::now();
        let closed = tokio::time::timeout(
            std::time::Duration::from_secs(4),
            client.read_to_end(&mut response),
        )
        .await;
        assert!(
            closed.is_ok(),
            "the proxy must close within the relay deadline even though the origin never reads"
        );
        assert!(
            start.elapsed() < std::time::Duration::from_secs(4),
            "closed too late"
        );
        // R4-A-IN-04: the write timeout is a denial with fixed text and the
        // client is answered 502 (it was an allowed L7 event with status 502
        // and no response before plan 51).
        assert!(
            String::from_utf8_lossy(&response).starts_with("HTTP/1.1 502"),
            "{:?}",
            String::from_utf8_lossy(&response)
        );
        let events = handle.drain_audit_events();
        assert_single_forward_write_denial(&events, "upstream request write timed out");
        let state = weak.upgrade().expect("state alive");
        assert_eq!(
            state.active_connections.load(Ordering::Relaxed),
            0,
            "the connection slot must be released"
        );
        drop(state);
        handle.shutdown();
    }

    /// Exactly one audit event for 127.0.0.1: an `UpstreamConnectFailed`
    /// denial with the fixed `reason`, and no L7 (allowed) record.
    fn assert_single_forward_write_denial(events: &[nono::undo::NetworkAuditEvent], reason: &str) {
        let mine: Vec<_> = events.iter().filter(|e| e.target == "127.0.0.1").collect();
        assert_eq!(mine.len(), 1, "exactly one audit event: {events:?}");
        let e = mine[0];
        assert_eq!(e.decision, nono::undo::NetworkAuditDecision::Deny, "{e:?}");
        assert_eq!(
            e.denial_category,
            Some(nono::undo::NetworkAuditDenialCategory::UpstreamConnectFailed),
            "{e:?}"
        );
        assert_eq!(e.reason.as_deref(), Some(reason), "{e:?}");
        assert_eq!(e.status, None, "not an L7 success record: {e:?}");
    }

    /// Wait (bounded) until the proxy has released every connection slot.
    async fn slots_released(weak: &std::sync::Weak<ProxyState>) -> bool {
        for _ in 0..50 {
            let Some(state) = weak.upgrade() else {
                return true;
            };
            if state.active_connections.load(Ordering::Relaxed) == 0 {
                return true;
            }
            drop(state);
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        false
    }

    #[tokio::test]
    async fn forward_http_audit_on_cancel() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        // R6-A-WR-01: an origin that answers 200 and streams a body forever;
        // the client sends its request and never reads, so the forward
        // relay blocks writing to the client. Proxy shutdown then cancels the
        // connection task at that write. The request already reached the
        // origin, so exactly one `log_l7_request` record must remain, with
        // the status seen at the first chunk.
        let origin = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin_port = origin.local_addr().unwrap().port();
        let (head_tx, head_rx) = tokio::sync::oneshot::channel::<()>();
        let origin_task = tokio::spawn(async move {
            if let Ok((mut sock, _)) = origin.accept().await {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match sock.read(&mut tmp).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&tmp[..n]),
                    }
                }
                let _ = head_tx.send(());
                if sock
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000000000\r\n\r\n")
                    .await
                    .is_err()
                {
                    return;
                }
                let chunk = vec![b'z'; 64 * 1024];
                while sock.write_all(&chunk).await.is_ok() {}
            }
        });
        let (handle, creds) = forward_close_proxy().await;
        handle.set_forward_timeouts_for_test(
            std::time::Duration::from_secs(60),
            std::time::Duration::from_secs(120),
        );
        let weak = handle.state_weak();
        let mut client = tokio::net::TcpStream::connect(("127.0.0.1", handle.port))
            .await
            .unwrap();
        let head = format!(
            "GET http://127.0.0.1:{origin_port}/big HTTP/1.1\r\nHost: 127.0.0.1:{origin_port}\r\nProxy-Authorization: Basic {creds}\r\n\r\n"
        );
        client.write_all(head.as_bytes()).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(10), head_rx)
            .await
            .expect("non-vacuity: the request reached the origin")
            .unwrap();
        // Let the relay fill the client's socket and block on its write.
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        assert!(
            handle.drain_audit_events().is_empty(),
            "non-vacuity: the relay is still running (no record yet)"
        );
        handle.shutdown();
        assert!(
            slots_released(&weak).await,
            "the cancelled connection must release its slot"
        );
        let events = handle.drain_audit_events();
        assert_eq!(events.len(), 1, "exactly one record: {events:?}");
        let ev = &events[0];
        assert!(
            matches!(ev.decision, nono::undo::NetworkAuditDecision::Allow),
            "{ev:?}"
        );
        assert_eq!(ev.status, Some(200), "the status seen at the first chunk");
        assert_eq!(ev.target, "127.0.0.1");
        assert_eq!(ev.managed_credential_active, Some(false));
        drop(client);
        origin_task.abort();
    }

    /// R7-A-WR-01: an origin that accepts and never reads (tiny receive
    /// buffer) and a 16 MiB request body, so `handle_forward_http` blocks in
    /// its upstream write; proxy shutdown then cancels the connection task
    /// there, 300 ms after the proxy has taken the whole body. The guard is
    /// built before the write, so exactly one record remains: an allow with
    /// the unseen status (502).
    #[tokio::test]
    async fn cancel_during_upstream_write_forward() {
        use tokio::io::AsyncWriteExt;
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.set_recv_buffer_size(4096).unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let origin = socket.listen(8).unwrap();
        let origin_port = origin.local_addr().unwrap().port();
        let (accepted_tx, accepted_rx) = tokio::sync::oneshot::channel::<()>();
        let origin_task = tokio::spawn(async move {
            if let Ok((sock, _)) = origin.accept().await {
                let _ = accepted_tx.send(());
                // Hold the socket open and never read from it.
                tokio::time::sleep(std::time::Duration::from_secs(120)).await;
                drop(sock);
            }
        });
        let (handle, creds) = forward_close_proxy().await;
        handle.set_forward_timeouts_for_test(
            std::time::Duration::from_secs(30),
            std::time::Duration::from_secs(60),
        );
        let weak = handle.state_weak();
        let mut client = tokio::net::TcpStream::connect(("127.0.0.1", handle.port))
            .await
            .unwrap();
        let body_len = MAX_FORWARD_BODY;
        let head = format!(
            "POST http://127.0.0.1:{origin_port}/w HTTP/1.1\r\nHost: 127.0.0.1:{origin_port}\r\nProxy-Authorization: Basic {creds}\r\nContent-Length: {body_len}\r\n\r\n"
        );
        client.write_all(head.as_bytes()).await.unwrap();
        let body = vec![b'a'; 64 * 1024];
        let mut sent = 0usize;
        let sending = async {
            while sent < body_len {
                client.write_all(&body).await?;
                sent += body.len();
            }
            Ok::<(), std::io::Error>(())
        };
        tokio::time::timeout(std::time::Duration::from_secs(20), sending)
            .await
            .expect("client body must be accepted by the proxy")
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(10), accepted_rx)
            .await
            .expect("non-vacuity: the proxy contacted the origin")
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(
            handle.drain_audit_events().is_empty(),
            "non-vacuity: the handler is still blocked in the write (no record yet)"
        );
        assert!(weak.upgrade().is_some(), "non-vacuity: the handler is live");
        handle.shutdown();
        assert!(
            slots_released(&weak).await,
            "the cancelled connection must release its slot"
        );
        let events = handle.drain_audit_events();
        let mine: Vec<_> = events.iter().filter(|e| e.target == "127.0.0.1").collect();
        assert_eq!(mine.len(), 1, "exactly one record: {events:?}");
        let ev = mine[0];
        assert!(
            matches!(ev.decision, nono::undo::NetworkAuditDecision::Allow),
            "{ev:?}"
        );
        assert_eq!(
            ev.status,
            Some(reverse::STREAMING_STATUS_UNSEEN),
            "the unseen status: {ev:?}"
        );
        assert_eq!(ev.managed_credential_active, Some(false));
        drop(client);
        origin_task.abort();
    }

    /// R4-A-WR-01: an origin that reads the request head and then resets the
    /// connection while the body is being written gets the request audited
    /// once as a denial, and the client is answered 502.
    #[tokio::test]
    async fn forward_upstream_write_error_audited() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let origin = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin_port = origin.local_addr().unwrap().port();
        let (head_tx, head_rx) = tokio::sync::oneshot::channel::<bool>();
        tokio::spawn(async move {
            if let Ok((mut sock, _)) = origin.accept().await {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match sock.read(&mut tmp).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => buf.extend_from_slice(&tmp[..n]),
                    }
                }
                let _ = head_tx.send(buf.windows(4).any(|w| w == b"\r\n\r\n"));
                let _ = sock.set_zero_linger();
                drop(sock);
            }
        });
        let (handle, creds) = forward_close_proxy().await;
        let weak = handle.state_weak();
        let mut client = tokio::net::TcpStream::connect(("127.0.0.1", handle.port))
            .await
            .unwrap();
        let body_len = 10 * 1024 * 1024;
        let head = format!(
            "POST http://127.0.0.1:{origin_port}/r HTTP/1.1\r\nHost: 127.0.0.1:{origin_port}\r\nProxy-Authorization: Basic {creds}\r\nContent-Length: {body_len}\r\n\r\n"
        );
        client.write_all(head.as_bytes()).await.unwrap();
        let body = vec![b'a'; 64 * 1024];
        let mut sent = 0usize;
        while sent < body_len {
            client.write_all(&body).await.unwrap();
            sent += body.len();
        }
        let mut response = Vec::new();
        let read = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            client.read_to_end(&mut response),
        )
        .await;
        assert!(read.is_ok(), "the proxy must answer and close");
        assert!(
            head_rx.await.unwrap(),
            "non-vacuity: the head reached the origin"
        );
        assert!(
            String::from_utf8_lossy(&response).starts_with("HTTP/1.1 502"),
            "{:?}",
            String::from_utf8_lossy(&response)
        );
        let events = handle.drain_audit_events();
        assert_single_forward_write_denial(&events, "upstream request write failed");
        assert!(
            slots_released(&weak).await,
            "the connection slot must be released"
        );
        handle.shutdown();
    }

    /// R4-A-IN-04: an unrepresentable relay deadline is refused (502 and one
    /// denial), never a panic, and the connection slot is released.
    #[tokio::test]
    async fn forward_unrepresentable_deadline_refused() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let origin = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin_port = origin.local_addr().unwrap().port();
        tokio::spawn(async move {
            if let Ok((mut sock, _)) = origin.accept().await {
                let mut buf = [0u8; 4096];
                let _ = sock.read(&mut buf).await;
                let _ = sock
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                    .await;
            }
        });
        let (handle, creds) = forward_close_proxy().await;
        handle.set_forward_timeouts_for_test(std::time::Duration::MAX, std::time::Duration::MAX);
        let weak = handle.state_weak();
        let mut client = tokio::net::TcpStream::connect(("127.0.0.1", handle.port))
            .await
            .unwrap();
        let request = format!(
            "GET http://127.0.0.1:{origin_port}/d HTTP/1.1\r\nHost: 127.0.0.1:{origin_port}\r\nProxy-Authorization: Basic {creds}\r\n\r\n"
        );
        client.write_all(request.as_bytes()).await.unwrap();
        let mut response = Vec::new();
        let read = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            client.read_to_end(&mut response),
        )
        .await;
        assert!(read.is_ok(), "the proxy must answer and close");
        assert!(
            String::from_utf8_lossy(&response).starts_with("HTTP/1.1 502"),
            "{:?}",
            String::from_utf8_lossy(&response)
        );
        let events = handle.drain_audit_events();
        assert_single_forward_write_denial(&events, "forward response deadline out of range");
        assert!(
            slots_released(&weak).await,
            "a refused deadline must not panic the task and leak its slot"
        );
        handle.shutdown();
    }

    /// Log capture for the accept-loop warning count.
    #[derive(Clone, Default)]
    struct AcceptLogCapture(Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for AcceptLogCapture {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for AcceptLogCapture {
        type Writer = AcceptLogCapture;
        fn make_writer(&'a self) -> AcceptLogCapture {
            self.clone()
        }
    }

    /// R4-A-IN-02: an `accept()` that fails on every call (as `EMFILE` does)
    /// cannot spin the loop or flood the log, and a shutdown during the
    /// backoff ends the loop promptly. Driven through `run_accept_loop`, the
    /// loop `accept_loop` runs over the real listener.
    #[tokio::test]
    async fn accept_loop_error_backoff() {
        let cap = AcceptLogCapture::default();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::WARN)
            .with_ansi(false)
            .with_writer(cap.clone())
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);
        let attempts = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&attempts);
        let accept = move || {
            counted.fetch_add(1, Ordering::Relaxed);
            async {
                // A real accept polls the listener; yield like it would.
                tokio::task::yield_now().await;
                Err::<((), std::net::SocketAddr), _>(std::io::Error::other("simulated EMFILE"))
            }
        };
        let (tx, rx) = watch::channel(false);
        let driver = async {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            let n = attempts.load(Ordering::Relaxed);
            let stop_at = std::time::Instant::now();
            tx.send(true).unwrap();
            (n, stop_at)
        };
        let ((), (n, stop_at)) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(
                run_accept_loop(accept, |(), _| panic!("no connection is accepted"), rx),
                driver
            )
        })
        .await
        .expect("the accept loop must end on shutdown");
        let stop = stop_at.elapsed();
        assert!(
            (2..=15).contains(&n),
            "accepts attempted in 1 s: {n} (the backoff must pace them)"
        );
        assert!(
            stop < std::time::Duration::from_millis(200),
            "shutdown during the backoff took {stop:?}"
        );
        let log = String::from_utf8_lossy(&cap.0.lock().unwrap()).into_owned();
        let warns = log.matches("Accept error").count();
        assert!(
            (1..=2).contains(&warns),
            "accept-error warnings in 1 s: {warns}\n{log}"
        );
    }

    /// R4-A-IN-03: a connection task that panics while holding its slot
    /// still releases it.
    #[tokio::test]
    async fn connection_slot_released_on_panic() {
        let (handle, _creds) = forward_close_proxy().await;
        let state = handle.state_weak().upgrade().expect("state alive");
        let start = state.active_connections.load(Ordering::Relaxed);
        let slot = ConnectionSlot::acquire(Arc::clone(&state));
        assert_eq!(
            state.active_connections.load(Ordering::Relaxed),
            start + 1,
            "non-vacuity: the slot is taken"
        );
        let task = tokio::spawn(async move {
            let _slot = slot;
            panic!("simulated handler panic");
        });
        let joined = task.await;
        assert!(joined.is_err_and(|e| e.is_panic()), "the task must panic");
        assert_eq!(
            state.active_connections.load(Ordering::Relaxed),
            start,
            "a panicking connection task leaked its slot"
        );
        drop(state);
        handle.shutdown();
    }

    /// R6-A-IN-03: production's `spawn_connection` is exactly one statement,
    /// a call to `spawn_connection_with` whose handler calls
    /// `handle_connection`. So `spawn_connection_slot_released_on_panic`,
    /// which drives `spawn_connection_with`, keeps covering production: if
    /// `spawn_connection` stopped delegating, this fails.
    #[test]
    fn spawn_connection_delegates() {
        let src = include_str!("server.rs");
        let sig = concat!("\nfn ", "spawn_connection(\n");
        assert_eq!(
            src.matches(sig).count(),
            1,
            "exactly one production `fn spawn_connection(`"
        );
        let start = src.find(sig).expect("fn spawn_connection") + sig.len();
        let rest = &src[start..];
        let open = rest.find(") {\n").expect("signature end") + ") {\n".len();
        let close = rest[open..]
            .find(concat!("\n", "\x7d", "\n"))
            .expect("fn end at column 0");
        let body: String = rest[open..open + close]
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        assert!(
            body.starts_with("spawn_connection_with(stream,addr,state,shutdown_rx,")
                && body.ends_with(");"),
            "spawn_connection's body is not one call to spawn_connection_with: {body}"
        );
        assert_eq!(
            body.matches(';').count(),
            1,
            "spawn_connection holds a statement besides the delegation: {body}"
        );
        assert!(
            body.contains("handle_connection(s,&st).await"),
            "spawn_connection does not pass handle_connection: {body}"
        );
        assert!(
            !body.contains("tokio::spawn") && body.matches("spawn_connection_with(").count() == 1,
            "spawn_connection spawns by itself: {body}"
        );
    }

    /// R5-A-IN-03: `spawn_connection_with` itself (the function production's
    /// `spawn_connection` is a one-line call of) releases the slot when its
    /// handler panics. Secondary guard (structural seam): the production
    /// handler is `handle_connection`, injected the same way.
    #[tokio::test]
    async fn spawn_connection_slot_released_on_panic() {
        let (handle, _creds) = forward_close_proxy().await;
        let state = handle.state_weak().upgrade().expect("state alive");
        let start = state.active_connections.load(Ordering::Relaxed);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (client, accepted) =
            tokio::join!(tokio::net::TcpStream::connect(addr), listener.accept());
        let _client = client.unwrap();
        let (stream, peer) = accepted.unwrap();
        let (_tx, rx) = watch::channel(false);
        let (seen_tx, seen_rx) = tokio::sync::oneshot::channel::<usize>();
        spawn_connection_with(stream, peer, &state, &rx, move |_s, st| async move {
            let _ = seen_tx.send(st.active_connections.load(Ordering::Relaxed));
            panic!("simulated handler panic");
        });
        let during = tokio::time::timeout(std::time::Duration::from_secs(5), seen_rx)
            .await
            .expect("the handler ran")
            .expect("the handler reported");
        assert_eq!(
            during,
            start + 1,
            "non-vacuity: the slot is held by the handler"
        );
        let released = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while state.active_connections.load(Ordering::Relaxed) != start {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(
            released.is_ok(),
            "a panicking handler leaked its slot: {} != {start}",
            state.active_connections.load(Ordering::Relaxed)
        );
        drop(state);
        handle.shutdown();
    }

    /// R3-A-IN-07: a client that hangs up mid-response still gets exactly one
    /// audit event for the request, carrying the status seen so far.
    #[tokio::test]
    async fn forward_close_client_write_error_audited() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let origin = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin_port = origin.local_addr().unwrap().port();
        tokio::spawn(async move {
            if let Ok((mut sock, _)) = origin.accept().await {
                let mut buf = [0u8; 4096];
                let _ = sock.read(&mut buf).await;
                if sock
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000000000\r\n\r\n")
                    .await
                    .is_err()
                {
                    return;
                }
                let chunk = vec![b'z'; 64 * 1024];
                for _ in 0..2000 {
                    if sock.write_all(&chunk).await.is_err() {
                        return;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            }
        });
        let (handle, creds) = forward_close_proxy().await;
        let mut client = tokio::net::TcpStream::connect(("127.0.0.1", handle.port))
            .await
            .unwrap();
        let request = format!(
            "GET http://127.0.0.1:{origin_port}/c HTTP/1.1\r\nHost: 127.0.0.1:{origin_port}\r\nProxy-Authorization: Basic {creds}\r\n\r\n"
        );
        client.write_all(request.as_bytes()).await.unwrap();
        let mut first = [0u8; 4096];
        let n = tokio::time::timeout(std::time::Duration::from_secs(5), client.read(&mut first))
            .await
            .expect("first chunk must arrive")
            .unwrap();
        assert!(n > 0);
        drop(client);
        let mut matching = 0usize;
        for _ in 0..100 {
            let events = handle.drain_audit_events();
            matching += events
                .iter()
                .filter(|e| e.target == "127.0.0.1" && e.status == Some(200))
                .count();
            if matching > 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        matching += handle
            .drain_audit_events()
            .iter()
            .filter(|e| e.target == "127.0.0.1" && e.status == Some(200))
            .count();
        assert_eq!(
            matching, 1,
            "exactly one L7 audit event with the status seen so far"
        );
        handle.shutdown();
    }

    /// Send `raw` to a fresh proxy, read the reply to EOF, then prove the
    /// proxy kept draining (64 KiB of further input is accepted without a
    /// reset). Returns the reply text and the audit modes of denied events.
    async fn head_reject_exchange(
        raw: Vec<u8>,
        header_timeout: Option<std::time::Duration>,
    ) -> (String, Vec<nono::undo::NetworkAuditMode>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (handle, _creds) = forward_close_proxy().await;
        if let Some(t) = header_timeout {
            handle.set_header_read_timeout_for_test(t);
        }
        let mut client = tokio::net::TcpStream::connect(("127.0.0.1", handle.port))
            .await
            .unwrap();
        let _ = client.write_all(&raw).await;
        let mut reply = Vec::new();
        let read = tokio::time::timeout(
            std::time::Duration::from_secs(8),
            client.read_to_end(&mut reply),
        )
        .await;
        assert!(read.is_ok(), "the proxy must close after rejecting");
        assert!(
            read.unwrap().is_ok(),
            "the reply must be readable to EOF, not destroyed by a reset: {:?}",
            String::from_utf8_lossy(&reply)
        );
        // The proxy must still be reading: further input is absorbed.
        let filler = vec![b'f'; 4096];
        for _ in 0..16 {
            client
                .write_all(&filler)
                .await
                .expect("the proxy must keep draining after the rejection");
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        }
        let events = handle.drain_audit_events();
        handle.shutdown();
        let modes = events
            .into_iter()
            .filter(|e| {
                e.denial_category == Some(nono::undo::NetworkAuditDenialCategory::MalformedRequest)
            })
            .map(|e| e.mode)
            .collect();
        (String::from_utf8_lossy(&reply).to_string(), modes)
    }

    /// R3-A-IN-04: head rejections are audited with the mode derived from the
    /// raw request bytes.
    #[tokio::test]
    async fn head_reject_mode_connect() {
        use nono::undo::NetworkAuditMode::{Connect, Reverse};
        let long_target = "a".repeat(9000);
        let big_header = format!("X-Big: {}\r\n", "b".repeat(70_000));
        for (verb, mode) in [("CONNECT", Connect), ("GET", Reverse)] {
            let shapes: Vec<(&str, Vec<u8>)> = vec![
                (
                    "414 oversize line",
                    format!("{verb} {long_target}:443 HTTP/1.1\r\n\r\n").into_bytes(),
                ),
                (
                    "400 bad request line",
                    format!("{verb} host:443 HTTP/9.9\r\n\r\n").into_bytes(),
                ),
                (
                    "400 bad header block",
                    format!("{verb} host:443 HTTP/1.1\r\nno colon here\r\n\r\n").into_bytes(),
                ),
                (
                    "431 oversize headers",
                    format!("{verb} host:443 HTTP/1.1\r\n{big_header}\r\n").into_bytes(),
                ),
            ];
            for (label, raw) in shapes {
                let (reply, modes) = head_reject_exchange(raw, None).await;
                assert!(
                    reply.starts_with("HTTP/1.1 4"),
                    "{verb} {label}: unexpected reply {reply:?}"
                );
                assert_eq!(
                    modes.len(),
                    1,
                    "{verb} {label}: expected one MalformedRequest audit"
                );
                assert!(
                    std::mem::discriminant(&modes[0]) == std::mem::discriminant(&mode),
                    "{verb} {label}: wrong audit mode {:?}",
                    modes[0]
                );
            }
        }
    }

    /// R3-A-IN-04: the 400 and the 408 reach the client intact and the proxy
    /// drains unread input instead of resetting.
    #[tokio::test]
    async fn head_reject_400_and_408_drained() {
        let mut raw = b"GET / HTTP/9.9\r\n\r\n".to_vec();
        raw.extend(std::iter::repeat_n(b'x', 64 * 1024));
        let (reply, _) = head_reject_exchange(raw, None).await;
        assert!(reply.starts_with("HTTP/1.1 400"), "{reply:?}");

        // A head that stalls past the (shortened) deadline.
        let (reply, _) = head_reject_exchange(
            b"GET / HTTP/1.1\r\nHost: x\r\n".to_vec(),
            Some(std::time::Duration::from_millis(300)),
        )
        .await;
        assert!(reply.starts_with("HTTP/1.1 408"), "{reply:?}");
    }
}
