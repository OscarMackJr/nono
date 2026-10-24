use crate::cli::SandboxArgs;
use crate::launch_runtime::{NetworkIntent, ProxyLaunchOptions};
use crate::network_policy;
use crate::profile::AllowDomainEntry;
use crate::sandbox_prepare::{validate_external_proxy_bypass, PreparedSandbox};
use nono::{CapabilitySet, NonoError, Result, UnixSocketOp};
use std::path::{Path, PathBuf};
use tracing::debug;
use tracing::info;
use tracing::warn;

pub(crate) struct ActiveProxyRuntime {
    pub(crate) env_vars: Vec<(String, String)>,
    pub(crate) handle: Option<nono_proxy::server::ProxyHandle>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct EffectiveProxySettings {
    pub(crate) network_profile: Option<String>,
    pub(crate) allow_domain: Vec<AllowDomainEntry>,
    /// Raw `deny_domain` entries (profile + `--deny-domain`), not yet
    /// group-expanded. Expansion happens in `build_proxy_config_from_flags`
    /// via `network_policy::expand_proxy_deny`.
    pub(crate) deny_domain: Vec<String>,
    /// Raw `no_proxy` entries from `profile.network.no_proxy`. Profile-only
    /// (no `--no-proxy` CLI flag). D-06's overlap validators
    /// (`validate_proxy_launch_no_proxy_conflicts`,
    /// `validate_expanded_proxy_no_proxy_conflicts`) run against these in
    /// `build_proxy_config_from_flags`, before and after `allow_domain`
    /// group-name expansion respectively.
    pub(crate) no_proxy: Vec<String>,
    pub(crate) credentials: Vec<String>,
}

/// Parse a `--allow-domain` CLI argument that may be a bare hostname or a URL with path.
///
/// - Plain hostname (e.g. `api.openai.com`) → `AllowDomainEntry::Plain`
/// - `host:port` (e.g. `api.openai.com:8080`) → `AllowDomainEntry::Plain` carrying the port
///   verbatim (no URL parsing attempted, prevents the scheme-confusion where
///   `url::Url::parse("host:port")` treats the host as the URL scheme). Phase 122 D-12: a
///   port-suffixed allow entry is a FATAL error, raised by `validate_user_domain_lists`
///   (and again by `network_policy::expand_proxy_allow`); the port is never stripped.
/// - URL with non-root path (e.g. `https://api.github.com/repos/my-org/**`) →
///   `AllowDomainEntry::WithEndpoints` with a single wildcard-method rule
/// - URL with root or empty path → `AllowDomainEntry::Plain` (no endpoint restriction)
/// - Unparseable URL or no scheme → `AllowDomainEntry::Plain` (fallback)
///
/// Upstream-commit: 75b2265 (adapted: guard URL parse behind explicit http/https scheme check
/// to avoid mangling `host:port` entries — CR-02 fix)
/// Phase 112 SEC-07: made `pub(crate)` (was private) so `proxy_command.rs`
/// can reuse it verbatim when constructing `ProxyLaunchOptions` from
/// `ProxyArgs` — matches upstream `2663e990`'s own `pub(crate)` promotion.
pub(crate) fn parse_allow_domain_arg(input: &str) -> AllowDomainEntry {
    let looks_like_url = input.starts_with("http://") || input.starts_with("https://");
    if looks_like_url {
        if let Ok(parsed) = url::Url::parse(input) {
            if let Some(host) = parsed.host_str() {
                let domain = host.to_string();
                let path = parsed.path();
                return if path.is_empty() || path == "/" {
                    AllowDomainEntry::Plain(domain)
                } else {
                    AllowDomainEntry::WithEndpoints {
                        domain,
                        endpoints: vec![nono_proxy::config::EndpointRule {
                            method: "*".to_string(),
                            path: path.to_string(),
                        }],
                    }
                };
            }
        }
    }
    AllowDomainEntry::Plain(input.to_string())
}

/// Parse a `--allow-endpoint SERVICE:METHOD:PATH` argument into a
/// `(service_prefix, EndpointRule)` pair, or an error if the argument is
/// malformed.
///
/// Format: `SERVICE:METHOD:PATH` where:
/// - `SERVICE` is the credential/route prefix (e.g., `openai`, `github`)
/// - `METHOD` is an HTTP method or `*` (e.g., `GET`, `POST`, `*`)
/// - `PATH` is an exact or glob path pattern starting with `/` (e.g., `/v1/chat/completions`,
///   `/repos/*/issues`)
///
/// Upstream 46bcfbb9 (#1127): absorbed; returns `Result` for fail-fast error reporting.
///
/// Phase 112 SEC-07: made `pub(crate)` (was private) so `proxy_command.rs`
/// can reuse it — matches upstream `2663e990`'s own `pub(crate)` promotion.
pub(crate) fn parse_allow_endpoint_arg(
    entry: &str,
) -> nono::Result<(String, nono_proxy::config::EndpointRule)> {
    let err = || {
        nono::NonoError::ConfigParse(format!(
            "--allow-endpoint '{}': expected format SERVICE:METHOD:PATH \
             (e.g., 'github:GET:/repos/*/issues')",
            entry
        ))
    };
    let (service, rest) = entry.split_once(':').ok_or_else(err)?;
    let (method, path) = rest.split_once(':').ok_or_else(err)?;
    if service.is_empty() || method.is_empty() || path.is_empty() {
        return Err(err());
    }
    if !path.starts_with('/') {
        return Err(nono::NonoError::ConfigParse(format!(
            "--allow-endpoint '{}': path pattern must start with '/' \
             (e.g., '/repos/*/issues', not 'repos/*/issues')",
            entry
        )));
    }
    Ok((
        service.to_string(),
        nono_proxy::config::EndpointRule {
            method: method.to_string(),
            path: path.to_string(),
        },
    ))
}

/// Validate the user-supplied allow/deny domain lists (profile + CLI flags)
/// against the core entry grammar before any further work.
pub(crate) fn validate_user_domain_lists(
    allow_domain: &[AllowDomainEntry],
    deny_domain: &[String],
) -> Result<()> {
    let net_policy = network_policy::load_network_policy(
        crate::config::embedded::embedded_network_policy_json(),
    )?;
    network_policy::validate_allow_domain_entries(&net_policy, allow_domain)?;
    network_policy::validate_deny_domain_entries(&net_policy, deny_domain)
}

/// Prepare the network intent for the sandbox run.
///
/// Returns a `NetworkIntent` describing the resolved network mode:
/// - `BlockAll` when `--block-net` or profile `network.block` wins over any proxy config.
/// - `ProxyFiltered(opts)` when proxy-activating features are configured.
/// - `Unrestricted` when `--allow-net` or no network flags are given.
///
/// Upstream 72bcfd66 (#1225): changed return type from ProxyLaunchOptions to NetworkIntent;
/// removed ProxyOnly { port: 0 } placeholder detection (no longer set in capability_ext.rs);
/// replaced network_block_requested with profile_network_block + direct args.block_net check.
pub(crate) fn prepare_proxy_launch_options(
    args: &SandboxArgs,
    prepared: &PreparedSandbox,
    silent: bool,
) -> Result<NetworkIntent> {
    validate_external_proxy_bypass(args, prepared)?;

    let effective_proxy = resolve_effective_proxy_settings(args, prepared);
    validate_user_domain_lists(&effective_proxy.allow_domain, &effective_proxy.deny_domain)?;
    let network_profile = effective_proxy.network_profile;
    let allow_domain = effective_proxy.allow_domain;
    let deny_domain = effective_proxy.deny_domain;
    let no_proxy = effective_proxy.no_proxy;
    let credentials = effective_proxy.credentials;
    let allow_bind_ports = merge_dedup_ports(&prepared.listen_ports, &args.allow_bind);

    let upstream_proxy = if args.allow_net {
        None
    } else {
        args.external_proxy
            .clone()
            .or_else(|| prepared.upstream_proxy.clone())
    };

    let upstream_bypass = if args.allow_net {
        Vec::new()
    } else if args.external_proxy.is_some() {
        args.external_proxy_bypass.clone()
    } else {
        let mut bypass = prepared.upstream_bypass.clone();
        bypass.extend(args.external_proxy_bypass.clone());
        bypass
    };

    // Determine whether any proxy-activating configuration is present.
    //
    // ADR-108 Consequence (c): `deny_domain` is DELIBERATELY excluded from
    // this OR-chain — unlike `allow_domain`, which IS a term. Upstream's
    // `deny_domain` activates the proxy on its own ("allow everything
    // except these domains"); this fork rejects that trigger. A
    // deny+allow_domain configuration still activates via the
    // `!allow_domain.is_empty()` term above. This is safe only because
    // `sandbox_prepare::validate_deny_domain_requires_allow_domain` (D-04)
    // runs upstream of this function on BOTH `nono run` call sites
    // (command_runtime.rs's dry-run branch and launch_runtime.rs's real
    // launch path) and rejects every deny-only state before it can reach
    // `would_activate` — so a bare `deny_domain` can never appear here
    // without a paired `allow_domain`.
    let would_activate = !credentials.is_empty()
        || network_profile.is_some()
        || !allow_domain.is_empty()
        || upstream_proxy.is_some()
        || !prepared.custom_credentials.is_empty(); // #1197 / D-07

    // #1392 / Phase 122 D-16: blocking all network access and routing through
    // an upstream proxy contradict each other (the upstream proxy would be
    // unreachable, or, for profile `network.block`, the session would be
    // silently half-confined). Hard error, no warn-first.
    if args.block_net || prepared.profile_network_block {
        let upstream_source = if args.external_proxy.is_some() {
            Some("--upstream-proxy")
        } else if prepared.upstream_proxy.is_some() && !args.allow_net {
            Some("profile `network.upstream_proxy`")
        } else {
            None
        };
        if let Some(upstream_source) = upstream_source {
            let block_source = if args.block_net {
                "--block-net"
            } else {
                "profile `network.block`"
            };
            return Err(nono::NonoError::ConfigParse(format!(
                "{block_source} cannot be combined with {upstream_source}: blocking all \
                 network access makes the upstream proxy unreachable. Remove \
                 {block_source} to use the upstream proxy, or remove {upstream_source} \
                 to keep the network blocked."
            )));
        }
    }

    // --block-net always wins; profile network.block yields to any proxy config.
    // Per upstream 72bcfd66 (#1225): block_wins replaces the old NetworkMode::Blocked check.
    let block_wins = args.block_net || (prepared.profile_network_block && !would_activate);

    if block_wins {
        if would_activate {
            warn!(
                "--block-net is active; ignoring proxy configuration \
                 that would re-enable network access"
            );
            if !silent {
                eprintln!(
                    "  [nono] Warning: --block-net overrides proxy/credential settings. \
                     Network remains fully blocked."
                );
            }
        }
        return Ok(NetworkIntent::BlockAll);
    }

    if args.allow_net {
        return Ok(NetworkIntent::Unrestricted);
    }

    // Profile network.block + proxy flags → strict mode: deny unlisted hosts.
    let strict_filter = prepared.profile_network_block;

    let active = would_activate;

    // Parse --allow-endpoint SERVICE:METHOD:PATH args into typed (prefix, EndpointRule) pairs.
    // Fails fast on the first malformed argument (service missing, path missing leading '/').
    let endpoint_restrictions = args
        .allow_endpoint
        .iter()
        .map(|s| parse_allow_endpoint_arg(s))
        .collect::<nono::Result<Vec<_>>>()?;

    Ok(NetworkIntent::ProxyFiltered(Box::new(ProxyLaunchOptions {
        active,
        network_profile,
        allow_domain,
        deny_domain,
        no_proxy,
        credentials,
        custom_credentials: prepared.custom_credentials.clone(),
        upstream_proxy,
        upstream_bypass,
        allow_bind_ports,
        proxy_port: args.proxy_port,
        open_url_origins: prepared.open_url_origins.clone(),
        open_url_allow_localhost: prepared.open_url_allow_localhost,
        allow_launch_services_active: prepared.allow_launch_services_active,
        strict_filter,
        enable_h2: prepared.allow_http2_requested || args.allow_http2,
        endpoint_restrictions,
        // Set to `true` by the run path when `--no-audit` is given.
        audit_disabled: false,
    })))
}

pub(crate) fn resolve_effective_proxy_settings(
    args: &SandboxArgs,
    prepared: &PreparedSandbox,
) -> EffectiveProxySettings {
    if args.allow_net {
        return EffectiveProxySettings {
            network_profile: None,
            allow_domain: Vec::new(),
            deny_domain: Vec::new(),
            no_proxy: Vec::new(),
            credentials: Vec::new(),
        };
    }

    let network_profile = args
        .network_profile
        .clone()
        .or_else(|| prepared.network_profile.clone());
    // Clone the structured entries from PreparedSandbox (already Vec<AllowDomainEntry> —
    // endpoint rules from profile WithEndpoints entries are preserved end-to-end).
    // CLI --allow-domain args are parsed and appended; they use parse_allow_domain_arg
    // because they arrive as raw strings from the command line.
    let mut allow_domain: Vec<AllowDomainEntry> = prepared.allow_domain.clone();
    allow_domain.extend(args.allow_proxy.iter().map(|s| parse_allow_domain_arg(s)));
    // deny_domain mirrors allow_domain's merge (profile entries + CLI flag),
    // but stays a flat Vec<String> — group-name expansion happens later in
    // build_proxy_config_from_flags via network_policy::expand_proxy_deny.
    let mut deny_domain = prepared.deny_domain.clone();
    deny_domain.extend(args.deny_proxy.iter().cloned());
    // no_proxy is profile-only — there is no `--no-proxy` CLI flag, so this
    // is a straight clone (no merge step).
    let no_proxy = prepared.no_proxy.clone();
    let mut credentials = prepared.credentials.clone();
    credentials.extend(args.proxy_credential.clone());

    EffectiveProxySettings {
        network_profile,
        allow_domain,
        deny_domain,
        no_proxy,
        credentials,
    }
}

pub(crate) fn merge_dedup_ports(a: &[u16], b: &[u16]) -> Vec<u16> {
    let mut ports = a.to_vec();
    ports.extend_from_slice(b);
    ports.sort_unstable();
    ports.dedup();
    ports
}

/// D-06 (#1415) / T-109-08 sibling: reject a `no_proxy` entry that overlaps a
/// LITERAL (pre-group-expansion) `allow_domain` entry on `ProxyLaunchOptions`.
///
/// This is the CLI-flag-layer counterpart to `profile::validate_profile_no_proxy`
/// — it runs on the fully-merged (profile + CLI) `ProxyLaunchOptions`, catching
/// overlaps that only appear after `--allow-domain`/profile merge. It does NOT
/// see allow_domain group names expanded to their member hosts — that is
/// `validate_expanded_proxy_no_proxy_conflicts`'s job, run later once
/// `network_policy::partition_allow_domain` has expanded them.
///
/// Uses `nono_proxy::config::no_proxy_entry_overlaps_host_pattern` (Plan
/// 109-02's proxy-crate validator) so this check's overlap semantics stay
/// identical to the proxy-crate's own runtime overlap check.
fn validate_proxy_launch_no_proxy_conflicts(proxy: &ProxyLaunchOptions) -> Result<()> {
    for no_proxy_entry in &proxy.no_proxy {
        for allow in &proxy.allow_domain {
            let host = allow.domain();
            if nono_proxy::config::no_proxy_entry_overlaps_host_pattern(no_proxy_entry, host) {
                return Err(NonoError::ConfigParse(format!(
                    "no_proxy entry '{no_proxy_entry}' overlaps allow_domain entry '{host}' — \
                     a no_proxy bypass cannot cover a host explicitly allowed through the proxy \
                     (D-06)."
                )));
            }
        }
    }
    Ok(())
}

/// D-06 (#1415) / T-109-09: reject a `no_proxy` entry that overlaps a host
/// reachable only AFTER `allow_domain` group-name expansion
/// (`network_policy::partition_allow_domain`).
///
/// `validate_proxy_launch_no_proxy_conflicts` only sees literal `allow_domain`
/// strings/group names as declared — a `no_proxy` entry naming a host that is
/// merely a MEMBER of an allowed group (not the group name itself) would
/// silently slip through that check. This validator runs against
/// `plain_hosts` — the already-expanded host list — closing that gap.
fn validate_expanded_proxy_no_proxy_conflicts(
    no_proxy: &[String],
    plain_hosts: &[String],
) -> Result<()> {
    for no_proxy_entry in no_proxy {
        for host in plain_hosts {
            if nono_proxy::config::no_proxy_entry_overlaps_host_pattern(no_proxy_entry, host) {
                return Err(NonoError::ConfigParse(format!(
                    "no_proxy entry '{no_proxy_entry}' overlaps allow_domain host '{host}' \
                     (reached via network-policy group-name expansion) — a no_proxy bypass \
                     cannot cover a host explicitly allowed through the proxy (D-06)."
                )));
            }
        }
    }
    Ok(())
}

pub(crate) fn build_proxy_config_from_flags(
    proxy: &ProxyLaunchOptions,
) -> Result<nono_proxy::config::ProxyConfig> {
    // D-06 (#1415): reject a no_proxy entry that overlaps a literal
    // (pre-group-expansion) allow_domain entry before doing any further
    // work. The group-expanded overlap check (`validate_expanded_proxy_no_proxy_conflicts`)
    // runs later, once `plain_hosts` is available.
    validate_proxy_launch_no_proxy_conflicts(proxy)?;

    let net_policy_json = crate::config::embedded::embedded_network_policy_json();
    let net_policy = network_policy::load_network_policy(net_policy_json)?;

    let mut resolved = if let Some(ref profile_name) = proxy.network_profile {
        network_policy::resolve_network_profile(&net_policy, profile_name)?
    } else {
        network_policy::ResolvedNetworkPolicy {
            hosts: Vec::new(),
            suffixes: Vec::new(),
            routes: Vec::new(),
            profile_credentials: Vec::new(),
        }
    };

    let mut all_credentials = resolved.profile_credentials.clone();
    for cred in &proxy.credentials {
        if !all_credentials.contains(cred) {
            all_credentials.push(cred.clone());
        }
    }

    let routes = network_policy::resolve_credentials(
        &net_policy,
        &all_credentials,
        &proxy.custom_credentials,
    )?;
    resolved.routes = routes;

    // Phase 122 NETH-05 (D-14): map profile-declared per-route rate limits
    // onto ProxyConfig.route_rate_limits, keyed by the route prefix (the
    // credential name). Only credentials that became active routes are
    // mapped; the proxy re-validates the whole map at start (fail-closed).
    let mut route_rate_limits = std::collections::BTreeMap::new();
    for name in &all_credentials {
        if let Some(limit) = proxy
            .custom_credentials
            .get(name)
            .and_then(|cred| cred.rate_limit.as_ref())
        {
            route_rate_limits.insert(name.clone(), limit.clone());
        }
    }

    // Partition allow_domain entries into plain hosts and endpoint-scoped routes.
    // C5 rider (22e6c40): also push endpoint route upstreams into plain_hosts so
    // the proxy filter allowlist allows upstream TCP connections for TLS-intercept routes.
    let (mut plain_hosts, endpoint_routes) =
        network_policy::partition_allow_domain(&net_policy, &proxy.allow_domain)?;
    // Phase 122 D-12: allow-list entries are bare hosts (a host:port allow entry
    // is a fatal load error), so the upstream authority is reduced to its host
    // by URL parsing (IPv6 safe), never by slicing on ':'.
    for route in &endpoint_routes {
        if route.upstream.starts_with("https://") || route.upstream.starts_with("http://") {
            let parsed = url::Url::parse(&route.upstream).map_err(|e| {
                nono::NonoError::ConfigParse(format!(
                    "endpoint route upstream {:?} is not a valid URL: {e}",
                    route.upstream
                ))
            })?;
            let host = parsed.host_str().ok_or_else(|| {
                nono::NonoError::ConfigParse(format!(
                    "endpoint route upstream {:?} has no host",
                    route.upstream
                ))
            })?;
            // Phase 122 WR-01 / D-12: a non-default upstream port must never
            // be widened into a bare-host allow entry (that would admit
            // CONNECT to the host on EVERY port, outside the L7 endpoint
            // rules). Port-scoped allows are deferred, so refuse it loudly.
            if let Some(port) = parsed.port() {
                return Err(nono::NonoError::ConfigParse(format!(
                    "endpoint-scoped allow for {:?} names port {port}; a port-qualified \
                     endpoint upstream is not supported because it cannot be scoped \
                     to that port (it would allow host {host:?} on every port). Use the \
                     default port for the scheme, or remove the port",
                    route.upstream
                )));
            }
            plain_hosts.push(host.to_string());
        }
    }
    resolved.routes.extend(endpoint_routes);

    // D-06 (#1415) / T-109-09: reject a no_proxy entry that overlaps a host
    // reachable only after allow_domain group-name expansion. Must run AFTER
    // `plain_hosts` is fully assembled (including endpoint-route upstream
    // hosts pushed in above) — the pre-expansion check above only sees
    // literal allow_domain strings/group names, not their expanded members.
    validate_expanded_proxy_no_proxy_conflicts(&proxy.no_proxy, &plain_hosts)?;

    // Expand deny_domain entries (group-name expansion, else literal
    // hostname) the same way allow_domain is expanded above.
    let denied_hosts = network_policy::expand_proxy_deny(&net_policy, &proxy.deny_domain)?;

    let mut proxy_config =
        network_policy::build_proxy_config(&resolved, &plain_hosts, &denied_hosts);
    // OR, not overwrite: build_proxy_config already applied ADR-108
    // Consequence (b)'s deny-only strict-selection; proxy.strict_filter
    // (block-net / profile network.block) must widen, never narrow, that
    // decision.
    proxy_config.strict_filter = proxy.strict_filter || proxy_config.strict_filter;
    proxy_config.route_rate_limits = route_rate_limits;
    proxy_config.enable_h2 = proxy.enable_h2;
    proxy_config.enable_network_audit = !proxy.audit_disabled;
    // D-06: profile-declared no_proxy entries (already overlap-validated
    // above) flow into ProxyConfig.no_proxy, where server.rs's
    // push_no_proxy_entry pipeline (Plan 109-02) emits them into the
    // generated NO_PROXY/no_proxy env var and re-validates them (grammar +
    // allowed-host overlap) fail-closed before any ProxyHandle is
    // constructed. Without this assignment, a validated no_proxy entry
    // would never actually reach the running proxy.
    proxy_config.no_proxy = proxy.no_proxy.clone();

    // Apply per-service endpoint restrictions from `--allow-endpoint` args.
    // Runs before domain-endpoint routes are merged so the prefix lookup
    // only matches credential routes (never `_ep_*` entries).
    // Errors if a specified service prefix is not found in active routes —
    // this prevents silently no-op restrictions (fail-secure; upstream 46bcfbb9).
    for (service_prefix, rule) in &proxy.endpoint_restrictions {
        let route = proxy_config
            .routes
            .iter_mut()
            .find(|r| r.prefix.trim_matches('/') == service_prefix.as_str())
            .ok_or_else(|| {
                nono::NonoError::ConfigParse(format!(
                    "--allow-endpoint: service '{}' not found in active credentials; \
                     ensure --credential {} is also specified",
                    service_prefix, service_prefix
                ))
            })?;
        route.endpoint_rules.push(rule.clone());
    }

    if let Some(ref addr) = proxy.upstream_proxy {
        proxy_config.external_proxy = Some(nono_proxy::config::ExternalProxyConfig {
            address: addr.clone(),
            auth: None,
            bypass_hosts: proxy.upstream_bypass.clone(),
        });
    }

    if let Some(port) = proxy.proxy_port {
        proxy_config.bind_port = port;
    }

    Ok(proxy_config)
}

/// Canonicalize a path (resolving symlinks such as `/var` -> `/private/var`
/// on macOS), falling back to the original, unresolved path if it (or a
/// parent directory) does not yet exist. Mirrors the canonicalize-or-fall-back
/// idiom `policy.rs::add_deny_access_rules` uses for socket paths that may
/// not exist at policy-computation time.
fn try_canonicalize(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// Collect every SPIRE Workload API socket path a resolved route set
/// configures — both the direct `RouteConfig.spiffe` auth path and the
/// `oauth2.client_assertion` (RFC 7523 SPIFFE-JWT-bearer) alternative. Both
/// shapes cause the proxy to open a connection to the local SPIRE agent
/// socket on the sandboxed child's behalf, so both need isolation.
fn collect_spiffe_socket_paths(routes: &[nono_proxy::config::RouteConfig]) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for route in routes {
        if let Some(nono_proxy::config::SpiffeAuthConfig::Jwt {
            ref workload_api_socket,
            ..
        }) = route.spiffe
        {
            paths.push(PathBuf::from(workload_api_socket));
        }
        if let Some(ref oauth2) = route.oauth2 {
            if let Some(nono_proxy::config::ClientAssertionConfig::SpiffeJwt {
                ref workload_api_socket,
                ..
            }) = oauth2.client_assertion
            {
                paths.push(PathBuf::from(workload_api_socket));
            }
        }
    }
    paths.sort();
    paths.dedup();
    paths
}

/// Seatbelt rule that denies connecting to a SPIFFE Workload API socket.
///
/// D-11 (ALREADY SAFE): the target is a single leaf socket, so this stays an
/// exact `path` rule. A `subpath` here would over-deny siblings in the socket's
/// directory. Cfg-free so the rule text is testable on every host.
fn spiffe_socket_deny_rule(path: &str) -> Result<String> {
    let escaped = crate::policy::escape_seatbelt_path(path)?;
    Ok(format!("(deny network-outbound (path \"{}\"))", escaped))
}

/// Deny the sandboxed child direct access to every configured SPIRE Workload
/// API socket path (NET-02, Phase 113; T-113-04). The proxy — not the
/// sandboxed child — holds the workload identity; the entire point of the
/// SPIFFE feature is that the child can never self-issue SVIDs by reaching
/// the agent socket directly.
///
/// - **Linux:** deny-by-omission. Landlock is strictly allow-list-only (see
///   CLAUDE.md's Linux platform note), so simply never issuing a
///   `unix_socket` grant for this path is a structural, not incidental,
///   isolation guarantee.
/// - **macOS:** an explicit Seatbelt `(deny network-outbound (path ...))`
///   rule, mirroring `policy.rs::add_deny_access_rules`'s existing Unix-socket
///   deny pattern — `connect(2)` on an AF_UNIX socket is enforced by
///   Seatbelt as network-outbound, not as a file operation, so a file-only
///   deny would not stop it.
/// - **Windows:** logged as a residual-risk no-op, not silently assumed
///   protected — AppContainer's default-deny behavior for unlisted
///   Unix-domain-socket paths was not independently verified this phase
///   (113-RESEARCH.md's Security Domain note; T-113-05, accepted residual
///   risk, confirmed/closed in a later phase's final verification pass).
///
/// Hard-errors (`NonoError`, never `warn!`) if the profile's OWN
/// `unix_socket` capability grants already cover the exact socket path —
/// that is a real conflict the operator must resolve explicitly, not
/// something this function may silently paper over or downgrade to a log
/// line (CLAUDE.md "Fail Secure").
pub(crate) fn enforce_spiffe_socket_isolation(
    caps: &mut CapabilitySet,
    routes: &[nono_proxy::config::RouteConfig],
) -> Result<()> {
    let socket_paths = collect_spiffe_socket_paths(routes);
    if socket_paths.is_empty() {
        return Ok(());
    }

    for socket_path in &socket_paths {
        let canonical = try_canonicalize(socket_path);

        if caps.unix_socket_allowed(&canonical, UnixSocketOp::Connect) {
            return Err(NonoError::ConfigParse(format!(
                "profile grants direct unix_socket access to '{}', which is also configured as \
                 a SPIFFE Workload API socket; the sandboxed child must never reach the SPIRE \
                 agent socket directly. Remove the conflicting unix_socket grant, or remove the \
                 spiffe/client_assertion route that uses this socket.",
                canonical.display()
            )));
        }

        if cfg!(target_os = "macos") {
            let utf8_path = crate::policy::path_to_utf8(&canonical)?;
            caps.add_platform_rule(spiffe_socket_deny_rule(utf8_path)?)?;
        } else {
            // Linux: deny-by-omission is structural (Landlock allow-list-only,
            // no unix_socket grant issued). Windows: residual risk, not a
            // proven deny — see the doc comment above.
            debug!(
                "SPIFFE Workload API socket '{}' isolated from the sandboxed child by \
                 deny-by-omission (no unix_socket grant issued; Windows AppContainer coverage \
                 not independently verified — see T-113-05)",
                canonical.display()
            );
        }
    }

    Ok(())
}

/// Start the proxy runtime based on the resolved `NetworkIntent`.
///
/// Upstream 72bcfd66 (#1225): signature changed from `&ProxyLaunchOptions` to `&NetworkIntent`;
/// callers now pass the intent returned by `prepare_proxy_launch_options` directly.
/// Non-proxy intents (BlockAll, Unrestricted) return an inactive runtime without starting
/// a proxy server; ProxyFiltered with active=false also returns inactive.
pub(crate) fn start_proxy_runtime(
    intent: &NetworkIntent,
    caps: &mut CapabilitySet,
) -> Result<ActiveProxyRuntime> {
    start_proxy_runtime_with(
        intent,
        caps,
        |rt, cfg| {
            rt.block_on(async { nono_proxy::server::start(cfg).await })
                .map_err(|e| NonoError::SandboxInit(format!("Failed to start proxy: {}", e)))
        },
        &[],
    )
}

/// The FINAL expanded allowlist the proxy will enforce for `intent`
/// (Phase 126.1 D-02/T-126.1-47).
///
/// This is the `allowed_hosts` of the exact `ProxyConfig` that
/// [`start_proxy_runtime`] / [`start_proxy_runtime_with_session`] build (both
/// go through `build_proxy_config_from_flags`), so the list used to validate
/// injection FQDNs can never diverge from the enforced one. An agent session
/// needs an active filtering proxy: any other intent is refused.
///
/// # Errors
///
/// `NonoError::ConfigParse` when the intent has no active proxy, or any error
/// `build_proxy_config_from_flags` reports.
#[cfg(windows)]
pub(crate) fn resolve_allowed_hosts(intent: &NetworkIntent) -> Result<Vec<String>> {
    match intent {
        NetworkIntent::ProxyFiltered(opts) if opts.active => {
            Ok(build_proxy_config_from_flags(opts)?.allowed_hosts)
        }
        _ => Err(NonoError::ConfigParse(
            "agent sessions require an active network proxy with an allowlist covering the \
             injected services"
                .to_string(),
        )),
    }
}

/// [`start_proxy_runtime`] with session-scoped injecting routes (Phase 126.1).
///
/// `key` is the single minted agent key (moved in; the proxy duplicates it per
/// route). `routes` are the `inject_on` services only; the returned env vars
/// carry exactly one `NONO_SERVICE_<NAME>_URL` per route (D-04) built from the
/// proxy's actual bound port, in addition to the usual proxy variables.
///
/// # Errors
///
/// Anything [`start_proxy_runtime`] reports, plus a route/key refusal from
/// `nono_proxy::session_route::start_with_session_routes`.
#[cfg(windows)]
pub(crate) fn start_proxy_runtime_with_session(
    intent: &NetworkIntent,
    caps: &mut CapabilitySet,
    key: nono_proxy::agent_key::KeyMaterial,
    expires_at_unix: u64,
    user_key_digest: &[u8; 32],
    routes: Vec<nono_proxy::session_route::SessionRouteSpec>,
) -> Result<ActiveProxyRuntime> {
    let services: Vec<nono::ServiceId> = routes.iter().map(|r| r.service).collect();
    // Held in zeroizing memory; compared in constant time downstream.
    let user_key_digest = zeroize::Zeroizing::new(*user_key_digest);
    start_proxy_runtime_with(
        intent,
        caps,
        move |rt, cfg| {
            rt.block_on(async {
                nono_proxy::session_route::start_with_session_routes(
                    cfg,
                    key,
                    expires_at_unix,
                    &user_key_digest,
                    routes,
                )
                .await
            })
            .map_err(|e| NonoError::SandboxInit(format!("Failed to start proxy: {}", e)))
        },
        &services,
    )
}

/// Shared proxy start. `start` receives the built config and the runtime and
/// returns the bound handle; `session_services` adds one
/// `NONO_SERVICE_<NAME>_URL` per entry (empty for ordinary runs).
fn start_proxy_runtime_with(
    intent: &NetworkIntent,
    caps: &mut CapabilitySet,
    start: impl FnOnce(
        &tokio::runtime::Runtime,
        nono_proxy::config::ProxyConfig,
    ) -> Result<nono_proxy::server::ProxyHandle>,
    session_services: &[nono::ServiceId],
) -> Result<ActiveProxyRuntime> {
    let proxy = match intent {
        NetworkIntent::ProxyFiltered(opts) if opts.active => opts.as_ref(),
        _ => {
            return Ok(ActiveProxyRuntime {
                env_vars: Vec::new(),
                handle: None,
            });
        }
    };

    let mut proxy_config = build_proxy_config_from_flags(proxy)?;
    proxy_config.direct_connect_ports = caps.tcp_connect_ports().to_vec();
    // NET-02 (Phase 113, T-113-04): isolate every configured SPIRE Workload
    // API socket from the sandboxed child BEFORE the proxy (which needs to
    // reach that same socket) starts. Fails the launch (fail-secure) rather
    // than starting a proxy the child could bypass by connecting to the
    // agent socket itself.
    enforce_spiffe_socket_isolation(caps, &proxy_config.routes)?;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| NonoError::SandboxInit(format!("Failed to start proxy runtime: {}", e)))?;
    let handle = start(&rt, proxy_config.clone())?;

    let port = handle.port;
    if proxy.allow_bind_ports.is_empty() {
        info!("Network proxy started on localhost:{}", port);
    } else {
        info!(
            "Network proxy started on localhost:{}, bind ports: {:?}",
            port, proxy.allow_bind_ports
        );
    }

    // Per-route diagnostic banner. Lifts credential resolution status —
    // including misses — to the user-visible info level so the silent
    // "WARN at debug" failure mode (issue #797) becomes immediately
    // discoverable.
    let route_rows = handle.route_diagnostics(&proxy_config);
    if !route_rows.is_empty() {
        info!("Proxy routes:");
        for (prefix, summary) in &route_rows {
            info!("  /{}  {}", prefix, summary);
        }
        if handle.intercept_ca_path().is_some() {
            info!(
                "TLS interception trust bundle: {}",
                handle
                    .intercept_ca_path()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default()
            );
        }
    }

    let proxy_diagnostics = handle.diagnostics();
    if !proxy_diagnostics.is_empty() {
        crate::output::print_proxy_diagnostics(proxy_diagnostics);
    }
    caps.set_network_mode_mut(nono::NetworkMode::ProxyOnly {
        port,
        bind_ports: proxy.allow_bind_ports.clone(),
    });

    let mut env_vars: Vec<(String, String)> = Vec::new();
    for (key, value) in handle.env_vars() {
        env_vars.push((key, value));
    }

    for (key, value) in handle.credential_env_vars(&proxy_config) {
        env_vars.push((key, value));
    }

    // D-04: per-session service URLs, built from the actually bound port and
    // from nowhere else.
    env_vars.extend(nono_proxy::session_route::session_service_env_vars(
        port,
        session_services,
    ));

    std::mem::forget(rt);

    Ok(ActiveProxyRuntime {
        env_vars,
        handle: Some(handle),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::AllowDomainEntry;

    /// Upstream-commit: 75b2265 — parse_allow_domain_arg tests
    #[test]
    fn parse_allow_domain_plain_hostname() {
        let entry = parse_allow_domain_arg("api.openai.com");
        assert_eq!(entry, AllowDomainEntry::Plain("api.openai.com".to_string()));
    }

    #[test]
    fn parse_allow_domain_url_with_path_produces_with_endpoints() {
        let entry = parse_allow_domain_arg("https://api.github.com/repos/my-org/**");
        assert_eq!(
            entry,
            AllowDomainEntry::WithEndpoints {
                domain: "api.github.com".to_string(),
                endpoints: vec![nono_proxy::config::EndpointRule {
                    method: "*".to_string(),
                    path: "/repos/my-org/**".to_string(),
                }],
            }
        );
    }

    #[test]
    fn parse_allow_domain_url_with_root_path_produces_plain() {
        let entry = parse_allow_domain_arg("https://api.github.com/");
        assert_eq!(entry, AllowDomainEntry::Plain("api.github.com".to_string()));
    }

    #[test]
    fn parse_allow_domain_url_no_path_produces_plain() {
        let entry = parse_allow_domain_arg("https://api.github.com");
        assert_eq!(entry, AllowDomainEntry::Plain("api.github.com".to_string()));
    }

    #[test]
    fn parse_allow_domain_unparseable_input_falls_back_to_plain() {
        let entry = parse_allow_domain_arg("not-a-url");
        assert_eq!(entry, AllowDomainEntry::Plain("not-a-url".to_string()));
    }

    // CR-02 regression: `host:port` must NOT be mangled into a WithEndpoints
    // (url::Url::parse treats the host as the URL scheme for `host:port` inputs).
    #[test]
    fn parse_allow_domain_host_port_yields_plain() {
        let entry = parse_allow_domain_arg("api.openai.com:8080");
        assert_eq!(
            entry,
            AllowDomainEntry::Plain("api.openai.com:8080".to_string()),
            "host:port must parse as Plain, not WithEndpoints"
        );
    }

    #[test]
    fn parse_allow_domain_host_port_443_yields_plain() {
        let entry = parse_allow_domain_arg("api.github.com:443");
        assert_eq!(
            entry,
            AllowDomainEntry::Plain("api.github.com:443".to_string()),
            "host:port must parse as Plain, not WithEndpoints"
        );
    }

    // CR-01 regression: resolve_effective_proxy_settings must preserve structured
    // WithEndpoints entries from PreparedSandbox (no round-trip through string parsing).
    #[test]
    fn resolve_effective_proxy_settings_preserves_with_endpoints() {
        use crate::cli::SandboxArgs;
        use nono::CapabilitySet;

        let endpoint_entry = AllowDomainEntry::WithEndpoints {
            domain: "api.github.com".to_string(),
            endpoints: vec![
                nono_proxy::config::EndpointRule {
                    method: "GET".to_string(),
                    path: "/repos/**".to_string(),
                },
                nono_proxy::config::EndpointRule {
                    method: "POST".to_string(),
                    path: "/issues/**".to_string(),
                },
            ],
        };

        let prepared = PreparedSandbox {
            caps: crate::validated_caps::validated_for_test(CapabilitySet::new()),
            secrets: Vec::new(),
            rollback_exclude_patterns: Vec::new(),
            rollback_exclude_globs: Vec::new(),
            network_profile: None,
            allow_domain: vec![endpoint_entry.clone()],
            deny_domain: Vec::new(),
            no_proxy: Vec::new(),
            credentials: Vec::new(),
            custom_credentials: std::collections::HashMap::new(),
            upstream_proxy: None,
            upstream_bypass: Vec::new(),
            listen_ports: Vec::new(),
            capability_elevation: false,
            #[cfg(target_os = "linux")]
            wsl2_proxy_policy: crate::profile::Wsl2ProxyPolicy::default(),
            #[cfg(target_os = "linux")]
            af_unix_mediation: crate::profile::LinuxAfUnixMediation::default(),
            #[cfg(target_os = "linux")]
            proc_comm_notify: false,
            allow_launch_services_active: false,
            open_url_origins: Vec::new(),
            open_url_allow_localhost: false,
            bypass_protection_paths: Vec::new(),
            deny_paths: Vec::new(),
            ignored_denial_paths: Vec::new(),
            suppressed_system_service_operations: Vec::new(),
            allowed_env_vars: None,
            denied_env_vars: None,
            set_vars: None,
            profile_network_block: false,
            loaded_profile: None,
            session_hooks: crate::profile::SessionHooks::default(),
            allow_http2_requested: false,
        };

        let args = SandboxArgs::default();
        let effective = resolve_effective_proxy_settings(&args, &prepared);

        assert_eq!(effective.allow_domain.len(), 1);
        assert_eq!(
            effective.allow_domain[0], endpoint_entry,
            "WithEndpoints entry must survive end-to-end without being flattened to Plain"
        );
    }

    /// #1374 / ADR-108: deny_domain composes with allow_domain end-to-end
    /// through build_proxy_config_from_flags into ProxyConfig.denied_hosts,
    /// without clearing or replacing the allowlist.
    #[test]
    fn build_proxy_config_propagates_deny_domain_with_allow_domain() {
        let proxy = ProxyLaunchOptions {
            active: true,
            allow_domain: vec![AllowDomainEntry::Plain("good.com".to_string())],
            deny_domain: vec!["evil.com".to_string()],
            ..ProxyLaunchOptions::default()
        };
        let config = build_proxy_config_from_flags(&proxy).expect("build_proxy_config_from_flags");
        assert!(config.allowed_hosts.contains(&"good.com".to_string()));
        assert!(config.denied_hosts.contains(&"evil.com".to_string()));
        // Allowlist is non-empty, so the ADR-108 (b) deny-only strict-selection
        // must NOT force strict_filter on here.
        assert!(!config.strict_filter);
    }

    // ========================================================================
    // Plan 109-03 / D-06 (#1415): no_proxy CLI-flag-layer overlap validators
    // ========================================================================

    /// D-06: a no_proxy entry that matches a LITERAL allow_domain entry
    /// (pre-group-expansion) is rejected by validate_proxy_launch_no_proxy_conflicts,
    /// called at the very start of build_proxy_config_from_flags.
    #[test]
    fn build_proxy_config_rejects_literal_no_proxy_allow_domain_overlap() {
        let proxy = ProxyLaunchOptions {
            active: true,
            allow_domain: vec![AllowDomainEntry::Plain("good.com".to_string())],
            no_proxy: vec!["good.com".to_string()],
            ..ProxyLaunchOptions::default()
        };
        let err = build_proxy_config_from_flags(&proxy)
            .expect_err("literal no_proxy/allow_domain overlap must be rejected");
        let msg = err.to_string();
        assert!(
            msg.contains("no_proxy") && msg.contains("good.com"),
            "error should name the overlapping no_proxy entry and host: {msg}"
        );
    }

    /// D-06 non-negotiable regression test (verbatim name, upstream 1619275c):
    /// a no_proxy entry that overlaps a host reachable ONLY through
    /// allow_domain group-name expansion (not the literal group name string
    /// itself) is still rejected. "llm_apis" is a real group in the embedded
    /// network policy that expands to (among others) api.openai.com — the
    /// literal string "llm_apis" never appears in no_proxy, so a
    /// pre-expansion-only check (validate_proxy_launch_no_proxy_conflicts)
    /// would silently miss this overlap. This proves
    /// validate_expanded_proxy_no_proxy_conflicts runs AFTER
    /// network_policy::partition_allow_domain's group expansion.
    #[test]
    fn test_build_proxy_config_rejects_group_expanded_no_proxy_overlap() {
        let proxy = ProxyLaunchOptions {
            active: true,
            allow_domain: vec![AllowDomainEntry::Plain("llm_apis".to_string())],
            no_proxy: vec!["api.openai.com".to_string()],
            ..ProxyLaunchOptions::default()
        };
        let err = build_proxy_config_from_flags(&proxy)
            .expect_err("no_proxy entry overlapping a group-expanded host must be rejected");
        let msg = err.to_string();
        assert!(
            msg.contains("no_proxy") && msg.contains("api.openai.com"),
            "error should name the overlapping no_proxy entry and expanded host: {msg}"
        );
    }

    /// A non-overlapping no_proxy/allow_domain(-group) pair builds
    /// successfully and the no_proxy entries flow through to
    /// `ProxyConfig.no_proxy` (D-06: without this assignment, a validated
    /// no_proxy entry would never actually reach the running proxy).
    #[test]
    fn build_proxy_config_propagates_non_overlapping_no_proxy() {
        let proxy = ProxyLaunchOptions {
            active: true,
            allow_domain: vec![AllowDomainEntry::Plain("llm_apis".to_string())],
            no_proxy: vec!["internal-only".to_string()],
            ..ProxyLaunchOptions::default()
        };
        let config = build_proxy_config_from_flags(&proxy).expect("build_proxy_config_from_flags");
        assert_eq!(config.no_proxy, vec!["internal-only".to_string()]);
    }

    /// `strict_filter: true` must propagate to `ProxyConfig.strict_filter`.
    /// Upstream 72bcfd66: field renamed from network_block to strict_filter on ProxyLaunchOptions.
    #[test]
    fn test_build_proxy_config_propagates_strict_filter() {
        let proxy = ProxyLaunchOptions {
            active: true,
            strict_filter: true,
            ..ProxyLaunchOptions::default()
        };
        let config = build_proxy_config_from_flags(&proxy).expect("build_proxy_config_from_flags");
        assert!(
            config.strict_filter,
            "strict_filter: true on ProxyLaunchOptions must set strict_filter on ProxyConfig"
        );
    }

    #[test]
    fn test_build_proxy_config_strict_filter_off_when_no_block() {
        let proxy = ProxyLaunchOptions {
            active: true,
            strict_filter: false,
            ..ProxyLaunchOptions::default()
        };
        let config = build_proxy_config_from_flags(&proxy).expect("build_proxy_config_from_flags");
        assert!(
            !config.strict_filter,
            "strict_filter must default off when strict_filter is false on ProxyLaunchOptions"
        );
    }

    /// D-26 / #1682: `--no-audit` (audit_disabled) turns the proxy audit log
    /// off; the default keeps it on.
    #[test]
    fn test_build_proxy_config_maps_audit_disabled_to_enable_network_audit() {
        let on = build_proxy_config_from_flags(&ProxyLaunchOptions {
            active: true,
            ..ProxyLaunchOptions::default()
        })
        .expect("build_proxy_config_from_flags");
        assert!(on.enable_network_audit, "audit must default on");
        let off = build_proxy_config_from_flags(&ProxyLaunchOptions {
            active: true,
            audit_disabled: true,
            ..ProxyLaunchOptions::default()
        })
        .expect("build_proxy_config_from_flags");
        assert!(
            !off.enable_network_audit,
            "audit_disabled must set enable_network_audit=false"
        );
    }

    /// D-01 equivalence: build_proxy_config_from_flags maps upstream_proxy to
    /// ProxyConfig.external_proxy (#1048/#1091). Fork uses the field name `external_proxy`
    /// where upstream uses `upstream_proxy`; the mapping is already present at
    /// build_proxy_config_from_flags lines 222-228. This test documents equivalence and
    /// confirms the cherry-pick of #1048/#1091 is unnecessary (verify-present).
    #[test]
    fn build_proxy_config_maps_upstream_proxy_to_external_proxy() {
        let proxy = crate::launch_runtime::ProxyLaunchOptions {
            active: true,
            upstream_proxy: Some("http://corp:3128".into()),
            ..crate::launch_runtime::ProxyLaunchOptions::default()
        };
        let config = build_proxy_config_from_flags(&proxy).expect("build_proxy_config_from_flags");
        let ext = config
            .external_proxy
            .expect("external_proxy must be Some when upstream_proxy is set");
        assert_eq!(
            ext.address, "http://corp:3128",
            "upstream_proxy must map to external_proxy.address (#1048/#1091 / D-01)"
        );
    }

    /// D-07 regression: proxy activates when only customCredentials is configured (#1197).
    /// CapabilitySet::new() defaults to NetworkMode::Open (not Blocked/ProxyOnly) so only
    /// the custom_credentials disjunct can trigger active=true here.
    #[test]
    fn proxy_activates_with_custom_credentials_only() {
        use crate::cli::SandboxArgs;
        use nono::CapabilitySet;

        let mut custom_creds = std::collections::HashMap::new();
        custom_creds.insert(
            "my_api".to_string(),
            crate::profile::CustomCredentialDef {
                rate_limit: None,
                spiffe: None,
                capture: None,
                upstream: "https://api.example.com".to_string(),
                credential_key: Some("my_api_key".to_string()),
                auth: None,
                inject_mode: Some(crate::profile::InjectMode::Header),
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

        let prepared = crate::sandbox_prepare::PreparedSandbox {
            caps: crate::validated_caps::validated_for_test(CapabilitySet::new()),
            secrets: Vec::new(),
            rollback_exclude_patterns: Vec::new(),
            rollback_exclude_globs: Vec::new(),
            network_profile: None,
            allow_domain: vec![],
            deny_domain: Vec::new(),
            no_proxy: Vec::new(),
            credentials: Vec::new(),
            custom_credentials: custom_creds,
            upstream_proxy: None,
            upstream_bypass: Vec::new(),
            listen_ports: Vec::new(),
            capability_elevation: false,
            #[cfg(target_os = "linux")]
            wsl2_proxy_policy: crate::profile::Wsl2ProxyPolicy::default(),
            #[cfg(target_os = "linux")]
            af_unix_mediation: crate::profile::LinuxAfUnixMediation::default(),
            #[cfg(target_os = "linux")]
            proc_comm_notify: false,
            allow_launch_services_active: false,
            open_url_origins: Vec::new(),
            open_url_allow_localhost: false,
            bypass_protection_paths: Vec::new(),
            deny_paths: Vec::new(),
            ignored_denial_paths: Vec::new(),
            suppressed_system_service_operations: Vec::new(),
            allowed_env_vars: None,
            denied_env_vars: None,
            set_vars: None,
            profile_network_block: false,
            loaded_profile: None,
            session_hooks: crate::profile::SessionHooks::default(),
            allow_http2_requested: false,
        };

        let args = SandboxArgs::default();
        let intent = prepare_proxy_launch_options(&args, &prepared, true)
            .expect("prepare_proxy_launch_options");
        assert!(
            intent.is_proxy_active(),
            "proxy must activate when only custom_credentials is set (#1197/D-07)"
        );
    }

    fn rate_limited_options(
        limit: Option<nono_proxy::rate_limit::RouteRateLimitConfig>,
        active_credentials: &[&str],
    ) -> crate::launch_runtime::ProxyLaunchOptions {
        let mut custom_creds = std::collections::HashMap::new();
        custom_creds.insert(
            "inventory".to_string(),
            crate::profile::CustomCredentialDef {
                rate_limit: limit,
                spiffe: None,
                capture: None,
                upstream: "https://inventory.internal.example".to_string(),
                credential_key: Some("inventory_key".to_string()),
                auth: None,
                inject_mode: Some(crate::profile::InjectMode::Header),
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
        crate::launch_runtime::ProxyLaunchOptions {
            active: true,
            credentials: active_credentials.iter().map(|s| s.to_string()).collect(),
            custom_credentials: custom_creds,
            ..crate::launch_runtime::ProxyLaunchOptions::default()
        }
    }

    /// NETH-05 (D-14): a profile-declared limit reaches `route_rate_limits`
    /// keyed by the route prefix and passes the proxy-crate validator.
    #[test]
    fn neth05_profile_rate_limit_maps_into_proxy_config() {
        let opts = rate_limited_options(
            Some(nono_proxy::rate_limit::RouteRateLimitConfig {
                requests_per_minute: 60,
                burst: 10,
            }),
            &["inventory"],
        );
        let config = build_proxy_config_from_flags(&opts).expect("build config");
        let limit = config
            .route_rate_limits
            .get("inventory")
            .expect("limit keyed by route prefix");
        assert_eq!(limit.requests_per_minute, 60);
        assert_eq!(limit.burst, 10);
        nono_proxy::config::validate_route_rate_limits(&config)
            .expect("mapped limits must validate");
    }

    /// NETH-05: omission leaves the map empty (unlimited).
    #[test]
    fn neth05_profile_without_rate_limit_leaves_map_empty() {
        let opts = rate_limited_options(None, &["inventory"]);
        let config = build_proxy_config_from_flags(&opts).expect("build config");
        assert!(config.route_rate_limits.is_empty());
    }

    /// NETH-05: a limit on a credential that is not an active route must not
    /// be mapped (validate_route_rate_limits would refuse to start otherwise).
    #[test]
    fn neth05_rate_limit_for_inactive_credential_is_not_mapped() {
        let opts = rate_limited_options(
            Some(nono_proxy::rate_limit::RouteRateLimitConfig {
                requests_per_minute: 60,
                burst: 10,
            }),
            &[],
        );
        let config = build_proxy_config_from_flags(&opts).expect("build config");
        assert!(config.route_rate_limits.is_empty());
        nono_proxy::config::validate_route_rate_limits(&config).expect("validates");
    }

    /// ADR-108 Consequence (c) / T-109-17: a config with BOTH deny_domain
    /// AND allow_domain non-empty produces `NetworkIntent::ProxyFiltered`
    /// with `active: true` — activation comes from the `!allow_domain.is_empty()`
    /// term in `would_activate`, never from `deny_domain`'s mere presence
    /// (which is deliberately excluded from that OR-chain).
    #[test]
    fn deny_domain_with_allow_domain_activates_proxy() {
        use crate::cli::SandboxArgs;
        use nono::CapabilitySet;

        let prepared = crate::sandbox_prepare::PreparedSandbox {
            caps: crate::validated_caps::validated_for_test(CapabilitySet::new()),
            secrets: Vec::new(),
            rollback_exclude_patterns: Vec::new(),
            rollback_exclude_globs: Vec::new(),
            network_profile: None,
            allow_domain: vec![AllowDomainEntry::Plain("good.com".to_string())],
            deny_domain: vec!["evil.com".to_string()],
            no_proxy: Vec::new(),
            credentials: Vec::new(),
            custom_credentials: std::collections::HashMap::new(),
            upstream_proxy: None,
            upstream_bypass: Vec::new(),
            listen_ports: Vec::new(),
            capability_elevation: false,
            #[cfg(target_os = "linux")]
            wsl2_proxy_policy: crate::profile::Wsl2ProxyPolicy::default(),
            #[cfg(target_os = "linux")]
            af_unix_mediation: crate::profile::LinuxAfUnixMediation::default(),
            #[cfg(target_os = "linux")]
            proc_comm_notify: false,
            allow_launch_services_active: false,
            open_url_origins: Vec::new(),
            open_url_allow_localhost: false,
            bypass_protection_paths: Vec::new(),
            deny_paths: Vec::new(),
            ignored_denial_paths: Vec::new(),
            suppressed_system_service_operations: Vec::new(),
            allowed_env_vars: None,
            denied_env_vars: None,
            set_vars: None,
            profile_network_block: false,
            loaded_profile: None,
            session_hooks: crate::profile::SessionHooks::default(),
            allow_http2_requested: false,
        };

        let args = SandboxArgs {
            deny_proxy: vec!["extra-evil.com".to_string()],
            ..SandboxArgs::default()
        };
        let intent = prepare_proxy_launch_options(&args, &prepared, true)
            .expect("prepare_proxy_launch_options");
        assert!(
            intent.is_proxy_active(),
            "proxy must activate for a deny+allow_domain config, via the allow_domain term \
             (ADR-108 Consequence (c) / T-109-17)"
        );
        let opts = intent
            .proxy_options()
            .expect("intent must be ProxyFiltered");
        assert!(
            opts.deny_domain.contains(&"evil.com".to_string())
                && opts.deny_domain.contains(&"extra-evil.com".to_string()),
            "deny_domain must carry both profile and CLI entries through into ProxyLaunchOptions"
        );
    }

    /// ADR-108 Consequence (c) / D-04 ordering: a deny-only state (no
    /// allow_domain) must never reach `prepare_proxy_launch_options` at all
    /// — `validate_deny_domain_requires_allow_domain` rejects it first on
    /// both `nono run` call sites. This test documents that ordering
    /// directly: the validator call precedes the `prepare_proxy_launch_options`
    /// / proxy-preparation call in both `command_runtime.rs`'s dry-run
    /// branch and `launch_runtime.rs::prepare_run_launch_plan` (source-order
    /// verified by the acceptance-criteria grep in 109-01-PLAN.md), and here
    /// we assert the validator itself actually rejects the deny-only state
    /// that would otherwise reach this function.
    #[test]
    fn deny_only_state_is_rejected_before_reaching_prepare_proxy_launch_options() {
        use crate::cli::SandboxArgs;
        use crate::sandbox_prepare::validate_deny_domain_requires_allow_domain;

        let args = SandboxArgs {
            deny_proxy: vec!["evil.com".to_string()],
            ..SandboxArgs::default()
        };
        let prepared = crate::sandbox_prepare::PreparedSandbox {
            caps: crate::validated_caps::validated_for_test(nono::CapabilitySet::new()),
            secrets: Vec::new(),
            rollback_exclude_patterns: Vec::new(),
            rollback_exclude_globs: Vec::new(),
            network_profile: None,
            allow_domain: Vec::new(),
            deny_domain: Vec::new(),
            no_proxy: Vec::new(),
            credentials: Vec::new(),
            custom_credentials: std::collections::HashMap::new(),
            upstream_proxy: None,
            upstream_bypass: Vec::new(),
            listen_ports: Vec::new(),
            capability_elevation: false,
            #[cfg(target_os = "linux")]
            wsl2_proxy_policy: crate::profile::Wsl2ProxyPolicy::default(),
            #[cfg(target_os = "linux")]
            af_unix_mediation: crate::profile::LinuxAfUnixMediation::default(),
            #[cfg(target_os = "linux")]
            proc_comm_notify: false,
            allow_launch_services_active: false,
            open_url_origins: Vec::new(),
            open_url_allow_localhost: false,
            bypass_protection_paths: Vec::new(),
            deny_paths: Vec::new(),
            ignored_denial_paths: Vec::new(),
            suppressed_system_service_operations: Vec::new(),
            allowed_env_vars: None,
            denied_env_vars: None,
            set_vars: None,
            profile_network_block: false,
            loaded_profile: None,
            session_hooks: crate::profile::SessionHooks::default(),
            allow_http2_requested: false,
        };

        // The guard rejects this state before either nono-run call site
        // would reach prepare_proxy_launch_options.
        assert!(
            validate_deny_domain_requires_allow_domain(&args, &prepared).is_err(),
            "deny-only state must be rejected by the D-04 guard before it can reach \
             prepare_proxy_launch_options / would_activate"
        );
    }

    /// D-08 deviation test: CompiledEndpointPolicy compatibility.
    ///
    /// After upstream commit 72bcfd66 (#1225 NetworkIntent) adoption,
    /// `CompiledEndpointPolicy::compile() → evaluate()` chain must remain intact
    /// in `proxy_runtime.rs` context — this is a fork-specific extension from Phase 95.
    ///
    /// The `denied_endpoint_returns_403_and_audit` integration test in
    /// `crates/nono-proxy/src/reverse.rs` covers the HTTP-level 403 response;
    /// this unit test documents the direct type-accessibility invariant from within
    /// proxy_runtime context.
    ///
    /// Fork deviation from 72bcfd66: CompiledEndpointPolicy chain preserved
    /// (Phase 95 / ADR-98 deviation 2)
    #[test]
    fn test_compiled_endpoint_policy_compat_deviation_preserved() {
        use nono_proxy::config::{
            CompiledEndpointPolicy, EndpointPolicyConfig, EndpointPolicyDecision,
            EndpointPolicyDefault, EndpointPolicyOutcome, EndpointPolicyRule,
        };

        // Build a policy with a deny rule to verify the compile → evaluate chain
        // produces the expected Deny outcome for a denied endpoint.
        let deny_rule = EndpointPolicyRule {
            method: "*".to_string(),
            path: "/restricted/**".to_string(),
            backend: None,
            reason: Some("Endpoint restricted by fork endpoint policy".to_string()),
            timeout_secs: None,
        };
        let policy = EndpointPolicyConfig {
            default: EndpointPolicyDefault {
                decision: EndpointPolicyDecision::Allow,
                backend: None,
                timeout_secs: None,
            },
            deny: vec![deny_rule],
            approve: Vec::new(),
            allow: Vec::new(),
        };

        let compiled = CompiledEndpointPolicy::compile(Some(&policy), &[])
            .expect("CompiledEndpointPolicy::compile must succeed (ADR-98 D-08)");

        let denied = compiled.evaluate("GET", "/restricted/secret");
        assert!(
            matches!(denied, EndpointPolicyOutcome::Deny { .. }),
            "CompiledEndpointPolicy::evaluate must produce Deny for a denied path \
             (CEP chain intact post-72bcfd66 replay)"
        );

        let allowed = compiled.evaluate("GET", "/public/resource");
        assert!(
            matches!(allowed, EndpointPolicyOutcome::Allow { .. }),
            "CompiledEndpointPolicy::evaluate must produce Allow for a non-denied path"
        );
    }

    /// D-07 regression: --block-net overrides customCredentials activation; active=false (#1197).
    /// Upstream 72bcfd66: block detection now via args.block_net (not NetworkMode::Blocked cap).
    #[test]
    fn block_net_overrides_custom_credentials_activation() {
        use crate::cli::SandboxArgs;
        use nono::CapabilitySet;

        let mut custom_creds = std::collections::HashMap::new();
        custom_creds.insert(
            "my_api".to_string(),
            crate::profile::CustomCredentialDef {
                rate_limit: None,
                spiffe: None,
                capture: None,
                upstream: "https://api.example.com".to_string(),
                credential_key: Some("my_api_key".to_string()),
                auth: None,
                inject_mode: Some(crate::profile::InjectMode::Header),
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

        let prepared = crate::sandbox_prepare::PreparedSandbox {
            caps: crate::validated_caps::validated_for_test(CapabilitySet::new()),
            secrets: Vec::new(),
            rollback_exclude_patterns: Vec::new(),
            rollback_exclude_globs: Vec::new(),
            network_profile: None,
            allow_domain: vec![],
            deny_domain: Vec::new(),
            no_proxy: Vec::new(),
            credentials: Vec::new(),
            custom_credentials: custom_creds,
            upstream_proxy: None,
            upstream_bypass: Vec::new(),
            listen_ports: Vec::new(),
            capability_elevation: false,
            #[cfg(target_os = "linux")]
            wsl2_proxy_policy: crate::profile::Wsl2ProxyPolicy::default(),
            #[cfg(target_os = "linux")]
            af_unix_mediation: crate::profile::LinuxAfUnixMediation::default(),
            #[cfg(target_os = "linux")]
            proc_comm_notify: false,
            allow_launch_services_active: false,
            open_url_origins: Vec::new(),
            open_url_allow_localhost: false,
            bypass_protection_paths: Vec::new(),
            deny_paths: Vec::new(),
            ignored_denial_paths: Vec::new(),
            suppressed_system_service_operations: Vec::new(),
            allowed_env_vars: None,
            denied_env_vars: None,
            set_vars: None,
            profile_network_block: false,
            loaded_profile: None,
            session_hooks: crate::profile::SessionHooks::default(),
            allow_http2_requested: false,
        };

        // Upstream 72bcfd66: block_wins now driven by args.block_net (flag) not NetworkMode.
        let args = SandboxArgs {
            block_net: true,
            ..SandboxArgs::default()
        };
        let intent = prepare_proxy_launch_options(&args, &prepared, true)
            .expect("prepare_proxy_launch_options");
        assert!(
            !intent.is_proxy_active(),
            "--block-net must override custom_credentials activation; proxy must not be active (#1197/D-07)"
        );
    }

    // ── parse_allow_endpoint_arg tests (46bcfbb9) ────────────────────────────

    #[test]
    fn test_parse_allow_endpoint_arg_valid() {
        let (service, rule) =
            parse_allow_endpoint_arg("github:GET:/repos/*/issues").expect("should parse");
        assert_eq!(service, "github");
        assert_eq!(rule.method, "GET");
        assert_eq!(rule.path, "/repos/*/issues");
    }

    #[test]
    fn test_parse_allow_endpoint_arg_wildcard_method() {
        let (service, rule) =
            parse_allow_endpoint_arg("openai:*:/v1/chat/completions").expect("should parse");
        assert_eq!(service, "openai");
        assert_eq!(rule.method, "*");
        assert_eq!(rule.path, "/v1/chat/completions");
    }

    #[test]
    fn test_parse_allow_endpoint_arg_path_must_start_with_slash() {
        let result = parse_allow_endpoint_arg("github:GET:repos/no-leading-slash");
        assert!(result.is_err());
        let err = result.err().map(|e| e.to_string()).unwrap_or_default();
        assert!(
            err.contains("must start with '/'"),
            "error should explain the leading slash requirement, got: {err}"
        );
    }

    #[test]
    fn test_parse_allow_endpoint_arg_missing_parts() {
        assert!(parse_allow_endpoint_arg("github:GET").is_err());
        assert!(parse_allow_endpoint_arg("github").is_err());
        assert!(parse_allow_endpoint_arg("").is_err());
    }

    fn ep(service: &str, method: &str, path: &str) -> (String, nono_proxy::config::EndpointRule) {
        (
            service.to_string(),
            nono_proxy::config::EndpointRule {
                method: method.to_string(),
                path: path.to_string(),
            },
        )
    }

    #[test]
    fn test_allow_endpoint_applied_to_credential_route() {
        let proxy = ProxyLaunchOptions {
            credentials: vec!["github".to_string()],
            endpoint_restrictions: vec![
                ep("github", "GET", "/repos/*/issues"),
                ep("github", "POST", "/repos/*/issues/*/comments"),
            ],
            ..ProxyLaunchOptions::default()
        };
        let config = build_proxy_config_from_flags(&proxy).expect("build");
        let github = config
            .routes
            .iter()
            .find(|r| r.prefix == "github")
            .expect("github route must exist");
        assert_eq!(github.endpoint_rules.len(), 2);
        assert_eq!(github.endpoint_rules[0].method, "GET");
        assert_eq!(github.endpoint_rules[0].path, "/repos/*/issues");
        assert_eq!(github.endpoint_rules[1].method, "POST");
        assert_eq!(github.endpoint_rules[1].path, "/repos/*/issues/*/comments");
    }

    #[test]
    fn test_allow_endpoint_does_not_affect_other_routes() {
        let proxy = ProxyLaunchOptions {
            credentials: vec!["github".to_string(), "openai".to_string()],
            endpoint_restrictions: vec![ep("github", "GET", "/repos/*/issues")],
            ..ProxyLaunchOptions::default()
        };
        let config = build_proxy_config_from_flags(&proxy).expect("build");
        let openai = config
            .routes
            .iter()
            .find(|r| r.prefix == "openai")
            .expect("openai route must exist");
        assert!(
            openai.endpoint_rules.is_empty(),
            "openai route should not have endpoint rules when only github was restricted"
        );
    }

    #[test]
    fn test_allow_endpoint_unknown_service_errors() {
        let proxy = ProxyLaunchOptions {
            credentials: vec!["github".to_string()],
            endpoint_restrictions: vec![ep("nonexistent", "GET", "/path")],
            ..ProxyLaunchOptions::default()
        };
        let result = build_proxy_config_from_flags(&proxy);
        assert!(result.is_err());
        let err = result.err().map(|e| e.to_string()).unwrap_or_default();
        assert!(
            err.contains("nonexistent"),
            "error should name the unknown service, got: {}",
            err
        );
    }

    #[test]
    fn test_allow_endpoint_no_credential_errors() {
        let proxy = ProxyLaunchOptions {
            credentials: Vec::new(),
            endpoint_restrictions: vec![ep("github", "GET", "/repos")],
            ..ProxyLaunchOptions::default()
        };
        let result = build_proxy_config_from_flags(&proxy);
        assert!(
            result.is_err(),
            "--allow-endpoint for a service without --credential must error"
        );
    }

    // ========================================================================
    // NET-02 (Phase 113, T-113-04) — enforce_spiffe_socket_isolation
    // ========================================================================

    fn spiffe_route(socket: &str) -> nono_proxy::config::RouteConfig {
        nono_proxy::config::RouteConfig {
            prefix: "inventory".to_string(),
            upstream: "https://inventory.internal.example".to_string(),
            credential_key: None,
            inject_mode: nono_proxy::config::InjectMode::Header,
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
            spiffe: Some(nono_proxy::config::SpiffeAuthConfig::Jwt {
                workload_api_socket: socket.to_string(),
                audience: vec!["inventory.internal.example".to_string()],
                inject_header: "Authorization".to_string(),
                credential_format: None,
                svid_hint: None,
            }),
            capture: None,
            endpoint_policy: None,
        }
    }

    /// D-11 characterization (ALREADY SAFE): the SPIFFE socket deny is an exact
    /// leaf `path` rule, never a `subpath`. Green on the pre-change fork by design.
    #[test]
    fn spiffe_deny_is_exact_path() {
        let rule = spiffe_socket_deny_rule("/run/spire/sockets/agent.sock").expect("rule");
        assert_eq!(
            rule,
            "(deny network-outbound (path \"/run/spire/sockets/agent.sock\"))"
        );
        assert!(!rule.contains("subpath"));
    }

    #[test]
    fn test_enforce_spiffe_socket_isolation_noop_when_no_spiffe_routes() {
        let mut caps = CapabilitySet::new();
        let routes: Vec<nono_proxy::config::RouteConfig> = Vec::new();
        assert!(enforce_spiffe_socket_isolation(&mut caps, &routes).is_ok());
        assert!(caps.unix_socket_capabilities().is_empty());
        assert!(caps.platform_rules().is_empty());
    }

    #[test]
    fn test_enforce_spiffe_socket_isolation_never_grants_the_socket() {
        let mut caps = CapabilitySet::new();
        let routes = vec![spiffe_route("/run/spire/sockets/agent.sock")];
        assert!(enforce_spiffe_socket_isolation(&mut caps, &routes).is_ok());
        // Deny-by-omission: no unix_socket capability was added for the
        // SPIRE agent socket, so the sandboxed child has no grant path to it.
        assert!(
            !caps.unix_socket_allowed(
                Path::new("/run/spire/sockets/agent.sock"),
                UnixSocketOp::Connect
            ),
            "the SPIRE agent socket must never be reachable through a granted capability"
        );
    }

    #[test]
    fn test_enforce_spiffe_socket_isolation_hard_errors_on_conflicting_grant() {
        let mut caps = CapabilitySet::new();
        // Simulate a profile that (incorrectly) also grants direct unix_socket
        // access to the same path used as a SPIRE Workload API socket. Use a
        // path that exists on every CI/dev host so `UnixSocketCapability::new_file`
        // (which requires the path to exist for Connect mode) succeeds.
        let existing_file = std::env::current_exe().expect("current_exe");
        let cap =
            nono::UnixSocketCapability::new_file(&existing_file, nono::UnixSocketMode::Connect)
                .expect("build unix socket capability");
        caps.add_unix_socket(cap);

        let socket_str = existing_file.to_string_lossy().into_owned();
        let routes = vec![spiffe_route(&socket_str)];

        let result = enforce_spiffe_socket_isolation(&mut caps, &routes);
        assert!(
            result.is_err(),
            "a conflicting explicit unix_socket grant must hard-error, not silently degrade"
        );
        let err = result.err().map(|e| e.to_string()).unwrap_or_default();
        assert!(
            err.contains("conflict") || err.contains("unix_socket"),
            "error should explain the conflict, got: {}",
            err
        );
    }
    /// Phase 122 WR-01 / D-12: an endpoint-route upstream carrying a
    /// non-default port (`https://localhost:8443`) must NOT be widened into a
    /// bare-host allow entry (every port); it is a named, fatal error.
    #[test]
    fn endpoint_route_upstream_port_is_rejected_not_widened() {
        let proxy = ProxyLaunchOptions {
            allow_domain: vec![AllowDomainEntry::WithEndpoints {
                domain: "localhost:8443".to_string(),
                endpoints: vec![nono_proxy::config::EndpointRule {
                    method: "GET".to_string(),
                    path: "/v1/**".to_string(),
                }],
            }],
            ..ProxyLaunchOptions::default()
        };
        let err = build_proxy_config_from_flags(&proxy)
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(
            err.contains("8443") && err.contains("every port"),
            "must be a named port error, got: {err:?}"
        );
        assert!(!err.contains("  "), "no embedded space runs: {err:?}");
    }

    /// The bare-host form still reaches the allowlist as a grammar-valid entry.
    #[test]
    fn endpoint_route_upstream_default_port_reaches_allowlist_as_bare_host() {
        let proxy = ProxyLaunchOptions {
            allow_domain: vec![AllowDomainEntry::WithEndpoints {
                domain: "api.example.com".to_string(),
                endpoints: vec![nono_proxy::config::EndpointRule {
                    method: "GET".to_string(),
                    path: "/v1/**".to_string(),
                }],
            }],
            ..ProxyLaunchOptions::default()
        };
        let config = build_proxy_config_from_flags(&proxy).expect("build");
        assert!(config
            .allowed_hosts
            .contains(&"api.example.com".to_string()));
        assert!(config.allowed_hosts.iter().all(|h| !h.contains(':')));
        nono_proxy::filter::ProxyFilter::try_new(&config.allowed_hosts)
            .expect("CLI-generated entries must pass the fatal grammar");
    }

    // ── Phase 122 plan 06 (NETH-03): fatal user domain lists ────────────────

    #[test]
    fn validate_user_domain_lists_rejects_allow_host_port() {
        let allow = vec![AllowDomainEntry::Plain("x.com:443".to_string())];
        let err =
            validate_user_domain_lists(&allow, &[]).expect_err("host:port allow must be fatal");
        assert!(err.to_string().contains("x.com:443"), "{err}");
    }

    #[test]
    fn validate_user_domain_lists_rejects_malformed_deny() {
        let allow = vec![AllowDomainEntry::Plain("x.com".to_string())];
        assert!(validate_user_domain_lists(&allow, &["bad\0host".to_string()]).is_err());
        assert!(validate_user_domain_lists(&allow, &["evil.com:443".to_string()]).is_ok());
    }

    fn prepared_default() -> crate::sandbox_prepare::PreparedSandbox {
        crate::sandbox_prepare::PreparedSandbox {
            caps: crate::validated_caps::validated_for_test(CapabilitySet::new()),
            secrets: Vec::new(),
            rollback_exclude_patterns: Vec::new(),
            rollback_exclude_globs: Vec::new(),
            network_profile: None,
            allow_domain: Vec::new(),
            deny_domain: Vec::new(),
            no_proxy: Vec::new(),
            credentials: Vec::new(),
            custom_credentials: std::collections::HashMap::new(),
            upstream_proxy: None,
            upstream_bypass: Vec::new(),
            listen_ports: Vec::new(),
            capability_elevation: false,
            #[cfg(target_os = "linux")]
            wsl2_proxy_policy: crate::profile::Wsl2ProxyPolicy::default(),
            #[cfg(target_os = "linux")]
            af_unix_mediation: crate::profile::LinuxAfUnixMediation::default(),
            #[cfg(target_os = "linux")]
            proc_comm_notify: false,
            allow_launch_services_active: false,
            open_url_origins: Vec::new(),
            open_url_allow_localhost: false,
            bypass_protection_paths: Vec::new(),
            deny_paths: Vec::new(),
            ignored_denial_paths: Vec::new(),
            suppressed_system_service_operations: Vec::new(),
            allowed_env_vars: None,
            denied_env_vars: None,
            set_vars: None,
            profile_network_block: false,
            loaded_profile: None,
            session_hooks: crate::profile::SessionHooks::default(),
            allow_http2_requested: false,
        }
    }

    #[test]
    fn prepare_proxy_launch_options_rejects_allow_domain_host_port_flag() {
        use crate::cli::SandboxArgs;
        let args = SandboxArgs {
            allow_proxy: vec!["x.com:443".to_string()],
            ..SandboxArgs::default()
        };
        let prepared = prepared_default();
        assert!(prepare_proxy_launch_options(&args, &prepared, true).is_err());
    }

    #[test]
    fn prepare_proxy_launch_options_rejects_malformed_deny_domain_flag() {
        use crate::cli::SandboxArgs;
        let args = SandboxArgs {
            allow_proxy: vec!["x.com".to_string()],
            deny_proxy: vec!["bad\0host".to_string()],
            ..SandboxArgs::default()
        };
        let prepared = prepared_default();
        assert!(prepare_proxy_launch_options(&args, &prepared, true).is_err());
    }

    /// Defense in depth: even if a caller skipped `validate_user_domain_lists`,
    /// `build_proxy_config_from_flags` itself must refuse a malformed deny entry.
    #[test]
    fn build_proxy_config_rejects_malformed_deny_entry_on_its_own() {
        let bad = ProxyLaunchOptions {
            allow_domain: vec![AllowDomainEntry::Plain("x.com".to_string())],
            deny_domain: vec!["bad\0host".to_string()],
            ..ProxyLaunchOptions::default()
        };
        assert!(build_proxy_config_from_flags(&bad).is_err());
    }

    #[test]
    fn build_proxy_config_preserves_deny_ports_and_rejects_allow_host_port() {
        let ok = ProxyLaunchOptions {
            allow_domain: vec![AllowDomainEntry::Plain("x.com".to_string())],
            deny_domain: vec!["evil.com:443".to_string(), "[::1]:8080".to_string()],
            ..ProxyLaunchOptions::default()
        };
        let config = build_proxy_config_from_flags(&ok).expect("valid lists build");
        assert_eq!(
            config.denied_hosts,
            vec!["evil.com:443".to_string(), "[::1]:8080".to_string()]
        );
        let bad = ProxyLaunchOptions {
            allow_domain: vec![AllowDomainEntry::Plain("x.com:443".to_string())],
            ..ProxyLaunchOptions::default()
        };
        assert!(build_proxy_config_from_flags(&bad).is_err());
    }

    // ── Phase 122 plan 07 (NETH-05): #1392 / #1497 ──────────────────────────

    /// #1392 / D-16: `--block-net` combined with `--upstream-proxy` is a hard
    /// error naming both flags and the fix.
    #[test]
    fn block_net_with_upstream_proxy_flag_is_hard_error() {
        use crate::cli::SandboxArgs;
        let args = SandboxArgs {
            block_net: true,
            external_proxy: Some("http://corp:3128".to_string()),
            ..SandboxArgs::default()
        };
        let err = prepare_proxy_launch_options(&args, &prepared_default(), true)
            .expect_err("--block-net with --upstream-proxy must be a hard error");
        let msg = err.to_string();
        assert!(msg.contains("--block-net"), "{msg}");
        assert!(msg.contains("--upstream-proxy"), "{msg}");
        assert!(msg.contains("remove"), "error must state the fix: {msg}");
        assert_no_space_runs_d16(&msg);
    }

    /// The #1392 message is quoted in release notes: a lost `\` line
    /// continuation embeds runs of spaces (WR-04). Pin the exact sentence.
    fn assert_no_space_runs_d16(msg: &str) {
        assert!(!msg.contains("  "), "embedded space run in: {msg:?}");
        assert!(
            msg.contains(
                "blocking all network access makes the upstream proxy unreachable. Remove"
            ),
            "{msg}"
        );
        assert!(msg.contains("to keep the network blocked."), "{msg}");
    }

    /// #1392 / D-16: `--block-net` with a profile-declared `upstream_proxy`.
    #[test]
    fn block_net_with_profile_upstream_proxy_is_hard_error() {
        use crate::cli::SandboxArgs;
        let args = SandboxArgs {
            block_net: true,
            ..SandboxArgs::default()
        };
        let mut prepared = prepared_default();
        prepared.upstream_proxy = Some("http://corp:3128".to_string());
        let err = prepare_proxy_launch_options(&args, &prepared, true)
            .expect_err("--block-net with profile upstream_proxy must be a hard error");
        let msg = err.to_string();
        assert!(msg.contains("--block-net"), "{msg}");
        assert!(msg.contains("upstream_proxy"), "{msg}");
    }

    /// #1392 / D-16: profile `network.block` with profile `upstream_proxy`
    /// names both profile keys.
    #[test]
    fn profile_network_block_with_profile_upstream_proxy_is_hard_error() {
        use crate::cli::SandboxArgs;
        let mut prepared = prepared_default();
        prepared.profile_network_block = true;
        prepared.upstream_proxy = Some("http://corp:3128".to_string());
        let err = prepare_proxy_launch_options(&SandboxArgs::default(), &prepared, true)
            .expect_err("network.block with upstream_proxy must be a hard error");
        let msg = err.to_string();
        assert!(msg.contains("network.block"), "{msg}");
        assert!(msg.contains("upstream_proxy"), "{msg}");
        assert_no_space_runs_d16(&msg);
    }

    /// #1392 / D-16: profile `network.block` with `--upstream-proxy` flag.
    #[test]
    fn profile_network_block_with_upstream_proxy_flag_is_hard_error() {
        use crate::cli::SandboxArgs;
        let args = SandboxArgs {
            external_proxy: Some("http://corp:3128".to_string()),
            ..SandboxArgs::default()
        };
        let mut prepared = prepared_default();
        prepared.profile_network_block = true;
        let err = prepare_proxy_launch_options(&args, &prepared, true)
            .expect_err("network.block with --upstream-proxy must be a hard error");
        assert!(err.to_string().contains("--upstream-proxy"), "{err}");
    }

    /// D-16 control: the existing warn path (block-net + allow_domain, no
    /// upstream proxy) is unchanged and still resolves to BlockAll.
    #[test]
    fn block_net_with_allow_domain_still_warns_and_blocks_all() {
        use crate::cli::SandboxArgs;
        let args = SandboxArgs {
            block_net: true,
            allow_proxy: vec!["x.com".to_string()],
            ..SandboxArgs::default()
        };
        let intent = prepare_proxy_launch_options(&args, &prepared_default(), true)
            .expect("block-net with allow_domain only is not an error");
        assert!(matches!(intent, NetworkIntent::BlockAll));
    }

    /// D-16 control: `--block-net` alone is BlockAll.
    #[test]
    fn block_net_alone_is_block_all() {
        use crate::cli::SandboxArgs;
        let args = SandboxArgs {
            block_net: true,
            ..SandboxArgs::default()
        };
        let intent = prepare_proxy_launch_options(&args, &prepared_default(), true)
            .expect("block-net alone");
        assert!(matches!(intent, NetworkIntent::BlockAll));
    }

    fn credential_only_custom_creds(
    ) -> std::collections::HashMap<String, crate::profile::CustomCredentialDef> {
        let mut creds = std::collections::HashMap::new();
        creds.insert(
            "my_api".to_string(),
            crate::profile::CustomCredentialDef {
                rate_limit: None,
                spiffe: None,
                capture: None,
                upstream: "https://api.example.com".to_string(),
                credential_key: Some("my_api_key".to_string()),
                auth: None,
                inject_mode: Some(crate::profile::InjectMode::Header),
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
        creds
    }

    /// D-23 characterization: green on the pre-change fork by design (already
    /// safe); excepted from RED-first. #1497: a credential-only config keeps
    /// an EMPTY allowlist (allow-all filter) - routes do not create one.
    #[test]
    fn credential_only_config_keeps_allow_all_filter() {
        let proxy = ProxyLaunchOptions {
            active: true,
            custom_credentials: credential_only_custom_creds(),
            ..ProxyLaunchOptions::default()
        };
        let config = build_proxy_config_from_flags(&proxy).expect("build");
        assert!(
            config.allowed_hosts.is_empty(),
            "credential-only config must not synthesize an allowlist: {:?}",
            config.allowed_hosts
        );
        let filter = nono_proxy::filter::ProxyFilter::try_new(&config.allowed_hosts)
            .expect("empty allowlist builds");
        let verdict = filter
            .check_name_only("anything.example", 443)
            .expect("name check");
        assert!(
            matches!(verdict.result, nono::net_filter::FilterResult::Allow),
            "empty allowlist must remain an allow-all filter"
        );
    }

    /// D-23 characterization: green on the pre-change fork by design (already
    /// safe); excepted from RED-first. #1497: a credential route upstream is
    /// NOT auto-added to an active allowlist (upstream's widening not ported).
    #[test]
    fn credential_route_upstream_is_not_added_to_active_allowlist() {
        let proxy = ProxyLaunchOptions {
            active: true,
            allow_domain: vec![AllowDomainEntry::Plain("good.com".to_string())],
            custom_credentials: credential_only_custom_creds(),
            ..ProxyLaunchOptions::default()
        };
        let config = build_proxy_config_from_flags(&proxy).expect("build");
        assert!(config.allowed_hosts.contains(&"good.com".to_string()));
        assert!(
            config
                .allowed_hosts
                .iter()
                .all(|h| !h.contains("api.example.com")),
            "credential upstream must not widen the allowlist: {:?}",
            config.allowed_hosts
        );
    }
}

/// Phase 126.1 plan 10: allowlist resolution and the session-route proxy start.
/// Windows-only like the code under test (D-13).
#[cfg(all(test, windows))]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod agent_proxy_tests {
    use super::*;
    use crate::profile::AllowDomainEntry;
    use nono::ServiceId;
    use nono_proxy::agent_key::KeyMaterial;
    use nono_proxy::session_route::SessionRouteSpec;
    use zeroize::Zeroizing;

    fn intent(entries: &[&str]) -> NetworkIntent {
        NetworkIntent::ProxyFiltered(Box::new(ProxyLaunchOptions {
            active: true,
            allow_domain: entries
                .iter()
                .map(|e| AllowDomainEntry::Plain((*e).to_string()))
                .collect(),
            ..ProxyLaunchOptions::default()
        }))
    }

    fn key() -> KeyMaterial {
        KeyMaterial::new(Zeroizing::new("agentkey-AAAA-1111-secret".to_string())).unwrap()
    }

    fn spec(service: ServiceId, fqdn: &str) -> SessionRouteSpec {
        SessionRouteSpec {
            service,
            fqdn: fqdn.to_string(),
        }
    }

    fn start(
        entries: &[&str],
        routes: Vec<SessionRouteSpec>,
    ) -> (ActiveProxyRuntime, CapabilitySet) {
        let mut caps = CapabilitySet::new();
        let runtime = start_proxy_runtime_with_session(
            &intent(entries),
            &mut caps,
            key(),
            4_000_000_000,
            &[0u8; 32],
            routes,
        )
        .expect("session proxy starts");
        (runtime, caps)
    }

    fn service_vars(env: &[(String, String)]) -> Vec<&(String, String)> {
        env.iter()
            .filter(|(k, _)| k.starts_with("NONO_SERVICE_"))
            .collect()
    }

    /// The validated allowlist is the enforced one: capture the config the
    /// real start path builds (through the start seam, no socket bound) and
    /// compare, with a group-expanded name and a wildcard in the profile.
    #[test]
    fn agent_proxy_allowed_hosts_equal_enforced_config() {
        let net = intent(&["llm_apis", "*.example.org", "hometown.example.com"]);
        let resolved = resolve_allowed_hosts(&net).expect("resolve");
        assert!(
            resolved.contains(&"api.openai.com".to_string()),
            "group expanded"
        );
        assert!(
            resolved.contains(&"*.example.org".to_string()),
            "wildcard kept"
        );
        assert!(resolved.contains(&"hometown.example.com".to_string()));

        let mut captured = None;
        let mut caps = CapabilitySet::new();
        let res = start_proxy_runtime_with(
            &net,
            &mut caps,
            |_rt, cfg| {
                captured = Some(cfg);
                Err(NonoError::SandboxInit("seam: not started".to_string()))
            },
            &[],
        );
        assert!(res.is_err());
        assert_eq!(
            captured
                .expect("config reached the start seam")
                .allowed_hosts,
            resolved,
            "validated list must equal the enforced list"
        );
    }

    /// Perturbation of the equality: a different intent yields a different list.
    #[test]
    fn agent_proxy_allowed_hosts_differ_for_different_intent() {
        let a = resolve_allowed_hosts(&intent(&["hometown.example.com"])).unwrap();
        let b = resolve_allowed_hosts(&intent(&["olive.example.com"])).unwrap();
        assert_ne!(a, b);
    }

    #[test]
    fn agent_proxy_resolve_refuses_without_active_proxy() {
        assert!(resolve_allowed_hosts(&NetworkIntent::Unrestricted).is_err());
        assert!(resolve_allowed_hosts(&NetworkIntent::BlockAll).is_err());
        let inactive = NetworkIntent::ProxyFiltered(Box::new(ProxyLaunchOptions {
            active: false,
            ..ProxyLaunchOptions::default()
        }));
        assert!(resolve_allowed_hosts(&inactive).is_err());
    }

    /// A-IN-01 / B-IN-02: the refusal message embeds no run of spaces.
    #[test]
    fn agent_msg_no_active_proxy_has_no_space_run() {
        let e = resolve_allowed_hosts(&NetworkIntent::Unrestricted)
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("allowlist covering the injected services"),
            "{e}"
        );
        assert!(!e.contains("  "), "embedded space run in: {e}");
    }

    /// The session env carries the usual proxy vars plus exactly one
    /// `NONO_SERVICE_*_URL` per route, in the C1 exact form, on the bound port.
    #[test]
    fn agent_proxy_env_exactly_the_route_services_in_c1_form() {
        let (rt, _caps) = start(
            &["hometown.example.com", "olive.example.com"],
            vec![spec(ServiceId::Hometown, "hometown.example.com")],
        );
        let port = rt.handle.as_ref().expect("handle").port;
        let svc = service_vars(&rt.env_vars);
        assert_eq!(svc.len(), 1, "{svc:?}");
        assert_eq!(svc[0].0, "NONO_SERVICE_HOMETOWN_URL");
        assert_eq!(svc[0].1, format!("http://127.0.0.1:{port}/svc/hometown"));
        assert!(!svc[0].1.contains("localhost"));
        assert!(
            rt.env_vars.iter().any(|(k, _)| k == "HTTP_PROXY"),
            "{:?}",
            rt.env_vars
        );
        assert!(rt.env_vars.iter().any(|(k, _)| k == "NONO_PROXY_TOKEN"));
        // Perturbation: no var for a service outside the routes.
        assert!(!rt
            .env_vars
            .iter()
            .any(|(k, _)| k == "NONO_SERVICE_OLIVE_URL"));
        assert!(!rt
            .env_vars
            .iter()
            .any(|(k, _)| k == "NONO_SERVICE_GATEWAY_URL"));
    }

    /// Two routes give exactly two vars (the set follows the routes, nothing else).
    #[test]
    fn agent_proxy_env_follows_route_set() {
        let (rt, _caps) = start(
            &["hometown.example.com", "olive.example.com"],
            vec![
                spec(ServiceId::Hometown, "hometown.example.com"),
                spec(ServiceId::Olive, "olive.example.com"),
            ],
        );
        let names: Vec<&str> = service_vars(&rt.env_vars)
            .iter()
            .map(|(k, _)| k.as_str())
            .collect();
        assert_eq!(
            names,
            vec!["NONO_SERVICE_HOMETOWN_URL", "NONO_SERVICE_OLIVE_URL"]
        );
    }

    /// Ordinary starts are unchanged: no handle, no env, no service vars.
    #[test]
    fn agent_proxy_ordinary_start_unchanged_and_inert() {
        let mut caps = CapabilitySet::new();
        let rt = start_proxy_runtime(&NetworkIntent::Unrestricted, &mut caps).unwrap();
        assert!(rt.env_vars.is_empty());
        assert!(rt.handle.is_none());
    }

    /// The service URL construction never spells the host `localhost` (C1).
    #[test]
    fn agent_proxy_service_url_source_has_no_localhost() {
        let src = include_str!("proxy_runtime.rs");
        let prod = src.split("#[cfg(test)]\nmod tests").next().unwrap();
        for line in prod.lines().filter(|l| l.contains("NONO_SERVICE")) {
            assert!(!line.contains("localhost"), "{line}");
        }
    }
}
