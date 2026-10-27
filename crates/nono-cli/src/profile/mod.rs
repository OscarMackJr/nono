//! Profile system for pre-configured capability sets
//!
//! Profiles provide named configurations for common applications like
//! claude-code, openclaw, and opencode. They can be built-in (compiled
//! into the binary) or user-defined (in `$XDG_CONFIG_HOME/nono/profiles/`).

pub(crate) mod agent;
#[cfg(target_os = "windows")]
pub(crate) mod agent_acl;

/// Test-only opt-out from the Windows agent-profile ACL trust test (plan
/// 126.1-43). The rule is ENFORCED by default in tests; a test that writes an
/// agent profile to a temp dir and is NOT about the trust rule holds one of
/// these (with a reason) for its duration. On non-Windows there is no ACL
/// rule, so the guard is inert.
#[cfg(all(test, target_os = "windows"))]
pub(crate) use agent_acl::test_bypass::BypassGuard as AclSeamGuard;
#[cfg(all(test, not(target_os = "windows")))]
pub(crate) struct AclSeamGuard;
#[cfg(all(test, not(target_os = "windows")))]
impl AclSeamGuard {
    pub(crate) fn new(_reason: &str) -> Self {
        Self
    }
}
pub(crate) mod builtin;
pub(crate) mod credential_provider;

use nono::{NonoError, Result};
use nono_proxy::config::EndpointRule;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::package::PackageRef;

// ============================================================================
// Phase 56-01 Plan 01: AllowDomainEntry enum (ported from upstream 0ced085)
// ============================================================================

/// An entry in the `allow_domain` list.
///
/// Supports backward-compatible deserialization: existing profile JSON with
/// plain hostname strings (`"api.openai.com"`) deserializes as `Plain`. The
/// structured form (`{"domain":"…","endpoints":[…]}`) carries fine-grained
/// method+path restrictions for the network proxy.
///
/// `#[serde(untagged)]` tries `Plain` first for JSON strings, then
/// `WithEndpoints` for JSON objects — ambiguity is structurally impossible.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AllowDomainEntry {
    /// Plain hostname — allowed via CONNECT tunnel without L7 inspection.
    Plain(String),
    /// Domain with fine-grained method+path endpoint restrictions.
    /// When `endpoints` is non-empty, only matching requests are allowed.
    WithEndpoints {
        domain: String,
        #[serde(default)]
        endpoints: Vec<EndpointRule>,
    },
}

impl AllowDomainEntry {
    /// Return the domain name for both variants.
    #[must_use]
    pub fn domain(&self) -> &str {
        match self {
            Self::Plain(s) => s,
            Self::WithEndpoints { domain, .. } => domain,
        }
    }
}

// ============================================================================
// Plan 36-01a: upstream f0abd413 deprecated_schema module port
// ============================================================================
//
// Plan 34-04b (2026-05-11) shipped a pragmatic Option C:
//   - serde alias `bypass_protection` on `PolicyPatchConfig::override_deny`
//   - clap `alias = "bypass-protection"` on the CLI flag
//   - single per-process AtomicBool emitting one stderr WARN when the
//     legacy `override_deny` key was encountered
//
// Plan 36-01a (D-20 manual-replay of upstream f0abd413 v0.47.0) replaces
// the above with the full upstream surface:
//   - `deprecated_schema::LegacyPolicyPatch` rewriter (serde-driven,
//     deny_unknown_fields, rewrite() → CanonicalPolicy)
//   - `deprecated_schema::DeprecationCounter` per-key OnceLock<HashMap<...>>
//   - `nono profile validate --strict` fail-closed lever
//
// Plan 36-01a Task 2 retired the single-key AtomicBool seed and the
// one-shot-emit helper that were present in Plan 34-04b. The warning-emission
// concern now lives in deprecated_schema.rs::DeprecationCounter per D-36-B1.
//
// Tombstone (Plan 36-01a): emit_legacy_override_deny_warning_once +
// single-key AtomicBool retired; now lives in
// crates/nono-cli/src/deprecated_schema.rs::DeprecationCounter per D-36-B1
// (upstream f0abd413).

/// Returns `true` if the raw JSON contains a legacy `override_deny` key.
///
/// Pure function — no side effects, no global state. The production path
/// passes the result to `detect_legacy_override_deny_key` which calls
/// `GLOBAL_DEPRECATION_COUNTER.emit_once(...)`. Tests call this directly
/// to verify detection logic without side effects on global counter state
/// (which is shared per-process and would race in parallel test runs).
/// Parse a raw profile string into a `serde_json::Value` using the SAME JSONC
/// options as the main deserialiser (`parse_profile_bytes` / `parse_profile_file`).
///
/// SECURITY (CR-01, 55-REVIEW.md): the raw-key fail-closed pre-checks below MUST
/// observe the exact same keys the main JSONC parser will accept. Plan 55-02
/// switched the main deserialiser to `jsonc_parser` (comments + trailing commas)
/// but left these pre-checks on strict `serde_json::from_str`, which returns
/// `Err` — and therefore `false` — for any profile containing a comment or
/// trailing comma. A JSONC profile carrying BOTH `bypass_protection` and
/// `override_deny` plus a single comment slipped past the dual-key guard and
/// then parsed cleanly, re-opening the non-deterministic deny-list fail-open the
/// guard exists to refuse. Parsing the pre-check with JSONC options closes that
/// gap. On parse error we still return `None` so the main parser surfaces the
/// real, user-facing error (unchanged fail-closed behaviour for that path).
fn raw_profile_to_jsonc_value(raw: &str) -> Option<serde_json::Value> {
    let parse_options = jsonc_parser::ParseOptions {
        allow_comments: true,
        allow_trailing_commas: true,
        ..Default::default()
    };
    jsonc_parser::parse_to_serde_value(raw, &parse_options)
        .ok()
        .flatten()
}

fn raw_profile_has_legacy_override_deny_key(raw: &str) -> bool {
    let Some(value) = raw_profile_to_jsonc_value(raw) else {
        return false; // main parser will surface the real error
    };
    json_value_has_key(&value, "override_deny")
}

/// Scan a raw JSON profile string for the legacy `override_deny` key and
/// emit the one-time deprecation warning when found.
///
/// Implemented as a coarse `serde_json::Value` walk rather than a structural
/// AST traversal to keep the detection surface tiny and the code path
/// orthogonal to the main `Profile` deserialize. False positives (e.g. a
/// custom JSON string literal containing the substring `"override_deny"`)
/// are accepted as the lesser cost vs. mis-detecting a real legacy key.
///
/// Plan 36-01a: delegates to `deprecated_schema::GLOBAL_DEPRECATION_COUNTER`
/// for per-key one-shot emission semantics.
fn detect_legacy_override_deny_key(raw: &str) {
    if raw_profile_has_legacy_override_deny_key(raw) {
        crate::deprecated_schema::GLOBAL_DEPRECATION_COUNTER
            .emit_once("override_deny", "bypass_protection");
    }
}

/// WR-01 fail-closed (REVIEW.md): returns an error when the same `policy`
/// object contains BOTH the canonical `bypass_protection` key and the legacy
/// `override_deny` key simultaneously.
///
/// Serde's `#[serde(alias = "override_deny")]` on `bypass_protection` makes
/// "last key wins" the deserialise outcome when both keys appear, which is
/// non-deterministic across serde_json versions and silently drops one of
/// the two lists — a fail-open condition during legacy-to-canonical
/// migration. CLAUDE.md § Fail Secure mandates an explicit error here.
///
/// Scope: only checks `policy.{bypass_protection, override_deny}` siblings
/// at the top level of the `policy` object. Does NOT recurse — the schema
/// only declares the keys at that one location.
fn raw_profile_has_both_bypass_and_override_keys(raw: &str) -> bool {
    let Some(value) = raw_profile_to_jsonc_value(raw) else {
        return false; // main parser will surface the real error
    };
    if let Some(policy) = value.get("policy").and_then(|v| v.as_object()) {
        return policy.contains_key("bypass_protection") && policy.contains_key("override_deny");
    }
    false
}

/// Recursive walk: returns `true` if any object in `v` contains `target` as
/// a key. Visits arrays and nested objects.
fn json_value_has_key(v: &serde_json::Value, target: &str) -> bool {
    match v {
        serde_json::Value::Object(map) => {
            if map.contains_key(target) {
                return true;
            }
            map.values().any(|inner| json_value_has_key(inner, target))
        }
        serde_json::Value::Array(items) => {
            items.iter().any(|inner| json_value_has_key(inner, target))
        }
        _ => false,
    }
}

#[cfg(test)]
mod canonical_schema_rename_tests {
    use super::*;

    // NB: these tests avoid touching the global GLOBAL_DEPRECATION_COUNTER
    // (process-wide state) because Rust test runners parallelize within the
    // same process and a previous test may have already triggered an emission.
    // We instead test the pure detection helper
    // `raw_profile_has_legacy_override_deny_key` which has no side effects.
    // (Plan 36-01a: the single-key AtomicBool global was retired in Task 2.)

    #[test]
    fn legacy_override_deny_key_detected() {
        let raw = r#"{"meta":{"name":"t"},"policy":{"override_deny":["/etc/hosts"]}}"#;
        assert!(
            raw_profile_has_legacy_override_deny_key(raw),
            "legacy override_deny key should be detected in raw JSON"
        );
    }

    #[test]
    fn canonical_bypass_protection_key_does_not_match_legacy_detector() {
        let raw = r#"{"meta":{"name":"t"},"policy":{"bypass_protection":["/etc/hosts"]}}"#;
        assert!(
            !raw_profile_has_legacy_override_deny_key(raw),
            "canonical bypass_protection key must NOT trigger the legacy detector"
        );
    }

    #[test]
    fn canonical_bypass_protection_key_deserializes_directly() {
        // Verifies that the canonical `bypass_protection` JSON key populates
        // `PolicyPatchConfig::bypass_protection` directly (no alias needed).
        let raw = r#"{"bypass_protection":["/etc/hosts"]}"#;
        let cfg: PolicyPatchConfig =
            serde_json::from_str(raw).expect("canonical bypass_protection must deserialize");
        assert_eq!(cfg.bypass_protection, vec!["/etc/hosts".to_string()]);
    }

    #[test]
    fn legacy_override_deny_key_still_deserializes() {
        // Verifies the #[serde(alias = "override_deny")] attribute on
        // PolicyPatchConfig::bypass_protection. Legacy JSON using the old
        // `override_deny` key must continue to deserialize per D-36-B3.
        let raw = r#"{"override_deny":["/etc/hosts"]}"#;
        let cfg: PolicyPatchConfig =
            serde_json::from_str(raw).expect("legacy override_deny must continue to deserialize");
        assert_eq!(cfg.bypass_protection, vec!["/etc/hosts".to_string()]);
    }

    /// WR-01 regression (REVIEW.md): a profile with BOTH
    /// `policy.bypass_protection` AND `policy.override_deny` must trip the
    /// raw-JSON pre-check at parse time so the caller can fail-closed
    /// rather than silently dropping one of the two lists.
    #[test]
    fn raw_profile_has_both_bypass_and_override_keys_detects_both() {
        let raw = r#"{
            "meta": {"name": "t"},
            "policy": {
                "bypass_protection": ["/a"],
                "override_deny": ["/b"]
            }
        }"#;
        assert!(
            raw_profile_has_both_bypass_and_override_keys(raw),
            "both keys present in policy must trip the pre-check"
        );
    }

    /// CR-01 (55-REVIEW.md) security regression: a JSONC profile (comment +
    /// trailing comma) carrying BOTH keys must STILL trip the fail-closed
    /// dual-key guard. Under the strict `serde_json::from_str` pre-check this
    /// input parsed to `Err` → `false`, bypassing the guard while the main
    /// JSONC deserialiser accepted it — a fail-open. The pre-check now parses
    /// with the same JSONC options, so both keys are observed.
    #[test]
    fn raw_profile_has_both_bypass_and_override_keys_detects_both_in_jsonc() {
        let raw = r#"{
            // a comment makes strict serde_json::from_str fail
            "meta": {"name": "t"},
            "policy": {
                "bypass_protection": ["/a"],
                "override_deny": ["/b"],
            }
        }"#;
        assert!(
            raw_profile_has_both_bypass_and_override_keys(raw),
            "both keys in a JSONC profile (comment + trailing comma) must trip the pre-check"
        );
    }

    /// CR-01 companion: the legacy-key detector must also see through JSONC
    /// comments so the deprecation path stays consistent with the deserialiser.
    #[test]
    fn raw_profile_has_legacy_override_deny_key_detects_in_jsonc() {
        let raw = r#"{
            // comment
            "policy": {"override_deny": ["/a"],}
        }"#;
        assert!(
            raw_profile_has_legacy_override_deny_key(raw),
            "legacy override_deny in a JSONC profile must be detected"
        );
    }

    /// WR-01 negative regression: canonical-only must not trip.
    #[test]
    fn raw_profile_has_both_bypass_and_override_keys_canonical_only() {
        let raw = r#"{"policy":{"bypass_protection":["/a"]}}"#;
        assert!(
            !raw_profile_has_both_bypass_and_override_keys(raw),
            "canonical-only must not trip the dual-key check"
        );
    }

    /// WR-01 negative regression: legacy-only must not trip.
    #[test]
    fn raw_profile_has_both_bypass_and_override_keys_legacy_only() {
        let raw = r#"{"policy":{"override_deny":["/a"]}}"#;
        assert!(
            !raw_profile_has_both_bypass_and_override_keys(raw),
            "legacy-only must not trip the dual-key check"
        );
    }

    #[test]
    fn json_value_has_key_walks_nested_objects() {
        let raw = r#"{"a":{"b":{"override_deny":[]}}}"#;
        assert!(raw_profile_has_legacy_override_deny_key(raw));
    }

    #[test]
    fn json_value_has_key_handles_arrays() {
        let raw = r#"{"items":[{"override_deny":[]}]}"#;
        assert!(raw_profile_has_legacy_override_deny_key(raw));
    }

    #[test]
    fn malformed_json_returns_false_silently() {
        // Detector must not panic on malformed input; the main parser
        // will surface the real error path.
        assert!(!raw_profile_has_legacy_override_deny_key("not json"));
        assert!(!raw_profile_has_legacy_override_deny_key("{"));
    }

    // ----------------------------------------------------------------
    // Plan 36-01b: canonical section sub-struct serde invariants
    // Tests reference FilesystemConfig (extended) + CommandsConfig (new)
    // ----------------------------------------------------------------

    /// T-36-01b-1: legacy `override_deny` JSON key must deserialize into
    /// `FilesystemConfig::bypass_protection` via the serde alias (D-36-B3).
    #[test]
    fn filesystem_legacy_override_deny_alias_to_bypass_protection() {
        let json = r#"{"override_deny":["/var/log"]}"#;
        let cfg: FilesystemConfig =
            serde_json::from_str(json).expect("legacy alias must deserialize");
        assert_eq!(
            cfg.bypass_protection,
            vec!["/var/log".to_string()],
            "override_deny must populate bypass_protection via serde alias"
        );
    }

    /// T-36-01b-2: canonical JSON with both new fields must deserialize cleanly.
    #[test]
    fn filesystem_canonical_deny_and_bypass_protection_deserializes() {
        let json = r#"{"deny":["/etc"],"bypass_protection":["/var/log"]}"#;
        let cfg: FilesystemConfig =
            serde_json::from_str(json).expect("canonical fields must deserialize");
        assert_eq!(cfg.deny, vec!["/etc".to_string()]);
        assert_eq!(cfg.bypass_protection, vec!["/var/log".to_string()]);
    }

    /// T-36-01b-3: empty filesystem block must default both new fields to vec![].
    #[test]
    fn filesystem_empty_block_defaults_new_fields_to_empty() {
        let json = r#"{}"#;
        let cfg: FilesystemConfig =
            serde_json::from_str(json).expect("empty block must deserialize");
        assert!(cfg.deny.is_empty(), "deny must default to empty vec");
        assert!(
            cfg.bypass_protection.is_empty(),
            "bypass_protection must default to empty vec"
        );
    }

    /// T-36-01b-4: CommandsConfig must deserialize both allow and deny fields.
    #[test]
    fn commands_config_allow_and_deny_deserializes() {
        let json = r#"{"allow":["git"],"deny":["rm"]}"#;
        let cfg: CommandsConfig =
            serde_json::from_str(json).expect("CommandsConfig must deserialize");
        assert_eq!(cfg.allow, vec!["git".to_string()]);
        assert_eq!(cfg.deny, vec!["rm".to_string()]);
    }

    /// T-36-01b-5: CommandsConfig must reject unknown fields
    /// (#[serde(deny_unknown_fields)] invariant per D-36-B1 threat model).
    #[test]
    fn commands_config_rejects_unknown_fields() {
        let json = r#"{"unknown_key":[]}"#;
        let result: std::result::Result<CommandsConfig, _> = serde_json::from_str(json);
        assert!(
            result.is_err(),
            "CommandsConfig must reject unknown fields via deny_unknown_fields"
        );
    }

    // ----------------------------------------------------------------
    // Plan 36-01b Task 2: Profile / From<ProfileDeserialize> wiring tests
    // ----------------------------------------------------------------

    /// T-36-01b-6: canonical Profile JSON with commands + filesystem.deny
    /// round-trips through From<ProfileDeserialize> without field loss.
    #[test]
    fn profile_round_trip_with_canonical_sections() {
        let json = r#"{
            "meta": {"name": "test"},
            "filesystem": {"deny": ["/etc"]},
            "commands": {"allow": ["git"]}
        }"#;
        let profile: Profile =
            serde_json::from_str(json).expect("canonical Profile must deserialize");
        assert_eq!(
            profile.filesystem.deny,
            vec!["/etc".to_string()],
            "filesystem.deny must survive From<ProfileDeserialize>"
        );
        assert_eq!(
            profile.commands.allow,
            vec!["git".to_string()],
            "commands.allow must survive From<ProfileDeserialize>"
        );
    }

    /// T-36-01b-7: legacy filesystem.override_deny key normalizes to
    /// Profile::filesystem.bypass_protection via serde alias (D-36-B3).
    #[test]
    fn legacy_filesystem_override_deny_normalizes_to_bypass_protection() {
        let json = r#"{"filesystem": {"override_deny": ["/var/log"]}}"#;
        let profile: Profile =
            serde_json::from_str(json).expect("legacy alias must deserialize into Profile");
        assert_eq!(
            profile.filesystem.bypass_protection,
            vec!["/var/log".to_string()],
            "legacy override_deny must populate filesystem.bypass_protection via serde alias"
        );
    }

    /// T-36-01b-8: Profile with canonical commands + filesystem sections
    /// re-serializes with both keys present at expected nesting depth.
    /// Verifies Phase 35 Plan 35-03 Map-insertion JSON shape composes
    /// cleanly with the new canonical fields (T-36-01-MAP-SHAPE-REGRESS).
    #[test]
    fn profile_canonical_sections_serialize_at_correct_nesting() {
        let json = r#"{
            "meta": {"name": "nest-test"},
            "filesystem": {"deny": ["/proc"], "bypass_protection": ["/tmp/safe"]},
            "commands": {"deny": ["rm"]}
        }"#;
        let profile: Profile = serde_json::from_str(json).expect("Profile must deserialize");
        let serialized =
            serde_json::to_value(&profile).expect("Profile must serialize to JSON value");
        // commands must be a top-level key with a deny sub-key
        assert!(
            serialized["commands"]["deny"].as_array().is_some(),
            "commands.deny must appear at top-level nesting in serialized JSON"
        );
        // filesystem.deny must still exist
        assert!(
            serialized["filesystem"]["deny"].as_array().is_some(),
            "filesystem.deny must appear in serialized JSON"
        );
        // filesystem.bypass_protection must still exist
        assert!(
            serialized["filesystem"]["bypass_protection"]
                .as_array()
                .is_some(),
            "filesystem.bypass_protection must appear in serialized JSON"
        );
    }

    /// T-36-01b-9: empty commands block defaults both allow and deny to vec![].
    #[test]
    fn profile_empty_commands_block_defaults_correctly() {
        let json = r#"{"commands": {}}"#;
        let profile: Profile =
            serde_json::from_str(json).expect("empty commands block must deserialize");
        assert!(
            profile.commands.allow.is_empty(),
            "commands.allow must default to empty vec"
        );
        assert!(
            profile.commands.deny.is_empty(),
            "commands.deny must default to empty vec"
        );
    }
}

// Re-export InjectMode and OAuth2Config from nono-proxy for use in profiles
pub use nono_proxy::config::{InjectMode, OAuth2Config};

/// Profile metadata
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
pub struct ProfileMeta {
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
}

// ── Platform-conditional list deserializers (replayed from upstream ce06bd59) ──
//
// Replayed from upstream commit `ce06bd59 feat(profile): add platform-conditional
// profile fields` (v0.54.0) per Plan 43-05 D-20 manual replay. These helper
// functions parse list entries that may be either bare strings OR objects
// carrying a `when:` predicate; entries whose predicate does not match the
// current host platform are silently skipped at deserialization time.
//
// The `when:` predicate grammar + matcher live in `crate::platform`. Fork
// reuses the upstream parser verbatim because the grammar is closed and
// security-relevant (unknown values evaluate to false; unknown syntax is a
// parse error).
//
// Fork-only scope deviations from upstream (W-4 fix per Plan 43-05 § Branch B):
//   - Upstream `GroupsConfig::{include, exclude}` does NOT exist in fork
//     (fork uses flat `groups: Vec<String>` + `exclude_groups: Vec<String>`
//     fields directly inside policy/security configs). `deserialize_conditional_name_vec`
//     is included here for parity with upstream's API surface so a future fork
//     evolution toward a `GroupsConfig` struct can wire it in without re-replaying.
//   - `wiring.rs` `when:` directive evaluation is SKIPPED in this plan because
//     fork's `WiringDirective` enum surface does not yet compose conditional
//     evaluation. The JSON schema's top-level `when:` on wiring directives
//     is rejected at deserialization time by the existing
//     `#[serde(deny_unknown_fields)]` on fork's wiring enum variants (no silent
//     accept-and-no-op divergence). Field-level `when:` inside paths / names /
//     origins IS fully consumed by these helpers — that is the load-bearing
//     surface for the `feat(profile)` upstream intent.

pub(crate) fn deserialize_conditional_path_vec<'de, D>(
    deserializer: D,
) -> std::result::Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    deserialize_conditional_string_vec(deserializer, "path")
}

#[allow(dead_code)] // wired alongside future GroupsConfig replay; surfaced for API parity now
fn deserialize_conditional_name_vec<'de, D>(
    deserializer: D,
) -> std::result::Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    deserialize_conditional_string_vec(deserializer, "name")
}

fn deserialize_conditional_origin_vec<'de, D>(
    deserializer: D,
) -> std::result::Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    deserialize_conditional_string_vec(deserializer, "origin")
}

fn deserialize_conditional_string_vec<'de, D>(
    deserializer: D,
    value_key: &'static str,
) -> std::result::Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let values = Vec::<serde_json::Value>::deserialize(deserializer)?;
    let mut result = Vec::with_capacity(values.len());
    for value in values {
        match value {
            serde_json::Value::String(item) => result.push(item),
            serde_json::Value::Object(mut object) => {
                let item_value = object.remove(value_key).ok_or_else(|| {
                    serde::de::Error::custom(format!("conditional entry is missing '{value_key}'"))
                })?;
                let item = item_value
                    .as_str()
                    .ok_or_else(|| {
                        serde::de::Error::custom(format!(
                            "conditional entry '{value_key}' must be a string"
                        ))
                    })?
                    .to_string();
                let when = match object.remove("when") {
                    Some(when_value) => Some(
                        crate::platform::When::deserialize(when_value)
                            .map_err(serde::de::Error::custom)?,
                    ),
                    None => None,
                };
                if !object.is_empty() {
                    let keys = object.keys().cloned().collect::<Vec<_>>().join(", ");
                    return Err(serde::de::Error::custom(format!(
                        "conditional entry has unknown field(s): {keys}"
                    )));
                }
                if crate::platform::when_matches_current(when.as_ref())
                    .map_err(serde::de::Error::custom)?
                {
                    result.push(item);
                }
            }
            _ => {
                return Err(serde::de::Error::custom(format!(
                    "conditional entry must be a string or object with '{value_key}'"
                )));
            }
        }
    }
    Ok(result)
}

/// Filesystem configuration in a profile
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilesystemConfig {
    /// Directories with read+write access
    #[serde(default, deserialize_with = "deserialize_conditional_path_vec")]
    pub allow: Vec<String>,
    /// Directories with read-only access
    #[serde(default, deserialize_with = "deserialize_conditional_path_vec")]
    pub read: Vec<String>,
    /// Directories with write-only access
    #[serde(default, deserialize_with = "deserialize_conditional_path_vec")]
    pub write: Vec<String>,
    /// Single files with read+write access
    #[serde(default, deserialize_with = "deserialize_conditional_path_vec")]
    pub allow_file: Vec<String>,
    /// Single files with read-only access
    #[serde(default, deserialize_with = "deserialize_conditional_path_vec")]
    pub read_file: Vec<String>,
    /// Single files with write-only access
    #[serde(default, deserialize_with = "deserialize_conditional_path_vec")]
    pub write_file: Vec<String>,
    /// Single AF_UNIX socket paths — connect only.
    /// Implies read access on the socket path. See issue #685.
    #[serde(default, deserialize_with = "deserialize_conditional_path_vec")]
    pub unix_socket: Vec<String>,
    /// Single AF_UNIX socket paths — connect and bind.
    /// Implies read+write access on the socket path when it exists, or
    /// on its parent directory when it does not yet exist (the normal
    /// `bind(2)` workflow — the syscall creates the socket file).
    /// Dangling symlinks are rejected at grant time. For runtime-generated
    /// filenames (e.g. PID-suffixed paths) prefer `unix_socket_dir_bind`
    /// so the implied fs grant stays scoped to a dedicated directory.
    #[serde(default, deserialize_with = "deserialize_conditional_path_vec")]
    pub unix_socket_bind: Vec<String>,
    /// Directories where any direct-child AF_UNIX socket may be connected to.
    /// Non-recursive. Implies read access on the directory.
    #[serde(default, deserialize_with = "deserialize_conditional_path_vec")]
    pub unix_socket_dir: Vec<String>,
    /// Directories where any direct-child AF_UNIX socket may be connected to
    /// or bound. Non-recursive. Implies read+write access on the directory.
    #[serde(default, deserialize_with = "deserialize_conditional_path_vec")]
    pub unix_socket_dir_bind: Vec<String>,
    /// Directories where any descendant AF_UNIX socket may be connected to.
    /// Recursive. Implies read access on the directory.
    #[serde(default, deserialize_with = "deserialize_conditional_path_vec")]
    pub unix_socket_subtree: Vec<String>,
    /// Directories where any descendant AF_UNIX socket may be connected to or
    /// bound. Recursive. Implies read+write access on the directory.
    #[serde(default, deserialize_with = "deserialize_conditional_path_vec")]
    pub unix_socket_subtree_bind: Vec<String>,
    /// Paths denied filesystem access. Canonical location for deny entries
    /// in the #594 schema; the legacy deny-access key drains here via
    /// `deprecated_schema::LegacyPolicyPatch`.
    #[serde(default, deserialize_with = "deserialize_conditional_path_vec")]
    pub deny: Vec<String>,
    /// Paths that bypass deny rules when paired with an explicit
    /// user-intent grant (e.g. `filesystem.allow` or `--allow`).
    ///
    /// Canonical key per upstream f0abd413 (v0.47.0 / PR #594).
    /// The legacy `override_deny` JSON key is accepted indefinitely
    /// via the serde alias below per D-36-B3 (no hard-deprecation date).
    /// Plan 36-01c (atomic rename): this field is now the canonical Rust
    /// identifier; the serde alias preserves legacy JSON deserialization.
    #[serde(
        default,
        alias = "override_deny",
        deserialize_with = "deserialize_conditional_path_vec"
    )]
    pub bypass_protection: Vec<String>,
    /// Paths whose runtime denials should not be offered as grants in the
    /// interactive save-profile prompt.
    ///
    /// Replayed from upstream `9b07bf7` (v0.52.2 — feat(profile-save):
    /// suppress save-profile prompts for denied paths). This is a UX gate,
    /// not a security gate — paths listed here are STILL DENIED at runtime;
    /// the field only controls whether the path appears as a save candidate
    /// in the interactive prompt. Listed paths produce ZERO new grants and
    /// ZERO new bypass entries when saved.
    ///
    /// Serde alias `ignore` is accepted indefinitely so existing upstream
    /// users who hand-author profiles using either name continue to work
    /// (mirrors the `override_deny → bypass_protection` D-36-B3 alias
    /// discipline). Phase 40 Plan 40-05 (D-20 manual replay; D-19 trailer
    /// upgrade rule did not fire — see plan's `## Disposition resolution`).
    #[serde(
        default,
        alias = "ignore",
        deserialize_with = "deserialize_conditional_path_vec"
    )]
    pub suppress_save_prompt: Vec<String>,
}

/// Commands configuration in a profile — canonical section per upstream
/// f0abd413 (v0.47.0).
///
/// Mirrors the shape precedent of `CapabilitiesConfig` (lines below):
/// `#[derive(...)] #[serde(deny_unknown_fields)]` with `#[serde(default)]`
/// fields. Unknown keys in the JSON `commands` block are rejected at
/// parse time (fail-closed per CLAUDE.md § Fail Secure).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandsConfig {
    /// Commands explicitly allowed for the sandboxed child even when a
    /// deny-group would block them (e.g. `["git", "cargo"]`).
    #[serde(default)]
    pub allow: Vec<String>,
    /// Commands explicitly denied for the sandboxed child, extending the
    /// deny-group command list (e.g. `["rm", "mv"]`).
    #[serde(default)]
    pub deny: Vec<String>,
}

/// AIPC-01 (Phase 18) per-handle-type access widening.
///
/// Widening only — never narrows the hard-coded default-deny. See
/// `nono::supervisor::policy` for the hard-coded defaults that this config
/// extends. Unknown tokens are rejected at parse time via the per-type
/// `from_token` parsers (see `socket_role_from_token`,
/// `pipe_direction_from_token`, `job_object_mask_from_token`,
/// `event_mask_from_token`, `mutex_mask_from_token` below).
///
/// SECURITY NOTE: enabling `terminate` for `job_object` grants the child the
/// ability to terminate process trees IT owns (separate Job Objects the child
/// created or was assigned to). The supervisor's OWN containment Job is
/// REFUSED by a structural runtime guard (`CompareObjectHandles` in
/// `handle_job_object_request`) regardless of this widening — but `terminate`
/// on other Job Objects is accepted as part of the profile author's contract.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AipcConfig {
    /// Socket role tokens to widen the default Connect-only allowlist.
    /// Valid: "connect", "bind", "listen".
    #[serde(default)]
    pub socket: Vec<String>,
    /// Pipe direction tokens to widen the default read-OR-write allowlist.
    /// Valid: "read", "write", "read+write".
    #[serde(default)]
    pub pipe: Vec<String>,
    /// Job Object access tokens to widen the default JOB_OBJECT_QUERY mask.
    /// Valid: "query", "set_attributes", "terminate".
    /// WARNING: see SECURITY NOTE on `AipcConfig`.
    #[serde(default)]
    pub job_object: Vec<String>,
    /// Event access tokens to widen the default SYNCHRONIZE | EVENT_MODIFY_STATE
    /// mask. Valid: "wait", "signal", "both".
    #[serde(default)]
    pub event: Vec<String>,
    /// Mutex access tokens to widen the default SYNCHRONIZE | MUTEX_MODIFY_STATE
    /// mask. Valid: "wait", "release", "both".
    #[serde(default)]
    pub mutex: Vec<String>,
}

/// Wrapper for the `capabilities` block on a `Profile`. Currently carries one
/// optional sub-block (`aipc`); future capability families would land as
/// sibling fields here.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilitiesConfig {
    /// AIPC-01 (Phase 18) per-handle-type access widening. Absent block
    /// (`None`) means the hard-coded defaults from `nono::supervisor::policy`
    /// apply unchanged.
    #[serde(default)]
    pub aipc: Option<AipcConfig>,
}

/// Pre-resolved per-handle-type allowlist (hard-coded default ∪ profile
/// widening). Cheap to clone; passed through to the capability pipe thread
/// via `Arc` per RESEARCH Open Question #3 — pre-resolve to keep the hot
/// dispatcher path branch-free.
///
/// Default values match the D-05 hard-coded defaults: Connect-only socket,
/// read-OR-write pipe (NOT ReadWrite), `JOB_OBJECT_QUERY` only,
/// `SYNCHRONIZE | EVENT_MODIFY_STATE` event, `SYNCHRONIZE |
/// MUTEX_MODIFY_STATE` mutex.
#[derive(Debug, Clone)]
pub struct AipcResolvedAllowlist {
    /// Socket roles allowed for HandleKind::Socket requests.
    pub socket_roles: Vec<nono::supervisor::SocketRole>,
    /// Pipe directions allowed for HandleKind::Pipe requests.
    pub pipe_directions: Vec<nono::supervisor::PipeDirection>,
    /// Resolved access mask for HandleKind::JobObject requests.
    pub job_object_mask: u32,
    /// Resolved access mask for HandleKind::Event requests.
    pub event_mask: u32,
    /// Resolved access mask for HandleKind::Mutex requests.
    pub mutex_mask: u32,
}

impl Default for AipcResolvedAllowlist {
    fn default() -> Self {
        use nono::supervisor::policy;
        Self {
            socket_roles: vec![nono::supervisor::SocketRole::Connect],
            pipe_directions: vec![
                nono::supervisor::PipeDirection::Read,
                nono::supervisor::PipeDirection::Write,
            ],
            job_object_mask: policy::JOB_OBJECT_DEFAULT_MASK,
            event_mask: policy::EVENT_DEFAULT_MASK,
            mutex_mask: policy::MUTEX_DEFAULT_MASK,
        }
    }
}

fn socket_role_from_token(profile_name: &str, tok: &str) -> Result<nono::supervisor::SocketRole> {
    match tok {
        "connect" => Ok(nono::supervisor::SocketRole::Connect),
        "bind" => Ok(nono::supervisor::SocketRole::Bind),
        "listen" => Ok(nono::supervisor::SocketRole::Listen),
        _ => Err(NonoError::ProfileParse(format!(
            "profile '{profile_name}' capabilities.aipc.socket: \
             unknown role token '{tok}' (valid: connect, bind, listen)"
        ))),
    }
}

fn pipe_direction_from_token(
    profile_name: &str,
    tok: &str,
) -> Result<nono::supervisor::PipeDirection> {
    match tok {
        "read" => Ok(nono::supervisor::PipeDirection::Read),
        "write" => Ok(nono::supervisor::PipeDirection::Write),
        "read+write" => Ok(nono::supervisor::PipeDirection::ReadWrite),
        _ => Err(NonoError::ProfileParse(format!(
            "profile '{profile_name}' capabilities.aipc.pipe: \
             unknown direction token '{tok}' (valid: read, write, read+write)"
        ))),
    }
}

fn job_object_mask_from_token(profile_name: &str, tok: &str) -> Result<u32> {
    use nono::supervisor::policy;
    match tok {
        "query" => Ok(policy::JOB_OBJECT_QUERY),
        "set_attributes" => Ok(policy::JOB_OBJECT_SET_ATTRIBUTES),
        "terminate" => Ok(policy::JOB_OBJECT_TERMINATE),
        _ => Err(NonoError::ProfileParse(format!(
            "profile '{profile_name}' capabilities.aipc.job_object: \
             unknown access token '{tok}' (valid: query, set_attributes, terminate). \
             WARNING: 'terminate' on the supervisor's own containment Job is REFUSED \
             by a structural runtime guard — but enabling it for OTHER Job Objects \
             grants the child the ability to terminate process trees it owns."
        ))),
    }
}

fn event_mask_from_token(profile_name: &str, tok: &str) -> Result<u32> {
    use nono::supervisor::policy;
    match tok {
        "wait" => Ok(policy::SYNCHRONIZE),
        "signal" => Ok(policy::EVENT_MODIFY_STATE),
        "both" => Ok(policy::SYNCHRONIZE | policy::EVENT_MODIFY_STATE),
        _ => Err(NonoError::ProfileParse(format!(
            "profile '{profile_name}' capabilities.aipc.event: \
             unknown access token '{tok}' (valid: wait, signal, both)"
        ))),
    }
}

fn mutex_mask_from_token(profile_name: &str, tok: &str) -> Result<u32> {
    use nono::supervisor::policy;
    match tok {
        "wait" => Ok(policy::SYNCHRONIZE),
        // MUTEX_MODIFY_STATE is documented "Reserved for future use" by
        // Microsoft; ReleaseMutex works against SYNCHRONIZE alone today.
        // We include the bit for forward-compat symmetry with EVENT_MODIFY_STATE
        // (see nono::supervisor::policy::MUTEX_MODIFY_STATE doc).
        "release" => Ok(policy::MUTEX_MODIFY_STATE),
        "both" => Ok(policy::SYNCHRONIZE | policy::MUTEX_MODIFY_STATE),
        _ => Err(NonoError::ProfileParse(format!(
            "profile '{profile_name}' capabilities.aipc.mutex: \
             unknown access token '{tok}' (valid: wait, release, both)"
        ))),
    }
}

/// Policy patch configuration in a profile.
///
/// These fields provide explicit subtractive/additive composition on top of
/// inherited groups and existing filesystem configuration.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyPatchConfig {
    /// Group names to remove from the resolved group set.
    #[serde(default)]
    pub exclude_groups: Vec<String>,
    /// Additional read-only directories to allow.
    #[serde(default)]
    pub add_allow_read: Vec<String>,
    /// Additional write-only directories to allow.
    #[serde(default)]
    pub add_allow_write: Vec<String>,
    /// Additional read-write directories to allow.
    #[serde(default)]
    pub add_allow_readwrite: Vec<String>,
    /// Additional deny.access paths to apply.
    #[serde(default)]
    pub add_deny_access: Vec<String>,
    /// Additional commands to block, extending deny.commands from groups.
    /// Useful for blocking specific binaries (e.g. "docker", "kubectl") without
    /// requiring changes to policy.json.
    #[serde(default)]
    pub add_deny_commands: Vec<String>,
    /// Paths to exempt from deny groups.
    /// Each path must also be explicitly granted via `filesystem` or `policy.add_allow_*`.
    /// Does not implicitly grant access; only removes the deny rule.
    ///
    /// **Upstream rename (v0.47.0 / #594, Plan 36-01c):** the canonical JSON key
    /// and Rust identifier is now `bypass_protection`. The legacy `override_deny`
    /// JSON key continues to deserialize via the `#[serde(alias = "override_deny")]`
    /// attribute for indefinite backwards-compat per D-36-B3 (no hard-deprecation
    /// date). `Profile::load_from_path` emits a one-time stderr deprecation warning
    /// when the legacy key is observed (Plan 36-01a `detect_legacy_override_deny_key`).
    #[serde(default, alias = "override_deny")]
    pub bypass_protection: Vec<String>,
}

/// Custom credential route definition for reverse proxy.
///
/// Allows users to define their own credential services in profiles,
/// enabling `--proxy-credential` to work with any API without requiring
/// changes to the built-in `network-policy.json`.
///
/// Supports multiple injection modes:
/// - `header`: Inject into HTTP header with format string (default)
/// - `url_path`: Replace pattern in URL path (e.g., Telegram Bot API `/bot{}/`)
/// - `query_param`: Add/replace query parameter (e.g., `?api_key=...`)
/// - `basic_auth`: HTTP Basic Authentication (credential as `username:password`)
///
/// D-01 compile-time guard: this struct deliberately has no `#[derive(Default)]`
/// and no construction site anywhere in this codebase uses `..Default::default()`
/// — every field is named individually at every literal. That means a field added
/// here without updating every construction site fails to compile (`E0063`,
/// missing field) rather than silently defaulting. This is what makes the
/// `Option<T>` migration on `inject_mode`/`inject_header` (below) impossible to
/// half-apply: a stray un-updated call site is a build break, not a silent bug.
/// Live-verified 2026-08-08: temporarily adding `pub _bite_proof_probe: Option<bool>`
/// here and running `cargo build -p nono-sandbox-cli` failed with `E0063` naming
/// every un-updated `CustomCredentialDef { .. }` literal; removing the field
/// restored a clean build. See 115-01-SUMMARY.md for the full transcript.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomCredentialDef {
    /// Upstream URL to proxy requests to (e.g., "https://api.telegram.org")
    pub upstream: String,
    /// Keystore account name for the credential (e.g., "telegram_bot_token").
    /// PROF-03 (Phase 22): now Optional — `auth` is the alternative for
    /// OAuth2 client_credentials flows. credential_key and auth are mutually
    /// exclusive (validated at profile-load time).
    #[serde(default)]
    pub credential_key: Option<String>,
    /// PROF-03 (Phase 22): Optional OAuth2 client_credentials configuration.
    /// When present, the proxy handles token exchange automatically instead
    /// of using a static credential from the keystore. Mutually exclusive
    /// with `credential_key` — use one or the other.
    ///
    /// Validation at profile-load time:
    /// - `token_url` must be HTTPS (http only for loopback) — fail-closed
    ///   via `NonoError::ProfileParse` per CLAUDE.md "Fail Secure".
    /// - `client_id` and `client_secret` must not be empty.
    /// - `client_secret` may be a `keyring://`, `env://`, `file://`, or
    ///   `op://` URI; resolution happens at proxy startup via
    ///   `nono::keystore::load_secret`.
    ///
    /// The actual OAuth2 token-exchange client lands in Plan 22-04 (OAUTH).
    #[serde(default)]
    pub auth: Option<OAuth2Config>,
    /// Injection mode (default: "header"). `None` means "not set on this
    /// literal" — at merge time this is the signal that a `platform_overrides`
    /// child block did not redefine injection mode and should inherit the
    /// base's value (D-01); at the production consumer site it resolves via
    /// `.unwrap_or_default()`.
    #[serde(default)]
    pub inject_mode: Option<InjectMode>,

    // --- Header mode fields ---
    /// HTTP header to inject the credential into (default: "Authorization")
    /// Only used when inject_mode is "header". `None` means "not set on this
    /// literal" — same inheritance signal as `inject_mode` above; resolves via
    /// `.unwrap_or_else(default_inject_header)` at the production consumer site.
    #[serde(default)]
    pub inject_header: Option<String>,
    /// How the injected header value is built (`{}` is replaced by the secret). Only when `inject_mode` is header.
    ///
    /// If you set this field, that whole string is used as-is — `Authorization` or any other header.
    ///
    /// If you omit it: an `Authorization` header (any capitalization) defaults to `Bearer {}`; any other header defaults to `{}` (secret only, no prefix).
    #[serde(default)]
    pub credential_format: Option<String>,

    // --- URL path mode fields ---
    /// Pattern to match in incoming URL path. Use {} as placeholder for phantom token.
    /// Example: "/bot{}/" matches "/bot<token>/getMe"
    /// Only used when inject_mode is "url_path".
    #[serde(default)]
    pub path_pattern: Option<String>,
    /// Pattern for outgoing URL path. Use {} as placeholder for real credential.
    /// Defaults to same as path_pattern if not specified.
    /// Only used when inject_mode is "url_path".
    #[serde(default)]
    pub path_replacement: Option<String>,

    // --- Query param mode fields ---
    /// Name of the query parameter to add/replace with the credential.
    /// Only used when inject_mode is "query_param".
    #[serde(default)]
    pub query_param_name: Option<String>,

    /// Explicit environment variable name for the phantom token (e.g., "OPENAI_API_KEY").
    ///
    /// When set, the proxy uses this as the SDK API key env var instead of
    /// deriving it from `credential_key.to_uppercase()`. Required when
    /// `credential_key` is a URI manager reference (`op://`,
    /// `apple-password://`, or `file://`).
    #[serde(default)]
    pub env_var: Option<String>,

    /// Optional L7 endpoint rules for method+path filtering.
    /// When non-empty, only matching method+path combinations are allowed.
    #[serde(default)]
    pub endpoint_rules: Vec<nono_proxy::config::EndpointRule>,

    /// Optional path to a PEM-encoded CA certificate file for upstream TLS.
    ///
    /// When set, the proxy trusts this CA in addition to the system roots
    /// when connecting to the upstream for this route. Required for upstreams
    /// with self-signed or private CA certificates (e.g., Kubernetes API servers).
    ///
    /// Supports absolute paths and tilde (`~/…`) expansion. Relative paths
    /// resolve against the working directory; prefer absolute paths to avoid
    /// ambiguity.
    #[serde(default)]
    pub tls_ca: Option<String>,

    /// Optional AWS SigV4 signing configuration.
    ///
    /// When present, the proxy will sign outbound requests with AWS SigV4
    /// credentials resolved from the configured profile (or the default
    /// credential chain). Mutually exclusive with `credential_key` and `auth`.
    #[serde(default)]
    pub aws_auth: Option<nono_proxy::config::AwsAuthConfig>,

    /// SPIFFE/SPIRE Workload API auth. Mutually exclusive with
    /// `credential_key`, `auth`, and `aws_auth`.
    #[serde(default)]
    pub spiffe: Option<nono_proxy::config::SpiffeAuthConfig>,

    /// Declarative sandboxed OAuth capture (SEC-02, Phase 114). Unlike
    /// `credential_key`/`auth`/`aws_auth`/`spiffe` (request-direction:
    /// inject a credential into outbound requests), `capture` is
    /// response-direction — it rewrites real tokens out of inbound
    /// responses before they reach the sandboxed client. This is a
    /// deliberate design decision: `capture` composes with the
    /// request-direction fields above rather than being mutually
    /// exclusive with them, and a route may declare ONLY `capture` with no
    /// other auth mechanism set (the primary use case, a bare
    /// token-endpoint route). Do not add this field to the mutual-exclusion
    /// checks in `validate_custom_credential()` by reflexive analogy.
    #[serde(default)]
    pub capture: Option<nono_proxy::config::CaptureConfig>,

    /// Optional per-route rate limit (Phase 122 NETH-05, D-14). Bounds are
    /// enforced at profile load by `validate_profile_custom_credentials`
    /// using the proxy crate's caps; the value is mapped into
    /// `ProxyConfig.route_rate_limits` keyed by this credential's route
    /// prefix. Unknown keys are rejected.
    #[serde(default)]
    pub rate_limit: Option<nono_proxy::rate_limit::RouteRateLimitConfig>,
}

pub(crate) fn default_inject_header() -> String {
    "Authorization".to_string()
}

/// Check if a character is a valid HTTP token character per RFC 7230.
fn is_http_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(
            c,
            '!' | '#'
                | '$'
                | '%'
                | '&'
                | '\''
                | '*'
                | '+'
                | '-'
                | '.'
                | '^'
                | '_'
                | '`'
                | '|'
                | '~'
        )
}

/// Validate a credential key.
///
/// Accepts either:
/// - A bare keyring account name (alphanumeric + underscores only)
/// - A 1Password `op://` URI (validated by `nono::keystore::validate_op_uri`)
/// - An Apple Passwords `apple-password://` URI
/// - A `file://` URI pointing to an absolute path (validated by `nono::keystore::validate_file_uri`)
/// - An `env://` URI referencing a host environment variable (validated by `nono::keystore::validate_env_uri`)
/// - A `keyring://` URI (validated by `nono::keystore::validate_keyring_uri`)
fn validate_credential_key(context_name: &str, key: &str) -> Result<()> {
    if key.is_empty() {
        return Err(NonoError::ProfileParse(format!(
            "credential_key for custom credential '{}' cannot be empty",
            context_name
        )));
    }

    if nono::keystore::is_op_uri(key) {
        nono::keystore::validate_op_uri(key).map_err(|e| {
            NonoError::ProfileParse(format!(
                "invalid 1Password URI for custom credential '{}': {}",
                context_name, e
            ))
        })
    } else if nono::keystore::is_apple_password_uri(key) {
        nono::keystore::validate_apple_password_uri(key).map_err(|e| {
            NonoError::ProfileParse(format!(
                "invalid Apple Passwords URI for custom credential '{}': {}",
                context_name, e
            ))
        })
    } else if nono::keystore::is_file_uri(key) {
        nono::keystore::validate_file_uri(key).map_err(|e| {
            NonoError::ProfileParse(format!(
                "invalid file:// URI for custom credential '{}': {}",
                context_name, e
            ))
        })
    } else if nono::keystore::is_env_uri(key) {
        nono::keystore::validate_env_uri(key).map_err(|e| {
            NonoError::ProfileParse(format!(
                "invalid env:// URI for custom credential '{}': {}",
                context_name, e
            ))
        })
    } else if nono::keystore::is_keyring_uri(key) {
        nono::keystore::validate_keyring_uri(key).map_err(|e| {
            NonoError::ProfileParse(format!(
                "invalid keyring:// URI for custom credential '{}': {}",
                context_name, e
            ))
        })
    } else {
        if !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(NonoError::ProfileParse(format!(
                "credential_key '{}' for custom credential '{}' must contain only \
                 alphanumeric characters and underscores (or use op:// / apple-password:// / file:// / env:// / keyring:// URI)",
                key, context_name
            )));
        }
        Ok(())
    }
}

/// Validate a custom credential definition for security issues.
///
/// Checks:
/// - `credential_key` must be alphanumeric + underscores only, or a valid
///   `op://` / `apple-password://` / `file://` / `env://` URI
/// - `upstream` must be HTTPS (or HTTP for loopback only)
/// - Mode-specific validation:
///   - `header`: inject_header must be valid HTTP token; effective format (see field doc) must not contain CR/LF
///   - `url_path`: path_pattern required, no CRLF in patterns
///   - `query_param`: query_param_name required, valid query param name
///   - `basic_auth`: no additional required fields
fn validate_custom_credential(name: &str, cred: &CustomCredentialDef) -> Result<()> {
    // D-13 (Phase 115, DRAIN-04): AWS SigV4 signing is not yet implemented in
    // this fork — reverse.rs's aws_route branch unconditionally 501s at
    // request time on every path, so accepting an aws_auth-bearing
    // credential at load time and only discovering the 501 at request time
    // is exactly the "validates but doesn't work" violation DRAIN-04 names.
    // Reject unconditionally, regardless of what else is set on the
    // credential — this supersedes (and makes moot) the mutual-exclusion
    // check this arm used to be; a future UPST absorb of real SigV4 must
    // un-reject this (see 108-DIVERGENCE-LEDGER.md).
    if cred.aws_auth.is_some() {
        return Err(NonoError::ProfileParse(format!(
            "custom credential '{}' declares 'aws_auth', but AWS SigV4 signing is not yet \
             implemented in this fork; remove 'aws_auth' or use another credential mechanism",
            name
        )));
    }

    // PROF-03 (Phase 22): Mutual exclusion of credential_key and auth.
    if cred.credential_key.is_some() && cred.auth.is_some() {
        return Err(NonoError::ProfileParse(format!(
            "custom credential '{}' has both 'credential_key' and 'auth' set; \
             these are mutually exclusive — use one or the other",
            name
        )));
    }

    // NET-02 (Phase 113): spiffe is mutually exclusive with every other auth
    // mechanism on the same custom credential.
    if cred.spiffe.is_some()
        && (cred.credential_key.is_some() || cred.auth.is_some() || cred.aws_auth.is_some())
    {
        return Err(NonoError::ProfileParse(format!(
            "custom credential '{}' has 'spiffe' set together with 'credential_key', 'auth' \
             (oauth2), or 'aws_auth'; spiffe is mutually exclusive with all other auth fields",
            name
        )));
    }

    // At least one of credential_key, auth, aws_auth, spiffe, or capture
    // must be set. capture is response-direction and does NOT join the
    // mutual-exclusion checks above (see the field doc on
    // CustomCredentialDef.capture) — a route with only capture set (no
    // other auth mechanism) is valid, so it is included here as a valid
    // alternative rather than as an exclusion arm.
    if cred.credential_key.is_none()
        && cred.auth.is_none()
        && cred.aws_auth.is_none()
        && cred.spiffe.is_none()
        && cred.capture.is_none()
    {
        return Err(NonoError::ProfileParse(format!(
            "custom credential '{}' must have either 'credential_key', 'auth', 'aws_auth', \
             'spiffe', or 'capture' set",
            name
        )));
    }

    // SEC-02 (Phase 114): validate a declared capture config's field paths
    // and max_response_bytes cap at profile-load time (D-12, T-114-10,
    // T-114-11) — never silently accept a malformed or over-large capture
    // declaration.
    if let Some(ref capture) = cred.capture {
        crate::profile::credential_provider::validate_capture_config(name, capture)?;
    }

    // PROF-03 (Phase 22): Validate OAuth2 auth if present. token_url HTTPS-only
    // (loopback exception) is the fail-closed mechanism per CLAUDE.md
    // "Fail Secure" / threat T-22-01-02.
    if let Some(ref auth) = cred.auth {
        validate_oauth2_auth(name, auth)?;
    }

    // Validate aws_auth if present.
    if let Some(ref aws) = cred.aws_auth {
        validate_aws_auth(name, aws)?;
    }

    // NET-02 (Phase 113): validate spiffe's inject_header the same way
    // credential_key-based header-mode routes are validated.
    if let Some(nono_proxy::config::SpiffeAuthConfig::Jwt {
        ref inject_header, ..
    }) = cred.spiffe
    {
        validate_header_name(name, inject_header)?;
    }

    // Validate credential_key only when set (Optional from PROF-03 onward).
    if let Some(ref key) = cred.credential_key {
        validate_credential_key(name, key)?;

        // URI manager references (except env://) cannot be meaningfully
        // uppercased into an env var name, so env_var is required for them.
        // env:// is exempt: the var name is derived from the URI itself.
        if (nono::keystore::is_op_uri(key)
            || nono::keystore::is_apple_password_uri(key)
            || nono::keystore::is_file_uri(key)
            || nono::keystore::is_keyring_uri(key))
            && cred.env_var.is_none()
        {
            return Err(NonoError::ProfileParse(format!(
                "env_var is required for custom credential '{}' when credential_key is a URI \
                 manager reference (op://, apple-password://, file://, or keyring://); \
                 set it to the SDK API key env var name (e.g., \"OPENAI_API_KEY\")",
                name
            )));
        }
    }

    // Validate env_var format if specified
    if let Some(ref ev) = cred.env_var {
        if ev.is_empty() {
            return Err(NonoError::ProfileParse(format!(
                "env_var for custom credential '{}' cannot be empty",
                name
            )));
        }
        if !ev.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(NonoError::ProfileParse(format!(
                "env_var '{}' for custom credential '{}' must contain only \
                 alphanumeric characters and underscores",
                ev, name
            )));
        }
    }

    // Validate upstream URL (HTTPS required, HTTP only for loopback)
    validate_upstream_url(&cred.upstream, name)?;

    // Mode-specific validation only applies to credential_key-based routes.
    // OAuth2 routes always inject as Bearer header (no per-mode validation).
    if cred.credential_key.is_some() {
        match cred.inject_mode.clone().unwrap_or_default() {
            InjectMode::Header => {
                validate_header_mode(name, cred)?;
            }
            InjectMode::UrlPath => {
                validate_url_path_mode(name, cred)?;
            }
            InjectMode::QueryParam => {
                validate_query_param_mode(name, cred)?;
            }
            InjectMode::BasicAuth => {
                // No additional required fields for basic_auth mode
                // Credential value is expected to be "username:password" format
            }
        }
    }

    // Fork divergence: upstream has `cred.proxy` (ProxyInjectConfig) field and
    // `validate_proxy_override` function here. Fork's CustomCredentialDef does not
    // yet have the `proxy` field — deferred to a future plan that ports ProxyInjectConfig.
    Ok(())
}

/// Validate OAuth2 client_credentials auth configuration.
///
/// PROF-03 (Phase 22) — fail-closed checks at profile load time:
/// - `token_url` must be HTTPS (http only for loopback addresses) per
///   CLAUDE.md "Fail Secure" + threat T-22-01-02 (BLOCKING). Reuses the
///   existing `validate_upstream_url` mechanism for semantic equivalence.
/// - `client_id` must not be empty.
/// - `client_secret` must not be empty. Plain values, `keyring://`, `env://`,
///   `file://`, and `op://` URIs are all accepted at this layer; the actual
///   secret resolution happens at proxy startup (Plan 22-04 OAUTH scope).
fn validate_oauth2_auth(name: &str, auth: &OAuth2Config) -> Result<()> {
    // token_url: HTTPS or loopback HTTP (fail-closed against MITM downgrade).
    validate_upstream_url(&auth.token_url, &format!("{}/auth.token_url", name))?;

    // NET-02 (Phase 113): a RFC 7523 client_assertion (currently only a SPIFFE
    // JWT-SVID) is an alternative to client_id/client_secret — validate its
    // own required subfields instead of requiring the plain-credential pair.
    if let Some(ref assertion) = auth.client_assertion {
        match assertion {
            nono_proxy::config::ClientAssertionConfig::SpiffeJwt {
                workload_api_socket,
                audience,
                ..
            } => {
                if workload_api_socket.is_empty() {
                    return Err(NonoError::ProfileParse(format!(
                        "auth.client_assertion.workload_api_socket for custom credential '{}' \
                         cannot be empty",
                        name
                    )));
                }
                if audience.is_empty() {
                    return Err(NonoError::ProfileParse(format!(
                        "auth.client_assertion.audience for custom credential '{}' cannot be \
                         empty",
                        name
                    )));
                }
            }
        }
        // #1607: an assertion is mutually exclusive with a plain
        // client_id/client_secret pair; co-set values are an ambiguous auth path.
        if !auth.client_id.is_empty() || !auth.client_secret.is_empty() {
            return Err(NonoError::ProfileParse(format!(
                "auth for custom credential '{}' sets 'client_assertion' together with                  'client_id' or 'client_secret'; these are mutually exclusive — use either                  client_assertion or the client_id/client_secret pair",
                name
            )));
        }
        return Ok(());
    }

    // D-14 (Phase 115, DRAIN-04): plain OAuth2 client_credentials (no
    // client_assertion) has no route-wiring implementation in this fork.
    // RESEARCH Q2 traced this at source: CredentialStore::load's oauth2
    // branch (credential.rs:296-384) only handles
    // Some(ClientAssertionConfig::SpiffeJwt {..}) — a plain
    // client_id/client_secret route is inserted into none of
    // credentials/aws_routes/spiffe_assertion_routes, so dispatch falls
    // through to the no-credential branch and forwards the request to
    // upstream with ZERO token injection: worse than a 501, since it
    // silently degrades rather than failing loudly. Reject at
    // config-validation time on the same rule as D-13 rather than let a
    // profile author believe a credential is configured when it is not.
    if auth.client_assertion.is_none() {
        return Err(NonoError::ProfileParse(format!(
            "auth for custom credential '{}' declares plain OAuth2 client_credentials (no \
             client_assertion), which has no route-wiring implementation in this fork and would \
             silently forward requests with no token injection; configure client_assertion \
             (SPIFFE JWT) or remove this credential",
            name
        )));
    }

    if auth.client_id.is_empty() {
        return Err(NonoError::ProfileParse(format!(
            "auth.client_id for custom credential '{}' cannot be empty",
            name
        )));
    }

    if auth.client_secret.is_empty() {
        return Err(NonoError::ProfileParse(format!(
            "auth.client_secret for custom credential '{}' cannot be empty",
            name
        )));
    }

    // CL-03-M (Phase 22 review): warn (don't fail) when client_secret looks
    // like a literal value rather than a credential URI. The schema documents
    // `keyring://`, `env://`, `file://`, and `op://` as the recommended
    // patterns; a plain literal is accepted but is a leak vector if the
    // profile JSON is committed or shared. Emit a soft warning so the user
    // sees it without breaking valid (but inadvisable) configurations.
    if !auth.client_secret.contains("://") {
        tracing::warn!(
            "custom credential '{}' has a literal auth.client_secret value (no URI scheme). \
             Prefer keyring://, env://, file://, or op:// URIs to avoid committing secrets to disk.",
            name
        );
    }

    Ok(())
}

/// Validate AWS SigV4 signing configuration subfields.
///
/// - `profile`: non-empty, no whitespace (whitespace breaks the AWS INI config
///   parser). Mixed case is allowed — profile names are case-sensitive.
/// - `region` / `service`: non-empty, lowercase, no whitespace. The SigV4
///   credential scope requires lowercase region and service codes.
fn validate_aws_auth(name: &str, aws: &nono_proxy::config::AwsAuthConfig) -> Result<()> {
    if let Some(ref profile) = aws.profile {
        if profile.is_empty() || profile.contains(char::is_whitespace) {
            return Err(NonoError::ProfileParse(format!(
                "aws_auth.profile for custom credential '{}' must be a non-empty string \
                 with no whitespace; omit the field to use the default credential chain",
                name
            )));
        }
    }

    if let Some(ref region) = aws.region {
        if region.is_empty()
            || region.contains(char::is_whitespace)
            || region.chars().any(|c| c.is_uppercase())
        {
            return Err(NonoError::ProfileParse(format!(
                "aws_auth.region for custom credential '{}' must be a non-empty, \
                 lowercase string with no whitespace (e.g., \"us-east-1\")",
                name
            )));
        }
    }

    if let Some(ref service) = aws.service {
        if service.is_empty()
            || service.contains(char::is_whitespace)
            || service.chars().any(|c| c.is_uppercase())
        {
            return Err(NonoError::ProfileParse(format!(
                "aws_auth.service for custom credential '{}' must be a non-empty, \
                 lowercase string with no whitespace (e.g., \"bedrock\", \"s3\")",
                name
            )));
        }
    }

    Ok(())
}

/// Validate an HTTP header name (RFC 7230 token) used for credential
/// injection. Extracted from `validate_header_mode` (Phase 113 / NET-02) so
/// `spiffe` routes can reuse the same check without going through the
/// `credential_key`-specific validation path.
fn validate_header_name(cred_name: &str, header: &str) -> Result<()> {
    if header.is_empty() {
        return Err(NonoError::ProfileParse(format!(
            "inject_header for custom credential '{}' cannot be empty",
            cred_name
        )));
    }
    if !header.chars().all(is_http_token_char) {
        return Err(NonoError::ProfileParse(format!(
            "inject_header '{}' for custom credential '{}' contains invalid characters; \
             header names must be valid HTTP tokens (alphanumeric and !#$%&'*+-.^_`|~)",
            header, cred_name
        )));
    }
    Ok(())
}

/// Validate header injection mode fields.
fn validate_header_mode(name: &str, cred: &CustomCredentialDef) -> Result<()> {
    // `inject_header` is `Option<String>` (D-01) — an omitted value inherits
    // via `.or(base)` at merge time; at validation time it resolves the same
    // way the production consumer (`network_policy.rs`) does.
    let effective_header = cred
        .inject_header
        .clone()
        .unwrap_or_else(default_inject_header);

    // Validate inject_header (RFC 7230 token)
    validate_header_name(name, &effective_header)?;

    // Validate effective credential_format (no CRLF injection)
    let effective_format = nono_proxy::config::resolved_credential_format(
        effective_header.as_str(),
        cred.credential_format.as_deref(),
    );
    if effective_format.contains('\r') || effective_format.contains('\n') {
        return Err(NonoError::ProfileParse(format!(
            "credential_format for custom credential '{}' contains invalid CRLF characters; \
             this could enable header injection attacks",
            name
        )));
    }

    Ok(())
}

/// Validate URL path injection mode fields.
fn validate_url_path_mode(name: &str, cred: &CustomCredentialDef) -> Result<()> {
    // path_pattern is required for url_path mode
    let pattern = cred.path_pattern.as_ref().ok_or_else(|| {
        NonoError::ProfileParse(format!(
            "path_pattern is required for custom credential '{}' with inject_mode 'url_path'",
            name
        ))
    })?;

    // Pattern must contain {} placeholder
    if !pattern.contains("{}") {
        return Err(NonoError::ProfileParse(format!(
            "path_pattern '{}' for custom credential '{}' must contain {{}} placeholder for the token",
            pattern, name
        )));
    }

    // No CRLF in pattern
    if pattern.contains('\r') || pattern.contains('\n') {
        return Err(NonoError::ProfileParse(format!(
            "path_pattern for custom credential '{}' contains invalid CRLF characters",
            name
        )));
    }

    // Validate path_replacement if specified
    if let Some(replacement) = &cred.path_replacement {
        if !replacement.contains("{}") {
            return Err(NonoError::ProfileParse(format!(
                "path_replacement '{}' for custom credential '{}' must contain {{}} placeholder",
                replacement, name
            )));
        }
        if replacement.contains('\r') || replacement.contains('\n') {
            return Err(NonoError::ProfileParse(format!(
                "path_replacement for custom credential '{}' contains invalid CRLF characters",
                name
            )));
        }
    }

    Ok(())
}

/// Validate query parameter injection mode fields.
fn validate_query_param_mode(name: &str, cred: &CustomCredentialDef) -> Result<()> {
    // query_param_name is required for query_param mode
    let param_name = cred.query_param_name.as_ref().ok_or_else(|| {
        NonoError::ProfileParse(format!(
            "query_param_name is required for custom credential '{}' with inject_mode 'query_param'",
            name
        ))
    })?;

    // Validate query param name (alphanumeric + underscore + hyphen)
    if param_name.is_empty() {
        return Err(NonoError::ProfileParse(format!(
            "query_param_name for custom credential '{}' cannot be empty",
            name
        )));
    }
    if !param_name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(NonoError::ProfileParse(format!(
            "query_param_name '{}' for custom credential '{}' must contain only \
             alphanumeric characters, underscores, and hyphens",
            param_name, name
        )));
    }

    Ok(())
}

/// Validate an upstream URL for security.
///
/// HTTP is only allowed for loopback addresses:
/// - `localhost` (hostname)
/// - `127.0.0.0/8` (IPv4 loopback range)
/// - `::1` (IPv6 loopback)
/// - `0.0.0.0` (unspecified IPv4, binds to all interfaces)
/// - `::` (unspecified IPv6)
fn validate_upstream_url(url: &str, service_name: &str) -> Result<()> {
    let parsed = url::Url::parse(url).map_err(|e| {
        NonoError::ProfileParse(format!(
            "Invalid upstream URL for custom credential '{}': {}",
            service_name, e
        ))
    })?;

    match parsed.scheme() {
        "https" => Ok(()),
        "http" => {
            // OAUTH-02 security tightening (Plan 22-04, ports semantic of
            // upstream 0c990116): HTTP upstreams are permitted ONLY for
            // explicit loopback addresses (127.0.0.0/8, ::1, "localhost").
            // Unspecified addresses (0.0.0.0, ::) are REJECTED — binding
            // an insecure http upstream to all interfaces would expose it
            // to the local network. Per CLAUDE.md "Fail Secure".
            //
            // For IPv6 addresses, url::Url returns the address in host()
            // but host_str() may include brackets. We need to handle both cases.
            let is_loopback = match parsed.host() {
                Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
                Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
                Some(url::Host::Domain(domain)) => domain == "localhost",
                None => false,
            };

            if is_loopback {
                Ok(())
            } else {
                Err(NonoError::ProfileParse(format!(
                    "Upstream URL for custom credential '{}' must use HTTPS \
                     (HTTP only allowed for loopback addresses, not unspecified \
                     addresses like 0.0.0.0 or ::): {}",
                    service_name, url
                )))
            }
        }
        scheme => Err(NonoError::ProfileParse(format!(
            "Upstream URL for custom credential '{}' must use HTTPS, got scheme '{}': {}",
            service_name, scheme, url
        ))),
    }
}

/// Validate all custom credentials in a profile.
fn validate_profile_custom_credentials(profile: &Profile) -> Result<()> {
    for (name, cred) in &profile.network.custom_credentials {
        validate_custom_credential(name, cred)?;
        if let Some(limit) = &cred.rate_limit {
            validate_custom_credential_rate_limit(name, limit)?;
        }
    }
    Ok(())
}

/// NETH-05 (Phase 122, D-14): bound-check a profile-declared per-route rate
/// limit at load time using the proxy crate's caps (single source of truth).
///
/// Errors name the route id and the field only — never the credential
/// reference, env var, or any limit-derived secret text.
fn validate_custom_credential_rate_limit(
    name: &str,
    limit: &nono_proxy::rate_limit::RouteRateLimitConfig,
) -> Result<()> {
    use nono_proxy::rate_limit::{MAX_RATE_LIMIT_BURST, MAX_RATE_LIMIT_RPM};
    if limit.requests_per_minute == 0 || limit.requests_per_minute > MAX_RATE_LIMIT_RPM {
        return Err(NonoError::ProfileParse(format!(
            "custom credential '{name}': rate_limit.requests_per_minute must be in \
             1..={MAX_RATE_LIMIT_RPM}"
        )));
    }
    if limit.burst == 0 || limit.burst > MAX_RATE_LIMIT_BURST {
        return Err(NonoError::ProfileParse(format!(
            "custom credential '{name}': rate_limit.burst must be in 1..={MAX_RATE_LIMIT_BURST}"
        )));
    }
    Ok(())
}

/// Validate env_credentials keys in a profile.
///
/// Keys can be keyring account names, `op://` URIs, `apple-password://` URIs,
/// `env://` URIs, or `file://` URIs.
/// Keyring account names are validated at load time by the keyring crate itself,
/// but URI entries need structural validation upfront.
fn validate_env_credential_keys(profile: &Profile) -> Result<()> {
    for (key, value) in &profile.env_credentials.mappings {
        if nono::keystore::is_op_uri(key) {
            nono::keystore::validate_op_uri(key).map_err(|e| {
                NonoError::ProfileParse(format!("invalid 1Password URI in env_credentials: {}", e))
            })?;
        } else if nono::keystore::is_apple_password_uri(key) {
            nono::keystore::validate_apple_password_uri(key).map_err(|e| {
                NonoError::ProfileParse(format!(
                    "invalid Apple Passwords URI in env_credentials: {}",
                    e
                ))
            })?;
        } else if nono::keystore::is_env_uri(key) {
            nono::keystore::validate_env_uri(key).map_err(|e| {
                NonoError::ProfileParse(format!("invalid env:// URI in env_credentials: {}", e))
            })?;
        } else if nono::keystore::is_file_uri(key) {
            nono::keystore::validate_file_uri(key).map_err(|e| {
                NonoError::ProfileParse(format!("invalid file:// URI in env_credentials: {}", e))
            })?;
        } else if nono::keystore::is_keyring_uri(key) {
            nono::keystore::validate_keyring_uri(key).map_err(|e| {
                NonoError::ProfileParse(format!("invalid keyring:// URI in env_credentials: {}", e))
            })?;
        }
        // Validate destination env var name against dangerous blocklist
        nono::validate_destination_env_var(value).map_err(|e| {
            NonoError::ProfileParse(format!(
                "invalid destination env var '{}' in env_credentials: {}",
                value, e
            ))
        })?;
    }
    Ok(())
}

/// Parse-time validator for the AIPC-01 (Phase 18) `capabilities.aipc` block.
///
/// Calls `Profile::resolve_aipc_allowlist` and discards the result. The call
/// itself runs the per-type `from_token` parsers, surfacing unknown-token
/// errors with verbose `NonoError::ProfileParse` reasons. Wired into
/// `parse_profile_file` so the rejection happens at profile load time, not
/// at the first capability request.
fn validate_profile_aipc_tokens(profile: &Profile) -> Result<()> {
    let _ = profile.resolve_aipc_allowlist()?;
    Ok(())
}

/// D-06 (#1415): reject a `no_proxy` entry that overlaps an `allow_domain`
/// entry. `no_proxy` is a declared proxy-bypass surface in a default-deny
/// tool — an entry overlapping an explicitly allowed host would silently
/// defeat filtering for that host, which is a genuine security regression,
/// not a convenience trade-off.
///
/// Called from BOTH `parse_profile_bytes` and `parse_profile_file` (catches
/// the direct, same-file overlap case at raw-parse time) AND from
/// `finalize_profile` (catches the `extends`-inherited case, since
/// `finalize_profile` always receives the fully `resolve_extends`-merged
/// profile — see `load_from_file`). A guard placed only at raw-parse time
/// would miss a child profile's `no_proxy` overlapping a base profile's
/// `allow_domain`, since each file is validated independently before the
/// merge; a guard placed only in `finalize_profile` would still catch that
/// case, but running it at all three sites matches the placement of the
/// other profile-level validators and fails as early as possible for the
/// common (non-`extends`) case.
///
/// Uses `nono_proxy::config::no_proxy_entry_overlaps_host_pattern` (Plan
/// 109-02's proxy-crate validator) so the profile-parse-time overlap
/// semantics stay identical to the proxy-crate's own runtime overlap check.
/// D-17/D-02: reject malformed `diagnostics.redaction.extra_env_vars` patterns
/// at profile load, naming the offending pattern.
fn validate_profile_redaction(profile: &Profile) -> Result<()> {
    for pattern in &profile.diagnostics.redaction.extra_env_vars {
        nono::env_glob::validate_env_var_glob(pattern.trim()).map_err(|e| {
            NonoError::ProfileParse(format!(
                "diagnostics.redaction.extra_env_vars entry '{pattern}' is invalid: {e}"
            ))
        })?;
    }
    Ok(())
}

/// D-09 / D-18: reject unsafe path syntax and allow-side globs at profile load.
fn validate_profile_path_patterns(profile: &Profile) -> Result<()> {
    validate_path_pattern_entries(profile, cfg!(target_os = "windows"))
}

fn validate_path_pattern_entries(profile: &Profile, windows: bool) -> Result<()> {
    // The metacharacter predicates (verbatim `\\?\` prefix handling included)
    // are shared with the CLI deny gate and the daemon resolver through
    // `deny_model` (R2 IN-04).
    use crate::deny_model::{body_has_glob_meta, deny_body_has_rejected_meta};

    let fs = &profile.filesystem;
    let deny_entries = fs.deny.iter().chain(profile.policy.add_deny_access.iter());
    for pattern in deny_entries {
        if windows {
            if let Some(rule) = nono::windows_path_syntax_violation(pattern) {
                let extra = if rule == nono::WindowsPathViolation::ShortName {
                    "; real names such as 'backup~1' are also refused (fail-closed overreach)"
                } else {
                    ""
                };
                return Err(NonoError::ProfileParse(format!(
                    "filesystem.deny entry {pattern:?}: {rule}{extra}"
                )));
            }
        }
        if deny_body_has_rejected_meta(pattern) {
            return Err(NonoError::ProfileParse(format!(
                "filesystem.deny entry {pattern:?}: only '*' and '**' are supported \
                 glob wildcards; '?', '[', ']', '{{' and '}}' are rejected (D-11)"
            )));
        }
    }

    let allow_fields: [(&str, &Vec<String>); 9] = [
        ("filesystem.allow", &fs.allow),
        ("filesystem.read", &fs.read),
        ("filesystem.write", &fs.write),
        ("filesystem.allow_file", &fs.allow_file),
        ("filesystem.read_file", &fs.read_file),
        ("filesystem.write_file", &fs.write_file),
        // WR-02: the policy-level grant patches are allow fields too.
        ("policy.add_allow_read", &profile.policy.add_allow_read),
        ("policy.add_allow_write", &profile.policy.add_allow_write),
        (
            "policy.add_allow_readwrite",
            &profile.policy.add_allow_readwrite,
        ),
    ];
    for (field, entries) in allow_fields {
        for entry in entries {
            if body_has_glob_meta(entry) {
                return Err(NonoError::ProfileParse(format!(
                    "{field} entry {entry:?}: glob is deny-only (D-18); \
                     wildcard characters are not permitted in grants"
                )));
            }
        }
    }
    Ok(())
}

fn validate_profile_no_proxy(profile: &Profile) -> Result<()> {
    for no_proxy_entry in &profile.network.no_proxy {
        for allow in &profile.network.allow_domain {
            let host = allow.domain();
            if nono_proxy::config::no_proxy_entry_overlaps_host_pattern(no_proxy_entry, host) {
                return Err(NonoError::ProfileParse(format!(
                    "network.no_proxy entry '{no_proxy_entry}' overlaps network.allow_domain \
                     entry '{host}' — a no_proxy bypass cannot cover a host explicitly allowed \
                     through the proxy (D-06). Remove the no_proxy entry, or remove the \
                     overlapping allow_domain entry, including any inherited via `extends`."
                )));
            }
        }
    }
    Ok(())
}

/// NETH-03 (D-06, D-12): reject malformed `allow_domain` / `deny_domain` /
/// `no_proxy` / `upstream_bypass` entries at profile load time.
///
/// `allow_domain` and `deny_domain` run through the SAME core parsers as the
/// proxy (`parse_allow_entry` / `parse_deny_entry`, via the network-policy
/// validators), so `nono profile validate` fails exactly where `nono run`
/// would. `no_proxy` uses the proxy crate's own entry validator;
/// `upstream_bypass` entries must be a host or `*.domain` under the core
/// host normalizer, with no port.
fn validate_profile_network_entries(profile: &Profile) -> Result<()> {
    let net = &profile.network;
    if !net.allow_domain.is_empty() || !net.deny_domain.is_empty() {
        let policy = crate::network_policy::load_network_policy(
            crate::config::embedded::embedded_network_policy_json(),
        )
        .map_err(|e| NonoError::ProfileParse(e.to_string()))?;
        crate::network_policy::validate_allow_domain_entries(&policy, &net.allow_domain)
            .map_err(|e| NonoError::ProfileParse(format!("network.allow_domain: {e}")))?;
        crate::network_policy::validate_deny_domain_entries(&policy, &net.deny_domain)
            .map_err(|e| NonoError::ProfileParse(format!("network.deny_domain: {e}")))?;
    }
    for entry in &net.no_proxy {
        nono_proxy::config::validate_no_proxy_entry(entry).map_err(|e| {
            NonoError::ProfileParse(format!("network.no_proxy entry {entry:?}: {e}"))
        })?;
    }
    for entry in &net.upstream_bypass {
        validate_upstream_bypass_entry(entry)?;
    }
    Ok(())
}

/// `upstream_bypass` entry grammar: a host or `*.domain` accepted by the core
/// host normalizer, never carrying a port.
fn validate_upstream_bypass_entry(entry: &str) -> Result<()> {
    let parsed = nono::net_filter::parse_deny_entry(entry).map_err(|e| {
        NonoError::ProfileParse(format!("network.upstream_bypass entry {entry:?}: {e}"))
    })?;
    if parsed.port.is_some() {
        return Err(NonoError::ProfileParse(format!(
            "network.upstream_bypass entry {entry:?} must not include a port; \
             use the bare host"
        )));
    }
    Ok(())
}

impl Profile {
    /// Resolve the per-handle-type AIPC allowlist by UNIONing the hard-coded
    /// supervisor defaults (D-05) with the profile widening tokens (D-06).
    ///
    /// **Widening only** (D-06): a profile narrower than the default does NOT
    /// narrow the resolved allowlist; the default-deny still applies via the
    /// hard-coded baseline. Tests `aipc_default_inherits_when_block_absent`
    /// and `resolve_aipc_allowlist_widens_event_mask_with_signal_token` prove
    /// the union semantic.
    ///
    /// Unknown tokens are rejected with `NonoError::ProfileParse`. Pre-validate
    /// at profile load time via `validate_profile_aipc_tokens`.
    pub fn resolve_aipc_allowlist(&self) -> Result<AipcResolvedAllowlist> {
        let mut out = AipcResolvedAllowlist::default();
        let aipc = match self.capabilities.aipc.as_ref() {
            Some(a) => a,
            None => return Ok(out),
        };
        let profile_name: &str = if self.meta.name.is_empty() {
            "<unknown>"
        } else {
            self.meta.name.as_str()
        };

        for tok in &aipc.socket {
            let role = socket_role_from_token(profile_name, tok)?;
            if !out.socket_roles.contains(&role) {
                out.socket_roles.push(role);
            }
        }
        for tok in &aipc.pipe {
            let dir = pipe_direction_from_token(profile_name, tok)?;
            if !out.pipe_directions.contains(&dir) {
                out.pipe_directions.push(dir);
            }
        }
        for tok in &aipc.job_object {
            out.job_object_mask |= job_object_mask_from_token(profile_name, tok)?;
        }
        for tok in &aipc.event {
            out.event_mask |= event_mask_from_token(profile_name, tok)?;
        }
        for tok in &aipc.mutex {
            out.mutex_mask |= mutex_mask_from_token(profile_name, tok)?;
        }
        Ok(out)
    }
}

/// Three-state value used for inheritable profile fields.
///
/// - `Inherit`: field was absent in the child profile, so keep the base value
/// - `Clear`: field was explicitly set to `null`, so remove the base value
/// - `Set(T)`: field was provided with a concrete override value
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum InheritableValue<T> {
    #[default]
    Inherit,
    Clear,
    Set(T),
}

impl<T> InheritableValue<T> {
    fn merge(self, base: Self) -> Self {
        match self {
            Self::Inherit => base,
            Self::Clear => Self::Clear,
            Self::Set(value) => Self::Set(value),
        }
    }

    pub fn as_ref(&self) -> Option<&T> {
        match self {
            Self::Set(value) => Some(value),
            Self::Inherit | Self::Clear => None,
        }
    }

    /// Returns `true` if this value is `Inherit` (absent in the source JSON).
    ///
    /// Used with `#[serde(skip_serializing_if)]` to omit inherited fields
    /// from serialized output, preserving the distinction between absent
    /// (inherit) and explicit null (clear).
    pub fn is_inherit(&self) -> bool {
        matches!(self, Self::Inherit)
    }
}

impl<T> Serialize for InheritableValue<T>
where
    T: Serialize,
{
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Self::Set(value) => value.serialize(serializer),
            Self::Clear => serializer.serialize_none(),
            // Inherit should be skipped via skip_serializing_if.
            // If serialize is called anyway, emit null as a safe fallback.
            Self::Inherit => serializer.serialize_none(),
        }
    }
}

impl<'de, T> Deserialize<'de> for InheritableValue<T>
where
    T: Deserialize<'de>,
{
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        match Option::<T>::deserialize(deserializer)? {
            Some(value) => Ok(Self::Set(value)),
            None => Ok(Self::Clear),
        }
    }
}

/// Network configuration in a profile
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkConfig {
    /// Block network access (network allowed by default; true = blocked).
    /// Canonical profile key: `block`.
    #[serde(default)]
    pub block: bool,
    /// Network proxy profile name (from network-policy.json).
    /// When set, outbound traffic is filtered through the proxy.
    ///
    /// `null` explicitly clears an inherited profile value, while an absent
    /// field inherits the base profile's value.
    #[serde(default, skip_serializing_if = "InheritableValue::is_inherit")]
    pub network_profile: InheritableValue<String>,
    /// Additional domains to allow through the proxy (on top of profile hosts).
    /// Canonical profile key: `allow_domain` (legacy `proxy_allow` and
    /// `allow_proxy` are also accepted).
    #[serde(
        default,
        rename = "allow_domain",
        alias = "proxy_allow",
        alias = "allow_proxy"
    )]
    pub allow_domain: Vec<AllowDomainEntry>,
    /// Domains to deny through the proxy, evaluated before the allowlist.
    /// Composes with (never weakens) `allow_domain` — a deny-only profile
    /// (no `allow_domain`) is a hard error at parse time (ADR-108 / D-05).
    /// Simple string array; unlike `allow_domain` this has no endpoint-rule
    /// variant.
    #[serde(default)]
    pub deny_domain: Vec<String>,
    /// Additional client-side proxy bypass entries appended to the generated
    /// `NO_PROXY`/`no_proxy` env var in proxy mode. Does NOT grant network
    /// access on its own — direct connections still require matching sandbox
    /// permissions. A `no_proxy` entry overlapping `allow_domain` (directly,
    /// via `extends` inheritance, or via group-name expansion) is a hard
    /// parse-time error (D-06): it would silently defeat filtering for a host
    /// the profile explicitly allowlisted through the proxy. See
    /// `validate_profile_no_proxy` / `proxy_runtime::validate_proxy_launch_no_proxy_conflicts`
    /// / `proxy_runtime::validate_expanded_proxy_no_proxy_conflicts`.
    #[serde(default)]
    pub no_proxy: Vec<String>,
    /// Credential services to enable via reverse proxy.
    /// Canonical profile key: `credentials` (legacy `proxy_credentials` accepted).
    ///
    /// When `None` (absent from profile), inherits parent credentials during merge.
    /// When `Some([])` (explicitly set to empty array), overrides parent to disable
    /// all inherited credential routes.
    #[serde(
        default,
        rename = "credentials",
        alias = "proxy_credentials",
        skip_serializing_if = "Option::is_none"
    )]
    pub credentials: Option<Vec<String>>,
    /// Localhost TCP IPC (`--open-port`). **`0`**: macOS only, means `localhost:*` outbound.
    /// ALIAS(canonical="open_port", introduced="v0.0.0", remove_by="indefinite", issue="#415")
    #[serde(
        default,
        rename = "open_port",
        alias = "port_allow",
        alias = "allow_port"
    )]
    pub open_port: Vec<u16>,
    /// Inclusive port ranges for bidirectional localhost TCP IPC (connect + bind).
    /// Multiple ranges are supported. Example: [[3000, 3010], [8000, 8100]].
    /// Each port becomes an individual rule — larger ranges take longer to apply at startup.
    /// macOS enforces a combined limit of 16,384 unique ports across all ranges (2^14);
    /// Linux has no such restriction. Overlapping ranges are merged before applying rules.
    #[serde(default)]
    pub open_port_range: Vec<[u16; 2]>,
    /// TCP ports the sandboxed child may listen on.
    /// Equivalent to `--listen-port` CLI flag.
    #[serde(default)]
    pub listen_port: Vec<u16>,
    /// Inclusive port ranges for TCP listen (bind only). Same platform behaviour as
    /// open_port_range for the bind side; no outbound connect rules are added.
    /// Overlapping ranges are merged before applying rules.
    #[serde(default)]
    pub listen_port_range: Vec<[u16; 2]>,
    /// Outbound TCP connect ports (allowlist). Linux Landlock V4+ only.
    /// Equivalent to `--allow-connect-port` CLI flag.
    #[serde(default)]
    pub connect_port: Vec<u16>,
    /// Custom credential definitions for services not in network-policy.json.
    /// Keys are service names (used with `--credential`), values define
    /// how to route and inject credentials for that service.
    #[serde(default)]
    pub custom_credentials: HashMap<String, CustomCredentialDef>,
    /// Upstream proxy address (host:port) for enterprise proxy passthrough.
    /// Canonical profile key: `upstream_proxy` (legacy `external_proxy`
    /// accepted).
    #[serde(default, rename = "upstream_proxy", alias = "external_proxy")]
    pub upstream_proxy: Option<String>,
    /// Hosts to bypass the upstream proxy and route directly.
    /// Canonical profile key: `upstream_bypass` (legacy
    /// `external_proxy_bypass` accepted).
    #[serde(default, rename = "upstream_bypass", alias = "external_proxy_bypass")]
    pub upstream_bypass: Vec<String>,

    /// Allow HTTP/2 to upstream servers via ALPN negotiation.
    ///
    /// When `true`, the nono proxy negotiates HTTP/2 with upstream API
    /// servers that support it. Reduces connection overhead for high-concurrency
    /// workloads. Defaults to `false` (HTTP/1.1 with keep-alive).
    /// Equivalent to the `--allow-http2` CLI flag.
    /// Upstream cdeeb5b9 (#983): absorbed.
    #[serde(default)]
    pub allow_http2: bool,
}

impl NetworkConfig {
    pub fn resolved_network_profile(&self) -> Option<&str> {
        self.network_profile.as_ref().map(String::as_str)
    }

    /// Returns the resolved credentials list, defaulting to empty if unset.
    pub fn resolved_credentials(&self) -> &[String] {
        self.credentials.as_deref().unwrap_or(&[])
    }
}
// Upstream 72bcfd66 (#1225): has_proxy_flags() removed. The NetworkIntent decision is now
// computed directly in prepare_proxy_launch_options (proxy_runtime.rs) without going
// through has_proxy_flags. Callers in capability_ext.rs (ProxyOnly placeholder) were
// also removed (upstream 72bcfd66). See ADR-98.

/// Secrets configuration in a profile
///
/// Maps keystore account names to environment variable names.
/// Secrets are loaded from the system keystore (macOS Keychain / Linux Secret Service)
/// under the service name "nono".
///
/// Plan 43-05 manual replay (D-20) of upstream `ce06bd59`: the derive-based
/// `Deserialize` is replaced with a hand-rolled impl that accepts either a
/// bare env-var string OR an object form carrying a `when:` predicate.
/// Entries whose predicate does not match the current host platform are
/// skipped at deserialization time. The Serialize derive is preserved
/// (round-trip emits the bare-string form per the simpler shape).
#[derive(Debug, Clone, Default, Serialize)]
pub struct SecretsConfig {
    /// Map of keystore account name -> environment variable name
    /// Example: { "openai_api_key" = "OPENAI_API_KEY" }
    #[serde(flatten)]
    pub mappings: HashMap<String, String>,
}

impl<'de> Deserialize<'de> for SecretsConfig {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = HashMap::<String, serde_json::Value>::deserialize(deserializer)?;
        let mut mappings = HashMap::with_capacity(raw.len());
        for (key, value) in raw {
            match value {
                serde_json::Value::String(env_var) => {
                    mappings.insert(key, env_var);
                }
                serde_json::Value::Object(mut object) => {
                    let env_var = object
                        .remove("env_var")
                        .and_then(|value| value.as_str().map(str::to_string))
                        .ok_or_else(|| {
                            serde::de::Error::custom(
                                "conditional credential entry is missing string 'env_var'",
                            )
                        })?;
                    let when = match object.remove("when") {
                        Some(when_value) => Some(
                            crate::platform::When::deserialize(when_value)
                                .map_err(serde::de::Error::custom)?,
                        ),
                        None => None,
                    };
                    if !object.is_empty() {
                        let keys = object.keys().cloned().collect::<Vec<_>>().join(", ");
                        return Err(serde::de::Error::custom(format!(
                            "conditional credential entry has unknown field(s): {keys}"
                        )));
                    }
                    if crate::platform::when_matches_current(when.as_ref())
                        .map_err(serde::de::Error::custom)?
                    {
                        mappings.insert(key, env_var);
                    }
                }
                _ => {
                    return Err(serde::de::Error::custom(
                        "credential entry must be a string or object with 'env_var'",
                    ));
                }
            }
        }
        Ok(Self { mappings })
    }
}

/// Hook configuration for an agent
///
/// Defines hooks that nono will install for the target application.
/// For example, Claude Code hooks are installed to ~/.claude/hooks/
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HookConfig {
    /// Event that triggers the hook (e.g., "PostToolUseFailure")
    pub event: String,
    /// Regex pattern to match tool names (e.g., "Read|Write|Edit|Bash")
    pub matcher: String,
    /// Script filename from data/hooks/ to install
    pub script: String,
}

// D-04 (Phase 115): `merge_profiles`'s `hooks.hooks` merge (`HashMap::extend`,
// whole-value replace per key) is safe today only because `HookConfig` has no
// optional or defaulted field a future addition could silently drop. That
// invariant was previously informal — the audit that produced NEW-02 named
// this exact spot as "the place a future field addition would re-open NEW-02".
//
// IMPORTANT: exhaustive destructure — no `..` rest pattern — so the compiler
// forces handling of every current and future `HookConfig` field. Adding a
// field to `HookConfig` without updating this guard fails to compile.
//
// Counterexample (do not apply — this is the specific edit the guard exists
// to catch): adding `pub timeout: Option<u64>` to `HookConfig` above must
// break this destructuring (E0027, missing field `timeout`) — live-verified
// 2026-08-08, see 115-01-SUMMARY.md for the transcript.
const _: fn(HookConfig) = |HookConfig {
                               event: _,
                               matcher: _,
                               script: _,
                           }| {};

/// Hooks configuration in a profile
///
/// Maps target application names to their hook configurations.
/// Example: [hooks.claude-code] for Claude Code hooks
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HooksConfig {
    /// Map of target application -> hook configuration
    #[serde(flatten)]
    pub hooks: HashMap<String, HookConfig>,
}

/// A single session lifecycle hook configuration.
///
/// Defines a script to execute before or after the sandboxed session.
/// Scripts run outside the sandbox with host privileges. On Windows, hooks
/// are confined to Low-IL via broker
/// (see `.planning/architecture/adr-58-windows-hook-executor.md`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionHook {
    /// Absolute path to the hook script. Must be an executable regular file
    /// owned by the current user or root, not in a world-writable directory.
    /// Validated at execution time.
    pub script: std::path::PathBuf,
    /// Optional timeout in seconds. If set, the hook is killed after this
    /// duration. If absent, no timeout is enforced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,

    /// Optional pinned SHA-256 digest of the script content: 64 lowercase hex
    /// characters (WR-04).
    ///
    /// REQUIRED when the resolved script lies under the session workdir or
    /// under any path the sandbox grants write access to. Such a script can
    /// be rewritten by the sandboxed agent, but it runs outside the sandbox.
    /// When set, nono reads the script once, checks the digest, and runs
    /// exactly the verified bytes from a supervisor-private copy. A mismatch
    /// refuses to run the hook (fail-closed). A pin is enforced wherever it
    /// is present, including on scripts outside writable paths.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,

    /// Internal state to track which pack (from a registry) the session hook originated
    /// If set, the value is namespace/pack
    /// If absent, the key was set by a local (non-registry based) pack
    /// This needs to be tracked per-hook, because a profile extending another profile can override
    /// a key. The originating source pack is used to track provenance and $PACK_DIR substitution
    #[serde(skip)]
    pub(crate) source_pack: Option<PackageRef>,
}

/// Session lifecycle hooks for a profile.
///
/// `before` runs before the sandboxed child is forked; `after` runs after it
/// exits. Both run outside the sandbox with host privileges. This type
/// deserializes on all platforms; runtime execution is platform-gated in
/// `hook_runtime.rs` (Unix) and `hook_runtime_windows.rs` (Windows).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionHooks {
    /// Hook executed before the sandboxed process starts. May export
    /// environment variables to the sandboxed child via `NONO_ENV_FILE`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<SessionHook>,
    /// Hook executed after the sandboxed process exits. Receives the child
    /// exit code via `NONO_EXIT_CODE`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<SessionHook>,
}

/// Working directory access level for profiles
///
/// Controls whether and how the current working directory is automatically
/// shared with the sandboxed process. This is profile-driven so each
/// application can declare its own CWD requirements.
/// Signal isolation mode as specified in a profile.
///
/// Maps to `nono::SignalMode` when building the `CapabilitySet`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileSignalMode {
    /// Signals restricted to the current process only
    Isolated,
    /// Signals allowed to child processes in the same sandbox only
    AllowSameSandbox,
    /// Signals allowed to any process
    AllowAll,
}

impl From<ProfileSignalMode> for nono::SignalMode {
    fn from(val: ProfileSignalMode) -> Self {
        match val {
            ProfileSignalMode::Isolated => nono::SignalMode::Isolated,
            ProfileSignalMode::AllowSameSandbox => nono::SignalMode::AllowSameSandbox,
            ProfileSignalMode::AllowAll => nono::SignalMode::AllowAll,
        }
    }
}

/// Process inspection mode as specified in a profile.
///
/// Maps to `nono::ProcessInfoMode` when building the `CapabilitySet`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileProcessInfoMode {
    /// Inspection restricted to self only (default)
    Isolated,
    /// Inspection allowed for same-sandbox children
    AllowSameSandbox,
    /// Inspection allowed for any process
    AllowAll,
}

impl From<ProfileProcessInfoMode> for nono::ProcessInfoMode {
    fn from(val: ProfileProcessInfoMode) -> Self {
        match val {
            ProfileProcessInfoMode::Isolated => nono::ProcessInfoMode::Isolated,
            ProfileProcessInfoMode::AllowSameSandbox => nono::ProcessInfoMode::AllowSameSandbox,
            ProfileProcessInfoMode::AllowAll => nono::ProcessInfoMode::AllowAll,
        }
    }
}

/// IPC mode as specified in a profile.
///
/// Maps to `nono::IpcMode` when building the `CapabilitySet`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileIpcMode {
    /// POSIX shared memory only (default). Semaphores denied.
    SharedMemoryOnly,
    /// Full POSIX IPC: shared memory + semaphores.
    Full,
}

impl From<ProfileIpcMode> for nono::IpcMode {
    fn from(val: ProfileIpcMode) -> Self {
        match val {
            ProfileIpcMode::SharedMemoryOnly => nono::IpcMode::SharedMemoryOnly,
            ProfileIpcMode::Full => nono::IpcMode::Full,
        }
    }
}

/// WSL2 proxy fallback policy.
///
/// Controls what happens when `NetworkMode::ProxyOnly` is requested on WSL2
/// where the seccomp-notify fallback cannot be used (EBUSY). On native Linux
/// (including pre-V4 kernels), the seccomp fallback enforces proxy-only
/// networking. On WSL2, that enforcement is unavailable.
///
/// Default: `Error` — refuse to run rather than silently losing enforcement.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Wsl2ProxyPolicy {
    /// Refuse to run if ProxyOnly cannot be kernel-enforced on WSL2.
    /// This is the secure default.
    #[default]
    Error,
    /// Allow degraded execution: credential proxy runs and env vars are
    /// injected, but the child is NOT prevented from bypassing the proxy
    /// and opening arbitrary outbound connections directly.
    /// Use only when credential injection is more important than network
    /// lockdown (e.g., development workflows where the agent is trusted).
    InsecureProxy,
}

/// Linux pathname AF_UNIX seccomp mediation mode.
///
/// When set to `pathname`, pathname Unix socket `connect(2)` and `bind(2)`
/// calls are mediated by the supervisor and must match explicit
/// `filesystem.unix_socket*` grants. The default `off` mode preserves
/// compatibility: filesystem grants may still make pathname sockets reachable
/// on Landlock V4+.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LinuxAfUnixMediation {
    /// Do not install the V4+ AF_UNIX-only seccomp mediation filter.
    #[default]
    Off,
    /// Mediate pathname AF_UNIX sockets through explicit socket grants.
    Pathname,
}

impl LinuxAfUnixMediation {
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    #[must_use]
    pub fn is_pathname(self) -> bool {
        matches!(self, LinuxAfUnixMediation::Pathname)
    }
}

/// Diagnostic output controls.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiagnosticsConfig {
    /// Non-filesystem sandbox operations to suppress from diagnostic footers.
    ///
    /// This does not grant access and does not change sandbox enforcement. It
    /// only hides recurring non-actionable system-service diagnostics, such as
    /// `forbidden-exec-sugid`, from post-run output.
    #[serde(default)]
    pub suppress_system_services: Vec<String>,
    /// Additional redaction applied to persisted command context and audit logs.
    #[serde(default)]
    pub redaction: DiagnosticsRedaction,
}

/// Profile-level redaction additions. Can only widen the run's scrub policy.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiagnosticsRedaction {
    /// Environment variable name patterns (`*` globs) whose values are redacted.
    #[serde(default)]
    pub extra_env_vars: Vec<String>,
}

/// Linux-specific profile controls.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinuxConfig {
    /// Opt-in pathname AF_UNIX mediation mode.
    #[serde(default)]
    pub af_unix_mediation: Option<LinuxAfUnixMediation>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkdirAccess {
    /// No automatic CWD access
    #[default]
    None,
    /// Read-only access to CWD
    Read,
    /// Write-only access to CWD
    Write,
    /// Full read+write access to CWD
    ReadWrite,
}

/// Working directory configuration in a profile
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkdirConfig {
    /// Access level for the current working directory
    #[serde(default)]
    pub access: WorkdirAccess,
}

/// Security configuration referencing policy.json groups
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecurityConfig {
    /// Policy group names to resolve (from policy.json)
    #[serde(default)]
    pub groups: Vec<String>,
    /// Commands to allow even when blocked by default policy (e.g. `["rm"]`).
    /// Applied before CLI `--allow-command` overrides.
    #[serde(default)]
    pub allowed_commands: Vec<String>,
    /// Signal isolation mode. Controls whether the sandboxed process can signal
    /// other processes. When `None`, inherits from the base profile during merge
    /// (defaults to `Isolated` if no base sets it).
    #[serde(default)]
    pub signal_mode: Option<ProfileSignalMode>,
    /// Process inspection mode. Controls whether the sandboxed process can read
    /// process info (ps, proc_pidinfo) for other processes. When `None`, defaults
    /// to `Isolated`.
    #[serde(default)]
    pub process_info_mode: Option<ProfileProcessInfoMode>,
    /// IPC mode. Controls whether the sandboxed process can use POSIX semaphores
    /// (needed for multiprocessing). When `None`, defaults to `SharedMemoryOnly`.
    #[serde(default)]
    pub ipc_mode: Option<ProfileIpcMode>,
    /// Enable runtime capability elevation via seccomp-notify (Linux).
    /// When true, the supervisor intercepts file opens and can grant access
    /// to paths not in the initial capability set. When false (default),
    /// the sandbox is static — no seccomp interception, no PTY mux, no prompts.
    #[serde(default)]
    pub capability_elevation: Option<bool>,
    /// WSL2 proxy fallback policy. Controls behavior when ProxyOnly network
    /// mode cannot be kernel-enforced on WSL2 (seccomp notify returns EBUSY).
    /// Default: `error` — refuse to run. Set to `insecure_proxy` to allow
    /// degraded execution where the credential proxy runs but the child is
    /// not prevented from bypassing it.
    #[serde(default)]
    pub wsl2_proxy_policy: Option<Wsl2ProxyPolicy>,
}

/// Rollback snapshot configuration in a profile
///
/// Controls which files are excluded from rollback snapshots. Patterns are
/// matched against path components (exact match) or, if they contain `/`,
/// as substrings of the full path. Glob patterns are matched against
/// the filename (last path component).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RollbackConfig {
    /// Patterns to exclude from rollback snapshots.
    /// Added on top of the CLI's base exclusion list.
    #[serde(default)]
    pub exclude_patterns: Vec<String>,
    /// Glob patterns to exclude from rollback snapshots.
    /// Matched against the filename using standard glob syntax.
    #[serde(default)]
    pub exclude_globs: Vec<String>,
}

/// Controls which environment variables are passed to the sandboxed process.
///
/// By default, all environment variables are inherited from the parent process.
/// When `allow_vars` is set, only the listed variables (and nono-injected
/// credentials) are passed through. Supports exact names (`"PATH"`) and
/// prefix patterns (`"AWS_*"`).
///
/// Precedence (highest to lowest):
/// 1. Hardcoded `is_dangerous_env_var` — always stripped, cannot be re-allowed.
/// 2. `deny_vars` — stripped even if matched by `allow_vars`.
/// 3. `allow_vars` — if non-empty, only matching vars pass; if empty, all (except 1+2) pass.
///
/// Ported from upstream v0.37.0 `1b412a7` per Plan 34-08a Task 3 (D-20 manual
/// replay). Phase 20-03 commit `b4762e63` ported only the CLI flag-parsing
/// slice; this is part of the deferred surface. `deny_vars` added per
/// upstream v0.52.0 `3657c935` (Plan 34-08a Task 4).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct EnvironmentConfig {
    /// Allow-list of environment variable names passed to the sandboxed process.
    ///
    /// Supports exact names (`"PATH"`) and prefix patterns ending with `*`
    /// (`"AWS_*"` matches `AWS_REGION`, `AWS_SECRET_ACCESS_KEY`, etc.).
    /// When empty, all variables are allowed (default).
    /// Nono-injected credentials always bypass this list.
    #[serde(default)]
    pub allow_vars: Vec<String>,

    /// Deny-list of environment variable names stripped from the sandboxed process.
    ///
    /// Supports exact names (`"GH_TOKEN"`) and prefix patterns ending with `*`
    /// (`"GITHUB_*"` strips all vars starting with `GITHUB_`).
    /// Denied vars are stripped even if they also appear in `allow_vars`.
    /// Use this to strip specific secrets while keeping everything else inherited.
    #[serde(default)]
    pub deny_vars: Vec<String>,

    /// Static environment variables injected into the sandboxed process.
    ///
    /// Maps variable names to values, set after allow/deny filtering and before
    /// credential injection (so injected credentials win on conflict). Values
    /// support the same expansion as profile paths (`$HOME`, `~`, `$WORKDIR`,
    /// `$TMPDIR`, `$XDG_*`, `$NONO_CONFIG`, `$NONO_PACKAGES`).
    ///
    /// `PATH` and any `NONO_*` key are reserved and rejected at parse time.
    /// Unlike inherited host variables, keys here are NOT subject to the
    /// dangerous-variable blocklist: setting one explicitly is a deliberate,
    /// auditable operator decision.
    #[serde(default)]
    pub set_vars: std::collections::HashMap<String, String>,
}

/// Configuration for supervisor-delegated URL opening.
///
/// Controls which URLs the sandboxed child can request the supervisor to
/// open in the user's browser. Used for OAuth2 login flows and similar
/// operations where the sandboxed process cannot launch a browser directly.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenUrlConfig {
    /// Allowed URL origins (scheme + host, e.g., "https://console.anthropic.com").
    /// The supervisor validates each URL open request against this list.
    /// An empty list means no URLs are allowed.
    #[serde(default, deserialize_with = "deserialize_conditional_origin_vec")]
    pub allow_origins: Vec<String>,
    /// Allow opening http://localhost and http://127.0.0.1 URLs (for OAuth2 callbacks).
    #[serde(default)]
    pub allow_localhost: bool,
}

/// Deserialize the `extends` field from either a single string or an array of strings.
///
/// Accepts:
/// - `"extends": "base"` → `Some(vec!["base"])`
/// - `"extends": ["a", "b"]` → `Some(vec!["a", "b"])`
/// - absent / null → `None`
fn deserialize_extends<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<Vec<String>>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum ExtendsValue {
        Single(String),
        Multiple(Vec<String>),
    }

    let value: Option<ExtendsValue> = Option::deserialize(deserializer)?;
    Ok(match value {
        Some(ExtendsValue::Single(s)) => Some(vec![s]),
        Some(ExtendsValue::Multiple(v)) => {
            if v.is_empty() {
                None
            } else {
                Some(v)
            }
        }
        None => None,
    })
}

/// A complete profile definition
#[derive(Debug, Clone, Default, Serialize)]
pub struct Profile {
    /// Optional base profile(s) to inherit from (by name).
    /// Accepts either a single string `"extends": "base"` or an array
    /// `"extends": ["base-a", "base-b"]`. Multiple bases are merged
    /// left-to-right before the child overrides.
    #[serde(default, deserialize_with = "deserialize_extends")]
    pub extends: Option<Vec<String>>,
    #[serde(default)]
    pub meta: ProfileMeta,
    #[serde(default)]
    pub security: SecurityConfig,
    #[serde(default)]
    pub filesystem: FilesystemConfig,
    #[serde(default)]
    pub policy: PolicyPatchConfig,
    #[serde(default)]
    pub network: NetworkConfig,
    #[serde(default)]
    pub diagnostics: DiagnosticsConfig,
    #[serde(default)]
    pub linux: LinuxConfig,
    /// ALIAS(canonical="env_credentials", introduced="v0.0.0", remove_by="indefinite", issue="#143")
    #[serde(default, alias = "secrets")]
    pub env_credentials: SecretsConfig,
    /// Environment variable allow-list (ported from upstream v0.37.0 `1b412a7`).
    /// When `None` (absent from JSON), all parent env vars are inherited (default).
    /// When `Some(EnvironmentConfig { allow_vars: [...] })`, only matching vars
    /// pass through. Nono-injected credentials always bypass.
    #[serde(default)]
    pub environment: Option<EnvironmentConfig>,
    #[serde(default)]
    pub workdir: WorkdirConfig,
    #[serde(default)]
    pub hooks: HooksConfig,
    #[serde(default, alias = "undo")]
    pub rollback: RollbackConfig,
    /// Supervisor-delegated URL opening (e.g., for OAuth2 login flows).
    /// When `None` (absent from JSON), inherits from the base profile.
    /// When `Some`, replaces the base profile's config entirely, allowing
    /// derived profiles to narrow permissions.
    #[serde(default)]
    pub open_urls: Option<OpenUrlConfig>,
    /// Opt-in gate for temporary direct LaunchServices opens on macOS.
    /// Must be paired with the CLI flag `--allow-launch-services`.
    /// When `None`, inherits from the base profile.
    #[serde(default)]
    pub allow_launch_services: Option<bool>,
    /// Deprecated: Parsed for backward compatibility but ignored.
    /// Supervised mode preserves TTY by default, making this unnecessary.
    #[serde(default)]
    pub interactive: bool,
    /// Directory names to skip during trust scanning and rollback preflight.
    /// Treated like built-in heavy directories (for example `target`).
    #[serde(default)]
    pub skipdirs: Vec<String>,
    /// AIPC-01 (Phase 18) capability widening. Absent block (`Default`)
    /// means the hard-coded supervisor defaults apply unchanged.
    #[serde(default)]
    pub capabilities: CapabilitiesConfig,
    /// PROF-02 (Phase 22): pack dependencies verified at launch before
    /// sandbox is applied. Each entry is a `<namespace>/<name>` reference
    /// to an installed pack. On Windows the registry-pack resolution short-
    /// circuits when the registry client is unavailable (Plan 22-03 lands
    /// the actual resolution surface). Field deserializes on every platform.
    #[serde(default)]
    pub packs: Vec<String>,
    /// Binary path or command name to run when no trailing `-- <command>` is given.
    /// Resolved via `PATH` lookup or canonicalized if absolute. Only honoured
    /// for user-authored profiles (ignored for pack and built-in profiles).
    #[serde(default)]
    pub binary: Option<String>,
    /// PROF-02 (Phase 22): extra arguments appended to the child command
    /// at launch. Supports variable expansion (e.g. `$NONO_PACKAGES` —
    /// expansion lands with the rest of the package machinery in Plan
    /// 22-03). Field deserializes on every platform.
    #[serde(default)]
    pub command_args: Vec<String>,
    /// Raw macOS-only Seatbelt S-expression rules applied verbatim to the sandbox policy.
    ///
    /// Expert escape hatch for capability gaps. Each entry must be a valid Seatbelt
    /// S-expression such as `(allow iokit-open)`. Rules are validated at load time
    /// and rejected if malformed. Ignored on Linux and Windows (deserialize-only;
    /// runtime application is macOS-only by design per REQ-PROF-01). Prominently
    /// surfaced in `nono profile show` output when present so it is obvious a
    /// profile uses raw platform rules.
    ///
    /// This field is intentionally named `unsafe_*` — it bypasses nono's capability
    /// model. If a rule pattern becomes common, prefer promoting it to a typed
    /// first-class capability.
    #[serde(default)]
    pub unsafe_macos_seatbelt_rules: Vec<String>,
    /// Phase 110 (PROF-01, upstream `ae1c513e`/`719975cf`): per-OS profile
    /// patches. Only the block matching the current OS is merged in by
    /// `apply_platform_overrides` (called as the first step of
    /// `finalize_profile`, after `extends` resolution). Survives `extends`
    /// resolution intact (D-10) because `merge_profiles` deep-merges this
    /// field via `merge_platform_overrides` rather than nulling it out.
    /// D-08: when a setting appears both as a top-level `windows_*` flag and
    /// under `platform_overrides.windows`, the new form wins for ordinary
    /// settings — EXCEPT `windows_low_il_broker`/`windows_interpreters`
    /// (D-08a), which keep fail-secure OR/union semantics unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform_overrides: Option<PlatformOverrides>,
    /// Windows-only. When true, routes non-PTY supervised launches through
    /// `WindowsTokenArm::BrokerLaunchNoPty` instead of `WriteRestricted`.
    /// Preserves mandatory-label NO_WRITE_UP write-deny while removing the
    /// restricting-SID double-gate that causes STATUS_DLL_INIT_FAILED in
    /// heavy-runtime children (Electron, CLR, Node SEA). Ignored on Linux
    /// and macOS (no-op; deserialize-only). Only set in the claude-code
    /// built-in profile for v2.7.
    #[serde(default)]
    pub windows_low_il_broker: bool,
    /// Phase 126.1: optional agent-key session contract (JSON translation of
    /// the spec TOML `[agent]` / `[agent.services]`). Cross-platform so Unix
    /// builds can detect and refuse agent profiles. Carries only a credential
    /// URI for the user key (D-08), never key material. An `extends` base may
    /// not carry this block (see `resolve_extends`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<agent::AgentConfig>,
    /// Plan 25 (R2-B-WR-04): where the file that authored `agent` lives
    /// (canonical path and origin). Set only by the resolver
    /// (`load_profile_unchecked`); never read from or written to JSON.
    #[serde(skip)]
    pub(crate) agent_source: Option<AgentSource>,
    /// Windows-only. Bare exe names of the interpreter(s) this engine's launch
    /// program will spawn (e.g. `python.exe` for a console-script entry point).
    /// Resolved to absolute paths at launch (shebang-of-program ∪ PATH) and
    /// coverage-checked by `validate_launch_paths`. Ignored on Linux/macOS
    /// (deserialize-only). Empty = no interpreter coverage required.
    #[serde(default)]
    pub windows_interpreters: Vec<String>,
    /// Phase 58: session lifecycle hooks. Field is cross-platform;
    /// deserialization occurs on all platforms. Runtime execution is
    /// platform-gated in `hook_runtime.rs` (Unix) /
    /// `hook_runtime_windows.rs` (Windows).
    #[serde(default)]
    pub session_hooks: SessionHooks,
    /// Commands configuration — canonical section per upstream f0abd413 (v0.47.0).
    ///
    /// Provides structured allow/deny command lists at the profile level. These
    /// compose with the group-based command policy from `security.groups` and
    /// the CLI `--allow-command` / add_deny_commands flags. Plan 36-01c follows
    /// with the callsite rename that wires this field into the capability
    /// construction path; this field is the canonical target shape.
    #[serde(default)]
    pub commands: CommandsConfig,
    /// When `Some(true)`, allows granting a directory that is a parent of a
    /// protected nono state root (e.g., `/var/run` if `/var/run/nono` is protected).
    /// Used by AF_UNIX socket directory grants that legitimately need broad
    /// directory access. Defaults to `false` (strict) when absent.
    #[serde(default)]
    pub allow_parent_of_protected: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfileDeserialize {
    /// Optional JSON Schema URI for editor tooling. Parsed and ignored.
    #[serde(rename = "$schema", default)]
    _schema: Option<String>,
    #[serde(default, deserialize_with = "deserialize_extends")]
    extends: Option<Vec<String>>,
    #[serde(default)]
    meta: ProfileMeta,
    #[serde(default)]
    security: SecurityConfig,
    #[serde(default)]
    filesystem: FilesystemConfig,
    #[serde(default)]
    policy: PolicyPatchConfig,
    #[serde(default)]
    network: NetworkConfig,
    #[serde(default)]
    diagnostics: DiagnosticsConfig,
    #[serde(default)]
    linux: LinuxConfig,
    /// ALIAS(canonical="env_credentials", introduced="v0.0.0", remove_by="indefinite", issue="#143")
    #[serde(default, alias = "secrets")]
    env_credentials: SecretsConfig,
    #[serde(default)]
    environment: Option<EnvironmentConfig>,
    #[serde(default)]
    workdir: WorkdirConfig,
    #[serde(default)]
    hooks: HooksConfig,
    #[serde(default, alias = "undo")]
    rollback: RollbackConfig,
    #[serde(default)]
    open_urls: Option<OpenUrlConfig>,
    #[serde(default)]
    allow_launch_services: Option<bool>,
    #[serde(default)]
    interactive: bool,
    #[serde(default)]
    skipdirs: Vec<String>,
    #[serde(default)]
    capabilities: CapabilitiesConfig,
    #[serde(default)]
    unsafe_macos_seatbelt_rules: Vec<String>,
    /// Phase 110 (PROF-01): see `Profile::platform_overrides` doc-comment.
    /// `deny_unknown_fields` on `ProfileDeserialize` requires this entry for
    /// round-tripping — omitting it would cause a deserialization error for
    /// any profile JSON containing `platform_overrides`.
    #[serde(default)]
    platform_overrides: Option<PlatformOverrides>,
    #[serde(default)]
    windows_low_il_broker: bool,
    /// Phase 126.1: see `Profile::agent`.
    #[serde(default)]
    agent: Option<agent::AgentConfig>,
    /// Windows-only. See `Profile::windows_interpreters` doc-comment.
    /// `deny_unknown_fields` on `ProfileDeserialize` requires this entry for
    /// round-tripping — omitting it would cause a deserialization error for
    /// any profile JSON containing `windows_interpreters`. Deserializes on all
    /// platforms; runtime use is Windows-only.
    #[serde(default)]
    windows_interpreters: Vec<String>,
    /// Phase 58: session lifecycle hooks. `deny_unknown_fields` on
    /// `ProfileDeserialize` requires this entry for round-tripping — omitting
    /// it would cause a deserialization error for any profile JSON containing
    /// `session_hooks`. Cross-platform: must appear here even though execution
    /// is platform-gated.
    #[serde(default)]
    session_hooks: SessionHooks,
    #[serde(default)]
    packs: Vec<String>,
    #[serde(default)]
    binary: Option<String>,
    #[serde(default)]
    #[serde(alias = "brokered_commands")]
    command_args: Vec<String>,
    #[serde(default)]
    commands: CommandsConfig,
    #[serde(default)]
    allow_parent_of_protected: Option<bool>,
}

impl From<ProfileDeserialize> for Profile {
    fn from(raw: ProfileDeserialize) -> Self {
        Self {
            extends: raw.extends,
            meta: raw.meta,
            security: raw.security,
            filesystem: raw.filesystem,
            policy: raw.policy,
            network: raw.network,
            diagnostics: raw.diagnostics,
            linux: raw.linux,
            env_credentials: raw.env_credentials,
            environment: raw.environment,
            workdir: raw.workdir,
            hooks: raw.hooks,
            rollback: raw.rollback,
            open_urls: raw.open_urls,
            allow_launch_services: raw.allow_launch_services,
            interactive: raw.interactive,
            skipdirs: raw.skipdirs,
            capabilities: raw.capabilities,
            unsafe_macos_seatbelt_rules: raw.unsafe_macos_seatbelt_rules,
            // Phase 110 Plan 01 (D-09): forward platform_overrides verbatim.
            // Exhaustively enumerated here so rustc's struct-literal
            // completeness check catches any future field additions.
            platform_overrides: raw.platform_overrides,
            windows_low_il_broker: raw.windows_low_il_broker,
            agent: raw.agent,
            agent_source: None,
            // Phase 71 Plan 01 (D-02): forward windows_interpreters verbatim.
            // Deserializes on all platforms; consumed by validate_launch_paths
            // on Windows only. Exhaustively enumerated here so rustc's
            // struct-literal completeness check catches any future field additions.
            windows_interpreters: raw.windows_interpreters,
            // Phase 58: forward session_hooks verbatim. Exhaustively enumerated
            // here so rustc's struct-literal completeness check catches any
            // future field additions.
            session_hooks: raw.session_hooks,
            packs: raw.packs,
            binary: raw.binary,
            command_args: raw.command_args,
            // Plan 36-01b: canonical section per upstream f0abd413 (v0.47.0).
            // Exhaustively enumerated here so rustc's struct-literal completeness
            // check (T-36-01-CANONICAL) catches any future field additions.
            commands: raw.commands,
            allow_parent_of_protected: raw.allow_parent_of_protected,
        }
    }
}

impl<'de> Deserialize<'de> for Profile {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = ProfileDeserialize::deserialize(deserializer)?;
        Ok(raw.into())
    }
}

// ============================================================================
// Phase 110 (PROF-01): platform_overrides — per-OS profile patches
// ============================================================================
//
// Ported near-verbatim from upstream `ae1c513e` (#1371) + `719975cf` (#1380).
// D-08a (fork amendment, operator decision 2026-07-30): `windows_low_il_broker`
// and `windows_interpreters` deliberately keep their existing fail-secure
// OR/union `merge_profiles` semantics (Phase 51/T-51A-02) when reached via a
// `platform_overrides.windows` block — an override may tighten (add) but
// never silently loosen (disable/remove) either flag. No special-case code
// is added here for those two fields; `apply_platform_overrides` merges the
// override in as an ordinary `merge_profiles` "child", so the existing
// per-field merge rules (including the OR/union ones) apply unchanged.

/// Per-OS profile patch container. Only the block matching the current OS is
/// merged into the resolved profile.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlatformOverrides {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub macos: Option<Box<PlatformOverride>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linux: Option<Box<PlatformOverride>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows: Option<Box<PlatformOverride>>,
}

impl PlatformOverrides {
    /// Select the override block matching the current host OS, if any.
    fn for_current_platform(self) -> Option<Box<PlatformOverride>> {
        match crate::platform::current().os {
            crate::platform::Os::Macos => self.macos,
            crate::platform::Os::Linux => self.linux,
            crate::platform::Os::Windows => self.windows,
            crate::platform::Os::Unknown(_) => None,
        }
    }
}

/// A single per-OS profile patch. Wraps a full `Profile` so any existing
/// profile field is reachable inside a `platform_overrides.<os>` block with
/// no new precedence code required — it is merged in via the ordinary
/// `merge_profiles` "child" path.
///
/// Nested `extends` and nested `platform_overrides` are rejected at parse
/// time (T-110-02): allowing either would let a second inheritance system
/// form inside the override, or let an override silently vanish/recurse in
/// ways `merge_platform_overrides` does not account for.
#[derive(Debug, Clone, Serialize)]
pub struct PlatformOverride(pub Profile);

impl<'de> Deserialize<'de> for PlatformOverride {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let profile = Profile::deserialize(deserializer)?;
        if profile.extends.is_some() {
            return Err(serde::de::Error::custom(
                "extends is not allowed inside platform_overrides",
            ));
        }
        if profile.platform_overrides.is_some() {
            return Err(serde::de::Error::custom(
                "platform_overrides cannot be nested",
            ));
        }
        // Phase 126.1 plan 24 (R2-B-CR-01): the agent block chooses where the
        // user key is sent, so it is top-level only. An override slot would
        // replace the user's own block in `merge_profiles` (child wins).
        if profile.agent.is_some() {
            return Err(serde::de::Error::custom(
                "agent is not allowed inside platform_overrides (the agent block is top-level only)",
            ));
        }
        Ok(PlatformOverride(profile))
    }
}

/// Check whether a profile name is loaded from a user file rather than the built-in set.
///
/// Returns `true` when a user profile file exists at `$XDG_CONFIG_HOME/nono/profiles/<name>.json`,
/// which means the user has overridden or shadowed any built-in profile of the same name.
pub fn is_user_override(name: &str) -> bool {
    if !is_valid_profile_name(name) {
        return false;
    }
    resolve_user_profile_path(name)
        .map(|p| p.exists())
        .unwrap_or(false)
}

/// Return the package directory that owns a profile symlink, if any.
///
/// A package-managed profile appears in `~/.config/nono/profiles/` (or the
/// platform equivalent) as a symlink into the package store. This helper
/// resolves that relationship so package hooks and other assets can be
/// located relative to the installed package.
pub fn get_package_for_profile(name: &str) -> Option<PathBuf> {
    if !is_valid_profile_name(name) {
        return None;
    }

    crate::package::is_profile_symlink_into_package_store(name)
}

/// Load a profile's raw (unresolved) extends target names.
///
/// Returns `Some(base_names)` if the profile declares `extends`, `None` otherwise.
/// This reads the raw profile definition before inheritance resolution clears the field.
pub fn load_profile_extends(name_or_path: &str) -> Option<Vec<String>> {
    // Direct file path
    if is_file_path_ref(name_or_path) {
        return parse_profile_file(Path::new(name_or_path))
            .ok()
            .and_then(|p| p.extends);
    }

    if !is_valid_profile_name(name_or_path) {
        return None;
    }

    // User profile
    if let Ok(profile_path) = resolve_user_profile_path(name_or_path) {
        if profile_path.exists() {
            return parse_profile_file(&profile_path)
                .ok()
                .and_then(|p| p.extends);
        }
    }

    // Pack-store: any installed pack that declares a profile artifact with
    // matching `install_as`.
    let pack_profile = match find_pack_store_profile(name_or_path) {
        Ok(found) => found,
        Err(e) => {
            // Metadata-only preview: report and treat as unresolved. The real
            // load (load_profile_with_context) fails closed on the same error.
            tracing::warn!("pack-store lookup for '{name_or_path}' failed: {e}");
            None
        }
    };
    if let Some((profile_path, _)) = pack_profile {
        return parse_profile_file(&profile_path)
            .ok()
            .and_then(|p| p.extends);
    }

    // Built-in profile
    if let Ok(policy) = crate::policy::load_embedded_policy() {
        if let Some(def) = policy.profiles.get(name_or_path) {
            return def.extends.as_ref().map(|s| vec![s.clone()]);
        }
    }

    None
}

/// Phase 37 D-12: optional resolver context for profile lookup.
///
/// Threaded through [`load_profile_with_context`] /
/// [`load_registry_profile_with_context`] to honor `--no-auto-pull` (and any
/// future profile-resolver options) WITHOUT a thread-local or global. Default
/// = legacy behavior, so the existing `load_profile` thin wrapper preserves
/// every prior call site unchanged.
#[derive(Debug, Clone, Default)]
pub struct ResolveContext {
    /// When `true`, suppress the cargo-install-style auto-pull that
    /// [`load_registry_profile_with_context`] would otherwise perform when
    /// the registry pack is not installed locally. Maps to the CLI flag
    /// `--no-auto-pull` and the env var `NONO_NO_AUTO_PULL=1`.
    ///
    /// Default `false` preserves the legacy code path (auto-pull from
    /// registry on first reference).
    pub no_auto_pull: bool,
    /// Phase 126.1 D-14/D-13: when `false` (the default), resolving a profile
    /// that carries an `agent` block is refused. Only `nono run` (and tooling
    /// that merely inspects a profile) sets this to `true`; `shell`, `wrap`,
    /// `learn`, and `nono agent launch` keep the default so an agent profile
    /// can never run without the key-mint gate.
    pub allow_agent: bool,
    /// Phase 126.1 plan 21 (B-WR-10): `true` only for tooling that displays a
    /// profile and never launches it ([`load_profile_for_inspection`],
    /// [`profile_agent_status`]). When `false` (the default, and every
    /// launcher), an agent block is honoured only from a local user profile
    /// ([`ProfileOrigin::may_carry_agent`]).
    pub inspection: bool,
}

/// Phase 126.1 plan 21 (B-WR-10 / B-WR-09): where a resolved profile came
/// from. Each branch of the resolver knows its origin; the registry branch is
/// `Registry` even when it reads the locally installed pack cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProfileOrigin {
    /// The user profile directory (`<config>/nono/profiles/<name>.json`).
    UserProfileDir,
    /// An explicit file path given on the command line.
    ExplicitFile,
    /// An installed pack resolved by its `install_as` name.
    PackStore,
    /// A `namespace/name` registry reference.
    Registry,
    /// A built-in profile from the embedded `policy.json`.
    BuiltIn,
}

impl ProfileOrigin {
    /// May a profile from this origin carry an agent block that `nono run`
    /// honours? The agent block chooses where the user key is sent (the
    /// gateway) and where it is read from (`user_key`), so only a profile the
    /// local user authored may decide either. No wildcard arm: a new origin
    /// fails compilation until it is classified.
    pub(crate) fn may_carry_agent(self) -> bool {
        match self {
            ProfileOrigin::UserProfileDir | ProfileOrigin::ExplicitFile => true,
            ProfileOrigin::PackStore | ProfileOrigin::Registry | ProfileOrigin::BuiltIn => false,
        }
    }

    /// Human-readable origin for refusal messages.
    pub(crate) fn describe(self) -> &'static str {
        match self {
            ProfileOrigin::UserProfileDir => "the user profile directory",
            ProfileOrigin::ExplicitFile => "an explicit file path",
            ProfileOrigin::PackStore => "the pack store",
            ProfileOrigin::Registry => "a registry pack",
            ProfileOrigin::BuiltIn => "the built-in policy",
        }
    }
}

/// Plan 25 (R2-B-WR-04): the file that authored a profile's agent block.
/// Carried on [`Profile`] in a field serde never reads or writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AgentSource {
    /// Canonical path of the authoring file.
    pub(crate) path: PathBuf,
    /// Which resolver branch found it.
    pub(crate) origin: ProfileOrigin,
}

/// True for a symlink or (Windows) any reparse point: junction, mount point,
/// cloud placeholder. Judged from non-following metadata.
fn metadata_is_link_or_reparse(meta: &std::fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

/// Plan 25 (R2-B-WR-04, R2-B-IN-03): the location rule for the file that
/// authors an agent block. Run by the resolver for the two file-backed
/// origins when the file declares an agent block and the caller launches.
///
/// Checks, in order:
/// 1. `ExplicitFile`: the value was an absolute path as typed (a relative one
///    resolves against the working directory, which an agent session can
///    write);
/// 2. the named entry itself (leaf), judged without following links, is a
///    regular file and not a symlink / reparse point;
/// 3. its immediate parent directory is not a symlink / junction / reparse
///    point (so a link cannot redirect the lookup). Every further ancestor is
///    covered by 4 and 5, which compare the fully canonical path;
/// 4. the canonical path is not under the canonical package store;
/// 5. no link here resolves into the package store.
///
/// The write-grant and workdir containment half runs later, against the
/// resolved capability set (`agent::validate_agent_profile_location`).
fn locate_agent_profile_file(
    name_or_path: &str,
    origin: ProfileOrigin,
    requested: &Path,
    canonical: &Path,
) -> Result<AgentSource> {
    let refuse = |why: &str| {
        NonoError::ProfileParse(format!(
            "profile '{name_or_path}': {why} (fail-secure: not started)"
        ))
    };
    if origin == ProfileOrigin::ExplicitFile && !Path::new(name_or_path).is_absolute() {
        return Err(refuse(
            "a profile with an agent block must be given as an absolute path (a relative path resolves against the working directory, which an agent session can write); pass the full path, or place the profile in the user profile directory and use its name",
        ));
    }
    let leaf = std::fs::symlink_metadata(requested).map_err(|e| NonoError::ProfileRead {
        path: requested.to_path_buf(),
        source: e,
    })?;
    if metadata_is_link_or_reparse(&leaf) || !leaf.is_file() {
        return Err(refuse(
            "a profile with an agent block must be a regular file, not a link (symlink, junction or reparse point); point --profile at the real file",
        ));
    }
    if let Some(parent) = requested.parent().filter(|p| !p.as_os_str().is_empty()) {
        let parent_meta =
            std::fs::symlink_metadata(parent).map_err(|e| NonoError::ProfileRead {
                path: parent.to_path_buf(),
                source: e,
            })?;
        if metadata_is_link_or_reparse(&parent_meta) {
            return Err(refuse(
                "the directory holding a profile with an agent block must not be a link (symlink, junction or reparse point); use the real directory path",
            ));
        }
    }
    let in_store = crate::package::link_points_into_package_store(requested).is_some()
        || crate::package::package_store_dir()
            .ok()
            .and_then(|store| std::fs::canonicalize(store).ok())
            .is_some_and(|store| canonical.starts_with(store));
    if in_store {
        return Err(refuse(
            "a profile with an agent block must not resolve into the package store (pack content cannot choose where the user key is sent); copy it to the user profile directory instead",
        ));
    }
    Ok(AgentSource {
        path: canonical.to_path_buf(),
        origin,
    })
}

/// Phase 126.1 D-14 / plan 21 (B-WR-10): the agent-block rule for one
/// resolved profile. With no agent block every origin is accepted. With one:
/// refused unless `ctx.allow_agent` (only `nono run` and inspection); then,
/// unless `ctx.inspection`, refused when the origin is not a local user
/// profile.
fn check_agent_block(
    name_or_path: &str,
    profile: &Profile,
    origin: ProfileOrigin,
    ctx: &ResolveContext,
) -> Result<()> {
    if profile.agent.is_none() {
        return Ok(());
    }
    if !ctx.allow_agent {
        return Err(NonoError::ProfileParse(format!(
            "profile '{name_or_path}' declares an agent block; agent sessions are only \
             supported by `nono run` (fail-secure: not started)"
        )));
    }
    if !ctx.inspection && !origin.may_carry_agent() {
        return Err(NonoError::ProfileParse(format!(
            "profile '{name_or_path}' declares an agent block but was resolved from {}; \
             agent blocks are honoured only from a local user profile (the user profile \
             directory or an explicit file path), because the agent block chooses where the \
             user key is sent (fail-secure: not started)",
            origin.describe()
        )));
    }
    Ok(())
}

/// Load a profile by name or file path
///
/// If `name_or_path` contains a path separator or ends with `.json`, it is
/// treated as a direct file path. Otherwise it is resolved as a profile name.
///
/// Name loading precedence:
/// 1. User profiles from `$XDG_CONFIG_HOME/nono/profiles/<name>.json` — never written
///    by nono. Users (and Claude's "Option B" guidance) own this directory.
/// 2. Pack-store scan — any installed pack with a profile artifact whose
///    `install_as` matches the requested name. Self-heals Claude Code plugin
///    wiring (symlink + `enabledPlugins`) on every successful resolution.
/// 3. Built-in profiles (compiled into binary).
/// 4. Auto-pull prompt for the registry pack `always-further/claude` when
///    the requested profile is `claude-code` (or inherits from it).
pub fn load_profile(name_or_path: &str) -> Result<Profile> {
    load_profile_with_context(name_or_path, &ResolveContext::default())
}

/// Load a profile honoring the supplied resolver context (Phase 37 D-12).
///
/// Behaviorally identical to [`load_profile`] except for the registry-ref
/// branch: when `ctx.no_auto_pull` is `true` AND the pack is not installed
/// locally, returns [`NonoError::ProfileNotFound`] verbatim (D-11) instead
/// of triggering auto-pull.
pub fn load_profile_with_context(name_or_path: &str, ctx: &ResolveContext) -> Result<Profile> {
    let (profile, origin, authored_agent) = load_profile_unchecked(name_or_path, ctx)?;
    check_agent_block(name_or_path, &profile, origin, ctx)?;
    // Plan 24 (R2-B-CR-01): the end-to-end provenance invariant, on the final
    // merged profile. Applies to inspection too, so inspection never shows a
    // block `nono run` would treat differently.
    check_agent_provenance(
        name_or_path,
        profile.agent.as_ref(),
        authored_agent.as_ref(),
    )?;
    Ok(profile)
}

/// Load a profile for inspection tooling (`nono profile show/diff/...`),
/// which never launches anything: agent blocks are permitted.
pub fn load_profile_for_inspection(name_or_path: &str) -> Result<Profile> {
    load_profile_with_context(
        name_or_path,
        &ResolveContext {
            allow_agent: true,
            inspection: true,
            ..ResolveContext::default()
        },
    )
}

/// D-14 / B-IN-09: does the named/pathed profile declare an agent block,
/// with load errors propagated instead of folded into an answer.
///
/// The embedded `policy.json` is checked on the raw JSON first (fail-closed:
/// an unparseable policy counts as declaring an agent). Every other profile
/// is resolved with `allow_agent: true` (so an agent block is reported, not
/// refused) and `no_auto_pull: true`: answering this question never fetches
/// a registry pack.
///
/// # Errors
///
/// Any profile resolution error (unknown name, unreadable or invalid file,
/// registry pack not installed).
pub fn profile_agent_status(name_or_path: &str) -> Result<bool> {
    if crate::agent_profile_gate::policy_profile_declares_agent(
        crate::config::embedded::embedded_policy_json(),
        name_or_path,
    ) {
        return Ok(true);
    }
    load_profile_with_context(name_or_path, &agent_status_resolve_context())
        .map(|p| p.agent.is_some())
}

/// The resolution context [`profile_agent_status`] uses: report agent blocks
/// rather than refuse them, and never auto-pull a registry pack.
fn agent_status_resolve_context() -> ResolveContext {
    ResolveContext {
        allow_agent: true,
        no_auto_pull: true,
        // Answering the question never launches: report the block from any
        // origin (the callers refuse agent profiles anyway).
        inspection: true,
    }
}

/// Resolve a profile and report where it came from (plan 21, B-WR-10) and the
/// agent block the named file itself declares (plan 24, R2-B-CR-01).
///
/// For the file-backed origins (`UserProfileDir`, `ExplicitFile`) the third
/// element is the raw top-level `agent` of the named file. For the other
/// origins it is the final profile's own block: the provenance comparison is
/// then trivially equal, and `check_agent_block` already refuses any agent
/// block from those origins outside inspection.
fn load_profile_unchecked(
    name_or_path: &str,
    ctx: &ResolveContext,
) -> Result<(Profile, ProfileOrigin, Option<agent::AgentConfig>)> {
    // Registry reference (namespace/name) — detect before the file path check
    // since the `/` would otherwise be treated as a path separator.
    if is_registry_ref(name_or_path) {
        return load_registry_profile_with_context(name_or_path, ctx).map(|p| {
            let own = p.agent.clone();
            (p, ProfileOrigin::Registry, own)
        });
    }

    // Direct file path: contains separator or has a recognized profile extension
    if is_file_path_ref(name_or_path) {
        let requested = Path::new(name_or_path);
        // Canonicalize once; the load reads this resolved path.
        let canonical =
            std::fs::canonicalize(requested).unwrap_or_else(|_| requested.to_path_buf());
        let (mut p, authored) = load_profile_from_path_authored(&canonical)?;
        if authored.is_some() && ctx.allow_agent && !ctx.inspection {
            let source = locate_agent_profile_file(
                name_or_path,
                ProfileOrigin::ExplicitFile,
                requested,
                &canonical,
            )?;
            // Operator amendment (Task 4): the authoritative parse is of the
            // text read through the handle the ACL trust test was made on.
            #[cfg(target_os = "windows")]
            {
                let text = agent_acl::read_trusted_profile(name_or_path, &canonical)?;
                let (raw, authored_again) = load_from_file_authored_with(&canonical, Some(text))?;
                if authored_again != authored {
                    return Err(NonoError::ProfileParse(format!(
                        "profile '{name_or_path}': the agent block changed while the profile was being loaded (fail-secure: not started)"
                    )));
                }
                p = finalize_profile(raw)?;
            }
            p.agent_source = Some(source);
        }
        return Ok((p, ProfileOrigin::ExplicitFile, authored));
    }

    // Validate profile name (alphanumeric + hyphen only)
    if !is_valid_profile_name(name_or_path) {
        return Err(NonoError::ProfileParse(format!(
            "Invalid profile name '{}': must be alphanumeric with hyphens only",
            name_or_path
        )));
    }

    // 1. Check user profiles first (allows overriding built-ins)
    let profile_path = resolve_user_profile_path(name_or_path)?;
    if profile_path.exists() {
        tracing::info!("Loading user profile from: {}", profile_path.display());
        let canonical =
            std::fs::canonicalize(&profile_path).unwrap_or_else(|_| profile_path.clone());
        let (raw, authored) = load_from_file_authored(&canonical)?;
        let mut p = finalize_profile(raw)?;
        if authored.is_some() && ctx.allow_agent && !ctx.inspection {
            p.agent_source = Some(locate_agent_profile_file(
                name_or_path,
                ProfileOrigin::UserProfileDir,
                &profile_path,
                &canonical,
            )?);
        }
        return Ok((p, ProfileOrigin::UserProfileDir, authored));
    }

    // 2. Pack-store: any installed pack that declares a profile artifact with
    // matching `install_as`. Inject the source pack ref into `profile.packs`
    // so it is always present in the verification list.
    if let Some((profile_path, pack_key)) = find_pack_store_profile(name_or_path)? {
        tracing::info!(
            "Loading pack-store profile from: {}",
            profile_path.display()
        );
        let mut profile = load_from_file(&profile_path)?;
        resolve_store_pack_session_hooks(&mut profile, &pack_key)?;
        let mut profile = finalize_profile(profile)?;
        // Inject the source pack ref so it's always present in the
        // verification list, even if the profile JSON doesn't declare it.
        if !profile.packs.contains(&pack_key) {
            profile.packs.push(pack_key);
        }
        let own = profile.agent.clone();
        return Ok((profile, ProfileOrigin::PackStore, own));
    }

    // 3. Fall back to built-in profiles
    if let Some(profile) = builtin::get_builtin(name_or_path) {
        tracing::info!("Using built-in profile: {}", name_or_path);
        let own = profile.agent.clone();
        return Ok((profile, ProfileOrigin::BuiltIn, own));
    }

    Err(NonoError::ProfileNotFound(name_or_path.to_string()))
}

/// Returns true if the string looks like a registry package reference
/// (`namespace/name` or `namespace/name@version`) rather than a filesystem path.
pub(crate) fn is_registry_ref(s: &str) -> bool {
    // Strip optional @version suffix for the path check
    let path_part = s.split_once('@').map_or(s, |(p, _)| p);
    let parts: Vec<&str> = path_part.split('/').collect();
    parts.len() == 2
        && !s.starts_with('.')
        && !s.starts_with('~')
        && !s.starts_with('/')
        && !s.ends_with(".json")
        && parts.iter().all(|p| !p.is_empty())
}

/// Returns true if the profile name looks like a direct filesystem path
/// (contains path separators or has a recognized profile file extension)
/// rather than a simple profile name or registry reference.
pub(crate) fn is_file_path_ref(s: &str) -> bool {
    !is_registry_ref(s) && (s.contains('/') || s.ends_with(".json") || s.ends_with(".jsonc"))
}

/// Stamp store provenance onto a profile's session hooks, and expand $PACK_DIR vars
///
/// This function adds provenance data for the session_hooks, so that as any profiles are extended,
/// the origination of the session hook can be traced back to the registry pack that added it.
/// Additionally, if the hook path starts with `$PACK_DIR`, the prefix is replaced with the full
/// path to the pack's install directory.
fn resolve_store_pack_session_hooks(profile: &mut Profile, pack_key: &str) -> Result<()> {
    let pack_ref = crate::package::parse_package_ref(pack_key)?;
    let install_dir = crate::package::package_install_dir(&pack_ref.namespace, &pack_ref.name)?;

    for hook in [
        &mut profile.session_hooks.before,
        &mut profile.session_hooks.after,
    ]
    .into_iter()
    .flatten()
    {
        if hook.source_pack.is_none() {
            hook.source_pack = Some(pack_ref.clone());
            if let Ok(rest) = hook.script.strip_prefix("$PACK_DIR") {
                hook.script = install_dir.join(rest);
            }
        }
    }
    Ok(())
}

/// Load a profile from a registry pack honoring the supplied resolver
/// context (Phase 37 D-12). When `ctx.no_auto_pull` is `true` and the pack
/// is not installed locally, returns [`NonoError::ProfileNotFound`] with
/// the package-ref string preserved verbatim per D-11; otherwise the
/// existing auto-pull behavior fires.
fn load_registry_profile_with_context(name_or_path: &str, ctx: &ResolveContext) -> Result<Profile> {
    let package_ref = crate::package::parse_package_ref(name_or_path)?;
    let install_dir =
        crate::package::package_install_dir(&package_ref.namespace, &package_ref.name)?;

    // Check if pack is already installed
    if !install_dir.join("package.json").exists() {
        if ctx.no_auto_pull {
            // Phase 37 D-11: fall back to ProfileNotFound (verbatim per
            // REQ-PKGS-04 acceptance #4) and emit the diagnostic-footer
            // hint to stderr so users can self-diagnose. NO network attempt
            // is made — auto-pull is structurally skipped.
            let err = NonoError::ProfileNotFound(name_or_path.to_string());
            if let Some(footer) = crate::diagnostic_formatter::format_error_footer(&err, ctx) {
                eprintln!("{footer}");
            }
            return Err(err);
        }
        eprintln!("Profile '{}' not found locally.", package_ref.key());

        // Auto-pull from registry
        crate::package_cmd::run_pull(crate::cli::PullArgs {
            package_ref: name_or_path.to_string(),
            registry: None,
            force: false,
            init: false,
            help: None,
        })?;
    }

    // Read manifest to check pack type and find profile artifacts
    let manifest_path = install_dir.join("package.json");
    if !manifest_path.exists() {
        return Err(NonoError::ProfileNotFound(format!(
            "pack '{}' failed to install",
            package_ref.key()
        )));
    }

    let manifest_json = std::fs::read_to_string(&manifest_path).map_err(NonoError::Io)?;
    let manifest: crate::package::PackageManifest =
        serde_json::from_str(&manifest_json).map_err(|e| {
            NonoError::ProfileParse(format!(
                "invalid package.json in '{}': {e}",
                package_ref.key()
            ))
        })?;

    if manifest.pack_type != crate::package::PackType::Policy {
        return Err(NonoError::ProfileParse(format!(
            "'{}' is a {} — only policy packs can be used with --profile.\n\
             Use 'nono pull {}' to install it instead.",
            package_ref.key(),
            manifest.pack_type.label(),
            package_ref.key()
        )));
    }

    // Find the profile JSON in the installed pack
    for artifact in &manifest.artifacts {
        if artifact.artifact_type == crate::package::ArtifactType::Profile {
            let install_name = artifact.install_as.as_deref().unwrap_or(&artifact.path);
            let profile_path = install_dir
                .join("profiles")
                .join(format!("{install_name}.json"));
            if profile_path.exists() {
                tracing::info!("Loading registry profile from: {}", profile_path.display());
                let mut profile = load_from_file(&profile_path)?;
                resolve_store_pack_session_hooks(&mut profile, &package_ref.key())?;
                return finalize_profile(profile);
            }
        }
    }

    Err(NonoError::ProfileParse(format!(
        "no profile found in pack '{}'",
        package_ref.key()
    )))
}

/// Load a profile from a direct file path.
///
/// The path must exist and point to a valid JSON profile file.
/// Base groups are merged automatically.
pub fn load_profile_from_path(path: &Path) -> Result<Profile> {
    load_profile_from_path_authored(path).map(|(profile, _)| profile)
}

/// [`load_profile_from_path`] plus the agent block the file itself declares.
fn load_profile_from_path_authored(path: &Path) -> Result<(Profile, Option<agent::AgentConfig>)> {
    if !path.exists() {
        return Err(NonoError::ProfileRead {
            path: path.to_path_buf(),
            source: std::io::Error::new(std::io::ErrorKind::NotFound, "profile file not found"),
        });
    }

    tracing::info!("Loading profile from path: {}", path.display());
    let (profile, authored_agent) = load_from_file_authored(path)?;
    Ok((finalize_profile(profile)?, authored_agent))
}

/// Load a raw profile from a direct file path without resolving inheritance.
#[cfg(not(target_os = "windows"))]
pub(crate) fn load_raw_profile_from_path(path: &Path) -> Result<Profile> {
    if !path.exists() {
        return Err(NonoError::ProfileRead {
            path: path.to_path_buf(),
            source: std::io::Error::new(std::io::ErrorKind::NotFound, "profile file not found"),
        });
    }

    tracing::info!("Loading raw profile from path: {}", path.display());
    parse_profile_file(path)
}

/// Resolve inheritance and apply implicit default-group merging for a raw profile.
pub(crate) fn finalize_profile(mut profile: Profile) -> Result<Profile> {
    // Phase 110 Plan 01 (PROF-01, D-10): apply the current-OS
    // `platform_overrides` block FIRST, before any other finalize step. This
    // must run before `merge_implicit_default_groups` so implicit groups see
    // the fully-merged profile, not the pre-override one.
    profile = apply_platform_overrides(profile)?;
    // Phase 110 Plan 01 (PROF-01, `719975cf` #1380): re-run the validators
    // that only saw pre-merge values. `apply_platform_overrides` can
    // introduce custom_credentials/env_credentials/set_vars entries that
    // `parse_profile_file`/`parse_profile_bytes` never saw (they validate
    // before `extends`/`platform_overrides` resolution), so skipping this
    // re-validation would let an override-introduced invalid entry bypass
    // validation entirely (T-110-03).
    validate_profile_custom_credentials(&profile)?;
    validate_env_credential_keys(&profile)?;
    if let Some(env_config) = profile.environment.as_ref() {
        if !env_config.set_vars.is_empty() {
            if let Some(err) = crate::exec_strategy::validate_set_vars(&env_config.set_vars) {
                return Err(NonoError::ProfileParse(err));
            }
        }
    }
    merge_implicit_default_groups(&mut profile)?;
    // D-06: re-run the no_proxy/allow_domain overlap check on the fully
    // extends-merged profile. `parse_profile_file`/`parse_profile_bytes`
    // only see one file's own fields at a time, so a child's no_proxy
    // overlapping a BASE profile's allow_domain (inherited via `extends`)
    // is invisible until after resolve_extends has merged the chain — which
    // has already happened by the time finalize_profile receives `profile`
    // (see `load_from_file`).
    validate_profile_no_proxy(&profile)?;
    validate_profile_network_entries(&profile)?;
    validate_profile_path_patterns(&profile)?;
    Ok(profile)
}

/// Resolve inheritance and apply implicit default-group merging for a raw profile.
pub(crate) fn resolve_and_finalize_profile(profile: Profile) -> Result<Profile> {
    finalize_profile(resolve_extends(profile, &mut Vec::new(), 0, None, None)?)
}

/// Get the implicit default groups for a finalized profile.
///
/// The built-in `default` profile is now the canonical source of implicit
/// groups. The `default` profile itself does not inherit any additional groups.
fn implicit_default_groups(profile: &Profile) -> Result<Vec<String>> {
    if profile.meta.name == "default" {
        return Ok(Vec::new());
    }

    let default = crate::policy::get_policy_profile("default")?
        .ok_or_else(|| NonoError::ProfileNotFound("default".to_string()))?;
    Ok(default.security.groups)
}

/// Merge the implicit default profile groups into a finalized profile.
///
/// User profiles loaded from file only declare their own groups in
/// `security.groups`. Built-in profiles also resolve through the same raw
/// profile pipeline before implicit default groups are merged.
/// This function applies:
/// `((implicit_default_groups + profile.groups) - profile.policy.exclude_groups)`.
///
/// This means exclusions win even if the same group is also added explicitly in
/// `security.groups`.
fn merge_implicit_default_groups(profile: &mut Profile) -> Result<()> {
    let policy = crate::policy::load_embedded_policy()?;
    let exclusions = &profile.policy.exclude_groups;
    crate::policy::validate_group_exclusions(&policy, exclusions)?;

    let mut merged = implicit_default_groups(profile)?;
    // Append profile-specific groups (avoiding duplicates)
    let mut seen: std::collections::HashSet<String> = merged.iter().cloned().collect();
    for g in &profile.security.groups {
        if seen.insert(g.clone()) {
            merged.push(g.clone());
        }
    }
    if !exclusions.is_empty() {
        let exclude_set: std::collections::HashSet<&String> = exclusions.iter().collect();
        merged.retain(|g| !exclude_set.contains(g));
    }
    profile.security.groups = merged;
    Ok(())
}

/// Phase 126.1 plan 35 (R3-B-CR-02, R3-B-WR-04): an agent profile is a single
/// self-contained file. When the file declares an `agent` block it may not
/// carry a base (`extends`), a session hook, a `hooks` entry, a `packs`
/// dependency or a dynamic token (`@<provider>:<query>`), at the top level or
/// in any `platform_overrides.<os>` block (every OS block is checked, not only
/// the host's). Each of these either brings host code into a launch whose
/// supervisor holds the user key, or lets content the user did not author in
/// this file shape the launch. Called FIRST after the typed deserialize, on
/// both parse entry points, so it runs before any base is read, before the ACL
/// read, before capabilities are built and before anything is logged.
///
/// `label` names the profile in messages (a path or "bytes"). Messages name
/// the field path and the rule, never a value.
fn validate_agent_profile_self_contained(label: &str, profile: &Profile) -> Result<()> {
    check_self_contained(label, profile, "", profile.agent.is_some())?;
    if profile.agent.is_some() {
        check_agent_templates(label, profile)?;
    }
    Ok(())
}

/// Phase 126.1 plan 36 (R3-B-CR-01): the template-token half of the rule. In a
/// profile with an agent block every string value and every object key (top
/// level, the agent block and every `platform_overrides.<os>` block) may name
/// only nono's own path variables ([`BUILTIN_TEMPLATE_VARS`] and a leading
/// `~`). Any other bare `$NAME`, any `${...}` and any `%NAME%` is refused
/// before capabilities are built, before any path is expanded and before
/// anything is logged, because `policy::expand_env_vars` would otherwise read
/// the value from the supervisor's environment (the user key's source
/// included). The message names the field path and the token class, never the
/// variable's name or value.
fn check_agent_templates(label: &str, profile: &Profile) -> Result<()> {
    let value = serde_json::to_value(profile).map_err(|_| {
        NonoError::ProfileParse(format!(
            "profile '{label}': an agent profile must be self-contained: the profile could not \
             be scanned for environment templates (fail-secure: not started)"
        ))
    })?;
    match find_non_builtin_template(&value, "") {
        Some(field_path) => Err(NonoError::ProfileParse(format!(
            "profile '{label}': an agent profile must be self-contained: {field_path}: a \
             non-built-in environment template is not allowed (only $WORKDIR, $HOME, \
             $TMPDIR, $UID, $XDG_*, $NONO_CONFIG, $NONO_PACKAGES and a leading ~; \
             fail-secure: not started)"
        ))),
        None => Ok(()),
    }
}

/// Walk `value` schema-free; return the field path of the first string (or
/// object key) that carries a template token outside [`BUILTIN_TEMPLATE_VARS`].
/// A matching object KEY is reported as `<parent>.<key>`: the key text is the
/// template and must not be echoed.
fn find_non_builtin_template(value: &serde_json::Value, path: &str) -> Option<String> {
    match value {
        serde_json::Value::String(s) => {
            (!crate::policy::non_builtin_template_tokens(s, BUILTIN_TEMPLATE_VARS).is_empty())
                .then(|| path.to_string())
        }
        serde_json::Value::Array(items) => items
            .iter()
            .enumerate()
            .find_map(|(i, v)| find_non_builtin_template(v, &format!("{path}[{i}]"))),
        serde_json::Value::Object(map) => map.iter().find_map(|(k, v)| {
            if !crate::policy::non_builtin_template_tokens(k, BUILTIN_TEMPLATE_VARS).is_empty() {
                return Some(format!("{path}.<key>"));
            }
            let child = if path.is_empty() {
                k.clone()
            } else {
                format!("{path}.{k}")
            };
            find_non_builtin_template(v, &child)
        }),
        _ => None,
    }
}

fn self_contained_refusal(label: &str, field_path: &str) -> NonoError {
    NonoError::ProfileParse(format!(
        "profile '{label}': an agent profile must be self-contained: {field_path} is not \
         allowed in a profile with an agent block (no extends, hooks, packs or dynamic \
         tokens; fail-secure: not started)"
    ))
}

/// Inner walk. `is_agent` is the OUTER file's agent status: an override block
/// cannot carry its own `agent` (refused at deserialize), so the recursion
/// validates the override's structure with the file's status.
fn check_self_contained(
    label: &str,
    profile: &Profile,
    prefix: &str,
    is_agent: bool,
) -> Result<()> {
    if !is_agent {
        return Ok(());
    }
    // IMPORTANT: exhaustive destructure, no `..` rest pattern, so adding a
    // `Profile` field without classifying it here fails to compile (E0027).
    // Classes: (a) refused when non-empty, (b) recursed into, (c) scanned for
    // dynamic tokens, (d) inert for this rule (reason stated).
    let Profile {
        // (a) a base profile: content the user did not author in this file.
        extends,
        // (d) descriptive metadata; destructured below.
        meta,
        // (d) group selection and mode switches; destructured below.
        security,
        // (c) path lists scanned below.
        filesystem,
        // (c) path lists scanned below.
        policy,
        // (d) covered by the allow-all and user-key rules elsewhere; destructured below.
        network,
        // (d) diagnostics rendering only; destructured below.
        diagnostics,
        // (d) Linux-specific sandbox tuning; destructured below.
        linux,
        // (d) credential references; destructured below.
        env_credentials,
        // (d) environment filtering and static values; destructured below.
        environment,
        // (d) workdir access level; destructured below.
        workdir,
        // (a) host hook installation into the target application.
        hooks,
        // (d) rollback settings; destructured below.
        rollback,
        // (d) URL-open delegation; destructured below.
        open_urls,
        // (d) macOS opt-in gate; needs a CLI flag too.
        allow_launch_services: _,
        // (d) deprecated, ignored.
        interactive: _,
        // (d) names of directories skipped by scans.
        skipdirs: _,
        // (d) AIPC widening; destructured below.
        capabilities,
        // (a) pack dependencies join the launch.
        packs,
        // (d) the sandboxed program itself.
        binary: _,
        // (d) arguments of the sandboxed program itself.
        command_args: _,
        // (d) macOS-only raw rules; ignored on Windows, the only agent OS.
        unsafe_macos_seatbelt_rules: _,
        // (b) recursed into below.
        platform_overrides,
        // (d) a token-arm selector for the sandboxed child.
        windows_low_il_broker: _,
        // (d) this block is the subject of the rule.
        agent: _,
        // (d) resolver-set provenance, never read from JSON.
        agent_source: _,
        // (d) interpreter names resolved and coverage-checked at launch.
        windows_interpreters: _,
        // (a) host processes run by the supervisor.
        session_hooks,
        // (d) command allow/deny lists; destructured below.
        commands,
        // (d) a strict-by-default relaxation flag with its own checks.
        allow_parent_of_protected: _,
    } = profile;

    // R4-B-IN-03: every nested config struct above is destructured exhaustively
    // too (no `..`), so a new field in any of them fails to compile (E0027)
    // here until it is classified. None of these fields runs host code or names
    // content from outside this file; each is (c) or (d) for the reason given.
    // A field that does must be refused with `self_contained_refusal` instead.
    // `SessionHooks` and `HooksConfig` (the host-process carriers) and every
    // `CustomCredentialDef` value are destructured the same way (R5-C-WR-02);
    // the leaf `SessionHook` and `HookConfig` are refused wholesale, so their
    // fields cannot widen what an agent profile runs.
    // Scalars and enums bound `_` in `Profile` above stay `_`: a bool, a
    // `Vec<String>` of names or an `Option<bool>` has no field to add.
    let ProfileMeta {
        // (d) display name, version and description text.
        name: _,
        version: _,
        description: _,
        author: _,
    } = meta;
    let SecurityConfig {
        // (d) names of embedded policy groups, resolved from the binary.
        groups: _,
        // (d) command names exempted from the deny groups; names, not code.
        allowed_commands: _,
        // (d) enum mode switches for the sandboxed child.
        signal_mode: _,
        process_info_mode: _,
        ipc_mode: _,
        // (d) a flag; runtime elevation is supervised and prompted.
        capability_elevation: _,
        // (d) an enum policy for Linux WSL2 only.
        wsl2_proxy_policy: _,
    } = security;
    let NetworkConfig {
        // (d) network switches, proxy profile names, host and port lists:
        // filtering data the proxy enforces, covered by the allow-all rule.
        block: _,
        network_profile: _,
        allow_domain: _,
        deny_domain: _,
        no_proxy: _,
        open_port: _,
        open_port_range: _,
        listen_port: _,
        listen_port_range: _,
        connect_port: _,
        upstream_proxy: _,
        upstream_bypass: _,
        allow_http2: _,
        // (d) credential route names authored in this file; the user-key
        // reuse rule refuses any that reaches the user key.
        credentials: _,
        // (d) route definitions authored in this file; each value is
        // destructured below (R5-C-WR-02).
        custom_credentials,
    } = network;
    // R6-C-WR-02 stop rule: every struct- or enum-typed field reachable from a
    // `CustomCredentialDef` is destructured below with no `..` rest pattern
    // and no wildcard match arm, so adding a field anywhere under a route
    // fails to compile (E0027) until it is classified here. The walk stops
    // at a LEAF: a scalar, a `String`, or a collection (`Option`, `Vec`,
    // `HashMap`) of those. An enum is NEVER a leaf, not even a unit-only one
    // (R7-C-IN-06): every enum reachable from a route is matched variant by
    // variant with no wildcard arm, so a new variant, data-carrying or not,
    // fails to compile (E0004) until it is classified here.
    use nono_proxy::config::{
        AwsAuthConfig, CaptureConfig, CaptureResponseField, CaptureResponseFieldKind,
        ClientAssertionConfig, SpiffeAuthConfig,
    };
    use nono_proxy::rate_limit::RouteRateLimitConfig;
    for def in custom_credentials.values() {
        // R5-C-WR-02: exhaustive, so a new route field fails to compile here
        // until it is classified. No field names a program: a credential
        // reference (`credential_key`, `auth.client_secret`) is resolved by
        // `nono::keystore::load_secret`, which runs only its own fixed
        // credential-manager binary for a manager scheme, never a path or
        // command from this file; the user-key reuse rule refuses a reference
        // that reaches the user key.
        let CustomCredentialDef {
            // (d) the upstream URL the proxy forwards this route to.
            upstream: _,
            // (d) a credential reference; see above.
            credential_key: _,
            // (d) OAuth2 client_credentials settings; destructured below.
            auth,
            // (d) where and how the proxy injects the credential: header,
            // URL path or query parameter names and formats. `inject_mode`
            // is an enum, matched variant by variant below.
            inject_mode,
            inject_header: _,
            credential_format: _,
            path_pattern: _,
            path_replacement: _,
            query_param_name: _,
            // (d) the phantom-token variable name given to the child.
            env_var: _,
            // (d) method+path filtering rules; destructured below.
            endpoint_rules,
            // (d) a CA certificate file the proxy trusts for this upstream;
            // read as data, never run. Its string is scanned by the template
            // rule like every other string (class (c)).
            tls_ca: _,
            // (d) AWS SigV4 settings; destructured below.
            aws_auth,
            // (d) SPIFFE Workload API settings; destructured below.
            spiffe,
            // (d) response-direction token rewrite settings; destructured
            // below.
            capture,
            // (d) per-route rate-limit bounds; destructured below.
            rate_limit,
        } = def;
        // R7-C-IN-06: every variant, no wildcard arm, so a new injection mode
        // fails to compile (E0004) until it is classified here.
        if let Some(inject_mode) = inject_mode {
            match inject_mode {
                // (d) carries no data: a leaf. Header name and format are the
                // sibling string fields above.
                InjectMode::Header => {}
                // (d) carries no data: a leaf. Pattern and replacement are the
                // sibling string fields above.
                InjectMode::UrlPath => {}
                // (d) carries no data: a leaf. The parameter name is the
                // sibling string field above.
                InjectMode::QueryParam => {}
                // (d) carries no data: a leaf. The credential string is split
                // into user and password at injection time.
                InjectMode::BasicAuth => {}
            }
        }
        let client_assertion = match auth {
            Some(OAuth2Config {
                // (d) the token endpoint URL the proxy POSTs to; data, never
                // run.
                token_url: _,
                // (d) the OAuth2 client id string sent in the token request.
                client_id: _,
                // (d) a credential reference resolved by `load_secret`; see
                // above.
                client_secret: _,
                // (d) the requested scope string.
                scope: _,
                // (d) the client-assertion source; matched below.
                client_assertion,
                // (d) extra form parameter names and values for the token
                // request; strings sent upstream, never run.
                extra_params: _,
            }) => client_assertion.as_ref(),
            None => None,
        };
        // Every variant, no wildcard arm: a new variant fails to compile.
        match client_assertion {
            Some(ClientAssertionConfig::SpiffeJwt {
                // (d) a Workload API socket path the proxy connects to as a
                // client; a socket, never a program.
                workload_api_socket: _,
                // (d) JWT-SVID audience strings.
                audience: _,
                // (d) an SVID selection hint string.
                svid_hint: _,
            }) => {}
            None => {}
        }
        for EndpointRule {
            // (d) an HTTP method name the rule matches.
            method: _,
            // (d) a URL path glob the rule matches; it only narrows the route.
            path: _,
        } in endpoint_rules
        {}
        if let Some(AwsAuthConfig {
            // (d) AWS profile, region and service names; the proxy answers
            // such a route 501 and loads no credential for it.
            profile: _,
            region: _,
            service: _,
        }) = aws_auth
        {}
        if let Some(spiffe) = spiffe {
            match spiffe {
                SpiffeAuthConfig::Jwt {
                    // (d) a Workload API socket path the proxy connects to as
                    // a client; a socket, never a program.
                    workload_api_socket: _,
                    // (d) JWT-SVID audience strings.
                    audience: _,
                    // (d) the header name the SVID is injected into.
                    inject_header: _,
                    // (d) a format string for the injected value.
                    credential_format: _,
                    // (d) an SVID selection hint string.
                    svid_hint: _,
                } => {}
            }
        }
        if let Some(CaptureConfig {
            // (d) response-body fields to rewrite; destructured below.
            response_fields,
            // (d) request-body field names carrying a nonce; strings.
            request_nonce_fields: _,
            // (d) a response size bound.
            max_response_bytes: _,
        }) = capture
        {
            for CaptureResponseField {
                // (d) a JSON path string into the response body.
                path: _,
                // (d) an enum, matched variant by variant below.
                kind,
            } in response_fields
            {
                // R7-C-IN-06: every variant, no wildcard arm, so a new kind
                // fails to compile (E0004) until it is classified here.
                match kind {
                    // (d) carries no data: a leaf. The value is minted as an
                    // atomic phantom.
                    CaptureResponseFieldKind::Opaque => {}
                    // (d) carries no data: a leaf. The value is minted with
                    // JWT structure-aware handling.
                    CaptureResponseFieldKind::Jwt => {}
                }
            }
        }
        if let Some(RouteRateLimitConfig {
            // (d) per-route rate-limit bounds, validated at load.
            requests_per_minute: _,
            burst: _,
        }) = rate_limit
        {}
    }
    let DiagnosticsConfig {
        // (d) names of diagnostics to hide from post-run output.
        suppress_system_services: _,
        // destructured below.
        redaction,
    } = diagnostics;
    let DiagnosticsRedaction {
        // (d) name patterns whose values are redacted; widens scrubbing only.
        extra_env_vars: _,
    } = redaction;
    let LinuxConfig {
        // (d) an enum mediation mode for Linux only.
        af_unix_mediation: _,
    } = linux;
    let SecretsConfig {
        // (d) keystore account -> variable name mappings authored in this
        // file; the user-key reuse rule refuses one that reaches the user key.
        mappings: _,
    } = env_credentials;
    if let Some(environment) = environment {
        let EnvironmentConfig {
            // (d) name lists that narrow what the child inherits.
            allow_vars: _,
            deny_vars: _,
            // (c) values are expanded like paths; the template rule
            // (`check_agent_templates`) scans every string and key, so only
            // built-in variables can appear.
            set_vars: _,
        } = environment;
    }
    let WorkdirConfig {
        // (d) an enum access level for the working directory.
        access: _,
    } = workdir;
    let RollbackConfig {
        // (d) snapshot exclusion patterns; they only reduce what is saved.
        exclude_patterns: _,
        exclude_globs: _,
    } = rollback;
    if let Some(open_urls) = open_urls {
        let OpenUrlConfig {
            // (d) origins the supervisor may open on request; supervised,
            // per-request and prompted.
            allow_origins: _,
            allow_localhost: _,
        } = open_urls;
    }
    let CapabilitiesConfig {
        // destructured below.
        aipc,
    } = capabilities;
    if let Some(aipc) = aipc {
        let AipcConfig {
            // (d) handle-type widening tokens, validated by their own parsers;
            // the supervisor's own Job Object stays refused at runtime.
            socket: _,
            pipe: _,
            job_object: _,
            event: _,
            mutex: _,
        } = aipc;
    }
    let CommandsConfig {
        // (d) command name allow/deny lists for the child; names, not code.
        allow: _,
        deny: _,
    } = commands;

    // R5-C-WR-02: the two structs that carry host processes are destructured
    // exhaustively too, so a new field in either (a third session hook, a
    // second hook map) fails to compile here (E0027) until it is classified.
    // Their leaf types `SessionHook` and `HookConfig` need no destructure:
    // a present `SessionHook` and any `HookConfig` entry are refused
    // wholesale below, so no field of theirs can widen what an agent profile
    // runs.
    let SessionHooks {
        // (a) a host process run before the sandboxed child; refused when Some.
        before,
        // (a) a host process run after the sandboxed child; refused when Some.
        after,
    } = session_hooks;
    let HooksConfig {
        // (a) hook installation into target applications; refused when non-empty.
        hooks: hook_map,
    } = hooks;

    if extends.is_some() {
        return Err(self_contained_refusal(label, &format!("{prefix}extends")));
    }
    if before.is_some() {
        return Err(self_contained_refusal(
            label,
            &format!("{prefix}session_hooks.before"),
        ));
    }
    if after.is_some() {
        return Err(self_contained_refusal(
            label,
            &format!("{prefix}session_hooks.after"),
        ));
    }
    if !hook_map.is_empty() {
        return Err(self_contained_refusal(label, &format!("{prefix}hooks")));
    }
    if !packs.is_empty() {
        return Err(self_contained_refusal(label, &format!("{prefix}packs")));
    }

    // (c) dynamic tokens. Exhaustive over both structs for the same reason.
    let FilesystemConfig {
        allow,
        read,
        write,
        allow_file,
        read_file,
        write_file,
        unix_socket,
        unix_socket_bind,
        unix_socket_dir,
        unix_socket_dir_bind,
        unix_socket_subtree,
        unix_socket_subtree_bind,
        deny,
        bypass_protection: fs_bypass_protection,
        // names of save-prompt suppressions, not path grants.
        suppress_save_prompt: _,
    } = filesystem;
    let PolicyPatchConfig {
        // names of embedded groups, not paths.
        exclude_groups: _,
        add_allow_read,
        add_allow_write,
        add_allow_readwrite,
        add_deny_access,
        // command names, not paths.
        add_deny_commands: _,
        bypass_protection,
    } = policy;
    let token_lists: [(&str, &Vec<String>); 19] = [
        ("filesystem.allow", allow),
        ("filesystem.read", read),
        ("filesystem.write", write),
        ("filesystem.allow_file", allow_file),
        ("filesystem.read_file", read_file),
        ("filesystem.write_file", write_file),
        ("filesystem.unix_socket", unix_socket),
        ("filesystem.unix_socket_bind", unix_socket_bind),
        ("filesystem.unix_socket_dir", unix_socket_dir),
        ("filesystem.unix_socket_dir_bind", unix_socket_dir_bind),
        ("filesystem.unix_socket_subtree", unix_socket_subtree),
        (
            "filesystem.unix_socket_subtree_bind",
            unix_socket_subtree_bind,
        ),
        ("filesystem.deny", deny),
        ("filesystem.bypass_protection", fs_bypass_protection),
        ("policy.add_allow_read", add_allow_read),
        ("policy.add_allow_write", add_allow_write),
        ("policy.add_allow_readwrite", add_allow_readwrite),
        ("policy.add_deny_access", add_deny_access),
        ("policy.bypass_protection", bypass_protection),
    ];
    for (field, entries) in token_lists {
        if entries
            .iter()
            .any(|entry| crate::dynamic_tokens::is_dynamic_token(entry))
        {
            return Err(self_contained_refusal(
                label,
                &format!("{prefix}{field} (dynamic token)"),
            ));
        }
    }

    // (b) every OS block, not only the host's.
    if let Some(overrides) = platform_overrides {
        let PlatformOverrides {
            macos,
            linux,
            windows,
        } = overrides;
        for (os, slot) in [("macos", macos), ("linux", linux), ("windows", windows)] {
            if let Some(block) = slot {
                let nested = format!("{prefix}platform_overrides.{os}.");
                check_self_contained(label, &block.0, &nested, is_agent)?;
            }
        }
    }
    Ok(())
}

/// Parse a profile from raw bytes. Performs the same legacy-key fail-closed
/// check as `parse_profile_file` (WR-01 / Plan 36-04b) — `--strict` mode
/// rejects raw drafts with both `override_deny` AND `bypass_protection` keys;
/// non-strict mode emits a one-time stderr warn via `DeprecationCounter`.
///
/// Used by `cmd_promote` to parse draft bytes without committing to a
/// `&Path` indirection. Upstream `829c341a` introduced this helper; the
/// fork's WR-01 fail-closed branch must remain (Plan 36-04b carry-forward).
///
/// # ORDER-OF-OPERATIONS (WR-01 fail-closed preservation per Plan 36-04b
/// REQ-WRU-01/02; this ORDER IS SECURITY-CRITICAL):
///
/// 1. Convert bytes to `&str` for raw-key inspection.
/// 2. Run `detect_legacy_override_deny_key` (one-time deprecation warning).
/// 3. Run `raw_profile_has_both_bypass_and_override_keys` fail-closed check
///    FIRST (before any deserialize). If both legacy `override_deny` AND
///    canonical `bypass_protection` keys are present, refuse.
/// 4. Final `jsonc_parser::parse_to_serde_value` typed deserialize (supports JSONC).
/// 5. Run `validate_profile_custom_credentials` + `validate_env_credential_keys`
///    + `validate_profile_aipc_tokens` (same as `parse_profile_file`).
pub(crate) fn parse_profile_bytes(bytes: &[u8]) -> Result<Profile> {
    let content = std::str::from_utf8(bytes)
        .map_err(|e| NonoError::ProfileParse(format!("profile bytes are not valid UTF-8: {e}")))?;
    // Step 2 — one-time deprecation warning for legacy `override_deny` key.
    detect_legacy_override_deny_key(content);
    // Step 3 — fail-closed dual-key check (WR-01). This MUST run before
    // any deserialize so the deserializer cannot mask the dual-key state.
    if raw_profile_has_both_bypass_and_override_keys(content) {
        return Err(NonoError::ProfileParse(
            "profile bytes: `policy.bypass_protection` and `policy.override_deny` \
             must not be set simultaneously. Use only `bypass_protection`; \
             `override_deny` is the legacy alias and cannot coexist with the \
             canonical key (D-36-B3 / WR-01)."
                .to_string(),
        ));
    }
    // Step 4 — final typed deserialize (JSONC: allows comments + trailing commas).
    let parse_options = jsonc_parser::ParseOptions {
        allow_comments: true,
        allow_trailing_commas: true,
        ..Default::default()
    };
    let profile: Profile = jsonc_parser::parse_to_serde_value(content, &parse_options)
        .map_err(|e| NonoError::ProfileParse(e.to_string()))?;
    // Plan 35 (R3-B-CR-02): the self-contained rule for agent profiles runs
    // first, before any other validator.
    validate_agent_profile_self_contained("bytes", &profile)?;
    // Step 5 — post-parse validation (mirrors parse_profile_file).
    validate_profile_custom_credentials(&profile)?;
    validate_env_credential_keys(&profile)?;
    validate_profile_aipc_tokens(&profile)?;
    validate_profile_redaction(&profile)?;
    // D-06: direct (same-file) no_proxy/allow_domain overlap check. The
    // extends-inherited case is caught later, in finalize_profile, once the
    // base chain is merged.
    validate_profile_no_proxy(&profile)?;
    validate_profile_network_entries(&profile)?;
    validate_profile_path_patterns(&profile)?;
    // Validate environment.set_vars keys (reserved/invalid keys are fatal)
    if let Some(env_config) = profile.environment.as_ref() {
        if !env_config.set_vars.is_empty() {
            if let Some(err) = crate::exec_strategy::validate_set_vars(&env_config.set_vars) {
                return Err(NonoError::ProfileParse(err));
            }
        }
    }
    Ok(profile)
}

/// Parse a profile JSON file without resolving inheritance.
///
/// Returns the raw deserialized `Profile` with `extends` still set.
/// Used during inheritance resolution to load base profiles without
/// triggering infinite recursion.
fn parse_profile_file(path: &Path) -> Result<Profile> {
    let content = fs::read_to_string(path).map_err(|e| NonoError::ProfileRead {
        path: path.to_path_buf(),
        source: e,
    })?;
    parse_profile_text(path, content)
}

/// [`parse_profile_file`] over text the caller already read (plan 25: an
/// agent profile is parsed from the bytes read through the handle the trust
/// test was made on). `path` is only used for messages.
fn parse_profile_text(path: &Path, content: String) -> Result<Profile> {
    // Plan 34-04b Option C: emit a one-time deprecation warning if this
    // profile uses the legacy `bypass_protection` JSON key (upstream f0abd413
    // renamed it to `bypass_protection`; both continue to deserialize for
    // v2.3 backwards-compat via the serde alias on PolicyPatchConfig).
    detect_legacy_override_deny_key(&content);

    // WR-01 fail-closed (REVIEW.md): reject profiles that include BOTH
    // `policy.bypass_protection` AND `policy.override_deny`. The serde alias
    // would silently keep one list and drop the other (non-deterministic by
    // JSON key order), which is a security-relevant fail-open during
    // migration.  Use only the canonical key.
    if raw_profile_has_both_bypass_and_override_keys(&content) {
        return Err(NonoError::ProfileParse(format!(
            "profile '{}': `policy.bypass_protection` and `policy.override_deny` \
             must not be set simultaneously. Use only `bypass_protection`; \
             `override_deny` is the legacy alias and cannot coexist with the \
             canonical key (D-36-B3 / WR-01).",
            path.display()
        )));
    }

    let parse_options = jsonc_parser::ParseOptions {
        allow_comments: true,
        allow_trailing_commas: true,
        ..Default::default()
    };
    let profile: Profile = jsonc_parser::parse_to_serde_value(&content, &parse_options)
        .map_err(|e| NonoError::ProfileParse(e.to_string()))?;

    // Plan 35 (R3-B-CR-02): the self-contained rule for agent profiles runs
    // first, before any other validator (and before any base is read).
    validate_agent_profile_self_contained(&path.display().to_string(), &profile)?;

    // Validate custom credentials for security issues
    validate_profile_custom_credentials(&profile)?;

    // Validate env_credentials keys (URI entries need structural validation)
    validate_env_credential_keys(&profile)?;

    // Validate AIPC-01 (Phase 18) capability widening tokens at parse time so
    // unknown tokens fail loudly here rather than at the first capability
    // request. Reuses Profile::resolve_aipc_allowlist's per-type from_token
    // parsers.
    validate_profile_aipc_tokens(&profile)?;
    validate_profile_redaction(&profile)?;

    // D-06: direct (same-file) no_proxy/allow_domain overlap check. The
    // extends-inherited case is caught later, in finalize_profile, once the
    // base chain is merged.
    validate_profile_no_proxy(&profile)?;
    validate_profile_network_entries(&profile)?;
    validate_profile_path_patterns(&profile)?;

    // Validate environment.set_vars keys (reserved/invalid keys are fatal)
    if let Some(env_config) = profile.environment.as_ref() {
        if !env_config.set_vars.is_empty() {
            if let Some(err) = crate::exec_strategy::validate_set_vars(&env_config.set_vars) {
                return Err(NonoError::ProfileParse(err));
            }
        }
    }

    Ok(profile)
}

/// Load a profile from a JSON file, resolving inheritance. The parent
/// directory is passed as context so `extends` can resolve sibling profiles.
fn load_from_file(path: &Path) -> Result<Profile> {
    load_from_file_authored(path).map(|(profile, _)| profile)
}

/// [`load_from_file`] that also returns the agent block the named file itself
/// declares (read from the raw parse, before `extends` resolution). The caller
/// compares it with the final profile's block (`check_agent_provenance`).
fn load_from_file_authored(path: &Path) -> Result<(Profile, Option<agent::AgentConfig>)> {
    load_from_file_authored_with(path, None)
}

/// [`load_from_file_authored`] that parses `trusted_text` (when given) instead
/// of reading the file again.
fn load_from_file_authored_with(
    path: &Path,
    trusted_text: Option<String>,
) -> Result<(Profile, Option<agent::AgentConfig>)> {
    // D-13: the context directory is the CANONICAL parent so a link or
    // junction at the profile path resolves siblings from the real directory
    // (#1536 / #1571), and so the allowed-roots check compares canonical paths.
    let canonical = std::fs::canonicalize(path).map_err(|e| NonoError::ProfileRead {
        path: path.to_path_buf(),
        source: e,
    })?;
    let profile = match trusted_text {
        Some(text) => parse_profile_text(&canonical, text)?,
        None => parse_profile_file(&canonical)?,
    };
    let authored_agent = profile.agent.clone();
    // #1702: a draft profile never supplies or receives sibling context.
    let context_dir = canonical
        .parent()
        .filter(|dir| !is_under_user_profile_draft_dir(dir));
    let resolved = resolve_extends(profile, &mut Vec::new(), 0, context_dir, Some(&canonical))?;
    Ok((resolved, authored_agent))
}

// ============================================================================
// Profile inheritance (extends)
// ============================================================================

/// Maximum depth for profile inheritance chains.
const MAX_INHERITANCE_DEPTH: usize = 10;

/// Resolve the `extends` chain for a profile.
///
/// If the profile declares `extends` (one or more base names), each base is
/// loaded and resolved recursively, then they are fold-merged left-to-right.
/// The accumulated base is finally merged with the child. When `context_dir`
/// is set, sibling `<name>.json` files are checked first so project-local
/// profiles can reference each other by name. `source_file` is the path of
/// the file whose extends are being resolved so sibling lookup can skip
/// self-references (e.g. `.nono/codex.json` extending `"codex"` should not
/// resolve to itself). The `visited` vec tracks profile names already in the
/// chain to detect circular dependencies.
///
/// Shared transitive bases are handled naturally: `visited` tracks only the
/// current ancestor chain (push before recurse, pop after). When two siblings
/// share a transitive base, it is resolved once per sibling; because
/// `merge_profiles` is idempotent, the result is correct. Only true cycles
/// (a profile extending one of its own ancestors) are rejected.
fn resolve_extends(
    child: Profile,
    visited: &mut Vec<String>,
    depth: usize,
    context_dir: Option<&Path>,
    source_file: Option<&Path>,
) -> Result<Profile> {
    let base_names = match child.extends {
        Some(ref names) => names.clone(),
        None => return Ok(child),
    };

    if depth >= MAX_INHERITANCE_DEPTH {
        return Err(NonoError::ProfileInheritance(format!(
            "inheritance chain too deep (max {}): {}",
            MAX_INHERITANCE_DEPTH,
            visited.join(" -> ")
        )));
    }

    // Resolve each base and fold-merge them left-to-right
    let mut accumulated_base: Option<Profile> = None;
    for base_name in &base_names {
        if visited.contains(base_name) {
            return Err(NonoError::ProfileInheritance(format!(
                "circular dependency detected: {} -> {}",
                visited.join(" -> "),
                base_name
            )));
        }

        visited.push(base_name.clone());

        let resolved = load_base_profile_raw(base_name, context_dir, source_file)?;
        // A file-backed base resolves its own nested `extends` from its own
        // canonical directory (#1571), which the allowed-roots check admits.
        let (base, next_context, next_source) = match resolved {
            ResolvedBase::Sibling(p, path) => {
                let ctx = path.parent().map(Path::to_path_buf);
                (p, ctx, Some(path))
            }
            ResolvedBase::Global(p) => (p, None, None),
        };
        let resolved_base = resolve_extends(
            base,
            visited,
            depth + 1,
            next_context.as_deref(),
            next_source.as_deref(),
        )?;
        reject_agent_in_base(base_name, &resolved_base)?;
        // Pop to restore the stack to the pre-base state. On the error path
        // above (? propagation), visited is abandoned so the missing pop is harmless.
        visited.pop();

        accumulated_base = Some(match accumulated_base {
            Some(acc) => merge_profiles(acc, resolved_base),
            None => resolved_base,
        });
    }

    match accumulated_base {
        Some(base) => Ok(merge_profiles(base, child)),
        None => Ok(child),
    }
}

/// Phase 126.1: the `agent` block is not inheritable. A base profile that
/// carries one is an error (RESEARCH Pitfall 8); only the extending profile
/// may declare it.
///
/// Plan 24 (R2-B-CR-01): a resolved base still carries its unapplied
/// `platform_overrides`, which `merge_profiles` preserves into the child. An
/// agent block in any OS slot is therefore refused here as well (the
/// deserializer refuses it at parse time; this covers programmatically built
/// bases and is the second, independent layer).
fn reject_agent_in_base(base_name: &str, base: &Profile) -> Result<()> {
    if base.agent.is_some() {
        return Err(NonoError::ProfileInheritance(format!(
            "base profile '{base_name}' carries an `agent` block; the agent block may only be declared by the extending profile (the agent key contract is not inheritable)"
        )));
    }
    if let Some(overrides) = base.platform_overrides.as_ref() {
        for (os, slot) in [
            ("macos", overrides.macos.as_ref()),
            ("linux", overrides.linux.as_ref()),
            ("windows", overrides.windows.as_ref()),
        ] {
            if slot.is_some_and(|o| o.0.agent.is_some()) {
                return Err(NonoError::ProfileInheritance(format!(
                    "base profile '{base_name}' carries an `agent` block inside platform_overrides.{os}; the agent block may only be declared at the top level of the extending profile (the agent key contract is not inheritable)"
                )));
            }
        }
    }
    Ok(())
}

/// Plan 24 (R2-B-CR-01): the provenance invariant. The agent block on the
/// FINAL resolved profile (after `extends`, `merge_profiles` and
/// `apply_platform_overrides`) must be exactly the block declared at the top
/// level of the one file the user named. A pure function so every spelling of
/// "some other path set the agent field" is caught by one comparison.
fn check_agent_provenance(
    name_or_path: &str,
    final_agent: Option<&agent::AgentConfig>,
    authored_agent: Option<&agent::AgentConfig>,
) -> Result<()> {
    if final_agent == authored_agent {
        return Ok(());
    }
    Err(NonoError::ProfileParse(format!(
        "profile '{name_or_path}': the agent block of the resolved profile differs from the block declared in the named file; agent blocks are not inheritable and not overridable (fail-secure: not started)"
    )))
}

/// Distinguishes where a base profile was resolved from so `resolve_extends`
/// can propagate `context_dir` only for sibling-resolved profiles. Global
/// sources (user dir, pack-store, built-in) clear the context to prevent
/// project-local files from hijacking built-in inheritance chains. `Sibling`
/// carries the file path so the next recursion level can skip self-references.
enum ResolvedBase {
    Sibling(Profile, PathBuf),
    Global(Profile),
}

/// True when `path` names a regular file or any link (including a dangling
/// one), judged WITHOUT following links.
fn path_entry_is_file_or_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|m| m.is_file() || m.file_type().is_symlink())
        .unwrap_or(false)
}

/// D-13: confine a file-backed `extends` source to the allowed roots.
///
/// `candidate` is canonicalized (on Windows this resolves junctions and yields
/// a verbatim path, so every root is canonicalized the same way) and must lie,
/// by `Path::starts_with`, under one of: the canonical user profiles dir, the
/// canonical pack store, or the extending profile's own canonical directory
/// (`own_dir`). Roots that do not exist are skipped, which only narrows the
/// set. Any failure is fatal and names the extends entry, the requesting
/// profile and the allowed roots; there is no fall back to another source.
fn extends_target_within_roots(
    entry: &str,
    requesting: Option<&Path>,
    candidate: &Path,
    own_dir: &Path,
) -> Result<PathBuf> {
    let requesting_label =
        requesting.map_or_else(|| "<builtin>".to_string(), |p| p.display().to_string());
    let canonical = std::fs::canonicalize(candidate).map_err(|e| {
        NonoError::ProfileInheritance(format!(
            "extends entry '{entry}' in profile {requesting_label} cannot be resolved ({}): {e}",
            candidate.display()
        ))
    })?;

    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(dir) = user_profile_dir() {
        roots.extend(std::fs::canonicalize(dir).ok());
    }
    if let Ok(dir) = crate::package::package_store_dir() {
        roots.extend(std::fs::canonicalize(dir).ok());
    }
    if !own_dir.as_os_str().is_empty() {
        // #1702: a draft directory is never an allowed root.
        roots.extend(
            std::fs::canonicalize(own_dir)
                .ok()
                .filter(|dir| !is_under_user_profile_draft_dir(dir)),
        );
    }

    if roots.iter().any(|root| canonical.starts_with(root)) {
        return Ok(canonical);
    }

    let root_list = roots
        .iter()
        .map(|r| r.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    Err(NonoError::ProfileInheritance(format!(
        "extends entry '{entry}' in profile {requesting_label} resolves to {} which is \
         outside allowed roots [{root_list}]",
        canonical.display()
    )))
}

/// Strict grammar for a registry-ref `extends` name (WR-06).
fn validate_registry_ref_extends_name(name: &str) -> Result<()> {
    let invalid = |e: NonoError| {
        NonoError::ProfileInheritance(format!("invalid base profile name '{name}': {e}"))
    };
    let pkg = crate::package::parse_package_ref(name).map_err(invalid)?;
    if let Some(version) = &pkg.version {
        crate::package::validate_package_component("version", version).map_err(invalid)?;
    }
    Ok(())
}

/// If `canonical` lies inside the package store, return the key of the pack
/// that holds it, after checking that pack's name against the strict grammar.
///
/// WR-06: a sibling or user-profile base can resolve into the pack store
/// (through a link, or the `nono pull` user-profile links of #1571). Such a
/// base must not skip what the pack-store resolver applies: the D-06
/// invalid-name fail-closed check, hook provenance, and the pack key that
/// drives `verify_profile_packs`.
fn pack_store_owner(canonical: &Path) -> Result<Option<String>> {
    let Some(store) = crate::package::package_store_dir()
        .ok()
        .and_then(|dir| std::fs::canonicalize(dir).ok())
    else {
        return Ok(None);
    };
    let Ok(rel) = canonical.strip_prefix(&store) else {
        return Ok(None);
    };
    let not_in_pack = || {
        NonoError::ProfileInheritance(format!(
            "base profile {} is inside the package store but not inside an installed pack",
            canonical.display()
        ))
    };
    let mut parts = rel.components();
    let (
        Some(std::path::Component::Normal(namespace)),
        Some(std::path::Component::Normal(pack)),
        Some(_),
    ) = (parts.next(), parts.next(), parts.next())
    else {
        return Err(not_in_pack());
    };
    let namespace = namespace.to_str().ok_or_else(not_in_pack)?;
    let pack = pack.to_str().ok_or_else(not_in_pack)?;
    let invalid = |e: NonoError| {
        NonoError::ProfileInheritance(format!(
            "base profile {} belongs to pack '{namespace}/{pack}', whose name is invalid: {e}",
            canonical.display()
        ))
    };
    crate::package::validate_package_component("namespace", namespace).map_err(invalid)?;
    crate::package::validate_package_component("name", pack).map_err(invalid)?;
    Ok(Some(format!("{namespace}/{pack}")))
}

/// Give a pack-store-located base the same provenance as one resolved by
/// `find_pack_store_profile`: hook provenance plus the pack key in `packs`.
fn attach_pack_store_provenance(profile: &mut Profile, canonical: &Path) -> Result<()> {
    if let Some(pack_key) = pack_store_owner(canonical)? {
        resolve_store_pack_session_hooks(profile, &pack_key)?;
        if !profile.packs.contains(&pack_key) {
            profile.packs.push(pack_key);
        }
    }
    Ok(())
}

/// Load a base profile by name WITHOUT applying implicit default-group merging.
///
/// Checks sibling profiles in `context_dir` first (so project-local profiles
/// can reference each other by name), then user profiles, and built-in
/// profiles. Built-in profiles are loaded as raw profile definitions so
/// inheritance can resolve before implicit default groups are merged.
///
/// If all resolvers miss AND the requested name is in
/// `migration::PACK_PROVIDED_PROFILES` AND we were entered via
/// `load_profile` (not `load_profile_no_migrate`), prompt the user to
/// install the providing pack, then retry the pack-store lookup once.
/// This handles the v0.42 → v0.43 upgrade case where a user profile
/// `extends: ["claude-code"]` and the inbuilt `claude-code` is gone:
/// instead of an inscrutable "base profile not found" error, the user
/// sees the same install prompt that `--profile always-further/claude` would
/// produce, with the chain still resolving cleanly on accept.
fn load_base_profile_raw(
    name: &str,
    context_dir: Option<&Path>,
    source_file: Option<&Path>,
) -> Result<ResolvedBase> {
    if !is_valid_profile_name(name) && !is_registry_ref(name) {
        return Err(NonoError::ProfileInheritance(format!(
            "invalid base profile name '{}'",
            name
        )));
    }
    // WR-06: `name` is joined into filesystem paths below (`{name}.json`).
    // `is_registry_ref` only splits on '/', so on Windows a part such as
    // `..\..\packages\x` would traverse. Every part of a registry-ref name
    // must pass the strict pack grammar (no '\', '..', leading '.', drive).
    if !is_valid_profile_name(name) {
        validate_registry_ref_extends_name(name)?;
    }

    // 0. Sibling in the same directory as the child profile.
    //    Skip if the sibling path is the source file itself to avoid
    //    self-references (e.g. `.nono/codex.json` extending "codex").
    if let Some(dir) = context_dir {
        let sibling_path = dir.join(format!("{name}.json"));
        let is_self = source_file.is_some_and(|src| sibling_path == src);
        // symlink_metadata (not is_file) so a dangling or redirecting link is
        // seen and rejected by the roots check instead of being skipped.
        if !is_self && path_entry_is_file_or_link(&sibling_path) {
            let canonical = extends_target_within_roots(name, source_file, &sibling_path, dir)?;
            tracing::debug!("Resolved '{}' from sibling: {}", name, canonical.display());
            let mut parsed = parse_profile_file(&canonical)?;
            attach_pack_store_provenance(&mut parsed, &canonical)?;
            return Ok(ResolvedBase::Sibling(parsed, canonical));
        }
    }

    // 1. User profiles take precedence.
    let profile_path = resolve_user_profile_path(name)?;
    if path_entry_is_file_or_link(&profile_path) || profile_path.exists() {
        let own_dir = context_dir.unwrap_or(Path::new(""));
        let canonical = extends_target_within_roots(name, source_file, &profile_path, own_dir)?;
        let user_dir = user_profile_dir()
            .ok()
            .and_then(|d| std::fs::canonicalize(d).ok());
        let mut parsed = parse_profile_file(&canonical)?;
        attach_pack_store_provenance(&mut parsed, &canonical)?;
        // A link-backed user profile (what `nono pull` creates) keeps its own
        // canonical directory as sibling context for nested extends (#1571).
        if canonical.parent() != user_dir.as_deref() {
            return Ok(ResolvedBase::Sibling(parsed, canonical));
        }
        return Ok(ResolvedBase::Global(parsed));
    }

    // 2. Pack-store: any installed pack with a matching `install_as`.
    // Inject the source pack key into `packs` so it propagates through
    // the merge chain and reaches verification even if the profile JSON
    // doesn't declare its own pack.
    if let Some((profile_path, pack_key)) = find_pack_store_profile(name)? {
        let own_dir = context_dir.unwrap_or(Path::new(""));
        let profile_path = extends_target_within_roots(name, source_file, &profile_path, own_dir)?;
        let mut base = parse_profile_file(&profile_path)?;
        resolve_store_pack_session_hooks(&mut base, &pack_key)?;
        if !base.packs.contains(&pack_key) {
            base.packs.push(pack_key.clone());
        }
        return Ok(ResolvedBase::Global(base));
    }

    // 3. Built-in profile from embedded policy.
    let policy = crate::policy::load_embedded_policy()?;
    if let Some(def) = policy.profiles.get(name) {
        return Ok(ResolvedBase::Global(def.to_raw_profile()));
    }

    Err(NonoError::ProfileInheritance(format!(
        "base profile '{}' not found",
        name
    )))
}

/// Merge a resolved base profile with a child profile.
///
/// The child's values take precedence for scalar fields. Collection fields
/// are appended and deduplicated. The `extends` field is consumed (set to `None`).
/// Apply the current-OS `platform_overrides` block to `profile`, if present.
///
/// Merges the matching override in as a `merge_profiles` "child" — the SAME
/// function every other inheritance step in this file uses — so an override
/// can only add/tighten via the existing child-wins/dedup-append/deny-union
/// rules, never silently replace (T-110-01). Ported verbatim from upstream
/// `ae1c513e` (#1371).
fn apply_platform_overrides(mut profile: Profile) -> Result<Profile> {
    let Some(mut override_profile) = profile
        .platform_overrides
        .take()
        .and_then(PlatformOverrides::for_current_platform)
        .map(|o| o.0)
    else {
        return Ok(profile);
    };
    // Plan 24 (R2-B-CR-01 / R2-B-WR-01): the agent block is top-level only.
    // The deserializer already refuses an override agent; refuse a
    // programmatically built one too, and keep the profile's own block across
    // the merge (`merge_profiles` takes the child's agent, which for an
    // override is None and would delete the user's block).
    if override_profile.agent.is_some() {
        return Err(NonoError::ProfileParse(
            "agent is not allowed inside platform_overrides (the agent block is top-level only)"
                .to_string(),
        ));
    }
    let kept_agent = profile.agent.take();
    override_profile.meta = profile.meta.clone();
    let mut merged = merge_profiles(profile, override_profile);
    merged.agent = kept_agent;
    Ok(merged)
}

/// Deep-merge two `platform_overrides` blocks (D-10, upstream `719975cf`
/// #1380). This is the fix that lets `platform_overrides` survive `extends`
/// resolution intact: `merge_profiles` calls this instead of nulling the
/// field out, so a base profile's override block is preserved (and
/// deep-merged with any child-declared override for the same OS slot) all
/// the way through to `finalize_profile`, which is the only place the field
/// is actually consumed.
fn merge_platform_overrides(
    base: Option<PlatformOverrides>,
    child: Option<PlatformOverrides>,
) -> Option<PlatformOverrides> {
    match (base, child) {
        (None, None) => None,
        (Some(b), None) => Some(b),
        (None, Some(c)) => Some(c),
        (Some(b), Some(c)) => Some(PlatformOverrides {
            macos: merge_platform_override_slot(b.macos, c.macos),
            linux: merge_platform_override_slot(b.linux, c.linux),
            windows: merge_platform_override_slot(b.windows, c.windows),
        }),
    }
}

/// Deep-merge a single per-OS override slot (D-10, upstream `719975cf`).
/// When both base and child declare an override for the SAME OS, the two are
/// merged (not one replacing the other) via the ordinary `merge_profiles`
/// rules.
fn merge_platform_override_slot(
    base: Option<Box<PlatformOverride>>,
    child: Option<Box<PlatformOverride>>,
) -> Option<Box<PlatformOverride>> {
    match (base, child) {
        (None, None) => None,
        (Some(b), None) => Some(b),
        (None, Some(c)) => Some(c),
        (Some(b), Some(c)) => Some(Box::new(PlatformOverride(merge_profiles(b.0, c.0)))),
    }
}

/// Merge two `CustomCredentialDef`s that share a name, fail-secure.
///
/// D-08a invariant (v3.6 milestone audit finding NEW-02): an override "may
/// tighten (add) but never silently loosen (disable/remove)". Every optional
/// field therefore falls back to the base when the child omits it, so a
/// `platform_overrides.<os>` block that redefines a credential cannot silently
/// strip `capture` (OAuth-token confinement), `spiffe` (workload-identity
/// auth), `aws_auth`, or `endpoint_rules` off that route for one OS.
///
/// An override can still change any field — it just has to say so explicitly.
/// Silence now means "inherit", never "remove".
///
/// D-05 (this phase, closing NEW-05): where a credential is placed on the wire
/// — which header, which URL segment, which query parameter — is not a
/// presentation detail. It determines whether the credential actually reaches
/// its intended destination or leaks somewhere else entirely, so `inject_mode`
/// and `inject_header` merge exactly like every other optional field above:
/// `.or(base)`, silence means inherit. A prior version of this comment called
/// them "presentation fields that remove no security control" and let them
/// take the child's bare value unconditionally — that framing was wrong and is
/// what produced NEW-05 (an override that only redefines `upstream` silently
/// reset a `url_path`/`query_param` route to header-mode `Authorization`).
///
/// `upstream` is the one field that stays required-on-the-child (D-02),
/// deliberately and not by oversight: it identifies *what the credential
/// targets*, and an override block that omits it is far more likely a typo
/// than an inheritance intent. Requiring it keeps every override block
/// self-describing about what it points at, even though every other field on
/// it now inherits silently. This asymmetry is intentional — do not "fix" it
/// by making `upstream` inherit too.
fn merge_custom_credential_def(
    base: CustomCredentialDef,
    child: CustomCredentialDef,
) -> CustomCredentialDef {
    CustomCredentialDef {
        rate_limit: child.rate_limit.or(base.rate_limit),
        upstream: child.upstream,
        inject_mode: child.inject_mode.or(base.inject_mode),
        inject_header: child.inject_header.or(base.inject_header),
        credential_key: child.credential_key.or(base.credential_key),
        auth: child.auth.or(base.auth),
        credential_format: child.credential_format.or(base.credential_format),
        path_pattern: child.path_pattern.or(base.path_pattern),
        path_replacement: child.path_replacement.or(base.path_replacement),
        query_param_name: child.query_param_name.or(base.query_param_name),
        env_var: child.env_var.or(base.env_var),
        tls_ca: child.tls_ca.or(base.tls_ca),
        aws_auth: child.aws_auth.or(base.aws_auth),
        spiffe: child.spiffe.or(base.spiffe),
        capture: child.capture.or(base.capture),
        // `endpoint_rules` is a Vec, so "omitted" is the empty vec. An
        // override that states rules is deliberately configuring them; one
        // that states none inherits, rather than silently clearing the
        // base's endpoint restrictions.
        endpoint_rules: if child.endpoint_rules.is_empty() {
            base.endpoint_rules
        } else {
            child.endpoint_rules
        },
    }
}

fn merge_profiles(base: Profile, child: Profile) -> Profile {
    Profile {
        extends: None,
        // Phase 110 Plan 01 (PROF-01, D-10): deep-merge rather than null out,
        // so a base profile's platform_overrides survives `extends`
        // resolution into a child that does not itself declare an override.
        platform_overrides: merge_platform_overrides(
            base.platform_overrides,
            child.platform_overrides,
        ),
        meta: child.meta,
        security: SecurityConfig {
            groups: dedup_append(&base.security.groups, &child.security.groups),
            allowed_commands: dedup_append(
                &base.security.allowed_commands,
                &child.security.allowed_commands,
            ),
            signal_mode: child.security.signal_mode.or(base.security.signal_mode),
            process_info_mode: child
                .security
                .process_info_mode
                .or(base.security.process_info_mode),
            ipc_mode: child.security.ipc_mode.or(base.security.ipc_mode),
            capability_elevation: child
                .security
                .capability_elevation
                .or(base.security.capability_elevation),
            wsl2_proxy_policy: child
                .security
                .wsl2_proxy_policy
                .or(base.security.wsl2_proxy_policy),
        },
        filesystem: FilesystemConfig {
            allow: dedup_append(&base.filesystem.allow, &child.filesystem.allow),
            read: dedup_append(&base.filesystem.read, &child.filesystem.read),
            write: dedup_append(&base.filesystem.write, &child.filesystem.write),
            allow_file: dedup_append(&base.filesystem.allow_file, &child.filesystem.allow_file),
            read_file: dedup_append(&base.filesystem.read_file, &child.filesystem.read_file),
            write_file: dedup_append(&base.filesystem.write_file, &child.filesystem.write_file),
            unix_socket: dedup_append(&base.filesystem.unix_socket, &child.filesystem.unix_socket),
            unix_socket_bind: dedup_append(
                &base.filesystem.unix_socket_bind,
                &child.filesystem.unix_socket_bind,
            ),
            unix_socket_dir: dedup_append(
                &base.filesystem.unix_socket_dir,
                &child.filesystem.unix_socket_dir,
            ),
            unix_socket_dir_bind: dedup_append(
                &base.filesystem.unix_socket_dir_bind,
                &child.filesystem.unix_socket_dir_bind,
            ),
            unix_socket_subtree: dedup_append(
                &base.filesystem.unix_socket_subtree,
                &child.filesystem.unix_socket_subtree,
            ),
            unix_socket_subtree_bind: dedup_append(
                &base.filesystem.unix_socket_subtree_bind,
                &child.filesystem.unix_socket_subtree_bind,
            ),
            deny: dedup_append(&base.filesystem.deny, &child.filesystem.deny),
            bypass_protection: dedup_append(
                &base.filesystem.bypass_protection,
                &child.filesystem.bypass_protection,
            ),
            // Phase 40 Plan 40-05 (D-20 manual replay of upstream 9b07bf7):
            // merge `suppress_save_prompt` across base + child profiles so a
            // child profile that extends a parent inherits the parent's
            // UX-suppression list and may add its own entries.
            suppress_save_prompt: dedup_append(
                &base.filesystem.suppress_save_prompt,
                &child.filesystem.suppress_save_prompt,
            ),
        },
        policy: PolicyPatchConfig {
            exclude_groups: dedup_append(&base.policy.exclude_groups, &child.policy.exclude_groups),
            add_allow_read: dedup_append(&base.policy.add_allow_read, &child.policy.add_allow_read),
            add_allow_write: dedup_append(
                &base.policy.add_allow_write,
                &child.policy.add_allow_write,
            ),
            add_allow_readwrite: dedup_append(
                &base.policy.add_allow_readwrite,
                &child.policy.add_allow_readwrite,
            ),
            add_deny_access: dedup_append(
                &base.policy.add_deny_access,
                &child.policy.add_deny_access,
            ),
            add_deny_commands: dedup_append(
                &base.policy.add_deny_commands,
                &child.policy.add_deny_commands,
            ),
            bypass_protection: dedup_append(
                &base.policy.bypass_protection,
                &child.policy.bypass_protection,
            ),
        },
        network: NetworkConfig {
            block: base.network.block || child.network.block,
            network_profile: child
                .network
                .network_profile
                .merge(base.network.network_profile),
            allow_domain: merge_allow_domain(
                &base.network.allow_domain,
                &child.network.allow_domain,
            ),
            deny_domain: dedup_append(&base.network.deny_domain, &child.network.deny_domain),
            no_proxy: dedup_append(&base.network.no_proxy, &child.network.no_proxy),
            open_port: dedup_append(&base.network.open_port, &child.network.open_port),
            open_port_range: dedup_append(
                &base.network.open_port_range,
                &child.network.open_port_range,
            ),
            listen_port: dedup_append(&base.network.listen_port, &child.network.listen_port),
            listen_port_range: dedup_append(
                &base.network.listen_port_range,
                &child.network.listen_port_range,
            ),
            connect_port: dedup_append(&base.network.connect_port, &child.network.connect_port),
            // Child `Some([])` overrides parent credentials to empty (disables proxy).
            // Child `None` inherits parent credentials. Child `Some([...])` merges with parent.
            credentials: match child.network.credentials {
                Some(ref child_creds) => {
                    if child_creds.is_empty() {
                        // Explicitly empty — override parent, disable inherited credentials
                        Some(Vec::new())
                    } else {
                        // Child has credentials — merge with parent
                        Some(dedup_append(
                            base.network.credentials.as_deref().unwrap_or(&[]),
                            child_creds,
                        ))
                    }
                }
                None => base.network.credentials,
            },
            custom_credentials: {
                // D-08a fail-secure merge (v3.6 milestone audit, NEW-02).
                //
                // This used to be a bare `merged.extend(child…)`, which on a
                // `HashMap` is WHOLE-VALUE REPLACE PER KEY. Because
                // `apply_platform_overrides` merges the per-OS block in as an
                // ordinary `merge_profiles` child, a
                // `platform_overrides.windows` block redefining an existing
                // credential name WITHOUT `capture` silently removed that
                // route's OAuth-capture rewrite on Windows only — the real
                // token then reached the sandboxed agent unrewritten. The same
                // channel dropped `spiffe` (route falls back to
                // unauthenticated forwarding) and `endpoint_rules`.
                //
                // That directly contradicted this file's own D-08a invariant
                // (see the comment above `apply_platform_overrides`): an
                // override "may tighten (add) but never silently loosen
                // (disable/remove)". It was also the odd one out among its
                // neighbours here, which are all fail-secure-additive —
                // `block` is OR, `deny_domain`/`no_proxy` are `dedup_append`.
                //
                // Now: a colliding key is merged FIELD-BY-FIELD, and every
                // optional field falls back to the base when the child omits
                // it. An override can still change any field by stating it
                // explicitly; it can no longer remove one by silence.
                let mut merged = base.network.custom_credentials;
                for (name, child_def) in child.network.custom_credentials {
                    match merged.remove(&name) {
                        Some(base_def) => {
                            merged.insert(name, merge_custom_credential_def(base_def, child_def));
                        }
                        None => {
                            merged.insert(name, child_def);
                        }
                    }
                }
                merged
            },
            // Child overrides base upstream proxy; if child has None, inherit base
            upstream_proxy: child.network.upstream_proxy.or(base.network.upstream_proxy),
            upstream_bypass: dedup_append(
                &base.network.upstream_bypass,
                &child.network.upstream_bypass,
            ),
            // allow_http2 is additive: either base or child opting in enables h2.
            allow_http2: base.network.allow_http2 || child.network.allow_http2,
        },
        linux: LinuxConfig {
            af_unix_mediation: child
                .linux
                .af_unix_mediation
                .or(base.linux.af_unix_mediation),
        },
        diagnostics: DiagnosticsConfig {
            suppress_system_services: dedup_append(
                &base.diagnostics.suppress_system_services,
                &child.diagnostics.suppress_system_services,
            ),
            redaction: DiagnosticsRedaction {
                extra_env_vars: dedup_append(
                    &base.diagnostics.redaction.extra_env_vars,
                    &child.diagnostics.redaction.extra_env_vars,
                ),
            },
        },
        env_credentials: SecretsConfig {
            mappings: {
                // #1533: child wins by DESTINATION env var, not just by key.
                // Drop base entries whose destination a child entry also
                // targets so two credential keys never race for one variable.
                let child_destinations: std::collections::HashSet<&String> =
                    child.env_credentials.mappings.values().collect();
                let mut merged: std::collections::HashMap<String, String> = base
                    .env_credentials
                    .mappings
                    .into_iter()
                    .filter(|(_, dest)| !child_destinations.contains(dest))
                    .collect();
                merged.extend(child.env_credentials.mappings.clone());
                merged
            },
        },
        environment: match (&base.environment, &child.environment) {
            (None, None) => None,
            (Some(base_env), None) => Some(base_env.clone()),
            (None, Some(child_env)) => Some(child_env.clone()),
            (Some(base_env), Some(child_env)) => Some(EnvironmentConfig {
                allow_vars: dedup_append(&base_env.allow_vars, &child_env.allow_vars),
                // Plan 34-08a Task 4 (D-20 replay of v0.52.0 `3657c935`):
                // deny_vars merges identically to allow_vars.
                deny_vars: dedup_append(&base_env.deny_vars, &child_env.deny_vars),
                set_vars: {
                    let mut merged = base_env.set_vars.clone();
                    merged.extend(child_env.set_vars.clone());
                    merged
                },
            }),
        },
        // NOTE: WorkdirAccess::None serves as both "not specified" and "explicitly no access".
        // A child cannot override a base's workdir grant to None. This is a v1 limitation;
        // fixing it requires wrapping in Option<WorkdirAccess> and updating all consumers.
        workdir: if child.workdir.access != WorkdirAccess::None {
            child.workdir
        } else {
            base.workdir
        },
        // D-04 (Phase 115): whole-value replace per key is CORRECT for hooks
        // (a `platform_overrides.<os>` block that redefines a named hook
        // fully replaces it — there is no partial-hook concept). This stays
        // safe only because `HookConfig` (below `merge_profiles`, see the
        // module-level compile-time guard on it) has no optional or
        // defaulted field a future addition could silently drop from this
        // `.extend()`. Do not field-merge this — see the guard's own comment
        // for why.
        hooks: HooksConfig {
            hooks: {
                let mut merged = base.hooks.hooks;
                merged.extend(child.hooks.hooks);
                merged
            },
        },
        rollback: RollbackConfig {
            exclude_patterns: dedup_append(
                &base.rollback.exclude_patterns,
                &child.rollback.exclude_patterns,
            ),
            exclude_globs: dedup_append(
                &base.rollback.exclude_globs,
                &child.rollback.exclude_globs,
            ),
        },
        open_urls: match child.open_urls {
            Some(child_urls) => Some(child_urls),
            None => base.open_urls,
        },
        allow_launch_services: child.allow_launch_services.or(base.allow_launch_services),
        interactive: base.interactive || child.interactive,
        skipdirs: dedup_append(&base.skipdirs, &child.skipdirs),
        // Phase 18 Plan 18-03 (D-06): widening only — UNION the per-key
        // string-token arrays from base + child so a child profile can ADD
        // tokens to its base's `capabilities.aipc` block without losing the
        // base's allowlist. The default-deny baseline still applies via
        // `Profile::resolve_aipc_allowlist` (hard-coded supervisor defaults
        // are unioned at allowlist-resolution time).
        capabilities: CapabilitiesConfig {
            aipc: match (base.capabilities.aipc, child.capabilities.aipc) {
                (None, None) => None,
                (Some(b), None) => Some(b),
                (None, Some(c)) => Some(c),
                (Some(b), Some(c)) => Some(AipcConfig {
                    socket: dedup_append(&b.socket, &c.socket),
                    pipe: dedup_append(&b.pipe, &c.pipe),
                    job_object: dedup_append(&b.job_object, &c.job_object),
                    event: dedup_append(&b.event, &c.event),
                    mutex: dedup_append(&b.mutex, &c.mutex),
                }),
            },
        },
        unsafe_macos_seatbelt_rules: dedup_append(
            &base.unsafe_macos_seatbelt_rules,
            &child.unsafe_macos_seatbelt_rules,
        ),
        // Phase 51 D-02: OR semantics — either base or child enables the opt-in.
        // Same pattern as `interactive` field (see line ~3006). A user-supplied
        // profile without the field defaults to false and does not override
        // a base profile that has it set (T-51A-02 mitigation).
        windows_low_il_broker: base.windows_low_il_broker || child.windows_low_il_broker,
        // Phase 126.1: the agent block is inherited whole from the child only.
        // A base carrying an agent block is rejected in `resolve_extends`.
        // This merge is infallible by signature; the end-to-end guarantee is
        // `check_agent_provenance`, run on the final profile in
        // `load_profile_with_context` (plan 24, R2-B-CR-01).
        agent: child.agent,
        // Plan 25: only the resolver may record the source of an agent block.
        agent_source: None,
        // Phase 71 Plan 01 (D-02): child's declared interpreters take precedence;
        // if child is empty, inherit base. This is append-union semantics (same as
        // skipdirs/packs/command_args) so a derived profile can extend the base
        // interpreter coverage list.
        windows_interpreters: dedup_append(&base.windows_interpreters, &child.windows_interpreters),
        // Phase 58: child overrides base per hook slot. Option-semantics:
        // child wins per slot (not OR). Source: upstream daa55c8 profile/mod.rs
        // merge semantics.
        session_hooks: SessionHooks {
            before: child.session_hooks.before.or(base.session_hooks.before),
            after: child.session_hooks.after.or(base.session_hooks.after),
        },
        packs: dedup_append(&base.packs, &child.packs),
        binary: child.binary.or(base.binary),
        command_args: dedup_append(&base.command_args, &child.command_args),
        // Plan 36-01b: merge canonical commands sections — union allow + deny lists.
        commands: CommandsConfig {
            allow: dedup_append(&base.commands.allow, &child.commands.allow),
            deny: dedup_append(&base.commands.deny, &child.commands.deny),
        },
        // Child overrides base; if child has None, inherit base.
        allow_parent_of_protected: child
            .allow_parent_of_protected
            .or(base.allow_parent_of_protected),
    }
}

/// Merge two `allow_domain` lists with domain-keyed union semantics.
///
/// Same-domain entries union their endpoint lists. A `Plain` entry merged with
/// a `WithEndpoints` entry produces `WithEndpoints`. Two `Plain` entries for
/// the same domain produce a single `Plain`. Order is determined by first
/// appearance (base entries precede child entries).
///
/// Ported from upstream commit 0ced085.
pub(crate) fn merge_allow_domain(
    base: &[AllowDomainEntry],
    child: &[AllowDomainEntry],
) -> Vec<AllowDomainEntry> {
    let mut domains: Vec<String> = Vec::new();
    let mut rules: HashMap<String, Vec<EndpointRule>> = HashMap::new();

    for entry in base.iter().chain(child.iter()) {
        let (domain, endpoints) = match entry {
            AllowDomainEntry::Plain(d) => (d.clone(), &[][..]),
            AllowDomainEntry::WithEndpoints { domain, endpoints } => {
                (domain.clone(), endpoints.as_slice())
            }
        };
        if !domains.contains(&domain) {
            domains.push(domain.clone());
        }
        rules
            .entry(domain)
            .or_default()
            .extend_from_slice(endpoints);
    }

    domains
        .into_iter()
        .map(|domain| {
            let endpoints = rules.remove(&domain).unwrap_or_default();
            if endpoints.is_empty() {
                AllowDomainEntry::Plain(domain)
            } else {
                AllowDomainEntry::WithEndpoints { domain, endpoints }
            }
        })
        .collect()
}

/// Append child items after base items, deduplicating while preserving order.
pub(crate) fn dedup_append<T: Eq + std::hash::Hash + Clone>(base: &[T], child: &[T]) -> Vec<T> {
    let mut seen = std::collections::HashSet::with_capacity(base.len() + child.len());
    let mut result = Vec::with_capacity(base.len() + child.len());
    for item in base.iter().chain(child.iter()) {
        if seen.insert(item) {
            result.push(item.clone());
        }
    }
    result
}

/// Get the path to a user profile (default `.json` extension, used for writes).
pub(crate) fn get_user_profile_path(name: &str) -> Result<PathBuf> {
    Ok(user_profile_dir()?.join(format!("{}.json", name)))
}

/// Resolve an existing user profile, preferring `.jsonc` over `.json`.
///
/// Returns the path to the first file that exists, checking `.jsonc` first.
/// Falls back to the default `.json` path if neither exists (for callers
/// that check `.exists()` themselves).
pub(crate) fn resolve_user_profile_path(name: &str) -> Result<PathBuf> {
    let dir = user_profile_dir()?;
    let jsonc_path = dir.join(format!("{name}.jsonc"));
    if jsonc_path.exists() {
        return Ok(jsonc_path);
    }
    Ok(dir.join(format!("{name}.json")))
}

pub(crate) fn user_profile_dir() -> Result<PathBuf> {
    Ok(crate::package::nono_config_dir()?.join("profiles"))
}

/// Display hint for `$XDG_CONFIG_HOME/nono` when runtime resolution fails.
pub const NONO_CONFIG_DIR_HINT: &str = "$XDG_CONFIG_HOME/nono (default ~/.config/nono)";

/// Resolved user profile directory for user-facing output.
#[must_use]
pub fn display_user_profiles_dir() -> String {
    user_profile_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| format!("{NONO_CONFIG_DIR_HINT}/profiles"))
}

/// Resolved user trust-policy path for user-facing output.
#[must_use]
pub fn display_trust_policy_path() -> String {
    crate::package::nono_config_dir()
        .map(|p| p.join("trust-policy.json").display().to_string())
        .unwrap_or_else(|_| format!("{NONO_CONFIG_DIR_HINT}/trust-policy.json"))
}

pub(crate) fn user_profile_draft_dir() -> Result<PathBuf> {
    Ok(crate::package::nono_config_dir()?.join("profile-drafts"))
}

/// True when `path` lies under the user profile draft directory (#1702).
///
/// Both sides are canonicalized and compared with `Path::starts_with`
/// (component comparison, never a string prefix), so a sibling directory such
/// as `profile-drafts-evil` does not match. If the draft dir cannot be
/// resolved the answer is `true` (fail closed: treat the path as a draft so it
/// gains no sibling context and widens no root).
fn is_under_user_profile_draft_dir(path: &Path) -> bool {
    match user_profile_draft_dir() {
        Ok(draft) => nono::try_canonicalize(path).starts_with(nono::try_canonicalize(&draft)),
        Err(_) => true,
    }
}

/// Returns the path to a user profile draft (under `profile-drafts/` sibling
/// of `profiles/`). Mirror of `get_user_profile_path` — see Phase 36.5
/// D-36.5-B1.
///
/// **Callers MUST validate the `name` argument with `is_valid_profile_name`**
/// before calling this helper. This helper does NOT validate the name itself;
/// path security relies on the caller's pre-validation gate.
#[must_use = "draft path should be used or stored"]
pub(crate) fn get_user_profile_draft_path(name: &str) -> Result<PathBuf> {
    Ok(user_profile_draft_dir()?.join(format!("{}.json", name)))
}

/// Returns the path to a profile draft's sidecar base-hash file (`<name>.base`).
///
/// Sidecar layout (vs. inline JSON field) keeps the draft JSON valid against
/// the existing `Profile` schema; promote-time hash extraction is a separate
/// file read. Phase 36.5 D-36.5-B4 + RESEARCH § Pitfall 5.
///
/// **Callers MUST validate the `name` argument with `is_valid_profile_name`**
/// before calling this helper. This helper does NOT validate the name itself;
/// path security relies on the caller's pre-validation gate.
#[must_use = "draft base path should be used or stored"]
pub(crate) fn get_user_profile_draft_base_path(name: &str) -> Result<PathBuf> {
    Ok(user_profile_draft_dir()?.join(format!("{}.base", name)))
}

/// Resolve the user config directory with secure validation.
///
/// Security behavior:
/// - If `XDG_CONFIG_HOME` is set, it must be absolute.
/// - If absolute, we canonicalize it to avoid path confusion through symlinks.
/// - If invalid (relative or cannot be canonicalized), we fall back to `$HOME/.config`.
pub(crate) fn resolve_user_config_dir() -> Result<PathBuf> {
    #[cfg(target_os = "windows")]
    if let Ok(raw) = std::env::var("APPDATA") {
        let path = PathBuf::from(&raw);
        if path.is_absolute() {
            match path.canonicalize() {
                Ok(canonical) => return Ok(canonical),
                Err(_) => return Ok(path),
            }
        }
    }

    if let Ok(raw) = std::env::var("XDG_CONFIG_HOME") {
        let path = PathBuf::from(&raw);
        if path.is_absolute() {
            match path.canonicalize() {
                Ok(canonical) => return Ok(canonical),
                Err(e) => {
                    tracing::warn!(
                        "Ignoring invalid XDG_CONFIG_HOME='{}' (canonicalize failed: {}), falling back to $HOME/.config",
                        raw,
                        e
                    );
                }
            }
        } else {
            tracing::warn!(
                "Ignoring invalid XDG_CONFIG_HOME='{}' (must be absolute), falling back to $HOME/.config",
                raw
            );
        }
    }

    // Fallback: use HOME/.config. Canonicalize HOME when possible, but do not
    // fail hard if HOME currently points to a non-existent path.
    let home = home_dir()?;
    let home_base = match home.canonicalize() {
        Ok(canonical) => canonical,
        Err(e) => {
            tracing::warn!(
                "Failed to canonicalize HOME='{}' ({}), using raw HOME path for fallback",
                home.display(),
                e
            );
            home
        }
    };
    Ok(home_base.join(".config"))
}

/// Get home directory path. Honors `NONO_TEST_HOME` via the central
/// `crate::config::nono_home_dir()` helper (Phase 27.1 D-27.1-03).
fn home_dir() -> Result<PathBuf> {
    crate::config::nono_home_dir()
}

/// Validate profile name (alphanumeric + hyphen only, no path traversal)
pub(crate) fn is_valid_profile_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        && !name.starts_with('-')
        && !name.ends_with('-')
}

/// The `$NAME` template variables nono itself replaces in profile path text.
///
/// MUST list exactly what [`expand_vars`] replaces (a test compares this
/// constant to the `"$NAME"` literals in its body). A leading `~` is also a
/// built-in but is not a `$` token. In a profile with an agent block anything
/// outside this set is refused at parse time (plan 126.1-36); the match is
/// exact and case-sensitive.
pub(crate) const BUILTIN_TEMPLATE_VARS: &[&str] = &[
    "WORKDIR",
    "TMPDIR",
    "UID",
    "HOME",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
    "XDG_CACHE_HOME",
    "XDG_RUNTIME_DIR",
    "NONO_CONFIG",
    "NONO_PACKAGES",
];

/// Every environment variable [`expand_vars`] and the helpers it calls read
/// (`config::validated_home` and `resolve_home_env`, `config::validated_tmpdir`,
/// `config::nono_home_dir`, `resolve_user_config_dir`), plus the Windows temp
/// and local-app-data variables. Template expansion prints these values into
/// paths, skip warnings and errors, so `agent.user_key` may not name one as its
/// `env://` source; the comparison is ASCII case-insensitive (R4-B-IN-05). A
/// structural test asserts every `env::var("..")` name read in those bodies is
/// listed here.
pub(crate) const TEMPLATE_ENV_NAMES: &[&str] = &[
    "HOME",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "TMPDIR",
    "TEMP",
    "TMP",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
    "XDG_CACHE_HOME",
    "XDG_RUNTIME_DIR",
    "APPDATA",
    "LOCALAPPDATA",
    "NONO_TEST_HOME",
];

/// Environment variables nono reads, and may print, while resolving the
/// receipt sink (R5-C-IN-08). The predicate is "read and may print":
/// `receipt_sink::resolve_sink_base` reads `PROGRAMDATA` and only validates
/// it (since plan 126.1-57 the base it returns is the OS known folder), but
/// `validate_and_join_sink_base` still prints that value in its refusals, so
/// `agent.user_key` may not name it as its `env://` source. The other names
/// are the machine-folder siblings of the same class (the child-environment
/// redirect rewrites them, `exec_strategy_windows/launch.rs`); they are
/// refused as a precaution even though sink resolution does not read them
/// today. `ProgramFiles(x86)` and `CommonProgramFiles(x86)` are not listed:
/// an `env://` body admits only `[A-Za-z_][A-Za-z0-9_]*`, so they can never
/// be a user-key source. The comparison is ASCII case-insensitive. A
/// structural test asserts every `env::var("..")` name read in the sink
/// resolution bodies is listed here.
pub(crate) const SINK_ENV_NAMES: &[&str] = &[
    "PROGRAMDATA",
    "ALLUSERSPROFILE",
    "PUBLIC",
    "ProgramFiles",
    "ProgramW6432",
    "CommonProgramFiles",
    "CommonProgramW6432",
];

/// Expand environment variables in a path string
///
/// Supported variables:
/// - $WORKDIR: Working directory (--workdir or cwd)
/// - $HOME: User's home directory
/// - $XDG_CONFIG_HOME: XDG config directory
/// - $NONO_CONFIG: nono config root (`$XDG_CONFIG_HOME/nono`)
/// - $XDG_DATA_HOME: XDG data directory
/// - $XDG_STATE_HOME: XDG state directory
/// - $XDG_CACHE_HOME: XDG cache directory
/// - $XDG_RUNTIME_DIR: XDG runtime directory (no default; left unexpanded when unset)
/// - $TMPDIR: System temporary directory
/// - $UID: Current user ID
///
/// If $HOME cannot be determined and the path uses $HOME or XDG variables,
/// the unexpanded variable is left in place (which will cause the path to not exist).
pub fn expand_vars(path: &str, workdir: &Path) -> Result<PathBuf> {
    use crate::config;

    let home = config::validated_home()?;

    // Expand ~/... to $HOME/... before other substitutions
    let path = if let Some(rest) = path.strip_prefix("~/") {
        format!("{}/{}", home, rest)
    } else if path == "~" {
        home.clone()
    } else {
        path.to_string()
    };

    let expanded = path.replace("$WORKDIR", &workdir.to_string_lossy());

    // Expand $TMPDIR and $UID
    let tmpdir = config::validated_tmpdir()?;
    let uid = current_uid_string();
    let expanded = expanded
        .replace("$TMPDIR", tmpdir.trim_end_matches('/'))
        .replace("$UID", &uid);

    let xdg_config = std::env::var("XDG_CONFIG_HOME").unwrap_or_else(|_| {
        #[cfg(target_os = "windows")]
        {
            std::env::var("APPDATA")
                .unwrap_or_else(|_| format!("{}", PathBuf::from(&home).join(".config").display()))
        }
        #[cfg(not(target_os = "windows"))]
        {
            format!("{}", PathBuf::from(&home).join(".config").display())
        }
    });
    let xdg_data = std::env::var("XDG_DATA_HOME").unwrap_or_else(|_| {
        #[cfg(target_os = "windows")]
        {
            std::env::var("APPDATA").unwrap_or_else(|_| {
                format!(
                    "{}",
                    PathBuf::from(&home).join(".local").join("share").display()
                )
            })
        }
        #[cfg(not(target_os = "windows"))]
        {
            format!(
                "{}",
                PathBuf::from(&home).join(".local").join("share").display()
            )
        }
    });
    let xdg_state = std::env::var("XDG_STATE_HOME").unwrap_or_else(|_| {
        format!(
            "{}",
            PathBuf::from(&home).join(".local").join("state").display()
        )
    });
    let xdg_cache = std::env::var("XDG_CACHE_HOME")
        .unwrap_or_else(|_| format!("{}", PathBuf::from(&home).join(".cache").display()));

    // $XDG_RUNTIME_DIR has no default per the XDG Base Directory spec.
    // When unset, leave the variable unexpanded so the path won't resolve.
    let xdg_runtime = std::env::var("XDG_RUNTIME_DIR").ok();

    // Validate XDG paths are absolute
    let mut xdg_vars: Vec<(&str, &str)> = vec![
        ("XDG_CONFIG_HOME", &xdg_config),
        ("XDG_DATA_HOME", &xdg_data),
        ("XDG_STATE_HOME", &xdg_state),
        ("XDG_CACHE_HOME", &xdg_cache),
    ];
    if let Some(ref rt) = xdg_runtime {
        xdg_vars.push(("XDG_RUNTIME_DIR", rt));
    }
    for (var, val) in &xdg_vars {
        if !Path::new(val).is_absolute() {
            return Err(NonoError::EnvVarValidation {
                var: var.to_string(),
                reason: format!("must be an absolute path, got: {}", val),
            });
        }
    }

    let mut expanded = expanded
        .replace("$HOME", &home)
        .replace("$XDG_CONFIG_HOME", &xdg_config)
        .replace("$XDG_STATE_HOME", &xdg_state)
        .replace("$XDG_CACHE_HOME", &xdg_cache)
        .replace("$XDG_DATA_HOME", &xdg_data);

    // Only expand $XDG_RUNTIME_DIR when set; leave literal otherwise
    if let Some(ref rt) = xdg_runtime {
        expanded = expanded.replace("$XDG_RUNTIME_DIR", rt);
    }

    // Expand $NONO_CONFIG / $NONO_PACKAGES to resolved nono config paths
    if expanded.contains("$NONO_CONFIG") {
        let config_dir = crate::package::nono_config_dir()?;
        expanded = expanded.replace("$NONO_CONFIG", &config_dir.to_string_lossy());
    }
    if expanded.contains("$NONO_PACKAGES") {
        let packages_dir = crate::package::package_store_dir()?;
        expanded = expanded.replace("$NONO_PACKAGES", &packages_dir.to_string_lossy());
    }

    Ok(PathBuf::from(expanded))
}

/// Split a leading `$VAR` component off `text`. The token must end at a path
/// separator or the end of the string, so `$HOMEevil` never matches.
fn strip_leading_var<'a>(text: &'a str, var: &str) -> Option<&'a str> {
    let rest = text.strip_prefix(var)?;
    match rest.chars().next() {
        None => Some(rest),
        Some('/') | Some('\\') => Some(rest.trim_start_matches(['/', '\\'])),
        Some(_) => None,
    }
}

/// Expand the portable `$WORKDIR` / `$HOME` leading component of a session-hook
/// script path (D-15). Pure inner function: `home` is injected.
///
/// Only a LEADING component is replaced. Everything else (`%VAR%`, `~`,
/// `$TMPDIR`, mid-path `$HOME`) is returned unchanged so the later
/// absolute-path validation rejects it (fail closed). `$HOME` with no
/// resolvable home is a fatal error naming the script (D-02).
pub(crate) fn expand_hook_script_with_home(
    script: &Path,
    workdir: &Path,
    home: Option<&Path>,
) -> Result<PathBuf> {
    let text = script.to_string_lossy();
    if let Some(rest) = strip_leading_var(&text, "$WORKDIR") {
        return Ok(if rest.is_empty() {
            workdir.to_path_buf()
        } else {
            workdir.join(rest)
        });
    }
    if let Some(rest) = strip_leading_var(&text, "$HOME") {
        let home = home.ok_or_else(|| {
            NonoError::ConfigParse(format!(
                "Cannot resolve $HOME for hook script (refusing to fall through): {}",
                script.display()
            ))
        })?;
        return Ok(if rest.is_empty() {
            home.to_path_buf()
        } else {
            home.join(rest)
        });
    }
    Ok(script.to_path_buf())
}

/// Hook-scoped home directory.
///
/// Windows: the known-folder home (`dirs::home_dir()`), never the raw
/// `HOME` / `USERPROFILE` values. `NONO_TEST_HOME` is honoured ONLY in test
/// builds, so a production hook home can never be redirected through it.
/// Unix: unchanged `config::validated_home()` semantics.
#[cfg(windows)]
fn hook_home_dir() -> Result<PathBuf> {
    #[cfg(test)]
    {
        crate::config::nono_home_dir()
    }
    #[cfg(not(test))]
    {
        dirs::home_dir().ok_or(NonoError::HomeNotFound)
    }
}

#[cfg(not(windows))]
fn hook_home_dir() -> Result<PathBuf> {
    crate::config::validated_home().map(PathBuf::from)
}

/// Expand a session-hook script path using the hook-scoped home directory.
/// Must run BEFORE `validate_hook_script*` at every hook call site.
pub(crate) fn expand_hook_script_path(script: &Path, workdir: &Path) -> Result<PathBuf> {
    let home = hook_home_dir().ok();
    expand_hook_script_with_home(script, workdir, home.as_deref())
}

#[cfg(unix)]
fn current_uid_string() -> String {
    nix::unistd::getuid().to_string()
}

#[cfg(not(unix))]
fn current_uid_string() -> String {
    "0".to_string()
}

/// Scan installed packs for a profile artifact whose `install_as` matches
/// the requested name. Returns `(profile_path, pack_key)` for the first
/// installed pack that provides a matching profile artifact, or `None` if no
/// pack provides it. Multiple matches are resolved by returning the first
/// alphabetically by `<namespace>/<name>` — collisions are rare and the
/// resolver is best-effort; the operator can pin via the user profile dir
/// if needed.
///
/// Fork-divergence note: upstream's equivalent (introduced before `0015f348`)
/// also checks `artifact.aliases`; fork's `ArtifactEntry` does not carry an
/// `aliases` field (upstream-only addition), so alias enumeration is
/// structurally absent. Only canonical `install_as` matches are returned.
pub(crate) fn find_pack_store_profile(name: &str) -> Result<Option<(PathBuf, String)>> {
    let store = match crate::package::package_store_dir() {
        Ok(s) if s.exists() => s,
        _ => return Ok(None),
    };

    // Fast path: if name is in `org/pack-name[@version]` format, look up the
    // pack directly rather than scanning every pack's install_as values.
    // parse_package_ref strips the optional @version so we always look under
    // the installed `packages/org/pack` directory, not `packages/org/pack@ver`.
    //
    // INTEG-01 (D-05/D-06): an explicit ref whose pack name is invalid fails
    // closed (the error names the pack and the rule) and the install dir is
    // reached only through the containment choke point.
    if is_registry_ref(name) {
        let pkg = crate::package::parse_package_ref(name)?;
        let pack_path = crate::package::package_install_dir(&pkg.namespace, &pkg.name)?;
        if !pack_path.is_dir() {
            return Ok(None);
        }
        let Ok(manifest_str) = std::fs::read_to_string(pack_path.join("package.json")) else {
            return Ok(None);
        };
        let Ok(manifest) = serde_json::from_str::<crate::package::PackageManifest>(&manifest_str)
        else {
            return Ok(None);
        };
        return Ok(manifest
            .artifacts
            .iter()
            .filter(|a| a.artifact_type == crate::package::ArtifactType::Profile)
            .find_map(|a| {
                let install_as = a.install_as.as_deref()?;
                let profile_file = pack_path
                    .join("profiles")
                    .join(format!("{install_as}.json"));
                profile_file.exists().then(|| (profile_file, pkg.key()))
            }));
    }

    let mut matches: Vec<(String, PathBuf)> = Vec::new();
    for pack in enumerate_store_packs(&store) {
        let manifest = match read_pack_manifest(&pack.path) {
            Ok(m) => m,
            Err(read_err) => {
                if let Some(rule) = &pack.invalid {
                    // An invalid-named pack whose manifest cannot be read
                    // cannot be proven unrelated: say so, never skip silently.
                    tracing::warn!(
                        "installed pack '{}' has an invalid name ({rule}) and its manifest \
                         could not be read ({read_err}); it cannot supply profile '{name}'",
                        pack.key
                    );
                }
                continue;
            }
        };
        for artifact in &manifest.artifacts {
            if artifact.artifact_type != crate::package::ArtifactType::Profile {
                continue;
            }
            let Some(install_as) = artifact.install_as.as_deref() else {
                continue;
            };
            if install_as != name {
                continue;
            }
            if let Some(rule) = &pack.invalid {
                return Err(NonoError::PackageInstall(format!(
                    "installed pack '{}' would supply profile '{name}' but its name is invalid: \
                     {rule}. Remove it with `nono remove {}`",
                    pack.key, pack.key
                )));
            }
            let profile_file = pack
                .path
                .join("profiles")
                .join(format!("{install_as}.json"));
            if profile_file.exists() {
                matches.push((pack.key.clone(), profile_file));
            }
        }
        if let Some(rule) = &pack.invalid {
            tracing::debug!(
                "skipping invalid-named pack '{}' ({rule}): it does not supply profile '{name}'",
                pack.key
            );
        }
    }
    matches.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(matches.into_iter().next().map(|(key, path)| (path, key)))
}

/// A pack directory found while scanning the package store.
struct StorePack {
    /// `<namespace>/<name>` as found on disk.
    key: String,
    /// Directory proven to sit inside the store (strict or removal-lenient).
    path: PathBuf,
    /// `Some(rule)` when the on-disk name fails the strict grammar (D-06).
    invalid: Option<String>,
}

/// Enumerate pack directories in the store. Valid names are returned with
/// `invalid: None`; a name that fails the strict grammar but is structurally
/// safe is returned with the violated rule; a structurally unsafe entry (or one
/// that escapes the store) is skipped with a warn. `.staging` is a store-reserved
/// entry and is skipped silently (`lockfile.json` is a file, not a directory).
fn enumerate_store_packs(store: &Path) -> Vec<StorePack> {
    let mut out = Vec::new();
    let Ok(ns_entries) = fs::read_dir(store) else {
        return out;
    };
    for ns_entry in ns_entries.flatten() {
        let ns_name = ns_entry.file_name().to_string_lossy().into_owned();
        if ns_name == ".staging" || ns_name == "lockfile.json" {
            continue;
        }
        let ns_path = ns_entry.path();
        if !ns_path.is_dir() {
            continue;
        }
        let Ok(pack_entries) = fs::read_dir(&ns_path) else {
            continue;
        };
        for pack_entry in pack_entries.flatten() {
            if !pack_entry.path().is_dir() {
                continue;
            }
            let pack_name = pack_entry.file_name().to_string_lossy().into_owned();
            let key = format!("{ns_name}/{pack_name}");
            match crate::package::package_install_dir(&ns_name, &pack_name) {
                Ok(path) => out.push(StorePack {
                    key,
                    path,
                    invalid: None,
                }),
                Err(strict_err) => {
                    match crate::package::package_install_dir_for_removal(&ns_name, &pack_name) {
                        Ok(path) => out.push(StorePack {
                            key,
                            path,
                            invalid: Some(strict_err.to_string()),
                        }),
                        Err(unsafe_err) => tracing::warn!(
                            "ignoring pack store entry '{key}': {strict_err} ({unsafe_err})"
                        ),
                    }
                }
            }
        }
    }
    out
}

/// Read and parse `<pack_dir>/package.json`.
fn read_pack_manifest(
    pack_dir: &Path,
) -> std::result::Result<crate::package::PackageManifest, String> {
    let manifest_path = pack_dir.join("package.json");
    let text = fs::read_to_string(&manifest_path)
        .map_err(|e| format!("{}: {e}", manifest_path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", manifest_path.display()))
}

/// Enumerate pack-store-installed profiles as `(profile_name, pack_ref)` pairs.
///
/// Walks `package_store_dir()` for every `<namespace>/<pack>/package.json`,
/// reads the manifest, and for each `ArtifactType::Profile` entry with a
/// non-empty `install_as` emits `(install_as, "namespace/pack")`. Pack refs
/// without a usable `install_as` are skipped (fork's installer always sets it
/// when installing a profile artifact).
///
/// Fork-divergence note: this function is the fork-side port of upstream's
/// `crate::profile::list_pack_store_profiles` (introduced in `24d8b924` and
/// referenced by `pack_update_hint.rs` brought in by Plan 43-03 Cluster 1
/// cherry-pick `5098fc10`). Phase 34 Plan 34-04 D-20 manual-replay
/// deliberately omitted upstream's pack-store subsystem; this adapter
/// provides the minimal surface `pack_update_hint.rs` needs, using fork's
/// existing `crate::package::package_store_dir` + `PackageManifest`
/// primitives. Fork's `ArtifactEntry` does not carry an `aliases` field
/// (upstream-only addition), so alias enumeration is structurally absent.
pub fn list_pack_store_profiles() -> Vec<(String, String)> {
    let store = match crate::package::package_store_dir() {
        Ok(s) if s.exists() => s,
        _ => return Vec::new(),
    };
    let mut out: Vec<(String, String)> = Vec::new();
    for pack in enumerate_store_packs(&store) {
        if let Some(rule) = &pack.invalid {
            // D-06: reported, never silently skipped, and never fatal to a
            // listing. `nono remove` can still remove the pack.
            tracing::warn!(
                "installed pack '{}' has an invalid name and is ignored: {rule}",
                pack.key
            );
            eprintln!(
                "warning: installed pack '{}' has an invalid name and is ignored: {rule}",
                pack.key
            );
            continue;
        }
        let Ok(manifest) = read_pack_manifest(&pack.path) else {
            continue;
        };
        for artifact in &manifest.artifacts {
            if artifact.artifact_type != crate::package::ArtifactType::Profile {
                continue;
            }
            if let Some(name) = artifact.install_as.as_deref() {
                let install_path = pack.path.join("profiles").join(format!("{name}.json"));
                if install_path.exists() {
                    out.push((name.to_string(), pack.key.clone()));
                }
            }
        }
    }
    out.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    out
}

/// List available profiles (built-in + user)
pub fn list_profiles() -> Vec<String> {
    let mut profiles = builtin::list_builtin();

    // Add user profiles (if home directory is available)
    if let Ok(dir) = user_profile_dir() {
        if dir.exists() {
            if let Ok(entries) = fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    let is_profile_ext = path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|ext| ext == "json" || ext == "jsonc");
                    if is_profile_ext {
                        if let Some(name) = path.file_stem() {
                            let name_str = name.to_string_lossy().to_string();
                            if !profiles.contains(&name_str) {
                                profiles.push(name_str);
                            }
                        }
                    }
                }
            }
        }
    }

    profiles.sort();
    profiles
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::test_env::EnvVarGuard;
    use std::sync::MutexGuard;
    use tempfile::tempdir;

    fn pp_profile(deny: &[&str], allow: &[&str]) -> Profile {
        let mut p = Profile::default();
        p.filesystem.deny = deny.iter().map(|s| s.to_string()).collect();
        p.filesystem.allow = allow.iter().map(|s| s.to_string()).collect();
        p
    }

    fn pp_err(p: &Profile, windows: bool) -> String {
        validate_path_pattern_entries(p, windows)
            .expect_err("expected rejection")
            .to_string()
    }

    #[test]
    fn path_pattern_rejects_ads_on_windows() {
        let p = pp_profile(&[r"C:\a\b.txt:hidden"], &[]);
        let e = pp_err(&p, true);
        assert!(
            e.contains("b.txt:hidden") && e.contains("alternate data stream"),
            "{e}"
        );
    }

    #[test]
    fn path_pattern_rejects_drive_relative_on_windows() {
        let e = pp_err(&pp_profile(&["C:foo"], &[]), true);
        assert!(e.contains("C:foo") && e.contains("drive-relative"), "{e}");
    }

    #[test]
    fn path_pattern_rejects_device_namespace_on_windows() {
        for raw in [r"\\.\pipe\x", r"\\?\GLOBALROOT\Device\x", r"\??\C:\x"] {
            let e = pp_err(&pp_profile(&[raw], &[]), true);
            assert!(e.contains("device or NT namespace"), "{raw}: {e}");
        }
    }

    #[test]
    fn path_pattern_rejects_short_name_on_windows() {
        let e = pp_err(&pp_profile(&[r"$HOME\PROGRA~1\x"], &[]), true);
        assert!(
            e.contains("PROGRA~1") && e.contains("8.3") && e.contains("backup~1"),
            "{e}"
        );
    }

    #[test]
    fn path_pattern_accepts_plain_windows_forms() {
        let p = pp_profile(
            &[
                r"\\?\C:\Users\x\.ssh",
                "$HOME/.ssh/*",
                r"C:\Users\x\**\secret",
                r"\\srv\share\a",
                "~/.ssh",
                "~",
            ],
            &[],
        );
        validate_path_pattern_entries(&p, true).expect("plain forms accepted");
    }

    #[test]
    fn path_pattern_windows_rules_not_applied_off_windows() {
        // `a:b` is a legal unix file name.
        validate_path_pattern_entries(&pp_profile(&["/tmp/a:b"], &[]), false)
            .expect("unix colon accepted");
    }

    #[test]
    fn path_pattern_rejects_allow_side_globs() {
        for ch in ["*", "?", "[", "]", "{", "}"] {
            let entry = format!("/tmp/a{ch}b");
            let e = pp_err(&pp_profile(&[], &[&entry]), false);
            assert!(e.contains(&entry) && e.contains("glob is deny-only"), "{e}");
        }
    }

    #[test]
    fn path_pattern_rejects_allow_side_globs_in_every_allow_field() {
        for field in [
            "allow",
            "read",
            "write",
            "allow_file",
            "read_file",
            "write_file",
            "add_allow_read",
            "add_allow_write",
            "add_allow_readwrite",
        ] {
            let mut p = Profile::default();
            let v = vec!["/tmp/x*".to_string()];
            match field {
                "allow" => p.filesystem.allow = v,
                "read" => p.filesystem.read = v,
                "write" => p.filesystem.write = v,
                "allow_file" => p.filesystem.allow_file = v,
                "read_file" => p.filesystem.read_file = v,
                "write_file" => p.filesystem.write_file = v,
                // WR-02: policy-level grant patches.
                "add_allow_read" => p.policy.add_allow_read = v,
                "add_allow_write" => p.policy.add_allow_write = v,
                _ => p.policy.add_allow_readwrite = v,
            }
            let e = pp_err(&p, false);
            assert!(e.contains("glob is deny-only"), "{field}: {e}");
            assert!(e.contains(field), "{field}: error must name the field: {e}");
        }
    }

    #[test]
    fn path_pattern_deny_rejects_unsupported_metacharacters_everywhere() {
        for ch in ["?", "[", "]", "{", "}"] {
            let entry = format!("/tmp/a{ch}b");
            for windows in [false, true] {
                let e = pp_err(&pp_profile(&[&entry], &[]), windows);
                assert!(e.contains(&entry), "{e}");
            }
        }
    }

    #[test]
    fn path_pattern_deny_accepts_star_and_globstar() {
        validate_path_pattern_entries(&pp_profile(&["/tmp/*.key", "/tmp/**/x"], &[]), false)
            .expect("star accepted");
    }

    #[test]
    fn path_pattern_rejects_add_deny_access_syntax() {
        let mut p = Profile::default();
        p.policy.add_deny_access = vec![r"C:\a\f:ads".to_string()];
        let e = pp_err(&p, true);
        assert!(e.contains("f:ads"), "{e}");
    }

    #[test]
    fn path_pattern_builtin_policy_data_passes_windows_rules() {
        let policy: serde_json::Value =
            serde_json::from_str(include_str!("../../data/policy.json")).expect("policy json");
        fn walk(v: &serde_json::Value, out: &mut Vec<String>) {
            match v {
                serde_json::Value::String(s) => out.push(s.clone()),
                serde_json::Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
                serde_json::Value::Object(o) => o.values().for_each(|x| walk(x, out)),
                _ => {}
            }
        }
        let mut checked = 0usize;
        for (gname, g) in policy["groups"].as_object().expect("groups") {
            for key in ["deny", "allow"] {
                if let Some(section) = g.get(key).and_then(|s| s.as_object()) {
                    for (kind, list) in section {
                        let mut items = Vec::new();
                        walk(list, &mut items);
                        for it in items {
                            checked += 1;
                            assert!(
                                nono::windows_path_syntax_violation(&it).is_none(),
                                "group {gname} {key}.{kind} entry {it:?} violates windows rules"
                            );
                            assert!(
                                !it.contains(['?', '[', ']', '{', '}']),
                                "group {gname} {key}.{kind} entry {it:?} has a metacharacter"
                            );
                        }
                    }
                }
            }
        }
        assert!(checked > 0, "no group entries were checked");
        for name in builtin::list_builtin() {
            let p = builtin::get_builtin(&name).expect("builtin");
            validate_path_pattern_entries(&p, true)
                .unwrap_or_else(|e| panic!("builtin {name}: {e}"));
        }
    }

    #[cfg(target_os = "windows")]
    fn test_home() -> &'static str {
        r"C:\Users\tester"
    }

    #[cfg(not(target_os = "windows"))]
    fn test_home() -> &'static str {
        "/home/user"
    }

    #[cfg(target_os = "windows")]
    fn test_xdg_state_home() -> &'static str {
        r"C:\Users\tester\AppData\Local\state"
    }

    #[cfg(not(target_os = "windows"))]
    fn test_xdg_state_home() -> &'static str {
        "/custom/state"
    }

    #[cfg(target_os = "windows")]
    fn test_xdg_cache_home() -> &'static str {
        r"C:\Users\tester\AppData\Local\cache"
    }

    #[cfg(not(target_os = "windows"))]
    fn test_xdg_cache_home() -> &'static str {
        "/custom/cache"
    }

    #[cfg(target_os = "windows")]
    fn test_xdg_runtime_dir() -> &'static str {
        r"C:\Users\tester\AppData\Local\Temp\runtime"
    }

    #[cfg(not(target_os = "windows"))]
    fn test_xdg_runtime_dir() -> &'static str {
        "/run/user/1000"
    }

    fn env_lock() -> MutexGuard<'static, ()> {
        crate::test_env::lock_env()
    }

    #[test]
    fn test_valid_profile_names() {
        assert!(is_valid_profile_name("claude-code"));
        assert!(is_valid_profile_name("openclaw"));
        assert!(is_valid_profile_name("my-app-2"));
        assert!(!is_valid_profile_name(""));
        assert!(!is_valid_profile_name("-invalid"));
        assert!(!is_valid_profile_name("invalid-"));
        assert!(!is_valid_profile_name("../escape"));
        assert!(!is_valid_profile_name("path/traversal"));
    }

    #[test]
    fn test_expand_vars() {
        let _guard = env_lock();
        let _env = EnvVarGuard::set_all(&[("HOME", test_home())]);

        let workdir = PathBuf::from("/projects/myapp");

        let expanded = expand_vars("$WORKDIR/src", &workdir).expect("valid env");
        assert_eq!(expanded, PathBuf::from("/projects/myapp/src"));

        let expanded = expand_vars("$HOME/.config", &workdir).expect("valid env");
        assert_eq!(expanded, PathBuf::from(test_home()).join(".config"));
    }

    #[test]
    fn test_expand_vars_xdg_state_home() {
        let _guard = env_lock();
        // $XDG_STATE_HOME must be expanded so that profiles and deny rules
        // can reference it portably. Without this, users cannot write
        // add_deny_access: ["$XDG_STATE_HOME"] and the variable is treated
        // as a literal string that matches nothing.
        let _env = EnvVarGuard::set_all(&[
            ("HOME", test_home()),
            ("XDG_STATE_HOME", test_xdg_state_home()),
        ]);

        let workdir = PathBuf::from("/projects/myapp");
        let expanded = expand_vars("$XDG_STATE_HOME/history", &workdir).expect("valid env");
        assert_eq!(
            expanded,
            PathBuf::from(test_xdg_state_home()).join("history")
        );

        // Fallback when env var is unset
        _env.remove("XDG_STATE_HOME");
        let expanded = expand_vars("$XDG_STATE_HOME/history", &workdir).expect("valid env");
        assert_eq!(
            expanded,
            PathBuf::from(test_home())
                .join(".local")
                .join("state")
                .join("history")
        );
    }

    // XDG tests use Unix-style paths and are not meaningful on Windows.
    #[cfg(unix)]
    #[test]
    fn test_expand_vars_xdg_config_home() {
        let _guard = match crate::test_env::ENV_LOCK.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let _env = crate::test_env::EnvVarGuard::set_all(&[
            ("HOME", "/home/user"),
            ("XDG_CONFIG_HOME", "/custom/config"),
        ]);

        let workdir = PathBuf::from("/projects/myapp");
        let expanded = expand_vars("$XDG_CONFIG_HOME/nono/profiles", &workdir).expect("valid env");
        assert_eq!(expanded, PathBuf::from("/custom/config/nono/profiles"));

        _env.remove("XDG_CONFIG_HOME");
        let expanded = expand_vars("$XDG_CONFIG_HOME/nono/profiles", &workdir).expect("valid env");
        assert_eq!(expanded, PathBuf::from("/home/user/.config/nono/profiles"));
    }

    // Test uses Unix HOME path; on Windows APPDATA is used for config resolution.
    #[cfg(unix)]
    #[test]
    fn test_expand_vars_nono_config() {
        let _guard = match crate::test_env::ENV_LOCK.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let tmp = tempfile::tempdir().expect("tempdir");
        let config_home = tmp.path().join("config");
        std::fs::create_dir_all(&config_home).expect("create config home");
        let config_home_str = config_home.to_string_lossy().to_string();
        let _env = crate::test_env::EnvVarGuard::set_all(&[
            ("HOME", "/home/user"),
            ("XDG_CONFIG_HOME", &config_home_str),
        ]);

        let workdir = PathBuf::from("/projects/myapp");
        let expanded = expand_vars("$NONO_CONFIG/profiles", &workdir).expect("valid env");
        assert_eq!(
            nono::try_canonicalize(&expanded),
            nono::try_canonicalize(&config_home.join("nono").join("profiles"))
        );
    }

    #[test]
    fn test_expand_vars_xdg_cache_home() {
        let _guard = env_lock();
        let _env = EnvVarGuard::set_all(&[
            ("HOME", test_home()),
            ("XDG_CACHE_HOME", test_xdg_cache_home()),
        ]);

        let workdir = PathBuf::from("/projects/myapp");
        let expanded = expand_vars("$XDG_CACHE_HOME/pip", &workdir).expect("valid env");
        assert_eq!(expanded, PathBuf::from(test_xdg_cache_home()).join("pip"));

        // Fallback when env var is unset
        _env.remove("XDG_CACHE_HOME");
        let expanded = expand_vars("$XDG_CACHE_HOME/pip", &workdir).expect("valid env");
        assert_eq!(
            expanded,
            PathBuf::from(test_home()).join(".cache").join("pip")
        );
    }

    #[test]
    fn test_expand_vars_xdg_runtime_dir() {
        let _guard = env_lock();
        let _env = EnvVarGuard::set_all(&[("XDG_RUNTIME_DIR", test_xdg_runtime_dir())]);

        let workdir = PathBuf::from("/projects/myapp");
        let expanded = expand_vars("$XDG_RUNTIME_DIR/pulse", &workdir).expect("valid env");
        assert_eq!(
            expanded,
            PathBuf::from(test_xdg_runtime_dir()).join("pulse")
        );

        // When unset, $XDG_RUNTIME_DIR has no default per the spec — the
        // variable should be left unexpanded so the path won't resolve.
        _env.remove("XDG_RUNTIME_DIR");
        let expanded = expand_vars("$XDG_RUNTIME_DIR/pulse", &workdir).expect("valid env");
        assert_eq!(
            expanded,
            PathBuf::from("$XDG_RUNTIME_DIR/pulse"),
            "unset XDG_RUNTIME_DIR should leave variable unexpanded"
        );
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn test_resolve_user_config_dir_uses_valid_absolute_xdg() {
        let _guard = env_lock();
        let tmp = tempdir().expect("tmpdir");
        let _env =
            EnvVarGuard::set_all(&[("XDG_CONFIG_HOME", tmp.path().to_str().expect("utf8 path"))]);
        let resolved = resolve_user_config_dir().expect("resolve user config dir");
        assert_eq!(
            resolved,
            tmp.path().canonicalize().expect("canonicalize tmp")
        );
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn test_resolve_user_config_dir_falls_back_on_relative_xdg() {
        let _guard = env_lock();
        let expected_home = home_dir().expect("home dir");
        let _env = EnvVarGuard::set_all(&[("XDG_CONFIG_HOME", "relative/path")]);

        let resolved = resolve_user_config_dir().expect("resolve with fallback");
        assert_eq!(resolved, expected_home.join(".config"));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn test_resolve_user_config_dir_uses_appdata() {
        let _guard = crate::config::test_env_lock()
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let tmp = tempdir().expect("tmpdir");
        let _env = EnvVarGuard::set_all(&[
            ("APPDATA", tmp.path().to_str().expect("utf8 path")),
            ("XDG_CONFIG_HOME", "placeholder"),
        ]);
        _env.remove("XDG_CONFIG_HOME");

        let resolved = resolve_user_config_dir().expect("resolve with APPDATA");
        assert_eq!(
            resolved,
            tmp.path().canonicalize().expect("canonicalize tmp")
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn test_expand_vars_uses_windows_home_and_appdata() {
        let _guard = crate::config::test_env_lock()
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let _env = EnvVarGuard::set_all(&[
            ("HOME", "placeholder"),
            ("USERPROFILE", r"C:\Users\tester"),
            ("APPDATA", r"C:\Users\tester\AppData\Roaming"),
        ]);
        _env.remove("HOME");

        let workdir = PathBuf::from(r"C:\work\repo");

        let expanded = expand_vars("$HOME\\.config", &workdir).expect("expand HOME on Windows");
        assert_eq!(expanded, PathBuf::from(r"C:\Users\tester\.config"));

        let config = expand_vars("$XDG_CONFIG_HOME\\nono", &workdir).expect("expand config dir");
        assert_eq!(
            config,
            PathBuf::from(r"C:\Users\tester\AppData\Roaming\nono")
        );
    }

    #[test]
    fn test_load_builtin_profile() {
        let profile = load_profile("claude-code").expect("Failed to load profile");
        assert_eq!(profile.meta.name, "claude-code");
        assert!(!profile.network.block); // network allowed by default
    }

    fn write_agent_profile(dir: &Path) -> PathBuf {
        let path = dir.join("agentp.json");
        std::fs::write(
            &path,
            r#"{
                "meta": { "name": "agentp" },
                "security": { "groups": ["node_runtime"] },
                "agent": {
                    "agent_id": "liam",
                    "purpose_source": "launch_arg",
                    "key_ttl_seconds": 3600,
                    "inject_on": ["gateway"],
                    "services": { "gateway": "gateway.example.com" },
                    "user_key": "env://NONO_USER_KEY",
                    "profile_version": 1
                }
            }"#,
        )
        .expect("write profile");
        path
    }

    #[test]
    fn agent_profile_resolve_context_defaults_to_refusing() {
        let _seam =
            AclSeamGuard::new("resolver plumbing with a temp-dir profile; not the trust rule");
        assert!(!ResolveContext::default().allow_agent);
        let dir = tempdir().expect("tmpdir");
        let path = write_agent_profile(dir.path());
        let p = path.to_str().expect("utf8");
        let err = load_profile_with_context(p, &ResolveContext::default())
            .map(|_| ())
            .unwrap_err()
            .to_string();
        assert!(err.contains("declares an agent block"), "{err}");
        // load_profile (shell/wrap/learn path) is the default context.
        assert!(load_profile(p).is_err());
        let ok = load_profile_with_context(
            p,
            &ResolveContext {
                allow_agent: true,
                ..ResolveContext::default()
            },
        )
        .expect("nono run context allows agent");
        assert!(ok.agent.is_some());
        assert!(load_profile_for_inspection(p).is_ok());
        assert!(profile_agent_status(p).unwrap_or(true));
    }

    /// A-IN-01 / B-IN-02: neither agent-block refusal embeds a run of spaces.
    #[test]
    fn agent_msg_profile_refusals_have_no_space_run() {
        let dir = tempdir().expect("tmpdir");
        let path = write_agent_profile(dir.path());
        let p = path.to_str().expect("utf8");
        // Default context: allow_agent is false.
        let e = load_profile(p).unwrap_err().to_string();
        assert!(e.contains("are only supported by `nono run`"), "{e}");
        assert!(!e.contains("  "), "embedded space run in: {e}");
        // Origin refusal (check_agent_block called directly on a pack origin).
        let profile = load_profile_for_inspection(p).expect("inspection loads");
        let e = check_agent_block(
            p,
            &profile,
            ProfileOrigin::PackStore,
            &ResolveContext {
                allow_agent: true,
                ..ResolveContext::default()
            },
        )
        .unwrap_err()
        .to_string();
        assert!(e.contains("honoured only from a local user profile"), "{e}");
        assert!(!e.contains("  "), "embedded space run in: {e}");
    }

    #[test]
    fn agent_profile_non_agent_profile_unaffected_by_allow_agent() {
        assert!(load_profile("claude-code").is_ok());
        assert!(!profile_agent_status("claude-code").unwrap_or(true));
    }

    /// Phase 126.1 plan 18 (B-IN-09): the agent predicate propagates load
    /// errors, its bool form fails closed, and neither auto-pulls a pack.
    #[test]
    fn agent_profile_status_fails_closed() {
        let _lock = env_lock();
        let tmp = tempdir().expect("tmpdir");
        let _guard = EnvVarGuard::set_all(&[
            ("XDG_CONFIG_HOME", tmp.path().to_str().expect("utf8 path")),
            ("APPDATA", tmp.path().to_str().expect("utf8 path")),
            ("HOME", tmp.path().to_str().expect("utf8 path")),
            ("USERPROFILE", tmp.path().to_str().expect("utf8 path")),
            ("NONO_TEST_HOME", ""),
        ]);
        _guard.remove("NONO_TEST_HOME");

        // The resolution context never auto-pulls and reports agent blocks.
        let ctx = agent_status_resolve_context();
        assert!(ctx.no_auto_pull, "the agent predicate must never auto-pull");
        assert!(ctx.allow_agent);

        // Unknown profile: an Err (callers fail closed on it).
        assert!(profile_agent_status("does-not-exist").is_err());

        // An uninstalled registry pack is NOT fetched: the verbatim
        // ProfileNotFound of the no-auto-pull path comes back.
        match profile_agent_status("phase126-test/absent-pack") {
            Err(NonoError::ProfileNotFound(name)) => {
                assert_eq!(name, "phase126-test/absent-pack");
            }
            other => panic!("expected ProfileNotFound without an auto-pull, got {other:?}"),
        }

        // Known answers are unchanged.
        assert!(!profile_agent_status("claude-code").expect("built-in resolves"));
        let dir = tempdir().expect("tmpdir");
        let path = write_agent_profile(dir.path());
        let p = path.to_str().expect("utf8");
        assert!(profile_agent_status(p).expect("agent profile resolves"));
    }

    // ---- Phase 126.1 plan 21 (B-WR-10 / B-WR-09): profile-origin rule ----

    /// Every origin. The match in `origin_index` has no wildcard, so a new
    /// variant fails compilation here until this list is extended.
    const ALL_ORIGINS: [ProfileOrigin; 5] = [
        ProfileOrigin::UserProfileDir,
        ProfileOrigin::ExplicitFile,
        ProfileOrigin::PackStore,
        ProfileOrigin::Registry,
        ProfileOrigin::BuiltIn,
    ];

    fn origin_index(o: ProfileOrigin) -> usize {
        match o {
            ProfileOrigin::UserProfileDir => 0,
            ProfileOrigin::ExplicitFile => 1,
            ProfileOrigin::PackStore => 2,
            ProfileOrigin::Registry => 3,
            ProfileOrigin::BuiltIn => 4,
        }
    }

    /// The `nono run` resolution context (allow agent, not inspection).
    fn run_ctx() -> ResolveContext {
        ResolveContext {
            no_auto_pull: true,
            allow_agent: true,
            inspection: false,
        }
    }

    /// The agent block used by the origin tests.
    const ORIGIN_AGENT_BLOCK: &str = r#"{
        "agent_id": "liam",
        "purpose_source": "launch_arg",
        "key_ttl_seconds": 3600,
        "inject_on": ["gateway"],
        "services": { "gateway": "gateway.example.com" },
        "user_key": "env://NONO_USER_KEY",
        "profile_version": 1
    }"#;

    fn origin_profile_json(name: &str, with_agent: bool) -> String {
        if with_agent {
            format!(r#"{{"meta":{{"name":"{name}"}},"agent":{ORIGIN_AGENT_BLOCK}}}"#)
        } else {
            format!(r#"{{"meta":{{"name":"{name}"}}}}"#)
        }
    }

    fn origin_profile(with_agent: bool) -> Profile {
        serde_json::from_str(&origin_profile_json("origin", with_agent)).expect("profile parses")
    }

    /// Install a policy pack `acme/<pack>` whose profile `<install_as>` is
    /// `profile_json`, reachable both by its install name (pack store) and
    /// by its registry ref.
    fn write_policy_pack(pack: &str, install_as: &str, profile_json: &str) {
        let dir = crate::test_links::write_test_pack("acme", pack, Some(install_as), false);
        let manifest = serde_json::json!({
            "schema_version": 1,
            "name": pack,
            "pack_type": "policy",
            "artifacts": [{
                "type": "profile",
                "path": format!("profiles/{install_as}.json"),
                "install_as": install_as,
            }],
        });
        std::fs::write(dir.join("package.json"), manifest.to_string()).expect("write manifest");
        std::fs::write(
            dir.join("profiles").join(format!("{install_as}.json")),
            profile_json,
        )
        .expect("write pack profile");
    }

    /// The rule itself, over every origin: with an agent block `nono run`
    /// accepts exactly the two local-user origins and names the refused
    /// origin; with no agent block every origin is accepted.
    #[test]
    fn agent_profile_origin_matrix() {
        let _seam =
            AclSeamGuard::new("origin tagging over a temp-dir explicit file; not the trust rule");
        for (i, o) in ALL_ORIGINS.iter().enumerate() {
            assert_eq!(origin_index(*o), i, "ALL_ORIGINS lists every variant once");
        }
        let agent = origin_profile(true);
        let plain = origin_profile(false);
        let mut accepted = Vec::new();
        for origin in ALL_ORIGINS {
            match check_agent_block("p", &agent, origin, &run_ctx()) {
                Ok(()) => accepted.push(origin),
                Err(e) => {
                    let msg = e.to_string();
                    assert!(
                        msg.contains(origin.describe())
                            && msg.contains("honoured only from a local user profile")
                            && !msg.contains("  "),
                        "{origin:?}: {msg}"
                    );
                }
            }
            assert!(
                check_agent_block("p", &plain, origin, &run_ctx()).is_ok(),
                "{origin:?}: a profile without an agent block is accepted from every origin"
            );
        }
        assert_eq!(
            accepted,
            vec![ProfileOrigin::UserProfileDir, ProfileOrigin::ExplicitFile],
            "agent blocks are honoured only from a local user profile"
        );

        // The real resolver tags every branch with its origin.
        crate::test_links::with_pack_env(|root| {
            let user_dir = user_profile_dir().expect("user profile dir");
            std::fs::create_dir_all(&user_dir).expect("mkdir user profiles");
            std::fs::write(
                user_dir.join("origin-user.json"),
                origin_profile_json("origin-user", true),
            )
            .expect("write user profile");
            let explicit = root.join("origin-explicit.json");
            std::fs::write(&explicit, origin_profile_json("origin-explicit", true))
                .expect("write explicit profile");
            write_policy_pack(
                "agentpack",
                "origin-pack",
                &origin_profile_json("origin-pack", true),
            );
            write_policy_pack(
                "plainpack",
                "origin-plain",
                &origin_profile_json("origin-plain", false),
            );
            let explicit_s = explicit.to_str().expect("utf8");

            for (name, origin) in [
                ("origin-user", ProfileOrigin::UserProfileDir),
                (explicit_s, ProfileOrigin::ExplicitFile),
                ("origin-pack", ProfileOrigin::PackStore),
                ("acme/agentpack", ProfileOrigin::Registry),
            ] {
                let (p, got, _) = load_profile_unchecked(name, &run_ctx())
                    .unwrap_or_else(|e| panic!("{name}: {e}"));
                assert_eq!(got, origin, "{name}");
                assert!(p.agent.is_some(), "{name}: the agent block is kept");
                let run = load_profile_with_context(name, &run_ctx());
                if origin.may_carry_agent() {
                    assert!(run.is_ok(), "{name}: {:?}", run.map(|_| ()));
                } else {
                    let e = run.map(|_| ()).unwrap_err().to_string();
                    assert!(e.contains(origin.describe()), "{name}: {e}");
                }
            }
            for name in ["origin-plain", "acme/plainpack", "claude-code"] {
                assert!(
                    load_profile_with_context(name, &run_ctx()).is_ok(),
                    "{name}: no agent block is accepted from every origin"
                );
            }
            let (_, builtin, _) =
                load_profile_unchecked("claude-code", &run_ctx()).expect("built-in");
            assert_eq!(builtin, ProfileOrigin::BuiltIn);
        });
    }

    /// Inspection tooling displays an agent block from every origin.
    #[test]
    fn agent_profile_origin_inspection_allowed() {
        let agent = origin_profile(true);
        let inspect = ResolveContext {
            allow_agent: true,
            inspection: true,
            ..ResolveContext::default()
        };
        for origin in ALL_ORIGINS {
            assert!(
                check_agent_block("p", &agent, origin, &inspect).is_ok(),
                "{origin:?}"
            );
            // Inspection never overrides the launcher refusal of `allow_agent`.
            let launcher = ResolveContext {
                inspection: true,
                ..ResolveContext::default()
            };
            assert!(check_agent_block("p", &agent, origin, &launcher).is_err());
        }
        assert!(agent_status_resolve_context().inspection);
        crate::test_links::with_pack_env(|_| {
            write_policy_pack(
                "agentpack",
                "origin-pack",
                &origin_profile_json("origin-pack", true),
            );
            for name in ["origin-pack", "acme/agentpack"] {
                let p = load_profile_for_inspection(name).unwrap_or_else(|e| panic!("{name}: {e}"));
                assert!(p.agent.is_some(), "{name}");
                assert!(profile_agent_status(name).expect("status resolves"));
            }
        });
    }

    /// A synthetic policy carrying a built-in agent profile.
    fn synthetic_policy_json() -> String {
        format!(
            r#"{{"meta":{{"version":1,"schema_version":"1"}},"groups":{{}},
                "profiles":{{"agent-builtin":{{"meta":{{"name":"agent-builtin"}},
                "agent":{ORIGIN_AGENT_BLOCK}}}}}}}"#
        )
    }

    fn synthetic_builtin_def() -> crate::policy::ProfileDef {
        let policy: crate::policy::Policy =
            serde_json::from_str(&synthetic_policy_json()).expect("synthetic policy parses");
        policy
            .profiles
            .get("agent-builtin")
            .cloned()
            .expect("agent-builtin defined")
    }

    /// B-WR-09: the built-in agent block reaches the Profile (no silent drop).
    #[test]
    fn agent_profile_builtin_block_forwarded() {
        let def = synthetic_builtin_def();
        let agent = def
            .agent
            .clone()
            .expect("ProfileDef deserializes the agent block");
        assert_eq!(agent.agent_id, "liam");
        let raw = def.to_raw_profile();
        assert_eq!(raw.agent.as_ref(), Some(&agent));
        let finalized = resolve_and_finalize_profile(raw).expect("finalizes");
        assert_eq!(finalized.agent, Some(agent));
    }

    /// B-WR-09: the raw-JSON predicate (client and daemon), the forwarded
    /// ProfileDef and the `nono run` origin rule agree on one fixture.
    #[test]
    fn agent_profile_builtin_three_consumers_agree() {
        let json = synthetic_policy_json();
        let raw_says_agent =
            crate::agent_profile_gate::policy_profile_declares_agent(&json, "agent-builtin");
        let profile = synthetic_builtin_def().to_raw_profile();
        let forwarded = profile.agent.is_some();
        let run = check_agent_block(
            "agent-builtin",
            &profile,
            ProfileOrigin::BuiltIn,
            &run_ctx(),
        );
        assert!(raw_says_agent, "(a) the raw-JSON gate sees an agent block");
        assert!(
            forwarded,
            "(b) to_raw_profile forwards the agent block (a dropped block runs as an ordinary session)"
        );
        let e = run
            .expect_err("(c) nono run refuses a built-in agent block")
            .to_string();
        assert!(e.contains("the built-in policy"), "{e}");
    }

    /// B-WR-09 `extends` half: a built-in base with an agent block is
    /// rejected now that the block survives conversion.
    #[test]
    fn agent_profile_builtin_base_rejected() {
        let base = resolve_and_finalize_profile(synthetic_builtin_def().to_raw_profile())
            .expect("finalizes");
        let e = reject_agent_in_base("agent-builtin", &base)
            .expect_err("a base carrying an agent block is refused")
            .to_string();
        assert!(e.contains("base profile 'agent-builtin'"), "{e}");
        // The same base without the block is accepted (non-vacuity).
        let mut def = synthetic_builtin_def();
        def.agent = None;
        let plain = resolve_and_finalize_profile(def.to_raw_profile()).expect("finalizes");
        assert!(reject_agent_in_base("agent-builtin", &plain).is_ok());
    }

    // ---- Phase 126.1 plan 24 (R2-B-CR-01 / R2-B-WR-01): agent provenance ----

    const PROVENANCE_OS_KEYS: [&str; 3] = ["macos", "linux", "windows"];

    fn agent_in_override_json(os_key: &str) -> String {
        format!(
            r#"{{"meta":{{"name":"o"}},"platform_overrides":{{"{os_key}":{{"agent":{ORIGIN_AGENT_BLOCK}}}}}}}"#
        )
    }

    /// An override slot carrying `agent` is a parse error, in every slot.
    #[test]
    fn agent_provenance_override_slot_rejected_at_parse() {
        for os_key in PROVENANCE_OS_KEYS {
            let err = parse_profile_bytes(agent_in_override_json(os_key).as_bytes())
                .map(|_| ())
                .expect_err("an agent block inside platform_overrides must not parse")
                .to_string();
            assert!(
                err.contains("agent is not allowed inside platform_overrides"),
                "{os_key}: {err}"
            );
        }
        // Non-vacuity: the same override without an agent block parses.
        let ok = r#"{"meta":{"name":"o"},"platform_overrides":{"windows":{"filesystem":{"allow":["/x"]}}}}"#;
        assert!(parse_profile_bytes(ok.as_bytes()).is_ok());
    }

    /// A profile whose every OS slot carries an agent block, built without the
    /// deserializer (so the parse-time rule cannot be what refuses it).
    fn profile_with_struct_built_override(os_key: &str) -> Profile {
        let mut carrier = origin_profile(false);
        carrier.agent = origin_profile(true).agent;
        assert!(carrier.agent.is_some());
        let slot = Some(Box::new(PlatformOverride(carrier)));
        let mut po = PlatformOverrides::default();
        match os_key {
            "macos" => po.macos = slot,
            "linux" => po.linux = slot,
            _ => po.windows = slot,
        }
        let mut p = origin_profile(false);
        p.platform_overrides = Some(po);
        p
    }

    /// Defense in depth: `reject_agent_in_base` refuses an override-carried
    /// block on its own, for every slot, naming the slot.
    #[test]
    fn agent_provenance_base_override_refused() {
        for os_key in PROVENANCE_OS_KEYS {
            let base = profile_with_struct_built_override(os_key);
            let e = reject_agent_in_base("b", &base)
                .expect_err("an override-carried agent block in a base is refused")
                .to_string();
            assert!(
                e.contains(&format!("platform_overrides.{os_key}")) && !e.contains("gateway"),
                "{os_key}: {e}"
            );
        }
        // Non-vacuity: a base whose override has no agent block is accepted.
        let mut ok = origin_profile(false);
        ok.platform_overrides = Some(PlatformOverrides {
            windows: Some(Box::new(PlatformOverride(origin_profile(false)))),
            ..PlatformOverrides::default()
        });
        assert!(reject_agent_in_base("b", &ok).is_ok());
    }

    /// R2-B-WR-01: an override without an agent block keeps the user's block.
    #[test]
    fn agent_provenance_override_keeps_user_block() {
        let _seam =
            AclSeamGuard::new("platform-override merge over a temp-dir file; not the trust rule");
        let os_key = crate::platform::current_os_name();
        let dir = tempdir().expect("tmpdir");
        let path = dir.path().join("keep.json");
        std::fs::write(
            &path,
            format!(
                r#"{{"meta":{{"name":"keep"}},"agent":{ORIGIN_AGENT_BLOCK},
                "platform_overrides":{{"{os_key}":{{"filesystem":{{"allow":["/from/override"]}}}}}}}}"#
            ),
        )
        .expect("write");
        let p = load_profile_with_context(path.to_str().expect("utf8"), &run_ctx())
            .expect("an agent profile with a platform override resolves");
        let declared = origin_profile(true).agent;
        assert!(declared.is_some());
        assert_eq!(
            p.agent, declared,
            "the user's agent block survives the override"
        );
        assert!(
            p.filesystem.allow.contains(&"/from/override".to_string()),
            "the override was applied (non-vacuity)"
        );
    }

    /// `apply_platform_overrides` refuses an override-carried block even when
    /// the deserializer was not the constructor.
    #[test]
    fn agent_provenance_programmatic_override_refused() {
        for os_key in PROVENANCE_OS_KEYS {
            let p = profile_with_struct_built_override(os_key);
            let r = apply_platform_overrides(p);
            if os_key == crate::platform::current_os_name() {
                let e = r.expect_err("current-OS override with an agent is refused");
                assert!(
                    e.to_string().contains("agent is not allowed"),
                    "{os_key}: {e}"
                );
            } else {
                // Another OS's slot is never selected, so it is dropped unread.
                assert!(r.expect("other-OS slot is not applied").agent.is_none());
            }
        }
    }

    /// The invariant is a pure function over (final, authored).
    #[test]
    fn agent_provenance_final_invariant() {
        let a = origin_profile(true).agent;
        let mut b = a.clone();
        if let Some(cfg) = b.as_mut() {
            cfg.agent_id = "someone-else".to_string();
        }
        assert!(a.is_some() && b.is_some() && a != b);
        assert!(check_agent_provenance("p", a.as_ref(), a.as_ref()).is_ok());
        assert!(check_agent_provenance("p", None, None).is_ok());
        for (fin, authored) in [(&b, &a), (&a, &None), (&None, &a)] {
            let e = check_agent_provenance("p", fin.as_ref(), authored.as_ref())
                .expect_err("a differing block is refused")
                .to_string();
            assert!(
                e.contains(
                    "the agent block of the resolved profile differs from the block declared in the named file"
                ),
                "{e}"
            );
        }
        // Structural: the file-backed resolver calls it on the final profile.
        let src = include_str!("mod.rs");
        let body = src
            .split_once("pub fn load_profile_with_context(")
            .and_then(|(_, rest)| rest.split_once("\n\x7d\n"))
            .map(|(body, _)| body)
            .expect("load_profile_with_context found");
        assert!(
            body.contains("check_agent_provenance(") && body.contains("authored_agent"),
            "load_profile_with_context must run the provenance invariant"
        );
    }

    // ---- plan 24 discovery: every production site that sets an agent field ----

    fn provenance_collect_rs(dir: &Path, out: &mut Vec<PathBuf>) {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
            .expect("read_dir")
            .map(|e| e.expect("dir entry").path())
            .collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                provenance_collect_rs(&p, out);
            } else if p.extension().is_some_and(|e| e == "rs") {
                out.push(p);
            }
        }
    }

    /// Files that are compiled only under test (declared behind a test gate in
    /// their parent) or are test fixtures; their text is not production.
    fn provenance_is_test_only_file(rel: &str) -> bool {
        let stem = rel.rsplit('/').next().unwrap_or(rel);
        let stem = stem.strip_suffix(".rs").unwrap_or(stem);
        stem.ends_with("_tests")
            || stem == "tests"
            || stem == "test_env"
            || stem == "test_links"
            || rel.split('/').any(|c| c == "tests")
    }

    /// Is this production code line a site that sets or declares an agent
    /// field of the profile family (`Profile`, its raw twin, `ProfileDef`, or
    /// a launch plan that carries the validated block)?
    fn provenance_is_agent_site(t: &str) -> bool {
        let assigns = t
            .match_indices(".agent =")
            .any(|(i, m)| t.as_bytes().get(i + m.len()) != Some(&b'='));
        if assigns
            || t.contains(".agent.take(")
            || t.contains(".agent.replace(")
            || t.contains(".agent.insert(")
            || t.contains(".agent.get_or_insert")
            || t.contains(".agent.as_mut(")
        {
            return true;
        }
        let t = t
            .strip_prefix("pub(crate) ")
            .or_else(|| t.strip_prefix("pub(super) "))
            .or_else(|| t.strip_prefix("pub "))
            .unwrap_or(t);
        let Some(rhs) = t.strip_prefix("agent:") else {
            return false;
        };
        let rhs = rhs.trim().trim_end_matches(',');
        // A shared borrow (`&AgentConfig`, `&ValidatedAgent`) cannot set the
        // field it is read from.
        if rhs.contains('&') {
            return false;
        }
        if rhs.contains("AgentConfig")
            || rhs.contains(".agent")
            || rhs == "None"
            || rhs.starts_with("Some(")
        {
            return true;
        }
        let type_like = rhs.contains('<')
            || rhs.starts_with(|c: char| c.is_ascii_uppercase())
            || rhs.starts_with("crate::")
            || rhs.starts_with("super::")
            || rhs == "bool";
        !type_like
    }

    /// (file, normalized code line, why the site is safe).
    const PROVENANCE_REVIEWED_SITES: &[(&str, &str, &str)] = &[
        (
            "launch_runtime.rs",
            "agent: None,",
            "LaunchPlan default for non-agent runs: carries no block",
        ),
        (
            "launch_runtime.rs",
            "agent: agent_request,",
            "LaunchPlan field: the validated request resolved from the final profile by resolve_run_agent_launch",
        ),
        (
            "policy.rs",
            "agent: self.agent.clone(),",
            "built-in ProfileDef forward into the raw profile; BuiltIn origin is refused by check_agent_block",
        ),
        (
            "policy.rs",
            "pub agent: Option<profile::agent::AgentConfig>,",
            "ProfileDef field declaration (built-in policy.json); forwarded, then refused by origin",
        ),
        (
            "agent_session_files.rs",
            "agent: dir.join(format!(\"{session_id}.agent.json\")),",
            "a PathBuf of the session record file, not an AgentConfig",
        ),
        (
            "profile/mod.rs",
            "pub agent: Option<agent::AgentConfig>,",
            "Profile field declaration",
        ),
        (
            "profile/mod.rs",
            "agent: Option<agent::AgentConfig>,",
            "ProfileDeserialize field declaration",
        ),
        (
            "profile/mod.rs",
            "agent: raw.agent,",
            "ProfileDeserialize -> Profile forward of the field as authored in ONE file",
        ),
        (
            "profile/mod.rs",
            "agent: _,",
            "check_self_contained destructure: the field is the subject of the rule and is ignored by the walk",
        ),
        (
            "profile/mod.rs",
            "let kept_agent = profile.agent.take();",
            "apply_platform_overrides: set the profile's own block aside across the override merge",
        ),
        (
            "profile/mod.rs",
            "merged.agent = kept_agent;",
            "apply_platform_overrides: put the profile's own block back (an override never changes it)",
        ),
        (
            "profile/mod.rs",
            "agent: child.agent,",
            "merge_profiles: child-only; a base block is refused by reject_agent_in_base and the end state is guarded by check_agent_provenance",
        ),
    ];

    /// Scan every production source file; return the sites and the number of
    /// files scanned.
    fn provenance_scan_sites() -> (Vec<(String, String)>, usize) {
        let production = provenance_production_lines();
        let mut sites = Vec::new();
        for (rel, lines) in &production {
            for t in lines {
                if provenance_is_agent_site(t) {
                    sites.push((rel.clone(), t.clone()));
                }
            }
        }
        (sites, production.len())
    }

    /// The one production-region splitter shared by the plan-24 provenance
    /// scan and the plan-35 hook-site / parse-site discovery tests: every
    /// non-test-only `.rs` under `crates/nono-cli/src` as `(relative path,
    /// trimmed code lines)`. A file the scanner cannot split reliably is read
    /// by RAW lines instead (over-claims, the loud direction; never skipped).
    pub(crate) fn provenance_production_lines() -> Vec<(String, Vec<String>)> {
        let src_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        provenance_collect_rs(&src_root, &mut files);
        let mut out = Vec::new();
        for f in files {
            let rel = f
                .strip_prefix(&src_root)
                .expect("under src")
                .to_str()
                .expect("utf8")
                .replace('\\', "/");
            if provenance_is_test_only_file(&rel) {
                continue;
            }
            let text = std::fs::read_to_string(&f).expect("read source");
            let scan = crate::cfg_test_regions::scan_production(&text);
            // A file the scanner cannot split reliably (comment-shaped text
            // inside multi-line string literals is its documented limit) is
            // scanned by RAW lines instead: that over-claims (test code
            // counts), the loud direction, and never skips a file.
            let healthy = scan.unterminated_block_comment.is_none()
                && scan.unclosed_regions.is_empty()
                && scan.leaked_test_attributes().is_empty();
            if !healthy {
                out.push((rel, text.lines().map(|l| l.trim().to_string()).collect()));
                continue;
            }
            if rel == "profile/mod.rs" {
                scan.assert_split_is_correct(&rel);
            }
            out.push((
                rel,
                scan.lines
                    .iter()
                    .map(|(_, code)| code.trim().to_string())
                    .collect(),
            ));
        }
        out
    }

    /// A new line anywhere in the CLI that sets an agent field must be added
    /// to the reviewed list, with a reason, or this fails naming it.
    #[test]
    fn agent_provenance_discovery_every_assignment() {
        let (mut found, _) = provenance_scan_sites();
        found.sort();
        let mut reviewed: Vec<(String, String)> = PROVENANCE_REVIEWED_SITES
            .iter()
            .map(|(f, l, why)| {
                assert!(
                    !why.is_empty(),
                    "{f}: {l}: every reviewed site needs a reason"
                );
                ((*f).to_string(), (*l).to_string())
            })
            .collect();
        reviewed.sort();
        let unreviewed: Vec<_> = found.iter().filter(|s| !reviewed.contains(s)).collect();
        let stale: Vec<_> = reviewed.iter().filter(|s| !found.contains(s)).collect();
        assert!(
            unreviewed.is_empty(),
            "new production site(s) that set an agent field, outside the reviewed set: \
             {unreviewed:?}. Review each against the provenance invariant \
             (check_agent_provenance) and add it to PROVENANCE_REVIEWED_SITES with a reason."
        );
        assert!(
            stale.is_empty(),
            "reviewed site(s) no longer present (the allowlist must track the code): {stale:?}"
        );
    }

    /// The scan cannot pass by finding nothing.
    #[test]
    fn agent_provenance_discovery_non_vacuous() {
        let (found, scanned) = provenance_scan_sites();
        assert!(scanned >= 50, "scanned only {scanned} production files");
        assert!(
            found.len() >= 4,
            "found only {} sites: {found:?}",
            found.len()
        );
        for must in [
            ("profile/mod.rs", "agent: raw.agent,"),
            ("profile/mod.rs", "agent: child.agent,"),
            ("profile/mod.rs", "let kept_agent = profile.agent.take();"),
            ("policy.rs", "agent: self.agent.clone(),"),
        ] {
            assert!(
                found.contains(&(must.0.to_string(), must.1.to_string())),
                "the scan must find {must:?}; found {found:?}"
            );
        }
        // The predicate itself (non-vacuity of the matcher).
        assert!(provenance_is_agent_site("profile.agent = None;"));
        assert!(provenance_is_agent_site("agent: None,"));
        assert!(!provenance_is_agent_site("if profile.agent == None {"));
        assert!(!provenance_is_agent_site("agent: &ValidatedAgent,"));
    }

    /// A user profile extending A, where A extends B and B's override slot
    /// carries an agent block, is refused; the same chain without it resolves.
    /// Plan 35: the named file must not itself declare an agent block (an agent
    /// profile cannot extend anything, refused at parse), so the chain is
    /// walked from a plain main; the agent-main variant is refused outright.
    #[test]
    fn agent_provenance_depth_two() {
        let dir = tempdir().expect("tmpdir");
        let w = |stem: &str, json: String| {
            std::fs::write(dir.path().join(format!("{stem}.json")), json).expect("write")
        };
        let main = dir.path().join("main.json");
        let target = main.to_str().expect("utf8");
        w(
            "main",
            r#"{"meta":{"name":"main"},"extends":"a"}"#.to_string(),
        );
        w("a", r#"{"meta":{"name":"a"},"extends":"b"}"#.to_string());
        w("b", origin_profile_json("b", false));
        let ok = load_profile_with_context(target, &run_ctx()).expect("clean chain resolves");
        assert!(ok.agent.is_none());
        w("b", agent_in_override_json("windows"));
        assert!(load_profile_with_context(target, &run_ctx()).is_err());
        // An agent main that extends anything is refused at parse (plan 35).
        w("b", origin_profile_json("b", false));
        w(
            "main",
            r#"{"meta":{"name":"main"},"extends":"a","agent":ORIGIN}"#
                .replace("ORIGIN", ORIGIN_AGENT_BLOCK),
        );
        let err = load_profile_with_context(target, &run_ctx())
            .expect_err("an agent profile cannot extend")
            .to_string();
        assert!(err.contains("self-contained"), "{err}");
    }

    /// One rule across both file-backed origins and every placement of the
    /// agent field: only the top level of the named file is honoured.
    #[test]
    fn agent_provenance_matrix() {
        let _seam = AclSeamGuard::new(
            "agent field placement matrix over temp-dir files; not the trust rule",
        );
        let block = ORIGIN_AGENT_BLOCK;
        let plain = |n: &str, extends: Option<&str>| -> String {
            match extends {
                Some(e) => format!(r#"{{"meta":{{"name":"{n}"}},"extends":"{e}"}}"#),
                None => format!(r#"{{"meta":{{"name":"{n}"}}}}"#),
            }
        };
        let with_override = |n: &str, extends: Option<&str>, os_key: &str| -> String {
            let ext = extends
                .map(|e| format!(r#""extends":"{e}","#))
                .unwrap_or_default();
            format!(
                r#"{{"meta":{{"name":"{n}"}},{ext}"platform_overrides":{{"{os_key}":{{"agent":{block}}}}}}}"#
            )
        };
        // (row label, files by stem, expected_ok)
        type Row<'a> = (String, Vec<(&'a str, String)>, bool);
        let mut rows: Vec<Row<'_>> = vec![(
            "top-level of the named file".into(),
            vec![("main", origin_profile_json("main", true))],
            true,
        )];
        rows.push((
            "top-level of a base".into(),
            vec![
                ("main", plain("main", Some("base"))),
                ("base", origin_profile_json("base", true)),
            ],
            false,
        ));
        for os_key in PROVENANCE_OS_KEYS {
            rows.push((
                format!("base platform_overrides.{os_key}"),
                vec![
                    ("main", plain("main", Some("base"))),
                    ("base", with_override("base", None, os_key)),
                ],
                false,
            ));
            rows.push((
                format!("named file platform_overrides.{os_key}"),
                vec![("main", with_override("main", None, os_key))],
                false,
            ));
            rows.push((
                format!("depth-2 base platform_overrides.{os_key}"),
                vec![
                    ("main", plain("main", Some("mid"))),
                    ("mid", plain("mid", Some("deep"))),
                    ("deep", with_override("deep", None, os_key)),
                ],
                false,
            ));
        }
        crate::test_links::with_pack_env(|root| {
            let user_dir = user_profile_dir().expect("user profile dir");
            for (label, files, expected_ok) in &rows {
                for origin in [ProfileOrigin::UserProfileDir, ProfileOrigin::ExplicitFile] {
                    let dir = match origin {
                        ProfileOrigin::UserProfileDir => user_dir.clone(),
                        _ => root.join("explicit"),
                    };
                    let _ = std::fs::remove_dir_all(&dir);
                    std::fs::create_dir_all(&dir).expect("mkdir");
                    for (stem, json) in files {
                        std::fs::write(dir.join(format!("{stem}.json")), json).expect("write");
                    }
                    let target = match origin {
                        ProfileOrigin::UserProfileDir => "main".to_string(),
                        _ => dir.join("main.json").to_str().expect("utf8").to_string(),
                    };
                    let got = load_profile_with_context(&target, &run_ctx());
                    match (expected_ok, got) {
                        (true, Ok(p)) => assert_eq!(
                            p.agent,
                            origin_profile(true).agent,
                            "{label} / {origin:?}: the declared block is delivered unchanged"
                        ),
                        (true, Err(e)) => panic!("{label} / {origin:?}: expected accept, got {e}"),
                        (false, Ok(_)) => {
                            panic!("{label} / {origin:?}: expected refusal, was accepted")
                        }
                        (false, Err(_)) => {}
                    }
                }
            }
        });
    }

    #[test]
    fn test_load_nonexistent_profile() {
        let result = load_profile("nonexistent-profile-12345");
        assert!(matches!(result, Err(NonoError::ProfileNotFound(_))));
    }

    #[test]
    fn test_load_profile_from_file_path() {
        let dir = tempdir().expect("tmpdir");
        let profile_path = dir.path().join("custom.json");
        std::fs::write(
            &profile_path,
            r#"{
                "meta": { "name": "custom-test" },
                "security": { "groups": ["node_runtime"] },
                "network": { "block": true }
            }"#,
        )
        .expect("write profile");

        let profile =
            load_profile(profile_path.to_str().expect("valid utf8")).expect("load from path");
        assert_eq!(profile.meta.name, "custom-test");
        assert!(profile.network.block);
        // implicit default profile groups should be merged in
        assert!(profile
            .security
            .groups
            .contains(&"deny_credentials".to_string()));
        assert!(profile
            .security
            .groups
            .contains(&"node_runtime".to_string()));
    }

    #[test]
    fn test_load_profile_from_nonexistent_path() {
        let result = load_profile("/tmp/does-not-exist-nono-test.json");
        assert!(result.is_err());
    }

    #[test]
    fn test_list_profiles() {
        let _guard = match crate::test_env::ENV_LOCK.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let dir = tempdir().expect("tmpdir");
        let canonical = dir.path().canonicalize().expect("canonicalize tmpdir");
        let canonical_str = canonical.to_str().expect("tmpdir is valid UTF-8");
        let _env = crate::test_env::EnvVarGuard::set_all(&[("XDG_CONFIG_HOME", canonical_str)]);

        let profiles = list_profiles();
        assert!(profiles.contains(&"claude-code".to_string()));
        assert!(profiles.contains(&"codex".to_string()));
        assert!(profiles.contains(&"openclaw".to_string()));
        assert!(profiles.contains(&"swival".to_string()));
        // These profiles were removed from built-ins; they ship via registry packs:
        //   claude-code / claude → always-further/claude   (removed v0.43.0)
        //   codex               → always-further/codex    (removed v0.43.0)
        //   opencode            → always-further/opencode (removed)
        assert!(!profiles.contains(&"opencode".to_string()));
    }

    #[test]
    fn test_env_credentials_config_parsing() {
        let json_str = r#"{
            "meta": { "name": "test-profile" },
            "env_credentials": {
                "openai_api_key": "OPENAI_API_KEY",
                "anthropic_api_key": "ANTHROPIC_API_KEY"
            }
        }"#;

        let profile: Profile = serde_json::from_str(json_str).expect("Failed to parse profile");
        assert_eq!(profile.env_credentials.mappings.len(), 2);
        assert_eq!(
            profile.env_credentials.mappings.get("openai_api_key"),
            Some(&"OPENAI_API_KEY".to_string())
        );
        assert_eq!(
            profile.env_credentials.mappings.get("anthropic_api_key"),
            Some(&"ANTHROPIC_API_KEY".to_string())
        );
    }

    // ============================================================================
    // EnvironmentConfig — ported from upstream v0.37.0 `1b412a7`
    // (Plan 34-08a Task 3, D-20 manual replay)
    // ============================================================================

    #[test]
    fn test_environment_config_default() {
        let json_str = r#"{
            "meta": { "name": "test-profile" }
        }"#;

        let profile: Profile = serde_json::from_str(json_str).expect("Failed to parse profile");
        assert!(profile.environment.is_none());
    }

    #[test]
    fn test_environment_config_with_allow_vars() {
        let json_str = r#"{
            "meta": { "name": "test-profile" },
            "environment": {
                "allow_vars": ["PATH", "HOME", "AWS_*"]
            }
        }"#;

        let profile: Profile = serde_json::from_str(json_str).expect("Failed to parse profile");
        assert_eq!(
            profile
                .environment
                .as_ref()
                .expect("environment")
                .allow_vars,
            vec!["PATH", "HOME", "AWS_*"]
        );
    }

    #[test]
    fn test_environment_config_deny_unknown_fields() {
        let json_str = r#"{
            "meta": { "name": "test-profile" },
            "environment": {
                "allow_vars": ["PATH"],
                "unknown_field": true
            }
        }"#;

        let result = serde_json::from_str::<Profile>(json_str);
        assert!(result.is_err());
    }

    #[test]
    fn test_environment_config_empty_allow_vars() {
        let json_str = r#"{
            "meta": { "name": "test-profile" },
            "environment": {
                "allow_vars": []
            }
        }"#;

        let profile: Profile = serde_json::from_str(json_str).expect("Failed to parse profile");
        let env_config = profile
            .environment
            .as_ref()
            .expect("environment should be Some");
        assert!(env_config.allow_vars.is_empty());
    }

    // ============================================================================
    // deny_vars — ported from upstream v0.52.0 `3657c935`
    // (Plan 34-08a Task 4, D-20 manual-replay-by-escalation)
    // ============================================================================

    #[test]
    fn test_environment_config_with_deny_vars() {
        let json_str = r#"{
            "meta": { "name": "test-profile" },
            "environment": {
                "deny_vars": ["GH_TOKEN", "GITHUB_*", "ANTHROPIC_API_KEY"]
            }
        }"#;

        let profile: Profile = serde_json::from_str(json_str).expect("Failed to parse profile");
        let env_config = profile
            .environment
            .as_ref()
            .expect("environment should be Some");
        assert_eq!(
            env_config.deny_vars,
            vec!["GH_TOKEN", "GITHUB_*", "ANTHROPIC_API_KEY"]
        );
        assert!(env_config.allow_vars.is_empty());
    }

    #[test]
    fn test_environment_config_allow_and_deny_vars_together() {
        let json_str = r#"{
            "meta": { "name": "test-profile" },
            "environment": {
                "allow_vars": ["PATH", "HOME", "AWS_*"],
                "deny_vars": ["AWS_SECRET_ACCESS_KEY"]
            }
        }"#;

        let profile: Profile = serde_json::from_str(json_str).expect("Failed to parse profile");
        let env_config = profile
            .environment
            .as_ref()
            .expect("environment should be Some");
        assert_eq!(env_config.allow_vars, vec!["PATH", "HOME", "AWS_*"]);
        assert_eq!(env_config.deny_vars, vec!["AWS_SECRET_ACCESS_KEY"]);
    }

    #[test]
    fn test_environment_config_deny_vars_merge() {
        let base = Profile {
            environment: Some(EnvironmentConfig {
                allow_vars: vec![],
                deny_vars: vec!["GH_TOKEN".into()],
                set_vars: Default::default(),
            }),
            ..Default::default()
        };
        let child = Profile {
            environment: Some(EnvironmentConfig {
                allow_vars: vec![],
                deny_vars: vec!["ANTHROPIC_API_KEY".into()],
                set_vars: Default::default(),
            }),
            ..Default::default()
        };
        let merged = merge_profiles(base, child);
        let env_config = merged
            .environment
            .expect("merged environment should be Some");
        assert_eq!(env_config.deny_vars, vec!["GH_TOKEN", "ANTHROPIC_API_KEY"]);
    }

    #[test]
    fn test_environment_config_deny_vars_merge_deduplicates() {
        let base = Profile {
            environment: Some(EnvironmentConfig {
                allow_vars: vec![],
                deny_vars: vec!["GH_TOKEN".into(), "ANTHROPIC_API_KEY".into()],
                set_vars: Default::default(),
            }),
            ..Default::default()
        };
        let child = Profile {
            environment: Some(EnvironmentConfig {
                allow_vars: vec![],
                deny_vars: vec!["ANTHROPIC_API_KEY".into()],
                set_vars: Default::default(),
            }),
            ..Default::default()
        };
        let merged = merge_profiles(base, child);
        let env_config = merged
            .environment
            .expect("merged environment should be Some");
        assert_eq!(env_config.deny_vars, vec!["GH_TOKEN", "ANTHROPIC_API_KEY"]);
    }

    #[test]
    fn test_validate_env_credentials_accepts_apple_password_uri() {
        let json_str = r#"{
            "meta": { "name": "test-profile" },
            "env_credentials": {
                "apple-password://github.com/alice@example.com": "GITHUB_PASSWORD"
            }
        }"#;

        let profile: Profile = serde_json::from_str(json_str).expect("Failed to parse profile");
        assert!(validate_env_credential_keys(&profile).is_ok());
    }

    #[test]
    fn test_validate_env_credentials_rejects_invalid_apple_password_uri() {
        let json_str = r#"{
            "meta": { "name": "test-profile" },
            "env_credentials": {
                "apple-password://github.com": "GITHUB_PASSWORD"
            }
        }"#;

        let profile: Profile = serde_json::from_str(json_str).expect("Failed to parse profile");
        let err = validate_env_credential_keys(&profile).expect_err("should reject");
        assert!(err.to_string().contains("Apple Passwords URI"));
    }

    #[test]
    fn test_secrets_alias_backward_compat() {
        // "secrets" should still work as an alias for "env_credentials"
        let json_str = r#"{
            "meta": { "name": "test-profile" },
            "secrets": {
                "openai_api_key": "OPENAI_API_KEY"
            }
        }"#;

        let profile: Profile = serde_json::from_str(json_str).expect("Failed to parse profile");
        assert_eq!(profile.env_credentials.mappings.len(), 1);
        assert_eq!(
            profile.env_credentials.mappings.get("openai_api_key"),
            Some(&"OPENAI_API_KEY".to_string())
        );
    }

    #[test]
    fn test_empty_env_credentials_config() {
        let json_str = r#"{ "meta": { "name": "test-profile" } }"#;

        let profile: Profile = serde_json::from_str(json_str).expect("Failed to parse profile");
        assert!(profile.env_credentials.mappings.is_empty());
    }

    #[test]
    fn test_merge_implicit_default_groups_into_user_profile() {
        let mut profile = Profile {
            security: SecurityConfig {
                groups: vec!["node_runtime".to_string()],
                ..Default::default()
            },
            ..Default::default()
        };

        merge_implicit_default_groups(&mut profile).expect("merge should succeed");

        // Should contain base groups
        assert!(
            profile
                .security
                .groups
                .contains(&"deny_credentials".to_string()),
            "Expected base group 'deny_credentials'"
        );
        assert!(
            profile
                .security
                .groups
                .contains(&"system_read_macos".to_string())
                || profile
                    .security
                    .groups
                    .contains(&"system_read_linux_core".to_string())
                || profile
                    .security
                    .groups
                    .contains(&"system_read_windows".to_string()),
            "Expected platform system_read group"
        );

        // Should still contain the profile's own group
        assert!(
            profile
                .security
                .groups
                .contains(&"node_runtime".to_string()),
            "Expected profile group 'node_runtime'"
        );

        // No duplicates
        let unique: std::collections::HashSet<_> = profile.security.groups.iter().collect();
        assert_eq!(
            unique.len(),
            profile.security.groups.len(),
            "Groups should have no duplicates"
        );
    }

    #[test]
    fn test_merge_implicit_default_groups_respects_policy_exclude_groups() {
        let mut profile = Profile {
            security: SecurityConfig {
                groups: vec!["node_runtime".to_string()],
                ..Default::default()
            },
            policy: PolicyPatchConfig {
                exclude_groups: vec!["dangerous_commands".to_string()],
                ..Default::default()
            },
            ..Default::default()
        };

        merge_implicit_default_groups(&mut profile).expect("merge should succeed");

        assert!(
            !profile
                .security
                .groups
                .contains(&"dangerous_commands".to_string()),
            "excluded group 'dangerous_commands' should be removed"
        );
    }

    #[test]
    fn test_load_profile_extends_default_respects_excluded_groups() {
        let dir = tempdir().expect("tmpdir");
        let profile_path = dir.path().join("no-dangerous-commands.json");
        std::fs::write(
            &profile_path,
            r#"{
                "meta": { "name": "no-dangerous-commands", "version": "1.0.0" },
                "extends": "default",
                "policy": {
                    "exclude_groups": [
                        "dangerous_commands",
                        "dangerous_commands_linux",
                        "dangerous_commands_macos"
                    ]
                },
                "workdir": { "access": "readwrite" }
            }"#,
        )
        .expect("write profile");

        let profile = load_profile_from_path(&profile_path).expect("load profile");

        assert!(
            !profile
                .security
                .groups
                .contains(&"dangerous_commands".to_string()),
            "excluded dangerous_commands should not be present in finalized groups"
        );
        assert!(
            !profile
                .security
                .groups
                .contains(&"dangerous_commands_macos".to_string()),
            "excluded dangerous_commands_macos should not be present in finalized groups"
        );
    }

    #[test]
    fn test_workdir_config_readwrite() {
        let json_str = r#"{
            "meta": { "name": "test-profile" },
            "workdir": { "access": "readwrite" }
        }"#;

        let profile: Profile = serde_json::from_str(json_str).expect("Failed to parse profile");
        assert_eq!(profile.workdir.access, WorkdirAccess::ReadWrite);
    }

    #[test]
    fn test_workdir_config_read() {
        let json_str = r#"{
            "meta": { "name": "test-profile" },
            "workdir": { "access": "read" }
        }"#;

        let profile: Profile = serde_json::from_str(json_str).expect("Failed to parse profile");
        assert_eq!(profile.workdir.access, WorkdirAccess::Read);
    }

    #[test]
    fn test_workdir_config_none() {
        let json_str = r#"{
            "meta": { "name": "test-profile" },
            "workdir": { "access": "none" }
        }"#;

        let profile: Profile = serde_json::from_str(json_str).expect("Failed to parse profile");
        assert_eq!(profile.workdir.access, WorkdirAccess::None);
    }

    #[test]
    fn test_workdir_config_default() {
        let json_str = r#"{ "meta": { "name": "test-profile" } }"#;

        let profile: Profile = serde_json::from_str(json_str).expect("Failed to parse profile");
        assert_eq!(profile.workdir.access, WorkdirAccess::None);
    }

    // ============================================================================
    // is_http_token_char tests (RFC 7230)
    // ============================================================================

    #[test]
    fn test_http_token_char_alphanumeric() {
        assert!(is_http_token_char('a'));
        assert!(is_http_token_char('Z'));
        assert!(is_http_token_char('0'));
        assert!(is_http_token_char('9'));
    }

    #[test]
    fn test_http_token_char_special_chars() {
        // RFC 7230 tchar: !#$%&'*+-.^_`|~
        for c in "!#$%&'*+-.^_`|~".chars() {
            assert!(is_http_token_char(c), "Expected '{}' to be valid tchar", c);
        }
    }

    #[test]
    fn test_http_token_char_rejects_invalid() {
        // Control chars, space, colon, parentheses should be rejected
        assert!(!is_http_token_char(' '));
        assert!(!is_http_token_char(':'));
        assert!(!is_http_token_char('('));
        assert!(!is_http_token_char(')'));
        assert!(!is_http_token_char('\r'));
        assert!(!is_http_token_char('\n'));
    }

    // ============================================================================
    // Custom credential validation integration tests
    //
    // These test the full validation chain including:
    // - inject_header (RFC 7230 token validation)
    // - credential_format (CRLF injection prevention)
    // - credential_key (alphanumeric + underscore)
    // - upstream URL (HTTPS required, HTTP only for loopback)
    // ============================================================================

    fn header_cred_builder() -> CustomCredentialDef {
        CustomCredentialDef {
            rate_limit: None,
            spiffe: None,
            capture: None,
            upstream: "https://api.example.com".to_string(),
            credential_key: Some("api_key".to_string()),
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
        }
    }

    #[test]
    fn test_validate_custom_credential_valid() {
        let cred = header_cred_builder();
        assert!(validate_custom_credential("test", &cred).is_ok());
    }

    // ============================================================================
    // NET-02 (Phase 113) — spiffe mutual-exclusion / at-least-one validation
    // ============================================================================

    fn spiffe_cred_builder() -> CustomCredentialDef {
        let mut cred = header_cred_builder();
        cred.credential_key = None;
        cred.spiffe = Some(nono_proxy::config::SpiffeAuthConfig::Jwt {
            workload_api_socket: "/run/spire/sockets/agent.sock".to_string(),
            audience: vec!["inventory.internal.example".to_string()],
            inject_header: "Authorization".to_string(),
            credential_format: Some("Bearer {}".to_string()),
            svid_hint: None,
        });
        cred
    }

    #[test]
    fn test_validate_custom_credential_spiffe() {
        let cred = spiffe_cred_builder();
        assert!(validate_custom_credential("test", &cred).is_ok());
    }

    #[test]
    fn test_validate_custom_credential_spiffe_with_credential_key_rejected() {
        let mut cred = spiffe_cred_builder();
        cred.credential_key = Some("api_key".to_string());
        let result = validate_custom_credential("test", &cred);
        let err = result.expect_err("spiffe + credential_key should be rejected");
        assert!(err.to_string().contains("mutually exclusive"));
    }

    #[test]
    fn test_validate_custom_credential_spiffe_with_aws_auth_rejected() {
        let mut cred = spiffe_cred_builder();
        cred.aws_auth = Some(nono_proxy::config::AwsAuthConfig::default());
        let result = validate_custom_credential("test", &cred);
        // D-13 (Phase 115): aws_auth is now rejected unconditionally before
        // the spiffe/aws_auth mutual-exclusion check is ever reached — the
        // fixture still exercises "both spiffe and aws_auth set", but the
        // rejection fires for the D-13 reason (SigV4 unimplemented), not the
        // old mutual-exclusion message.
        let err = result.expect_err("spiffe + aws_auth should be rejected");
        assert!(
            err.to_string().contains("aws_auth"),
            "error must name aws_auth: {err}"
        );
    }

    #[test]
    fn custom_credential_aws_auth_rejected_unconditionally() {
        // D-13 (Phase 115, DRAIN-04): AWS SigV4 signing is not yet
        // implemented in this fork (reverse.rs's aws_route branch
        // unconditionally 501s at request time). Reject any aws_auth-bearing
        // credential at config-validation time instead of accepting it and
        // discovering the 501 later — fail-secure means reject at load, not
        // degrade at request. `credential_key` is deliberately ALSO set here
        // (header_cred_builder's default) to prove the rejection fires
        // regardless of what else is set, not just as a mutual-exclusion
        // side effect.
        let mut cred = header_cred_builder();
        assert!(cred.credential_key.is_some());
        cred.aws_auth = Some(nono_proxy::config::AwsAuthConfig {
            profile: Some("my-profile".to_string()),
            region: Some("us-east-1".to_string()),
            service: Some("execute-api".to_string()),
        });
        let err = validate_custom_credential("test", &cred)
            .expect_err("aws_auth-bearing credential must be rejected unconditionally");
        let msg = err.to_string();
        assert!(msg.contains("aws_auth"), "error must name aws_auth: {msg}");
        assert!(
            msg.to_lowercase().contains("sigv4") || msg.to_lowercase().contains("not yet"),
            "error must name SigV4 as unimplemented: {msg}"
        );
    }

    #[test]
    fn test_validate_custom_credential_none_of_credential_key_auth_aws_auth_spiffe_rejected() {
        let mut cred = spiffe_cred_builder();
        cred.spiffe = None;
        let result = validate_custom_credential("test", &cred);
        let err = result.expect_err("no auth mechanism set should be rejected");
        assert!(err.to_string().contains("credential_key"));
        assert!(err.to_string().contains("spiffe"));
    }

    #[test]
    fn test_validate_custom_credential_spiffe_empty_inject_header_rejected() {
        let mut cred = spiffe_cred_builder();
        cred.spiffe = Some(nono_proxy::config::SpiffeAuthConfig::Jwt {
            workload_api_socket: "/run/spire/sockets/agent.sock".to_string(),
            audience: vec!["inventory.internal.example".to_string()],
            inject_header: "".to_string(),
            credential_format: None,
            svid_hint: None,
        });
        let result = validate_custom_credential("test", &cred);
        let err = result.expect_err("empty spiffe inject_header should be rejected");
        assert!(err.to_string().contains("cannot be empty"));
    }

    // ============================================================================
    // SEC-02 (Phase 114) — capture composes with, does not join, the
    // request-direction mutual-exclusion group
    // ============================================================================

    #[test]
    fn test_custom_credential_capture_only_is_valid() {
        // A CustomCredentialDef with ONLY `capture` set (all four
        // request-direction auth fields None) must validate successfully —
        // capture is response-direction and is the primary use case: a bare
        // token-endpoint route with no other auth mechanism.
        let mut cred = header_cred_builder();
        cred.credential_key = None;
        cred.auth = None;
        cred.aws_auth = None;
        cred.spiffe = None;
        cred.capture = Some(nono_proxy::config::CaptureConfig {
            response_fields: vec![nono_proxy::config::CaptureResponseField {
                path: "access_token".to_string(),
                kind: nono_proxy::config::CaptureResponseFieldKind::Opaque,
            }],
            request_nonce_fields: vec![],
            max_response_bytes: None,
        });
        assert!(validate_custom_credential("test", &cred).is_ok());
    }

    #[test]
    fn test_custom_credential_none_of_credential_key_auth_aws_auth_spiffe_capture_rejected() {
        let mut cred = spiffe_cred_builder();
        cred.spiffe = None;
        cred.capture = None;
        let result = validate_custom_credential("test", &cred);
        let err = result.expect_err("no auth mechanism (incl. capture) set should be rejected");
        assert!(err.to_string().contains("capture"));
    }

    #[test]
    fn test_custom_credential_invalid_capture_field_path_rejected() {
        let mut cred = header_cred_builder();
        cred.capture = Some(nono_proxy::config::CaptureConfig {
            response_fields: vec![nono_proxy::config::CaptureResponseField {
                path: ".access_token".to_string(),
                kind: nono_proxy::config::CaptureResponseFieldKind::Opaque,
            }],
            request_nonce_fields: vec![],
            max_response_bytes: None,
        });
        let result = validate_custom_credential("test", &cred);
        let err = result.expect_err("leading-dot capture field path should be rejected");
        assert!(err.to_string().contains("invalid capture field path"));
    }

    #[test]
    fn test_custom_credential_capture_composes_with_credential_key() {
        // capture must NOT be added to any mutual-exclusion arm: a route may
        // declare both credential_key and capture together.
        let mut cred = header_cred_builder();
        cred.capture = Some(nono_proxy::config::CaptureConfig {
            response_fields: vec![nono_proxy::config::CaptureResponseField {
                path: "access_token".to_string(),
                kind: nono_proxy::config::CaptureResponseFieldKind::Opaque,
            }],
            request_nonce_fields: vec![],
            max_response_bytes: None,
        });
        assert!(cred.credential_key.is_some());
        assert!(validate_custom_credential("test", &cred).is_ok());
    }

    #[test]
    fn test_validate_oauth2_auth_client_assertion_valid() {
        let mut cred = header_cred_builder();
        cred.credential_key = None;
        cred.auth = Some(OAuth2Config {
            token_url: "https://auth.example.com/oauth/token".to_string(),
            client_id: String::new(),
            client_secret: String::new(),
            scope: String::new(),
            client_assertion: Some(nono_proxy::config::ClientAssertionConfig::SpiffeJwt {
                workload_api_socket: "/run/spire/sockets/agent.sock".to_string(),
                audience: vec!["auth.example.com".to_string()],
                svid_hint: None,
            }),
            extra_params: std::collections::HashMap::new(),
        });
        assert!(validate_custom_credential("test", &cred).is_ok());
    }

    #[test]
    fn test_validate_oauth2_auth_neither_client_assertion_nor_client_id_secret_rejected() {
        let mut cred = header_cred_builder();
        cred.credential_key = None;
        cred.auth = Some(OAuth2Config {
            token_url: "https://auth.example.com/oauth/token".to_string(),
            client_id: String::new(),
            client_secret: String::new(),
            scope: String::new(),
            client_assertion: None,
            extra_params: std::collections::HashMap::new(),
        });
        let result = validate_custom_credential("test", &cred);
        // D-14 (Phase 115): client_assertion.is_none() is now rejected
        // unconditionally, before client_id emptiness is ever inspected —
        // this fixture (no client_assertion, empty client_id) is still
        // correctly rejected, just for the D-14 reason (no route-wiring for
        // plain client_credentials), not the old client_id-emptiness reason.
        let err = result.expect_err("no client_assertion should be rejected (D-14)");
        assert!(
            err.to_string().contains("client_assertion"),
            "must reject via D-14 (no route-wiring for plain client_credentials): {err}"
        );
    }

    #[test]
    fn test_validate_custom_credential_http_loopback_allowed() {
        let mut cred = header_cred_builder();
        cred.upstream = "http://127.0.0.1:8080/api".to_string();
        cred.credential_key = Some("local_key".to_string());
        assert!(validate_custom_credential("local", &cred).is_ok());
    }

    #[test]
    fn test_validate_custom_credential_http_remote_rejected() {
        let mut cred = header_cred_builder();
        cred.upstream = "http://api.example.com".to_string();
        let result = validate_custom_credential("test", &cred);
        let err = result.expect_err("HTTP to remote should be rejected");
        assert!(err.to_string().contains("HTTPS"));
    }

    #[test]
    fn test_validate_custom_credential_invalid_header_rejected() {
        let mut cred = header_cred_builder();
        cred.inject_header = Some("X-Header\r\nEvil: injected".to_string());
        let result = validate_custom_credential("test", &cred);
        let err = result.expect_err("CRLF in header should be rejected");
        assert!(err.to_string().contains("invalid characters"));
    }

    #[test]
    fn test_validate_custom_credential_invalid_format_rejected() {
        let mut cred = header_cred_builder();
        cred.credential_format = Some("Bearer {}\r\nEvil: header".to_string());
        let result = validate_custom_credential("test", &cred);
        let err = result.expect_err("CRLF in format should be rejected");
        assert!(err.to_string().contains("CRLF"));
    }

    #[test]
    fn test_validate_custom_credential_invalid_key_rejected() {
        let mut cred = header_cred_builder();
        cred.credential_key = Some("api-key".to_string()); // hyphens not allowed
        let result = validate_custom_credential("test", &cred);
        let err = result.expect_err("hyphen in key should be rejected");
        assert!(err.to_string().contains("alphanumeric"));
    }

    #[test]
    fn test_validate_custom_credential_empty_header_rejected() {
        let mut cred = header_cred_builder();
        cred.inject_header = Some("".to_string());
        let result = validate_custom_credential("test", &cred);
        let err = result.expect_err("empty header should be rejected");
        assert!(err.to_string().contains("cannot be empty"));
    }

    #[test]
    fn test_validate_custom_credential_header_with_space_rejected() {
        let mut cred = header_cred_builder();
        cred.inject_header = Some("X Header".to_string());
        let result = validate_custom_credential("test", &cred);
        let err = result.expect_err("space in header should be rejected");
        assert!(err.to_string().contains("invalid characters"));
    }

    #[test]
    fn test_validate_custom_credential_header_with_colon_rejected() {
        let mut cred = header_cred_builder();
        cred.inject_header = Some("X-Header:".to_string());
        let result = validate_custom_credential("test", &cred);
        let err = result.expect_err("colon in header should be rejected");
        assert!(err.to_string().contains("invalid characters"));
    }

    #[test]
    fn test_validate_custom_credential_valid_special_header_chars() {
        let mut cred = header_cred_builder();
        cred.inject_header = Some("X-Header!".to_string()); // ! is valid tchar
        assert!(validate_custom_credential("test", &cred).is_ok());
    }

    #[test]
    fn test_validate_custom_credential_format_with_cr_rejected() {
        let mut cred = header_cred_builder();
        cred.credential_format = Some("Bearer {}\rEvil: header".to_string());
        let result = validate_custom_credential("test", &cred);
        let err = result.expect_err("CR in format should be rejected");
        assert!(err.to_string().contains("CRLF"));
    }

    #[test]
    fn test_validate_custom_credential_format_with_lf_rejected() {
        let mut cred = header_cred_builder();
        cred.credential_format = Some("Bearer {}\nEvil: header".to_string());
        let result = validate_custom_credential("test", &cred);
        let err = result.expect_err("LF in format should be rejected");
        assert!(err.to_string().contains("CRLF"));
    }

    #[test]
    fn test_validate_custom_credential_various_valid_formats() {
        for format in ["Bearer {}", "Token {}", "{}", "Basic {}", "ApiKey={}"] {
            let mut cred = header_cred_builder();
            cred.credential_format = Some(format.to_string());
            assert!(
                validate_custom_credential("test", &cred).is_ok(),
                "Expected format '{}' to be valid",
                format
            );
        }
    }

    #[test]
    fn test_validate_custom_credential_http_localhost_allowed() {
        let mut cred = header_cred_builder();
        cred.upstream = "http://localhost:3000/api".to_string();
        cred.credential_key = Some("local_key".to_string());
        assert!(validate_custom_credential("local", &cred).is_ok());
    }

    #[test]
    fn test_validate_custom_credential_http_ipv6_loopback_allowed() {
        let mut cred = header_cred_builder();
        cred.upstream = "http://[::1]:8080/api".to_string();
        cred.credential_key = Some("local_key".to_string());
        assert!(validate_custom_credential("local", &cred).is_ok());
    }

    #[test]
    fn test_validate_custom_credential_http_0_0_0_0_rejected() {
        // OAUTH-02 security tightening (ports upstream 0c990116):
        // unspecified addresses (0.0.0.0, ::) are REJECTED for http://
        // upstreams — only explicit loopback (127.0.0.0/8, ::1) is allowed.
        let mut cred = header_cred_builder();
        cred.upstream = "http://0.0.0.0:3000/api".to_string();
        cred.credential_key = Some("local_key".to_string());
        let result = validate_custom_credential("local", &cred);
        let err = result.expect_err("HTTP to 0.0.0.0 should be rejected");
        assert!(err.to_string().contains("loopback"));
    }

    #[test]
    fn test_validate_custom_credential_http_ipv6_unspecified_rejected() {
        // OAUTH-02: IPv6 unspecified (::) also rejected.
        let mut cred = header_cred_builder();
        cred.upstream = "http://[::]:3000/api".to_string();
        cred.credential_key = Some("local_key".to_string());
        let result = validate_custom_credential("local", &cred);
        let err = result.expect_err("HTTP to :: should be rejected");
        assert!(err.to_string().contains("loopback"));
    }

    // ============================================================================
    // Injection Mode Validation Tests
    // ============================================================================

    #[test]
    fn test_validate_url_path_mode_valid() {
        let cred = CustomCredentialDef {
            rate_limit: None,
            spiffe: None,
            capture: None,
            upstream: "https://api.telegram.org".to_string(),
            credential_key: Some("telegram_token".to_string()),
            auth: None,
            inject_mode: Some(InjectMode::UrlPath),
            inject_header: Some("Authorization".to_string()),
            credential_format: Some("Bearer {}".to_string()),
            path_pattern: Some("/bot{}/".to_string()),
            path_replacement: None,
            query_param_name: None,
            env_var: None,
            endpoint_rules: vec![],
            tls_ca: None,
            aws_auth: None,
        };
        assert!(validate_custom_credential("telegram", &cred).is_ok());
    }

    #[test]
    fn test_validate_url_path_mode_missing_pattern() {
        let cred = CustomCredentialDef {
            rate_limit: None,
            spiffe: None,
            capture: None,
            upstream: "https://api.telegram.org".to_string(),
            credential_key: Some("telegram_token".to_string()),
            auth: None,
            inject_mode: Some(InjectMode::UrlPath),
            inject_header: Some("Authorization".to_string()),
            credential_format: Some("Bearer {}".to_string()),
            path_pattern: None, // Missing required field
            path_replacement: None,
            query_param_name: None,
            env_var: None,
            endpoint_rules: vec![],
            tls_ca: None,
            aws_auth: None,
        };
        let result = validate_custom_credential("telegram", &cred);
        let err = result.expect_err("missing path_pattern should be rejected");
        assert!(err.to_string().contains("path_pattern is required"));
    }

    #[test]
    fn test_validate_url_path_mode_pattern_without_placeholder() {
        let cred = CustomCredentialDef {
            rate_limit: None,
            spiffe: None,
            capture: None,
            upstream: "https://api.telegram.org".to_string(),
            credential_key: Some("telegram_token".to_string()),
            auth: None,
            inject_mode: Some(InjectMode::UrlPath),
            inject_header: Some("Authorization".to_string()),
            credential_format: Some("Bearer {}".to_string()),
            path_pattern: Some("/bot/token/".to_string()), // No {} placeholder
            path_replacement: None,
            query_param_name: None,
            env_var: None,
            endpoint_rules: vec![],
            tls_ca: None,
            aws_auth: None,
        };
        let result = validate_custom_credential("telegram", &cred);
        let err = result.expect_err("pattern without {} should be rejected");
        assert!(err.to_string().contains("{}"));
    }

    #[test]
    fn test_validate_url_path_mode_with_replacement() {
        let cred = CustomCredentialDef {
            rate_limit: None,
            spiffe: None,
            capture: None,
            upstream: "https://api.telegram.org".to_string(),
            credential_key: Some("telegram_token".to_string()),
            auth: None,
            inject_mode: Some(InjectMode::UrlPath),
            inject_header: Some("Authorization".to_string()),
            credential_format: Some("Bearer {}".to_string()),
            path_pattern: Some("/bot{}/".to_string()),
            path_replacement: Some("/v2/bot{}/".to_string()),
            query_param_name: None,
            env_var: None,
            endpoint_rules: vec![],
            tls_ca: None,
            aws_auth: None,
        };
        assert!(validate_custom_credential("telegram", &cred).is_ok());
    }

    #[test]
    fn test_validate_url_path_mode_replacement_without_placeholder() {
        let cred = CustomCredentialDef {
            rate_limit: None,
            spiffe: None,
            capture: None,
            upstream: "https://api.telegram.org".to_string(),
            credential_key: Some("telegram_token".to_string()),
            auth: None,
            inject_mode: Some(InjectMode::UrlPath),
            inject_header: Some("Authorization".to_string()),
            credential_format: Some("Bearer {}".to_string()),
            path_pattern: Some("/bot{}/".to_string()),
            path_replacement: Some("/v2/bot/fixed/".to_string()), // No {} placeholder
            query_param_name: None,
            env_var: None,
            endpoint_rules: vec![],
            tls_ca: None,
            aws_auth: None,
        };
        let result = validate_custom_credential("telegram", &cred);
        let err = result.expect_err("replacement without {} should be rejected");
        assert!(err.to_string().contains("{}"));
    }

    #[test]
    fn test_validate_query_param_mode_valid() {
        let cred = CustomCredentialDef {
            rate_limit: None,
            spiffe: None,
            capture: None,
            upstream: "https://maps.googleapis.com".to_string(),
            credential_key: Some("google_maps_key".to_string()),
            auth: None,
            inject_mode: Some(InjectMode::QueryParam),
            inject_header: Some("Authorization".to_string()),
            credential_format: Some("Bearer {}".to_string()),
            path_pattern: None,
            path_replacement: None,
            query_param_name: Some("key".to_string()),
            env_var: None,
            endpoint_rules: vec![],
            tls_ca: None,
            aws_auth: None,
        };
        assert!(validate_custom_credential("google_maps", &cred).is_ok());
    }

    #[test]
    fn test_validate_query_param_mode_missing_param_name() {
        let cred = CustomCredentialDef {
            rate_limit: None,
            spiffe: None,
            capture: None,
            upstream: "https://maps.googleapis.com".to_string(),
            credential_key: Some("google_maps_key".to_string()),
            auth: None,
            inject_mode: Some(InjectMode::QueryParam),
            inject_header: Some("Authorization".to_string()),
            credential_format: Some("Bearer {}".to_string()),
            path_pattern: None,
            path_replacement: None,
            query_param_name: None, // Missing required field
            env_var: None,
            endpoint_rules: vec![],
            tls_ca: None,
            aws_auth: None,
        };
        let result = validate_custom_credential("google_maps", &cred);
        let err = result.expect_err("missing query_param_name should be rejected");
        assert!(err.to_string().contains("query_param_name is required"));
    }

    #[test]
    fn test_validate_query_param_mode_empty_param_name() {
        let cred = CustomCredentialDef {
            rate_limit: None,
            spiffe: None,
            capture: None,
            upstream: "https://maps.googleapis.com".to_string(),
            credential_key: Some("google_maps_key".to_string()),
            auth: None,
            inject_mode: Some(InjectMode::QueryParam),
            inject_header: Some("Authorization".to_string()),
            credential_format: Some("Bearer {}".to_string()),
            path_pattern: None,
            path_replacement: None,
            query_param_name: Some("".to_string()), // Empty
            env_var: None,
            endpoint_rules: vec![],
            tls_ca: None,
            aws_auth: None,
        };
        let result = validate_custom_credential("google_maps", &cred);
        let err = result.expect_err("empty query_param_name should be rejected");
        assert!(err.to_string().contains("cannot be empty"));
    }

    #[test]
    fn test_validate_basic_auth_mode_valid() {
        let cred = CustomCredentialDef {
            rate_limit: None,
            spiffe: None,
            capture: None,
            upstream: "https://api.example.com".to_string(),
            credential_key: Some("example_basic_auth".to_string()),
            auth: None,
            inject_mode: Some(InjectMode::BasicAuth),
            inject_header: Some("Authorization".to_string()),
            credential_format: Some("Bearer {}".to_string()),
            path_pattern: None,
            path_replacement: None,
            query_param_name: None,
            env_var: None,
            endpoint_rules: vec![],
            tls_ca: None,
            aws_auth: None,
        };
        // BasicAuth mode doesn't require additional fields
        // Credential value is expected to be "username:password" format
        assert!(validate_custom_credential("example", &cred).is_ok());
    }

    // ============================================================================
    // env_var validation tests
    // ============================================================================

    #[test]
    fn test_validate_env_var_with_op_uri_requires_env_var() {
        // When credential_key is a URI manager ref, env_var must be set because
        // uppercasing the URI produces a nonsensical env var name.
        let mut cred = header_cred_builder();
        cred.credential_key = Some("op://Development/OpenAI/credential".to_string());
        cred.env_var = None;
        let result = validate_custom_credential("openai", &cred);
        let err = result.expect_err("op:// URI without env_var should be rejected");
        assert!(err.to_string().contains("env_var is required"));
    }

    #[test]
    fn test_validate_env_var_with_op_uri_and_env_var_ok() {
        let mut cred = header_cred_builder();
        cred.credential_key = Some("op://Development/OpenAI/credential".to_string());
        cred.env_var = Some("OPENAI_API_KEY".to_string());
        assert!(validate_custom_credential("openai", &cred).is_ok());
    }

    #[test]
    fn test_validate_env_var_with_apple_password_uri_requires_env_var() {
        let mut cred = header_cred_builder();
        cred.credential_key = Some("apple-password://github.com/alice@example.com".to_string());
        cred.env_var = None;
        let result = validate_custom_credential("github", &cred);
        let err = result.expect_err("apple-password URI without env_var should be rejected");
        assert!(err.to_string().contains("env_var is required"));
    }

    #[test]
    fn test_validate_env_var_with_apple_password_uri_and_env_var_ok() {
        let mut cred = header_cred_builder();
        cred.credential_key = Some("apple-password://github.com/alice@example.com".to_string());
        cred.env_var = Some("GITHUB_PASSWORD".to_string());
        assert!(validate_custom_credential("github", &cred).is_ok());
    }

    #[test]
    fn test_validate_env_var_empty_rejected() {
        let mut cred = header_cred_builder();
        cred.env_var = Some("".to_string());
        let result = validate_custom_credential("test", &cred);
        let err = result.expect_err("empty env_var should be rejected");
        assert!(err.to_string().contains("cannot be empty"));
    }

    #[test]
    fn test_validate_env_var_invalid_chars_rejected() {
        let mut cred = header_cred_builder();
        cred.env_var = Some("OPEN-AI_KEY".to_string()); // hyphens not allowed
        let result = validate_custom_credential("test", &cred);
        let err = result.expect_err("env_var with hyphens should be rejected");
        assert!(err.to_string().contains("alphanumeric"));
    }

    #[test]
    fn test_validate_env_var_optional_for_keyring_keys() {
        // When credential_key is a plain keyring name, env_var is optional
        // (backward compat: falls back to cred_key.to_uppercase())
        let mut cred = header_cred_builder();
        cred.env_var = None;
        assert!(validate_custom_credential("test", &cred).is_ok());
    }

    #[test]
    fn test_validate_env_var_with_keyring_key_ok() {
        // Explicit env_var with a keyring key is allowed (overrides default)
        let mut cred = header_cred_builder();
        cred.env_var = Some("MY_CUSTOM_VAR".to_string());
        assert!(validate_custom_credential("test", &cred).is_ok());
    }

    #[test]
    fn custom_credential_keyring_uri_valid_accepted() {
        let mut cred = header_cred_builder();
        cred.credential_key = Some("keyring://nono/openai_account".to_string());
        cred.env_var = Some("OPENAI_API_KEY".to_string());
        validate_custom_credential("openai", &cred).expect("valid keyring:// URI is accepted");
    }

    #[test]
    fn custom_credential_keyring_uri_malformed_rejected_naming_credential() {
        let mut cred = header_cred_builder();
        // Missing account segment.
        cred.credential_key = Some("keyring://nono".to_string());
        cred.env_var = Some("OPENAI_API_KEY".to_string());
        let err = validate_custom_credential("openai", &cred)
            .expect_err("malformed keyring:// URI must be rejected");
        let msg = err.to_string();
        assert!(
            msg.contains("invalid keyring:// URI") && msg.contains("'openai'"),
            "error must be the keyring structural error naming the credential: {msg}"
        );
    }

    #[test]
    fn custom_credential_keyring_uri_requires_env_var() {
        let mut cred = header_cred_builder();
        cred.credential_key = Some("keyring://nono/openai_account".to_string());
        cred.env_var = None;
        let err = validate_custom_credential("openai", &cred)
            .expect_err("keyring:// URI without env_var must be rejected");
        assert!(err.to_string().contains("env_var is required"));
    }

    #[test]
    fn custom_credential_keyring_uri_with_env_var_accepted() {
        let mut cred = header_cred_builder();
        cred.credential_key = Some("keyring://nono/openai_account?decode=go-keyring".to_string());
        cred.env_var = Some("OPENAI_API_KEY".to_string());
        validate_custom_credential("openai", &cred).expect("keyring:// URI with env_var is ok");
    }

    fn assertion_oauth2(client_id: &str, client_secret: &str) -> OAuth2Config {
        OAuth2Config {
            token_url: "https://auth.example.com/oauth/token".to_string(),
            client_id: client_id.to_string(),
            client_secret: client_secret.to_string(),
            scope: String::new(),
            client_assertion: Some(nono_proxy::config::ClientAssertionConfig::SpiffeJwt {
                workload_api_socket: "/run/spire/sockets/agent.sock".to_string(),
                audience: vec!["auth.example.com".to_string()],
                svid_hint: None,
            }),
            extra_params: std::collections::HashMap::new(),
        }
    }

    #[test]
    fn oauth2_client_assertion_and_client_id_mutually_exclusive() {
        let auth = assertion_oauth2("some-client", "");
        let err = validate_oauth2_auth("vendor", &auth)
            .expect_err("client_assertion + client_id must be rejected");
        let msg = err.to_string();
        assert!(
            msg.contains("vendor") && msg.contains("mutually exclusive"),
            "{msg}"
        );
    }

    #[test]
    fn oauth2_client_assertion_and_client_secret_mutually_exclusive() {
        let auth = assertion_oauth2("", "s3cret");
        let err = validate_oauth2_auth("vendor", &auth)
            .expect_err("client_assertion + client_secret must be rejected");
        let msg = err.to_string();
        assert!(
            msg.contains("vendor") && msg.contains("mutually exclusive"),
            "{msg}"
        );
        assert!(!msg.contains("s3cret"), "secret value must not be echoed");
    }

    #[test]
    fn oauth2_client_assertion_alone_is_accepted() {
        let auth = assertion_oauth2("", "");
        validate_oauth2_auth("vendor", &auth).expect("assertion alone is valid");
    }

    #[test]
    fn env_credentials_child_overrides_base_by_destination_env_var() {
        let mut base = base_profile();
        base.env_credentials
            .mappings
            .insert("key_a".to_string(), "FOO".to_string());
        let mut child = child_profile();
        child
            .env_credentials
            .mappings
            .insert("key_b".to_string(), "FOO".to_string());
        let merged = merge_profiles(base, child);
        let foo: Vec<_> = merged
            .env_credentials
            .mappings
            .iter()
            .filter(|(_, v)| v.as_str() == "FOO")
            .collect();
        assert_eq!(foo.len(), 1, "exactly one key may target FOO: {foo:?}");
        assert_eq!(foo[0].0, "key_b");
        assert!(!merged.env_credentials.mappings.contains_key("key_a"));
    }

    #[test]
    fn env_credentials_distinct_destinations_are_both_kept() {
        let mut base = base_profile();
        base.env_credentials
            .mappings
            .insert("key_a".to_string(), "FOO".to_string());
        let mut child = child_profile();
        child
            .env_credentials
            .mappings
            .insert("key_b".to_string(), "BAR".to_string());
        let merged = merge_profiles(base, child);
        assert_eq!(
            merged.env_credentials.mappings.get("key_a"),
            Some(&"FOO".to_string())
        );
        assert_eq!(
            merged.env_credentials.mappings.get("key_b"),
            Some(&"BAR".to_string())
        );
    }

    #[test]
    fn test_security_config_allowed_commands_deserializes() {
        let json = r#"{
            "meta": { "name": "rm-test" },
            "filesystem": { "allow": ["/tmp"] },
            "security": { "allowed_commands": ["rm", "dd"] }
        }"#;
        let dir = tempdir().expect("tmpdir");
        let path = dir.path().join("rm-test.json");
        std::fs::write(&path, json).expect("write profile");
        let profile = load_profile_from_path(&path).expect("parse profile");
        assert_eq!(profile.security.allowed_commands, vec!["rm", "dd"]);
    }

    #[test]
    fn test_security_config_allowed_commands_defaults_empty() {
        let json = r#"{
            "meta": { "name": "no-cmds" },
            "filesystem": { "allow": ["/tmp"] }
        }"#;
        let dir = tempdir().expect("tmpdir");
        let path = dir.path().join("no-cmds.json");
        std::fs::write(&path, json).expect("write profile");
        let profile = load_profile_from_path(&path).expect("parse profile");
        assert!(profile.security.allowed_commands.is_empty());
    }
    // ============================================================================
    // Profile inheritance (extends) tests
    // ============================================================================

    /// Helper: build a minimal Profile for merge testing.
    fn base_profile() -> Profile {
        Profile {
            extends: None,
            meta: ProfileMeta {
                name: "base".to_string(),
                version: "1.0".to_string(),
                description: Some("Base profile".to_string()),
                author: None,
            },
            security: SecurityConfig {
                groups: vec!["base_group".to_string()],
                ..Default::default()
            },
            filesystem: FilesystemConfig {
                allow: vec!["/base/rw".to_string()],
                read: vec!["/base/read".to_string()],
                write: vec![],
                allow_file: vec![],
                read_file: vec!["/base/file.txt".to_string()],
                write_file: vec![],
                unix_socket: vec![],
                unix_socket_bind: vec![],
                unix_socket_dir: vec![],
                unix_socket_dir_bind: vec![],
                unix_socket_subtree: vec![],
                unix_socket_subtree_bind: vec![],
                deny: vec!["/base/policy-deny".to_string()],
                bypass_protection: vec!["/base/override-deny".to_string()],
                suppress_save_prompt: vec![],
            },
            network: NetworkConfig {
                block: false,
                network_profile: InheritableValue::Set("base-net".to_string()),
                allow_domain: vec![AllowDomainEntry::Plain("base.example.com".to_string())],
                deny_domain: Vec::new(),
                no_proxy: Vec::new(),
                open_port: vec![3000],
                open_port_range: vec![],
                listen_port: vec![4000],
                listen_port_range: vec![],
                connect_port: vec![],
                credentials: Some(vec!["base_cred".to_string()]),
                custom_credentials: HashMap::new(),
                upstream_proxy: None,
                upstream_bypass: Vec::new(),
                allow_http2: false,
            },
            diagnostics: DiagnosticsConfig::default(),
            linux: LinuxConfig::default(),
            env_credentials: SecretsConfig {
                mappings: {
                    let mut m = HashMap::new();
                    m.insert("base_key".to_string(), "BASE_VAR".to_string());
                    m
                },
            },
            environment: None,
            workdir: WorkdirConfig {
                access: WorkdirAccess::ReadWrite,
            },
            hooks: HooksConfig {
                hooks: HashMap::new(),
            },
            rollback: RollbackConfig {
                exclude_patterns: vec!["node_modules".to_string()],
                exclude_globs: vec!["*.pyc".to_string()],
            },
            open_urls: Some(OpenUrlConfig {
                allow_origins: vec!["https://base.example.com".to_string()],
                allow_localhost: false,
            }),
            allow_launch_services: Some(false),
            interactive: false,
            skipdirs: vec!["vendor".to_string()],
            capabilities: CapabilitiesConfig::default(),
            unsafe_macos_seatbelt_rules: Vec::new(),
            platform_overrides: None,
            windows_low_il_broker: false,
            agent: None,
            agent_source: None,
            windows_interpreters: Vec::new(),
            session_hooks: SessionHooks::default(),
            packs: Vec::new(),
            binary: None,
            command_args: Vec::new(),
            commands: CommandsConfig::default(),
            allow_parent_of_protected: None,
            policy: PolicyPatchConfig {
                exclude_groups: vec!["base_excluded".to_string()],
                add_allow_read: vec!["/base/policy-read".to_string()],
                add_allow_write: vec![],
                add_allow_readwrite: vec![],
                add_deny_access: vec!["/base/policy-deny".to_string()],
                add_deny_commands: vec![],
                bypass_protection: vec!["/base/override-deny".to_string()],
            },
        }
    }

    fn child_profile() -> Profile {
        Profile {
            extends: Some(vec!["base".to_string()]),
            meta: ProfileMeta {
                name: "child".to_string(),
                version: "2.0".to_string(),
                description: Some("Child profile".to_string()),
                author: None,
            },
            security: SecurityConfig {
                groups: vec!["child_group".to_string()],
                ..Default::default()
            },
            filesystem: FilesystemConfig {
                allow: vec!["/child/rw".to_string()],
                read: vec![],
                write: vec![],
                allow_file: vec![],
                read_file: vec![],
                write_file: vec![],
                unix_socket: vec![],
                unix_socket_bind: vec![],
                unix_socket_dir: vec![],
                unix_socket_dir_bind: vec![],
                unix_socket_subtree: vec![],
                unix_socket_subtree_bind: vec![],
                deny: vec!["/child/policy-deny".to_string()],
                bypass_protection: vec!["/child/override-deny".to_string()],
                suppress_save_prompt: vec![],
            },
            network: NetworkConfig {
                block: false,
                network_profile: InheritableValue::Inherit,
                allow_domain: vec![AllowDomainEntry::Plain("child.example.com".to_string())],
                deny_domain: Vec::new(),
                no_proxy: Vec::new(),
                open_port: vec![3000, 5000],
                open_port_range: vec![],
                listen_port: vec![4000, 6000],
                listen_port_range: vec![],
                connect_port: vec![],
                credentials: None,
                custom_credentials: HashMap::new(),
                upstream_proxy: None,
                upstream_bypass: Vec::new(),
                allow_http2: false,
            },
            diagnostics: DiagnosticsConfig::default(),
            linux: LinuxConfig::default(),
            env_credentials: SecretsConfig {
                mappings: {
                    let mut m = HashMap::new();
                    m.insert("child_key".to_string(), "CHILD_VAR".to_string());
                    m
                },
            },
            environment: None,
            workdir: WorkdirConfig {
                access: WorkdirAccess::None,
            },
            hooks: HooksConfig {
                hooks: HashMap::new(),
            },
            rollback: RollbackConfig {
                exclude_patterns: vec![],
                exclude_globs: vec![],
            },
            open_urls: Some(OpenUrlConfig {
                allow_origins: vec!["https://child.example.com".to_string()],
                allow_localhost: true,
            }),
            allow_launch_services: Some(true),
            interactive: false,
            skipdirs: vec!["dist".to_string()],
            capabilities: CapabilitiesConfig::default(),
            unsafe_macos_seatbelt_rules: Vec::new(),
            platform_overrides: None,
            windows_low_il_broker: false,
            agent: None,
            agent_source: None,
            windows_interpreters: Vec::new(),
            session_hooks: SessionHooks::default(),
            packs: Vec::new(),
            binary: None,
            command_args: Vec::new(),
            commands: CommandsConfig::default(),
            allow_parent_of_protected: None,
            policy: PolicyPatchConfig {
                exclude_groups: vec!["child_excluded".to_string()],
                add_allow_read: vec![],
                add_allow_write: vec!["/child/policy-write".to_string()],
                add_allow_readwrite: vec!["/child/policy-rw".to_string()],
                add_deny_access: vec!["/child/policy-deny".to_string()],
                add_deny_commands: vec![],
                bypass_protection: vec!["/child/override-deny".to_string()],
            },
        }
    }

    // --- merge_profiles unit tests ---

    #[test]
    fn test_merge_profiles_appends_filesystem_paths() {
        let merged = merge_profiles(base_profile(), child_profile());
        assert!(merged.filesystem.allow.contains(&"/base/rw".to_string()));
        assert!(merged.filesystem.allow.contains(&"/child/rw".to_string()));
        assert!(merged.filesystem.read.contains(&"/base/read".to_string()));
        assert!(merged
            .filesystem
            .read_file
            .contains(&"/base/file.txt".to_string()));
    }

    #[test]
    fn test_merge_profiles_deduplicates_open_port() {
        let merged = merge_profiles(base_profile(), child_profile());
        // base has [3000], child has [3000, 5000] — merged should dedup to [3000, 5000]
        assert_eq!(merged.network.open_port, vec![3000, 5000]);
    }

    #[test]
    fn test_profile_parses_linux_af_unix_mediation() {
        let json = r#"{
            "meta": {"name": "linux-ipc", "version": "1.0"},
            "linux": {"af_unix_mediation": "pathname"}
        }"#;
        let profile: Profile = serde_json::from_str(json).expect("parse profile");
        assert_eq!(
            profile.linux.af_unix_mediation,
            Some(LinuxAfUnixMediation::Pathname)
        );
    }

    #[test]
    fn test_merge_profiles_inherits_linux_af_unix_mediation() {
        let mut base = base_profile();
        base.linux.af_unix_mediation = Some(LinuxAfUnixMediation::Pathname);
        let merged = merge_profiles(base, child_profile());
        assert_eq!(
            merged.linux.af_unix_mediation,
            Some(LinuxAfUnixMediation::Pathname)
        );
    }

    #[test]
    fn test_merge_profiles_appends_security_groups() {
        let merged = merge_profiles(base_profile(), child_profile());
        assert!(merged.security.groups.contains(&"base_group".to_string()));
        assert!(merged.security.groups.contains(&"child_group".to_string()));
    }

    #[test]
    fn test_merge_profiles_deduplicates_vecs() {
        let mut base = base_profile();
        let mut child = child_profile();
        // Both have the same group
        base.security.groups = vec!["shared_group".to_string(), "base_only".to_string()];
        child.security.groups = vec!["shared_group".to_string(), "child_only".to_string()];

        let merged = merge_profiles(base, child);
        assert_eq!(
            merged.security.groups,
            vec![
                "shared_group".to_string(),
                "base_only".to_string(),
                "child_only".to_string()
            ]
        );
    }

    #[test]
    fn test_merge_profiles_replaces_meta() {
        let merged = merge_profiles(base_profile(), child_profile());
        assert_eq!(merged.meta.name, "child");
        assert_eq!(merged.meta.version, "2.0");
    }

    #[test]
    fn test_merge_profiles_merges_custom_credentials() {
        let mut base = base_profile();
        base.network.custom_credentials.insert(
            "svc_a".to_string(),
            CustomCredentialDef {
                rate_limit: None,
                spiffe: None,
                capture: None,
                upstream: "https://a.example.com".to_string(),
                credential_key: Some("key_a".to_string()),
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

        let mut child = child_profile();
        child.network.custom_credentials.insert(
            "svc_b".to_string(),
            CustomCredentialDef {
                rate_limit: None,
                spiffe: None,
                capture: None,
                upstream: "https://b.example.com".to_string(),
                credential_key: Some("key_b".to_string()),
                auth: None,
                inject_mode: Some(InjectMode::Header),
                inject_header: Some("Authorization".to_string()),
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

        let merged = merge_profiles(base, child);
        assert!(merged.network.custom_credentials.contains_key("svc_a"));
        assert!(merged.network.custom_credentials.contains_key("svc_b"));
    }

    #[test]
    fn test_merge_profiles_network_profile_override() {
        let base = base_profile(); // has network_profile = Set("base-net")
        let child = child_profile(); // has network_profile = Inherit

        // Child Inherit -> inherit base
        let merged = merge_profiles(base.clone(), child);
        assert_eq!(merged.network.resolved_network_profile(), Some("base-net"));

        // Child has explicit value -> override
        let mut overriding_child = child_profile();
        overriding_child.network.network_profile = InheritableValue::Set("child-net".to_string());
        let merged = merge_profiles(base, overriding_child);
        assert_eq!(merged.network.resolved_network_profile(), Some("child-net"));
    }

    #[test]
    fn test_merge_profiles_network_profile_null_clears_base() {
        let base = base_profile();
        let mut child = child_profile();
        child.network.network_profile = InheritableValue::Clear;

        let merged = merge_profiles(base, child);
        assert_eq!(merged.network.resolved_network_profile(), None);
    }

    #[test]
    fn test_merge_profiles_inherits_network_block() {
        let mut base = base_profile();
        base.network.block = true;
        let child = child_profile(); // block = false

        let merged = merge_profiles(base, child);
        assert!(merged.network.block, "base block=true must be inherited");
    }

    #[test]
    fn test_merge_profiles_workdir_inherit_from_base() {
        let base = base_profile(); // ReadWrite
        let child = child_profile(); // None (not specified)

        let merged = merge_profiles(base, child);
        assert_eq!(merged.workdir.access, WorkdirAccess::ReadWrite);
    }

    #[test]
    fn test_merge_profiles_workdir_override() {
        let base = base_profile(); // ReadWrite
        let mut child = child_profile();
        child.workdir.access = WorkdirAccess::Read;

        let merged = merge_profiles(base, child);
        assert_eq!(merged.workdir.access, WorkdirAccess::Read);
    }

    #[test]
    fn test_merge_profiles_merges_hooks() {
        let mut base = base_profile();
        base.hooks.hooks.insert(
            "claude-code".to_string(),
            HookConfig {
                event: "PostToolUseFailure".to_string(),
                matcher: "Bash".to_string(),
                script: "base-hook.sh".to_string(),
            },
        );

        let mut child = child_profile();
        child.hooks.hooks.insert(
            "opencode".to_string(),
            HookConfig {
                event: "PreToolUse".to_string(),
                matcher: "Write".to_string(),
                script: "child-hook.sh".to_string(),
            },
        );

        let merged = merge_profiles(base, child);
        assert!(merged.hooks.hooks.contains_key("claude-code"));
        assert!(merged.hooks.hooks.contains_key("opencode"));

        // Same-key collision: child wins
        let mut base2 = base_profile();
        base2.hooks.hooks.insert(
            "claude-code".to_string(),
            HookConfig {
                event: "PostToolUseFailure".to_string(),
                matcher: "Bash".to_string(),
                script: "base-hook.sh".to_string(),
            },
        );

        let mut child2 = child_profile();
        child2.hooks.hooks.insert(
            "claude-code".to_string(),
            HookConfig {
                event: "PreToolUse".to_string(),
                matcher: "Read".to_string(),
                script: "child-hook.sh".to_string(),
            },
        );

        let merged2 = merge_profiles(base2, child2);
        let hook = &merged2.hooks.hooks["claude-code"];
        assert_eq!(
            hook.script, "child-hook.sh",
            "child should win on collision"
        );
        assert_eq!(hook.event, "PreToolUse");
    }

    #[test]
    fn test_merge_profiles_custom_credentials_child_wins_on_collision() {
        let mut base = base_profile();
        base.network.custom_credentials.insert(
            "svc_shared".to_string(),
            CustomCredentialDef {
                rate_limit: None,
                spiffe: None,
                capture: None,
                upstream: "https://base.example.com".to_string(),
                credential_key: Some("key_base".to_string()),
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

        let mut child = child_profile();
        child.network.custom_credentials.insert(
            "svc_shared".to_string(),
            CustomCredentialDef {
                rate_limit: None,
                spiffe: None,
                capture: None,
                upstream: "https://child.example.com".to_string(),
                credential_key: Some("key_child".to_string()),
                auth: None,
                inject_mode: Some(InjectMode::Header),
                inject_header: Some("Authorization".to_string()),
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

        let merged = merge_profiles(base, child);
        let cred = &merged.network.custom_credentials["svc_shared"];
        assert_eq!(
            cred.upstream, "https://child.example.com",
            "child should win on same-key collision"
        );
        assert_eq!(cred.credential_key.as_deref(), Some("key_child"));
    }

    // --- Loading pipeline tests ---

    #[test]
    fn test_extends_builtin_profile() {
        let dir = tempdir().expect("tmpdir");
        let profile_path = dir.path().join("ext.json");
        std::fs::write(
            &profile_path,
            r#"{
                "extends": "claude-code",
                "meta": { "name": "ext-test" },
                "filesystem": { "allow": ["/tmp/ext-test"] }
            }"#,
        )
        .expect("write profile");

        let profile = load_from_file(&profile_path).expect("load extended profile");
        assert_eq!(profile.meta.name, "ext-test");
        // Should inherit claude-code's filesystem paths
        assert!(
            profile.filesystem.allow.len() > 1,
            "Expected inherited paths from claude-code, got: {:?}",
            profile.filesystem.allow
        );
        assert!(profile
            .filesystem
            .allow
            .contains(&"/tmp/ext-test".to_string()));
        // extends should be consumed
        assert!(profile.extends.is_none());
    }

    #[test]
    fn test_extends_user_profile() {
        // Test user-to-user file-based inheritance by parsing two temp files
        // and running resolve_extends + merge_profiles — the same pipeline
        // that load_from_file uses. We avoid setting XDG_CONFIG_HOME because
        // env::set_var is process-global and races with parallel tests.
        let dir = tempdir().expect("tmpdir");

        // Write base profile (no extends)
        let base_path = dir.path().join("base.json");
        std::fs::write(
            &base_path,
            r#"{
                "meta": { "name": "base-user" },
                "filesystem": { "allow": ["/base/path"], "read": ["/base/read"] },
                "network": { "block": true }
            }"#,
        )
        .expect("write base");

        // Write child profile (no extends in file — we set it after parsing)
        let child_path = dir.path().join("child.json");
        std::fs::write(
            &child_path,
            r#"{
                "meta": { "name": "child-user" },
                "filesystem": { "allow": ["/child/path"] }
            }"#,
        )
        .expect("write child");

        // Simulate the load_from_file pipeline: parse both, then merge
        let base = parse_profile_file(&base_path).expect("parse base");
        let child = parse_profile_file(&child_path).expect("parse child");
        let merged = merge_profiles(base, child);

        assert_eq!(merged.meta.name, "child-user");
        assert!(merged.filesystem.allow.contains(&"/base/path".to_string()));
        assert!(merged.filesystem.allow.contains(&"/child/path".to_string()));
        assert!(merged.filesystem.read.contains(&"/base/read".to_string()));
        assert!(merged.network.block, "base block=true must be inherited");
        assert!(merged.extends.is_none());
    }

    #[test]
    fn test_extends_chain_three_levels() {
        // Test A -> B -> claude-code (built-in)
        let dir = tempdir().expect("tmpdir");

        // B extends claude-code
        let b_path = dir.path().join("b.json");
        std::fs::write(
            &b_path,
            r#"{
                "extends": "claude-code",
                "meta": { "name": "b-profile" },
                "filesystem": { "allow": ["/b/path"] }
            }"#,
        )
        .expect("write b");

        // A extends B via direct file load (since B is a temp file,
        // we test the resolve_extends logic directly)
        let b_profile = parse_profile_file(&b_path).expect("parse b");
        let a_profile = Profile {
            extends: None, // We'll manually chain
            meta: ProfileMeta {
                name: "a-profile".to_string(),
                ..Default::default()
            },
            filesystem: FilesystemConfig {
                allow: vec!["/a/path".to_string()],
                ..Default::default()
            },
            ..Default::default()
        };

        // Resolve B first
        let resolved_b =
            resolve_extends(b_profile, &mut Vec::new(), 0, None, None).expect("resolve b");
        // Then merge A on top
        let merged = merge_profiles(resolved_b, a_profile);

        assert_eq!(merged.meta.name, "a-profile");
        assert!(merged.filesystem.allow.contains(&"/a/path".to_string()));
        assert!(merged.filesystem.allow.contains(&"/b/path".to_string()));
    }

    #[test]
    fn test_extends_missing_base_error() {
        let profile = Profile {
            extends: Some(vec!["nonexistent-profile-xyz".to_string()]),
            ..Default::default()
        };

        let result = resolve_extends(profile, &mut Vec::new(), 0, None, None);
        assert!(result.is_err());
        let err = result.expect_err("missing base should error");
        assert!(
            err.to_string().contains("not found"),
            "Error should mention 'not found': {}",
            err
        );
    }

    #[test]
    fn test_extends_circular_dependency_error() {
        // Simulate: visited already has "b", and we try to extend "b" again
        let profile = Profile {
            extends: Some(vec!["b".to_string()]),
            ..Default::default()
        };

        let mut visited = vec!["a".to_string(), "b".to_string()];
        let result = resolve_extends(profile, &mut visited, 2, None, None);
        assert!(result.is_err());
        let err = result.expect_err("circular dep should error");
        assert!(
            err.to_string().contains("circular"),
            "Error should mention 'circular': {}",
            err
        );
    }

    #[test]
    fn test_extends_self_reference_error() {
        let profile = Profile {
            extends: Some(vec!["self-ref".to_string()]),
            ..Default::default()
        };

        let mut visited = vec!["self-ref".to_string()];
        let result = resolve_extends(profile, &mut visited, 1, None, None);
        assert!(result.is_err());
        let err = result.expect_err("self-reference should error");
        assert!(
            err.to_string().contains("circular"),
            "Error should mention 'circular': {}",
            err
        );
    }

    #[test]
    fn test_extends_depth_limit_error() {
        let profile = Profile {
            extends: Some(vec!["deep".to_string()]),
            ..Default::default()
        };

        let visited: Vec<String> = (0..MAX_INHERITANCE_DEPTH)
            .map(|i| format!("level-{}", i))
            .collect();
        let result = resolve_extends(
            profile,
            &mut visited.clone(),
            MAX_INHERITANCE_DEPTH,
            None,
            None,
        );
        assert!(result.is_err());
        let err = result.expect_err("depth limit should error");
        assert!(
            err.to_string().contains("too deep"),
            "Error should mention 'too deep': {}",
            err
        );
    }

    #[test]
    fn test_extends_empty_child_inherits_all() {
        let base = base_profile();
        let empty_child = Profile {
            extends: Some(vec!["base".to_string()]),
            ..Default::default()
        };

        let merged = merge_profiles(base.clone(), empty_child);
        // Should inherit all base filesystem paths
        assert_eq!(merged.filesystem.allow, base.filesystem.allow);
        assert_eq!(merged.filesystem.read, base.filesystem.read);
        assert_eq!(merged.filesystem.read_file, base.filesystem.read_file);
        // Should inherit base security groups
        assert_eq!(merged.security.groups, base.security.groups);
        // Should inherit base workdir
        assert_eq!(merged.workdir.access, base.workdir.access);
        // Should inherit base network settings
        assert_eq!(
            merged.network.resolved_network_profile(),
            base.network.resolved_network_profile()
        );
        assert_eq!(merged.network.allow_domain, base.network.allow_domain);
        // Should inherit rollback config
        assert_eq!(
            merged.rollback.exclude_patterns,
            base.rollback.exclude_patterns
        );
        assert_eq!(merged.rollback.exclude_globs, base.rollback.exclude_globs);
    }

    #[test]
    fn test_dedup_append_preserves_order() {
        let base = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        let child = vec!["b".to_string(), "d".to_string(), "a".to_string()];
        let result = dedup_append(&base, &child);
        assert_eq!(
            result,
            vec![
                "a".to_string(),
                "b".to_string(),
                "c".to_string(),
                "d".to_string()
            ]
        );
    }

    #[test]
    fn test_dedup_append_empty_vecs() {
        let empty: Vec<String> = vec![];
        assert!(dedup_append(&empty, &empty).is_empty());

        let items = vec!["x".to_string()];
        assert_eq!(dedup_append(&empty, &items), items);
        assert_eq!(dedup_append(&items, &empty), items);
    }

    #[test]
    fn test_merge_profiles_env_credentials_child_wins() {
        let mut base = base_profile();
        base.env_credentials
            .mappings
            .insert("shared_key".to_string(), "BASE_VALUE".to_string());

        let mut child = child_profile();
        child
            .env_credentials
            .mappings
            .insert("shared_key".to_string(), "CHILD_VALUE".to_string());

        let merged = merge_profiles(base, child);
        assert_eq!(
            merged.env_credentials.mappings.get("shared_key"),
            Some(&"CHILD_VALUE".to_string()),
            "child should win for same key"
        );
        assert!(merged.env_credentials.mappings.contains_key("base_key"));
        assert!(merged.env_credentials.mappings.contains_key("child_key"));
    }

    #[test]
    fn test_merge_profiles_interactive_or_semantics() {
        // base=false, child=false -> false
        let merged = merge_profiles(base_profile(), child_profile());
        assert!(!merged.interactive);

        // base=true, child=false -> true
        let mut base = base_profile();
        base.interactive = true;
        let merged = merge_profiles(base, child_profile());
        assert!(merged.interactive);

        // base=false, child=true -> true
        let mut child = child_profile();
        child.interactive = true;
        let merged = merge_profiles(base_profile(), child);
        assert!(merged.interactive);
    }

    #[test]
    fn test_merge_profiles_extends_consumed() {
        let child = child_profile(); // has extends = Some(vec!["base"])
        let merged = merge_profiles(base_profile(), child);
        assert!(
            merged.extends.is_none(),
            "extends should be consumed after merge"
        );
    }

    #[test]
    fn test_merge_profiles_open_urls_child_replaces_base() {
        // When child has open_urls, it replaces base entirely
        let merged = merge_profiles(base_profile(), child_profile());
        let urls = merged.open_urls.expect("should have open_urls");
        assert_eq!(urls.allow_origins, vec!["https://child.example.com"]);
        assert!(!urls
            .allow_origins
            .contains(&"https://base.example.com".to_string()));
        assert!(urls.allow_localhost);
    }

    #[test]
    fn test_merge_profiles_open_urls_child_absent_inherits_base() {
        // When child has no open_urls, base is inherited
        let mut child = child_profile();
        child.open_urls = None;
        let merged = merge_profiles(base_profile(), child);
        let urls = merged.open_urls.expect("should inherit base open_urls");
        assert_eq!(urls.allow_origins, vec!["https://base.example.com"]);
        assert!(!urls.allow_localhost);
    }

    #[test]
    fn test_merge_profiles_open_urls_child_narrows() {
        // A derived profile can restrict to fewer origins than base
        let mut child = child_profile();
        child.open_urls = Some(OpenUrlConfig {
            allow_origins: vec![],
            allow_localhost: false,
        });
        let merged = merge_profiles(base_profile(), child);
        let urls = merged.open_urls.expect("should have open_urls");
        assert!(urls.allow_origins.is_empty());
        assert!(!urls.allow_localhost);
    }

    #[test]
    fn test_merge_profiles_allow_launch_services_child_overrides_base() {
        let merged = merge_profiles(base_profile(), child_profile());
        assert_eq!(merged.allow_launch_services, Some(true));

        let mut child = child_profile();
        child.allow_launch_services = Some(false);
        let merged = merge_profiles(base_profile(), child);
        assert_eq!(merged.allow_launch_services, Some(false));
    }

    #[test]
    fn test_merge_profiles_merges_policy_patches() {
        let merged = merge_profiles(base_profile(), child_profile());
        assert!(merged
            .policy
            .exclude_groups
            .contains(&"base_excluded".to_string()));
        assert!(merged
            .policy
            .exclude_groups
            .contains(&"child_excluded".to_string()));
        assert!(merged
            .policy
            .add_allow_read
            .contains(&"/base/policy-read".to_string()));
        assert!(merged
            .policy
            .add_allow_write
            .contains(&"/child/policy-write".to_string()));
        assert!(merged
            .policy
            .add_allow_readwrite
            .contains(&"/child/policy-rw".to_string()));
        assert!(merged
            .policy
            .add_deny_access
            .contains(&"/base/policy-deny".to_string()));
        assert!(merged
            .policy
            .add_deny_access
            .contains(&"/child/policy-deny".to_string()));
        assert!(merged
            .policy
            .bypass_protection
            .contains(&"/base/override-deny".to_string()));
        assert!(merged
            .policy
            .bypass_protection
            .contains(&"/child/override-deny".to_string()));
    }

    #[test]
    fn test_merge_profiles_credentials_none_inherits_base() {
        let base = base_profile(); // credentials: Some(["base_cred"])
        let child = child_profile(); // credentials: None
        let merged = merge_profiles(base, child);
        // None child inherits base credentials
        assert_eq!(
            merged.network.resolved_credentials(),
            &["base_cred".to_string()]
        );
    }

    #[test]
    fn test_merge_profiles_credentials_empty_overrides_base() {
        let base = base_profile(); // credentials: Some(["base_cred"])
        let mut child = child_profile();
        child.network.credentials = Some(Vec::new()); // Explicitly empty
        let merged = merge_profiles(base, child);
        // Some([]) overrides base — no credentials
        assert!(merged.network.resolved_credentials().is_empty());
        assert_eq!(merged.network.credentials, Some(Vec::new()));
    }

    #[test]
    fn test_merge_profiles_credentials_some_merges_with_base() {
        let base = base_profile(); // credentials: Some(["base_cred"])
        let mut child = child_profile();
        child.network.credentials = Some(vec!["child_cred".to_string()]);
        let merged = merge_profiles(base, child);
        // Some([...]) merges with base
        let creds = merged.network.resolved_credentials();
        assert!(creds.contains(&"base_cred".to_string()));
        assert!(creds.contains(&"child_cred".to_string()));
    }

    #[test]
    fn test_merge_profiles_diagnostics_suppressions_append() {
        let mut base = base_profile();
        base.diagnostics.suppress_system_services = vec![
            "forbidden-exec-sugid".to_string(),
            "mach-lookup".to_string(),
        ];
        let mut child = child_profile();
        child.diagnostics.suppress_system_services =
            vec!["forbidden-exec-sugid".to_string(), "signal".to_string()];

        let merged = merge_profiles(base, child);

        assert_eq!(
            merged.diagnostics.suppress_system_services,
            vec![
                "forbidden-exec-sugid".to_string(),
                "mach-lookup".to_string(),
                "signal".to_string(),
            ]
        );
    }

    // Upstream 72bcfd66 (#1225): test_credentials_none_does_not_activate_proxy removed.
    // has_proxy_flags() is removed; proxy activation now computed in prepare_proxy_launch_options.

    #[test]
    fn test_credentials_deserialization_absent_vs_empty() {
        // Absent field → None (inherit)
        let json = r#"{ "meta": { "name": "no-creds" }, "network": {} }"#;
        let profile: Profile = serde_json::from_str(json).expect("parse");
        assert!(profile.network.credentials.is_none());

        // Explicit empty array → Some([]) (override to empty)
        let json = r#"{ "meta": { "name": "empty-creds" }, "network": { "credentials": [] } }"#;
        let profile: Profile = serde_json::from_str(json).expect("parse");
        assert_eq!(profile.network.credentials, Some(Vec::<String>::new()));

        // With values → Some(["openai"])
        let json =
            r#"{ "meta": { "name": "has-creds" }, "network": { "credentials": ["openai"] } }"#;
        let profile: Profile = serde_json::from_str(json).expect("parse");
        assert_eq!(
            profile.network.credentials,
            Some(vec!["openai".to_string()])
        );
    }

    #[test]
    fn test_extends_field_deserialization() {
        // Single string form
        let json_str = r#"{
            "extends": "claude-code",
            "meta": { "name": "ext-test" }
        }"#;
        let profile: Profile = serde_json::from_str(json_str).expect("parse single");
        assert_eq!(profile.extends, Some(vec!["claude-code".to_string()]));

        // Array form
        let json_str = r#"{
            "extends": ["claude-code", "opencode"],
            "meta": { "name": "ext-multi" }
        }"#;
        let profile: Profile = serde_json::from_str(json_str).expect("parse array");
        assert_eq!(
            profile.extends,
            Some(vec!["claude-code".to_string(), "opencode".to_string()])
        );

        // Absent field
        let json_str = r#"{ "meta": { "name": "no-ext" } }"#;
        let profile: Profile = serde_json::from_str(json_str).expect("parse absent");
        assert!(profile.extends.is_none());

        // Empty array
        let json_str = r#"{ "extends": [], "meta": { "name": "empty-ext" } }"#;
        let profile: Profile = serde_json::from_str(json_str).expect("parse empty array");
        assert!(
            profile.extends.is_none(),
            "empty array should normalize to None"
        );
    }

    #[test]
    fn test_extends_empty_string_in_array_rejected() {
        // An empty string passes deserialization but is caught by load_base_profile_raw
        let profile = Profile {
            extends: Some(vec!["".to_string()]),
            ..Default::default()
        };

        let result = resolve_extends(profile, &mut Vec::new(), 0, None, None);
        assert!(result.is_err());
        let err = result.expect_err("empty string base should error");
        assert!(
            err.to_string().contains("invalid base profile name"),
            "Error should mention invalid name: {}",
            err
        );
    }

    // --- Multiple extends tests ---

    #[test]
    fn test_extends_multiple_bases() {
        // Child extends ["a", "b"] — gets merged groups/filesystem from both
        let base_a = Profile {
            extends: None,
            meta: ProfileMeta {
                name: "a".to_string(),
                ..Default::default()
            },
            security: SecurityConfig {
                groups: vec!["group_a".to_string()],
                ..Default::default()
            },
            filesystem: FilesystemConfig {
                allow: vec!["/a/path".to_string()],
                ..Default::default()
            },
            ..Default::default()
        };

        let base_b = Profile {
            extends: None,
            meta: ProfileMeta {
                name: "b".to_string(),
                ..Default::default()
            },
            security: SecurityConfig {
                groups: vec!["group_b".to_string()],
                ..Default::default()
            },
            filesystem: FilesystemConfig {
                allow: vec!["/b/path".to_string()],
                read: vec!["/b/read".to_string()],
                ..Default::default()
            },
            ..Default::default()
        };

        let child = Profile {
            extends: Some(vec!["a".to_string(), "b".to_string()]),
            meta: ProfileMeta {
                name: "child".to_string(),
                ..Default::default()
            },
            filesystem: FilesystemConfig {
                allow: vec!["/child/path".to_string()],
                ..Default::default()
            },
            ..Default::default()
        };

        // Simulate what resolve_extends does: merge a + b, then merge with child
        let merged_bases = merge_profiles(base_a, base_b);
        let merged = merge_profiles(merged_bases, child);

        assert_eq!(merged.meta.name, "child");
        assert!(merged.filesystem.allow.contains(&"/a/path".to_string()));
        assert!(merged.filesystem.allow.contains(&"/b/path".to_string()));
        assert!(merged.filesystem.allow.contains(&"/child/path".to_string()));
        assert!(merged.filesystem.read.contains(&"/b/read".to_string()));
        assert!(merged.security.groups.contains(&"group_a".to_string()));
        assert!(merged.security.groups.contains(&"group_b".to_string()));
        assert!(merged.extends.is_none());
    }

    #[test]
    fn test_extends_multiple_ordering() {
        // Later bases override earlier for scalar fields (network_profile, workdir)
        let base_a = Profile {
            extends: None,
            network: NetworkConfig {
                network_profile: InheritableValue::Set("net-a".to_string()),
                ..Default::default()
            },
            workdir: WorkdirConfig {
                access: WorkdirAccess::Read,
            },
            interactive: false,
            ..Default::default()
        };

        let base_b = Profile {
            extends: None,
            network: NetworkConfig {
                network_profile: InheritableValue::Set("net-b".to_string()),
                ..Default::default()
            },
            workdir: WorkdirConfig {
                access: WorkdirAccess::ReadWrite,
            },
            interactive: true,
            ..Default::default()
        };

        // Merge a then b: b should win for scalars
        let merged = merge_profiles(base_a, base_b);
        assert_eq!(
            merged.network.network_profile,
            InheritableValue::Set("net-b".to_string()),
            "later base should override network_profile"
        );
        assert_eq!(
            merged.workdir.access,
            WorkdirAccess::ReadWrite,
            "later base should override workdir"
        );
        assert!(merged.interactive, "interactive should be OR'd");
    }

    #[test]
    fn test_extends_duplicate_base_deduplicates() {
        // extends: ["claude-code", "claude-code"] — duplicate is silently skipped
        let profile = Profile {
            extends: Some(vec!["claude-code".to_string(), "claude-code".to_string()]),
            ..Default::default()
        };

        let result = resolve_extends(profile, &mut Vec::new(), 0, None, None);
        assert!(
            result.is_ok(),
            "duplicate base should be deduplicated, not error: {:?}",
            result
        );
    }

    #[test]
    fn test_extends_multiple_builtin_default() {
        // Test extending a single built-in profile (default) via array syntax
        let dir = tempdir().expect("tmpdir");
        let profile_path = dir.path().join("multi-ext.json");
        std::fs::write(
            &profile_path,
            r#"{
                "extends": ["default"],
                "meta": { "name": "multi-ext-test" },
                "filesystem": { "allow": ["/tmp/multi-ext"] }
            }"#,
        )
        .expect("write profile");

        let profile = load_from_file(&profile_path).expect("load extended profile");
        assert_eq!(profile.meta.name, "multi-ext-test");
        assert!(profile
            .filesystem
            .allow
            .contains(&"/tmp/multi-ext".to_string()));
        assert!(profile.extends.is_none());
    }

    #[test]
    fn test_extends_multiple_shared_transitive_base_deduplicates() {
        // Two built-in profiles that both extend "default" — shared base is deduplicated
        let dir = tempdir().expect("tmpdir");
        let profile_path = dir.path().join("shared-base.json");
        std::fs::write(
            &profile_path,
            r#"{
                "extends": ["claude-code", "openclaw"],
                "meta": { "name": "shared-base-test" }
            }"#,
        )
        .expect("write profile");

        let result = load_from_file(&profile_path);
        assert!(
            result.is_ok(),
            "shared transitive base should be deduplicated, not error: {:?}",
            result
        );
        let profile = result.expect("shared base profile");
        assert_eq!(profile.meta.name, "shared-base-test");
    }

    #[test]
    fn test_extends_resolves_sibling_in_same_directory() {
        let dir = tempdir().expect("tmpdir");
        std::fs::write(
            dir.path().join("shared.json"),
            r#"{ "meta": { "name": "shared" }, "filesystem": { "allow": ["/tmp/shared"] } }"#,
        )
        .expect("write");
        let child_path = dir.path().join("child.json");
        std::fs::write(
            &child_path,
            r#"{ "extends": "shared", "meta": { "name": "child" } }"#,
        )
        .expect("write");

        let profile = load_from_file(&child_path).expect("resolve");
        assert_eq!(profile.meta.name, "child");
        assert!(profile
            .filesystem
            .allow
            .contains(&"/tmp/shared".to_string()));
    }

    #[test]
    fn test_extends_same_name_as_base_skips_self() {
        // A file named "default.json" extending "default" should resolve to
        // the built-in default profile, not itself (which would be circular).
        let dir = tempdir().expect("tmpdir");
        let self_path = dir.path().join("default.json");
        std::fs::write(
            &self_path,
            r#"{ "extends": "default", "meta": { "name": "my-default" }, "filesystem": { "read": ["/tmp/mine"] } }"#,
        )
        .expect("write");

        let profile = load_from_file(&self_path).expect("should not be circular");
        assert_eq!(profile.meta.name, "my-default");
        assert!(
            !profile.security.groups.is_empty(),
            "should inherit default groups"
        );
        assert!(profile.filesystem.read.contains(&"/tmp/mine".to_string()));
    }

    #[test]
    fn test_extends_same_name_still_resolves_other_siblings() {
        // "default.json" extends ["default", "extra"]. "default" should skip
        // self and resolve globally; "extra" should resolve as a sibling.
        let dir = tempdir().expect("tmpdir");
        std::fs::write(
            dir.path().join("extra.json"),
            r#"{ "meta": { "name": "extra" }, "filesystem": { "allow": ["/tmp/extra"] } }"#,
        )
        .expect("write");
        let self_path = dir.path().join("default.json");
        std::fs::write(
            &self_path,
            r#"{ "extends": ["default", "extra"], "meta": { "name": "my-combo" } }"#,
        )
        .expect("write");

        let profile = load_from_file(&self_path).expect("should resolve both bases");
        assert_eq!(profile.meta.name, "my-combo");
        assert!(
            !profile.security.groups.is_empty(),
            "should inherit default groups"
        );
        assert!(profile.filesystem.allow.contains(&"/tmp/extra".to_string()));
    }

    // ------------------------------------------------------------------
    // Phase 123 plan 08 (INTEG-06 / D-13): extends containment
    // ------------------------------------------------------------------

    const EXT_BASE_JSON: &str =
        r#"{ "meta": { "name": "ext-base" }, "filesystem": { "allow": ["/tmp/ext-base"] } }"#;

    fn ext_write(path: &Path, body: &str) {
        std::fs::write(path, body).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
    }

    fn ext_expect_err(result: Result<Profile>, what: &str) -> String {
        match result {
            Ok(_) => panic!("{what}: expected an error but the profile resolved"),
            Err(e) => e.to_string(),
        }
    }

    #[test]
    fn extends_referent_outside_roots_is_fatal() {
        crate::test_links::with_pack_env(|_root| {
            let user_dir = user_profile_dir().expect("user dir");
            std::fs::create_dir_all(&user_dir).expect("mkdir user dir");
            let outside = tempdir().expect("outside");
            let real = outside.path().join("real.json");
            ext_write(&real, EXT_BASE_JSON);
            let link = user_dir.join("base.json");
            crate::test_links::make_file_link(&link, &real);
            crate::test_links::assert_is_link(&link);

            let work = tempdir().expect("work");
            let child = work.path().join("child.json");
            ext_write(
                &child,
                r#"{ "extends": ["base"], "meta": { "name": "c" } }"#,
            );

            let text = ext_expect_err(load_profile_from_path(&child), "user link outside roots");
            assert!(text.contains("base"), "names the entry: {text}");
            assert!(text.contains("outside allowed roots"), "{text}");
        });
    }

    #[test]
    fn extends_sibling_file_link_outside_roots_is_fatal() {
        crate::test_links::with_pack_env(|_root| {
            let outside = tempdir().expect("outside");
            let real = outside.path().join("real.json");
            ext_write(&real, EXT_BASE_JSON);
            let work = tempdir().expect("work");
            let link = work.path().join("base.json");
            crate::test_links::make_file_link(&link, &real);
            crate::test_links::assert_is_link(&link);
            let child = work.path().join("child.json");
            ext_write(
                &child,
                r#"{ "extends": ["base"], "meta": { "name": "c" } }"#,
            );

            let text = ext_expect_err(load_profile_from_path(&child), "sibling link outside");
            assert!(text.contains("base"), "names the entry: {text}");
            assert!(text.contains("outside allowed roots"), "{text}");
        });
    }

    #[test]
    fn extends_junction_parent_in_root_resolves() {
        crate::test_links::with_pack_env(|_root| {
            let outer = tempdir().expect("outer");
            let real_dir = outer.path().join("real");
            std::fs::create_dir_all(&real_dir).expect("mkdir real");
            ext_write(&real_dir.join("base.json"), EXT_BASE_JSON);
            ext_write(
                &real_dir.join("child.json"),
                r#"{ "extends": ["base"], "meta": { "name": "c" } }"#,
            );
            let linked = outer.path().join("linked");
            crate::test_links::make_dir_link(&linked, &real_dir);
            crate::test_links::assert_is_link(&linked);

            let profile = load_profile_from_path(&linked.join("child.json")).expect("resolves");
            assert!(profile
                .filesystem
                .allow
                .contains(&"/tmp/ext-base".to_string()));
        });
    }

    /// Install a store pack whose `profiles/` dir holds `files`, and return
    /// that profiles dir.
    fn ext_store_profiles(files: &[(&str, &str)]) -> PathBuf {
        let pack = crate::test_links::write_test_pack("ns", "pk", Some("seed"), false);
        let dir = pack.join("profiles");
        for (name, body) in files {
            ext_write(&dir.join(name), body);
        }
        dir
    }

    #[test]
    fn extends_pack_store_symlink_profile_allowed() {
        crate::test_links::with_pack_env(|_root| {
            let store_profiles = ext_store_profiles(&[
                (
                    "entry.json",
                    r#"{ "extends": ["other"], "meta": { "name": "entry" } }"#,
                ),
                ("other.json", EXT_BASE_JSON),
            ]);
            let user_dir = user_profile_dir().expect("user dir");
            std::fs::create_dir_all(&user_dir).expect("mkdir user dir");
            let link = user_dir.join("entry.json");
            crate::test_links::make_file_link(&link, &store_profiles.join("entry.json"));
            crate::test_links::assert_is_link(&link);

            let profile = load_profile("entry").expect("pull-style layout resolves");
            assert!(profile
                .filesystem
                .allow
                .contains(&"/tmp/ext-base".to_string()));
        });
    }

    #[test]
    fn user_profile_extends_resolves_siblings_from_own_canonical_dir() {
        // #1571: a user-profile link into the store resolves its OWN nested
        // extends from its canonical directory.
        crate::test_links::with_pack_env(|_root| {
            let store_profiles = ext_store_profiles(&[
                (
                    "mid.json",
                    r#"{ "extends": ["leaf"], "meta": { "name": "mid" } }"#,
                ),
                ("leaf.json", EXT_BASE_JSON),
            ]);
            let user_dir = user_profile_dir().expect("user dir");
            std::fs::create_dir_all(&user_dir).expect("mkdir user dir");
            let link = user_dir.join("mid.json");
            crate::test_links::make_file_link(&link, &store_profiles.join("mid.json"));
            crate::test_links::assert_is_link(&link);

            let work = tempdir().expect("work");
            let child = work.path().join("child.json");
            ext_write(&child, r#"{ "extends": ["mid"], "meta": { "name": "c" } }"#);

            let profile = load_profile_from_path(&child).expect("nested sibling resolves");
            assert!(profile
                .filesystem
                .allow
                .contains(&"/tmp/ext-base".to_string()));
        });
    }

    #[test]
    fn draft_extends_not_used_as_sibling_context() {
        // #1702: drafts never supply sibling bases.
        crate::test_links::with_pack_env(|_root| {
            let draft_dir = user_profile_draft_dir().expect("draft dir");
            std::fs::create_dir_all(&draft_dir).expect("mkdir draft dir");
            ext_write(&draft_dir.join("draftbase.json"), EXT_BASE_JSON);
            let child = draft_dir.join("draftchild.json");
            ext_write(
                &child,
                r#"{ "extends": ["draftbase"], "meta": { "name": "c" } }"#,
            );

            let text = ext_expect_err(load_profile_from_path(&child), "draft sibling");
            assert!(text.contains("draftbase"), "{text}");
            assert!(text.contains("not found"), "{text}");
        });
    }

    #[test]
    fn draft_dir_prefix_sibling_is_not_under_draft_dir() {
        crate::test_links::with_pack_env(|_root| {
            let draft_dir = user_profile_draft_dir().expect("draft dir");
            std::fs::create_dir_all(&draft_dir).expect("mkdir draft dir");
            let evil = draft_dir
                .parent()
                .expect("parent")
                .join("profile-drafts-evil");
            std::fs::create_dir_all(&evil).expect("mkdir evil");
            assert!(is_under_user_profile_draft_dir(&draft_dir));
            assert!(is_under_user_profile_draft_dir(&draft_dir.join("x.json")));
            assert!(
                !is_under_user_profile_draft_dir(&evil),
                "lexical prefix must not match"
            );
        });
    }

    #[test]
    fn extends_roots_include_user_profiles_dir_without_own_dir() {
        // The user profiles dir is an allowed root on its own: with no own
        // directory in play, a candidate inside it resolves, one outside does not.
        crate::test_links::with_pack_env(|_root| {
            let user_dir = user_profile_dir().expect("user dir");
            std::fs::create_dir_all(&user_dir).expect("mkdir user dir");
            let inside = user_dir.join("inside.json");
            ext_write(&inside, EXT_BASE_JSON);
            let resolved = extends_target_within_roots("inside", None, &inside, Path::new(""))
                .expect("user dir is an allowed root");
            assert!(resolved.ends_with("inside.json"));

            let outside = tempdir().expect("outside");
            let stray = outside.path().join("stray.json");
            ext_write(&stray, EXT_BASE_JSON);
            let text = ext_expect_err(
                extends_target_within_roots("stray", None, &stray, Path::new(""))
                    .map(|_| unreachable_profile()),
                "outside the user dir",
            );
            assert!(text.contains("outside allowed roots"), "{text}");
        });
    }

    #[test]
    fn extends_roots_never_include_a_draft_own_dir() {
        // #1702: even when the draft directory is the extending profile's own
        // directory, it must not become an allowed root.
        crate::test_links::with_pack_env(|_root| {
            let draft_dir = user_profile_draft_dir().expect("draft dir");
            std::fs::create_dir_all(&draft_dir).expect("mkdir draft dir");
            let candidate = draft_dir.join("draftbase.json");
            ext_write(&candidate, EXT_BASE_JSON);
            let text = ext_expect_err(
                extends_target_within_roots("draftbase", None, &candidate, &draft_dir)
                    .map(|_| unreachable_profile()),
                "draft own dir",
            );
            assert!(text.contains("outside allowed roots"), "{text}");
        });
    }

    /// Helper so `ext_expect_err` (which takes a `Result<Profile>`) can be used
    /// for path-returning calls: a resolved path is itself the failure.
    fn unreachable_profile() -> Profile {
        panic!("the extends target resolved but was expected to be rejected")
    }

    #[test]
    fn extends_error_names_entry_and_profile() {
        crate::test_links::with_pack_env(|_root| {
            let outside = tempdir().expect("outside");
            let real = outside.path().join("real.json");
            ext_write(&real, EXT_BASE_JSON);
            let work = tempdir().expect("work");
            crate::test_links::make_file_link(&work.path().join("entryname.json"), &real);
            let child = work.path().join("requester.json");
            ext_write(
                &child,
                r#"{ "extends": ["entryname"], "meta": { "name": "c" } }"#,
            );

            let text = ext_expect_err(load_profile_from_path(&child), "error text");
            assert!(text.contains("entryname"), "entry named: {text}");
            assert!(text.contains("requester.json"), "profile named: {text}");
            assert!(text.contains("outside allowed roots"), "{text}");
        });
    }

    #[test]
    fn test_network_profile_deserialization_distinguishes_absent_null_and_value() {
        let absent: Profile = serde_json::from_str(r#"{ "meta": { "name": "absent" } }"#)
            .expect("parse absent profile");
        assert_eq!(absent.network.network_profile, InheritableValue::Inherit);

        let cleared: Profile = serde_json::from_str(
            r#"{
                "meta": { "name": "cleared" },
                "network": { "network_profile": null }
            }"#,
        )
        .expect("parse cleared profile");
        assert_eq!(cleared.network.network_profile, InheritableValue::Clear);

        let set: Profile = serde_json::from_str(
            r#"{
                "meta": { "name": "set" },
                "network": { "network_profile": "developer" }
            }"#,
        )
        .expect("parse profile with network profile");
        assert_eq!(
            set.network.network_profile,
            InheritableValue::Set("developer".to_string())
        );
    }

    #[test]
    fn test_top_level_schema_field_allowed_in_profile() {
        let profile: Profile = serde_json::from_str(
            r#"{
                "$schema": "https://nono.sh/schemas/nono-profile.schema.json",
                "meta": { "name": "schema-ok" }
            }"#,
        )
        .expect("top-level $schema must be accepted");

        assert_eq!(profile.meta.name, "schema-ok");
    }

    #[test]
    fn test_unknown_fields_rejected_in_profile() {
        // A typo like "add_deny_acces" (missing 's') must be caught at parse
        // time. For a security tool, silently discarding unknown keys means a
        // single typo can void an entire security policy with no feedback.
        let json = r#"{
            "meta": { "name": "typo-test" },
            "policy": {
                "add_deny_acces": ["~/.local/state"]
            }
        }"#;
        let result: std::result::Result<Profile, _> = serde_json::from_str(json);
        assert!(
            result.is_err(),
            "unknown field 'add_deny_acces' must be rejected, not silently ignored"
        );
    }

    #[test]
    fn test_unknown_fields_rejected_in_top_level_profile() {
        // Unknown top-level keys must also be rejected.
        let json = r#"{
            "meta": { "name": "top-level-typo" },
            "polcy": {
                "add_deny_access": ["~/.local/state"]
            }
        }"#;
        let result: std::result::Result<Profile, _> = serde_json::from_str(json);
        assert!(
            result.is_err(),
            "unknown top-level field 'polcy' must be rejected, not silently ignored"
        );
    }

    #[test]
    fn test_policy_patch_deserialization() {
        let profile: Profile = serde_json::from_str(
            r#"{
                "meta": { "name": "patchy" },
                "policy": {
                    "exclude_groups": ["deny_shell_configs"],
                    "add_allow_read": ["/tmp/read"],
                    "add_allow_write": ["/tmp/write"],
                    "add_allow_readwrite": ["/tmp/rw"],
                    "add_deny_access": ["/tmp/deny"],
                    "bypass_protection": ["~/.docker"]
                }
            }"#,
        )
        .expect("parse profile with policy patch");

        assert_eq!(profile.policy.exclude_groups, vec!["deny_shell_configs"]);
        assert_eq!(profile.policy.add_allow_read, vec!["/tmp/read"]);
        assert_eq!(profile.policy.add_allow_write, vec!["/tmp/write"]);
        assert_eq!(profile.policy.add_allow_readwrite, vec!["/tmp/rw"]);
        assert_eq!(profile.policy.add_deny_access, vec!["/tmp/deny"]);
        assert_eq!(profile.policy.bypass_protection, vec!["~/.docker"]);
    }

    #[test]
    fn test_network_config_accepts_verb_noun_collection_aliases() {
        let profile: Profile = serde_json::from_str(
            r#"{
                "meta": { "name": "aliases" },
                "network": {
                    "block": true,
                    "allow_proxy": ["api.openai.com"],
                    "allow_port": [3000],
                    "external_proxy": "squid.corp:3128"
                }
            }"#,
        )
        .expect("parse profile with supported aliases");

        assert!(profile.network.block);
        assert_eq!(
            profile.network.allow_domain,
            vec![AllowDomainEntry::Plain("api.openai.com".to_string())]
        );
        assert_eq!(profile.network.open_port, vec![3000]);
        assert_eq!(
            profile.network.upstream_proxy.as_deref(),
            Some("squid.corp:3128")
        );
    }

    #[test]
    fn test_network_config_serializes_new_names() {
        let profile: Profile = serde_json::from_str(
            r#"{
                "meta": { "name": "canonical" },
                "network": {
                    "allow_domain": ["api.openai.com"],
                    "credentials": ["openai"],
                    "open_port": [3000],
                    "listen_port": [4000],
                    "upstream_proxy": "squid.corp:3128",
                    "upstream_bypass": ["internal.corp"]
                }
            }"#,
        )
        .expect("parse profile with canonical names");

        let serialized = serde_json::to_value(&profile).expect("serialize profile");
        let network = serialized["network"].as_object().expect("network object");

        assert!(network.contains_key("allow_domain"));
        assert!(network.contains_key("credentials"));
        assert!(network.contains_key("open_port"));
        assert!(network.contains_key("listen_port"));
        assert!(network.contains_key("upstream_proxy"));
        assert!(network.contains_key("upstream_bypass"));
    }

    #[test]
    fn test_extends_can_clear_inherited_network_profile_with_null() {
        let dir = tempfile::tempdir().expect("tmpdir");
        let profile_path = dir.path().join("claude-code-netopen.json");
        std::fs::write(
            &profile_path,
            r#"{
                "meta": { "name": "claude-code-netopen" },
                "extends": "claude-code",
                "network": { "network_profile": null }
            }"#,
        )
        .expect("write profile");

        let profile = load_profile_from_path(&profile_path).expect("load profile");
        assert_eq!(profile.network.resolved_network_profile(), None);
        // Upstream 72bcfd66: has_proxy_flags() removed; proxy activation via prepare_proxy_launch_options.
        assert!(
            profile
                .filesystem
                .allow
                .iter()
                .any(|path| path == "$HOME/.claude"),
            "expected filesystem grants from claude-code to still be inherited",
        );
    }

    #[test]
    fn test_signal_mode_allow_same_sandbox_deserializes() {
        let json = r#"{
            "meta": { "name": "sig-test" },
            "filesystem": { "allow": ["/tmp"] },
            "security": { "signal_mode": "allow_same_sandbox" }
        }"#;
        let dir = tempdir().expect("tmpdir");
        let path = dir.path().join("sig-test.json");
        std::fs::write(&path, json).expect("write profile");
        let profile = load_profile_from_path(&path).expect("parse profile");
        assert_eq!(
            profile.security.signal_mode,
            Some(ProfileSignalMode::AllowSameSandbox)
        );
    }

    #[test]
    fn test_security_config_process_info_mode_deserializes() {
        let json = r#"{
            "meta": { "name": "ps-test" },
            "filesystem": { "allow": ["/tmp"] },
            "security": { "process_info_mode": "allow_same_sandbox" }
        }"#;
        let dir = tempdir().expect("tmpdir");
        let path = dir.path().join("ps-test.json");
        std::fs::write(&path, json).expect("write profile");
        let profile = load_profile_from_path(&path).expect("parse profile");
        assert_eq!(
            profile.security.process_info_mode,
            Some(ProfileProcessInfoMode::AllowSameSandbox)
        );
    }

    #[test]
    fn test_security_config_process_info_mode_defaults_none() {
        let json = r#"{ "meta": { "name": "no-pim" }, "filesystem": { "allow": ["/tmp"] } }"#;
        let dir = tempdir().expect("tmpdir");
        let path = dir.path().join("no-pim.json");
        std::fs::write(&path, json).expect("write profile");
        let profile = load_profile_from_path(&path).expect("parse profile");
        assert!(profile.security.process_info_mode.is_none());
    }

    #[test]
    fn test_security_config_process_info_mode_allow_all() {
        let json = r#"{
            "meta": { "name": "pim-alias" },
            "filesystem": { "allow": ["/tmp"] },
            "security": { "process_info_mode": "allow_all" }
        }"#;
        let dir = tempdir().expect("tmpdir");
        let path = dir.path().join("pim-alias.json");
        std::fs::write(&path, json).expect("write profile");
        let profile = load_profile_from_path(&path).expect("parse profile");
        assert_eq!(
            profile.security.process_info_mode,
            Some(ProfileProcessInfoMode::AllowAll)
        );
    }

    #[test]
    fn test_security_config_ipc_mode_full_deserializes() {
        let json = r#"{
            "meta": { "name": "ipc-test" },
            "filesystem": { "allow": ["/tmp"] },
            "security": { "ipc_mode": "full" }
        }"#;
        let dir = tempdir().expect("tmpdir");
        let path = dir.path().join("ipc-test.json");
        std::fs::write(&path, json).expect("write profile");
        let profile = load_profile_from_path(&path).expect("parse profile");
        assert_eq!(profile.security.ipc_mode, Some(ProfileIpcMode::Full));
    }

    #[test]
    fn test_security_config_ipc_mode_defaults_none() {
        let json = r#"{ "meta": { "name": "no-ipc" }, "filesystem": { "allow": ["/tmp"] } }"#;
        let dir = tempdir().expect("tmpdir");
        let path = dir.path().join("no-ipc.json");
        std::fs::write(&path, json).expect("write profile");
        let profile = load_profile_from_path(&path).expect("parse profile");
        assert!(profile.security.ipc_mode.is_none());
    }

    #[test]
    fn test_security_config_ipc_mode_shared_memory_only() {
        let json = r#"{
            "meta": { "name": "ipc-shm" },
            "filesystem": { "allow": ["/tmp"] },
            "security": { "ipc_mode": "shared_memory_only" }
        }"#;
        let dir = tempdir().expect("tmpdir");
        let path = dir.path().join("ipc-shm.json");
        std::fs::write(&path, json).expect("write profile");
        let profile = load_profile_from_path(&path).expect("parse profile");
        assert_eq!(
            profile.security.ipc_mode,
            Some(ProfileIpcMode::SharedMemoryOnly)
        );
    }

    fn parse_redaction_profile(extra: &str) -> Result<Profile> {
        let json =
            format!(r#"{{"meta":{{"name":"redact-test"}},"diagnostics":{{"redaction":{extra}}}}}"#);
        parse_profile_bytes(json.as_bytes())
    }

    #[test]
    fn redaction_extra_env_vars_malformed_fatal_at_file_load() {
        // The file-backed loader (`parse_profile_file`) validates independently
        // of the byte loader; both must reject a malformed pattern.
        let dir = tempfile::tempdir().expect("tmpdir");
        for (idx, bad) in ["", "A B", "A=B"].into_iter().enumerate() {
            let path = dir.path().join(format!("bad{idx}.json"));
            std::fs::write(
                &path,
                format!(
                    r#"{{"meta":{{"name":"redact-file"}},"diagnostics":{{"redaction":{{"extra_env_vars":["{bad}"]}}}}}}"#
                ),
            )
            .expect("write");
            let err = parse_profile_file(&path)
                .expect_err("malformed pattern must be fatal")
                .to_string();
            assert!(err.contains("extra_env_vars"), "error: {err}");
        }
    }

    #[test]
    fn redaction_extra_env_vars_load() {
        let profile = parse_redaction_profile(r#"{"extra_env_vars":["MYAPP_*_SECRET"]}"#)
            .expect("profile loads");
        assert_eq!(
            profile.diagnostics.redaction.extra_env_vars,
            vec!["MYAPP_*_SECRET".to_string()]
        );
    }

    #[test]
    fn redaction_extra_env_vars_merge_unions_and_dedups() {
        let mut base = base_profile();
        base.diagnostics.redaction.extra_env_vars = vec!["A_*".to_string(), "B_*".to_string()];
        let mut child = child_profile();
        child.diagnostics.redaction.extra_env_vars = vec!["B_*".to_string(), "C_*".to_string()];
        let merged = merge_profiles(base, child);
        assert_eq!(
            merged.diagnostics.redaction.extra_env_vars,
            vec!["A_*".to_string(), "B_*".to_string(), "C_*".to_string()]
        );
    }

    #[test]
    fn redaction_extra_env_vars_malformed_fatal_at_load() {
        for bad in ["", "A B"] {
            let err = parse_redaction_profile(&format!(r#"{{"extra_env_vars":["{bad}"]}}"#))
                .expect_err("malformed pattern must be fatal")
                .to_string();
            assert!(err.contains("extra_env_vars"), "error: {err}");
        }
    }

    #[test]
    fn redaction_rejects_unknown_keys() {
        assert!(parse_redaction_profile(r#"{"extra_env_vars":[],"bogus":1}"#).is_err());
    }

    #[test]
    fn schema_documents_diagnostics_redaction() {
        let schema: serde_json::Value =
            serde_json::from_str(crate::config::embedded::embedded_profile_schema())
                .expect("schema is valid JSON");
        let prop = &schema["definitions"]["DiagnosticsConfig"]["properties"]["redaction"]
            ["properties"]["extra_env_vars"];
        let prop = if prop.is_null() {
            &schema["$defs"]["DiagnosticsConfig"]["properties"]["redaction"]["properties"]
                ["extra_env_vars"]
        } else {
            prop
        };
        assert_eq!(prop["type"], "array");
    }

    // --- JSON Schema validation tests ---

    /// Helper: validate a JSON string against the embedded profile schema.
    fn validate_against_schema(json_str: &str) -> std::result::Result<(), String> {
        let schema_str = crate::config::embedded::embedded_profile_schema();
        let schema: serde_json::Value =
            serde_json::from_str(schema_str).expect("schema is valid JSON");
        let instance: serde_json::Value =
            serde_json::from_str(json_str).expect("instance is valid JSON");
        let validator = jsonschema::validator_for(&schema).expect("schema compiles");
        let errors: Vec<_> = validator.iter_errors(&instance).collect();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors
                .iter()
                .map(|e| format!("{} at {}", e, e.instance_path()))
                .collect::<Vec<_>>()
                .join("; "))
        }
    }

    #[test]
    fn test_schema_validates_extends_as_string() {
        let json = r#"{
            "extends": "default",
            "meta": { "name": "str-extends" },
            "filesystem": { "allow": ["/tmp/test"] }
        }"#;
        validate_against_schema(json)
            .expect("extends as a single string should pass schema validation");
    }

    #[test]
    fn test_schema_validates_extends_as_array() {
        let json = r#"{
            "extends": ["default", "claude-code"],
            "meta": { "name": "arr-extends" },
            "filesystem": { "allow": ["/tmp/test"] }
        }"#;
        validate_against_schema(json)
            .expect("extends as an array of strings should pass schema validation");
    }

    #[test]
    fn test_schema_validates_extends_single_element_array() {
        let json = r#"{
            "extends": ["default"],
            "meta": { "name": "single-arr" }
        }"#;
        validate_against_schema(json)
            .expect("extends as single-element array should pass schema validation");
    }

    #[test]
    fn test_schema_rejects_extends_empty_array() {
        let json = r#"{
            "extends": [],
            "meta": { "name": "empty-arr" }
        }"#;
        let result = validate_against_schema(json);
        assert!(
            result.is_err(),
            "empty extends array should fail schema validation"
        );
    }

    #[test]
    fn test_schema_rejects_extends_numeric() {
        let json = r#"{
            "extends": 42,
            "meta": { "name": "bad-extends" }
        }"#;
        let result = validate_against_schema(json);
        assert!(
            result.is_err(),
            "numeric extends should fail schema validation"
        );
    }

    #[test]
    fn test_schema_rejects_extends_array_of_non_strings() {
        let json = r#"{
            "extends": [1, 2],
            "meta": { "name": "bad-arr" }
        }"#;
        let result = validate_against_schema(json);
        assert!(
            result.is_err(),
            "array of ints should fail schema validation"
        );
    }

    #[test]
    fn test_schema_validates_absent_extends() {
        let json = r#"{
            "meta": { "name": "no-extends" },
            "filesystem": { "allow": ["/tmp"] }
        }"#;
        validate_against_schema(json).expect("absent extends should pass schema validation");
    }

    #[test]
    fn test_schema_validates_full_profile() {
        let json = r#"{
            "extends": ["default"],
            "meta": {
                "name": "full-test",
                "version": "1.0.0",
                "description": "A test profile",
                "author": "test"
            },
            "security": {
                "groups": ["git_config", "node_runtime"],
                "signal_mode": "isolated",
                "capability_elevation": false
            },
            "filesystem": {
                "allow": ["/tmp/project"],
                "read": ["/etc"],
                "allow_file": ["/tmp/config.json"]
            },
            "policy": {
                "exclude_groups": ["dangerous_commands"],
                "add_allow_read": ["/opt/data"],
                "bypass_protection": ["/etc/hosts"]
            },
            "network": {
                "block": false,
                "network_profile": "anthropic",
                "proxy_allow": ["extra.example.com"],
                "allow_port": [8080]
            },
            "workdir": { "access": "readwrite" },
            "undo": {
                "exclude_patterns": ["node_modules"],
                "exclude_globs": ["*.tmp"]
            }
        }"#;
        // Plan 36-01d: schema now accepts `bypass_protection` (canonical key per
        // upstream f0abd413 v0.47.0). The legacy `override_deny` key is still
        // accepted per D-36-B3 indefinite alias acceptance.
        validate_against_schema(json)
            .expect("full profile with canonical bypass_protection should pass schema validation");
    }

    // ============================================================================
    // NET-02 (Phase 113) — SPIFFE schema validation (SC2)
    // ============================================================================

    #[test]
    fn test_schema_validates_spiffe_custom_credential() {
        let json = r#"{
            "meta": { "name": "spiffe-test" },
            "network": {
                "custom_credentials": {
                    "inventory": {
                        "upstream": "https://inventory.internal.example",
                        "spiffe": {
                            "type": "jwt",
                            "workload_api_socket": "/run/spire/agent.sock",
                            "audience": ["x"]
                        }
                    }
                }
            }
        }"#;
        validate_against_schema(json)
            .expect("custom credential with a valid spiffe block should pass schema validation");
    }

    #[test]
    fn test_schema_rejects_spiffe_missing_workload_api_socket() {
        let json = r#"{
            "meta": { "name": "spiffe-invalid" },
            "network": {
                "custom_credentials": {
                    "inventory": {
                        "upstream": "https://inventory.internal.example",
                        "spiffe": {
                            "type": "jwt",
                            "audience": ["x"]
                        }
                    }
                }
            }
        }"#;
        let result = validate_against_schema(json);
        assert!(
            result.is_err(),
            "spiffe block missing workload_api_socket should fail schema validation"
        );
    }

    /// Property names of a `$defs` entry in the embedded profile schema.
    fn schema_def_properties(def: &str) -> std::collections::BTreeSet<String> {
        let schema: serde_json::Value =
            serde_json::from_str(crate::config::embedded::embedded_profile_schema())
                .expect("schema is valid JSON");
        schema["$defs"][def]["properties"]
            .as_object()
            .unwrap_or_else(|| panic!("schema $defs.{def}.properties missing"))
            .keys()
            .cloned()
            .collect()
    }

    #[test]
    fn schema_covers_custom_credential_fields() {
        // Serialized keys track the Rust model (every field serializes, `None`
        // as null), so a field added to the model without a schema entry fails.
        let cred_json = serde_json::to_value(header_cred_builder()).expect("serialize cred");
        let cred_fields: Vec<String> = cred_json
            .as_object()
            .expect("cred is an object")
            .keys()
            .cloned()
            .collect();
        let schema_cred = schema_def_properties("CustomCredentialDef");
        for f in &cred_fields {
            assert!(
                schema_cred.contains(f),
                "schema $defs.CustomCredentialDef is missing model field '{f}'"
            );
        }

        let oauth_json = serde_json::to_value(assertion_oauth2("", "")).expect("serialize oauth2");
        let schema_oauth = schema_def_properties("OAuth2Config");
        for f in oauth_json.as_object().expect("oauth2 is an object").keys() {
            assert!(
                schema_oauth.contains(f),
                "schema $defs.OAuth2Config is missing model field '{f}'"
            );
        }
    }

    #[test]
    fn schema_keyring_uri_documented() {
        let schema: serde_json::Value =
            serde_json::from_str(crate::config::embedded::embedded_profile_schema())
                .expect("schema is valid JSON");
        let desc = schema["$defs"]["CustomCredentialDef"]["properties"]["credential_key"]
            ["description"]
            .as_str()
            .expect("credential_key description");
        assert!(desc.contains("keyring://"), "{desc}");
        let env_desc = schema["$defs"]["CustomCredentialDef"]["properties"]["env_var"]
            ["description"]
            .as_str()
            .expect("env_var description");
        assert!(env_desc.contains("keyring://"), "{env_desc}");
    }

    #[test]
    fn test_schema_validates_oauth2_client_assertion() {
        let json = r#"{
            "meta": { "name": "oauth2-assertion-test" },
            "network": {
                "custom_credentials": {
                    "vendor": {
                        "upstream": "https://vendor.internal.example",
                        "auth": {
                            "token_url": "https://auth.example.com/oauth/token",
                            "client_assertion": {
                                "type": "spiffe_jwt",
                                "workload_api_socket": "/run/spire/agent.sock",
                                "audience": ["auth.example.com"]
                            }
                        }
                    }
                }
            }
        }"#;
        validate_against_schema(json).expect(
            "oauth2 auth with client_assertion and no client_id/client_secret should pass schema validation",
        );
    }

    // ============================================================================
    // SEC-02 (Phase 114, D-13) — declarative OAuth capture schema validation
    // ============================================================================

    #[test]
    fn test_schema_validates_capture_custom_credential() {
        let json = r#"{
            "meta": { "name": "capture-test" },
            "network": {
                "custom_credentials": {
                    "oauth-provider": {
                        "upstream": "https://oauth.internal.example",
                        "capture": {
                            "response_fields": [
                                { "path": "access_token", "kind": "opaque" }
                            ]
                        }
                    }
                }
            }
        }"#;
        validate_against_schema(json)
            .expect("custom credential with a valid capture block should pass schema validation");
    }

    #[test]
    fn test_schema_rejects_capture_empty_response_fields() {
        let json = r#"{
            "meta": { "name": "capture-invalid-empty" },
            "network": {
                "custom_credentials": {
                    "oauth-provider": {
                        "upstream": "https://oauth.internal.example",
                        "capture": {
                            "response_fields": []
                        }
                    }
                }
            }
        }"#;
        let result = validate_against_schema(json);
        assert!(
            result.is_err(),
            "capture.response_fields present-but-empty should fail schema validation (minItems: 1, defense-in-depth alongside the Rust-level validate_capture_config check)"
        );
    }

    #[test]
    fn test_schema_rejects_capture_invalid_response_field_kind() {
        let json = r#"{
            "meta": { "name": "capture-invalid-kind" },
            "network": {
                "custom_credentials": {
                    "oauth-provider": {
                        "upstream": "https://oauth.internal.example",
                        "capture": {
                            "response_fields": [
                                { "path": "access_token", "kind": "invalid_kind" }
                            ]
                        }
                    }
                }
            }
        }"#;
        let result = validate_against_schema(json);
        assert!(
            result.is_err(),
            "capture.response_fields[].kind with an unrecognized value should fail schema validation (enum enforcement)"
        );
    }

    // ============================================================================
    // NETH-05 (Phase 122 plan 10, D-14/D-15) - per-route rate limit on profiles
    // ============================================================================

    fn rate_limit_profile_json(limit: &str) -> String {
        format!(
            r#"{{
                "meta": {{ "name": "rl-test" }},
                "network": {{
                    "custom_credentials": {{
                        "inventory": {{
                            "upstream": "https://inventory.internal.example",
                            "credential_key": "env://RATE_LIMIT_NEEDLE_SECRET_VALUE",
                            "rate_limit": {limit}
                        }}
                    }}
                }}
            }}"#
        )
    }

    fn load_rate_limit_profile(limit: &str) -> Result<Profile> {
        let dir = tempdir().expect("tmpdir");
        let path = dir.path().join("rl-test.json");
        std::fs::write(&path, rate_limit_profile_json(limit)).expect("write profile");
        load_profile_from_path(&path)
    }

    #[test]
    fn neth05_profile_rate_limit_parses_and_defaults_burst() {
        let profile = load_rate_limit_profile(r#"{ "requests_per_minute": 60, "burst": 10 }"#)
            .expect("valid rate limit loads");
        let limit = profile.network.custom_credentials["inventory"]
            .rate_limit
            .clone()
            .expect("rate_limit parsed");
        assert_eq!(limit.requests_per_minute, 60);
        assert_eq!(limit.burst, 10);

        let profile =
            load_rate_limit_profile(r#"{ "requests_per_minute": 60 }"#).expect("burst is optional");
        let limit = profile.network.custom_credentials["inventory"]
            .rate_limit
            .clone()
            .expect("rate_limit parsed");
        assert_eq!(limit.burst, 60);
    }

    #[test]
    fn neth05_profile_rate_limit_rejects_out_of_range_values() {
        for (label, limit) in [
            ("zero rpm", r#"{ "requests_per_minute": 0, "burst": 5 }"#),
            ("zero burst", r#"{ "requests_per_minute": 5, "burst": 0 }"#),
            (
                "rpm over cap",
                r#"{ "requests_per_minute": 6001, "burst": 5 }"#,
            ),
            (
                "burst over cap",
                r#"{ "requests_per_minute": 5, "burst": 601 }"#,
            ),
        ] {
            let err = load_rate_limit_profile(limit)
                .expect_err(&format!("{label} must fail profile load"));
            let text = err.to_string();
            assert!(
                text.contains("inventory"),
                "{label}: error must name the route id, got: {text}"
            );
            assert!(
                text.contains("requests_per_minute") || text.contains("burst"),
                "{label}: error must name the field, got: {text}"
            );
        }
    }

    #[test]
    fn neth05_profile_rate_limit_rejects_unknown_and_negative() {
        assert!(
            load_rate_limit_profile(r#"{ "requests_per_minute": 5, "bogus": 1 }"#).is_err(),
            "unknown keys under rate_limit must be rejected"
        );
        assert!(
            load_rate_limit_profile(r#"{ "requests_per_minute": -5 }"#).is_err(),
            "negative values must be rejected"
        );
    }

    #[test]
    fn neth05_profile_rate_limit_error_never_leaks_credential_text() {
        let err = load_rate_limit_profile(r#"{ "requests_per_minute": 0, "burst": 5 }"#)
            .expect_err("zero rpm must fail");
        let text = err.to_string();
        assert!(
            !text.contains("RATE_LIMIT_NEEDLE_SECRET_VALUE"),
            "rate limit error leaked credential reference: {text}"
        );
        assert!(
            !text.contains("env://"),
            "rate limit error leaked credential URI: {text}"
        );
    }

    #[test]
    fn neth05_profile_rate_limit_validate_function_rejects_bad_limit() {
        // The function `nono profile validate` and every load path call.
        let mut profile = Profile::default();
        let mut cred = header_cred_builder();
        cred.rate_limit = Some(nono_proxy::rate_limit::RouteRateLimitConfig {
            requests_per_minute: 0,
            burst: 1,
        });
        profile
            .network
            .custom_credentials
            .insert("inventory".to_string(), cred);
        assert!(validate_profile_custom_credentials(&profile).is_err());
    }

    /// A misspelled key beside `rate_limit` must be a load error, not a
    /// silently dropped (unlimited) route.
    #[test]
    fn neth05_misspelled_rate_limit_key_is_a_load_error() {
        let json = rate_limit_profile_json(r#"{ "requests_per_minute": 5 }"#)
            .replace("\"rate_limit\"", "\"rate_limt\"");
        let dir = tempdir().expect("tmpdir");
        let path = dir.path().join("rl-typo.json");
        std::fs::write(&path, json).expect("write");
        assert!(
            load_profile_from_path(&path).is_err(),
            "unknown key on a custom credential must fail load"
        );
    }

    const NETH05_BAD_LIMIT: &str = r#"{ "requests_per_minute": 0, "burst": 5 }"#;

    /// D-15: the bytes (pack-sourced) loader runs the same gate.
    #[test]
    fn neth05_profile_rate_limit_rejected_on_bytes_loader() {
        let json = rate_limit_profile_json(NETH05_BAD_LIMIT);
        assert!(
            parse_profile_bytes(json.as_bytes()).is_err(),
            "parse_profile_bytes must validate rate_limit bounds"
        );
    }

    /// D-15: the raw file loader runs the same gate (before extends resolution).
    #[test]
    fn neth05_profile_rate_limit_rejected_on_raw_file_loader() {
        let dir = tempdir().expect("tmpdir");
        let path = dir.path().join("rl-raw.json");
        std::fs::write(&path, rate_limit_profile_json(NETH05_BAD_LIMIT)).expect("write");
        assert!(
            parse_profile_file(&path).is_err(),
            "parse_profile_file must validate rate_limit bounds"
        );
    }

    /// D-15: finalize re-validates, so a limit introduced after parse
    /// (platform_overrides / extends merge) cannot bypass the gate.
    #[test]
    fn neth05_profile_rate_limit_rejected_by_finalize() {
        let mut profile = Profile::default();
        let mut cred = header_cred_builder();
        cred.rate_limit = Some(nono_proxy::rate_limit::RouteRateLimitConfig {
            requests_per_minute: 6001,
            burst: 1,
        });
        profile
            .network
            .custom_credentials
            .insert("inventory".to_string(), cred);
        assert!(finalize_profile(profile).is_err());
    }

    /// An override that states no limit inherits the base's limit.
    #[test]
    fn neth05_merge_inherits_base_rate_limit() {
        let mut base = header_cred_builder();
        base.rate_limit = Some(nono_proxy::rate_limit::RouteRateLimitConfig {
            requests_per_minute: 30,
            burst: 3,
        });
        let child = header_cred_builder();
        let merged = merge_custom_credential_def(base, child);
        assert_eq!(
            merged.rate_limit.map(|l| (l.requests_per_minute, l.burst)),
            Some((30, 3))
        );
    }

    #[test]
    fn neth05_schema_accepts_rate_limit_and_rejects_unknown_keys() {
        let ok = rate_limit_profile_json(r#"{ "requests_per_minute": 60, "burst": 10 }"#);
        validate_against_schema(&ok).expect("rate_limit with known keys passes the schema");
        let bad_key = rate_limit_profile_json(r#"{ "requests_per_minute": 60, "bogus": 1 }"#);
        assert!(
            validate_against_schema(&bad_key).is_err(),
            "unknown key under rate_limit must fail the schema"
        );
        let zero = rate_limit_profile_json(r#"{ "requests_per_minute": 0 }"#);
        assert!(
            validate_against_schema(&zero).is_err(),
            "requests_per_minute below 1 must fail the schema"
        );
    }

    #[test]
    fn test_schema_self_is_valid_json() {
        let schema_str = crate::config::embedded::embedded_profile_schema();
        serde_json::from_str::<serde_json::Value>(schema_str)
            .expect("nono-profile.schema.json must be syntactically valid JSON");
    }

    #[test]
    fn test_schema_validates_builtin_profiles_in_policy_json() {
        // Validate that all built-in profiles in policy.json conform to the schema
        let policy_str = include_str!("../../data/policy.json");
        let policy: serde_json::Value =
            serde_json::from_str(policy_str).expect("policy.json is valid JSON");
        let profiles = policy["profiles"]
            .as_object()
            .expect("profiles is an object");

        for (name, profile_value) in profiles {
            let result = validate_against_schema(
                &serde_json::to_string(profile_value).expect("re-serialize"),
            );
            assert!(
                result.is_ok(),
                "built-in profile '{}' should conform to schema: {}",
                name,
                result.expect_err("already checked is_ok")
            );
        }
    }

    // ============================================================================
    // file:// credential key validation tests
    // ============================================================================

    #[test]
    fn test_validate_custom_credential_file_uri_accepted() {
        let cred = CustomCredentialDef {
            rate_limit: None,
            spiffe: None,
            capture: None,
            upstream: "https://api.example.com".to_string(),
            credential_key: Some("file:///run/secrets/api-token".to_string()),
            auth: None,
            inject_mode: Some(InjectMode::Header),
            inject_header: Some("Authorization".to_string()),
            credential_format: Some("Bearer {}".to_string()),
            path_pattern: None,
            path_replacement: None,
            query_param_name: None,
            endpoint_rules: vec![],
            env_var: Some("EXAMPLE_API_KEY".to_string()),
            tls_ca: None,
            aws_auth: None,
        };
        assert!(
            validate_custom_credential("example", &cred).is_ok(),
            "file:// URI with env_var should be accepted"
        );
    }

    #[test]
    fn test_validate_custom_credential_file_uri_requires_env_var() {
        let cred = CustomCredentialDef {
            rate_limit: None,
            spiffe: None,
            capture: None,
            upstream: "https://api.example.com".to_string(),
            credential_key: Some("file:///run/secrets/api-token".to_string()),
            auth: None,
            inject_mode: Some(InjectMode::Header),
            inject_header: Some("Authorization".to_string()),
            credential_format: Some("Bearer {}".to_string()),
            path_pattern: None,
            path_replacement: None,
            query_param_name: None,
            endpoint_rules: vec![],
            env_var: None,
            tls_ca: None,
            aws_auth: None,
        };
        let result = validate_custom_credential("example", &cred);
        let err = result.expect_err("file:// URI without env_var should be rejected");
        assert!(
            err.to_string().contains("env_var is required"),
            "error should mention env_var is required, got: {}",
            err
        );
    }

    #[test]
    fn test_validate_custom_credential_file_uri_invalid_rejected() {
        let cred = CustomCredentialDef {
            rate_limit: None,
            spiffe: None,
            capture: None,
            upstream: "https://api.example.com".to_string(),
            credential_key: Some("file://relative/path".to_string()),
            auth: None,
            inject_mode: Some(InjectMode::Header),
            inject_header: Some("Authorization".to_string()),
            credential_format: Some("Bearer {}".to_string()),
            path_pattern: None,
            path_replacement: None,
            query_param_name: None,
            endpoint_rules: vec![],
            env_var: Some("EXAMPLE_API_KEY".to_string()),
            tls_ca: None,
            aws_auth: None,
        };
        let result = validate_custom_credential("example", &cred);
        let err = result.expect_err("file:// URI with relative path should be rejected");
        assert!(
            err.to_string().contains("file://"),
            "error should mention file://, got: {}",
            err
        );
    }

    #[test]
    fn test_validate_custom_credential_file_uri_traversal_rejected() {
        let cred = CustomCredentialDef {
            rate_limit: None,
            spiffe: None,
            capture: None,
            upstream: "https://api.example.com".to_string(),
            credential_key: Some("file:///run/secrets/../../../etc/shadow".to_string()),
            auth: None,
            inject_mode: Some(InjectMode::Header),
            inject_header: Some("Authorization".to_string()),
            credential_format: Some("Bearer {}".to_string()),
            path_pattern: None,
            path_replacement: None,
            query_param_name: None,
            endpoint_rules: vec![],
            env_var: Some("EXAMPLE_API_KEY".to_string()),
            tls_ca: None,
            aws_auth: None,
        };
        let result = validate_custom_credential("example", &cred);
        assert!(
            result.is_err(),
            "file:// URI with path traversal should be rejected"
        );
    }

    #[test]
    fn test_validate_env_credentials_accepts_file_uri() {
        let json_str = r#"{
            "meta": { "name": "test-profile" },
            "env_credentials": {
                "file:///run/secrets/api-token": "API_TOKEN"
            }
        }"#;

        let profile: Profile = serde_json::from_str(json_str).expect("Failed to parse profile");
        assert!(
            validate_env_credential_keys(&profile).is_ok(),
            "valid file:// URI in env_credentials should be accepted"
        );
    }

    #[test]
    fn test_validate_env_credentials_rejects_invalid_file_uri() {
        let json_str = r#"{
            "meta": { "name": "test-profile" },
            "env_credentials": {
                "file://relative/path": "API_TOKEN"
            }
        }"#;

        let profile: Profile = serde_json::from_str(json_str).expect("Failed to parse profile");
        let err = validate_env_credential_keys(&profile).expect_err("should reject");
        assert!(
            err.to_string().contains("file://"),
            "error should mention file://, got: {}",
            err
        );
    }

    #[test]
    fn test_validate_custom_credential_env_uri_accepted() {
        let cred = CustomCredentialDef {
            rate_limit: None,
            spiffe: None,
            capture: None,
            upstream: "https://api.example.com".to_string(),
            credential_key: Some("env://MY_API_TOKEN".to_string()),
            auth: None,
            inject_mode: Some(InjectMode::Header),
            inject_header: Some("Authorization".to_string()),
            credential_format: Some("Bearer {}".to_string()),
            path_pattern: None,
            path_replacement: None,
            query_param_name: None,
            endpoint_rules: vec![],
            env_var: None,
            tls_ca: None,
            aws_auth: None,
        };
        assert!(validate_custom_credential("example", &cred).is_ok());
    }

    #[test]
    fn test_validate_custom_credential_env_uri_dangerous_var_rejected() {
        let cred = CustomCredentialDef {
            rate_limit: None,
            spiffe: None,
            capture: None,
            upstream: "https://api.example.com".to_string(),
            credential_key: Some("env://LD_PRELOAD".to_string()),
            auth: None,
            inject_mode: Some(InjectMode::Header),
            inject_header: Some("Authorization".to_string()),
            credential_format: Some("Bearer {}".to_string()),
            path_pattern: None,
            path_replacement: None,
            query_param_name: None,
            endpoint_rules: vec![],
            env_var: None,
            tls_ca: None,
            aws_auth: None,
        };
        let result = validate_custom_credential("example", &cred);
        assert!(result.is_err(), "env://LD_PRELOAD should be rejected");
    }

    // End-to-end: parse a profile JSON with a file:// custom credential
    #[test]
    fn test_profile_json_with_file_uri_custom_credential_parses() {
        let dir = tempdir().expect("tmpdir");
        let profile_path = dir.path().join("file-cred.json");
        std::fs::write(
            &profile_path,
            r#"{
                "meta": { "name": "file-cred-test" },
                "network": {
                    "custom_credentials": {
                        "my_service": {
                            "upstream": "https://api.example.com",
                            "credential_key": "file:///run/secrets/api-token",
                            "env_var": "MY_API_KEY"
                        }
                    }
                }
            }"#,
        )
        .expect("write profile");

        let profile = parse_profile_file(&profile_path).expect("profile should parse");
        let cred = profile
            .network
            .custom_credentials
            .get("my_service")
            .expect("my_service credential should exist");
        assert_eq!(
            cred.credential_key.as_deref(),
            Some("file:///run/secrets/api-token")
        );
        assert_eq!(cred.env_var, Some("MY_API_KEY".to_string()));
    }

    // ========================================================================
    // Phase 18 AIPC-01 Plan 18-03 Task 2 — capabilities.aipc widening tests
    // ========================================================================

    #[test]
    fn aipc_capabilities_block_parses_valid_tokens() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("aipc-valid.json");
        let json = r#"{
          "meta": { "name": "test-aipc-valid" },
          "capabilities": {
            "aipc": {
              "socket": ["connect", "bind"],
              "pipe": ["read", "write"],
              "job_object": ["query"],
              "event": ["wait", "signal"],
              "mutex": ["wait", "release"]
            }
          }
        }"#;
        std::fs::write(&path, json).expect("write profile");
        let profile = parse_profile_file(&path).expect("parse profile");
        let aipc = profile
            .capabilities
            .aipc
            .as_ref()
            .expect("aipc block present");
        assert_eq!(aipc.socket, vec!["connect".to_string(), "bind".to_string()]);
        assert_eq!(aipc.pipe, vec!["read".to_string(), "write".to_string()]);
        assert_eq!(aipc.job_object, vec!["query".to_string()]);
        assert_eq!(aipc.event, vec!["wait".to_string(), "signal".to_string()]);
        assert_eq!(aipc.mutex, vec!["wait".to_string(), "release".to_string()]);
    }

    #[test]
    fn aipc_unknown_token_rejected_at_parse_time() {
        // Parameterized over all 5 from_token parsers — each must reject an
        // unknown token at parse time with NonoError::ProfileParse and a
        // verbose message naming the offending token.
        let cases: &[(&str, &str, &[&str])] = &[
            (
                "socket",
                "bogus_role",
                &["bogus_role", "socket", "connect, bind, listen"],
            ),
            (
                "pipe",
                "duplex",
                &["duplex", "pipe", "read, write, read+write"],
            ),
            (
                "job_object",
                "kill",
                &["kill", "job_object", "query, set_attributes, terminate"],
            ),
            (
                "event",
                "modify",
                &["modify", "event", "wait, signal, both"],
            ),
            (
                "mutex",
                "acquire",
                &["acquire", "mutex", "wait, release, both"],
            ),
        ];
        for (key, bogus, must_contain) in cases {
            let dir = tempdir().expect("tempdir");
            let path = dir.path().join(format!("aipc-bogus-{key}.json"));
            let json = format!(
                r#"{{
                  "meta": {{ "name": "test-aipc-bogus" }},
                  "capabilities": {{
                    "aipc": {{
                      "{key}": ["{bogus}"]
                    }}
                  }}
                }}"#
            );
            std::fs::write(&path, &json).expect("write profile");
            let err = parse_profile_file(&path)
                .expect_err(&format!("expected ProfileParse for {key}/{bogus}"));
            let msg = err.to_string();
            for needle in *must_contain {
                assert!(
                    msg.contains(needle),
                    "kind {key}: expected error to contain '{needle}', got: {msg}"
                );
            }
        }
    }

    #[test]
    fn aipc_default_inherits_when_block_absent() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("no-aipc.json");
        let json = r#"{ "meta": { "name": "no-aipc-block" } }"#;
        std::fs::write(&path, json).expect("write profile");
        let profile = parse_profile_file(&path).expect("parse profile");
        assert!(
            profile.capabilities.aipc.is_none(),
            "absent capabilities.aipc must yield None, got: {:?}",
            profile.capabilities.aipc
        );
        // resolve_aipc_allowlist returns the hard-coded D-05 defaults
        // verbatim when aipc is None.
        let resolved = profile.resolve_aipc_allowlist().expect("resolve");
        let default = AipcResolvedAllowlist::default();
        assert_eq!(resolved.socket_roles, default.socket_roles);
        assert_eq!(resolved.pipe_directions, default.pipe_directions);
        assert_eq!(resolved.job_object_mask, default.job_object_mask);
        assert_eq!(resolved.event_mask, default.event_mask);
        assert_eq!(resolved.mutex_mask, default.mutex_mask);
    }

    #[test]
    fn resolve_aipc_allowlist_widens_event_mask_with_signal_token() {
        // D-06 widening-only semantic: profile UNIONs with hard-coded default,
        // never narrows. event ["wait"] alone (narrower than default which
        // includes signal) MUST still include the default's signal bit
        // because the union semantic preserves the baseline.
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("event-wait-only.json");
        let json = r#"{
          "meta": { "name": "event-wait-only" },
          "capabilities": { "aipc": { "event": ["wait"] } }
        }"#;
        std::fs::write(&path, json).expect("write profile");
        let profile = parse_profile_file(&path).expect("parse profile");
        let resolved = profile.resolve_aipc_allowlist().expect("resolve");
        // Default = SYNCHRONIZE | EVENT_MODIFY_STATE; widening with "wait"
        // (= SYNCHRONIZE) is a no-op (subset of default), so the resolved
        // mask EQUALS the default. This is the union semantic.
        assert_eq!(
            resolved.event_mask,
            nono::supervisor::policy::EVENT_DEFAULT_MASK
        );
    }

    #[test]
    fn resolve_aipc_allowlist_widens_socket_role_with_bind_token() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("socket-bind-widened.json");
        let json = r#"{
          "meta": { "name": "socket-bind-widened" },
          "capabilities": { "aipc": { "socket": ["bind", "connect"] } }
        }"#;
        std::fs::write(&path, json).expect("write profile");
        let profile = parse_profile_file(&path).expect("parse profile");
        let resolved = profile.resolve_aipc_allowlist().expect("resolve");
        // Default contains Connect; widening with bind+connect (connect is
        // dedup-skipped) MUST yield [Connect, Bind].
        assert!(resolved
            .socket_roles
            .contains(&nono::supervisor::SocketRole::Connect));
        assert!(resolved
            .socket_roles
            .contains(&nono::supervisor::SocketRole::Bind));
        assert!(!resolved
            .socket_roles
            .contains(&nono::supervisor::SocketRole::Listen));
    }

    #[test]
    fn resolve_aipc_allowlist_widens_pipe_with_readwrite_token() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("pipe-readwrite-widened.json");
        let json = r#"{
          "meta": { "name": "pipe-readwrite-widened" },
          "capabilities": {
            "aipc": { "pipe": ["read", "write", "read+write"] }
          }
        }"#;
        std::fs::write(&path, json).expect("write profile");
        let profile = parse_profile_file(&path).expect("parse profile");
        let resolved = profile.resolve_aipc_allowlist().expect("resolve");
        // Default contains Read + Write; widening adds ReadWrite.
        assert!(resolved
            .pipe_directions
            .contains(&nono::supervisor::PipeDirection::Read));
        assert!(resolved
            .pipe_directions
            .contains(&nono::supervisor::PipeDirection::Write));
        assert!(resolved
            .pipe_directions
            .contains(&nono::supervisor::PipeDirection::ReadWrite));

        // Default-only profile MUST NOT include ReadWrite.
        let default_only = Profile::default();
        let default_resolved = default_only.resolve_aipc_allowlist().expect("resolve");
        assert!(!default_resolved
            .pipe_directions
            .contains(&nono::supervisor::PipeDirection::ReadWrite));
    }

    #[test]
    fn resolve_aipc_allowlist_widens_job_object_with_terminate_token() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("job-terminate-widened.json");
        let json = r#"{
          "meta": { "name": "job-terminate-widened" },
          "capabilities": {
            "aipc": { "job_object": ["query", "terminate"] }
          }
        }"#;
        std::fs::write(&path, json).expect("write profile");
        let profile = parse_profile_file(&path).expect("parse profile");
        let resolved = profile.resolve_aipc_allowlist().expect("resolve");
        let expected = nono::supervisor::policy::JOB_OBJECT_QUERY
            | nono::supervisor::policy::JOB_OBJECT_TERMINATE;
        assert_eq!(
            resolved.job_object_mask, expected,
            "widened mask must include both QUERY and TERMINATE bits"
        );
        // Note: the runtime guard in `handle_job_object_request`
        // (CompareObjectHandles vs containment_job) STILL refuses to broker
        // the supervisor's own containment Job even with this widening —
        // proven end-to-end by
        // handle_denies_job_object_brokering_of_containment_job_even_with_profile_widening.
    }

    #[test]
    fn built_in_profiles_load_with_aipc_block_present() {
        // policy.json is embedded at build time; the 4 named profiles
        // (claude-code, codex, openclaw, swival) carry capabilities.aipc
        // per Plan 18-03 Task 2 step 6. opencode moved to registry pack.
        // Round-trip through serde + the parse-time validator.
        use crate::profile::builtin;
        let names = &["claude-code", "codex", "openclaw", "swival"];
        for name in names {
            let profile = builtin::get_builtin(name)
                .unwrap_or_else(|| panic!("built-in profile '{name}' must exist"));
            let aipc = profile.capabilities.aipc.as_ref().unwrap_or_else(|| {
                panic!("built-in profile '{name}' must carry capabilities.aipc")
            });
            // Every shipped profile must have at least a non-empty socket
            // entry (default Connect) — even openclaw's minimal config.
            assert!(
                !aipc.socket.is_empty(),
                "profile '{name}' has empty capabilities.aipc.socket"
            );
            // resolve_aipc_allowlist must not error on any built-in profile.
            let _ = profile
                .resolve_aipc_allowlist()
                .unwrap_or_else(|e| panic!("profile '{name}' resolve failed: {e}"));
        }
    }

    #[test]
    fn policy_json_validates_against_schema() {
        // Both policy.json and the schema are embedded at build time via
        // include_str! in builtin.rs / config/embedded.rs. Run the schema
        // validator across every named profile to catch drift between data
        // and schema.
        use jsonschema::Validator;
        let policy_json: serde_json::Value =
            serde_json::from_str(include_str!("../../data/policy.json"))
                .expect("policy.json must be valid JSON");
        let schema_json: serde_json::Value =
            serde_json::from_str(include_str!("../../data/nono-profile.schema.json"))
                .expect("nono-profile.schema.json must be valid JSON");
        let validator = Validator::new(&schema_json).expect("schema must compile");

        let profiles_obj = policy_json
            .get("profiles")
            .and_then(|p| p.as_object())
            .expect("policy.json must contain a 'profiles' object");
        for (name, profile_json) in profiles_obj {
            // ProfileMeta requires a 'name' field; built-in profiles set
            // meta.name explicitly. Validate the profile body itself.
            let result = validator.validate(profile_json);
            assert!(
                result.is_ok(),
                "profile '{name}' must validate against schema; errors: {:?}",
                result.err().map(|e| format!("{e}"))
            );
        }
    }

    // -------------------------------------------------------------------
    // PROF-01 (Phase 22): unsafe_macos_seatbelt_rules deserialize coverage.
    // VALIDATION 22-01-T1 — runtime application is macOS-only by design;
    // Windows + Linux must deserialize the field cleanly without runtime
    // surface. The platform gating lives in sandbox_prepare.rs.
    // -------------------------------------------------------------------

    #[test]
    fn deserialize_seatbelt_rules_with_field() {
        let json = r#"{
            "meta": { "name": "test", "version": "1.0" },
            "unsafe_macos_seatbelt_rules": [
                "(allow iokit-open)",
                "(allow mach-lookup (global-name \"com.apple.test\"))"
            ]
        }"#;
        let profile: Profile = serde_json::from_str(json).expect("parse profile");
        assert_eq!(profile.unsafe_macos_seatbelt_rules.len(), 2);
        assert_eq!(profile.unsafe_macos_seatbelt_rules[0], "(allow iokit-open)");
        assert_eq!(
            profile.unsafe_macos_seatbelt_rules[1],
            "(allow mach-lookup (global-name \"com.apple.test\"))"
        );
    }

    #[test]
    fn deserialize_seatbelt_rules_default_is_empty() {
        // Field is absent — must default to empty Vec via #[serde(default)].
        let json = r#"{
            "meta": { "name": "test", "version": "1.0" }
        }"#;
        let profile: Profile = serde_json::from_str(json).expect("parse profile");
        assert!(profile.unsafe_macos_seatbelt_rules.is_empty());
    }

    #[test]
    fn merge_profiles_dedup_appends_seatbelt_rules() {
        let mut base = base_profile();
        let mut child = child_profile();
        base.unsafe_macos_seatbelt_rules = vec![
            "(allow iokit-open)".to_string(),
            "(allow mach-lookup)".to_string(),
        ];
        child.unsafe_macos_seatbelt_rules = vec![
            "(allow mach-lookup)".to_string(), // duplicate — must dedup
            "(deny file-read*)".to_string(),
        ];
        let merged = merge_profiles(base, child);
        assert_eq!(
            merged.unsafe_macos_seatbelt_rules,
            vec![
                "(allow iokit-open)".to_string(),
                "(allow mach-lookup)".to_string(),
                "(deny file-read*)".to_string(),
            ]
        );
    }

    // -------------------------------------------------------------------
    // PROF-02 (Phase 22): packs + command_args deserialize coverage.
    // VALIDATION 22-01-T2 — both fields use #[serde(default)] so absent
    // fields produce empty Vecs without erroring; pack resolution is
    // deserialize-only at this point (Plan 22-03 lands the resolver).
    // -------------------------------------------------------------------

    #[test]
    fn deserialize_packs_and_command_args() {
        let json = r#"{
            "meta": { "name": "test", "version": "1.0" },
            "packs": ["acme/devtools", "acme/test-runner"],
            "command_args": ["--verbose", "--target", "$NONO_PACKAGES/acme/devtools/bin"]
        }"#;
        let profile: Profile = serde_json::from_str(json).expect("parse profile");
        assert_eq!(
            profile.packs,
            vec!["acme/devtools".to_string(), "acme/test-runner".to_string()]
        );
        assert_eq!(
            profile.command_args,
            vec![
                "--verbose".to_string(),
                "--target".to_string(),
                "$NONO_PACKAGES/acme/devtools/bin".to_string(),
            ]
        );
    }

    #[test]
    fn deserialize_packs_and_command_args_default_empty() {
        // Both fields absent — must default to empty Vec via #[serde(default)].
        let json = r#"{
            "meta": { "name": "test", "version": "1.0" }
        }"#;
        let profile: Profile = serde_json::from_str(json).expect("parse profile");
        assert!(profile.packs.is_empty());
        assert!(profile.command_args.is_empty());
    }

    #[test]
    fn merge_profiles_dedup_appends_packs_and_command_args() {
        let mut base = base_profile();
        let mut child = child_profile();
        base.packs = vec!["acme/a".to_string(), "acme/shared".to_string()];
        child.packs = vec!["acme/shared".to_string(), "acme/b".to_string()];
        base.command_args = vec!["--base-flag".to_string()];
        child.command_args = vec!["--child-flag".to_string()];
        let merged = merge_profiles(base, child);
        assert_eq!(
            merged.packs,
            vec![
                "acme/a".to_string(),
                "acme/shared".to_string(),
                "acme/b".to_string(),
            ]
        );
        assert_eq!(
            merged.command_args,
            vec!["--base-flag".to_string(), "--child-flag".to_string()]
        );
    }

    // -------------------------------------------------------------------
    // PROF-03 (Phase 22): custom_credentials.auth (OAuth2Config) coverage.
    // VALIDATION 22-01-T3 / threat T-22-01-02 (BLOCKING) — token_url MUST
    // reject http:// fail-closed. CLAUDE.md "Fail Secure" + "Permission
    // Scope: Configuration load failures must be fatal" enforced via
    // validate_oauth2_auth → validate_upstream_url at profile-load time.
    // -------------------------------------------------------------------

    #[test]
    fn deserialize_custom_credentials_oauth2() {
        let json = r#"{
            "meta": { "name": "test", "version": "1.0" },
            "network": {
                "custom_credentials": {
                    "vendor_api": {
                        "upstream": "https://api.vendor.example.com",
                        "auth": {
                            "token_url": "https://auth.vendor.example.com/oauth/token",
                            "client_id": "agent-1",
                            "client_secret": "keyring://nono/oauth2-test",
                            "scope": "api.read"
                        }
                    }
                }
            }
        }"#;
        let profile: Profile = serde_json::from_str(json).expect("parse profile");
        let cred = &profile.network.custom_credentials["vendor_api"];
        assert!(cred.credential_key.is_none());
        let auth = cred.auth.as_ref().expect("auth set");
        assert_eq!(
            auth.token_url,
            "https://auth.vendor.example.com/oauth/token"
        );
        assert_eq!(auth.client_id, "agent-1");
        assert_eq!(auth.client_secret, "keyring://nono/oauth2-test");
        assert_eq!(auth.scope, "api.read");
    }

    #[test]
    fn oauth2_http_token_url_rejected() {
        // T-22-01-02 (BLOCKING): plain http:// token_url for a non-loopback
        // host MUST be rejected fail-closed at profile-load time. Reusing
        // the existing validate_upstream_url HTTPS-or-loopback gate provides
        // semantic equivalence to upstream's PolicyError-style enforcement.
        let auth = OAuth2Config {
            client_assertion: None,
            extra_params: std::collections::HashMap::new(),
            token_url: "http://auth.attacker.example.com/oauth/token".to_string(),
            client_id: "client".to_string(),
            client_secret: "env://SECRET".to_string(),
            scope: String::new(),
        };
        let err = validate_oauth2_auth("vendor", &auth)
            .expect_err("http:// token_url must be rejected fail-closed");
        let msg = err.to_string();
        assert!(
            msg.contains("HTTPS"),
            "error must explain HTTPS requirement: {msg}"
        );
    }

    #[test]
    fn oauth2_http_loopback_token_url_allowed() {
        // Loopback HTTP is the documented exception for local dev/test. D-14
        // (Phase 115) rejects plain client_credentials (no client_assertion)
        // unconditionally, so this now exercises the loopback exception via
        // the client_assertion (SPIFFE JWT) path instead — token_url's
        // loopback check runs before the client_assertion branch and
        // applies identically regardless of which auth mechanism is chosen
        // below it, so this still proves the loopback exception works.
        let auth = OAuth2Config {
            client_assertion: Some(nono_proxy::config::ClientAssertionConfig::SpiffeJwt {
                workload_api_socket: "/run/spire/sockets/agent.sock".to_string(),
                audience: vec!["local".to_string()],
                svid_hint: None,
            }),
            extra_params: std::collections::HashMap::new(),
            token_url: "http://127.0.0.1:8080/oauth/token".to_string(),
            client_id: String::new(),
            client_secret: String::new(),
            scope: String::new(),
        };
        validate_oauth2_auth("local", &auth).expect("loopback http accepted");
    }

    #[test]
    fn oauth2_empty_client_id_rejected() {
        // D-14 (Phase 115): plain client_credentials (client_assertion:
        // None) is now rejected unconditionally as unwired — this
        // credential's empty client_id is moot, the D-14 rejection fires
        // before client_id is ever inspected (RESEARCH Q2: plain
        // client_credentials reaches upstream with zero token injection).
        // The scenario (empty client_id, no assertion) is still correctly
        // rejected, just for the D-14 reason.
        let auth = OAuth2Config {
            client_assertion: None,
            extra_params: std::collections::HashMap::new(),
            token_url: "https://auth.example.com/oauth/token".to_string(),
            client_id: String::new(),
            client_secret: "env://SECRET".to_string(),
            scope: String::new(),
        };
        let err = validate_oauth2_auth("v", &auth).expect_err("empty client_id rejected");
        assert!(
            err.to_string().contains("client_assertion"),
            "must reject via D-14 (no route-wiring for plain client_credentials): {err}"
        );
    }

    #[test]
    fn oauth2_empty_client_secret_rejected() {
        // D-14 (Phase 115): same reasoning as oauth2_empty_client_id_rejected
        // above — client_assertion: None is rejected unconditionally before
        // client_secret emptiness is ever inspected.
        let auth = OAuth2Config {
            client_assertion: None,
            extra_params: std::collections::HashMap::new(),
            token_url: "https://auth.example.com/oauth/token".to_string(),
            client_id: "id".to_string(),
            client_secret: String::new(),
            scope: String::new(),
        };
        let err = validate_oauth2_auth("v", &auth).expect_err("empty client_secret rejected");
        assert!(
            err.to_string().contains("client_assertion"),
            "must reject via D-14 (no route-wiring for plain client_credentials): {err}"
        );
    }

    #[test]
    fn oauth2_plain_client_credentials_no_client_assertion_rejected() {
        // D-14 (Phase 115, DRAIN-04): plain OAuth2 client_credentials
        // (client_id + client_secret, no client_assertion) has no
        // route-wiring implementation in this fork (RESEARCH Q2, traced at
        // credential.rs:296-384) — CredentialStore::load's oauth2 branch
        // only handles Some(ClientAssertionConfig::SpiffeJwt {..}); the
        // plain flow is inserted into none of
        // credentials/aws_routes/spiffe_assertion_routes, so the route falls
        // through to the no-credential dispatch branch and forwards to
        // upstream with ZERO token injection — worse than a 501. Reject at
        // validation time instead of silently degrading.
        let auth = OAuth2Config {
            client_assertion: None,
            extra_params: std::collections::HashMap::new(),
            token_url: "https://auth.example.com/oauth/token".to_string(),
            client_id: "agent-1".to_string(),
            client_secret: "env://SECRET".to_string(),
            scope: String::new(),
        };
        let err = validate_oauth2_auth("vendor", &auth)
            .expect_err("plain client_credentials with no client_assertion must be rejected");
        let msg = err.to_string();
        assert!(
            msg.contains("client_assertion"),
            "error must name the missing client_assertion / no-route-wiring reason: {msg}"
        );
        assert!(
            msg.contains("route-wiring"),
            "error should explain the mechanism is unwired, not merely 'invalid': {msg}"
        );
    }

    #[test]
    fn oauth2_client_assertion_spiffe_still_validates_regression() {
        // Regression check (Task 2 companion to the rejection above): the
        // SPIFFE jwt-bearer client_assertion path from Phase 113 must remain
        // unaffected by D-14 — D-14 only gates on client_assertion.is_none().
        let auth = OAuth2Config {
            client_assertion: Some(nono_proxy::config::ClientAssertionConfig::SpiffeJwt {
                workload_api_socket: "/run/spire/sockets/agent.sock".to_string(),
                audience: vec!["auth.example.com".to_string()],
                svid_hint: None,
            }),
            extra_params: std::collections::HashMap::new(),
            token_url: "https://auth.example.com/oauth/token".to_string(),
            client_id: String::new(),
            client_secret: String::new(),
            scope: String::new(),
        };
        validate_oauth2_auth("vendor", &auth).expect("SPIFFE client_assertion path still valid");
    }

    #[test]
    fn custom_credential_credential_key_and_auth_mutually_exclusive() {
        let cred = CustomCredentialDef {
            rate_limit: None,
            spiffe: None,
            capture: None,
            upstream: "https://api.example.com".to_string(),
            credential_key: Some("api_key".to_string()),
            auth: Some(OAuth2Config {
                client_assertion: None,
                extra_params: std::collections::HashMap::new(),
                token_url: "https://auth.example.com/oauth/token".to_string(),
                client_id: "id".to_string(),
                client_secret: "env://S".to_string(),
                scope: String::new(),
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
        };
        let err = validate_custom_credential("v", &cred).expect_err("mutual exclusion");
        assert!(err.to_string().contains("mutually exclusive"));
    }

    #[test]
    fn custom_credential_neither_key_nor_auth_rejected() {
        let cred = CustomCredentialDef {
            rate_limit: None,
            spiffe: None,
            capture: None,
            upstream: "https://api.example.com".to_string(),
            credential_key: None,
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
        };
        let err = validate_custom_credential("v", &cred)
            .expect_err("must require credential_key or auth");
        assert!(
            err.to_string().contains("credential_key") || err.to_string().contains("auth"),
            "{}",
            err
        );
    }

    #[test]
    fn oauth2_keystore_secret_resolves() {
        // Existence check: nono::keystore::load_secret accepts keyring:// URIs
        // (already cross-platform via Phase 20 UPST-03). Verify the URI shape
        // validator accepts the format we expect to accept in profile JSON.
        // Actual secret resolution requires a keystore entry; here we only
        // assert the URI is recognized as a keystore reference at the type
        // level — Plan 22-04 OAUTH does the live resolution.
        let secret_uri = "keyring://nono/oauth2-test";
        assert!(
            nono::keystore::is_keyring_uri(secret_uri),
            "client_secret must accept keyring:// URIs for keystore resolution"
        );
    }

    // ---------------------------------------------------------------------------
    // Phase 36.5 D-36.5-B1: get_user_profile_draft_path + get_user_profile_draft_base_path
    // ---------------------------------------------------------------------------

    #[test]
    fn get_user_profile_draft_path_ends_in_json() {
        let _lock = env_lock();
        let tmp = tempfile::TempDir::new().expect("create temp dir");
        #[cfg(target_os = "windows")]
        let _env = EnvVarGuard::set_all(&[("APPDATA", tmp.path().to_str().expect("utf8"))]);
        #[cfg(not(target_os = "windows"))]
        let _env = EnvVarGuard::set_all(&[("XDG_CONFIG_HOME", tmp.path().to_str().expect("utf8"))]);
        let path = get_user_profile_draft_path("myagent").expect("must succeed");
        assert_eq!(
            path.extension().and_then(|e| e.to_str()),
            Some("json"),
            "draft path must end in .json, got: {}",
            path.display()
        );
        // parent directory must be profile-drafts
        assert_eq!(
            path.parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str()),
            Some("profile-drafts"),
            "draft path parent must be profile-drafts, got: {}",
            path.display()
        );
        // file stem must be the profile name
        assert_eq!(
            path.file_stem().and_then(|n| n.to_str()),
            Some("myagent"),
            "draft path stem must be 'myagent', got: {}",
            path.display()
        );
    }

    #[test]
    fn get_user_profile_draft_base_path_ends_in_base() {
        let _lock = env_lock();
        let tmp = tempfile::TempDir::new().expect("create temp dir");
        #[cfg(target_os = "windows")]
        let _env = EnvVarGuard::set_all(&[("APPDATA", tmp.path().to_str().expect("utf8"))]);
        #[cfg(not(target_os = "windows"))]
        let _env = EnvVarGuard::set_all(&[("XDG_CONFIG_HOME", tmp.path().to_str().expect("utf8"))]);
        let path = get_user_profile_draft_base_path("myagent").expect("must succeed");
        assert_eq!(
            path.extension().and_then(|e| e.to_str()),
            Some("base"),
            "draft base path must end in .base, got: {}",
            path.display()
        );
        assert_eq!(
            path.parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str()),
            Some("profile-drafts"),
            "draft base path parent must be profile-drafts, got: {}",
            path.display()
        );
        assert_eq!(
            path.file_stem().and_then(|n| n.to_str()),
            Some("myagent"),
            "draft base path stem must be 'myagent', got: {}",
            path.display()
        );
    }

    #[test]
    fn draft_path_and_canonical_path_differ_in_parent() {
        let _lock = env_lock();
        let tmp = tempfile::TempDir::new().expect("create temp dir");
        #[cfg(target_os = "windows")]
        let _env = EnvVarGuard::set_all(&[("APPDATA", tmp.path().to_str().expect("utf8"))]);
        #[cfg(not(target_os = "windows"))]
        let _env = EnvVarGuard::set_all(&[("XDG_CONFIG_HOME", tmp.path().to_str().expect("utf8"))]);
        let canonical = get_user_profile_path("myagent").expect("must succeed");
        let draft = get_user_profile_draft_path("myagent").expect("must succeed");
        // Same filename, different parent directories
        assert_eq!(canonical.file_name(), draft.file_name());
        assert_ne!(
            canonical.parent(),
            draft.parent(),
            "canonical and draft must live in different directories"
        );
    }

    // ──────────────────────────────────────────────────────────────────────
    // Plan 43-05: platform-conditional field-level deserialization (D-20 manual
    // replay of upstream ce06bd59). Mirrors upstream's
    // `profile_when_filters_filesystem_groups_credentials_and_open_urls` test
    // (with the `groups` segment dropped because fork has no GroupsConfig
    // struct — see W-4 fix in 43-05-DISPOSITION-RESOLUTION.md).
    //
    // Exercises every replayed surface:
    //   - filesystem.read (path field with conditional entries)
    //   - filesystem.deny (path field with conditional entries)
    //   - env_credentials (manual SecretsConfig Deserialize with conditional
    //     object form carrying when:)
    //   - open_urls.allow_origins (origin field with conditional entries)
    #[test]
    fn plan_43_05_when_filters_filesystem_credentials_and_open_urls() {
        let current = crate::platform::current_os_name();
        let other = if current == "linux" { "macos" } else { "linux" };
        let json = format!(
            r#"{{
                "meta": {{ "name": "conditional-test" }},
                "filesystem": {{
                    "read": [
                        "/always",
                        {{ "path": "/matching", "when": "{current}" }},
                        {{ "path": "/skipped", "when": "{other}" }}
                    ],
                    "deny": [
                        {{ "path": "/denied", "when": "{current}" }},
                        {{ "path": "/not-denied", "when": "{other}" }}
                    ]
                }},
                "env_credentials": {{
                    "plain": "PLAIN_TOKEN",
                    "matching": {{ "env_var": "MATCH_TOKEN", "when": "{current}" }},
                    "skipped": {{ "env_var": "SKIP_TOKEN", "when": "{other}" }}
                }},
                "open_urls": {{
                    "allow_origins": [
                        "https://always.example",
                        {{ "origin": "https://match.example", "when": "{current}" }},
                        {{ "origin": "https://skip.example", "when": "{other}" }}
                    ]
                }}
            }}"#
        );

        let profile = parse_profile_bytes(json.as_bytes()).expect("parse profile");
        assert_eq!(
            profile.filesystem.read,
            vec!["/always".to_string(), "/matching".to_string()]
        );
        assert_eq!(profile.filesystem.deny, vec!["/denied".to_string()]);
        assert_eq!(
            profile.env_credentials.mappings.get("plain"),
            Some(&"PLAIN_TOKEN".to_string())
        );
        assert_eq!(
            profile.env_credentials.mappings.get("matching"),
            Some(&"MATCH_TOKEN".to_string())
        );
        assert!(!profile.env_credentials.mappings.contains_key("skipped"));
        let origins = profile.open_urls.expect("open urls").allow_origins;
        assert_eq!(
            origins,
            vec![
                "https://always.example".to_string(),
                "https://match.example".to_string()
            ]
        );
    }

    /// Plan 43-06 (Cluster 4 replay of upstream 0748cced): conditional profile
    /// entries with an unknown sibling field (e.g. typo `whenn:`) must be
    /// rejected at parse time rather than silently no-op'd. Replayed verbatim
    /// from upstream's `conditional_profile_entries_reject_unknown_fields`
    /// integration test.
    #[test]
    fn conditional_profile_entries_reject_unknown_fields() {
        let json = br#"{
            "meta": { "name": "conditional-unknown-field-test" },
            "filesystem": {
                "read": [
                    { "path": "/tmp/example", "whenn": "linux" }
                ]
            }
        }"#;

        let err = parse_profile_bytes(json).expect_err("unknown conditional field should error");
        assert!(
            err.to_string().contains("unknown field"),
            "unexpected error: {err}"
        );
    }

    // ---------------------------------------------------------------------
    // Phase 123 INTEG-01 D-06: scoped fail-closed pack-store resolution
    // ---------------------------------------------------------------------

    const RULE_LEADING_DOT: &str = "must not start with '.'";

    #[test]
    fn find_pack_store_profile_finds_valid_pack_by_install_as() {
        crate::test_links::with_pack_env(|_| {
            crate::test_links::write_test_pack("acme", "good", Some("good-prof"), false);
            let found = find_pack_store_profile("good-prof")
                .expect("lookup must not fail")
                .expect("pack must be found");
            assert_eq!(found.1, "acme/good");
        });
    }

    fn resolved_profile(base: ResolvedBase) -> Profile {
        match base {
            ResolvedBase::Sibling(p, _) | ResolvedBase::Global(p) => p,
        }
    }

    /// WR-06: on Windows a registry-ref `extends` name such as
    /// `a/..\..\<store>\acme\.hidden\profiles\p` passes `is_registry_ref`
    /// and the `\` parts traverse into an invalid-named pack, which the roots
    /// check allows because the whole store is a root.
    #[cfg(windows)]
    #[test]
    fn extends_registry_ref_with_backslash_traversal_is_rejected() {
        crate::test_links::with_pack_env(|root| {
            crate::test_links::write_test_pack("acme", ".hidden", Some("hid-prof"), false);
            let store = crate::package::package_store_dir().expect("store");
            let rel_store = store.strip_prefix(root).expect("store under root");
            let proj = root.join("proj");
            std::fs::create_dir_all(&proj).expect("mkdir proj");
            let name = format!(
                r"a/..\..\{}\acme\.hidden\profiles\hid-prof",
                rel_store.display()
            );
            assert!(is_registry_ref(&name), "precondition: {name}");
            // Precondition: the traversal really reaches the hidden pack file.
            assert!(
                path_entry_is_file_or_link(&proj.join(format!("{name}.json"))),
                "precondition: traversal does not reach the pack profile"
            );
            let res = load_base_profile_raw(&name, Some(&proj), None);
            assert!(
                matches!(&res, Err(e) if e.to_string().contains("invalid base profile name")),
                "a traversing registry-ref extends name must be refused: {:?}",
                res.as_ref()
                    .map(|_| "resolved")
                    .map_err(ToString::to_string)
            );
        });
    }

    #[test]
    fn extends_registry_ref_with_unsafe_version_is_rejected() {
        crate::test_links::with_pack_env(|root| {
            let proj = root.join("proj");
            std::fs::create_dir_all(&proj).expect("mkdir proj");
            for bad in [
                r"acme/good@..\x",
                "acme/good@../x",
                "acme/.hidden",
                "acme/a\\b",
            ] {
                let res = load_base_profile_raw(bad, Some(&proj), None);
                assert!(
                    matches!(&res, Err(e) if e.to_string().contains("invalid base profile name")),
                    "'{bad}' must be refused: {:?}",
                    res.as_ref()
                        .map(|_| "resolved")
                        .map_err(ToString::to_string)
                );
            }
        });
    }

    /// WR-06: a sibling base that resolves into the pack store through a link
    /// must get the D-06 invalid-name check, and a valid pack's key must be
    /// injected so `verify_profile_packs` runs.
    #[test]
    fn sibling_base_linked_into_pack_store_gets_pack_checks() {
        crate::test_links::with_pack_env(|root| {
            let hidden = crate::test_links::write_test_pack("acme", ".hidden", Some("hid"), false);
            let good = crate::test_links::write_test_pack("acme", "good", Some("good-prof"), false);
            let proj = root.join("proj");
            std::fs::create_dir_all(&proj).expect("mkdir proj");
            crate::test_links::make_file_link(
                &proj.join("evil.json"),
                &hidden.join("profiles").join("hid.json"),
            );
            crate::test_links::make_file_link(
                &proj.join("fine.json"),
                &good.join("profiles").join("good-prof.json"),
            );

            let res = load_base_profile_raw("evil", Some(&proj), None);
            assert!(
                matches!(&res, Err(e) if e.to_string().contains("whose name is invalid")),
                "a base inside an invalid-named pack must fail closed: {:?}",
                res.as_ref()
                    .map(|_| "resolved")
                    .map_err(ToString::to_string)
            );

            let res = load_base_profile_raw("fine", Some(&proj), None);
            assert!(res.is_ok(), "valid pack base must resolve");
            let profile = res.map(resolved_profile).unwrap_or_default();
            assert!(
                profile.packs.iter().any(|p| p == "acme/good"),
                "pack key not injected for verification: {:?}",
                profile.packs
            );
        });
    }

    #[test]
    fn find_pack_store_profile_rejects_traversal_ref() {
        crate::test_links::with_pack_env(|_| {
            crate::test_links::write_test_pack("acme", "good", Some("good-prof"), false);
            for bad in ["acme/..", "acme/nul", "acme/.hidden"] {
                let err = find_pack_store_profile(bad)
                    .expect_err("an explicit invalid pack ref must fail closed");
                assert!(err.to_string().contains("invalid package"), "{err}");
            }
        });
    }

    #[test]
    fn builtin_profile_resolves_with_unrelated_invalid_pack_present() {
        crate::test_links::with_pack_env(|_| {
            crate::test_links::write_test_pack("acme", ".hidden", Some("hid-prof"), false);
            assert!(find_pack_store_profile("default")
                .expect("unrelated invalid pack must not fail the lookup")
                .is_none());
            load_profile("default").expect("built-in profile must still resolve");
        });
    }

    #[test]
    fn other_valid_pack_profile_resolves_with_unrelated_invalid_pack_present() {
        crate::test_links::with_pack_env(|_| {
            crate::test_links::write_test_pack("acme", ".hidden", Some("hid-prof"), false);
            crate::test_links::write_test_pack("acme", "good", Some("good-prof"), false);
            let found = find_pack_store_profile("good-prof")
                .expect("unrelated invalid pack must not fail the lookup")
                .expect("valid pack must be found");
            assert_eq!(found.1, "acme/good");
        });
    }

    #[test]
    fn requesting_invalid_pack_profile_errors_naming_pack_and_rule() {
        crate::test_links::with_pack_env(|_| {
            crate::test_links::write_test_pack("acme", ".hidden", Some("hid-prof"), false);
            // By install_as match in the manifest.
            let err = find_pack_store_profile("hid-prof")
                .expect_err("the invalid pack supplying the profile must error");
            let msg = err.to_string();
            assert!(msg.contains(".hidden"), "must name the pack: {msg}");
            assert!(msg.contains(RULE_LEADING_DOT), "must name the rule: {msg}");
            // By explicit ns/pack ref.
            let err = find_pack_store_profile("acme/.hidden")
                .expect_err("explicit ref to an invalid pack must error");
            let msg = err.to_string();
            assert!(msg.contains(".hidden"), "must name the pack: {msg}");
            assert!(msg.contains(RULE_LEADING_DOT), "must name the rule: {msg}");
        });
    }

    #[test]
    fn load_invalid_named_pack_fails_closed() {
        crate::test_links::with_pack_env(|_| {
            crate::test_links::write_test_pack("acme", ".hidden", Some("hid-prof"), false);
            for name in ["hid-prof", "acme/.hidden"] {
                let err = load_profile(name).expect_err("an invalid-named pack must not load");
                assert!(err.to_string().contains(".hidden"), "{err}");
            }
        });
    }

    #[test]
    fn scan_branch_skips_unrelated_invalid_pack_with_debug_trace() {
        crate::test_links::with_pack_env(|_| {
            crate::test_links::write_test_pack("acme", ".hidden", Some("hid-prof"), false);
            let mut result = None;
            let logs = crate::test_links::capture_logs(|| {
                result = Some(find_pack_store_profile("default"));
            });
            assert!(matches!(result, Some(Ok(None))));
            assert!(logs.contains("DEBUG"), "debug trace expected: {logs}");
            assert!(logs.contains(".hidden"), "trace must name the pack: {logs}");
        });
    }

    #[test]
    fn list_pack_store_profiles_warns_naming_invalid_pack_without_failing() {
        crate::test_links::with_pack_env(|_| {
            crate::test_links::write_test_pack("acme", ".hidden", Some("hid-prof"), false);
            crate::test_links::write_test_pack("acme", "good", Some("good-prof"), false);
            let mut listed = Vec::new();
            let logs = crate::test_links::capture_logs(|| {
                listed = list_pack_store_profiles();
            });
            assert_eq!(
                listed,
                vec![("good-prof".to_string(), "acme/good".to_string())]
            );
            assert!(logs.contains("WARN"), "warn expected: {logs}");
            assert!(logs.contains(".hidden"), "warn must name the pack: {logs}");
        });
    }

    #[test]
    fn invalid_pack_with_corrupt_manifest_warns_and_explicit_ref_errors() {
        crate::test_links::with_pack_env(|_| {
            crate::test_links::write_test_pack("acme", ".hidden", None, true);
            let mut result = None;
            let logs = crate::test_links::capture_logs(|| {
                result = Some(find_pack_store_profile("some-prof"));
            });
            assert!(matches!(result, Some(Ok(None))));
            assert!(logs.contains("WARN"), "warn expected: {logs}");
            assert!(logs.contains(".hidden"), "warn must name the pack: {logs}");
            let err = find_pack_store_profile("acme/.hidden")
                .expect_err("explicit ref must still error by name");
            assert!(err.to_string().contains(".hidden"), "{err}");
        });
    }
}

// ============================================================================
// Phase 37 Plan 37-02 Task 2: ResolveContext + load_profile_with_context tests
//
// Verifies the wrapper-with-default pattern (D-12), the --no-auto-pull
// suppression branch (D-11), and that the legacy load_profile entry point
// continues to behave identically (zero-impact extension).
// ============================================================================
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod resolve_context_tests {
    use super::*;
    use crate::test_env::{lock_env, EnvVarGuard};
    use tempfile::tempdir;

    #[test]
    fn resolve_context_default_does_not_suppress_auto_pull() {
        let ctx = ResolveContext::default();
        assert!(
            !ctx.no_auto_pull,
            "default ResolveContext must NOT suppress auto-pull (preserves \
             legacy behavior for callers that don't care)"
        );
    }

    #[test]
    fn resolve_context_is_pattern_matchable() {
        // Smoke test that ResolveContext is a regular struct (not a global,
        // not a thread-local) and can be field-matched. Enforces D-12
        // structural placement.
        let ctx = ResolveContext {
            no_auto_pull: true,
            ..ResolveContext::default()
        };
        assert!(ctx.no_auto_pull);
    }

    #[test]
    fn load_profile_with_context_suppresses_auto_pull_when_flag_set() {
        // D-11: when --no-auto-pull is set AND the registry pack is not
        // installed locally, load_profile_with_context returns
        // NonoError::ProfileNotFound(name) verbatim — NO network attempt is
        // made (run_pull is NOT invoked). The "verbatim" check ensures the
        // existing error message format from the legacy code path is
        // preserved (REQ-PKGS-04 acceptance #4).
        let _lock = lock_env();
        let tmp = tempdir().expect("tmpdir");
        let _guard = EnvVarGuard::set_all(&[
            ("XDG_CONFIG_HOME", tmp.path().to_str().expect("utf8 path")),
            ("APPDATA", tmp.path().to_str().expect("utf8 path")),
            ("HOME", tmp.path().to_str().expect("utf8 path")),
            ("USERPROFILE", tmp.path().to_str().expect("utf8 path")),
            // Defensively unset NONO_TEST_HOME so home_dir() does not divert
            // into a pre-existing test fixture.
            ("NONO_TEST_HOME", ""),
        ]);
        _guard.remove("NONO_TEST_HOME");

        let ctx = ResolveContext {
            no_auto_pull: true,
            ..ResolveContext::default()
        };
        let result = load_profile_with_context("phase37-test/fixture-pack", &ctx);

        match result {
            Err(NonoError::ProfileNotFound(name)) => {
                assert_eq!(
                    name, "phase37-test/fixture-pack",
                    "D-11 demands the package-ref string is preserved verbatim"
                );
            }
            Err(other) => {
                panic!("expected ProfileNotFound under --no-auto-pull suppression, got: {other:?}")
            }
            Ok(_) => panic!(
                "load_profile_with_context must NOT succeed when the pack is \
                 not installed and --no-auto-pull is set"
            ),
        }
    }

    #[test]
    fn load_profile_legacy_entry_uses_default_context() {
        // D-12: the existing load_profile(name) thin-wrapper continues to
        // behave identically to its pre-Phase-37 implementation (does NOT
        // suppress auto-pull when the default ResolveContext is used). We
        // can't easily exercise the auto-pull branch in unit tests (it would
        // do real HTTP), but we CAN assert that for a non-registry-ref name,
        // load_profile and load_profile_with_context(default) produce
        // identical errors.
        let result_legacy = load_profile("nonexistent-profile-37-02-test");
        let result_ctx =
            load_profile_with_context("nonexistent-profile-37-02-test", &ResolveContext::default());

        // Both must return ProfileNotFound for the same input.
        assert!(matches!(result_legacy, Err(NonoError::ProfileNotFound(_))));
        assert!(matches!(result_ctx, Err(NonoError::ProfileNotFound(_))));
    }
}

/// Phase 51 Plan 01: tests for Profile.windows_low_il_broker field.
///
/// These tests cover:
/// - D-01: cross-platform deserialization without unknown-field error
/// - D-02: default is false (non-claude-code profiles do not enable opt-in)
/// - D-03: claude-code built-in profile deserializes with windows_low_il_broker=true
/// - merge_profiles OR semantics: either base or child enables the opt-in
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod windows_low_il_broker_tests {
    use super::*;

    /// D-01/D-03: Profile struct has windows_low_il_broker field and it defaults to false.
    #[test]
    fn windows_low_il_broker_default_is_false() {
        let profile: Profile = serde_json::from_str("{}").unwrap();
        assert!(
            !profile.windows_low_il_broker,
            "windows_low_il_broker must default to false for non-opted-in profiles"
        );
    }

    /// D-01: ProfileDeserialize accepts windows_low_il_broker without unknown-field error.
    /// This is the critical cross-platform deserialization test — deny_unknown_fields on
    /// ProfileDeserialize would crash at startup if the field is present in policy.json
    /// but missing from the struct.
    #[test]
    fn windows_low_il_broker_deserializes_without_unknown_field_error() {
        let json = r#"{"windows_low_il_broker": true}"#;
        let profile: Profile = serde_json::from_str(json).unwrap();
        assert!(
            profile.windows_low_il_broker,
            "windows_low_il_broker: true must deserialize correctly"
        );
    }

    /// D-01: false value deserializes correctly.
    #[test]
    fn windows_low_il_broker_false_deserializes_correctly() {
        let json = r#"{"windows_low_il_broker": false}"#;
        let profile: Profile = serde_json::from_str(json).unwrap();
        assert!(
            !profile.windows_low_il_broker,
            "windows_low_il_broker: false must deserialize as false"
        );
    }

    /// D-02: merge_profiles uses OR semantics — base=false, child=true → true.
    #[test]
    fn merge_profiles_or_semantics_base_false_child_true() {
        let base = Profile {
            windows_low_il_broker: false,
            ..Profile::default()
        };
        let child = Profile {
            windows_low_il_broker: true,
            ..Profile::default()
        };
        let merged = merge_profiles(base, child);
        assert!(
            merged.windows_low_il_broker,
            "merge_profiles must use OR semantics: base=false, child=true → true"
        );
    }

    /// D-02: merge_profiles uses OR semantics — base=true, child=false → true.
    #[test]
    fn merge_profiles_or_semantics_base_true_child_false() {
        let base = Profile {
            windows_low_il_broker: true,
            ..Profile::default()
        };
        let child = Profile {
            windows_low_il_broker: false,
            ..Profile::default()
        };
        let merged = merge_profiles(base, child);
        assert!(
            merged.windows_low_il_broker,
            "merge_profiles must use OR semantics: base=true, child=false → true"
        );
    }

    /// D-02: merge_profiles OR semantics — both false → false.
    #[test]
    fn merge_profiles_or_semantics_both_false() {
        let base = Profile {
            windows_low_il_broker: false,
            ..Profile::default()
        };
        let child = Profile {
            windows_low_il_broker: false,
            ..Profile::default()
        };
        let merged = merge_profiles(base, child);
        assert!(
            !merged.windows_low_il_broker,
            "merge_profiles must use OR semantics: both false → false"
        );
    }

    /// D-03: claude-code built-in profile deserializes with windows_low_il_broker=true.
    /// This exercises the actual embedded policy.json (via load_profile) to confirm
    /// the field is present AND set to true in the claude-code profile block.
    #[test]
    fn claude_code_builtin_profile_has_windows_low_il_broker_true() {
        let profile = load_profile("claude-code").expect("claude-code profile must load");
        assert!(
            profile.windows_low_il_broker,
            "claude-code built-in profile must have windows_low_il_broker=true (D-03)"
        );
    }

    /// D-03: codex built-in profile does NOT have windows_low_il_broker=true.
    /// Only claude-code gets the opt-in in v2.7.
    #[test]
    fn codex_builtin_profile_does_not_have_windows_low_il_broker() {
        let profile = load_profile("codex").expect("codex profile must load");
        assert!(
            !profile.windows_low_il_broker,
            "codex built-in profile must NOT have windows_low_il_broker=true (D-03: only claude-code)"
        );
    }

    /// D-11 (Phase 110-07): `bun-dev` must be RESOLVABLE by name, not merely
    /// schema-valid JSON — this is distinct from
    /// `test_schema_validates_builtin_profiles_in_policy_json`, which only proves
    /// schema conformance and never loads the profile.
    #[test]
    fn bun_dev_builtin_profile_resolves_and_carries_bun_runtime_group() {
        let profile = load_profile("bun-dev").expect("bun-dev profile must load");
        assert!(
            profile.security.groups.contains(&"bun_runtime".to_string()),
            "bun-dev built-in profile must carry the bun_runtime group, got: {:?}",
            profile.security.groups
        );
    }

    /// D-11 (Phase 110-07): `mise-dev` must be RESOLVABLE by name, not merely
    /// schema-valid JSON — same rationale as `bun_dev_builtin_profile_resolves_and_carries_bun_runtime_group`.
    #[test]
    fn mise_dev_builtin_profile_resolves_and_carries_mise_manager_group() {
        let profile = load_profile("mise-dev").expect("mise-dev profile must load");
        assert!(
            profile
                .security
                .groups
                .contains(&"mise_manager".to_string()),
            "mise-dev built-in profile must carry the mise_manager group, got: {:?}",
            profile.security.groups
        );
    }

    // -------------------------------------------------------------------------
    // target_binary field tests (C7 upstream 9398a139)
    // -------------------------------------------------------------------------

    #[test]
    fn profile_binary_field_parses_and_inherits() {
        let base = br#"{
            "meta": { "name": "base" },
            "binary": "/usr/bin/base-agent"
        }"#;
        let base_profile = parse_profile_bytes(base).expect("parse base");
        assert_eq!(base_profile.binary.as_deref(), Some("/usr/bin/base-agent"));

        let child = br#"{
            "meta": { "name": "child" },
            "binary": "/opt/child-agent"
        }"#;
        let child_profile = parse_profile_bytes(child).expect("parse child");
        assert_eq!(child_profile.binary.as_deref(), Some("/opt/child-agent"));

        let merged = merge_profiles(base_profile, child_profile);
        assert_eq!(
            merged.binary.as_deref(),
            Some("/opt/child-agent"),
            "child binary should override base"
        );

        let no_binary = br#"{ "meta": { "name": "no-bin" } }"#;
        let no_bin_profile = parse_profile_bytes(no_binary).expect("parse no-binary");
        assert!(
            no_bin_profile.binary.is_none(),
            "binary should default to None"
        );
    }

    // -------------------------------------------------------------------------
    // JSONC parsing tests (C7 upstream 53a0c521)
    // -------------------------------------------------------------------------

    #[test]
    fn set_vars_parses_valid_keys() {
        let json = br#"{
            "meta": { "name": "set-vars-valid" },
            "environment": {
                "set_vars": { "RUST_LOG": "debug", "FOO": "$HOME/.config" }
            }
        }"#;
        let profile = parse_profile_bytes(json).expect("valid set_vars should parse");
        let env = profile.environment.expect("environment present");
        assert_eq!(env.set_vars.get("RUST_LOG"), Some(&"debug".to_string()));
        assert_eq!(env.set_vars.get("FOO"), Some(&"$HOME/.config".to_string()));
    }

    #[test]
    fn set_vars_rejects_reserved_path_key() {
        let json = br#"{
            "meta": { "name": "set-vars-path" },
            "environment": { "set_vars": { "PATH": "/usr/bin" } }
        }"#;
        let err = parse_profile_bytes(json).expect_err("PATH in set_vars must be rejected");
        assert!(err.to_string().contains("PATH"), "unexpected error: {err}");
    }

    #[test]
    fn set_vars_rejects_reserved_nono_prefix() {
        let json = br#"{
            "meta": { "name": "set-vars-nono" },
            "environment": { "set_vars": { "NONO_FOO": "bar" } }
        }"#;
        let err = parse_profile_bytes(json).expect_err("NONO_* in set_vars must be rejected");
        assert!(err.to_string().contains("NONO_"), "unexpected error: {err}");
    }

    #[test]
    fn jsonc_comments_and_trailing_commas() {
        let jsonc = br#"{
            // Profile for my agent
            "meta": {
                "name": "jsonc-test",
                "description": "Testing JSONC features", // inline comment
            },
            "filesystem": {
                /* Grant read to source,
                   write to output */
                "read": ["/src"],
                "write": ["/output"],
            },
            "network": {
                "block": true, // no network access
            },
        }"#;

        let profile = parse_profile_bytes(jsonc).expect("JSONC with comments and trailing commas");
        assert_eq!(profile.meta.name, "jsonc-test");
        assert_eq!(profile.filesystem.read, vec!["/src"]);
        assert_eq!(profile.filesystem.write, vec!["/output"]);
        assert!(profile.network.block);
    }

    #[test]
    fn jsonc_resolve_prefers_jsonc_extension() {
        let _guard = match crate::test_env::ENV_LOCK.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let dir = tempfile::tempdir().expect("temp dir");
        let canonical = dir.path().canonicalize().expect("canonicalize tempdir");
        let canonical_str = canonical.to_str().expect("tempdir is valid UTF-8");
        #[cfg(target_os = "windows")]
        let _env = crate::test_env::EnvVarGuard::set_all(&[
            ("APPDATA", canonical_str),
            ("USERPROFILE", canonical_str),
            ("HOME", canonical_str),
        ]);
        #[cfg(not(target_os = "windows"))]
        let _env = crate::test_env::EnvVarGuard::set_all(&[("XDG_CONFIG_HOME", canonical_str)]);

        let profiles_dir = canonical.join("nono").join("profiles");
        std::fs::create_dir_all(&profiles_dir).expect("create profiles dir");

        std::fs::write(
            profiles_dir.join("myprofile.jsonc"),
            b"{ \"meta\": { \"name\": \"from-jsonc\" } }",
        )
        .expect("write jsonc");
        std::fs::write(
            profiles_dir.join("myprofile.json"),
            b"{ \"meta\": { \"name\": \"from-json\" } }",
        )
        .expect("write json");

        let resolved = resolve_user_profile_path("myprofile").expect("resolve");
        assert!(
            resolved.extension().and_then(|e| e.to_str()) == Some("jsonc"),
            "should prefer .jsonc: {resolved:?}"
        );
    }
}

// ============================================================================
// Phase 56-01: AllowDomainEntry + merge_allow_domain tests (ported from 0ced085)
// ============================================================================
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod allow_domain_tests {
    use super::*;

    // --- AllowDomainEntry deserialization ---

    #[test]
    fn allow_domain_entry_plain_string_deserializes() {
        let entry: AllowDomainEntry = serde_json::from_str("\"api.openai.com\"").unwrap();
        assert_eq!(entry, AllowDomainEntry::Plain("api.openai.com".to_string()));
    }

    #[test]
    fn allow_domain_entry_with_endpoints_deserializes() {
        let json =
            r#"{"domain":"api.github.com","endpoints":[{"method":"GET","path":"/repos/**"}]}"#;
        let entry: AllowDomainEntry = serde_json::from_str(json).unwrap();
        match entry {
            AllowDomainEntry::WithEndpoints { domain, endpoints } => {
                assert_eq!(domain, "api.github.com");
                assert_eq!(endpoints.len(), 1);
                assert_eq!(endpoints[0].method, "GET");
                assert_eq!(endpoints[0].path, "/repos/**");
            }
            AllowDomainEntry::Plain(_) => panic!("expected WithEndpoints"),
        }
    }

    #[test]
    fn allow_domain_entry_mixed_array_deserializes() {
        let json = r#"["api.openai.com", {"domain":"api.github.com","endpoints":[{"method":"GET","path":"/repos/**"}]}]"#;
        let entries: Vec<AllowDomainEntry> = serde_json::from_str(json).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(
            entries[0],
            AllowDomainEntry::Plain("api.openai.com".to_string())
        );
        match &entries[1] {
            AllowDomainEntry::WithEndpoints { domain, endpoints } => {
                assert_eq!(domain, "api.github.com");
                assert_eq!(endpoints.len(), 1);
            }
            AllowDomainEntry::Plain(_) => panic!("expected WithEndpoints"),
        }
    }

    #[test]
    fn allow_domain_entry_with_empty_endpoints_deserializes() {
        let json = r#"{"domain":"api.github.com","endpoints":[]}"#;
        let entry: AllowDomainEntry = serde_json::from_str(json).unwrap();
        match entry {
            AllowDomainEntry::WithEndpoints { domain, endpoints } => {
                assert_eq!(domain, "api.github.com");
                assert!(endpoints.is_empty());
            }
            AllowDomainEntry::Plain(_) => panic!("expected WithEndpoints"),
        }
    }

    #[test]
    fn allow_domain_entry_domain_accessor() {
        assert_eq!(
            AllowDomainEntry::Plain("example.com".to_string()).domain(),
            "example.com"
        );
        let entry = AllowDomainEntry::WithEndpoints {
            domain: "api.github.com".to_string(),
            endpoints: vec![],
        };
        assert_eq!(entry.domain(), "api.github.com");
    }

    // --- merge_allow_domain ---

    #[test]
    fn merge_allow_domain_two_plain_same_domain_produces_single_plain() {
        let base = vec![AllowDomainEntry::Plain("api.openai.com".to_string())];
        let child = vec![AllowDomainEntry::Plain("api.openai.com".to_string())];
        let result = merge_allow_domain(&base, &child);
        assert_eq!(result.len(), 1);
        assert_eq!(
            result[0],
            AllowDomainEntry::Plain("api.openai.com".to_string())
        );
    }

    #[test]
    fn merge_allow_domain_plain_and_with_endpoints_produces_with_endpoints() {
        use nono_proxy::config::EndpointRule;
        let base = vec![AllowDomainEntry::Plain("api.github.com".to_string())];
        let child = vec![AllowDomainEntry::WithEndpoints {
            domain: "api.github.com".to_string(),
            endpoints: vec![EndpointRule {
                method: "GET".to_string(),
                path: "/repos/**".to_string(),
            }],
        }];
        let result = merge_allow_domain(&base, &child);
        assert_eq!(result.len(), 1);
        match &result[0] {
            AllowDomainEntry::WithEndpoints { domain, endpoints } => {
                assert_eq!(domain, "api.github.com");
                assert_eq!(endpoints.len(), 1);
            }
            AllowDomainEntry::Plain(_) => panic!("expected WithEndpoints after merge"),
        }
    }

    #[test]
    fn merge_allow_domain_union_endpoints_same_domain() {
        use nono_proxy::config::EndpointRule;
        let base = vec![AllowDomainEntry::WithEndpoints {
            domain: "api.github.com".to_string(),
            endpoints: vec![EndpointRule {
                method: "GET".to_string(),
                path: "/repos/**".to_string(),
            }],
        }];
        let child = vec![AllowDomainEntry::WithEndpoints {
            domain: "api.github.com".to_string(),
            endpoints: vec![EndpointRule {
                method: "POST".to_string(),
                path: "/issues/**".to_string(),
            }],
        }];
        let result = merge_allow_domain(&base, &child);
        assert_eq!(result.len(), 1);
        match &result[0] {
            AllowDomainEntry::WithEndpoints { domain, endpoints } => {
                assert_eq!(domain, "api.github.com");
                assert_eq!(endpoints.len(), 2);
            }
            AllowDomainEntry::Plain(_) => panic!("expected WithEndpoints"),
        }
    }

    #[test]
    fn merge_allow_domain_preserves_order() {
        let base = vec![AllowDomainEntry::Plain("api.openai.com".to_string())];
        let child = vec![AllowDomainEntry::Plain("api.github.com".to_string())];
        let result = merge_allow_domain(&base, &child);
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].domain(), "api.openai.com");
        assert_eq!(result[1].domain(), "api.github.com");
    }

    #[test]
    fn network_config_allow_domain_field_is_vec_allow_domain_entry() {
        // Verifies NetworkConfig.allow_domain is Vec<AllowDomainEntry> via JSON deserialization
        let json = r#"{"allow_domain":["api.openai.com",{"domain":"api.github.com","endpoints":[{"method":"GET","path":"/repos/**"}]}]}"#;
        let config: NetworkConfig = serde_json::from_str(json).unwrap();
        assert_eq!(config.allow_domain.len(), 2);
        assert_eq!(
            config.allow_domain[0],
            AllowDomainEntry::Plain("api.openai.com".to_string())
        );
        match &config.allow_domain[1] {
            AllowDomainEntry::WithEndpoints { domain, .. } => assert_eq!(domain, "api.github.com"),
            AllowDomainEntry::Plain(_) => panic!("expected WithEndpoints"),
        }
    }

    /// #1374 / ADR-108: NetworkConfig.deny_domain is a plain Vec<String> —
    /// unlike allow_domain, it has no AllowDomainEntry/endpoint-rule variant.
    #[test]
    fn network_config_deny_domain_field_deserializes() {
        let json =
            r#"{"allow_domain":["good.com"],"deny_domain":["evil.com","*.ads.example.com"]}"#;
        let config: NetworkConfig = serde_json::from_str(json).unwrap();
        assert_eq!(config.allow_domain.len(), 1);
        assert_eq!(
            config.deny_domain,
            vec!["evil.com".to_string(), "*.ads.example.com".to_string()]
        );
    }

    #[test]
    fn network_config_deny_domain_defaults_empty() {
        let json = r#"{"allow_domain":["good.com"]}"#;
        let config: NetworkConfig = serde_json::from_str(json).unwrap();
        assert!(config.deny_domain.is_empty());
    }

    /// deny_domain merges via dedup_append (union, order-preserving),
    /// mirroring how open_port/listen_port/upstream_bypass merge — not the
    /// endpoint-aware merge_allow_domain used for allow_domain.
    #[test]
    fn merge_profiles_dedup_appends_deny_domain() {
        let base = Profile {
            network: NetworkConfig {
                deny_domain: vec!["base-evil.com".to_string()],
                ..NetworkConfig::default()
            },
            ..Profile::default()
        };
        let child = Profile {
            network: NetworkConfig {
                deny_domain: vec!["child-evil.com".to_string()],
                ..NetworkConfig::default()
            },
            ..Profile::default()
        };
        let merged = merge_profiles(base, child);
        assert_eq!(
            merged.network.deny_domain,
            vec!["base-evil.com".to_string(), "child-evil.com".to_string()]
        );
    }

    // ========================================================================
    // Plan 109-03 / D-06 (#1415): no_proxy field, merge, and overlap validation
    // ========================================================================

    /// #1415 / D-06: NetworkConfig.no_proxy is a plain Vec<String>, mirroring
    /// deny_domain's shape (no AllowDomainEntry/endpoint-rule variant).
    #[test]
    fn network_config_no_proxy_field_deserializes() {
        let json = r#"{"allow_domain":["good.com"],"no_proxy":["internal-tool","10.0.0.5"]}"#;
        let config: NetworkConfig = serde_json::from_str(json).unwrap();
        assert_eq!(config.allow_domain.len(), 1);
        assert_eq!(
            config.no_proxy,
            vec!["internal-tool".to_string(), "10.0.0.5".to_string()]
        );
    }

    #[test]
    fn network_config_no_proxy_defaults_empty() {
        let json = r#"{"allow_domain":["good.com"]}"#;
        let config: NetworkConfig = serde_json::from_str(json).unwrap();
        assert!(config.no_proxy.is_empty());
    }

    /// no_proxy merges via dedup_append (union, order-preserving), mirroring
    /// deny_domain/open_port/listen_port/upstream_bypass — not the
    /// endpoint-aware merge_allow_domain used for allow_domain.
    #[test]
    fn merge_profiles_dedup_appends_no_proxy() {
        let base = Profile {
            network: NetworkConfig {
                no_proxy: vec!["base-internal".to_string()],
                ..NetworkConfig::default()
            },
            ..Profile::default()
        };
        let child = Profile {
            network: NetworkConfig {
                no_proxy: vec!["child-internal".to_string()],
                ..NetworkConfig::default()
            },
            ..Profile::default()
        };
        let merged = merge_profiles(base, child);
        assert_eq!(
            merged.network.no_proxy,
            vec!["base-internal".to_string(), "child-internal".to_string()]
        );
    }

    /// D-06 non-negotiable regression test (verbatim name, upstream 1619275c):
    /// a profile declaring a no_proxy entry that overlaps its OWN allow_domain
    /// entry is rejected at parse time via validate_profile_no_proxy, wired
    /// into parse_profile_bytes.
    #[test]
    fn test_network_no_proxy_rejects_allow_domain_overlap() {
        let json =
            r#"{"network":{"allow_domain":["api.example.com"],"no_proxy":["api.example.com"]}}"#;
        let err = parse_profile_bytes(json.as_bytes())
            .expect_err("no_proxy overlapping allow_domain must be rejected");
        let msg = err.to_string();
        assert!(
            msg.contains("no_proxy") && msg.contains("api.example.com"),
            "error should name the overlapping no_proxy entry and host: {msg}"
        );
    }

    /// A non-overlapping no_proxy/allow_domain pair loads successfully.
    #[test]
    fn test_network_no_proxy_non_overlapping_allow_domain_is_valid() {
        let json =
            r#"{"network":{"allow_domain":["api.example.com"],"no_proxy":["internal-only"]}}"#;
        let profile =
            parse_profile_bytes(json.as_bytes()).expect("non-overlapping no_proxy must parse");
        assert_eq!(profile.network.no_proxy, vec!["internal-only".to_string()]);
    }

    /// D-06 non-negotiable regression test (verbatim name, upstream 1619275c):
    /// a CHILD profile's no_proxy entry overlapping a BASE profile's
    /// allow_domain entry (reached only through `extends` inheritance) is
    /// still rejected — the overlap check must run on the fully-merged
    /// profile (finalize_profile), not just each file's own unmerged fields.
    #[test]
    fn test_finalize_profile_rejects_inherited_no_proxy_allow_domain_overlap() {
        let base = Profile {
            network: NetworkConfig {
                allow_domain: vec![AllowDomainEntry::Plain("api.example.com".to_string())],
                ..NetworkConfig::default()
            },
            ..Profile::default()
        };
        let child = Profile {
            network: NetworkConfig {
                no_proxy: vec!["api.example.com".to_string()],
                ..NetworkConfig::default()
            },
            ..Profile::default()
        };
        // Each half is independently valid (no overlap visible within either
        // file alone) — only the merged profile exposes the conflict.
        let merged = merge_profiles(base, child);
        let err = finalize_profile(merged)
            .expect_err("inherited allow_domain overlap must be rejected on the merged profile");
        let msg = err.to_string();
        assert!(
            msg.contains("no_proxy") && msg.contains("api.example.com"),
            "error should name the overlapping no_proxy entry and host: {msg}"
        );
    }
}

/// Phase 58 Plan 01: tests for SessionHook + SessionHooks types and profile threading.
///
/// These tests cover:
/// - Basic deserialization of session_hooks.before and session_hooks.after
/// - Unknown-field rejection via `#[serde(deny_unknown_fields)]` on SessionHook
/// - merge_profiles Option-semantics: child slot wins per before/after slot
/// - Inheritance: child with no session_hooks inherits base hooks unchanged
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod session_hooks_tests {
    use super::*;

    /// Verify that a profile JSON with session_hooks.before.script + timeout_secs
    /// and session_hooks.after.script deserializes into SessionHooks with correct fields.
    #[test]
    fn test_session_hooks_basic_deserialize() {
        let json = r#"{
            "session_hooks": {
                "before": { "script": "/usr/local/bin/pre.sh", "timeout_secs": 30 },
                "after": { "script": "/usr/local/bin/post.sh" }
            }
        }"#;
        let profile: Profile = serde_json::from_str(json).unwrap();
        let before = profile
            .session_hooks
            .before
            .as_ref()
            .expect("before hook must be present");
        assert_eq!(
            before.script,
            std::path::PathBuf::from("/usr/local/bin/pre.sh"),
            "before.script must round-trip correctly"
        );
        assert_eq!(
            before.timeout_secs,
            Some(30),
            "before.timeout_secs must deserialize as Some(30)"
        );
        let after = profile
            .session_hooks
            .after
            .as_ref()
            .expect("after hook must be present");
        assert_eq!(
            after.script,
            std::path::PathBuf::from("/usr/local/bin/post.sh"),
            "after.script must round-trip correctly"
        );
        assert!(
            after.timeout_secs.is_none(),
            "after.timeout_secs must default to None when absent"
        );
    }

    /// Verify that `#[serde(deny_unknown_fields)]` on SessionHook rejects
    /// an unknown field (e.g. `unknown_field`) with a serde error.
    #[test]
    fn test_session_hooks_rejects_unknown_field() {
        // An unknown field inside a SessionHook object must be rejected.
        let json = r#"{
            "session_hooks": {
                "before": { "script": "/x/y.sh", "unknown_field": true }
            }
        }"#;
        let result: std::result::Result<Profile, _> = serde_json::from_str(json);
        assert!(
            result.is_err(),
            "SessionHook must reject unknown fields via deny_unknown_fields, got: {:?}",
            result
        );
    }

    /// Verify that `#[serde(deny_unknown_fields)]` on SessionHooks rejects
    /// an unknown top-level key inside the session_hooks object.
    #[test]
    fn test_session_hooks_rejects_unknown_top_level_field() {
        // An unknown field at the SessionHooks level must also be rejected.
        let json = r#"{
            "session_hooks": { "befor": { "script": "/x/y.sh" } }
        }"#;
        let result: std::result::Result<Profile, _> = serde_json::from_str(json);
        assert!(
            result.is_err(),
            "SessionHooks must reject unknown fields via deny_unknown_fields, got: {:?}",
            result
        );
    }

    /// Verify merge_profiles Option-semantics: child.before wins; base.after is
    /// inherited when child.after is None.
    #[test]
    fn test_merge_profiles_session_hooks_child_overrides_per_field() {
        let base = Profile {
            session_hooks: SessionHooks {
                before: Some(SessionHook {
                    script: std::path::PathBuf::from("/base/pre.sh"),
                    timeout_secs: None,
                    sha256: None,
                    source_pack: None,
                }),
                after: Some(SessionHook {
                    script: std::path::PathBuf::from("/base/post.sh"),
                    timeout_secs: Some(60),
                    sha256: None,
                    source_pack: None,
                }),
            },
            ..Default::default()
        };
        let child = Profile {
            session_hooks: SessionHooks {
                before: Some(SessionHook {
                    script: std::path::PathBuf::from("/child/pre.sh"),
                    timeout_secs: None,
                    sha256: None,
                    source_pack: None,
                }),
                after: None, // child does not set after → inherits from base
            },
            ..Default::default()
        };
        let merged = merge_profiles(base, child);
        let merged_before = merged.session_hooks.before.expect("before must be present");
        assert_eq!(
            merged_before.script,
            std::path::PathBuf::from("/child/pre.sh"),
            "child.before must win over base.before"
        );
        let merged_after = merged
            .session_hooks
            .after
            .expect("after must be inherited from base");
        assert_eq!(
            merged_after.script,
            std::path::PathBuf::from("/base/post.sh"),
            "base.after must be inherited when child.after is None"
        );
    }

    /// Verify that a child with no session_hooks at all inherits both
    /// base.session_hooks.before and base.session_hooks.after unchanged.
    #[test]
    fn test_merge_profiles_session_hooks_child_inherits_when_absent() {
        let base = Profile {
            session_hooks: SessionHooks {
                before: Some(SessionHook {
                    script: std::path::PathBuf::from("/base/pre.sh"),
                    timeout_secs: Some(10),
                    sha256: None,
                    source_pack: None,
                }),
                after: None,
            },
            ..Default::default()
        };
        let child = Profile::default(); // no session_hooks set
        let merged = merge_profiles(base, child);
        let before = merged
            .session_hooks
            .before
            .expect("before must be inherited from base");
        assert_eq!(
            before.script,
            std::path::PathBuf::from("/base/pre.sh"),
            "base.before must survive when child has no session_hooks"
        );
        assert_eq!(
            before.timeout_secs,
            Some(10),
            "base.before.timeout_secs must be preserved"
        );
        assert!(
            merged.session_hooks.after.is_none(),
            "after must remain None when both base and child have no after hook"
        );
    }
}

/// D-08 deviation tests: ADR-98 Cluster A fork-invariant verification.
///
/// These tests prove the two ADR-98-named Cluster A deviations survive upstream
/// commit 72bcfd66 (#1225 NetworkIntent) adoption. They document fork-specific
/// extensions not present in upstream that must remain intact post-absorption.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod d08_deviation_tests {
    use super::*;

    /// D-08 deviation test: WSL2ProxyFallback preservation.
    ///
    /// After upstream commit 72bcfd66 (#1225 NetworkIntent) adoption,
    /// `Wsl2ProxyPolicy` enum and its variants must remain accessible in
    /// `profile/mod.rs` — they are fork-specific extensions not present in upstream.
    ///
    /// This test proves the enum and its field on `SecurityConfig` survive
    /// Cluster A absorption (ADR-98 deviation 1).
    ///
    /// Fork deviation from 72bcfd66: Wsl2ProxyPolicy preserved (ADR-98 deviation 1)
    #[test]
    fn test_wsl2_proxy_policy_deviation_preserved() {
        // Prove both variants compile and are directly accessible.
        let _error: Wsl2ProxyPolicy = Wsl2ProxyPolicy::Error;
        let _insecure: Wsl2ProxyPolicy = Wsl2ProxyPolicy::InsecureProxy;

        // Prove the SecurityConfig struct carries the wsl2_proxy_policy field.
        let config = SecurityConfig {
            wsl2_proxy_policy: Some(Wsl2ProxyPolicy::Error),
            ..SecurityConfig::default()
        };
        assert!(
            config.wsl2_proxy_policy.is_some(),
            "wsl2_proxy_policy field must be present on SecurityConfig (ADR-98 deviation 1)"
        );
        assert_eq!(
            config.wsl2_proxy_policy,
            Some(Wsl2ProxyPolicy::Error),
            "wsl2_proxy_policy must carry the Error variant"
        );

        // Prove serde round-trip: Error variant serializes to "error" (snake_case).
        let json_error = serde_json::to_string(&Wsl2ProxyPolicy::Error).unwrap();
        assert_eq!(
            json_error, r#""error""#,
            "Wsl2ProxyPolicy::Error must serialize as \"error\""
        );
        let deserialized: Wsl2ProxyPolicy = serde_json::from_str(r#""error""#).unwrap();
        assert_eq!(
            deserialized,
            Wsl2ProxyPolicy::Error,
            "\"error\" must deserialize back to Wsl2ProxyPolicy::Error"
        );

        // Prove InsecureProxy variant round-trips as "insecure_proxy" (snake_case).
        let json_insecure = serde_json::to_string(&Wsl2ProxyPolicy::InsecureProxy).unwrap();
        assert_eq!(
            json_insecure, r#""insecure_proxy""#,
            "Wsl2ProxyPolicy::InsecureProxy must serialize as \"insecure_proxy\""
        );
        let deserialized_insecure: Wsl2ProxyPolicy =
            serde_json::from_str(r#""insecure_proxy""#).unwrap();
        assert_eq!(
            deserialized_insecure,
            Wsl2ProxyPolicy::InsecureProxy,
            "\"insecure_proxy\" must deserialize back to Wsl2ProxyPolicy::InsecureProxy"
        );
    }
}

/// Phase 110 Plan 01 (PROF-01): tests for `platform_overrides` — the per-OS
/// profile-patch model ported from upstream `ae1c513e` (#1371) +
/// `719975cf` (#1380), and its D-08a fail-secure interaction with the
/// existing `windows_low_il_broker`/`windows_interpreters` OR/union merge
/// semantics (Phase 51/T-51A-02).
///
/// Host-portable by construction: every test that needs to hit the "current
/// platform" override slot uses `override_for_current_platform` (keyed off
/// `crate::platform::current_os_name()`) instead of hardcoding "windows" or
/// "macos"/"linux", so the whole module passes identically on Linux, macOS,
/// and Windows CI/dev hosts (D-12).
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod platform_overrides_tests {
    use super::*;

    /// Wrap `patch` in a `PlatformOverrides` whose slot matches the platform
    /// this test binary is actually running on, so tests exercise
    /// `for_current_platform` regardless of host OS.
    fn override_for_current_platform(patch: Profile) -> PlatformOverrides {
        let boxed = Some(Box::new(PlatformOverride(patch)));
        match crate::platform::current_os_name() {
            "macos" => PlatformOverrides {
                macos: boxed,
                ..PlatformOverrides::default()
            },
            "linux" => PlatformOverrides {
                linux: boxed,
                ..PlatformOverrides::default()
            },
            "windows" => PlatformOverrides {
                windows: boxed,
                ..PlatformOverrides::default()
            },
            other => panic!("unsupported test platform: {other}"),
        }
    }

    /// Local copy of the `mod tests` schema-validation helper (that one is
    /// private to its own module) — validates a JSON string against the
    /// embedded profile schema.
    fn validate_against_schema(json_str: &str) -> std::result::Result<(), String> {
        let schema_str = crate::config::embedded::embedded_profile_schema();
        let schema: serde_json::Value =
            serde_json::from_str(schema_str).expect("schema is valid JSON");
        let instance: serde_json::Value =
            serde_json::from_str(json_str).expect("instance is valid JSON");
        let validator = jsonschema::validator_for(&schema).expect("schema compiles");
        let errors: Vec<_> = validator.iter_errors(&instance).collect();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors
                .iter()
                .map(|e| format!("{} at {}", e, e.instance_path()))
                .collect::<Vec<_>>()
                .join("; "))
        }
    }

    /// Ported from `ae1c513e`: a profile declaring `platform_overrides.macos`
    /// and `.linux` parses, and only the declared entries are `Some` —
    /// `.windows` (undeclared) stays `None`.
    #[test]
    fn platform_overrides_parses_and_serializes() {
        let json = r#"{
            "meta": { "name": "po-parse-test" },
            "platform_overrides": {
                "macos": { "filesystem": { "allow": ["/mac/only"] } },
                "linux": { "filesystem": { "allow": ["/linux/only"] } }
            }
        }"#;
        let profile: Profile = serde_json::from_str(json).expect("parse profile");
        let po = profile
            .platform_overrides
            .as_ref()
            .expect("platform_overrides must be Some");
        assert!(po.macos.is_some(), "macos slot must be declared");
        assert!(po.linux.is_some(), "linux slot must be declared");
        assert!(
            po.windows.is_none(),
            "windows slot must stay None (undeclared)"
        );
        assert_eq!(
            po.macos.as_ref().unwrap().0.filesystem.allow,
            vec!["/mac/only".to_string()]
        );

        // Round-trip: serialize back out and confirm the declared slots
        // survive while the undeclared `windows` slot is omitted
        // (skip_serializing_if = "Option::is_none").
        let value = serde_json::to_value(&profile).expect("serialize profile");
        let po_value = &value["platform_overrides"];
        assert!(po_value.get("macos").is_some());
        assert!(po_value.get("linux").is_some());
        assert!(
            po_value.get("windows").is_none(),
            "undeclared windows slot must not be serialized"
        );
    }

    /// T-110-02: nested `extends` inside an override block is a parse error.
    #[test]
    fn platform_overrides_rejects_nested_extends() {
        let json = r#"{
            "meta": { "name": "po-nested-extends-test" },
            "platform_overrides": {
                "linux": { "extends": "some-base" }
            }
        }"#;
        let err = serde_json::from_str::<Profile>(json)
            .expect_err("nested extends inside platform_overrides must be rejected");
        assert!(
            err.to_string().contains("extends"),
            "error must mention extends: {err}"
        );
    }

    /// T-110-02: nested `platform_overrides` inside an override block is a
    /// parse error.
    #[test]
    fn platform_overrides_rejects_nested_platform_overrides() {
        let json = r#"{
            "meta": { "name": "po-nested-po-test" },
            "platform_overrides": {
                "linux": { "platform_overrides": { "linux": {} } }
            }
        }"#;
        let err = serde_json::from_str::<Profile>(json)
            .expect_err("nested platform_overrides must be rejected");
        assert!(
            err.to_string().contains("platform_overrides"),
            "error must mention platform_overrides: {err}"
        );
    }

    /// An override for the CURRENT platform adds a filesystem read path that
    /// appears in the finalized profile.
    #[test]
    fn platform_overrides_merge_adds_filesystem_paths() {
        let patch = Profile {
            filesystem: FilesystemConfig {
                allow: vec!["/from/override".to_string()],
                ..FilesystemConfig::default()
            },
            ..Profile::default()
        };
        let mut profile = Profile::default();
        profile.meta.name = "po-merge-test".to_string();
        profile.platform_overrides = Some(override_for_current_platform(patch));

        let result = apply_platform_overrides(profile)
            .expect("apply_platform_overrides must succeed for a valid override");
        assert!(
            result
                .filesystem
                .allow
                .contains(&"/from/override".to_string()),
            "the current-platform override's filesystem.allow entry must be merged in"
        );
        assert!(
            result.platform_overrides.is_none(),
            "platform_overrides must be consumed (taken) once applied"
        );
    }

    /// `719975cf`: a valid `set_vars` entry declared only inside an override
    /// survives `finalize_profile` and is present in the finalized profile's
    /// environment.
    #[test]
    fn platform_overrides_valid_set_vars_merged_and_accepted() {
        let mut set_vars = std::collections::HashMap::new();
        set_vars.insert("MY_OVERRIDE_VAR".to_string(), "from-override".to_string());
        let patch = Profile {
            environment: Some(EnvironmentConfig {
                set_vars,
                ..EnvironmentConfig::default()
            }),
            ..Profile::default()
        };
        let mut profile = Profile::default();
        profile.meta.name = "po-set-vars-valid-test".to_string();
        profile.platform_overrides = Some(override_for_current_platform(patch));

        let finalized = finalize_profile(profile)
            .expect("finalize_profile must accept a valid override-introduced set_vars entry");
        assert_eq!(
            finalized
                .environment
                .as_ref()
                .and_then(|e| e.set_vars.get("MY_OVERRIDE_VAR")),
            Some(&"from-override".to_string()),
            "override-introduced set_vars entry must survive to the finalized profile"
        );
    }

    /// `719975cf` (T-110-03): an invalid/reserved `set_vars` key (`PATH`)
    /// declared only inside an override is rejected by `finalize_profile`,
    /// proving the post-merge re-validation actually runs (not just the
    /// pre-merge validators, which never see override-introduced values).
    #[test]
    fn platform_overrides_set_vars_validated_after_merge() {
        let mut set_vars = std::collections::HashMap::new();
        set_vars.insert("PATH".to_string(), "/should/be/rejected".to_string());
        let patch = Profile {
            environment: Some(EnvironmentConfig {
                set_vars,
                ..EnvironmentConfig::default()
            }),
            ..Profile::default()
        };
        let mut profile = Profile::default();
        profile.meta.name = "po-set-vars-invalid-test".to_string();
        profile.platform_overrides = Some(override_for_current_platform(patch));

        let err = finalize_profile(profile).expect_err(
            "an override-introduced reserved set_vars key (PATH) must be rejected by \
             finalize_profile's post-merge re-validation",
        );
        assert!(
            err.to_string().contains("PATH"),
            "error must name the rejected key: {err}"
        );
    }

    /// D-10 core regression test: a BASE profile's `platform_overrides`
    /// survives `extends` resolution into a child that does not itself
    /// declare an override, and is then consumed (becomes `None`) only
    /// after `finalize_profile` applies it.
    #[test]
    fn platform_overrides_on_base_survive_extends_resolution() {
        let dir = tempfile::tempdir().expect("tmpdir");
        let base_path = dir.path().join("po-base.json");
        let child_path = dir.path().join("po-child.json");

        let os_key = crate::platform::current_os_name();
        std::fs::write(
            &base_path,
            format!(
                r#"{{
                    "meta": {{ "name": "po-base" }},
                    "platform_overrides": {{
                        "{os_key}": {{ "filesystem": {{ "allow": ["/from/base/override"] }} }}
                    }}
                }}"#
            ),
        )
        .expect("write base profile");
        std::fs::write(
            &child_path,
            r#"{
                "meta": { "name": "po-child" },
                "extends": "po-base"
            }"#,
        )
        .expect("write child profile");

        // Pre-finalize: resolve_extends alone (via load_from_file) must
        // preserve the base's platform_overrides intact — this is the exact
        // seam D-10 fixes (upstream ae1c513e without 719975cf's fix would
        // silently drop it here).
        let resolved = load_from_file(&child_path).expect("resolve extends");
        assert!(
            resolved.platform_overrides.is_some(),
            "the base profile's platform_overrides must survive extends resolution \
             into a child that does not itself declare an override (D-10)"
        );

        // Full load (resolve_extends + finalize_profile) must both apply the
        // override AND consume the field.
        let finalized = load_profile_from_path(&child_path).expect("load profile");
        assert!(
            finalized
                .filesystem
                .allow
                .contains(&"/from/base/override".to_string()),
            "the base's platform_overrides entry must be applied to the finalized profile"
        );
        assert!(
            finalized.platform_overrides.is_none(),
            "platform_overrides must be consumed (None) only after finalize_profile applies it"
        );
    }

    /// D-10: merging a base override and a child override for the SAME OS
    /// key deep-merges (dedup-append on filesystem.allow) rather than one
    /// replacing the other.
    #[test]
    fn platform_overrides_same_os_key_deep_merges_not_clobbers() {
        let base_patch = Profile {
            filesystem: FilesystemConfig {
                allow: vec!["/from/base/slot".to_string()],
                ..FilesystemConfig::default()
            },
            ..Profile::default()
        };
        let child_patch = Profile {
            filesystem: FilesystemConfig {
                allow: vec!["/from/child/slot".to_string()],
                ..FilesystemConfig::default()
            },
            ..Profile::default()
        };
        let base_po = override_for_current_platform(base_patch);
        let child_po = override_for_current_platform(child_patch);

        let merged = merge_platform_overrides(Some(base_po), Some(child_po))
            .expect("merging two Some(PlatformOverrides) must produce Some");
        let slot = match crate::platform::current_os_name() {
            "macos" => merged.macos,
            "linux" => merged.linux,
            "windows" => merged.windows,
            other => panic!("unsupported test platform: {other}"),
        }
        .expect("the current-platform slot must be Some after merging two same-slot overrides");
        assert_eq!(
            slot.0.filesystem.allow,
            vec![
                "/from/base/slot".to_string(),
                "/from/child/slot".to_string()
            ],
            "same-OS-key override merge must dedup-append, not clobber"
        );
    }

    /// D-10: merging base-only and child-only overrides for DIFFERENT OS
    /// slots preserves both.
    #[test]
    fn platform_overrides_merge_per_os_key_child_wins() {
        let base_po = PlatformOverrides {
            macos: Some(Box::new(PlatformOverride(Profile::default()))),
            ..PlatformOverrides::default()
        };
        let child_po = PlatformOverrides {
            linux: Some(Box::new(PlatformOverride(Profile::default()))),
            ..PlatformOverrides::default()
        };

        let merged = merge_platform_overrides(Some(base_po), Some(child_po))
            .expect("merging two Some(PlatformOverrides) must produce Some");
        assert!(
            merged.macos.is_some(),
            "base-only macos slot must be preserved"
        );
        assert!(
            merged.linux.is_some(),
            "child-only linux slot must be preserved"
        );
        assert!(
            merged.windows.is_none(),
            "neither side declared windows — must stay None"
        );
    }

    /// D-08 back-compat proof: a profile setting ONLY the top-level
    /// `windows_low_il_broker: true` (no `platform_overrides`) resolves
    /// `windows_low_il_broker == true` after `finalize_profile`.
    #[test]
    fn platform_overrides_top_level_windows_low_il_broker_still_resolves_true() {
        let mut profile = Profile {
            windows_low_il_broker: true,
            ..Profile::default()
        };
        profile.meta.name = "po-d08-top-level-test".to_string();
        let finalized = finalize_profile(profile).expect("finalize must succeed");
        assert!(
            finalized.windows_low_il_broker,
            "top-level windows_low_il_broker=true (no platform_overrides) must still \
             resolve true after finalize_profile (D-08 back-compat)"
        );
    }

    /// D-08 back-compat proof: a profile setting ONLY
    /// `platform_overrides.<current-os>.windows_low_il_broker: true` (top-level
    /// flag absent/false) resolves `windows_low_il_broker == true` after
    /// `finalize_profile` — the new form is reachable and has real effect.
    #[test]
    fn platform_overrides_new_form_windows_low_il_broker_resolves_true() {
        let patch = Profile {
            windows_low_il_broker: true,
            ..Profile::default()
        };
        let mut profile = Profile::default();
        profile.meta.name = "po-d08-new-form-test".to_string();
        profile.platform_overrides = Some(override_for_current_platform(patch));

        let finalized = finalize_profile(profile).expect("finalize must succeed");
        assert!(
            finalized.windows_low_il_broker,
            "platform_overrides.<os>.windows_low_il_broker=true must resolve true \
             after finalize_profile (D-08: new form is reachable)"
        );
    }

    /// D-08a distinguishing proof (REQUIRED — this is the fix for the
    /// checker BLOCKER): a profile setting the top-level
    /// `windows_low_il_broker: true` AND
    /// `platform_overrides.<current-os>.windows_low_il_broker: false`
    /// resolves `windows_low_il_broker == true` after `finalize_profile`.
    ///
    /// This is the ONLY input shape that distinguishes fail-secure OR/union
    /// semantics from new-form-wins semantics — the two D-08 tests above
    /// cannot tell them apart, since both produce `true` under either
    /// semantics. `true` here is INTENDED fail-secure behavior per D-08a,
    /// NOT a bug: a `platform_overrides.windows` override can never silently
    /// disable a security opt-in the base profile enabled.
    #[test]
    fn platform_overrides_windows_low_il_broker_or_semantics_top_level_true_override_false_stays_true(
    ) {
        let patch = Profile {
            windows_low_il_broker: false,
            ..Profile::default()
        };
        let mut profile = Profile {
            windows_low_il_broker: true,
            ..Profile::default()
        };
        profile.meta.name = "po-d08a-or-semantics-test".to_string();
        profile.platform_overrides = Some(override_for_current_platform(patch));

        let finalized = finalize_profile(profile).expect("finalize must succeed");
        assert!(
            finalized.windows_low_il_broker,
            "D-08a: top-level windows_low_il_broker=true + \
             platform_overrides.<os>.windows_low_il_broker=false must stay true \
             (fail-secure OR semantics — an override may tighten, never loosen)"
        );
    }

    /// D-08a `windows_interpreters` union proof (cheap to add, same
    /// tighten-only class as the broker flag): a profile setting a top-level
    /// `windows_interpreters` list AND a
    /// `platform_overrides.<current-os>.windows_interpreters` list resolves
    /// to the UNION of both (dedup-append) after `finalize_profile` — an
    /// override cannot REMOVE an interpreter the base already granted.
    #[test]
    fn platform_overrides_windows_interpreters_union_not_replace() {
        let patch = Profile {
            windows_interpreters: vec!["node.exe".to_string()],
            ..Profile::default()
        };
        let mut profile = Profile {
            windows_interpreters: vec!["python.exe".to_string()],
            ..Profile::default()
        };
        profile.meta.name = "po-d08a-interpreters-union-test".to_string();
        profile.platform_overrides = Some(override_for_current_platform(patch));

        let finalized = finalize_profile(profile).expect("finalize must succeed");
        assert_eq!(
            finalized.windows_interpreters,
            vec!["python.exe".to_string(), "node.exe".to_string()],
            "D-08a: windows_interpreters must be the union (dedup-append) of the \
             top-level list and the platform_overrides.<os> list, never a replace"
        );
    }

    /// v3.6 milestone audit finding NEW-02 regression, split into two
    /// complementary tests (D-03, Phase 115, closing ACC-04's missing
    /// `spiffe` assertion).
    ///
    /// `custom_credentials` is a `HashMap`, so the old bare
    /// `merged.extend(child…)` was WHOLE-VALUE REPLACE PER KEY. A
    /// `platform_overrides.<os>` block redefining an existing credential name
    /// — a wholly ordinary thing to do, e.g. to point one OS at a different
    /// `upstream` — therefore silently STRIPPED that route's `capture`,
    /// leaving the OAuth-token rewrite off on that OS only. The real token
    /// then reached the sandboxed agent unrewritten: the exact outcome Phase
    /// 114's goal names as forbidden, reachable without any exotic config.
    ///
    /// It also contradicted this file's own D-08a invariant — an override
    /// "may tighten (add) but never silently loosen (disable/remove)".
    ///
    /// This test proves the same inheritance behavior through the real,
    /// validation-routed pipeline (`override_for_current_platform` +
    /// `finalize_profile`), for a profile shape that could actually ship:
    /// only `credential_key` is populated among the four mutually-exclusive
    /// auth fields (`credential_key`/`auth`/`aws_auth`/`spiffe`), so
    /// `validate_custom_credential`'s exclusion rules never fire and
    /// `finalize_profile(...).expect(...)` succeeds cleanly. The exhaustive,
    /// validation-agnostic assertion over every field (including all four
    /// mutually-exclusive fields populated simultaneously) lives in the
    /// sibling test below,
    /// `platform_overrides_custom_credential_merge_exhaustive_over_every_field`.
    #[test]
    fn platform_overrides_custom_credential_collision_inherits_via_pipeline() {
        use nono_proxy::config::{
            CaptureConfig, CaptureResponseField, CaptureResponseFieldKind, EndpointRule,
        };

        fn pipeline_base_cred(upstream: &str) -> CustomCredentialDef {
            CustomCredentialDef {
                rate_limit: None,
                upstream: upstream.to_string(),
                credential_key: Some("test_credential_key_base".to_string()),
                auth: None,
                inject_mode: Some(InjectMode::Header),
                inject_header: Some("X-Base-Auth".to_string()),
                credential_format: Some("Bearer {}".to_string()),
                path_pattern: Some("/base/{}/path".to_string()),
                path_replacement: Some("/base/{}/replacement".to_string()),
                query_param_name: Some("base_api_key".to_string()),
                env_var: Some("BASE_ENV_VAR".to_string()),
                endpoint_rules: vec![EndpointRule {
                    method: "GET".to_string(),
                    path: "/base/allowed".to_string(),
                }],
                tls_ca: Some("/base/ca.pem".to_string()),
                aws_auth: None,
                spiffe: None,
                capture: Some(CaptureConfig {
                    response_fields: vec![CaptureResponseField {
                        path: "access_token".to_string(),
                        kind: CaptureResponseFieldKind::Jwt,
                    }],
                    request_nonce_fields: vec!["code_verifier".to_string()],
                    max_response_bytes: Some(65536),
                }),
            }
        }

        fn pipeline_override_cred(upstream: &str) -> CustomCredentialDef {
            CustomCredentialDef {
                rate_limit: None,
                upstream: upstream.to_string(),
                credential_key: None,
                auth: None,
                inject_mode: None,
                inject_header: None,
                credential_format: None,
                path_pattern: None,
                path_replacement: None,
                query_param_name: None,
                env_var: None,
                endpoint_rules: Vec::new(),
                tls_ca: None,
                aws_auth: None,
                spiffe: None,
                capture: None,
            }
        }

        let base_def = pipeline_base_cred("https://token.example.com");
        // The override redefines the SAME credential name, changing only
        // `upstream`, and says nothing at all about any other field.
        let override_def = pipeline_override_cred("https://token.windows.example.com");

        let mut base_creds = std::collections::HashMap::new();
        base_creds.insert("tokensvc".to_string(), base_def);
        let mut override_creds = std::collections::HashMap::new();
        override_creds.insert("tokensvc".to_string(), override_def);

        let patch = Profile {
            network: NetworkConfig {
                custom_credentials: override_creds,
                ..NetworkConfig::default()
            },
            ..Profile::default()
        };
        let mut profile = Profile {
            network: NetworkConfig {
                custom_credentials: base_creds,
                ..NetworkConfig::default()
            },
            ..Profile::default()
        };
        profile.meta.name = "po-new02-inherits-via-pipeline".to_string();
        profile.platform_overrides = Some(override_for_current_platform(patch));

        // Routed through the real validation-gated pipeline — proves the
        // inheritance fix does not merely satisfy the merge function in
        // isolation, but survives `validate_custom_credential`'s rules too.
        let finalized = finalize_profile(profile).expect("finalize must succeed");
        let resolved = finalized
            .network
            .custom_credentials
            .get("tokensvc")
            .expect("the credential must survive the override merge");

        assert_eq!(
            resolved.upstream, "https://token.windows.example.com",
            "the override's own explicitly-stated change must still apply — this fix must not \
             turn the override into a no-op"
        );
        assert_eq!(
            resolved.credential_key.as_deref(),
            Some("test_credential_key_base"),
            "an override that omits credential_key must inherit the base's value"
        );
        assert_eq!(
            resolved.inject_mode,
            Some(InjectMode::Header),
            "D-01: an override that omits inject_mode must inherit the base's value, not reset \
             to a hardcoded default"
        );
        assert_eq!(
            resolved.inject_header.as_deref(),
            Some("X-Base-Auth"),
            "D-01 (closes NEW-05): an override that omits inject_header must inherit the base's \
             value, not silently reset a non-Authorization header back to \"Authorization\""
        );
        assert_eq!(
            resolved.credential_format.as_deref(),
            Some("Bearer {}"),
            "credential_format must inherit"
        );
        assert_eq!(
            resolved.path_pattern.as_deref(),
            Some("/base/{}/path"),
            "path_pattern must inherit"
        );
        assert_eq!(
            resolved.path_replacement.as_deref(),
            Some("/base/{}/replacement"),
            "path_replacement must inherit"
        );
        assert_eq!(
            resolved.query_param_name.as_deref(),
            Some("base_api_key"),
            "query_param_name must inherit"
        );
        assert_eq!(
            resolved.env_var.as_deref(),
            Some("BASE_ENV_VAR"),
            "env_var must inherit"
        );
        assert_eq!(
            resolved.tls_ca.as_deref(),
            Some("/base/ca.pem"),
            "tls_ca must inherit"
        );
        assert_eq!(
            resolved.endpoint_rules.len(),
            1,
            "endpoint_rules must inherit the base's non-empty rules, not silently clear (the \
             Vec-is-empty inheritance arm, distinct from the .or(base) Option arms)"
        );
        assert!(
            resolved.capture.is_some(),
            "NEW-02: a platform_overrides block that redefines a credential without mentioning \
             `capture` must NOT strip it — silently dropping the OAuth-capture rewrite on one OS \
             lets the real token reach the sandboxed agent (D-08a: tighten, never loosen)"
        );
        assert_eq!(
            resolved
                .capture
                .as_ref()
                .map(|c| c.response_fields.len())
                .unwrap_or(0),
            1,
            "the inherited capture config must be the base's real one, not an empty placeholder"
        );
    }

    /// D-03 (Phase 115, closing ACC-04): the exhaustive merge-arm assertion
    /// over every `CustomCredentialDef` field. ACC-04 flagged that the prior
    /// version of this test asserted `capture` but never `spiffe` — one of
    /// the 12 (now 14, post D-01) `.or(base)` arms in
    /// `merge_custom_credential_def` went unverified.
    ///
    /// This test deliberately bypasses `validate_custom_credential` (and
    /// therefore `override_for_current_platform`/`finalize_profile`) by
    /// calling `merge_custom_credential_def` directly. That is what makes it
    /// exhaustive: `credential_key`, `auth`, `aws_auth`, and `spiffe` are
    /// mutually exclusive only at the *validation* layer — the merge
    /// function itself performs the same `.or(base)` merge regardless of
    /// which auth fields are simultaneously populated. Calling the merge
    /// function directly lets `base_def` set all four at once, so this test
    /// is immune to `validate_custom_credential` ever growing a new
    /// mutual-exclusion rule (as Plan 115-03's D-13/D-14 are about to do) —
    /// a future rule change can never silently narrow what this test
    /// exercises. The companion test above,
    /// `platform_overrides_custom_credential_collision_inherits_via_pipeline`,
    /// proves the same inheritance behavior through the real pipeline for a
    /// profile shape that could actually ship.
    #[test]
    fn platform_overrides_custom_credential_merge_exhaustive_over_every_field() {
        use nono_proxy::config::{
            AwsAuthConfig, CaptureConfig, CaptureResponseField, CaptureResponseFieldKind,
            ClientAssertionConfig, EndpointRule, OAuth2Config, SpiffeAuthConfig,
        };

        let base_def = CustomCredentialDef {
            rate_limit: None,
            upstream: "https://token.example.com".to_string(),
            credential_key: Some("exhaustive-credential-key-base".to_string()),
            auth: Some(OAuth2Config {
                token_url: "https://auth.example.com/token".to_string(),
                client_id: String::new(),
                client_secret: String::new(),
                scope: String::new(),
                client_assertion: Some(ClientAssertionConfig::SpiffeJwt {
                    workload_api_socket: "/tmp/base.sock".to_string(),
                    audience: vec!["base-aud".to_string()],
                    svid_hint: None,
                }),
                extra_params: std::collections::HashMap::new(),
            }),
            inject_mode: Some(InjectMode::Header),
            inject_header: Some("X-Base-Exhaustive".to_string()),
            credential_format: Some("Bearer {}".to_string()),
            path_pattern: Some("/base-exhaustive/{}/path".to_string()),
            path_replacement: Some("/base-exhaustive/{}/replacement".to_string()),
            query_param_name: Some("base_exhaustive_api_key".to_string()),
            env_var: Some("BASE_EXHAUSTIVE_ENV_VAR".to_string()),
            endpoint_rules: vec![EndpointRule {
                method: "POST".to_string(),
                path: "/base-exhaustive/allowed".to_string(),
            }],
            tls_ca: Some("/base-exhaustive/ca.pem".to_string()),
            aws_auth: Some(AwsAuthConfig {
                profile: Some("base-aws-profile".to_string()),
                region: Some("us-east-1".to_string()),
                service: Some("execute-api".to_string()),
            }),
            spiffe: Some(SpiffeAuthConfig::Jwt {
                workload_api_socket: "/tmp/base-spiffe.sock".to_string(),
                audience: vec!["base-spiffe-aud".to_string()],
                inject_header: "X-Spiffe".to_string(),
                credential_format: None,
                svid_hint: None,
            }),
            capture: Some(CaptureConfig {
                response_fields: vec![CaptureResponseField {
                    path: "access_token".to_string(),
                    kind: CaptureResponseFieldKind::Jwt,
                }],
                request_nonce_fields: vec!["code_verifier".to_string()],
                max_response_bytes: Some(65536),
            }),
        };

        // The override redefines only `upstream` — everything else is
        // `None`/empty, mirroring what a `platform_overrides.<os>` block
        // that only wants a different upstream URL would actually write.
        let override_def = CustomCredentialDef {
            rate_limit: None,
            upstream: "https://token.windows.example.com".to_string(),
            credential_key: None,
            auth: None,
            inject_mode: None,
            inject_header: None,
            credential_format: None,
            path_pattern: None,
            path_replacement: None,
            query_param_name: None,
            env_var: None,
            endpoint_rules: Vec::new(),
            tls_ca: None,
            aws_auth: None,
            spiffe: None,
            capture: None,
        };

        let merged = merge_custom_credential_def(base_def.clone(), override_def);

        assert_eq!(
            merged.upstream, "https://token.windows.example.com",
            "upstream is deliberately required-on-the-child (D-02) — it must take the \
             override's value, never inherit"
        );
        assert_eq!(
            merged.credential_key, base_def.credential_key,
            "credential_key must inherit"
        );
        assert_eq!(merged.auth, base_def.auth, "auth must inherit");
        assert_eq!(
            merged.inject_mode, base_def.inject_mode,
            "D-01: inject_mode must inherit, not reset to a hardcoded default"
        );
        assert_eq!(
            merged.inject_header, base_def.inject_header,
            "D-01 (closes NEW-05): inject_header must inherit, not silently reset a \
             non-Authorization header back to \"Authorization\""
        );
        assert_eq!(
            merged.credential_format, base_def.credential_format,
            "credential_format must inherit"
        );
        assert_eq!(
            merged.path_pattern, base_def.path_pattern,
            "path_pattern must inherit"
        );
        assert_eq!(
            merged.path_replacement, base_def.path_replacement,
            "path_replacement must inherit"
        );
        assert_eq!(
            merged.query_param_name, base_def.query_param_name,
            "query_param_name must inherit"
        );
        assert_eq!(merged.env_var, base_def.env_var, "env_var must inherit");
        assert_eq!(
            merged.endpoint_rules, base_def.endpoint_rules,
            "endpoint_rules must inherit the base's non-empty rules (the Vec-is-empty \
             inheritance arm)"
        );
        assert_eq!(merged.tls_ca, base_def.tls_ca, "tls_ca must inherit");
        assert_eq!(
            merged.aws_auth, base_def.aws_auth,
            "aws_auth must inherit — populated simultaneously with credential_key/auth/spiffe \
             here, which only `validate_custom_credential` would reject, not this merge fn"
        );
        assert_eq!(
            merged.spiffe, base_def.spiffe,
            "ACC-04: spiffe must inherit — this is the assertion the prior version of this test \
             omitted, closing the milestone-audit finding"
        );
        assert_eq!(
            merged.capture, base_def.capture,
            "capture must inherit (NEW-02's original regression)"
        );
    }

    /// D-10 Wave-0 gap closure (`110-VALIDATION.md`): a profile using BOTH
    /// `platform_overrides` and an existing field (`open_port`) validates
    /// successfully against `nono-profile.schema.json` via the fork's
    /// existing `validate_against_schema()` — proving the Task 1 schema edit
    /// is accepted, not merely a JSON key nobody exercises.
    #[test]
    fn platform_overrides_validates_against_schema_alongside_existing_fields() {
        let json = r#"{
            "meta": { "name": "po-schema-test" },
            "network": { "open_port": [3000] },
            "platform_overrides": {
                "windows": { "windows_low_il_broker": true },
                "linux": { "filesystem": { "allow": ["/linux/only"] } },
                "macos": { "filesystem": { "allow": ["/mac/only"] } }
            }
        }"#;
        validate_against_schema(json).expect(
            "a profile using both platform_overrides and existing fields (open_port) \
             must pass schema validation",
        );
    }

    /// Wave-0 gap closure (`110-VALIDATION.md`): a profile using
    /// `open_port_range`/`listen_port_range` validates successfully against
    /// `nono-profile.schema.json` via the fork's existing
    /// `validate_against_schema()` — proving the Task 1 schema edit is
    /// accepted, not merely a JSON key that only `serde` happens to parse
    /// (Pitfall 4 / T-110-12).
    #[test]
    fn port_ranges_validate_against_schema() {
        let json = r#"{
            "meta": { "name": "port-range-schema-test" },
            "network": {
                "open_port_range": [[3000, 3010]],
                "listen_port_range": [[8000, 8010]]
            }
        }"#;
        validate_against_schema(json).expect(
            "a profile using open_port_range/listen_port_range must pass schema validation",
        );
    }

    /// A profile JSON with `open_port_range`/`listen_port_range` parses
    /// successfully via serde and the values round-trip onto `NetworkConfig`.
    #[test]
    fn port_ranges_parse_from_json() {
        let json = r#"{
            "meta": { "name": "port-range-parse-test" },
            "network": {
                "open_port_range": [[3000, 3010]],
                "listen_port_range": [[8000, 8010]]
            }
        }"#;
        let profile: Profile = serde_json::from_str(json).expect("must parse");
        assert_eq!(profile.network.open_port_range, vec![[3000, 3010]]);
        assert_eq!(profile.network.listen_port_range, vec![[8000, 8010]]);
    }

    /// `merge_profiles` unions `open_port_range`/`listen_port_range` from
    /// base+child (dedup_append semantics), same as `open_port`/`listen_port`.
    #[test]
    fn merge_profiles_unions_port_ranges() {
        let base = Profile {
            network: NetworkConfig {
                open_port_range: vec![[3000, 3010]],
                listen_port_range: vec![[8000, 8010]],
                ..NetworkConfig::default()
            },
            ..Profile::default()
        };
        let child = Profile {
            network: NetworkConfig {
                open_port_range: vec![[4000, 4010]],
                listen_port_range: vec![[9000, 9010]],
                ..NetworkConfig::default()
            },
            ..Profile::default()
        };
        let merged = merge_profiles(base, child);
        assert_eq!(
            merged.network.open_port_range,
            vec![[3000, 3010], [4000, 4010]]
        );
        assert_eq!(
            merged.network.listen_port_range,
            vec![[8000, 8010], [9000, 9010]]
        );
    }

    // ── Phase 122 plan 06 (NETH-03): fatal network entries at profile load ──

    #[test]
    fn neth03_profile_rejects_allow_domain_host_port() {
        let json = r#"{"network":{"allow_domain":["x.com:443"]}}"#;
        let err = parse_profile_bytes(json.as_bytes()).unwrap_err();
        assert!(err.to_string().contains("x.com:443"), "{err}");
    }

    #[test]
    fn neth03_profile_accepts_deny_domain_host_port() {
        let json = r#"{"network":{"allow_domain":["x.com"],"deny_domain":["x.com:443"]}}"#;
        assert!(parse_profile_bytes(json.as_bytes()).is_ok());
    }

    #[test]
    fn neth03_profile_rejects_malformed_no_proxy_and_upstream_bypass() {
        let json = r#"{"network":{"no_proxy":["has space"]}}"#;
        assert!(parse_profile_bytes(json.as_bytes()).is_err());
        let json = r#"{"network":{"upstream_bypass":["bad host"]}}"#;
        assert!(parse_profile_bytes(json.as_bytes()).is_err());
        let json = r#"{"network":{"upstream_bypass":["internal.corp:80"]}}"#;
        assert!(parse_profile_bytes(json.as_bytes()).is_err());
        let json =
            r#"{"network":{"no_proxy":["*.internal.corp"],"upstream_bypass":["*.private.net"]}}"#;
        assert!(parse_profile_bytes(json.as_bytes()).is_ok());
    }

    #[test]
    fn neth03_finalize_rejects_inherited_allow_host_port() {
        let p = Profile {
            network: NetworkConfig {
                allow_domain: vec![AllowDomainEntry::Plain("x.com:443".to_string())],
                ..NetworkConfig::default()
            },
            ..Profile::default()
        };
        assert!(finalize_profile(p).is_err());
    }

    /// Every built-in profile still loads and resolves its network policy under
    /// the fatal NETH-03 grammar.
    #[test]
    fn neth03_all_builtin_profiles_load_and_resolve_network_policy() {
        let names = builtin::list_builtin();
        assert!(!names.is_empty());
        let policy = crate::network_policy::load_network_policy(
            crate::config::embedded::embedded_network_policy_json(),
        )
        .unwrap();
        for name in names {
            let profile = load_profile(&name)
                .unwrap_or_else(|e| panic!("built-in profile {name} failed to load: {e}"));
            crate::network_policy::validate_allow_domain_entries(
                &policy,
                &profile.network.allow_domain,
            )
            .unwrap_or_else(|e| panic!("built-in profile {name} allow_domain: {e}"));
            crate::network_policy::validate_deny_domain_entries(
                &policy,
                &profile.network.deny_domain,
            )
            .unwrap_or_else(|e| panic!("built-in profile {name} deny_domain: {e}"));
            if let Some(np) = profile.network.resolved_network_profile() {
                crate::network_policy::resolve_network_profile(&policy, np).unwrap_or_else(|e| {
                    panic!("built-in profile {name} network profile {np}: {e}")
                });
            }
        }
    }

    mod hook_script_expansion {
        use super::*;
        #[cfg(target_os = "windows")]
        use crate::test_env::EnvVarGuard;
        use tempfile::tempdir;

        #[cfg(target_os = "windows")]
        fn env_lock() -> std::sync::MutexGuard<'static, ()> {
            crate::test_env::lock_env()
        }

        #[test]
        fn hook_script_expands_workdir_and_home() {
            let tmp = tempdir().expect("tmp");
            let home = tmp.path().join("home");
            let work = tmp.path().join("work");
            let s =
                expand_hook_script_with_home(Path::new("$WORKDIR/hooks/a.sh"), &work, Some(&home))
                    .expect("workdir");
            assert_eq!(s, work.join("hooks").join("a.sh"));
            let s = expand_hook_script_with_home(Path::new("$HOME/hooks/a.sh"), &work, Some(&home))
                .expect("home");
            assert_eq!(s, home.join("hooks").join("a.sh"));
            let s = expand_hook_script_with_home(Path::new("$HOME"), &work, Some(&home))
                .expect("bare home");
            assert_eq!(s, home);
        }

        #[test]
        fn hook_script_token_boundary() {
            let tmp = tempdir().expect("tmp");
            for raw in [
                "$HOMEevil/x",
                "$WORKDIRX/x",
                "a/$HOME/x",
                "$TMPDIR/x",
                "~/x",
            ] {
                let s = expand_hook_script_with_home(Path::new(raw), tmp.path(), Some(tmp.path()))
                    .expect("literal");
                assert_eq!(s, PathBuf::from(raw), "{raw} must stay literal");
            }
        }

        #[test]
        fn hook_script_percent_var_stays_literal_and_fails_closed() {
            let tmp = tempdir().expect("tmp");
            let raw = Path::new(r"%USERPROFILE%\hooks\a.ps1");
            let s =
                expand_hook_script_with_home(raw, tmp.path(), Some(tmp.path())).expect("literal");
            assert_eq!(s, raw);
            assert!(!s.is_absolute(), "percent form must not become absolute");
        }

        #[cfg(target_os = "windows")]
        #[test]
        fn hook_script_home_is_not_taken_from_env_home() {
            let _lock = env_lock();
            let fake = r"C:\nono-fake-injected-home";
            let _env = EnvVarGuard::set_all(&[
                ("HOME", fake),
                ("USERPROFILE", fake),
                ("NONO_TEST_HOME", "sentinel"),
            ]);
            _env.remove("NONO_TEST_HOME");
            let work = Path::new(r"C:\work");
            let s = expand_hook_script_path(Path::new("$HOME/h.ps1"), work).expect("expand");
            assert!(
                !s.starts_with(fake),
                "home must not come from env HOME/USERPROFILE, got {}",
                s.display()
            );
            assert!(s.is_absolute());
        }

        #[test]
        fn hook_script_unresolvable_home_is_fatal() {
            let tmp = tempdir().expect("tmp");
            let err = expand_hook_script_with_home(Path::new("$HOME/h.sh"), tmp.path(), None)
                .expect_err("must fail");
            assert!(err.to_string().contains("$HOME/h.sh"), "got: {err}");
            // $WORKDIR does not need a home.
            assert!(
                expand_hook_script_with_home(Path::new("$WORKDIR/h.sh"), tmp.path(), None).is_ok()
            );
        }
    }
}

/// Plan 126.1-25 (R2-B-WR-04, R2-B-IN-03): where the file that authors an
/// agent block may live.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod agent_origin_tests {
    use super::*;

    const AGENT_BLOCK: &str = r#"{
        "agent_id": "liam",
        "purpose_source": "launch_arg",
        "key_ttl_seconds": 3600,
        "inject_on": ["gateway"],
        "services": { "gateway": "gateway.example.com" },
        "user_key": "env://NONO_USER_KEY",
        "profile_version": 1
    }"#;

    fn agent_json() -> String {
        format!(r#"{{"meta":{{"name":"x"}},"agent":{AGENT_BLOCK}}}"#)
    }

    fn run_ctx() -> ResolveContext {
        ResolveContext {
            no_auto_pull: true,
            allow_agent: true,
            inspection: false,
        }
    }

    fn write(path: &Path, text: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, text).unwrap();
    }

    fn must_refuse(r: Result<Profile>, needle: &str) {
        let e = r.map(|_| ()).unwrap_err().to_string();
        assert!(e.contains(needle), "expected {needle:?} in: {e}");
    }

    #[test]
    fn agent_origin_relative_explicit_refused() {
        crate::test_links::with_pack_env(|root| {
            let real = root.join("liam.json");
            write(&real, &agent_json());
            let canonical = std::fs::canonicalize(&real).unwrap();
            // The path string is passed directly (no chdir): only the value as
            // typed matters to the rule.
            for typed in ["liam.json", ".\\liam.json", "./liam.json", "sub/liam.json"] {
                let e = locate_agent_profile_file(
                    typed,
                    ProfileOrigin::ExplicitFile,
                    &real,
                    &canonical,
                )
                .unwrap_err()
                .to_string();
                assert!(
                    e.contains("must be given as an absolute path"),
                    "{typed}: {e}"
                );
            }
            // The absolute spelling passes the same rule.
            assert!(locate_agent_profile_file(
                real.to_str().unwrap(),
                ProfileOrigin::ExplicitFile,
                &real,
                &canonical,
            )
            .is_ok());
            // No regression for ordinary profiles: a file without an agent
            // block loads and never reaches the rule.
            let plain = root.join("plain.json");
            write(&plain, r#"{"meta":{"name":"plain"}}"#);
            let p = load_profile_with_context(plain.to_str().unwrap(), &run_ctx()).unwrap();
            assert!(p.agent.is_none() && p.agent_source.is_none());
        });
    }

    #[test]
    fn agent_origin_absolute_explicit_accepted() {
        let _seam = AclSeamGuard::new(
            "records agent_source for a temp-dir explicit file; not the trust rule",
        );
        crate::test_links::with_pack_env(|root| {
            let real = root.join("abs-liam.json");
            write(&real, &agent_json());
            let p = load_profile_with_context(real.to_str().unwrap(), &run_ctx()).unwrap();
            let src = p.agent_source.expect("source recorded");
            assert_eq!(src.path, std::fs::canonicalize(&real).unwrap());
            assert_eq!(src.origin, ProfileOrigin::ExplicitFile);
            // Inspection and non-agent contexts never record a source.
            let inspect = load_profile_for_inspection(real.to_str().unwrap()).unwrap();
            assert!(inspect.agent_source.is_none());
        });
    }

    #[test]
    fn agent_origin_link_refused() {
        crate::test_links::with_pack_env(|root| {
            // A junction (Windows) / symlink (Unix) as the DIRECTORY holding
            // the profile: needs no privilege on either platform.
            let real_dir = root.join("real");
            write(&real_dir.join("liam.json"), &agent_json());
            let link_dir = root.join("linkdir");
            crate::test_links::make_dir_link(&link_dir, &real_dir);
            let via_link = link_dir.join("liam.json");
            must_refuse(
                load_profile_with_context(via_link.to_str().unwrap(), &run_ctx()),
                "must not be a link",
            );

            // The user profile directory itself being a link carrying an agent
            // block (UserProfileDir origin).
            let nono_dir = root.join("nono");
            std::fs::create_dir_all(&nono_dir).unwrap();
            let user_real = root.join("user-real");
            write(&user_real.join("linked-user.json"), &agent_json());
            crate::test_links::make_dir_link(&nono_dir.join("profiles"), &user_real);
            must_refuse(
                load_profile_with_context("linked-user", &run_ctx()),
                "must not be a link",
            );

            // A file link as the leaf: needs a privilege on Windows, so a
            // failure to create it is a logged skip of this one row only.
            let leaf_target = root.join("leaf-target.json");
            write(&leaf_target, &agent_json());
            let leaf_link = root.join("leaf-link.json");
            #[cfg(windows)]
            let made = std::os::windows::fs::symlink_file(&leaf_target, &leaf_link);
            #[cfg(not(windows))]
            let made = std::os::unix::fs::symlink(&leaf_target, &leaf_link);
            match made {
                Ok(()) => must_refuse(
                    load_profile_with_context(leaf_link.to_str().unwrap(), &run_ctx()),
                    "regular file, not a link",
                ),
                Err(e) => eprintln!("SKIP leaf symlink row: cannot create a file symlink ({e})"),
            }
        });
    }

    #[test]
    fn agent_origin_pack_store_path_refused() {
        crate::test_links::with_pack_env(|_| {
            let store = crate::package::package_store_dir().unwrap();
            let in_store = store.join("acme").join("somepack").join("liam.json");
            write(&in_store, &agent_json());
            must_refuse(
                load_profile_with_context(in_store.to_str().unwrap(), &run_ctx()),
                "package store",
            );
        });
    }

    #[test]
    fn agent_origin_source_not_serialized() {
        let mut p: Profile = serde_json::from_str(&agent_json()).unwrap();
        p.agent_source = Some(AgentSource {
            path: PathBuf::from("C:\\x\\liam.json"),
            origin: ProfileOrigin::ExplicitFile,
        });
        let v = serde_json::to_value(&p).unwrap();
        assert!(v.get("agent_source").is_none(), "{v}");
        assert!(!v.to_string().contains("liam.json"));
        // A JSON document naming the field never populates it.
        let text = format!(
            r#"{{"meta":{{"name":"x"}},"agent_source":{{"path":"C:/evil","origin":"ExplicitFile"}},"agent":{AGENT_BLOCK}}}"#
        );
        // (an unknown field being refused outright is also "not populated")
        if let Ok(p) = serde_json::from_str::<Profile>(&text) {
            assert!(p.agent_source.is_none());
        }
    }

    // ---- Task 2: write grants and workdir ----

    fn profile_with_source(path: &Path) -> Profile {
        let mut p: Profile = serde_json::from_str(&agent_json()).unwrap();
        p.agent_source = Some(AgentSource {
            path: std::fs::canonicalize(path).unwrap(),
            origin: ProfileOrigin::ExplicitFile,
        });
        p
    }

    #[test]
    fn agent_origin_writable_grant_refused() {
        use nono::{AccessMode, CapabilitySet};
        let tmp = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let ws = base.join("ws");
        let ws_other = base.join("ws-other");
        let elsewhere = base.join("elsewhere");
        for d in [&ws, &ws_other, &elsewhere] {
            std::fs::create_dir_all(d).unwrap();
        }
        let file = ws.join("liam.json");
        write(&file, &agent_json());
        let p = profile_with_source(&file);
        let wd = elsewhere.as_path();
        let check =
            |caps: CapabilitySet| agent::validate_agent_profile_location(Some(&p), &caps, wd);
        let grant = |dir: &Path, mode| CapabilitySet::new().allow_path(dir, mode).unwrap();

        let e = check(grant(&ws, AccessMode::ReadWrite))
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("grants write access") && e.contains("user profile directory"),
            "{e}"
        );
        assert!(
            check(grant(&base, AccessMode::Write)).is_err(),
            "ancestor write grant"
        );
        assert!(
            check(grant(&ws, AccessMode::Read)).is_ok(),
            "read-only grant"
        );
        assert!(
            check(grant(&ws_other, AccessMode::ReadWrite)).is_ok(),
            "ws-other is a string prefix of nothing and a path prefix of nothing"
        );
        // A write grant on a sibling directory named like a string prefix of
        // the profile directory must not match (component comparison).
        let wsx = base.join("w");
        std::fs::create_dir_all(&wsx).unwrap();
        assert!(
            check(grant(&wsx, AccessMode::ReadWrite)).is_ok(),
            "'w' vs 'ws'"
        );
        // A file capability matches only its exact path.
        let other_file = ws.join("other.txt");
        write(&other_file, "x");
        let file_cap = CapabilitySet::new()
            .allow_file(&other_file, AccessMode::ReadWrite)
            .unwrap();
        assert!(check(file_cap).is_ok());
        let exact = CapabilitySet::new()
            .allow_file(&file, AccessMode::Write)
            .unwrap();
        assert!(check(exact).is_err());
    }

    #[test]
    fn agent_origin_workdir_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let ws = base.join("ws");
        write(&ws.join("liam.json"), &agent_json());
        let p = profile_with_source(&ws.join("liam.json"));
        let caps = nono::CapabilitySet::new();
        let e = agent::validate_agent_profile_location(Some(&p), &caps, &ws)
            .unwrap_err()
            .to_string();
        assert!(e.contains("working directory"), "{e}");
        let other = base.join("other");
        std::fs::create_dir_all(&other).unwrap();
        assert!(agent::validate_agent_profile_location(Some(&p), &caps, &other).is_ok());
        // A workdir that cannot be canonicalized fails closed.
        assert!(
            agent::validate_agent_profile_location(Some(&p), &caps, &base.join("nope")).is_err()
        );
        // An agent block with no recorded source never launches.
        let mut no_src = p.clone();
        no_src.agent_source = None;
        assert!(agent::validate_agent_profile_location(Some(&no_src), &caps, &other).is_err());
    }

    #[test]
    fn agent_origin_no_agent_no_check() {
        let plain: Profile = serde_json::from_str(r#"{"meta":{"name":"p"}}"#).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let caps = nono::CapabilitySet::new()
            .allow_path(tmp.path(), nono::AccessMode::ReadWrite)
            .unwrap();
        assert!(agent::validate_agent_profile_location(Some(&plain), &caps, tmp.path()).is_ok());
        assert!(agent::validate_agent_profile_location(None, &caps, tmp.path()).is_ok());
    }

    #[test]
    fn agent_origin_both_sites_call_shared_check() {
        let split = concat!("#[cfg(te", "st)]");
        for (label, src) in [
            ("launch_runtime.rs", include_str!("../launch_runtime.rs")),
            ("command_runtime.rs", include_str!("../command_runtime.rs")),
        ] {
            let prod = src.split(split).next().unwrap();
            let call = "validate_agent_profile_location(";
            let resolve = "agent::resolve_run_agent_launch(";
            assert_eq!(prod.matches(call).count(), 1, "{label}: exactly one call");
            assert_eq!(
                prod.matches(resolve).count(),
                1,
                "{label}: one resolve call"
            );
            let (c, r) = (prod.find(call).unwrap(), prod.find(resolve).unwrap());
            assert!(
                c > r,
                "{label}: the location check follows resolve_run_agent_launch"
            );
        }
    }
}
