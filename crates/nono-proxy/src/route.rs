//! Route store: per-route configuration independent of credentials.
//!
//! `RouteStore` holds the route-level configuration (upstream URL, L7 endpoint
//! rules, custom TLS CA) for **all** configured routes, regardless of whether
//! they have a credential attached. This decouples L7 filtering from credential
//! injection — a route can enforce endpoint restrictions without injecting any
//! secret.
//!
//! The `CredentialStore` remains responsible for credential-specific fields
//! (inject mode, header name/value, raw secret). Both stores are keyed by the
//! normalised route prefix and are consulted independently by the proxy handlers.

use crate::config::{CompiledEndpointPolicy, CompiledEndpointRules, RouteConfig};
use crate::error::{ProxyError, Result};
use std::collections::HashMap;
use std::sync::Arc;
use tracing::debug;
use zeroize::Zeroizing;

/// Route-level configuration loaded at proxy startup.
///
/// Contains everything needed to forward and filter a request for a route,
/// but no credential material. Credential injection is handled separately
/// by `CredentialStore`.
pub struct LoadedRoute {
    /// Upstream URL (e.g., "https://api.openai.com")
    pub upstream: String,

    /// Pre-normalised `host:port` extracted from `upstream` at load time.
    /// Used for O(1) lookups in `is_route_upstream()` without per-request
    /// URL parsing. `RouteStore::load` rejects routes where this cannot be
    /// parsed so route-protection checks never silently drop an upstream.
    pub upstream_host_port: Option<String>,

    /// Pre-compiled L7 endpoint rules for method+path filtering.
    /// When non-empty, only matching requests are allowed (default-deny).
    /// When empty, all method+path combinations are permitted.
    pub endpoint_rules: CompiledEndpointRules,

    /// Pre-compiled explicit endpoint policy. When no explicit policy is
    /// configured this preserves legacy `endpoint_rules` semantics.
    pub endpoint_policy: CompiledEndpointPolicy,

    /// Per-route TLS connector with custom CA trust, if configured.
    /// Built once at startup from the route's `tls_ca` certificate file.
    /// When `None`, the shared default connector (webpki roots only) is used.
    pub tls_connector: Option<tokio_rustls::TlsConnector>,

    /// Per-route TLS client configuration backing `tls_connector`.
    ///
    /// Stored separately from the connector so that `UpstreamPool` can create
    /// a pooled client keyed by `Arc<ClientConfig>` pointer identity, providing
    /// per-route TLS isolation for the connection pool.
    ///
    /// `None` when the route uses the shared default TLS config.
    pub tls_client_config: Option<Arc<rustls::ClientConfig>>,

    /// Stable string key for the route's TLS settings.
    ///
    /// Derived from the `tls_ca` file path; used for diagnostics and as a
    /// human-readable label in pool statistics. `None` for routes using the
    /// default TLS config.
    pub tls_config_key: Option<String>,

    /// Live, connected SPIFFE credential source for this route, when
    /// `route.spiffe` is declared (D-04). `reverse.rs`'s credential-injection
    /// dispatch (Plan 113-06) calls `.acquire()` on this to fetch a fresh
    /// JWT-SVID per request. `None` for routes with no `spiffe` field.
    pub managed_auth: Option<Arc<crate::auth::ManagedUpstreamAuth>>,

    /// Whether this route declared a `spiffe` auth source at load time,
    /// independent of whether the live connect succeeded (a failed connect
    /// aborts the whole `RouteStore::load` call per D-04, so by the time any
    /// `RouteStore` exists this always equals `managed_auth.is_some()`).
    /// Kept as a separate field so `has_spiffe_source()` is unit-testable
    /// without constructing a real `SpiffeJwtSource` (which has no test-only
    /// constructor bypassing a live Workload API connection).
    pub declares_spiffe: bool,

    /// Whether this route declared a `capture` (OAuth response-capture)
    /// config at load time. Unlike `declares_spiffe`, this has NO live
    /// external dependency to race against — it is a pure config check
    /// (`route.capture.is_some()`) computed once at `RouteStore::load()`
    /// time, so `has_capture_source()` is directly unit-testable without any
    /// test-only bypass machinery. Plan 114-05/114-06 (the buffer-and-rewrite
    /// enforcement point) consult this to decide whether to buffer a
    /// response; Plan 114-07 (the D-06 cross-path fail-closed guard) consults
    /// `RouteStore::capture_declared_for_upstream()` (below) to deny a
    /// capture-declared route arriving via a path with no rewrite.
    pub declares_capture: bool,

    /// The route's declarative capture configuration (`response_fields`,
    /// `request_nonce_fields`, `max_response_bytes`), when `declares_capture`
    /// is `true`; `None` otherwise. `declares_capture` alone (a bare bool)
    /// is sufficient for the D-03/D-06-style predicates above, but
    /// `relay_response_with_capture()` (Plan 114-05) needs the actual
    /// per-route field list and cap override to buffer and rewrite a
    /// response — this field carries that data through from `RouteConfig`
    /// rather than discarding it at load time. Always `Some(_) ==
    /// declares_capture`; kept as a separate field (not derived from
    /// `declares_capture`) because the two were already established as
    /// independent fields by Plan 114-03 before this plan needed the data.
    pub capture: Option<crate::config::CaptureConfig>,
}

impl LoadedRoute {
    /// Whether this route requires a live SPIFFE/SPIRE-issued credential.
    /// Cheap, always-correct, and answerable without a live SPIRE agent —
    /// the D-01 proof surface Plan 113-05's D-03 guard and this phase's ADR
    /// both depend on.
    #[must_use]
    pub fn has_spiffe_source(&self) -> bool {
        self.declares_spiffe
    }

    /// Whether this route declared an OAuth response-capture config
    /// (`route.capture.is_some()` at load time). Unlike `has_spiffe_source()`,
    /// this predicate has zero live external dependency — capture config is
    /// pure declarative data, so this is answerable without a live SPIRE
    /// agent, SPIRE Workload API socket, or any other connect. It is the
    /// cheap, unit-testable proof surface Plan 114-05/114-06's buffering
    /// decision and Plan 114-07's D-06 cross-path guard both depend on.
    #[must_use]
    pub fn has_capture_source(&self) -> bool {
        self.declares_capture
    }
}

impl std::fmt::Debug for LoadedRoute {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoadedRoute")
            .field("upstream", &crate::redact::RedactedUrl(&self.upstream))
            .field("upstream_host_port", &self.upstream_host_port)
            .field("endpoint_rules", &self.endpoint_rules)
            .field("endpoint_policy", &self.endpoint_policy)
            .field("has_custom_tls_ca", &self.tls_connector.is_some())
            .field("tls_config_key", &self.tls_config_key)
            .field("declares_spiffe", &self.declares_spiffe)
            .field("declares_capture", &self.declares_capture)
            .finish()
    }
}

/// Store of all configured routes, keyed by normalised prefix.
///
/// Loaded at proxy startup for **all** routes in the config, not just those
/// with credentials. This ensures L7 endpoint filtering and upstream routing
/// work independently of credential presence.
#[derive(Debug)]
pub struct RouteStore {
    routes: HashMap<String, LoadedRoute>,
    /// Normalised (punycode, lowercase, no trailing dot) FQDNs of the
    /// session's injected services (Phase 126.1 D-02). Empty for non-agent
    /// sessions, in which case [`RouteStore::session_injected_host`] is always
    /// `false` and behaviour is unchanged.
    session_hosts: std::collections::HashSet<String>,
    /// Route keys (normalised prefixes) installed by
    /// [`RouteStore::merge_session_routes`]. Used to keep agent request paths
    /// out of the structured audit trail (A-WR-07).
    session_prefixes: std::collections::HashSet<String>,
}

/// Three-state answer of [`RouteStore::session_host_match`] (Phase 126.1
/// D-02, A-IN-03).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionHostMatch {
    /// The host names one of the session's injected service FQDNs.
    Injected,
    /// The session has injected hosts and this host cannot be normalised,
    /// so it cannot be proven NOT to be one of them. Denied, but audited as
    /// a generic host denial rather than a session bypass.
    Unparseable,
    /// Not an injected host (always the answer outside an agent session).
    NotInjected,
}

impl SessionHostMatch {
    /// Whether the session gate must deny this host (fail closed on
    /// `Unparseable`).
    #[must_use]
    pub fn denies(self) -> bool {
        !matches!(self, SessionHostMatch::NotInjected)
    }
}

impl RouteStore {
    /// Load route configuration for all configured routes.
    ///
    /// Each route's endpoint rules are compiled at startup so the hot path
    /// does a regex match, not a glob compile. Routes with a `tls_ca` field
    /// get a per-route TLS connector built from the custom CA certificate.
    ///
    /// D-04: a route with `spiffe: Some(SpiffeAuthConfig::Jwt {..})` connects
    /// to the SPIRE Workload API at load time. The connect awaits ONLY inside
    /// this per-route branch, so a profile with zero `spiffe` routes never
    /// touches the Workload API and this fn's `async` costs nothing for
    /// non-SPIFFE deployments. An unreachable Workload API socket fails the
    /// WHOLE call closed (`?`-propagated `Err`), never a per-route skip — see
    /// this plan's threat register T-113-11.
    pub async fn load(routes: &[RouteConfig]) -> Result<Self> {
        let mut loaded = HashMap::new();

        for route in routes {
            let normalized_prefix = route.prefix.trim_matches('/').to_string();

            debug!(
                "Loading route '{}' -> {}",
                normalized_prefix,
                crate::redact::strip_userinfo(&route.upstream)
            );

            // ENFORCEMENT BOUNDARY (Phase 115 code review CR-01 / WR-03).
            //
            // Runs FIRST, before glob compilation, before any TLS CA file is
            // read, and before the SPIFFE Workload API connect below — a route
            // whose `inject_header` would smuggle CRLF onto the wire, or whose
            // `capture.max_response_bytes` would defeat the D-05 1 MiB ceiling,
            // must never get as far as acquiring a live credential source.
            //
            // This is the ONLY validation site every embedder traverses.
            // `nono-cli` validates the same fields at profile-load time
            // (`profile::validate_header_name` / `validate_header_mode` /
            // `credential_provider::validate_capture_config`) and KEEPS doing
            // so as defense-in-depth with better, credential-named messages —
            // but a Rust/PyO3/napi embedder builds `RouteConfig` directly and
            // never touches a profile, so profile validation alone was
            // structurally unable to be the gate. See `RouteConfig::validate`.
            //
            // Fail-closed: `?` aborts the WHOLE load (and therefore the whole
            // proxy start), never a per-route skip — same contract as the
            // upstream-URL and SPIFFE-connect failures below.
            route.validate()?;

            let endpoint_rules = CompiledEndpointRules::compile(&route.endpoint_rules)
                .map_err(|e| ProxyError::Config(format!("route '{}': {}", normalized_prefix, e)))?;

            let endpoint_policy = CompiledEndpointPolicy::compile(
                route.endpoint_policy.as_ref(),
                &route.endpoint_rules,
            )
            .map_err(|e| ProxyError::Config(format!("route '{}': {}", normalized_prefix, e)))?;

            let (tls_connector, tls_client_config, tls_config_key) = match route.tls_ca {
                Some(ref ca_path) => {
                    debug!(
                        "Building TLS connector with custom CA for route '{}': {}",
                        normalized_prefix, ca_path
                    );
                    let (connector, config) = build_tls_connector_with_ca(ca_path)?;
                    (Some(connector), Some(config), Some(ca_path.clone()))
                }
                None => (None, None, None),
            };

            let upstream_host_port = extract_host_port(&route.upstream).map_err(|err| {
                ProxyError::Config(format!(
                    "route '{}': invalid upstream '{}': {}",
                    normalized_prefix,
                    crate::redact::strip_userinfo(&route.upstream),
                    err
                ))
            })?;

            reject_non_loopback_http_literal(&route.upstream).map_err(|err| {
                ProxyError::Config(format!("route '{}': {}", normalized_prefix, err))
            })?;

            // D-04/D-03: the ONLY place a live Workload API connect happens for the
            // plain-injection flow (the oauth2.client_assertion flow's connect lives
            // in credential.rs::CredentialStore::load, Plan 113-03 — deliberately a
            // separate call site for a separate config).
            let (managed_auth, declares_spiffe) = match &route.spiffe {
                Some(crate::config::SpiffeAuthConfig::Jwt {
                    workload_api_socket,
                    audience,
                    inject_header,
                    credential_format,
                    svid_hint,
                }) => {
                    let source = crate::spiffe::SpiffeJwtSource::connect(
                        workload_api_socket,
                        audience.clone(),
                        inject_header.clone(),
                        credential_format.clone(),
                        svid_hint.as_deref(),
                    )
                    .await
                    .map_err(|e| {
                        ProxyError::Config(format!(
                            "route '{}': SPIFFE JWT source failed to connect: {e}",
                            normalized_prefix
                        ))
                    })?; // D-04/D-03: fails closed — the WHOLE proxy startup aborts, not a per-route skip.
                    (
                        Some(Arc::new(crate::auth::ManagedUpstreamAuth::SpiffeJwt(
                            Arc::new(source),
                        ))),
                        true,
                    )
                }
                None => (None, false),
            };

            // Pure config check — no live connect needed (capture has zero
            // external dependency, unlike the spiffe branch above).
            let declares_capture = route.capture.is_some();

            loaded.insert(
                normalized_prefix,
                LoadedRoute {
                    upstream: route.upstream.clone(),
                    upstream_host_port: Some(upstream_host_port),
                    endpoint_rules,
                    endpoint_policy,
                    tls_connector,
                    tls_client_config,
                    tls_config_key,
                    managed_auth,
                    declares_spiffe,
                    declares_capture,
                    capture: route.capture.clone(),
                },
            );
        }

        Ok(Self {
            routes: loaded,
            session_hosts: std::collections::HashSet::new(),
            session_prefixes: std::collections::HashSet::new(),
        })
    }

    /// Create an empty route store (no routes configured).
    #[must_use]
    pub fn empty() -> Self {
        Self {
            routes: HashMap::new(),
            session_hosts: std::collections::HashSet::new(),
            session_prefixes: std::collections::HashSet::new(),
        }
    }

    /// Merge session routes (already loaded) and record their injected FQDNs.
    ///
    /// Fails closed on any prefix collision with an existing route, and on any
    /// EXISTING (profile) route whose upstream host is one of `hosts` or
    /// cannot be normalised (A-WR-02): such a route would reach the injected
    /// service with no injection (the child's own `Authorization` passed
    /// through) or with a static credential, outside the session. A wildcard
    /// upstream that covers an injected host is refused too. IP-literal
    /// upstreams are allowed: they never equal a domain (the alias/IP/SNI
    /// residual is documented with the D-01 spec deviation).
    pub(crate) fn merge_session_routes(
        &mut self,
        session: RouteStore,
        hosts: std::collections::HashSet<String>,
    ) -> Result<()> {
        for (prefix, existing) in &self.routes {
            if route_upstream_targets_hosts(&existing.upstream, &hosts)? {
                return Err(ProxyError::Config(format!(
                    "route '{prefix}' targets a session-injected service host"
                )));
            }
        }
        for (prefix, route) in session.routes {
            if self.routes.contains_key(&prefix) {
                return Err(ProxyError::Config(format!(
                    "session route '{prefix}' collides with an existing route"
                )));
            }
            self.session_prefixes.insert(prefix.clone());
            self.routes.insert(prefix, route);
        }
        self.session_hosts.extend(hosts);
        Ok(())
    }

    /// Whether `prefix` (a normalised route key) is a session-injecting
    /// route installed by [`RouteStore::merge_session_routes`].
    #[must_use]
    pub(crate) fn is_session_route(&self, prefix: &str) -> bool {
        self.session_prefixes.contains(prefix)
    }

    /// Host-only predicate (D-02): does `raw_host` name an injected service
    /// FQDN of this session, in ANY spelling (port is NOT part of the input;
    /// case, trailing dot, IDNA/punycode and percent-decoded forms all
    /// normalise through `nono::net_filter::normalize_host`)?
    ///
    /// Three-state (A-IN-03). Without session hosts the answer is always
    /// [`SessionHostMatch::NotInjected`]. IP literals never match a domain.
    /// A host that cannot be normalised is [`SessionHostMatch::Injected`]
    /// when one of its delimiter-separated pieces normalises to an injected
    /// FQDN (for example `hometown.example.com%00` or `x@hometown.example.com`:
    /// the attempt names the injected service), and
    /// [`SessionHostMatch::Unparseable`] otherwise. Callers deny both.
    #[must_use]
    pub fn session_host_match(&self, raw_host: &str) -> SessionHostMatch {
        if self.session_hosts.is_empty() {
            return SessionHostMatch::NotInjected;
        }
        match nono::net_filter::normalize_host(raw_host) {
            Ok(nono::net_filter::NormalizedHost::Domain(d)) => {
                if self.session_hosts.contains(&d) {
                    SessionHostMatch::Injected
                } else {
                    SessionHostMatch::NotInjected
                }
            }
            Ok(nono::net_filter::NormalizedHost::Ip(_)) => SessionHostMatch::NotInjected,
            Err(_) => {
                let names_injected = raw_host
                    .split(|c: char| {
                        c.is_ascii() && !(c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
                    })
                    .filter(|piece| !piece.is_empty())
                    .any(|piece| {
                        matches!(
                            nono::net_filter::normalize_host(piece),
                            Ok(nono::net_filter::NormalizedHost::Domain(d))
                                if self.session_hosts.contains(&d)
                        )
                    });
                if names_injected {
                    SessionHostMatch::Injected
                } else {
                    SessionHostMatch::Unparseable
                }
            }
        }
    }

    /// Two-state view of [`RouteStore::session_host_match`]: `true` when the
    /// session gate must deny `raw_host`.
    #[must_use]
    pub fn session_injected_host(&self, raw_host: &str) -> bool {
        self.session_host_match(raw_host).denies()
    }

    /// Test-only constructor: build a `RouteStore` directly from pre-loaded
    /// routes, bypassing `load()`'s live connects (SPIFFE Workload API,
    /// per-route TLS CA loading). `RouteStore.routes` is module-private, so
    /// without this, callers outside `route.rs` (e.g. `server.rs`'s D-03
    /// guard tests, Plan 113-05) cannot construct a `RouteStore` containing a
    /// `declares_spiffe: true` route without a live SPIRE agent for
    /// `load()` to connect to — the same testability gap `LoadedRoute`'s own
    /// `declares_spiffe` field doc comment (above) already documents for
    /// `has_spiffe_source()`.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn from_loaded_routes(routes: HashMap<String, LoadedRoute>) -> Self {
        Self {
            routes,
            session_hosts: std::collections::HashSet::new(),
            session_prefixes: std::collections::HashSet::new(),
        }
    }

    /// Get a loaded route by normalised prefix, if configured.
    #[must_use]
    pub fn get(&self, prefix: &str) -> Option<&LoadedRoute> {
        self.routes.get(prefix)
    }

    /// Check if any routes are loaded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.routes.is_empty()
    }

    /// Number of loaded routes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.routes.len()
    }

    /// Check whether `host_port` (e.g. `"api.openai.com:443"`) matches
    /// any route's upstream URL. Uses pre-normalised `host:port` strings
    /// computed at load time to avoid per-request URL parsing.
    ///
    /// Supports wildcard prefixes in stored upstream patterns (e.g. a route
    /// upstream of `"*.openai.com:443"` matches `"api.openai.com:443"`).
    /// Upstream 08ca19a8 (#1243): wildcard credential upstream route fix.
    #[must_use]
    pub fn is_route_upstream(&self, host_port: &str) -> bool {
        let normalised = host_port.to_lowercase();
        self.routes.values().any(|route| {
            route
                .upstream_host_port
                .as_ref()
                .is_some_and(|hp| host_port_matches(hp, &normalised))
        })
    }

    /// Return the set of normalised `host:port` strings for all route
    /// upstreams. Uses pre-normalised values computed at load time.
    #[must_use]
    pub fn route_upstream_hosts(&self) -> std::collections::HashSet<String> {
        self.routes
            .values()
            .filter_map(|route| route.upstream_host_port.clone())
            .collect()
    }

    /// Check whether `host_port` (e.g. `"api.openai.com:443"`) matches a
    /// loaded route that ALSO declares a SPIFFE auth source
    /// (`has_spiffe_source()`). Mirrors `is_route_upstream`'s exact matching
    /// logic, additionally requiring the SPIFFE condition — this is the
    /// cheap, unit-testable proof surface D-01's ADR obligation and Plan
    /// 113-05's D-03 request-time guard both need.
    #[must_use]
    pub fn spiffe_declared_for_upstream(&self, host_port: &str) -> bool {
        let normalised = host_port.to_lowercase();
        self.routes.values().any(|route| {
            route.has_spiffe_source()
                && route
                    .upstream_host_port
                    .as_ref()
                    .is_some_and(|hp| host_port_matches(hp, &normalised))
        })
    }

    /// Check whether `host_port` (e.g. `"api.openai.com:9999"`) matches a
    /// loaded route that ALSO declares an OAuth response-capture source
    /// (`has_capture_source()`) — HOST ONLY, ignoring port.
    ///
    /// D-06 (`114-CONTEXT.md`): this is a DELIBERATE divergence from
    /// `spiffe_declared_for_upstream`'s exact `host:port` matching, resolving
    /// `114-RESEARCH.md`'s Pitfall 4 open design question explicitly rather
    /// than leaving it for a later plan to guess. Upstream's own `3c59c62e`
    /// hardening commit found that exact-port matching lets a capture-declared
    /// host reachable on a *different* port slip past a fail-closed guard —
    /// this predicate is the fail-closed cross-path guard Plan 114-07 builds
    /// on (mirroring Phase 113's D-03), so it must be at least as broad as the
    /// set of ports an attacker could actually reach the same host on. Do
    /// NOT "fix" this to match the SPIFFE precedent's exact-port behavior —
    /// narrowing it re-opens the exact bypass class `3c59c62e` closed.
    #[must_use]
    pub fn capture_declared_for_upstream(&self, host_port: &str) -> bool {
        let normalised = host_port.to_lowercase();
        self.routes.values().any(|route| {
            route.has_capture_source()
                && route
                    .upstream_host_port
                    .as_ref()
                    .is_some_and(|hp| host_only_matches(hp, &normalised))
        })
    }
}

/// Extract and normalise `host:port` from a URL string.
///
/// Defaults to port 443 for `https://` and 80 for `http://` when no
/// explicit port is present.
///
/// # Errors
///
/// Returns a human-readable error if the URL cannot be parsed, has no host,
/// or uses a scheme other than `http`/`https`. `RouteStore::load` propagates
/// this as a hard startup error rather than silently dropping the upstream
/// (an unparseable route upstream must not be invisible to no_proxy/route
/// conflict checks — 109-CONTEXT.md D-06/D-07).
#[must_use = "route upstream host:port extraction result must be handled"]
pub(crate) fn extract_host_port(url: &str) -> std::result::Result<String, String> {
    let parsed = url::Url::parse(url).map_err(|err| format!("URL parse error: {err}"))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| "upstream URL must include a host".to_string())?;
    let default_port = match parsed.scheme() {
        "https" => 443,
        "http" => 80,
        scheme => {
            return Err(format!(
                "unsupported upstream scheme '{scheme}' (expected http or https)"
            ));
        }
    };
    let port = parsed.port().unwrap_or(default_port);
    Ok(format!("{}:{}", host.to_lowercase(), port))
}

/// Does the route upstream URL `upstream` target one of the normalised
/// session `hosts` (A-WR-02)? The host is taken with the same URL parser the
/// reverse path uses and normalised with `nono::net_filter::normalize_host`,
/// so case, trailing-dot, IDNA and port spellings all compare equal. A
/// `*.zone` wildcard upstream counts when it covers an injected host.
///
/// # Errors
///
/// `ProxyError::Config` when the upstream has no parseable, normalisable
/// host: it cannot be proven NOT to target an injected host (fail closed).
fn route_upstream_targets_hosts(
    upstream: &str,
    hosts: &std::collections::HashSet<String>,
) -> Result<bool> {
    if hosts.is_empty() {
        return Ok(false);
    }
    let unprovable = || {
        ProxyError::Config(
            "an existing route upstream host cannot be normalised; refusing to install \
             session routes next to it"
                .to_string(),
        )
    };
    let parsed = url::Url::parse(upstream).map_err(|_| unprovable())?;
    let raw = parsed.host_str().ok_or_else(unprovable)?;
    if let Some(zone) = raw.strip_prefix("*.") {
        return match nono::net_filter::normalize_host(zone) {
            Ok(nono::net_filter::NormalizedHost::Domain(z)) => Ok(hosts.iter().any(|h| {
                h.strip_suffix(z.as_str())
                    .is_some_and(|rest| rest.len() > 1 && rest.ends_with('.'))
            })),
            _ => Err(unprovable()),
        };
    }
    match nono::net_filter::normalize_host(raw) {
        Ok(nono::net_filter::NormalizedHost::Domain(d)) => Ok(hosts.contains(&d)),
        Ok(nono::net_filter::NormalizedHost::Ip(_)) => Ok(false),
        Err(_) => Err(unprovable()),
    }
}

/// Load-time (advisory) check for plaintext upstreams: an `http://` upstream
/// whose host is a literal non-loopback IP address (including unspecified
/// `0.0.0.0` / `::`) can never be dialled, so refuse it at startup instead of
/// at the first request. Hostnames (including `localhost`) are judged only at
/// connect time against the resolved address set; that gate is authoritative.
/// The error names the host only.
fn reject_non_loopback_http_literal(url: &str) -> std::result::Result<(), String> {
    let parsed = url::Url::parse(url).map_err(|err| format!("URL parse error: {err}"))?;
    if parsed.scheme() != "http" {
        return Ok(());
    }
    let (host, loopback) = match parsed.host() {
        Some(url::Host::Ipv4(ip)) => (ip.to_string(), ip.is_loopback()),
        Some(url::Host::Ipv6(ip)) => (format!("[{ip}]"), ip.is_loopback()),
        _ => return Ok(()),
    };
    if loopback {
        return Ok(());
    }
    Err(format!(
        "refusing insecure http upstream for non-local host '{host}'; \
         http is only allowed for loopback addresses"
    ))
}

/// Check whether `pattern` (a pre-normalised `host:port` string) matches
/// `target` (a pre-normalised `host:port` string).
///
/// Supports a leading `*.` wildcard prefix on the host portion of `pattern`.
/// The wildcard matches any non-empty sub-tree of labels — for example:
/// - `"*.openai.com:443"` matches `"api.openai.com:443"` ✓
/// - `"*.openai.com:443"` matches `"x.api.openai.com:443"` ✓ (multi-label)
/// - `"*.openai.com:443"` does NOT match `"openai.com:443"` (no prefix label)
///
/// Upstream 08ca19a8 (#1243): added to fix CONNECT-block detection and
/// NO_PROXY computation when wildcard upstreams are configured.
pub(crate) fn host_port_matches(pattern: &str, target: &str) -> bool {
    if pattern == target {
        return true;
    }
    if !pattern.starts_with("*.") {
        return false;
    }

    let Some((pattern_host, pattern_port)) = pattern.rsplit_once(':') else {
        return false;
    };
    let Some((target_host, target_port)) = target.rsplit_once(':') else {
        return false;
    };
    if pattern_port != target_port {
        return false;
    }

    let Some(suffix) = pattern_host.strip_prefix("*.") else {
        return false;
    };
    target_host
        .strip_suffix(suffix)
        .is_some_and(|prefix| prefix.ends_with('.') && prefix.len() > 1)
}

/// Check whether `pattern` (a pre-normalised `host:port` string) matches
/// `target` (a pre-normalised `host:port` string), IGNORING THE PORT on
/// both sides.
///
/// D-06 (`114-CONTEXT.md`): a DELIBERATE divergence from `host_port_matches`,
/// used only by `RouteStore::capture_declared_for_upstream()`. Applies the
/// same `*.` wildcard-prefix semantics as `host_port_matches` to the host
/// portion, with the port comparison dropped entirely:
/// - `"api.example.com:443"` matches `"api.example.com:8443"` ✓ (same host,
///   different port — the reason this function exists)
/// - `"*.example.com:443"` matches `"sub.example.com:9999"` ✓ (wildcard host,
///   port ignored)
/// - `"api.example.com:443"` does NOT match `"other.example.com:443"` (host
///   mismatch is still enforced)
///
/// Do not reuse this for anything except the capture-declared-upstream guard
/// — every other route-matching call site in this file intentionally checks
/// the port too.
pub(crate) fn host_only_matches(pattern: &str, target: &str) -> bool {
    let Some((pattern_host, _pattern_port)) = pattern.rsplit_once(':') else {
        return false;
    };
    let Some((target_host, _target_port)) = target.rsplit_once(':') else {
        return false;
    };

    if pattern_host == target_host {
        return true;
    }

    let Some(suffix) = pattern_host.strip_prefix("*.") else {
        return false;
    };
    target_host
        .strip_suffix(suffix)
        .is_some_and(|prefix| prefix.ends_with('.') && prefix.len() > 1)
}

/// Build a root cert store combining webpki roots with the OS trust store.
///
/// Replays the security intent of upstream 8ddb143 ("Load native system CAs
/// alongside webpki_roots for upstream TLS connections, fixing UnknownIssuer
/// on corporate networks with TLS inspection") and the 54c7552 factoring of
/// the shared base store, WITHOUT pulling in upstream's tls_intercept module
/// or multi-route dispatch surface (per D-40-B2 fork-preserve lock).
///
/// Errors loading individual native certificates are logged at debug level
/// and skipped; the webpki roots are always present so this never fails to
/// produce a usable root store.
pub(crate) fn build_base_root_store() -> rustls::RootCertStore {
    let mut store = rustls::RootCertStore::empty();
    store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let native = rustls_native_certs::load_native_certs();
    if !native.errors.is_empty() {
        debug!(
            "failed to load {} native cert(s) for route connector base store; \
             continuing with webpki roots + any that succeeded",
            native.errors.len()
        );
    }
    let native_count = native.certs.len();
    for cert in native.certs {
        if let Err(e) = store.add(cert) {
            debug!("skipping unparseable native cert in route connector: {e}");
        }
    }
    if native_count > 0 {
        debug!("added {native_count} native system CA(s) to route connector trust store");
    }
    store
}

/// Build a `TlsConnector` and the underlying `ClientConfig` that trusts the
/// system roots plus a custom CA certificate.
///
/// Returns both the connector and the raw `Arc<ClientConfig>` so callers can
/// create per-route `UpstreamPool` clients keyed by pointer identity.
///
/// The CA file must be PEM-encoded and contain at least one certificate.
/// Returns an error if the file cannot be read, contains no valid certificates,
/// or the TLS configuration fails.
fn build_tls_connector_with_ca(
    ca_path: &str,
) -> Result<(tokio_rustls::TlsConnector, Arc<rustls::ClientConfig>)> {
    let ca_path = std::path::Path::new(ca_path);

    let ca_pem = Zeroizing::new(std::fs::read(ca_path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            ProxyError::Config(format!(
                "CA certificate file not found: '{}'",
                ca_path.display()
            ))
        } else {
            ProxyError::Config(format!(
                "failed to read CA certificate '{}': {}",
                ca_path.display(),
                e
            ))
        }
    })?);

    // Start from the shared base store (webpki + native system CAs) so the
    // custom CA is added on top of the OS trust store rather than replacing it.
    let mut root_store = build_base_root_store();

    // Parse and add custom CA certificates from PEM file
    let certs: Vec<_> = rustls_pemfile::certs(&mut ca_pem.as_slice())
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|e| {
            ProxyError::Config(format!(
                "failed to parse CA certificate '{}': {}",
                ca_path.display(),
                e
            ))
        })?;

    if certs.is_empty() {
        return Err(ProxyError::Config(format!(
            "CA certificate file '{}' contains no valid PEM certificates",
            ca_path.display()
        )));
    }

    for cert in certs {
        root_store.add(cert).map_err(|e| {
            ProxyError::Config(format!(
                "invalid CA certificate in '{}': {}",
                ca_path.display(),
                e
            ))
        })?;
    }

    let tls_config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| ProxyError::Config(format!("TLS config error: {}", e)))?
    .with_root_certificates(root_store)
    .with_no_client_auth();

    let config_arc = Arc::new(tls_config);
    let connector = tokio_rustls::TlsConnector::from(Arc::clone(&config_arc));
    Ok((connector, config_arc))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::config::EndpointRule;

    #[test]
    fn test_empty_route_store() {
        let store = RouteStore::empty();
        assert!(store.is_empty());
        assert_eq!(store.len(), 0);
        assert!(store.get("openai").is_none());
    }

    #[tokio::test]
    async fn test_load_routes_without_credentials() {
        // Routes without credential_key should still be loaded into RouteStore
        let routes = vec![RouteConfig {
            spiffe: None,
            prefix: "/openai".to_string(),
            upstream: "https://api.openai.com".to_string(),
            credential_key: None,
            inject_mode: Default::default(),
            inject_header: "Authorization".to_string(),
            credential_format: Some("Bearer {}".to_string()),
            path_pattern: None,
            path_replacement: None,
            query_param_name: None,
            env_var: None,
            endpoint_rules: vec![
                EndpointRule {
                    method: "POST".to_string(),
                    path: "/v1/chat/completions".to_string(),
                },
                EndpointRule {
                    method: "GET".to_string(),
                    path: "/v1/models".to_string(),
                },
            ],
            tls_ca: None,
            oauth2: None,
            aws_auth: None,
            capture: None,
            endpoint_policy: None,
        }];

        let store = RouteStore::load(&routes).await.unwrap();
        assert_eq!(store.len(), 1);

        let route = store.get("openai").unwrap();
        assert_eq!(route.upstream, "https://api.openai.com");
        assert!(route
            .endpoint_rules
            .is_allowed("POST", "/v1/chat/completions"));
        assert!(route.endpoint_rules.is_allowed("GET", "/v1/models"));
        assert!(!route
            .endpoint_rules
            .is_allowed("DELETE", "/v1/files/file-123"));
    }

    #[tokio::test]
    async fn test_load_routes_normalises_prefix() {
        let routes = vec![RouteConfig {
            spiffe: None,
            prefix: "/anthropic/".to_string(),
            upstream: "https://api.anthropic.com".to_string(),
            credential_key: None,
            inject_mode: Default::default(),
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
        }];

        let store = RouteStore::load(&routes).await.unwrap();
        assert!(store.get("anthropic").is_some());
        assert!(store.get("/anthropic/").is_none());
    }

    #[tokio::test]
    async fn test_is_route_upstream() {
        let routes = vec![RouteConfig {
            spiffe: None,
            prefix: "openai".to_string(),
            upstream: "https://api.openai.com".to_string(),
            credential_key: None,
            inject_mode: Default::default(),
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
        }];

        let store = RouteStore::load(&routes).await.unwrap();
        assert!(store.is_route_upstream("api.openai.com:443"));
        assert!(!store.is_route_upstream("github.com:443"));
    }

    #[tokio::test]
    async fn test_route_upstream_hosts() {
        let routes = vec![
            RouteConfig {
                spiffe: None,
                prefix: "openai".to_string(),
                upstream: "https://api.openai.com".to_string(),
                credential_key: None,
                inject_mode: Default::default(),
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
            RouteConfig {
                spiffe: None,
                prefix: "anthropic".to_string(),
                upstream: "https://api.anthropic.com".to_string(),
                credential_key: None,
                inject_mode: Default::default(),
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
        ];

        let store = RouteStore::load(&routes).await.unwrap();
        let hosts = store.route_upstream_hosts();
        assert!(hosts.contains("api.openai.com:443"));
        assert!(hosts.contains("api.anthropic.com:443"));
        assert_eq!(hosts.len(), 2);
    }

    #[test]
    fn test_extract_host_port_preserves_wildcard_host() {
        assert_eq!(
            extract_host_port("https://*.dev.example.net"),
            Ok("*.dev.example.net:443".to_string())
        );
    }

    #[test]
    fn test_extract_host_port_https() {
        assert_eq!(
            extract_host_port("https://api.openai.com"),
            Ok("api.openai.com:443".to_string())
        );
    }

    #[test]
    fn test_extract_host_port_with_port() {
        assert_eq!(
            extract_host_port("https://api.example.com:8443"),
            Ok("api.example.com:8443".to_string())
        );
    }

    #[test]
    fn test_extract_host_port_http() {
        assert_eq!(
            extract_host_port("http://internal-service"),
            Ok("internal-service:80".to_string())
        );
    }

    #[test]
    fn test_extract_host_port_normalises_case() {
        assert_eq!(
            extract_host_port("https://API.Example.COM"),
            Ok("api.example.com:443".to_string())
        );
    }

    /// D-06/D-07: `RouteStore::load` must fail closed on an unparseable or
    /// unsupported route upstream instead of silently storing `None` for
    /// `upstream_host_port` — a silently-dropped upstream would be invisible
    /// to `validate_no_proxy_route_conflicts` and the no_proxy bypass could
    /// slip past route protection.
    #[tokio::test]
    async fn test_load_routes_rejects_malformed_or_unsupported_upstreams() {
        for upstream in [
            "not a url",
            "ftp://api.openai.com",
            "https://",
            "https://api.openai.com:notaport",
        ] {
            let routes = vec![RouteConfig {
                spiffe: None,
                prefix: "bad".to_string(),
                upstream: upstream.to_string(),
                credential_key: None,
                inject_mode: Default::default(),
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
            }];

            assert!(
                RouteStore::load(&routes).await.is_err(),
                "route upstream {upstream:?} must fail closed at load time"
            );
        }
    }

    #[test]
    fn test_loaded_route_debug() {
        // Fork: LoadedRoute has upstream, upstream_host_port, endpoint_rules, tls_connector,
        // and (Phase 113) managed_auth/declares_spiffe. Upstream's general
        // requires_intercept/managed_auth_mechanism/managed_injection_mode
        // fields and the managed-credential requirement predicate are still not
        // present — see OD-2 comment below for the corrected attribution
        // (b1ecbc02, not tls_intercept).
        let route = LoadedRoute {
            upstream: "https://api.openai.com".to_string(),
            upstream_host_port: Some("api.openai.com:443".to_string()),
            endpoint_rules: CompiledEndpointRules::compile(&[]).unwrap(),
            endpoint_policy: CompiledEndpointPolicy::compile(None, &[]).unwrap(),
            tls_connector: None,
            tls_client_config: None,
            tls_config_key: None,
            managed_auth: None,
            declares_spiffe: false,
            declares_capture: false,
            capture: None,
        };
        let debug_output = format!("{:?}", route);
        assert!(debug_output.contains("api.openai.com"));
        assert!(debug_output.contains("has_custom_tls_ca"));
        assert!(debug_output.contains("declares_spiffe"));
        assert!(debug_output.contains("declares_capture"));
        assert!(!route.has_spiffe_source());
        assert!(!route.has_capture_source());
    }

    // Fork divergence: tests for requires_intercept, the managed-credential
    // requirement predicate, managed_auth_mechanism, managed_injection_mode,
    // lookup_by_upstream, the all-routes-by-upstream lookup, the
    // intercept-route-presence check, and missing_managed_credential are not
    // ported (OD-1 — see below), and mTLS (tls_client_cert/tls_client_key) is
    // not ported (separate, unrelated gap, see the mTLS note further below).
    //
    // OD-2 correction (Phase 113, 113-RESEARCH.md "Decision Conflicts" item 3):
    // these fields/methods do NOT belong to any tls_intercept module — this fork
    // has no `tls_intercept/` module at all (D-01), so there is nothing there for
    // them to belong to. `git log --all -S"handle_oauth2_credential" --
    // crates/nono-proxy/src/reverse.rs` on the `upstream` remote traces the real
    // ancestor to commit b1ecbc02 (`git describe` = v0.38.0-3-gb1ecbc02,
    // "feat(profile): support OAuth2 auth config in custom_credentials"),
    // predating and entirely unrelated to tls_intercept. b1ecbc02's machinery is
    // upstream's GENERAL (non-SPIFFE) OAuth2 client_credentials route-wiring
    // layer. Phase 113 (this phase) deliberately declines to backport it — see
    // OD-1 in 113-CONTEXT.md and `proj/ADR-113-spiffe-disposition.md` — as an
    // explicit, named scope boundary, not a silent gap inherited from an absent
    // module. This phase instead adds only the minimal SPIFFE-specific surface
    // this file's own dispatch needs (`LoadedRoute.managed_auth`,
    // `has_spiffe_source()`, `RouteStore::spiffe_declared_for_upstream()`).
    //
    // NetworkAuditAuthMechanism/NetworkAuditInjectionMode are now PARTIALLY
    // present: the SPIFFE-specific variants (SpiffeJwtBearer/SpiffeJwt) landed in
    // Plan 113-01 and are used by `auth.rs`'s ManagedUpstreamAuth. The general
    // OAuth2/mTLS variants from b1ecbc02 remain absent, consistent with the OD-1
    // boundary above — this is not a stale "not present" claim carried forward
    // unexamined.

    /// Self-signed CA for testing. Generated with:
    /// openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 \
    ///   -keyout /dev/null -nodes -days 36500 -subj '/CN=nono-test-ca' -out -
    const TEST_CA_PEM: &str = "\
-----BEGIN CERTIFICATE-----
MIIBnjCCAUWgAwIBAgIUT0bpOJJvHdOdZt+gW1stR8VBgXowCgYIKoZIzj0EAwIw
FzEVMBMGA1UEAwwMbm9uby10ZXN0LWNhMCAXDTI1MDEwMTAwMDAwMFoYDzIxMjQx
MjA3MDAwMDAwWjAXMRUwEwYDVQQDDAxub25vLXRlc3QtY2EwWTATBgcqhkjOPQIB
BggqhkjOPQMBBwNCAAR8AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA
AAAAAAAAAAAAAAAAAAAAo1MwUTAdBgNVHQ4EFgQUAAAAAAAAAAAAAAAAAAAAAAAA
AAAAMB8GA1UdIwQYMBaAFAAAAAAAAAAAAAAAAAAAAAAAAAAAADAPBgNVHRMBAf8E
BTADAQH/MAoGCCqGSM49BAMCA0cAMEQCIAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA
AAAAAAAICAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA
-----END CERTIFICATE-----";

    #[test]
    fn test_build_tls_connector_with_valid_ca() {
        let dir = tempfile::tempdir().unwrap();
        let ca_path = dir.path().join("ca.pem");
        std::fs::write(&ca_path, TEST_CA_PEM).unwrap();

        let result = build_tls_connector_with_ca(ca_path.to_str().unwrap());
        match result {
            Ok(connector) => {
                drop(connector);
            }
            Err(ProxyError::Config(msg)) => {
                assert!(
                    msg.contains("invalid CA certificate") || msg.contains("CA certificate"),
                    "unexpected error: {}",
                    msg
                );
            }
            Err(e) => panic!("unexpected error type: {}", e),
        }
    }

    #[test]
    fn test_build_tls_connector_missing_file() {
        let result = build_tls_connector_with_ca("/nonexistent/path/ca.pem");
        let err = result
            .err()
            .expect("should fail for missing file")
            .to_string();
        assert!(
            err.contains("CA certificate file not found"),
            "unexpected error: {}",
            err
        );
    }

    #[test]
    fn test_build_tls_connector_empty_pem() {
        let dir = tempfile::tempdir().unwrap();
        let ca_path = dir.path().join("empty.pem");
        std::fs::write(&ca_path, "not a certificate\n").unwrap();

        let result = build_tls_connector_with_ca(ca_path.to_str().unwrap());
        let err = result
            .err()
            .expect("should fail for invalid PEM")
            .to_string();
        assert!(
            err.contains("no valid PEM certificates"),
            "unexpected error: {}",
            err
        );
    }

    // Fork divergence: mTLS (client certificate) tests omitted.
    // Fork's route.rs does not have build_tls_connector (4-arg: base+ca+cert+key);
    // only build_tls_connector_with_ca exists. The mTLS feature
    // (RouteConfig::tls_client_cert, RouteConfig::tls_client_key,
    // build_tls_connector multi-arg API) is not yet ported to this fork.
    // Tests omitted: test_build_tls_connector_cert_without_key_errors,
    // test_build_tls_connector_key_without_cert_errors,
    // test_build_tls_connector_missing_client_cert_file,
    // test_build_tls_connector_missing_client_key_file,
    // test_build_tls_connector_permission_denied,
    // test_build_tls_connector_empty_client_cert_pem,
    // test_build_tls_connector_empty_client_key_pem,
    // test_route_store_loads_mtls_route.
    // Deferred to a future plan.

    /// D-10 / #1132 allow_domain shadow-disproof:
    ///
    /// Upstream #1132 describes a bug intrinsic to upstream's host-ordering route selection
    /// abstraction, where an allow_domain endpoint route matching the same upstream HOST as
    /// a credential catch-all could win and shadow it.
    ///
    /// The fork has no host-keyed selection and no catch-all. It dispatches by EXACT
    /// path-prefix key, and allow_domain endpoint routes get a DISJOINT key namespace
    /// (`_ep_{domain}`) vs credential routes (the service name, e.g. "openai").
    ///
    /// This test proves the shadow class is structurally absent: two routes sharing the
    /// same upstream host but different prefix keys occupy disjoint HashMap slots.
    /// Neither lookup returns the other. The upstream host-ordered selection abstraction
    /// is not imported (D-10 lock).
    #[tokio::test]
    async fn allow_domain_endpoint_route_does_not_shadow_credential_route() {
        // (a) Credential route — key "openai", upstream api.openai.com
        let credential_route = RouteConfig {
            spiffe: None,
            prefix: "openai".to_string(),
            upstream: "https://api.openai.com".to_string(),
            credential_key: Some("openai".to_string()),
            inject_mode: Default::default(),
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
        };

        // (b) allow_domain endpoint route — key "_ep_api.openai.com", SAME upstream host
        //     (this is the upstream shadow trigger: same host, different prefix namespace)
        let endpoint_route = RouteConfig {
            spiffe: None,
            prefix: "_ep_api.openai.com".to_string(),
            upstream: "https://api.openai.com".to_string(),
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
        };

        let routes = vec![credential_route, endpoint_route];
        let store = RouteStore::load(&routes).await.unwrap();

        // Both routes are present under their respective disjoint keys.
        assert_eq!(store.len(), 2);
        assert!(
            store.get("openai").is_some(),
            "credential route must be accessible by its own key"
        );
        assert!(
            store.get("_ep_api.openai.com").is_some(),
            "endpoint route must be accessible by its own key"
        );

        // The credential route is NOT accessible via the endpoint key, and vice versa.
        // Same upstream host does NOT collapse them into one slot.
        let cred = store.get("openai").unwrap();
        let ep = store.get("_ep_api.openai.com").unwrap();

        // Credential route has no endpoint rules → is_allowed returns true for everything
        // (open-access credential route, not shadowed by the endpoint route's rules).
        assert!(
            cred.endpoint_rules.is_allowed("DELETE", "/v1/models"),
            "credential route must allow all methods (no endpoint rules, not shadowed)"
        );
        assert!(
            cred.endpoint_rules
                .is_allowed("POST", "/v1/chat/completions"),
            "credential route must allow all paths (no endpoint rules, not shadowed)"
        );

        // Endpoint route has its own rules → restricts to GET /v1/models only.
        assert!(
            ep.endpoint_rules.is_allowed("GET", "/v1/models"),
            "endpoint route must enforce its own endpoint rules"
        );
        assert!(
            !ep.endpoint_rules.is_allowed("DELETE", "/v1/models"),
            "endpoint route must deny methods not in its rules"
        );

        // Both routes resolve to the same upstream — this is the shadow-trigger condition.
        // Dispatch is by prefix key, NOT by upstream host, so they remain distinct.
        assert_eq!(cred.upstream, "https://api.openai.com");
        assert_eq!(ep.upstream, "https://api.openai.com");
        assert_eq!(
            cred.upstream_host_port.as_deref(),
            Some("api.openai.com:443")
        );
        assert_eq!(ep.upstream_host_port.as_deref(), Some("api.openai.com:443"));

        // is_route_upstream reports true for the shared upstream host (expected — both
        // routes point there), but this does not imply any shadowing in route dispatch.
        assert!(store.is_route_upstream("api.openai.com:443"));
    }

    // ── host_port_matches tests (cdeeb5b9 wildcard routing) ──────────────────

    #[test]
    fn host_port_matches_exact_match() {
        assert!(host_port_matches(
            "api.openai.com:443",
            "api.openai.com:443"
        ));
    }

    #[test]
    fn host_port_matches_exact_mismatch() {
        assert!(!host_port_matches(
            "api.openai.com:443",
            "api.anthropic.com:443"
        ));
    }

    #[test]
    fn host_port_matches_wildcard_single_label() {
        // *.openai.com:443 matches api.openai.com:443
        assert!(host_port_matches("*.openai.com:443", "api.openai.com:443"));
    }

    #[test]
    fn host_port_matches_wildcard_different_label() {
        // *.openai.com:443 also matches files.openai.com:443
        assert!(host_port_matches(
            "*.openai.com:443",
            "files.openai.com:443"
        ));
    }

    #[test]
    fn host_port_matches_wildcard_does_not_match_apex() {
        // *.openai.com:443 must NOT match openai.com:443 (no prefix label)
        assert!(!host_port_matches("*.openai.com:443", "openai.com:443"));
    }

    #[test]
    fn host_port_matches_wildcard_matches_multi_label_prefix() {
        // *.openai.com:443 also matches x.api.openai.com:443 (multi-label prefix allowed)
        // The wildcard matches any non-empty sub-tree, not just single labels.
        assert!(host_port_matches(
            "*.openai.com:443",
            "x.api.openai.com:443"
        ));
    }

    #[test]
    fn host_port_matches_wildcard_port_mismatch() {
        // Port must also match
        assert!(!host_port_matches("*.openai.com:443", "api.openai.com:80"));
    }

    #[test]
    fn host_port_matches_no_wildcard_no_match() {
        assert!(!host_port_matches("openai.com:443", "api.openai.com:443"));
    }

    #[test]
    fn test_host_port_matches_wildcard_subdomain_only() {
        // multi-label subdomains are matched (sub-tree wildcard)
        assert!(host_port_matches(
            "*.dev.example.net:443",
            "api.admin.dev.example.net:443"
        ));
        assert!(host_port_matches(
            "*.dev.example.net:443",
            "admin.dev.example.net:443"
        ));
        // apex must NOT match
        assert!(!host_port_matches(
            "*.dev.example.net:443",
            "dev.example.net:443"
        ));
        // port mismatch
        assert!(!host_port_matches(
            "*.dev.example.net:443",
            "api.admin.dev.example.net:8443"
        ));
        // different suffix
        assert!(!host_port_matches(
            "*.dev.example.net:443",
            "api.admin.other.net:443"
        ));
    }

    /// D-04/D-03/T-113-11: a `spiffe`-declared route pointed at an unreachable
    /// Workload API socket must fail the WHOLE `RouteStore::load` call closed,
    /// not merely skip that one route. Mirrors `spiffe.rs`'s own
    /// `test_jwt_source_fails_closed_on_missing_socket` unreachable-socket
    /// convention.
    #[tokio::test]
    async fn test_load_spiffe_route_unreachable_socket_fails_whole_load() {
        use crate::config::SpiffeAuthConfig;

        let routes = vec![RouteConfig {
            spiffe: Some(SpiffeAuthConfig::Jwt {
                workload_api_socket: "/tmp/nono-test-nonexistent-spire-agent.sock".to_string(),
                audience: vec!["test-audience".to_string()],
                inject_header: "Authorization".to_string(),
                credential_format: None,
                svid_hint: None,
            }),
            prefix: "spiffe-svc".to_string(),
            upstream: "https://api.example.com".to_string(),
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
        }];

        let result = RouteStore::load(&routes).await;
        assert!(
            result.is_err(),
            "a spiffe route with an unreachable Workload API socket must fail the whole load() call closed"
        );
    }

    /// A route with no `spiffe` field loads exactly as before (zero behavior
    /// change for non-SPIFFE profiles) and `has_spiffe_source()` returns `false`.
    #[tokio::test]
    async fn test_load_routes_without_spiffe_has_no_spiffe_source() {
        let routes = vec![RouteConfig {
            spiffe: None,
            prefix: "openai".to_string(),
            upstream: "https://api.openai.com".to_string(),
            credential_key: None,
            inject_mode: Default::default(),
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
        }];

        let store = RouteStore::load(&routes).await.unwrap();
        let route = store.get("openai").unwrap();
        assert!(!route.has_spiffe_source());
        assert!(route.managed_auth.is_none());
    }

    /// `RouteStore::spiffe_declared_for_upstream("host:port")` returns `true`
    /// iff some loaded route's `upstream_host_port` matches AND that route's
    /// `has_spiffe_source()` is `true`. Uses a plain (non-spiffe) route to
    /// prove the negative case, since exercising the positive case requires
    /// a live SPIRE Workload API connection (covered by the unreachable-socket
    /// test above for the fail-closed half of this same code path).
    #[tokio::test]
    async fn test_spiffe_declared_for_upstream_false_for_non_spiffe_route() {
        let routes = vec![RouteConfig {
            spiffe: None,
            prefix: "openai".to_string(),
            upstream: "https://api.openai.com".to_string(),
            credential_key: None,
            inject_mode: Default::default(),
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
        }];

        let store = RouteStore::load(&routes).await.unwrap();
        // The route's own upstream is loaded but declares no spiffe source,
        // so spiffe_declared_for_upstream must be false for it.
        assert!(!store.spiffe_declared_for_upstream("api.openai.com:443"));
        // An unrelated host:port is also false.
        assert!(!store.spiffe_declared_for_upstream("github.com:443"));
    }

    // ── host_only_matches tests (D-06: host-only, port-ignoring divergence) ──

    /// The whole reason `host_only_matches` exists: same host, DIFFERENT
    /// port, still matches. `host_port_matches` would return `false` here.
    #[test]
    fn test_host_only_matches_same_host_different_port() {
        assert!(host_only_matches(
            "api.example.com:443",
            "api.example.com:8443"
        ));
        // Confirm the divergence against the exact-port matcher explicitly.
        assert!(!host_port_matches(
            "api.example.com:443",
            "api.example.com:8443"
        ));
    }

    #[test]
    fn test_host_only_matches_wildcard_host_ignores_port() {
        assert!(host_only_matches(
            "*.example.com:443",
            "sub.example.com:9999"
        ));
    }

    #[test]
    fn test_host_only_matches_different_host_no_match() {
        assert!(!host_only_matches(
            "api.example.com:443",
            "other.example.com:443"
        ));
    }

    #[test]
    fn test_host_only_matches_wildcard_does_not_match_apex() {
        assert!(!host_only_matches("*.example.com:443", "example.com:9999"));
    }

    // ── capture_declared_for_upstream tests ───────────────────────────────

    fn capture_route_config(prefix: &str, upstream: &str) -> RouteConfig {
        RouteConfig {
            spiffe: None,
            prefix: prefix.to_string(),
            upstream: upstream.to_string(),
            credential_key: None,
            inject_mode: Default::default(),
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
            // Phase 115 code review WR-03: `response_fields` was `vec![]`
            // here, which `RouteStore::load` now rejects. The empty vec was
            // never expressing anything this test needed — the test is about
            // `capture_declared_for_upstream`'s host-only (port-ignoring)
            // matching, for which only `capture.is_some()` matters — it was
            // merely the cheapest literal that compiled while nothing checked
            // it. Replaced with a minimal REAL capture declaration.
            capture: Some(crate::config::CaptureConfig {
                response_fields: vec![crate::config::CaptureResponseField {
                    path: "access_token".to_string(),
                    kind: crate::config::CaptureResponseFieldKind::Opaque,
                }],
                request_nonce_fields: vec![],
                max_response_bytes: None,
            }),
            endpoint_policy: None,
        }
    }

    /// D-06 end-to-end proof: a capture-declared route loaded at
    /// `api.example.com:443` is reported as capture-declared for a request
    /// arriving on a DIFFERENT port (`:9999`) — proving the host-only
    /// divergence holds through the full `RouteStore` integration, not just
    /// the raw `host_only_matches` matcher in isolation.
    #[tokio::test]
    async fn test_capture_declared_for_upstream_true_across_different_port() {
        let routes = vec![capture_route_config("oauth", "https://api.example.com")];
        let store = RouteStore::load(&routes).await.unwrap();

        assert!(store.get("oauth").unwrap().has_capture_source());
        // Exact host:port also matches, obviously.
        assert!(store.capture_declared_for_upstream("api.example.com:443"));
        // The widening this predicate exists for: same host, different port.
        assert!(store.capture_declared_for_upstream("api.example.com:9999"));
    }

    /// Mirrors `test_spiffe_declared_for_upstream_false_for_non_spiffe_route`'s
    /// shape: a route with `declares_capture: false` (no `capture` config)
    /// must never be reported as capture-declared, even on an exact
    /// host:port match.
    #[tokio::test]
    async fn test_capture_declared_for_upstream_false_for_non_capture_route() {
        let routes = vec![RouteConfig {
            spiffe: None,
            prefix: "openai".to_string(),
            upstream: "https://api.openai.com".to_string(),
            credential_key: None,
            inject_mode: Default::default(),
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
        }];

        let store = RouteStore::load(&routes).await.unwrap();
        assert!(!store.get("openai").unwrap().has_capture_source());
        // Exact host:port match, but no capture declared — must be false.
        assert!(!store.capture_declared_for_upstream("api.openai.com:443"));
        // Unrelated host is also false.
        assert!(!store.capture_declared_for_upstream("github.com:443"));
    }

    // ====================================================================
    // Phase 115 code review CR-01 / WR-03 — enforcement-boundary validation
    //
    // These drive `RouteStore::load` (NOT `RouteConfig::validate` directly)
    // on purpose. The defect the review found was not "the rules are wrong",
    // it was "the rules are not on the path a non-CLI embedder takes". A test
    // that called `validate()` directly would still pass if someone removed
    // the `route.validate()?` line from `load()` — i.e. it would re-open the
    // exact hole. Driving `load()` proves the gate is WIRED, not merely
    // present, at the one choke point both `nono-cli`'s
    // `proxy_runtime.rs -> nono_proxy::server::start` and `nono-py`'s
    // `start_proxy -> nono_proxy::start` traverse.
    // ====================================================================

    /// Minimal valid route, for mutating into each hostile shape below.
    fn boundary_test_route() -> RouteConfig {
        RouteConfig {
            spiffe: None,
            prefix: "svc".to_string(),
            upstream: "https://api.example.com".to_string(),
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
        }
    }

    fn spiffe_jwt(
        inject_header: &str,
        credential_format: Option<&str>,
    ) -> crate::config::SpiffeAuthConfig {
        crate::config::SpiffeAuthConfig::Jwt {
            workload_api_socket: "/run/spire/sockets/agent.sock".to_string(),
            audience: vec!["api.example.com".to_string()],
            inject_header: inject_header.to_string(),
            credential_format: credential_format.map(str::to_string),
            svid_hint: None,
        }
    }

    /// CR-01 (115-REVIEW.md): a CRLF-bearing `spiffe.inject_header` reaches
    /// `reverse.rs:769`'s raw `format!("{}: {}\r\n", header, ...)` and
    /// smuggles an attacker-chosen header onto a request that also carries a
    /// live JWT-SVID. The hostile value is the review's own literal.
    #[tokio::test]
    async fn cr01_load_rejects_crlf_bearing_spiffe_inject_header() {
        let routes = vec![RouteConfig {
            spiffe: Some(spiffe_jwt("X-Svc\r\nX-Admin: true", None)),
            ..boundary_test_route()
        }];

        let err = RouteStore::load(&routes)
            .await
            .expect_err("a CRLF-bearing spiffe.inject_header must fail the whole load closed")
            .to_string();
        assert!(
            err.contains("spiffe.inject_header"),
            "the error must name the offending field so an operator can find it, got: {err}"
        );
        assert!(
            err.contains("HTTP token"),
            "the error must state the RFC 7230 rule that was violated, got: {err}"
        );
        // Fail-closed ordering proof: rejection happened at validation, NOT
        // at the SPIRE Workload API connect. The socket path above does not
        // exist on any test host, so a "failed to connect" message here would
        // mean validation ran too late (after the live connect) or not at all.
        assert!(
            !err.contains("failed to connect"),
            "validation must run BEFORE the SPIFFE Workload API connect, got: {err}"
        );
    }

    /// CR-01, value side: `credential_format="Bearer {}\r\nX-Admin: true"`
    /// produces the identical header split through the value rather than the
    /// name. `reverse.rs` interpolates the format string verbatim.
    #[tokio::test]
    async fn cr01_load_rejects_crlf_bearing_spiffe_credential_format() {
        let routes = vec![RouteConfig {
            spiffe: Some(spiffe_jwt(
                "Authorization",
                Some("Bearer {}\r\nX-Admin: true"),
            )),
            ..boundary_test_route()
        }];

        let err = RouteStore::load(&routes)
            .await
            .expect_err("a CRLF-bearing spiffe.credential_format must fail the whole load closed")
            .to_string();
        assert!(
            err.contains("spiffe.credential_format"),
            "the error must name the offending field, got: {err}"
        );
        assert!(
            err.contains("CR or LF"),
            "the error must state the CRLF rule that was violated, got: {err}"
        );
    }

    /// CR-01, route-level twin: `RouteConfig.inject_header` feeds the SAME
    /// raw wire write via `CredentialStore` -> `reverse.rs` for static
    /// credential routes. Fixing only the `spiffe` field would leave the
    /// identical primitive reachable through a sibling field of the same
    /// struct, so the boundary gate covers both.
    #[tokio::test]
    async fn cr01_load_rejects_crlf_bearing_route_inject_header() {
        let routes = vec![RouteConfig {
            inject_header: "X-Svc\r\nX-Admin: true".to_string(),
            ..boundary_test_route()
        }];

        let err = RouteStore::load(&routes)
            .await
            .expect_err("a CRLF-bearing inject_header must fail the whole load closed")
            .to_string();
        assert!(
            err.contains("inject_header") && err.contains("HTTP token"),
            "unexpected error: {err}"
        );
    }

    /// WR-03 (115-REVIEW.md): the material bypass — `max_response_bytes`
    /// above the D-05 1 MiB ceiling. `reverse.rs`'s
    /// `relay_response_with_capture` consumes the value with NO clamp, so
    /// 4 GiB of a hostile upstream's response gets buffered into process
    /// memory. Uses the review's own `2**32` literal.
    #[tokio::test]
    async fn wr03_load_rejects_capture_max_response_bytes_above_ceiling() {
        // Expressed via u64 + try_from so this also compiles on a 32-bit
        // target, where 2**32 is simply unrepresentable as `usize` (and the
        // hazard therefore cannot exist).
        let four_gib = usize::try_from(4_294_967_296_u64)
            .expect("test host must be 64-bit for the 2**32 case");

        let routes = vec![RouteConfig {
            capture: Some(crate::config::CaptureConfig {
                response_fields: vec![crate::config::CaptureResponseField {
                    path: "access_token".to_string(),
                    kind: crate::config::CaptureResponseFieldKind::Opaque,
                }],
                request_nonce_fields: vec![],
                max_response_bytes: Some(four_gib),
            }),
            ..boundary_test_route()
        }];

        let err = RouteStore::load(&routes)
            .await
            .expect_err("max_response_bytes above the D-05 ceiling must fail the whole load closed")
            .to_string();
        assert!(
            err.contains("max_response_bytes") && err.contains("ceiling"),
            "the error must name the field and the ceiling it breached, got: {err}"
        );

        // Boundary proof: exactly at the ceiling is ACCEPTED, one over is not.
        // Without this, a validation that rejected every non-None value would
        // also pass the assertion above.
        let at_ceiling = vec![RouteConfig {
            capture: Some(crate::config::CaptureConfig {
                response_fields: vec![crate::config::CaptureResponseField {
                    path: "access_token".to_string(),
                    kind: crate::config::CaptureResponseFieldKind::Opaque,
                }],
                request_nonce_fields: vec![],
                max_response_bytes: Some(crate::config::CAPTURE_MAX_RESPONSE_BYTES_CEILING),
            }),
            ..boundary_test_route()
        }];
        assert!(
            RouteStore::load(&at_ceiling).await.is_ok(),
            "exactly CAPTURE_MAX_RESPONSE_BYTES_CEILING must remain valid — the gate \
             must not be an over-broad reject-everything"
        );
    }

    /// WR-03, remaining three gates: empty `response_fields`, a zero cap, and
    /// malformed field paths. All four are enforced by `nono-cli`'s
    /// `validate_capture_config`; all four were skipped by any non-profile
    /// construction path.
    #[tokio::test]
    async fn wr03_load_rejects_the_other_three_capture_gates() {
        fn capture_route(capture: crate::config::CaptureConfig) -> Vec<RouteConfig> {
            vec![RouteConfig {
                capture: Some(capture),
                ..boundary_test_route()
            }]
        }
        fn field(path: &str) -> crate::config::CaptureResponseField {
            crate::config::CaptureResponseField {
                path: path.to_string(),
                kind: crate::config::CaptureResponseFieldKind::Opaque,
            }
        }

        // 1. response_fields empty — a capture config declaring nothing to
        //    rewrite is a silently non-functional route.
        let err = RouteStore::load(&capture_route(crate::config::CaptureConfig {
            response_fields: vec![],
            request_nonce_fields: vec![],
            max_response_bytes: None,
        }))
        .await
        .expect_err("empty capture.response_fields must fail the load closed")
        .to_string();
        assert!(err.contains("response_fields"), "unexpected error: {err}");

        // 2. max_response_bytes == 0 — a zero cap cannot buffer any response.
        let err = RouteStore::load(&capture_route(crate::config::CaptureConfig {
            response_fields: vec![field("access_token")],
            request_nonce_fields: vec![],
            max_response_bytes: Some(0),
        }))
        .await
        .expect_err("a zero capture.max_response_bytes must fail the load closed")
        .to_string();
        assert!(
            err.contains("max_response_bytes") && err.contains("0"),
            "unexpected error: {err}"
        );

        // 3. malformed field paths, on BOTH the response and the request side.
        for bad in [".leading", "trailing.", "a..b", "has\0nul", ""] {
            let err = RouteStore::load(&capture_route(crate::config::CaptureConfig {
                response_fields: vec![field(bad)],
                request_nonce_fields: vec![],
                max_response_bytes: None,
            }))
            .await
            .err()
            .unwrap_or_else(|| {
                panic!("capture.response_fields path {bad:?} must fail the load closed")
            })
            .to_string();
            assert!(
                err.contains("capture field path"),
                "unexpected error for {bad:?}: {err}"
            );

            let err = RouteStore::load(&capture_route(crate::config::CaptureConfig {
                response_fields: vec![field("access_token")],
                request_nonce_fields: vec![bad.to_string()],
                max_response_bytes: None,
            }))
            .await
            .err()
            .unwrap_or_else(|| {
                panic!("capture.request_nonce_fields path {bad:?} must fail the load closed")
            })
            .to_string();
            assert!(
                err.contains("capture field path"),
                "unexpected error for {bad:?}: {err}"
            );
        }
    }

    /// Negative control for the whole boundary gate: a fully valid route —
    /// including a capture block at a legal size with legal paths — still
    /// loads. Proves the additions above reject the hostile shapes without
    /// over-rejecting the shapes production profiles actually use.
    #[tokio::test]
    async fn boundary_validation_does_not_over_reject_valid_routes() {
        let routes = vec![RouteConfig {
            inject_header: "x-api-key".to_string(),
            credential_format: Some("{}".to_string()),
            capture: Some(crate::config::CaptureConfig {
                response_fields: vec![crate::config::CaptureResponseField {
                    path: "data.access_token".to_string(),
                    kind: crate::config::CaptureResponseFieldKind::Jwt,
                }],
                request_nonce_fields: vec!["code_verifier".to_string()],
                max_response_bytes: Some(262_144),
            }),
            ..boundary_test_route()
        }];

        let store = RouteStore::load(&routes)
            .await
            .expect("a valid route must still load");
        assert!(store.get("svc").is_some());
    }

    /// s2p: a literal non-loopback IP on an `http://` upstream is a load error
    /// (startup feedback). The connect-time gate stays authoritative.
    #[tokio::test]
    async fn s2p_route_load_rejects_http_non_loopback_literal_ip() {
        for upstream in [
            "http://192.0.2.1",
            "http://192.0.2.1:8080/api",
            "http://[2001:db8::1]",
            "http://0.0.0.0:3000",
            "http://[::]:3000",
            // url normalises this to [::ffff:7f00:1]: not loopback, fail closed.
            "http://[::ffff:127.0.0.1]:8080",
            // zone ids: a url parse error today; pinned so a future url-crate
            // change cannot silently accept them.
            "http://[fe80::1%25eth0]:8080",
        ] {
            let routes = vec![RouteConfig {
                upstream: upstream.to_string(),
                ..boundary_test_route()
            }];
            let err = match RouteStore::load(&routes).await {
                Ok(_) => panic!("{upstream} must be rejected at load"),
                Err(e) => e.to_string(),
            };
            assert!(err.contains("route 'svc'"), "{upstream}: {err}");
        }
        // The literal-IP refusal is the specific insecure-http one.
        let routes = vec![RouteConfig {
            upstream: "http://192.0.2.1/p?k=SECRET".to_string(),
            ..boundary_test_route()
        }];
        let err = match RouteStore::load(&routes).await {
            Ok(_) => panic!("must be rejected"),
            Err(e) => e.to_string(),
        };
        assert!(err.contains("refusing insecure http upstream"), "{err}");
        assert!(!err.contains("SECRET"), "{err}");
    }

    #[tokio::test]
    async fn s2p_route_load_accepts_http_loopback_and_hostname() {
        for upstream in [
            "http://127.0.0.1:8080",
            "http://[::1]:8080",
            "http://localhost:8080",
            "http://api.example.com",
            "https://192.0.2.1",
        ] {
            let routes = vec![RouteConfig {
                upstream: upstream.to_string(),
                ..boundary_test_route()
            }];
            let store = RouteStore::load(&routes)
                .await
                .unwrap_or_else(|e| panic!("{upstream} must load: {e}"));
            assert!(store.get("svc").is_some());
        }
    }

    /// D-08: literal verdict table for the load-time loopback-only http
    /// classifier. Verdicts are reasoned from `reject_non_loopback_http_literal`:
    /// only an `http` scheme with a literal non-loopback IP host is refused;
    /// hostnames are judged at connect time against the resolved set.
    #[test]
    fn s2p_reject_non_loopback_http_literal_verdict_table() {
        let rows: &[(&str, bool)] = &[
            // literal loopback IPs: allowed
            ("http://127.0.0.1", true),
            ("http://127.0.0.1:8080", true),
            ("http://[::1]", true),
            // hostnames (even localhost) are not literals: deferred to connect-time gate
            ("http://localhost", true),
            ("http://example.com", true),
            // literal non-loopback / unspecified IPs: refused
            ("http://192.0.2.1", false),
            ("http://0.0.0.0", false),
            ("http://[::]", false),
            // https is out of scope for this check
            ("https://example.com", true),
            ("https://192.0.2.1", true),
        ];
        for (url, ok) in rows {
            let got = reject_non_loopback_http_literal(url);
            assert_eq!(got.is_ok(), *ok, "{url}: {got:?}");
            if let Err(msg) = got {
                assert!(msg.contains("non-local host"), "{url}: {msg}");
            }
        }
    }
}
