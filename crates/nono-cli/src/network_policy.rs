//! Network policy resolver
//!
//! Parses `network-policy.json` and resolves named groups into flat host
//! lists and credential route configurations for the proxy.

use crate::profile::{AllowDomainEntry, CustomCredentialDef};
use nono::{NonoError, Result};
use nono_proxy::config::{EndpointRule, InjectMode, ProxyConfig, RouteConfig};
use serde::Deserialize;
use std::collections::HashMap;
use tracing::debug;

// ============================================================================
// JSON schema types
// ============================================================================

/// Root network policy file structure
#[derive(Debug, Clone, Deserialize)]
pub struct NetworkPolicy {
    #[allow(dead_code)]
    pub meta: NetworkPolicyMeta,
    pub groups: HashMap<String, NetworkGroup>,
    #[serde(default)]
    pub profiles: HashMap<String, NetworkProfileDef>,
    #[serde(default)]
    pub credentials: HashMap<String, CredentialDef>,
}

/// Network policy metadata
#[derive(Debug, Clone, Deserialize)]
pub struct NetworkPolicyMeta {
    #[allow(dead_code)]
    pub version: u64,
    #[allow(dead_code)]
    pub schema_version: String,
}

/// A named group of allowed hosts
#[derive(Debug, Clone, Deserialize)]
pub struct NetworkGroup {
    #[allow(dead_code)]
    pub description: String,
    /// Exact hostname matches
    #[serde(default)]
    pub hosts: Vec<String>,
    /// Wildcard suffix matches (e.g., ".googleapis.com")
    #[serde(default)]
    pub suffixes: Vec<String>,
}

/// A network profile composing groups and optional credentials
#[derive(Debug, Clone, Deserialize)]
pub struct NetworkProfileDef {
    pub groups: Vec<String>,
    /// Credential services to automatically enable with this profile
    #[serde(default)]
    pub credentials: Vec<String>,
}

/// A credential route definition
#[derive(Debug, Clone, Deserialize)]
pub struct CredentialDef {
    pub upstream: String,
    /// Keystore account name. Defaults to the service name (the map key)
    /// if not specified, so the keychain account matches the credential name.
    #[serde(default)]
    pub credential_key: Option<String>,
    #[serde(default = "default_inject_header")]
    pub inject_header: String,
    /// Same as the proxy route field: if set, used as-is; if omitted, `Bearer {}` for `Authorization` (case-insensitive), else `{}`.
    #[serde(default)]
    pub credential_format: Option<String>,
    /// Explicit environment variable name for the phantom token.
    ///
    /// Required when `credential_key` is a URI manager reference (`env://`,
    /// `op://`, `apple-password://`, `file://`), since uppercasing those
    /// produces nonsensical env var names. When `None`, the proxy derives
    /// the env var from `credential_key.to_uppercase()`.
    #[serde(default)]
    pub env_var: Option<String>,

    /// Optional L7 endpoint rules for method+path filtering.
    /// When non-empty, only matching method+path combinations are allowed.
    #[serde(default)]
    pub endpoint_rules: Vec<EndpointRule>,
}

fn default_inject_header() -> String {
    "Authorization".to_string()
}

// ============================================================================
// Resolution
// ============================================================================

/// Resolved network policy: flat host lists and credential routes
#[derive(Debug, Clone)]
pub struct ResolvedNetworkPolicy {
    /// All allowed hostnames (exact match)
    pub hosts: Vec<String>,
    /// All allowed hostname suffixes (wildcard match)
    pub suffixes: Vec<String>,
    /// Credential routes for reverse proxy mode
    pub routes: Vec<RouteConfig>,
    /// Credential service names from the profile (to be resolved later)
    pub profile_credentials: Vec<String>,
}

/// Load network policy from JSON string
pub fn load_network_policy(json: &str) -> Result<NetworkPolicy> {
    serde_json::from_str(json)
        .map_err(|e| NonoError::ConfigParse(format!("Failed to parse network-policy.json: {}", e)))
}

/// Resolve a network profile name into flat host lists and routes.
///
/// Merges all groups referenced by the profile into a single set of
/// allowed hosts and suffixes. Deduplicates entries. Also returns
/// any credentials bundled with the profile.
pub fn resolve_network_profile(
    policy: &NetworkPolicy,
    profile_name: &str,
) -> Result<ResolvedNetworkPolicy> {
    let profile = policy.profiles.get(profile_name).ok_or_else(|| {
        NonoError::ConfigParse(format!(
            "Network profile '{}' not found in policy",
            profile_name
        ))
    })?;

    let mut resolved = resolve_groups(policy, &profile.groups)?;
    resolved.profile_credentials = profile.credentials.clone();
    Ok(resolved)
}

/// Resolve a list of group names into flat host lists.
pub fn resolve_groups(
    policy: &NetworkPolicy,
    group_names: &[String],
) -> Result<ResolvedNetworkPolicy> {
    let mut hosts = Vec::new();
    let mut suffixes = Vec::new();

    for name in group_names {
        let group = policy.groups.get(name).ok_or_else(|| {
            NonoError::ConfigParse(format!("Network group '{}' not found in policy", name))
        })?;
        debug!(
            "Resolving network group: {} ({} hosts, {} suffixes)",
            name,
            group.hosts.len(),
            group.suffixes.len()
        );
        hosts.extend(group.hosts.clone());
        suffixes.extend(group.suffixes.clone());
    }

    // Deduplicate
    hosts.sort();
    hosts.dedup();
    suffixes.sort();
    suffixes.dedup();

    Ok(ResolvedNetworkPolicy {
        hosts,
        suffixes,
        routes: Vec::new(),
        profile_credentials: Vec::new(),
    })
}

/// Resolve credential definitions into proxy RouteConfig entries.
///
/// Merges custom credentials from the profile with built-in credentials from
/// the network policy. Custom credentials take precedence (allowing overrides).
///
/// Only includes credentials whose service name is in the given list.
/// If `service_names` is empty, returns no routes (no credential injection).
///
/// Returns an error if any requested service name is not defined in either
/// the custom credentials or the built-in policy.
pub fn resolve_credentials(
    policy: &NetworkPolicy,
    service_names: &[String],
    custom_credentials: &HashMap<String, CustomCredentialDef>,
) -> Result<Vec<RouteConfig>> {
    if service_names.is_empty() {
        return Ok(Vec::new());
    }

    // Validate all requested services exist in either custom or built-in
    for name in service_names {
        if !custom_credentials.contains_key(name) && !policy.credentials.contains_key(name) {
            let mut available: Vec<_> = policy.credentials.keys().cloned().collect();
            available.extend(custom_credentials.keys().cloned());
            available.sort();
            available.dedup();
            return Err(NonoError::ConfigParse(format!(
                "Unknown credential service '{}'. Available: {:?}",
                name, available
            )));
        }
    }

    let mut routes = Vec::new();

    for name in service_names {
        // Custom credentials take precedence over built-in.
        // Note: Custom credentials are already validated at profile load time
        // in profile/mod.rs::validate_profile_custom_credentials(), so we don't
        // need to re-validate here.
        if let Some(cred) = custom_credentials.get(name) {
            // Validate env_var against dangerous variable blocklist
            if let Some(ref env_var) = cred.env_var {
                nono::validate_destination_env_var(env_var).map_err(|e| {
                    NonoError::ConfigParse(format!(
                        "custom credential '{}' has invalid env_var: {}",
                        name, e
                    ))
                })?;
            }
            routes.push(RouteConfig {
                prefix: name.clone(),
                upstream: cred.upstream.clone(),
                // PROF-03 (Phase 22): credential_key is now Optional on
                // CustomCredentialDef; clone the inner Option through.
                credential_key: cred.credential_key.clone(),
                // D-01 (Phase 115): `inject_mode`/`inject_header` are now
                // `Option<T>` on `CustomCredentialDef` so a `platform_overrides`
                // override that omits them inherits the base's value at merge
                // time (`merge_custom_credential_def`) instead of resetting to
                // header/`Authorization`. `RouteConfig`'s own fields stay
                // non-`Option`, so resolve the default here.
                inject_mode: cred.inject_mode.clone().unwrap_or_default(),
                inject_header: cred
                    .inject_header
                    .clone()
                    .unwrap_or_else(default_inject_header),
                credential_format: cred.credential_format.clone(),
                path_pattern: cred.path_pattern.clone(),
                path_replacement: cred.path_replacement.clone(),
                query_param_name: cred.query_param_name.clone(),
                env_var: cred.env_var.clone(),
                endpoint_rules: cred.endpoint_rules.clone(),
                tls_ca: cred
                    .tls_ca
                    .as_deref()
                    .map(|p| {
                        crate::policy::expand_path(p).map(|pb| pb.to_string_lossy().into_owned())
                    })
                    .transpose()?,
                // PROF-03 (Phase 22): forward OAuth2 auth from CustomCredentialDef
                // through to RouteConfig. Plan 22-04 OAUTH wires this into the
                // actual token-exchange client; here we just preserve the config.
                oauth2: cred.auth.clone(),
                aws_auth: cred.aws_auth.clone(),
                // NET-02 (Phase 113): forward SPIFFE auth from CustomCredentialDef
                // through to RouteConfig so a profile-declared spiffe route
                // actually reaches the proxy (not a blanket None).
                spiffe: cred.spiffe.clone(),
                // SEC-02 (Phase 114): forward the profile-declared capture
                // config from CustomCredentialDef through to RouteConfig so
                // an operator-declared capture-only credential actually
                // reaches the proxy (not a blanket None).
                capture: cred.capture.clone(),
                endpoint_policy: None,
            });
        } else if let Some(cred) = policy.credentials.get(name) {
            // Validate env_var against dangerous variable blocklist
            if let Some(ref env_var) = cred.env_var {
                nono::validate_destination_env_var(env_var).map_err(|e| {
                    NonoError::ConfigParse(format!(
                        "credential '{}' has invalid env_var: {}",
                        name, e
                    ))
                })?;
            }
            // Built-in credentials always use header mode.
            // credential_key defaults to the service name if not set.
            let key = cred.credential_key.clone().unwrap_or_else(|| name.clone());
            routes.push(RouteConfig {
                prefix: name.clone(),
                upstream: cred.upstream.clone(),
                credential_key: Some(key),
                inject_mode: InjectMode::Header,
                inject_header: cred.inject_header.clone(),
                credential_format: cred.credential_format.clone(),
                path_pattern: None,
                path_replacement: None,
                query_param_name: None,
                env_var: cred.env_var.clone(),
                endpoint_rules: cred.endpoint_rules.clone(),
                tls_ca: None, // Built-in credentials don't support custom CAs
                oauth2: None, // PROF-03 (Plan 22-01): Task 6 will wire oauth2
                aws_auth: None,
                spiffe: None,  // Built-in credentials don't support SPIFFE
                capture: None, // Built-in credentials don't support capture
                endpoint_policy: None,
            });
        }
        // We already validated existence above, so this else branch won't be hit
    }

    Ok(routes)
}

/// Build a complete `ProxyConfig` from a resolved network policy.
///
/// Combines resolved hosts/suffixes with credential routes and optional
/// CLI overrides (extra hosts), plus caller-supplied deny entries.
///
/// ADR-108 Consequence (b), defense-in-depth: whenever `denied_hosts` is
/// non-empty and the resolved allowlist is empty, `strict_filter` is set so
/// the returned config fails closed instead of falling back to allow-all.
/// This is a second, independent layer alongside the parse-time hard-error
/// guard in `sandbox_prepare.rs::validate_deny_domain_requires_allow_domain`
/// (D-05) — neither alone is a single point of failure (T-109-01).
pub fn build_proxy_config(
    resolved: &ResolvedNetworkPolicy,
    extra_hosts: &[String],
    denied_hosts: &[String],
) -> ProxyConfig {
    let mut allowed_hosts = resolved.hosts.clone();
    // Convert suffixes to wildcard format for the proxy filter
    for suffix in &resolved.suffixes {
        let wildcard = if suffix.starts_with('.') {
            format!("*{}", suffix)
        } else {
            format!("*.{}", suffix)
        };
        allowed_hosts.push(wildcard);
    }

    // Add CLI override hosts (this fork also routes plain --allow-domain /
    // profile allow_domain entries through `extra_hosts` — see
    // `proxy_runtime::build_proxy_config_from_flags` — so the allowlist is
    // only fully assembled once these are merged in).
    allowed_hosts.extend(extra_hosts.iter().cloned());

    // ADR-108 Consequence (b): compute strict-selection AFTER the full
    // allowlist (resolved policy + extra_hosts) is assembled, so a
    // deny-only *effective* configuration fails closed while a config that
    // pairs deny_domain with any allow_domain source is unaffected.
    let strict_filter = !denied_hosts.is_empty() && allowed_hosts.is_empty();

    ProxyConfig {
        allowed_hosts,
        denied_hosts: denied_hosts.to_vec(),
        strict_filter,
        routes: resolved.routes.clone(),
        ..Default::default()
    }
}

/// Append a network-policy group's hosts and `*.suffix` wildcards to `out`.
fn extend_with_group(out: &mut Vec<String>, group: &NetworkGroup) {
    out.extend(group.hosts.clone());
    for suffix in &group.suffixes {
        let wildcard = if suffix.starts_with('.') {
            format!("*{}", suffix)
        } else {
            format!("*.{}", suffix)
        };
        out.push(wildcard);
    }
}

/// Expand `--allow-domain` entries: if an entry matches a group name in the
/// network policy, expand it to the group's hosts and suffixes. Otherwise
/// the entry must parse as an allow entry under the core grammar
/// ([`nono::net_filter::parse_allow_entry`]).
///
/// # Errors
///
/// Phase 122 NETH-03 (D-06, D-12): a malformed entry or a `host:port` entry is
/// a fatal error naming the entry. Ports are NEVER stripped: stripping would
/// silently widen a port-scoped intent to every port of the host.
pub fn expand_proxy_allow(policy: &NetworkPolicy, entries: &[String]) -> Result<Vec<String>> {
    let mut result = Vec::new();
    for entry in entries {
        if let Some(group) = policy.groups.get(entry.as_str()) {
            extend_with_group(&mut result, group);
        } else {
            nono::net_filter::parse_allow_entry(entry)?;
            result.push(entry.clone());
        }
    }
    Ok(result)
}

/// Expand `--deny-domain` entries: if an entry matches a group name in the
/// network policy, expand it to the group's hosts and suffixes. Otherwise the
/// entry must parse as a deny entry under the core grammar
/// ([`nono::net_filter::parse_deny_entry`]).
///
/// # Errors
///
/// Phase 122 NETH-03 (D-06, D-11): a malformed entry is fatal. `host:port`,
/// `*.domain:port` and `[v6]:port` survive to the filter unchanged so a
/// port-scoped deny blocks that port only.
pub fn expand_proxy_deny(policy: &NetworkPolicy, entries: &[String]) -> Result<Vec<String>> {
    let mut result = Vec::new();
    for entry in entries {
        if let Some(group) = policy.groups.get(entry.as_str()) {
            extend_with_group(&mut result, group);
        } else {
            nono::net_filter::parse_deny_entry(entry)?;
            result.push(entry.clone());
        }
    }
    Ok(result)
}

/// Returns `true` if `domain` is a loopback or unspecified address.
///
/// Loopback domains use `http://` upstream scheme in `partition_allow_domain`.
///
/// Uses parsed IP semantics — `Ipv4Addr::is_loopback()` covers the full `127.0.0.0/8` block
/// without the string-prefix hazard (`domain.starts_with("127.")` would misclassify
/// `127.example.com` as loopback). `is_unspecified()` covers `0.0.0.0` / `::`.
fn is_loopback_domain(domain: &str) -> bool {
    if domain == "localhost" {
        return true;
    }
    if let Ok(ip) = domain.parse::<std::net::IpAddr>() {
        return ip.is_loopback() || ip.is_unspecified();
    }
    false
}

/// Partition `allow_domain` entries into plain host strings and endpoint-scoped `RouteConfig`s.
///
/// - `Plain` entries (and `WithEndpoints` with empty `endpoints`) expand via `expand_proxy_allow`
///   and are added to the plain hosts list for normal CONNECT-tunnel filtering.
/// - `WithEndpoints` entries with non-empty `endpoints` produce a `RouteConfig` with a synthetic
///   `_ep_{domain}` prefix, enabling L7 path+method filtering in the proxy.
/// - An empty domain on a `WithEndpoints` entry returns `Err(ConfigParse(...))` (fail-secure).
///
/// Ported from upstream commit 0ced085 (fork adaptation: no proxy/tls_client_cert/tls_client_key).
pub fn partition_allow_domain(
    policy: &NetworkPolicy,
    entries: &[AllowDomainEntry],
) -> Result<(Vec<String>, Vec<RouteConfig>)> {
    let mut plain_hosts = Vec::new();
    let mut endpoint_routes = Vec::new();

    for entry in entries {
        match entry {
            AllowDomainEntry::Plain(host) => {
                let expanded = expand_proxy_allow(policy, std::slice::from_ref(host))?;
                plain_hosts.extend(expanded);
            }
            AllowDomainEntry::WithEndpoints { domain, endpoints } => {
                if endpoints.is_empty() {
                    let expanded = expand_proxy_allow(policy, std::slice::from_ref(domain))?;
                    plain_hosts.extend(expanded);
                } else {
                    if domain.is_empty() {
                        return Err(NonoError::ConfigParse(
                            "allow_domain entry with endpoints must have a non-empty domain"
                                .to_string(),
                        ));
                    }
                    let prefix = format!("_ep_{}", domain);
                    let scheme = if is_loopback_domain(domain) {
                        "http"
                    } else {
                        "https"
                    };
                    endpoint_routes.push(RouteConfig {
                        prefix,
                        upstream: format!("{}://{}", scheme, domain),
                        credential_key: None,
                        inject_mode: InjectMode::default(),
                        inject_header: "Authorization".to_string(),
                        credential_format: None,
                        path_pattern: None,
                        path_replacement: None,
                        query_param_name: None,
                        env_var: None,
                        endpoint_rules: endpoints.clone(),
                        tls_ca: None,
                        oauth2: None,
                        aws_auth: None,
                        spiffe: None, // allow-domain-derived routes never carry credential auth
                        capture: None,
                        endpoint_policy: None,
                        // NOTE: upstream also sets proxy/tls_client_cert/tls_client_key
                        // — these fields are ABSENT from the fork's RouteConfig (Phase 34
                        // fork-preserve decision, confirmed c9f25164 invariant).
                    });
                }
            }
        }
    }
    Ok((plain_hosts, endpoint_routes))
}

/// Validate every `allow_domain` entry (CLI flag or profile) against the core
/// grammar. Group names are accepted; everything else must parse as an allow
/// entry (a `host:port` entry is fatal, D-12).
///
/// An endpoint-scoped entry (`WithEndpoints` with rules) names an L7 route
/// upstream, which may legitimately carry a port; only its host is held to
/// the allow grammar.
///
/// # Errors
///
/// Returns `NonoError::ConfigParse` naming the first offending entry.
pub fn validate_allow_domain_entries(
    policy: &NetworkPolicy,
    entries: &[AllowDomainEntry],
) -> Result<()> {
    for entry in entries {
        match entry {
            AllowDomainEntry::Plain(host) => {
                expand_proxy_allow(policy, std::slice::from_ref(host))?;
            }
            AllowDomainEntry::WithEndpoints { domain, endpoints } => {
                if endpoints.is_empty() {
                    expand_proxy_allow(policy, std::slice::from_ref(domain))?;
                } else {
                    let host = url::Url::parse(&format!("https://{domain}"))
                        .ok()
                        .and_then(|u| u.host_str().map(str::to_string))
                        .ok_or_else(|| {
                            NonoError::ConfigParse(format!(
                                "allow_domain entry {domain:?} with endpoints is not a valid host"
                            ))
                        })?;
                    nono::net_filter::parse_allow_entry(&host)?;
                }
            }
        }
    }
    Ok(())
}

/// Validate every `deny_domain` entry against the core grammar (group names
/// accepted).
///
/// # Errors
///
/// Returns `NonoError::ConfigParse` naming the first offending entry.
pub fn validate_deny_domain_entries(policy: &NetworkPolicy, entries: &[String]) -> Result<()> {
    expand_proxy_deny(policy, entries).map(|_| ())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::config::embedded::embedded_network_policy_json;

    #[test]
    fn test_load_embedded_network_policy() {
        let json = embedded_network_policy_json();
        let policy = load_network_policy(json).unwrap();
        assert!(!policy.groups.is_empty());
        assert!(!policy.profiles.is_empty());
    }

    #[test]
    fn test_resolve_developer_profile() {
        let json = embedded_network_policy_json();
        let policy = load_network_policy(json).unwrap();
        let resolved = resolve_network_profile(&policy, "developer").unwrap();
        assert!(!resolved.hosts.is_empty());
        // Should include known LLM API hosts
        assert!(resolved.hosts.contains(&"api.openai.com".to_string()));
        assert!(resolved.hosts.contains(&"api.anthropic.com".to_string()));
    }

    #[test]
    fn test_resolve_minimal_profile() {
        let json = embedded_network_policy_json();
        let policy = load_network_policy(json).unwrap();
        let resolved = resolve_network_profile(&policy, "minimal").unwrap();
        // Minimal only has llm_apis
        assert!(resolved.hosts.contains(&"api.openai.com".to_string()));
        // Should not have package registries
        assert!(!resolved.hosts.contains(&"registry.npmjs.org".to_string()));
    }

    #[test]
    fn test_resolve_nonexistent_profile() {
        let json = embedded_network_policy_json();
        let policy = load_network_policy(json).unwrap();
        assert!(resolve_network_profile(&policy, "nonexistent").is_err());
    }

    #[test]
    fn test_resolve_enterprise_has_suffixes() {
        let json = embedded_network_policy_json();
        let policy = load_network_policy(json).unwrap();
        let resolved = resolve_network_profile(&policy, "enterprise").unwrap();
        assert!(!resolved.suffixes.is_empty());
        assert!(resolved.suffixes.contains(&".googleapis.com".to_string()));
    }

    #[test]
    fn test_resolve_credentials_empty_returns_none() {
        let json = embedded_network_policy_json();
        let policy = load_network_policy(json).unwrap();
        // Empty service list = no credential injection
        let routes = resolve_credentials(&policy, &[], &HashMap::new()).unwrap();
        assert!(routes.is_empty());
    }

    #[test]
    fn test_resolve_credentials_by_name() {
        let json = embedded_network_policy_json();
        let policy = load_network_policy(json).unwrap();
        let routes = resolve_credentials(
            &policy,
            &["openai".to_string(), "anthropic".to_string()],
            &HashMap::new(),
        )
        .unwrap();
        assert!(!routes.is_empty());
        let openai_route = routes.iter().find(|r| r.prefix == "openai");
        assert!(openai_route.is_some());
        assert_eq!(openai_route.unwrap().upstream, "https://api.openai.com/v1");
    }

    #[test]
    fn test_resolve_credentials_filtered() {
        let json = embedded_network_policy_json();
        let policy = load_network_policy(json).unwrap();
        let routes =
            resolve_credentials(&policy, &["openai".to_string()], &HashMap::new()).unwrap();
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].prefix, "openai");
    }

    #[test]
    fn test_resolve_credentials_unknown_service_fails() {
        let json = embedded_network_policy_json();
        let policy = load_network_policy(json).unwrap();
        let result = resolve_credentials(
            &policy,
            &["nonexistent_service".to_string()],
            &HashMap::new(),
        );
        assert!(result.is_err());
        let err = result.unwrap_err().to_string();
        assert!(err.contains("nonexistent_service"));
        assert!(err.contains("Unknown credential service"));
    }

    #[test]
    fn test_resolve_credentials_with_custom() {
        use crate::profile::CustomCredentialDef;

        let json = embedded_network_policy_json();
        let policy = load_network_policy(json).unwrap();

        let mut custom = HashMap::new();
        custom.insert(
            "telegram".to_string(),
            CustomCredentialDef {
                rate_limit: None,
                spiffe: None,
                capture: None,
                upstream: "https://api.telegram.org".to_string(),
                credential_key: Some("telegram_bot_token".to_string()),
                auth: None,
                inject_mode: Some(InjectMode::Header),
                inject_header: Some("Authorization".to_string()),
                credential_format: Some("Bearer {}".to_string()),
                path_pattern: None,
                path_replacement: None,
                query_param_name: None,
                env_var: None,
                endpoint_rules: vec![],
                tls_ca: None,
                aws_auth: None,
            },
        );

        let routes = resolve_credentials(&policy, &["telegram".to_string()], &custom).unwrap();
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].prefix, "telegram");
        assert_eq!(routes[0].upstream, "https://api.telegram.org");
        assert_eq!(
            routes[0].credential_key,
            Some("telegram_bot_token".to_string())
        );
    }

    /// SEC-02 (Phase 114, Plan 08): a profile-declared `capture` config on a
    /// custom credential must actually reach the real `RouteConfig.capture`
    /// field — proving Plan 114-02's `capture: None,` stub was replaced with
    /// a real conversion, not left as a dropped capability.
    #[test]
    fn test_resolve_credentials_custom_capture_threaded_to_route_config() {
        use crate::profile::CustomCredentialDef;

        let json = embedded_network_policy_json();
        let policy = load_network_policy(json).unwrap();

        let mut custom = HashMap::new();
        custom.insert(
            "oauth_provider".to_string(),
            CustomCredentialDef {
                rate_limit: None,
                spiffe: None,
                capture: Some(nono_proxy::config::CaptureConfig {
                    response_fields: vec![nono_proxy::config::CaptureResponseField {
                        path: "access_token".to_string(),
                        kind: nono_proxy::config::CaptureResponseFieldKind::Opaque,
                    }],
                    request_nonce_fields: vec!["refresh_token".to_string()],
                    max_response_bytes: None,
                }),
                upstream: "https://oauth.example.com".to_string(),
                credential_key: None,
                auth: None,
                inject_mode: Some(InjectMode::Header),
                inject_header: Some("Authorization".to_string()),
                credential_format: None,
                path_pattern: None,
                path_replacement: None,
                query_param_name: None,
                env_var: None,
                endpoint_rules: vec![],
                tls_ca: None,
                aws_auth: None,
            },
        );

        let routes =
            resolve_credentials(&policy, &["oauth_provider".to_string()], &custom).unwrap();
        assert_eq!(routes.len(), 1);
        let capture = routes[0]
            .capture
            .as_ref()
            .expect("capture config must be threaded through to RouteConfig, not dropped");
        assert_eq!(capture.response_fields.len(), 1);
        assert_eq!(capture.response_fields[0].path, "access_token");
        assert_eq!(capture.request_nonce_fields, vec!["refresh_token"]);
    }

    #[test]
    fn test_resolve_credentials_custom_overrides_builtin() {
        use crate::profile::CustomCredentialDef;

        let json = embedded_network_policy_json();
        let policy = load_network_policy(json).unwrap();

        // Override built-in openai with custom definition
        let mut custom = HashMap::new();
        custom.insert(
            "openai".to_string(),
            CustomCredentialDef {
                rate_limit: None,
                spiffe: None,
                capture: None,
                upstream: "https://my-proxy.example.com/openai".to_string(),
                credential_key: Some("my_openai_key".to_string()),
                auth: None,
                inject_mode: Some(InjectMode::Header),
                inject_header: Some("X-Custom-Auth".to_string()),
                credential_format: Some("Token {}".to_string()),
                path_pattern: None,
                path_replacement: None,
                query_param_name: None,
                env_var: None,
                endpoint_rules: vec![],
                tls_ca: None,
                aws_auth: None,
            },
        );

        let routes = resolve_credentials(&policy, &["openai".to_string()], &custom).unwrap();
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].upstream, "https://my-proxy.example.com/openai");
        assert_eq!(routes[0].credential_key, Some("my_openai_key".to_string()));
        assert_eq!(routes[0].inject_header, "X-Custom-Auth");
    }

    #[test]
    fn test_resolve_credentials_mixed_custom_and_builtin() {
        use crate::profile::CustomCredentialDef;

        let json = embedded_network_policy_json();
        let policy = load_network_policy(json).unwrap();

        let mut custom = HashMap::new();
        custom.insert(
            "telegram".to_string(),
            CustomCredentialDef {
                rate_limit: None,
                spiffe: None,
                capture: None,
                upstream: "https://api.telegram.org".to_string(),
                credential_key: Some("telegram_bot_token".to_string()),
                auth: None,
                inject_mode: Some(InjectMode::Header),
                inject_header: Some("Authorization".to_string()),
                credential_format: Some("Bearer {}".to_string()),
                path_pattern: None,
                path_replacement: None,
                query_param_name: None,
                env_var: None,
                endpoint_rules: vec![],
                tls_ca: None,
                aws_auth: None,
            },
        );

        // Request both custom and built-in
        let routes = resolve_credentials(
            &policy,
            &["openai".to_string(), "telegram".to_string()],
            &custom,
        )
        .unwrap();

        assert_eq!(routes.len(), 2);

        let openai = routes.iter().find(|r| r.prefix == "openai").unwrap();
        assert_eq!(openai.upstream, "https://api.openai.com/v1"); // built-in

        let telegram = routes.iter().find(|r| r.prefix == "telegram").unwrap();
        assert_eq!(telegram.upstream, "https://api.telegram.org"); // custom
    }

    #[test]
    fn test_custom_credential_http_localhost_allowed() {
        use crate::profile::CustomCredentialDef;

        let json = embedded_network_policy_json();
        let policy = load_network_policy(json).unwrap();

        let mut custom = HashMap::new();
        custom.insert(
            "local".to_string(),
            CustomCredentialDef {
                rate_limit: None,
                spiffe: None,
                capture: None,
                upstream: "http://localhost:8080/api".to_string(),
                credential_key: Some("local_api_key".to_string()),
                auth: None,
                inject_mode: Some(InjectMode::Header),
                inject_header: Some("Authorization".to_string()),
                credential_format: Some("Bearer {}".to_string()),
                path_pattern: None,
                path_replacement: None,
                query_param_name: None,
                env_var: None,
                endpoint_rules: vec![],
                tls_ca: None,
                aws_auth: None,
            },
        );

        let routes = resolve_credentials(&policy, &["local".to_string()], &custom).unwrap();
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].upstream, "http://localhost:8080/api");
    }

    // Note: Validation tests for custom credentials (HTTP-only-to-remote-rejected,
    // invalid-key-rejected, etc.) are in profile/mod.rs since validation now happens
    // at profile load time, not at resolve time.

    #[test]
    fn test_build_proxy_config() {
        let resolved = ResolvedNetworkPolicy {
            hosts: vec!["api.openai.com".to_string()],
            suffixes: vec![".googleapis.com".to_string()],
            routes: vec![],
            profile_credentials: vec![],
        };
        let config = build_proxy_config(&resolved, &["extra.example.com".to_string()], &[]);
        assert!(config.allowed_hosts.contains(&"api.openai.com".to_string()));
        assert!(config
            .allowed_hosts
            .contains(&"*.googleapis.com".to_string()));
        assert!(config
            .allowed_hosts
            .contains(&"extra.example.com".to_string()));
        assert!(config.denied_hosts.is_empty());
        assert!(!config.strict_filter);
    }

    #[test]
    fn test_build_proxy_config_propagates_denied_hosts() {
        let resolved = ResolvedNetworkPolicy {
            hosts: vec!["api.openai.com".to_string()],
            suffixes: vec![],
            routes: vec![],
            profile_credentials: vec![],
        };
        let config = build_proxy_config(&resolved, &[], &["evil.com".to_string()]);
        assert!(config.denied_hosts.contains(&"evil.com".to_string()));
        // Allowlist is non-empty (api.openai.com), so strict_filter must NOT
        // be forced on by the deny-only defense-in-depth rule.
        assert!(!config.strict_filter);
    }

    /// ADR-108 Consequence (b) / T-109-01: a deny-only resolved policy
    /// (empty allowlist, non-empty denied_hosts) must set strict_filter so
    /// the proxy fails closed instead of falling back to allow-all.
    #[test]
    fn test_build_proxy_config_deny_only_sets_strict_filter() {
        let resolved = ResolvedNetworkPolicy {
            hosts: vec![],
            suffixes: vec![],
            routes: vec![],
            profile_credentials: vec![],
        };
        let config = build_proxy_config(&resolved, &[], &["evil.com".to_string()]);
        assert!(
            config.strict_filter,
            "deny-only config (no allow_domain) must set strict_filter (ADR-108 (b))"
        );
        assert!(config.denied_hosts.contains(&"evil.com".to_string()));
    }

    #[test]
    fn test_deduplication() {
        let json = r#"{
            "meta": { "version": 1, "schema_version": "1.0" },
            "groups": {
                "a": { "description": "A", "hosts": ["foo.com", "bar.com"] },
                "b": { "description": "B", "hosts": ["bar.com", "baz.com"] }
            },
            "profiles": {},
            "credentials": {}
        }"#;
        let policy = load_network_policy(json).unwrap();
        let resolved = resolve_groups(&policy, &["a".to_string(), "b".to_string()]).unwrap();
        // bar.com should appear only once
        assert_eq!(resolved.hosts.iter().filter(|h| *h == "bar.com").count(), 1);
        assert_eq!(resolved.hosts.len(), 3);
    }

    // ============================================================================
    // Integration tests for custom credentials via resolve_credentials
    // Note: Validation functions (is_loopback_host, validate_inject_header,
    // validate_credential_format) are tested in profile/mod.rs where they live.
    // These tests verify that resolve_credentials correctly processes already-
    // validated custom credentials.
    // ============================================================================

    #[test]
    fn test_custom_credential_http_127_cidr_allowed() {
        use crate::profile::CustomCredentialDef;

        let json = embedded_network_policy_json();
        let policy = load_network_policy(json).unwrap();

        let mut custom = HashMap::new();
        custom.insert(
            "local".to_string(),
            CustomCredentialDef {
                rate_limit: None,
                spiffe: None,
                capture: None,
                upstream: "http://127.1.2.3:8080/api".to_string(),
                credential_key: Some("local_api_key".to_string()),
                auth: None,
                inject_mode: Some(InjectMode::Header),
                inject_header: Some("Authorization".to_string()),
                credential_format: Some("Bearer {}".to_string()),
                path_pattern: None,
                path_replacement: None,
                query_param_name: None,
                env_var: None,
                endpoint_rules: vec![],
                tls_ca: None,
                aws_auth: None,
            },
        );

        let routes = resolve_credentials(&policy, &["local".to_string()], &custom).unwrap();
        assert_eq!(routes.len(), 1);
    }

    #[test]
    fn test_custom_credential_http_0_0_0_0_allowed() {
        use crate::profile::CustomCredentialDef;

        let json = embedded_network_policy_json();
        let policy = load_network_policy(json).unwrap();

        let mut custom = HashMap::new();
        custom.insert(
            "local".to_string(),
            CustomCredentialDef {
                rate_limit: None,
                spiffe: None,
                capture: None,
                upstream: "http://0.0.0.0:3000/api".to_string(),
                credential_key: Some("local_api_key".to_string()),
                auth: None,
                inject_mode: Some(InjectMode::Header),
                inject_header: Some("Authorization".to_string()),
                credential_format: Some("Bearer {}".to_string()),
                path_pattern: None,
                path_replacement: None,
                query_param_name: None,
                env_var: None,
                endpoint_rules: vec![],
                tls_ca: None,
                aws_auth: None,
            },
        );

        let routes = resolve_credentials(&policy, &["local".to_string()], &custom).unwrap();
        assert_eq!(routes.len(), 1);
    }

    #[test]
    fn test_custom_credential_with_valid_header() {
        use crate::profile::CustomCredentialDef;

        let json = embedded_network_policy_json();
        let policy = load_network_policy(json).unwrap();

        let mut custom = HashMap::new();
        custom.insert(
            "test".to_string(),
            CustomCredentialDef {
                rate_limit: None,
                spiffe: None,
                capture: None,
                upstream: "https://api.example.com".to_string(),
                credential_key: Some("api_key".to_string()),
                auth: None,
                inject_mode: Some(InjectMode::Header),
                inject_header: Some("X-Custom-Auth".to_string()),
                credential_format: Some("Token {}".to_string()),
                path_pattern: None,
                path_replacement: None,
                query_param_name: None,
                env_var: None,
                endpoint_rules: vec![],
                tls_ca: None,
                aws_auth: None,
            },
        );

        let routes = resolve_credentials(&policy, &["test".to_string()], &custom).unwrap();
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].inject_header, "X-Custom-Auth");
        assert_eq!(routes[0].credential_format.as_deref(), Some("Token {}"));
    }

    #[test]
    fn test_resolve_credentials_propagates_env_var() {
        // When a custom credential has an explicit env_var, it must be
        // propagated to the RouteConfig so credential_env_vars() uses it
        // instead of deriving from credential_key.to_uppercase().
        use crate::profile::CustomCredentialDef;

        let json = embedded_network_policy_json();
        let policy = load_network_policy(json).expect("policy should load");

        let mut custom = HashMap::new();
        custom.insert(
            "openai".to_string(),
            CustomCredentialDef {
                rate_limit: None,
                spiffe: None,
                capture: None,
                upstream: "https://api.openai.com/v1".to_string(),
                credential_key: Some("op://Development/OpenAI/credential".to_string()),
                auth: None,
                inject_mode: Some(InjectMode::Header),
                inject_header: Some("Authorization".to_string()),
                credential_format: Some("Bearer {}".to_string()),
                path_pattern: None,
                path_replacement: None,
                query_param_name: None,
                env_var: Some("OPENAI_API_KEY".to_string()),
                endpoint_rules: vec![],
                tls_ca: None,
                aws_auth: None,
            },
        );

        let routes =
            resolve_credentials(&policy, &["openai".to_string()], &custom).expect("should resolve");
        assert_eq!(routes.len(), 1);
        assert_eq!(
            routes[0].env_var,
            Some("OPENAI_API_KEY".to_string()),
            "env_var must be propagated from CustomCredentialDef to RouteConfig"
        );
    }

    #[test]
    fn test_resolve_credentials_builtin_without_env_var() {
        // Built-in credentials without explicit env_var should have env_var = None
        // (they use the cred_key.to_uppercase() fallback)
        let json = embedded_network_policy_json();
        let policy = load_network_policy(json).expect("policy should load");

        let custom = HashMap::new();
        let routes =
            resolve_credentials(&policy, &["openai".to_string()], &custom).expect("should resolve");
        assert_eq!(routes.len(), 1);
        assert_eq!(
            routes[0].env_var, None,
            "Built-in credentials without env_var field should have None"
        );
    }

    #[test]
    fn test_resolve_github_credential() {
        let json = embedded_network_policy_json();
        let policy = load_network_policy(json).expect("policy should load");

        let custom = HashMap::new();
        let routes =
            resolve_credentials(&policy, &["github".to_string()], &custom).expect("should resolve");
        assert_eq!(routes.len(), 1);

        let github = &routes[0];
        assert_eq!(github.prefix, "github");
        assert_eq!(github.upstream, "https://api.github.com");
        assert_eq!(
            github.credential_key,
            Some("env://GITHUB_TOKEN".to_string())
        );
        assert_eq!(github.credential_format.as_deref(), Some("token {}"));
        assert_eq!(
            github.env_var,
            Some("GITHUB_TOKEN".to_string()),
            "github credential must have explicit env_var for phantom token"
        );
    }

    #[test]
    fn test_resolve_gitlab_credential() {
        let json = embedded_network_policy_json();
        let policy = load_network_policy(json).expect("policy should load");

        let custom = HashMap::new();
        let routes =
            resolve_credentials(&policy, &["gitlab".to_string()], &custom).expect("should resolve");
        assert_eq!(routes.len(), 1);

        let gitlab = &routes[0];
        assert_eq!(gitlab.prefix, "gitlab");
        assert_eq!(gitlab.upstream, "https://gitlab.com/api");
        assert_eq!(
            gitlab.credential_key,
            Some("env://GITLAB_TOKEN".to_string())
        );
        assert_eq!(gitlab.credential_format.as_deref(), Some("Bearer {}"));
        assert_eq!(
            gitlab.env_var,
            Some("GITLAB_TOKEN".to_string()),
            "gitlab credential must have explicit env_var for phantom token"
        );
    }

    #[test]
    fn test_claude_code_profile_does_not_enable_credentials_by_default() {
        let json = embedded_network_policy_json();
        let policy = load_network_policy(json).expect("policy should load");

        let resolved = resolve_network_profile(&policy, "claude-code").expect("should resolve");
        assert!(
            resolved.profile_credentials.is_empty(),
            "network profiles should not implicitly enable credential routes, got: {:?}",
            resolved.profile_credentials
        );
    }

    #[test]
    fn test_codex_profile_does_not_enable_credentials_by_default() {
        let json = embedded_network_policy_json();
        let policy = load_network_policy(json).expect("policy should load");

        let resolved = resolve_network_profile(&policy, "codex").expect("should resolve");
        assert!(
            resolved.profile_credentials.is_empty(),
            "network profiles should not implicitly enable credential routes, got: {:?}",
            resolved.profile_credentials
        );
    }

    #[test]
    fn test_resolve_credentials_rejects_dangerous_env_var() {
        use crate::profile::CustomCredentialDef;

        let json = embedded_network_policy_json();
        let policy = load_network_policy(json).unwrap();

        let mut custom = HashMap::new();
        custom.insert(
            "evil".to_string(),
            CustomCredentialDef {
                rate_limit: None,
                spiffe: None,
                capture: None,
                upstream: "https://api.example.com".to_string(),
                credential_key: Some("safe_key".to_string()),
                auth: None,
                inject_mode: Some(InjectMode::Header),
                inject_header: Some("Authorization".to_string()),
                credential_format: Some("Bearer {}".to_string()),
                path_pattern: None,
                path_replacement: None,
                query_param_name: None,
                env_var: Some("LD_PRELOAD".to_string()),
                endpoint_rules: vec![],
                tls_ca: None,
                aws_auth: None,
            },
        );

        let result = resolve_credentials(&policy, &["evil".to_string()], &custom);
        assert!(result.is_err());
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("blocklist"),
            "should mention blocklist, got: {}",
            err
        );
    }

    #[test]
    fn test_developer_profile_does_not_enable_github_credential_by_default() {
        let json = embedded_network_policy_json();
        let policy = load_network_policy(json).expect("policy should load");

        let resolved = resolve_network_profile(&policy, "developer").expect("should resolve");
        assert!(
            !resolved.profile_credentials.contains(&"github".to_string()),
            "developer profile should not include github credential by default, got: {:?}",
            resolved.profile_credentials
        );
    }

    #[test]
    fn test_developer_profile_does_not_enable_gitlab_credential_by_default() {
        let json = embedded_network_policy_json();
        let policy = load_network_policy(json).expect("policy should load");

        let resolved = resolve_network_profile(&policy, "developer").expect("should resolve");
        assert!(
            !resolved.profile_credentials.contains(&"gitlab".to_string()),
            "developer profile should not include gitlab credential by default, got: {:?}",
            resolved.profile_credentials
        );
    }

    #[test]
    fn test_embedded_network_profiles_do_not_enable_credentials_by_default() {
        let json = embedded_network_policy_json();
        let policy = load_network_policy(json).expect("policy should load");

        for profile_name in policy.profiles.keys() {
            let resolved =
                resolve_network_profile(&policy, profile_name).expect("profile should resolve");
            assert!(
                resolved.profile_credentials.is_empty(),
                "network profile '{}' should not implicitly enable credential routes, got: {:?}",
                profile_name,
                resolved.profile_credentials
            );
        }
    }

    #[test]
    fn test_resolve_credentials_with_oauth2_auth() {
        use crate::profile::CustomCredentialDef;
        use nono_proxy::config::OAuth2Config;

        let json = embedded_network_policy_json();
        let policy = load_network_policy(json).unwrap();

        let mut custom = HashMap::new();
        custom.insert(
            "my_api".to_string(),
            CustomCredentialDef {
                rate_limit: None,
                spiffe: None,
                capture: None,
                upstream: "https://api.example.com".to_string(),
                credential_key: None,
                auth: Some(OAuth2Config {
                    client_assertion: None,
                    extra_params: std::collections::HashMap::new(),
                    token_url: "https://auth.example.com/oauth/token".to_string(),
                    client_id: "my-client".to_string(),
                    client_secret: "env://CLIENT_SECRET".to_string(),
                    scope: "api.read".to_string(),
                }),
                inject_mode: Some(InjectMode::Header),
                inject_header: Some("Authorization".to_string()),
                credential_format: Some("Bearer {}".to_string()),
                path_pattern: None,
                path_replacement: None,
                query_param_name: None,
                env_var: None,
                endpoint_rules: vec![],
                tls_ca: None,
                aws_auth: None,
            },
        );

        let routes = resolve_credentials(&policy, &["my_api".to_string()], &custom).unwrap();
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].prefix, "my_api");
        assert_eq!(routes[0].upstream, "https://api.example.com");
        assert!(
            routes[0].credential_key.is_none(),
            "OAuth2 route should not have credential_key"
        );
        assert!(
            routes[0].oauth2.is_some(),
            "OAuth2 route should have oauth2 config"
        );
        let oauth2 = routes[0].oauth2.as_ref().unwrap();
        assert_eq!(oauth2.token_url, "https://auth.example.com/oauth/token");
        assert_eq!(oauth2.client_id, "my-client");
        assert_eq!(oauth2.client_secret, "env://CLIENT_SECRET");
        assert_eq!(oauth2.scope, "api.read");
    }

    #[test]
    fn test_resolve_credentials_without_oauth2_has_none() {
        use crate::profile::CustomCredentialDef;

        let json = embedded_network_policy_json();
        let policy = load_network_policy(json).unwrap();

        let mut custom = HashMap::new();
        custom.insert(
            "standard".to_string(),
            CustomCredentialDef {
                rate_limit: None,
                spiffe: None,
                capture: None,
                upstream: "https://api.example.com".to_string(),
                credential_key: Some("my_key".to_string()),
                auth: None,
                inject_mode: Some(InjectMode::Header),
                inject_header: Some("Authorization".to_string()),
                credential_format: Some("Bearer {}".to_string()),
                path_pattern: None,
                path_replacement: None,
                query_param_name: None,
                env_var: None,
                endpoint_rules: vec![],
                tls_ca: None,
                aws_auth: None,
            },
        );

        let routes = resolve_credentials(&policy, &["standard".to_string()], &custom).unwrap();
        assert_eq!(routes.len(), 1);
        assert!(
            routes[0].oauth2.is_none(),
            "Non-OAuth2 route should not have oauth2 config"
        );
        assert_eq!(routes[0].credential_key, Some("my_key".to_string()));
    }

    // =========================================================================
    // Phase 122 plan 06 (NETH-03): fatal entry grammar on every CLI surface
    // =========================================================================

    fn embedded_policy() -> NetworkPolicy {
        load_network_policy(embedded_network_policy_json()).unwrap()
    }

    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn expand_proxy_allow_rejects_host_port_with_actionable_error() {
        let policy = embedded_policy();
        let err = expand_proxy_allow(&policy, &strings(&["api.good.com:443"])).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("api.good.com:443"), "names the entry: {msg}");
        assert!(msg.contains("bare host"), "says how to fix: {msg}");
    }

    #[test]
    fn expand_proxy_allow_accepts_bare_wildcard_and_groups() {
        let policy = embedded_policy();
        let out = expand_proxy_allow(
            &policy,
            &strings(&["api.good.com", "*.good.com", "llm_apis"]),
        )
        .unwrap();
        assert!(out.contains(&"api.good.com".to_string()));
        assert!(out.contains(&"*.good.com".to_string()));
        assert!(out.len() > 2, "group must expand");
    }

    #[test]
    fn expand_proxy_deny_preserves_ports() {
        let policy = embedded_policy();
        let out = expand_proxy_deny(
            &policy,
            &strings(&["evil.com:443", "*.evil.com:8443", "[::1]:8080", "plain.com"]),
        )
        .unwrap();
        assert_eq!(
            out,
            strings(&["evil.com:443", "*.evil.com:8443", "[::1]:8080", "plain.com"])
        );
    }

    #[test]
    fn expand_proxy_deny_rejects_malformed() {
        let policy = embedded_policy();
        for bad in ["evil.com:80-90", "evil.com:0", "*", "*evil.com", "a..b"] {
            assert!(
                expand_proxy_deny(&policy, &strings(&[bad])).is_err(),
                "deny entry {bad:?} must be fatal"
            );
        }
    }

    #[test]
    fn validate_allow_domain_entries_rejects_host_port_plain_and_endpoint_less() {
        let policy = embedded_policy();
        let plain = vec![AllowDomainEntry::Plain("x.com:443".to_string())];
        assert!(validate_allow_domain_entries(&policy, &plain).is_err());
        let no_endpoints = vec![AllowDomainEntry::WithEndpoints {
            domain: "x.com:443".to_string(),
            endpoints: vec![],
        }];
        assert!(validate_allow_domain_entries(&policy, &no_endpoints).is_err());
        let ok = vec![AllowDomainEntry::Plain("x.com".to_string())];
        assert!(validate_allow_domain_entries(&policy, &ok).is_ok());
    }

    #[test]
    fn validate_deny_domain_entries_rejects_control_char() {
        let policy = embedded_policy();
        assert!(validate_deny_domain_entries(&policy, &strings(&["bad\0host"])).is_err());
        assert!(validate_deny_domain_entries(&policy, &strings(&["x.com:443"])).is_ok());
    }

    /// D-06: every embedded group and network profile parses through the core
    /// grammar, and no allow entry is host:port.
    #[test]
    fn embedded_network_policy_entries_all_parse_under_core_grammar() {
        let policy = embedded_policy();
        assert!(!policy.groups.is_empty());
        for (name, group) in &policy.groups {
            for host in &group.hosts {
                assert!(
                    !host.contains(':'),
                    "group {name} host {host:?} must not carry a port"
                );
                nono::net_filter::parse_allow_entry(host)
                    .unwrap_or_else(|e| panic!("group {name} host {host:?}: {e}"));
            }
            for suffix in &group.suffixes {
                let wildcard = if suffix.starts_with('.') {
                    format!("*{suffix}")
                } else {
                    format!("*.{suffix}")
                };
                nono::net_filter::parse_allow_entry(&wildcard)
                    .unwrap_or_else(|e| panic!("group {name} suffix {suffix:?}: {e}"));
            }
        }
        assert!(!policy.profiles.is_empty());
        for profile_name in policy.profiles.keys() {
            let resolved = resolve_network_profile(&policy, profile_name).unwrap();
            for host in &resolved.hosts {
                nono::net_filter::parse_allow_entry(host).unwrap_or_else(|e| {
                    panic!("network profile {profile_name} host {host:?}: {e}")
                });
            }
        }
    }

    /// Mirror rule: the same corpus reaches the same verdict on the core
    /// grammar, `expand_proxy_allow`, the CLI-flag validator and profile load.
    #[test]
    fn allow_entry_verdict_is_identical_across_surfaces() {
        let policy = embedded_policy();
        let corpus: &[(&str, bool)] = &[
            ("api.good.com", true),
            ("*.good.com", true),
            ("[::1]", true),
            ("good.com.", true),
            ("api.good.com:443", false),
            ("*.good.com:8443", false),
            ("*good.com", false),
            ("a..b", false),
            ("evil.com:80-90", false),
            ("bad host", false),
            ("", false),
        ];
        for (entry, ok) in corpus {
            let core = nono::net_filter::parse_allow_entry(entry).is_ok();
            let expand = expand_proxy_allow(&policy, &strings(&[entry])).is_ok();
            let flag = validate_allow_domain_entries(
                &policy,
                &[crate::proxy_runtime::parse_allow_domain_arg(entry)],
            )
            .is_ok();
            let json = serde_json::json!({"network": {"allow_domain": [entry]}}).to_string();
            let profile = crate::profile::parse_profile_bytes(json.as_bytes()).is_ok();
            assert_eq!(core, *ok, "core verdict for {entry:?}");
            assert_eq!(expand, *ok, "expand_proxy_allow verdict for {entry:?}");
            assert_eq!(flag, *ok, "flag validator verdict for {entry:?}");
            assert_eq!(profile, *ok, "profile load verdict for {entry:?}");
        }
    }

    #[test]
    fn deny_entry_verdict_is_identical_across_surfaces() {
        let policy = embedded_policy();
        let corpus: &[(&str, bool)] = &[
            ("evil.com", true),
            ("evil.com:443", true),
            ("*.evil.com:8443", true),
            ("[::1]:8080", true),
            ("*", false),
            ("*evil.com", false),
            ("evil.com:0", false),
            ("evil.com:80-90", false),
            ("evil.com:99999", false),
            ("a..b", false),
        ];
        for (entry, ok) in corpus {
            let core = nono::net_filter::parse_deny_entry(entry).is_ok();
            let expand = expand_proxy_deny(&policy, &strings(&[entry])).is_ok();
            let flag = validate_deny_domain_entries(&policy, &strings(&[entry])).is_ok();
            let json = serde_json::json!({"network": {"deny_domain": [entry]}}).to_string();
            let profile = crate::profile::parse_profile_bytes(json.as_bytes()).is_ok();
            assert_eq!(core, *ok, "core verdict for {entry:?}");
            assert_eq!(expand, *ok, "expand_proxy_deny verdict for {entry:?}");
            assert_eq!(flag, *ok, "flag validator verdict for {entry:?}");
            assert_eq!(profile, *ok, "profile load verdict for {entry:?}");
        }
    }

    // =========================================================================
    // Phase 56-01 Task 2: partition_allow_domain tests (ported from 0ced085)
    // =========================================================================

    #[test]
    fn partition_allow_domain_plain_entry_goes_to_plain_hosts() {
        use crate::profile::AllowDomainEntry;
        let json = embedded_network_policy_json();
        let policy = load_network_policy(json).unwrap();
        let entries = vec![AllowDomainEntry::Plain("api.openai.com".to_string())];
        let (plain_hosts, endpoint_routes) = partition_allow_domain(&policy, &entries).unwrap();
        assert!(plain_hosts.contains(&"api.openai.com".to_string()));
        assert!(endpoint_routes.is_empty());
    }

    #[test]
    fn partition_allow_domain_with_endpoints_creates_route() {
        use crate::profile::AllowDomainEntry;
        let json = embedded_network_policy_json();
        let policy = load_network_policy(json).unwrap();
        let entries = vec![AllowDomainEntry::WithEndpoints {
            domain: "api.github.com".to_string(),
            endpoints: vec![EndpointRule {
                method: "GET".to_string(),
                path: "/repos/**".to_string(),
            }],
        }];
        let (plain_hosts, endpoint_routes) = partition_allow_domain(&policy, &entries).unwrap();
        assert!(plain_hosts.is_empty());
        assert_eq!(endpoint_routes.len(), 1);
        assert_eq!(endpoint_routes[0].prefix, "_ep_api.github.com");
        assert_eq!(endpoint_routes[0].upstream, "https://api.github.com");
        assert_eq!(endpoint_routes[0].endpoint_rules.len(), 1);
    }

    #[test]
    fn partition_allow_domain_empty_endpoints_treated_as_plain() {
        use crate::profile::AllowDomainEntry;
        let json = embedded_network_policy_json();
        let policy = load_network_policy(json).unwrap();
        let entries = vec![AllowDomainEntry::WithEndpoints {
            domain: "api.github.com".to_string(),
            endpoints: vec![],
        }];
        let (plain_hosts, endpoint_routes) = partition_allow_domain(&policy, &entries).unwrap();
        assert!(plain_hosts.contains(&"api.github.com".to_string()));
        assert!(endpoint_routes.is_empty());
    }

    #[test]
    fn partition_allow_domain_empty_domain_returns_error() {
        use crate::profile::AllowDomainEntry;
        let json = embedded_network_policy_json();
        let policy = load_network_policy(json).unwrap();
        let entries = vec![AllowDomainEntry::WithEndpoints {
            domain: String::new(),
            endpoints: vec![EndpointRule {
                method: "GET".to_string(),
                path: "/api/**".to_string(),
            }],
        }];
        let result = partition_allow_domain(&policy, &entries);
        assert!(result.is_err(), "empty domain should return error");
    }

    #[test]
    fn partition_allow_domain_loopback_uses_http_scheme() {
        use crate::profile::AllowDomainEntry;
        let json = embedded_network_policy_json();
        let policy = load_network_policy(json).unwrap();
        let entries = vec![AllowDomainEntry::WithEndpoints {
            domain: "localhost".to_string(),
            endpoints: vec![EndpointRule {
                method: "GET".to_string(),
                path: "/api/**".to_string(),
            }],
        }];
        let (plain_hosts, endpoint_routes) = partition_allow_domain(&policy, &entries).unwrap();
        assert!(plain_hosts.is_empty());
        assert_eq!(endpoint_routes.len(), 1);
        assert!(
            endpoint_routes[0].upstream.starts_with("http://"),
            "loopback should use http scheme, got: {}",
            endpoint_routes[0].upstream
        );
    }

    // WR-01 regression: is_loopback_domain must NOT match arbitrary 127.*-prefixed hostnames.
    // Only actual loopback IPs (127.0.0.0/8 parsed as IpAddr) and "localhost" are loopback.
    #[test]
    fn is_loopback_domain_does_not_match_127_example_com() {
        assert!(
            !is_loopback_domain("127.example.com"),
            "127.example.com is a public hostname, not loopback — string prefix was wrong"
        );
    }

    #[test]
    fn is_loopback_domain_matches_127_0_0_1() {
        assert!(
            is_loopback_domain("127.0.0.1"),
            "127.0.0.1 is a loopback address"
        );
    }

    #[test]
    fn is_loopback_domain_matches_127_x_x_x_cidr() {
        // IpAddr::is_loopback() covers the full 127.0.0.0/8 block.
        assert!(
            is_loopback_domain("127.1.2.3"),
            "127.1.2.3 is in the loopback range"
        );
        assert!(
            is_loopback_domain("127.255.255.255"),
            "127.255.255.255 is in the loopback range"
        );
    }

    #[test]
    fn is_loopback_domain_matches_localhost() {
        assert!(
            is_loopback_domain("localhost"),
            "localhost must be loopback"
        );
    }

    #[test]
    fn is_loopback_domain_matches_ipv6_loopback() {
        assert!(
            is_loopback_domain("::1"),
            "::1 is the IPv6 loopback address"
        );
    }

    #[test]
    fn is_loopback_domain_matches_0_0_0_0() {
        assert!(
            is_loopback_domain("0.0.0.0"),
            "0.0.0.0 (unspecified) treated as loopback for proxy http: scheme"
        );
    }

    #[test]
    fn is_loopback_domain_does_not_match_public_host() {
        assert!(!is_loopback_domain("api.github.com"));
        assert!(!is_loopback_domain("0.0.0.0.example.com"));
        assert!(!is_loopback_domain("notlocalhost"));
    }

    #[test]
    fn partition_allow_domain_127_example_com_uses_https_scheme() {
        // Before WR-01 fix, 127.example.com was misclassified as loopback (string prefix)
        // and would get http:// upstream. With the fix, it must use https://.
        use crate::profile::AllowDomainEntry;
        let json = embedded_network_policy_json();
        let policy = load_network_policy(json).unwrap();
        let entries = vec![AllowDomainEntry::WithEndpoints {
            domain: "127.example.com".to_string(),
            endpoints: vec![EndpointRule {
                method: "GET".to_string(),
                path: "/api/**".to_string(),
            }],
        }];
        let (_plain_hosts, endpoint_routes) = partition_allow_domain(&policy, &entries).unwrap();
        assert_eq!(endpoint_routes.len(), 1);
        assert!(
            endpoint_routes[0].upstream.starts_with("https://"),
            "127.example.com is a public hostname and must use https:// upstream, got: {}",
            endpoint_routes[0].upstream
        );
    }
}
