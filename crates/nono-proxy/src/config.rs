//! Proxy configuration types.
//!
//! Defines the configuration for the proxy server, including allowed hosts,
//! credential routes, and external proxy settings.

use globset::GlobBuilder;
use serde::{Deserialize, Serialize};
use std::net::IpAddr;
use zeroize::Zeroizing;

/// Credential injection mode determining how credentials are inserted into requests.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InjectMode {
    /// Inject credential into an HTTP header (default)
    #[default]
    Header,
    /// Replace a pattern in the URL path with the credential
    UrlPath,
    /// Add or replace a query parameter with the credential
    QueryParam,
    /// Use HTTP Basic Authentication (credential format: "username:password")
    BasicAuth,
}

/// Configuration for the proxy server.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyConfig {
    /// Bind address (default: 127.0.0.1)
    #[serde(default = "default_bind_addr")]
    pub bind_addr: IpAddr,

    /// Bind port (0 = OS-assigned ephemeral port)
    #[serde(default)]
    pub bind_port: u16,

    /// Allowed hosts for CONNECT mode (exact match + wildcards).
    /// Empty = allow all hosts (except deny list), unless `strict_filter`
    /// is `true`.
    #[serde(default)]
    pub allowed_hosts: Vec<String>,

    /// When `true`, an empty `allowed_hosts` denies every host instead of
    /// falling back to allow-all.
    #[serde(default)]
    pub strict_filter: bool,

    /// Caller-supplied hosts to deny through the proxy (exact match +
    /// wildcards), evaluated before the allowlist. Additive to the
    /// hardcoded cloud-metadata deny list — never an allowlist substitute
    /// (ADR-108: `deny_domain` is adapt, deny-layer-only). Empty = no
    /// additional deny entries.
    #[serde(default)]
    pub denied_hosts: Vec<String>,

    /// Reverse proxy credential routes.
    #[serde(default)]
    pub routes: Vec<RouteConfig>,

    /// External (enterprise) proxy URL for passthrough mode.
    /// When set, CONNECT requests are chained to this proxy.
    #[serde(default)]
    pub external_proxy: Option<ExternalProxyConfig>,

    /// Outbound TCP ports that the sandbox allows direct connections on
    /// (via Landlock ConnectTcp). Hosts whose resolved port is NOT in this
    /// set must go through the proxy and should NOT appear in NO_PROXY.
    #[serde(default)]
    pub direct_connect_ports: Vec<u16>,

    /// Additional client-side proxy bypass entries to append to generated
    /// NO_PROXY/no_proxy values.
    ///
    /// These entries are host patterns only. They do not grant network access;
    /// they only tell standard HTTP clients not to use the local nono proxy for
    /// matching destinations — the underlying sandbox permission (Landlock /
    /// Seatbelt) is unaffected. Route upstreams that require L7 filtering or
    /// credential injection are rejected at proxy startup if they overlap an
    /// entry here (`validate_no_proxy_route_conflicts`), and entries that
    /// overlap `allowed_hosts` are rejected too
    /// (`validate_no_proxy_allowed_host_conflicts`) — `no_proxy` is a bypass
    /// surface in a default-deny tool and must never silently widen it.
    #[serde(default)]
    pub no_proxy: Vec<String>,

    /// Maximum concurrent connections (0 = unlimited).
    #[serde(default)]
    pub max_connections: usize,

    /// Enable HTTP/2 ALPN negotiation for upstream connections.
    ///
    /// When `true`, the upstream connection pool advertises `h2` via ALPN
    /// and will use HTTP/2 multiplexing when the upstream server supports it.
    /// Defaults to `false` (HTTP/1.1 with keep-alive).
    /// Equivalent to the `--allow-http2` CLI flag.
    #[serde(default)]
    pub enable_h2: bool,

    /// When `false`, every request on the bind address is accepted without
    /// validating the session token / credential phantom-token — the
    /// reverse-proxy (credential-injection and no-credential L7-filtering)
    /// auth checks are skipped entirely.
    ///
    /// Set by the standalone `nono proxy --no-auth` command. The sandboxed
    /// `run`/`shell`/`wrap` path and the default standalone invocation leave
    /// this `true`, matching this fork's pre-existing (always-authenticated)
    /// reverse-proxy behavior byte-for-byte.
    /// Phase 112 SEC-07 (adapted from upstream `2663e990`, #1261).
    #[serde(default = "default_require_auth")]
    pub require_auth: bool,

    /// When `true`, an HTTP CONNECT tunnel with a missing/invalid
    /// `Proxy-Authorization` header is rejected with `407` before any
    /// DNS/filter/upstream work, instead of being tunnelled through with
    /// only a debug log.
    ///
    /// The sandboxed `run`/`shell`/`wrap` path's existing lenient CONNECT
    /// behavior (this flag `false`, the default) tolerates clients — e.g.
    /// Node.js undici — that don't echo URL-userinfo credentials as
    /// `Proxy-Authorization` on CONNECT, relying on the OS sandbox as the
    /// trust boundary instead. The standalone `nono proxy` command sets this
    /// `true` unless `--no-auth`, since it has no OS sandbox behind it and
    /// the session token is the only auth boundary for external tools.
    /// Phase 112 SEC-07 (adapted from upstream `2663e990`, #1261).
    #[serde(default)]
    pub strict_connect_auth: bool,

    /// When `true` (the default, fail-secure) the proxy keeps an in-memory
    /// network audit log that callers drain via `ProxyHandle::drain_audit_events`.
    /// When `false` no audit buffer is allocated and every audit record is a
    /// no-op, so the bounded-buffer-full warning can never fire. Wired from
    /// `nono run --no-audit` (D-26, absorbs upstream #1682).
    #[serde(default = "default_enable_network_audit")]
    pub enable_network_audit: bool,

    /// Per-route rate limits keyed by route prefix (Phase 122 NETH-05,
    /// absorbs upstream #1428). Lives here rather than on `RouteConfig` so no
    /// route literal changes. Empty (the default) means no route is limited.
    /// Validated by [`validate_route_rate_limits`].
    #[serde(default)]
    pub route_rate_limits:
        std::collections::BTreeMap<String, crate::rate_limit::RouteRateLimitConfig>,
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            bind_addr: default_bind_addr(),
            bind_port: 0,
            allowed_hosts: Vec::new(),
            strict_filter: false,
            denied_hosts: Vec::new(),
            routes: Vec::new(),
            external_proxy: None,
            direct_connect_ports: Vec::new(),
            no_proxy: Vec::new(),
            max_connections: 256,
            enable_h2: false,
            require_auth: true,
            strict_connect_auth: false,
            enable_network_audit: true,
            route_rate_limits: std::collections::BTreeMap::new(),
        }
    }
}

/// Validate `ProxyConfig::route_rate_limits` (Phase 122 NETH-05, D-14).
///
/// Every entry must name a configured route prefix (normalized the way routes
/// are keyed), have `requests_per_minute` in `1..=MAX_RATE_LIMIT_RPM` and
/// `burst` in `1..=MAX_RATE_LIMIT_BURST`. Two keys that normalize to the same
/// route are rejected (no silent collapse). Errors name the route id and the
/// field only; no credential or limit value derived from secrets is echoed.
///
/// # Errors
///
/// Returns [`crate::error::ProxyError::Config`] on the first violation, which
/// fails proxy start closed.
pub fn validate_route_rate_limits(config: &ProxyConfig) -> crate::error::Result<()> {
    use crate::rate_limit::{MAX_RATE_LIMIT_BURST, MAX_RATE_LIMIT_RPM};
    let mut seen = std::collections::HashSet::new();
    for (key, limit) in &config.route_rate_limits {
        let label = key.trim_matches('/');
        // WR-05: two raw keys that normalize to the same route would collapse
        // in the limiter (last map entry wins, possibly the looser limit).
        // Refuse instead of resolving a security limit by sort order.
        if !seen.insert(label) {
            return Err(route_config_error(format!(
                "route '{label}': route_rate_limits declares the route more than once; \
                 refusing to start"
            )));
        }
        if !config
            .routes
            .iter()
            .any(|r| r.prefix.trim_matches('/') == label)
        {
            return Err(route_config_error(format!(
                "route '{label}': route_rate_limits names no configured route; refusing to start"
            )));
        }
        if limit.requests_per_minute == 0 || limit.requests_per_minute > MAX_RATE_LIMIT_RPM {
            return Err(route_config_error(format!(
                "route '{label}': route_rate_limits requests_per_minute must be in \
                 1..={MAX_RATE_LIMIT_RPM}; refusing to start"
            )));
        }
        if limit.burst == 0 || limit.burst > MAX_RATE_LIMIT_BURST {
            return Err(route_config_error(format!(
                "route '{label}': route_rate_limits burst must be in \
                 1..={MAX_RATE_LIMIT_BURST}; refusing to start"
            )));
        }
    }
    Ok(())
}

fn default_enable_network_audit() -> bool {
    true
}

fn default_require_auth() -> bool {
    true
}

fn default_bind_addr() -> IpAddr {
    IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
}

// ============================================================================
// no_proxy (#1415, D-06) — validators for the profile-declared client-side
// bypass surface. Ported from upstream 1619275c, adapted to this fork's
// `crate::error::{ProxyError, Result}` idiom. NON-NEGOTIABLE (109-CONTEXT.md
// D-06): `no_proxy` punches holes in the proxy — without these validators an
// entry overlapping `allow_domain` would silently defeat filtering.
// ============================================================================

/// Validate a client-side NO_PROXY entry.
///
/// Accepts single-label local aliases, IP literals, `*.example.com` wildcard
/// suffixes, and `.example.com` suffix patterns. Bare multi-label domains are
/// rejected because common clients treat them as suffix matches. Full URLs,
/// credentials, ports, path/query/fragment-bearing values, comma-separated
/// lists, and catch-all `*` are rejected so profile values cannot silently
/// broaden proxy bypass behavior.
///
/// # Errors
///
/// Returns a human-readable validation error if `entry` is not a host pattern.
#[must_use = "the no_proxy validation result must be handled"]
pub fn validate_no_proxy_entry(entry: &str) -> crate::error::Result<()> {
    if entry.is_empty() {
        return Err(no_proxy_config_error("entry must not be empty"));
    }
    if entry.trim() != entry {
        return Err(no_proxy_config_error(
            "entry must not contain leading or trailing whitespace",
        ));
    }
    if entry
        .chars()
        .any(|c| c.is_control() || c.is_ascii_whitespace())
    {
        return Err(no_proxy_config_error(
            "entry must not contain whitespace or control characters",
        ));
    }
    if entry.contains(',') {
        return Err(no_proxy_config_error(
            "entry must be a single host pattern, not a comma-separated list",
        ));
    }
    if entry.contains("://") {
        return Err(no_proxy_config_error("entry must not include a URL scheme"));
    }
    if entry.contains('@') {
        return Err(no_proxy_config_error("entry must not include credentials"));
    }
    if entry.contains('/') || entry.contains('?') || entry.contains('#') {
        return Err(no_proxy_config_error(
            "entry must not include a path, query, or fragment",
        ));
    }

    if entry.contains('[') || entry.contains(']') {
        if !entry.starts_with('[') || !entry.ends_with(']') {
            return Err(no_proxy_config_error(
                "brackets are only allowed around IPv6 literals",
            ));
        }
        let Some(host) = entry
            .strip_prefix('[')
            .and_then(|host| host.strip_suffix(']'))
        else {
            return Err(no_proxy_config_error(
                "brackets are only allowed around IPv6 literals",
            ));
        };
        if host.parse::<std::net::Ipv6Addr>().is_err() {
            return Err(no_proxy_config_error(
                "bracketed entry must be an IPv6 literal",
            ));
        }
    } else if has_host_port_separator(entry) {
        return Err(no_proxy_config_error("entry must not include a port"));
    }

    validate_no_proxy_host_pattern(entry)
}

fn no_proxy_config_error(message: impl Into<String>) -> crate::error::ProxyError {
    crate::error::ProxyError::Config(message.into())
}

fn has_host_port_separator(entry: &str) -> bool {
    entry
        .rsplit_once(':')
        .is_some_and(|(host, port)| !host.contains(':') && !port.is_empty())
}

pub(crate) fn no_proxy_host_pattern_matches(pattern: &str, host: &str) -> bool {
    let pattern = normalise_no_proxy_host(pattern);
    let host = normalise_no_proxy_host(host);
    if pattern == host {
        return true;
    }

    if let Some(suffix) = pattern.strip_prefix("*.") {
        return host
            .strip_suffix(suffix)
            .is_some_and(|prefix| prefix.ends_with('.') && prefix.len() > 1);
    }

    if let Some(suffix) = pattern.strip_prefix('.') {
        return host == suffix || host.ends_with(&format!(".{suffix}"));
    }

    false
}

/// Return true when a client-side NO_PROXY-style entry could overlap a proxy
/// allow/route host pattern.
///
/// The grammar and overlap semantics live in `nono-proxy` because this crate
/// owns proxy env generation, route protection, and startup fail-safe checks.
/// CLI profile validation calls this helper for parse-time UX but the proxy
/// still enforces the same semantics at startup.
#[must_use]
pub fn no_proxy_entry_overlaps_host_pattern(no_proxy_entry: &str, host_pattern: &str) -> bool {
    let entry_host = strip_no_proxy_port(no_proxy_entry);
    let host_pattern = strip_no_proxy_port(host_pattern);
    if entry_host.is_empty() || host_pattern.is_empty() {
        return true;
    }

    if no_proxy_host_pattern_matches(&entry_host, &host_pattern) {
        return true;
    }
    if bare_single_label_suffix_overlaps_host(&entry_host, &host_pattern) {
        return true;
    }

    let Some(entry_suffix) = no_proxy_suffix_for_overlap(&entry_host) else {
        return false;
    };

    if let Some(host_suffix) = host_pattern
        .strip_prefix("*.")
        .map(normalise_no_proxy_host_pattern)
    {
        if host_suffix.is_empty() {
            return true;
        }
        return domain_suffixes_overlap(&entry_suffix, &host_suffix);
    }

    let host = normalise_no_proxy_host_pattern(&host_pattern);
    host == entry_suffix || host.ends_with(&format!(".{entry_suffix}"))
}

/// Flags a bare single-label suffix entry (e.g. `"com"`, `"internal"`) as
/// overlapping essentially every host under it.
///
/// This is the maintainer-feedback-driven guard from upstream's "Address
/// no_proxy maintainer feedback" step (109-CONTEXT.md D-06): without it, a
/// short bare-label `no_proxy` entry like `"internal"` would not be
/// recognized as overlapping `metadata.google.internal`, letting an operator
/// accidentally punch a hole in cloud-metadata SSRF protection via a
/// plausible-looking short entry.
fn bare_single_label_suffix_overlaps_host(entry: &str, host_pattern: &str) -> bool {
    let entry = normalise_no_proxy_host(entry);
    if entry.is_empty() || entry.contains('.') || entry.contains(':') || entry.contains('*') {
        return false;
    }

    let host = normalise_host_pattern_for_suffix_overlap(host_pattern);
    host == entry || host.ends_with(&format!(".{entry}"))
}

fn normalise_host_pattern_for_suffix_overlap(host_pattern: &str) -> String {
    let normalised = normalise_no_proxy_host(host_pattern);
    normalised
        .strip_prefix("*.")
        .or_else(|| normalised.strip_prefix('.'))
        .unwrap_or(&normalised)
        .to_string()
}

pub(crate) fn strip_no_proxy_port(entry: &str) -> String {
    if let Some(rest) = entry.strip_prefix('[') {
        if let Some((host, remainder)) = rest.split_once(']') {
            if let Some(port) = remainder.strip_prefix(':') {
                if port.parse::<u16>().is_ok() {
                    return format!("[{host}]");
                }
            }
        }
        return entry.to_string();
    }

    if entry.parse::<std::net::Ipv6Addr>().is_ok() {
        return entry.to_string();
    }

    entry
        .rsplit_once(':')
        .and_then(|(host, port)| {
            if host.contains(':') {
                return None;
            }
            port.parse::<u16>().ok().map(|_| host.to_string())
        })
        .unwrap_or_else(|| entry.to_string())
}

fn no_proxy_suffix_for_overlap(entry: &str) -> Option<String> {
    let normalised = normalise_no_proxy_host_pattern(entry);
    let explicit_suffix = entry.starts_with('.') || normalised.starts_with("*.");
    let suffix = normalised.strip_prefix("*.").unwrap_or(&normalised);
    if suffix.is_empty() || suffix.parse::<std::net::IpAddr>().is_ok() {
        return None;
    }
    if explicit_suffix || suffix.contains('.') {
        Some(suffix.to_string())
    } else {
        None
    }
}

fn domain_suffixes_overlap(left: &str, right: &str) -> bool {
    left == right || left.ends_with(&format!(".{right}")) || right.ends_with(&format!(".{left}"))
}

pub(crate) fn normalise_no_proxy_host_pattern(pattern: &str) -> String {
    let normalised = normalise_no_proxy_host(pattern);
    normalised
        .strip_prefix('.')
        .unwrap_or(&normalised)
        .to_string()
}

pub(crate) fn normalise_no_proxy_env_entry(entry: &str) -> String {
    let host = strip_no_proxy_port(entry);
    let normalised = normalise_no_proxy_host(&host);
    if let Some(suffix) = normalised.strip_prefix("*.") {
        format!(".{suffix}")
    } else {
        normalised
    }
}

#[must_use = "no_proxy host pattern validation result must be handled"]
fn validate_no_proxy_host_pattern(pattern: &str) -> crate::error::Result<()> {
    if pattern.is_empty() {
        return Err(no_proxy_config_error("entry host must not be empty"));
    }
    if pattern == "*" {
        return Err(no_proxy_config_error("catch-all '*' is not allowed"));
    }

    let mut prefix = "";
    let host = if let Some(suffix) = pattern.strip_prefix("*.") {
        if suffix.is_empty() {
            return Err(no_proxy_config_error(
                "wildcard entry must include a suffix",
            ));
        }
        if suffix.contains('*') {
            return Err(no_proxy_config_error(
                "wildcards are only allowed as a leading '*.'",
            ));
        }
        prefix = "*.";
        suffix
    } else if let Some(suffix) = pattern.strip_prefix('.') {
        if suffix.is_empty() {
            return Err(no_proxy_config_error("suffix entry must include a domain"));
        }
        if suffix.contains('*') {
            return Err(no_proxy_config_error(
                "wildcards are only allowed as a leading '*.'",
            ));
        }
        prefix = ".";
        suffix
    } else {
        if pattern.contains('*') {
            return Err(no_proxy_config_error(
                "wildcards are only allowed as a leading '*.'",
            ));
        }
        pattern
    };

    // Same normalizer as the proxy filter (D-07): a trailing dot is accepted
    // as normalized; anything un-normalizable is a load error.
    let bracket_stripped = host.trim_matches(['[', ']']);
    let host = normalize_no_proxy_label(bracket_stripped).map_err(|class| {
        no_proxy_config_error(format!(
            "entry host must be a non-empty hostname or IP literal ({class})"
        ))
    })?;
    // Metadata overlap is checked on BOTH the raw pattern (client-suffix
    // semantics) and the canonical pattern (trailing dot, case, fullwidth
    // dots, numeric IPv4 spellings), so no spelling slips through.
    let canonical_pattern = format!("{prefix}{host}");
    if no_proxy_pattern_overlaps_always_denied_host(pattern)
        || no_proxy_pattern_overlaps_always_denied_host(&canonical_pattern)
    {
        return Err(no_proxy_config_error(
            "entry overlaps a proxy-denied metadata host",
        ));
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        if is_proxy_denied_metadata_ip(&ip) {
            return Err(no_proxy_config_error(
                "entry overlaps a proxy-denied metadata IP",
            ));
        }
        if is_link_local_ip(&ip) {
            return Err(no_proxy_config_error(
                "entry must not bypass link-local or cloud metadata IP ranges",
            ));
        }
        return Ok(());
    }
    if prefix.is_empty() && host.contains('.') {
        return Err(no_proxy_config_error(
            "bare multi-label domains are not allowed; use an explicit leading-dot or '*.' suffix pattern",
        ));
    }
    if host
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
    {
        return Ok(());
    }

    Err(no_proxy_config_error(
        "entry host contains invalid characters",
    ))
}

/// Hosts that must never be reachable via a `no_proxy` bypass are the core
/// `CLOUD_METADATA_HOSTS` list (one list, Phase 122 D-07).
use nono::net_filter::CLOUD_METADATA_HOSTS;

pub(crate) fn is_proxy_denied_metadata_ip(ip: &IpAddr) -> bool {
    nono::net_filter::is_cloud_metadata_ip(ip)
}

// Mirrors the proxy HostFilter's non-overridable metadata deny list at the
// client-bypass boundary: NO_PROXY must not let clients skip that filter.
fn no_proxy_pattern_overlaps_always_denied_host(pattern: &str) -> bool {
    CLOUD_METADATA_HOSTS
        .iter()
        .any(|denied| no_proxy_entry_overlaps_host_pattern(pattern, denied))
}

fn is_link_local_ip(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.octets()[0] == 169 && v4.octets()[1] == 254,
        IpAddr::V6(v6) => {
            if (v6.segments()[0] & 0xffc0) == 0xfe80 {
                return true;
            }
            v6.to_ipv4_mapped()
                .is_some_and(|v4| v4.octets()[0] == 169 && v4.octets()[1] == 254)
        }
    }
}

/// Lightweight pattern normalizer used for overlap and matching. It is
/// deliberately NOT the core normalizer: numeric-IPv4 shorthand would turn a
/// bare `254` label into `0.0.0.254` and silently change client-suffix overlap
/// semantics. Validation and the metadata deny check use
/// [`normalize_no_proxy_label`] (the core normalizer) instead.
fn normalise_no_proxy_host(host: &str) -> String {
    let lower = host.trim_matches(['[', ']']).to_ascii_lowercase();
    lower.parse::<IpAddr>().map_or(lower, |ip| ip.to_string())
}

/// Core-normalize one host label/IP. A bare IPv6 literal is bracketed first
/// (the core normalizer accepts IPv6 only in `[v6]` form). Returns the canonical
/// string (IPv6 unbracketed) or the rejection class.
fn normalize_no_proxy_label(host: &str) -> std::result::Result<String, &'static str> {
    let bracketed;
    let input = if host.parse::<std::net::Ipv6Addr>().is_ok() {
        bracketed = format!("[{host}]");
        bracketed.as_str()
    } else {
        host
    };
    nono::net_filter::normalize_host(input)
        .map(|n| n.canonical())
        .map_err(|class| class.as_str())
}

/// Configuration for a reverse proxy credential route.
#[derive(Clone, Serialize, Deserialize)]
pub struct RouteConfig {
    /// Path prefix for routing (e.g., "openai").
    /// Must NOT include leading or trailing slashes — it is a bare service name, not a URL path.
    pub prefix: String,

    /// Upstream URL to forward to (e.g., "https://api.openai.com")
    pub upstream: String,

    /// Keystore account name to load the credential from.
    /// If `None`, no credential is injected.
    pub credential_key: Option<String>,

    /// Injection mode (default: "header")
    #[serde(default)]
    pub inject_mode: InjectMode,

    // --- Header mode fields ---
    /// HTTP header name for the credential (default: "Authorization")
    /// Only used when inject_mode is "header".
    #[serde(default = "default_inject_header")]
    pub inject_header: String,

    /// How the injected header value is built (`{}` is replaced by the secret). Only when `inject_mode` is header.
    ///
    /// If you set this field, that whole string is used as-is — `Authorization` or any other header.
    ///
    /// If you omit it: an `Authorization` header (any capitalization) defaults to `Bearer {}`; any other header defaults to `{}` (secret only, no prefix).
    #[serde(default)]
    pub credential_format: Option<String>,

    // --- URL path mode fields ---
    /// Pattern to match in incoming URL path. Use {} as placeholder for phantom token.
    /// Example: "/bot{}/" matches "/bot<token>/getMe"
    /// Only used when inject_mode is "url_path".
    #[serde(default)]
    pub path_pattern: Option<String>,

    /// Pattern for outgoing URL path. Use {} as placeholder for real credential.
    /// Defaults to same as path_pattern if not specified.
    /// Only used when inject_mode is "url_path".
    #[serde(default)]
    pub path_replacement: Option<String>,

    // --- Query param mode fields ---
    /// Name of the query parameter to add/replace with the credential.
    /// Only used when inject_mode is "query_param".
    #[serde(default)]
    pub query_param_name: Option<String>,

    /// Explicit environment variable name for the phantom token (e.g., "OPENAI_API_KEY").
    ///
    /// When set, this is used as the SDK API key env var name instead of deriving
    /// it from `credential_key.to_uppercase()`. Required when `credential_key` is
    /// a URI manager reference (e.g., `op://`, `apple-password://`) which would
    /// otherwise produce a nonsensical env var name.
    #[serde(default)]
    pub env_var: Option<String>,

    /// Optional L7 endpoint rules for method+path filtering.
    ///
    /// When non-empty, only requests matching at least one rule are allowed
    /// (default-deny). When empty, all method+path combinations are permitted
    /// (backward compatible).
    #[serde(default)]
    pub endpoint_rules: Vec<EndpointRule>,

    /// Optional path to a PEM-encoded CA certificate file for upstream TLS.
    ///
    /// When set, the proxy trusts this CA in addition to the system roots
    /// when connecting to the upstream for this route. This is required for
    /// upstreams that use self-signed or private CA certificates (e.g.,
    /// Kubernetes API servers).
    #[serde(default)]
    pub tls_ca: Option<String>,

    /// Optional OAuth2 client_credentials configuration (PROF-03, Phase 22).
    /// When present, the proxy handles token exchange automatically instead
    /// of using a static credential from the keystore.
    /// Mutually exclusive with `credential_key` — use one or the other.
    /// The actual OAuth2 token-exchange client lands in Plan 22-04 (OAUTH);
    /// Plan 22-01 lands the type definition + serde wiring only.
    #[serde(default)]
    pub oauth2: Option<OAuth2Config>,

    /// Optional AWS SigV4 signing configuration.
    ///
    /// When present, the proxy will sign outbound requests with AWS SigV4
    /// credentials. Mutually exclusive with `credential_key` and `oauth2`.
    #[serde(default)]
    pub aws_auth: Option<AwsAuthConfig>,

    /// SPIFFE/SPIRE workload identity auth. Mutually exclusive with
    /// `credential_key`, `oauth2`, and `aws_auth`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spiffe: Option<SpiffeAuthConfig>,

    /// Declarative sandboxed OAuth capture (SEC-02, Phase 114): buffer and
    /// rewrite response bodies on this route, replacing real OAuth tokens
    /// with sandbox-visible phantoms before the response reaches the client.
    ///
    /// Unlike `credential_key`/`oauth2`/`aws_auth`/`spiffe` (all
    /// request-direction: they inject a credential *into* outbound
    /// requests), `capture` is response-direction — it rewrites tokens
    /// *out of* inbound responses. This is a deliberate design decision
    /// (the fork's phantom-token model runs the opposite direction from
    /// capture), so `capture` composes with the request-direction auth
    /// fields above rather than being mutually exclusive with them. Do not
    /// "fix" this into the mutual-exclusion block by reflexive analogy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture: Option<CaptureConfig>,

    /// Optional L7 endpoint policy with explicit allow/deny/approve routes.
    ///
    /// When omitted, `endpoint_rules` preserves the legacy behavior:
    /// empty means allow-all, non-empty means default-deny with matching
    /// rules allowed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint_policy: Option<EndpointPolicyConfig>,
}

/// Manual `Debug`: `upstream` may embed userinfo or query secrets, so it is
/// redacted. Exhaustive destructuring makes a new field a compile error here.
impl std::fmt::Debug for RouteConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let RouteConfig {
            prefix,
            upstream,
            credential_key,
            inject_mode,
            inject_header,
            credential_format,
            path_pattern,
            path_replacement,
            query_param_name,
            env_var,
            endpoint_rules,
            tls_ca,
            oauth2,
            aws_auth,
            spiffe,
            capture,
            endpoint_policy,
        } = self;
        f.debug_struct("RouteConfig")
            .field("prefix", prefix)
            .field("upstream", &crate::redact::RedactedUrl(upstream))
            .field("credential_key", credential_key)
            .field("inject_mode", inject_mode)
            .field("inject_header", inject_header)
            .field("credential_format", credential_format)
            .field("path_pattern", path_pattern)
            .field("path_replacement", path_replacement)
            .field("query_param_name", query_param_name)
            .field("env_var", env_var)
            .field("endpoint_rules", endpoint_rules)
            .field("tls_ca", tls_ca)
            .field("oauth2", oauth2)
            .field("aws_auth", aws_auth)
            .field("spiffe", spiffe)
            .field("capture", capture)
            .field("endpoint_policy", endpoint_policy)
            .finish()
    }
}

/// SPIFFE/SPIRE Workload API auth for a credential route.
///
/// When present, the proxy fetches a JWT-SVID from the local SPIRE Workload
/// API (via a Unix domain socket) and injects it as a bearer token on
/// outbound requests. The sandboxed child never sees the socket directly —
/// see `enforce_spiffe_socket_isolation()` in `nono-cli`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SpiffeAuthConfig {
    /// Fetch a JWT-SVID and inject it as a bearer token (or custom header).
    Jwt {
        /// Path to the SPIRE Workload API Unix domain socket.
        workload_api_socket: String,
        /// Audience values the requested JWT-SVID must be scoped to.
        audience: Vec<String>,
        /// HTTP header the fetched token is injected into (default: `Authorization`).
        #[serde(default = "default_inject_header")]
        inject_header: String,
        /// How the injected header value is built (`{}` is replaced by the token).
        #[serde(default)]
        credential_format: Option<String>,
        /// Optional hint narrowing which SVID to select when multiple are available.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        svid_hint: Option<String>,
    },
}

/// Default per-route response-buffer cap for OAuth capture (SEC-02, D-05):
/// 256 KiB, a defensible, generous default for a JSON object holding a
/// handful of JWTs. `RouteConfig.capture.max_response_bytes` overrides this
/// per route, up to `CAPTURE_MAX_RESPONSE_BYTES_CEILING`.
pub const DEFAULT_CAPTURE_MAX_RESPONSE_BYTES: usize = 256 * 1024;

/// Hard ceiling (D-05) that `max_response_bytes` may not exceed: 1 MiB.
///
/// Enforced at TWO layers, deliberately:
/// 1. `nono-cli` profile-validation time (Plan 114-08,
///    `profile::credential_provider::validate_capture_config`) — the
///    early, human-readable gate for profile authors.
/// 2. `CaptureConfig::validate()`, invoked from `RouteStore::load` — the
///    ENFORCEMENT-boundary gate every embedder traverses (CLI, PyO3,
///    napi, or any future `nono_proxy::start` caller). Phase 115 code
///    review WR-03: layer 1 alone was bypassable by any binding that
///    builds a `RouteConfig` in Rust instead of parsing a profile.
///
/// Exceeding the *effective* cap at buffer-read time must fail closed —
/// deny the response rather than release it unrewritten (Plan 114-05).
pub const CAPTURE_MAX_RESPONSE_BYTES_CEILING: usize = 1024 * 1024;

/// How a captured response field's value should be interpreted when minting
/// a phantom for it. Mirrors upstream's
/// `CredentialProviderResponseFieldKind` (design reference, D-07).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureResponseFieldKind {
    /// An opaque token string — treated as an atomic secret value.
    #[default]
    Opaque,
    /// A JWT — structure-aware handling (e.g. claim inspection) applies.
    Jwt,
}

/// A single response-body field to rewrite when a capture-declared route's
/// response is buffered. `path` is a dot-separated JSON path into the
/// response body (e.g. `"access_token"` or `"data.token"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaptureResponseField {
    /// Dot-separated JSON path into the response body identifying the field
    /// carrying the real token that must be rewritten to a phantom.
    pub path: String,
    /// How the field's value should be interpreted when minting a phantom.
    #[serde(default)]
    pub kind: CaptureResponseFieldKind,
}

/// Declarative sandboxed OAuth capture configuration for a route (SEC-02,
/// D-07). When present on a `RouteConfig`, the proxy buffers this route's
/// response (up to `max_response_bytes`, fail-closed on exceed per D-05)
/// and rewrites `response_fields` from real tokens to sandbox-visible
/// phantoms before the response reaches the sandboxed client.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaptureConfig {
    /// Which response JSON fields carry the real token and must be
    /// rewritten to phantoms before the response is released.
    #[serde(default)]
    pub response_fields: Vec<CaptureResponseField>,

    /// Dot-paths in request bodies where a presented phantom must be
    /// resolved back to the real captured value before forwarding
    /// outbound. LIVE, consumed configuration: Plan 114-06 Task 3 wires
    /// this into `reverse.rs`'s egress-resolution dispatch via
    /// `capture::resolve_request_nonce_fields()`, the request-side mirror
    /// of `rewrite_response_fields()`.
    #[serde(default)]
    pub request_nonce_fields: Vec<String>,

    /// Per-route override of `DEFAULT_CAPTURE_MAX_RESPONSE_BYTES`. `None`
    /// means use the default. May not exceed
    /// `CAPTURE_MAX_RESPONSE_BYTES_CEILING` (enforced at profile-validation
    /// time, Plan 114-08).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_response_bytes: Option<usize>,
}

// ============================================================================
// Enforcement-boundary config validation (Phase 115 code review CR-01 / WR-03)
//
// WHY THIS LIVES IN `nono-proxy` AND NOT IN A FRONT-END
//
// `nono-cli` has always validated these same fields at profile-load time
// (`profile::validate_header_name` / `validate_header_mode` /
// `credential_provider::validate_capture_config`). Those checks remain — they
// give profile authors an early, credential-named error message — but they are
// NOT the enforcement boundary. A `RouteConfig` can be constructed directly in
// Rust and handed to `nono_proxy::start()` without any profile ever existing:
// the PyO3 bindings (`../nono-py/src/proxy.rs`) do exactly that, and a napi /
// C / plain-Rust embedder can too.
//
// Phase 115's code review found the resulting asymmetry: `SpiffeAuthConfig`'s
// `inject_header` reaching `reverse.rs`'s raw
// `format!("{}: {}\r\n", header, ...)` unvalidated (CR-01, an upstream header
// -injection / request-smuggling primitive riding an authenticated JWT-SVID
// request), and `CaptureConfig` bypassing all four `validate_capture_config`
// gates including the D-05 1 MiB `max_response_bytes` ceiling (WR-03).
//
// The rule Phase 115 exists to apply is "make the defect unrepresentable, not
// tested-for". Validating in one binding's constructor leaves the hole open
// for the next binding. Validating HERE — at the single choke point every
// proxy start traverses (`server::start` -> `RouteStore::load` ->
// `RouteConfig::validate`) — means every embedder inherits the gate and the
// CLI's copy becomes defense-in-depth.
//
// FAIL-CLOSED: every check below returns `Err`, which `RouteStore::load`
// `?`-propagates, aborting the WHOLE proxy startup. There is deliberately no
// per-route skip and no clamping: a config that asks for something forbidden
// is a misconfiguration to surface, not a value to silently rewrite.
// ============================================================================

/// `true` when `c` is a valid RFC 7230 `token` character — the character
/// class an HTTP header NAME is restricted to.
///
/// Mirrors `nono-cli`'s `profile::is_http_token_char` exactly. Notably
/// excludes CR, LF, space, and `:`, which is what makes a validated header
/// name safe to interpolate into a raw `"{name}: {value}\r\n"` wire write.
#[must_use]
pub fn is_http_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(
            c,
            '!' | '#'
                | '$'
                | '%'
                | '&'
                | '\''
                | '*'
                | '+'
                | '-'
                | '.'
                | '^'
                | '_'
                | '`'
                | '|'
                | '~'
        )
}

fn route_config_error(message: impl Into<String>) -> crate::error::ProxyError {
    crate::error::ProxyError::Config(message.into())
}

/// Reject a header name that is empty or contains any non-RFC-7230-token
/// character (CR and LF among them).
///
/// `context` labels the owning route/field for the operator, e.g.
/// `"route 'svc': spiffe.inject_header"`.
fn validate_injected_header_name(context: &str, header: &str) -> crate::error::Result<()> {
    if header.is_empty() {
        return Err(route_config_error(format!("{context} must not be empty")));
    }
    if !header.chars().all(is_http_token_char) {
        return Err(route_config_error(format!(
            "{context} '{}' is not a valid HTTP token; header names must be \
             alphanumeric plus !#$%&'*+-.^_`|~ (RFC 7230). A CR or LF here \
             would smuggle attacker-chosen headers into an authenticated \
             upstream request",
            header.escape_debug()
        )));
    }
    Ok(())
}

/// Reject a header VALUE template containing CR or LF.
///
/// The template is the string `{}` is substituted into before the result is
/// written to the wire, so CRLF here splits the request just as effectively
/// as CRLF in the header name.
fn validate_injected_header_value_template(
    context: &str,
    template: &str,
) -> crate::error::Result<()> {
    if template.contains('\r') || template.contains('\n') {
        return Err(route_config_error(format!(
            "{context} must not contain CR or LF; this would enable HTTP \
             header injection / request smuggling on an authenticated \
             upstream request"
        )));
    }
    Ok(())
}

/// Validate a single dot-separated JSON field path used by
/// `capture.response_fields[].path` or `capture.request_nonce_fields[]`.
///
/// Mirrors `nono-cli`'s `credential_provider::validate_capture_field_path`.
fn validate_capture_field_path(context: &str, path: &str) -> crate::error::Result<()> {
    if path.is_empty()
        || path.starts_with('.')
        || path.ends_with('.')
        || path.contains("..")
        || path.contains('\0')
    {
        return Err(route_config_error(format!(
            "{context}: invalid capture field path '{}': must be non-empty, \
             must not start or end with '.', must not contain '..', and must \
             not contain NUL",
            path.escape_debug()
        )));
    }
    Ok(())
}

impl SpiffeAuthConfig {
    /// Validate a SPIFFE auth block at the enforcement boundary.
    ///
    /// `route_label` is the owning route's prefix, for error messages.
    ///
    /// CR-01 (115-REVIEW.md): `inject_header` and the effective
    /// `credential_format` are written verbatim into a raw wire request by
    /// `reverse.rs`'s `format!("{}: {}\r\n", header, credential_format
    /// .replace("{}", svid_token))`. A CRLF in either splits the request and
    /// injects attacker-chosen headers onto a message that also carries a
    /// live JWT-SVID — a privilege-escalation primitive against the upstream,
    /// not merely a malformed request.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ProxyError::Config`] if `inject_header` is
    /// empty or not an RFC 7230 token, if the effective credential format
    /// contains CR/LF, or if `workload_api_socket`/`audience` is empty
    /// (a SPIFFE block that cannot fetch an SVID is not a valid route).
    pub fn validate(&self, route_label: &str) -> crate::error::Result<()> {
        let Self::Jwt {
            workload_api_socket,
            audience,
            inject_header,
            credential_format,
            svid_hint: _,
        } = self;

        validate_injected_header_name(
            &format!("route '{route_label}': spiffe.inject_header"),
            inject_header,
        )?;

        // Validate the EFFECTIVE format (what actually reaches the wire),
        // mirroring nono-cli's `validate_header_mode`. `resolved_credential_format`
        // substitutes `Bearer {}` / `{}` when the field is omitted; both
        // defaults are CRLF-free, so this is strictly >= checking the raw value.
        let effective_format =
            resolved_credential_format(inject_header, credential_format.as_deref());
        validate_injected_header_value_template(
            &format!("route '{route_label}': spiffe.credential_format"),
            &effective_format,
        )?;

        if workload_api_socket.is_empty() {
            return Err(route_config_error(format!(
                "route '{route_label}': spiffe.workload_api_socket must not be empty"
            )));
        }
        if audience.is_empty() {
            return Err(route_config_error(format!(
                "route '{route_label}': spiffe.audience must declare at least one \
                 audience; an unscoped JWT-SVID request is not valid"
            )));
        }
        Ok(())
    }
}

impl CaptureConfig {
    /// Validate a declarative OAuth-capture block at the enforcement boundary.
    ///
    /// `route_label` is the owning route's prefix, for error messages.
    ///
    /// WR-03 (115-REVIEW.md): mirrors the four gates `nono-cli`'s
    /// `validate_capture_config` enforces, which any non-profile construction
    /// path previously skipped entirely. The material one is the D-05
    /// [`CAPTURE_MAX_RESPONSE_BYTES_CEILING`]: `reverse.rs`'s
    /// `relay_response_with_capture` consumes `max_response_bytes` with no
    /// clamp, so an unvalidated 4 GiB value buffers 4 GiB of a hostile
    /// upstream's response into process memory.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ProxyError::Config`] if `response_fields` is
    /// empty, if any field path is malformed, or if `max_response_bytes` is
    /// `Some(0)` or exceeds [`CAPTURE_MAX_RESPONSE_BYTES_CEILING`].
    pub fn validate(&self, route_label: &str) -> crate::error::Result<()> {
        let context = format!("route '{route_label}'");

        if self.response_fields.is_empty() {
            return Err(route_config_error(format!(
                "{context}: capture.response_fields must not be empty; a capture \
                 config declaring nothing to rewrite is not valid"
            )));
        }

        for field in &self.response_fields {
            validate_capture_field_path(
                &format!("{context}: capture.response_fields"),
                &field.path,
            )?;
        }
        for path in &self.request_nonce_fields {
            validate_capture_field_path(&format!("{context}: capture.request_nonce_fields"), path)?;
        }

        if let Some(max_bytes) = self.max_response_bytes {
            if max_bytes == 0 {
                return Err(route_config_error(format!(
                    "{context}: capture.max_response_bytes must not be 0; a \
                     zero-byte cap cannot buffer any response"
                )));
            }
            if max_bytes > CAPTURE_MAX_RESPONSE_BYTES_CEILING {
                return Err(route_config_error(format!(
                    "{context}: capture.max_response_bytes ({max_bytes}) exceeds \
                     the hard ceiling of {CAPTURE_MAX_RESPONSE_BYTES_CEILING} bytes \
                     (D-05)"
                )));
            }
        }

        Ok(())
    }
}

impl RouteConfig {
    /// Validate every security-relevant field on this route before it is
    /// allowed to reach the request path.
    ///
    /// Called by [`crate::route::RouteStore::load`] for every configured
    /// route, which is the single choke point on both the `nono-cli` proxy
    /// start path (`proxy_runtime.rs` -> `nono_proxy::server::start`) and the
    /// PyO3 embedder path (`nono_py.start_proxy` -> `nono_proxy::start`).
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ProxyError::Config`] on the first violation,
    /// which fails the whole proxy start closed.
    pub fn validate(&self) -> crate::error::Result<()> {
        let route_label = self.prefix.trim_matches('/');

        // The route's own static-credential header write goes through the
        // same raw `format!("{}: {}\r\n", ..)` wire path as the SPIFFE one
        // (`credential.rs` -> `CredentialStore` -> `reverse.rs`), so the
        // identical CR-01 hazard applies here. `nono-cli` validates it at
        // profile-load time; this is the boundary copy.
        validate_injected_header_name(
            &format!("route '{route_label}': inject_header"),
            &self.inject_header,
        )?;
        let effective_format =
            resolved_credential_format(&self.inject_header, self.credential_format.as_deref());
        validate_injected_header_value_template(
            &format!("route '{route_label}': credential_format"),
            &effective_format,
        )?;

        if matches!(self.inject_mode, InjectMode::UrlPath) {
            validate_url_path_templates(
                route_label,
                self.path_pattern.as_deref(),
                self.path_replacement.as_deref(),
            )?;
        }

        if let Some(spiffe) = &self.spiffe {
            spiffe.validate(route_label)?;
        }
        if let Some(capture) = &self.capture {
            capture.validate(route_label)?;
        }

        Ok(())
    }
}

/// Number of empty path segments in `path` (query stripped), ignoring the
/// leading one produced by the root `/`.
pub(crate) fn url_path_empty_segments(path: &str) -> usize {
    let p = path.split('?').next().unwrap_or(path);
    p.split('/')
        .enumerate()
        .filter(|(i, s)| *i > 0 && s.is_empty())
        .count()
}

/// Does `path` contain a `.` or `..` segment (query stripped)?
pub(crate) fn url_path_has_dot_segment(path: &str) -> bool {
    let p = path.split('?').next().unwrap_or(path);
    p.split('/').any(|s| s == "." || s == "..")
}

/// Static `url_path` template validation (WR-03, D-11).
///
/// The pattern and the (effective) replacement must each contain exactly one
/// `{}`, must start with `/` (WR-01: otherwise the splice lands in the URL
/// authority), and with `{}` replaced by a harmless segment must not be ambiguous
/// under [`path_is_ambiguous`] (the single atom source), contain a `.` / `..`
/// segment, or an interior empty segment. A trailing `/` is allowed.
/// The error names the route and the class only.
fn validate_url_path_templates(
    route_label: &str,
    pattern: Option<&str>,
    replacement: Option<&str>,
) -> crate::error::Result<()> {
    let effective_replacement = replacement.or(pattern);
    for (field, value) in [
        ("path_pattern", pattern),
        ("path_replacement", effective_replacement),
    ] {
        let Some(value) = value else { continue };
        if value.split("{}").count() != 2 {
            return Err(route_config_error(format!(
                "route '{route_label}': {field} must contain exactly one {{}}"
            )));
        }
        let probe = value.replace("{}", "x");
        // WR-01: the upstream URL is `upstream + transformed_path`; a template
        // that does not start with `/` would be spliced onto the host, letting
        // the credential land in the URL authority.
        if !probe.starts_with('/') {
            return Err(route_config_error(format!(
                "route '{route_label}': {field} must start with '/'; refusing to start"
            )));
        }
        let trailing_ok = usize::from(probe.split('?').next().unwrap_or(&probe).ends_with('/'));
        if path_is_ambiguous(&probe)
            || url_path_has_dot_segment(&probe)
            || url_path_empty_segments(&probe) > trailing_ok
        {
            return Err(route_config_error(format!(
                "route '{route_label}': {field} contains path-shaping content \
                 (traversal, encoded separator, or empty segment); refusing to start"
            )));
        }
    }
    Ok(())
}

/// An HTTP method+path access rule for reverse proxy endpoint filtering.
///
/// Used to restrict which API endpoints an agent can access through a
/// credential route. Patterns use `/` separated segments with wildcards:
/// - `*` matches exactly one path segment
/// - `**` matches zero or more path segments
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndpointRule {
    /// HTTP method to match ("GET", "POST", etc.) or "*" for any method.
    pub method: String,
    /// URL path pattern with glob segments.
    /// Example: "/api/v4/projects/*/merge_requests/**"
    pub path: String,
}

/// L7 endpoint action used by route endpoint policies.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndpointPolicyDecision {
    #[default]
    Deny,
    Approve,
    Allow,
}

/// Default endpoint-policy action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EndpointPolicyDefault {
    pub decision: EndpointPolicyDecision,
    #[serde(default)]
    pub backend: Option<String>,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

impl Default for EndpointPolicyDefault {
    fn default() -> Self {
        Self {
            decision: EndpointPolicyDecision::Deny,
            backend: None,
            timeout_secs: None,
        }
    }
}

/// An endpoint policy rule with optional approval routing metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EndpointPolicyRule {
    pub method: String,
    pub path: String,
    #[serde(default)]
    pub backend: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

/// Explicit L7 endpoint policy for a route.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EndpointPolicyConfig {
    #[serde(default)]
    pub default: EndpointPolicyDefault,
    #[serde(default)]
    pub deny: Vec<EndpointPolicyRule>,
    #[serde(default)]
    pub approve: Vec<EndpointPolicyRule>,
    #[serde(default)]
    pub allow: Vec<EndpointPolicyRule>,
}

/// Pre-compiled endpoint rules for the request hot path.
///
/// Built once at proxy startup from `EndpointRule` definitions. Holds
/// compiled `globset::GlobMatcher`s so the hot path does a regex match,
/// not a glob compile.
pub struct CompiledEndpointRules {
    rules: Vec<CompiledRule>,
}

/// Compiled explicit endpoint policy for the request hot path.
pub struct CompiledEndpointPolicy {
    default: EndpointPolicyDefault,
    deny: Vec<CompiledPolicyRule>,
    approve: Vec<CompiledPolicyRule>,
    allow: Vec<CompiledPolicyRule>,
    explicit: bool,
}

struct CompiledRule {
    method: String,
    matcher: globset::GlobMatcher,
}

struct CompiledPolicyRule {
    method: String,
    path: String,
    matcher: globset::GlobMatcher,
    backend: Option<String>,
    reason: Option<String>,
    timeout_secs: Option<u64>,
}

/// Result of evaluating a compiled endpoint policy.
#[derive(Debug)]
pub enum EndpointPolicyOutcome<'a> {
    Allow {
        rule_label: String,
    },
    Deny {
        reason: Option<&'a str>,
        rule_label: String,
    },
    Approve {
        backend: Option<&'a str>,
        reason: Option<&'a str>,
        timeout_secs: Option<u64>,
        rule_label: String,
    },
}

impl CompiledEndpointRules {
    /// Compile endpoint rules into matchers. Invalid glob patterns are
    /// rejected at startup with an error, not silently ignored at runtime.
    pub fn compile(rules: &[EndpointRule]) -> Result<Self, String> {
        let mut compiled = Vec::with_capacity(rules.len());
        for rule in rules {
            let glob = GlobBuilder::new(&rule.path)
                .literal_separator(true)
                .build()
                .map_err(|e| format!("invalid endpoint path pattern '{}': {}", rule.path, e))?;
            compiled.push(CompiledRule {
                method: rule.method.clone(),
                matcher: glob.compile_matcher(),
            });
        }
        Ok(Self { rules: compiled })
    }

    /// Check if the given method+path is allowed.
    /// Returns `true` if no rules were compiled (allow-all, backward compatible).
    /// Ambiguous paths (see [`path_is_ambiguous`]) never match when rules exist.
    #[must_use]
    pub fn is_allowed(&self, method: &str, path: &str) -> bool {
        if self.rules.is_empty() {
            return true;
        }
        if path_is_ambiguous(path) {
            return false;
        }
        let normalized = normalize_path(path);
        self.rules.iter().any(|r| {
            (r.method == "*" || r.method.eq_ignore_ascii_case(method))
                && r.matcher.is_match(&normalized)
        })
    }
}

impl std::fmt::Debug for CompiledEndpointRules {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompiledEndpointRules")
            .field("count", &self.rules.len())
            .finish()
    }
}

impl CompiledEndpointPolicy {
    /// Compile the route endpoint policy, preserving legacy endpoint_rules
    /// behavior when no explicit policy is configured.
    pub fn compile(
        policy: Option<&EndpointPolicyConfig>,
        legacy_rules: &[EndpointRule],
    ) -> Result<Self, String> {
        if let Some(policy) = policy {
            return Self::compile_explicit(policy);
        }

        let allow = legacy_rules
            .iter()
            .map(|rule| EndpointPolicyRule {
                method: rule.method.clone(),
                path: rule.path.clone(),
                backend: None,
                reason: None,
                timeout_secs: None,
            })
            .collect::<Vec<_>>();
        let default = if allow.is_empty() {
            EndpointPolicyDefault {
                decision: EndpointPolicyDecision::Allow,
                backend: None,
                timeout_secs: None,
            }
        } else {
            EndpointPolicyDefault::default()
        };
        Self::compile_explicit(&EndpointPolicyConfig {
            default,
            deny: Vec::new(),
            approve: Vec::new(),
            allow,
        })
        .map(|mut compiled| {
            compiled.explicit = false;
            compiled
        })
    }

    fn compile_explicit(policy: &EndpointPolicyConfig) -> Result<Self, String> {
        Ok(Self {
            default: policy.default.clone(),
            deny: compile_policy_rules(&policy.deny)?,
            approve: compile_policy_rules(&policy.approve)?,
            allow: compile_policy_rules(&policy.allow)?,
            explicit: true,
        })
    }

    /// `true` when the policy does not require L7 visibility.
    #[must_use]
    pub fn allows_all_without_l7(&self) -> bool {
        self.deny.is_empty()
            && self.approve.is_empty()
            && self.allow.is_empty()
            && self.default.decision == EndpointPolicyDecision::Allow
    }

    /// `true` when this was authored as an explicit endpoint policy.
    #[must_use]
    pub fn is_explicit(&self) -> bool {
        self.explicit
    }

    /// Evaluate method+path using deny, approve, allow, default precedence.
    ///
    /// Ambiguous paths (see [`path_is_ambiguous`]) are denied whenever the
    /// policy requires L7 visibility.
    #[must_use]
    pub fn evaluate<'a>(&'a self, method: &str, path: &str) -> EndpointPolicyOutcome<'a> {
        if !self.allows_all_without_l7() && path_is_ambiguous(path) {
            return EndpointPolicyOutcome::Deny {
                reason: Some(
                    "request path contains segments an upstream may resolve differently than \
                     the endpoint policy matcher (path parameters, encoded separators, or \
                     double-encoding); refusing to forward",
                ),
                rule_label: "endpoint_policy.ambiguous_path".to_string(),
            };
        }
        let normalized = normalize_path(path);
        if let Some(rule) = first_policy_match(&self.deny, method, &normalized) {
            return EndpointPolicyOutcome::Deny {
                reason: rule.reason.as_deref(),
                rule_label: format!("endpoint_policy.deny[{} {}]", rule.method, rule.path),
            };
        }
        if let Some(rule) = first_policy_match(&self.approve, method, &normalized) {
            return EndpointPolicyOutcome::Approve {
                backend: rule.backend.as_deref(),
                reason: rule.reason.as_deref(),
                timeout_secs: rule.timeout_secs,
                rule_label: format!("endpoint_policy.approve[{} {}]", rule.method, rule.path),
            };
        }
        if let Some(rule) = first_policy_match(&self.allow, method, &normalized) {
            return EndpointPolicyOutcome::Allow {
                rule_label: format!("endpoint_policy.allow[{} {}]", rule.method, rule.path),
            };
        }
        match self.default.decision {
            EndpointPolicyDecision::Allow => EndpointPolicyOutcome::Allow {
                rule_label: "endpoint_policy.default".to_string(),
            },
            EndpointPolicyDecision::Deny => EndpointPolicyOutcome::Deny {
                reason: None,
                rule_label: "endpoint_policy.default".to_string(),
            },
            EndpointPolicyDecision::Approve => EndpointPolicyOutcome::Approve {
                backend: self.default.backend.as_deref(),
                reason: None,
                timeout_secs: self.default.timeout_secs,
                rule_label: "endpoint_policy.default".to_string(),
            },
        }
    }
}

fn compile_policy_rules(rules: &[EndpointPolicyRule]) -> Result<Vec<CompiledPolicyRule>, String> {
    let mut compiled = Vec::with_capacity(rules.len());
    for rule in rules {
        let glob = GlobBuilder::new(&rule.path)
            .literal_separator(true)
            .build()
            .map_err(|e| format!("invalid endpoint path pattern '{}': {}", rule.path, e))?;
        compiled.push(CompiledPolicyRule {
            method: rule.method.clone(),
            path: rule.path.clone(),
            matcher: glob.compile_matcher(),
            backend: rule.backend.clone(),
            reason: rule.reason.clone(),
            timeout_secs: rule.timeout_secs,
        });
    }
    Ok(compiled)
}

fn first_policy_match<'a>(
    rules: &'a [CompiledPolicyRule],
    method: &str,
    normalized_path: &str,
) -> Option<&'a CompiledPolicyRule> {
    rules.iter().find(|r| {
        (r.method == "*" || r.method.eq_ignore_ascii_case(method))
            && r.matcher.is_match(normalized_path)
    })
}

impl std::fmt::Debug for CompiledEndpointPolicy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompiledEndpointPolicy")
            .field("default", &self.default)
            .field("deny_count", &self.deny.len())
            .field("approve_count", &self.approve.len())
            .field("allow_count", &self.allow.len())
            .field("explicit", &self.explicit)
            .finish()
    }
}

/// Check if any endpoint rule permits the given method+path.
/// Returns `true` if rules is empty (allow-all, backward compatible).
///
/// Test convenience only — compiles globs on each call. Production code
/// should use `CompiledEndpointRules::is_allowed()` instead.
#[cfg(test)]
fn endpoint_allowed(rules: &[EndpointRule], method: &str, path: &str) -> bool {
    if rules.is_empty() {
        return true;
    }
    if path_is_ambiguous(path) {
        return false;
    }
    let normalized = normalize_path(path);
    rules.iter().any(|r| {
        (r.method == "*" || r.method.eq_ignore_ascii_case(method))
            && GlobBuilder::new(&r.path)
                .literal_separator(true)
                .build()
                .ok()
                .map(|g| g.compile_matcher())
                .is_some_and(|m| m.is_match(&normalized))
    })
}

/// Resolve `.` / `..` segments of an already percent-decoded, query-stripped
/// path.
///
/// Returns the resolved segments and whether any `..` tried to pop above the
/// root (`escaped_root`). Single source of truth for dot-segment handling:
/// `normalize_path` and `normalize_path_zeroizing` use the segments,
/// `path_is_ambiguous` uses the flag. The segments are slices of the input,
/// so no owned copy of a credential-bearing path is made (R4-A-WR-02: the
/// plain-`String` form that copied every segment is gone).
fn resolve_dot_segments_borrowed(decoded_no_query: &str) -> (Vec<&str>, bool) {
    let mut stack: Vec<&str> = Vec::new();
    let mut escaped_root = false;
    for seg in decoded_no_query.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if stack.pop().is_none() {
                    escaped_root = true;
                }
            }
            other => stack.push(other),
        }
    }
    (stack, escaped_root)
}

/// A percent-decoded, lossy-UTF-8 view of a query-stripped path that never
/// holds path text in plain heap: either the input itself (nothing to
/// decode) or one exact-size `Zeroizing` buffer.
pub(crate) enum DecodedPath<'a> {
    /// No `%` escape: the input, borrowed.
    Borrowed(&'a str),
    /// urlencoding's decode buffer (moved, not copied, when it is valid
    /// UTF-8) or the exact-size lossy repair of it.
    Owned(Zeroizing<String>),
}

impl DecodedPath<'_> {
    /// The decoded text.
    pub(crate) fn as_str(&self) -> &str {
        match self {
            DecodedPath::Borrowed(s) => s,
            DecodedPath::Owned(s) => s.as_str(),
        }
    }
}

#[cfg(test)]
thread_local! {
    /// Test-only seam: make the next zeroizing path reservation fail, so the
    /// allocation-failure branch of the decode can be exercised.
    static FAIL_PATH_RESERVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// `try_reserve_exact` for a path buffer, with a test-only failure seam.
fn reserve_path_exact(buf: &mut String, additional: usize) -> Option<()> {
    #[cfg(test)]
    if FAIL_PATH_RESERVE.with(|f| f.replace(false)) {
        return None;
    }
    buf.try_reserve_exact(additional).ok()
}

/// Percent-decode `path_no_query` and repair invalid UTF-8 (each invalid
/// sequence becomes U+FFFD, exactly as `String::from_utf8_lossy`), without a
/// plain-heap copy of the path (R3-A-WR-04, R4-A-WR-02).
///
/// The one decode used by both [`normalize_path_zeroizing`] and
/// [`path_is_ambiguous`]. `decode_binary` returns `Borrowed` when nothing was
/// decoded, and otherwise its single exact-capacity buffer, which is moved
/// (not copied) into a `Zeroizing<String>` when it is valid UTF-8. Invalid
/// UTF-8 is repaired into a new `Zeroizing<String>` reserved at its exact
/// final size; the decode buffer is zeroized on drop.
///
/// Returns `None` only when the repair buffer cannot be allocated or its size
/// overflows; every caller treats that as fail closed.
pub(crate) fn decode_path_zeroizing(path_no_query: &str) -> Option<DecodedPath<'_>> {
    let owned_bytes;
    let bytes: &[u8] = match urlencoding::decode_binary(path_no_query.as_bytes()) {
        // A borrowed result is a slice of the input: valid UTF-8 unless it
        // was cut inside a sequence, which the repair below handles.
        std::borrow::Cow::Borrowed(b) => match std::str::from_utf8(b) {
            Ok(s) => return Some(DecodedPath::Borrowed(s)),
            Err(_) => b,
        },
        std::borrow::Cow::Owned(v) => match String::from_utf8(v) {
            Ok(s) => return Some(DecodedPath::Owned(Zeroizing::new(s))),
            Err(e) => {
                owned_bytes = Zeroizing::new(e.into_bytes());
                &owned_bytes
            }
        },
    };
    let mut total = 0usize;
    for chunk in bytes.utf8_chunks() {
        total = total.checked_add(chunk.valid().len())?;
        if !chunk.invalid().is_empty() {
            total = total.checked_add('\u{FFFD}'.len_utf8())?;
        }
    }
    let mut buf = Zeroizing::new(String::new());
    reserve_path_exact(&mut buf, total)?;
    for chunk in bytes.utf8_chunks() {
        buf.push_str(chunk.valid());
        if !chunk.invalid().is_empty() {
            buf.push('\u{FFFD}');
        }
    }
    Some(DecodedPath::Owned(buf))
}

/// [`normalize_path`] for a path that carries a credential (the post-splice
/// wire path in `url_path` mode). Every buffer that holds path text is a
/// `Zeroizing` buffer of exact size and the segments are borrowed `&str`s, so
/// no plain-heap copy of the credential is made (R3-A-WR-04).
///
/// Returns `None` only when a buffer cannot be allocated or its size
/// overflows; the caller treats that as a mismatch (fail closed). The result
/// equals `normalize_path` for every input.
pub(crate) fn normalize_path_zeroizing(path: &str) -> Option<Zeroizing<String>> {
    let path = path.split('?').next().unwrap_or(path);
    let decoded = decode_path_zeroizing(path)?;
    let (segments, _escaped_root) = resolve_dot_segments_borrowed(decoded.as_str());
    let mut out = Zeroizing::new(String::new());
    if segments.is_empty() {
        reserve_path_exact(&mut out, 1)?;
        out.push('/');
        return Some(out);
    }
    let mut total = 0usize;
    for seg in &segments {
        total = total.checked_add(seg.len())?.checked_add(1)?;
    }
    reserve_path_exact(&mut out, total)?;
    for seg in &segments {
        out.push('/');
        out.push_str(seg);
    }
    Some(out)
}

/// Normalize a URL path for matching: percent-decode, strip query string,
/// collapse double slashes and `.` / `..` dot-segments, strip trailing slash
/// (but preserve root "/").
///
/// Percent-decoding prevents bypass via encoded characters (e.g.,
/// `/api/%70rojects` evading a rule for `/api/projects/*`). Dot-segment
/// collapsing prevents `/v1/public/../secrets` from matching a `/v1/public/**`
/// allow rule (GHSA-8r33-hr9m-69wh, stage 1).
///
/// Plain-`String` output: only for paths that never carry a credential (the
/// request path holds the phantom token). A credential-bearing path goes
/// through [`normalize_path_zeroizing`]; the interprocedural no-copy scanner
/// in `reverse.rs` shows that no credential term reaches this function.
///
/// NOT safe on unvetted paths: a `..` that would pop above the root is clamped
/// here. Every match site MUST call [`path_is_ambiguous`] first, which denies
/// such paths instead of clamping them.
pub(crate) fn normalize_path(path: &str) -> String {
    // Strip query string
    let path = path.split('?').next().unwrap_or(path);

    // Percent-decode to prevent bypass via encoded segments.
    // Use decode_binary + from_utf8_lossy so invalid UTF-8 sequences
    // (e.g., %FF) become U+FFFD instead of falling back to the raw path.
    let binary = urlencoding::decode_binary(path.as_bytes());
    let decoded = String::from_utf8_lossy(&binary);

    let (segments, _escaped_root) = resolve_dot_segments_borrowed(&decoded);
    if segments.is_empty() {
        "/".to_string()
    } else {
        format!("/{}", segments.join("/"))
    }
}

/// Return `true` when the request path may be interpreted differently by the
/// upstream origin than by the endpoint matcher, so it must be denied rather
/// than matched (GHSA-8r33-hr9m-69wh, stage 2).
///
/// The proxy matches on a normalized path but the origin receives the request
/// path as sent by the client. Anything an origin may resolve differently than
/// [`normalize_path`] lets a restricted agent reach a denied resource with the
/// injected credential, so rejection (not normalization) is the control:
///
/// - raw `%2e` / `%2f` (encoded dot / separator, case-insensitive)
/// - after one decode: `;` (servlet path parameters such as `..;x`), `\`,
///   a residual `%` (double encoding) or control characters
/// - a `..` that pops above the root. DELIBERATE DIVERGENCE from upstream
///   (which clamps): route upstreams can carry a base path, so an origin would
///   resolve `/api/x/../../v1/y` to `/v1/y` outside the route base.
///
/// Plain literal `.` / `..` that stay inside the root are not ambiguous: the
/// matcher and the origin resolve them identically. The query string is
/// exempt.
///
/// Makes no plain-heap copy of `path` (R4-A-WR-02): it also runs on the
/// credential-bearing `url_path` probe at load (`credential.rs`
/// `validate_substituted_url_path`). The encoded-atom test is a
/// case-insensitive byte-window compare, the decode is the shared zeroizing
/// [`decode_path_zeroizing`], and segments are borrowed slices. A decode that
/// cannot allocate makes the path ambiguous (fail closed).
pub(crate) fn path_is_ambiguous(path: &str) -> bool {
    // A request target never legitimately carries a fragment. The forwarder's
    // `url::Url::parse` truncates the path at `#`, so the origin would see a
    // different path than the one matched here. Checked before the query split
    // so a `#` anywhere in the target is rejected.
    if path.contains('#') {
        return true;
    }
    let path = path.split('?').next().unwrap_or(path);
    if path
        .as_bytes()
        .windows(3)
        .any(|w| w.eq_ignore_ascii_case(b"%2e") || w.eq_ignore_ascii_case(b"%2f"))
    {
        return true;
    }
    let Some(decoded) = decode_path_zeroizing(path) else {
        return true;
    };
    let text = decoded.as_str();
    if text
        .chars()
        .any(|c| c == ';' || c == '\\' || c == '%' || c == '#' || c.is_control())
    {
        return true;
    }
    // An interior empty segment (`//`) combined with any `..` is ambiguous:
    // the matcher drops empty segments, so `..` pops a real segment, while
    // the forwarder's URL parser keeps them, so `..` pops the empty one and
    // the origin sees a different resource than the one matched. `//` alone
    // stays allowed: the matcher collapses it, so an origin that treats
    // `a//b` (or a trailing `/`) as a distinct resource may serve something
    // other than what the allow rule named, but it cannot leave the matched
    // prefix because `..` together with an interior empty segment is rejected.
    // The `Vec<&str>` holds slices of `text`, not copies of its bytes.
    let segs: Vec<&str> = text.split('/').collect();
    let last = segs.len().saturating_sub(1);
    let has_dotdot = segs.contains(&"..");
    let has_interior_empty = segs
        .iter()
        .enumerate()
        .any(|(i, s)| s.is_empty() && i != 0 && i != last);
    if has_dotdot && has_interior_empty {
        return true;
    }
    resolve_dot_segments_borrowed(text).1
}

/// Forwarded-path equality gate (WR-01): does the path that goes on the wire
/// to the origin, minus the route base path, normalize (via the MATCHER's
/// [`normalize_path`]) to exactly the path the upstream URL was built from?
/// Outside the credential-splicing inject modes that is the path the endpoint
/// policy evaluated; see below for `url_path` mode.
///
/// `request_path` is the string the upstream URL was built from. In `header`
/// and `basic_auth` modes that is exactly the path the policy evaluated. In
/// `url_path` (and `query_param`) inject mode it is the POST-transform path,
/// while the policy evaluated the PRE-transform path (phantom token in place):
/// this gate cannot see the credential splice and only proves the URL parser
/// kept the transformed path intact. What makes the spliced path structurally
/// equal to the evaluated one in `url_path` mode is the load-time credential
/// rejection in `credential.rs` (`validate_substituted_url_path`: no `/`, no
/// dot segment, no ambiguity atom, no added empty segment), which keeps the
/// credential inside the single segment the phantom token occupied.
/// `wire_path` is the path (plus optional query) produced by the URL parser
/// for the upstream request.
///
/// The reference is deliberately the matcher's normalizer and not a
/// url-crate-style canonical form: a self-canonical comparison keeps empty
/// segments on both sides and would call `/a//../b` equal to itself while the
/// matcher judged `/b`. Any mismatch (for example a `#` truncation or a
/// backslash rewrite by the URL parser) returns `false` and the caller must
/// fail closed. A parse failure of `route_upstream` also returns `false`.
#[must_use]
pub(crate) fn forward_path_matches_policy(
    route_upstream: &str,
    request_path: &str,
    wire_path: &str,
) -> bool {
    let Ok(parsed) = url::Url::parse(route_upstream) else {
        return false;
    };
    let base = parsed.path().trim_end_matches('/');
    let wire_np = wire_path.split('?').next().unwrap_or(wire_path);
    let Some(remainder) = wire_np.strip_prefix(base) else {
        return false;
    };
    // Component boundary: `/apix/y` is not under `/api`.
    if !(remainder.is_empty() || remainder.starts_with('/')) {
        return false;
    }
    let remainder = if remainder.is_empty() { "/" } else { remainder };
    // The wire path and the post-transform request path carry the spliced
    // credential in `url_path` mode, so both go through the zeroizing
    // normalizer; a failed allocation is a mismatch (fail closed).
    match (
        normalize_path_zeroizing(remainder),
        normalize_path_zeroizing(request_path),
    ) {
        (Some(wire), Some(request)) => *wire == *request,
        _ => false,
    }
}

fn default_inject_header() -> String {
    "Authorization".to_string()
}

/// Template for the header value before `{}` is replaced by the secret.
///
/// Set in config → use that string as-is. Omitted → `Bearer {}` for an `Authorization` header (case-insensitive), `{}` for any other header.
#[must_use]
pub fn resolved_credential_format(inject_header: &str, credential_format: Option<&str>) -> String {
    match credential_format {
        Some(fmt) => fmt.to_string(),
        None => {
            if inject_header.eq_ignore_ascii_case("Authorization") {
                "Bearer {}".to_string()
            } else {
                "{}".to_string()
            }
        }
    }
}

/// Configuration for an external (enterprise) proxy.
#[derive(Clone, Serialize, Deserialize)]
pub struct ExternalProxyConfig {
    /// Proxy address (e.g., "squid.corp.internal:3128")
    pub address: String,

    /// Optional authentication for the external proxy.
    pub auth: Option<ExternalProxyAuth>,

    /// Hosts to bypass the external proxy and route directly.
    /// Supports exact hostnames and `*.` wildcard suffixes (case-insensitive).
    /// Empty = all traffic goes through the external proxy.
    #[serde(default)]
    pub bypass_hosts: Vec<String>,
}

/// Manual `Debug`: the proxy address may embed userinfo, so it is redacted.
/// Exhaustive destructuring makes a new field a compile error here.
impl std::fmt::Debug for ExternalProxyConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let ExternalProxyConfig {
            address,
            auth,
            bypass_hosts,
        } = self;
        f.debug_struct("ExternalProxyConfig")
            .field("address", &crate::redact::redact_proxy_address(address))
            .field("auth", auth)
            .field("bypass_hosts", bypass_hosts)
            .finish()
    }
}

/// Authentication for an external proxy.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExternalProxyAuth {
    /// Keystore account name for proxy credentials.
    pub keyring_account: String,

    /// Authentication scheme (only "basic" supported).
    #[serde(default = "default_auth_scheme")]
    pub scheme: String,
}

fn default_auth_scheme() -> String {
    "basic".to_string()
}

/// OAuth2 client_credentials configuration for automatic token exchange.
///
/// When configured on a route, the proxy handles the token lifecycle:
/// 1. Exchanges client_id + client_secret for an access_token at startup
/// 2. Caches the token with TTL from the `expires_in` response
/// 3. Refreshes automatically before expiry (30s buffer)
/// 4. Injects the access_token as `Authorization: Bearer <token>`
///
/// The agent never sees client_id or client_secret — only a phantom token.
///
/// Plan 22-01 (Phase 22) lands the type definition only; the actual token-
/// exchange client implementation (`nono-proxy/src/oauth2.rs`) is owned by
/// Plan 22-04 (OAUTH). PROF-03 fail-secure semantics (https-only token_url,
/// keyring:// resolution for client_secret) are validated in profile/mod.rs
/// at deserialize time per Plan 22-01 Task 6.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct OAuth2Config {
    /// Token endpoint URL (e.g., "https://auth.example.com/oauth/token").
    /// MUST be HTTPS — http:// schemes are rejected fail-closed at profile
    /// load time per REQ-PROF-03 acceptance #2.
    pub token_url: String,
    /// Client ID — plain value or credential reference (env://, file://, op://).
    /// Empty (and `#[serde(default)]`) when `client_assertion` is used instead.
    #[serde(default)]
    pub client_id: String,
    /// Client secret — credential reference (env://, file://, op://, keyring://).
    /// Resolved through `nono::keystore::load_secret` for `keyring://` URIs.
    /// Empty (and `#[serde(default)]`) when `client_assertion` is used instead.
    #[serde(default)]
    pub client_secret: String,
    /// OAuth2 scopes (space-separated). Empty = no scope parameter sent.
    #[serde(default)]
    pub scope: String,
    /// RFC 7523 JWT-bearer client assertion, as an alternative to
    /// `client_id`/`client_secret`. Mutually exclusive with them at the
    /// validation layer (`nono-cli::profile::validate_oauth2_auth`).
    #[serde(default)]
    pub client_assertion: Option<ClientAssertionConfig>,
    /// Extra form-encoded parameters sent with the token request.
    #[serde(default)]
    pub extra_params: std::collections::HashMap<String, String>,
}

/// A `client_assertion` alternative to plain OAuth2 `client_id`/`client_secret`,
/// per RFC 7523 (JWT Bearer Token grant). Currently the only source is a
/// SPIFFE/SPIRE JWT-SVID.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientAssertionConfig {
    /// Use a SPIFFE JWT-SVID as the RFC 7523 client assertion.
    SpiffeJwt {
        /// Path to the SPIRE Workload API Unix domain socket.
        workload_api_socket: String,
        /// Audience values the requested JWT-SVID must be scoped to.
        audience: Vec<String>,
        /// Optional hint narrowing which SVID to select when multiple are available.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        svid_hint: Option<String>,
    },
}

/// Custom Debug that redacts secrets — mirrors the proxy-side
/// `OAuth2ExchangeConfig::fmt` redaction pattern. HG-01-M (Phase 22
/// review): users may put a literal secret in profile JSON despite the
/// recommended `keyring://` / `env://` / `file://` / `op://` URI
/// patterns; deriving `Debug` automatically would surface that literal
/// in any `tracing::debug!("config: {config:?}")` callsite at the
/// profile-load boundary. T-22-04-01 mitigation extends from the proxy
/// boundary to the profile-load boundary.
impl std::fmt::Debug for OAuth2Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OAuth2Config")
            .field("token_url", &crate::redact::RedactedUrl(&self.token_url))
            .field("client_id", &"[REDACTED]")
            .field("client_secret", &"[REDACTED]")
            .field("scope", &self.scope)
            .field("client_assertion", &self.client_assertion)
            .field("extra_params", &"[REDACTED]")
            .finish()
    }
}

/// AWS SigV4 signing configuration for a credential route.
///
/// When present on a route, the proxy will sign outbound requests using AWS
/// SigV4. All fields are optional: an empty `aws_auth: {}` block is valid and
/// uses the default credential chain with region and service auto-detected from
/// the upstream URL.
///
/// Mutually exclusive with `credential_key` and `oauth2`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct AwsAuthConfig {
    /// AWS profile name to use for credentials.
    /// If omitted, the default credential chain is used.
    /// Must be non-empty with no whitespace if provided.
    #[serde(default)]
    pub profile: Option<String>,

    /// Explicit SigV4 signing region (e.g., `"us-east-1"`).
    /// If omitted, auto-detected from the upstream URL.
    /// Must be non-empty and lowercase if provided.
    #[serde(default)]
    pub region: Option<String>,

    /// Explicit SigV4 service name (e.g., `"bedrock"`, `"s3"`, `"execute-api"`).
    /// If omitted, auto-detected from the upstream URL.
    /// Must be non-empty and lowercase if provided.
    #[serde(default)]
    pub service: Option<String>,
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod endpoint_regression;
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod host_regression;

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Structural guard (R3-A-WR-04): the forward-path gate normalizes both
    /// credential-bearing paths through the zeroizing normalizer, never the
    /// plain-String `normalize_path`.
    ///
    /// R4-A-IN-07: the check keys on the property, not a spelling. The
    /// zeroizing calls are counted with whitespace removed, and the plain
    /// normalizer is any reference
    /// to the identifier `normalize_path` (a call in any spacing, a path
    /// `crate::config::normalize_path`, a fn pointer). The zeroizing
    /// normalizer's own body must not reference it either, so a wrapper that
    /// delegates to the plain one fails. Secondary guard: the contract does
    /// not cite it as proof.
    #[test]
    fn forward_path_gate_uses_zeroizing_normalizer() {
        let src = include_str!("config.rs");
        let gate = fn_body(
            src,
            concat!("pub(crate) fn forward_path_matches_", "policy("),
        );
        let gate_collapsed = collapse_ws(gate);
        assert_eq!(
            gate_collapsed.matches("normalize_path_zeroizing(").count(),
            2,
            "{gate}"
        );
        assert!(!references_plain_normalizer(gate), "{gate}");

        let normalizer = fn_body(src, concat!("pub(crate) fn normalize_path_", "zeroizing("));
        assert!(
            !references_plain_normalizer(normalizer),
            "the zeroizing normalizer delegates to normalize_path: {normalizer}"
        );

        // The matcher under test is the one above: a delegating wrapper and
        // respellings of the plain call are flagged; the real call is not.
        let delegating = concat!(
            "fn normalize_path_zeroizing(p: &str) -> Option<Zeroizing<String>> ",
            "\x7b Some(Zeroizing::new(normalize_path(p))) \x7d"
        );
        for probe in [
            delegating,
            "let n = normalize_path (p);",
            "let n = crate::config::normalize_path(p);",
            "let n = paths.map(normalize_path);",
            "let n = normalize_path\n    (p);",
            "return normalize_path(p);",
        ] {
            assert!(
                references_plain_normalizer(probe),
                "matcher missed {probe:?}"
            );
        }
        assert!(!references_plain_normalizer(
            "let n = normalize_path_zeroizing(p)?;"
        ));
    }

    /// Text of the fn whose header starts with `header`, through its closing
    /// brace line in column 0 (spelled without a literal brace in column 0 so
    /// the production-region scanner cannot trip on it).
    fn fn_body<'a>(src: &'a str, header: &str) -> &'a str {
        let start = src.find(header).expect("fn present");
        let rest = &src[start..];
        let end = rest.find(concat!("\n", "\x7d", "\n")).expect("fn end");
        &rest[..end]
    }

    fn collapse_ws(text: &str) -> String {
        text.chars().filter(|c| !c.is_whitespace()).collect()
    }

    /// Whether `text` references the identifier `normalize_path` itself (not
    /// `normalize_path_zeroizing` or any other identifier that merely starts
    /// or ends with it). Identifier boundaries are read on the raw text:
    /// whitespace is already a boundary (`normalize_path (p)`), and removing
    /// it would merge `return normalize_path` into one identifier.
    fn references_plain_normalizer(text: &str) -> bool {
        const IDENT: &str = "normalize_path";
        let bytes = text.as_bytes();
        let is_ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
        text.match_indices(IDENT).any(|(at, _)| {
            let end = at + IDENT.len();
            (at == 0 || !is_ident(bytes[at - 1])) && (end >= bytes.len() || !is_ident(bytes[end]))
        })
    }

    #[test]
    fn normalize_path_zeroizing_matches_normalize_path() {
        let paths = [
            "/",
            "",
            "/a",
            "/a/",
            "/a/b/c",
            "//",
            "///a//b",
            "/a/./b",
            "/a/../b",
            "/../a",
            "/a/b/../../c",
            "/a/b/../../../c",
            "/a/..",
            "/./",
            "/a?x=1",
            "/a/b?x=/../c",
            "?q",
            "/api/%70rojects",
            "/a%2Fb",
            "/a%2fb",
            "/%2e%2e/a",
            "/a/%2E/b",
            "/%FF",
            "/a%FFb/c",
            "/%C3%A9/x",
            "/\u{e9}/x",
            "/\u{1F600}/..//x",
            "/a%",
            "/a%2",
            "/a%zz/b",
            "/%80%80/..",
            "/bot123:abc_def-ghi==/getMe",
            "/bot%C3/x",
            "/%E2%82/y",
            "/%F0%9F%98/z",
            "/a b/c",
            "/a;b/../c",
            "/a\\b",
            "/%00/a",
            "/a/b/c/d/e/f/g/h",
            "/a//b//c//",
            "/.hidden/..x/...",
            "/%FF%FE%FD",
            "/a/%C0%AF/b",
        ];
        assert!(paths.len() >= 40);
        for p in paths {
            let got = normalize_path_zeroizing(p).expect("allocation");
            assert_eq!(got.as_str(), normalize_path(p), "{p:?}");
            assert_eq!(got.capacity(), got.len(), "{p:?} not exact size");
        }
    }

    /// The previous `path_is_ambiguous` body, verbatim except for being local
    /// (with the deleted plain-`String` `resolve_dot_segments` inlined): the
    /// reference for the differential test below (R4-A-WR-02).
    fn path_is_ambiguous_previous(path: &str) -> bool {
        fn resolve_dot_segments(decoded_no_query: &str) -> (Vec<String>, bool) {
            let (stack, escaped_root) = resolve_dot_segments_borrowed(decoded_no_query);
            (
                stack.into_iter().map(str::to_string).collect(),
                escaped_root,
            )
        }
        if path.contains('#') {
            return true;
        }
        let path = path.split('?').next().unwrap_or(path);
        let lower = path.to_ascii_lowercase();
        if lower.contains("%2e") || lower.contains("%2f") {
            return true;
        }
        let binary = urlencoding::decode_binary(path.as_bytes());
        let decoded = String::from_utf8_lossy(&binary);
        if decoded
            .chars()
            .any(|c| c == ';' || c == '\\' || c == '%' || c == '#' || c.is_control())
        {
            return true;
        }
        let segs: Vec<&str> = decoded.split('/').collect();
        let last = segs.len().saturating_sub(1);
        let has_dotdot = segs.contains(&"..");
        let has_interior_empty = segs
            .iter()
            .enumerate()
            .any(|(i, s)| s.is_empty() && i != 0 && i != last);
        if has_dotdot && has_interior_empty {
            return true;
        }
        resolve_dot_segments(&decoded).1
    }

    /// R4-A-WR-02: the non-copying `path_is_ambiguous` decides exactly as the
    /// previous (copying) body on every path of the normalizer table plus the
    /// atoms the check exists for.
    #[test]
    fn path_is_ambiguous_matches_previous() {
        let paths = [
            // The 44-path normalizer table.
            "/",
            "",
            "/a",
            "/a/",
            "/a/b/c",
            "//",
            "///a//b",
            "/a/./b",
            "/a/../b",
            "/../a",
            "/a/b/../../c",
            "/a/b/../../../c",
            "/a/..",
            "/./",
            "/a?x=1",
            "/a/b?x=/../c",
            "?q",
            "/api/%70rojects",
            "/a%2Fb",
            "/a%2fb",
            "/%2e%2e/a",
            "/a/%2E/b",
            "/%FF",
            "/a%FFb/c",
            "/%C3%A9/x",
            "/\u{e9}/x",
            "/\u{1F600}/..//x",
            "/a%",
            "/a%2",
            "/a%zz/b",
            "/%80%80/..",
            "/bot123:abc_def-ghi==/getMe",
            "/bot%C3/x",
            "/%E2%82/y",
            "/%F0%9F%98/z",
            "/a b/c",
            "/a;b/../c",
            "/a\\b",
            "/%00/a",
            "/a/b/c/d/e/f/g/h",
            "/a//b//c//",
            "/.hidden/..x/...",
            "/%FF%FE%FD",
            "/a/%C0%AF/b",
            // Upper / lower / mixed encoded dot and separator.
            "/a/%2e/b",
            "/a/%2E%2e/b",
            "/a/%2F",
            "/a%2f%2F",
            "/x%2Ey",
            "/%2",
            "/a%2gb",
            "/%%2e",
            "/a%25%32%65",
            "/a%252e/b",
            // Fragment, path parameter, backslash.
            "/a#b",
            "/a?x#y",
            "#",
            "/a;jsessionid=1",
            "/a/..;x/b",
            "/a%3bb",
            "/a%5cb",
            "/a\\..\\b",
            // Residual percent after one decode, control bytes.
            "/a%25b",
            "/a%2541",
            "/a%0a",
            "/a%09b",
            "/a\tb",
            "/a\u{7f}",
            "/a%7F",
            // Invalid UTF-8.
            "/%FF/..",
            "/%FF//../x",
            "/a/%C3",
            // `//..` with interior empties, above-root `..`.
            "/a//../b",
            "/a//b/..",
            "/a/b//..",
            "//..",
            "/a/..//",
            "/a/b/../..",
            "/a/b/../../..",
            "/..",
            "..",
            "/a/../../b",
            "/a/./../..",
            // Query-only differences (the query is exempt).
            "/a?%2e",
            "/a?..//..",
            "/a?;\\",
            "/a?%FF",
            "/a/../..?x",
            // Unicode.
            "/\u{fffd}",
            "/\u{e9}%2e",
            "/\u{1F600}/../..",
            "/caf\u{e9}/%C3%A9/..",
        ];
        assert!(paths.len() >= 60, "{}", paths.len());
        let mut ambiguous = 0usize;
        for p in paths {
            let old = path_is_ambiguous_previous(p);
            assert_eq!(path_is_ambiguous(p), old, "{p:?}");
            if old {
                ambiguous += 1;
            }
        }
        // Both outcomes are well represented, so the table is not one-sided.
        assert!(ambiguous >= 25, "{ambiguous}");
        assert!(paths.len() - ambiguous >= 25, "{ambiguous}");
    }

    /// A decode whose repair buffer cannot be allocated makes the path
    /// ambiguous (fail closed), and the normalizer reports `None`.
    #[test]
    fn path_is_ambiguous_decode_failure_is_ambiguous() {
        // `/%FF` decodes to invalid UTF-8, so the lossy repair allocates; it is
        // not ambiguous on its own.
        assert!(!path_is_ambiguous("/%FF"));
        FAIL_PATH_RESERVE.with(|f| f.set(true));
        assert!(path_is_ambiguous("/%FF"));
        // The seam is one-shot; the next call is unaffected.
        assert!(!path_is_ambiguous("/%FF"));
        FAIL_PATH_RESERVE.with(|f| f.set(true));
        assert!(decode_path_zeroizing("/%FF").is_none());
        FAIL_PATH_RESERVE.with(|f| f.set(true));
        assert!(normalize_path_zeroizing("/%FF").is_none());
        assert!(normalize_path_zeroizing("/%FF").is_some());
        // A decode that needs no repair buffer does not consult the seam.
        FAIL_PATH_RESERVE.with(|f| f.set(true));
        assert!(!path_is_ambiguous("/%41"));
        assert!(!path_is_ambiguous("/plain"));
        FAIL_PATH_RESERVE.with(|f| f.set(false));
    }

    /// The decode helper moves urlencoding's buffer when it is valid UTF-8 and
    /// repairs at exact size otherwise; the borrowed case is the input.
    #[test]
    fn decode_path_zeroizing_shapes() {
        let input = "/plain/path";
        match decode_path_zeroizing(input) {
            Some(DecodedPath::Borrowed(s)) => assert!(std::ptr::eq(s, input)),
            _ => panic!("expected borrowed"),
        }
        // (path, needs the lossy repair). The valid-UTF-8 decode is
        // urlencoding's own buffer (capacity = input length, never grown),
        // moved; the repair is reserved at its exact size.
        for (p, lossy) in [
            ("/%41b", false),
            ("/%C3%A9", false),
            ("/%FF", true),
            ("/a%FFb%C3", true),
        ] {
            let d = decode_path_zeroizing(p).expect("allocation");
            let binary = urlencoding::decode_binary(p.as_bytes());
            assert_eq!(d.as_str(), String::from_utf8_lossy(&binary), "{p}");
            let DecodedPath::Owned(s) = &d else {
                panic!("{p}: expected owned");
            };
            if lossy {
                assert_eq!(s.capacity(), s.len(), "{p} not exact size");
            } else {
                assert_eq!(s.capacity(), p.len(), "{p}: not urlencoding's buffer");
            }
        }
    }

    /// CR-01 / IN-01: the no_proxy metadata check collapses IPv4-mapped IPv6.
    #[test]
    fn proxy_denied_metadata_ip_collapses_ipv4_mapped_ipv6() {
        for ip in ["169.254.169.254", "::ffff:169.254.169.254", "fd00:ec2::254"] {
            let parsed: IpAddr = ip.parse().unwrap();
            assert!(is_proxy_denied_metadata_ip(&parsed), "{ip}");
        }
        let other: IpAddr = "::ffff:10.0.0.1".parse().unwrap();
        assert!(!is_proxy_denied_metadata_ip(&other));
    }

    /// Phase 114 UAT Test 5 regression. An unknown key inside a `capture`
    /// block must be REJECTED, not silently swallowed.
    ///
    /// `nono profile validate` never calls `validate_against_schema()` — its
    /// only call sites are inside `profile/mod.rs`'s own `#[cfg(test)]`
    /// module — so the shipped JSON Schema's `additionalProperties: false` on
    /// `$defs.CaptureConfig` is documentation, not enforcement. In production
    /// the real mechanism is serde's `deny_unknown_fields`, which every
    /// sibling type in the custom-credential tree carries and which
    /// `CaptureConfig`/`CaptureResponseField` originally omitted — making them
    /// the only types there that accepted unknown keys.
    ///
    /// Why this matters beyond tidiness: the key an operator is most likely to
    /// invent is one that sounds security-relevant. `persist_to_disk: true`
    /// asserts the exact opposite of D-08 (real tokens are in-memory,
    /// session-scoped, never persisted), and returning `Result: valid` for it
    /// lets an operator hold a false belief about what their config does —
    /// the same "advertises capability it does not have" shape D-13 exists to
    /// prevent.
    #[test]
    fn capture_config_rejects_unknown_keys() {
        let unknown_on_capture = r#"{
            "response_fields": [{ "path": "access_token", "kind": "jwt" }],
            "persist_to_disk": true
        }"#;
        let err = serde_json::from_str::<CaptureConfig>(unknown_on_capture)
            .expect_err("an unknown key inside `capture` must be rejected, not swallowed");
        assert!(
            err.to_string().contains("persist_to_disk"),
            "the error must name the offending key so the operator can find it, got: {err}"
        );

        let unknown_on_field = r#"{ "path": "access_token", "rewrite_mode": "opaque" }"#;
        let err = serde_json::from_str::<CaptureResponseField>(unknown_on_field)
            .expect_err("an unknown key on a capture response field must be rejected");
        assert!(
            err.to_string().contains("rewrite_mode"),
            "the error must name the offending key, got: {err}"
        );

        // Negative control: the real shape still round-trips, so the guard
        // rejects unknowns without over-rejecting valid config.
        let valid = r#"{
            "response_fields": [{ "path": "data.access_token", "kind": "opaque" }],
            "request_nonce_fields": ["code_verifier"],
            "max_response_bytes": 262144
        }"#;
        let parsed: CaptureConfig =
            serde_json::from_str(valid).expect("a valid capture config must still parse");
        assert_eq!(parsed.response_fields.len(), 1);
        assert_eq!(
            parsed.request_nonce_fields,
            vec!["code_verifier".to_string()]
        );
        assert_eq!(parsed.max_response_bytes, Some(262144));
    }

    #[test]
    fn test_default_config() {
        let config = ProxyConfig::default();
        assert_eq!(config.bind_addr, IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));
        assert_eq!(config.bind_port, 0);
        assert!(config.allowed_hosts.is_empty());
        assert!(config.routes.is_empty());
        assert!(config.external_proxy.is_none());
        assert!(config.no_proxy.is_empty());
    }

    #[test]
    fn test_config_serialization() {
        let config = ProxyConfig {
            allowed_hosts: vec!["api.openai.com".to_string()],
            no_proxy: vec!["redis".to_string()],
            ..Default::default()
        };
        let json = serde_json::to_string(&config).unwrap();
        let deserialized: ProxyConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.allowed_hosts, vec!["api.openai.com"]);
        assert_eq!(deserialized.no_proxy, vec!["redis"]);
    }

    // ========================================================================
    // SPIFFE/SPIRE workload identity (NET-02, Phase 113) — serde round-trip
    // ========================================================================

    #[test]
    fn test_spiffe_jwt_config_roundtrip() {
        let json = r#"{
            "prefix": "inventory",
            "upstream": "https://inventory.internal.example",
            "spiffe": {
                "type": "jwt",
                "workload_api_socket": "/run/spire/sockets/agent.sock",
                "audience": ["inventory.internal.example"],
                "inject_header": "Authorization",
                "credential_format": "Bearer {}"
            }
        }"#;
        let route: RouteConfig = serde_json::from_str(json).unwrap();
        let SpiffeAuthConfig::Jwt {
            workload_api_socket,
            audience,
            inject_header,
            credential_format,
            ..
        } = route.spiffe.unwrap();
        assert_eq!(workload_api_socket, "/run/spire/sockets/agent.sock");
        assert_eq!(audience, vec!["inventory.internal.example"]);
        assert_eq!(inject_header, "Authorization");
        assert_eq!(credential_format.as_deref(), Some("Bearer {}"));
    }

    #[test]
    fn test_spiffe_absent_by_default() {
        let json = r#"{"prefix": "openai", "upstream": "https://api.openai.com"}"#;
        let route: RouteConfig = serde_json::from_str(json).unwrap();
        assert!(route.spiffe.is_none());
    }

    // ========================================================================
    // no_proxy (#1415, D-06) — validator tests
    // ========================================================================

    #[test]
    fn test_validate_no_proxy_entry_accepts_host_patterns() {
        for entry in [
            "redis",
            "*.internal.example",
            "*.internal.example.com",
            ".dev.local",
            ".svc.cluster.local",
            "127.0.0.1",
            "::1",
            "[::1]",
        ] {
            assert!(
                validate_no_proxy_entry(entry).is_ok(),
                "no_proxy entry {entry:?} should be valid"
            );
        }
    }

    #[test]
    fn test_validate_no_proxy_entry_rejects_non_host_values() {
        for entry in [
            "",
            " https://dev.local",
            "https://dev.local",
            "user@dev.local",
            "user:pass@evil.com",
            "dev.local/path",
            "evil.com/path",
            "dev.local?debug=true",
            "dev.local,other.local",
            "dev.local",
            "api.openai.com",
            "API.OPENAI.COM",
            "*",
            "*corp",
            "api.example.com:443",
            "169.254.169.254",
            "169.254.1.2",
            "internal",
            "fd00:ec2::254",
            "fd00:0ec2::254",
            "fd00:ec2:0:0:0:0:0:254",
            "[fd00:ec2::254]",
            "[fd00:0ec2::254]",
            "[fe80::1]",
            "metadata.google.internal",
            ".google.internal",
            "[::1]:8443",
            "[dev.local]",
            "dev.local]",
        ] {
            assert!(
                validate_no_proxy_entry(entry).is_err(),
                "no_proxy entry {entry:?} should be invalid"
            );
        }
    }

    #[test]
    fn test_no_proxy_host_pattern_matches_only_explicit_suffix_semantics() {
        assert!(!no_proxy_host_pattern_matches(
            "openai.com",
            "api.openai.com"
        ));
        assert!(!no_proxy_host_pattern_matches("com", "api.openai.com"));
        assert!(no_proxy_host_pattern_matches(
            ".openai.com",
            "api.openai.com"
        ));
        assert!(no_proxy_host_pattern_matches(
            "*.openai.com",
            "api.openai.com"
        ));
        assert!(!no_proxy_host_pattern_matches("*.openai.com", "openai.com"));
        assert!(no_proxy_host_pattern_matches("[0:0:0:0:0:0:0:1]", "::1"));
        assert!(no_proxy_host_pattern_matches("0:0:0:0:0:0:0:1", "[::1]"));
        assert!(!no_proxy_host_pattern_matches(
            "evilopenai.com",
            "api.openai.com"
        ));
    }

    /// D-06: `no_proxy_entry_overlaps_host_pattern("*.example.com",
    /// "api.example.com")` and the negative case
    /// `no_proxy_entry_overlaps_host_pattern("other.com", "api.example.com")`
    /// — the two overlap-detection examples named in the plan's <behavior>.
    #[test]
    fn test_no_proxy_entry_overlaps_host_pattern_wildcard_and_non_overlap() {
        assert!(
            no_proxy_entry_overlaps_host_pattern("*.example.com", "api.example.com"),
            "a wildcard no_proxy entry must overlap a matching allow_domain host"
        );
        assert!(
            !no_proxy_entry_overlaps_host_pattern("other.com", "api.example.com"),
            "an unrelated no_proxy entry must not overlap an unrelated allow_domain host"
        );
    }

    #[test]
    fn test_no_proxy_overlap_models_common_client_bare_suffixes_for_protected_hosts() {
        // bare_single_label_suffix_overlaps_host: a bare single-label suffix
        // (e.g. "internal", "254") must be flagged as overlapping every host
        // under it, not accepted as a narrow exact-host bypass (D-06,
        // "Address no_proxy maintainer feedback").
        assert!(no_proxy_entry_overlaps_host_pattern(
            "internal",
            "metadata.google.internal"
        ));
        assert!(no_proxy_entry_overlaps_host_pattern(
            "254",
            "169.254.169.254"
        ));
        assert!(no_proxy_entry_overlaps_host_pattern(
            "internal",
            "api.internal"
        ));
        assert!(!no_proxy_entry_overlaps_host_pattern(
            "redis",
            "metadata.google.internal"
        ));
    }

    #[test]
    fn test_external_proxy_config_with_bypass_hosts() {
        let config = ProxyConfig {
            external_proxy: Some(ExternalProxyConfig {
                address: "squid.corp:3128".to_string(),
                auth: None,
                bypass_hosts: vec!["internal.corp".to_string(), "*.private.net".to_string()],
            }),
            ..Default::default()
        };
        let json = serde_json::to_string(&config).unwrap();
        let deserialized: ProxyConfig = serde_json::from_str(&json).unwrap();
        let ext = deserialized.external_proxy.unwrap();
        assert_eq!(ext.address, "squid.corp:3128");
        assert_eq!(ext.bypass_hosts.len(), 2);
        assert_eq!(ext.bypass_hosts[0], "internal.corp");
        assert_eq!(ext.bypass_hosts[1], "*.private.net");
    }

    #[test]
    fn test_external_proxy_config_bypass_hosts_default_empty() {
        let json = r#"{"address": "proxy:3128", "auth": null}"#;
        let ext: ExternalProxyConfig = serde_json::from_str(json).unwrap();
        assert!(ext.bypass_hosts.is_empty());
    }

    #[test]
    fn oauth2_config_debug_redacts_client_id_and_secret() {
        // HG-01-M (Phase 22 review): the auto-derived Debug for
        // OAuth2Config used to leak `client_secret` to any callsite that
        // formatted the config with `{:?}`. The custom Debug impl
        // redacts both `client_id` and `client_secret` while leaving
        // `token_url` and `scope` visible for diagnostics.
        let config = OAuth2Config {
            token_url: "https://auth.example.com/oauth/token".to_string(),
            client_id: "literal-client-id".to_string(),
            client_secret: "very-secret-value".to_string(),
            scope: "read write".to_string(),
            client_assertion: None,
            extra_params: std::collections::HashMap::new(),
        };
        let debug_output = format!("{config:?}");
        assert!(
            !debug_output.contains("very-secret-value"),
            "client_secret must not appear in Debug output: {debug_output}"
        );
        assert!(
            !debug_output.contains("literal-client-id"),
            "client_id must not appear in Debug output: {debug_output}"
        );
        assert!(
            debug_output.contains("[REDACTED]"),
            "Debug output must contain [REDACTED] markers: {debug_output}"
        );
        assert!(
            debug_output.contains("https://auth.example.com/oauth/token"),
            "token_url should be visible for diagnostics: {debug_output}"
        );
        assert!(
            debug_output.contains("read write"),
            "scope should be visible for diagnostics: {debug_output}"
        );
    }

    // ========================================================================
    // EndpointRule + path matching tests
    // ========================================================================

    #[test]
    fn test_endpoint_allowed_empty_rules_allows_all() {
        assert!(endpoint_allowed(&[], "GET", "/anything"));
        assert!(endpoint_allowed(&[], "DELETE", "/admin/nuke"));
    }

    /// Helper: check a single rule against method+path via endpoint_allowed.
    fn check(rule: &EndpointRule, method: &str, path: &str) -> bool {
        endpoint_allowed(std::slice::from_ref(rule), method, path)
    }

    #[test]
    fn test_endpoint_rule_exact_path() {
        let rule = EndpointRule {
            method: "GET".to_string(),
            path: "/v1/chat/completions".to_string(),
        };
        assert!(check(&rule, "GET", "/v1/chat/completions"));
        assert!(!check(&rule, "GET", "/v1/chat"));
        assert!(!check(&rule, "GET", "/v1/chat/completions/extra"));
    }

    #[test]
    fn test_endpoint_rule_method_case_insensitive() {
        let rule = EndpointRule {
            method: "get".to_string(),
            path: "/api".to_string(),
        };
        assert!(check(&rule, "GET", "/api"));
        assert!(check(&rule, "Get", "/api"));
    }

    #[test]
    fn test_endpoint_rule_method_wildcard() {
        let rule = EndpointRule {
            method: "*".to_string(),
            path: "/api/resource".to_string(),
        };
        assert!(check(&rule, "GET", "/api/resource"));
        assert!(check(&rule, "DELETE", "/api/resource"));
        assert!(check(&rule, "POST", "/api/resource"));
    }

    #[test]
    fn test_endpoint_rule_method_mismatch() {
        let rule = EndpointRule {
            method: "GET".to_string(),
            path: "/api/resource".to_string(),
        };
        assert!(!check(&rule, "POST", "/api/resource"));
        assert!(!check(&rule, "DELETE", "/api/resource"));
    }

    #[test]
    fn test_endpoint_rule_single_wildcard() {
        let rule = EndpointRule {
            method: "GET".to_string(),
            path: "/api/v4/projects/*/merge_requests".to_string(),
        };
        assert!(check(&rule, "GET", "/api/v4/projects/123/merge_requests"));
        assert!(check(
            &rule,
            "GET",
            "/api/v4/projects/my-proj/merge_requests"
        ));
        assert!(!check(&rule, "GET", "/api/v4/projects/merge_requests"));
    }

    #[test]
    fn test_endpoint_rule_double_wildcard() {
        let rule = EndpointRule {
            method: "GET".to_string(),
            path: "/api/v4/projects/**".to_string(),
        };
        assert!(check(&rule, "GET", "/api/v4/projects/123"));
        assert!(check(&rule, "GET", "/api/v4/projects/123/merge_requests"));
        assert!(check(&rule, "GET", "/api/v4/projects/a/b/c/d"));
        assert!(!check(&rule, "GET", "/api/v4/other"));
    }

    #[test]
    fn test_endpoint_rule_double_wildcard_middle() {
        let rule = EndpointRule {
            method: "*".to_string(),
            path: "/api/**/notes".to_string(),
        };
        assert!(check(&rule, "GET", "/api/notes"));
        assert!(check(&rule, "POST", "/api/projects/123/notes"));
        assert!(check(&rule, "GET", "/api/a/b/c/notes"));
        assert!(!check(&rule, "GET", "/api/a/b/c/comments"));
    }

    #[test]
    fn test_endpoint_rule_strips_query_string() {
        let rule = EndpointRule {
            method: "GET".to_string(),
            path: "/api/data".to_string(),
        };
        assert!(check(&rule, "GET", "/api/data?page=1&limit=10"));
    }

    #[test]
    fn test_endpoint_rule_trailing_slash_normalized() {
        let rule = EndpointRule {
            method: "GET".to_string(),
            path: "/api/data".to_string(),
        };
        assert!(check(&rule, "GET", "/api/data/"));
        assert!(check(&rule, "GET", "/api/data"));
    }

    #[test]
    fn test_endpoint_rule_double_slash_normalized() {
        let rule = EndpointRule {
            method: "GET".to_string(),
            path: "/api/data".to_string(),
        };
        assert!(check(&rule, "GET", "/api//data"));
    }

    #[test]
    fn test_endpoint_rule_root_path() {
        let rule = EndpointRule {
            method: "GET".to_string(),
            path: "/".to_string(),
        };
        assert!(check(&rule, "GET", "/"));
        assert!(!check(&rule, "GET", "/anything"));
    }

    #[test]
    fn test_compiled_endpoint_rules_hot_path() {
        let rules = vec![
            EndpointRule {
                method: "GET".to_string(),
                path: "/repos/*/issues".to_string(),
            },
            EndpointRule {
                method: "POST".to_string(),
                path: "/repos/*/issues/*/comments".to_string(),
            },
        ];
        let compiled = CompiledEndpointRules::compile(&rules).unwrap();
        assert!(compiled.is_allowed("GET", "/repos/myrepo/issues"));
        assert!(compiled.is_allowed("POST", "/repos/myrepo/issues/42/comments"));
        assert!(!compiled.is_allowed("DELETE", "/repos/myrepo"));
        assert!(!compiled.is_allowed("GET", "/repos/myrepo/pulls"));
    }

    #[test]
    fn test_compiled_endpoint_rules_empty_allows_all() {
        let compiled = CompiledEndpointRules::compile(&[]).unwrap();
        assert!(compiled.is_allowed("DELETE", "/admin/nuke"));
    }

    #[test]
    fn test_compiled_endpoint_rules_invalid_pattern_rejected() {
        let rules = vec![EndpointRule {
            method: "GET".to_string(),
            path: "/api/[invalid".to_string(),
        }];
        assert!(CompiledEndpointRules::compile(&rules).is_err());
    }

    #[test]
    fn test_endpoint_allowed_multiple_rules() {
        let rules = vec![
            EndpointRule {
                method: "GET".to_string(),
                path: "/repos/*/issues".to_string(),
            },
            EndpointRule {
                method: "POST".to_string(),
                path: "/repos/*/issues/*/comments".to_string(),
            },
        ];
        assert!(endpoint_allowed(&rules, "GET", "/repos/myrepo/issues"));
        assert!(endpoint_allowed(
            &rules,
            "POST",
            "/repos/myrepo/issues/42/comments"
        ));
        assert!(!endpoint_allowed(&rules, "DELETE", "/repos/myrepo"));
        assert!(!endpoint_allowed(&rules, "GET", "/repos/myrepo/pulls"));
    }

    #[test]
    fn test_endpoint_rule_serde_default() {
        let json = r#"{
            "prefix": "test",
            "upstream": "https://example.com"
        }"#;
        let route: RouteConfig = serde_json::from_str(json).unwrap();
        assert!(route.endpoint_rules.is_empty());
        assert!(route.tls_ca.is_none());
    }

    #[test]
    fn test_tls_ca_serde_roundtrip() {
        let json = r#"{
            "prefix": "k8s",
            "upstream": "https://kubernetes.local:6443",
            "tls_ca": "/run/secrets/k8s-ca.crt"
        }"#;
        let route: RouteConfig = serde_json::from_str(json).unwrap();
        assert_eq!(route.tls_ca.as_deref(), Some("/run/secrets/k8s-ca.crt"));

        let serialized = serde_json::to_string(&route).unwrap();
        let deserialized: RouteConfig = serde_json::from_str(&serialized).unwrap();
        assert_eq!(
            deserialized.tls_ca.as_deref(),
            Some("/run/secrets/k8s-ca.crt")
        );
    }

    #[test]
    fn test_endpoint_rule_percent_encoded_path_decoded() {
        // Security: percent-encoded segments must not bypass rules.
        // e.g., /api/v4/%70rojects should match a rule for /api/v4/projects/*
        let rule = EndpointRule {
            method: "GET".to_string(),
            path: "/api/v4/projects/*/issues".to_string(),
        };
        assert!(check(&rule, "GET", "/api/v4/%70rojects/123/issues"));
        assert!(check(&rule, "GET", "/api/v4/pro%6Aects/123/issues"));
    }

    #[test]
    fn test_endpoint_rule_percent_encoded_full_segment() {
        let rule = EndpointRule {
            method: "POST".to_string(),
            path: "/api/data".to_string(),
        };
        // %64%61%74%61 = "data"
        assert!(check(&rule, "POST", "/api/%64%61%74%61"));
    }

    #[test]
    fn test_compiled_endpoint_rules_percent_encoded() {
        let rules = vec![EndpointRule {
            method: "GET".to_string(),
            path: "/repos/*/issues".to_string(),
        }];
        let compiled = CompiledEndpointRules::compile(&rules).unwrap();
        // %69ssues = "issues"
        assert!(compiled.is_allowed("GET", "/repos/myrepo/%69ssues"));
        assert!(!compiled.is_allowed("GET", "/repos/myrepo/%70ulls"));
    }

    #[test]
    fn test_endpoint_rule_percent_encoded_invalid_utf8() {
        // Security: invalid UTF-8 percent sequences must not fall back to
        // the raw path (which could bypass rules). Lossy decoding replaces
        // invalid bytes with U+FFFD, so the path won't match real segments.
        let rule = EndpointRule {
            method: "GET".to_string(),
            path: "/api/projects".to_string(),
        };
        // %FF is not valid UTF-8 — must not match "/api/projects"
        assert!(!check(&rule, "GET", "/api/%FFprojects"));
    }

    #[test]
    fn test_endpoint_rule_serde_roundtrip() {
        let rule = EndpointRule {
            method: "GET".to_string(),
            path: "/api/*/data".to_string(),
        };
        let json = serde_json::to_string(&rule).unwrap();
        let deserialized: EndpointRule = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.method, "GET");
        assert_eq!(deserialized.path, "/api/*/data");
    }

    // ========================================================================
    // OAuth2Config tests (PROF-03 prereq, Phase 22 Plan 22-01 Task 5)
    // ========================================================================

    #[test]
    fn test_oauth2_config_deserialization() {
        let json = r#"{
            "token_url": "https://auth.example.com/oauth/token",
            "client_id": "my-client",
            "client_secret": "env://CLIENT_SECRET",
            "scope": "read write"
        }"#;
        let config: OAuth2Config = serde_json::from_str(json).unwrap();
        assert_eq!(config.token_url, "https://auth.example.com/oauth/token");
        assert_eq!(config.client_id, "my-client");
        assert_eq!(config.client_secret, "env://CLIENT_SECRET");
        assert_eq!(config.scope, "read write");
    }

    #[test]
    fn test_oauth2_config_default_scope() {
        let json = r#"{
            "token_url": "https://auth.example.com/oauth/token",
            "client_id": "my-client",
            "client_secret": "env://SECRET"
        }"#;
        let config: OAuth2Config = serde_json::from_str(json).unwrap();
        assert_eq!(config.scope, "");
    }

    #[test]
    fn test_route_config_with_oauth2() {
        let json = r#"{
            "prefix": "/my-api",
            "upstream": "https://api.example.com",
            "oauth2": {
                "token_url": "https://auth.example.com/oauth/token",
                "client_id": "agent-1",
                "client_secret": "env://CLIENT_SECRET",
                "scope": "api.read"
            }
        }"#;
        let route: RouteConfig = serde_json::from_str(json).unwrap();
        assert!(route.oauth2.is_some());
        assert!(route.credential_key.is_none());
        let oauth2 = route.oauth2.unwrap();
        assert_eq!(oauth2.token_url, "https://auth.example.com/oauth/token");
    }

    #[test]
    fn test_route_config_without_oauth2() {
        let json = r#"{
            "prefix": "/openai",
            "upstream": "https://api.openai.com",
            "credential_key": "openai"
        }"#;
        let route: RouteConfig = serde_json::from_str(json).unwrap();
        assert!(route.oauth2.is_none());
        assert!(route.credential_key.is_some());
    }

    #[test]
    fn test_route_config_credential_format_omitted_is_none() {
        let json = r#"{
            "prefix": "anthropic",
            "upstream": "https://api.anthropic.com",
            "credential_key": "env://ANTHROPIC_API_KEY",
            "inject_header": "x-api-key"
        }"#;
        let route: RouteConfig = serde_json::from_str(json).unwrap();
        assert!(route.credential_format.is_none());
        assert_eq!(
            resolved_credential_format(&route.inject_header, route.credential_format.as_deref()),
            "{}"
        );
    }

    #[test]
    fn test_route_config_explicit_bearer_on_custom_header_preserved() {
        let json = r#"{
            "prefix": "litellm",
            "upstream": "https://litellm",
            "credential_key": "env://LITELLM_TOKEN",
            "inject_header": "x-litellm-api-key",
            "credential_format": "Bearer {}"
        }"#;
        let route: RouteConfig = serde_json::from_str(json).unwrap();
        assert_eq!(route.credential_format.as_deref(), Some("Bearer {}"));
        assert_eq!(
            resolved_credential_format(&route.inject_header, route.credential_format.as_deref()),
            "Bearer {}"
        );
    }

    #[test]
    fn test_resolved_credential_format_authorization_case_insensitive() {
        for header in ["authorization", "AUTHORIZATION", "Authorization"] {
            assert_eq!(
                resolved_credential_format(header, None),
                "Bearer {}",
                "omitted format: Authorization header name is matched case-insensitively for Bearer default"
            );
        }
    }

    // ========================================================================
    // AwsAuthConfig tests
    // ========================================================================

    #[test]
    fn test_aws_auth_config_minimal_deserializes() {
        let json = r#"{}"#;
        let aws: AwsAuthConfig = serde_json::from_str(json).unwrap();
        assert!(aws.profile.is_none());
        assert!(aws.region.is_none());
        assert!(aws.service.is_none());
    }

    #[test]
    fn test_aws_auth_config_all_fields_roundtrip() {
        let original = AwsAuthConfig {
            profile: Some("my-aws-profile".to_string()),
            region: Some("us-east-1".to_string()),
            service: Some("bedrock".to_string()),
        };
        let json = serde_json::to_string(&original).unwrap();
        let deserialized: AwsAuthConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.profile.as_deref(), Some("my-aws-profile"));
        assert_eq!(deserialized.region.as_deref(), Some("us-east-1"));
        assert_eq!(deserialized.service.as_deref(), Some("bedrock"));
    }

    #[test]
    fn test_aws_auth_field_absent_is_none() {
        let json = r#"{"prefix": "bedrock", "upstream": "https://bedrock-runtime.us-east-1.amazonaws.com"}"#;
        let route: RouteConfig = serde_json::from_str(json).unwrap();
        assert!(route.aws_auth.is_none());
    }

    #[test]
    fn test_aws_auth_config_unknown_field_rejected() {
        let json = r#"{"profile": "foo", "unknown_field": "bar"}"#;
        let result: std::result::Result<AwsAuthConfig, _> = serde_json::from_str(json);
        assert!(
            result.is_err(),
            "unknown fields must be rejected by deny_unknown_fields"
        );
    }

    #[test]
    fn test_route_config_with_aws_auth_deserializes() {
        let json = r#"{
            "prefix": "bedrock",
            "upstream": "https://bedrock-runtime.us-east-1.amazonaws.com",
            "aws_auth": {
                "profile": "my-aws-profile"
            }
        }"#;
        let route: RouteConfig = serde_json::from_str(json).unwrap();
        let aws = route.aws_auth.unwrap();
        assert_eq!(aws.profile.as_deref(), Some("my-aws-profile"));
        assert!(aws.region.is_none());
        assert!(aws.service.is_none());
    }

    #[test]
    fn test_route_config_with_full_aws_auth_deserializes() {
        let json = r#"{
            "prefix": "bedrock",
            "upstream": "https://bedrock-runtime.us-east-1.amazonaws.com",
            "aws_auth": {
                "profile": "my-aws-profile",
                "region": "us-west-2",
                "service": "bedrock"
            }
        }"#;
        let route: RouteConfig = serde_json::from_str(json).unwrap();
        let aws = route.aws_auth.unwrap();
        assert_eq!(aws.profile.as_deref(), Some("my-aws-profile"));
        assert_eq!(aws.region.as_deref(), Some("us-west-2"));
        assert_eq!(aws.service.as_deref(), Some("bedrock"));
    }

    #[test]
    fn test_aws_auth_empty_object_sets_all_none() {
        let json = r#"{
            "prefix": "bedrock",
            "upstream": "https://bedrock-runtime.us-east-1.amazonaws.com",
            "aws_auth": {}
        }"#;
        let route: RouteConfig = serde_json::from_str(json).unwrap();
        let aws = route.aws_auth.unwrap();
        assert!(aws.profile.is_none());
        assert!(aws.region.is_none());
        assert!(aws.service.is_none());
    }

    // ========================================================================
    // CR-01 / 95-06: CompiledEndpointPolicy.evaluate() enforcement tests
    // ========================================================================

    /// CR-01: A route with an explicit endpoint_policy deny rule for
    /// "DELETE /admin/*" must return EndpointPolicyOutcome::Deny when
    /// evaluate() is called with method="DELETE" and path="/admin/users".
    ///
    /// This test proves that operator-configurable endpoint_policy deny rules
    /// are actually enforced by evaluate() — covering the fix in reverse.rs
    /// where evaluate() is now called on the request path.
    #[test]
    fn endpoint_policy_deny_rule_is_enforced() {
        let policy = EndpointPolicyConfig {
            default: EndpointPolicyDefault {
                decision: EndpointPolicyDecision::Allow,
                backend: None,
                timeout_secs: None,
            },
            deny: vec![EndpointPolicyRule {
                method: "DELETE".to_string(),
                path: "/admin/*".to_string(),
                backend: None,
                reason: Some("admin endpoint blocked".to_string()),
                timeout_secs: None,
            }],
            approve: vec![],
            allow: vec![],
        };
        let compiled = CompiledEndpointPolicy::compile(Some(&policy), &[]).unwrap();
        // The deny rule must fire for DELETE /admin/users.
        let outcome = compiled.evaluate("DELETE", "/admin/users");
        assert!(
            matches!(outcome, EndpointPolicyOutcome::Deny { .. }),
            "expected Deny outcome for DELETE /admin/users; got Allow or Approve"
        );
        // A non-denied method must still pass through (default: Allow).
        let outcome_get = compiled.evaluate("GET", "/admin/users");
        assert!(
            matches!(outcome_get, EndpointPolicyOutcome::Allow { .. }),
            "expected Allow outcome for GET /admin/users; got Deny or Approve"
        );
    }

    /// CR-01: evaluate() on a legacy route (no explicit endpoint_policy, only
    /// endpoint_rules) must NOT introduce a fail-open. A route with one allow
    /// rule compiled via legacy path must Deny requests that do not match.
    #[test]
    fn endpoint_policy_legacy_route_preserves_deny_semantics() {
        let legacy_rules = vec![EndpointRule {
            method: "GET".to_string(),
            path: "/v1/models".to_string(),
        }];
        let compiled = CompiledEndpointPolicy::compile(None, &legacy_rules).unwrap();
        // Allowed path must pass.
        let allow = compiled.evaluate("GET", "/v1/models");
        assert!(
            matches!(allow, EndpointPolicyOutcome::Allow { .. }),
            "expected Allow for GET /v1/models on legacy route"
        );
        // Non-matching path must be denied (default-deny when legacy rules are non-empty).
        let deny = compiled.evaluate("DELETE", "/admin/nuke");
        assert!(
            matches!(deny, EndpointPolicyOutcome::Deny { .. }),
            "expected Deny for DELETE /admin/nuke on legacy route (default-deny)"
        );
    }

    /// CR-01 code-review fix: A route with an explicit approve rule must return
    /// EndpointPolicyOutcome::Approve — documenting the contract that the call
    /// site in reverse.rs MUST fail closed on this outcome (no approval backend
    /// is wired; forwarding the request with the real credential would be a
    /// fail-open). Also verifies `default: approve` produces Approve.
    ///
    /// This test proves evaluate() correctly surfaces the Approve outcome so
    /// the exhaustive match in reverse.rs can be verified correct by the compiler.
    #[test]
    fn endpoint_policy_approve_without_backend_is_recognized() {
        // Case 1: explicit approve rule fires for POST /sensitive/*.
        let policy_explicit = EndpointPolicyConfig {
            default: EndpointPolicyDefault {
                decision: EndpointPolicyDecision::Allow,
                backend: None,
                timeout_secs: None,
            },
            deny: vec![],
            approve: vec![EndpointPolicyRule {
                method: "POST".to_string(),
                path: "/sensitive/*".to_string(),
                backend: Some("approval-service".to_string()),
                reason: Some("requires human sign-off".to_string()),
                timeout_secs: Some(300),
            }],
            allow: vec![],
        };
        let compiled_explicit =
            CompiledEndpointPolicy::compile(Some(&policy_explicit), &[]).unwrap();
        let outcome = compiled_explicit.evaluate("POST", "/sensitive/action");
        assert!(
            matches!(outcome, EndpointPolicyOutcome::Approve { .. }),
            "expected Approve outcome for POST /sensitive/action with approve rule; \
             reverse.rs must fail closed on this outcome (no approval backend wired)"
        );
        // A non-matching path falls through to default Allow.
        let non_match = compiled_explicit.evaluate("GET", "/public/status");
        assert!(
            matches!(non_match, EndpointPolicyOutcome::Allow { .. }),
            "expected Allow for GET /public/status (no approve rule matches)"
        );

        // Case 2: default: approve — every unmatched request produces Approve.
        let policy_default = EndpointPolicyConfig {
            default: EndpointPolicyDefault {
                decision: EndpointPolicyDecision::Approve,
                backend: None,
                timeout_secs: None,
            },
            deny: vec![],
            approve: vec![],
            allow: vec![],
        };
        let compiled_default = CompiledEndpointPolicy::compile(Some(&policy_default), &[]).unwrap();
        let outcome_default = compiled_default.evaluate("DELETE", "/anything");
        assert!(
            matches!(outcome_default, EndpointPolicyOutcome::Approve { .. }),
            "expected Approve for DELETE /anything with default: approve; \
             reverse.rs must fail closed on this outcome"
        );
    }

    // ------------------------------------------------------------------
    // GHSA-8r33-hr9m-69wh / #1828 regressions
    // ------------------------------------------------------------------

    fn ghsa_rule(method: &str, path: &str) -> EndpointRule {
        EndpointRule {
            method: method.to_string(),
            path: path.to_string(),
        }
    }

    fn ghsa_pol(path: &str) -> EndpointPolicyRule {
        EndpointPolicyRule {
            method: "*".to_string(),
            path: path.to_string(),
            backend: None,
            reason: None,
            timeout_secs: None,
        }
    }

    fn ghsa_explicit(
        default: EndpointPolicyDecision,
        deny: &[&str],
        allow: &[&str],
    ) -> CompiledEndpointPolicy {
        let cfg = EndpointPolicyConfig {
            default: EndpointPolicyDefault {
                decision: default,
                backend: None,
                timeout_secs: None,
            },
            deny: deny.iter().map(|p| ghsa_pol(p)).collect(),
            approve: Vec::new(),
            allow: allow.iter().map(|p| ghsa_pol(p)).collect(),
        };
        CompiledEndpointPolicy::compile(Some(&cfg), &[]).unwrap()
    }

    fn ghsa_is_deny(o: &EndpointPolicyOutcome<'_>) -> bool {
        matches!(o, EndpointPolicyOutcome::Deny { .. })
    }

    fn ghsa_deny_label(o: EndpointPolicyOutcome<'_>) -> String {
        match o {
            EndpointPolicyOutcome::Deny { rule_label, .. } => rule_label,
            other => panic!("expected Deny, got {other:?}"),
        }
    }

    #[test]
    fn ghsa_8r33_normalize_path_collapses_dot_segments() {
        assert_eq!(normalize_path("/a/../b"), "/b");
        assert_eq!(normalize_path("/a/./b"), "/a/b");
        assert_eq!(normalize_path("/a/b/.."), "/a");
    }

    #[test]
    fn ghsa_8r33_normalize_path_clamps_traversal_above_root() {
        assert_eq!(normalize_path("/a/../../b"), "/b");
        assert_eq!(normalize_path("/../../.."), "/");
        assert_eq!(normalize_path(".."), "/");
    }

    #[test]
    fn ghsa_8r33_path_is_ambiguous_flags_above_root_escape() {
        for p in [
            "/x/../../v1/y",
            "/../v1/y",
            "/..",
            "/a/b/../../../c",
            "/x/%2e%2e/../v1",
            "/x/..%2f..",
            "/v1/../..",
        ] {
            assert!(path_is_ambiguous(p), "{p} must be ambiguous");
        }
        for p in ["/a/../b", "/v1/public/../secrets", "/a/b/../.."] {
            assert!(!path_is_ambiguous(p), "{p} must NOT be ambiguous");
        }
    }

    #[test]
    fn ghsa_8r33_above_root_escape_denied_at_both_sites() {
        let rules = CompiledEndpointRules::compile(&[ghsa_rule("GET", "/v1/**")]).unwrap();
        assert!(!rules.is_allowed("GET", "/x/../../v1/y"));
        assert!(rules.is_allowed("GET", "/v1/y"));
        let pol = ghsa_explicit(EndpointPolicyDecision::Deny, &[], &["/v1/**"]);
        assert_eq!(
            ghsa_deny_label(pol.evaluate("GET", "/x/../../v1/y")),
            "endpoint_policy.ambiguous_path"
        );
        assert!(!ghsa_is_deny(&pol.evaluate("GET", "/v1/y")));
    }

    #[test]
    fn ghsa_8r33_fragment_delimiter_is_ambiguous() {
        // The forwarder runs the path through `url::Url::parse`, which treats
        // `#` as a fragment and drops everything after it, while the matcher
        // would resolve dot-segments across it.
        for p in [
            "/v1/secrets#/../public/x",
            "/v1/public/x#/../../../secrets",
            "/v1/public#",
            "/v1/public?q=1#frag",
            "/v1/secrets%23/../public/x",
        ] {
            assert!(path_is_ambiguous(p), "{p} must be ambiguous");
        }
        let rules = CompiledEndpointRules::compile(&[ghsa_rule("GET", "/v1/public/**")]).unwrap();
        assert!(!rules.is_allowed("GET", "/v1/secrets#/../public/x"));
        let pol = ghsa_explicit(
            EndpointPolicyDecision::Deny,
            &["/v1/secrets/**"],
            &["/v1/public/**"],
        );
        assert_eq!(
            ghsa_deny_label(pol.evaluate("GET", "/v1/secrets#/../public/x")),
            "endpoint_policy.ambiguous_path"
        );
    }

    #[test]
    fn ghsa_8r33_dot_segments_stage1_is_allowed() {
        let rules = CompiledEndpointRules::compile(&[ghsa_rule("GET", "/v1/public/**")]).unwrap();
        assert!(!rules.is_allowed("GET", "/v1/public/../secrets"));
        assert!(rules.is_allowed("GET", "/v1/public/info"));
    }

    #[test]
    fn ghsa_8r33_dot_segments_stage1_evaluate() {
        let pol = ghsa_explicit(
            EndpointPolicyDecision::Deny,
            &["/v1/secrets/**"],
            &["/v1/public/**"],
        );
        assert!(ghsa_is_deny(
            &pol.evaluate("GET", "/v1/public/../secrets/token")
        ));
        assert!(!ghsa_is_deny(&pol.evaluate("GET", "/v1/public/info")));
        let pol = ghsa_explicit(EndpointPolicyDecision::Allow, &["/v1/secrets/**"], &[]);
        assert!(ghsa_is_deny(
            &pol.evaluate("GET", "/v1/public/../secrets/token")
        ));
        assert!(!ghsa_is_deny(&pol.evaluate("GET", "/v1/public/info")));
    }

    #[test]
    fn ghsa_8r33_path_is_ambiguous_flags_upstream_divergent_paths() {
        for p in [
            "/v1/public/..;jsessionid=1/secrets",
            "/v1/public/..;x/secrets",
            "/v1/public/%2e%2e/secrets",
            "/v1/public/%2E%2E/secrets",
            "/v1/public/%2f/secrets",
            "/v1/public/%252e%252e/secrets",
            "/v1/public/%253b/secrets",
            "/v1/public/..\\secrets",
            "/v1/public/..%5csecrets",
            "/v1/public/a%00b",
        ] {
            assert!(path_is_ambiguous(p), "{p} must be ambiguous");
        }
    }

    #[test]
    fn ghsa_8r33_path_is_ambiguous_allows_normal_paths() {
        for p in [
            "/repos/myrepo/%69ssues",
            "/a/x%20y/b",
            "/a/../b",
            "/v1/tasks?filter=a;b&x=%2e",
            "/v1/tasks",
            "/",
        ] {
            assert!(!path_is_ambiguous(p), "{p} must NOT be ambiguous");
        }
    }

    #[test]
    fn ghsa_8r33_endpoint_policy_denies_path_parameter_traversal() {
        let pol = ghsa_explicit(
            EndpointPolicyDecision::Deny,
            &["/v1/secrets/**"],
            &["/v1/public/**"],
        );
        for p in [
            "/v1/public/..;x/secrets/token",
            "/v1/public/%2e%2e/secrets/token",
            "/v1/public/%252e%252e/secrets/token",
            "/v1/public/..%5csecrets/token",
        ] {
            assert_eq!(
                ghsa_deny_label(pol.evaluate("GET", p)),
                "endpoint_policy.ambiguous_path",
                "{p}"
            );
        }
    }

    #[test]
    fn ghsa_8r33_endpoint_policy_without_l7_rules_ignores_ambiguity() {
        let pol = CompiledEndpointPolicy::compile(None, &[]).unwrap();
        assert!(pol.allows_all_without_l7());
        assert!(matches!(
            pol.evaluate("GET", "/a/..;x/%2e%2e/b"),
            EndpointPolicyOutcome::Allow { .. }
        ));
    }

    #[test]
    fn ghsa_8r33_endpoint_rules_reject_ambiguous_paths() {
        let rules = CompiledEndpointRules::compile(&[ghsa_rule("GET", "/v1/**")]).unwrap();
        for p in [
            "/v1/public/..;x/secrets",
            "/v1/%2e%2e/secrets",
            "/v1/a%2fb",
            "/v1/%252e",
            "/v1/a\\b",
            "/v1/a%00b",
        ] {
            assert!(!rules.is_allowed("GET", p), "{p} must be denied");
        }
        assert!(rules.is_allowed("GET", "/v1/%69ssues"));
        let empty = CompiledEndpointRules::compile(&[]).unwrap();
        assert!(empty.is_allowed("GET", "/a/..;x/%2e%2e/b"));
    }

    #[test]
    fn ghsa_8r33_single_wildcard_rejects_multi_segment() {
        let single = ghsa_rule("GET", "/v1/*");
        assert!(check(&single, "GET", "/v1/foo"));
        assert!(!check(&single, "GET", "/v1/foo/bar"));
        let double = ghsa_rule("GET", "/v1/**");
        assert!(check(&double, "GET", "/v1/foo/bar"));

        let rules = CompiledEndpointRules::compile(&[single]).unwrap();
        assert!(rules.is_allowed("GET", "/v1/foo"));
        assert!(!rules.is_allowed("GET", "/v1/foo/bar"));

        let pol = ghsa_explicit(EndpointPolicyDecision::Deny, &[], &["/v1/*"]);
        assert!(!ghsa_is_deny(&pol.evaluate("GET", "/v1/foo")));
        assert!(ghsa_is_deny(&pol.evaluate("GET", "/v1/foo/bar")));
        let pol = ghsa_explicit(EndpointPolicyDecision::Deny, &[], &["/v1/**"]);
        assert!(!ghsa_is_deny(&pol.evaluate("GET", "/v1/foo/bar")));
    }

    // ------------------------------------------------------------------
    // WR-01: forwarded-path equality gate + `//`-with-`..` ambiguity rule
    // ------------------------------------------------------------------

    #[test]
    fn wr01_ambiguous_interior_empty_with_dotdot() {
        for p in [
            "/v1/secrets//../public/x",
            "/v1/public//../../admin",
            "/a//../b",
            "/a/b//..",
        ] {
            assert!(path_is_ambiguous(p), "{p} must be ambiguous");
        }
    }

    #[test]
    fn wr01_ambiguous_allows_benign_empty_segments() {
        for p in ["/a//b", "/v1/public/x/", "/a/../b", "/a//b?x=/../", "/"] {
            assert!(!path_is_ambiguous(p), "{p} must not be ambiguous");
        }
    }

    #[test]
    fn wr01_normalize_path_does_not_truncate_at_fragment() {
        // The gate relies on seeing the pre-parse `#`.
        assert_eq!(normalize_path("/a#/../b"), "/b");
    }

    #[test]
    fn wr01_gate_accepts_equivalent_encodings() {
        let cases: &[(&str, &str, &str)] = &[
            ("http://h", "/v1/a%20b", "/v1/a%20b"),
            ("http://h", "/v1/a b", "/v1/a%20b"),
            ("http://h", "/v1/%69", "/v1/i"),
            ("http://h", "/v1/a\"b{c", "/v1/a%22b%7Bc"),
            ("http://h", "/v1/x?a=1&b=/../", "/v1/x?a=1&b=/../"),
            ("http://h", "/v1/x/", "/v1/x/"),
            ("http://h", "/", "/"),
            ("http://h/api", "/", "/api"),
            ("http://h/api", "/", "/api/"),
            ("http://h/api", "/v1/x", "/api/v1/x"),
            ("http://h/api/", "/v1/x", "/api/v1/x"),
            ("http://h", "/a//b", "/a//b"),
            ("http://h", "/a/./b", "/a/b"),
            ("http://h", "/v1/%FF", "/v1/%FF"),
            ("http://h", "", "/"),
            ("http://h/api", "", "/api"),
        ];
        for (base, req, wire) in cases {
            assert!(
                forward_path_matches_policy(base, req, wire),
                "expected match: base={base} req={req:?} wire={wire:?}"
            );
        }
    }

    #[test]
    fn wr01_gate_rejects_divergent_wire_paths() {
        let cases: &[(&str, &str, &str)] = &[
            // wire truncated at `#`
            ("http://h", "/v1/secrets#/../public/x", "/v1/secrets"),
            // matcher pops a real segment, url crate pops the empty one
            (
                "http://h",
                "/v1/secrets//../public/x",
                "/v1/secrets/public/x",
            ),
            // tab / backslash rewritten by the url crate
            ("http://h", "/v1/a\tb", "/v1/ab"),
            ("http://h", "/v1/public\\..\\secrets", "/v1/secrets"),
            // wrong segment
            ("http://h", "/v1/public/x", "/v1/secrets/x"),
            // wire not under base on a component boundary
            ("http://h/api", "/y", "/apix/y"),
            ("http://h/api", "/y", "/y"),
            // unparseable route upstream fails closed
            ("not a url", "/y", "/y"),
        ];
        for (base, req, wire) in cases {
            assert!(
                !forward_path_matches_policy(base, req, wire),
                "expected mismatch: base={base} req={req:?} wire={wire:?}"
            );
        }
    }

    #[test]
    fn wr01_gate_url_path_inject_mode_credentials() {
        // Expected side is the post-transform string (credential spliced in).
        assert!(forward_path_matches_policy(
            "http://h",
            "/bot123;x/send",
            "/bot123;x/send"
        ));
        assert!(forward_path_matches_policy(
            "http://h",
            "/bot%41/send",
            "/bot%41/send"
        ));
        assert!(forward_path_matches_policy(
            "http://h",
            "/bot1?2/x",
            "/bot1?2/x"
        ));
        // Documented fail-closed limitation: a credential containing `#`.
        assert!(!forward_path_matches_policy(
            "http://h",
            "/bot1#2/x",
            "/bot1"
        ));
    }

    // ========================================================================
    // WR-03 (D-11): static url_path pattern/replacement validation
    // ========================================================================

    fn wr03_url_path_route(pattern: Option<&str>, replacement: Option<&str>) -> RouteConfig {
        let json = serde_json::json!({
            "prefix": "tg",
            "upstream": "https://api.telegram.org",
            "credential_key": "env://WR03_UNUSED",
            "inject_mode": "url_path",
            "path_pattern": pattern,
            "path_replacement": replacement,
        });
        serde_json::from_value(json).expect("route json parses")
    }

    #[test]
    fn wr03_url_path_benign_templates_load() {
        for (pat, repl) in [
            (Some("/bot{}/"), Some("/bot{}/getMe")),
            (Some("/bot{}/"), None),
            (Some("/bot{}/"), Some("/bot{}/")),
            (Some("/{}"), Some("/v1/{}")),
        ] {
            let r = wr03_url_path_route(pat, repl);
            assert!(r.validate().is_ok(), "{pat:?}/{repl:?} must load");
        }
    }

    #[test]
    fn wr03_url_path_rejects_path_shaping_replacement() {
        let rows = [
            "/bot{}/../admin",
            "/bot{}/%2e%2e/x",
            "/bot{}//x",
            "/bot{}/a%2fb",
            "/bot{}\\x",
            "/bot{};x",
            "/bot{}/a#b",
            "/bot{}/./x",
            "/bot{}/{}",
            "/bot/getMe",
        ];
        for repl in rows {
            let r = wr03_url_path_route(Some("/bot{}/"), Some(repl));
            let err = r
                .validate()
                .expect_err(&format!("replacement {repl:?} must be rejected"));
            let text = err.to_string();
            assert!(text.contains("route 'tg'"), "names the route: {text}");
        }
        // Shaping classes carry the class word.
        let err = wr03_url_path_route(Some("/bot{}/"), Some("/bot{}/../admin"))
            .validate()
            .expect_err("traversal rejected");
        assert!(err.to_string().contains("path-shaping"));
    }

    #[test]
    fn wr03_url_path_rejects_path_shaping_pattern() {
        for pat in ["/bot{}/../x", "/bot{}//x", "/bot{}/%2e", "/bot{}/a;b"] {
            let r = wr03_url_path_route(Some(pat), None);
            assert!(r.validate().is_err(), "pattern {pat:?} must be rejected");
        }
    }

    /// WR-01: a template whose probe does not start with `/` would be spliced
    /// straight onto the upstream host (`https://host` + `x/...`), letting the
    /// credential land in the URL authority. Refused at load for both fields.
    #[test]
    fn wr01_url_path_template_must_start_with_slash() {
        for repl in ["{}/", "x{}", "bot{}/getMe", "./bot{}/", "?{}"] {
            let r = wr03_url_path_route(Some("/bot{}/"), Some(repl));
            let err = r
                .validate()
                .expect_err(&format!("replacement {repl:?} must be rejected"));
            let text = err.to_string();
            assert!(text.contains("route 'tg'"), "names the route: {text}");
            assert!(
                text.contains("must start with '/'"),
                "names the class: {text}"
            );
        }
        for pat in ["bot{}/", "{}/", "x{}"] {
            // Replacement defaults to the pattern, and the explicit one is fine.
            for repl in [None, Some("/bot{}/")] {
                let r = wr03_url_path_route(Some(pat), repl);
                assert!(
                    r.validate().is_err(),
                    "pattern {pat:?} / {repl:?} must be rejected"
                );
            }
        }
    }

    #[test]
    fn wr03_non_url_path_modes_ignore_template_check() {
        let json = serde_json::json!({
            "prefix": "tg",
            "upstream": "https://api.telegram.org",
            "inject_mode": "header",
            "path_replacement": "/bot{}/../admin",
        });
        let r: RouteConfig = serde_json::from_value(json).expect("parses");
        assert!(r.validate().is_ok());
    }

    #[test]
    fn enable_network_audit_defaults_to_true() {
        assert!(ProxyConfig::default().enable_network_audit);
        let parsed: ProxyConfig = serde_json::from_str("{}").expect("empty config parses");
        assert!(
            parsed.enable_network_audit,
            "missing field must deserialize to true (fail-secure audit on)"
        );
        let off: ProxyConfig =
            serde_json::from_str(r#"{"enable_network_audit":false}"#).expect("parses");
        assert!(!off.enable_network_audit);
    }

    // ---- NETH-05 per-route rate limits (D-14) --------------------------------

    fn rl_config(limits: serde_json::Value) -> ProxyConfig {
        serde_json::from_value(serde_json::json!({
            "routes": [
                {"prefix": "openai", "upstream": "https://api.openai.com"},
                {"prefix": "/anthropic/", "upstream": "https://api.anthropic.com"}
            ],
            "route_rate_limits": limits,
        }))
        .expect("parses")
    }

    #[test]
    fn rate_limits_default_empty_and_validate() {
        assert!(ProxyConfig::default().route_rate_limits.is_empty());
        let parsed: ProxyConfig = serde_json::from_str("{}").expect("parses");
        assert!(parsed.route_rate_limits.is_empty());
        assert!(validate_route_rate_limits(&parsed).is_ok());
    }

    #[test]
    fn rate_limits_valid_config_is_ok() {
        let c = rl_config(serde_json::json!({
            "openai": {"requests_per_minute": 60, "burst": 10},
            "anthropic": {"requests_per_minute": 6000, "burst": 600},
        }));
        assert!(validate_route_rate_limits(&c).is_ok());
    }

    #[test]
    fn rate_limits_zero_rpm_rejected_naming_route_and_field() {
        let c = rl_config(serde_json::json!({"openai": {"requests_per_minute": 0, "burst": 1}}));
        let err = validate_route_rate_limits(&c)
            .expect_err("zero rpm")
            .to_string();
        assert!(err.contains("openai"), "{err}");
        assert!(err.contains("requests_per_minute"), "{err}");
    }

    #[test]
    fn rate_limits_zero_burst_rejected() {
        let c = rl_config(serde_json::json!({"openai": {"requests_per_minute": 10, "burst": 0}}));
        let err = validate_route_rate_limits(&c)
            .expect_err("zero burst")
            .to_string();
        assert!(err.contains("openai") && err.contains("burst"), "{err}");
    }

    #[test]
    fn rate_limits_over_cap_rpm_rejected() {
        let c = rl_config(serde_json::json!({
            "openai": {"requests_per_minute": crate::rate_limit::MAX_RATE_LIMIT_RPM + 1, "burst": 1}
        }));
        let err = validate_route_rate_limits(&c)
            .expect_err("over cap")
            .to_string();
        assert!(
            err.contains("openai") && err.contains("requests_per_minute"),
            "{err}"
        );
    }

    #[test]
    fn rate_limits_over_cap_burst_rejected() {
        let c = rl_config(serde_json::json!({
            "openai": {"requests_per_minute": 10, "burst": crate::rate_limit::MAX_RATE_LIMIT_BURST + 1}
        }));
        let err = validate_route_rate_limits(&c)
            .expect_err("over cap")
            .to_string();
        assert!(err.contains("openai") && err.contains("burst"), "{err}");
    }

    #[test]
    fn rate_limits_unknown_route_key_rejected() {
        let c = rl_config(serde_json::json!({"nosuch": {"requests_per_minute": 10, "burst": 1}}));
        let err = validate_route_rate_limits(&c)
            .expect_err("unknown route")
            .to_string();
        assert!(err.contains("nosuch"), "{err}");
    }

    #[test]
    fn rate_limits_duplicate_normalized_keys_rejected() {
        for (a, b) in [
            ("/openai/", "openai"),
            ("openai", "openai/"),
            ("/openai", "openai/"),
        ] {
            let c = rl_config(serde_json::json!({
                a: {"requests_per_minute": 1, "burst": 1},
                b: {"requests_per_minute": 6000, "burst": 600},
            }));
            let err = validate_route_rate_limits(&c)
                .expect_err("duplicate normalized route must be refused")
                .to_string();
            assert!(
                err.contains("openai") && err.contains("more than once"),
                "{err}"
            );
            assert!(!err.contains("  "), "no embedded space runs: {err}");
        }
    }

    #[test]
    fn rate_limit_error_messages_have_no_embedded_space_runs() {
        let rpm = rl_config(serde_json::json!({"openai": {"requests_per_minute": 0, "burst": 1}}));
        let burst =
            rl_config(serde_json::json!({"openai": {"requests_per_minute": 1, "burst": 0}}));
        for c in [rpm, burst] {
            let err = validate_route_rate_limits(&c).expect_err("bad").to_string();
            assert!(!err.contains("  "), "no embedded space runs: {err}");
            assert!(err.contains("must be in 1.."), "{err}");
        }
    }

    #[test]
    fn rate_limits_key_matches_normalized_route_prefix() {
        let c = rl_config(serde_json::json!({"/openai/": {"requests_per_minute": 10, "burst": 1}}));
        assert!(validate_route_rate_limits(&c).is_ok());
    }
}
