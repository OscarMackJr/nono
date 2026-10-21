use crate::capability_ext::CapabilitySetExt;
use crate::cli::{SandboxArgs, WhyArgs, WhyOp, WhyScope};
use crate::query_ext::ScopeQuery;
use crate::{network_policy, policy, profile, query_ext, sandbox_state};
use nono::{AccessMode, CapabilitySet, NonoError, Result};

struct WhyContext {
    caps: CapabilitySet,
    /// Resolved explicit filesystem deny paths (checked before allows).
    deny_paths: Vec<std::path::PathBuf>,
    overridden_paths: Vec<std::path::PathBuf>,
    allowed_domains: Vec<String>,
    /// Expanded `deny_domain` entries (group names resolved).
    denied_domains: Vec<String>,
    domain_endpoints: Vec<sandbox_state::DomainEndpointState>,
}

/// Expand raw `deny_domain` entries (group names, bare and port-scoped hosts)
/// exactly as the proxy launch does. A load or grammar failure is fatal: a
/// diagnostic must never silently ignore the deny list (WR-03).
fn resolve_denied_domains(raw: &[String]) -> Result<Vec<String>> {
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let policy_json = crate::config::embedded::embedded_network_policy_json();
    let net_policy = network_policy::load_network_policy(policy_json)?;
    network_policy::expand_proxy_deny(&net_policy, raw)
}

/// Expand raw `--allow-domain` entries (group names, bare hosts) as the proxy
/// launch does. Fatal on failure, like the deny side.
fn resolve_cli_allow_domains(raw: &[String]) -> Result<Vec<String>> {
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let policy_json = crate::config::embedded::embedded_network_policy_json();
    let net_policy = network_policy::load_network_policy(policy_json)?;
    network_policy::expand_proxy_allow(&net_policy, raw)
}

/// Resolve the proxy domain allowlist from a profile's network config.
fn resolve_allowed_domains(profile: &profile::Profile) -> Result<Vec<String>> {
    resolve_allowed_domains_with(
        crate::config::embedded::embedded_network_policy_json(),
        profile,
    )
}

fn resolve_allowed_domains_with(
    policy_json: &str,
    profile: &profile::Profile,
) -> Result<Vec<String>> {
    // #1554: a policy load or profile resolution failure is fatal. Falling
    // back to the raw allow list would report a wider (or different) set
    // than the proxy would enforce.
    let net_policy = network_policy::load_network_policy(policy_json)?;

    let mut domains = Vec::new();

    if let Some(net_profile_name) = profile.network.resolved_network_profile() {
        let resolved = network_policy::resolve_network_profile(&net_policy, net_profile_name)?;
        domains.extend(resolved.hosts);
        for suffix in &resolved.suffixes {
            let wildcard = if suffix.starts_with('.') {
                format!("*{}", suffix)
            } else {
                format!("*.{}", suffix)
            };
            domains.push(wildcard);
        }
    }

    let plain_allow: Vec<String> = profile
        .network
        .allow_domain
        .iter()
        .map(|e| e.domain().to_string())
        .collect();
    domains.extend(network_policy::expand_proxy_allow(
        &net_policy,
        &plain_allow,
    )?);

    Ok(domains)
}

/// Extract domain endpoint restrictions from a profile's allow_domain entries.
fn resolve_domain_endpoints(profile: &profile::Profile) -> Vec<sandbox_state::DomainEndpointState> {
    profile
        .network
        .allow_domain
        .iter()
        .filter_map(|e| match e {
            profile::AllowDomainEntry::WithEndpoints { domain, endpoints }
                if !endpoints.is_empty() =>
            {
                Some(sandbox_state::DomainEndpointState {
                    domain: domain.clone(),
                    endpoints: endpoints
                        .iter()
                        .map(|r| sandbox_state::EndpointRuleState {
                            method: r.method.clone(),
                            path: r.path.clone(),
                        })
                        .collect(),
                })
            }
            _ => None,
        })
        .collect()
}

pub(crate) fn run_why(args: WhyArgs) -> Result<()> {
    use query_ext::{print_result, query_network, query_scope, QueryResult};
    use sandbox_state::load_sandbox_state;

    let ctx: WhyContext = if args.self_query {
        match load_sandbox_state() {
            Some(state) => {
                let paths = state.bypass_protection_as_paths();
                let domain_endpoints = state.domain_endpoints.clone();
                WhyContext {
                    caps: state.to_caps()?,
                    deny_paths: state.deny_paths_as_paths(),
                    overridden_paths: paths,
                    // f72ea31: populate from persisted sandbox state so --self
                    // --host correctly reports ProxyOnly filtering.
                    // WR-04: `--self` reports the live sandbox only. The domain
                    // context flags conflict with `--self` at parse time, so
                    // nothing hypothetical is merged into the persisted state.
                    allowed_domains: state.allowed_domains.clone(),
                    denied_domains: resolve_denied_domains(&state.denied_domains)?,
                    domain_endpoints,
                }
            }
            None => {
                let result = QueryResult::NotSandboxed {
                    message: "Not running inside a nono sandbox".to_string(),
                };
                if args.json {
                    let json = serde_json::to_string_pretty(&result).map_err(|e| {
                        NonoError::ConfigParse(format!("JSON serialization failed: {}", e))
                    })?;
                    println!("{}", json);
                } else {
                    print_result(&result);
                }
                return Ok(());
            }
        }
    } else if let Some(ref profile_name) = args.profile {
        let profile = profile::load_profile(profile_name)?;
        let workdir = args
            .workdir
            .clone()
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| std::path::PathBuf::from("."));

        let sandbox_args = SandboxArgs {
            allow: args.allow.clone(),
            read: args.read.clone(),
            write: args.write.clone(),
            allow_file: args.allow_file.clone(),
            read_file: args.read_file.clone(),
            write_file: args.write_file.clone(),
            block_net: args.block_net,
            workdir: args.workdir.clone(),
            ..SandboxArgs::default()
        };

        let mut override_paths = Vec::new();
        for tmpl in &profile.policy.bypass_protection {
            let expanded = profile::expand_vars(tmpl, &workdir)?;
            if expanded.exists() {
                if let Ok(canonical) = expanded.canonicalize() {
                    override_paths.push(canonical);
                }
            } else {
                override_paths.push(expanded);
            }
        }

        let mut allowed_domains = resolve_allowed_domains(&profile)?;
        allowed_domains.extend(resolve_cli_allow_domains(&args.allow_proxy)?);
        let mut raw_denied = profile.network.deny_domain.clone();
        raw_denied.extend(args.deny_proxy.iter().cloned());
        let denied_domains = resolve_denied_domains(&raw_denied)?;
        check_domain_context(&allowed_domains, &denied_domains)?;
        let domain_endpoints = resolve_domain_endpoints(&profile);

        let prepared = CapabilitySet::from_profile(&profile, &workdir, &sandbox_args)?;
        let mut caps = prepared.caps;
        if prepared.needs_unlink_overrides {
            policy::apply_unlink_overrides(&mut caps);
        }
        WhyContext {
            caps,
            deny_paths: prepared.deny_paths,
            overridden_paths: override_paths,
            allowed_domains,
            denied_domains,
            domain_endpoints,
        }
    } else {
        let sandbox_args = SandboxArgs {
            allow: args.allow.clone(),
            read: args.read.clone(),
            write: args.write.clone(),
            allow_file: args.allow_file.clone(),
            read_file: args.read_file.clone(),
            write_file: args.write_file.clone(),
            block_net: args.block_net,
            workdir: args.workdir.clone(),
            ..SandboxArgs::default()
        };

        let prepared = CapabilitySet::from_args(&sandbox_args)?;
        let mut caps = prepared.caps;
        if prepared.needs_unlink_overrides {
            policy::apply_unlink_overrides(&mut caps);
        }
        let allowed_domains = resolve_cli_allow_domains(&args.allow_proxy)?;
        let denied_domains = resolve_denied_domains(&args.deny_proxy)?;
        check_domain_context(&allowed_domains, &denied_domains)?;
        WhyContext {
            caps,
            deny_paths: prepared.deny_paths,
            overridden_paths: vec![],
            allowed_domains,
            denied_domains,
            domain_endpoints: vec![],
        }
    };

    // Resolve the effective path: positional PATH takes precedence when --path is absent.
    // clap's `conflicts_with = "path"` already ensures both cannot be set simultaneously.
    let effective_path = args.path.clone().or_else(|| args.path_arg.clone());

    let result = if let Some(ref path) = effective_path {
        let op = match args.op {
            Some(WhyOp::Read) => AccessMode::Read,
            Some(WhyOp::Write) => AccessMode::Write,
            Some(WhyOp::ReadWrite) => AccessMode::ReadWrite,
            None => AccessMode::Read,
        };
        path_verdict(
            path,
            op,
            &ctx.caps,
            &ctx.overridden_paths,
            &ctx.deny_paths,
            FILESYSTEM_DENY_ENFORCED,
        )?
    } else if let Some(ref host) = args.host {
        query_network(
            host,
            args.port,
            &ctx.caps,
            &ctx.allowed_domains,
            &ctx.denied_domains,
            &ctx.domain_endpoints,
        )
    } else if let Some(ref scope) = args.scope {
        query_scope(scope_query(scope), &ctx.caps)
    } else {
        return Err(NonoError::ConfigParse(
            "PATH, --path, --host, or --scope is required".to_string(),
        ));
    };

    if args.json {
        let json = serde_json::to_string_pretty(&result)
            .map_err(|e| NonoError::ConfigParse(format!("JSON serialization failed: {}", e)))?;
        println!("{}", json);
    } else {
        print_result(&result);
    }

    Ok(())
}

/// Return the most specific deny path that covers a query path.
///
/// Deny paths are kept apart from allow capabilities because an explicit deny
/// overrides a broader allow. Matching is by path component through
/// `nono::paths_start_with` (never a string prefix), after resolving through
/// existing ancestors so a missing leaf compares like the launch-time rule.
///
/// On Windows the shared helper folds ASCII case and ignores `\\?\` verbatim
/// prefixes (Phase 126 D-08), so every spelling of a denied path matches the
/// way the launch-time overlap check sees it. Deny paths are still not
/// enforced inside an allow off macOS; where a deny overlaps a grant the run
/// is refused at preparation instead (Linux and Windows).
pub(crate) fn matching_deny_path<'a>(
    path: &std::path::Path,
    deny_paths: &'a [std::path::PathBuf],
) -> Option<&'a std::path::PathBuf> {
    let resolved = nono::try_canonicalize(path);
    deny_paths
        .iter()
        .filter(|deny| nono::paths_start_with(&resolved, &nono::try_canonicalize(deny)))
        .max_by_key(|deny| deny.as_os_str().len())
}

/// Whether the platform sandbox engine enforces `filesystem.deny` inside a
/// broader allow grant. Only Seatbelt can express deny-within-allow; Landlock
/// is allow-list only, and the Windows backend does not carry deny paths into
/// `Sandbox::apply`. A deny that overlaps a grant is refused at preparation on
/// Linux and Windows (`deny_model::validate_deny_overlaps`); a deny outside
/// every allow is simply not part of the allow-list, so it stays unreachable.
const FILESYSTEM_DENY_ENFORCED: bool = cfg!(target_os = "macos");

/// Answer a path query. A `filesystem.deny` match short-circuits to DENIED only
/// where the engine really enforces it. Elsewhere the allow-list answer is
/// reported (the truthful one) and annotated when a deny rule is ignored, so
/// the diagnostic never claims protection the sandbox does not provide.
fn path_verdict(
    path: &std::path::Path,
    op: AccessMode,
    caps: &CapabilitySet,
    overridden: &[std::path::PathBuf],
    deny_paths: &[std::path::PathBuf],
    deny_enforced: bool,
) -> Result<query_ext::QueryResult> {
    if deny_enforced {
        if let Some(denied) = deny_verdict(path, deny_paths) {
            return Ok(denied);
        }
    }
    // WR-02 (REVIEW-3): where deny is not enforced, a suggested grant that
    // CONTAINS a deny rule is suppressed too, not only one under it.
    let mut verdict = if deny_enforced {
        query_ext::query_path(path, op, caps, overridden)?
    } else {
        query_ext::query_path_avoiding(path, op, caps, overridden, deny_paths)?
    };
    if !deny_enforced {
        if let Some(rule) = matching_deny_path(path, deny_paths) {
            let text = format!(
                "A filesystem.deny rule ({}) names this path but is not enforced on this platform",
                rule.display()
            );
            match &mut verdict {
                // WR-04: the stable `reason` code is untouched; the caveat is
                // its own human-readable field.
                query_ext::QueryResult::Allowed { note, .. } => *note = Some(text),
                // WR-03: never print a grant flag that would void the user's
                // own deny rule; say what covers the path and suggest nothing.
                query_ext::QueryResult::Denied {
                    details,
                    suggested_flag,
                    ..
                } => {
                    *suggested_flag = None;
                    // query_path_avoiding may already have named the rule
                    // (WR-02); say it once.
                    let already = details
                        .as_deref()
                        .is_some_and(|d| d.contains("filesystem.deny rule"));
                    if !already {
                        let covered = format!(
                            "{text}; granting it would expose it, so no grant is suggested"
                        );
                        *details = Some(match details.take() {
                            Some(existing) => format!("{existing}. {covered}"),
                            None => covered,
                        });
                    }
                }
                _ => {}
            }
        }
    }
    Ok(verdict)
}

/// Denied verdict for a path covered by an explicit filesystem deny, if any.
fn deny_verdict(
    path: &std::path::Path,
    deny_paths: &[std::path::PathBuf],
) -> Option<query_ext::QueryResult> {
    matching_deny_path(path, deny_paths).map(|deny_path| query_ext::QueryResult::Denied {
        reason: "filesystem_deny".to_string(),
        details: Some(format!(
            "Path is covered by filesystem.deny rule: {}",
            deny_path.display()
        )),
        policy_source: Some("filesystem.deny".to_string()),
        matching_capability: None,
        suggested_flag: None,
        endpoint_rules: None,
    })
}

/// A deny-only domain configuration is one `nono run` refuses to start (ADR-108,
/// `sandbox_prepare::validate_deny_domain_requires_allow_domain`), so a
/// hypothetical query must not answer for it (WR-04).
fn check_domain_context(allowed: &[String], denied: &[String]) -> Result<()> {
    if !denied.is_empty() && allowed.is_empty() {
        return Err(NonoError::ConfigParse(
            "deny_domain / --deny-domain requires at least one allow_domain /              --allow-domain entry (nono run refuses a deny-only configuration, so              nono why cannot answer for it). Add an --allow-domain entry or use              --block-net."
                .to_string(),
        ));
    }
    Ok(())
}

fn scope_query(scope: &WhyScope) -> ScopeQuery {
    match scope {
        WhyScope::Signal => ScopeQuery::Signal,
        WhyScope::AbstractUnixSocket => ScopeQuery::AbstractUnixSocket,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile_from_json(json: &str) -> profile::Profile {
        serde_json::from_str(json).expect("profile json")
    }

    #[test]
    fn deny_only_domain_context_is_rejected() {
        let deny = vec!["evil.com".to_string()];
        let allow = vec!["example.com".to_string()];
        assert!(check_domain_context(&[], &deny).is_err());
        assert!(check_domain_context(&allow, &deny).is_ok());
        assert!(check_domain_context(&allow, &[]).is_ok());
        assert!(check_domain_context(&[], &[]).is_ok());
    }

    #[test]
    fn unknown_network_profile_is_an_error() {
        let profile = profile_from_json(r#"{"network":{"network_profile":"no-such-profile"}}"#);
        assert!(resolve_allowed_domains(&profile).is_err());
    }

    #[test]
    fn broken_network_policy_is_an_error() {
        let profile = profile_from_json(r#"{"network":{"allow_domain":["example.com"]}}"#);
        assert!(resolve_allowed_domains_with("{ not json", &profile).is_err());
    }

    #[test]
    fn known_network_profile_still_resolves() {
        let profile = profile_from_json(r#"{"network":{"network_profile":"claude-code"}}"#);
        let domains = resolve_allowed_domains(&profile).expect("known profile resolves");
        assert!(!domains.is_empty());
    }

    #[test]
    fn matching_deny_path_exact_and_child() {
        let dir = tempfile::tempdir().expect("tempdir");
        let denied = dir.path().join("blocked");
        std::fs::create_dir(&denied).expect("mkdir");
        let child = denied.join("future.txt");
        assert_eq!(
            matching_deny_path(&denied, std::slice::from_ref(&denied)),
            Some(&denied)
        );
        assert_eq!(
            matching_deny_path(&child, std::slice::from_ref(&denied)),
            Some(&denied)
        );
    }

    #[test]
    fn matching_deny_path_sibling_not_matched() {
        let dir = tempfile::tempdir().expect("tempdir");
        let denied = dir.path().join("blocked");
        let sibling = dir.path().join("blocked-backup");
        assert!(matching_deny_path(&sibling, &[denied]).is_none());
    }

    /// A missing leaf keeps the spelling it was given, so only the shared
    /// compare helper can match a case variant (Phase 126 D-08).
    #[cfg(windows)]
    #[test]
    fn matching_deny_path_windows_spelling_case_variant() {
        let dir = tempfile::tempdir().expect("tempdir");
        let denied = dir.path().join("Secret");
        let query = dir.path().join("SECRET").join("child.txt");
        let sibling = dir.path().join("SECRET-backup");
        assert_eq!(
            matching_deny_path(&query, std::slice::from_ref(&denied)),
            Some(&denied)
        );
        assert!(matching_deny_path(&sibling, std::slice::from_ref(&denied)).is_none());
    }

    fn caps_allowing(dir: &std::path::Path) -> CapabilitySet {
        let mut caps = CapabilitySet::new();
        caps.add_fs(nono::FsCapability {
            original: dir.to_path_buf(),
            resolved: dir.to_path_buf(),
            access: AccessMode::ReadWrite,
            is_file: false,
            source: nono::CapabilitySource::User,
        });
        caps
    }

    /// CR-01: where the engine does not enforce `filesystem.deny`, an allowed
    /// parent plus a deny child must report ALLOWED with a not-enforced note,
    /// never DENIED.
    #[test]
    fn unenforced_deny_reports_allowed_with_note() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().canonicalize().expect("canon");
        let denied = root.join("secret");
        std::fs::create_dir(&denied).expect("mkdir");
        let caps = caps_allowing(&root);
        let verdict = path_verdict(
            &denied.join("x.env"),
            AccessMode::Read,
            &caps,
            &[],
            std::slice::from_ref(&denied),
            false,
        )
        .expect("verdict");
        match verdict {
            query_ext::QueryResult::Allowed { reason, note, .. } => {
                // WR-04: the machine-readable code stays clean.
                assert_eq!(reason, "granted_path");
                let note = note.expect("note");
                assert!(note.contains("not enforced"), "note: {note}");
                assert!(note.contains("filesystem.deny"), "note: {note}");
            }
            other => panic!("expected Allowed with note, got {other:?}"),
        }
    }

    /// WR-04: `nono why --json` keeps `reason` a bare code and carries the
    /// caveat in its own field; an allowed result with no caveat has no field.
    #[test]
    fn unenforced_deny_json_keeps_reason_code_stable() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().canonicalize().expect("canon");
        let denied = root.join("secret");
        std::fs::create_dir(&denied).expect("mkdir");
        let caps = caps_allowing(&root);
        let verdict = path_verdict(
            &denied.join("x.env"),
            AccessMode::Read,
            &caps,
            &[],
            std::slice::from_ref(&denied),
            false,
        )
        .expect("verdict");
        let json: serde_json::Value = serde_json::to_value(&verdict).expect("json");
        assert_eq!(json["status"], "allowed");
        assert_eq!(json["reason"], "granted_path");
        assert!(
            json["note"]
                .as_str()
                .is_some_and(|n| n.contains("filesystem.deny") && n.contains("not enforced")),
            "json: {json}"
        );

        let plain = path_verdict(
            &root.join("ok.txt"),
            AccessMode::Read,
            &caps,
            &[],
            &[],
            false,
        )
        .expect("verdict");
        let json: serde_json::Value = serde_json::to_value(&plain).expect("json");
        assert_eq!(json["reason"], "granted_path");
        assert!(json.get("note").is_none(), "json: {json}");
    }

    /// WR-03: a not-enforced deny rule on an UNGRANTED path must not print a
    /// grant flag that would void the user's own deny rule.
    #[test]
    fn unenforced_deny_on_ungranted_path_suggests_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().canonicalize().expect("canon");
        let denied = root.join("secret.env");
        let verdict = path_verdict(
            &denied,
            AccessMode::Read,
            &CapabilitySet::new(),
            &[],
            std::slice::from_ref(&denied),
            false,
        )
        .expect("verdict");
        match verdict {
            query_ext::QueryResult::Denied {
                suggested_flag,
                details,
                ..
            } => {
                assert_eq!(suggested_flag, None, "a grant would void the deny rule");
                let details = details.expect("details");
                assert!(details.contains("filesystem.deny"), "details: {details}");
                assert!(details.contains("not enforced"), "details: {details}");
            }
            other => panic!("expected Denied, got {other:?}"),
        }
    }

    /// REVIEW-3 WR-02: a suggested grant whose target CONTAINS an unenforced
    /// deny rule would expose the denied path, so nothing is suggested. Covers
    /// a missing target widened to its parent and an existing directory.
    #[test]
    fn unenforced_deny_inside_suggested_target_suggests_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().canonicalize().expect("canon");
        let proj = root.join("proj");
        std::fs::create_dir_all(&proj).expect("mkdir");
        let denied = proj.join(".env");
        std::fs::write(&denied, "SECRET=1").expect("write");
        for query in [proj.join("new.txt"), proj.clone()] {
            let verdict = path_verdict(
                &query,
                AccessMode::Read,
                &CapabilitySet::new(),
                &[],
                std::slice::from_ref(&denied),
                false,
            )
            .expect("verdict");
            match verdict {
                query_ext::QueryResult::Denied {
                    suggested_flag,
                    details,
                    ..
                } => {
                    assert_eq!(
                        suggested_flag, None,
                        "{query:?}: the suggested grant would expose the deny rule"
                    );
                    let details = details.expect("details");
                    assert!(details.contains("filesystem.deny"), "details: {details}");
                    assert!(details.contains("not enforced"), "details: {details}");
                }
                other => panic!("expected Denied, got {other:?}"),
            }
        }

        // Control: a deny rule OUTSIDE the suggested target leaves the flag.
        let elsewhere = root.join("other").join(".env");
        let verdict = path_verdict(
            &proj.join("new.txt"),
            AccessMode::Read,
            &CapabilitySet::new(),
            &[],
            std::slice::from_ref(&elsewhere),
            false,
        )
        .expect("verdict");
        match verdict {
            query_ext::QueryResult::Denied { suggested_flag, .. } => {
                assert!(suggested_flag.is_some(), "control lost its flag");
            }
            other => panic!("expected Denied, got {other:?}"),
        }
    }

    /// Seatbelt (enforced) keeps the DENIED short-circuit.
    #[test]
    fn enforced_deny_still_short_circuits() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().canonicalize().expect("canon");
        let denied = root.join("secret");
        let caps = caps_allowing(&root);
        let verdict = path_verdict(
            &denied.join("x.env"),
            AccessMode::Read,
            &caps,
            &[],
            std::slice::from_ref(&denied),
            true,
        )
        .expect("verdict");
        assert!(matches!(
            verdict,
            query_ext::QueryResult::Denied { ref reason, .. } if reason == "filesystem_deny"
        ));
    }

    /// Linux edge: deny == the allowed directory itself (skipped by
    /// `validate_deny_overlaps`, not enforced by Landlock) is still ALLOWED.
    #[test]
    fn unenforced_deny_equal_to_allowed_dir_reports_allowed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().canonicalize().expect("canon");
        let caps = caps_allowing(&root);
        let verdict = path_verdict(
            &root.join("f"),
            AccessMode::Read,
            &caps,
            &[],
            std::slice::from_ref(&root),
            false,
        )
        .expect("verdict");
        assert!(matches!(verdict, query_ext::QueryResult::Allowed { .. }));
    }

    #[test]
    fn filesystem_deny_short_circuits_before_query_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        let denied = dir.path().join("blocked");
        let verdict = deny_verdict(&denied.join("x"), std::slice::from_ref(&denied))
            .expect("covered path must yield a verdict");
        match verdict {
            query_ext::QueryResult::Denied { reason, .. } => assert_eq!(reason, "filesystem_deny"),
            other => panic!("expected Denied, got {other:?}"),
        }
        assert!(deny_verdict(&dir.path().join("elsewhere"), &[denied]).is_none());
    }
}
