//! Machine-level egress policy read from the Windows registry.
//!
//! This module provides the platform-neutral [`MachineEgressPolicy`] type and
//! the [`read_machine_egress_policy`] function that reads from
//! `HKLM\SOFTWARE\Policies\nono`.
//!
//! # Fail-Secure Taxonomy (D-07)
//!
//! | Registry state | Return value |
//! |----------------|-------------|
//! | Key **absent** (`ERROR_FILE_NOT_FOUND`) | `Ok(None)` — fall through to per-user config |
//! | Key **present but unconfigured** (only the MSI `InstalledByMsi` sentinel; no egress entries) | `Ok(None)` — not enforcing → fall through to per-user config (CR-02) |
//! | Key **present WITH ≥1 egress entry** (suffix/host/preset) | `Ok(Some(policy))` — enforcement active |
//! | Key **present but unreadable** (e.g. `ERROR_ACCESS_DENIED`) | `Err(NonoError::PolicyLoadFailed)` |
//! | Key **present but malformed** (wrong REG_* type, bad UTF-16) | `Err(NonoError::PolicyLoadFailed)` |
//!
//! Once the HKLM key exists, **any** read or parse failure aborts.  It is
//! never permissible to fall through to per-user configuration when the key
//! is present but unreadable — that would be a fail-open vulnerability.
//!
//! Enforcement is gated on configured *content*, not mere key presence
//! (CR-02): the machine MSI always creates the key with an `InstalledByMsi`
//! sentinel value, so a bare install with no GPO configured would otherwise
//! flip every confined agent to strict deny-all egress.  A present-but-empty
//! policy (no `AllowedSuffixes`/`AllowedHosts`/`PresetTokens` entries) is
//! treated as "present but unconfigured = not enforcing" → `Ok(None)`.  A
//! malformed value is still a hard abort, never a fall-through.
//!
//! # Platform Notes
//!
//! Only the *reader* is `#[cfg(target_os = "windows")]`.  The
//! [`MachineEgressPolicy`] type is platform-neutral so the workspace
//! cross-compiles on Linux and macOS (Pitfall 5, EGRESS-03).  The non-Windows
//! stub returns `Ok(None)`.
//!
//! # 64-bit Registry View (D-09)
//!
//! The Windows reader always opens the key with `KEY_WOW64_64KEY` so that a
//! 32-bit Intune MDM extension writing to `WOW6432Node` cannot make the key
//! appear absent.

use serde::{Deserialize, Serialize};

use crate::Result;

// ── Telemetry configuration types (Phase 84 D-12/D-13/D-14) ──────────────────

/// Minimum severity level for security-event telemetry emission.
///
/// Controls which security events are forwarded to the configured channel.
/// Default is `Warning` (D-13): informational events are suppressed by default
/// to reduce noise in a fleet deployment.
///
/// Severity ordering is `Debug < Info < Warning < Error`, derived from variant
/// declaration order via `PartialOrd`/`Ord`. The telemetry layer compares an
/// event's severity against `min_severity` with this ordering (WR-02 / TELEM-04
/// level filtering): an event emits only when `event_severity >= min_severity`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(rename_all = "PascalCase")]
pub enum TelemetrySeverity {
    /// Emit all security events (PathDeny, NetworkDeny, LabelViolation, …).
    Debug,
    /// Emit informational-level and above events.
    Info,
    /// Emit warning-level and above events (D-13 default).
    #[default]
    Warning,
    /// Emit only error-level events.
    Error,
}

fn default_telemetry_enabled() -> bool {
    true
}

fn default_telemetry_channel() -> String {
    "Application".to_string()
}

fn default_telemetry_min_severity() -> TelemetrySeverity {
    TelemetrySeverity::Warning
}

/// Telemetry sub-section of [`MachineEgressPolicy`] (D-12).
///
/// Read from `HKLM\SOFTWARE\Policies\nono\Telemetry\` during the **same
/// single registry read** Phase 83 performs — no second registry read (D-12).
///
/// # Default-ON semantics (D-13)
///
/// When the HKLM policy key is absent, all three fields default to the
/// most-useful value: **enabled → Application log**.  A clean-host MSI install
/// with no GPO configured must emit telemetry by default; a default-OFF policy
/// would make the SC-1/SC-5 gate fail on every fresh install.
///
/// # Degrade-not-abort (D-14)
///
/// Malformed telemetry registry values fall back to this struct's `Default`
/// and surface a `TelemetryConfigInvalid` warning to stderr.  They do NOT
/// return `Err` — contrast with `PolicyLoadFailed` for egress (D-07).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryConfig {
    /// Whether security-event telemetry is enabled.
    ///
    /// Defaults to `true` (D-13 — security telemetry on by default; admins opt out).
    #[serde(default = "default_telemetry_enabled")]
    pub enabled: bool,

    /// Windows Event Log channel to write to.
    ///
    /// Default is `"Application"` (D-01.2 — the Phase-82-registered Application
    /// source; no `wevtutil im` required).
    #[serde(default = "default_telemetry_channel")]
    pub channel: String,

    /// Minimum severity level to emit.
    ///
    /// Default is `Warning` (D-13).
    #[serde(default = "default_telemetry_min_severity")]
    pub min_severity: TelemetrySeverity,
}

impl Default for TelemetryConfig {
    fn default() -> Self {
        Self {
            enabled: default_telemetry_enabled(),
            channel: default_telemetry_channel(),
            min_severity: default_telemetry_min_severity(),
        }
    }
}

/// Required-layers sub-section of [`MachineEgressPolicy`] (D-26).
///
/// Read from `HKLM\SOFTWARE\Policies\nono\RequiredLayers` — a fleet-wide,
/// admin-set list of confinement layer names that Windows startup
/// self-attestation (CINT-02) must confirm active before it will report the
/// session as enforcing.
///
/// # Read lifecycle: degrade, not abort (decision, D-26)
///
/// This file has two established, opposite-direction precedents for a
/// present-but-broken registry value: the egress fields
/// (`allowed_suffixes`/`allowed_hosts`/`preset_tokens`) **abort** the whole
/// policy read (D-07, [`crate::NonoError::PolicyLoadFailed`]); `telemetry`
/// instead **degrades** to [`TelemetryConfig::default()`] plus a stderr
/// warning (D-14, [`crate::NonoError::TelemetryConfigInvalid`]).
///
/// **Decision: `required_layers` follows the telemetry (degrade-not-abort)
/// lifecycle, not the egress (abort-on-unreadable) one.** A
/// present-but-malformed `RequiredLayers` registry value falls back to an
/// empty `Vec` (nothing additionally required) and surfaces a warning,
/// rather than aborting the entire machine-policy read — a single admin
/// typo in a layer name must not brick every confined launch fleet-wide.
/// The CLI-flag half of D-26 ("can only tighten, never loosen" what machine
/// policy requires) is enforced downstream, by the CLI-side attestation
/// decision module (Plan 08) taking the *union* of machine-policy-required
/// and CLI-flag-required layers — the flag can never remove a
/// machine-policy requirement — so this type does not need to reconcile the
/// two itself.
///
/// # Library boundary (ADR-86 / D-02)
///
/// `crates/nono` stays policy-free: this type carries raw layer-name
/// strings only, with no notion of which names are valid. Parsing these
/// strings against the CLI-side `LayerId` registry and fail-closed-rejecting
/// an unrecognized name is Plan 08's responsibility — this module MUST NOT
/// import `nono-cli`'s `LayerId` type.
///
/// # ⚠ NOT YET ENFORCED — the gap is at the CONSUMER (Phase 117 review CR-07, CR-03)
///
/// **This control is inert in the shipped build**, but the inertness now has
/// exactly one location. `parse_policy` reads the `RequiredLayers` sub-key
/// truthfully into this struct and emits a loud `RequiredLayersNotEnforced`
/// warning naming every layer it found. What is missing is the *consumer*:
/// both halves of the D-26 tighten-only union at the one gate call site
/// (`exec_strategy_windows/launch.rs`'s `apply_startup_attestation_gate`) are
/// passed empty slices, and there is no `--required-layers` CLI flag.
///
/// CR-03: this struct previously could not be populated at all — the parser
/// discarded the parsed names and returned `Default::default()`. That made
/// the documented remaining step ("carry the already-read machine policy to
/// the Windows launch path") a **fail-open landmine**: wiring
/// `machine_required_layers: policy.required_layers.required` would compile,
/// pass every test, look wired, and still pass an empty slice. Reading it
/// truthfully means the gap can only ever be at the consumer, where it is
/// one grep away.
///
/// What DOES exist and is exercised: `attest_and_decide`'s tighten-only
/// union and its fail-closed rejection of an unrecognized layer name. Only
/// the plumbing that feeds it real values is missing — it needs an operator
/// decision on where the already-read machine policy is carried to the
/// Windows launch path (`ExecConfig`? a new parameter on
/// `execute_direct`/`execute_supervised`?) and an acceptance that a fleet
/// registry key can then refuse launches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RequiredLayersPolicy {
    /// Layer name strings (validated against the CLI-side `LayerId`
    /// registry by Plan 08) that this machine's policy requires to be
    /// confirmed active at startup attestation, fleet-wide.
    ///
    /// Populated verbatim from the registry (CR-03). **Read by no consumer
    /// in the shipped build** — see the type-level NOT-YET-ENFORCED note
    /// above. "Not read" and "not readable" are deliberately different
    /// states: this field being empty means the admin configured nothing,
    /// not that nono threw the configuration away.
    #[serde(default)]
    pub required: Vec<String>,
}

/// Platform-neutral representation of the machine-level egress policy.
///
/// Populated by [`read_machine_egress_policy`] from `HKLM\SOFTWARE\Policies\nono`.
///
/// The type intentionally contains only `Vec<String>` fields so that it
/// compiles on every platform and can be serialized/deserialized for testing
/// and IPC without pulling in any Windows-only types.
///
/// Preset token→FQDN expansion happens in the CLI layer (Plan 03), which
/// has access to the embedded `policy.json`.  This type carries the raw preset
/// *tokens* only.
///
/// # Phase 84 Extension Note
///
/// This struct is designed to be extended with a `telemetry` section for
/// Phase 84 without re-architecting the single startup read (D-06).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct MachineEgressPolicy {
    /// Wildcard FQDN suffixes the admin allows egress to, e.g. `*.anthropic.com`.
    ///
    /// Populated from `AllowedSuffixes\` sub-key values (N × REG_SZ, ADMX `<list>` shape).
    #[serde(default)]
    pub allowed_suffixes: Vec<String>,

    /// Exact FQDN hosts the admin allows egress to, e.g. `api.github.com`.
    ///
    /// Populated from `AllowedHosts\` sub-key values (N × REG_SZ, ADMX `<list>` shape).
    #[serde(default)]
    pub allowed_hosts: Vec<String>,

    /// Group preset tokens, e.g. `"anthropic"`, `"openai"`.
    ///
    /// The CLI layer (Plan 03) expands these tokens to FQDNs using the embedded
    /// `policy.json` group map.  This type carries only the raw tokens so the
    /// library stays policy-free (CLAUDE.md § Library vs CLI Boundary).
    #[serde(default)]
    pub preset_tokens: Vec<String>,

    /// Telemetry sub-section (Phase 84 D-12).
    ///
    /// Populated from `HKLM\SOFTWARE\Policies\nono\Telemetry\` during the same
    /// single registry read that populates the egress fields.  Defaults to
    /// [`TelemetryConfig::default()`] (enabled → Application log, Warning level)
    /// when absent or malformed — see D-13 and D-14.
    ///
    /// **INVARIANT:** This field MUST NOT be counted in [`Self::is_unconfigured`].
    /// A telemetry-only HKLM write must not flip the daemon to strict deny-all
    /// egress (84-PATTERNS.md invariant 3 / CR-02).
    #[serde(default)]
    pub telemetry: TelemetryConfig,

    /// Fleet-wide required-layers policy (Phase 117 D-26).
    ///
    /// Populated from `HKLM\SOFTWARE\Policies\nono\RequiredLayers`. An admin
    /// can require specific composed Windows confinement layers be
    /// confirmed active by startup self-attestation, fleet-wide; a local
    /// CLI flag can only add to (never remove from) this set. See
    /// [`RequiredLayersPolicy`]'s doc comment for the degrade-not-abort
    /// read-lifecycle decision.
    ///
    /// **INVARIANT:** This field MUST NOT be counted in [`Self::is_unconfigured`].
    /// An admin who has only set required-layers policy must not
    /// accidentally flip the daemon to strict deny-all egress.
    #[serde(default)]
    pub required_layers: RequiredLayersPolicy,

    /// Fleet-wide "require receipts" policy (Phase 118 D-04).
    ///
    /// Populated from `HKLM\SOFTWARE\Policies\nono\RequireReceipts` (a
    /// `REG_DWORD`, `0`/absent = not required, nonzero = required) during
    /// the same single registry read that populates every other field on
    /// this struct. When `true`, a per-session enforcement receipt (RCPT-01)
    /// that cannot be emitted must abort the session rather than degrade
    /// visibly — see [`read_machine_egress_policy`]'s abort-on-unreadable
    /// contract, which this field's *read* (not its runtime consumption)
    /// already participates in.
    ///
    /// # Read lifecycle: EGRESS (abort), not `required_layers`'/`telemetry`'s
    /// degrade template — chosen deliberately, not by default
    ///
    /// This file has two established, opposite-direction precedents for a
    /// present-but-broken registry value (see the module-level Fail-Secure
    /// Taxonomy table): the egress fields (`allowed_suffixes`/
    /// `allowed_hosts`/`preset_tokens`) **abort** the whole policy read
    /// (D-07, [`crate::NonoError::PolicyLoadFailed`]); `telemetry` and
    /// `required_layers` instead **degrade** to a default value plus a
    /// stderr warning (D-14/D-26).
    ///
    /// **This field follows the EGRESS (abort) lifecycle instead.** D-04's
    /// wording — "machine policy CAN make [receipt emission] fail-closed" —
    /// is the strict end of the abort-vs-degrade spectrum this file already
    /// documents, not the lenient end. Unlike `required_layers`/`telemetry`,
    /// a malformed `RequireReceipts` value must NOT silently fall through to
    /// "not enforcing" — that would defeat the one knob CONTEXT.md gives an
    /// operator to force honesty fleet-wide: an admin who explicitly set
    /// this key gets either the value they configured or a loud abort,
    /// never a value quietly reinterpreted as "off". See
    /// [`windows_reader::read_require_receipts`] for the reader that
    /// implements this by propagating `Err` through `parse_policy`'s `?`
    /// chain — the same path every egress list field already uses — rather
    /// than swallowing the error into a default as
    /// [`windows_reader::read_required_layers`] does.
    ///
    /// **INVARIANT:** This field MUST NOT be counted in [`Self::is_unconfigured`],
    /// for the same reason `telemetry`/`required_layers` are not: an admin
    /// who has only set `RequireReceipts` must not accidentally flip the
    /// daemon to strict deny-all egress (that gate is about EGRESS
    /// enforcement specifically, not about whether any HKLM field at all is
    /// set).
    #[serde(default)]
    pub require_receipts: bool,

    /// Enterprise override of the agent-key exchange base URL (Phase 126.1 D-09).
    ///
    /// Populated from `HKLM\SOFTWARE\Policies\nono\AgentKeyExchangeUrl`
    /// (`REG_SZ`). When set it replaces the profile-derived
    /// `https://<agent.services.gateway>` endpoint that the user key is sent to.
    /// It must be `https`, carry no userinfo/query/fragment and have a
    /// non-empty host ([`validate_agent_key_exchange_url`]); a present but
    /// malformed value aborts the policy read (EGRESS lifecycle), never
    /// degrades to "unset", because the value decides where a long-lived
    /// credential is sent.
    ///
    /// **INVARIANT:** This field MUST NOT be counted in [`Self::is_unconfigured`]
    /// (an admin who set only this override must not flip the daemon to strict
    /// deny-all egress). Because `is_unconfigured()` policies are mapped to
    /// `Ok(None)` by [`read_machine_egress_policy`], the supervisor reads this
    /// value through the dedicated [`read_agent_key_exchange_url`] instead,
    /// which does not go through that gate.
    #[serde(default)]
    pub agent_key_exchange_url: Option<String>,
}

/// Structural validation of an agent-key exchange URL override (D-09).
///
/// Accepts only `https://host[:port][/path]` with a non-empty host and no
/// userinfo, query or fragment.
///
/// # Errors
///
/// A reason string (never echoing the URL, which an admin may have mistyped
/// with credentials in it) when the value is not acceptable.
pub fn validate_agent_key_exchange_url(raw: &str) -> std::result::Result<(), String> {
    let raw = raw.trim();
    // The `url` crate normalizes `https:///host` and `https:\\host` into a
    // valid host; an authority that is not literally present is a malformed
    // value, not something to silently reinterpret.
    let after_scheme = raw
        .get(..8)
        .filter(|p| p.eq_ignore_ascii_case("https://"))
        .and_then(|_| raw.get(8..))
        .unwrap_or("");
    if after_scheme.is_empty() || after_scheme.starts_with(['/', '\\']) {
        return Err("AgentKeyExchangeUrl must be https://<host>[...]".to_string());
    }
    let url = url::Url::parse(raw)
        .map_err(|_| "AgentKeyExchangeUrl is not a valid absolute URL".to_string())?;
    if url.scheme() != "https" {
        return Err("AgentKeyExchangeUrl must use https".to_string());
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err("AgentKeyExchangeUrl must have a non-empty host".to_string());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("AgentKeyExchangeUrl must not contain userinfo".to_string());
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("AgentKeyExchangeUrl must not contain a query or fragment".to_string());
    }
    Ok(())
}

impl MachineEgressPolicy {
    /// Returns the raw allowlist entries (suffixes + exact hosts) as a flat `Vec<String>`.
    ///
    /// Preset tokens are **not** expanded here; call the CLI-layer expansion to
    /// obtain the full FQDN set (Plan 03).  The returned list is suitable for
    /// passing directly to [`nono::HostFilter`] as the base entries once the
    /// CLI layer has appended the expanded preset FQDNs.
    ///
    /// # Suffix normalization (CR-01)
    ///
    /// The ADMX template instructs admins to enter `AllowedSuffixes` with a
    /// leading dot and no `*` (e.g. `.anthropic.com`).  [`crate::HostFilter`]
    /// only buckets entries that start with `*` as wildcard suffixes — a bare
    /// `.anthropic.com` would otherwise be treated as an *exact* host and match
    /// nothing.  To honor the ADMX-documented format and keep the EGRESS-03
    /// contract intact, `allowed_suffixes` entries are normalized here to the
    /// `*.`-prefixed wildcard form `HostFilter` understands:
    ///
    /// - `*.x.com`  → kept as-is
    /// - `.x.com`   → `*.x.com`
    /// - bare `x.com` → `*.x.com` (treated as a suffix per ADMX intent for this list)
    ///
    /// `allowed_hosts` (exact) entries are left untouched.  Suffixes precede
    /// hosts in the returned list.
    #[must_use]
    pub fn raw_allowlist(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(
            self.allowed_suffixes
                .len()
                .saturating_add(self.allowed_hosts.len()),
        );
        out.extend(
            self.allowed_suffixes
                .iter()
                .map(|s| Self::normalize_suffix(s)),
        );
        out.extend(self.allowed_hosts.iter().cloned());
        out
    }

    /// Whether this policy carries no configured egress entries (CR-02).
    ///
    /// Returns `true` when `allowed_suffixes`, `allowed_hosts`, and
    /// `preset_tokens` are all empty — i.e. the `HKLM` key exists but contains
    /// only the MSI `InstalledByMsi` sentinel.  The Windows reader maps this to
    /// `Ok(None)` so a bare machine-MSI install (no GPO) does not flip the
    /// daemon to strict deny-all egress.
    ///
    /// **The `telemetry` sub-section is deliberately NOT counted here** (Phase 84
    /// D-12 / 84-PATTERNS.md invariant 3).  A policy with only telemetry fields
    /// set must still return `true` so the egress-enforcement gate is not
    /// accidentally tripped by a telemetry-only GPO write.
    #[must_use]
    pub fn is_unconfigured(&self) -> bool {
        self.allowed_suffixes.is_empty()
            && self.allowed_hosts.is_empty()
            && self.preset_tokens.is_empty()
        // NOTE: telemetry config MUST NOT be counted here — see Phase 84 D-12 and
        // 84-PATTERNS.md invariant 3. `required_layers` and `require_receipts`
        // (Phase 118 D-04) are excluded for the identical reason: this gate is
        // specifically about EGRESS enforcement, not about whether any HKLM
        // field at all is configured.
    }

    /// Validate all string-valued fields of this policy for structural sanity (IN-01).
    ///
    /// Checks performed:
    ///
    /// - `allowed_hosts` and `allowed_suffixes`: each entry must be non-empty after
    ///   trimming and contain only ASCII alphanumeric, `-`, `.`, or `*` characters
    ///   (the characters used in FQDNs and normalized wildcard suffixes).
    /// - `preset_tokens`: each entry must be non-empty after trimming and contain only
    ///   ASCII alphanumeric or `-` characters, and must not start with `-`.  Dots,
    ///   spaces, underscores, and other non-DNS-label characters are rejected.
    ///
    /// This method does **NOT** validate that hosts are resolvable, that tokens exist
    /// in any embedded JSON, or that suffixes match any actual domain — only structural
    /// character-set sanity is enforced so the library remains policy-free.
    ///
    /// # Errors
    ///
    /// Returns `Err(NonoError::PolicyLoadFailed)` on the first invalid entry found.
    /// The error `reason` describes which field and why the entry was rejected.
    pub fn validate(&self) -> crate::Result<()> {
        use crate::NonoError;

        for entry in &self.allowed_hosts {
            let trimmed = entry.trim();
            if trimmed.is_empty() {
                return Err(NonoError::PolicyLoadFailed {
                    reason: "allowed_hosts contains an empty or whitespace-only entry".to_string(),
                });
            }
            if !trimmed
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '*'))
            {
                return Err(NonoError::PolicyLoadFailed {
                    reason: format!(
                        "allowed_hosts entry '{trimmed}' contains invalid characters \
                         (expected DNS label characters: a-z 0-9 - . *)"
                    ),
                });
            }
        }

        for entry in &self.allowed_suffixes {
            let trimmed = entry.trim();
            if trimmed.is_empty() {
                return Err(NonoError::PolicyLoadFailed {
                    reason: "allowed_suffixes contains an empty or whitespace-only entry"
                        .to_string(),
                });
            }
            if !trimmed
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '*'))
            {
                return Err(NonoError::PolicyLoadFailed {
                    reason: format!(
                        "allowed_suffixes entry '{trimmed}' contains invalid characters \
                         (expected DNS label characters: a-z 0-9 - . *)"
                    ),
                });
            }
        }

        for token in &self.preset_tokens {
            let trimmed = token.trim();
            if trimmed.is_empty() {
                return Err(NonoError::PolicyLoadFailed {
                    reason: "preset_tokens contains an empty or whitespace-only entry".to_string(),
                });
            }
            if trimmed.starts_with('-')
                || !trimmed
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-')
            {
                return Err(NonoError::PolicyLoadFailed {
                    reason: format!(
                        "preset_tokens entry '{trimmed}' contains invalid characters \
                         (expected alphanumeric and hyphen only; must not start with '-')"
                    ),
                });
            }
        }

        Ok(())
    }

    /// Normalize a single `AllowedSuffixes` entry to the `*.`-prefixed wildcard
    /// form that [`crate::HostFilter`] buckets as a suffix (CR-01).
    ///
    /// - `*.x.com`  → `*.x.com` (unchanged)
    /// - `.x.com`   → `*.x.com`
    /// - bare `x.com` → `*.x.com`
    fn normalize_suffix(s: &str) -> String {
        if s.starts_with("*.") {
            s.to_string()
        } else if let Some(rest) = s.strip_prefix('.') {
            format!("*.{rest}")
        } else {
            format!("*.{s}")
        }
    }
}

/// Expand preset egress tokens to a flat list of FQDN host strings using the
/// supplied `network_policy_json`.
///
/// # Design (WR-02, D-11)
///
/// The canonical implementation lives here (core `nono` crate) so both the
/// standalone `nono-agentd` binary and the `nono-cli` crate can call it without
/// duplicating logic.  The caller supplies the JSON bytes; this function does not
/// embed or load files, keeping the library policy-free (CLAUDE.md § Library vs
/// CLI Boundary).
///
/// # Suffixes exclusion
///
/// Suffixes are intentionally excluded from preset expansion: AI-provider groups
/// express wildcard coverage as `*.domain` entries in `hosts`, not as `suffixes`.
/// Including `suffixes` would double-add them when the caller also includes
/// `MachineEgressPolicy::raw_allowlist()` suffixes.  Only `hosts` entries are
/// expanded.
///
/// # Fail-Secure (T-83-token-widen)
///
/// An unknown token expands to an **empty** host list — it never silently widens
/// the allowlist to all hosts.  Unknown tokens are logged at `tracing::debug!`
/// level.
///
/// # Errors
///
/// Returns `Err(NonoError::PolicyLoadFailed)` if `network_policy_json` cannot
/// be parsed as JSON or if it lacks a `"groups"` object.
pub fn expand_preset_tokens(tokens: &[String], network_policy_json: &str) -> Result<Vec<String>> {
    use crate::NonoError;

    if tokens.is_empty() {
        return Ok(Vec::new());
    }

    // Parse the supplied JSON using serde_json::Value (minimal deps; no schema binding).
    let root: serde_json::Value =
        serde_json::from_str(network_policy_json).map_err(|e| NonoError::PolicyLoadFailed {
            reason: format!("expand_preset_tokens: failed to parse network-policy.json: {e}"),
        })?;

    let groups = root
        .get("groups")
        .and_then(|g| g.as_object())
        .ok_or_else(|| NonoError::PolicyLoadFailed {
            reason: "expand_preset_tokens: network-policy.json missing 'groups' object".to_string(),
        })?;

    let mut result: Vec<String> = Vec::new();
    for token in tokens {
        if let Some(group) = groups.get(token.as_str()) {
            // Expand only `hosts` — see docstring for why `suffixes` are excluded.
            if let Some(hosts) = group.get("hosts").and_then(|h| h.as_array()) {
                for host in hosts {
                    if let Some(h) = host.as_str() {
                        result.push(h.to_string());
                    }
                }
            }
        } else {
            tracing::debug!(
                token = %token,
                "expand_preset_tokens: unknown preset token — expanding to empty (T-83-token-widen fail-secure)"
            );
        }
    }

    result.sort_unstable();
    result.dedup();
    Ok(result)
}

// ── Windows reader ────────────────────────────────────────────────────────────

#[cfg(target_os = "windows")]
mod windows_reader {
    use super::{
        MachineEgressPolicy, RequiredLayersPolicy, Result, TelemetryConfig, TelemetrySeverity,
    };
    use crate::NonoError;
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY};
    use winreg::{RegKey, RegValue};

    /// Win32 `ERROR_FILE_NOT_FOUND` — key or sub-key **absent** (D-07 fall-through).
    const ERROR_FILE_NOT_FOUND: i32 = 2;

    /// Convert a `RegValue` to a `String`, failing with a reason string if the
    /// value is not `REG_SZ` or contains invalid UTF-16.
    fn reg_value_to_string(val: &RegValue, context: &str) -> std::result::Result<String, String> {
        use winreg::enums::RegType;
        use winreg::types::FromRegValue;
        if val.vtype != RegType::REG_SZ {
            return Err(format!(
                "{context}: expected REG_SZ, got {:?} (malformed — D-07 abort)",
                val.vtype
            ));
        }
        String::from_reg_value(val)
            .map_err(|e| format!("{context}: REG_SZ to String failed (bad UTF-16?): {e}"))
    }

    /// Enumerate an ADMX `<list>` sub-key as N × REG_SZ values.
    ///
    /// Returns `Ok(Vec::new())` if the sub-key is absent (parent key present is
    /// what gates enforcement).  Returns `Err(reason)` for any other error or
    /// if any value has the wrong REG type (D-07 malformed → abort).
    pub(super) fn read_list_subkey(
        parent: &RegKey,
        name: &str,
    ) -> std::result::Result<Vec<String>, String> {
        let sub = match parent.open_subkey_with_flags(name, KEY_READ | KEY_WOW64_64KEY) {
            Ok(k) => k,
            Err(e) if e.raw_os_error() == Some(ERROR_FILE_NOT_FOUND) => {
                // Sub-key absent is fine; the parent key existing is what gates enforcement.
                return Ok(Vec::new());
            }
            Err(e) => return Err(format!("open sub-key `{name}`: {e}")),
        };

        let mut out = Vec::new();
        for item in sub.enum_values() {
            let (_vname, val) = item.map_err(|e| format!("enum_values `{name}`: {e}"))?;
            let s = reg_value_to_string(&val, name)?;
            out.push(s);
        }
        Ok(out)
    }

    /// Read the preset-token sub-key (`PresetTokens\`) as N × REG_SZ.
    ///
    /// Same absent-is-ok / wrong-type-is-abort semantics.
    pub(super) fn read_preset_subkey(
        parent: &RegKey,
        name: &str,
    ) -> std::result::Result<Vec<String>, String> {
        read_list_subkey(parent, name)
    }

    /// Read an optional `REG_DWORD` value from a key.
    ///
    /// Returns `None` if the value is absent (sub-key or value not found).
    /// Returns `Err(reason)` if the value is present but has the wrong type.
    fn read_optional_dword(key: &RegKey, name: &str) -> std::result::Result<Option<u32>, String> {
        match key.get_value::<u32, _>(name) {
            Ok(v) => Ok(Some(v)),
            Err(e) if e.raw_os_error() == Some(ERROR_FILE_NOT_FOUND) => Ok(None),
            Err(e) => Err(format!("read DWORD `{name}`: {e}")),
        }
    }

    /// Read an optional `REG_SZ` value from a key.
    ///
    /// Returns `None` if the value is absent.
    /// Returns `Err(reason)` if present but wrong type or invalid UTF-16.
    fn read_optional_sz(key: &RegKey, name: &str) -> std::result::Result<Option<String>, String> {
        match key.get_value::<String, _>(name) {
            Ok(v) => Ok(Some(v)),
            Err(e) if e.raw_os_error() == Some(ERROR_FILE_NOT_FOUND) => Ok(None),
            Err(e) => Err(format!("read REG_SZ `{name}`: {e}")),
        }
    }

    /// Parse the `Telemetry\` sub-section from an already-opened policy key.
    ///
    /// Per D-14: malformed telemetry values degrade to `TelemetryConfig::default()` and
    /// emit a warning to stderr — they do NOT propagate `Err` to the egress-abort path.
    pub(super) fn parse_telemetry_config(key: &RegKey) -> TelemetryConfig {
        // Open Telemetry\ sub-key; absent = fine (use defaults, D-13).
        let telem_key = match key.open_subkey_with_flags("Telemetry", KEY_READ | KEY_WOW64_64KEY) {
            Ok(k) => k,
            Err(e) if e.raw_os_error() == Some(ERROR_FILE_NOT_FOUND) => {
                return TelemetryConfig::default();
            }
            Err(e) => {
                // Present but unreadable — degrade, do not abort (D-14).
                eprintln!(
                    "[nono] TelemetryConfigInvalid: cannot open Telemetry sub-key: {e}; \
                     falling back to defaults"
                );
                return TelemetryConfig::default();
            }
        };

        let enabled = match read_optional_dword(&telem_key, "TelemetryEnabled") {
            Ok(Some(v)) => v != 0,
            Ok(None) => true, // absent → default ON (D-13)
            Err(e) => {
                eprintln!(
                    "[nono] TelemetryConfigInvalid: TelemetryEnabled malformed ({e}); \
                     defaulting to enabled=true"
                );
                true
            }
        };

        let channel = match read_optional_sz(&telem_key, "TelemetryChannel") {
            Ok(Some(v)) if !v.is_empty() => v,
            Ok(_) => "Application".to_string(), // absent or empty → default
            Err(e) => {
                eprintln!(
                    "[nono] TelemetryConfigInvalid: TelemetryChannel malformed ({e}); \
                     defaulting to Application"
                );
                "Application".to_string()
            }
        };

        let min_severity = match read_optional_sz(&telem_key, "TelemetryMinSeverity") {
            Ok(Some(s)) => match s.to_lowercase().as_str() {
                "debug" => TelemetrySeverity::Debug,
                "info" => TelemetrySeverity::Info,
                "warning" | "warn" => TelemetrySeverity::Warning,
                "error" => TelemetrySeverity::Error,
                other => {
                    eprintln!(
                        "[nono] TelemetryConfigInvalid: unknown TelemetryMinSeverity \
                         value {:?}; defaulting to Warning",
                        other
                    );
                    TelemetrySeverity::Warning
                }
            },
            Ok(None) => TelemetrySeverity::Warning, // absent → default
            Err(e) => {
                eprintln!(
                    "[nono] TelemetryConfigInvalid: TelemetryMinSeverity malformed ({e}); \
                     defaulting to Warning"
                );
                TelemetrySeverity::Warning
            }
        };

        TelemetryConfig {
            enabled,
            channel,
            min_severity,
        }
    }

    /// Read the `RequiredLayers` sub-key into [`RequiredLayersPolicy`], and
    /// warn loudly that no consumer enforces it yet.
    ///
    /// # Phase 117 review CR-03: the parsed value is CARRIED, not discarded
    ///
    /// This function previously returned `RequiredLayersPolicy::default()`
    /// unconditionally, on the reasoning that populating a field nothing
    /// reads would be "a second kind of silent drop". That reasoning had the
    /// fail direction backwards, in two ways:
    ///
    /// 1. `MachineEgressPolicy.required_layers.required` was **structurally
    ///    always empty** regardless of what an administrator configured, so
    ///    a documented fleet control could never become effective by any
    ///    downstream change alone.
    /// 2. It was a fail-open landmine for the very next commit. The
    ///    NOT-YET-ENFORCED note tells the next implementer that all that
    ///    remains is carrying the already-read policy to the Windows launch
    ///    path. Wiring `machine_required_layers: policy.required_layers.
    ///    required` at the gate would compile, pass every test, look wired,
    ///    and still pass an empty slice — because the discard lived three
    ///    files away behind a comment.
    ///
    /// The gap now sits at the single **consumer** (the launch gate), where
    /// it is one grep away, instead of being hidden in a parser return.
    /// `windows_required_layers_round_trip_is_not_silently_dropped` fails the
    /// build the day this discards again.
    ///
    /// Degrade-not-abort (D-26, mirroring `parse_telemetry_config`): an
    /// unreadable sub-key warns and is treated as absent, because a single
    /// admin typo must not brick every confined launch fleet-wide. Note the
    /// direction: "treated as absent" here means *no additional tightening*,
    /// never *less* confinement — every layer's own per-row contract (D-25,
    /// overwhelmingly `Abort`) still governs the decision.
    ///
    /// ⚠ RF-13 OPEN (NOT FIXED — grep `RF-13 OPEN`; recorded in the SPEC's
    /// D-15 "Review-fix pass" ledger, the `RF-13` row): this reader is the
    /// ONLY thing this build does with
    /// `HKLM\SOFTWARE\Policies\nono\RequiredLayers`. Nothing consumes
    /// `RequiredLayersPolicy.required` — the production Windows launch gate
    /// passes an empty `machine_required_layers` slice (see the matching
    /// marker at that call site) — so the key is a documented fleet control
    /// that is read, warned about, and then ignored. The open operator
    /// decision is WHERE the already-read machine policy is carried to the
    /// Windows launch path, and acceptance that a fleet registry key can then
    /// refuse launches.
    ///
    /// Fail direction meanwhile: the D-26 union is TIGHTEN-ONLY, so an
    /// unconsumed (or empty) required-layer set can only fail to add
    /// tightening — it can never subtract a layer's own per-row contract.
    /// The deferral therefore cannot fail open; what is deferred is the
    /// ability to force MORE rows to abort.
    fn read_required_layers(key: &RegKey) -> RequiredLayersPolicy {
        match read_list_subkey(key, "RequiredLayers") {
            Ok(names) if names.is_empty() => RequiredLayersPolicy::default(),
            Ok(names) => {
                eprintln!(
                    "[nono] RequiredLayersNotEnforced: HKLM\\SOFTWARE\\Policies\\nono\\\
                     RequiredLayers configures {} layer(s) ({}) but NO CONSUMER IN THIS BUILD \
                     ENFORCES THEM: the launch gate still passes an empty machine-required \
                     set. Startup self-attestation applies every layer's own per-row contract; \
                     the machine-policy tighten-only union is not wired. Do not rely on this \
                     key for fleet enforcement.",
                    names.len(),
                    names.join(", ")
                );
                RequiredLayersPolicy { required: names }
            }
            Err(e) => {
                eprintln!(
                    "[nono] RequiredLayersNotEnforced: HKLM\\SOFTWARE\\Policies\\nono\\\
                     RequiredLayers is present but unreadable ({e}); treating as absent \
                     (degrade-not-abort, D-26). Note that no consumer in this build enforces \
                     this key in any case."
                );
                RequiredLayersPolicy::default()
            }
        }
    }

    /// Read the `RequireReceipts` `REG_DWORD` value into a `bool` (Phase 118
    /// D-04's fail-closed knob).
    ///
    /// # EGRESS lifecycle (abort), not the degrade template
    ///
    /// Modeled on [`read_optional_dword`] + the EGRESS abort-on-unreadable
    /// precedent (D-07), explicitly NOT on [`read_required_layers`]'s
    /// degrade-to-default template — see
    /// [`MachineEgressPolicy::require_receipts`]'s doc comment for the full
    /// rationale. Returning `Err` here (instead of catching it and returning
    /// a default `bool`, as `read_required_layers` does for its own type)
    /// lets the `?` in [`parse_policy`] carry a malformed value straight
    /// through to `read_machine_egress_policy_impl`'s
    /// `NonoError::PolicyLoadFailed` abort — the exact path every egress
    /// list field (`allowed_suffixes`/`allowed_hosts`/`preset_tokens`)
    /// already uses.
    ///
    /// | Registry state | Return value |
    /// |-----------------|-------------|
    /// | Value **absent** | `Ok(false)` — not fleet-required |
    /// | Value **present, REG_DWORD, any value** | `Ok(value != 0)` |
    /// | Value **present but wrong REG_* type** | `Err(reason)` → caller aborts (D-07) |
    fn read_require_receipts(key: &RegKey) -> std::result::Result<bool, String> {
        match read_optional_dword(key, "RequireReceipts") {
            Ok(Some(v)) => Ok(v != 0),
            Ok(None) => Ok(false),
            Err(e) => Err(format!(
                "RequireReceipts is present but malformed (expected REG_DWORD): {e}"
            )),
        }
    }

    /// Read the optional `AgentKeyExchangeUrl` `REG_SZ` (Phase 126.1 D-09).
    ///
    /// EGRESS lifecycle (abort): absent => `Ok(None)`; present but wrong type,
    /// empty or structurally invalid => `Err` (the value decides where the
    /// user key is sent, so it can never degrade to "unset").
    pub(super) fn read_agent_key_exchange_url(
        key: &RegKey,
    ) -> std::result::Result<Option<String>, String> {
        match read_optional_sz(key, "AgentKeyExchangeUrl")? {
            None => Ok(None),
            Some(v) => {
                super::validate_agent_key_exchange_url(&v)?;
                Ok(Some(v.trim().to_string()))
            }
        }
    }

    /// Dedicated, `is_unconfigured`-independent read of the exchange override.
    pub fn read_agent_key_exchange_url_impl() -> Result<Option<String>> {
        const POLICY_PATH: &str = r"SOFTWARE\Policies\nono";
        let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
        let key = match hklm.open_subkey_with_flags(POLICY_PATH, KEY_READ | KEY_WOW64_64KEY) {
            Ok(k) => k,
            Err(e) if e.raw_os_error() == Some(ERROR_FILE_NOT_FOUND) => return Ok(None),
            Err(e) => {
                return Err(NonoError::PolicyLoadFailed {
                    reason: format!("machine policy key present but unreadable: {e}"),
                })
            }
        };
        read_agent_key_exchange_url(&key).map_err(|reason| NonoError::PolicyLoadFailed { reason })
    }

    /// Inner parser: read all sub-keys from an already-opened policy `RegKey`.
    pub(super) fn parse_policy(key: &RegKey) -> std::result::Result<MachineEgressPolicy, String> {
        let allowed_suffixes = read_list_subkey(key, "AllowedSuffixes")?;
        let allowed_hosts = read_list_subkey(key, "AllowedHosts")?;
        let preset_tokens = read_preset_subkey(key, "PresetTokens")?;
        // D-12: read telemetry sub-section in the same registry open.
        // D-14: malformed telemetry degrades; only egress errors abort (D-07).
        let telemetry = parse_telemetry_config(key);
        // Phase 117 review CR-07/CR-03: the `RequiredLayers` sub-key is read
        // TRUTHFULLY into the policy and is still not ENFORCED by any
        // consumer — those are now two separable facts rather than one
        // parser that quietly threw the value away. `read_required_layers`
        // warns loudly, naming exactly what was found; the remaining gap is
        // at the single consumer (the Windows launch gate), where a grep for
        // `machine_required_layers` finds it.
        //
        // Degrade-not-abort (D-26, mirroring `parse_telemetry_config`): an
        // unreadable/malformed sub-key warns and is treated as absent — a
        // single admin typo must not brick every confined launch fleet-wide.
        let required_layers = read_required_layers(key);
        // Phase 118 D-04: EGRESS lifecycle (abort-on-malformed), NOT the
        // required_layers/telemetry degrade template — see
        // `read_require_receipts`'s doc comment. The `?` here propagates a
        // malformed value straight to `read_machine_egress_policy_impl`'s
        // PolicyLoadFailed abort, the same as every egress list field above.
        let require_receipts = read_require_receipts(key)?;
        // Phase 126.1 D-09: EGRESS lifecycle (abort-on-malformed) as well.
        let agent_key_exchange_url = read_agent_key_exchange_url(key)?;
        let policy = MachineEgressPolicy {
            allowed_suffixes,
            allowed_hosts,
            preset_tokens,
            telemetry,
            required_layers,
            require_receipts,
            agent_key_exchange_url,
        };
        // IN-01: validate structural sanity of all string fields after construction.
        // Any invalid entry returns Err(reason) which read_machine_egress_policy_impl
        // wraps in Err(NonoError::PolicyLoadFailed { reason }) via the existing
        // .map_err(|reason| NonoError::PolicyLoadFailed { reason }) chain (D-07 abort).
        policy.validate().map_err(|e| match e {
            NonoError::PolicyLoadFailed { reason } => reason,
            other => other.to_string(),
        })?;
        Ok(policy)
    }

    /// Read `HKLM\SOFTWARE\Policies\nono` and deserialize into
    /// [`MachineEgressPolicy`].
    ///
    /// # Fail-Secure Taxonomy (D-07, CR-02)
    ///
    /// - Key **absent** (`ERROR_FILE_NOT_FOUND=2`) → `Ok(None)`.
    /// - Key **present but unconfigured** (only the MSI `InstalledByMsi`
    ///   sentinel; no egress entries) → `Ok(None)` (CR-02).
    /// - Key **present WITH ≥1 egress entry** → `Ok(Some(policy))`.
    /// - Key **present but unreadable** (any other OS error) →
    ///   `Err(NonoError::PolicyLoadFailed)`.
    /// - Key **present but malformed** (wrong REG_* type, bad UTF-16) →
    ///   `Err(NonoError::PolicyLoadFailed)`.
    ///
    /// Never use `unwrap_or` / `unwrap_or_default` / `.ok()` on the read path —
    /// every non-absent error propagates as `PolicyLoadFailed` (Pitfall 3).
    ///
    /// Enforcement is gated on configured content, not mere key presence: the
    /// machine MSI unconditionally creates the key with an `InstalledByMsi`
    /// sentinel value, so a present-but-empty policy must NOT activate strict
    /// deny-all (CR-02).  A malformed value still aborts — only a cleanly-read
    /// but empty policy falls through.
    pub fn read_machine_egress_policy_impl() -> Result<Option<MachineEgressPolicy>> {
        const POLICY_PATH: &str = r"SOFTWARE\Policies\nono";

        let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
        // D-09: KEY_WOW64_64KEY forces the 64-bit view regardless of process bitness.
        let key = match hklm.open_subkey_with_flags(POLICY_PATH, KEY_READ | KEY_WOW64_64KEY) {
            Ok(k) => k,
            Err(e) if e.raw_os_error() == Some(ERROR_FILE_NOT_FOUND) => {
                // Key absent → fall through to per-user config (D-07).
                return Ok(None);
            }
            Err(e) => {
                // Key present but unreadable (ACCESS_DENIED=5, etc.) → abort (D-07).
                return Err(NonoError::PolicyLoadFailed {
                    reason: format!("machine policy key present but unreadable: {e}"),
                });
            }
        };

        // Any malformed shape (wrong REG_* type, bad UTF-16) → abort (D-07).
        let policy = parse_policy(&key).map_err(|reason| NonoError::PolicyLoadFailed { reason })?;

        // CR-02: gate enforcement on configured content, not mere key presence.
        // The MSI always creates the key with only an `InstalledByMsi` sentinel
        // value (no egress sub-keys).  A present-but-unconfigured policy is
        // "not enforcing" → fall through to per-user config.  This is reached
        // only after a clean parse, so a malformed value has already aborted.
        if policy.is_unconfigured() {
            return Ok(None);
        }

        Ok(Some(policy))
    }
}

// ── Public API ────────────────────────────────────────────────────────────────

/// Read the machine-level egress policy from `HKLM\SOFTWARE\Policies\nono`.
///
/// # Return values
///
/// | Condition | Return |
/// |-----------|--------|
/// | Key absent | `Ok(None)` — caller falls through to per-user config |
/// | Key present but unconfigured (sentinel only, no egress entries) | `Ok(None)` — not enforcing → per-user fall-through (CR-02) |
/// | Key present WITH ≥1 egress entry, readable, valid | `Ok(Some(policy))` |
/// | Key present but unreadable or malformed | `Err(NonoError::PolicyLoadFailed)` |
///
/// # Fail-secure contract
///
/// Once the HKLM key exists, **any** read or parse error returns
/// `Err(PolicyLoadFailed)` and the caller MUST NOT fall through to per-user
/// configuration (D-07).  A *cleanly-read but empty* policy (only the MSI
/// sentinel value, no configured egress entries) is the one exception: it is
/// "present but unconfigured = not enforcing" → `Ok(None)` (CR-02).  A
/// malformed value still aborts.  Use the `?` operator at the call site —
/// never `.ok()` or `unwrap_or`.
///
/// # Non-Windows
///
/// Returns `Ok(None)` unconditionally; no registry access is attempted.
#[cfg(target_os = "windows")]
pub fn read_machine_egress_policy() -> Result<Option<MachineEgressPolicy>> {
    windows_reader::read_machine_egress_policy_impl()
}

/// Non-Windows stub: returns `Ok(None)` (no HKLM registry on Linux/macOS).
#[cfg(not(target_os = "windows"))]
pub fn read_machine_egress_policy() -> Result<Option<MachineEgressPolicy>> {
    Ok(None)
}

/// Read only the `AgentKeyExchangeUrl` machine-policy override (Phase 126.1 D-09).
///
/// Independent of [`MachineEgressPolicy::is_unconfigured`]: an override-only
/// HKLM key (no egress lists) is still honoured here, so the admin's choice of
/// where the user key is sent can never be silently dropped. Absent key or
/// value => `Ok(None)`; present but unreadable/malformed => `Err`.
///
/// # Errors
///
/// `NonoError::PolicyLoadFailed` on any unreadable or malformed value.
#[cfg(target_os = "windows")]
pub fn read_agent_key_exchange_url() -> Result<Option<String>> {
    windows_reader::read_agent_key_exchange_url_impl()
}

/// Non-Windows stub: `Ok(None)`.
#[cfg(not(target_os = "windows"))]
pub fn read_agent_key_exchange_url() -> Result<Option<String>> {
    Ok(None)
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod validate_tests {
    use super::*;
    use crate::NonoError;

    fn valid_policy() -> MachineEgressPolicy {
        MachineEgressPolicy {
            allowed_hosts: vec!["api.github.com".to_string()],
            allowed_suffixes: vec!["*.anthropic.com".to_string()],
            preset_tokens: vec!["anthropic".to_string()],
            ..Default::default()
        }
    }

    #[test]
    fn valid_policy_returns_ok() {
        assert!(valid_policy().validate().is_ok());
    }

    #[test]
    fn empty_policy_returns_ok() {
        // Empty lists → unconfigured, not invalid.
        assert!(MachineEgressPolicy::default().validate().is_ok());
    }

    #[test]
    fn empty_host_entry_returns_err() {
        let mut p = MachineEgressPolicy::default();
        p.allowed_hosts.push("".to_string());
        let err = p.validate().unwrap_err();
        assert!(
            matches!(err, NonoError::PolicyLoadFailed { .. }),
            "empty host must return PolicyLoadFailed; got: {err:?}"
        );
        let msg = err.to_string();
        assert!(
            msg.contains("empty") || msg.contains("whitespace"),
            "error must mention empty; got: {msg}"
        );
    }

    #[test]
    fn whitespace_only_suffix_returns_err() {
        let mut p = MachineEgressPolicy::default();
        p.allowed_suffixes.push("   ".to_string());
        let err = p.validate().unwrap_err();
        assert!(matches!(err, NonoError::PolicyLoadFailed { .. }));
        let msg = err.to_string();
        assert!(
            msg.contains("empty") || msg.contains("whitespace"),
            "whitespace suffix must mention empty; got: {msg}"
        );
    }

    #[test]
    fn preset_token_with_space_returns_err() {
        let mut p = MachineEgressPolicy::default();
        p.preset_tokens.push("bad token!".to_string());
        let err = p.validate().unwrap_err();
        assert!(matches!(err, NonoError::PolicyLoadFailed { .. }));
        let msg = err.to_string();
        assert!(
            msg.contains("invalid"),
            "token with space+exclamation must mention invalid; got: {msg}"
        );
    }

    #[test]
    fn preset_token_leading_dash_returns_err() {
        let mut p = MachineEgressPolicy::default();
        p.preset_tokens.push("-leading-dash".to_string());
        let err = p.validate().unwrap_err();
        assert!(matches!(err, NonoError::PolicyLoadFailed { .. }));
        let msg = err.to_string();
        assert!(
            msg.contains("invalid"),
            "leading-dash token must mention invalid; got: {msg}"
        );
    }

    #[test]
    fn preset_token_underscore_returns_err() {
        // "anthropic_ai" — underscore is not a valid DNS label character.
        let mut p = MachineEgressPolicy::default();
        p.preset_tokens.push("anthropic_ai".to_string());
        let err = p.validate().unwrap_err();
        assert!(matches!(err, NonoError::PolicyLoadFailed { .. }));
        let msg = err.to_string();
        assert!(
            msg.contains("invalid"),
            "token with underscore must mention invalid; got: {msg}"
        );
    }

    #[test]
    fn valid_alphanumeric_hyphen_token_is_ok() {
        let mut p = MachineEgressPolicy::default();
        p.preset_tokens.push("anthropic".to_string());
        assert!(
            p.validate().is_ok(),
            "alphanumeric-only token must be valid"
        );
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod expand_tests {
    use super::expand_preset_tokens;
    use crate::NonoError;

    /// Fixture network-policy.json with two groups, one having both hosts and suffixes.
    const FIXTURE_JSON: &str = r#"{
        "groups": {
            "anthropic": {
                "hosts": ["*.anthropic.com"]
            },
            "openai": {
                "hosts": ["*.openai.com"],
                "suffixes": [".openai.com"]
            }
        }
    }"#;

    #[test]
    fn known_single_token_returns_hosts() {
        let tokens = vec!["anthropic".to_string()];
        let result = expand_preset_tokens(&tokens, FIXTURE_JSON).unwrap();
        assert_eq!(result, vec!["*.anthropic.com"]);
    }

    #[test]
    fn unknown_token_returns_empty_not_error() {
        let tokens = vec!["unknown-token".to_string()];
        let result = expand_preset_tokens(&tokens, FIXTURE_JSON).unwrap();
        assert!(
            result.is_empty(),
            "unknown token must expand to empty (fail-secure T-83-token-widen); got: {result:?}"
        );
    }

    #[test]
    fn empty_tokens_returns_empty() {
        let tokens: Vec<String> = vec![];
        let result = expand_preset_tokens(&tokens, FIXTURE_JSON).unwrap();
        assert!(result.is_empty());
    }

    #[test]
    fn multiple_tokens_returns_union_sorted_deduped() {
        let tokens = vec!["anthropic".to_string(), "openai".to_string()];
        let mut result = expand_preset_tokens(&tokens, FIXTURE_JSON).unwrap();
        result.sort_unstable(); // ensure deterministic comparison
                                // Both host entries should be present; suffixes excluded.
        assert_eq!(result, vec!["*.anthropic.com", "*.openai.com"]);
    }

    #[test]
    fn malformed_json_returns_policy_load_failed() {
        let tokens = vec!["tok".to_string()];
        let err = expand_preset_tokens(&tokens, "not valid json }{").unwrap_err();
        assert!(
            matches!(err, NonoError::PolicyLoadFailed { .. }),
            "malformed JSON must return PolicyLoadFailed; got: {err:?}"
        );
    }

    #[test]
    fn group_with_suffixes_only_expands_hosts_not_suffixes() {
        // The "openai" group has both hosts and suffixes; only hosts must be returned.
        let tokens = vec!["openai".to_string()];
        let result = expand_preset_tokens(&tokens, FIXTURE_JSON).unwrap();
        // Must contain the host entry.
        assert!(
            result.contains(&"*.openai.com".to_string()),
            "openai hosts must be present; got: {result:?}"
        );
        // Must NOT contain the suffix entry ".openai.com".
        assert!(
            !result.contains(&".openai.com".to_string()),
            "suffixes must NOT be expanded (WR-02 design decision); got: {result:?}"
        );
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::{NonoError, Result};

    // ── Phase 84 TelemetryConfig / TelemetrySeverity tests ───────────────────

    /// D-13: TelemetryConfig::default() must have enabled=true, channel="Application",
    /// min_severity=Warning.
    #[test]
    fn telemetry_config_default_has_expected_values() {
        let cfg = TelemetryConfig::default();
        assert!(cfg.enabled, "D-13: telemetry must default to enabled");
        assert_eq!(
            cfg.channel, "Application",
            "D-13: default channel must be Application"
        );
        assert_eq!(
            cfg.min_severity,
            TelemetrySeverity::Warning,
            "D-13: default min_severity must be Warning"
        );
    }

    /// WR-02 / TELEM-04: TelemetrySeverity must order Debug < Info < Warning < Error
    /// so the telemetry layer can compare an event's severity against min_severity.
    #[test]
    fn telemetry_severity_orders_debug_to_error() {
        assert!(TelemetrySeverity::Debug < TelemetrySeverity::Info);
        assert!(TelemetrySeverity::Info < TelemetrySeverity::Warning);
        assert!(TelemetrySeverity::Warning < TelemetrySeverity::Error);
        // Default (Warning) must be >= itself and emit at the default threshold.
        assert!(TelemetrySeverity::Warning >= TelemetrySeverity::default());
    }

    /// Invariant 3 (84-PATTERNS.md / CR-02): MachineEgressPolicy with ONLY telemetry
    /// fields populated must still return is_unconfigured()=true.
    #[test]
    fn is_unconfigured_ignores_telemetry_field() {
        // A policy that has ONLY the telemetry section set (all egress lists empty).
        let policy = MachineEgressPolicy {
            allowed_suffixes: vec![],
            allowed_hosts: vec![],
            preset_tokens: vec![],
            telemetry: TelemetryConfig {
                enabled: true,
                channel: "Application".to_string(),
                min_severity: TelemetrySeverity::Debug,
            },
            required_layers: RequiredLayersPolicy::default(),
            require_receipts: false,
            agent_key_exchange_url: None,
        };
        assert!(
            policy.is_unconfigured(),
            "is_unconfigured must ignore telemetry (invariant 3 / CR-02); policy: {policy:?}"
        );
    }

    /// Phase 117 D-26: a policy that has ONLY `required_layers` set must still
    /// return `is_unconfigured()=true` — an admin who sets only the
    /// required-layers policy must not accidentally flip the daemon to
    /// strict deny-all egress (mirrors the telemetry invariant above).
    #[test]
    fn is_unconfigured_ignores_required_layers_field() {
        let policy = MachineEgressPolicy {
            allowed_suffixes: vec![],
            allowed_hosts: vec![],
            preset_tokens: vec![],
            telemetry: TelemetryConfig::default(),
            required_layers: RequiredLayersPolicy {
                required: vec!["AppContainerProfile".to_string()],
            },
            require_receipts: false,
            agent_key_exchange_url: None,
        };
        assert!(
            policy.is_unconfigured(),
            "is_unconfigured must ignore required_layers; policy: {policy:?}"
        );
    }

    /// Phase 118 D-04: a policy that has ONLY `require_receipts` set must
    /// still return `is_unconfigured()=true` — an admin who sets only the
    /// fleet-wide "require receipts" knob must not accidentally flip the
    /// daemon to strict deny-all egress (mirrors the telemetry and
    /// required_layers invariants above).
    #[test]
    fn is_unconfigured_ignores_require_receipts_field() {
        let policy = MachineEgressPolicy {
            allowed_suffixes: vec![],
            allowed_hosts: vec![],
            preset_tokens: vec![],
            telemetry: TelemetryConfig::default(),
            required_layers: RequiredLayersPolicy::default(),
            require_receipts: true,
            agent_key_exchange_url: None,
        };
        assert!(
            policy.is_unconfigured(),
            "is_unconfigured must ignore require_receipts; policy: {policy:?}"
        );
    }

    /// Phase 126.1 D-09: a policy that has ONLY `agent_key_exchange_url` set
    /// must still be `is_unconfigured()` (mirrors the other invariants).
    #[test]
    fn is_unconfigured_ignores_agent_key_exchange_url_field() {
        let policy = MachineEgressPolicy {
            agent_key_exchange_url: Some("https://popeye.example.com".to_string()),
            ..Default::default()
        };
        assert!(
            policy.is_unconfigured(),
            "is_unconfigured must ignore agent_key_exchange_url; policy: {policy:?}"
        );
    }

    /// An absent field deserializes to `None` (serde default) and does not
    /// change `is_unconfigured`.
    #[test]
    fn agent_key_exchange_url_absent_is_none() {
        let p: MachineEgressPolicy = serde_json::from_str("{}").unwrap();
        assert_eq!(p.agent_key_exchange_url, None);
        assert!(p.is_unconfigured());
    }

    #[test]
    fn agent_key_exchange_url_validation_matrix() {
        assert!(validate_agent_key_exchange_url("https://popeye.example.com").is_ok());
        assert!(validate_agent_key_exchange_url("https://popeye.example.com:8443/base").is_ok());
        for bad in [
            "",
            "   ",
            "http://popeye.example.com",
            "ftp://popeye.example.com",
            "https://user@popeye.example.com",
            "https://user:pw@popeye.example.com",
            "https://popeye.example.com/?q=1",
            "https://popeye.example.com/#frag",
            "https:///path",
            "popeye.example.com",
            "not a url",
        ] {
            assert!(
                validate_agent_key_exchange_url(bad).is_err(),
                "must reject {bad:?}"
            );
        }
    }

    /// Windows registry round trip for the reader (HKCU test key): a valid
    /// value is read, an `http://` value aborts, an absent value is `None`.
    #[cfg(target_os = "windows")]
    #[test]
    fn windows_agent_key_exchange_url_reader_valid_malformed_absent() {
        let _regkey_guard = NONO_TEST_REGKEY_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        use winreg::enums::{HKEY_CURRENT_USER, KEY_ALL_ACCESS, KEY_WOW64_64KEY};
        use winreg::RegKey;

        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let path = r"SOFTWARE\nono-test\agent_key_exchange_url_test";
        let (key, _disp) = hkcu
            .create_subkey_with_flags(path, KEY_ALL_ACCESS | KEY_WOW64_64KEY)
            .unwrap();
        assert_eq!(
            super::windows_reader::read_agent_key_exchange_url(&key).unwrap(),
            None
        );
        key.set_value(
            "AgentKeyExchangeUrl",
            &"https://popeye.example.com".to_string(),
        )
        .unwrap();
        assert_eq!(
            super::windows_reader::read_agent_key_exchange_url(&key).unwrap(),
            Some("https://popeye.example.com".to_string())
        );
        let policy = super::windows_reader::parse_policy(&key).unwrap();
        assert_eq!(
            policy.agent_key_exchange_url.as_deref(),
            Some("https://popeye.example.com")
        );
        assert!(policy.is_unconfigured());
        key.set_value(
            "AgentKeyExchangeUrl",
            &"http://popeye.example.com".to_string(),
        )
        .unwrap();
        assert!(super::windows_reader::read_agent_key_exchange_url(&key).is_err());
        assert!(super::windows_reader::parse_policy(&key).is_err());
        key.set_value("AgentKeyExchangeUrl", &7u32).unwrap();
        assert!(super::windows_reader::read_agent_key_exchange_url(&key).is_err());
        drop(key);
        hkcu.delete_subkey_all(path).unwrap();
        let _ = hkcu.delete_subkey(r"SOFTWARE\nono-test");
    }

    /// D-14: TelemetryConfigInvalid variant displays the reason string.
    #[test]
    fn telemetry_config_invalid_display_contains_reason() {
        let err = NonoError::TelemetryConfigInvalid {
            reason: "bad REG_SZ for TelemetryChannel".to_string(),
        };
        let msg = err.to_string();
        assert!(
            msg.contains("bad REG_SZ for TelemetryChannel"),
            "TelemetryConfigInvalid display must contain reason; got: {msg}"
        );
        assert!(
            msg.contains("invalid") || msg.contains("Telemetry config"),
            "Display should mention telemetry config invalid; got: {msg}"
        );
    }

    /// D-03: TelemetryUnavailable variant displays the reason string.
    #[test]
    fn telemetry_unavailable_display_contains_reason() {
        let err = NonoError::TelemetryUnavailable {
            reason: "RegisterEventSourceW returned null".to_string(),
        };
        let msg = err.to_string();
        assert!(
            msg.contains("RegisterEventSourceW returned null"),
            "TelemetryUnavailable display must contain reason; got: {msg}"
        );
    }

    /// Phase 84: serde round-trip for the full MachineEgressPolicy including telemetry.
    #[test]
    fn policy_serde_round_trip_with_telemetry() {
        let original = MachineEgressPolicy {
            allowed_suffixes: vec!["*.anthropic.com".to_string()],
            allowed_hosts: vec!["api.github.com".to_string()],
            preset_tokens: vec!["anthropic".to_string()],
            telemetry: TelemetryConfig {
                enabled: false,
                channel: "Security".to_string(),
                min_severity: TelemetrySeverity::Error,
            },
            required_layers: RequiredLayersPolicy {
                required: vec!["AppContainerProfile".to_string()],
            },
            require_receipts: true,
            agent_key_exchange_url: None,
        };
        let json = serde_json::to_string(&original).unwrap();
        let restored: MachineEgressPolicy = serde_json::from_str(&json).unwrap();
        assert_eq!(
            original, restored,
            "serde round-trip must preserve all fields"
        );
    }

    /// Phase 84: deserializing a policy JSON with no telemetry section must
    /// produce TelemetryConfig::default() (via #[serde(default)]).
    #[test]
    fn policy_serde_without_telemetry_uses_defaults() {
        let json = r#"{"allowed_suffixes":[],"allowed_hosts":[],"preset_tokens":[]}"#;
        let policy: MachineEgressPolicy = serde_json::from_str(json).unwrap();
        assert_eq!(
            policy.telemetry,
            TelemetryConfig::default(),
            "missing telemetry section must deserialize to default"
        );
    }

    // ── Platform-neutral serde / type tests ──────────────────────────────────

    #[test]
    fn empty_policy_deserializes_and_raw_allowlist_is_empty() {
        let policy = MachineEgressPolicy::default();
        assert!(policy.raw_allowlist().is_empty());
    }

    #[test]
    fn policy_serde_round_trip() {
        let original = MachineEgressPolicy {
            allowed_suffixes: vec!["*.anthropic.com".to_string(), "*.openai.com".to_string()],
            allowed_hosts: vec!["api.github.com".to_string()],
            preset_tokens: vec!["anthropic".to_string()],
            ..Default::default()
        };
        let json = serde_json::to_string(&original).unwrap();
        let restored: MachineEgressPolicy = serde_json::from_str(&json).unwrap();
        assert_eq!(original, restored);
    }

    #[test]
    fn raw_allowlist_concatenates_suffixes_then_hosts() {
        let policy = MachineEgressPolicy {
            // Already in `*.`-prefixed wildcard form — must pass through unchanged.
            allowed_suffixes: vec!["*.anthropic.com".to_string()],
            allowed_hosts: vec!["api.github.com".to_string()],
            preset_tokens: vec![],
            ..Default::default()
        };
        let list = policy.raw_allowlist();
        assert_eq!(list, vec!["*.anthropic.com", "api.github.com"]);
    }

    /// CR-01: `AllowedSuffixes` entries are normalized to the `*.`-prefixed
    /// wildcard form that `HostFilter` buckets as a suffix, regardless of the
    /// ADMX-documented leading-dot or bare-domain input shape.
    #[test]
    fn raw_allowlist_normalizes_suffix_shapes() {
        let policy = MachineEgressPolicy {
            allowed_suffixes: vec![
                "*.anthropic.com".to_string(), // wildcard → unchanged
                ".openai.com".to_string(),     // leading-dot → *.openai.com
                "github.com".to_string(),      // bare → *.github.com
            ],
            allowed_hosts: vec!["api.exact.com".to_string()],
            preset_tokens: vec![],
            ..Default::default()
        };
        let list = policy.raw_allowlist();
        assert_eq!(
            list,
            vec![
                "*.anthropic.com",
                "*.openai.com",
                "*.github.com",
                "api.exact.com",
            ]
        );
    }

    /// CR-01 contract lock: a leading-dot `.anthropic.com` suffix (the
    /// ADMX-documented `AllowedSuffixes` shape) must flow through
    /// `raw_allowlist()` → `HostFilter::new_strict` and match subdomains
    /// component-safely, mirroring `net_filter::sc4_dns_component_matrix`.
    #[test]
    fn cr01_leading_dot_suffix_matches_via_hostfilter() {
        use crate::net_filter::HostFilter;
        use std::net::{IpAddr, Ipv4Addr};

        let policy = MachineEgressPolicy {
            // Leading-dot form exactly as the ADMX instructs admins to enter.
            allowed_suffixes: vec![".anthropic.com".to_string()],
            allowed_hosts: vec![],
            preset_tokens: vec![],
            ..Default::default()
        };
        let allowlist = policy.raw_allowlist();
        assert_eq!(
            allowlist,
            vec!["*.anthropic.com"],
            "leading-dot suffix must normalize to *.anthropic.com"
        );

        let filter = HostFilter::try_new_strict(&allowlist).unwrap();
        let ip = vec![IpAddr::V4(Ipv4Addr::new(104, 18, 7, 96))];

        // Subdomain — must be allowed.
        assert!(
            filter.check_host("api.anthropic.com", &ip).is_allowed(),
            "api.anthropic.com must be allowed by a .anthropic.com suffix"
        );
        // Bare domain — wildcard must not match parent.
        assert!(
            !filter.check_host("anthropic.com", &ip).is_allowed(),
            "anthropic.com (bare) must NOT be allowed"
        );
        // No leading-dot boundary — must be rejected.
        assert!(
            !filter.check_host("evilanthropic.com", &ip).is_allowed(),
            "evilanthropic.com must NOT be allowed (no boundary)"
        );
        // Suffix-injection — must be rejected.
        assert!(
            !filter
                .check_host("anthropic.com.evil.com", &ip)
                .is_allowed(),
            "anthropic.com.evil.com must NOT be allowed (suffix injection)"
        );
    }

    #[test]
    fn non_windows_stub_returns_ok_none() {
        // On the dev host (Windows) this calls the real reader which will return
        // Ok(None) if the HKLM key is absent — that's the same contract the stub
        // satisfies on Linux/macOS.  The test asserts the stub contract (no Err).
        let result = read_machine_egress_policy();
        // Either Ok(None) (key absent / non-Windows) or Ok(Some(_)) (key present on CI);
        // Err is a fail.
        assert!(result.is_ok(), "read_machine_egress_policy must not return Err on a host without the policy key: {result:?}");
    }

    #[test]
    fn policy_load_failed_display_contains_reason() {
        let err = NonoError::PolicyLoadFailed {
            reason: "test reason string".to_string(),
        };
        let msg = err.to_string();
        assert!(
            msg.contains("test reason string"),
            "Display must contain the reason; got: {msg}"
        );
    }

    #[test]
    fn policy_load_failed_is_pattern_matchable() {
        let err = NonoError::PolicyLoadFailed {
            reason: "x".to_string(),
        };
        assert!(
            matches!(err, NonoError::PolicyLoadFailed { .. }),
            "PolicyLoadFailed must be pattern-matchable"
        );
    }

    #[test]
    fn policy_load_failed_propagates_via_result_alias() {
        fn producer() -> Result<()> {
            Err(NonoError::PolicyLoadFailed {
                reason: "propagation test".to_string(),
            })
        }
        let err = producer().expect_err("must error");
        assert!(matches!(err, NonoError::PolicyLoadFailed { .. }));
    }

    // ── Windows-only integration tests ────────────────────────────────────────

    /// Serializes every test that creates or deletes keys beneath the shared
    /// `nono-test` parent under `HKCU\SOFTWARE`.
    ///
    /// The four tests below use DISJOINT child subkeys, so they do not collide
    /// there — but each one also deletes the shared PARENT on teardown
    /// (`delete_subkey` on `SOFTWARE\nono-test`). Under `cargo test`'s default
    /// parallelism one test's teardown marks that parent for deletion while
    /// another is still operating beneath it, yielding
    /// `Os { code: 1018, "Illegal operation attempted on a registry key that
    /// has been marked for deletion." }` — observed in the round-4 regression
    /// run, see `.planning/.../117-REGRESSION-ROUND4.md`.
    ///
    /// Poison-tolerant, mirroring `nono-cli`'s
    /// `lock_log_target_is_private_test()` idiom: a panicking test must not
    /// cascade into unrelated failures for every later lock taker.
    #[cfg(target_os = "windows")]
    static NONO_TEST_REGKEY_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Seed a temp key under HKCU (writable without elevation) and verify
    /// the list-subkey enumerator returns the seeded REG_SZ values.
    ///
    /// This exercises the `read_list_subkey` logic without needing HKLM admin.
    #[cfg(target_os = "windows")]
    #[test]
    fn windows_list_subkey_reads_reg_sz_values() {
        let _regkey_guard = NONO_TEST_REGKEY_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        use winreg::enums::{HKEY_CURRENT_USER, KEY_ALL_ACCESS, KEY_WOW64_64KEY};
        use winreg::RegKey;

        // Create a temp test key under HKCU.
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let (test_key, _disp) = hkcu
            .create_subkey_with_flags(
                r"SOFTWARE\nono-test\machine_policy_test\AllowedSuffixes",
                KEY_ALL_ACCESS | KEY_WOW64_64KEY,
            )
            .unwrap();

        // Write two REG_SZ values (the way ADMX <list> materializes them).
        test_key
            .set_value("1", &"*.anthropic.com".to_string())
            .unwrap();
        test_key
            .set_value("2", &"*.openai.com".to_string())
            .unwrap();
        drop(test_key);

        // Open the parent and call read_list_subkey.
        let parent = hkcu
            .open_subkey_with_flags(
                r"SOFTWARE\nono-test\machine_policy_test",
                KEY_ALL_ACCESS | KEY_WOW64_64KEY,
            )
            .unwrap();

        let values = super::windows_reader::read_list_subkey(&parent, "AllowedSuffixes").unwrap();
        assert!(
            values.contains(&"*.anthropic.com".to_string()),
            "Missing *.anthropic.com; got: {values:?}"
        );
        assert!(
            values.contains(&"*.openai.com".to_string()),
            "Missing *.openai.com; got: {values:?}"
        );

        // Cleanup.
        hkcu.delete_subkey_all(r"SOFTWARE\nono-test\machine_policy_test")
            .unwrap();
        let _ = hkcu.delete_subkey(r"SOFTWARE\nono-test");
    }

    /// A value with a non-REG_SZ type in a list sub-key is MALFORMED → Err (D-07).
    #[cfg(target_os = "windows")]
    #[test]
    fn windows_wrong_reg_type_returns_policy_load_failed() {
        let _regkey_guard = NONO_TEST_REGKEY_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        use winreg::enums::{HKEY_CURRENT_USER, KEY_ALL_ACCESS, KEY_WOW64_64KEY};
        use winreg::{RegKey, RegValue};

        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let (test_key, _disp) = hkcu
            .create_subkey_with_flags(
                r"SOFTWARE\nono-test\wrong_type_test\AllowedSuffixes",
                KEY_ALL_ACCESS | KEY_WOW64_64KEY,
            )
            .unwrap();

        // Write a DWORD value — wrong type for a list entry.
        let raw_dword = RegValue {
            bytes: std::borrow::Cow::Owned(vec![1u8, 0, 0, 0]),
            vtype: winreg::enums::RegType::REG_DWORD,
        };
        test_key.set_raw_value("1", &raw_dword).unwrap();
        drop(test_key);

        let parent = hkcu
            .open_subkey_with_flags(
                r"SOFTWARE\nono-test\wrong_type_test",
                KEY_ALL_ACCESS | KEY_WOW64_64KEY,
            )
            .unwrap();

        let result = super::windows_reader::read_list_subkey(&parent, "AllowedSuffixes");
        assert!(
            result.is_err(),
            "Wrong REG type must return Err (malformed); got: {result:?}"
        );
        let reason = result.unwrap_err();
        assert!(
            reason.contains("malformed") || reason.contains("REG_SZ"),
            "Error reason must mention malformed or REG_SZ; got: {reason}"
        );

        // Cleanup.
        hkcu.delete_subkey_all(r"SOFTWARE\nono-test\wrong_type_test")
            .unwrap();
        let _ = hkcu.delete_subkey(r"SOFTWARE\nono-test");
    }

    // ── CR-02: enforcement gated on configured content, not key presence ──────

    #[test]
    fn is_unconfigured_true_for_empty_policy() {
        assert!(MachineEgressPolicy::default().is_unconfigured());
    }

    #[test]
    fn is_unconfigured_false_with_any_entry() {
        let suffix_only = MachineEgressPolicy {
            allowed_suffixes: vec![".anthropic.com".to_string()],
            ..Default::default()
        };
        assert!(!suffix_only.is_unconfigured());

        let host_only = MachineEgressPolicy {
            allowed_hosts: vec!["api.github.com".to_string()],
            ..Default::default()
        };
        assert!(!host_only.is_unconfigured());

        let preset_only = MachineEgressPolicy {
            preset_tokens: vec!["anthropic".to_string()],
            ..Default::default()
        };
        assert!(!preset_only.is_unconfigured());
    }

    /// CR-02: a sentinel-only key (created by the MSI, no `AllowedSuffixes`/
    /// `AllowedHosts`/`PresetTokens` sub-keys) parses to an *unconfigured*
    /// policy, which the reader maps to `Ok(None)` → per-user fall-through.
    /// Exercised against an HKCU-seeded key (no HKLM admin needed); this
    /// mirrors the `is_unconfigured()` gate the Windows reader applies after
    /// a clean `parse_policy`.
    #[cfg(target_os = "windows")]
    #[test]
    fn windows_sentinel_only_key_is_unconfigured() {
        let _regkey_guard = NONO_TEST_REGKEY_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        use winreg::enums::{HKEY_CURRENT_USER, KEY_ALL_ACCESS, KEY_WOW64_64KEY};
        use winreg::RegKey;

        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        // Create the policy key with ONLY the MSI sentinel value — no sub-keys.
        let (key, _disp) = hkcu
            .create_subkey_with_flags(
                r"SOFTWARE\nono-test\sentinel_only_test",
                KEY_ALL_ACCESS | KEY_WOW64_64KEY,
            )
            .unwrap();
        key.set_value("InstalledByMsi", &"1".to_string()).unwrap();
        drop(key);

        let policy_key = hkcu
            .open_subkey_with_flags(
                r"SOFTWARE\nono-test\sentinel_only_test",
                KEY_ALL_ACCESS | KEY_WOW64_64KEY,
            )
            .unwrap();

        let policy = super::windows_reader::parse_policy(&policy_key).unwrap();
        assert!(
            policy.is_unconfigured(),
            "sentinel-only key must parse to an unconfigured policy (→ Ok(None)); got: {policy:?}"
        );

        // Cleanup.
        hkcu.delete_subkey_all(r"SOFTWARE\nono-test\sentinel_only_test")
            .unwrap();
        let _ = hkcu.delete_subkey(r"SOFTWARE\nono-test");
    }

    /// CR-02 control: a key WITH one `AllowedSuffixes` value parses to a
    /// *configured* policy (→ `Ok(Some(...))` = enforcement active).
    #[cfg(target_os = "windows")]
    #[test]
    fn windows_configured_key_is_not_unconfigured() {
        let _regkey_guard = NONO_TEST_REGKEY_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        use winreg::enums::{HKEY_CURRENT_USER, KEY_ALL_ACCESS, KEY_WOW64_64KEY};
        use winreg::RegKey;

        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let (sub, _disp) = hkcu
            .create_subkey_with_flags(
                r"SOFTWARE\nono-test\configured_test\AllowedSuffixes",
                KEY_ALL_ACCESS | KEY_WOW64_64KEY,
            )
            .unwrap();
        sub.set_value("1", &".anthropic.com".to_string()).unwrap();
        drop(sub);

        let policy_key = hkcu
            .open_subkey_with_flags(
                r"SOFTWARE\nono-test\configured_test",
                KEY_ALL_ACCESS | KEY_WOW64_64KEY,
            )
            .unwrap();

        let policy = super::windows_reader::parse_policy(&policy_key).unwrap();
        assert!(
            !policy.is_unconfigured(),
            "key with an AllowedSuffixes value must be configured (→ Ok(Some)); got: {policy:?}"
        );
        assert_eq!(policy.allowed_suffixes, vec![".anthropic.com"]);

        // Cleanup.
        hkcu.delete_subkey_all(r"SOFTWARE\nono-test\configured_test")
            .unwrap();
        let _ = hkcu.delete_subkey(r"SOFTWARE\nono-test");
    }

    /// CR-03: a configured `RequiredLayers` sub-key must survive the parse.
    ///
    /// `warn_if_required_layers_configured` used to `eprintln!` the names and
    /// then `return RequiredLayersPolicy::default()`, so
    /// `required_layers.required` was structurally always empty however the
    /// fleet was configured. This test is the thing that fails the build the
    /// day the value is discarded again — including the specific fail-open
    /// shape CR-03 names, where a future commit wires
    /// `machine_required_layers: policy.required_layers.required` at the
    /// launch gate, looks wired, and silently passes an empty slice.
    ///
    /// Deliberately asserts the exact contents, not just non-emptiness: a
    /// truncating or deduplicating parser is the same defect one step on.
    #[cfg(target_os = "windows")]
    #[test]
    fn windows_required_layers_round_trip_is_not_silently_dropped() {
        let _regkey_guard = NONO_TEST_REGKEY_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        use winreg::enums::{HKEY_CURRENT_USER, KEY_ALL_ACCESS, KEY_WOW64_64KEY};
        use winreg::RegKey;

        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let (sub, _disp) = hkcu
            .create_subkey_with_flags(
                r"SOFTWARE\nono-test\required_layers_test\RequiredLayers",
                KEY_ALL_ACCESS | KEY_WOW64_64KEY,
            )
            .unwrap();
        sub.set_value("1", &"WfpEgressFilters".to_string()).unwrap();
        sub.set_value("2", &"AppContainerProfile".to_string())
            .unwrap();
        drop(sub);

        let policy_key = hkcu
            .open_subkey_with_flags(
                r"SOFTWARE\nono-test\required_layers_test",
                KEY_ALL_ACCESS | KEY_WOW64_64KEY,
            )
            .unwrap();

        let policy = super::windows_reader::parse_policy(&policy_key).unwrap();

        let mut got = policy.required_layers.required.clone();
        got.sort();
        assert_eq!(
            got,
            vec![
                "AppContainerProfile".to_string(),
                "WfpEgressFilters".to_string()
            ],
            "CR-03: the parser must not discard a configured fleet control. \
             `RequiredLayers` held 2 layer(s); the parsed policy holds {:?}. An empty vec \
             here means every downstream consumer receives an empty tighten set no matter \
             what the administrator configured.",
            policy.required_layers.required
        );

        // Cleanup.
        hkcu.delete_subkey_all(r"SOFTWARE\nono-test\required_layers_test")
            .unwrap();
        let _ = hkcu.delete_subkey(r"SOFTWARE\nono-test");
    }

    // ── Phase 118 D-04: `require_receipts` — EGRESS (abort) lifecycle ─────────

    /// State 1: `RequireReceipts` value ABSENT → `require_receipts` defaults
    /// to `false` (not fleet-required) and the read succeeds.
    #[cfg(target_os = "windows")]
    #[test]
    fn windows_require_receipts_absent_defaults_to_false() {
        let _regkey_guard = NONO_TEST_REGKEY_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        use winreg::enums::{HKEY_CURRENT_USER, KEY_ALL_ACCESS, KEY_WOW64_64KEY};
        use winreg::RegKey;

        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        // Create the policy key with an unrelated value only — no
        // `RequireReceipts` value at all.
        let (key, _disp) = hkcu
            .create_subkey_with_flags(
                r"SOFTWARE\nono-test\require_receipts_absent_test",
                KEY_ALL_ACCESS | KEY_WOW64_64KEY,
            )
            .unwrap();
        key.set_value("InstalledByMsi", &"1".to_string()).unwrap();
        drop(key);

        let policy_key = hkcu
            .open_subkey_with_flags(
                r"SOFTWARE\nono-test\require_receipts_absent_test",
                KEY_ALL_ACCESS | KEY_WOW64_64KEY,
            )
            .unwrap();

        let policy = super::windows_reader::parse_policy(&policy_key).unwrap();
        assert!(
            !policy.require_receipts,
            "absent RequireReceipts must default to false (not fleet-required); \
             policy: {policy:?}"
        );

        // Cleanup.
        hkcu.delete_subkey_all(r"SOFTWARE\nono-test\require_receipts_absent_test")
            .unwrap();
        let _ = hkcu.delete_subkey(r"SOFTWARE\nono-test");
    }

    /// State 2: `RequireReceipts` value PRESENT and VALID (`REG_DWORD` 1) →
    /// `require_receipts` is `true`, and the value round-trips through
    /// `parse_policy` without error.
    #[cfg(target_os = "windows")]
    #[test]
    fn windows_require_receipts_present_valid_dword_is_true() {
        let _regkey_guard = NONO_TEST_REGKEY_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        use winreg::enums::{HKEY_CURRENT_USER, KEY_ALL_ACCESS, KEY_WOW64_64KEY};
        use winreg::RegKey;

        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let (key, _disp) = hkcu
            .create_subkey_with_flags(
                r"SOFTWARE\nono-test\require_receipts_valid_test",
                KEY_ALL_ACCESS | KEY_WOW64_64KEY,
            )
            .unwrap();
        key.set_value("RequireReceipts", &1u32).unwrap();
        drop(key);

        let policy_key = hkcu
            .open_subkey_with_flags(
                r"SOFTWARE\nono-test\require_receipts_valid_test",
                KEY_ALL_ACCESS | KEY_WOW64_64KEY,
            )
            .unwrap();

        let policy = super::windows_reader::parse_policy(&policy_key).unwrap();
        assert!(
            policy.require_receipts,
            "RequireReceipts=1 (REG_DWORD) must parse to true; policy: {policy:?}"
        );

        // Cleanup.
        hkcu.delete_subkey_all(r"SOFTWARE\nono-test\require_receipts_valid_test")
            .unwrap();
        let _ = hkcu.delete_subkey(r"SOFTWARE\nono-test");
    }

    /// State 2b (converse of the above, same perturbation class): a valid
    /// `REG_DWORD` value of `0` parses to `false` — confirms the reader
    /// distinguishes the value, not just presence-vs-absence.
    #[cfg(target_os = "windows")]
    #[test]
    fn windows_require_receipts_present_valid_dword_zero_is_false() {
        let _regkey_guard = NONO_TEST_REGKEY_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        use winreg::enums::{HKEY_CURRENT_USER, KEY_ALL_ACCESS, KEY_WOW64_64KEY};
        use winreg::RegKey;

        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let (key, _disp) = hkcu
            .create_subkey_with_flags(
                r"SOFTWARE\nono-test\require_receipts_zero_test",
                KEY_ALL_ACCESS | KEY_WOW64_64KEY,
            )
            .unwrap();
        key.set_value("RequireReceipts", &0u32).unwrap();
        drop(key);

        let policy_key = hkcu
            .open_subkey_with_flags(
                r"SOFTWARE\nono-test\require_receipts_zero_test",
                KEY_ALL_ACCESS | KEY_WOW64_64KEY,
            )
            .unwrap();

        let policy = super::windows_reader::parse_policy(&policy_key).unwrap();
        assert!(
            !policy.require_receipts,
            "RequireReceipts=0 (REG_DWORD) must parse to false; policy: {policy:?}"
        );

        // Cleanup.
        hkcu.delete_subkey_all(r"SOFTWARE\nono-test\require_receipts_zero_test")
            .unwrap();
        let _ = hkcu.delete_subkey(r"SOFTWARE\nono-test");
    }

    /// State 3: `RequireReceipts` value PRESENT but MALFORMED (wrong
    /// `REG_*` type — a `REG_SZ` instead of `REG_DWORD`) → `parse_policy`
    /// returns `Err`, matching the EGRESS abort-on-malformed lifecycle
    /// (D-07), NOT `required_layers`'s degrade-to-default template. This is
    /// the test that would fail if `read_require_receipts` were rewritten to
    /// swallow the error the way `read_required_layers` does — the
    /// perturbation this whole field exists to guard against (D-04).
    #[cfg(target_os = "windows")]
    #[test]
    fn windows_require_receipts_malformed_type_aborts_with_policy_load_failed() {
        let _regkey_guard = NONO_TEST_REGKEY_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        use winreg::enums::{HKEY_CURRENT_USER, KEY_ALL_ACCESS, KEY_WOW64_64KEY};
        use winreg::RegKey;

        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let (key, _disp) = hkcu
            .create_subkey_with_flags(
                r"SOFTWARE\nono-test\require_receipts_malformed_test",
                KEY_ALL_ACCESS | KEY_WOW64_64KEY,
            )
            .unwrap();
        // Wrong type: REG_SZ instead of REG_DWORD.
        key.set_value("RequireReceipts", &"not-a-dword".to_string())
            .unwrap();
        drop(key);

        let policy_key = hkcu
            .open_subkey_with_flags(
                r"SOFTWARE\nono-test\require_receipts_malformed_test",
                KEY_ALL_ACCESS | KEY_WOW64_64KEY,
            )
            .unwrap();

        let result = super::windows_reader::parse_policy(&policy_key);
        assert!(
            result.is_err(),
            "malformed RequireReceipts (wrong REG type) must abort parse_policy \
             with Err, never fall through to a default; got: {result:?}"
        );
        let reason = result.unwrap_err();
        assert!(
            reason.contains("RequireReceipts"),
            "error reason must name RequireReceipts; got: {reason}"
        );

        // Cleanup.
        hkcu.delete_subkey_all(r"SOFTWARE\nono-test\require_receipts_malformed_test")
            .unwrap();
        let _ = hkcu.delete_subkey(r"SOFTWARE\nono-test");
    }

    /// The abort surfaces all the way through
    /// [`read_machine_egress_policy_impl`] (not just `parse_policy`) as
    /// `NonoError::PolicyLoadFailed`, matching every egress list field's
    /// existing contract — confirms the `?`-propagation wiring in
    /// `parse_policy`, not just the inner reader function.
    #[cfg(target_os = "windows")]
    #[test]
    fn windows_require_receipts_malformed_type_is_policy_load_failed_end_to_end() {
        let _regkey_guard = NONO_TEST_REGKEY_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        use winreg::enums::{HKEY_CURRENT_USER, KEY_ALL_ACCESS, KEY_WOW64_64KEY};
        use winreg::RegKey;

        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let (key, _disp) = hkcu
            .create_subkey_with_flags(
                r"SOFTWARE\nono-test\require_receipts_e2e_malformed_test",
                KEY_ALL_ACCESS | KEY_WOW64_64KEY,
            )
            .unwrap();
        key.set_value("RequireReceipts", &"still-not-a-dword".to_string())
            .unwrap();
        drop(key);

        let policy_key = hkcu
            .open_subkey_with_flags(
                r"SOFTWARE\nono-test\require_receipts_e2e_malformed_test",
                KEY_ALL_ACCESS | KEY_WOW64_64KEY,
            )
            .unwrap();

        // parse_policy's `String` error, wrapped exactly the way
        // read_machine_egress_policy_impl does at its own call site.
        let result: crate::Result<MachineEgressPolicy> =
            super::windows_reader::parse_policy(&policy_key)
                .map_err(|reason| NonoError::PolicyLoadFailed { reason });
        let err = result.expect_err("malformed RequireReceipts must abort end-to-end");
        assert!(
            matches!(err, NonoError::PolicyLoadFailed { .. }),
            "must be PolicyLoadFailed, matching the egress abort contract; got: {err:?}"
        );

        // Cleanup.
        hkcu.delete_subkey_all(r"SOFTWARE\nono-test\require_receipts_e2e_malformed_test")
            .unwrap();
        let _ = hkcu.delete_subkey(r"SOFTWARE\nono-test");
    }
}
