//! CLI-specific query extensions for the sandbox
//!
//! This module provides query functions and output formatting for the
//! `nono why` command.

use crate::config;
use colored::Colorize;
use nono::{try_canonicalize, AccessMode, CapabilitySet, FsCapability, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Structured description of the capability that matched or nearly matched
/// a query.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CapabilityMatch {
    /// Granted path for the capability.
    pub path: String,
    /// Granted access mode.
    pub access: String,
    /// Capability source such as user, profile, group:<name>, or system.
    pub source: String,
}

/// Scope type for Landlock scope policy queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeQuery {
    /// `LANDLOCK_SCOPE_SIGNAL`.
    Signal,
    /// `LANDLOCK_SCOPE_ABSTRACT_UNIX_SOCKET`.
    AbstractUnixSocket,
}

impl ScopeQuery {
    fn as_str(self) -> &'static str {
        match self {
            ScopeQuery::Signal => "signal",
            ScopeQuery::AbstractUnixSocket => "abstract-unix-socket",
        }
    }
}

/// Result of querying whether an operation is permitted
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status")]
pub enum QueryResult {
    /// The operation is allowed
    #[serde(rename = "allowed")]
    Allowed {
        reason: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        granted_path: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        access: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        source: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        endpoint_rules: Option<Vec<crate::sandbox_state::EndpointRuleState>>,
        /// Human-readable caveat (never a machine code). `reason` stays a
        /// stable code; anything free-text goes here (WR-04).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    /// The operation is denied
    #[serde(rename = "denied")]
    Denied {
        reason: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        details: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        policy_source: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        matching_capability: Option<CapabilityMatch>,
        #[serde(skip_serializing_if = "Option::is_none")]
        suggested_flag: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        endpoint_rules: Option<Vec<crate::sandbox_state::EndpointRuleState>>,
    },
    /// Not running inside a sandbox
    #[serde(rename = "not_sandboxed")]
    NotSandboxed { message: String },
    /// Landlock scope policy status.
    #[serde(rename = "scope")]
    Scope {
        scope: String,
        state: String,
        requested: bool,
        enforced: bool,
        supported: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        kernel_abi: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        details: Option<String>,
    },
}

/// Query whether a path operation is permitted
///
/// `overridden_paths` contains canonicalized paths that have been exempted from
/// deny groups via `bypass_protection`. The sensitive-path check is skipped for any
/// query path that is equal to or a child of an overridden path.
pub fn query_path(
    path: &Path,
    requested: AccessMode,
    caps: &CapabilitySet,
    overridden_paths: &[std::path::PathBuf],
) -> Result<QueryResult> {
    query_path_avoiding(path, requested, caps, overridden_paths, &[])
}

/// [`query_path`], but never suggesting a grant whose target overlaps one of
/// `unenforced_denies` in either direction (REVIEW-3 WR-02). Used where
/// `filesystem.deny` is not enforced inside an allow: a suggested directory
/// that merely CONTAINS a deny rule would expose the denied path just as a
/// grant on the denied path itself would.
pub fn query_path_avoiding(
    path: &Path,
    requested: AccessMode,
    caps: &CapabilitySet,
    overridden_paths: &[std::path::PathBuf],
    unenforced_denies: &[std::path::PathBuf],
) -> Result<QueryResult> {
    // Canonicalize the path for proper comparison using ancestor-walk fallback
    // so that macOS symlinks (/tmp → /private/tmp) are resolved correctly even
    // when the leaf path doesn't exist yet.
    let canonical = try_canonicalize(path);

    // Check if this path is covered by an bypass_protection exemption
    let is_overridden = path_is_overridden(&canonical, overridden_paths);

    // Check if this is a sensitive path (CLI security policy), but skip
    // the check for paths that have been explicitly overridden.
    //
    // On Windows, `Path::canonicalize` returns the NT verbatim form
    // (e.g. `\\?\C:\Users\me\.ssh`) while `policy::get_sensitive_paths`
    // returns the home-expanded shape (e.g. `C:\Users\me/.ssh`). Comparing
    // the two via `Path::starts_with` mismatches because the verbatim
    // prefix is treated as an extra component. Strip the prefix here so
    // the sensitive-path comparison sees the same shape on both sides.
    let canonical_for_sensitive = strip_verbatim_prefix(&canonical);
    if !is_overridden {
        if let Some(matched) =
            config::check_sensitive_path(&canonical_for_sensitive.to_string_lossy())?
        {
            return Ok(QueryResult::Denied {
                reason: "sensitive_path".to_string(),
                details: Some(format!(
                    "Blocked by policy group '{}': {} Use policy.bypass_protection to exempt specific paths when appropriate.",
                    matched.group_name, matched.description
                )),
                policy_source: Some(format!("group:{}", matched.group_name)),
                matching_capability: None,
                suggested_flag: None,
                endpoint_rules: None,
            });
        }
    }

    // Check capabilities. Prefer the most specific matching grant so broad system
    // reads (e.g. /private on macOS) do not shadow explicit user grants.
    let covering = caps.scan_covering(requested, |cap| cap_covers_path(cap, &canonical));
    let best_covering = covering.best_covering;
    let best_sufficient = covering.best_sufficient;

    if let Some(cap) = best_sufficient {
        return Ok(QueryResult::Allowed {
            note: None,
            reason: "granted_path".to_string(),
            granted_path: Some(cap.resolved.display().to_string()),
            access: Some(cap.access.to_string()),
            source: Some(cap.source.to_string()),
            endpoint_rules: None,
        });
    }

    // Separate read and write grants union on Landlock/Seatbelt. The Windows
    // engine needs one rule carrying the requested mode, so the union is not
    // claimed there (D-25; Phase 126 WPATH carry-forward). Same rule as
    // `QueryContext::query_path` in the core library (D-04).
    // D-25-UNION-GATE
    #[cfg(not(windows))]
    if let (Some(read_cap), Some(write_cap)) = (covering.best_read, covering.best_write) {
        return Ok(QueryResult::Allowed {
            note: None,
            reason: "granted_path".to_string(),
            granted_path: Some(format!(
                "{} (read) + {} (write)",
                read_cap.resolved.display(),
                write_cap.resolved.display()
            )),
            access: Some(AccessMode::ReadWrite.to_string()),
            source: Some(format!("{} + {}", read_cap.source, write_cap.source)),
            endpoint_rules: None,
        });
    }

    // D-16: every grant suggestion goes through the one choke point. On every
    // platform an over-broad, protected or unresolvable target gets a
    // refusal note instead of a copy-paste flag.
    let decision = decide_grant(&strip_verbatim_prefix(&canonical), requested);
    // WR-02 (REVIEW-3): the decision TARGET (possibly a widened parent or an
    // existing directory) is tested against every unenforced deny rule in
    // both directions, not just the queried path.
    let overlapping_deny = decision.flag_string().and_then(|_| {
        let target = decision.target();
        unenforced_denies
            .iter()
            .find(|deny| grant_target_overlaps_deny(target, deny))
    });
    let suggested_flag = match overlapping_deny {
        Some(_) => None,
        None => decision.flag_string(),
    };
    let deny_note = |details: String| {
        match overlapping_deny {
        Some(deny) => format!(
            "{details}. A filesystem.deny rule ({}) overlaps the grant that would be suggested ({}) but is not enforced on this platform; granting it would expose the denied path, so no grant is suggested",
            deny.display(),
            decision.target().display()
        ),
        None => details,
    }
    };

    if let Some(cap) = best_covering {
        return Ok(QueryResult::Denied {
            reason: "insufficient_access".to_string(),
            details: Some(deny_note(with_refusal_note(
                format!(
                    "Path is covered by '{}', which grants {} access from {} but {} was requested",
                    cap.resolved.display(),
                    cap.access,
                    cap.source,
                    requested
                ),
                &decision,
            ))),
            policy_source: None,
            matching_capability: Some(CapabilityMatch {
                path: cap.resolved.display().to_string(),
                access: cap.access.to_string(),
                source: cap.source.to_string(),
            }),
            // Plan 35-03 (REQ-PORT-CLOSURE-07 / D-35-C1): strip Windows UNC
            // verbatim prefix (`\\?\`, `\\?\UNC\`, `\??\`) from the
            // canonicalized path before deriving the suggested CLI flag.
            // Mirrors in-fork commit 400f8c90 (which fixed the same UX bug for
            // the sensitive-path check). The helper is identity-no-op on
            // non-Windows; platform dispatch is internal — no `#[cfg]` gate
            // needed at this call site.
            suggested_flag,
            endpoint_rules: None,
        });
    }

    Ok(QueryResult::Denied {
        reason: "path_not_granted".to_string(),
        details: Some(deny_note(with_refusal_note(
            format!(
                "Path is not covered by any capability: {}",
                canonical.display()
            ),
            &decision,
        ))),
        policy_source: None,
        matching_capability: None,
        // See comment above on Plan 35-03 D-35-C1: strip_verbatim_prefix
        // removes Windows UNC verbatim prefix before deriving the flag.
        suggested_flag,
        endpoint_rules: None,
    })
}

/// Whether `canonical` is equal to or under a `bypass_protection` path.
///
/// Compared with [`nono::paths_start_with`] so Windows case and verbatim
/// spellings agree with every other deny-matching site (Phase 126 D-08).
pub(crate) fn path_is_overridden(canonical: &Path, overridden_paths: &[PathBuf]) -> bool {
    overridden_paths
        .iter()
        .any(|op| nono::paths_start_with(canonical, op))
}

/// Whether a capability covers `canonical` (file caps match exactly, directory
/// caps cover descendants), via the shared Windows-aware compare helpers.
pub(crate) fn cap_covers_path(cap: &FsCapability, canonical: &Path) -> bool {
    if cap.is_file {
        nono::paths_eq(&cap.resolved, canonical)
    } else {
        nono::paths_start_with(canonical, &cap.resolved)
    }
}

/// Whether a suggested grant `target` overlaps an unenforced `deny` rule in
/// either direction. Delegates to the shared directory-grant rule
/// ([`crate::deny_model::grant_overlaps_deny`] with `grant_is_file = false`)
/// so the suggestion path and the launch refusal classify identically.
pub(crate) fn grant_target_overlaps_deny(target: &Path, deny: &Path) -> bool {
    let deny = strip_verbatim_prefix(&try_canonicalize(deny));
    crate::deny_model::grant_overlaps_deny(target, false, &deny)
}

/// Append the choke point's refusal note (if any) to a `details` sentence.
fn with_refusal_note(details: String, decision: &GrantDecision) -> String {
    match decision.refusal_note() {
        Some(note) => format!("{details}. {note}"),
        None => details,
    }
}

/// Evaluate the proxy domain filter (allow list, deny list, endpoint rules)
/// for `domain:port`. Shared by the `ProxyOnly` arm and the `AllowAll` arm of
/// [`query_network`] so both modes apply one deny/allow evaluation (D-04):
/// the port-aware name verdict covers `host:port` deny entries and bare ones.
fn query_domain_filter(
    domain: &str,
    url_path: &Option<String>,
    port: u16,
    allowed_domains: &[String],
    denied_domains: &[String],
    domain_endpoints: &[crate::sandbox_state::DomainEndpointState],
) -> QueryResult {
    let filter = if allowed_domains.is_empty() {
        nono::net_filter::HostFilter::allow_all()
    } else {
        match nono::net_filter::HostFilter::try_new(allowed_domains) {
            Ok(f) => f,
            // Fail secure (D-06): an unparseable allowlist is never
            // treated as allow-all. The proxy would refuse to start.
            Err(e) => {
                return QueryResult::Denied {
                    reason: "invalid_allowlist".to_string(),
                    details: Some(format!(
                        "The domain allowlist is invalid and the proxy would refuse to start: {e}"
                    )),
                    policy_source: Some("domain allowlist".to_string()),
                    matching_capability: None,
                    suggested_flag: None,
                    endpoint_rules: None,
                };
            }
        }
    };
    // Apply the deny list so `nono why` agrees with enforcement
    // (WR-03). Fail secure (D-06): an unparseable deny list is
    // reported as a denial, never ignored.
    let filter = match filter.try_with_denied_hosts(denied_domains) {
        Ok(f) => f,
        Err(e) => {
            return QueryResult::Denied {
                reason: "invalid_denylist".to_string(),
                details: Some(format!(
                    "The domain deny list is invalid and the proxy would refuse to start: {e}"
                )),
                policy_source: Some("domain deny list".to_string()),
                matching_capability: None,
                suggested_flag: None,
                endpoint_rules: None,
            };
        }
    };
    // Port-aware name verdict first (D-11/D-13): the deny list,
    // including port-scoped entries, was applied to the filter above.
    // Pass empty IPs: DNS resolution happens at proxy time, not query
    // time.
    // With no resolved IPs the post-DNS check cannot deny, so a name
    // that passes the port-aware gate is Allow. (The port-less
    // composed `check_host` would fail secure on port-scoped denies.)
    let verdict = filter
        .check_name(domain, Some(port))
        .unwrap_or(nono::net_filter::FilterResult::Allow);
    match verdict {
        nono::net_filter::FilterResult::Allow => {
            let matching_endpoints = domain_endpoints
                .iter()
                .find(|de| de.domain.eq_ignore_ascii_case(domain));

            match (matching_endpoints, &url_path) {
                (Some(de), Some(path)) => {
                    if path_matches_endpoint_rules(path, &de.endpoints) {
                        QueryResult::Allowed {
                            note: None,
                            reason: "proxy_allowed".to_string(),
                            granted_path: None,
                            access: Some(format!(
                                "Connection to {}:{} allowed via proxy \
                                 (path {} matches endpoint rules)",
                                domain, port, path,
                            )),
                            source: Some("domain allowlist".to_string()),
                            endpoint_rules: Some(de.endpoints.clone()),
                        }
                    } else {
                        QueryResult::Denied {
                            reason: "endpoint_restricted".to_string(),
                            details: Some(format!(
                                "{} is allowed but {} does not match any endpoint rule",
                                domain, path,
                            )),
                            policy_source: Some("endpoint rules".to_string()),
                            matching_capability: None,
                            suggested_flag: allow_domain_suggestion(domain, Some(path)),
                            endpoint_rules: Some(de.endpoints.clone()),
                        }
                    }
                }
                (Some(de), None) => QueryResult::Allowed {
                    note: None,
                    reason: "proxy_allowed".to_string(),
                    granted_path: None,
                    access: Some(format!(
                        "Connection to {}:{} allowed via proxy \
                         (restricted to {} endpoint rules)",
                        domain,
                        port,
                        de.endpoints.len(),
                    )),
                    source: Some("domain allowlist".to_string()),
                    endpoint_rules: Some(de.endpoints.clone()),
                },
                (None, _) => QueryResult::Allowed {
                    note: None,
                    reason: "proxy_allowed".to_string(),
                    granted_path: None,
                    access: Some(format!(
                        "Connection to {}:{} would be allowed via proxy{}",
                        domain,
                        port,
                        if allowed_domains.is_empty() {
                            " (no domain filter)"
                        } else {
                            ""
                        }
                    )),
                    source: Some(if allowed_domains.is_empty() {
                        "proxy".to_string()
                    } else {
                        "domain allowlist".to_string()
                    }),
                    endpoint_rules: None,
                },
            }
        }
        deny => {
            // Distinguish an explicit deny_domain hit from an allowlist miss:
            // only the latter can be fixed with --allow-domain (a deny always
            // wins over allow), so no grant flag is suggested for a deny hit.
            let denied_by_deny_list = !denied_domains.is_empty()
                && nono::net_filter::HostFilter::allow_all()
                    .try_with_denied_hosts(denied_domains)
                    .ok()
                    .and_then(|f| f.check_name(domain, Some(port)))
                    .is_some();
            if denied_by_deny_list {
                return QueryResult::Denied {
                    reason: "domain_deny".to_string(),
                    details: Some(format!(
                        "Host is blocked by network.deny_domain. {}",
                        deny.reason()
                    )),
                    policy_source: Some("proxy domain filter (deny_domain)".to_string()),
                    matching_capability: None,
                    suggested_flag: None,
                    endpoint_rules: None,
                };
            }
            QueryResult::Denied {
                reason: "proxy_filtered".to_string(),
                details: Some(format!("Domain filtering is active. {}", deny.reason())),
                policy_source: Some("proxy domain filter".to_string()),
                matching_capability: None,
                suggested_flag: allow_domain_suggestion(domain, None),
                endpoint_rules: None,
            }
        }
    }
}

/// Query whether network access is permitted.
///
/// `allowed_domains` contains the resolved proxy allowlist (from profile
/// `allow_domain`, network profile hosts, and CLI `--allow-domain`).
/// `denied_domains` contains the expanded `deny_domain` entries (bare and
/// port-scoped); the deny list always wins over the allowlist, exactly as in
/// the proxy (Phase 122 D-13).
/// `domain_endpoints` contains per-domain endpoint restrictions for the
/// `nono why --host` SC3 display path.
/// When the network mode is `ProxyOnly`, delegates to `HostFilter` for
/// consistent matching with the proxy (including cloud metadata deny list).
pub fn query_network(
    host: &str,
    port: u16,
    caps: &CapabilitySet,
    allowed_domains: &[String],
    denied_domains: &[String],
    domain_endpoints: &[crate::sandbox_state::DomainEndpointState],
) -> QueryResult {
    let (domain, url_path) = parse_host_input(host);

    match caps.network_mode() {
        nono::NetworkMode::Blocked => QueryResult::Denied {
            reason: "network_blocked".to_string(),
            details: Some(format!(
                "Network access is fully blocked. Connection to {}:{} would be denied.",
                domain, port
            )),
            policy_source: None,
            matching_capability: None,
            suggested_flag: allow_domain_suggestion(&domain, None),
            endpoint_rules: None,
        },
        nono::NetworkMode::ProxyOnly { .. } => query_domain_filter(
            &domain,
            &url_path,
            port,
            allowed_domains,
            denied_domains,
            domain_endpoints,
        ),
        // OS-level network is unrestricted, but a proxy domain filter still
        // applies whenever either list is non-empty (#1751).
        nono::NetworkMode::AllowAll
            if !allowed_domains.is_empty() || !denied_domains.is_empty() =>
        {
            query_domain_filter(
                &domain,
                &url_path,
                port,
                allowed_domains,
                denied_domains,
                domain_endpoints,
            )
        }
        nono::NetworkMode::AllowAll => QueryResult::Allowed {
            note: None,
            reason: "network_allowed".to_string(),
            granted_path: None,
            access: Some(format!(
                "Connection to {}:{} would be allowed",
                domain, port
            )),
            source: None,
            endpoint_rules: None,
        },
    }
}

/// Parse a `--host` argument that may be a bare hostname or a URL.
///
/// Returns `(domain, Option<path>)`. The domain is normalized to lowercase.
/// Path is `None` for bare hostnames and for root-path URLs (e.g. `https://host/`).
pub fn parse_host_input(input: &str) -> (String, Option<String>) {
    if let Ok(parsed) = url::Url::parse(input) {
        let domain = parsed.host_str().unwrap_or(input).to_lowercase();
        let path = parsed.path();
        let url_path = if path.is_empty() || path == "/" {
            None
        } else {
            Some(path.to_string())
        };
        (domain, url_path)
    } else {
        (input.to_lowercase(), None)
    }
}

/// Normalize a URL path for endpoint rule matching (mirrors proxy behavior).
fn normalize_path(path: &str) -> String {
    let path = path.split('?').next().unwrap_or(path);
    let binary = urlencoding::decode_binary(path.as_bytes());
    let decoded = String::from_utf8_lossy(&binary);
    let segments: Vec<&str> = decoded.split('/').filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        "/".to_string()
    } else {
        format!("/{}", segments.join("/"))
    }
}

/// Check if a path matches any endpoint rule using glob matching.
///
/// Display approximation of proxy enforcement — diverges from
/// `CompiledEndpointRules::is_allowed` in edge cases (ad-hoc `Glob` vs
/// `GlobMatcher` compilation); diagnostic only, not access control.
/// Uses `literal_separator(true)` so a single `*` stops at `/` exactly like the
/// proxy matchers (nolabs-ai/nono#1828).
///
/// Returns `true` when the rules list is empty (no scoping → all paths allowed).
fn path_matches_endpoint_rules(
    path: &str,
    rules: &[crate::sandbox_state::EndpointRuleState],
) -> bool {
    if rules.is_empty() {
        return true;
    }
    let normalized = normalize_path(path);
    rules.iter().any(|r| {
        let Ok(glob) = globset::GlobBuilder::new(&r.path)
            .literal_separator(true)
            .build()
        else {
            return false;
        };
        let matcher = glob.compile_matcher();
        matcher.is_match(&normalized)
    })
}

/// Query whether a Landlock scope is requested and enforced.
#[cfg(target_os = "linux")]
pub fn query_scope(scope: ScopeQuery, caps: &CapabilitySet) -> QueryResult {
    match nono::landlock_scope_policy(caps) {
        Ok(policy) => {
            let (requested, enforced) = match scope {
                ScopeQuery::Signal => (policy.signal_requested, policy.signal_enforced),
                ScopeQuery::AbstractUnixSocket => (
                    policy.abstract_unix_socket_requested,
                    policy.abstract_unix_socket_enforced,
                ),
            };
            QueryResult::Scope {
                scope: scope.as_str().to_string(),
                state: scope_state(requested, enforced, policy.scoping_supported).to_string(),
                requested,
                enforced,
                supported: policy.scoping_supported,
                kernel_abi: Some(policy.abi_version.to_string()),
                details: Some(scope_details(
                    scope,
                    requested,
                    enforced,
                    policy.scoping_supported,
                )),
            }
        }
        Err(err) => QueryResult::Scope {
            scope: scope.as_str().to_string(),
            state: "unavailable".to_string(),
            requested: false,
            enforced: false,
            supported: false,
            kernel_abi: None,
            details: Some(format!(
                "Landlock scope policy could not be resolved: {err}"
            )),
        },
    }
}

/// Query whether a Landlock scope is requested and enforced.
#[cfg(not(target_os = "linux"))]
pub fn query_scope(scope: ScopeQuery, _caps: &CapabilitySet) -> QueryResult {
    QueryResult::Scope {
        scope: scope.as_str().to_string(),
        state: "not_applicable".to_string(),
        requested: false,
        enforced: false,
        supported: false,
        kernel_abi: None,
        details: Some("Landlock scope queries are only available on Linux.".to_string()),
    }
}

#[cfg(target_os = "linux")]
fn scope_state(requested: bool, enforced: bool, supported: bool) -> &'static str {
    match (requested, enforced, supported) {
        (true, true, _) => "enforced",
        (true, false, false) => "unsupported",
        (true, false, true) => "not_enforced",
        (false, _, _) => "not_requested",
    }
}

#[cfg(target_os = "linux")]
fn scope_details(scope: ScopeQuery, requested: bool, enforced: bool, supported: bool) -> String {
    let label = scope.as_str();
    match (requested, enforced, supported) {
        (true, true, _) => {
            format!("{label} scope is requested by the capability set and enforced.")
        }
        (true, false, false) => {
            format!("{label} scope is requested, but this Landlock ABI does not support scoping.")
        }
        (true, false, true) => {
            format!("{label} scope is requested, but it is not enforced.")
        }
        (false, _, true) => format!("{label} scope is not requested by the capability set."),
        (false, _, false) => {
            format!("{label} scope is not requested; this Landlock ABI has no scope support.")
        }
    }
}

/// Print a query result in human-readable format
pub fn print_result(result: &QueryResult) {
    match result {
        QueryResult::Allowed {
            reason,
            granted_path,
            access,
            source,
            endpoint_rules,
            note,
        } => {
            println!("{}", "ALLOWED".green().bold());
            println!("  Reason: {}", reason);
            if let Some(note) = note {
                println!("  Note: {}", note);
            }
            if let Some(path) = granted_path {
                println!("  Granted by: {}", path);
            }
            if let Some(acc) = access {
                println!("  Access: {}", acc);
            }
            if let Some(src) = source {
                println!("  Source: {}", src);
            }
            if let Some(rules) = endpoint_rules {
                if !rules.is_empty() {
                    println!("  Endpoint rules:");
                    for r in rules {
                        println!("    {} {}", r.method, r.path);
                    }
                }
            }
        }
        QueryResult::Denied {
            reason,
            details,
            policy_source,
            matching_capability,
            suggested_flag,
            endpoint_rules,
        } => {
            println!("{}", "DENIED".red().bold());
            println!("  Reason: {}", reason);
            if let Some(d) = details {
                println!("  Details: {}", d);
            }
            if let Some(policy) = policy_source {
                println!("  Policy: {}", policy);
            }
            if let Some(cap) = matching_capability {
                println!(
                    "  Closest match: {} ({}, {})",
                    cap.path, cap.access, cap.source
                );
            }
            if let Some(flag) = suggested_flag {
                println!("  Suggested fix: {}", flag);
            }
            if let Some(rules) = endpoint_rules {
                println!("  Permitted endpoints ({} total):", rules.len());
                for rule in rules {
                    println!("    {} {}", rule.method, rule.path);
                }
            }
        }
        QueryResult::NotSandboxed { message } => {
            println!("{}", "NOT SANDBOXED".yellow().bold());
            println!("  {}", message);
        }
        QueryResult::Scope {
            scope,
            state,
            requested,
            enforced,
            supported,
            kernel_abi,
            details,
        } => {
            println!("{}", "SCOPE".blue().bold());
            println!("  Scope: {}", scope);
            println!("  State: {}", state);
            println!("  Requested: {}", requested);
            println!("  Enforced: {}", enforced);
            println!("  Supported: {}", supported);
            if let Some(abi) = kernel_abi {
                println!("  Kernel ABI: {}", abi);
            }
            if let Some(detail) = details {
                println!("  Details: {}", detail);
            }
        }
    }
}

/// Why the grant choke point refused to produce a grant (R4: each reason has
/// its own truthful message; `ProtectedState` is used ONLY for protected roots).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RefusalReason {
    /// A `..` survived canonicalization, or the sensitive roots could not be
    /// resolved: the target cannot be classified, so it is refused.
    Unresolvable,
    /// The target overlaps protected nono state (a root, or a directory
    /// containing one).
    ProtectedState,
    /// The target is a directory that is, or contains, a home / filesystem /
    /// application-data root.
    SensitiveRoot,
}

impl RefusalReason {
    /// Stable machine code for JSON output.
    pub(crate) fn code(self) -> &'static str {
        match self {
            RefusalReason::Unresolvable => "unresolvable",
            RefusalReason::ProtectedState => "protected_state",
            RefusalReason::SensitiveRoot => "sensitive_root",
        }
    }

    /// Human-readable, flag-free explanation (never part of a machine code).
    pub(crate) fn describe(self) -> &'static str {
        match self {
            RefusalReason::Unresolvable => {
                "it cannot be safely resolved (an unresolved `..`, or the sensitive roots could not be verified), so no grant is suggested"
            }
            RefusalReason::ProtectedState => {
                "it overlaps protected nono state and cannot be granted or saved to a profile"
            }
            RefusalReason::SensitiveRoot => {
                "it would cover a home, system or application-data root; grant the specific file or subdirectory the command needs instead"
            }
        }
    }
}

/// The ONE decision every grant suggestion and every profile-save grant goes
/// through (D-16). The `target` is the CANONICAL value that was classified, and
/// is the only value ever emitted or persisted (R1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GrantDecision {
    Grant {
        flag: &'static str,
        target: PathBuf,
        is_file: bool,
    },
    Refused {
        reason: RefusalReason,
        target: PathBuf,
    },
}

impl GrantDecision {
    /// The copy-paste flag text. The only place a path grant flag is formatted.
    pub(crate) fn flag_string(&self) -> Option<String> {
        match self {
            GrantDecision::Grant { flag, target, .. } => {
                Some(format!("{flag} {}", target.display()))
            }
            GrantDecision::Refused { .. } => None,
        }
    }

    /// The canonical target that was classified (granted or refused).
    pub(crate) fn target(&self) -> &Path {
        match self {
            GrantDecision::Grant { target, .. } | GrantDecision::Refused { target, .. } => target,
        }
    }

    /// The refusal reason, or `None` when a grant is allowed.
    pub(crate) fn refusal(&self) -> Option<RefusalReason> {
        match self {
            GrantDecision::Grant { .. } => None,
            GrantDecision::Refused { reason, .. } => Some(*reason),
        }
    }

    /// Plain-text note explaining a refusal (no flag), for `nono why` details.
    pub(crate) fn refusal_note(&self) -> Option<String> {
        match self {
            GrantDecision::Grant { .. } => None,
            GrantDecision::Refused { reason, target } => Some(format!(
                "No grant suggested for {}: {}",
                target.display(),
                reason.describe()
            )),
        }
    }
}

/// Decide the grant for an existing grant target of known kind (file vs
/// directory), with production roots. No widening happens here.
#[cfg(not(target_os = "windows"))]
pub(crate) fn decide_existing_grant(
    target: &Path,
    is_file: bool,
    requested: AccessMode,
) -> GrantDecision {
    let (roots, unresolved) = production_sensitive_roots();
    decide_existing_grant_with(target, is_file, requested, &roots, unresolved)
}

/// Choke-point output for a batch of observed (learn) entries: the CANONICAL
/// granted targets, and every refusal with its reason so the caller can show
/// it. A refused entry is never echoed as a flag (fail closed) and never
/// dropped silently (REVIEW-3 CR-01).
#[derive(Debug, Default)]
pub(crate) struct ObservedGrants {
    /// `(canonical target, is_file, access)` for each accepted entry.
    pub(crate) granted: Vec<(PathBuf, bool, AccessMode)>,
    /// `(canonical target, reason)` for each refused entry.
    pub(crate) refused: Vec<(PathBuf, RefusalReason)>,
}

impl ObservedGrants {
    fn record(&mut self, decision: GrantDecision, access: AccessMode) {
        match decision {
            GrantDecision::Grant {
                target, is_file, ..
            } => self.granted.push((target, is_file, access)),
            GrantDecision::Refused { reason, target } => {
                tracing::warn!(
                    path = %target.display(),
                    "not suggesting a grant for an observed path: {}",
                    reason.describe()
                );
                self.refused.push((target, reason));
            }
        }
    }
}

/// Route a batch of observed `(path, is_file, access)` grants of KNOWN kind
/// through the one choke point, computing the production roots once.
pub(crate) fn grantable_targets(
    items: impl IntoIterator<Item = (PathBuf, bool, AccessMode)>,
) -> ObservedGrants {
    let (roots, unresolved) = production_sensitive_roots();
    grantable_targets_with(items, &roots, unresolved)
}

/// Pure form of [`grantable_targets`] with injected roots.
pub(crate) fn grantable_targets_with(
    items: impl IntoIterator<Item = (PathBuf, bool, AccessMode)>,
    roots: &SensitiveRoots,
    unresolved: bool,
) -> ObservedGrants {
    let mut out = ObservedGrants::default();
    for (path, is_file, access) in items {
        out.record(
            decide_existing_grant_with(&path, is_file, access, roots, unresolved),
            access,
        );
    }
    out
}

/// Classify RAW observed accesses `(path, access)` (learn), BEFORE any
/// merging or minimization, so a refused directory can never take already
/// observed children with it (REVIEW-3 CR-01). The choke point makes the
/// widening decision (D-16): an existing path keeps its kind; a missing write
/// target is widened to its parent only when that parent is acceptable and
/// otherwise becomes the exact file; a missing read target is the exact file.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn classify_observed_accesses(
    items: impl IntoIterator<Item = (PathBuf, AccessMode)>,
) -> ObservedGrants {
    let (roots, unresolved) = production_sensitive_roots();
    classify_observed_accesses_with(items, &roots, unresolved)
}

/// Pure form of [`classify_observed_accesses`] with injected roots.
#[cfg(any(test, target_os = "linux", target_os = "macos"))]
pub(crate) fn classify_observed_accesses_with(
    items: impl IntoIterator<Item = (PathBuf, AccessMode)>,
    roots: &SensitiveRoots,
    unresolved: bool,
) -> ObservedGrants {
    let mut out = ObservedGrants::default();
    for (path, access) in items {
        let decision = match std::fs::metadata(&path) {
            Ok(meta) => {
                decide_existing_grant_with(&path, !meta.is_dir(), access, roots, unresolved)
            }
            Err(_) if access.contains(AccessMode::Write) => {
                decide_grant_with(&path, access, roots, unresolved)
            }
            Err(_) => decide_existing_grant_with(&path, true, access, roots, unresolved),
        };
        out.record(decision, access);
    }
    out
}

/// Pure form of [`decide_existing_grant`] with injected roots.
pub(crate) fn decide_existing_grant_with(
    target: &Path,
    is_file: bool,
    requested: AccessMode,
    roots: &SensitiveRoots,
    unresolved: bool,
) -> GrantDecision {
    if unresolved || target.as_os_str().is_empty() {
        return GrantDecision::Refused {
            reason: RefusalReason::Unresolvable,
            target: target.to_path_buf(),
        };
    }
    // R1: classify the canonical value and emit that same value.
    let canonical = canonical_for_classification(target);
    // R2: a `..` that survives canonicalization is never emitted; neither is a
    // dangling symlink leaf (REVIEW-3 WR-04).
    if has_parent_dir(&canonical) || is_unresolved_symlink(&canonical) {
        return GrantDecision::Refused {
            reason: RefusalReason::Unresolvable,
            target: canonical,
        };
    }
    check_target(canonical, is_file, requested, roots)
}

/// Map a remediation to a grant decision when it is a path grant.
#[cfg(not(target_os = "windows"))]
pub(crate) fn remediation_grant_decision(rem: &nono::NonoRemediation) -> Option<GrantDecision> {
    match rem {
        nono::NonoRemediation::GrantPath {
            path,
            access,
            is_file,
        } => Some(if *is_file && !path.exists() {
            decide_grant(path, *access)
        } else {
            decide_existing_grant(path, *is_file, *access)
        }),
        _ => None,
    }
}

/// Map a remediation to a CLI flag string when one applies.
// Only called from diagnostic/formatter.rs which is Unix-only in this fork.
#[cfg(not(target_os = "windows"))]
pub(crate) fn suggested_flag_for_remediation(rem: &nono::NonoRemediation) -> Option<String> {
    match rem {
        nono::NonoRemediation::GrantPath { .. } => {
            remediation_grant_decision(rem).and_then(|d| d.flag_string())
        }
        nono::NonoRemediation::GrantUnixSocket { path, bind } => {
            let flag = if *bind {
                "--allow-unix-socket-bind"
            } else {
                "--allow-unix-socket"
            };
            Some(format!("{flag} {}", path.display()))
        }
        nono::NonoRemediation::AllowCwd => Some("--allow-cwd".to_string()),
        nono::NonoRemediation::DisableRollback => Some("--no-rollback".to_string()),
        nono::NonoRemediation::GrantNetwork => Some("--allow-net".to_string()),
        nono::NonoRemediation::RunDiscovery
        | nono::NonoRemediation::CheckPolicy
        | nono::NonoRemediation::AuthenticateCredentialProvider { .. }
        | nono::NonoRemediation::AdjustRollbackBudget { .. }
        | nono::NonoRemediation::ClearStaleLayerResidue { .. } => None,
    }
}

/// Roots that a copy-paste grant suggestion must never widen to.
///
/// Built from untrusted-but-validated sources (see [`production_sensitive_roots`]);
/// tests inject their own so the guard is a pure function (D-33).
#[derive(Debug, Clone, Default)]
pub(crate) struct SensitiveRoots {
    /// Extra filesystem-class roots beyond the structural drive/UNC check.
    pub(crate) fs_roots_extra: Vec<PathBuf>,
    /// Home directories (several sources, unioned).
    pub(crate) home: Vec<PathBuf>,
    /// AppData / XDG base roots.
    pub(crate) app_data: Vec<PathBuf>,
    /// nono protected state roots.
    pub(crate) protected: Vec<PathBuf>,
}

/// Lower-cased (Windows) component list with verbatim prefixes stripped, so
/// both sides of every comparison are in the same form (CR-03 shape).
fn normalized_components(path: &Path) -> Vec<String> {
    strip_verbatim_prefix(path)
        .components()
        .filter(|c| !matches!(c, std::path::Component::CurDir))
        .map(|c| {
            let part = c.as_os_str().to_string_lossy().into_owned();
            if cfg!(windows) {
                part.to_ascii_lowercase()
            } else {
                part
            }
        })
        .collect()
}

/// True when `ancestor` equals `path` or contains it, by component. Never a
/// string prefix test (`/homeevil` must not match `/home`).
fn is_same_or_ancestor(ancestor: &Path, path: &Path) -> bool {
    let ancestor = normalized_components(ancestor);
    let path = normalized_components(path);
    !ancestor.is_empty() && ancestor.len() <= path.len() && path[..ancestor.len()] == ancestor[..]
}

/// Structural filesystem-root check on an already verbatim-stripped path:
/// a drive root, a UNC server or share root, a device root, or `/`.
fn is_filesystem_root_path(path: &Path) -> bool {
    #[cfg(windows)]
    {
        let raw = path.as_os_str().to_string_lossy();
        if raw.starts_with(r"\\") || raw.starts_with("//") {
            // `\\server`, `\\server\share` and `\\.\` carry at most two
            // segments; anything deeper lives inside a share.
            let segments = raw
                .split(['\\', '/'])
                .filter(|segment| !segment.is_empty())
                .count();
            return segments <= 2;
        }
    }

    let mut saw_root_part = false;
    for component in path.components() {
        match component {
            std::path::Component::Prefix(_) | std::path::Component::RootDir => {
                saw_root_part = true;
            }
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir | std::path::Component::Normal(_) => return false,
        }
    }
    saw_root_part
}

/// Canonical, verbatim-stripped form of `path` used to classify it. Existing
/// ancestors are resolved (symlinks, `..`); a nonexistent tail is re-joined.
fn canonical_for_classification(path: &Path) -> PathBuf {
    let stripped = strip_verbatim_prefix(path);
    // A UNC path is never resolved here: canonicalizing a child-supplied
    // `\host\share` would make the supervisor open an outbound SMB
    // connection to a host the agent chose. It is classified structurally and
    // any residual `..` is refused by the caller.
    #[cfg(windows)]
    {
        let raw = stripped.as_os_str().to_string_lossy();
        if raw.starts_with(r"\\") || raw.starts_with("//") {
            return stripped;
        }
    }
    strip_verbatim_prefix(&nono::try_canonicalize(&stripped))
}

/// True when the canonicalized leaf is itself still a symlink: a dangling link
/// that `canonicalize` could not resolve. It could later be re-pointed at any
/// existing file, so it is never emitted or saved by its link spelling.
fn is_unresolved_symlink(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|meta| meta.file_type().is_symlink())
        .unwrap_or(false)
}

/// True when any component is `..` (unresolved after canonicalization).
fn has_parent_dir(path: &Path) -> bool {
    path.components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
}

/// True when a directory grant on `parent` covers a sensitive root: a
/// filesystem root, or a directory equal to or containing a home, AppData or
/// extra root. Classifies the RESOLVED path (CR-02): `..` and symlinks in a
/// child-controlled path must not hide a sensitive root, and anything still
/// carrying `..` afterwards is refused.
fn is_sensitive_root_dir(parent: &Path, roots: &SensitiveRoots) -> bool {
    if is_filesystem_root_path(&strip_verbatim_prefix(parent)) {
        return true;
    }
    let parent = canonical_for_classification(parent);
    if has_parent_dir(&parent) || is_filesystem_root_path(&parent) {
        return true;
    }

    // A parent equal to, or CONTAINING, a home / AppData / extra root is just
    // as broad as the root itself (`C:\Users` contains the home directory).
    roots
        .fs_roots_extra
        .iter()
        .chain(roots.home.iter())
        .chain(roots.app_data.iter())
        .any(|root| is_same_or_ancestor(&parent, root))
}

/// Decide whether suggesting a grant on `parent` would be over-broad.
///
/// Fail closed: with `unresolved` roots, or an empty parent, every widening is
/// refused so the suggestion falls back to the exact path.
#[cfg(test)]
fn is_over_broad_parent(parent: &Path, roots: &SensitiveRoots, unresolved: bool) -> bool {
    if unresolved || parent.as_os_str().is_empty() {
        return true;
    }
    if is_sensitive_root_dir(parent, roots) {
        return true;
    }
    crate::protected_paths::profile_save_target_overlaps_protected_root(
        &canonical_for_classification(parent),
        false,
        &roots.protected,
    )
}

/// Build the sensitive-root set for this process (D-17).
///
/// Additive union of known-folder lookups (`dirs`, `SHGetKnownFolderPath` on
/// Windows) and the validated environment helpers: environment-derived values
/// can only ADD roots, never remove one. Returns `(roots, unresolved)`;
/// `unresolved` is set when no home resolved or the protected roots could not
/// be loaded, which makes the guard refuse every widening.
fn production_sensitive_roots() -> (SensitiveRoots, bool) {
    fn add(into: &mut Vec<PathBuf>, path: PathBuf) {
        let canonical = nono::try_canonicalize(&path);
        if canonical != path {
            into.push(canonical);
        }
        into.push(path);
    }

    let mut roots = SensitiveRoots::default();

    if let Some(home) = dirs::home_dir() {
        add(&mut roots.home, home);
    }
    if let Ok(home) = config::validated_home() {
        add(&mut roots.home, PathBuf::from(home));
    }
    if let Ok(home) = config::nono_home_dir() {
        add(&mut roots.home, home);
    }

    for dir in [
        dirs::config_dir(),
        dirs::data_local_dir(),
        dirs::data_dir(),
        dirs::cache_dir(),
        dirs::state_dir(),
    ]
    .into_iter()
    .flatten()
    {
        add(&mut roots.app_data, dir);
    }
    if let Ok(dir) = crate::profile::resolve_user_config_dir() {
        add(&mut roots.app_data, dir);
    }

    let mut unresolved = roots.home.is_empty();
    match crate::protected_paths::ProtectedRoots::from_defaults() {
        Ok(protected) => roots.protected = protected.as_paths().to_vec(),
        Err(_) => unresolved = true,
    }

    (roots, unresolved)
}

/// True for a hostname in the strict upstream alphabet (`[A-Za-z0-9.*_-]`).
///
/// The host of a denied connection is controlled by the sandboxed agent and a
/// suggestion line is exactly the text an operator pastes into a shell, so
/// anything outside the alphabet (spaces, `;`, `$(..)`, quotes, IPv6 brackets)
/// is never offered as a command (D-20).
pub(crate) fn is_shell_safe_hostname(host: &str) -> bool {
    !host.is_empty()
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '*'))
}

/// URL path suffix gate for the `--allow-domain https://host{path}` form (D-34).
fn is_shell_safe_url_path(path: &str) -> bool {
    path.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '~' | '-'))
}

/// Build an `--allow-domain` suggestion, or `None` when the host (or URL path)
/// is not shell-safe. An unsafe path yields no suggestion rather than the bare
/// host form, because the bare form would grant more than was asked for.
pub(crate) fn allow_domain_suggestion(domain: &str, path: Option<&str>) -> Option<String> {
    if !is_shell_safe_hostname(domain) {
        return None;
    }
    match path {
        Some(path) if is_shell_safe_url_path(path) => {
            Some(format!("--allow-domain https://{domain}{path}"))
        }
        Some(_) => None,
        None => Some(format!("--allow-domain {domain}")),
    }
}

fn grant_flag(requested: AccessMode, is_file: bool) -> &'static str {
    if is_file {
        match requested {
            AccessMode::Read => "--read-file",
            AccessMode::Write => "--write-file",
            AccessMode::ReadWrite => "--allow-file",
        }
    } else {
        match requested {
            AccessMode::Read => "--read",
            AccessMode::Write => "--write",
            AccessMode::ReadWrite => "--allow",
        }
    }
}

/// Classify one canonical grant target and build the decision. The target is
/// the value that was classified; it is the value emitted (R1).
fn check_target(
    target: PathBuf,
    is_file: bool,
    requested: AccessMode,
    roots: &SensitiveRoots,
) -> GrantDecision {
    // R4: "protected nono state" is reported ONLY for a protected-root overlap.
    // A target INSIDE a protected root is checked first; a sensitive-root
    // directory that merely contains one (`~/.config` contains
    // `~/.config/nono`) is reported as the sensitive root it is.
    let protected = &roots.protected;
    let refuse = |reason: RefusalReason, target: PathBuf| GrantDecision::Refused { reason, target };
    if crate::protected_paths::profile_save_target_overlaps_protected_root(&target, true, protected)
    {
        return refuse(RefusalReason::ProtectedState, target);
    }
    // R3: a sensitive-root directory is refused whether or not it exists, on
    // every platform.
    if !is_file {
        if is_sensitive_root_dir(&target, roots) {
            return refuse(RefusalReason::SensitiveRoot, target);
        }
        if crate::protected_paths::profile_save_target_overlaps_protected_root(
            &target, false, protected,
        ) {
            return refuse(RefusalReason::ProtectedState, target);
        }
    }
    GrantDecision::Grant {
        flag: grant_flag(requested, is_file),
        target,
        is_file,
    }
}

/// Decide the grant for an agent-supplied path (production roots). A target
/// that does not exist yet is widened to its parent directory only when that
/// parent is acceptable; otherwise the exact path is granted as a file.
pub(crate) fn decide_grant(path: &Path, requested: AccessMode) -> GrantDecision {
    let (roots, unresolved) = production_sensitive_roots();
    decide_grant_with(path, requested, &roots, unresolved)
}

/// Pure form of [`decide_grant`] with injected roots (D-33).
pub(crate) fn decide_grant_with(
    path: &Path,
    requested: AccessMode,
    roots: &SensitiveRoots,
    unresolved: bool,
) -> GrantDecision {
    if unresolved || path.as_os_str().is_empty() {
        return GrantDecision::Refused {
            reason: RefusalReason::Unresolvable,
            target: path.to_path_buf(),
        };
    }
    // The drive-relative `C:` spelling would canonicalize to the process
    // working directory; classify the raw spelling structurally first.
    if is_filesystem_root_path(&strip_verbatim_prefix(path)) {
        return GrantDecision::Refused {
            reason: RefusalReason::SensitiveRoot,
            target: path.to_path_buf(),
        };
    }
    // R1: canonicalize ONCE (nearest existing ancestor); classify and emit that.
    let canonical = canonical_for_classification(path);
    // R2: a surviving `..` is never emitted, raw or resolved; neither is a
    // dangling symlink leaf (REVIEW-3 WR-04).
    if has_parent_dir(&canonical) || is_unresolved_symlink(&canonical) {
        return GrantDecision::Refused {
            reason: RefusalReason::Unresolvable,
            target: canonical,
        };
    }
    if canonical.exists() || canonical.is_dir() {
        let is_file = canonical.is_file();
        return check_target(canonical, is_file, requested, roots);
    }
    // The target does not exist yet (D-16): widen to the parent directory only
    // when that parent is not refused; otherwise grant the exact path as a file.
    if let Some(parent) = canonical.parent() {
        if !parent.as_os_str().is_empty() {
            let widened = check_target(parent.to_path_buf(), false, requested, roots);
            if widened.refusal().is_none() {
                return widened;
            }
        }
    }
    check_target(canonical, true, requested, roots)
}

/// Strip the Windows NT verbatim / device prefixes (`\\?\`, `\\?\UNC\`, `\??\`)
/// from a canonicalized path so it can be compared against non-canonical
/// policy paths that were produced by env-var expansion.
///
/// Kept deliberately narrow: on non-Windows the returned path is identical,
/// and on Windows only the well-known prefixes are stripped. Same pattern as
/// `protected_paths::normalize_for_compare`, localized here so query_path's
/// sensitive-path check does not need to pull in that module's wider
/// normalization rules.
#[cfg(target_os = "windows")]
fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let raw = path.as_os_str().to_string_lossy();
    let stripped = raw
        .replace("\\\\?\\UNC\\", r"\\")
        .replace("\\\\?\\", "")
        .replace("\\??\\", "");
    PathBuf::from(stripped)
}

#[cfg(not(target_os = "windows"))]
fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    path.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;
    use nono::CapabilitySource;
    use tempfile::tempdir;

    /// CR-01 class rule: the suggestion-side overlap check and the launch
    /// predicate in directory mode classify every (target, deny) pair the
    /// same way, in both directions, on every platform.
    #[test]
    fn grant_target_overlap_agrees_with_launch_predicate_both_directions() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path().canonicalize().expect("canonicalize");
        let root = strip_verbatim_prefix(&root);
        let denied = root.join("denied");
        let inside = denied.join("keys");
        let sibling = root.join("denied-other");
        for d in [&inside, &sibling] {
            std::fs::create_dir_all(d).expect("mkdir");
        }
        // (target, deny, expected overlap)
        let table = [
            (&root, &denied, true),     // deny under the allowed dir
            (&denied, &denied, true),   // equal
            (&inside, &denied, true),   // allowed dir inside the deny
            (&sibling, &denied, false), // sibling
            (&denied, &sibling, false), // sibling, reversed
        ];
        for (target, deny, expected) in table {
            let suggested = grant_target_overlaps_deny(target, deny);
            let launch = crate::deny_model::grant_overlaps_deny(target, false, deny);
            assert_eq!(suggested, expected, "query_ext {target:?} vs {deny:?}");
            assert_eq!(launch, expected, "launch predicate {target:?} vs {deny:?}");
        }
    }

    /// Phase 126 D-08: the three query_ext comparisons use the shared helper.
    #[cfg(windows)]
    #[test]
    fn deny_sites_windows_spelling_case_and_verbatim() {
        let base = PathBuf::from(r"C:\Work\Proj\Secret");
        let upper = PathBuf::from(r"C:/WORK/proj/SECRET/child.txt");
        let verbatim = PathBuf::from(r"\\?\c:\work\PROJ\secret\child.txt");
        assert!(path_is_overridden(&upper, std::slice::from_ref(&base)));
        assert!(path_is_overridden(&verbatim, std::slice::from_ref(&base)));
        assert!(!path_is_overridden(
            &PathBuf::from(r"C:\Work\Proj\Secret-backup"),
            std::slice::from_ref(&base)
        ));

        assert!(grant_target_overlaps_deny(&upper, &base));
        assert!(grant_target_overlaps_deny(
            &PathBuf::from(r"C:\WORK"),
            &base
        ));
        assert!(!grant_target_overlaps_deny(
            &PathBuf::from(r"C:\Work\Other"),
            &base
        ));

        let dir_cap = FsCapability {
            original: base.clone(),
            resolved: base.clone(),
            access: AccessMode::Read,
            is_file: false,
            source: CapabilitySource::User,
        };
        let file_cap = FsCapability {
            is_file: true,
            ..dir_cap.clone()
        };
        assert!(cap_covers_path(&dir_cap, &upper));
        assert!(cap_covers_path(
            &file_cap,
            &PathBuf::from(r"c:/work/PROJ/secret")
        ));
        assert!(!cap_covers_path(&file_cap, &upper));
    }

    #[test]
    fn test_query_path_granted() {
        let dir = tempdir().expect("Failed to create temp dir");
        let mut caps = CapabilitySet::new();
        caps.add_fs(FsCapability {
            original: dir.path().to_path_buf(),
            resolved: dir.path().canonicalize().expect("Failed to canonicalize"),
            access: AccessMode::ReadWrite,
            is_file: false,
            source: CapabilitySource::User,
        });

        let test_file = dir.path().join("test.txt");
        std::fs::write(&test_file, "test").expect("Failed to write test file");
        let expected_grant = dir
            .path()
            .canonicalize()
            .expect("Failed to canonicalize dir");

        let result = query_path(&test_file, AccessMode::Read, &caps, &[]).expect("Query failed");
        match result {
            QueryResult::Allowed {
                source,
                granted_path,
                access,
                ..
            } => {
                assert_eq!(source.as_deref(), Some("user"));
                assert_eq!(
                    granted_path.as_deref(),
                    Some(expected_grant.to_string_lossy().as_ref())
                );
                assert_eq!(access.as_deref(), Some("read+write"));
            }
            _ => panic!("expected allowed result"),
        }
    }

    #[test]
    fn test_query_path_denied() {
        let caps = CapabilitySet::new();
        let path = PathBuf::from("/some/random/path");

        // Compute the expected suggested_flag using the same helpers the
        // production code uses, so the assertion is platform-agnostic.
        // On Linux/macOS the canonical form is `/some/random/path` (POSIX).
        // On Windows, `try_canonicalize` resolves `/some/random/path` to the
        // current-drive-rooted form (e.g. `C:\some\random\path`); the
        // `strip_verbatim_prefix` helper (Plan 35-03 D-35-C1) then removes
        // any `\\?\` UNC verbatim prefix before the flag is derived.
        // No `#[cfg]` gate needed — the helper handles platform dispatch.
        let canonical = nono::try_canonicalize(&path);
        let stripped = strip_verbatim_prefix(&canonical);
        let expected_flag = decide_grant(&stripped, AccessMode::Read)
            .flag_string()
            .expect("an ordinary missing path gets a suggestion");

        let result = query_path(&path, AccessMode::Read, &caps, &[]).expect("Query failed");
        match result {
            QueryResult::Denied {
                reason,
                suggested_flag,
                matching_capability,
                ..
            } => {
                assert_eq!(reason, "path_not_granted");
                assert_eq!(
                    suggested_flag.as_deref(),
                    Some(expected_flag.as_str()),
                    "suggested_flag should be typeable on current platform (no UNC prefix)"
                );
                assert!(matching_capability.is_none());
            }
            _ => panic!("expected denied result"),
        }
    }

    #[test]
    fn test_query_path_prefers_more_specific_sufficient_capability() {
        let dir = tempdir().expect("Failed to create temp dir");
        let dir_canon = dir.path().canonicalize().expect("Failed to canonicalize");

        let mut caps = CapabilitySet::new();
        let parent = dir_canon
            .parent()
            .expect("tempdir has parent")
            .to_path_buf();

        // Broad read-only capability.
        caps.add_fs(FsCapability {
            original: parent.clone(),
            resolved: parent,
            access: AccessMode::Read,
            is_file: false,
            source: CapabilitySource::System,
        });

        // More specific read-write user capability.
        caps.add_fs(FsCapability {
            original: dir_canon.clone(),
            resolved: dir_canon.clone(),
            access: AccessMode::ReadWrite,
            is_file: false,
            source: CapabilitySource::User,
        });

        let test_file = dir_canon.join("test.txt");
        std::fs::write(&test_file, "test").expect("Failed to write test file");

        let result = query_path(&test_file, AccessMode::Write, &caps, &[]).expect("Query failed");
        assert!(matches!(result, QueryResult::Allowed { .. }));
    }

    #[test]
    fn test_query_path_reports_near_miss_with_source_and_fix() {
        let dir = tempdir().expect("Failed to create temp dir");
        let dir_canon = dir.path().canonicalize().expect("Failed to canonicalize");
        let test_file = dir.path().join("test.txt");
        std::fs::write(&test_file, "test").expect("Failed to write test file");
        let test_file_canon = test_file
            .canonicalize()
            .expect("Failed to canonicalize file");

        let mut caps = CapabilitySet::new();
        caps.add_fs(FsCapability {
            original: dir_canon.clone(),
            resolved: dir_canon,
            access: AccessMode::Read,
            is_file: false,
            source: CapabilitySource::Group("dev".to_string()),
        });

        let result = query_path(&test_file, AccessMode::Write, &caps, &[]).expect("Query failed");
        match result {
            QueryResult::Denied {
                reason,
                matching_capability,
                suggested_flag,
                details,
                ..
            } => {
                // Use strip_verbatim_prefix on the canonical path to produce the
                // expected flag, matching the Plan 35-03 D-35-C1 production-code fix.
                let expected_flag = format!(
                    "--write-file {}",
                    strip_verbatim_prefix(&test_file_canon).display()
                );
                assert_eq!(reason, "insufficient_access");
                assert_eq!(suggested_flag.as_deref(), Some(expected_flag.as_str()));
                let capability = matching_capability.expect("expected matching capability");
                assert_eq!(capability.access, "read");
                assert_eq!(capability.source, "group:dev");
                assert!(details
                    .as_deref()
                    .is_some_and(|d| d.contains("group:dev") && d.contains("write was requested")));
            }
            _ => panic!("expected denied result"),
        }
    }

    #[test]
    fn test_query_path_sensitive_policy_includes_policy_source() {
        let _lock = match crate::test_env::ENV_LOCK.lock() {
            Ok(lock) => lock,
            Err(poisoned) => poisoned.into_inner(),
        };
        let ssh_path = PathBuf::from(format!(
            "{}/.ssh",
            crate::config::validated_home().expect("HOME should be valid in test")
        ));
        let caps = CapabilitySet::new();

        let result = query_path(&ssh_path, AccessMode::Read, &caps, &[]).expect("Query failed");
        match result {
            QueryResult::Denied {
                reason,
                policy_source,
                suggested_flag,
                details,
                ..
            } => {
                assert_eq!(reason, "sensitive_path");
                assert!(policy_source
                    .as_deref()
                    .is_some_and(|policy| policy.starts_with("group:")));
                assert!(details
                    .as_deref()
                    .is_some_and(|detail| detail.contains("policy.bypass_protection")));
                assert!(suggested_flag.is_none());
            }
            _ => panic!("expected denied result"),
        }
    }

    /// Regression test for the Windows UNC-prefix mismatch in
    /// `query_path`'s sensitive-path check.
    ///
    /// Before this fix, `query_path` called `path.canonicalize()`-via-parent
    /// on a non-existent path like `C:\Users\<user>\.ssh`, which returns the
    /// NT verbatim form `\\?\C:\Users\<user>\.ssh`. The sensitive-path policy
    /// entries are expanded but NOT canonicalized (they live in the shape
    /// `C:\Users\<user>/.ssh`), so `Path::starts_with` between the two
    /// mismatched because of the extra `\\?\` component and the deny was
    /// silently dropped. Strip the verbatim prefix and the comparison works
    /// whether or not the queried path exists on disk.
    #[cfg(windows)]
    #[test]
    fn test_query_path_sensitive_detected_despite_unc_canonicalization() {
        // Hold the env lock for the duration of the test since we rely on
        // validated_home() reading USERPROFILE/HOME.
        let _lock = match crate::test_env::ENV_LOCK.lock() {
            Ok(lock) => lock,
            Err(poisoned) => poisoned.into_inner(),
        };

        let home = crate::config::validated_home().expect("HOME should be valid in test");
        // Intentionally build the .ssh path with a *different* separator mix
        // and as a non-existent sub-path, forcing the parent-canonicalize
        // branch which is the one that produces `\\?\` on Windows.
        let ssh_nonexistent = PathBuf::from(format!("{home}/.ssh/does-not-exist"));
        let caps = CapabilitySet::new();

        let result =
            query_path(&ssh_nonexistent, AccessMode::Read, &caps, &[]).expect("query succeeds");

        match result {
            QueryResult::Denied {
                reason,
                policy_source,
                ..
            } => {
                assert_eq!(
                    reason, "sensitive_path",
                    "non-existent path under ~/.ssh must be flagged sensitive on Windows; \
                     got reason={reason}"
                );
                assert!(
                    policy_source
                        .as_deref()
                        .is_some_and(|p| p.starts_with("group:")),
                    "expected a group: policy source; got {:?}",
                    policy_source
                );
            }
            other => panic!("expected Denied(sensitive_path); got {:?}", other),
        }
    }

    #[test]
    fn test_query_network_allowed() {
        let caps = CapabilitySet::new();
        let result = query_network("example.com", 443, &caps, &[], &[], &[]);
        assert!(matches!(result, QueryResult::Allowed { .. }));
    }

    #[test]
    fn test_query_network_blocked() {
        let caps = CapabilitySet::new().block_network();
        let result = query_network("example.com", 443, &caps, &[], &[], &[]);
        assert!(matches!(result, QueryResult::Denied { .. }));
    }

    #[test]
    fn test_query_scope_returns_structured_result() {
        let caps = CapabilitySet::new();
        let result = query_scope(ScopeQuery::AbstractUnixSocket, &caps);
        match result {
            QueryResult::Scope {
                scope,
                state,
                requested,
                enforced,
                ..
            } => {
                assert_eq!(scope, "abstract-unix-socket");
                assert!(!state.is_empty());
                assert!(!enforced || requested);
            }
            _ => panic!("expected scope result"),
        }
    }

    #[test]
    fn test_query_network_proxy_domain_filtering() {
        let caps = CapabilitySet::new().set_network_mode(nono::NetworkMode::ProxyOnly {
            port: 0,
            bind_ports: vec![],
        });
        let allowed = vec!["api.example.com".to_string()];

        let result = query_network("api.example.com", 443, &caps, &allowed, &[], &[]);
        assert!(matches!(result, QueryResult::Allowed { .. }));

        match query_network("evil.com", 443, &caps, &allowed, &[], &[]) {
            QueryResult::Denied {
                reason,
                suggested_flag,
                ..
            } => {
                assert_eq!(reason, "proxy_filtered");
                assert_eq!(suggested_flag.as_deref(), Some("--allow-domain evil.com"));
            }
            _ => panic!("expected denied result"),
        }
    }

    #[test]
    fn test_query_network_proxy_wildcard_and_bare_domain() {
        let caps = CapabilitySet::new().set_network_mode(nono::NetworkMode::ProxyOnly {
            port: 0,
            bind_ports: vec![],
        });
        let allowed = vec!["*.example.com".to_string()];

        assert!(matches!(
            query_network("sub.example.com", 443, &caps, &allowed, &[], &[]),
            QueryResult::Allowed { .. }
        ));
        // *.example.com must NOT match bare example.com (mirrors HostFilter)
        assert!(matches!(
            query_network("example.com", 443, &caps, &allowed, &[], &[]),
            QueryResult::Denied { .. }
        ));
    }

    #[test]
    fn test_query_network_proxy_no_domain_filter() {
        let caps = CapabilitySet::new().set_network_mode(nono::NetworkMode::ProxyOnly {
            port: 0,
            bind_ports: vec![],
        });
        assert!(matches!(
            query_network("anything.com", 443, &caps, &[], &[], &[]),
            QueryResult::Allowed { .. }
        ));
    }

    #[test]
    fn test_query_network_proxy_denies_cloud_metadata() {
        let caps = CapabilitySet::new().set_network_mode(nono::NetworkMode::ProxyOnly {
            port: 0,
            bind_ports: vec![],
        });
        // Cloud metadata endpoints are denied even with an empty allowlist
        assert!(matches!(
            query_network("169.254.169.254", 80, &caps, &[], &[], &[]),
            QueryResult::Denied { .. }
        ));
        // Also denied even if explicitly in the allowlist
        let allowed = vec!["169.254.169.254".to_string()];
        assert!(matches!(
            query_network("169.254.169.254", 80, &caps, &allowed, &[], &[]),
            QueryResult::Denied { .. }
        ));
    }

    /// Phase 122 D-06: a malformed allowlist is reported as denied, never
    /// silently widened to allow-all.
    #[test]
    fn test_query_network_invalid_allowlist_is_denied_not_allow_all() {
        let caps = CapabilitySet::new().set_network_mode(nono::NetworkMode::ProxyOnly {
            port: 0,
            bind_ports: vec![],
        });
        for bad in ["api.good.com:443", "*evil.com"] {
            let allowed = vec![bad.to_string()];
            match query_network("anything.example.org", 443, &caps, &allowed, &[], &[]) {
                QueryResult::Denied { reason, .. } => assert_eq!(reason, "invalid_allowlist"),
                other => panic!("expected invalid_allowlist denial for {bad:?}, got {other:?}"),
            }
        }
    }

    /// Phase 122 WR-03: `nono why --host` honours the deny list (bare and
    /// port-scoped, wildcard, IPv4-mapped spelling) and never reports Allow
    /// for a denied host.
    #[test]
    fn test_query_network_applies_deny_list() {
        let caps = CapabilitySet::new().set_network_mode(nono::NetworkMode::ProxyOnly {
            port: 0,
            bind_ports: vec![],
        });
        let denied = vec![
            "evil.com".to_string(),
            "api.good.com:443".to_string(),
            "*.ads.example.com".to_string(),
            "10.0.0.5".to_string(),
        ];
        for allowed in [vec![], vec!["*".to_string()]] {
            for (host, port, want_denied) in [
                ("evil.com", 443, true),
                ("EVIL.com.", 80, true),
                ("api.good.com", 443, true),
                ("api.good.com", 80, false),
                ("t.ads.example.com", 443, true),
                ("[::ffff:10.0.0.5]", 443, true),
                ("other.example.org", 443, false),
            ] {
                let result = query_network(host, port, &caps, &allowed, &denied, &[]);
                let is_denied = matches!(result, QueryResult::Denied { .. });
                assert_eq!(is_denied, want_denied, "{host}:{port} -> {result:?}");
            }
        }
    }

    #[test]
    fn test_query_network_invalid_denylist_is_denied() {
        let caps = CapabilitySet::new().set_network_mode(nono::NetworkMode::ProxyOnly {
            port: 0,
            bind_ports: vec![],
        });
        match query_network(
            "anything.example.org",
            443,
            &caps,
            &[],
            &["*evil.com".to_string()],
            &[],
        ) {
            QueryResult::Denied { reason, .. } => assert_eq!(reason, "invalid_denylist"),
            other => panic!("expected invalid_denylist, got {other:?}"),
        }
    }

    #[test]
    fn test_query_network_url_extracts_domain() {
        let caps = CapabilitySet::new().set_network_mode(nono::NetworkMode::ProxyOnly {
            port: 0,
            bind_ports: vec![],
        });
        let allowed = vec!["github.com".to_string()];
        // Full URL should extract domain and match
        assert!(matches!(
            query_network(
                "https://github.com/some/repo",
                443,
                &caps,
                &allowed,
                &[],
                &[]
            ),
            QueryResult::Allowed { .. }
        ));
    }

    #[test]
    fn test_query_network_url_with_endpoint_rules_path_matches() {
        let caps = CapabilitySet::new().set_network_mode(nono::NetworkMode::ProxyOnly {
            port: 0,
            bind_ports: vec![],
        });
        let allowed = vec!["github.com".to_string()];
        let endpoints = vec![crate::sandbox_state::DomainEndpointState {
            domain: "github.com".to_string(),
            endpoints: vec![
                crate::sandbox_state::EndpointRuleState {
                    method: "*".to_string(),
                    path: "/atko-cic/**".to_string(),
                },
                crate::sandbox_state::EndpointRuleState {
                    method: "*".to_string(),
                    path: "/always-further/**".to_string(),
                },
            ],
        }];
        // Path that matches a rule
        let result = query_network(
            "https://github.com/atko-cic/repo",
            443,
            &caps,
            &allowed,
            &[],
            &endpoints,
        );
        assert!(matches!(result, QueryResult::Allowed { .. }));
    }

    #[test]
    fn test_query_network_url_with_endpoint_rules_path_denied() {
        let caps = CapabilitySet::new().set_network_mode(nono::NetworkMode::ProxyOnly {
            port: 0,
            bind_ports: vec![],
        });
        let allowed = vec!["github.com".to_string()];
        let endpoints = vec![crate::sandbox_state::DomainEndpointState {
            domain: "github.com".to_string(),
            endpoints: vec![crate::sandbox_state::EndpointRuleState {
                method: "*".to_string(),
                path: "/atko-cic/**".to_string(),
            }],
        }];
        // Path that does NOT match any rule
        let result = query_network(
            "https://github.com/openai/codex",
            443,
            &caps,
            &allowed,
            &[],
            &endpoints,
        );
        match result {
            QueryResult::Denied {
                reason,
                details,
                endpoint_rules,
                ..
            } => {
                assert_eq!(reason, "endpoint_restricted");
                assert!(details
                    .as_deref()
                    .is_some_and(|d| d.contains("github.com") && d.contains("/openai/codex")));
                let rules = endpoint_rules.expect("expected endpoint rules");
                assert_eq!(rules.len(), 1);
                assert_eq!(rules[0].path, "/atko-cic/**");
            }
            _ => panic!("expected denied result, got: {:?}", result),
        }
    }

    #[test]
    fn test_query_network_bare_domain_with_endpoint_rules_shows_allowed() {
        let caps = CapabilitySet::new().set_network_mode(nono::NetworkMode::ProxyOnly {
            port: 0,
            bind_ports: vec![],
        });
        let allowed = vec!["github.com".to_string()];
        let endpoints = vec![crate::sandbox_state::DomainEndpointState {
            domain: "github.com".to_string(),
            endpoints: vec![crate::sandbox_state::EndpointRuleState {
                method: "*".to_string(),
                path: "/atko-cic/**".to_string(),
            }],
        }];
        // Bare domain (no path) shows allowed with endpoint rules
        let result = query_network("github.com", 443, &caps, &allowed, &[], &endpoints);
        match result {
            QueryResult::Allowed {
                endpoint_rules,
                access,
                ..
            } => {
                let rules = endpoint_rules.expect("expected endpoint rules");
                assert_eq!(rules.len(), 1);
                assert!(access
                    .expect("expected access message")
                    .contains("restricted to 1 endpoint rules"));
            }
            _ => panic!("expected allowed result, got: {:?}", result),
        }
    }

    #[test]
    fn test_parse_host_input_url() {
        let (domain, path) = parse_host_input("https://github.com/openai/codex");
        assert_eq!(domain, "github.com");
        assert_eq!(path.as_deref(), Some("/openai/codex"));
    }

    #[test]
    fn test_parse_host_input_bare_hostname() {
        let (domain, path) = parse_host_input("github.com");
        assert_eq!(domain, "github.com");
        assert_eq!(path, None);
    }

    #[test]
    fn test_parse_host_input_url_root_path() {
        let (domain, path) = parse_host_input("https://api.example.com/");
        assert_eq!(domain, "api.example.com");
        assert_eq!(path, None);
    }

    #[test]
    fn test_path_matches_endpoint_rules_glob() {
        let rules = vec![
            crate::sandbox_state::EndpointRuleState {
                method: "*".to_string(),
                path: "/atko-cic/**".to_string(),
            },
            crate::sandbox_state::EndpointRuleState {
                method: "GET".to_string(),
                path: "/public/*".to_string(),
            },
        ];
        assert!(path_matches_endpoint_rules(
            "/atko-cic/repo/tree/main",
            &rules
        ));
        assert!(path_matches_endpoint_rules("/public/file.txt", &rules));
        assert!(!path_matches_endpoint_rules("/openai/codex", &rules));
        assert!(!path_matches_endpoint_rules("/other/path", &rules));
    }

    #[test]
    fn test_path_matches_empty_rules_allows_all() {
        assert!(path_matches_endpoint_rules("/any/path", &[]));
    }

    // Regression test for nolabs-ai/nono#1828: a single `*` segment must not
    // cross `/` the way `**` does.
    #[test]
    fn ghsa_8r33_single_wildcard_rejects_multi_segment() {
        let rules = vec![crate::sandbox_state::EndpointRuleState {
            method: "*".to_string(),
            path: "/repos/*".to_string(),
        }];
        assert!(path_matches_endpoint_rules("/repos/one", &rules));
        assert!(!path_matches_endpoint_rules("/repos/one/two", &rules));
        assert!(!path_matches_endpoint_rules("/repos/a/b/c/d", &rules));
    }

    #[test]
    fn diagnostic_matcher_star_stops_at_slash() {
        let rules = vec![crate::sandbox_state::EndpointRuleState {
            method: "*".to_string(),
            path: "/v1/*".to_string(),
        }];
        assert!(path_matches_endpoint_rules("/v1/a", &rules));
        assert!(!path_matches_endpoint_rules("/v1/a/b", &rules));
    }

    // ---- Phase 125 plan 02: over-broad grant suggestion guard (APPR-04) ----

    /// Fake home used by the injected-root tests. Never touches the real
    /// environment: the guard is a pure function over injected roots (D-33).
    fn fake_home() -> PathBuf {
        #[cfg(windows)]
        {
            PathBuf::from(r"C:\Users\nono-test-home")
        }
        #[cfg(not(windows))]
        {
            PathBuf::from("/home/nono-test-home")
        }
    }

    fn fake_roots() -> SensitiveRoots {
        let home = fake_home();
        SensitiveRoots {
            fs_roots_extra: Vec::new(),
            app_data: vec![
                home.join("AppData").join("Roaming"),
                home.join("AppData").join("Local"),
                home.join(".config"),
                home.join(".local").join("share"),
            ],
            protected: vec![home.join(".nono")],
            home: vec![home],
        }
    }

    /// Real on-disk roots so `..` and symlinks can actually resolve (CR-02).
    fn real_roots(base: &Path) -> SensitiveRoots {
        SensitiveRoots {
            fs_roots_extra: Vec::new(),
            app_data: vec![base.join("appdata")],
            protected: vec![base.join("appdata").join("nono")],
            home: vec![base.join("home")],
        }
    }

    /// Test helper: the `(flag, target)` of a decision that must be a grant.
    fn grant_parts(
        path: &Path,
        requested: AccessMode,
        roots: &SensitiveRoots,
        unresolved: bool,
    ) -> (&'static str, PathBuf) {
        match decide_grant_with(path, requested, roots, unresolved) {
            GrantDecision::Grant { flag, target, .. } => (flag, target),
            refused => panic!("expected a grant for {path:?}, got {refused:?}"),
        }
    }

    fn refusal_of(
        path: &Path,
        requested: AccessMode,
        roots: &SensitiveRoots,
        unresolved: bool,
    ) -> Option<RefusalReason> {
        decide_grant_with(path, requested, roots, unresolved).refusal()
    }

    /// WR-03: an EXISTING directory that is a sensitive root must not become a
    /// copy-paste grant; an existing ordinary directory or file still can.
    #[test]
    fn existing_sensitive_directory_suggestion_is_over_broad() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().canonicalize().expect("canon");
        std::fs::create_dir_all(base.join("appdata")).expect("mkdir");
        std::fs::create_dir_all(base.join("home").join("proj")).expect("mkdir");
        std::fs::write(base.join("appdata").join("f.txt"), "x").expect("write");
        let roots = real_roots(&base);

        let refused = |p: &Path| {
            refusal_of(p, AccessMode::Read, &roots, false) == Some(RefusalReason::SensitiveRoot)
        };
        assert!(refused(&base.join("appdata")));
        assert!(refused(&base.join("home")));
        assert!(!refused(&base.join("home").join("proj")));
        // A file inside AppData is an exact-file grant, not a widening.
        assert_eq!(
            refusal_of(
                &base.join("appdata").join("f.txt"),
                AccessMode::Read,
                &roots,
                false
            ),
            None
        );
        // Unresolved roots fail closed.
        assert_eq!(
            refusal_of(
                &base.join("home").join("proj"),
                AccessMode::Read,
                &roots,
                true
            ),
            Some(RefusalReason::Unresolvable)
        );
    }

    /// CR-02: a `..` in a child-controlled stderr path must not hide the
    /// AppData root from the over-broad guard.
    #[test]
    fn guard_resolves_parent_dir_before_classifying() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().canonicalize().expect("canon");
        std::fs::create_dir_all(base.join("appdata").join("gh")).expect("mkdir");
        std::fs::create_dir_all(base.join("home")).expect("mkdir");
        let roots = real_roots(&base);

        let dotdot = base.join("appdata").join("gh").join("..");
        assert!(
            is_over_broad_parent(&dotdot, &roots, false),
            "gh/.. is the AppData root and must be refused"
        );

        let missing = base.join("appdata").join("gh").join("..").join("newfile");
        let (flag, target) = grant_parts(&missing, AccessMode::Write, &roots, false);
        assert_eq!(flag, "--write-file", "must not widen to the AppData root");
        assert!(
            !target
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir)),
            "suggestion must not carry `..`: {target:?}"
        );
        assert_eq!(
            strip_verbatim_prefix(&target),
            strip_verbatim_prefix(&base.join("appdata").join("newfile"))
        );
    }

    /// CR-02: a `..` that cannot be resolved (nonexistent component) is
    /// refused, never classified lexically.
    #[test]
    fn guard_refuses_unresolvable_parent_dir() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().canonicalize().expect("canon");
        std::fs::create_dir_all(base.join("appdata")).expect("mkdir");
        let roots = real_roots(&base);

        let path = base.join("appdata").join("nope").join("..").join("x");
        // R2: whatever the platform does with the surviving `..` (Unix keeps it
        // and refuses; Windows collapses it lexically), no grant may carry it.
        match decide_grant_with(&path, AccessMode::Write, &roots, false) {
            GrantDecision::Grant { flag, target, .. } => {
                assert_eq!(flag, "--write-file");
                assert!(!has_parent_dir(&target), "grant carries `..`: {target:?}");
            }
            GrantDecision::Refused { reason, target } => {
                assert_eq!(reason, RefusalReason::Unresolvable);
                assert!(has_parent_dir(&target) || cfg!(windows));
            }
        }
        #[cfg(unix)]
        assert_eq!(
            refusal_of(&path, AccessMode::Write, &roots, false),
            Some(RefusalReason::Unresolvable)
        );
        assert!(is_over_broad_parent(
            &base.join("appdata").join("nope").join(".."),
            &roots,
            false
        ));
    }

    /// CR-02: a symlinked parent that points at a sensitive root is resolved.
    #[cfg(unix)]
    #[test]
    fn guard_resolves_symlinked_parent() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().canonicalize().expect("canon");
        std::fs::create_dir_all(base.join("appdata")).expect("mkdir");
        std::fs::create_dir_all(base.join("ws")).expect("mkdir");
        std::os::unix::fs::symlink(base.join("appdata"), base.join("ws").join("l")).expect("ln");
        let roots = real_roots(&base);

        let path = base.join("ws").join("l").join("new");
        let (flag, target) = grant_parts(&path, AccessMode::Write, &roots, false);
        assert_eq!(flag, "--write-file");
        // R1: the emitted target is the canonical value that was classified,
        // never the symlink-bearing spelling.
        assert_eq!(target, base.join("appdata").join("new"));
        assert!(is_over_broad_parent(
            &base.join("ws").join("l"),
            &roots,
            false
        ));
    }

    /// R1 (REVIEW-2 CR-01): the value that is classified is exactly the value
    /// that is emitted, so an existing target is emitted in canonical form,
    /// never in the raw spelling the agent supplied.
    #[test]
    fn decision_emits_canonical_value_for_existing_target() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().canonicalize().expect("canon");
        let sub = base.join("proj").join("sub");
        std::fs::create_dir_all(&sub).expect("mkdir");
        std::fs::create_dir_all(base.join("home")).expect("mkdir");
        let roots = real_roots(&base);

        // An alias spelling that resolves to `sub`: `sub/../sub` on Unix (Rust
        // collapses `..` lexically on verbatim Windows paths, so a differently
        // cased spelling is the Windows alias). The emitted target must be the
        // canonical `sub`, never the alias.
        #[cfg(windows)]
        let raw = base.join("PROJ").join("SUB");
        #[cfg(not(windows))]
        let raw = sub.join("..").join("sub");
        match decide_grant_with(&raw, AccessMode::Write, &roots, false) {
            GrantDecision::Grant {
                flag,
                target,
                is_file,
            } => {
                assert_eq!(flag, "--write");
                assert!(!is_file);
                assert_eq!(strip_verbatim_prefix(&target), strip_verbatim_prefix(&sub));
                assert!(!has_parent_dir(&target), "raw spelling leaked: {target:?}");
            }
            other => panic!("expected a grant, got {other:?}"),
        }
        let existing = decide_existing_grant_with(&raw, false, AccessMode::Write, &roots, false);
        assert_eq!(
            strip_verbatim_prefix(existing.target()),
            strip_verbatim_prefix(&sub)
        );
    }

    /// R1 (REVIEW-2 CR-01): an agent-writable symlink to an ordinary directory
    /// is never persisted or suggested by its link spelling, so re-pointing the
    /// link later cannot change what was approved.
    #[cfg(unix)]
    #[test]
    fn symlink_spelling_is_never_emitted() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().canonicalize().expect("canon");
        let real = base.join("elsewhere");
        std::fs::create_dir_all(&real).expect("mkdir");
        std::fs::create_dir_all(base.join("ws")).expect("mkdir");
        std::os::unix::fs::symlink(&real, base.join("ws").join("l")).expect("ln");
        let roots = real_roots(&base);

        // Existing symlink target.
        let existing =
            decide_grant_with(&base.join("ws").join("l"), AccessMode::Write, &roots, false);
        assert_eq!(existing.target(), real.as_path(), "{existing:?}");
        assert_eq!(existing.refusal(), None);

        // Nonexistent child behind the symlink widens to the CANONICAL parent.
        let child = base.join("ws").join("l").join("new");
        let missing = decide_grant_with(&child, AccessMode::Write, &roots, false);
        assert_eq!(missing.target(), real.as_path(), "{missing:?}");
        assert!(
            !missing
                .flag_string()
                .expect("grant")
                .contains(&base.join("ws").display().to_string()),
            "link spelling leaked: {missing:?}"
        );
    }

    /// R2 / IN-01 (REVIEW-2): a `..` that survives canonicalization yields NO
    /// grant at all, not the raw path.
    #[cfg(unix)]
    #[test]
    fn surviving_parent_dir_emits_no_grant() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().canonicalize().expect("canon");
        std::fs::create_dir_all(base.join("proj")).expect("mkdir");
        let roots = real_roots(&base);

        let path = base.join("proj").join("nope").join("..").join("x");
        let decision = decide_grant_with(&path, AccessMode::Write, &roots, false);
        assert_eq!(decision.refusal(), Some(RefusalReason::Unresolvable));
        assert_eq!(decision.flag_string(), None, "{decision:?}");
        assert!(decision.refusal_note().is_some());
    }

    /// R1 residual (REVIEW-3 WR-04): a DANGLING symlink leaf is neither
    /// emitted nor saved by its link spelling, because the link could later be
    /// re-pointed at any existing file.
    #[cfg(unix)]
    #[test]
    fn dangling_symlink_leaf_is_refused_not_emitted() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().canonicalize().expect("canon");
        std::fs::create_dir_all(base.join("home")).expect("mkdir");
        std::fs::create_dir_all(base.join("ws")).expect("mkdir");
        let roots = real_roots(&base);
        let gone = base.join("outside").join("gone");
        // Dangling link directly in a sensitive root (the fallback would emit
        // `--write-file <home>/dangling`), and one in an ordinary directory.
        for parent in ["home", "ws"] {
            let link = base.join(parent).join("dangling");
            std::os::unix::fs::symlink(&gone, &link).expect("ln");
            let fresh = decide_grant_with(&link, AccessMode::Write, &roots, false);
            assert_eq!(
                fresh.refusal(),
                Some(RefusalReason::Unresolvable),
                "{fresh:?}"
            );
            assert_eq!(fresh.flag_string(), None, "{fresh:?}");
            let known = decide_existing_grant_with(&link, true, AccessMode::Write, &roots, false);
            assert_eq!(
                known.refusal(),
                Some(RefusalReason::Unresolvable),
                "{known:?}"
            );
            assert_eq!(known.flag_string(), None, "{known:?}");
        }
    }

    /// REVIEW-3 CR-01: observed (learn) accesses are classified one by one,
    /// before any merge. A refused root is reported, not silently dropped; a
    /// missing write under it is the exact file (D-16); a missing write in an
    /// ordinary directory still widens to that directory.
    #[test]
    fn observed_accesses_are_classified_before_merge_and_refusals_reported() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().canonicalize().expect("canon");
        let home = base.join("home");
        std::fs::create_dir_all(home.join("proj")).expect("mkdir");
        std::fs::write(home.join("proj").join("a.txt"), "a").expect("write");
        let roots = real_roots(&base);
        let out = classify_observed_accesses_with(
            vec![
                (home.clone(), AccessMode::Read),
                (home.join(".hist"), AccessMode::Write),
                (home.join("proj").join("a.txt"), AccessMode::Read),
                (home.join("proj").join("new.txt"), AccessMode::Write),
            ],
            &roots,
            false,
        );
        let s = |p: &Path| strip_verbatim_prefix(p);
        assert_eq!(
            out.refused,
            vec![(s(&home), RefusalReason::SensitiveRoot)],
            "{out:?}"
        );
        assert!(
            out.granted
                .contains(&(s(&home.join(".hist")), true, AccessMode::Write)),
            "{out:?}"
        );
        assert!(
            out.granted
                .contains(&(s(&home.join("proj").join("a.txt")), true, AccessMode::Read)),
            "{out:?}"
        );
        assert!(
            out.granted
                .contains(&(s(&home.join("proj")), false, AccessMode::Write)),
            "{out:?}"
        );

        // Unresolved roots: every entry is refused AND reported.
        let out = classify_observed_accesses_with(
            vec![(home.join("proj").join("a.txt"), AccessMode::Read)],
            &roots,
            true,
        );
        assert!(out.granted.is_empty(), "{out:?}");
        assert_eq!(out.refused.len(), 1, "{out:?}");
        assert_eq!(out.refused[0].1, RefusalReason::Unresolvable);

        // The known-kind batch form reports refusals too.
        let out =
            grantable_targets_with(vec![(home.clone(), false, AccessMode::Read)], &roots, false);
        assert!(out.granted.is_empty(), "{out:?}");
        assert_eq!(out.refused, vec![(s(&home), RefusalReason::SensitiveRoot)]);
    }

    /// R3 + R4 (REVIEW-2 WR-01/WR-02): sensitive-root refusal covers existing
    /// and missing targets, and each refusal has its own truthful reason.
    #[test]
    fn refusal_reasons_are_distinct_and_truthful() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().canonicalize().expect("canon");
        std::fs::create_dir_all(base.join("appdata").join("nono")).expect("mkdir");
        std::fs::create_dir_all(base.join("home").join("proj")).expect("mkdir");
        let roots = real_roots(&base);
        let reason = |p: PathBuf| refusal_of(&p, AccessMode::Write, &roots, false);

        // An existing AppData root CONTAINS the protected root but is not itself
        // protected state: it is a sensitive root (not "protected nono state").
        assert_eq!(
            reason(base.join("appdata")),
            Some(RefusalReason::SensitiveRoot)
        );
        assert_eq!(
            reason(base.join("home")),
            Some(RefusalReason::SensitiveRoot)
        );
        // Inside the protected root (existing or not) IS protected nono state.
        assert_eq!(
            reason(base.join("appdata").join("nono")),
            Some(RefusalReason::ProtectedState)
        );
        assert_eq!(
            reason(base.join("appdata").join("nono").join("new")),
            Some(RefusalReason::ProtectedState)
        );
        // An ordinary project directory and a missing child of home are grantable.
        assert_eq!(reason(base.join("home").join("proj")), None);
        assert_eq!(reason(base.join("home").join("newfile")), None);

        let protected = RefusalReason::ProtectedState.describe();
        let broad = RefusalReason::SensitiveRoot.describe();
        let unresolved = RefusalReason::Unresolvable.describe();
        assert!(protected.contains("protected nono state"));
        assert!(!broad.contains("protected nono state"), "{broad}");
        assert!(!unresolved.contains("protected nono state"), "{unresolved}");
        // REVIEW-3 WR-03: describe() is shown where NO grant exists (`nono why`,
        // profile save, observed denials), so it never claims one.
        assert!(
            broad.contains("home, system or application-data root"),
            "{broad}"
        );
        assert!(!broad.contains("narrow the existing"), "{broad}");
        assert!(
            !unresolved.contains("home, system or application-data"),
            "{unresolved}"
        );
    }

    /// R3 (REVIEW-2 WR-02): `nono why` (the Windows surface) on an EXISTING
    /// sensitive-root directory offers no directory flag, on every platform.
    #[test]
    fn query_path_on_existing_sensitive_root_suggests_no_flag() {
        // Reads the process HOME (directly and via production_sensitive_roots);
        // serialise against the tests that swap HOME (REVIEW-3 WR-05).
        let _env_lock = crate::test_env::lock_env();
        let home =
            dirs::home_dir().expect("precondition: the test host must have a home directory");
        assert!(
            home.is_dir(),
            "precondition: home {home:?} must exist so the existing-target branch is exercised"
        );
        let result =
            query_path(&home, AccessMode::Write, &CapabilitySet::new(), &[]).expect("query_path");
        match result {
            QueryResult::Denied {
                suggested_flag,
                details,
                ..
            } => {
                assert_eq!(suggested_flag, None, "home must not be offered as a grant");
                let details = details.expect("details");
                // REVIEW-3 WR-03: no capability exists, so no "existing broad
                // grant" may be cited.
                assert!(
                    details.contains("home, system or application-data root"),
                    "details: {details}"
                );
                assert!(
                    !details.contains("narrow the existing"),
                    "details: {details}"
                );
            }
            other => panic!("expected Denied, got {other:?}"),
        }
    }

    #[test]
    fn suggested_flag_drive_root() {
        #[cfg(windows)]
        let missing = PathBuf::from(r"C:\nono-test-missing-x.txt");
        #[cfg(not(windows))]
        let missing = PathBuf::from("/nono-test-missing-x.txt");
        assert!(!missing.exists(), "fixture must be missing");

        let (flag, target) = grant_parts(&missing, AccessMode::Write, &fake_roots(), false);
        assert_eq!(target, missing, "must suggest the exact path, not a root");
        assert_eq!(
            flag, "--write-file",
            "a missing file target uses the -file flag"
        );
    }

    #[test]
    fn suggested_flag_home_child() {
        let missing = fake_home().join("newfile");
        let (flag, target) = grant_parts(&missing, AccessMode::Write, &fake_roots(), false);
        assert_eq!(target, missing, "must not widen to the home directory");
        assert_eq!(flag, "--write-file");
    }

    #[test]
    fn suggested_flag_users_parent() {
        let users = fake_home()
            .parent()
            .expect("home has a parent")
            .to_path_buf();
        let missing = users.join("nono-test-missing-user");
        let (flag, target) = grant_parts(&missing, AccessMode::ReadWrite, &fake_roots(), false);
        assert_eq!(target, missing, "must not widen to the home parent");
        assert_eq!(flag, "--allow-file");
    }

    /// Gap test (125-10): every sensitive-root class must refuse on its own. The
    /// fake AppData roots sit under home, so before this test a parent of home
    /// was refused twice over and dropping the home chain went unnoticed.
    #[test]
    fn guard_home_parent_refused_by_home_root_alone() {
        let home = fake_home();
        let roots = SensitiveRoots {
            home: vec![home.clone()],
            ..SensitiveRoots::default()
        };
        let users = home.parent().expect("home has a parent");
        assert!(
            is_over_broad_parent(users, &roots, false),
            "the parent of home is as broad as home itself"
        );
        assert!(
            !is_over_broad_parent(&users.join("someone-else"), &roots, false),
            "an unrelated sibling of home is not over-broad"
        );
    }

    /// Gap test (125-10): a drive root that holds no sensitive root is still a
    /// filesystem root. The fake roots all live on `C:`, so only the structural
    /// check can refuse `D:\`.
    #[cfg(windows)]
    #[test]
    fn guard_drive_root_refused_without_a_root_beneath_it() {
        let roots = fake_roots();
        for root in [r"D:\", "D:", r"\\?\D:\"] {
            assert!(
                is_over_broad_parent(Path::new(root), &roots, false),
                "{root} is a drive root"
            );
        }
        assert!(
            !is_over_broad_parent(Path::new(r"D:\work\project"), &roots, false),
            "a project directory on another drive stays grantable"
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn existing_target_sensitive_root_returns_none() {
        let roots = fake_roots();
        let home = fake_home();
        let flag = |target: &Path, unresolved: bool| {
            decide_existing_grant_with(target, false, AccessMode::Write, &roots, unresolved)
                .flag_string()
        };
        // D-26: an existing grant on a sensitive root is never echoed as a flag.
        assert_eq!(flag(&home, false), None);
        assert_eq!(flag(Path::new("/"), false), None);
        // R4: a protected root is a protected-state refusal.
        assert_eq!(
            decide_existing_grant_with(
                &home.join(".nono"),
                false,
                AccessMode::Write,
                &roots,
                false
            )
            .refusal(),
            Some(RefusalReason::ProtectedState)
        );
        // Unresolved roots fail closed.
        assert_eq!(flag(Path::new("/srv/proj"), true), None);
        // A project directory still gets the upgrade flag.
        assert_eq!(
            flag(&home.join("proj"), false).as_deref(),
            Some("--write /home/nono-test-home/proj")
        );
    }

    #[test]
    fn guard_nested_project_dir_still_widens() {
        let dir = tempdir().expect("tempdir");
        let project = dir.path().join("proj").join("src");
        std::fs::create_dir_all(&project).expect("create nested dir");
        let missing = project.join("new.txt");

        let (flag, target) = grant_parts(&missing, AccessMode::Write, &fake_roots(), false);
        assert_eq!(target, project, "a non-sensitive parent still widens");
        assert_eq!(flag, "--write");
    }

    #[test]
    fn guard_unresolved_roots_fail_closed() {
        let dir = tempdir().expect("tempdir");
        let missing = dir.path().join("new.txt");
        // Unresolved roots: no classification is possible, so nothing is emitted.
        assert_eq!(
            refusal_of(
                &missing,
                AccessMode::Write,
                &SensitiveRoots::default(),
                true
            ),
            Some(RefusalReason::Unresolvable)
        );
        assert!(is_over_broad_parent(
            dir.path(),
            &SensitiveRoots::default(),
            true
        ));
        // Resolved-but-empty roots do not fail closed for an ordinary directory.
        assert!(!is_over_broad_parent(
            dir.path(),
            &SensitiveRoots::default(),
            false
        ));
    }

    #[test]
    fn guard_appdata_roots() {
        let roots = fake_roots();
        for root in &roots.app_data {
            assert!(is_over_broad_parent(root, &roots, false), "{root:?}");
            // A per-application directory beneath AppData is not itself a root.
            assert!(
                !is_over_broad_parent(&root.join("MyApp"), &roots, false),
                "{root:?}"
            );
        }
        // The directory that CONTAINS the AppData roots is just as broad.
        let home = fake_home();
        assert!(is_over_broad_parent(&home.join("AppData"), &roots, false));
    }

    #[test]
    fn guard_protected_root_parent_and_child() {
        let mut roots = fake_roots();
        let custom = fake_home().join("work").join("nono-state");
        roots.protected.push(custom.clone());
        // Inside a protected root.
        assert!(is_over_broad_parent(&custom, &roots, false));
        assert!(is_over_broad_parent(
            &custom.join("sessions"),
            &roots,
            false
        ));
        // A directory CONTAINING a protected root.
        assert!(is_over_broad_parent(
            custom.parent().expect("custom has a parent"),
            &roots,
            false
        ));
        // An unrelated sibling is fine.
        assert!(!is_over_broad_parent(
            &fake_home().join("work").join("other"),
            &roots,
            false
        ));
    }

    #[cfg(unix)]
    #[test]
    fn guard_filesystem_root_unix() {
        assert!(is_over_broad_parent(Path::new("/"), &fake_roots(), false));
        assert!(is_over_broad_parent(
            Path::new("/home"),
            &fake_roots(),
            false
        ));
        assert!(!is_over_broad_parent(
            Path::new("/srv/project"),
            &fake_roots(),
            false
        ));
    }

    #[cfg(windows)]
    #[test]
    fn guard_unc_share_root() {
        // No protected roots: resolving a non-root UNC path would canonicalize
        // it over the network, and this test is a pure structural check.
        let mut roots = fake_roots();
        roots.protected.clear();
        for root in [
            r"C:\",
            r"C:",
            r"D:\",
            r"\\srv\share",
            r"\\srv\share\",
            r"\\srv",
            r"\\?\UNC\srv\share",
            r"\\.\",
            r"\",
        ] {
            assert!(
                is_over_broad_parent(Path::new(root), &roots, false),
                "{root}"
            );
        }
        assert!(!is_over_broad_parent(
            Path::new(r"\\srv\share\dir"),
            &roots,
            false
        ));
        assert!(!is_over_broad_parent(Path::new(r"D:\work"), &roots, false));
    }

    #[cfg(windows)]
    #[test]
    fn guard_verbatim_prefix_normalized_both_sides() {
        let roots = fake_roots();
        // Verbatim parent against plain stored roots.
        assert!(is_over_broad_parent(
            Path::new(r"\\?\C:\Users\nono-test-home"),
            &roots,
            false
        ));
        assert!(is_over_broad_parent(
            Path::new(r"\\?\C:\Users"),
            &roots,
            false
        ));
        assert!(is_over_broad_parent(Path::new(r"\\?\C:\"), &roots, false));
        assert!(is_over_broad_parent(
            Path::new(r"\\?\C:\Users\nono-test-home\.nono\sessions"),
            &roots,
            false
        ));
        // Plain parent against verbatim stored roots.
        let verbatim = SensitiveRoots {
            fs_roots_extra: Vec::new(),
            home: vec![PathBuf::from(r"\\?\C:\Users\nono-test-home")],
            app_data: Vec::new(),
            protected: vec![PathBuf::from(r"\\?\C:\Users\nono-test-home\.nono")],
        };
        assert!(is_over_broad_parent(
            Path::new(r"C:\Users\nono-test-home"),
            &verbatim,
            false
        ));
        assert!(is_over_broad_parent(
            Path::new(r"C:\Users\nono-test-home\.nono"),
            &verbatim,
            false
        ));
    }

    /// Gap test (125-10): with no protected roots to catch it, a verbatim stored home must
    /// still be normalized before the component comparison.
    #[cfg(windows)]
    #[test]
    fn guard_verbatim_home_root_normalized_without_protected_roots() {
        let verbatim_home = SensitiveRoots {
            home: vec![PathBuf::from(r"\\?\C:\Users\nono-test-home")],
            ..SensitiveRoots::default()
        };
        assert!(is_over_broad_parent(
            Path::new(r"C:\Users\nono-test-home"),
            &verbatim_home,
            false
        ));
        assert!(is_over_broad_parent(
            Path::new(r"C:\Users"),
            &verbatim_home,
            false
        ));
        assert!(!is_over_broad_parent(
            Path::new(r"C:\Users\someone-else"),
            &verbatim_home,
            false
        ));
        // The other direction: a verbatim parent against a plain stored home.
        let plain_home = SensitiveRoots {
            home: vec![PathBuf::from(r"C:\Users\nono-test-home")],
            ..SensitiveRoots::default()
        };
        assert!(is_over_broad_parent(
            Path::new(r"\\?\C:\Users\nono-test-home"),
            &plain_home,
            false
        ));
        assert!(is_over_broad_parent(
            Path::new(r"\\?\C:\Users"),
            &plain_home,
            false
        ));
    }

    #[cfg(windows)]
    #[test]
    fn guard_case_insensitive_components() {
        let roots = fake_roots();
        assert!(is_over_broad_parent(Path::new(r"C:\USERS"), &roots, false));
        assert!(is_over_broad_parent(
            Path::new(r"c:\users\NONO-TEST-HOME"),
            &roots,
            false
        ));
        assert!(is_over_broad_parent(
            Path::new(r"C:\Users\nono-test-home\APPDATA\roaming"),
            &roots,
            false
        ));
    }

    #[test]
    fn shell_safe_hostname_accepts_strict_alphabet() {
        for ok in ["example.com", "a-b_c.d", "*.example.com", "localhost", "A1"] {
            assert!(is_shell_safe_hostname(ok), "{ok}");
        }
    }

    #[test]
    fn shell_safe_hostname_rejects_metacharacters() {
        for bad in [
            "", "a b", "a;rm", "$(x)", "`x`", "a'b", "a\"b", "a\nb", "[::1]", "a|b", "a&b", "a>b",
        ] {
            assert!(!is_shell_safe_hostname(bad), "{bad:?}");
        }
    }

    #[test]
    fn allow_domain_suggestion_omitted_for_unsafe() {
        assert_eq!(allow_domain_suggestion("a;b", None), None);
        assert_eq!(allow_domain_suggestion("a;b", Some("/ok")), None);
        // D-34: an unsafe URL path yields no suggestion, never a widened bare-host one.
        assert_eq!(allow_domain_suggestion("example.com", Some("/x;y")), None);
        assert_eq!(allow_domain_suggestion("example.com", Some("/$(x)")), None);
        assert_eq!(
            allow_domain_suggestion("example.com", Some("/a/b")).as_deref(),
            Some("--allow-domain https://example.com/a/b")
        );
        assert_eq!(
            allow_domain_suggestion("example.com", None).as_deref(),
            Some("--allow-domain example.com")
        );
    }

    #[test]
    fn query_network_unsafe_host_yields_no_suggestion() {
        let caps = CapabilitySet::new().block_network();
        match query_network("a;b", 443, &caps, &[], &[], &[]) {
            QueryResult::Denied { suggested_flag, .. } => {
                assert_eq!(suggested_flag, None, "unsafe host must not be offered");
            }
            other => panic!("expected Denied, got {other:?}"),
        }
        match query_network("example.com", 443, &caps, &[], &[], &[]) {
            QueryResult::Denied { suggested_flag, .. } => {
                assert_eq!(
                    suggested_flag.as_deref(),
                    Some("--allow-domain example.com")
                );
            }
            other => panic!("expected Denied, got {other:?}"),
        }
    }

    /// D-04: one deny/allow evaluation for every network mode (host:port
    /// first, then bare host), asserted over a single table.
    #[test]
    fn deny_domain_host_port_then_bare() {
        let modes = [
            ("allow_all", nono::NetworkMode::AllowAll),
            (
                "proxy_only",
                nono::NetworkMode::ProxyOnly {
                    port: 0,
                    bind_ports: vec![],
                },
            ),
        ];
        // (allowed, denied, host, port, expect_denied)
        type Row<'a> = (&'a [&'a str], &'a [&'a str], &'a str, u16, bool);
        let table: &[Row] = &[
            (&[], &["evil.com"], "evil.com", 443, true),
            (&[], &["evil.com:8443"], "evil.com", 8443, true),
            (&[], &["evil.com:8443"], "evil.com", 443, false),
            (
                &["*.example.com"],
                &["bad.example.com:8443"],
                "bad.example.com",
                8443,
                true,
            ),
            (
                &["*.example.com"],
                &["bad.example.com:8443"],
                "bad.example.com",
                443,
                false,
            ),
            (&["api.example.com"], &[], "other.com", 443, true),
        ];
        for (label, mode) in &modes {
            for (allowed, denied, host, port, expect_denied) in table {
                let caps = CapabilitySet::new().set_network_mode(mode.clone());
                let a: Vec<String> = allowed.iter().map(|s| s.to_string()).collect();
                let d: Vec<String> = denied.iter().map(|s| s.to_string()).collect();
                let got = matches!(
                    query_network(host, *port, &caps, &a, &d, &[]),
                    QueryResult::Denied { .. }
                );
                assert_eq!(
                    got, *expect_denied,
                    "{label}: {allowed:?} {denied:?} {host}:{port}"
                );
            }
        }
    }

    #[test]
    fn allow_all_honours_denied_domains() {
        let caps = CapabilitySet::new();
        match query_network("evil.com", 443, &caps, &[], &["evil.com".to_string()], &[]) {
            QueryResult::Denied { reason, .. } => assert_eq!(reason, "domain_deny"),
            other => panic!("expected Denied, got {other:?}"),
        }
        assert!(matches!(
            query_network("fine.com", 443, &caps, &[], &["evil.com".to_string()], &[]),
            QueryResult::Allowed { .. }
        ));
    }

    #[test]
    fn allow_all_honours_allowed_domain_list() {
        let caps = CapabilitySet::new();
        let allowed = vec!["api.example.com".to_string()];
        assert!(matches!(
            query_network("api.example.com", 443, &caps, &allowed, &[], &[]),
            QueryResult::Allowed { .. }
        ));
        assert!(matches!(
            query_network("evil.com", 443, &caps, &allowed, &[], &[]),
            QueryResult::Denied { .. }
        ));
    }

    /// One allowlisted grant-flag formatting site.
    struct SuggestionSite {
        /// Path suffix (forward slashes) of the file containing the site.
        file: &'static str,
        /// Substring identifying the production line.
        marker: &'static str,
        /// Token that must appear in the same file's production code, proving
        /// the named guard is actually wired in (None = exact-path echo).
        guard: Option<&'static str>,
        /// Why this site cannot widen a grant.
        why: &'static str,
    }

    /// Why the learn summary lines cannot widen a grant.
    const LEARN_SUMMARY_WHY: &str = "learn summary: prints the private LearnResult grant sets, which only record_observed -> grant_set_mut fills, from choke-point output (sink check: learn_sink_violations)";

    /// Why the core legacy `IpcDenialRecord::suggested_flag` cannot widen.
    const CORE_LEGACY_WHY: &str = "core legacy (deprecated) IpcDenialRecord::suggested_flag: exact echo of the caller-built GrantPath (suggested_flag_parts returns the input path unchanged); the library is policy-free and IpcDenialRecord::new is fed only socket remediations today";

    const SUGGESTION_SITES: &[SuggestionSite] = &[
        SuggestionSite {
            file: "nono-cli/src/query_ext.rs",
            marker: "format!(\"{flag} {}\", target.display())",
            guard: Some("flag: grant_flag(requested, is_file),"),
            why: "GrantDecision::flag_string is the ONLY path-grant flag formatter; a Grant is built only by check_target, from the canonical target it classified",
        },
        SuggestionSite {
            file: "nono-cli/src/query_ext.rs",
            marker: "format!(\"{flag} {}\", path.display())",
            guard: None,
            why: "unix-socket remediation echoes the exact denied socket path (not a directory grant)",
        },
        SuggestionSite {
            file: "nono-cli/src/query_ext.rs",
            marker: "--allow-domain",
            guard: Some("is_shell_safe_hostname(domain)"),
            why: "allow_domain_suggestion gates host and URL path on the shell-safe alphabet",
        },
        SuggestionSite {
            file: "nono-cli/src/diagnostic/formatter.rs",
            marker: "--read-file {DISPLAY_PATH}",
            guard: None,
            why: "fixed macOS login keychain file, exact file flag",
        },
        SuggestionSite {
            file: "nono-cli/src/diagnostic/formatter.rs",
            marker: "{flag} {display_path}",
            guard: None,
            why: "fixed macOS login keychain path, flag chosen from the file type",
        },
        SuggestionSite {
            file: "nono-cli/src/launch_runtime.rs",
            marker: "Add --allow {}",
            guard: None,
            why: "echoes the operator own --rollback-dest argument verbatim",
        },
        SuggestionSite {
            file: "nono-cli/src/sandbox_prepare.rs",
            marker: "missing.push(format!(\"--",
            guard: None,
            why: "echoes the operator own missing CLI grant argument verbatim",
        },
        SuggestionSite {
            file: "nono-cli/src/learn.rs",
            marker: r#"            "--read","#,
            guard: Some("fn grant_set_mut("),
            why: LEARN_SUMMARY_WHY,
        },
        SuggestionSite {
            file: "nono-cli/src/learn.rs",
            marker: r#"            "--read-file","#,
            guard: Some("fn grant_set_mut("),
            why: LEARN_SUMMARY_WHY,
        },
        SuggestionSite {
            file: "nono-cli/src/learn.rs",
            marker: r#"            "--write","#,
            guard: Some("fn grant_set_mut("),
            why: LEARN_SUMMARY_WHY,
        },
        SuggestionSite {
            file: "nono-cli/src/learn.rs",
            marker: r#"            "--write-file","#,
            guard: Some("fn grant_set_mut("),
            why: LEARN_SUMMARY_WHY,
        },
        SuggestionSite {
            file: "nono-cli/src/learn.rs",
            marker: r#"            "--allow","#,
            guard: Some("fn grant_set_mut("),
            why: LEARN_SUMMARY_WHY,
        },
        SuggestionSite {
            file: "nono-cli/src/learn.rs",
            marker: r#"            "--allow-file","#,
            guard: Some("fn grant_set_mut("),
            why: LEARN_SUMMARY_WHY,
        },
        SuggestionSite {
            file: "nono-cli/src/learn.rs",
            marker: r#"format!("  {} {}", dir_flag, path.display())"#,
            guard: Some("fn grant_set_mut("),
            why: LEARN_SUMMARY_WHY,
        },
        SuggestionSite {
            file: "nono-cli/src/learn.rs",
            marker: r#"format!("  {} {}", file_flag, path.display())"#,
            guard: Some("fn grant_set_mut("),
            why: LEARN_SUMMARY_WHY,
        },
        SuggestionSite {
            file: "nono-cli/src/query_ext.rs",
            marker: r#"=> "--"#,
            guard: Some("fn grant_flag(requested: AccessMode, is_file: bool)"),
            why: "grant_flag: the choke point's own flag table, used only by check_target",
        },
        SuggestionSite {
            file: "nono-cli/src/diagnostic/formatter.rs",
            marker: r#"file_type.is_dir() => "--read","#,
            guard: None,
            why: "flag chosen for the fixed macOS login keychain path (see the `{flag} {display_path}` site)",
        },
        SuggestionSite {
            file: "nono-cli/src/diagnostic/formatter.rs",
            marker: r#"_ => "--read-file","#,
            guard: None,
            why: "flag chosen for the fixed macOS login keychain path (see the `{flag} {display_path}` site)",
        },
        SuggestionSite {
            file: "nono-cli/src/cli_bootstrap.rs",
            marker: r#"Some("--allow-domain"), None)"#,
            guard: None,
            why: "deprecated-flag alias table: names the replacement flag, formats no value",
        },
        SuggestionSite {
            file: "nono-cli/src/trust_cmd.rs",
            marker: r#"sign-policy{keyref_flag} {}"#,
            guard: None,
            why: "trust signing key-reference flag, not a filesystem or network grant",
        },
        SuggestionSite {
            file: "nono/src/diagnostic/codes.rs",
            marker: r#"=> "--"#,
            guard: Some("(flag, path.to_path_buf())"),
            why: CORE_LEGACY_WHY,
        },
        SuggestionSite {
            file: "nono/src/diagnostic/codes.rs",
            marker: r#"format!("{flag} {}", target.display())"#,
            guard: Some("(flag, path.to_path_buf())"),
            why: CORE_LEGACY_WHY,
        },
        SuggestionSite {
            file: "nono/src/diagnostic/codes.rs",
            marker: r#"format!("{flag} {}", path.display())"#,
            guard: None,
            why: "core legacy unix-socket remediation: exact echo of the denied socket path",
        },
        SuggestionSite {
            file: "nono/src/sandbox/windows.rs",
            marker: "--read-file {}",
            guard: None,
            why: "core launch-coverage hint: exact echo of the uncovered exe/interpreter, never its parent",
        },
    ];

    /// Path-grant flag literals (`--allow-domain` is the network sibling).
    const GRANT_FLAGS: [&str; 7] = [
        "--allow",
        "--allow-file",
        "--read",
        "--read-file",
        "--write",
        "--write-file",
        "--allow-domain",
    ];

    /// True when `code` formats a grant flag with a runtime value, or hands a
    /// grant-flag literal to a formatter (REVIEW-3 WR-01: the learn summary
    /// passed `"--read"` as an argument and formatted `"  {} {}", dir_flag`,
    /// neither of which the first heuristic saw). Over-matching is fine:
    /// every hit must then be allowlisted with a reason (fail closed).
    fn formats_grant_flag(code: &str) -> bool {
        // 1. A placeholder named `...flag` followed by a value: `{flag} {`,
        //    `{dir_flag} {`, `{flag}{`, `{flag}={`, `{flag} \"{`.
        let mut rest = code;
        while let Some(i) = rest.find("flag}") {
            let before = &rest[..i];
            let open = before.rfind('{');
            let ident_ok = open.is_some_and(|o| {
                before[o + 1..]
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_')
            });
            let after = &rest[i + "flag}".len()..];
            if ident_ok
                && (after.starts_with(" {")
                    || after.starts_with('{')
                    || after.starts_with("={")
                    || after.starts_with(" \\\"{")
                    || after.starts_with(" '{"))
            {
                return true;
            }
            rest = after;
        }
        // 2. A `format!`/`push` whose arguments include a variable named
        //    `...flag` (`format!("  {} {}", dir_flag, path.display())`).
        if code.contains("format!(") {
            if let Some(args_at) = code.find("\",") {
                let args = &code[args_at + 2..];
                let names_flag = args
                    .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .any(|tok| tok == "flag" || tok.ends_with("_flag"));
                if names_flag {
                    return true;
                }
            }
        }
        // 3. A flag literal followed by a value: `--read {`, `--read={`,
        //    `--read \"{`, `--allow-domain https://{`; or the bare literal as a
        //    whole string argument / concat prefix: `"--read"`, `"--read "`.
        let mut rest = code;
        while let Some(i) = rest.find("--") {
            let tail = &rest[i..];
            let end = tail[2..]
                .find(|c: char| !(c.is_ascii_lowercase() || c == '-'))
                .map(|e| e + 2)
                .unwrap_or(tail.len());
            let ident = &tail[..end];
            let after = &tail[end..];
            let quoted_whole =
                rest[..i].ends_with('"') && (after.starts_with('"') || after.starts_with(" \""));
            if GRANT_FLAGS.contains(&ident)
                && (after.starts_with(" {")
                    || after.starts_with("={")
                    || after.starts_with(" \\\"{")
                    || after.starts_with(" https://{")
                    || quoted_whole)
            {
                return true;
            }
            rest = &tail[2..];
        }
        false
    }

    /// REVIEW-3 WR-01 perturbation proof for the flag-shape detector: each
    /// shape the first heuristic missed is now seen, and plain prose is not.
    #[test]
    fn grant_flag_detector_sees_every_formatting_shape() {
        for hit in [
            r#"        lines.push(format!("  {} {}", dir_flag, path.display()));"#,
            r#"            "--read","#,
            r#"            "--allow-file","#,
            r#"    let s = format!("{dir_flag} {}", p.display());"#,
            r#"    let s = format!("--read={}", p.display());"#,
            r#"    let s = format!("--read \"{}\"", p.display());"#,
            r#"    let s = String::from("--write ") + &p;"#,
            r#"    let s = format!("{}{}", "--read ", p);"#,
            r#"    let s = format!("{flag} {}", target.display());"#,
            r#"    let s = format!("--allow-domain https://{domain}");"#,
        ] {
            assert!(formats_grant_flag(hit), "missed grant-flag site: {hit}");
        }
        for miss in [
            r#"    /// use --read to grant"#,
            r#"    "To use these paths, use --read/--write/--allow flags.""#,
            r#"    let x = format!("{} {}", a, b);"#,
            r#"    #[arg(long = "read")]"#,
        ] {
            assert!(!formats_grant_flag(miss), "false positive: {miss}");
        }
    }

    fn scan_source_files() -> Vec<(String, Vec<String>)> {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        // REVIEW-3 WR-01: every crate that could format a grant flag, not just
        // the CLI (core `diagnostic/codes.rs` was outside the first scan).
        let roots = [
            manifest.join("src"),
            manifest.join("..").join("nono").join("src"),
            manifest.join("..").join("nono-proxy").join("src"),
            manifest.join("..").join("nono-shell-broker").join("src"),
            manifest
                .join("..")
                .join("..")
                .join("bindings")
                .join("c")
                .join("src"),
        ];
        let mut files: Vec<PathBuf> = Vec::new();
        for root in &roots {
            assert!(root.is_dir(), "scan root missing: {}", root.display());
            files.extend(
                walkdir::WalkDir::new(root)
                    .into_iter()
                    .filter_map(|e| e.ok())
                    .filter(|e| e.path().extension().is_some_and(|x| x == "rs"))
                    // The scanner itself holds block-comment delimiters in
                    // string literals that its own tokenizer cannot classify;
                    // it formats no grant flags.
                    .filter(|e| e.file_name() != "cfg_test_regions.rs")
                    .map(|e| e.into_path()),
            );
        }

        let mut out = Vec::new();
        for file in files {
            let bytes = std::fs::read(&file).expect("read source file");
            let src = String::from_utf8(bytes)
                .expect("utf8 source")
                .replace("\r\n", "\n");
            let scan = crate::cfg_test_regions::scan_production(&src);
            let label = file.display().to_string().replace('\\', "/");
            // assert_split_is_correct also demands a test region, which a file
            // without tests legitimately lacks. When the classifier cannot
            // split a file cleanly (an over-claim would silently drop code from
            // the scan), fall back to scanning every non-comment line: that can
            // only ADD candidate sites, which then fail as unlisted (fail closed).
            let clean = scan.unterminated_block_comment.is_none()
                && scan.unclosed_regions.is_empty()
                && scan.leaked_test_attributes().is_empty();
            let lines: Vec<String> = if clean {
                scan.lines.iter().map(|(_, l)| l.clone()).collect()
            } else {
                src.lines()
                    .filter(|l| !l.trim_start().starts_with("//"))
                    .map(str::to_string)
                    .collect()
            };
            out.push((label, lines));
        }
        out
    }

    /// D-04/D-18: every production line that formats a grant flag is either a
    /// named exact-path echo or routes through a named guard. Part of
    /// `grant_sites_route_through_choke_point`.
    fn flag_site_violations(files: &[(String, Vec<String>)]) -> Vec<String> {
        let mut violations = Vec::new();
        let mut matched = vec![0usize; SUGGESTION_SITES.len()];

        for (label, lines) in files {
            for line in lines {
                if !formats_grant_flag(line) {
                    continue;
                }
                let mut accepted = false;
                for (idx, site) in SUGGESTION_SITES.iter().enumerate() {
                    if !label.ends_with(site.file) || !line.contains(site.marker) {
                        continue;
                    }
                    matched[idx] += 1;
                    accepted = true;
                    if let Some(token) = site.guard {
                        if !lines.iter().any(|l| l.contains(token)) {
                            violations.push(format!(
                                "{label}: site `{}` ({}) is missing its guard token `{token}`",
                                line.trim(),
                                site.why
                            ));
                        }
                    }
                    break;
                }
                if !accepted {
                    violations.push(format!(
                        "{label}: unlisted grant-flag suggestion site `{}`",
                        line.trim()
                    ));
                }
            }
        }

        // Reverse check: every allowlist entry still matches a real site, so a
        // deleted guard or a renamed site cannot leave a vacuous entry behind.
        for (idx, site) in SUGGESTION_SITES.iter().enumerate() {
            if matched[idx] == 0 {
                violations.push(format!(
                    "allowlist entry for {} (`{}`) matches no production line",
                    site.file, site.marker
                ));
            }
        }

        violations
    }

    /// `LearnResult`'s six grant sets. They feed both the learn grant text and
    /// the saved profile JSON, so they are grant sinks.
    const LEARN_GRANT_SETS: [&str; 6] = [
        "read_paths",
        "read_files",
        "write_paths",
        "write_files",
        "readwrite_paths",
        "readwrite_files",
    ];

    /// True when `line` WRITES one of the learn grant sets (insert, extend,
    /// assignment, struct-literal init, or a `&mut` borrow).
    fn writes_learn_grant_set(line: &str) -> bool {
        let trimmed = line.trim();
        LEARN_GRANT_SETS.iter().any(|set| {
            // The struct field declaration itself is not a write.
            if trimmed == format!("{set}: BTreeSet<PathBuf>,") {
                return false;
            }
            let field = format!(".{set}");
            let after_field = |suffix: &str| line.contains(&format!("{field}{suffix}"));
            after_field(".insert(")
                || after_field(".extend(")
                || after_field(".append(")
                || after_field(".retain(")
                || after_field(".remove(")
                || after_field(".clear(")
                || after_field(" = ")
                || line.contains(&format!("&mut self.{set}"))
                || (line.contains("&mut ") && line.contains(&field))
                // Struct-literal field init (`read_paths: x,` / shorthand).
                || trimmed.starts_with(&format!("{set}:"))
                || trimmed == format!("{set},")
        })
    }

    /// D-16 per-sink check (REVIEW-3 WR-01): outside `#[cfg(test)]`, the learn
    /// grant sets are written ONLY inside `LearnResult::grant_set_mut` (which
    /// `record_observed` calls with choke-point output) and initialised empty
    /// in `LearnResult::new`. A token-presence check could not see that
    /// `learn_windows.rs` copied five sets straight past the choke point.
    fn learn_sink_violations(files: &[(String, Vec<String>)]) -> Vec<String> {
        let mut violations = Vec::new();
        for (label, lines) in files {
            let in_learn = label.ends_with("nono-cli/src/learn.rs");
            let fn_span = |name: &str| -> Option<(usize, usize)> {
                let start = lines.iter().position(|l| l.contains(name))?;
                let end = lines[start + 1..]
                    .iter()
                    .position(|l| {
                        let t = l.trim_start();
                        t.starts_with("fn ")
                            || t.starts_with("pub fn ")
                            || t.starts_with("pub(crate) fn ")
                    })
                    .map_or(lines.len(), |e| start + 1 + e);
                Some((start, end))
            };
            let sink = if in_learn {
                fn_span("fn grant_set_mut(")
            } else {
                None
            };
            let init = if in_learn {
                fn_span("fn new() -> Self")
            } else {
                None
            };
            if in_learn && sink.is_none() {
                violations.push(format!("{label}: LearnResult::grant_set_mut not found"));
            }
            for (idx, line) in lines.iter().enumerate() {
                if !writes_learn_grant_set(line) {
                    continue;
                }
                let inside = |span: Option<(usize, usize)>| {
                    span.is_some_and(|(start, end)| idx > start && idx < end)
                };
                if inside(sink) || (inside(init) && line.contains("BTreeSet::new()")) {
                    continue;
                }
                violations.push(format!(
                    "{label}: learn grant set written outside the choke-point sink: `{}`",
                    line.trim()
                ));
            }
        }
        violations
    }

    /// REVIEW-3 WR-01 perturbations P5/P6, as permanent synthetic cases: a raw
    /// write to any learn grant set, in learn.rs or learn_windows.rs, is RED.
    #[test]
    fn learn_sink_check_rejects_raw_set_writes() {
        let learn = |extra: &str| -> Vec<(String, Vec<String>)> {
            let mut lines: Vec<String> = [
                "impl LearnResult {",
                "    pub(crate) fn new() -> Self {",
                "        Self {",
                "            read_paths: BTreeSet::new(),",
                "        }",
                "    }",
                "    fn grant_set_mut(&mut self, access: AccessMode, is_file: bool) -> &mut BTreeSet<PathBuf> {",
                "            (AccessMode::Read, true) => &mut self.read_files,",
                "    }",
                "    pub(crate) fn record_observed(&mut self, grants: ObservedGrants) {",
                "    }",
                "}",
            ]
            .iter()
            .map(|l| l.to_string())
            .collect();
            if !extra.is_empty() {
                lines.push(extra.to_string());
            }
            vec![("x/crates/nono-cli/src/learn.rs".to_string(), lines)]
        };
        assert!(learn_sink_violations(&learn("")).is_empty());
        // P6: a raw insert in learn.rs.
        assert!(!learn_sink_violations(&learn("        result.read_paths.insert(p);")).is_empty());
        // P5: one Windows set copied past the choke point (struct literal),
        // a raw ETW insert, and a `&mut` borrow.
        for raw in [
            "        read_files: std::mem::take(&mut guard.result.read_files),",
            "    state.result.readwrite_paths.insert(win32_path);",
            "        let set = &mut result.write_files;",
            "        readwrite_paths,",
            "        result.write_paths = other;",
        ] {
            let files = vec![(
                "x/crates/nono-cli/src/learn_windows.rs".to_string(),
                vec![raw.to_string()],
            )];
            assert!(!learn_sink_violations(&files).is_empty(), "missed: {raw}");
        }
        // The field declaration is not a write; reads are fine.
        let files = vec![(
            "x/crates/nono-cli/src/learn.rs".to_string(),
            vec![
                "    fn grant_set_mut(&mut self) {".to_string(),
                "    }".to_string(),
                "    read_paths: BTreeSet<PathBuf>,".to_string(),
            ],
        )];
        assert!(learn_sink_violations(&files).is_empty());
        let files = vec![(
            "x/crates/nono-cli/src/learn_windows.rs".to_string(),
            vec!["    if result.read_paths.is_empty() {".to_string()],
        )];
        assert!(learn_sink_violations(&files).is_empty());
    }

    /// Lower-level classification primitives that only the choke point may use.
    /// A site that calls one directly classifies a value other than the one it
    /// emits (REVIEW-2 CR-01/WR-02 class).
    const CHOKE_POINT_PRIVATES: &[&str] = &[
        "canonical_for_classification",
        "is_over_broad_parent",
        "is_sensitive_root_dir",
        "check_target(",
        "grant_flag(",
        "production_sensitive_roots",
        "suggested_flag_parts",
        "suggested_flag_for_path",
        "is_over_broad_grant_target",
        "suggestion_is_over_broad",
        "suggested_flag_for_existing_target",
    ];

    /// Every suggestion or profile-save site and the choke-point entry it must
    /// call (file suffix, required production token).
    const CHOKE_POINT_USERS: &[(&str, &str)] = &[
        (
            "nono-cli/src/query_ext.rs",
            "decide_grant(&strip_verbatim_prefix(&canonical), requested)",
        ),
        ("nono-cli/src/query_ext.rs", "remediation_grant_decision("),
        ("nono-cli/src/diagnostic/formatter.rs", "decide_grant("),
        (
            "nono-cli/src/diagnostic/formatter.rs",
            "decide_existing_grant(",
        ),
        (
            "nono-cli/src/diagnostic/formatter.rs",
            "remediation_grant_decision(",
        ),
        (
            "nono-cli/src/profile_save_runtime.rs",
            "query_ext::decide_grant(path, access)",
        ),
        ("nono-cli/src/learn.rs", "query_ext::grantable_targets("),
        (
            "nono-cli/src/learn.rs",
            "query_ext::classify_observed_accesses(",
        ),
        (
            "nono-cli/src/learn_windows.rs",
            "query_ext::grantable_targets(",
        ),
    ];

    /// D-16 class test: every grant suggestion and every profile-save grant goes
    /// through the ONE choke point (`decide_grant` / `decide_existing_grant`).
    /// Walks the source tree and asserts (1) each site calls the choke point,
    /// (2) nothing outside `query_ext.rs` touches a classification primitive,
    /// and (3) the profile-save map is written in exactly one place, from the
    /// decision's canonical target.
    #[test]
    fn grant_sites_route_through_choke_point() {
        let files = scan_source_files();
        let mut violations = flag_site_violations(&files);

        for (suffix, token) in CHOKE_POINT_USERS {
            let found = files
                .iter()
                .filter(|(label, _)| label.ends_with(suffix))
                .any(|(_, lines)| lines.iter().any(|l| l.contains(token)));
            if !found {
                violations.push(format!("{suffix}: missing choke-point call `{token}`"));
            }
        }

        violations.extend(learn_sink_violations(&files));

        for (label, lines) in &files {
            // The primitives are CLI-module names; core has its own,
            // unrelated `suggested_flag_parts` (an allowlisted exact echo).
            if label.ends_with("nono-cli/src/query_ext.rs") || !label.contains("nono-cli/src/") {
                continue;
            }
            for line in lines {
                for private in CHOKE_POINT_PRIVATES {
                    if line.contains(private) {
                        violations.push(format!(
                            "{label}: bypasses the choke point via `{private}`: `{}`",
                            line.trim()
                        ));
                    }
                }
            }
        }

        let save = files
            .iter()
            .find(|(label, _)| label.ends_with("nono-cli/src/profile_save_runtime.rs"));
        match save {
            None => violations.push("profile_save_runtime.rs not scanned".to_string()),
            Some((_, lines)) => {
                let start = lines
                    .iter()
                    .position(|l| l.starts_with("fn add_patch_grant("));
                let end = start.and_then(|s| {
                    lines[s + 1..]
                        .iter()
                        .position(|l| l.starts_with("fn ") || l.starts_with("pub fn "))
                        .map(|e| s + 1 + e)
                });
                match (start, end) {
                    (Some(start), Some(end)) => {
                        let body = &lines[start..end];
                        let writes: Vec<usize> = lines
                            .iter()
                            .enumerate()
                            .filter(|(_, l)| {
                                l.contains("grants.insert(") || l.contains("grants.get_mut(")
                            })
                            .map(|(i, _)| i)
                            .collect();
                        if writes.is_empty() || writes.iter().any(|i| *i < start || *i >= end) {
                            violations.push(
                                "profile-save grants map is written outside add_patch_grant"
                                    .to_string(),
                            );
                        }
                        let decide = body
                            .iter()
                            .position(|l| l.contains("query_ext::decide_grant(path, access)"));
                        let first_write = body.iter().position(|l| {
                            l.contains("grants.get_mut(") || l.contains("grants.insert(")
                        });
                        if decide.is_none() || decide > first_write {
                            violations.push(
                                "add_patch_grant records a grant before the choke-point decision"
                                    .to_string(),
                            );
                        }
                        let compact: String = body
                            .join(
                                "
",
                            )
                            .split_whitespace()
                            .collect();
                        // The map key must be the decision's canonical `target`.
                        let raw_insert = compact.contains("grants.insert(path")
                            || compact.contains("get_mut(path)")
                            || !compact.contains("grants.insert(target,");
                        if raw_insert {
                            violations
                                .push("add_patch_grant records the raw agent path".to_string());
                        }
                    }
                    _ => violations.push("add_patch_grant not found".to_string()),
                }
            }
        }

        assert!(
            violations.is_empty(),
            "grant sites escaped the D-16 choke point:\n{}",
            violations.join("\n")
        );
    }

    fn two_grant_caps() -> (tempfile::TempDir, CapabilitySet, PathBuf) {
        let dir = tempdir().expect("tempdir");
        let root = dir.path().canonicalize().expect("canonicalize");
        let sub = root.join("sub");
        std::fs::create_dir(&sub).expect("mkdir");
        let file = sub.join("f.txt");
        std::fs::write(&file, "x").expect("write");
        let mut caps = CapabilitySet::new();
        for (p, access) in [(&root, AccessMode::Read), (&sub, AccessMode::Write)] {
            caps.add_fs(FsCapability {
                original: p.clone(),
                resolved: p.clone(),
                access,
                is_file: false,
                source: CapabilitySource::User,
            });
        }
        (dir, caps, file)
    }

    #[cfg(not(windows))]
    #[test]
    fn readwrite_union_names_both_grants() {
        let (_dir, caps, file) = two_grant_caps();
        let result = query_path(&file, AccessMode::ReadWrite, &caps, &[]).expect("Query failed");
        match result {
            QueryResult::Allowed { granted_path, .. } => {
                let g = granted_path.expect("granted_path");
                assert!(g.contains(" (read) + "), "got {g}");
                assert!(g.ends_with(" (write)"), "got {g}");
            }
            other => panic!("expected union allow, got {other:?}"),
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_keeps_single_cap_sufficiency() {
        let (_dir, caps, file) = two_grant_caps();
        let result = query_path(&file, AccessMode::ReadWrite, &caps, &[]).expect("Query failed");
        assert!(
            matches!(result, QueryResult::Denied { .. }),
            "union must NOT be reported allowed on Windows, got {result:?}"
        );
    }

    #[test]
    fn union_rule_is_the_same_in_core_and_cli() {
        // D-04 mirror: both union arms carry the same cfg gate on the line
        // directly after the marker comment.
        let cli = include_str!("query_ext.rs");
        let core = include_str!("../../nono/src/query.rs");
        for (name, src) in [("cli", cli), ("core", core)] {
            let lines: Vec<&str> = src.lines().collect();
            let gated = lines.windows(2).any(|w| {
                w[0].trim() == "// D-25-UNION-GATE" && w[1].trim() == "#[cfg(not(windows))]"
            });
            assert!(
                gated,
                "{name} union arm lacks the D-25 cfg(not(windows)) gate"
            );
        }
    }
}
