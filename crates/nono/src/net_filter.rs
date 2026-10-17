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
            .map(|v6| NormalizedHost::Ip(IpAddr::V6(v6)))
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
        Ok(url::Host::Ipv6(v6)) => Ok(NormalizedHost::Ip(IpAddr::V6(v6))),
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

/// Whether a resolved IP is a cloud metadata address.
fn is_metadata_ip(ip: &IpAddr) -> bool {
    let ip = canonical_ip(ip);
    CLOUD_METADATA_HOSTS
        .iter()
        .filter_map(|entry| entry.parse::<IpAddr>().ok())
        .any(|e| canonical_ip(&e) == ip)
}

/// Normalize a configured host entry; an entry that cannot be normalized is
/// kept lowercased so it can never match a normalized host (an allowlist
/// entry must not vanish, which would turn the list into allow-all).
fn normalize_entry(entry: &str) -> String {
    match normalize_host(entry) {
        Ok(n) => n.canonical(),
        Err(_) => entry.to_lowercase(),
    }
}

/// Normalize a configured entry that may start with `*`. `*.example.com`
/// becomes `.example.com`; other `*` forms keep the legacy lowercase handling
/// (reworked in plan 05).
fn normalize_pattern(entry: &str) -> (bool, String) {
    if let Some(rest) = entry.strip_prefix('*') {
        if let Some(domain) = rest.strip_prefix('.') {
            return (true, format!(".{}", normalize_entry(domain)));
        }
        return (true, rest.to_lowercase());
    }
    (false, normalize_entry(entry))
}

/// Host part of a configured allow or deny entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostPattern {
    /// Bare `*` (allow lists only).
    Any,
    /// Exact canonical host.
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

/// Parse an allow-list entry.
///
/// # Errors
///
/// Returns `NonoError::ConfigParse` for a malformed entry.
pub fn parse_allow_entry(entry: &str) -> crate::error::Result<HostPattern> {
    Ok(match normalize_pattern(entry) {
        (true, s) => HostPattern::Suffix(s),
        (false, e) => HostPattern::Exact(e),
    })
}

/// Parse a deny-list entry.
///
/// # Errors
///
/// Returns `NonoError::ConfigParse` for a malformed entry.
pub fn parse_deny_entry(entry: &str) -> crate::error::Result<DenyEntry> {
    Ok(DenyEntry {
        pattern: parse_allow_entry(entry)?,
        port: None,
    })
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
    /// Allowed exact hosts (lowercased)
    allowed_hosts: Vec<String>,
    /// Allowed wildcard suffixes (e.g., ".googleapis.com", lowercased)
    allowed_suffixes: Vec<String>,
    /// Hostnames that are always denied (cloud metadata + caller-supplied
    /// exact entries from `with_denied_hosts`)
    deny_hosts: Vec<String>,
    /// Caller-supplied wildcard deny suffixes (e.g. ".ads.example.com",
    /// lowercased) from `with_denied_hosts`. Evaluated before the
    /// allowlist — deny always wins over allow (ADR-108).
    deny_suffixes: Vec<String>,
    /// When true, an empty allowlist denies instead of allowing.
    strict: bool,
}

impl HostFilter {
    /// Create a new host filter with the given allowed hosts.
    ///
    /// Cloud metadata endpoints are automatically denied and cannot be removed.
    ///
    /// Hosts starting with `*.` are treated as wildcard subdomain patterns.
    /// All other entries are exact matches. Matching is case-insensitive.
    #[must_use]
    pub fn new(allowed_hosts: &[String]) -> Self {
        let mut exact = Vec::new();
        let mut suffixes = Vec::new();

        for host in allowed_hosts {
            // *.example.com -> .example.com (normalized like a request host)
            match normalize_pattern(host) {
                (true, suffix) => suffixes.push(suffix),
                (false, exact_host) => exact.push(exact_host),
            }
        }

        Self {
            allowed_hosts: exact,
            allowed_suffixes: suffixes,
            deny_hosts: Vec::new(),
            deny_suffixes: Vec::new(),
            strict: false,
        }
    }

    /// Create a strict host filter: empty allowlist denies everything.
    #[must_use]
    pub fn new_strict(allowed_hosts: &[String]) -> Self {
        let mut filter = Self::new(allowed_hosts);
        filter.strict = true;
        filter
    }

    /// Fallible constructor (see [`parse_allow_entry`]).
    ///
    /// # Errors
    ///
    /// Returns an error naming the first malformed entry.
    pub fn try_new(allowed_hosts: &[String]) -> crate::error::Result<Self> {
        Ok(Self::new(allowed_hosts))
    }

    /// Fallible strict constructor.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first malformed entry.
    pub fn try_new_strict(allowed_hosts: &[String]) -> crate::error::Result<Self> {
        Ok(Self::new_strict(allowed_hosts))
    }

    /// Fallible deny-list builder.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first malformed entry.
    pub fn try_with_denied_hosts(self, denied: &[String]) -> crate::error::Result<Self> {
        Ok(self.with_denied_hosts(denied))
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
            strict: false,
        }
    }

    /// Add caller-supplied deny entries to this filter, evaluated before the
    /// allowlist. Additive to the cloud-metadata `deny_hosts` population set
    /// at construction — never replaces it (ADR-108: adapt, deny-layer-only).
    ///
    /// Entries starting with `*` are treated as wildcard subdomain patterns
    /// (e.g. `*.ads.example.com` matches `tracker.ads.example.com` but not
    /// the bare apex `ads.example.com`). All other entries are exact
    /// hostname matches. Matching is case-insensitive.
    ///
    /// This mechanism is caller-supplied (no hardcoded policy), keeping the
    /// library policy-free per ADR-86; the decision of *when* to select a
    /// fail-closed filter for a deny-only configuration is CLI-side policy
    /// (see `nono-cli::network_policy::build_proxy_config`).
    #[must_use]
    pub fn with_denied_hosts(mut self, denied: &[String]) -> Self {
        for host in denied {
            match normalize_pattern(host) {
                (true, suffix) => self.deny_suffixes.push(suffix),
                (false, exact_host) => self.deny_hosts.push(exact_host),
            }
        }
        self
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
    ///    always wins over allow, in every mode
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
    #[must_use]
    pub fn check_name(&self, host: &str, _port: Option<u16>) -> Option<FilterResult> {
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
            if is_metadata_ip(ip) {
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
        let filter = HostFilter::new(&["api.openai.com".to_string()]);
        let result = filter.check_host("api.openai.com", &public_ip());
        assert!(result.is_allowed());
    }

    #[test]
    fn test_exact_host_case_insensitive() {
        let filter = HostFilter::new(&["API.OpenAI.COM".to_string()]);
        let result = filter.check_host("api.openai.com", &public_ip());
        assert!(result.is_allowed());
    }

    #[test]
    fn test_host_not_in_allowlist() {
        let filter = HostFilter::new(&["api.openai.com".to_string()]);
        let result = filter.check_host("evil.com", &public_ip());
        assert!(!result.is_allowed());
        assert!(matches!(result, FilterResult::DenyNotAllowed { .. }));
    }

    #[test]
    fn test_wildcard_subdomain_match() {
        let filter = HostFilter::new(&["*.googleapis.com".to_string()]);

        // Subdomain should match
        let result = filter.check_host("storage.googleapis.com", &public_ip());
        assert!(result.is_allowed());

        // Deep subdomain should match
        let result = filter.check_host("us-central1-aiplatform.googleapis.com", &public_ip());
        assert!(result.is_allowed());
    }

    #[test]
    fn test_wildcard_does_not_match_bare_domain() {
        let filter = HostFilter::new(&["*.googleapis.com".to_string()]);

        // Bare domain should NOT match wildcard
        let result = filter.check_host("googleapis.com", &public_ip());
        assert!(!result.is_allowed());
    }

    #[test]
    fn test_deny_cloud_metadata_hostname() {
        let filter = HostFilter::new(&["169.254.169.254".to_string()]);

        // Should be denied even if in allowlist
        let result = filter.check_host("169.254.169.254", &public_ip());
        assert!(!result.is_allowed());
        assert!(matches!(result, FilterResult::DenyHost { .. }));
    }

    #[test]
    fn test_deny_google_metadata() {
        let filter = HostFilter::new(&["metadata.google.internal".to_string()]);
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
        let filter = HostFilter::new(&["*.example.com".to_string()]);
        let link_local = vec![IpAddr::V4(Ipv4Addr::new(169, 254, 1, 1))];
        let result = filter.check_host("api.example.com", &link_local);
        assert!(!result.is_allowed());
        assert!(matches!(result, FilterResult::DenyLinkLocal { .. }));
    }

    #[test]
    fn test_deny_link_local_ipv6() {
        let filter = HostFilter::new(&["*.example.com".to_string()]);
        let link_local = vec![IpAddr::V6(Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1))];
        let result = filter.check_host("api.example.com", &link_local);
        assert!(!result.is_allowed());
        assert!(matches!(result, FilterResult::DenyLinkLocal { .. }));
    }

    #[test]
    fn test_deny_ipv4_mapped_ipv6_link_local() {
        // Attacker returns AAAA record ::ffff:169.254.169.254 to bypass IPv4 check
        let filter = HostFilter::new(&["attacker.com".to_string()]);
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
        let filter = HostFilter::new(&["attacker.com".to_string()]);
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
        let filter = HostFilter::new(&["api.openai.com".to_string()]);
        // No resolved IPs = skip link-local check, just check hostname
        let result = filter.check_host("api.openai.com", &[]);
        assert!(result.is_allowed());
    }

    #[test]
    fn test_multiple_ips_any_link_local_denied() {
        let filter = HostFilter::new(&["multi.example.com".to_string()]);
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
        let filter = HostFilter::new(&[
            "api.openai.com".to_string(),
            "*.googleapis.com".to_string(),
            "github.com".to_string(),
        ]);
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
        let filter = HostFilter::new_strict(&[]);
        let result = filter.check_host("example.com", &public_ip());
        assert!(matches!(result, FilterResult::DenyNotAllowed { .. }));
    }

    #[test]
    fn test_strict_filter_respects_explicit_allowlist() {
        let filter = HostFilter::new_strict(&["api.openai.com".to_string()]);
        let allowed = filter.check_host("api.openai.com", &public_ip());
        assert!(matches!(allowed, FilterResult::Allow));

        let denied = filter.check_host("evil.com", &public_ip());
        assert!(matches!(denied, FilterResult::DenyNotAllowed { .. }));
    }

    #[test]
    fn test_non_strict_empty_allowlist_allows() {
        let filter = HostFilter::new(&[]);
        let result = filter.check_host("example.com", &public_ip());
        assert!(matches!(result, FilterResult::Allow));
    }

    // ========================================================================
    // #1374 deny_domain (ADR-108: adapt, deny-layer-only) — with_denied_hosts
    // ========================================================================

    #[test]
    fn test_user_deny_host_exact() {
        let filter = HostFilter::allow_all().with_denied_hosts(&["evil.com".to_string()]);
        let result = filter.check_host("evil.com", &public_ip());
        assert!(!result.is_allowed());
        assert!(matches!(result, FilterResult::DenyHost { .. }));
    }

    #[test]
    fn test_user_deny_host_does_not_affect_others() {
        let filter = HostFilter::allow_all().with_denied_hosts(&["evil.com".to_string()]);
        let result = filter.check_host("good.com", &public_ip());
        assert!(result.is_allowed());
    }

    #[test]
    fn test_user_deny_host_wildcard() {
        let filter = HostFilter::allow_all().with_denied_hosts(&["*.ads.example.com".to_string()]);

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
        let filter =
            HostFilter::new(&["evil.com".to_string()]).with_denied_hosts(&["evil.com".to_string()]);
        let result = filter.check_host("evil.com", &public_ip());
        assert!(!result.is_allowed());
        assert!(matches!(result, FilterResult::DenyHost { .. }));
    }

    #[test]
    fn test_user_deny_case_insensitive() {
        let filter = HostFilter::allow_all().with_denied_hosts(&["EVIL.COM".to_string()]);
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
        let f = HostFilter::new_strict(&["*.anthropic.com".to_string()]);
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
            HostFilter::new(&[
                "metadata.google.internal".to_string(),
                "*.internal".to_string(),
            ]),
            HostFilter::new_strict(&["metadata.azure.internal".to_string()]),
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
            HostFilter::allow_all().with_denied_hosts(&deny),
            HostFilter::new(&[
                "evil.com".to_string(),
                "*.example.com".to_string(),
                "xn--bcher-kva.de".to_string(),
            ])
            .with_denied_hosts(&deny),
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
        let strict = HostFilter::new_strict(&[]);
        assert!(matches!(
            strict.check_name("example.com", None),
            Some(FilterResult::DenyNotAllowed { .. })
        ));

        let f = HostFilter::new(&[
            "api.example.com".to_string(),
            "*.googleapis.com".to_string(),
        ]);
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
            HostFilter::new(&["a.com".to_string()]),
            HostFilter::new_strict(&[]),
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
        let f = HostFilter::new(&["api.example.com".to_string()]);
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

    /// Plan 05 owns `*evil.com` (no dot) entries; this plan must not touch them.
    #[test]
    fn star_without_dot_entry_behaviour_unchanged_here() {
        let f = HostFilter::new(&["*evil.com".to_string()]);
        // Legacy suffix semantics: "evil.com" suffix, strictly longer host.
        assert_eq!(f.check_name("xevil.com", None), None);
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
        assert!(!denies(&f, "evil.com", None));
    }

    #[test]
    fn neth03_port_scoped_wildcard_deny_blocks_subdomains_on_that_port_only() {
        let f = HostFilter::allow_all()
            .try_with_denied_hosts(&s(&["*.evil.com:8443"]))
            .unwrap();
        assert!(denies(&f, "a.evil.com", Some(8443)));
        assert!(!denies(&f, "a.evil.com", Some(443)));
        assert!(!denies(&f, "evil.com", Some(8443)));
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
