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
                // R4-B-IN-05: never a variable template expansion reads and
                // prints (case-insensitive, as Windows environment names are).
                && !crate::profile::TEMPLATE_ENV_NAMES
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(body))
                // R5-C-IN-08: nor one sink resolution reads and prints.
                && !crate::profile::SINK_ENV_NAMES
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(body))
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
    #[cfg(not(windows))]
    use std::collections::BTreeSet;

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

    // ---- plan 35 (R3-B-CR-02, R3-B-WR-04): agent profiles are self-contained ----

    const SC_AGENT: &str = r#""agent": {
            "agent_id": "liam",
            "purpose_source": "launch_arg",
            "key_ttl_seconds": 3600,
            "inject_on": ["hometown"],
            "services": {"gateway": "gateway.example.com", "hometown": "hometown.example.com"},
            "user_key": "env://NONO_USER_KEY",
            "profile_version": 1
        }"#;

    /// An agent profile text with `extra` (a JSON member list) spliced in.
    fn sc_agent_json(extra: &str) -> String {
        format!(r#"{{"meta": {{"name": "sc"}}, {SC_AGENT}, {extra}}}"#)
    }

    /// The same member list WITHOUT an agent block.
    fn sc_plain_json(extra: &str) -> String {
        format!(r#"{{"meta": {{"name": "sc"}}, {extra}}}"#)
    }

    /// Both parse entry points over one text.
    fn sc_parse_both(text: &str) -> [Result<Profile>; 2] {
        [
            crate::profile::parse_profile_text(std::path::Path::new("sc.json"), text.to_string()),
            crate::profile::parse_profile_bytes(text.as_bytes()),
        ]
    }

    const SC_HOOK: &str = r#"{"script": "C:/hooks/h.cmd"}"#;
    const SC_HOOKS_MAP: &str = r#"{"claude-code": {"event": "PostToolUseFailure", "matcher": "Bash", "script": "nono-hook.sh"}}"#;

    /// (name, member list, field path the refusal must name).
    fn sc_refusal_rows() -> Vec<(String, String, String)> {
        let mut rows: Vec<(String, String, String)> = vec![
            (
                "extends string".into(),
                r#""extends": "default""#.into(),
                "extends".into(),
            ),
            (
                "extends array".into(),
                r#""extends": ["a", "b"]"#.into(),
                "extends".into(),
            ),
            (
                "session_hooks.before".into(),
                format!(r#""session_hooks": {{"before": {SC_HOOK}}}"#),
                "session_hooks.before".into(),
            ),
            (
                "session_hooks.after".into(),
                format!(r#""session_hooks": {{"after": {SC_HOOK}}}"#),
                "session_hooks.after".into(),
            ),
            (
                "hooks map".into(),
                format!(r#""hooks": {SC_HOOKS_MAP}"#),
                "hooks".into(),
            ),
            (
                "packs".into(),
                r#""packs": ["acme/pack"]"#.into(),
                "packs".into(),
            ),
            (
                "dynamic token filesystem.read".into(),
                r#""filesystem": {"read": ["@git:config-files"]}"#.into(),
                "filesystem.read".into(),
            ),
            (
                "dynamic token filesystem.deny".into(),
                r#""filesystem": {"deny": ["@git:config-files"]}"#.into(),
                "filesystem.deny".into(),
            ),
            (
                "dynamic token policy.add_allow_write".into(),
                r#""policy": {"add_allow_write": ["@git:toplevel-parent"]}"#.into(),
                "policy.add_allow_write".into(),
            ),
            (
                "dynamic token policy.bypass_protection".into(),
                r#""policy": {"bypass_protection": ["@git:config-files"]}"#.into(),
                "policy.bypass_protection".into(),
            ),
        ];
        // The same hook-shaped fields inside EVERY override block.
        for os in ["macos", "linux", "windows"] {
            for (name, inner, field) in [
                (
                    "session_hooks.before",
                    format!(r#""session_hooks": {{"before": {SC_HOOK}}}"#),
                    "session_hooks.before",
                ),
                (
                    "session_hooks.after",
                    format!(r#""session_hooks": {{"after": {SC_HOOK}}}"#),
                    "session_hooks.after",
                ),
                ("hooks map", format!(r#""hooks": {SC_HOOKS_MAP}"#), "hooks"),
                ("packs", r#""packs": ["acme/pack"]"#.to_string(), "packs"),
                (
                    "dynamic token",
                    r#""filesystem": {"read": ["@git:config-files"]}"#.to_string(),
                    "filesystem.read",
                ),
            ] {
                rows.push((
                    format!("platform_overrides.{os} {name}"),
                    format!(r#""platform_overrides": {{"{os}": {{{inner}}}}}"#),
                    format!("platform_overrides.{os}.{field}"),
                ));
            }
        }
        rows
    }

    #[test]
    fn agent_self_contained_both_entry_points() {
        let rows = sc_refusal_rows();
        assert!(rows.len() >= 25, "table shrank: {}", rows.len());
        for (name, extra, field) in rows {
            let text = sc_agent_json(&extra);
            for (i, result) in sc_parse_both(&text).into_iter().enumerate() {
                let entry = ["parse_profile_text", "parse_profile_bytes"][i];
                let err = match result {
                    Ok(_) => panic!("{name} via {entry}: expected refusal, was accepted"),
                    Err(e) => e.to_string(),
                };
                assert!(
                    err.contains("self-contained"),
                    "{name} via {entry}: wrong refusal: {err}"
                );
                assert!(
                    err.contains(&format!("{field} is not allowed"))
                        || err.contains(&format!("{field} (dynamic token)")),
                    "{name} via {entry}: must name {field}: {err}"
                );
            }
        }
    }

    #[test]
    fn agent_self_contained_extends_refused() {
        for extra in [r#""extends": "default""#, r#""extends": ["a", "b"]"#] {
            let err = crate::profile::parse_profile_text(
                std::path::Path::new("sc.json"),
                sc_agent_json(extra),
            )
            .expect_err("extends must be refused")
            .to_string();
            assert!(err.contains("extends"), "{err}");
            assert!(err.contains("self-contained"), "{err}");
        }
    }

    #[test]
    fn agent_self_contained_session_hooks_refused() {
        for extra in [
            format!(r#""session_hooks": {{"before": {SC_HOOK}}}"#),
            format!(r#""session_hooks": {{"after": {SC_HOOK}}}"#),
            format!(
                r#""platform_overrides": {{"windows": {{"session_hooks": {{"before": {SC_HOOK}}}}}}}"#
            ),
            format!(
                r#""platform_overrides": {{"linux": {{"session_hooks": {{"after": {SC_HOOK}}}}}}}"#
            ),
        ] {
            let err = crate::profile::parse_profile_text(
                std::path::Path::new("sc.json"),
                sc_agent_json(&extra),
            )
            .expect_err("session hook must be refused")
            .to_string();
            assert!(err.contains("session_hooks."), "{err}");
        }
        // R5-C-WR-02: through the destructured bindings, each field is named
        // exactly, by both entry points.
        for (extra, field) in [
            (
                format!(r#""session_hooks": {{"before": {SC_HOOK}}}"#),
                "session_hooks.before is not allowed",
            ),
            (
                format!(r#""session_hooks": {{"after": {SC_HOOK}}}"#),
                "session_hooks.after is not allowed",
            ),
            (
                format!(r#""hooks": {SC_HOOKS_MAP}"#),
                "must be self-contained: hooks is not allowed",
            ),
        ] {
            for r in sc_parse_both(&sc_agent_json(&extra)) {
                let err = r.map(|_| ()).unwrap_err().to_string();
                assert!(err.contains(field), "{field}: {err}");
            }
        }
        // Empty carriers are not refused: the refusal is on content.
        for r in sc_parse_both(&sc_agent_json(r#""session_hooks": {}, "hooks": {}"#)) {
            assert!(r.is_ok(), "empty session_hooks/hooks must be accepted");
        }
    }

    /// R5-C-WR-02: a `custom_credentials` route is class (d): each value is
    /// destructured exhaustively and the profile is accepted exactly as
    /// before, while the user-key reuse rule still refuses a route that
    /// reaches the user key.
    #[test]
    fn agent_self_contained_custom_credentials_classified() {
        let route = r#""network": {"custom_credentials": {"tool": {
                "upstream": "https://x.example.com",
                "credential_key": "env://OTHER_TOKEN",
                "inject_header": "X-Api-Key",
                "credential_format": "{}",
                "env_var": "OTHER_API_KEY"}}}"#;
        for r in sc_parse_both(&sc_agent_json(route)) {
            let p = r.expect("a custom_credentials route must stay accepted");
            assert!(p.agent.is_some());
            assert_eq!(p.network.custom_credentials.len(), 1);
        }
        // Inside an override block too.
        let nested = format!(r#""platform_overrides": {{"windows": {{{route}}}}}"#);
        for r in sc_parse_both(&sc_agent_json(&nested)) {
            assert!(r.is_ok(), "override custom_credentials must stay accepted");
        }
    }

    /// R5-C-WR-02 structural guard: every struct the self-contained check
    /// classifies is destructured in `check_self_contained` with no `..`
    /// rest pattern. Fails on a blind scan (a struct not found).
    #[test]
    fn agent_self_contained_destructures_have_no_rest_pattern() {
        let src = include_str!("mod.rs");
        let body = fn_body(src, "fn check_self_contained(");
        let structs = [
            "Profile",
            "ProfileMeta",
            "SecurityConfig",
            "NetworkConfig",
            "CustomCredentialDef",
            "DiagnosticsConfig",
            "DiagnosticsRedaction",
            "LinuxConfig",
            "SecretsConfig",
            "EnvironmentConfig",
            "WorkdirConfig",
            "RollbackConfig",
            "OpenUrlConfig",
            "CapabilitiesConfig",
            "AipcConfig",
            "CommandsConfig",
            "SessionHooks",
            "HooksConfig",
            "FilesystemConfig",
            "PolicyPatchConfig",
            // R6-C-WR-02: the leaves under CustomCredentialDef.
            "OAuth2Config",
            "ClientAssertionConfig::SpiffeJwt",
            "EndpointRule",
            "AwsAuthConfig",
            "SpiffeAuthConfig::Jwt",
            "CaptureConfig",
            "CaptureResponseField",
            "RouteRateLimitConfig",
        ];
        let mut walked = Vec::new();
        for name in structs {
            let patterns = self_contained_patterns(body, name);
            assert!(
                !patterns.is_empty(),
                "{name} is not destructured in check_self_contained"
            );
            for pattern in patterns {
                assert!(!pattern.contains(".."), "{name} uses a `..` rest pattern");
            }
            walked.push(name);
        }
        assert_eq!(walked.len(), structs.len(), "not every type was walked");
        // An enum with fields is matched variant by variant, never by `_`.
        let code = crate::cfg_test_regions::scan_production(body).code();
        for enum_name in [
            "SpiffeAuthConfig",
            "ClientAssertionConfig",
            "InjectMode",
            "CaptureResponseFieldKind",
        ] {
            assert!(
                code.contains(&format!("{enum_name}::")),
                "{enum_name} is not matched by variant"
            );
        }
        // R7-C-IN-06: an enum is never a leaf, so no enum-typed field under a
        // route is bound with `_`.
        let compact: String = code.split_whitespace().collect();
        for field in ["inject_mode", "kind"] {
            let bound_wild = compact.match_indices(&format!("{field}:_")).any(|(at, _)| {
                !compact[..at]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_alphanumeric() || c == '_')
            });
            assert!(
                !bound_wild,
                "{field} is bound with `_`; an enum is never a leaf (R7-C-IN-06)"
            );
        }
    }

    /// The pattern texts (comments stripped, from the opening `{` to its
    /// matching close) of every destructure of `name` in `body`: a pattern
    /// opens as `let <name> {`, `Some(<name> {`, `for <name> {`, or, for a
    /// `Type::Variant` name, `<name> {` anywhere.
    fn self_contained_patterns(body: &str, name: &str) -> Vec<String> {
        let code = crate::cfg_test_regions::scan_production(body).code();
        let open = format!("{name} {{");
        let mut out = Vec::new();
        let mut from = 0usize;
        while let Some(rel) = code[from..].find(&open) {
            let at = from + rel;
            let before = &code[..at];
            let opener_ok = name.contains("::")
                || before.ends_with("let ")
                || before.ends_with("Some(")
                || before.ends_with("for ");
            // Reject a longer identifier ending in `name` (`FooEndpointRule`).
            let ident_ok = !before
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == ':');
            let brace = at + open.len() - 1;
            from = brace + 1;
            if !opener_ok || !ident_ok {
                continue;
            }
            let mut depth = 0usize;
            let mut end = None;
            for (i, c) in code[brace..].char_indices() {
                match c {
                    '{' => depth += 1,
                    '\x7d' => {
                        depth -= 1;
                        if depth == 0 {
                            end = Some(brace + i);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let end = end.unwrap_or_else(|| panic!("end of the {name} destructure not found"));
            out.push(code[brace..=end].to_string());
        }
        out
    }

    #[test]
    fn agent_self_contained_hooks_map_refused() {
        let top = sc_agent_json(&format!(r#""hooks": {SC_HOOKS_MAP}"#));
        let nested = sc_agent_json(&format!(
            r#""platform_overrides": {{"windows": {{"hooks": {SC_HOOKS_MAP}}}}}"#
        ));
        let top_err = crate::profile::parse_profile_text(std::path::Path::new("sc.json"), top)
            .expect_err("hooks refused")
            .to_string();
        assert!(top_err.contains("hooks is not allowed"), "{top_err}");
        let nested_err =
            crate::profile::parse_profile_text(std::path::Path::new("sc.json"), nested)
                .expect_err("nested hooks refused")
                .to_string();
        assert!(
            nested_err.contains("platform_overrides.windows.hooks"),
            "{nested_err}"
        );
    }

    #[test]
    fn agent_self_contained_packs_refused() {
        let err = crate::profile::parse_profile_bytes(
            sc_agent_json(r#""packs": ["acme/pack"]"#).as_bytes(),
        )
        .expect_err("packs refused")
        .to_string();
        assert!(err.contains("packs"), "{err}");
    }

    #[test]
    fn agent_self_contained_dynamic_token_refused() {
        let err = crate::profile::parse_profile_text(
            std::path::Path::new("sc.json"),
            sc_agent_json(r#""filesystem": {"read": ["@git:config-files"]}"#),
        )
        .expect_err("dynamic token refused")
        .to_string();
        assert!(err.contains("filesystem.read"), "{err}");
        // A literal path starting with `@` and no `:` is not a token.
        for r in sc_parse_both(&sc_agent_json(r#""filesystem": {"read": ["@notatoken"]}"#)) {
            r.expect("a literal @ path is not a dynamic token");
        }
    }

    /// The live Liam profile's shape (placeholder values): JSONC comments,
    /// trailing commas, `$WORKDIR`/`$HOME` only, no extends/hooks/packs.
    const SC_LIAM_SHAPE: &str = r#"// Draft profile.
{
  "meta": {
    "name": "liam",
    "description": "single-shot agent",
  },
  "agent": {
    "agent_id": "liam",
    "purpose_source": "launch_arg",
    "key_ttl_seconds": 3600,
    "inject_on": ["hometown", "olive"],
    // gateway is required but not injected.
    "services": {
      "gateway": "gateway.example.com",
      "hometown": "hometown.example.com",
      "olive": "olive.example.com",
    },
    "user_key": "env://LIAM_USER_KEY",
    "profile_version": 4,
  },
  "network": {
    "allow_domain": [
      "hometown.example.com",
      "olive.example.com",
    ],
  },
  "filesystem": {
    "read": ["$WORKDIR/target/release"],
    "read_file": [
      "$WORKDIR/liam.toml",
      "$WORKDIR/contracts/catalog-0.4.json",
    ],
    "allow": ["$HOME/AppData/Local/Fiskroad/liam/runs"],
  },
}"#;

    #[test]
    fn agent_self_contained_liam_shape_parses() {
        for r in sc_parse_both(SC_LIAM_SHAPE) {
            let p = r.expect("the liam shape must parse");
            assert!(p.agent.is_some());
            assert!(p.extends.is_none());
        }
    }

    #[test]
    fn agent_self_contained_non_agent_unchanged() {
        for (name, extra, _) in sc_refusal_rows() {
            // A `@`-token in a deny list is rejected for ANY profile by the
            // Windows path-syntax rule (':' outside the drive designator), so
            // that row says nothing about the agent rule.
            if name.contains("filesystem.deny") {
                continue;
            }
            // `extends` is only parsed (not resolved) here.
            for r in sc_parse_both(&sc_plain_json(&extra)) {
                if let Err(e) = r {
                    panic!("{name}: a non-agent profile must keep this field: {e}");
                }
            }
        }
    }

    #[test]
    fn agent_self_contained_no_value_in_message() {
        let sentinel = "sentinel-9f3a1c";
        for extra in [
            format!(r#""session_hooks": {{"before": {{"script": "C:/{sentinel}/h.cmd"}}}}"#),
            format!(r#""filesystem": {{"read": ["@git:{sentinel}"]}}"#),
            format!(r#""packs": ["acme/{sentinel}"]"#),
            format!(r#""extends": "{sentinel}""#),
            format!(
                r#""hooks": {{"{sentinel}": {{"event": "e", "matcher": "m", "script": "s"}}}}"#
            ),
        ] {
            for r in sc_parse_both(&sc_agent_json(&extra)) {
                let err = r.expect_err("refused").to_string();
                assert!(!err.contains(sentinel), "message echoes a value: {err}");
            }
        }
    }

    // ---- plan 36 (R3-B-CR-01): agent profiles name only built-in template tokens ----

    use crate::profile::BUILTIN_TEMPLATE_VARS;

    /// The `"$NAME"` string literals in the body of `expand_vars`.
    fn expand_vars_literals() -> BTreeSet<String> {
        let src = include_str!("mod.rs");
        let start = src
            .find("pub fn expand_vars(")
            .expect("expand_vars not found (stale test)");
        let body = &src[start..];
        let end = body
            .find("\n\x7d\n")
            .expect("end of expand_vars not found (stale test)");
        let body = &body[..end];
        let mut out = BTreeSet::new();
        let mut rest = body;
        while let Some(at) = rest.find("\"$") {
            let after = &rest[at + 2..];
            let name: String = after
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if !name.is_empty() && after[name.len()..].starts_with('"') {
                out.insert(name);
            }
            rest = after;
        }
        out
    }

    #[test]
    fn template_tokens_builtin_set_matches_expand_vars() {
        let found = expand_vars_literals();
        assert!(found.len() >= 8, "scan found too few literals: {found:?}");
        let declared: BTreeSet<String> = BUILTIN_TEMPLATE_VARS
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        assert_eq!(
            declared.len(),
            BUILTIN_TEMPLATE_VARS.len(),
            "BUILTIN_TEMPLATE_VARS has duplicates"
        );
        assert_eq!(
            declared, found,
            "BUILTIN_TEMPLATE_VARS must equal the $NAMEs expand_vars replaces"
        );
    }

    // ---- plan 47 (R4-B-IN-05): the user key never shares a template-read name ----

    use crate::profile::TEMPLATE_ENV_NAMES;

    /// The body of the top-level `fn` whose signature starts with `sig` in
    /// `src` (up to its closing brace at column 0).
    fn fn_body<'a>(src: &'a str, sig: &str) -> &'a str {
        let start = src
            .find(sig)
            .unwrap_or_else(|| panic!("{sig} not found (stale test)"));
        let body = &src[start..];
        let end = body
            .find("\n\x7d\n")
            .unwrap_or_else(|| panic!("end of {sig} not found (stale test)"));
        &body[..end]
    }

    /// The names in `env::var("..")` / `env::var_os("..")` calls in `body`.
    fn env_var_names(body: &str) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for needle in ["env::var(\"", "env::var_os(\""] {
            let mut rest = body;
            while let Some(at) = rest.find(needle) {
                let after = &rest[at + needle.len()..];
                let name: String = after.chars().take_while(|c| *c != '"').collect();
                out.insert(name);
                rest = after;
            }
        }
        out
    }

    /// Every environment variable `expand_vars` and its helpers read is a
    /// refused user-key source. Fails on a blind scan.
    #[test]
    fn template_env_names_cover_expand_vars() {
        let profile_src = include_str!("mod.rs");
        let config_src = include_str!("../config/mod.rs");
        let expand = fn_body(profile_src, "pub fn expand_vars(");
        // The helpers scanned below are the ones expand_vars reaches.
        for call in [
            "config::validated_home()",
            "config::validated_tmpdir()",
            "crate::package::nono_config_dir()",
            "crate::package::package_store_dir()",
        ] {
            assert!(expand.contains(call), "expand_vars no longer calls {call}");
        }
        let bodies = [
            ("expand_vars", expand),
            (
                "resolve_user_config_dir",
                fn_body(profile_src, "pub(crate) fn resolve_user_config_dir("),
            ),
            ("home_dir", fn_body(profile_src, "\nfn home_dir(")),
            (
                "validated_home",
                fn_body(config_src, "pub fn validated_home("),
            ),
            (
                "resolve_home_env",
                fn_body(config_src, "fn resolve_home_env("),
            ),
            (
                "validated_tmpdir",
                fn_body(config_src, "pub fn validated_tmpdir("),
            ),
            (
                "nono_home_dir",
                fn_body(config_src, "pub fn nono_home_dir("),
            ),
        ];
        let mut found = BTreeSet::new();
        for (name, body) in bodies {
            let names = env_var_names(body);
            println!("{name}: {names:?}");
            found.extend(names);
        }
        assert!(found.len() >= 10, "scan found too few names: {found:?}");
        for name in &found {
            assert!(
                TEMPLATE_ENV_NAMES.contains(&name.as_str()),
                "expand_vars reads {name}, which TEMPLATE_ENV_NAMES does not list"
            );
        }
    }

    /// R4-B-IN-05: `env://NAME` naming a variable template expansion reads is
    /// refused with the fixed refusal (value never shown), in any case.
    #[test]
    fn agent_user_key_template_env_refused() {
        let with_key = |k: &str| {
            let mut c = cfg();
            c.user_key = k.to_string();
            validate_agent_config(&c)
        };
        let fixed = user_key_refusal().to_string();
        let mut names: Vec<String> = [
            "XDG_CONFIG_HOME",
            "appdata",
            "LocalAppData",
            "HOME",
            "USERPROFILE",
            "TMPDIR",
            "TEMP",
            "TMP",
        ]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
        for name in TEMPLATE_ENV_NAMES {
            names.push((*name).to_string());
            names.push(name.to_ascii_lowercase());
        }
        for name in &names {
            let e = with_key(&format!("env://{name}"))
                .map(|_| ())
                .unwrap_err()
                .to_string();
            assert_eq!(e, fixed, "{name}");
            assert!(
                !e.to_ascii_lowercase().contains(&name.to_ascii_lowercase()),
                "{name}: the name is echoed: {e}"
            );
        }
        assert!(with_key("env://LIAM_USER_KEY").is_ok());
        assert!(with_key("env://NONO_USER_KEY").is_ok());
        assert!(with_key("env://HOME_X").is_ok());
    }

    // ---- plan 68 (R5-C-IN-08): nor a name sink resolution reads and prints ----

    use crate::profile::SINK_ENV_NAMES;

    /// `env_imports`'s result: imported bare name -> real reader, and the
    /// byte ranges of the `use` statements.
    type EnvImports = (
        std::collections::BTreeMap<String, String>,
        Vec<(usize, usize)>,
    );

    /// The bare names a file imports from `std::env`, mapped to the real
    /// function each one calls (`alias -> var`). Collected from every `use`
    /// statement, joined across lines up to its `;`, with nested groups
    /// (`use std::{env::{var, var_os as v}, fs};`), `*` and `as` aliases
    /// expanded. Only the four process-environment readers are kept. An
    /// alias of the module itself (`use std::env as e;`) is an `Err`,
    /// because `e::var(` would then escape the qualified needle. The second
    /// value is the byte ranges of the `use` statements, which the read scan
    /// skips.
    fn env_imports(code: &str) -> std::result::Result<EnvImports, String> {
        const READERS: [&str; 4] = ["var", "var_os", "vars", "vars_os"];
        fn expand(tree: &str) -> Vec<String> {
            let Some(open) = tree.find('{') else {
                return vec![tree.to_string()];
            };
            let prefix = &tree[..open];
            let mut depth = 0usize;
            let mut close = tree.len();
            for (i, c) in tree[open..].char_indices() {
                match c {
                    '{' => depth = depth.saturating_add(1),
                    '}' => {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            close = open + i;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let inner = &tree[(open + 1).min(close)..close];
            let mut items = Vec::new();
            let mut depth = 0usize;
            let mut start = 0usize;
            for (i, c) in inner.char_indices() {
                match c {
                    '{' => depth = depth.saturating_add(1),
                    '}' => depth = depth.saturating_sub(1),
                    ',' if depth == 0 => {
                        items.push(&inner[start..i]);
                        start = i + 1;
                    }
                    _ => {}
                }
            }
            items.push(&inner[start..]);
            let mut out = Vec::new();
            for item in items.into_iter().map(str::trim).filter(|s| !s.is_empty()) {
                for flat in expand(item) {
                    out.push(format!("{prefix}{flat}"));
                }
            }
            out
        }
        let mut map = std::collections::BTreeMap::new();
        let mut ranges = Vec::new();
        let bytes = code.as_bytes();
        let mut from = 0usize;
        while let Some(rel) = code[from..].find("use ") {
            let at = from + rel;
            from = at + 4;
            let bounded = at == 0 || {
                let p = bytes[at - 1];
                !(p.is_ascii_alphanumeric() || p == b'_')
            };
            if !bounded {
                continue;
            }
            let Some(end_rel) = code[at..].find(';') else {
                continue;
            };
            let end = at + end_rel;
            let text = code[at + 4..end]
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let mut tree = text
                .replace(" ::", "::")
                .replace(":: ", "::")
                .replace("{ ", "{")
                .replace(" }", "}")
                .replace(" ,", ",")
                .replace(", ", ",");
            if let Some(stripped) = tree.strip_prefix("::") {
                tree = stripped.to_string();
            }
            if !tree.starts_with("std::") {
                continue;
            }
            ranges.push((at, end));
            let line = code[at..=end]
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            for flat in expand(&tree) {
                let (path, alias) = match flat.split_once(" as ") {
                    Some((p, a)) => (p.trim().to_string(), Some(a.trim().to_string())),
                    None => (flat.trim().to_string(), None),
                };
                if (path == "std::env" || path == "std::env::self") && alias.is_some() {
                    return Err(format!("aliased std::env module import: {line}"));
                }
                let Some(name) = path.strip_prefix("std::env::") else {
                    continue;
                };
                if name == "*" {
                    for r in READERS {
                        map.insert(r.to_string(), r.to_string());
                    }
                } else if READERS.contains(&name) {
                    map.insert(alias.unwrap_or_else(|| name.to_string()), name.to_string());
                }
            }
        }
        Ok((map, ranges))
    }

    /// R6-C-IN-03 / R7-C-IN-04: every process-environment read in `code`, in
    /// every spelling: a qualified `env::var(` / `env::var_os(` (any path
    /// ending in `env::`), and a bare `var(` / `var_os(` (or an `as` alias)
    /// when the file imports it from `std::env` (see `env_imports`). A bare
    /// name is word-bounded: the char before it is not an identifier char,
    /// `:` or `.`, so a method `.var(`, or a local `fn var` in a file that
    /// imports nothing, is not a hit. `Ok` holds the names. An `Err` names
    /// the line for: a call whose argument is not a string literal; a reader
    /// named but not called (`.map(env::var)`); and any `vars(` /
    /// `vars_os(`, qualified or imported, because their names cannot be
    /// derived.
    fn env_reads_strict(code: &str) -> std::result::Result<BTreeSet<String>, String> {
        let (imports, use_ranges) = env_imports(code)?;
        let is_ident = |c: char| c.is_alphanumeric() || c == '_';
        let line_of = |at: usize| {
            let start = code[..at].rfind('\n').map_or(0, |i| i + 1);
            let end = code[at..].find('\n').map_or(code.len(), |i| at + i);
            code[start..end].trim().to_string()
        };
        let mut out = BTreeSet::new();
        let mut prev: Option<char> = None;
        let mut iter = code.char_indices().peekable();
        while let Some((at, c)) = iter.next() {
            let starts_ident = is_ident(c) && !prev.is_some_and(is_ident);
            prev = Some(c);
            if !starts_ident {
                continue;
            }
            let mut end = at + c.len_utf8();
            while let Some(&(i, n)) = iter.peek() {
                if !is_ident(n) {
                    break;
                }
                end = i + n.len_utf8();
                prev = Some(n);
                iter.next();
            }
            if use_ranges.iter().any(|(s, e)| *s <= at && at <= *e) {
                continue;
            }
            let ident = &code[at..end];
            let before = &code[..at];
            let qualified = before
                .strip_suffix("env::")
                .is_some_and(|b| !b.chars().next_back().is_some_and(is_ident));
            let real = if qualified {
                ident
            } else {
                let bare = !before
                    .chars()
                    .next_back()
                    .is_some_and(|p| is_ident(p) || p == ':' || p == '.');
                match imports.get(ident) {
                    Some(real) if bare => real.as_str(),
                    _ => continue,
                }
            };
            match real {
                "vars" | "vars_os" => {
                    return Err(format!(
                        "env::{real} reads every variable, so its names cannot be derived: {}",
                        line_of(at)
                    ));
                }
                "var" | "var_os" => {}
                _ => continue,
            }
            let after = code[end..].trim_start();
            let Some(args) = after.strip_prefix('(') else {
                return Err(format!("env read not called directly: {}", line_of(at)));
            };
            let Some(lit) = args.trim_start().strip_prefix('"') else {
                return Err(format!("non-literal env read: {}", line_of(at)));
            };
            let name: String = lit.chars().take_while(|c| *c != '"').collect();
            out.insert(name);
        }
        Ok(out)
    }

    /// R7-C-IN-04: a bare read is a hit when the file imports it from
    /// `std::env`, in a single-line, multi-line, nested, aliased or glob
    /// `use`, and only then.
    #[test]
    fn env_reads_strict_bare_imported() {
        let names = env_reads_strict("use std::env::var_os;\nlet v = var_os(\"PUBLIC\");\n")
            .unwrap_or_else(|e| panic!("literal read refused: {e}"));
        assert_eq!(names, BTreeSet::from(["PUBLIC".to_string()]));
        let names =
            env_reads_strict("use std::env::{\n    var,\n    var_os,\n};\nlet v = var(\"A\");\n")
                .unwrap_or_else(|e| panic!("literal read refused: {e}"));
        assert_eq!(names, BTreeSet::from(["A".to_string()]));
        let names = env_reads_strict("use std::env::*;\nlet v = var_os(\"B\");\n")
            .unwrap_or_else(|e| panic!("literal read refused: {e}"));
        assert_eq!(names, BTreeSet::from(["B".to_string()]));
        let names =
            env_reads_strict("use std::{env::{var_os as get_env}, fs};\nlet v = get_env(\"C\");\n")
                .unwrap_or_else(|e| panic!("literal read refused: {e}"));
        assert_eq!(names, BTreeSet::from(["C".to_string()]));
        let err = env_reads_strict("use std::env::var;\nlet v = var(name);\n")
            .expect_err("a non-literal bare read must be refused");
        assert!(err.contains("var(name)"), "{err}");
        // No import: a local `fn var` is not a read, nor is a method `.var(`.
        let names = env_reads_strict("fn var(x: &str) {}\nlet v = var(\"D\");\nx.var_os(\"E\");\n")
            .unwrap_or_else(|e| panic!("local fn refused: {e}"));
        assert!(names.is_empty(), "{names:?}");
        let names = env_reads_strict("use std::env::var;\nx.var(\"F\");\n")
            .unwrap_or_else(|e| panic!("method refused: {e}"));
        assert!(names.is_empty(), "{names:?}");
        let err = env_reads_strict("use std::env as e;\nlet v = e::var(\"G\");\n")
            .expect_err("an aliased env module must be refused");
        assert!(err.contains("aliased"), "{err}");
    }

    /// R7-C-IN-04: `vars()` / `vars_os()` in any spelling is refused with
    /// the line named, and so is a reader passed by reference.
    #[test]
    fn env_reads_strict_refuses_vars() {
        for code in [
            "let all = std::env::vars();\n",
            "let all = env::vars_os();\n",
            "use std::env::vars;\nlet all = vars();\n",
            "use std::env::*;\nlet all = vars_os().count();\n",
        ] {
            let err = env_reads_strict(code).expect_err(code);
            let line = code.lines().last().map(str::trim).unwrap_or_default();
            assert!(err.contains(line), "{code}: {err}");
            assert!(err.contains("cannot be derived"), "{code}: {err}");
        }
        let err = env_reads_strict("let v = names.map(std::env::var);\n")
            .expect_err("a reader passed by reference must be refused");
        assert!(err.contains("not called directly"), "{err}");
    }

    /// The strict matcher refuses a non-literal argument and collects a
    /// literal one, with the argument on the same or the next line.
    #[test]
    fn sink_env_names_strict_matcher_probe() {
        let err = env_reads_strict("let v = std::env::var(SOME_CONST);\n")
            .expect_err("a non-literal env read must be refused");
        assert!(err.contains("env::var(SOME_CONST)"), "{err}");
        let err = env_reads_strict("let v = env::var_os(\n  name,\n);\n")
            .expect_err("a non-literal env read must be refused");
        assert!(err.contains("non-literal"), "{err}");
        let names = env_reads_strict("let v = std::env::var_os(\"PROGRAMDATA\");\n")
            .unwrap_or_else(|e| panic!("literal read refused: {e}"));
        assert!(names.contains("PROGRAMDATA"), "{names:?}");
        let names = env_reads_strict("let v = env::var(\n  \"PUBLIC\",\n);\n")
            .unwrap_or_else(|e| panic!("literal read refused: {e}"));
        assert!(names.contains("PUBLIC"), "{names:?}");
    }

    /// Every environment variable the receipt-sink resolution reads is a
    /// refused user-key source. Derived from exactly one file,
    /// `receipt_sink.rs`, over its item-aware production code
    /// (`cfg_test_regions::production_code`, so production placed after the
    /// test module is still seen): every `env::var(` / `env::var_os(` call
    /// must take a string literal listed in `SINK_ENV_NAMES`, and
    /// `GetEnvironmentVariableW` must not appear. A sink env read moved to
    /// another file must have that file added here. Also scans the named
    /// bodies; fails on a blind scan and on a body that is no longer found
    /// (stale test).
    #[test]
    fn sink_env_names_cover_resolve_sink_base() {
        let sink_src = include_str!("../receipt_sink.rs");
        let resolve = fn_body(sink_src, "pub fn resolve_sink_base(");
        assert!(
            resolve.contains("resolve_sink_base_from("),
            "resolve_sink_base no longer delegates to resolve_sink_base_from"
        );
        let bodies = [
            ("resolve_sink_base", resolve),
            (
                "resolve_sink_base_from",
                fn_body(sink_src, "fn resolve_sink_base_from("),
            ),
            (
                "validate_and_join_sink_base",
                fn_body(sink_src, "fn validate_and_join_sink_base("),
            ),
            (
                "resolve_sink_dir",
                fn_body(sink_src, "pub fn resolve_sink_dir("),
            ),
        ];
        let mut found = BTreeSet::new();
        for (name, body) in bodies {
            let names = env_var_names(body);
            println!("{name}: {names:?}");
            found.extend(names);
        }
        assert!(!found.is_empty(), "scan found no names (blind scan)");
        // The whole production code of the file (item-aware, R6-C-IN-03), so
        // a read moved into a new helper, or placed after the test module,
        // is still seen.
        let production = crate::cfg_test_regions::production_code(sink_src, "receipt_sink.rs");
        assert!(
            production.contains("fn sddl_rights_to_mask("),
            "late production symbol of receipt_sink.rs missing (vacuous scan)"
        );
        assert!(
            !production.contains("GetEnvironmentVariableW"),
            "receipt_sink.rs calls GetEnvironmentVariableW, which this derivation cannot see"
        );
        let file_names = env_reads_strict(&production).unwrap_or_else(|e| panic!("{e}"));
        assert!(!file_names.is_empty(), "no env read found (blind scan)");
        println!("receipt_sink.rs (production): {file_names:?}");
        assert!(
            file_names.is_superset(&found),
            "file scan missed a body read"
        );
        for name in found.iter().chain(file_names.iter()) {
            assert!(
                SINK_ENV_NAMES.contains(&name.as_str()),
                "sink resolution reads {name}, which SINK_ENV_NAMES does not list"
            );
        }
    }

    /// R5-C-IN-08: `env://NAME` naming a sink-resolution variable is refused
    /// with the fixed refusal (the name is never echoed), in any case.
    #[test]
    fn agent_user_key_sink_env_refused() {
        let with_key = |k: &str| {
            let mut c = cfg();
            c.user_key = k.to_string();
            validate_agent_config(&c)
        };
        let fixed = user_key_refusal().to_string();
        let mut names: Vec<String> = [
            "PROGRAMDATA",
            "programdata",
            "AllUsersProfile",
            "PUBLIC",
            "ProgramFiles",
            "ProgramW6432",
            "CommonProgramFiles",
            "CommonProgramW6432",
        ]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
        for name in SINK_ENV_NAMES {
            names.push((*name).to_string());
            names.push(name.to_ascii_lowercase());
            names.push(name.to_ascii_uppercase());
        }
        for name in &names {
            let e = with_key(&format!("env://{name}"))
                .map(|_| ())
                .unwrap_err()
                .to_string();
            assert_eq!(e, fixed, "{name}");
            assert!(
                !e.to_ascii_lowercase().contains(&name.to_ascii_lowercase()),
                "{name}: the name is echoed: {e}"
            );
        }
        assert!(with_key("env://NONO_AGENT_USER_KEY").is_ok());
        assert!(with_key("env://PROGRAMDATA_X").is_ok());
        assert!(with_key("env://PUBLIC_KEY").is_ok());
    }

    /// R4-B-IN-03: an agent profile with a non-default value in every newly
    /// destructured nested struct is accepted exactly as before (the
    /// destructure classifies, it does not refuse), and is still refused for a
    /// rule that applies (packs).
    #[test]
    fn agent_self_contained_nested_exhaustive() {
        let nested = r#""security": {"groups": ["deny_credentials"], "allowed_commands": ["rm"],
                "signal_mode": "isolated", "process_info_mode": "isolated", "ipc_mode": "full",
                "capability_elevation": false, "wsl2_proxy_policy": "error"},
            "network": {"allow_domain": ["hometown.example.com"], "deny_domain": ["bad.example.com"],
                "listen_port": [8080], "allow_http2": true},
            "diagnostics": {"suppress_system_services": ["forbidden-exec-sugid"],
                "redaction": {"extra_env_vars": ["MY_*"]}},
            "linux": {"af_unix_mediation": "pathname"},
            "env_credentials": {"openai_api_key": "OPENAI_API_KEY"},
            "environment": {"allow_vars": ["PATH"], "deny_vars": ["GH_TOKEN"],
                "set_vars": {"FOO": "$HOME/x"}},
            "workdir": {"access": "read"},
            "rollback": {"exclude_patterns": ["node_modules"], "exclude_globs": ["*.log"]},
            "open_urls": {"allow_origins": ["https://console.example.com"], "allow_localhost": true},
            "capabilities": {"aipc": {"socket": ["connect"], "pipe": ["read"],
                "job_object": ["query"], "event": ["wait"], "mutex": ["wait"]}},
            "commands": {"allow": ["git"], "deny": ["rm"]}"#;
        for r in sc_parse_both(&sc_agent_json(nested)) {
            let p = r.expect("non-default nested values must still be accepted");
            assert!(p.agent.is_some());
            assert!(p.environment.is_some() && p.open_urls.is_some());
            assert!(p.capabilities.aipc.is_some());
        }
        let with_packs = format!(r#"{nested}, "packs": ["acme/pack"]"#);
        for r in sc_parse_both(&sc_agent_json(&with_packs)) {
            let err = r.map(|_| ()).unwrap_err().to_string();
            assert!(err.contains("packs is not allowed"), "{err}");
        }
    }

    /// A sentinel that must never appear in a refusal.
    const TPL_SENTINEL: &str = "NONO_R3_TPL_SENTINEL_VAR";

    /// (spelling name, template text to place in a string).
    fn tpl_spellings() -> Vec<(&'static str, String)> {
        vec![
            ("bare", format!("C:/p/${TPL_SENTINEL}/x")),
            ("user-key-name", "C:/p/$NONO_USER_KEY/x".to_string()),
            ("lowercase", "C:/p/$nono_user_key/x".to_string()),
            ("prefix-of-builtin", "C:/p/$HOMEX/x".to_string()),
            ("braced", format!("C:/p/${{{TPL_SENTINEL}}}/x")),
            ("percent", format!("C:/p/%{TPL_SENTINEL}%/x")),
            ("digit", "C:/p/$1/x".to_string()),
        ]
    }

    /// (name, builder from a template string to a member list, expected field
    /// path the refusal must name).
    type TplPlacement = (&'static str, fn(&str) -> String, &'static str);

    fn tpl_placements() -> Vec<TplPlacement> {
        vec![
            (
                "filesystem.read",
                |t| format!(r#""filesystem": {{"read": ["{t}"]}}"#),
                "filesystem.read[0]",
            ),
            (
                "filesystem.read_file",
                |t| format!(r#""filesystem": {{"read_file": ["{t}"]}}"#),
                "filesystem.read_file[0]",
            ),
            (
                "filesystem.allow",
                |t| format!(r#""filesystem": {{"allow": ["{t}"]}}"#),
                "filesystem.allow[0]",
            ),
            (
                "network.allow_domain",
                |t| format!(r#""network": {{"allow_domain": ["{t}"]}}"#),
                "network.allow_domain[0]",
            ),
            (
                "meta.description",
                |t| format!(r#""meta": {{"name": "sc", "description": "{t}"}}"#),
                "meta.description",
            ),
            (
                "environment.set_vars value",
                |t| format!(r#""environment": {{"set_vars": {{"FOO": "{t}"}}}}"#),
                "environment.set_vars.FOO",
            ),
            (
                "environment.set_vars key",
                |t| format!(r#""environment": {{"set_vars": {{"{t}": "v"}}}}"#),
                "environment.set_vars.<key>",
            ),
            (
                "env_credentials key",
                |t| format!(r#""env_credentials": {{"{t}": "env://SOME_REF"}}"#),
                "env_credentials.<key>",
            ),
            (
                "platform_overrides.windows.filesystem.read",
                |t| {
                    format!(
                        r#""platform_overrides": {{"windows": {{"filesystem": {{"read": ["{t}"]}}}}}}"#
                    )
                },
                "platform_overrides.windows.filesystem.read[0]",
            ),
        ]
    }

    /// An agent text; a member list that starts with `meta` replaces the
    /// default `meta` member.
    fn tpl_agent_text(members: &str, agent: &str) -> String {
        if members.starts_with(r#""meta""#) {
            format!(r#"{{{members}, {agent}}}"#)
        } else {
            format!(r#"{{"meta": {{"name": "sc"}}, {agent}, {members}}}"#)
        }
    }

    fn tpl_agent_with_services(service_key: &str, service_val: &str) -> String {
        format!(
            r#""agent": {{
            "agent_id": "liam", "purpose_source": "launch_arg", "key_ttl_seconds": 3600,
            "inject_on": ["hometown"],
            "services": {{"gateway": "gateway.example.com", "{service_key}": "{service_val}"}},
            "user_key": "env://NONO_USER_KEY", "profile_version": 1}}"#
        )
    }

    #[test]
    fn agent_template_refused_rows() {
        let mut checked = 0usize;
        for (spelling, tpl) in tpl_spellings() {
            for (place, build, f) in tpl_placements() {
                let text = tpl_agent_text(&build(&tpl), SC_AGENT);
                for (i, result) in sc_parse_both(&text).into_iter().enumerate() {
                    let entry = ["parse_profile_text", "parse_profile_bytes"][i];
                    let err = match result {
                        Ok(_) => panic!("{spelling} in {place} via {entry}: accepted"),
                        Err(e) => e.to_string(),
                    };
                    checked += 1;
                    assert!(
                        !err.contains(TPL_SENTINEL)
                            && !err.to_lowercase().contains("nono_user_key"),
                        "{spelling} in {place} via {entry}: message echoes the template: {err}"
                    );
                    assert!(
                        err.contains("self-contained")
                            && err.contains(&format!("{f}: a non-built-in environment template")),
                        "{spelling} in {place} via {entry}: must name {f}: {err}"
                    );
                }
            }
            // agent.services value and key.
            for (place, agent, f) in [
                (
                    "agent.services value",
                    tpl_agent_with_services("hometown", &tpl),
                    "agent.services.hometown",
                ),
                (
                    "agent.services key",
                    tpl_agent_with_services(&tpl, "x.example.com"),
                    "agent.services.<key>",
                ),
            ] {
                let text = format!(r#"{{"meta": {{"name": "sc"}}, {agent}}}"#);
                for result in sc_parse_both(&text) {
                    let err = result
                        .err()
                        .unwrap_or_else(|| panic!("{spelling} in {place}: accepted"))
                        .to_string();
                    checked += 1;
                    assert!(
                        !err.contains(TPL_SENTINEL)
                            && !err.to_lowercase().contains("nono_user_key"),
                        "{spelling} in {place}: message echoes the template: {err}"
                    );
                    assert!(
                        err.contains("self-contained")
                            && err.contains(&format!("{f}: a non-built-in environment template")),
                        "{spelling} in {place}: must name {f}: {err}"
                    );
                }
            }
        }
        assert!(checked >= 100, "table shrank: {checked}");
    }

    #[test]
    fn agent_template_builtins_allowed() {
        let mut texts: Vec<String> = BUILTIN_TEMPLATE_VARS
            .iter()
            .map(|n| format!("${n}/x"))
            .collect();
        texts.extend(
            [
                "$WORKDIR/x",
                "$HOME/AppData/y",
                "$TMPDIR",
                "~/z",
                "~",
                "$HOME\\y",
            ]
            .iter()
            .map(|s| (*s).to_string()),
        );
        for t in texts {
            let escaped = t.replace('\\', "\\\\");
            let members = format!(r#""filesystem": {{"read": ["{escaped}"]}}"#);
            for r in sc_parse_both(&tpl_agent_text(&members, SC_AGENT)) {
                if let Err(e) = r {
                    panic!("builtin template {t:?} must be accepted: {e}");
                }
            }
        }
    }

    #[test]
    fn agent_template_liam_shape_parses() {
        // The plan-35 liam-shape fixture stays accepted under the new rule.
        for r in sc_parse_both(SC_LIAM_SHAPE) {
            r.expect("the liam shape must parse under the template rule");
        }
    }

    #[test]
    fn agent_template_non_agent_unchanged() {
        for (spelling, tpl) in tpl_spellings() {
            for (place, build, _) in tpl_placements() {
                // Keys that the typed validators reject for any profile.
                if [
                    "env_credentials key",
                    "network.allow_domain",
                    "environment.set_vars key",
                ]
                .contains(&place)
                {
                    continue;
                }
                let members = build(&tpl);
                let text = if members.starts_with(r#""meta""#) {
                    format!("{{{members}}}")
                } else {
                    sc_plain_json(&members)
                };
                for r in sc_parse_both(&text) {
                    if let Err(e) = r {
                        // `${...}` is a glob character for filesystem grants
                        // and is rejected for ANY profile; what matters is
                        // that the agent rule is not what rejects it.
                        assert!(
                            spelling == "braced" && !e.to_string().contains("self-contained"),
                            "{spelling} in {place}: non-agent must keep it: {e}"
                        );
                    }
                }
            }
        }
    }

    // ---- plan 35 discovery: hook-resolution sites and profile parse sites ----

    /// Enclosing `fn` name for each trimmed code line (empty before the first).
    fn sc_enclosing_fns(lines: &[String]) -> Vec<String> {
        let mut current = String::new();
        let mut out = Vec::with_capacity(lines.len());
        for l in lines {
            let is_decl = [
                "fn ",
                "pub fn ",
                "pub(crate) fn ",
                "pub(super) fn ",
                "async fn ",
                "pub async fn ",
                "pub(crate) async fn ",
                "const fn ",
                "unsafe fn ",
            ]
            .iter()
            .any(|p| l.starts_with(p));
            if is_decl {
                if let Some(rest) = l.split("fn ").nth(1) {
                    current = rest
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect();
                }
            }
            out.push(current.clone());
        }
        out
    }

    /// Every `(file, enclosing fn)` with a production line containing a needle.
    fn sc_hits(needles: &[String]) -> (usize, BTreeSet<(String, String)>) {
        let files = crate::profile::tests::provenance_production_lines();
        let mut hits = BTreeSet::new();
        for (rel, lines) in &files {
            let fns = sc_enclosing_fns(lines);
            for (i, l) in lines.iter().enumerate() {
                if l.starts_with("//") {
                    continue;
                }
                if needles.iter().any(|n| l.contains(n.as_str())) {
                    hits.insert((rel.clone(), fns[i].clone()));
                }
            }
        }
        (files.len(), hits)
    }

    fn sc_compare(what: &str, hits: &BTreeSet<(String, String)>, allow: &[(&str, &str, &str)]) {
        let mut allowed = BTreeSet::new();
        for (f, func, why) in allow {
            assert!(!why.is_empty(), "{f}::{func}: every entry needs a reason");
            allowed.insert(((*f).to_string(), (*func).to_string()));
        }
        let unlisted: Vec<_> = hits.difference(&allowed).collect();
        let stale: Vec<_> = allowed.difference(hits).collect();
        assert!(
            unlisted.is_empty(),
            "{what}: unlisted site(s) {unlisted:?}. Decide whether an agent profile can reach \
             the site with a hook, base or pack, then add it to the allowlist with a reason."
        );
        assert!(
            stale.is_empty(),
            "{what}: allowlisted site(s) no longer present (the list must track the code): {stale:?}"
        );
    }

    /// (file, enclosing fn, why an agent profile cannot reach the site with a hook).
    const SC_HOOK_SITES: &[(&str, &str, &str)] = &[
        (
            "execution_runtime.rs",
            "execute_sandboxed",
            "runs the session hooks and pins carried by the prepared flags; an agent profile reaches it with both None because parse_profile_text/bytes refuse any hook, extends or pack before the profile is built",
        ),
        (
            "hook_integrity.rs",
            "invalid_pin_error",
            "error text naming the session_hooks field; no profile access",
        ),
        (
            "hook_integrity.rs",
            "missing_pin_error",
            "error text naming the session_hooks field; no profile access",
        ),
        (
            "hook_integrity.rs",
            "prepare_hook_script",
            "pin check and private copy of one hook script; only called for a hook that exists, and an agent profile has none",
        ),
        (
            "hooks.rs",
            "install_profile_hooks",
            "installs the profile hooks map into the target application; the map is empty for an agent profile (refused at parse)",
        ),
        (
            "launch_runtime.rs",
            "defaults",
            "LaunchPlan default: SessionHooks::default(), no hook",
        ),
        (
            "launch_runtime.rs",
            "is_empty",
            "LaunchPlan field declaration (the last fn seen before it)",
        ),
        (
            "launch_runtime.rs",
            "prepare_run_launch_plan",
            "forwards the prepared sandbox's session hooks into the plan; none for an agent profile",
        ),
        (
            "policy.rs",
            "",
            "ProfileDef field declaration (built-in policy.json); built-ins cannot carry an agent block (check_agent_block)",
        ),
        (
            "policy.rs",
            "to_raw_profile",
            "built-in policy profile forward; BuiltIn origin is refused for agent blocks (check_agent_block)",
        ),
        (
            "profile/mod.rs",
            "attach_pack_store_provenance",
            "pack-store profile loader; PackStore origin is refused for agent blocks, and an agent file has no packs or extends",
        ),
        (
            "profile/mod.rs",
            "check_self_contained",
            "the self-contained rule itself",
        ),
        (
            "profile/mod.rs",
            "deserialize_extends",
            "Profile::session_hooks / hooks field declarations (the last fn seen before them)",
        ),
        (
            "profile/mod.rs",
            "from",
            "ProfileDeserialize -> Profile forward of one file's own field",
        ),
        (
            "profile/mod.rs",
            "load_base_profile_raw",
            "loads an extends base or pack base; an agent profile cannot extend (refused at parse before any base is read)",
        ),
        (
            "profile/mod.rs",
            "load_profile_unchecked",
            "resolver that stamps pack hooks for pack-store origins; PackStore/Registry origins are refused for agent blocks",
        ),
        (
            "profile/mod.rs",
            "load_registry_profile_with_context",
            "registry pack loader; Registry origin is refused for agent blocks",
        ),
        (
            "profile/mod.rs",
            "merge_profiles",
            "child.or(base) hook merge; an agent profile has no base, so the base side is always the default",
        ),
        (
            "profile/mod.rs",
            "resolve_store_pack_session_hooks",
            "stamps pack provenance on a pack's hooks; pack-store origin is refused for agent blocks",
        ),
        (
            "profile_cmd.rs",
            "cmd_diff",
            "read-only display of the hooks map of two profiles",
        ),
        (
            "profile_cmd.rs",
            "diff_to_json",
            "read-only display of the hooks map of two profiles",
        ),
        (
            "profile_cmd.rs",
            "profile_to_json",
            "read-only display of the hooks map",
        ),
        (
            "profile_runtime.rs",
            "install_profile_hooks",
            "wrapper that returns early on an empty hooks map; the map is empty for an agent profile",
        ),
        (
            "profile_runtime.rs",
            "prepare_profile_with_context",
            "calls the installer wrapper; no hooks to install for an agent profile",
        ),
        (
            "profile_runtime.rs",
            "verify_profile_packs",
            "verifies hook scripts of a loaded profile; none for an agent profile",
        ),
        (
            "proxy_runtime.rs",
            "block_net_overrides_custom_credentials_activation",
            "test fn (file read by raw lines): SessionHooks::default() in a struct literal",
        ),
        (
            "proxy_runtime.rs",
            "deny_domain_with_allow_domain_activates_proxy",
            "test fn (file read by raw lines): SessionHooks::default() in a struct literal",
        ),
        (
            "proxy_runtime.rs",
            "deny_only_state_is_rejected_before_reaching_prepare_proxy_launch_options",
            "test fn (file read by raw lines): SessionHooks::default() in a struct literal",
        ),
        (
            "proxy_runtime.rs",
            "prepared_default",
            "test helper (file read by raw lines): SessionHooks::default() in a struct literal",
        ),
        (
            "proxy_runtime.rs",
            "proxy_activates_with_custom_credentials_only",
            "test fn (file read by raw lines): SessionHooks::default() in a struct literal",
        ),
        (
            "proxy_runtime.rs",
            "resolve_effective_proxy_settings_preserves_with_endpoints",
            "test fn (file read by raw lines): SessionHooks::default() in a struct literal",
        ),
        (
            "sandbox_prepare.rs",
            "collect_missing_cli_requested_paths",
            "PreparedSandbox field declaration (the last fn seen before it)",
        ),
        (
            "sandbox_prepare.rs",
            "finalize_prepared_sandbox",
            "pin enforcement for hooks that exist; none for an agent profile",
        ),
        (
            "sandbox_prepare.rs",
            "prepare_sandbox_with_context",
            "copies the loaded profile's session hooks into the prepared sandbox; none for an agent profile",
        ),
    ];

    #[test]
    fn agent_self_contained_hook_sites_allowlisted() {
        let needles: Vec<String> = [
            concat!("session", "_hooks"),
            concat!("hooks", ".hooks"),
            concat!("install_profile", "_hooks("),
            concat!("resolve_store_pack_session", "_hooks("),
            concat!("run_session", "_hook"),
        ]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
        let (scanned, hits) = sc_hits(&needles);
        assert!(scanned >= 50, "scanned only {scanned} production files");
        assert!(hits.len() >= 5, "found only {} sites: {hits:?}", hits.len());
        sc_compare("hook sites", &hits, SC_HOOK_SITES);
    }

    /// (file, enclosing fn, why the site is safe).
    const SC_PARSE_SITES: &[(&str, &str, &str)] = &[
        (
            "package_cmd.rs",
            "install_manifest_artifact",
            "install-time shape check of a pack profile artifact; the parsed value is discarded and the file is later loaded only through the pack-store resolver, whose origin is refused for agent blocks",
        ),
        (
            "profile/mod.rs",
            "deserialize",
            "the Deserialize impls of Profile and PlatformOverride: the typed shape only; every file-level entry is parse_profile_text/bytes, and an override block is validated through its parent file's check_self_contained recursion",
        ),
        (
            "profile/mod.rs",
            "parse_profile_bytes",
            "entry point; its body is asserted below to call the self-contained validator first",
        ),
        (
            "profile/mod.rs",
            "parse_profile_text",
            "entry point; its body is asserted below to call the self-contained validator first",
        ),
        (
            "profile/mod.rs",
            "raw_profile_to_jsonc_value",
            "parses to a serde_json::Value for the legacy-key pre-check and discards it; never builds a Profile",
        ),
    ];

    #[test]
    fn agent_self_contained_parse_sites_covered() {
        let needles: Vec<String> = [
            concat!("parse_to_serde", "_value"),
            concat!("Profile", ">("),
            concat!(": Profile = ", "serde"),
            concat!(": Profile = ", "jsonc"),
            concat!("Profile", "::deserialize"),
            concat!("from_value::<", "Profile"),
        ]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
        let (scanned, hits) = sc_hits(&needles);
        assert!(scanned >= 50, "scanned only {scanned} production files");
        sc_compare("parse sites", &hits, SC_PARSE_SITES);

        // The two file/bytes parsers must call the validator before any other
        // validator, inside their own body.
        let files = crate::profile::tests::provenance_production_lines();
        let (_, lines) = files
            .iter()
            .find(|(rel, _)| rel == "profile/mod.rs")
            .expect("profile/mod.rs scanned");
        let fns = sc_enclosing_fns(lines);
        let call = concat!("validate_agent_profile_self_contained", "(");
        let first_other = concat!("validate_profile_custom", "_credentials(");
        for parser in ["parse_profile_text", "parse_profile_bytes"] {
            let at = |needle: &str| {
                lines
                    .iter()
                    .enumerate()
                    .position(|(i, l)| fns[i] == parser && l.contains(needle))
            };
            let validator = at(call).unwrap_or_else(|| panic!("{parser} must call {call}"));
            let other = at(first_other)
                .unwrap_or_else(|| panic!("{parser}: anchor validator not found (stale test)"));
            assert!(
                validator < other,
                "{parser}: the self-contained rule must run before other validators"
            );
        }
    }

    // ---- plan 36 discovery: callers of the environment/template expanders ----

    /// (file, enclosing fn, why the site cannot read an arbitrary variable, or
    /// is guarded). Each site is one of: the expander itself, a caller of
    /// `profile::expand_vars` (substitutes ONLY the built-in names), or the
    /// one caller of `policy::expand_env_vars` (`expand_profile_path`, which
    /// is refused-before-lookup for agent profiles).
    const EXPANSION_SITES: &[(&str, &str, &str)] = &[
        (
            "capability_ext.rs",
            "apply_profile_dir_allows",
            "profile::expand_vars only: substitutes the built-in names, never reads another variable",
        ),
        (
            "capability_ext.rs",
            "expand_profile_path",
            "the ONE caller of policy::expand_env_vars on profile text; an agent profile is refused before the lookup and expanded by expand_vars alone",
        ),
        (
            "capability_ext.rs",
            "from_profile",
            "unix-socket path lists via profile::expand_vars only (built-ins only); the env-reading lists go through expand_profile_path",
        ),
        (
            "command_runtime.rs",
            "run_sandbox",
            "command_args through profile::expand_vars only (built-ins only)",
        ),
        (
            "dynamic_tokens.rs",
            "snapshot_root_path",
            "expands the OUTPUT of a dynamic token (a git config value), not profile text; agent profiles refuse dynamic tokens at parse (plan 35)",
        ),
        (
            "policy.rs",
            "env_template_names",
            "the classifier: drives substitute_vars with a recording lookup that returns None, so it never reads the environment",
        ),
        (
            "policy.rs",
            "expand_env_vars",
            "the environment expander itself; its only profile-text caller is expand_profile_path",
        ),
        (
            "profile/mod.rs",
            "expand_vars",
            "the built-in expander itself: replaces only BUILTIN_TEMPLATE_VARS (set-equality test)",
        ),
        (
            "profile_cmd.rs",
            "resolve_to_manifest",
            "profile::expand_vars only (built-ins only); display of a manifest",
        ),
        (
            "profile_runtime.rs",
            "collect_bypass_protection_paths",
            "profile::expand_vars only (built-ins only)",
        ),
        (
            "profile_runtime.rs",
            "expand_bypass_protection_path",
            "profile::expand_vars only (built-ins only)",
        ),
        (
            "profile_runtime.rs",
            "expand_profile_set_vars",
            "environment.set_vars values through profile::expand_vars only (built-ins only); a non-built-in template in an agent profile is refused at parse",
        ),
        (
            "sandbox_prepare.rs",
            "prepare_sandbox_with_context",
            "profile::expand_vars only (built-ins only) on grant and deny paths",
        ),
        (
            "why_runtime.rs",
            "run_why",
            "profile::expand_vars only (built-ins only); a read-only query",
        ),
    ];

    #[test]
    fn expansion_sites_allowlisted() {
        let needles: Vec<String> = [
            concat!("expand_env", "_vars("),
            concat!("substitute", "_vars("),
            concat!("expand", "_vars("),
        ]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
        let (scanned, hits) = sc_hits(&needles);
        assert!(scanned >= 50, "scanned only {scanned} production files");
        assert!(hits.len() >= 5, "found only {} sites: {hits:?}", hits.len());
        sc_compare("expansion sites", &hits, EXPANSION_SITES);
    }
}
