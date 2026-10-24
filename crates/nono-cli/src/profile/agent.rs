//! Agent-key session contract: the profile `agent` block (Phase 126.1).
//!
//! JSON translation of the spec TOML `[agent]` / `[agent.services]`
//! (NONO v0.4.1 section 3, v0.4.2 section 3). The field names are an
//! assumed translation and must match the operator's profile.
//!
//! Everything decidable from the profile alone is decided here, fail-closed,
//! before any key is minted:
//!
//! - the user key is a credential URI (D-08), never key material;
//! - the exchange endpoint is derived from `services.gateway` (D-09), so the
//!   gateway entry is required for every agent profile;
//! - every injection FQDN is normalized with the shared proxy normalizer and
//!   must be a plain domain (D-02), then checked against the final allowlist
//!   with the proxy's own matching semantics.
//!
//! This module is cross-platform (no cfg gating) so Unix builds can detect and
//! refuse agent profiles (D-13).

use nono::net_filter::{normalize_host, NormalizedHost};
use nono::{AgentId, NonoError, PurposeId, Result, ServiceId};
#[cfg(windows)]
use nono::{FilterResult, HostFilter};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
#[cfg(windows)]
use std::collections::BTreeSet;
use std::time::Duration;

/// Maximum accepted session key TTL (seconds). Assumed cap.
pub(crate) const MAX_KEY_TTL_SECONDS: u64 = 86_400;

/// The credential-URI schemes `agent.user_key` may use (plan 21, B-WR-06).
///
/// D-08 names at most two sources, "system keyring; `env://` for CI", and
/// requires that the source is never granted to the child. Every other
/// keystore scheme (`file://`, `op://`, `bw://`, `apple-password://`,
/// `cmd://`) and the bare keyring-account form are outside D-08 and refused.
///
/// `keyring://` is EXCLUDED by measurement. `agent_user_key_keyring_live`
/// (2026-10-23, non-elevated Windows 11 host) created a throwaway Credential
/// Manager entry and ran a real child on the agent session's production path
/// and arm (`execute_direct` -> `spawn_windows_child`, WriteRestricted). The
/// child read it: `token_arm=Some(WriteRestricted) credread=ok child_exit=40
/// child_report="credread=ok blob_bytes=72"`. A same-user WriteRestricted
/// child can therefore `CredReadW` the user key, so the keyring source would
/// be granted to the child, which D-08 forbids. `env://` is kept: the
/// variable is stripped from the child's environment (`denied_env_for`).
///
/// Re-admitting `keyring://` needs a new live measurement showing the read
/// is denied on every arm an agent session can run on (re-run
/// `agent_user_key_keyring_live`, see plan 126.1-21), AND a body rule in
/// `validate_user_key`, AND a sample in
/// `agent_user_key_every_scheme_has_body_rule`. A scheme listed here without a
/// body rule is refused by `validate_user_key` (fail closed) and fails that test.
pub(crate) const AGENT_USER_KEY_SCHEMES: &[&str] = &["env://"];

/// The single refusal for every unacceptable `agent.user_key`. It never
/// includes the value: a pasted key would otherwise be echoed to stderr.
fn user_key_refusal() -> NonoError {
    refuse(format!(
        "agent.user_key must be a credential URI using one of: {} (the value is not shown)",
        AGENT_USER_KEY_SCHEMES.join(", ")
    ))
}

/// The allowed scheme `uri` uses (exact, case-sensitive prefix match), or
/// `None`. Only the scheme is ever returned, never the remainder, so callers
/// can name the source without revealing it.
pub(crate) fn user_key_scheme(uri: &str) -> Option<&'static str> {
    AGENT_USER_KEY_SCHEMES
        .iter()
        .copied()
        .find(|scheme| uri.starts_with(scheme))
}

/// Validate `agent.user_key`: an allowed scheme plus a well-formed body.
/// Every refusal is [`user_key_refusal`], whatever the reason.
fn validate_user_key(uri: &str) -> Result<&'static str> {
    let scheme = user_key_scheme(uri).ok_or_else(user_key_refusal)?;
    let body = uri.strip_prefix(scheme).ok_or_else(user_key_refusal)?;
    let well_formed = match scheme {
        "env://" => {
            let mut chars = body.chars();
            chars
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
                && nono::keystore::validate_env_uri(uri).is_ok()
        }
        // A scheme added to the list without a body rule is refused.
        _ => false,
    };
    if well_formed {
        Ok(scheme)
    } else {
        Err(user_key_refusal())
    }
}

/// The only supported purpose source.
pub(crate) const PURPOSE_SOURCE_LAUNCH_ARG: &str = "launch_arg";

/// Raw, as-deserialized `agent` profile block. Values stay as strings so the
/// validator produces explicit, field-naming errors rather than serde errors.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentConfig {
    /// Agent identity (must be a known `AgentId`).
    pub agent_id: String,
    /// Where the purpose comes from; only `launch_arg`.
    pub purpose_source: String,
    /// Session key time-to-live in seconds (1..=86400).
    pub key_ttl_seconds: u64,
    /// Services the session key is injected on.
    pub inject_on: Vec<String>,
    /// Service name to plain FQDN.
    pub services: BTreeMap<String, String>,
    /// Credential URI of the user key (never key material); its scheme must
    /// be in [`AGENT_USER_KEY_SCHEMES`].
    pub user_key: String,
    /// Agent block contract version (distinct from `ProfileMeta.version`).
    pub profile_version: u32,
}

/// A fully validated agent block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedAgent {
    /// Agent identity.
    pub agent_id: AgentId,
    /// Injection services, de-duplicated, declaration order preserved.
    pub inject_on: Vec<ServiceId>,
    /// Service to canonical FQDN.
    pub services: BTreeMap<ServiceId, String>,
    /// Canonical gateway FQDN (the exchange endpoint host, D-09).
    pub gateway_fqdn: String,
    /// Session key time-to-live.
    pub ttl: Duration,
    /// Credential URI of the user key.
    pub user_key: String,
    /// Agent block contract version.
    pub profile_version: u32,
}

/// A validated agent block plus the launch-time purpose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentLaunchRequest {
    /// The validated profile block.
    pub agent: ValidatedAgent,
    /// Declared session purpose.
    pub purpose: PurposeId,
}

impl AgentLaunchRequest {
    /// Build a launch request, refusing any purpose outside the vocabulary.
    ///
    /// # Errors
    ///
    /// `NonoError::ConfigParse` when `purpose` is unknown, empty or not an
    /// exact lowercase vocabulary entry.
    pub fn new(agent: ValidatedAgent, purpose: &str) -> Result<Self> {
        let purpose = PurposeId::parse(purpose).ok_or_else(|| {
            NonoError::ConfigParse(
                "agent purpose is not in the purpose vocabulary (exact lowercase entry required)"
                    .to_string(),
            )
        })?;
        Ok(Self { agent, purpose })
    }
}

/// D-13: agent sessions exist only on Windows in this release. Pure so both
/// platform values are testable on any host.
///
/// # Errors
///
/// `NonoError::ConfigParse` when `uses_agent` is true and `is_windows` is false.
pub(crate) fn agent_platform_check(is_windows: bool, uses_agent: bool) -> Result<()> {
    if uses_agent && !is_windows {
        return Err(NonoError::ConfigParse(
            "agent sessions are Windows-only in this release".to_string(),
        ));
    }
    Ok(())
}

fn valid_purposes() -> String {
    PurposeId::ALL
        .iter()
        .map(|p| p.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Phase 126.1 plan 18 (B-CR-01): does this launch have the detached SHAPE?
///
/// The widest predicate on purpose: the `--detached` flag, the hidden
/// `--internal-supervisor` flag, or `NONO_DETACHED_LAUNCH` present with ANY
/// value (`var_os(..).is_some()`). That matches `app_runtime::run_or_detach`'s
/// `var_os` rule for the same env var and is a superset of
/// `is_windows_detached_launch` (`== "1"`), which is what actually selects the
/// unrestricted `Null` token arm. The env var is not trusted (CLAUDE.md): any
/// presence counts.
pub(crate) fn agent_detached_shape(detached_flag: bool, internal_supervisor: bool) -> bool {
    detached_flag || internal_supervisor || std::env::var_os(crate::DETACHED_LAUNCH_ENV).is_some()
}

/// The agent-launch decision for BOTH `nono run` resolution sites (the real
/// launch in `launch_runtime::prepare_run_launch_plan` and the dry-run branch
/// of `command_runtime::run_sandbox`), so the two cannot apply different
/// detached rules: the `detached` input is always [`agent_detached_shape`].
///
/// # Errors
///
/// Every [`resolve_agent_launch`] refusal.
pub(crate) fn resolve_run_agent_launch(
    agent: Option<&AgentConfig>,
    purpose: Option<&str>,
    detached_flag: bool,
    internal_supervisor: bool,
) -> Result<Option<AgentLaunchRequest>> {
    resolve_agent_launch(
        cfg!(windows),
        agent,
        purpose,
        agent_detached_shape(detached_flag, internal_supervisor),
    )
}

/// Plan 25 (R2-B-WR-04): refuse an agent launch whose authoring profile file
/// lies where this session's child can write: under the working directory or
/// under any filesystem capability that grants write access (Write or
/// ReadWrite; a file capability matches only its exact path). Called at BOTH
/// launch sites (real and dry-run) right after `resolve_run_agent_launch`,
/// before anything is minted. A profile without an agent block is never
/// checked; an agent block with no recorded source never launches.
///
/// Paths are compared by component (`Path::starts_with`) after
/// canonicalization, never as strings.
///
/// # Errors
///
/// `NonoError::ConfigParse` on any violation or if the workdir cannot be
/// canonicalized.
pub(crate) fn validate_agent_profile_location(
    profile: Option<&crate::profile::Profile>,
    caps: &nono::CapabilitySet,
    workdir: &std::path::Path,
) -> Result<()> {
    let Some(profile) = profile.filter(|p| p.agent.is_some()) else {
        return Ok(());
    };
    let Some(source) = profile.agent_source.as_ref() else {
        return Err(refuse(
            "the agent block has no recorded source file (fail-secure: not started)",
        ));
    };
    let canonical_workdir = std::fs::canonicalize(workdir).map_err(|e| {
        refuse(format!(
            "cannot canonicalize the working directory '{}' to place the agent profile ({e}); fail-secure: not started",
            workdir.display()
        ))
    })?;
    let hint = "use an absolute path outside the session's writable directories, or place the profile in the user profile directory (fail-secure: not started)";
    if source.path.starts_with(&canonical_workdir) {
        return Err(refuse(format!(
            "profile '{}' declares an agent block but lies under the working directory '{}', which a child can write; {hint}",
            source.path.display(),
            canonical_workdir.display()
        )));
    }
    for cap in caps.fs_capabilities() {
        if !matches!(
            cap.access,
            nono::AccessMode::Write | nono::AccessMode::ReadWrite
        ) {
            continue;
        }
        let grant = std::fs::canonicalize(&cap.resolved).unwrap_or_else(|_| cap.resolved.clone());
        let covered = if cap.is_file {
            source.path == grant
        } else {
            source.path.starts_with(&grant)
        };
        if covered {
            return Err(refuse(format!(
                "profile '{}' declares an agent block but lies under '{}', which this session grants write access to; a child could rewrite it before the next run; {hint}",
                source.path.display(),
                grant.display()
            )));
        }
    }
    Ok(())
}

/// The environment variable a credential reference reads, if it reads one.
///
/// Only the `env://` scheme names an environment variable. The scheme is
/// matched ASCII-case-insensitively and the name is the leading run of
/// `[A-Za-z0-9_]` after it, so a trailing `=DEST` (the `--env-credential`
/// spelling) or other suffix never hides the source. A bare reference is a
/// keyring account (`load_single_secret` in the keystore never reads the
/// environment), a `keyring://`/`file://`/`op://` reference reads another
/// store: none of them read an environment variable.
fn credential_ref_env_name(reference: &str) -> Option<&str> {
    let reference = reference.trim();
    let scheme = "env://";
    let head = reference.get(..scheme.len())?;
    if !head.eq_ignore_ascii_case(scheme) {
        return None;
    }
    let body = reference.get(scheme.len()..)?;
    let end = body
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(body.len());
    let name = body.get(..end)?;
    (!name.is_empty()).then_some(name)
}

/// Plan 27 (R2-B-CR-03): does `reference` name the same source as the user key
/// `user_key_uri`? Both sides are reduced to the environment variable they read
/// and compared with `eq_ignore_ascii_case` (Windows environment names are
/// case-insensitive, and an agent session exists only on Windows). A side that
/// reads no environment variable is never a match. One classifier for every
/// credential source of the session.
pub(crate) fn credential_ref_reads_user_key(reference: &str, user_key_uri: &str) -> bool {
    match (
        credential_ref_env_name(reference),
        credential_ref_env_name(user_key_uri),
    ) {
        (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
        _ => false,
    }
}

/// True when `text`, or any comma-separated item of it (the `--env-credential`
/// list spelling), reads the user key's source.
fn text_reads_user_key(text: &str, user_key_uri: &str) -> bool {
    credential_ref_reads_user_key(text, user_key_uri)
        || text
            .split(',')
            .any(|item| credential_ref_reads_user_key(item, user_key_uri))
}

/// Walk `value` schema-free; return the path of the first string (or object
/// key) that reads the user key's source. `agent.user_key` itself is skipped.
/// A matching object KEY is reported as `<parent>.<key>` with a placeholder,
/// because the key text is the reference.
fn find_user_key_reuse(
    value: &serde_json::Value,
    path: &str,
    user_key_uri: &str,
) -> Option<String> {
    match value {
        serde_json::Value::String(s) => (path != "agent.user_key"
            && text_reads_user_key(s, user_key_uri))
        .then(|| path.to_string()),
        serde_json::Value::Array(items) => items
            .iter()
            .enumerate()
            .find_map(|(i, v)| find_user_key_reuse(v, &format!("{path}[{i}]"), user_key_uri)),
        serde_json::Value::Object(map) => map.iter().find_map(|(k, v)| {
            if text_reads_user_key(k, user_key_uri) {
                return Some(format!("{path}.<key>"));
            }
            let child = if path.is_empty() {
                k.clone()
            } else {
                format!("{path}.{k}")
            };
            find_user_key_reuse(v, &child, user_key_uri)
        }),
        _ => None,
    }
}

/// Plan 27 (R2-B-CR-03, reference half): in an agent session no credential
/// reference other than `agent.user_key` itself may name the user key's
/// source. Checks (a) every string value and object key of the serialized
/// resolved profile, which includes `extends` bases already merged in and
/// every present or future credential field, and (b) the CLI credential
/// arguments (`--env-credential`, the reference of every
/// `--env-credential-map` pair) and `--audit-sign-key`. Refuses, never filters.
/// The message names the field path only, never the reference or a value.
/// Called at both launch sites after the agent request is resolved and before
/// any key is minted.
///
/// # Errors
///
/// `NonoError::ConfigParse` on a match, if the profile is missing, or if it
/// cannot be serialized (fail closed).
pub(crate) fn refuse_user_key_reuse(
    agent: &ValidatedAgent,
    profile: Option<&crate::profile::Profile>,
    args: &crate::cli::SandboxArgs,
    audit_sign_key: Option<&str>,
) -> Result<()> {
    let user_key = agent.user_key.as_str();
    let reuse = |path: &str| {
        refuse(format!(
            "{path} names the same source as agent.user_key; the user key may only be read by \
             the agent-key exchange (the value is not shown)"
        ))
    };
    let profile = profile.ok_or_else(|| {
        refuse("the agent profile is not available to check credential references (fail-secure: not started)")
    })?;
    let json = serde_json::to_value(profile).map_err(|_| {
        refuse(
            "the resolved profile cannot be checked for user key reuse (fail-secure: not started)",
        )
    })?;
    if let Some(path) = find_user_key_reuse(&json, "", user_key) {
        return Err(reuse(&path));
    }
    if args
        .env_credential
        .as_deref()
        .is_some_and(|list| text_reads_user_key(list, user_key))
    {
        return Err(reuse("--env-credential"));
    }
    if args
        .env_credential_map
        .chunks(2)
        .filter_map(|pair| pair.first())
        .any(|reference| text_reads_user_key(reference, user_key))
    {
        return Err(reuse("--env-credential-map"));
    }
    if audit_sign_key.is_some_and(|r| text_reads_user_key(r, user_key)) {
        return Err(reuse("--audit-sign-key"));
    }
    Ok(())
}

/// Decide the agent launch for `nono run` (pure; no I/O, never mints).
///
/// - no agent block and no `--purpose`: `Ok(None)` (ordinary run);
/// - `--purpose` without an agent profile: refused;
/// - agent profile without `--purpose`: refused;
/// - agent profile with the detached shape (`detached`, computed by
///   [`agent_detached_shape`]): refused (the revoke guard must outlive the
///   foreground supervisor);
/// - unknown purpose: refused with the valid list;
/// - non-Windows: refused (D-13) before anything else.
///
/// # Errors
///
/// `NonoError::ConfigParse` for every refusal above, plus any
/// `validate_agent_config` refusal.
pub(crate) fn resolve_agent_launch(
    is_windows: bool,
    agent: Option<&AgentConfig>,
    purpose: Option<&str>,
    detached: bool,
) -> Result<Option<AgentLaunchRequest>> {
    agent_platform_check(is_windows, agent.is_some() || purpose.is_some())?;
    match (agent, purpose) {
        (None, None) => Ok(None),
        (None, Some(_)) => Err(refuse(
            "--purpose requires an agent profile (the selected profile has no agent block)",
        )),
        (Some(_), None) => Err(refuse(format!(
            "an agent profile requires --purpose <PURPOSE> (valid purposes: {})",
            valid_purposes()
        ))),
        (Some(_), Some(_)) if detached => Err(agent_detached_refusal()),
        (Some(cfg), Some(purpose)) => {
            let validated = validate_agent_config(cfg)?;
            AgentLaunchRequest::new(validated, purpose)
                .map(Some)
                .map_err(|_| {
                    refuse(format!(
                        "unknown --purpose (valid purposes: {})",
                        valid_purposes()
                    ))
                })
        }
    }
}

/// The detached-shape refusal, shared by [`resolve_agent_launch`] and the
/// foreground `nono run --detached` preflight (`app_runtime::detach_preflight`)
/// so both entry points print the same message.
pub(crate) fn agent_detached_refusal() -> NonoError {
    refuse(
        "agent sessions cannot run as a detached supervisor (--detached or \
         NONO_DETACHED_LAUNCH); the session key lifetime is bound to the foreground supervisor",
    )
}

fn refuse(msg: impl Into<String>) -> NonoError {
    NonoError::ConfigParse(format!("agent profile: {}", msg.into()))
}

/// Normalize a services FQDN to a single canonical lowercase, no-trailing-dot
/// plain domain. IP literals, ports, schemes, paths and empties are refused.
fn normalize_service_fqdn(service: &str, raw: &str) -> Result<String> {
    if raw.contains('*') {
        return Err(refuse(format!(
            "agent.services.{service} must be a concrete domain, not a wildcard"
        )));
    }
    match normalize_host(raw.trim()) {
        Ok(NormalizedHost::Domain(d)) => Ok(d),
        Ok(NormalizedHost::Ip(_)) => Err(refuse(format!(
            "agent.services.{service} must be a plain domain name, not an IP literal"
        ))),
        Err(class) => Err(refuse(format!(
            "agent.services.{service} is not a plain domain name ({})",
            class.as_str()
        ))),
    }
}

/// Validate the raw `agent` block, fail-closed.
///
/// # Errors
///
/// `NonoError::ConfigParse` naming the offending field for every refusal:
/// unknown `agent_id`, `purpose_source` other than `launch_arg`,
/// `key_ttl_seconds` outside 1..=86400, empty/unknown `inject_on`, a named
/// service without a `services` entry, an unknown `services` key, a services
/// value that is not a plain domain, a missing gateway entry, a `user_key`
/// that is not a well-formed URI in [`AGENT_USER_KEY_SCHEMES`] (one fixed
/// message that never shows the value).
pub fn validate_agent_config(cfg: &AgentConfig) -> Result<ValidatedAgent> {
    let agent_id = AgentId::parse(&cfg.agent_id)
        .ok_or_else(|| refuse("agent.agent_id is not a known agent"))?;

    if cfg.purpose_source != PURPOSE_SOURCE_LAUNCH_ARG {
        return Err(refuse(
            "agent.purpose_source must be \"launch_arg\" (no other source is supported)",
        ));
    }

    if cfg.key_ttl_seconds == 0 || cfg.key_ttl_seconds > MAX_KEY_TTL_SECONDS {
        return Err(refuse(format!(
            "agent.key_ttl_seconds must be between 1 and {MAX_KEY_TTL_SECONDS}"
        )));
    }

    validate_user_key(&cfg.user_key)?;

    if cfg.inject_on.is_empty() {
        return Err(refuse("agent.inject_on must name at least one service"));
    }

    let mut inject_on: Vec<ServiceId> = Vec::new();
    for name in &cfg.inject_on {
        let svc = ServiceId::parse(name).ok_or_else(|| {
            refuse("agent.inject_on contains a service outside {gateway, hometown, olive}")
        })?;
        if !inject_on.contains(&svc) {
            inject_on.push(svc);
        }
    }

    let mut services: BTreeMap<ServiceId, String> = BTreeMap::new();
    for (name, fqdn) in &cfg.services {
        let svc = ServiceId::parse(name).ok_or_else(|| {
            refuse("agent.services contains a key outside {gateway, hometown, olive}")
        })?;
        let canon = normalize_service_fqdn(name, fqdn)?;
        // Distinct raw keys cannot collide (parse is exact), so insert is fresh.
        services.insert(svc, canon);
    }

    let gateway_fqdn = services.get(&ServiceId::Gateway).cloned().ok_or_else(|| {
        refuse("agent.services.gateway is required (the exchange endpoint is derived from it)")
    })?;

    for svc in &inject_on {
        if !services.contains_key(svc) {
            return Err(refuse(format!(
                "agent.inject_on names '{}' but agent.services has no entry for it",
                svc.as_str()
            )));
        }
    }

    Ok(ValidatedAgent {
        agent_id,
        inject_on,
        services,
        gateway_fqdn,
        ttl: Duration::from_secs(cfg.key_ttl_seconds),
        user_key: cfg.user_key.clone(),
        profile_version: cfg.profile_version,
    })
}

/// Check every injection FQDN against the FINAL expanded allowlist using the
/// proxy filter's own name-matching semantics (exact, wildcard, spelling).
///
/// An empty allowlist, or one holding an allow-all entry, is refused outright,
/// whatever `inject_on` holds: an agent session never runs on an allow-all or
/// deny-all-by-accident filter (A-WR-01, R2-A-WR-01). The proxy mirrors this
/// rule in `nono_proxy::session_route::validate_session_allowlist` (called by
/// `start_with_session_routes`, which also forces a strict filter); both use
/// `nono::net_filter::allow_entry_is_allow_all`.
///
/// The gateway is checked like every other service when it is in
/// `inject_on`: `session_routes` then registers an injecting `/svc/gateway`
/// route, whose upstream leg is subject to the same filter (B-IN-03). When
/// the gateway is NOT in `inject_on` it is only the key-exchange endpoint,
/// contacted by the supervisor's own client and never through the proxy, so
/// it needs no allowlist entry.
///
/// # Errors
///
/// `NonoError::ConfigParse` when the allowlist is empty, an allowlist entry
/// is malformed, or an injection FQDN is not allowed.
#[cfg(windows)]
pub fn validate_inject_allowlist(agent: &ValidatedAgent, allowed_hosts: &[String]) -> Result<()> {
    if allowed_hosts.is_empty() {
        return Err(refuse(
            "agent sessions require a non-empty network allowlist; refusing to inject a key",
        ));
    }
    for entry in allowed_hosts {
        // Same classifier as the proxy mirror; a malformed entry propagates as
        // an error (fail closed), never as "not allow-all".
        if nono::net_filter::allow_entry_is_allow_all(entry)? {
            return Err(refuse(
                "agent sessions refuse an allow-all allowlist entry ('*'); \
                 list the hosts the agent may reach; refusing to inject a key",
            ));
        }
    }
    let filter = HostFilter::try_new_strict(allowed_hosts)?;
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for svc in &agent.inject_on {
        let Some(fqdn) = agent.services.get(svc) else {
            return Err(refuse(format!(
                "no services entry for injection service '{}'",
                svc.as_str()
            )));
        };
        if !seen.insert(fqdn.as_str()) {
            continue;
        }
        if let Some(verdict) = filter.check_name(fqdn, None) {
            debug_assert!(!matches!(verdict, FilterResult::Allow));
            return Err(refuse(format!(
                "agent.services.{} ({fqdn}) is not on the network allowlist; refusing to inject a key",
                svc.as_str()
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn cfg() -> AgentConfig {
        AgentConfig {
            agent_id: "liam".into(),
            purpose_source: "launch_arg".into(),
            key_ttl_seconds: 3600,
            inject_on: vec!["gateway".into(), "hometown".into()],
            services: BTreeMap::from([
                ("gateway".to_string(), "gateway.example.com".to_string()),
                ("hometown".to_string(), "hometown.example.com".to_string()),
            ]),
            user_key: "env://NONO_USER_KEY".into(),
            profile_version: 1,
        }
    }

    #[test]
    fn agent_profile_platform_check_matrix() {
        assert!(agent_platform_check(true, true).is_ok());
        assert!(agent_platform_check(true, false).is_ok());
        assert!(agent_platform_check(false, false).is_ok());
        let e = agent_platform_check(false, true).map(|_| ()).unwrap_err();
        assert!(e
            .to_string()
            .contains("agent sessions are Windows-only in this release"));
    }

    #[test]
    fn agent_profile_launch_ordinary_run_is_none() {
        assert!(matches!(
            resolve_agent_launch(true, None, None, false),
            Ok(None)
        ));
        assert!(matches!(
            resolve_agent_launch(false, None, None, true),
            Ok(None)
        ));
    }

    #[test]
    fn agent_profile_launch_valid_request() {
        let c = cfg();
        let r = resolve_agent_launch(true, Some(&c), Some("servicing"), false);
        match r {
            Ok(Some(req)) => assert_eq!(req.purpose, PurposeId::Servicing),
            other => panic!("expected request, got {other:?}"),
        }
    }

    #[test]
    fn agent_profile_launch_missing_purpose_refused() {
        let c = cfg();
        let e = resolve_agent_launch(true, Some(&c), None, false)
            .unwrap_err()
            .to_string();
        assert!(e.contains("requires --purpose"), "{e}");
        assert!(e.contains("servicing"), "{e}");
    }

    #[test]
    fn agent_profile_launch_purpose_without_agent_refused() {
        let e = resolve_agent_launch(true, None, Some("servicing"), false)
            .unwrap_err()
            .to_string();
        assert!(e.contains("--purpose requires an agent profile"), "{e}");
    }

    #[test]
    fn agent_profile_launch_unknown_purpose_spellings_refused() {
        let c = cfg();
        for bad in [
            "foo",
            "Servicing",
            "SERVICING",
            "",
            " servicing",
            "servicing ",
            "compliance_review",
        ] {
            let e = resolve_agent_launch(true, Some(&c), Some(bad), false)
                .unwrap_err()
                .to_string();
            assert!(e.contains("valid purposes"), "{bad:?}: {e}");
        }
    }

    #[test]
    fn agent_profile_launch_detached_refused() {
        let c = cfg();
        let e = resolve_agent_launch(true, Some(&c), Some("servicing"), true)
            .unwrap_err()
            .to_string();
        assert!(e.contains("--detached"), "{e}");
    }

    #[test]
    fn agent_profile_launch_non_windows_refused_first() {
        let c = cfg();
        for (agent, purpose) in [
            (Some(&c), Some("servicing")),
            (Some(&c), None),
            (None, Some("servicing")),
        ] {
            let e = resolve_agent_launch(false, agent, purpose, false)
                .unwrap_err()
                .to_string();
            assert!(e.contains("Windows-only in this release"), "{e}");
        }
    }

    fn err_text(r: Result<ValidatedAgent>) -> String {
        match r {
            Ok(_) => "UNEXPECTED OK".to_string(),
            Err(e) => e.to_string(),
        }
    }

    #[test]
    fn agent_profile_valid_block_validates() {
        let v = validate_agent_config(&cfg()).expect("valid");
        assert_eq!(v.agent_id, AgentId::Liam);
        assert_eq!(v.inject_on, vec![ServiceId::Gateway, ServiceId::Hometown]);
        assert_eq!(v.gateway_fqdn, "gateway.example.com");
        assert_eq!(v.ttl, Duration::from_secs(3600));
        assert_eq!(v.profile_version, 1);
    }

    #[test]
    fn agent_profile_refuses_unknown_agent_id() {
        let mut c = cfg();
        c.agent_id = "mallory".into();
        assert!(err_text(validate_agent_config(&c)).contains("agent.agent_id"));
        c.agent_id = "Liam".into();
        assert!(err_text(validate_agent_config(&c)).contains("agent.agent_id"));
        c.agent_id = String::new();
        assert!(err_text(validate_agent_config(&c)).contains("agent.agent_id"));
    }

    #[test]
    fn agent_profile_refuses_non_launch_arg_purpose_source() {
        let mut c = cfg();
        for s in ["env", "profile", "", "LAUNCH_ARG"] {
            c.purpose_source = s.into();
            assert!(
                err_text(validate_agent_config(&c)).contains("agent.purpose_source"),
                "{s:?}"
            );
        }
    }

    #[test]
    fn agent_profile_refuses_ttl_zero_and_above_cap() {
        let mut c = cfg();
        c.key_ttl_seconds = 0;
        assert!(err_text(validate_agent_config(&c)).contains("agent.key_ttl_seconds"));
        c.key_ttl_seconds = 86_401;
        assert!(err_text(validate_agent_config(&c)).contains("agent.key_ttl_seconds"));
        c.key_ttl_seconds = u64::MAX;
        assert!(err_text(validate_agent_config(&c)).contains("agent.key_ttl_seconds"));
        c.key_ttl_seconds = 1;
        assert!(validate_agent_config(&c).is_ok());
        c.key_ttl_seconds = 86_400;
        assert!(validate_agent_config(&c).is_ok());
    }

    #[test]
    fn agent_profile_refuses_empty_inject_on() {
        let mut c = cfg();
        c.inject_on.clear();
        assert!(err_text(validate_agent_config(&c)).contains("agent.inject_on"));
    }

    #[test]
    fn agent_profile_refuses_unknown_inject_service() {
        let mut c = cfg();
        c.inject_on = vec!["gateway".into(), "evil".into()];
        assert!(err_text(validate_agent_config(&c)).contains("agent.inject_on"));
        c.inject_on = vec!["Gateway".into()];
        assert!(err_text(validate_agent_config(&c)).contains("agent.inject_on"));
    }

    #[test]
    fn agent_profile_refuses_named_service_without_entry() {
        let mut c = cfg();
        c.inject_on = vec!["gateway".into(), "olive".into()];
        let e = err_text(validate_agent_config(&c));
        assert!(e.contains("agent.inject_on") && e.contains("olive"), "{e}");
    }

    #[test]
    fn agent_profile_refuses_missing_gateway_entry() {
        let mut c = cfg();
        c.services.remove("gateway");
        c.inject_on = vec!["hometown".into()];
        assert!(err_text(validate_agent_config(&c)).contains("agent.services.gateway"));
    }

    #[test]
    fn agent_profile_gateway_required_even_when_not_injected() {
        let mut c = cfg();
        c.inject_on = vec!["hometown".into()];
        assert!(validate_agent_config(&c).is_ok());
        c.services.remove("gateway");
        assert!(validate_agent_config(&c).is_err());
    }

    #[test]
    fn agent_profile_refuses_unknown_services_key() {
        let mut c = cfg();
        c.services.insert("evil".into(), "evil.example.com".into());
        assert!(err_text(validate_agent_config(&c)).contains("agent.services"));
    }

    #[test]
    fn agent_profile_refuses_empty_user_key() {
        let mut c = cfg();
        c.user_key = String::new();
        assert!(err_text(validate_agent_config(&c)).contains("agent.user_key"));
        c.user_key = "   ".into();
        assert!(err_text(validate_agent_config(&c)).contains("agent.user_key"));
    }

    /// Plan 21 (B-WR-06): the pinned scheme set is the measured one.
    #[test]
    fn agent_user_key_schemes_pinned_to_measurement() {
        // agent_user_key_keyring_live, 2026-10-23: the WriteRestricted child
        // read the Credential Manager entry (credread=ok), so keyring:// is
        // excluded and only env:// remains.
        assert_eq!(AGENT_USER_KEY_SCHEMES, &["env://"]);
        assert!(!AGENT_USER_KEY_SCHEMES.contains(&"keyring://"));
    }

    /// Plan 21 (B-WR-06): only well-formed URIs in the allowed schemes pass,
    /// and every refusal is one fixed message that never shows the value.
    #[test]
    fn agent_user_key_scheme_allowlist() {
        let with_key = |k: &str| {
            let mut c = cfg();
            c.user_key = k.to_string();
            validate_agent_config(&c)
        };
        assert!(with_key("env://NONO_USER_KEY").is_ok());
        assert!(with_key("env://_X1").is_ok());
        assert_eq!(AGENT_USER_KEY_SCHEMES, &["env://"]);
        assert!(with_key("keyring://nono/user-key").is_err());

        let fixed = user_key_refusal().to_string();
        assert!(fixed.contains("agent.user_key") && fixed.contains("the value is not shown"));
        let refused = vec![
            "nono-user-key",
            "sk-live-PASTED-KEY-1234567890",
            "file:///C:/k",
            "op://v/i/f",
            "bw://x",
            "apple-password://s/a",
            "cmd://x",
            "KEYRING://nono/user-key",
            "ENV://NONO_USER_KEY",
            " env://NONO_USER_KEY",
            "env://",
            "env://1BAD",
            "env://BAD-NAME",
            "env://BAD NAME",
            "env://LD_PRELOAD",
            "keyring://",
            "keyring://nono",
            "keyring://nono/a/b",
            "keyring://nono/user-key",
            "",
            "   ",
        ];
        for bad in refused {
            let e = with_key(bad).map(|_| ()).unwrap_err().to_string();
            assert_eq!(e, fixed, "{bad:?}: every refusal has one shape");
            let body = bad.split_once("://").map_or(bad, |(_, rest)| rest).trim();
            if !body.is_empty() {
                assert!(!e.contains(body), "{bad:?}: the value is echoed: {e}");
            }
        }
        // The scheme helper reports only the scheme.
        assert_eq!(user_key_scheme("env://SECRET_NAME"), Some("env://"));
        assert_eq!(user_key_scheme("keyring://nono/user-key"), None);
        assert_eq!(user_key_scheme("nono-user-key"), None);
    }

    /// R2-B-IN-01: every listed scheme must have a body rule. Add a sample here
    /// when re-admitting a scheme; a scheme without one fails this test instead
    /// of silently refusing every user key.
    #[test]
    fn agent_user_key_every_scheme_has_body_rule() {
        let sample = |scheme: &str| match scheme {
            "env://" => Some("env://NONO_USER_KEY"),
            _ => None,
        };
        for scheme in AGENT_USER_KEY_SCHEMES {
            let uri = sample(scheme).unwrap_or_else(|| {
                panic!("scheme {scheme} has no sample; add a body rule + sample")
            });
            let mut c = cfg();
            c.user_key = uri.to_string();
            assert!(
                validate_agent_config(&c).is_ok(),
                "scheme {scheme} is listed but its well-formed sample is refused"
            );
        }
    }

    #[test]
    fn agent_profile_fqdn_spelling_class_normalizes_to_one_form() {
        for raw in [
            " Hometown.Example.COM.",
            "hometown.example.com",
            "HOMETOWN.EXAMPLE.COM",
            "hometown.example.com.",
        ] {
            let mut c = cfg();
            c.services.insert("hometown".into(), raw.into());
            let v = validate_agent_config(&c).expect(raw);
            assert_eq!(
                v.services.get(&ServiceId::Hometown).map(String::as_str),
                Some("hometown.example.com"),
                "{raw:?}"
            );
        }
    }

    #[test]
    fn agent_profile_fqdn_refuses_non_plain_domains() {
        for raw in [
            "",
            "   ",
            "10.0.0.5",
            "169.254.169.254",
            "0xa9fea9fe",
            "[::1]",
            "hometown.example.com:443",
            "https://hometown.example.com",
            "hometown.example.com/path",
            "hometown..example.com",
            ".hometown.example.com",
            "*.example.com",
            "host name.example.com",
        ] {
            let mut c = cfg();
            c.services.insert("hometown".into(), raw.into());
            let e = err_text(validate_agent_config(&c));
            assert!(e.contains("agent.services.hometown"), "{raw:?}: {e}");
        }
    }

    #[test]
    fn agent_profile_inject_on_deduplicates_preserving_order() {
        let mut c = cfg();
        c.inject_on = vec![
            "hometown".into(),
            "gateway".into(),
            "hometown".into(),
            "gateway".into(),
        ];
        let v = validate_agent_config(&c).expect("valid");
        assert_eq!(v.inject_on, vec![ServiceId::Hometown, ServiceId::Gateway]);
    }

    fn validated() -> ValidatedAgent {
        validate_agent_config(&cfg()).expect("valid")
    }

    #[test]
    #[cfg(windows)]
    fn agent_profile_allowlist_exact_entry_allows() {
        // validated() injects on gateway AND hometown, so both are listed.
        let allowed = vec![
            "hometown.example.com".to_string(),
            "gateway.example.com".to_string(),
        ];
        assert!(validate_inject_allowlist(&validated(), &allowed).is_ok());
    }

    #[test]
    #[cfg(windows)]
    fn agent_profile_allowlist_wildcard_entry_allows() {
        let allowed = vec!["*.example.com".to_string()];
        assert!(validate_inject_allowlist(&validated(), &allowed).is_ok());
    }

    #[test]
    #[cfg(windows)]
    fn agent_profile_allowlist_entry_spelling_class_allows() {
        for entry in [
            "Hometown.Example.COM",
            "hometown.example.com.",
            "HOMETOWN.EXAMPLE.COM.",
        ] {
            let allowed = vec![entry.to_string(), "gateway.example.com".to_string()];
            assert!(
                validate_inject_allowlist(&validated(), &allowed).is_ok(),
                "{entry:?}"
            );
        }
    }

    #[test]
    #[cfg(windows)]
    fn agent_profile_allowlist_missing_host_refused() {
        let allowed = vec![
            "other.example.com".to_string(),
            "gateway.example.com".to_string(),
        ];
        let e = validate_inject_allowlist(&validated(), &allowed)
            .expect_err("must refuse")
            .to_string();
        assert!(e.contains("agent.services.hometown"), "{e}");
    }

    #[test]
    #[cfg(windows)]
    fn agent_profile_allowlist_lookalike_and_empty_refused() {
        // `contains`/suffix-string matching would accept these.
        for entry in [
            "evilhometown.example.com",
            "hometown.example.com.evil.net",
            "*.example.org",
        ] {
            // The gateway is listed, so the refusal can only be hometown's.
            let allowed = vec![entry.to_string(), "gateway.example.com".to_string()];
            let e = validate_inject_allowlist(&validated(), &allowed)
                .expect_err(entry)
                .to_string();
            assert!(e.contains("agent.services.hometown"), "{entry:?}: {e}");
        }
        assert!(validate_inject_allowlist(&validated(), &[]).is_err());
    }

    #[test]
    #[cfg(windows)]
    fn agent_profile_allowlist_wildcard_does_not_match_apex() {
        let mut c = cfg();
        c.services.insert("hometown".into(), "example.com".into());
        let v = validate_agent_config(&c).expect("valid");
        let allowed = vec!["*.example.com".to_string()];
        assert!(validate_inject_allowlist(&v, &allowed).is_err());
    }

    #[test]
    #[cfg(windows)]
    fn agent_profile_allowlist_gateway_in_inject_on_checked() {
        // Gateway is in inject_on but NOT on the allowlist; hometown is.
        // B-IN-03: the gateway is an injection route here, so it is checked.
        let allowed = vec!["hometown.example.com".to_string()];
        let e = validate_inject_allowlist(&validated(), &allowed)
            .expect_err("gateway in inject_on must be allowlisted")
            .to_string();
        assert!(e.contains("agent.services.gateway"), "{e}");
        let both = vec![
            "hometown.example.com".to_string(),
            "gateway.example.com".to_string(),
        ];
        assert!(validate_inject_allowlist(&validated(), &both).is_ok());
    }

    #[test]
    #[cfg(windows)]
    fn agent_profile_allowlist_gateway_only_empty_refused() {
        let mut c = cfg();
        c.inject_on = vec!["gateway".into()];
        let v = validate_agent_config(&c).expect("valid");
        let e = validate_inject_allowlist(&v, &[])
            .expect_err("empty allowlist must refuse")
            .to_string();
        assert!(e.contains("non-empty network allowlist"), "{e}");
        // Non-vacuity: the same profile with its gateway listed is accepted.
        assert!(validate_inject_allowlist(&v, &["gateway.example.com".to_string()]).is_ok());
    }

    #[test]
    #[cfg(windows)]
    fn agent_profile_allowlist_gateway_not_in_inject_on_unchecked() {
        // Gateway is only the exchange endpoint here (supervisor's own
        // client, never through the proxy): no allowlist entry needed.
        let mut c = cfg();
        c.inject_on = vec!["hometown".into()];
        let v = validate_agent_config(&c).expect("valid");
        let allowed = vec!["hometown.example.com".to_string()];
        assert!(validate_inject_allowlist(&v, &allowed).is_ok());
        // But an empty allowlist is still refused for this shape.
        assert!(validate_inject_allowlist(&v, &[]).is_err());
    }

    /// R2-A-WR-01: one table drives BOTH mirrors, so a one-sided relaxation
    /// fails a named row.
    #[test]
    #[cfg(windows)]
    fn agent_allow_all_mirrors_agree() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<String>>();
        let table: Vec<(&str, Vec<String>, bool)> = vec![
            ("star", s(&["*"]), true),
            ("star_first", s(&["*", "x.example"]), true),
            (
                "star_last",
                s(&["hometown.example.com", "gateway.example.com", "*"]),
                true,
            ),
            ("empty", s(&[]), true),
            ("malformed_port", s(&["hometown.example.com:443"]), true),
            ("malformed_wildcard", s(&["*evil.com"]), true),
            ("malformed_empty_entry", s(&[""]), true),
            (
                "valid_covering_all",
                s(&["hometown.example.com", "gateway.example.com"]),
                false,
            ),
            (
                "valid_wildcard_zone",
                s(&["*.example.com", "gateway.example.com"]),
                false,
            ),
        ];
        let agent = validated();
        for (name, entries, refused) in &table {
            let cli = validate_inject_allowlist(&agent, entries).is_err();
            let proxy = nono_proxy::session_route::validate_session_allowlist(entries).is_err();
            assert_eq!(cli, *refused, "CLI mirror, row {name}");
            assert_eq!(proxy, *refused, "proxy mirror, row {name}");
        }
    }

    #[test]
    #[cfg(windows)]
    fn agent_profile_allowlist_malformed_entry_refused() {
        let allowed = vec!["hometown.example.com:443".to_string()];
        assert!(validate_inject_allowlist(&validated(), &allowed).is_err());
    }

    #[test]
    fn agent_profile_launch_request_accepts_vocabulary_purpose() {
        for p in PurposeId::ALL {
            let r = AgentLaunchRequest::new(validated(), p.as_str()).expect("ok");
            assert_eq!(r.purpose, *p);
        }
    }

    #[test]
    fn agent_profile_launch_request_refuses_bad_purpose() {
        for p in [
            "",
            "Servicing",
            "SERVICING",
            "unknown",
            " servicing",
            "servicing ",
        ] {
            assert!(AgentLaunchRequest::new(validated(), p).is_err(), "{p:?}");
        }
    }

    // ---- profile loading / schema / merge ----

    use crate::profile::Profile;

    const VALID_JSON: &str = r#"{
        "meta": {"name": "agent-test"},
        "agent": {
            "agent_id": "liam",
            "purpose_source": "launch_arg",
            "key_ttl_seconds": 3600,
            "inject_on": ["gateway", "hometown"],
            "services": {"gateway": "gateway.example.com", "hometown": "hometown.example.com"},
            "user_key": "env://NONO_USER_KEY",
            "profile_version": 1
        }
    }"#;

    fn schema_validate(json: &str) -> bool {
        let schema: serde_json::Value =
            serde_json::from_str(crate::config::embedded::embedded_profile_schema())
                .expect("schema parses");
        let instance: serde_json::Value = serde_json::from_str(json).expect("instance parses");
        jsonschema::validator_for(&schema)
            .expect("schema compiles")
            .is_valid(&instance)
    }

    #[test]
    fn agent_profile_loads_and_round_trips() {
        let p: Profile = serde_json::from_str(VALID_JSON).expect("loads");
        let a = p.agent.as_ref().expect("agent present");
        assert_eq!(a.agent_id, "liam");
        assert_eq!(a.profile_version, 1);
        assert_eq!(p.meta.name, "agent-test");
        let again = serde_json::to_string(&p).expect("serializes");
        let p2: Profile = serde_json::from_str(&again).expect("reloads");
        assert_eq!(p.agent, p2.agent);
    }

    #[test]
    fn agent_profile_absent_is_none() {
        let p: Profile = serde_json::from_str(r#"{"meta": {"name": "plain"}}"#).expect("loads");
        assert!(p.agent.is_none());
        let s = serde_json::to_string(&p).expect("serializes");
        assert!(!s.contains("\"agent\""));
    }

    #[test]
    fn agent_profile_unknown_key_rejected_by_deserialize() {
        let json = VALID_JSON.replace(
            "\"profile_version\": 1",
            "\"profile_version\": 1, \"extra\": true",
        );
        assert!(serde_json::from_str::<Profile>(&json).is_err());
    }

    #[test]
    fn agent_profile_unknown_key_rejected_by_schema() {
        assert!(schema_validate(VALID_JSON), "valid block must pass schema");
        let json = VALID_JSON.replace(
            "\"profile_version\": 1",
            "\"profile_version\": 1, \"extra\": true",
        );
        assert!(!schema_validate(&json));
    }

    #[test]
    fn agent_profile_schema_rejects_bad_enum_and_ttl() {
        assert!(!schema_validate(&VALID_JSON.replace("launch_arg", "env")));
        assert!(!schema_validate(
            &VALID_JSON.replace("\"hometown\"]", "\"evil\"]")
        ));
        assert!(!schema_validate(&VALID_JSON.replace("3600", "0")));
        assert!(!schema_validate(&VALID_JSON.replace("3600", "86401")));
    }

    #[test]
    fn agent_profile_child_agent_block_wins_whole() {
        // merge_profiles is exercised through resolve_extends with no bases:
        // use the platform-override merge path via direct struct merge instead.
        let child: Profile = serde_json::from_str(VALID_JSON).expect("loads");
        let merged = crate::profile::merge_profiles(Profile::default(), child.clone());
        assert_eq!(merged.agent, child.agent);
        let merged = crate::profile::merge_profiles(Profile::default(), Profile::default());
        assert!(merged.agent.is_none());
    }

    #[test]
    fn agent_profile_base_with_agent_block_is_error() {
        let base: Profile = serde_json::from_str(VALID_JSON).expect("loads");
        let e = crate::profile::reject_agent_in_base("base-with-agent", &base)
            .expect_err("must refuse")
            .to_string();
        assert!(e.contains("agent"), "{e}");
        let plain = Profile::default();
        assert!(crate::profile::reject_agent_in_base("plain", &plain).is_ok());
    }

    /// The env rows of the detached-shape matrix: `None` means the variable
    /// is absent for the call.
    const DETACHED_ENV_ROWS: [Option<&str>; 4] = [None, Some("1"), Some("0"), Some("")];

    /// Run `f` with `NONO_DETACHED_LAUNCH` set to `value` (or removed) for the
    /// single call under test, restoring it afterwards (CLAUDE.md env rule).
    fn with_detached_env<T>(value: Option<&str>, f: impl FnOnce() -> T) -> T {
        let _lock = crate::test_env::lock_env();
        let guard = crate::test_env::EnvVarGuard::set_all(&[(
            "NONO_DETACHED_LAUNCH",
            value.unwrap_or("placeholder-removed-below"),
        )]);
        if value.is_none() {
            guard.remove("NONO_DETACHED_LAUNCH");
        }
        f()
    }

    /// Phase 126.1 plan 18 (B-CR-01): every detached shape refuses an agent
    /// launch; none present accepts; a non-agent launch is never refused.
    #[test]
    fn agent_detached_shape_matrix() {
        let c = cfg();
        let decide = |flag: bool, internal: bool, env: Option<&str>| {
            with_detached_env(env, || {
                (
                    resolve_agent_launch(
                        true,
                        Some(&c),
                        Some("servicing"),
                        agent_detached_shape(flag, internal),
                    )
                    .map(|r| r.is_some()),
                    resolve_agent_launch(true, None, None, agent_detached_shape(flag, internal))
                        .map(|r| r.is_some()),
                )
            })
        };
        for flag in [false, true] {
            for internal in [false, true] {
                for env in DETACHED_ENV_ROWS {
                    let (agent, plain) = decide(flag, internal, env);
                    let shaped = flag || internal || env.is_some();
                    if shaped {
                        let e = agent.map(|_| ()).unwrap_err().to_string();
                        assert!(
                            e.contains("detached supervisor") && e.contains("NONO_DETACHED_LAUNCH"),
                            "flag={flag} internal={internal} env={env:?}: {e}"
                        );
                    } else {
                        assert!(agent.unwrap(), "no detached shape must accept");
                    }
                    assert!(
                        !plain.unwrap(),
                        "a non-agent launch is never refused for the detached shape \
                         (flag={flag} internal={internal} env={env:?})"
                    );
                }
            }
        }
    }

    /// Phase 126.1 plan 18: both `nono run` resolution sites call
    /// `resolve_run_agent_launch` (never `resolve_agent_launch` directly), and
    /// that function's verdict is exactly `resolve_agent_launch` over the
    /// shared `agent_detached_shape` predicate for every input.
    #[test]
    fn agent_detached_both_call_sites_same_predicate() {
        let wrapper = concat!("resolve_run_agent_launch", "(");
        let direct = concat!("resolve_agent_launch", "(");
        for (label, src) in [
            ("launch_runtime.rs", include_str!("../launch_runtime.rs")),
            ("command_runtime.rs", include_str!("../command_runtime.rs")),
        ] {
            let scan = crate::cfg_test_regions::scan_production(src);
            scan.assert_split_is_correct(label);
            let wrapper_calls = scan
                .lines
                .iter()
                .filter(|(_, l)| l.contains(wrapper))
                .count();
            let direct_calls = scan
                .lines
                .iter()
                .filter(|(_, l)| l.contains(direct) && !l.contains(wrapper))
                .count();
            assert_eq!(
                wrapper_calls, 1,
                "{label}: one resolve_run_agent_launch call"
            );
            assert_eq!(
                direct_calls, 0,
                "{label}: no direct resolve_agent_launch call"
            );
        }

        let c = cfg();
        for flag in [false, true] {
            for internal in [false, true] {
                for env in DETACHED_ENV_ROWS {
                    let (run_site, rule) = with_detached_env(env, || {
                        (
                            resolve_run_agent_launch(Some(&c), Some("servicing"), flag, internal)
                                .is_ok(),
                            resolve_agent_launch(
                                cfg!(windows),
                                Some(&c),
                                Some("servicing"),
                                agent_detached_shape(flag, internal),
                            )
                            .is_ok(),
                        )
                    });
                    assert_eq!(
                        run_site, rule,
                        "flag={flag} internal={internal} env={env:?}"
                    );
                }
            }
        }
    }

    // ---- plan 27: user-key reference reuse (R2-B-CR-03, reference half) ----

    const UK: &str = "env://NONO_USER_KEY";

    #[test]
    fn agent_user_key_reuse_classifier() {
        for (reference, want) in [
            ("env://NONO_USER_KEY", true),
            ("env://nono_user_key", true),
            ("env://Nono_User_Key", true),
            (" env://NONO_USER_KEY ", true),
            ("ENV://NONO_USER_KEY", true),
            ("env://NONO_USER_KEY=TOOL_TOKEN", true),
            ("env://NONO_USER_KEY_2", false),
            ("env://OTHER", false),
            ("env://", false),
            ("keyring://nono/NONO_USER_KEY", false),
            ("file:///C:/NONO_USER_KEY", false),
            // A bare reference is a keyring account: `load_single_secret`
            // (keystore.rs) never reads the environment, so it is not a match.
            ("NONO_USER_KEY", false),
            ("", false),
        ] {
            assert_eq!(
                credential_ref_reads_user_key(reference, UK),
                want,
                "reference {reference:?}"
            );
        }
        // A user key that is not an env reference matches nothing.
        assert!(!credential_ref_reads_user_key(UK, "keyring://x"));
    }

    fn reuse_agent() -> ValidatedAgent {
        let mut a = validated();
        a.user_key = UK.to_string();
        a
    }

    /// A profile JSON with `body` spliced into the top level next to a valid
    /// agent block.
    fn profile_with(body: &str) -> Profile {
        let json = format!(
            r#"{{
            "meta": {{"name": "agent-test"}},
            "agent": {{
                "agent_id": "liam", "purpose_source": "launch_arg",
                "key_ttl_seconds": 3600, "inject_on": ["gateway"],
                "services": {{"gateway": "gateway.example.com"}},
                "user_key": "env://NONO_USER_KEY", "profile_version": 1
            }}{body}
        }}"#
        );
        serde_json::from_str(&json).expect("profile parses")
    }

    fn reuse_err(profile: &Profile, args: &crate::cli::SandboxArgs, audit: Option<&str>) -> String {
        match refuse_user_key_reuse(&reuse_agent(), Some(profile), args, audit) {
            Ok(()) => String::new(),
            Err(e) => e.to_string(),
        }
    }

    #[test]
    fn agent_user_key_reuse_profile_walk() {
        let args = crate::cli::SandboxArgs::default();
        let cases: [(&str, &str); 6] = [
            (
                r#","env_credentials": {"env://nono_user_key": "TOOL_TOKEN"}"#,
                "env_credentials.<key>",
            ),
            (
                r#","network": {"custom_credentials": {"tool": {"upstream": "https://x.example.com", "credential_key": "env://NONO_USER_KEY"}}}"#,
                "network.custom_credentials.tool.credential_key",
            ),
            (
                r#","network": {"custom_credentials": {"tool": {"upstream": "https://x.example.com", "env_var": "env://Nono_User_Key"}}}"#,
                "network.custom_credentials.tool.env_var",
            ),
            (
                r#","network": {"custom_credentials": {"tool": {"upstream": "https://x.example.com", "auth": {"token_url": "https://x.example.com/t", "client_id": "a", "client_secret": "env://NONO_USER_KEY"}}}}"#,
                "network.custom_credentials.tool.auth.client_secret",
            ),
            (
                r#","network": {"credentials": ["env://NONO_USER_KEY"]}"#,
                "network.credentials[0]",
            ),
            (
                // A reference in a map VALUE position is covered too.
                r#","env_credentials": {"keyring_account": "env://NONO_USER_KEY"}"#,
                "env_credentials.keyring_account",
            ),
        ];
        for (body, path) in cases {
            let profile = profile_with(body);
            let msg = reuse_err(&profile, &args, None);
            assert!(msg.contains(path), "{path}: got {msg:?}");
            assert!(
                !msg.contains("NONO_USER_KEY") && !msg.to_lowercase().contains("nono_user_key"),
                "message must not echo the reference: {msg:?}"
            );
        }
    }

    #[test]
    fn agent_user_key_reuse_cli_flags() {
        let profile = profile_with("");
        let mut args = crate::cli::SandboxArgs::default();
        assert_eq!(reuse_err(&profile, &args, None), "");

        args.env_credential_map = vec!["env://NONO_USER_KEY".into(), "TOOL_TOKEN".into()];
        assert!(reuse_err(&profile, &args, None).contains("--env-credential-map"));

        // The destination of a pair is a variable name, not a reference.
        args.env_credential_map = vec!["env://OTHER".into(), "NONO_USER_KEY".into()];
        assert_eq!(reuse_err(&profile, &args, None), "");

        args.env_credential_map.clear();
        args.env_credential = Some("env://OTHER,env://nono_user_key".into());
        assert!(reuse_err(&profile, &args, None).contains("--env-credential"));

        args.env_credential = None;
        assert!(
            reuse_err(&profile, &args, Some("env://NONO_USER_KEY")).contains("--audit-sign-key")
        );
        assert_eq!(reuse_err(&profile, &args, Some("env://OTHER")), "");
    }

    #[test]
    fn agent_user_key_reuse_controls() {
        let args = crate::cli::SandboxArgs::default();
        let profile = profile_with(
            r#","env_credentials": {"env://OTHER_TOKEN": "TOOL_TOKEN"},
               "network": {"credentials": ["env://OTHER_TOKEN"],
                 "custom_credentials": {"tool": {"upstream": "https://x.example.com", "credential_key": "env://OTHER_TOKEN"}}}"#,
        );
        assert_eq!(reuse_err(&profile, &args, None), "");
        // The agent block's own user_key is the one allowed reference.
        assert_eq!(reuse_err(&profile_with(""), &args, None), "");
        // A missing profile is refused (fail closed).
        assert!(refuse_user_key_reuse(&reuse_agent(), None, &args, None).is_err());
    }

    /// Production-region lines of a source text, with their indexes.
    fn production_lines(src: &str, label: &str) -> Vec<(usize, String)> {
        let scan = crate::cfg_test_regions::scan_production(src);
        scan.assert_split_is_correct(label);
        scan.lines
    }

    #[test]
    fn agent_user_key_reuse_both_sites() {
        let call = concat!("refuse_user_key_reuse", "(");
        let resolve = concat!("resolve_run_agent_launch", "(");
        let later = [
            concat!("mint_agent_session", "("),
            concat!("prepare_agent_launch", "("),
            concat!("prepare_proxy_launch_options", "("),
            concat!("start_proxy", "("),
        ];
        for (label, src) in [
            ("launch_runtime.rs", include_str!("../launch_runtime.rs")),
            ("command_runtime.rs", include_str!("../command_runtime.rs")),
        ] {
            let lines = production_lines(src, label);
            let calls: Vec<usize> = lines
                .iter()
                .filter(|(_, l)| l.contains(call))
                .map(|(i, _)| *i)
                .collect();
            assert_eq!(calls.len(), 1, "{label}: exactly one {call}");
            let resolve_at = lines
                .iter()
                .find(|(_, l)| l.contains(resolve))
                .map(|(i, _)| *i)
                .unwrap_or(usize::MAX);
            assert!(calls[0] > resolve_at, "{label}: call after {resolve}");
            let first_later = lines
                .iter()
                .filter(|(i, l)| *i > resolve_at && later.iter().any(|t| l.contains(t)))
                .map(|(i, _)| *i)
                .min();
            if let Some(first_later) = first_later {
                assert!(
                    calls[0] < first_later,
                    "{label}: the refusal must precede mint / proxy start"
                );
            }
        }
    }

    /// R2-B-CR-03 ordering note (plan 28). `prepare_sandbox` loads
    /// `env_credentials` before the reference refusal can run (the refusal
    /// needs the loaded profile). DECISION: keep the order and guarantee the
    /// loaded values are zeroized and dropped on refusal, rather than moving
    /// the refusal ahead of the load. This test pins the three facts that make
    /// that sound: the value type zeroizes on drop, the container is the owned
    /// `PreparedSandbox.secrets`, and both refusal call sites propagate with
    /// `?` so `prepared` is dropped (and with it every secret) on refusal.
    #[test]
    fn agent_user_key_value_loaded_secrets_zeroized_on_refusal() {
        fn takes_zeroizing(_: &zeroize::Zeroizing<String>) {}
        let secret = nono::LoadedSecret {
            env_var: "X".to_string(),
            value: zeroize::Zeroizing::new("throwaway".to_string()),
        };
        takes_zeroizing(&secret.value);

        let prep = include_str!("../sandbox_prepare.rs");
        assert!(
            prep.contains(concat!("pub(crate) secrets: Vec<nono::", "LoadedSecret>")),
            "PreparedSandbox.secrets must stay an owned Vec<LoadedSecret>"
        );

        let call = concat!("refuse_user_key_reuse", "(");
        for (label, src) in [
            ("launch_runtime.rs", include_str!("../launch_runtime.rs")),
            ("command_runtime.rs", include_str!("../command_runtime.rs")),
        ] {
            let lines = production_lines(src, label);
            let at = lines
                .iter()
                .position(|(_, l)| l.contains(call))
                .unwrap_or(usize::MAX);
            assert!(at != usize::MAX, "{label}: refusal call present");
            let propagates = lines[at..lines.len().min(at + 8)]
                .iter()
                .any(|(_, l)| l.trim() == ")?;");
            assert!(propagates, "{label}: the refusal must propagate with `?`");
        }
    }

    /// Every production caller of a secret loader, with the half of
    /// `refuse_user_key_reuse` (or the reason) that covers it. A new caller
    /// fails `agent_user_key_reuse_loader_discovery` until it is reviewed here.
    const REVIEWED_LOADERS: &[(&str, usize, &str)] = &[
        (
            "nono-cli/src/credential_runtime.rs",
            1,
            "env credentials: profile env_credentials keys + --env-credential[-map] (profile walk + CLI half)",
        ),
        (
            "nono-cli/src/exec_strategy_windows/agent_session.rs",
            1,
            "the user key itself (agent-key exchange): the one allowed reader",
        ),
        (
            "nono-cli/src/audit_attestation.rs",
            1,
            "--audit-sign-key reference (CLI half; supervisor-only consumer)",
        ),
        (
            "nono-proxy/src/credential.rs",
            2,
            "route credential_key (profile walk covers custom_credentials/network.credentials); second is a diagnostic probe",
        ),
        (
            "nono-cli/src/trust_cmd.rs",
            6,
            "nono trust subcommands: trust key files by path, never a session credential",
        ),
        (
            "nono-cli/src/trust_keystore.rs",
            2,
            "trust key file by path, never a session credential",
        ),
    ];

    fn rs_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                rs_files(&p, out);
            } else if p.extension().is_some_and(|e| e == "rs") {
                out.push(p);
            }
        }
    }

    /// Per-file counts of production lines containing a loader needle.
    fn loader_counts(roots: &[std::path::PathBuf]) -> (usize, BTreeMap<String, usize>) {
        let needles = [
            concat!("load_secret_by_ref", "("),
            concat!("load_secrets", "("),
            concat!("load_secret_file", "("),
            concat!("keystore", "::load_"),
        ];
        let mut files = Vec::new();
        for r in roots {
            rs_files(r, &mut files);
        }
        let mut counts = BTreeMap::new();
        for f in &files {
            let Ok(src) = std::fs::read_to_string(f) else {
                continue;
            };
            let lines = crate::cfg_test_regions::scan_production(&src).lines;
            let n = lines
                .iter()
                .filter(|(_, l)| {
                    needles.iter().any(|t| l.contains(t))
                        // A definition is not a caller.
                        && !l.contains("fn load_secret")
                })
                .count();
            if n > 0 {
                let rel = f
                    .components()
                    .rev()
                    .take_while(|c| c.as_os_str() != "crates")
                    .collect::<Vec<_>>();
                let rel: std::path::PathBuf = rel.into_iter().rev().collect();
                counts.insert(rel.to_string_lossy().replace('\\', "/"), n);
            }
        }
        (files.len(), counts)
    }

    fn loader_roots() -> Vec<std::path::PathBuf> {
        let manifest = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        vec![manifest.join("src"), manifest.join("../nono-proxy/src")]
    }

    fn loader_discovery_failures(counts: &BTreeMap<String, usize>) -> Vec<String> {
        let mut failures = Vec::new();
        for (file, n) in counts {
            let reviewed = REVIEWED_LOADERS
                .iter()
                .find(|(f, _, _)| file.ends_with(f))
                .map(|(_, c, _)| *c);
            match reviewed {
                Some(c) if c == *n => {}
                Some(c) => failures.push(format!("{file}: {n} loader call(s), reviewed {c}")),
                None => failures.push(format!("{file}: {n} unreviewed loader call(s)")),
            }
        }
        for (f, _, _) in REVIEWED_LOADERS {
            if !counts.keys().any(|k| k.ends_with(f)) {
                failures.push(format!("{f}: reviewed but no loader call found"));
            }
        }
        failures
    }

    #[test]
    fn agent_user_key_reuse_loader_discovery() {
        let (files, counts) = loader_counts(&loader_roots());
        assert!(files > 0, "scanned no files (vacuous)");
        assert!(!counts.is_empty(), "found no loader callers (vacuous)");
        let failures = loader_discovery_failures(&counts);
        assert!(failures.is_empty(), "{failures:#?}");
    }
}
