//! Network host filtering for proxy-level domain matching.
//!
//! This module provides application-layer host filtering that complements
//! the OS-level port restrictions from [`CapabilitySet`](crate::CapabilitySet).
//! The proxy uses [`HostFilter`] to decide whether to allow or deny CONNECT
//! requests based on hostname allowlists and a cloud metadata deny list.
//!
//! # Security Properties
//!
//! - **Cloud metadata endpoints are hardcoded and non-overridable**: Instance
//!   metadata services (169.254.169.254, metadata.google.internal, etc.) are
//!   always denied regardless of allowlist configuration.
//! - **Link-local IP protection**: Resolved IPs in the link-local range
//!   (169.254.0.0/16, fe80::/10) are always denied to prevent DNS rebinding
//!   attacks targeting cloud metadata services.
//! - **Wildcard subdomain matching**: `*.googleapis.com` matches
//!   `storage.googleapis.com` but not `googleapis.com` itself.

use crate::error::NonoError;
use std::net::IpAddr;

/// Result of a host filter check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilterResult {
    /// Host is allowed by the allowlist
    Allow,
    /// Host is denied because a specific hostname is in the deny list
    DenyHost {
        /// The hostname that was denied
        host: String,
    },
    /// Host is denied because a resolved IP is in the link-local range
    DenyLinkLocal {
        /// The resolved IP that matched the link-local range
        ip: IpAddr,
    },
    /// Host is not in the allowlist (default deny)
    DenyNotAllowed {
        /// The hostname that was not found in any allowlist
        host: String,
    },
    /// Host could not be normalized (invalid IDNA, control character, empty
    /// label, ...). Never matched, never resolved (Phase 122 D-05).
    DenyMalformed {
        /// Stable class label only; never the raw host.
        class: &'static str,
    },
    /// An allowed name could not be resolved (lookup error or zero addresses)
    /// on a direct-resolution path (Phase 122 D-09). Fail secure.
    DenyResolutionFailed {
        /// Canonical name that failed to resolve.
        host: String,
    },
}

impl FilterResult {
    /// Whether the result is an allow decision
    #[must_use]
    pub fn is_allowed(&self) -> bool {
        matches!(self, FilterResult::Allow)
    }

    /// A human-readable reason for the decision
    #[must_use]
    pub fn reason(&self) -> String {
        match self {
            FilterResult::Allow => "allowed by host filter".to_string(),
            FilterResult::DenyHost { host } => {
                format!("host {} is in the deny list", host)
            }
            FilterResult::DenyLinkLocal { ip } => {
                format!(
                    "resolved IP {} is in the link-local range (cloud metadata protection)",
                    ip
                )
            }
            FilterResult::DenyNotAllowed { host } => {
                format!("host {} is not in the allowlist", host)
            }
            FilterResult::DenyMalformed { class } => {
                format!("host rejected: not a valid hostname ({})", class)
            }
            FilterResult::DenyResolutionFailed { host } => {
                format!("host {} denied: resolution failed", host)
            }
        }
    }
}

/// Check if an IP address is in the link-local range.
///
/// Link-local addresses are used by cloud metadata services (169.254.169.254)
/// and must be blocked to prevent DNS rebinding SSRF attacks.
///
/// - IPv4: 169.254.0.0/16
/// - IPv6: fe80::/10
/// - IPv4-mapped IPv6: ::ffff:169.254.x.x (prevents bypass via AAAA records)
fn is_link_local(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.octets()[0] == 169 && v4.octets()[1] == 254,
        IpAddr::V6(v6) => {
            if (v6.segments()[0] & 0xffc0) == 0xfe80 {
                return true;
            }
            // Check IPv4-mapped IPv6 (::ffff:x.x.x.x) to prevent bypass
            // via attacker-controlled AAAA records pointing to link-local IPs
            if let Some(v4) = v6.to_ipv4_mapped() {
                return v4.octets()[0] == 169 && v4.octets()[1] == 254;
            }
            false
        }
    }
}

/// Hosts that are always denied regardless of allowlist configuration.
/// These are cloud metadata endpoints commonly targeted for SSRF attacks.
///
/// Single source of truth (Phase 122 D-07): the union of the core deny list
/// and the former proxy-private list (now removed).
pub const CLOUD_METADATA_HOSTS: &[&str] = &[
    "169.254.169.254",
    "fd00:ec2::254",
    "metadata.google.internal",
    "metadata.azure.internal",
];

/// A hostname after normalization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NormalizedHost {
    /// A canonical ASCII (punycode) lowercase domain name, no trailing dot.
    Domain(String),
    /// An IP literal (including numeric IPv4 forms such as `0xa9fea9fe`).
    Ip(IpAddr),
}

/// Why a host could not be normalized. The label never echoes the input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostClass {
    /// Empty input.
    Empty,
    /// Control or whitespace character present.
    ControlChar,
    /// Empty DNS label (leading dot, `..`, extra trailing dot).
    EmptyLabel,
    /// Invalid IDNA / punycode.
    InvalidIdna,
    /// Name longer than the DNS maximum.
    TooLong,
    /// Otherwise malformed (bad IPv6 literal, forbidden code point).
    Malformed,
}

impl HostClass {
    /// Stable class label, safe to log.
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            HostClass::Empty => "empty",
            HostClass::ControlChar => "control-character",
            HostClass::EmptyLabel => "empty-label",
            HostClass::InvalidIdna => "invalid-idna",
            HostClass::TooLong => "too-long",
            HostClass::Malformed => "malformed",
        }
    }
}

/// Maximum DNS name length in bytes (without the trailing dot).
const MAX_HOST_LEN: usize = 253;

/// Normalize a raw hostname into its single canonical form (Phase 122 D-07).
///
/// Every consumer (core `HostFilter`, the proxy filter, `no_proxy`
/// validation) must agree on what a name is, so matching, deny decisions and
/// DNS resolution all use the value returned here. Order of checks:
///
/// 1. Reject empty input, control characters and whitespace (NUL passes plain
///    IDNA, so this is mandatory).
/// 2. `[...]` is parsed as an IPv6 literal.
/// 3. UTS-46 `to_ascii` with the URL forbidden-code-point list: case folding,
///    fullwidth/ideographic dots, ignored soft hyphen, punycode.
/// 4. Exactly ONE trailing dot is stripped (after IDNA); empty labels are
///    rejected.
/// 5. `url::Host::parse` resolves numeric IPv4 spellings (`0xa9fea9fe`,
///    `2852039166`, `169.254.169.254.`).
/// 6. Length cap.
///
/// IP results are canonicalized: an IPv4-mapped IPv6 literal
/// (`[::ffff:10.0.0.5]`) collapses to the IPv4 address, so deny, allow and
/// metadata matching see one form for both spellings (D-08).
///
/// # Errors
///
/// Returns the [`HostClass`] describing why the host is un-normalizable. The
/// caller must deny such a host (D-05): never match it, never resolve it.
pub fn normalize_host(raw: &str) -> Result<NormalizedHost, HostClass> {
    if raw.is_empty() {
        return Err(HostClass::Empty);
    }
    if raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(HostClass::ControlChar);
    }
    // Cheap pre-cap so oversized input never reaches the IDNA machinery.
    if raw.len() > MAX_HOST_LEN.saturating_mul(4) {
        return Err(HostClass::TooLong);
    }

    if let Some(inner) = raw.strip_prefix('[') {
        let inner = inner.strip_suffix(']').ok_or(HostClass::Malformed)?;
        return inner
            .parse::<std::net::Ipv6Addr>()
            .map(|v6| NormalizedHost::Ip(canonical_ip(&IpAddr::V6(v6))))
            .map_err(|_| HostClass::Malformed);
    }

    let ascii = idna::uts46::Uts46::new()
        .to_ascii(
            raw.as_bytes(),
            idna::uts46::AsciiDenyList::URL,
            idna::uts46::Hyphens::Allow,
            idna::uts46::DnsLength::Ignore,
        )
        .map_err(|_| HostClass::InvalidIdna)?;

    let canon = ascii.strip_suffix('.').unwrap_or(&ascii);
    if canon.is_empty() || canon.starts_with('.') || canon.ends_with('.') || canon.contains("..") {
        return Err(HostClass::EmptyLabel);
    }

    match url::Host::parse(canon) {
        Ok(url::Host::Ipv4(v4)) => Ok(NormalizedHost::Ip(IpAddr::V4(v4))),
        Ok(url::Host::Ipv6(v6)) => Ok(NormalizedHost::Ip(canonical_ip(&IpAddr::V6(v6)))),
        Ok(url::Host::Domain(_)) => {
            if canon.len() > MAX_HOST_LEN {
                return Err(HostClass::TooLong);
            }
            Ok(NormalizedHost::Domain(canon.to_ascii_lowercase()))
        }
        Err(_) => Err(HostClass::Malformed),
    }
}

impl NormalizedHost {
    /// The canonical string form used for matching and forwarding.
    #[must_use]
    pub fn canonical(&self) -> String {
        match self {
            NormalizedHost::Domain(d) => d.clone(),
            NormalizedHost::Ip(ip) => ip.to_string(),
        }
    }
}

/// Canonical IP for comparison: IPv4-mapped IPv6 collapses to IPv4.
fn canonical_ip(ip: &IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(*ip, IpAddr::V4),
        IpAddr::V4(_) => *ip,
    }
}

/// Whether a normalized host is a cloud metadata endpoint.
fn is_metadata_host(host: &NormalizedHost) -> bool {
    CLOUD_METADATA_HOSTS.iter().any(|entry| match host {
        NormalizedHost::Ip(ip) => entry
            .parse::<IpAddr>()
            .is_ok_and(|e| canonical_ip(&e) == canonical_ip(ip)),
        NormalizedHost::Domain(d) => d == entry,
    })
}

/// Whether an IP is a cloud metadata address. IPv4-mapped IPv6 spellings
/// are collapsed first, so `::ffff:169.254.169.254` is a metadata address.
#[must_use]
pub fn is_cloud_metadata_ip(ip: &IpAddr) -> bool {
    let ip = canonical_ip(ip);
    CLOUD_METADATA_HOSTS
        .iter()
        .filter_map(|entry| entry.parse::<IpAddr>().ok())
        .any(|e| canonical_ip(&e) == ip)
}

/// Host part of a configured allow or deny entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostPattern {
    /// Bare `*` (allow lists only).
    Any,
    /// Exact canonical host (IPv6 stored without brackets).
    Exact(String),
    /// Wildcard suffix stored with the leading dot (`.example.com`).
    Suffix(String),
}

/// A parsed deny entry: host pattern plus an optional port scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DenyEntry {
    /// Host part.
    pub pattern: HostPattern,
    /// `None` blocks every port.
    pub port: Option<u16>,
}

fn entry_error(entry: &str, reason: &str) -> NonoError {
    NonoError::ConfigParse(format!("invalid host entry {entry:?}: {reason}"))
}

/// Split `host`, `host:port`, `[v6]` and `[v6]:port` into host and port text.
fn split_host_port(entry: &str) -> std::result::Result<(&str, Option<&str>), &'static str> {
    if entry.starts_with('[') {
        let close = entry.find(']').ok_or("unterminated IPv6 bracket")?;
        let split_at = close.saturating_add(1);
        let host = entry.get(..split_at).ok_or("malformed IPv6 literal")?;
        let after = entry.get(split_at..).ok_or("malformed IPv6 literal")?;
        if after.is_empty() {
            return Ok((host, None));
        }
        return match after.strip_prefix(':') {
            Some(port) => Ok((host, Some(port))),
            None => Err("unexpected text after IPv6 literal"),
        };
    }
    match entry.matches(':').count() {
        0 => Ok((entry, None)),
        1 => match entry.split_once(':') {
            Some((host, port)) => Ok((host, Some(port))),
            None => Ok((entry, None)),
        },
        _ => Err("IPv6 literals must be bracketed"),
    }
}

/// Parse a port: digits only, 1..=65535. Ranges are not supported (D-11).
fn parse_port(port: &str) -> std::result::Result<u16, &'static str> {
    if port.is_empty() {
        return Err("empty port");
    }
    if !port.bytes().all(|b| b.is_ascii_digit()) {
        return Err(if port.contains('-') {
            "port ranges are not supported"
        } else {
            "port is not a number"
        });
    }
    match port.parse::<u16>() {
        Ok(0) => Err("port 0 is not valid"),
        Ok(p) => Ok(p),
        Err(_) => Err("port out of range"),
    }
}

/// Shared host-part grammar for allow and deny entries (D-07: the host is
/// normalized with [`normalize_host`]). Wildcards are handled here: only the
/// `*.domain` form (and bare `*` when `allow_any`) is valid.
fn parse_host_pattern(
    host: &str,
    allow_any: bool,
) -> std::result::Result<HostPattern, &'static str> {
    if host == "*" {
        return if allow_any {
            Ok(HostPattern::Any)
        } else {
            Err("bare * is not valid in a deny list")
        };
    }
    if let Some(rest) = host.strip_prefix("*.") {
        if rest.contains('*') {
            return Err("wildcard is only valid as a leading *. label");
        }
        return match normalize_host(rest) {
            Ok(NormalizedHost::Domain(d)) => Ok(HostPattern::Suffix(format!(".{d}"))),
            Ok(NormalizedHost::Ip(_)) => Err("wildcard on an IP address is not valid"),
            Err(class) => Err(class.as_str()),
        };
    }
    if host.contains('*') {
        return Err("wildcard must be written *.domain");
    }
    match normalize_host(host) {
        Ok(n) => Ok(HostPattern::Exact(n.canonical())),
        Err(class) => Err(class.as_str()),
    }
}

/// Parse an allow-list entry: bare host, `*.domain`, `[v6]` or bare `*`.
///
/// A `:port` suffix is a fatal error (D-12): a port-scoped allow is not
/// supported and must never be silently treated as the bare host.
///
/// # Errors
///
/// Returns `NonoError::ConfigParse` naming the entry when it is malformed or
/// carries a port.
pub fn parse_allow_entry(entry: &str) -> crate::error::Result<HostPattern> {
    let (host, port) = split_host_port(entry).map_err(|r| entry_error(entry, r))?;
    if port.is_some() {
        return Err(entry_error(
            entry,
            "host:port is not allowed in an allow list; use the bare host \
             (port-scoped allow is not supported)",
        ));
    }
    parse_host_pattern(host, true).map_err(|r| entry_error(entry, r))
}

/// Whether an allow-list entry means "every host".
///
/// This is the single classification rule for the agent-session refusal of an
/// allow-all filter. It is decided over the PARSED [`HostPattern`] (true exactly
/// when [`parse_allow_entry`] yields [`HostPattern::Any`]), never by comparing
/// the string with `*`, so a future grammar change cannot reopen the hole. Both
/// mirrors call it: `nono-cli` `profile::agent::validate_inject_allowlist` and
/// `nono_proxy::session_route::validate_session_allowlist`.
///
/// # Errors
///
/// Returns the parse error for a malformed entry. Callers must treat that as a
/// refusal (fail closed), never as "not allow-all".
pub fn allow_entry_is_allow_all(entry: &str) -> crate::error::Result<bool> {
    Ok(matches!(parse_allow_entry(entry)?, HostPattern::Any))
}

/// Parse a deny-list entry: bare host, `*.domain`, `[v6]`, each with an
/// optional `:port` (u16, 1..=65535; no ranges).
///
/// # Errors
///
/// Returns `NonoError::ConfigParse` naming the entry when it is malformed.
pub fn parse_deny_entry(entry: &str) -> crate::error::Result<DenyEntry> {
    let (host, port) = split_host_port(entry).map_err(|r| entry_error(entry, r))?;
    let port = match port {
        Some(p) => Some(parse_port(p).map_err(|r| entry_error(entry, r))?),
        None => None,
    };
    let pattern = parse_host_pattern(host, false).map_err(|r| entry_error(entry, r))?;
    Ok(DenyEntry { pattern, port })
}

/// A filter for host-based network access control.
///
/// Supports exact domain match and wildcard subdomains (`*.googleapis.com`).
///
/// Cloud metadata endpoints are always denied and cannot be overridden.
/// The allowlist determines which hosts are permitted; everything else
/// is denied by default.
#[derive(Debug, Clone)]
pub struct HostFilter {
    /// Allowed exact hosts (canonical)
    allowed_hosts: Vec<String>,
    /// Allowed wildcard suffixes (e.g., ".googleapis.com", canonical)
    allowed_suffixes: Vec<String>,
    /// Hostnames denied on every port (caller-supplied bare entries)
    deny_hosts: Vec<String>,
    /// Wildcard deny suffixes (e.g. ".ads.example.com") on every port.
    /// Evaluated before the allowlist: deny always wins (ADR-108).
    deny_suffixes: Vec<String>,
    /// Exact hosts denied on one port only (`host:port`, `[v6]:port`).
    deny_host_ports: Vec<(String, u16)>,
    /// Wildcard suffixes denied on one port only (`*.domain:port`).
    deny_suffix_ports: Vec<(String, u16)>,
    /// When true, an empty allowlist denies instead of allowing.
    strict: bool,
}

impl HostFilter {
    /// Create a host filter from the given allowed hosts.
    ///
    /// Cloud metadata endpoints are automatically denied and cannot be removed.
    /// `*.domain` entries are wildcard subdomain patterns; all others are exact
    /// matches on the normalized host.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first malformed entry (empty label,
    /// `*evil.com` without the dot, bad IDNA, control character) or any
    /// `host:port` entry (Phase 122 D-06, D-12). Never silently drops an entry.
    pub fn try_new(allowed_hosts: &[String]) -> crate::error::Result<Self> {
        let mut exact = Vec::new();
        let mut suffixes = Vec::new();

        for host in allowed_hosts {
            match parse_allow_entry(host)? {
                // Bare `*` keeps its historical meaning: every host matches.
                HostPattern::Any => suffixes.push(String::new()),
                HostPattern::Exact(e) => exact.push(e),
                HostPattern::Suffix(s) => suffixes.push(s),
            }
        }

        Ok(Self {
            allowed_hosts: exact,
            allowed_suffixes: suffixes,
            deny_hosts: Vec::new(),
            deny_suffixes: Vec::new(),
            deny_host_ports: Vec::new(),
            deny_suffix_ports: Vec::new(),
            strict: false,
        })
    }

    /// Create a strict host filter: empty allowlist denies everything.
    ///
    /// # Errors
    ///
    /// Same as [`HostFilter::try_new`].
    pub fn try_new_strict(allowed_hosts: &[String]) -> crate::error::Result<Self> {
        let mut filter = Self::try_new(allowed_hosts)?;
        filter.strict = true;
        Ok(filter)
    }

    /// Create a host filter that allows everything (no filtering).
    ///
    /// Cloud metadata endpoints are still blocked.
    #[must_use]
    pub fn allow_all() -> Self {
        Self {
            allowed_hosts: Vec::new(),
            allowed_suffixes: Vec::new(),
            deny_hosts: Vec::new(),
            deny_suffixes: Vec::new(),
            deny_host_ports: Vec::new(),
            deny_suffix_ports: Vec::new(),
            strict: false,
        }
    }

    /// Add caller-supplied deny entries, evaluated before the allowlist.
    /// Additive to the cloud-metadata list; never replaces it (ADR-108).
    ///
    /// Supported forms (D-11): `host`, `*.domain`, `[v6]`, each with an
    /// optional `:port`. A bare entry blocks every port; a `:port` entry
    /// blocks that port only. Any matching deny wins, including over a
    /// wildcard allow (D-13); there is no most-specific-wins rule.
    ///
    /// The library is policy-free (ADR-86): the decision of *when* to select a
    /// fail-closed filter for a deny-only configuration is CLI-side policy.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first malformed entry; a bad deny entry is
    /// never silently dropped (D-06).
    pub fn try_with_denied_hosts(mut self, denied: &[String]) -> crate::error::Result<Self> {
        for raw in denied {
            let entry = parse_deny_entry(raw)?;
            match (entry.pattern, entry.port) {
                (HostPattern::Exact(h), None) => self.deny_hosts.push(h),
                (HostPattern::Suffix(s), None) => self.deny_suffixes.push(s),
                (HostPattern::Exact(h), Some(p)) => self.deny_host_ports.push((h, p)),
                (HostPattern::Suffix(s), Some(p)) => self.deny_suffix_ports.push((s, p)),
                // parse_deny_entry never yields Any; fail closed regardless.
                (HostPattern::Any, _) => {
                    return Err(entry_error(raw, "bare * is not valid in a deny list"))
                }
            }
        }
        Ok(self)
    }

    /// Check a host against the filter.
    ///
    /// Composition of [`HostFilter::check_name`] (pre-DNS) and
    /// [`HostFilter::check_resolved`] (post-DNS). The CANONICAL host is
    /// passed forward, so the name that was matched is the name that was
    /// checked against the resolved addresses.
    ///
    /// `resolved_ips` should contain the DNS-resolved IP addresses for the host.
    /// The caller is responsible for performing DNS resolution before calling this
    /// method. This prevents DNS rebinding attacks: the proxy resolves once, checks
    /// the resolved IPs here, then connects to the same resolved IP.
    ///
    /// # Check Order
    ///
    /// 1. Normalize (un-normalizable host is denied)
    /// 2. Cloud metadata hosts, then deny hosts and deny suffixes — deny
    ///    always wins over allow, in every mode. This entry point has no port,
    ///    so a port-scoped deny that matches the host denies it (fail secure);
    ///    use [`HostFilter::check_name`] with `Some(port)` for port-precise
    ///    verdicts
    /// 3. Allowlist / strict default deny
    /// 4. Resolved IPs: link-local (169.254.0.0/16, fe80::/10) and metadata
    #[must_use]
    pub fn check_host(&self, host: &str, resolved_ips: &[IpAddr]) -> FilterResult {
        if let Some(denied) = self.check_name(host, None) {
            return denied;
        }
        // check_name succeeded, so normalization succeeded; forward the
        // canonical name. A failure here is unreachable, but fails closed.
        let canonical = match normalize_host(host) {
            Ok(n) => n.canonical(),
            Err(class) => {
                return FilterResult::DenyMalformed {
                    class: class.as_str(),
                }
            }
        };
        self.check_resolved(&canonical, resolved_ips)
    }

    /// Pre-DNS check: decides from the NAME alone, with no IPs and no I/O.
    ///
    /// Returns `Some(deny)` to refuse the request before any resolution, or
    /// `None` to proceed to DNS and then [`HostFilter::check_resolved`]. The
    /// deny list and the cloud metadata list apply in every mode, including
    /// allow-all (D-10). An un-normalizable host is denied with its class
    /// label only (D-05).
    ///
    /// `port` is the request port when known. Port-scoped deny entries
    /// (`host:port`) match a known, equal port. With `None` (port unknown)
    /// they fail secure: a port-scoped deny matching the host denies it on
    /// any port, so the port-less entry points can never skip a port deny.
    #[must_use]
    pub fn check_name(&self, host: &str, port: Option<u16>) -> Option<FilterResult> {
        let normalized = match normalize_host(host) {
            Ok(n) => n,
            Err(class) => {
                return Some(FilterResult::DenyMalformed {
                    class: class.as_str(),
                })
            }
        };
        let canonical = normalized.canonical();
        let deny = || {
            Some(FilterResult::DenyHost {
                host: canonical.clone(),
            })
        };

        // 1. Cloud metadata endpoints (non-overridable).
        if is_metadata_host(&normalized) {
            return deny();
        }

        // 2. Explicit deny hosts, then deny suffixes (deny wins over allow).
        if self.deny_hosts.contains(&canonical) {
            return deny();
        }
        for suffix in &self.deny_suffixes {
            if canonical.ends_with(suffix.as_str()) && canonical.len() > suffix.len() {
                return deny();
            }
        }

        // Port-scoped deny entries. With a known port they match only that
        // port. With an UNKNOWN port (`None`) they fail secure: a port-scoped
        // deny that matches the host denies it, because the caller cannot
        // prove the request avoids the denied port (WR-02).
        // Evaluated before the allowlist like every deny.
        let port_matches = |dp: u16| port.is_none_or(|p| p == dp);
        if self
            .deny_host_ports
            .iter()
            .any(|(h, dp)| port_matches(*dp) && *h == canonical)
        {
            return deny();
        }
        if self.deny_suffix_ports.iter().any(|(s, dp)| {
            port_matches(*dp) && canonical.ends_with(s.as_str()) && canonical.len() > s.len()
        }) {
            return deny();
        }

        // 3. Empty allowlist: deny when strict, proceed otherwise.
        if self.allowed_hosts.is_empty() && self.allowed_suffixes.is_empty() {
            if self.strict {
                return Some(FilterResult::DenyNotAllowed { host: canonical });
            }
            return None;
        }

        // 4. Exact host match.
        if self.allowed_hosts.contains(&canonical) {
            return None;
        }

        // 5. Wildcard subdomain match.
        for suffix in &self.allowed_suffixes {
            if canonical.ends_with(suffix.as_str()) && canonical.len() > suffix.len() {
                return None;
            }
        }

        // 6. Not in allowlist.
        Some(FilterResult::DenyNotAllowed { host: canonical })
    }

    /// Post-DNS check: refuses resolved addresses that are link-local
    /// (cloud metadata protection, DNS rebinding) or a metadata address.
    #[must_use]
    pub fn check_resolved(&self, host: &str, resolved_ips: &[IpAddr]) -> FilterResult {
        for ip in resolved_ips {
            if is_link_local(ip) {
                return FilterResult::DenyLinkLocal { ip: *ip };
            }
            if is_cloud_metadata_ip(ip) {
                return FilterResult::DenyHost {
                    host: host.to_string(),
                };
            }
        }
        FilterResult::Allow
    }

    /// Number of allowed hosts (exact + wildcard)
    #[must_use]
    pub fn allowed_count(&self) -> usize {
        self.allowed_hosts
            .len()
            .saturating_add(self.allowed_suffixes.len())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    fn public_ip() -> Vec<IpAddr> {
        vec![IpAddr::V4(Ipv4Addr::new(104, 18, 7, 96))]
    }

    #[test]
    fn test_exact_host_allowed() {
        let filter = HostFilter::try_new(&["api.openai.com".to_string()]).unwrap();
        let result = filter.check_host("api.openai.com", &public_ip());
        assert!(result.is_allowed());
    }

    #[test]
    fn test_exact_host_case_insensitive() {
        let filter = HostFilter::try_new(&["API.OpenAI.COM".to_string()]).unwrap();
        let result = filter.check_host("api.openai.com", &public_ip());
        assert!(result.is_allowed());
    }

    #[test]
    fn test_host_not_in_allowlist() {
        let filter = HostFilter::try_new(&["api.openai.com".to_string()]).unwrap();
        let result = filter.check_host("evil.com", &public_ip());
        assert!(!result.is_allowed());
        assert!(matches!(result, FilterResult::DenyNotAllowed { .. }));
    }

    #[test]
    fn test_wildcard_subdomain_match() {
        let filter = HostFilter::try_new(&["*.googleapis.com".to_string()]).unwrap();

        // Subdomain should match
        let result = filter.check_host("storage.googleapis.com", &public_ip());
        assert!(result.is_allowed());

        // Deep subdomain should match
        let result = filter.check_host("us-central1-aiplatform.googleapis.com", &public_ip());
        assert!(result.is_allowed());
    }

    #[test]
    fn test_wildcard_does_not_match_bare_domain() {
        let filter = HostFilter::try_new(&["*.googleapis.com".to_string()]).unwrap();

        // Bare domain should NOT match wildcard
        let result = filter.check_host("googleapis.com", &public_ip());
        assert!(!result.is_allowed());
    }

    #[test]
    fn test_deny_cloud_metadata_hostname() {
        let filter = HostFilter::try_new(&["169.254.169.254".to_string()]).unwrap();

        // Should be denied even if in allowlist
        let result = filter.check_host("169.254.169.254", &public_ip());
        assert!(!result.is_allowed());
        assert!(matches!(result, FilterResult::DenyHost { .. }));
    }

    #[test]
    fn test_deny_google_metadata() {
        let filter = HostFilter::try_new(&["metadata.google.internal".to_string()]).unwrap();
        let result = filter.check_host("metadata.google.internal", &public_ip());
        assert!(!result.is_allowed());
    }

    #[test]
    fn test_allow_all_mode() {
        // No allowlist = allow all (except deny list)
        let filter = HostFilter::allow_all();
        let result = filter.check_host("any-host.example.com", &public_ip());
        assert!(result.is_allowed());
    }

    #[test]
    fn test_allow_all_allows_private_networks() {
        let filter = HostFilter::allow_all();
        // RFC1918 addresses are allowed for enterprise use
        let private_ip = vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))];
        let result = filter.check_host("internal.corp.com", &private_ip);
        assert!(result.is_allowed());
    }

    #[test]
    fn test_allow_all_allows_192_168() {
        let filter = HostFilter::allow_all();
        let private_ip = vec![IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1))];
        let result = filter.check_host("nas.local", &private_ip);
        assert!(result.is_allowed());
    }

    #[test]
    fn test_deny_link_local_ipv4() {
        let filter = HostFilter::try_new(&["*.example.com".to_string()]).unwrap();
        let link_local = vec![IpAddr::V4(Ipv4Addr::new(169, 254, 1, 1))];
        let result = filter.check_host("api.example.com", &link_local);
        assert!(!result.is_allowed());
        assert!(matches!(result, FilterResult::DenyLinkLocal { .. }));
    }

    #[test]
    fn test_deny_link_local_ipv6() {
        let filter = HostFilter::try_new(&["*.example.com".to_string()]).unwrap();
        let link_local = vec![IpAddr::V6(Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1))];
        let result = filter.check_host("api.example.com", &link_local);
        assert!(!result.is_allowed());
        assert!(matches!(result, FilterResult::DenyLinkLocal { .. }));
    }

    #[test]
    fn test_deny_ipv4_mapped_ipv6_link_local() {
        // Attacker returns AAAA record ::ffff:169.254.169.254 to bypass IPv4 check
        let filter = HostFilter::try_new(&["attacker.com".to_string()]).unwrap();
        let mapped = vec![IpAddr::V6(Ipv6Addr::new(
            0, 0, 0, 0, 0, 0xffff, 0xa9fe, 0xa9fe,
        ))];
        let result = filter.check_host("attacker.com", &mapped);
        assert!(!result.is_allowed());
        assert!(matches!(result, FilterResult::DenyLinkLocal { .. }));
    }

    #[test]
    fn test_deny_ipv4_mapped_ipv6_other_link_local() {
        // Any link-local in mapped form must be caught
        let filter = HostFilter::allow_all();
        let mapped = vec![IpAddr::V6(Ipv6Addr::new(
            0, 0, 0, 0, 0, 0xffff, 0xa9fe, 0x0001,
        ))];
        let result = filter.check_host("evil.com", &mapped);
        assert!(!result.is_allowed());
    }

    #[test]
    fn test_ipv4_mapped_ipv6_non_link_local_allowed() {
        // ::ffff:104.18.7.96 is a public IP in mapped form — should be allowed
        let filter = HostFilter::allow_all();
        let mapped = vec![IpAddr::V6(Ipv6Addr::new(
            0, 0, 0, 0, 0, 0xffff, 0x6812, 0x0760,
        ))];
        let result = filter.check_host("example.com", &mapped);
        assert!(result.is_allowed());
    }

    #[test]
    fn test_dns_rebinding_to_metadata_ip() {
        // Attacker's domain resolves to cloud metadata IP — must be blocked
        let filter = HostFilter::try_new(&["attacker.com".to_string()]).unwrap();
        let metadata_ip = vec![IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254))];
        let result = filter.check_host("attacker.com", &metadata_ip);
        assert!(!result.is_allowed());
        assert!(matches!(result, FilterResult::DenyLinkLocal { .. }));
    }

    #[test]
    fn test_dns_rebinding_allow_all_blocked() {
        // Even in allow_all mode, link-local IPs are blocked
        let filter = HostFilter::allow_all();
        let metadata_ip = vec![IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254))];
        let result = filter.check_host("evil.com", &metadata_ip);
        assert!(!result.is_allowed());
    }

    #[test]
    fn test_empty_resolved_ips_skips_link_local_check() {
        let filter = HostFilter::try_new(&["api.openai.com".to_string()]).unwrap();
        // No resolved IPs = skip link-local check, just check hostname
        let result = filter.check_host("api.openai.com", &[]);
        assert!(result.is_allowed());
    }

    #[test]
    fn test_multiple_ips_any_link_local_denied() {
        let filter = HostFilter::try_new(&["multi.example.com".to_string()]).unwrap();
        // First IP is public, second is link-local
        let ips = vec![
            IpAddr::V4(Ipv4Addr::new(104, 18, 7, 96)),
            IpAddr::V4(Ipv4Addr::new(169, 254, 0, 1)),
        ];
        let result = filter.check_host("multi.example.com", &ips);
        assert!(!result.is_allowed());
    }

    #[test]
    fn test_allowed_count() {
        let filter = HostFilter::try_new(&[
            "api.openai.com".to_string(),
            "*.googleapis.com".to_string(),
            "github.com".to_string(),
        ])
        .unwrap();
        assert_eq!(filter.allowed_count(), 3);
    }

    #[test]
    fn test_filter_result_reason() {
        let allow = FilterResult::Allow;
        assert!(allow.reason().contains("allowed"));

        let deny = FilterResult::DenyNotAllowed {
            host: "evil.com".to_string(),
        };
        assert!(deny.reason().contains("evil.com"));

        let link_local = FilterResult::DenyLinkLocal {
            ip: IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
        };
        assert!(link_local.reason().contains("link-local"));
    }

    #[test]
    fn test_strict_filter_empty_allowlist_denies() {
        let filter = HostFilter::try_new_strict(&[]).unwrap();
        let result = filter.check_host("example.com", &public_ip());
        assert!(matches!(result, FilterResult::DenyNotAllowed { .. }));
    }

    #[test]
    fn test_strict_filter_respects_explicit_allowlist() {
        let filter = HostFilter::try_new_strict(&["api.openai.com".to_string()]).unwrap();
        let allowed = filter.check_host("api.openai.com", &public_ip());
        assert!(matches!(allowed, FilterResult::Allow));

        let denied = filter.check_host("evil.com", &public_ip());
        assert!(matches!(denied, FilterResult::DenyNotAllowed { .. }));
    }

    #[test]
    fn test_non_strict_empty_allowlist_allows() {
        let filter = HostFilter::try_new(&[]).unwrap();
        let result = filter.check_host("example.com", &public_ip());
        assert!(matches!(result, FilterResult::Allow));
    }

    // ========================================================================
    // #1374 deny_domain (ADR-108: adapt, deny-layer-only) — with_denied_hosts
    // ========================================================================

    #[test]
    fn test_user_deny_host_exact() {
        let filter = HostFilter::allow_all()
            .try_with_denied_hosts(&["evil.com".to_string()])
            .unwrap();
        let result = filter.check_host("evil.com", &public_ip());
        assert!(!result.is_allowed());
        assert!(matches!(result, FilterResult::DenyHost { .. }));
    }

    #[test]
    fn test_user_deny_host_does_not_affect_others() {
        let filter = HostFilter::allow_all()
            .try_with_denied_hosts(&["evil.com".to_string()])
            .unwrap();
        let result = filter.check_host("good.com", &public_ip());
        assert!(result.is_allowed());
    }

    #[test]
    fn test_user_deny_host_wildcard() {
        let filter = HostFilter::allow_all()
            .try_with_denied_hosts(&["*.ads.example.com".to_string()])
            .unwrap();

        let subdomain = filter.check_host("tracker.ads.example.com", &public_ip());
        assert!(!subdomain.is_allowed());
        assert!(matches!(subdomain, FilterResult::DenyHost { .. }));

        // Bare apex must NOT match the wildcard deny entry.
        let apex = filter.check_host("ads.example.com", &public_ip());
        assert!(
            apex.is_allowed(),
            "ads.example.com must NOT be denied by *.ads.example.com (bare apex)"
        );
    }

    #[test]
    fn test_user_deny_beats_allowlist() {
        // evil.com is both explicitly allowed AND explicitly denied — deny wins.
        let filter = HostFilter::try_new(&["evil.com".to_string()])
            .unwrap()
            .try_with_denied_hosts(&["evil.com".to_string()])
            .unwrap();
        let result = filter.check_host("evil.com", &public_ip());
        assert!(!result.is_allowed());
        assert!(matches!(result, FilterResult::DenyHost { .. }));
    }

    #[test]
    fn test_user_deny_case_insensitive() {
        let filter = HostFilter::allow_all()
            .try_with_denied_hosts(&["EVIL.COM".to_string()])
            .unwrap();
        let result = filter.check_host("evil.com", &public_ip());
        assert!(!result.is_allowed());
        assert!(matches!(result, FilterResult::DenyHost { .. }));
    }

    /// EGRESS-03 named contract: four-case DNS-component reject matrix.
    ///
    /// Codifies D-14: the leading-dot `ends_with` + `len >` form is component-safe.
    ///
    /// Allowlist: `["*.anthropic.com"]`
    ///
    /// | Host | Expected | Reason |
    /// |------|----------|--------|
    /// | `api.anthropic.com` | Allow | Subdomain match |
    /// | `anthropic.com` | Deny | Bare domain — wildcard must not match parent |
    /// | `evilanthropic.com` | Deny | No leading-dot boundary match |
    /// | `anthropic.com.evil.com` | Deny | Suffix-injection rejected |
    #[test]
    fn sc4_dns_component_matrix() {
        let f = HostFilter::try_new_strict(&["*.anthropic.com".to_string()]).unwrap();
        let ip = public_ip();

        // Case 1: legitimate subdomain — must be allowed
        assert!(
            f.check_host("api.anthropic.com", &ip).is_allowed(),
            "api.anthropic.com must be allowed by *.anthropic.com"
        );

        // Case 2: bare domain — wildcard MUST NOT match parent
        assert!(
            !f.check_host("anthropic.com", &ip).is_allowed(),
            "anthropic.com must NOT be allowed by *.anthropic.com (bare domain)"
        );

        // Case 3: no leading-dot boundary — evilanthropic.com must be rejected
        assert!(
            !f.check_host("evilanthropic.com", &ip).is_allowed(),
            "evilanthropic.com must NOT be allowed (no leading-dot boundary)"
        );

        // Case 4: suffix-injection — anthropic.com.evil.com must be rejected
        assert!(
            !f.check_host("anthropic.com.evil.com", &ip).is_allowed(),
            "anthropic.com.evil.com must NOT be allowed (suffix injection rejected)"
        );
    }

    // ========================================================================
    // Phase 122 NETH-01/02: shared host normalizer + pre/post-DNS split.
    // Every expected value below is a hand-written LITERAL.
    // ========================================================================

    struct DomRow {
        name: &'static str,
        input: &'static str,
        expect: NormalizedHost,
    }

    fn dom(s: &str) -> NormalizedHost {
        NormalizedHost::Domain(s.to_string())
    }

    fn v4(a: u8, b: u8, c: u8, d: u8) -> NormalizedHost {
        NormalizedHost::Ip(IpAddr::V4(Ipv4Addr::new(a, b, c, d)))
    }

    #[test]
    fn normalize_host_accept_corpus() {
        let rows = vec![
            DomRow {
                name: "mixed case + trailing dot",
                input: "Example.COM.",
                expect: dom("example.com"),
            },
            DomRow {
                name: "ideographic full stop",
                input: "EXAMPLE\u{3002}com",
                expect: dom("example.com"),
            },
            DomRow {
                name: "idn to punycode",
                input: "b\u{fc}cher.de",
                expect: dom("xn--bcher-kva.de"),
            },
            DomRow {
                name: "fullwidth dots",
                input: "metadata\u{ff0e}google\u{ff0e}internal",
                expect: dom("metadata.google.internal"),
            },
            DomRow {
                name: "soft hyphen ignored",
                input: "exam\u{ad}ple.com",
                expect: dom("example.com"),
            },
            DomRow {
                name: "underscore allowed",
                input: "a_b.example.com",
                expect: dom("a_b.example.com"),
            },
            DomRow {
                name: "hex ipv4",
                input: "0xa9fea9fe",
                expect: v4(169, 254, 169, 254),
            },
            DomRow {
                name: "decimal ipv4",
                input: "2852039166",
                expect: v4(169, 254, 169, 254),
            },
            DomRow {
                name: "ipv4 trailing dot",
                input: "169.254.169.254.",
                expect: v4(169, 254, 169, 254),
            },
            DomRow {
                name: "bracketed ipv6",
                input: "[::1]",
                expect: NormalizedHost::Ip(IpAddr::V6(Ipv6Addr::LOCALHOST)),
            },
        ];
        for row in rows {
            assert_eq!(
                normalize_host(row.input),
                Ok(row.expect),
                "row: {}",
                row.name
            );
        }
    }

    #[test]
    fn normalize_host_reject_corpus() {
        let long = format!(
            "{}.{}.{}.{}",
            "a".repeat(63),
            "b".repeat(63),
            "c".repeat(63),
            "d".repeat(63)
        );
        let rows: Vec<(&str, &str)> = vec![
            ("empty", ""),
            ("lone dot", "."),
            ("double dot", "a..b"),
            ("leading dot", ".a"),
            ("nul", "exa\0mple.com"),
            ("space", "ex ample.com"),
            ("tab", "ex\tample.com"),
            ("newline", "ex\nample.com"),
            ("del", "ex\u{7f}ample.com"),
            ("c1 next-line", "ex\u{85}ample.com"),
            ("nbsp", "ex\u{a0}ample.com"),
            ("ideographic space", "ex\u{3000}ample.com"),
            ("line separator", "ex\u{2028}ample.com"),
            ("percent", "ex%41mple.com"),
            ("bare xn--", "xn--"),
            ("bad punycode", "xn--zz"),
            ("port", "example.com:443"),
            ("two trailing dots", "example.com.."),
            ("too long", long.as_str()),
        ];
        for (name, input) in rows {
            assert!(
                normalize_host(input).is_err(),
                "row must be rejected: {}",
                name
            );
        }
    }

    /// The class label is part of the audit surface (D-05), so it is pinned.
    /// The explicit control/whitespace pre-check is defense in depth over the
    /// IDNA URL deny list; only the class label distinguishes it.
    #[test]
    fn normalize_host_reject_classes_are_literal() {
        let rows: Vec<(&str, &str, HostClass)> = vec![
            ("empty", "", HostClass::Empty),
            ("nul", "exa\0mple.com", HostClass::ControlChar),
            ("space", "ex ample.com", HostClass::ControlChar),
            ("tab", "ex\tample.com", HostClass::ControlChar),
            ("nbsp", "ex\u{a0}ample.com", HostClass::ControlChar),
            ("double dot", "a..b", HostClass::EmptyLabel),
            ("leading dot", ".a", HostClass::EmptyLabel),
            ("two trailing dots", "example.com..", HostClass::EmptyLabel),
            ("bad punycode", "xn--zz", HostClass::InvalidIdna),
            ("unterminated v6", "[::1", HostClass::Malformed),
            ("bad v6", "[zzz]", HostClass::Malformed),
        ];
        for (name, input, class) in rows {
            assert_eq!(normalize_host(input), Err(class), "row: {}", name);
        }
        let long = format!(
            "{}.{}.{}.{}",
            "a".repeat(63),
            "b".repeat(63),
            "c".repeat(63),
            "d".repeat(63)
        );
        assert_eq!(normalize_host(&long), Err(HostClass::TooLong));
        assert_eq!(HostClass::ControlChar.as_str(), "control-character");
    }

    #[test]
    fn normalize_host_literal_punycode_equals_idna_output() {
        assert_eq!(
            idna::domain_to_ascii("b\u{fc}cher.de").unwrap(),
            "xn--bcher-kva.de"
        );
    }

    #[test]
    fn metadata_hosts_const_contains_union() {
        for h in [
            "169.254.169.254",
            "fd00:ec2::254",
            "metadata.google.internal",
            "metadata.azure.internal",
        ] {
            assert!(CLOUD_METADATA_HOSTS.contains(&h), "missing {}", h);
        }
        assert_eq!(CLOUD_METADATA_HOSTS.len(), 4);
    }

    #[test]
    fn check_name_denies_every_metadata_variant_in_both_modes() {
        let variants = [
            "metadata.google.internal",
            "METADATA.Google.INTERNAL",
            "metadata.google.internal.",
            "metadata\u{ff0e}google\u{ff0e}internal",
            "metadata.goo\u{ad}gle.internal",
            "metadata.azure.internal.",
            "Metadata.Azure.Internal",
            "169.254.169.254",
            "169.254.169.254.",
            "0xa9fea9fe",
            "2852039166",
            "[fd00:ec2::254]",
        ];
        let filters = [
            HostFilter::allow_all(),
            HostFilter::try_new(&[
                "metadata.google.internal".to_string(),
                "*.internal".to_string(),
            ])
            .unwrap(),
            HostFilter::try_new_strict(&["metadata.azure.internal".to_string()]).unwrap(),
        ];
        for f in &filters {
            for v in variants {
                let r = f.check_name(v, None);
                assert!(
                    matches!(r, Some(FilterResult::DenyHost { .. })),
                    "variant {:?} must be DenyHost, got {:?}",
                    v,
                    r
                );
            }
        }
    }

    #[test]
    fn check_name_denies_every_explicit_deny_variant_in_both_modes() {
        let deny = vec![
            "evil.com".to_string(),
            "b\u{fc}cher.de".to_string(),
            "*.ads.example.com".to_string(),
        ];
        let variants = [
            "evil.com",
            "EVIL.com.",
            "evil\u{3002}com",
            "ev\u{ad}il.com",
            "xn--bcher-kva.de",
            "B\u{dc}CHER.de.",
            "t.ads.example.com.",
            "T.ADS.example.com",
        ];
        let filters = [
            HostFilter::allow_all()
                .try_with_denied_hosts(&deny)
                .unwrap(),
            HostFilter::try_new(&[
                "evil.com".to_string(),
                "*.example.com".to_string(),
                "xn--bcher-kva.de".to_string(),
            ])
            .unwrap()
            .try_with_denied_hosts(&deny)
            .unwrap(),
        ];
        for f in &filters {
            for v in variants {
                let r = f.check_name(v, None);
                assert!(
                    matches!(r, Some(FilterResult::DenyHost { .. })),
                    "variant {:?} must be DenyHost, got {:?}",
                    v,
                    r
                );
            }
        }
    }

    #[test]
    fn check_name_strict_and_allowlist_verdicts() {
        let strict = HostFilter::try_new_strict(&[]).unwrap();
        assert!(matches!(
            strict.check_name("example.com", None),
            Some(FilterResult::DenyNotAllowed { .. })
        ));

        let f = HostFilter::try_new(&[
            "api.example.com".to_string(),
            "*.googleapis.com".to_string(),
        ])
        .unwrap();
        assert_eq!(f.check_name("API.Example.COM.", None), None);
        assert_eq!(f.check_name("storage.GoogleAPIs.com.", None), None);
        assert!(matches!(
            f.check_name("evil.com", None),
            Some(FilterResult::DenyNotAllowed { .. })
        ));
        assert!(matches!(
            f.check_name("googleapis.com", None),
            Some(FilterResult::DenyNotAllowed { .. })
        ));
        assert_eq!(
            HostFilter::allow_all().check_name("anything.example.org", None),
            None
        );
    }

    #[test]
    fn check_name_unnormalizable_is_denied_with_class_only() {
        for f in [
            HostFilter::allow_all(),
            HostFilter::try_new(&["a.com".to_string()]).unwrap(),
            HostFilter::try_new_strict(&[]).unwrap(),
        ] {
            for bad in [
                "secret\0host.example",
                "xn--zz",
                "a..b",
                "",
                "example.com..",
            ] {
                let r = f.check_name(bad, None);
                match r {
                    Some(FilterResult::DenyMalformed { class }) => {
                        assert!(!class.is_empty());
                    }
                    other => panic!("{:?} must be DenyMalformed, got {:?}", bad, other),
                }
            }
            let r = f.check_name("secret\0host.example", None).unwrap();
            assert!(
                !r.reason().contains("secret"),
                "reason must not echo the host: {}",
                r.reason()
            );
            assert!(!r.is_allowed());
        }
    }

    #[test]
    fn check_resolved_denies_link_local_and_metadata_ips() {
        let f = HostFilter::allow_all();
        assert!(matches!(
            f.check_resolved(
                "x.example.com",
                &[IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254))]
            ),
            FilterResult::DenyLinkLocal { .. }
        ));
        let fd00: Ipv6Addr = "fd00:ec2::254".parse().unwrap();
        assert!(!f
            .check_resolved("x.example.com", &[IpAddr::V6(fd00)])
            .is_allowed());
        assert!(f.check_resolved("x.example.com", &public_ip()).is_allowed());
    }

    #[test]
    fn check_host_composes_name_then_resolved_on_canonical_host() {
        let f = HostFilter::try_new(&["api.example.com".to_string()]).unwrap();
        assert!(f.check_host("API.Example.COM.", &public_ip()).is_allowed());
        assert!(!f
            .check_host(
                "api.example.com",
                &[IpAddr::V4(Ipv4Addr::new(169, 254, 1, 1))]
            )
            .is_allowed());
        assert!(matches!(
            f.check_host("METADATA.google.internal.", &public_ip()),
            FilterResult::DenyHost { .. }
        ));
        assert!(matches!(
            HostFilter::allow_all().check_host("0xa9fea9fe", &public_ip()),
            FilterResult::DenyHost { .. }
        ));
    }

    // ========================================================================
    // Phase 122 CR-01: IPv4-mapped IPv6 collapses to IPv4 everywhere (D-08)
    // ========================================================================

    #[test]
    fn normalize_host_collapses_ipv4_mapped_ipv6() {
        for input in [
            "[::ffff:10.0.0.5]",
            "[::FFFF:a00:5]",
            "[0:0:0:0:0:ffff:10.0.0.5]",
        ] {
            assert_eq!(normalize_host(input), Ok(v4(10, 0, 0, 5)), "{input}");
            assert_eq!(normalize_host(input).unwrap().canonical(), "10.0.0.5");
        }
        // Non-mapped IPv6 is untouched.
        assert_eq!(
            normalize_host("[::1]"),
            Ok(NormalizedHost::Ip(IpAddr::V6(Ipv6Addr::LOCALHOST)))
        );
    }

    #[test]
    fn check_name_denies_ipv4_mapped_variant_of_denied_ip_in_all_modes() {
        let deny = s(&["10.0.0.5", "[::ffff:10.0.0.6]", "10.0.0.7:22"]);
        let filters = [
            HostFilter::allow_all()
                .try_with_denied_hosts(&deny)
                .unwrap(),
            HostFilter::try_new(&s(&["*"]))
                .unwrap()
                .try_with_denied_hosts(&deny)
                .unwrap(),
            HostFilter::try_new(&s(&["10.0.0.5", "10.0.0.6", "10.0.0.7"]))
                .unwrap()
                .try_with_denied_hosts(&deny)
                .unwrap(),
        ];
        for f in &filters {
            for (host, port) in [
                ("10.0.0.5", 443),
                ("[::ffff:10.0.0.5]", 443),
                ("[::ffff:a00:5]", 80),
                ("10.0.0.6", 443),
                ("[::ffff:10.0.0.6]", 443),
                ("[::ffff:10.0.0.7]", 22),
                ("10.0.0.7", 22),
            ] {
                assert!(
                    denies(f, host, Some(port)),
                    "{host}:{port} must be denied, got {:?}",
                    f.check_name(host, Some(port))
                );
            }
            // Port scoping is preserved for the mapped spelling.
            assert!(!denies(f, "[::ffff:10.0.0.7]", Some(80)));
        }
    }

    #[test]
    fn mapped_metadata_literal_is_denied_by_name_and_by_resolved_ip() {
        let mapped = "[::ffff:169.254.169.254]";
        for f in [
            HostFilter::allow_all(),
            HostFilter::try_new(&s(&["*"])).unwrap(),
            HostFilter::try_new_strict(&s(&["169.254.169.254"])).unwrap(),
        ] {
            assert!(matches!(
                f.check_name(mapped, Some(80)),
                Some(FilterResult::DenyHost { .. })
            ));
        }
        let m: Ipv6Addr = "::ffff:169.254.169.254".parse().unwrap();
        assert!(is_cloud_metadata_ip(&IpAddr::V6(m)));
        assert!(is_cloud_metadata_ip(&IpAddr::V4(Ipv4Addr::new(
            169, 254, 169, 254
        ))));
        assert!(!is_cloud_metadata_ip(&IpAddr::V4(Ipv4Addr::new(
            10, 0, 0, 1
        ))));
    }

    #[test]
    fn mapped_allow_entry_matches_plain_ipv4_request() {
        let f = HostFilter::try_new(&s(&["[::ffff:10.0.0.9]"])).unwrap();
        assert_eq!(f.check_name("10.0.0.9", Some(443)), None);
        assert_eq!(f.check_name("[::ffff:10.0.0.9]", Some(443)), None);
    }

    // ========================================================================
    // Phase 122 NETH-03: host:port deny, entry grammar, fatal load errors
    // ========================================================================

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_string()).collect()
    }

    fn denies(f: &HostFilter, host: &str, port: Option<u16>) -> bool {
        matches!(
            f.check_name(host, port),
            Some(FilterResult::DenyHost { .. })
        )
    }

    #[test]
    fn neth03_port_scoped_exact_deny_blocks_that_port_only() {
        let f = HostFilter::allow_all()
            .try_with_denied_hosts(&s(&["evil.com:443"]))
            .unwrap();
        assert!(denies(&f, "evil.com", Some(443)));
        assert!(!denies(&f, "evil.com", Some(80)));
        // WR-02: unknown port fails secure instead of skipping the deny.
        assert!(denies(&f, "evil.com", None));
        assert!(!denies(&f, "good.com", None));
    }

    #[test]
    fn wr02_port_less_composed_check_does_not_skip_port_scoped_denies() {
        let f = HostFilter::allow_all()
            .try_with_denied_hosts(&s(&["evil.com:443", "*.bad.com:8443"]))
            .unwrap();
        assert!(!f.check_host("evil.com", &public_ip()).is_allowed());
        assert!(!f.check_host("x.bad.com", &public_ip()).is_allowed());
        assert!(f.check_host("good.com", &public_ip()).is_allowed());
    }

    #[test]
    fn neth03_port_scoped_wildcard_deny_blocks_subdomains_on_that_port_only() {
        let f = HostFilter::allow_all()
            .try_with_denied_hosts(&s(&["*.evil.com:8443"]))
            .unwrap();
        assert!(denies(&f, "a.evil.com", Some(8443)));
        assert!(!denies(&f, "a.evil.com", Some(443)));
        assert!(!denies(&f, "evil.com", Some(8443)));
        assert!(denies(&f, "a.evil.com", None));
    }

    #[test]
    fn neth03_bracketed_ipv6_port_deny() {
        let f = HostFilter::allow_all()
            .try_with_denied_hosts(&s(&["[::1]:8080"]))
            .unwrap();
        assert!(denies(&f, "[::1]", Some(8080)));
        assert!(!denies(&f, "[::1]", Some(80)));
        let bare = HostFilter::allow_all()
            .try_with_denied_hosts(&s(&["[::1]"]))
            .unwrap();
        assert!(denies(&bare, "[::1]", Some(1)));
        assert!(denies(&bare, "[::1]", Some(65535)));
    }

    #[test]
    fn neth03_bare_deny_blocks_every_port() {
        let f = HostFilter::allow_all()
            .try_with_denied_hosts(&s(&["evil.com"]))
            .unwrap();
        for p in [Some(1), Some(80), Some(443), Some(65535), None] {
            assert!(denies(&f, "evil.com", p), "port {p:?}");
        }
    }

    #[test]
    fn neth03_port_deny_beats_wildcard_allow_and_allow_all() {
        let deny = s(&["api.good.com:443"]);
        let allow = HostFilter::try_new(&s(&["*.good.com"]))
            .unwrap()
            .try_with_denied_hosts(&deny)
            .unwrap();
        assert!(denies(&allow, "api.good.com", Some(443)));
        assert_eq!(allow.check_name("api.good.com", Some(80)), None);
        let all = HostFilter::allow_all()
            .try_with_denied_hosts(&deny)
            .unwrap();
        assert!(denies(&all, "api.good.com", Some(443)));
        assert_eq!(all.check_name("api.good.com", Some(80)), None);
    }

    #[test]
    fn neth03_deny_entry_rejections_are_fatal_and_name_the_entry() {
        for bad in [
            "evil.com:80-90",
            "evil.com:0",
            "evil.com:99999",
            "evil.com:",
            "[::1]:abc",
            "[::1",
            "*evil.com",
            "*",
            "a..b",
            "bad\0host",
            "evil.com:8o",
        ] {
            let r = HostFilter::allow_all().try_with_denied_hosts(&s(&[bad]));
            let err = match r {
                Ok(_) => panic!("deny entry {bad:?} must be rejected"),
                Err(e) => e.to_string(),
            };
            assert!(
                err.contains(&bad.escape_debug().to_string()) || err.contains(bad),
                "error must name the entry {bad:?}: {err}"
            );
        }
        // Valid forms.
        for ok in [
            "evil.com",
            "evil.com:443",
            "*.evil.com",
            "*.evil.com:1",
            "[::1]",
            "[::1]:65535",
        ] {
            assert!(
                HostFilter::allow_all()
                    .try_with_denied_hosts(&s(&[ok]))
                    .is_ok(),
                "{ok}"
            );
        }
    }

    #[test]
    fn neth03_allow_host_port_is_fatal_with_fix_text() {
        for ctor in [HostFilter::try_new, HostFilter::try_new_strict] {
            let err = match ctor(&s(&["api.good.com:443"])) {
                Ok(_) => panic!("host:port allow entry must be rejected"),
                Err(e) => e.to_string(),
            };
            assert!(err.contains("api.good.com:443"), "{err}");
            assert!(err.contains("bare host"), "{err}");
            assert!(err.contains("port-scoped allow is not supported"), "{err}");
        }
        assert!(HostFilter::try_new(&s(&["[::1]:443"])).is_err());
    }

    /// Characterization (Phase 123 D-14 / D-03): the hostname half of #1692 is
    /// declined. The Phase 122 grammar only accepts a leading `*.` label, so
    /// mid-label and multi-wildcard hostname globs must stay fatal.
    #[test]
    fn hostname_midlabel_and_multi_wildcard_globs_stay_fatal() {
        for bad in ["a*b.example.com", "*.*.example.com", "api.*.example.com"] {
            assert!(HostFilter::try_new(&s(&[bad])).is_err(), "allow {bad:?}");
            assert!(
                HostFilter::try_new_strict(&s(&[bad])).is_err(),
                "allow {bad:?}"
            );
            assert!(parse_deny_entry(bad).is_err(), "deny {bad:?}");
        }
    }

    #[test]
    fn allow_all_classify_table() {
        for entry in ["*"] {
            assert!(
                matches!(allow_entry_is_allow_all(entry), Ok(true)),
                "{entry:?}"
            );
        }
        for entry in ["example.com", "*.example.com", "[::1]", "10.0.0.1"] {
            assert!(
                matches!(allow_entry_is_allow_all(entry), Ok(false)),
                "{entry:?}"
            );
        }
        // Malformed entries stay errors; they are never "not allow-all".
        for entry in ["*evil.com", "a:443", ""] {
            assert!(allow_entry_is_allow_all(entry).is_err(), "{entry:?}");
        }
    }

    #[test]
    fn neth03_malformed_allow_entries_are_fatal() {
        for bad in ["*evil.com", "a..b", "bad\0host", "", ".leading.com"] {
            assert!(HostFilter::try_new(&s(&[bad])).is_err(), "{bad:?}");
            assert!(HostFilter::try_new_strict(&s(&[bad])).is_err(), "{bad:?}");
        }
        assert!(HostFilter::try_new(&s(&["*"])).is_ok());
        assert!(HostFilter::try_new(&s(&["*.good.com"])).is_ok());
        assert!(HostFilter::try_new(&s(&["Good.COM."])).is_ok());
    }

    #[test]
    fn neth03_parse_allow_and_deny_agree_on_host_normalization() {
        // Host-part rejection must be identical for the allow and deny
        // grammar; they must also agree on the canonical host.
        for host in [
            "a..b",
            "bad\0host",
            "*evil.com",
            "xn--a",
            "exa mple.com",
            "good.com",
            "GOOD.com.",
            "*.good.com",
            "[::1]",
            "b\u{fc}cher.example",
        ] {
            let a = parse_allow_entry(host);
            let d = parse_deny_entry(host);
            assert_eq!(a.is_ok(), d.is_ok(), "allow/deny disagree on {host:?}");
            if let (Ok(a), Ok(d)) = (a, d) {
                assert_eq!(a, d.pattern, "canonical host differs for {host:?}");
            }
        }
        assert_eq!(
            parse_deny_entry("EVIL.com:443").unwrap(),
            DenyEntry {
                pattern: HostPattern::Exact("evil.com".to_string()),
                port: Some(443)
            }
        );
        assert_eq!(
            parse_deny_entry("*.Evil.com").unwrap(),
            DenyEntry {
                pattern: HostPattern::Suffix(".evil.com".to_string()),
                port: None
            }
        );
        assert!(parse_allow_entry("evil.com:443").is_err());
    }
}
