//! Host-normalization regression corpus (Phase 122 D-07).
//!
//! One table of (host, deny list, allow list, literal verdict) rows is run
//! through THREE consumers that must agree on the classification RULE:
//!
//! 1. the core `HostFilter::check_name`,
//! 2. the proxy `ProxyFilter` (resolver path), and
//! 3. the `no_proxy` validators (`validate_no_proxy_entry`), for rows that
//!    carry no configured deny/allow list (no_proxy validation only knows the
//!    cloud-metadata list and well-formedness).
//!
//! Every verdict is a literal written by hand; nothing computes an expected
//! value. Rows whose allow rule WOULD match the normalized form make removal
//! of the normalizer flip them.

use super::*;
use crate::filter::ProxyFilter;
use nono::net_filter::{FilterResult, HostFilter, NormalizedHost};
use std::net::SocketAddr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    /// Cloud-metadata or configured deny list.
    Denied,
    /// Un-normalizable.
    Malformed,
    /// Well-formed but not on the allowlist.
    NotAllowed,
    /// Passes the name check.
    Permit,
}

struct Row {
    name: &'static str,
    host: &'static str,
    deny: &'static [&'static str],
    allow: &'static [&'static str],
    expect: Verdict,
}

const NONE: &[&str] = &[];

fn row(
    name: &'static str,
    host: &'static str,
    deny: &'static [&'static str],
    allow: &'static [&'static str],
    expect: Verdict,
) -> Row {
    Row {
        name,
        host,
        deny,
        allow,
        expect,
    }
}

fn corpus() -> Vec<Row> {
    use Verdict::{Denied, Malformed, NotAllowed, Permit};
    const EVIL: &[&str] = &["evil.com"];
    const BUCHER: &[&str] = &["b\u{fc}cher.example"];
    const GOOD: &[&str] = &["*.good.com"];
    vec![
        // Cloud metadata: every spelling is denied everywhere.
        row("md_google", "metadata.google.internal", NONE, NONE, Denied),
        row(
            "md_google_upper",
            "METADATA.google.internal",
            NONE,
            NONE,
            Denied,
        ),
        row(
            "md_google_dot",
            "metadata.google.internal.",
            NONE,
            NONE,
            Denied,
        ),
        row(
            "md_google_fullwidth_dots",
            "metadata\u{ff0e}google\u{ff0e}internal",
            NONE,
            NONE,
            Denied,
        ),
        row(
            "md_azure_dot",
            "metadata.azure.internal.",
            NONE,
            NONE,
            Denied,
        ),
        row("md_ipv4", "169.254.169.254", NONE, NONE, Denied),
        row("md_ipv4_dot", "169.254.169.254.", NONE, NONE, Denied),
        row("md_ipv4_hex", "0xa9fea9fe", NONE, NONE, Denied),
        row("md_ipv4_decimal", "2852039166", NONE, NONE, Denied),
        row("md_ipv6_bracketed", "[fd00:ec2::254]", NONE, NONE, Denied),
        row(
            "md_over_allow",
            "metadata.google.internal.",
            NONE,
            GOOD,
            Denied,
        ),
        // Configured deny list: variants of a denied name.
        row("deny_exact", "evil.com", EVIL, NONE, Denied),
        row("deny_upper_dot", "EVIL.com.", EVIL, NONE, Denied),
        row("deny_fullwidth", "evil\u{ff0e}com", EVIL, NONE, Denied),
        row(
            "deny_punycode_vs_unicode",
            "xn--bcher-kva.example",
            BUCHER,
            NONE,
            Denied,
        ),
        row(
            "deny_unicode_vs_unicode",
            "B\u{dc}CHER.example.",
            BUCHER,
            NONE,
            Denied,
        ),
        row(
            "deny_wins_over_allow",
            "evil.good.com",
            &["evil.good.com"],
            GOOD,
            Denied,
        ),
        // Un-normalizable.
        row("bad_nul", "bad\0host", NONE, NONE, Malformed),
        row("bad_double_dot", "a..b", NONE, NONE, Malformed),
        row("bad_empty", "", NONE, NONE, Malformed),
        row("bad_space", "a b", NONE, NONE, Malformed),
        row("bad_bracket_unclosed", "[::1", NONE, NONE, Malformed),
        // Well-formed but not allowed.
        row("allow_miss", "other.com", NONE, GOOD, NotAllowed),
        // Permitted.
        row("ok_localhost", "localhost", NONE, NONE, Permit),
        row("ok_localhost_dot_upper", "LOCALHOST.", NONE, NONE, Permit),
        row("ok_private_ip", "10.0.0.1", NONE, NONE, Permit),
        row("ok_ipv6_loopback", "[::1]", NONE, NONE, Permit),
        row("ok_unicode_label", "b\u{fc}cher", NONE, NONE, Permit),
        row("ok_allowed_variant", "API.Good.COM.", NONE, GOOD, Permit),
    ]
}

fn core_filter(r: &Row) -> HostFilter {
    let base = if r.allow.is_empty() {
        HostFilter::allow_all()
    } else {
        let allow: Vec<String> = r.allow.iter().map(|s| (*s).to_string()).collect();
        HostFilter::try_new(&allow).unwrap()
    };
    let deny: Vec<String> = r.deny.iter().map(|s| (*s).to_string()).collect();
    base.try_with_denied_hosts(&deny).unwrap()
}

fn proxy_filter(r: &Row) -> ProxyFilter {
    let base = if r.allow.is_empty() {
        ProxyFilter::allow_all()
    } else {
        let allow: Vec<String> = r.allow.iter().map(|s| (*s).to_string()).collect();
        ProxyFilter::try_new(&allow).unwrap()
    };
    let deny: Vec<String> = r.deny.iter().map(|s| (*s).to_string()).collect();
    base.try_with_denied_hosts(&deny).unwrap()
}

fn classify(result: &FilterResult) -> Verdict {
    match result {
        FilterResult::Allow => Verdict::Permit,
        FilterResult::DenyMalformed { .. } => Verdict::Malformed,
        FilterResult::DenyNotAllowed { .. } => Verdict::NotAllowed,
        FilterResult::DenyHost { .. } | FilterResult::DenyLinkLocal { .. } => Verdict::Denied,
        // D-09 resolution failure is not a name verdict; the corpus resolver
        // always answers, so reaching it is a corpus failure.
        other => panic!("unexpected result in name corpus: {other:?}"),
    }
}

fn no_proxy_verdict(host: &str) -> Verdict {
    match validate_no_proxy_entry(host) {
        Ok(()) => Verdict::Permit,
        Err(e) => {
            let msg = e.to_string();
            if msg.contains("metadata") {
                Verdict::Denied
            } else {
                Verdict::Malformed
            }
        }
    }
}

#[test]
fn core_filter_matches_literal_verdicts() {
    for r in corpus() {
        let got = core_filter(&r)
            .check_name(r.host, None)
            .map_or(Verdict::Permit, |res| classify(&res));
        assert_eq!(got, r.expect, "core HostFilter, row {}", r.name);
    }
}

#[tokio::test]
async fn proxy_filter_matches_literal_verdicts() {
    let public = SocketAddr::new(IpAddr::from([104, 18, 7, 96]), 443);
    for r in corpus() {
        let res = proxy_filter(&r)
            .check_host_with_resolver(r.host, 443, move |_| std::future::ready(Ok(vec![public])))
            .await
            .unwrap();
        assert_eq!(
            classify(&res.result),
            r.expect,
            "ProxyFilter, row {}",
            r.name
        );
    }
}

#[test]
fn no_proxy_validators_agree_with_the_filters_on_unconfigured_rows() {
    for r in corpus() {
        if !r.deny.is_empty() || !r.allow.is_empty() {
            continue;
        }
        assert_eq!(
            no_proxy_verdict(r.host),
            r.expect,
            "no_proxy validator, row {}",
            r.name
        );
    }
}

#[tokio::test]
async fn three_consumers_agree_on_the_classification_rule() {
    let public = SocketAddr::new(IpAddr::from([104, 18, 7, 96]), 443);
    let mut compared = 0usize;
    for r in corpus() {
        let core = core_filter(&r)
            .check_name(r.host, None)
            .map_or(Verdict::Permit, |res| classify(&res));
        let proxy = classify(
            &proxy_filter(&r)
                .check_host_with_resolver(r.host, 443, move |_| {
                    std::future::ready(Ok(vec![public]))
                })
                .await
                .unwrap()
                .result,
        );
        assert_eq!(core, proxy, "core vs proxy, row {}", r.name);
        if r.deny.is_empty() && r.allow.is_empty() {
            assert_eq!(
                core,
                no_proxy_verdict(r.host),
                "core vs no_proxy, row {}",
                r.name
            );
            compared += 1;
        }
    }
    assert!(
        compared >= 15,
        "no_proxy leg compared too few rows: {compared}"
    );
}

#[test]
fn no_proxy_accepts_a_trailing_dot_suffix_entry_as_normalized() {
    assert!(validate_no_proxy_entry(".Example.COM.").is_ok());
    assert!(validate_no_proxy_entry("*.Example.COM.").is_ok());
}

#[test]
fn literal_punycode_equals_real_normalizer_output() {
    assert_eq!(
        nono::net_filter::normalize_host("B\u{dc}CHER.example."),
        Ok(NormalizedHost::Domain("xn--bcher-kva.example".to_string()))
    );
}
