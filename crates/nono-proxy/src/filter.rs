//! Async host filtering wrapping the library's [`HostFilter`](nono::HostFilter).
//!
//! Performs DNS resolution via `tokio::net::lookup_host()`, checks resolved
//! IPs against the link-local range (cloud metadata SSRF protection), and
//! validates the hostname against the cloud metadata deny list and allowlist.

use crate::config::{is_proxy_denied_metadata_ip, parse_host_ip_literal};
use crate::error::Result;
use nono::net_filter::{FilterResult, HostFilter};
use std::net::{IpAddr, SocketAddr};
use tracing::debug;

/// Result of a filter check including resolved socket addresses.
///
/// When the filter allows a host, `resolved_addrs` contains the DNS-resolved
/// addresses. Callers MUST connect to these addresses (not re-resolve the
/// hostname) to prevent DNS rebinding TOCTOU attacks.
pub struct CheckResult {
    /// The filter decision
    pub result: FilterResult,
    /// DNS-resolved addresses (empty if denied or DNS failed)
    pub resolved_addrs: Vec<SocketAddr>,
}

/// Async wrapper around `HostFilter` that performs DNS resolution.
#[derive(Debug, Clone)]
pub struct ProxyFilter {
    inner: HostFilter,
}

impl ProxyFilter {
    /// Create a new proxy filter with the given allowed hosts.
    #[must_use]
    pub fn new(allowed_hosts: &[String]) -> Self {
        Self {
            inner: HostFilter::new(allowed_hosts),
        }
    }

    /// Create a strict proxy filter: an empty allowlist denies every host.
    #[must_use]
    pub fn new_strict(allowed_hosts: &[String]) -> Self {
        Self {
            inner: HostFilter::new_strict(allowed_hosts),
        }
    }

    /// Create a filter that allows all hosts (except cloud metadata).
    #[must_use]
    pub fn allow_all() -> Self {
        Self {
            inner: HostFilter::allow_all(),
        }
    }

    /// Add caller-supplied deny entries to this filter, evaluated before the
    /// allowlist (ADR-108: adapt, deny-layer-only — never an allowlist
    /// substitute). No-ops when `denied` is empty. Chains to
    /// `HostFilter::with_denied_hosts`.
    #[must_use]
    pub fn with_denied_hosts(mut self, denied: &[String]) -> Self {
        if denied.is_empty() {
            return self;
        }
        self.inner = self.inner.with_denied_hosts(denied);
        self
    }

    /// Check a host against the filter with async DNS resolution.
    ///
    /// Resolves the hostname to IP addresses, then checks all resolved IPs
    /// against the link-local deny range (cloud metadata SSRF protection).
    /// If any resolved IP is link-local, the request is blocked.
    ///
    /// On success, returns both the filter result and the resolved socket
    /// addresses. Callers MUST use `resolved_addrs` to connect to the upstream
    /// instead of re-resolving the hostname, eliminating the DNS rebinding
    /// TOCTOU window.
    pub async fn check_host(&self, host: &str, port: u16) -> Result<CheckResult> {
        // Metadata-literal short-circuit: catches encodings (e.g. AWS IMDSv6
        // "fd00:ec2::254" in its various IPv6 representations) that the
        // link-local range check alone would miss, since fd00::/8 is a
        // Unique Local Address, not link-local. Checked before DNS so a
        // literal IP host is denied without a network round-trip.
        if let Some(result) = proxy_metadata_filter_result(host, &[]) {
            return Ok(CheckResult {
                result,
                resolved_addrs: Vec::new(),
            });
        }

        // Resolve DNS
        let addr_str = format!("{}:{}", host, port);
        let resolved: Vec<SocketAddr> = match tokio::net::lookup_host(&addr_str).await {
            Ok(addrs) => addrs.collect(),
            Err(e) => {
                debug!("DNS resolution failed for {}: {}", host, e);
                // If DNS fails, we still check the hostname against deny list
                // (cloud metadata hostnames don't need DNS resolution to be blocked)
                Vec::new()
            }
        };

        let resolved_ips: Vec<IpAddr> = resolved.iter().map(|a| a.ip()).collect();
        let result = proxy_metadata_filter_result(host, &resolved_ips)
            .unwrap_or_else(|| self.inner.check_host(host, &resolved_ips));

        // Only return resolved addrs on allow to prevent misuse
        let addrs = if result.is_allowed() {
            resolved
        } else {
            Vec::new()
        };

        Ok(CheckResult {
            result,
            resolved_addrs: addrs,
        })
    }

    /// Resolver-injectable form of [`ProxyFilter::check_host`] (test seam).
    pub(crate) async fn check_host_with_resolver<R, Fut>(
        &self,
        host: &str,
        port: u16,
        resolve: R,
    ) -> Result<CheckResult>
    where
        R: FnOnce(String) -> Fut,
        Fut: std::future::Future<Output = std::io::Result<Vec<SocketAddr>>>,
    {
        if let Some(result) = proxy_metadata_filter_result(host, &[]) {
            return Ok(CheckResult {
                result,
                resolved_addrs: Vec::new(),
            });
        }
        let addr_str = format!("{}:{}", host, port);
        let resolved: Vec<SocketAddr> = match resolve(addr_str).await {
            Ok(addrs) => addrs,
            Err(e) => {
                debug!("DNS resolution failed for {}: {}", host, e);
                Vec::new()
            }
        };
        let resolved_ips: Vec<IpAddr> = resolved.iter().map(|a| a.ip()).collect();
        let result = proxy_metadata_filter_result(host, &resolved_ips)
            .unwrap_or_else(|| self.inner.check_host(host, &resolved_ips));
        let addrs = if result.is_allowed() {
            resolved
        } else {
            Vec::new()
        };
        Ok(CheckResult {
            result,
            resolved_addrs: addrs,
        })
    }

    /// Name-only policy gate (no DNS, no resolution-failure deny). Used by the
    /// external enterprise-proxy path, where the upstream proxy resolves.
    pub fn check_name_only(&self, host: &str, _port: u16) -> Result<CheckResult> {
        Ok(CheckResult {
            result: self.check_host_with_ips(host, &[]),
            resolved_addrs: Vec::new(),
        })
    }

    /// Check a host with pre-resolved IPs (no DNS lookup).
    #[must_use]
    pub fn check_host_with_ips(&self, host: &str, resolved_ips: &[IpAddr]) -> FilterResult {
        proxy_metadata_filter_result(host, resolved_ips)
            .unwrap_or_else(|| self.inner.check_host(host, resolved_ips))
    }

    /// Number of allowed hosts configured.
    #[must_use]
    pub fn allowed_count(&self) -> usize {
        self.inner.allowed_count()
    }
}

/// Deny a request whose hostname (as an IP literal) or resolved IP matches
/// the `nono-proxy`-owned `ALWAYS_DENIED_HOSTS` list (config.rs), regardless
/// of any allowlist. This mirrors `HostFilter`'s own non-overridable
/// cloud-metadata deny list at the client-bypass boundary — 109-CONTEXT.md
/// D-06 requires no_proxy validation and proxy-time enforcement to agree on
/// what "always denied" means, so an entry rejected at no_proxy validation
/// time cannot be reached by a different code path here.
fn proxy_metadata_filter_result(host: &str, resolved_ips: &[IpAddr]) -> Option<FilterResult> {
    if parse_host_ip_literal(host).is_some_and(|ip| is_proxy_denied_metadata_ip(&ip))
        || resolved_ips.iter().any(is_proxy_denied_metadata_ip)
    {
        return Some(FilterResult::DenyHost {
            host: host.to_string(),
        });
    }
    None
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    #[test]
    fn test_proxy_filter_delegates_to_host_filter() {
        let filter = ProxyFilter::new(&["api.openai.com".to_string()]);
        let public_ip = vec![IpAddr::V4(Ipv4Addr::new(104, 18, 7, 96))];

        let result = filter.check_host_with_ips("api.openai.com", &public_ip);
        assert!(result.is_allowed());

        let result = filter.check_host_with_ips("evil.com", &public_ip);
        assert!(!result.is_allowed());
    }

    #[test]
    fn test_proxy_filter_allow_all() {
        let filter = ProxyFilter::allow_all();
        let public_ip = vec![IpAddr::V4(Ipv4Addr::new(104, 18, 7, 96))];
        let result = filter.check_host_with_ips("anything.com", &public_ip);
        assert!(result.is_allowed());
    }

    #[test]
    fn test_proxy_filter_allows_private_networks() {
        let filter = ProxyFilter::allow_all();
        let private_ip = vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))];
        let result = filter.check_host_with_ips("corp.internal", &private_ip);
        assert!(result.is_allowed());
    }

    #[test]
    fn test_proxy_filter_denies_link_local() {
        let filter = ProxyFilter::allow_all();
        let link_local = vec![IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254))];
        let result = filter.check_host_with_ips("evil.com", &link_local);
        assert!(!result.is_allowed());
    }

    // ========================================================================
    // #1374 deny_domain (ADR-108) — ProxyFilter::with_denied_hosts
    // ========================================================================

    #[test]
    fn test_proxy_filter_with_denied_hosts() {
        let filter = ProxyFilter::allow_all().with_denied_hosts(&["evil.com".to_string()]);
        let public_ip = vec![IpAddr::V4(Ipv4Addr::new(104, 18, 7, 96))];

        let result = filter.check_host_with_ips("evil.com", &public_ip);
        assert!(!result.is_allowed());

        let other = filter.check_host_with_ips("good.com", &public_ip);
        assert!(other.is_allowed());
    }

    #[test]
    fn test_proxy_filter_with_denied_hosts_wildcard() {
        let filter = ProxyFilter::allow_all().with_denied_hosts(&["*.ads.example.com".to_string()]);
        let public_ip = vec![IpAddr::V4(Ipv4Addr::new(104, 18, 7, 96))];

        let subdomain = filter.check_host_with_ips("tracker.ads.example.com", &public_ip);
        assert!(!subdomain.is_allowed());

        let apex = filter.check_host_with_ips("ads.example.com", &public_ip);
        assert!(
            apex.is_allowed(),
            "ads.example.com must NOT be denied by *.ads.example.com (bare apex)"
        );
    }

    // ========================================================================
    // #1415 (D-06) — metadata-literal deny short-circuit
    // ========================================================================

    #[test]
    fn test_proxy_filter_denies_aws_ipv6_metadata_literals() {
        let filter = ProxyFilter::allow_all();
        for host in [
            "fd00:ec2::254",
            "fd00:0ec2::254",
            "fd00:ec2:0:0:0:0:0:254",
            "[fd00:ec2::254]",
        ] {
            let result = filter.check_host_with_ips(host, &[]);
            assert!(
                !result.is_allowed(),
                "AWS IPv6 metadata literal {host:?} must be denied"
            );
        }
    }

    #[test]
    fn test_proxy_filter_denies_resolved_aws_ipv6_metadata_ip() {
        let filter = ProxyFilter::allow_all();
        let resolved = vec![IpAddr::V6(Ipv6Addr::new(
            0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254,
        ))];
        let result = filter.check_host_with_ips("allowed.example", &resolved);
        assert!(!result.is_allowed());
    }

    // ========================================================================
    // Phase 122 NETH-01 / D-05 / D-09 / D-10 / D-24: name verdict before DNS
    // ========================================================================

    use std::io;
    use std::sync::{Arc, Mutex};

    type Log = Arc<Mutex<Vec<String>>>;

    fn public_addr() -> SocketAddr {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::new(104, 18, 7, 96)), 443)
    }

    /// Run `check_host_with_resolver` with a recording resolver returning
    /// `answer`, and return the result plus every name the resolver saw.
    async fn run_with(
        filter: &ProxyFilter,
        host: &str,
        answer: io::Result<Vec<SocketAddr>>,
    ) -> (CheckResult, Vec<String>) {
        let log: Log = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&log);
        let result = filter
            .check_host_with_resolver(host, 443, move |name| {
                seen.lock().unwrap().push(name);
                std::future::ready(answer)
            })
            .await
            .unwrap();
        let calls = log.lock().unwrap().clone();
        (result, calls)
    }

    fn modes() -> Vec<(&'static str, ProxyFilter)> {
        vec![
            (
                "allow-all",
                ProxyFilter::allow_all().with_denied_hosts(&["evil.com".to_string()]),
            ),
            (
                "allowlist",
                ProxyFilter::new(&["*.good.com".to_string()])
                    .with_denied_hosts(&["evil.com".to_string()]),
            ),
        ]
    }

    #[tokio::test]
    async fn denied_and_unnormalizable_names_never_reach_the_resolver() {
        let hosts = [
            "evil.com",
            "EVIL.com.",
            "evil.com.",
            "EVIL.COM",
            "metadata.google.internal",
            "metadata.google.internal.",
            "METADATA.GOOGLE.INTERNAL",
            "metadata.azure.internal.",
            "169.254.169.254",
            "169.254.169.254.",
            "0xa9fea9fe",
            "2852039166",
            "[fd00:ec2::254]",
            "bad\0host",
            "a..b",
            "",
        ];
        for (mode, filter) in modes() {
            for host in hosts {
                let (res, calls) = run_with(&filter, host, Ok(vec![public_addr()])).await;
                assert!(
                    !res.result.is_allowed(),
                    "{mode}: {host:?} must be denied, got {:?}",
                    res.result
                );
                assert!(
                    calls.is_empty(),
                    "{mode}: {host:?} reached the resolver: {calls:?}"
                );
                assert!(res.resolved_addrs.is_empty());
            }
        }
    }

    #[tokio::test]
    async fn denied_punycode_variant_never_reaches_the_resolver() {
        for filter in [
            ProxyFilter::allow_all().with_denied_hosts(&["b\u{fc}cher.example".to_string()]),
            ProxyFilter::new(&["*.example".to_string()])
                .with_denied_hosts(&["xn--bcher-kva.example".to_string()]),
        ] {
            for host in ["xn--bcher-kva.example", "B\u{dc}CHER.example.", "bücher.example"] {
                let (res, calls) = run_with(&filter, host, Ok(vec![public_addr()])).await;
                assert!(!res.result.is_allowed(), "{host:?}: {:?}", res.result);
                assert!(calls.is_empty(), "{host:?} reached the resolver");
            }
        }
    }

    #[tokio::test]
    async fn disallowed_name_in_allowlist_mode_never_reaches_the_resolver() {
        let filter = ProxyFilter::new(&["*.good.com".to_string()]);
        let (res, calls) = run_with(&filter, "other.com", Ok(vec![public_addr()])).await;
        assert!(!res.result.is_allowed());
        assert!(calls.is_empty());
    }

    #[tokio::test]
    async fn allowed_name_resolves_the_canonical_form_exactly_once() {
        let filter = ProxyFilter::new(&["*.good.com".to_string()]);
        let (res, calls) = run_with(&filter, "API.Good.COM.", Ok(vec![public_addr()])).await;
        assert!(res.result.is_allowed(), "{:?}", res.result);
        assert_eq!(calls, vec!["api.good.com:443".to_string()]);
        assert_eq!(res.resolved_addrs, vec![public_addr()]);
    }

    #[tokio::test]
    async fn resolution_error_on_an_allowed_name_is_denied_with_reason() {
        let filter = ProxyFilter::allow_all();
        let err = Err(io::Error::new(io::ErrorKind::NotFound, "nxdomain"));
        let (res, calls) = run_with(&filter, "ok.example", err).await;
        assert_eq!(calls.len(), 1);
        assert!(!res.result.is_allowed());
        assert!(res.resolved_addrs.is_empty());
        assert!(
            res.result.reason().contains("resolution failed"),
            "reason: {}",
            res.result.reason()
        );
    }

    #[tokio::test]
    async fn empty_resolution_on_an_allowed_name_is_denied_with_reason() {
        let filter = ProxyFilter::allow_all();
        let (res, calls) = run_with(&filter, "ok.example", Ok(Vec::new())).await;
        assert_eq!(calls.len(), 1);
        assert!(!res.result.is_allowed());
        assert!(
            res.result.reason().contains("resolution failed"),
            "reason: {}",
            res.result.reason()
        );
    }

    #[tokio::test]
    async fn resolved_link_local_is_denied_and_loopback_is_allowed() {
        let filter = ProxyFilter::allow_all();
        let ll = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(169, 254, 1, 1)), 443);
        let (res, _) = run_with(&filter, "ok.example", Ok(vec![ll])).await;
        assert!(!res.result.is_allowed());
        assert!(res.resolved_addrs.is_empty(), "rebinding guard");

        let lo = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 443);
        let (res, _) = run_with(&filter, "ok.example", Ok(vec![lo])).await;
        assert!(res.result.is_allowed());
        assert_eq!(res.resolved_addrs, vec![lo]);
    }

    #[tokio::test]
    async fn resolved_metadata_ip_is_denied() {
        let filter = ProxyFilter::allow_all();
        let md = SocketAddr::new(
            IpAddr::V6(Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254)),
            443,
        );
        let (res, _) = run_with(&filter, "ok.example", Ok(vec![md])).await;
        assert!(!res.result.is_allowed());
        assert!(res.resolved_addrs.is_empty());
    }

    // IPv6 literals reach the filter in bracketed form (CONNECT authority,
    // absolute-form URIs): an allowed one is NOT denied as malformed and a
    // metadata one is denied, both without a resolver call.
    #[tokio::test]
    async fn bracketed_ipv6_connect_target_is_classified_correctly() {
        let filter = ProxyFilter::allow_all();
        let lo6 = SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 443);
        let (res, calls) = run_with(&filter, "[::1]", Ok(vec![lo6])).await;
        assert!(res.result.is_allowed(), "{:?}", res.result);
        assert!(calls.len() <= 1);
        assert!(!matches!(
            res.result,
            nono::net_filter::FilterResult::DenyMalformed { .. }
        ));

        let (res, calls) = run_with(&filter, "[fd00:ec2::254]", Ok(vec![lo6])).await;
        assert!(!res.result.is_allowed());
        assert!(calls.is_empty());
    }

    // ---- name-only (external enterprise-proxy path, D-24) -------------------

    #[test]
    fn name_only_denies_denied_and_metadata_variants_without_a_resolver() {
        for (mode, filter) in modes() {
            for host in [
                "evil.com",
                "EVIL.com.",
                "metadata.google.internal.",
                "0xa9fea9fe",
                "[fd00:ec2::254]",
                "a..b",
            ] {
                let res = filter.check_name_only(host, 443).unwrap();
                assert!(!res.result.is_allowed(), "{mode}: {host:?}");
                assert!(res.resolved_addrs.is_empty());
            }
        }
    }

    #[test]
    fn name_only_allows_an_allowed_unresolvable_name() {
        let filter = ProxyFilter::new(&["*.good.test".to_string()]);
        let res = filter.check_name_only("x.good.test", 443).unwrap();
        assert!(res.result.is_allowed(), "{:?}", res.result);
        assert!(res.resolved_addrs.is_empty());
        let res = filter.check_name_only("other.test", 443).unwrap();
        assert!(!res.result.is_allowed());
    }
}
