//! Async host filtering wrapping the library's [`HostFilter`](nono::HostFilter).
//!
//! Decides on the normalized name before any DNS, then resolves and checks resolved
//! IPs against the link-local range (cloud metadata SSRF protection), and
//! validates the hostname against the cloud metadata deny list and allowlist.

use crate::error::Result;
use nono::net_filter::{normalize_host, FilterResult, HostFilter};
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
    /// Create a proxy filter with the given allowed hosts.
    ///
    /// # Errors
    ///
    /// Returns `ProxyError::Config` for a malformed entry or a `host:port`
    /// entry (Phase 122 D-06, D-12); an entry is never silently dropped.
    pub fn try_new(allowed_hosts: &[String]) -> Result<Self> {
        Ok(Self {
            inner: HostFilter::try_new(allowed_hosts).map_err(config_error)?,
        })
    }

    /// Create a strict proxy filter: an empty allowlist denies every host.
    ///
    /// # Errors
    ///
    /// Same as [`ProxyFilter::try_new`].
    pub fn try_new_strict(allowed_hosts: &[String]) -> Result<Self> {
        Ok(Self {
            inner: HostFilter::try_new_strict(allowed_hosts).map_err(config_error)?,
        })
    }

    /// Create a filter that allows all hosts (except cloud metadata).
    #[must_use]
    pub fn allow_all() -> Self {
        Self {
            inner: HostFilter::allow_all(),
        }
    }

    /// Add caller-supplied deny entries to this filter, evaluated before the
    /// allowlist (ADR-108: adapt, deny-layer-only; never an allowlist
    /// substitute). Entries may be port-scoped (`host:port`, D-11/D-13).
    ///
    /// # Errors
    ///
    /// Returns `ProxyError::Config` for a malformed deny entry; a bad deny
    /// entry is never silently dropped (D-06).
    pub fn try_with_denied_hosts(mut self, denied: &[String]) -> Result<Self> {
        if denied.is_empty() {
            return Ok(self);
        }
        self.inner = self
            .inner
            .try_with_denied_hosts(denied)
            .map_err(config_error)?;
        Ok(self)
    }

    /// Check a host against the filter with async DNS resolution.
    ///
    /// The name is decided FIRST (normalize, deny list, cloud metadata,
    /// allowlist) and a denied or disallowed name never reaches the resolver,
    /// in allow-all mode too (NETH-01, D-10). Only then is the CANONICAL name
    /// resolved and every resolved IP checked against the link-local and
    /// metadata ranges. An allowed name whose lookup fails or returns no
    /// address is denied (D-09).
    ///
    /// On success, returns both the filter result and the resolved socket
    /// addresses. Callers MUST use `resolved_addrs` to connect to the upstream
    /// instead of re-resolving the hostname, eliminating the DNS rebinding
    /// TOCTOU window.
    pub async fn check_host(&self, host: &str, port: u16) -> Result<CheckResult> {
        self.check_host_with_resolver(host, port, |addr| async move {
            let addrs = tokio::net::lookup_host(addr).await?;
            Ok(addrs.collect::<Vec<SocketAddr>>())
        })
        .await
    }

    /// Resolver-injectable form of [`ProxyFilter::check_host`] (test seam).
    ///
    /// `resolve` receives `"{canonical}:{port}"` and is invoked at most once,
    /// and never for a denied, disallowed or un-normalizable name.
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
        let canonical = match self.name_gate(host, port) {
            Ok(canonical) => canonical,
            Err(result) => return Ok(denied(result)),
        };

        // An IP literal needs no DNS; the literal is the resolution.
        let resolved: Vec<SocketAddr> = match canonical.parse::<IpAddr>() {
            Ok(ip) => vec![SocketAddr::new(ip, port)],
            Err(_) => match resolve(format!("{canonical}:{port}")).await {
                Ok(addrs) => addrs,
                Err(e) => {
                    debug!("DNS resolution failed for {}: {}", canonical, e);
                    Vec::new()
                }
            },
        };

        // D-09: an allowed name that does not resolve is denied.
        if resolved.is_empty() {
            return Ok(denied(FilterResult::DenyResolutionFailed {
                host: canonical,
            }));
        }

        let resolved_ips: Vec<IpAddr> = resolved.iter().map(|a| a.ip()).collect();
        let result = self.inner.check_resolved(&canonical, &resolved_ips);

        // Only return resolved addrs on allow to prevent misuse (rebinding).
        let resolved_addrs = if result.is_allowed() {
            resolved
        } else {
            Vec::new()
        };
        Ok(CheckResult {
            result,
            resolved_addrs,
        })
    }

    /// Name-only policy gate: normalize, deny list, metadata and allowlist,
    /// with no DNS and no resolution-failure deny (D-24). Used by the external
    /// enterprise-proxy path, where the upstream proxy resolves the name.
    pub fn check_name_only(&self, host: &str, port: u16) -> Result<CheckResult> {
        let result = match self.name_gate(host, port) {
            Ok(_) => FilterResult::Allow,
            Err(result) => result,
        };
        Ok(CheckResult {
            result,
            resolved_addrs: Vec::new(),
        })
    }

    /// Pre-DNS name verdict. `Ok(canonical)` to proceed, `Err(deny)` otherwise.
    fn name_gate(&self, host: &str, port: u16) -> std::result::Result<String, FilterResult> {
        if let Some(deny) = self.inner.check_name(host, Some(port)) {
            return Err(deny);
        }
        // check_name succeeded so normalization succeeded; fail closed anyway.
        match normalize_host(host) {
            Ok(n) => Ok(n.canonical()),
            Err(class) => Err(FilterResult::DenyMalformed {
                class: class.as_str(),
            }),
        }
    }

    /// Check a host with pre-resolved IPs (no DNS lookup).
    ///
    /// No port is supplied, so a port-scoped deny entry that matches the host
    /// denies it (fail secure, WR-02). Use [`ProxyFilter::check_host`] for
    /// port-precise verdicts.
    #[must_use]
    pub fn check_host_with_ips(&self, host: &str, resolved_ips: &[IpAddr]) -> FilterResult {
        self.inner.check_host(host, resolved_ips)
    }

    /// Number of allowed hosts configured.
    #[must_use]
    pub fn allowed_count(&self) -> usize {
        self.inner.allowed_count()
    }
}

fn config_error(e: nono::NonoError) -> crate::error::ProxyError {
    crate::error::ProxyError::Config(e.to_string())
}

fn denied(result: FilterResult) -> CheckResult {
    CheckResult {
        result,
        resolved_addrs: Vec::new(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    #[test]
    fn test_proxy_filter_delegates_to_host_filter() {
        let filter = ProxyFilter::try_new(&["api.openai.com".to_string()]).unwrap();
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
        let filter = ProxyFilter::allow_all()
            .try_with_denied_hosts(&["evil.com".to_string()])
            .unwrap();
        let public_ip = vec![IpAddr::V4(Ipv4Addr::new(104, 18, 7, 96))];

        let result = filter.check_host_with_ips("evil.com", &public_ip);
        assert!(!result.is_allowed());

        let other = filter.check_host_with_ips("good.com", &public_ip);
        assert!(other.is_allowed());
    }

    #[test]
    fn test_proxy_filter_with_denied_hosts_wildcard() {
        let filter = ProxyFilter::allow_all()
            .try_with_denied_hosts(&["*.ads.example.com".to_string()])
            .unwrap();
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

    #[test]
    fn wr02_check_host_with_ips_does_not_skip_port_scoped_denies() {
        let filter = ProxyFilter::allow_all()
            .try_with_denied_hosts(&["evil.com:443".to_string()])
            .unwrap();
        let public_ip = vec![IpAddr::V4(Ipv4Addr::new(104, 18, 7, 96))];
        assert!(!filter
            .check_host_with_ips("evil.com", &public_ip)
            .is_allowed());
        assert!(filter
            .check_host_with_ips("good.com", &public_ip)
            .is_allowed());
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
                ProxyFilter::allow_all()
                    .try_with_denied_hosts(&["evil.com".to_string()])
                    .unwrap(),
            ),
            (
                "allowlist",
                ProxyFilter::try_new(&["*.good.com".to_string()])
                    .unwrap()
                    .try_with_denied_hosts(&["evil.com".to_string()])
                    .unwrap(),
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

    /// CR-01: an IPv4-mapped IPv6 spelling of a denied IPv4 literal is denied
    /// before the resolver, in allow-all, bare-`*` and allowlist modes, and
    /// the dialed address for an allowed mapped literal is the IPv4 form.
    #[tokio::test]
    async fn ipv4_mapped_variant_of_denied_ip_is_denied_before_resolver() {
        let deny = ["10.0.0.5".to_string(), "10.0.0.7:443".to_string()];
        let filters = [
            ProxyFilter::allow_all()
                .try_with_denied_hosts(&deny)
                .unwrap(),
            ProxyFilter::try_new(&["*".to_string()])
                .unwrap()
                .try_with_denied_hosts(&deny)
                .unwrap(),
            ProxyFilter::try_new(&["10.0.0.5".to_string(), "10.0.0.7".to_string()])
                .unwrap()
                .try_with_denied_hosts(&deny)
                .unwrap(),
        ];
        for filter in &filters {
            for host in [
                "[::ffff:10.0.0.5]",
                "[::ffff:a00:5]",
                "[::ffff:10.0.0.7]",
                "[::ffff:169.254.169.254]",
            ] {
                let (res, calls) = run_with(filter, host, Ok(vec![public_addr()])).await;
                assert!(
                    !res.result.is_allowed(),
                    "{host:?} must be denied, got {:?}",
                    res.result
                );
                assert!(calls.is_empty(), "{host:?} reached the resolver");
                assert!(res.resolved_addrs.is_empty());
            }
        }
        // An allowed mapped literal is dialed in canonical IPv4 form.
        let (res, _) = run_with(&ProxyFilter::allow_all(), "[::ffff:10.0.0.9]", Ok(vec![])).await;
        assert!(res.result.is_allowed());
        assert_eq!(
            res.resolved_addrs,
            vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 9)), 443)]
        );
    }

    #[tokio::test]
    async fn denied_punycode_variant_never_reaches_the_resolver() {
        for filter in [
            ProxyFilter::allow_all()
                .try_with_denied_hosts(&["b\u{fc}cher.example".to_string()])
                .unwrap(),
            ProxyFilter::try_new(&["*.example".to_string()])
                .unwrap()
                .try_with_denied_hosts(&["xn--bcher-kva.example".to_string()])
                .unwrap(),
        ] {
            for host in [
                "xn--bcher-kva.example",
                "B\u{dc}CHER.example.",
                "bücher.example",
            ] {
                let (res, calls) = run_with(&filter, host, Ok(vec![public_addr()])).await;
                assert!(!res.result.is_allowed(), "{host:?}: {:?}", res.result);
                assert!(calls.is_empty(), "{host:?} reached the resolver");
            }
        }
    }

    #[tokio::test]
    async fn disallowed_name_in_allowlist_mode_never_reaches_the_resolver() {
        let filter = ProxyFilter::try_new(&["*.good.com".to_string()]).unwrap();
        let (res, calls) = run_with(&filter, "other.com", Ok(vec![public_addr()])).await;
        assert!(!res.result.is_allowed());
        assert!(calls.is_empty());
    }

    #[tokio::test]
    async fn allowed_name_resolves_the_canonical_form_exactly_once() {
        let filter = ProxyFilter::try_new(&["*.good.com".to_string()]).unwrap();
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
        let filter = ProxyFilter::try_new(&["*.good.test".to_string()]).unwrap();
        let res = filter.check_name_only("x.good.test", 443).unwrap();
        assert!(res.result.is_allowed(), "{:?}", res.result);
        assert!(res.resolved_addrs.is_empty());
        let res = filter.check_name_only("other.test", 443).unwrap();
        assert!(!res.result.is_allowed());
    }
    // ---- Phase 122 NETH-03 fallible constructors ------------------------

    #[test]
    fn neth03_proxy_try_new_rejects_host_port_allow_and_malformed() {
        let hp = vec!["x.com:443".to_string()];
        assert!(ProxyFilter::try_new(&hp).is_err());
        assert!(ProxyFilter::try_new_strict(&hp).is_err());
        assert!(ProxyFilter::try_new(&["*evil.com".to_string()]).is_err());
        assert!(ProxyFilter::try_new(&["*.good.com".to_string()]).is_ok());
        let err = ProxyFilter::try_new(&hp).err().unwrap().to_string();
        assert!(err.contains("x.com:443"), "{err}");
    }

    #[test]
    fn neth03_proxy_try_with_denied_hosts_rejects_malformed_and_applies_port() {
        assert!(ProxyFilter::allow_all()
            .try_with_denied_hosts(&["evil.com:80-90".to_string()])
            .is_err());
        assert!(ProxyFilter::allow_all()
            .try_with_denied_hosts(&["bad\0host".to_string()])
            .is_err());
        let f = ProxyFilter::allow_all()
            .try_with_denied_hosts(&["evil.com:443".to_string()])
            .unwrap();
        let denied = f.check_name_only("evil.com", 443).unwrap();
        assert!(!denied.result.is_allowed());
        let other = f.check_name_only("evil.com", 80).unwrap();
        assert!(other.result.is_allowed());
    }
}
