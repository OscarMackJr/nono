//! Per-session enforcement receipt vocabulary (RCPT-01/RCPT-02/RCPT-03).
//!
//! This module is a policy-free record shape: it defines what a receipt
//! *looks like*, never what a receipt *requires*, when it must be emitted,
//! or how a violation should be rendered — that policy lives entirely in
//! `crates/nono-cli` (D-12, ADR-86). Everything here is inert data.
//!
//! # D-19: the supervisor attests, the confined process never does
//!
//! No field on this type may ever be populated from a claim made by the
//! process being confined — the supervisor attests, the confined process
//! never does. Every [`EnforcementReceipt`] is built by the binary that
//! itself performed the `CREATE_SUSPENDED` gate (`nono.exe`,
//! `nono-agentd.exe`, or `nono-shell-broker.exe`), from data the supervisor
//! itself observed. This is 117's D-19 invariant, unchanged, carried into
//! the record this phase produces from that same attestation pass.
//!
//! # D-20: this type describes the launch, not the session's course
//!
//! No mid-session field exists on [`EnforcementReceipt`] or will be added.
//! The claim is startup-only (117's D-20, carried forward): the receipt is
//! written once, at the D-21 attestation gate, before `ResumeThread`
//! (D-03), and it never claims anything about what happens to the child
//! after that point. Continuous or periodic re-attestation is explicitly
//! out of scope for this phase (see `118-CONTEXT.md`'s `<deferred>`
//! section).
//!
//! # D-18: Windows-only
//!
//! This type compiles on every target (no `#[cfg]` gate on the declarations
//! in this file, mirroring [`crate::attestation::LayerAttestationStatus`]'s
//! own platform-neutral-declaration precedent, 117-D-11) but is only ever
//! *populated* on Windows — on non-Windows hosts nothing in this crate or
//! its consumers constructs an [`EnforcementReceipt`]. Linux Landlock and
//! macOS Seatbelt have no layer registry to attest; their non-coverage is a
//! named boundary already handed to Phase 119 (117 D-12), and receipts
//! inherit that same boundary rather than inventing a second one.
//!
//! # ADR-86 boundary argument (D-12)
//!
//! `proj/ADR-86-library-boundary-convergence.md` records the fork's standing
//! precedent for moving code core-ward: **Cluster A** ("audit logic
//! relocated core-ward" — `AuditRecorder`, ledger append/verify,
//! merkle/inclusion-proof, and attestation sign/verify moved into
//! `crates/nono/src/audit.rs`) versus **Cluster B** ("diagnostic UX stayed
//! CLI-side" — `DiagnosticFormatter` and all rendering logic stayed in
//! `crates/nono-cli`, with only structured, policy-free facts/codes moving
//! into core). D-12 applies that same split here, explicitly:
//!
//! - [`LayerId`] and [`crate::attestation::LayerAttestationStatus`] are
//!   **Cluster-A-shaped**: identity/status vocabulary, policy-free, and
//!   core-eligible for the same reason the audit ledger's append/verify
//!   machinery was — every producer binary needs the identical type to
//!   build a receipt against, and only an exhaustive enum makes "every
//!   layer is covered" a compile-time property (D-01's census-completeness
//!   requirement).
//! - `ArmExpectancy`, `EntryPath`, `ProbeKind`, `REGISTRY_ENTRIES`, and every
//!   enforcing call site are **Cluster-B-shaped**: policy (per-arm
//!   expectancy, contracted outcome, the decision of what a missing layer
//!   *should do*) and stay exactly where they are today, in
//!   `crates/nono-cli/src/exec_strategy_windows/layer_registry.rs`. This
//!   module never imports from that file and never will — the dependency
//!   arrow points one way, from the policy layer down to this vocabulary,
//!   never back.
//!
//! This module doc IS the D-12 deliverable: a written argument, not an
//! assumption.

use crate::attestation::LayerAttestationStatus;
use serde::{Deserialize, Serialize};

/// Identity of every layer the Windows backend composes into the deny-by-
/// composition confinement model, plus the deliberate structural-absence
/// row (`MinifilterAbsence`, ADR-65/D-33).
///
/// Promoted verbatim from `crates/nono-cli/src/exec_strategy_windows/layer_registry.rs`
/// (D-12) — same 14 variant names, same declaration order as the CLI-side
/// registry's own `LayerId` and `ALL` const. The CLI's `layer_registry.rs`
/// remains the single source of truth for *policy* (which arms expect which
/// layers); this enum is only the *identity* vocabulary, moved here so it
/// is reachable from every producer binary (`nono.exe`, `nono-agentd.exe`,
/// `nono-shell-broker.exe`) without requiring `nono-cli` as a dependency —
/// see the ADR-86 boundary argument above.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LayerId {
    /// WRITE_RESTRICTED token + per-session synthetic restricting SID.
    RestrictedToken,
    /// NO_WRITE_UP (± NO_READ_UP/NO_EXECUTE_UP) mandatory-label ACE on
    /// every compiled filesystem-policy path.
    MandatoryIntegrityLabel,
    /// Per-run AppContainer profile + derived package SID applied to the
    /// confined child's token at spawn time.
    AppContainerProfile,
    /// DACL grant of the synthetic per-session SID on writable filesystem
    /// grants — the `WriteRestricted`-arm double-check companion to
    /// `RestrictedToken`.
    DaclSessionSidGrant,
    /// DACL grant of the per-run AppContainer package SID on writable
    /// filesystem grants.
    DaclPackageSidGrant,
    /// DACL grant of `FILE_TRAVERSE` to the package SID on user-owned
    /// ancestors of the confined cwd.
    DaclAncestorTraverse,
    /// DACL grant of `FILE_READ_ATTRIBUTES` to the package SID on
    /// user-owned ancestors of the resolved binary / workspace chains.
    DaclAncestorReadAttrs,
    /// Session/package-SID-scoped WFP `ALE_USER_ID` allow-filter egress
    /// enforcement, installed via the elevated `nono-wfp-service`.
    WfpEgressFilters,
    /// Program-path-scoped `netsh advfirewall` block-rule egress
    /// enforcement — the legacy/fallback network backend, distinct from
    /// WFP.
    FirewallRulesEgress,
    /// The deliberate structural-absence row: no production minifilter
    /// exists in this tree (ADR-65/D-21). Per-file read policy within one
    /// directory is explicitly not claimed.
    MinifilterAbsence,
    /// Job Object assignment (kill-group + `--timeout` enforcement) on the
    /// suspended child, with a deny-DACL on the job object itself.
    JobObjectContainment,
    /// Authenticode signature comparison between `nono.exe` and the
    /// sibling `nono-shell-broker.exe` before spawning the broker.
    BrokerAuthenticodeTrustGate,
    /// Pre-spawn static coverage check: does the compiled filesystem
    /// policy already cover the program, cwd, and every resolved
    /// interpreter path the wrapper will spawn.
    InterpreterCoverageGate,
    /// Agent key exchange confirmed by the enforcing component (spec
    /// v0.4.3 section 3). `Confirmed` only when a valid per-session agent
    /// key was minted; `NotApplicable` for non-agent sessions.
    AgentKeyInjection,
}

impl LayerId {
    /// Every [`LayerId`] variant, in declaration order — mirrors
    /// `layer_registry.rs::ALL`'s membership and order byte-for-byte
    /// (D-12's promotion requirement). Platform-neutral (no `#[cfg]`) so
    /// drift tests and every receipt producer can iterate it on any host.
    pub const ALL: &'static [LayerId] = &[
        LayerId::RestrictedToken,
        LayerId::MandatoryIntegrityLabel,
        LayerId::AppContainerProfile,
        LayerId::DaclSessionSidGrant,
        LayerId::DaclPackageSidGrant,
        LayerId::DaclAncestorTraverse,
        LayerId::DaclAncestorReadAttrs,
        LayerId::WfpEgressFilters,
        LayerId::FirewallRulesEgress,
        LayerId::MinifilterAbsence,
        LayerId::JobObjectContainment,
        LayerId::BrokerAuthenticodeTrustGate,
        LayerId::InterpreterCoverageGate,
        LayerId::AgentKeyInjection,
    ];
}

/// Axis 2 of the D-08 expectancy matrix (RESEARCH §B): which *binary*
/// handled the spawn. Core-promoted mirror of the CLI-side
/// `pub(crate) enum EntryPath`
/// (`crates/nono-cli/src/exec_strategy_windows/layer_registry.rs`), same 3
/// variant names/order — promoted so [`EnforcementReceipt::entry_path`] can
/// be a content-free, round-trippable enum instead of a `&'static str`
/// (operator decision, 118-01 corrective). This module never imports the
/// CLI's own `EntryPath` type; the CLI unifies with this one in a later
/// plan (118-03).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EntryPath {
    /// `nono.exe` spawning directly — covers direct `nono run`, the
    /// PTY/no-PTY broker arms' own spawn of `nono-shell-broker.exe`, and the
    /// per-tool-call hook path.
    DirectCli,
    /// `nono-shell-broker.exe` spawning the real confined grandchild inside
    /// its own, separate `CREATE_SUSPENDED` window.
    Broker,
    /// `nono-agentd.exe`'s daemon-side launch path, structurally independent
    /// of `exec_strategy_windows/`.
    Daemon,
}

/// Axis 1 of the D-08 expectancy matrix: which token-construction strategy
/// `select_windows_token_arm` chose for this launch. Core-promoted mirror of
/// the CLI-side `pub(crate) enum WindowsTokenArm`
/// (`crates/nono-cli/src/exec_strategy_windows/launch.rs`), same 5 variant
/// names/order — promoted so [`EnforcementReceipt::token_arm`] can be a
/// content-free, round-trippable enum instead of `Option<&'static str>`
/// (operator decision, 118-01 corrective). `None` (not a `TokenArm` variant)
/// still represents "no token arm applies to this entry path"
/// (`EntryPath::Broker` / `EntryPath::Daemon` bypass the cascade entirely).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TokenArm {
    /// Caller's identity (`CreateProcessW` with a null token) — the
    /// detached-launch path or final fallback.
    Null,
    /// WRITE_RESTRICTED token + per-session restricting SID — the existing
    /// non-PTY supervised path.
    WriteRestricted,
    /// Low-IL primary token — the legacy Direct-path fallback and the only
    /// direct runtime exercise of `create_low_integrity_primary_token`.
    LowIlPrimary,
    /// Spawn `nono-shell-broker.exe` (Medium IL) as the caller's identity;
    /// the broker self-degrades to Low IL and spawns the actual PTY-bound
    /// shell child.
    BrokerLaunch,
    /// Non-PTY supervised launch via `nono-shell-broker.exe`, using
    /// anonymous-pipe stdio instead of ConPTY pipes.
    BrokerLaunchNoPty,
}

/// One row of a receipt's per-layer census: which [`LayerId`] this row
/// names, and the [`LayerAttestationStatus`] the supervisor observed for it
/// at the D-03 write point.
///
/// D-01: a receipt's `layers` field carries one [`LayerReceiptRow`] per
/// [`LayerId::ALL`] entry, on every confined session — a full census, never
/// a filtered subset and never downgrade-only. `status` carries
/// [`LayerAttestationStatus`] verbatim (D-13: all four states are a FLOOR,
/// not a cap) rather than collapsing it to a coarser vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayerReceiptRow {
    /// Which layer this row reports on.
    pub id: LayerId,
    /// The observed state of that layer at receipt-write time.
    pub status: LayerAttestationStatus,
}

/// The terminal, two-value outcome of a confined session's launch (D-02).
///
/// Deliberately two unit variants, not a `Refused { layer: LayerId }`
/// variant carrying detail — which layer refused (if any) is discoverable
/// from the receipt's `layers` census rows, and duplicating that detail
/// into this enum would create a second, potentially-inconsistent source
/// of truth for the same fact (T-118-04, accepted-and-documented in this
/// plan's threat register).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionOutcome {
    /// The session's confined child was resumed (`ResumeThread`) — the
    /// attestation gate did not abort the launch. A `Ran` outcome does not
    /// imply every layer was `Confirmed`; the per-row census may still show
    /// `Unconfirmed` or `EstablishedNotIndependentlyObservable` rows (D-16).
    Ran,
    /// The attestation gate aborted the launch before `ResumeThread` — the
    /// suspended child was terminated instead. This is still the
    /// highest-value record there is (D-02): it names the state of all
    /// fourteen layers, including the one that caused the refusal, via the
    /// accompanying `layers` census.
    Refused,
}

/// Current on-disk schema version for every receipt producer
/// (`nono.exe`, `nono-agentd.exe`, `nono-shell-broker.exe`). Schema 2 adds
/// the fourteenth census layer, [`LayerId::AgentKeyInjection`].
pub const RECEIPT_SCHEMA_VERSION: u16 = 2;

/// A single, policy-free enforcement receipt — the full census of every
/// registry row's observed state at the moment one confined session's
/// launch was decided, plus the terminal outcome of that decision.
///
/// Every future producer (`nono.exe`, `nono-agentd.exe`,
/// `nono-shell-broker.exe`) builds against this one type (D-12) — there is
/// no second, binary-specific receipt shape. Fields are deliberately
/// content-free (D-05/D-14): no path, no argument, no payload content, and
/// no field type capable of smuggling one in by accident. The one named
/// exception is `session_id`, an opaque per-session identifier that is
/// never path-derived, not even salted (D-05) — see
/// `crates/nono-cli/tests/receipt_content_free_scan.rs` for the
/// mechanically-enforced allowlist this shape must satisfy.
///
/// **`entry_path`/`token_arm` are enums, not strings (operator decision,
/// 118-01 corrective):** [`EntryPath`] and [`TokenArm`] are promoted the
/// same way [`LayerId`] already is — content-free by construction (no
/// runtime path or content is representable by an enum variant), and their
/// derived `Serialize`/`Deserialize` impls have no `'static` lifetime bound,
/// so a full round-trip through an owned, runtime-allocated buffer (e.g.
/// `serde_json::from_str` over a `String` read from disk) works today. This
/// is exactly the operation Plan 118-09 (`nono receipt verify`/`show`/`list`,
/// D-10) needs to read receipts back off disk, and it is also what makes
/// rendering compile-time exhaustive: a new entry path or token arm cannot
/// silently go unrendered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnforcementReceipt {
    /// On-disk schema version, for forward-compatible parsing by
    /// `nono receipt verify` and any future consumer.
    pub schema_version: u16,
    /// Opaque per-session identifier (D-05) — generated per session, never
    /// derived from a path, argument, or any other content-shaped value.
    /// The one field permitted to be an owned `String` rather than
    /// `&'static str`, since it is not statically known at compile time.
    pub session_id: String,
    /// The confined child's process id (D-05) — a bare integer, not a
    /// content-shaped value. `0` occurs only on a `Refused` receipt for a
    /// session that never spawned (D-07: pid = 0 is expressible; no
    /// `CREATE_SUSPENDED` is required to obtain a pid).
    pub pid: u32,
    /// Which binary/entry point produced this receipt. Same identity vocab
    /// as the CLI-side `EntryPath` (`DirectCli` / `Broker` / `Daemon`), now a
    /// core [`EntryPath`] value rather than a `Debug`-formatted string — see
    /// the struct doc's "operator decision" note. The caller (the supervisor
    /// binary) constructs this from its own observed control flow — never
    /// from process-controlled input (T-118-03, accepted-and-documented).
    pub entry_path: EntryPath,
    /// Which token-construction arm applied to this entry path, if any
    /// (`None` for `EntryPath::Broker` and `EntryPath::Daemon`, which bypass
    /// `select_windows_token_arm` entirely). Same decoupling rationale as
    /// `entry_path`.
    pub token_arm: Option<TokenArm>,
    /// The terminal ran/refused outcome of this session's launch (D-02).
    pub outcome: SessionOutcome,
    /// The full per-layer census — one [`LayerReceiptRow`] per
    /// [`LayerId::ALL`] entry, on every confined session (D-01). Never a
    /// filtered subset.
    pub layers: Vec<LayerReceiptRow>,
}

/// On-disk schema version of [`AgentSessionRecord`] (v0.4.3 section 7).
pub const AGENT_RECORD_SCHEMA_VERSION: u16 = 1;

/// On-disk schema version of [`SessionEndRecord`] (v0.4.3 section 7).
pub const END_RECORD_SCHEMA_VERSION: u16 = 1;

/// Error returned by [`KeyId::parse`] for any input that is not a lowercase
/// canonical 8-4-4-4-12 UUID string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyIdError;

impl std::fmt::Display for KeyIdError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("key id must be a lowercase canonical 8-4-4-4-12 UUID string")
    }
}

impl std::error::Error for KeyIdError {}

/// Identifier of a minted agent key (REQ-END-23). Carries the 128 UUID bits
/// only; never any key material. Serializes exclusively as a lowercase
/// canonical 8-4-4-4-12 JSON string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyId(pub [u8; 16]);

impl KeyId {
    /// Strictly parses a lowercase canonical 8-4-4-4-12 UUID. Uppercase,
    /// braces, `urn:uuid:` prefixes, the 32-hex simple form and any other
    /// shape are rejected.
    pub fn parse(s: &str) -> std::result::Result<KeyId, KeyIdError> {
        let bytes = s.as_bytes();
        if bytes.len() != 36 {
            return Err(KeyIdError);
        }
        let mut out = [0u8; 16];
        let mut nibbles = 0usize;
        for (idx, b) in bytes.iter().enumerate() {
            if matches!(idx, 8 | 13 | 18 | 23) {
                if *b != b'-' {
                    return Err(KeyIdError);
                }
                continue;
            }
            let v = match b {
                b'0'..=b'9' => b - b'0',
                b'a'..=b'f' => b - b'a' + 10,
                _ => return Err(KeyIdError),
            };
            let byte_idx = nibbles / 2;
            if nibbles & 1 == 0 {
                out[byte_idx] = v << 4;
            } else {
                out[byte_idx] |= v;
            }
            nibbles += 1;
        }
        if nibbles != 32 {
            return Err(KeyIdError);
        }
        Ok(KeyId(out))
    }
}

impl std::fmt::Display for KeyId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (i, b) in self.0.iter().enumerate() {
            if matches!(i, 4 | 6 | 8 | 10) {
                f.write_str("-")?;
            }
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}

impl Serialize for KeyId {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for KeyId {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        struct KeyIdVisitor;
        impl serde::de::Visitor<'_> for KeyIdVisitor {
            type Value = KeyId;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a lowercase canonical 8-4-4-4-12 UUID string")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> std::result::Result<KeyId, E> {
                KeyId::parse(v).map_err(E::custom)
            }
        }
        deserializer.deserialize_str(KeyIdVisitor)
    }
}

/// Identity of the agent a session key is minted for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentId {
    /// The Liam agent.
    Liam,
}

impl AgentId {
    /// Every variant, in declaration order.
    pub const ALL: &'static [Self] = &[Self::Liam];

    /// The kebab-case wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Liam => "liam",
        }
    }

    /// Exact, case-sensitive parse of the wire string.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|v| v.as_str() == s)
    }
}

/// Declared purpose of an agent session (vocabulary.yaml purposes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PurposeId {
    /// Loan servicing.
    Servicing,
    /// Loan origination.
    Origination,
    /// Collections.
    Collections,
    /// Analytics.
    Analytics,
    /// Marketing.
    Marketing,
    /// Compliance review.
    ComplianceReview,
    /// Internal support.
    InternalSupport,
}

impl PurposeId {
    /// Every variant, in spec order.
    pub const ALL: &'static [Self] = &[
        Self::Servicing,
        Self::Origination,
        Self::Collections,
        Self::Analytics,
        Self::Marketing,
        Self::ComplianceReview,
        Self::InternalSupport,
    ];

    /// The kebab-case wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Servicing => "servicing",
            Self::Origination => "origination",
            Self::Collections => "collections",
            Self::Analytics => "analytics",
            Self::Marketing => "marketing",
            Self::ComplianceReview => "compliance-review",
            Self::InternalSupport => "internal-support",
        }
    }

    /// Exact, case-sensitive parse of the wire string.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|v| v.as_str() == s)
    }
}

/// A service an agent key may be injected on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ServiceId {
    /// The gateway service.
    Gateway,
    /// The hometown service.
    Hometown,
    /// The olive service.
    Olive,
}

impl ServiceId {
    /// Every variant, in declaration order.
    pub const ALL: &'static [Self] = &[Self::Gateway, Self::Hometown, Self::Olive];

    /// The kebab-case wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Gateway => "gateway",
            Self::Hometown => "hometown",
            Self::Olive => "olive",
        }
    }

    /// Exact, case-sensitive parse of the wire string.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|v| v.as_str() == s)
    }

    /// The single deterministic local route path for this service (C3).
    pub const fn route_path(self) -> &'static str {
        match self {
            Self::Gateway => "/svc/gateway",
            Self::Hometown => "/svc/hometown",
            Self::Olive => "/svc/olive",
        }
    }
}

/// Supervisor-written record of an agent session (v0.4.3 section 7).
/// Content-free: no key material, no on-behalf-of, no hostnames.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentSessionRecord {
    /// On-disk schema version.
    pub schema_version: u16,
    /// Opaque per-session identifier, matching the enforcement receipt.
    pub session_id: String,
    /// The agent this session was minted for.
    pub agent_id: AgentId,
    /// The declared purpose of the session.
    pub purpose: PurposeId,
    /// Identifier of the minted key (never the key itself).
    pub key_id: KeyId,
    /// Key expiry as seconds since the Unix epoch.
    pub key_expires_at_unix: u64,
    /// Services the key is injected on.
    pub injected_on: Vec<ServiceId>,
    /// Whether the key was minted with direct gateway access.
    pub direct_gateway: bool,
    /// Version of the profile the session ran under.
    pub profile_version: u32,
    /// Local proxy port the child was pointed at.
    pub proxy_port: u16,
    /// Time the record was written, seconds since the Unix epoch.
    pub written_at_unix: u64,
}

/// Supervisor-written record of an agent session ending (v0.4.3 section 7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionEndRecord {
    /// On-disk schema version.
    pub schema_version: u16,
    /// Opaque per-session identifier, matching the enforcement receipt.
    pub session_id: String,
    /// Identifier of the key that was revoked (or attempted).
    pub key_id: KeyId,
    /// Whether revocation succeeded.
    pub key_revoked: bool,
    /// Time the session ended, seconds since the Unix epoch.
    pub ended_at_unix: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_KEY: &str = "0190a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b";

    #[test]
    fn key_id_round_trips_through_serde() {
        let k = KeyId::parse(SAMPLE_KEY).expect("canonical parses");
        let json = serde_json::to_string(&k).expect("serializes");
        assert_eq!(json, format!("\"{SAMPLE_KEY}\""));
        let back: KeyId = serde_json::from_str(&json).expect("deserializes");
        assert_eq!(back, k);
    }

    #[test]
    fn key_id_rejects_every_non_canonical_form() {
        // Perturbation: swapping this parser for a permissive one (e.g. the
        // uuid crate) would flip the uppercase / braces / urn cases to Ok.
        let bad = [
            "0190A1B2-C3D4-7E5F-8A9B-0C1D2E3F4A5B",
            "{0190a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b}",
            "urn:uuid:0190a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b",
            "0190a1b2c3d47e5f8a9b0c1d2e3f4a5b",
            "0190a1b2c-3d4-7e5f-8a9b-0c1d2e3f4a5b",
            "0190a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5",
            "0190a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5bc",
            "0190a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5g",
            "",
        ];
        for s in bad {
            assert!(KeyId::parse(s).is_err(), "must reject {s:?}");
        }
    }

    #[test]
    fn key_id_rejects_uppercase() {
        assert!(KeyId::parse("0190A1B2-c3d4-7e5f-8a9b-0c1d2e3f4a5b").is_err());
    }

    #[test]
    fn key_id_rejects_braces() {
        assert!(KeyId::parse("{0190a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b}").is_err());
    }

    #[test]
    fn key_id_rejects_urn_prefix() {
        assert!(KeyId::parse("urn:uuid:0190a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b").is_err());
    }

    #[test]
    fn key_id_rejects_simple_32_hex_form() {
        assert!(KeyId::parse("0190a1b2c3d47e5f8a9b0c1d2e3f4a5b").is_err());
    }

    #[test]
    fn key_id_rejects_misplaced_hyphens_and_wrong_lengths() {
        assert!(KeyId::parse("0190a1b2c-3d4-7e5f-8a9b-0c1d2e3f4a5b").is_err());
        assert!(KeyId::parse("0190a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5").is_err());
        assert!(KeyId::parse("0190a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5bc").is_err());
        assert!(KeyId::parse("").is_err());
    }

    #[test]
    fn key_id_rejects_non_hex_letter() {
        assert!(KeyId::parse("0190a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5g").is_err());
    }

    #[test]
    fn key_id_rejects_non_string_json() {
        assert!(serde_json::from_str::<KeyId>("1234").is_err());
        assert!(serde_json::from_str::<KeyId>("null").is_err());
        assert!(serde_json::from_str::<KeyId>("\"0190A1B2-c3d4-7e5f-8a9b-0c1d2e3f4a5b\"").is_err());
    }

    #[test]
    fn key_id_parse_display_round_trips_for_pseudo_random_ids() {
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
        for _ in 0..2000 {
            let mut bytes = [0u8; 16];
            for b in bytes.iter_mut() {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                *b = (x & 0xff) as u8;
            }
            let k = KeyId(bytes);
            assert_eq!(KeyId::parse(&k.to_string()), Ok(k));
        }
    }

    #[test]
    fn purpose_id_vocabulary_and_parse() {
        assert_eq!(PurposeId::ALL.len(), 7);
        assert_eq!(PurposeId::ALL[0], PurposeId::Servicing);
        assert_eq!(PurposeId::ALL[6], PurposeId::InternalSupport);
        assert_eq!(
            serde_json::to_string(&PurposeId::ComplianceReview).expect("ser"),
            "\"compliance-review\""
        );
        assert_eq!(
            serde_json::to_string(&PurposeId::InternalSupport).expect("ser"),
            "\"internal-support\""
        );
        assert_eq!(PurposeId::parse("servicing"), Some(PurposeId::Servicing));
        assert_eq!(PurposeId::parse("Servicing"), None);
        assert_eq!(PurposeId::parse(""), None);
        for p in PurposeId::ALL {
            assert_eq!(PurposeId::parse(p.as_str()), Some(*p));
        }
    }

    #[test]
    fn service_id_route_path_is_single_deterministic_source() {
        assert_eq!(ServiceId::ALL.len(), 3);
        assert_eq!(ServiceId::Gateway.route_path(), "/svc/gateway");
        assert_eq!(ServiceId::Hometown.route_path(), "/svc/hometown");
        assert_eq!(ServiceId::Olive.route_path(), "/svc/olive");
        for s in ServiceId::ALL {
            assert_eq!(s.route_path(), format!("/svc/{}", s.as_str()));
            assert!(s.route_path().starts_with("/svc/"));
            assert!(!s.route_path().chars().any(|c| c.is_uppercase() || c == '-'));
            assert_eq!(ServiceId::parse(s.as_str()), Some(*s));
        }
        assert_eq!(ServiceId::parse("Gateway"), None);
    }

    #[test]
    fn agent_id_parse() {
        assert_eq!(AgentId::parse("liam"), Some(AgentId::Liam));
        assert_eq!(AgentId::parse("other"), None);
        assert_eq!(AgentId::Liam.as_str(), "liam");
    }

    #[test]
    fn agent_record_round_trips_and_rejects_unknown_fields() {
        let rec = AgentSessionRecord {
            schema_version: AGENT_RECORD_SCHEMA_VERSION,
            session_id: "20261022-000000-1".to_string(),
            agent_id: AgentId::Liam,
            purpose: PurposeId::Servicing,
            key_id: KeyId::parse(SAMPLE_KEY).expect("parses"),
            key_expires_at_unix: 1_800_000_000,
            injected_on: vec![ServiceId::Gateway, ServiceId::Olive],
            direct_gateway: false,
            profile_version: 1,
            proxy_port: 8080,
            written_at_unix: 1_799_999_000,
        };
        let json = serde_json::to_string(&rec).expect("ser");
        assert!(json.contains("\"injected_on\":[\"gateway\",\"olive\"]"));
        let back: AgentSessionRecord = serde_json::from_str(&json).expect("de");
        assert_eq!(back, rec);
        let mut v: serde_json::Value = serde_json::from_str(&json).expect("value");
        v["on_behalf_of"] = serde_json::Value::String("x".into());
        assert!(serde_json::from_value::<AgentSessionRecord>(v).is_err());
    }

    #[test]
    fn agent_record_end_record_round_trips_and_rejects_unknown_fields() {
        let rec = SessionEndRecord {
            schema_version: END_RECORD_SCHEMA_VERSION,
            session_id: "s".to_string(),
            key_id: KeyId::parse(SAMPLE_KEY).expect("parses"),
            key_revoked: true,
            ended_at_unix: 5,
        };
        let json = serde_json::to_string(&rec).expect("ser");
        let back: SessionEndRecord = serde_json::from_str(&json).expect("de");
        assert_eq!(back, rec);
        let mut v: serde_json::Value = serde_json::from_str(&json).expect("value");
        v["extra"] = serde_json::Value::Bool(true);
        assert!(serde_json::from_value::<SessionEndRecord>(v).is_err());
    }

    #[test]
    fn layer_id_all_has_fourteen_entries_in_declaration_order() {
        assert_eq!(LayerId::ALL.len(), 14);
        assert_eq!(LayerId::ALL[0], LayerId::RestrictedToken);
        assert_eq!(LayerId::ALL[12], LayerId::InterpreterCoverageGate);
        assert_eq!(LayerId::ALL[13], LayerId::AgentKeyInjection);
    }

    #[test]
    fn enforcement_receipt_serializes_a_full_fourteen_row_census() {
        let receipt = EnforcementReceipt {
            schema_version: RECEIPT_SCHEMA_VERSION,
            session_id: "20260816-000000-1".to_string(),
            pid: 4242,
            entry_path: EntryPath::DirectCli,
            token_arm: Some(TokenArm::WriteRestricted),
            outcome: SessionOutcome::Ran,
            layers: LayerId::ALL
                .iter()
                .map(|id| LayerReceiptRow {
                    id: *id,
                    status: LayerAttestationStatus::Confirmed,
                })
                .collect(),
        };
        let json = serde_json::to_string(&receipt).expect("receipt must serialize");
        assert!(json.contains(&format!("\"schema_version\":{RECEIPT_SCHEMA_VERSION}")));
        assert!(json.contains("\"session_id\":\"20260816-000000-1\""));
        assert_eq!(receipt.layers.len(), 14);
    }

    #[test]
    fn layer_receipt_row_round_trips_through_json() {
        // Unlike `EnforcementReceipt`, `LayerReceiptRow` has no `&'static
        // str` fields, so a full serialize-then-deserialize round-trip is
        // possible and exercised here.
        let row = LayerReceiptRow {
            id: LayerId::WfpEgressFilters,
            status: LayerAttestationStatus::EstablishedNotIndependentlyObservable,
        };
        let json = serde_json::to_string(&row).expect("row must serialize");
        let round_tripped: LayerReceiptRow =
            serde_json::from_str(&json).expect("row must deserialize");
        assert_eq!(row, round_tripped);
    }

    #[test]
    fn session_outcome_refused_round_trips() {
        let json = serde_json::to_string(&SessionOutcome::Refused).expect("must serialize");
        let round_tripped: SessionOutcome = serde_json::from_str(&json).expect("must deserialize");
        assert_eq!(round_tripped, SessionOutcome::Refused);
    }

    /// Proves the exact operation the pre-enum `&'static str` typing made
    /// structurally impossible (see `EnforcementReceipt`'s doc comment): a
    /// full serialize-then-deserialize round-trip through an OWNED, purely
    /// local `String` buffer (never a `'static` literal), for both a `Ran`
    /// receipt with `token_arm: Some(..)` and a `Refused` receipt with
    /// `token_arm: None`.
    #[test]
    fn enforcement_receipt_round_trips_through_an_owned_buffer() {
        let ran_receipt = EnforcementReceipt {
            schema_version: RECEIPT_SCHEMA_VERSION,
            session_id: "20260816-000001-2".to_string(),
            pid: 4343,
            entry_path: EntryPath::DirectCli,
            token_arm: Some(TokenArm::BrokerLaunchNoPty),
            outcome: SessionOutcome::Ran,
            layers: LayerId::ALL
                .iter()
                .map(|id| LayerReceiptRow {
                    id: *id,
                    status: LayerAttestationStatus::Confirmed,
                })
                .collect(),
        };
        // `owned_buffer` is a runtime-allocated `String`, never a `'static`
        // literal — this is exactly the shape a disk-read receipt file
        // would take (`std::fs::read_to_string`).
        let owned_buffer: String =
            serde_json::to_string(&ran_receipt).expect("ran receipt must serialize");
        let round_tripped: EnforcementReceipt = serde_json::from_str(&owned_buffer)
            .expect("ran receipt must deserialize from owned String");
        assert_eq!(ran_receipt, round_tripped);

        let refused_receipt = EnforcementReceipt {
            schema_version: RECEIPT_SCHEMA_VERSION,
            session_id: "20260816-000002-3".to_string(),
            pid: 4444,
            entry_path: EntryPath::Broker,
            token_arm: None,
            outcome: SessionOutcome::Refused,
            layers: LayerId::ALL
                .iter()
                .map(|id| LayerReceiptRow {
                    id: *id,
                    status: LayerAttestationStatus::Unconfirmed,
                })
                .collect(),
        };
        let owned_buffer: String =
            serde_json::to_string(&refused_receipt).expect("refused receipt must serialize");
        let round_tripped: EnforcementReceipt = serde_json::from_str(&owned_buffer)
            .expect("refused receipt must deserialize from owned String");
        assert_eq!(refused_receipt, round_tripped);
    }
}
