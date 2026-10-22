//! Phase 117 Plan 08 (CINT-02): the CLI-side attestation *decision* module —
//! `attest_and_decide()`, the single function every gate-insertion site
//! (Plans 09/10/11) calls with a suspended child's process handle and gets
//! back one [`AttestationDecision`] (proceed / proceed-downgraded / abort).
//!
//! # D-02: policy lives here, not in `crates/nono`
//!
//! `crates/nono/src/attestation.rs` (Plan 05) is a policy-free vocabulary
//! plus raw OS probes. This module owns the POLICY half: which layers are
//! required on which arm (read from Plan 01's [`layer_registry`]), what a
//! missing layer means (D-25's per-row [`layer_registry::ContractOutcome`]),
//! and how D-26's machine-policy/CLI-flag tighten-only union is applied.
//! `crates/nono` stays policy-free (ADR-86).
//!
//! # Open Question 1 (RESEARCH), resolved here
//!
//! `LayerId::WfpEgressFilters` uses
//! [`layer_registry::ProbeKind::ConfirmedByEnforcingComponentReport`]: a
//! report *from* the enforcing component (the elevated `nono-wfp-service`,
//! over its pre-spawn IPC protocol) — classified `Confirmed` when that
//! report already succeeded, `Unconfirmed` otherwise. This is a distinct
//! sub-case from an independent post-hoc kernel query
//! (`LiveTokenOrJobQuery`) — never silently promoted to the same meaning,
//! and never re-probed by this function itself (see
//! [`AttestationInput::wfp_preconfirmed`]).
//!
//! # Blocker-1 closure (registry declaration → dispatch → broker consumption)
//!
//! `LayerId::AppContainerProfile`'s `(EntryPath::Broker, None)` /
//! `(EntryPath::Daemon, None)` expectancy (Plan 01) is genuinely attested,
//! just never through THIS function — `attest_and_decide` is never called
//! with `EntryPath::Broker` (see [`AttestationInput::entry_path`]'s doc
//! comment) because `nono-shell-broker` is a separate binary that cannot
//! import this module. [`required_layers_for_broker`] (Task 2) is the one
//! code path through which a `(EntryPath::Broker, ...)` row's expectancy
//! reaches a decision: it derives the [`BROKER_REQUIRED_LAYERS_ENV_VAR`]
//! wire-contract value nono-cli sets when spawning the broker, and Plan 11's
//! own local probe-then-decide (inside `nono-shell-broker`, using the same
//! `crates/nono` primitives) reads it.
//!
//! # Deviations from the plan's literal text (documented per the executor's
//! deviation protocol; see `117-08-SUMMARY.md` for the full writeup)
//!
//! 1. **No live `read_machine_egress_policy()` call in this module.**
//!    [`AttestationInput::machine_required_layers`] takes the
//!    already-resolved `required_layers.required` slice from whichever
//!    single machine-policy read the caller's own entry path already
//!    performs (the daemon's Phase 83 D-04 "SOLE read" startup snapshot,
//!    `agent_daemon/mod.rs:353`; the direct-CLI path's own single startup
//!    read, `main.rs:189`). Calling `nono::machine_policy::read_machine_egress_policy()`
//!    fresh on every `attest_and_decide` invocation would violate the
//!    documented SOLE-read invariant (re-reading `HKLM` on every daemon
//!    tenant launch, not once at daemon startup) and would add a live
//!    Win32-registry read to the D-24 latency-sensitive per-tool-call hook
//!    path (D-23). This module still performs the D-26 tighten-only union
//!    and the fail-closed unrecognized-name rejection the
//!    `RequiredLayersPolicy` doc comment (`machine_policy.rs`) assigns to
//!    Plan 08 — it just sources the machine-policy half of that union from
//!    caller-supplied data instead of re-reading HKLM itself.
//! 2. **`EstablishedNotIndependentlyObservable` does not escalate a row's
//!    own `Abort` outcome unless the layer is explicitly D-26-tightened.**
//!    A literal reading of "a row whose status is not `Confirmed` and whose
//!    outcome is `Abort` → `Abort`" would abort **every** ordinary Windows
//!    launch that expects any `ProbeKind::ConfiguredOnly` row with
//!    `outcome: Abort` (`DaclSessionSidGrant`, `DaclPackageSidGrant`,
//!    `DaclAncestorTraverse`, `DaclAncestorReadAttrs`, `FirewallRulesEgress`,
//!    `BrokerAuthenticodeTrustGate`) — `ConfiguredOnly` rows classify to
//!    `EstablishedNotIndependentlyObservable` *unconditionally* (there is no
//!    live re-observation, by design), so under the literal reading they
//!    could never reach `Confirmed` and would always trip their own `Abort`
//!    default. That is not a per-row edge case; `DaclSessionSidGrant` alone
//!    is expected on every `WriteRestricted`-arm launch, nono-cli's default
//!    supervised path. Per `ProbeKind::ConfiguredOnly`'s own documented
//!    rationale (`layer_registry.rs`: "the apply-time `Result` already
//!    happened before this function runs — if construction had failed, the
//!    caller would have aborted before ever reaching this attestation
//!    call"), reaching this function at all with such a row means its real
//!    enforcement gate already succeeded fail-closed. This module therefore
//!    downgrades (never aborts) an `EstablishedNotIndependentlyObservable`
//!    row's own default `Abort` outcome, honoring D-18's "still downgrades
//!    the claim" — but a D-26-tightened requirement on that same layer still
//!    aborts (an explicit "must be Confirmed" requirement can never be
//!    satisfied by a layer that can only ever reach
//!    `EstablishedNotIndependentlyObservable`, so tightening it is
//!    fail-closed by design, not a no-op). See
//!    `decide_from_entries`/`ContractOutcome::Abort`'s match arm.
//!
//! # D-19 reminder
//!
//! This module never calls `OpenProcess` and never accepts a claim from the
//! confined process itself — every probe dispatched here takes the
//! caller-owned [`nono::attestation::ProcessHandle`] threaded through
//! [`AttestationInput::child_process`] (D-21's suspended-child handle).

use super::launch::WindowsTokenArm;
use super::layer_registry;
use nono::attestation::{
    probe_app_container_sid, probe_in_job, probe_restricted_sids, JobHandle,
    LayerAttestationStatus, ProcessHandle,
};
use nono::NonoError;
use std::collections::HashSet;

/// The wire contract nono-cli uses to tell `nono-shell-broker.exe` which
/// layers it must itself confirm active before resuming its own suspended
/// grandchild (Blocker-1's resolution, Task 2).
///
/// Value shape: a comma-separated list of `LayerId` `Debug`-format names
/// (e.g. `"AppContainerProfile"`), naming exactly the registry rows whose
/// `(EntryPath::Broker, ...)` expectancy is `expected: true` AND whose
/// `outcome` is `ContractOutcome::Abort` — see [`required_layers_for_broker`].
/// The broker (Plan 11) has no access to [`layer_registry`] itself; it reads
/// this env var and treats every named layer as must-be-`Confirmed`-or-
/// terminate. Layers not named in the list are the broker's own business to
/// leave unattested (D-02: the broker never invents its own policy, it only
/// enforces what nono-cli tells it).
pub(crate) const BROKER_REQUIRED_LAYERS_ENV_VAR: &str = "NONO_BROKER_REQUIRED_LAYERS";

/// D-27 sibling channel (Phase 118 Plan 06): names the `(EntryPath::Broker,
/// ...)` rows that are NOT this broker spawn's responsibility — either no
/// Broker expectancy cell at all for this arm, or a Broker-expected row
/// whose `outcome` is not `ContractOutcome::Abort` (`MinifilterAbsence`,
/// D-21). The broker's own 14-row receipt census (Plan 06) classifies every
/// name on this channel `NotApplicable`, so it can report a full census
/// without inventing its own copy of registry expectancy. Value shape
/// matches [`BROKER_REQUIRED_LAYERS_ENV_VAR`]: a comma-separated list of
/// `LayerId` `Debug`-format names. See [`required_not_applicable_for_broker`].
pub(crate) const BROKER_NOT_APPLICABLE_LAYERS_ENV_VAR: &str = "NONO_BROKER_NOT_APPLICABLE_LAYERS";

/// D-27/T-117-21: layer-specific detail (which layer, why) belongs on the
/// operator's channel and the audit event, never on a channel the confined
/// process can read (D-28) — enforced by Plan 09's rendering, not this type.
/// This enum itself carries the full detail; callers are responsible for
/// routing it correctly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AttestationDecision {
    /// Every expected row for this (entry_path, token_arm) either
    /// classified `Confirmed` or is a `ProbeKind::ConfiguredOnly` row the
    /// caller reported as applied (CR-09: that is the expected baseline for
    /// such a row, not a degradation). The session's confinement claim
    /// holds.
    Proceed,
    /// At least one expected row did not classify `Confirmed`, but its
    /// contracted outcome (or its status being
    /// `EstablishedNotIndependentlyObservable` on a non-tightened `Abort`
    /// row — see the module doc's Deviation 2) permits proceeding with a
    /// visibly downgraded claim (D-14/D-25).
    ProceedDowngraded {
        downgraded: Vec<layer_registry::LayerId>,
    },
    /// A required layer could not be confirmed and its contract (or a
    /// D-26-tightened requirement) demands abort. D-22: the caller
    /// `TerminateProcess`es the suspended child, unwinds guards in Drop
    /// order, and surfaces a typed `NonoError` naming `layer`.
    Abort {
        layer: layer_registry::LayerId,
        status: LayerAttestationStatus,
    },
}

/// Input to [`attest_and_decide`]. Constructed by the gate-insertion sites
/// Plans 09/10/11 add (`launch.rs` direct spawn, `agent_daemon/launch.rs`).
#[derive(Debug)]
pub(crate) struct AttestationInput<'a> {
    /// D-21: the real suspended child's process handle, opened by the
    /// caller. This module never opens its own handle (D-19).
    pub child_process: ProcessHandle,
    /// Phase 117 review CR-02: the supervisor's OWN containment Job Object
    /// handle (`ProcessContainment::job`), so `LayerId::JobObjectContainment`
    /// asks "is the child in THIS job" rather than the vacuous "is it in ANY
    /// job". A null handle is rejected fail-closed inside
    /// [`nono::attestation::probe_in_job`], never silently downgraded to the
    /// ANY-job query.
    pub containment_job: JobHandle,
    /// Which binary is spawning the process being attested.
    ///
    /// **This function is never called with `EntryPath::Broker`.** Rows
    /// expected only at that entry path (`AppContainerProfile`) are
    /// attested entirely inside `nono-shell-broker` (Plan 11), reached only
    /// through [`required_layers_for_broker`], not through this function —
    /// `nono-shell-broker` is a separate binary that cannot call into this
    /// crate's attestation module. Every real call this plan's own callers
    /// make (Plans 09/10) uses `EntryPath::DirectCli` or `EntryPath::Daemon`.
    pub entry_path: layer_registry::EntryPath,
    /// The `WindowsTokenArm` selected for this launch, or `None` for entry
    /// paths that bypass `select_windows_token_arm` entirely
    /// (`EntryPath::Daemon`; `EntryPath::Broker`, never passed here).
    pub token_arm: Option<WindowsTokenArm>,
    /// The already-computed WFP pre-spawn IPC readiness result (Open
    /// Question 1's resolution) — this function does not re-derive it, only
    /// reads it for `LayerId::WfpEgressFilters`'s
    /// `ProbeKind::ConfirmedByEnforcingComponentReport` classification.
    pub wfp_preconfirmed: bool,
    /// The enforcing component's confirmation that a valid per-session agent
    /// key was minted (spec v0.4.3 section 4.4 checks passed) for
    /// `LayerId::AgentKeyInjection`. Its OWN evidence channel: never
    /// `wfp_preconfirmed` (WR-08). Fail-secure default is `false`.
    pub agent_key_confirmed: bool,
    /// Phase 117 review CR-09: which layers the caller actually applied for
    /// THIS launch. `ProbeKind::ConfiguredOnly` rows used to classify
    /// `EstablishedNotIndependentlyObservable` unconditionally — a free pass
    /// that (a) made `AttestationDecision::Proceed` unreachable on every
    /// production path, so the D-27 downgrade banner fired on every session
    /// forever, and (b) reported layers as "established" on paths where no
    /// apply ever happened. Defaults are fail-secure: an unreported layer is
    /// `NotApplied`, which on an `expected: true` row classifies
    /// `Unconfirmed`.
    pub applied: layer_registry::AppliedLayers,
    /// Phase 117 review WR-01: the synthetic per-session restricting SID
    /// this launch built its `WRITE_RESTRICTED` token with
    /// (`config.session_sid`), so `LayerId::RestrictedToken` can check that
    /// THAT SID is among the child token's restricting SIDs rather than
    /// accepting any non-empty list. A token restricted by some other SID is
    /// not the token this session's confinement claim describes.
    ///
    /// `None` means "no session SID for this launch" — the row is only
    /// expected on the `WriteRestricted` arm, which by construction has one,
    /// so `None` there is a fail-closed `Unconfirmed`.
    pub expected_session_sid: Option<&'a str>,
    /// CLI-flag-required layer names (`LayerId` `Debug`-format strings).
    /// D-26: unions with `machine_required_layers`, tighten-only.
    pub required_layers_override: &'a [String],
    /// The machine policy's `required_layers.required` slice (D-26),
    /// already resolved by the caller from its own single
    /// `read_machine_egress_policy()` read — see the module doc's
    /// Deviation 1 for why this module does not read `HKLM` itself.
    pub machine_required_layers: &'a [String],
}

/// D-08 expectancy-cell match: does `input_arm` name the same
/// `WindowsTokenArm` variant `row_arm` names, comparing by `Debug`-format
/// string per `layer_registry`'s decoupling convention (no direct
/// `WindowsTokenArm` import into `layer_registry.rs`). `None == None` (both
/// bypass `select_windows_token_arm`); any other combination where one side
/// is `None` and the other `Some` is a non-match.
fn token_arm_matches(input_arm: Option<WindowsTokenArm>, row_arm: Option<&'static str>) -> bool {
    match (input_arm, row_arm) {
        (None, None) => true,
        (Some(arm), Some(name)) => format!("{arm:?}") == name,
        _ => false,
    }
}

/// D-18 classification helper: whether a probe's successful `Ok(value)`
/// represents a positive confirmation (`true` / `Some(..)` / non-empty
/// `Vec`) or an authoritative negative (`false` / `None` / empty `Vec`).
/// Pure — no OS calls — so the same rule is unit-testable independent of any
/// real `ProcessHandle`.
trait ProbePositivity {
    fn is_positive_confirmation(&self) -> bool;
}

impl ProbePositivity for bool {
    fn is_positive_confirmation(&self) -> bool {
        *self
    }
}

impl<T> ProbePositivity for Option<T> {
    fn is_positive_confirmation(&self) -> bool {
        self.is_some()
    }
}

impl<T> ProbePositivity for Vec<T> {
    fn is_positive_confirmation(&self) -> bool {
        !self.is_empty()
    }
}

/// D-18 classification of a single `LiveTokenOrJobQuery` probe result:
/// `Ok` + positive confirmation → `Confirmed`; `Ok` + authoritative negative
/// → `Unconfirmed`; `Err` (the OS call itself failed) → `Unconfirmed` — both
/// `Ok`-negative and `Err` land on the same output state (the distinction
/// matters for *why* the row is unconfirmed, not for the decision, per
/// D-18's four states not splitting further).
fn classify_probe_outcome<T: ProbePositivity>(result: nono::Result<T>) -> LayerAttestationStatus {
    match result {
        Ok(value) if value.is_positive_confirmation() => LayerAttestationStatus::Confirmed,
        Ok(_) => LayerAttestationStatus::Unconfirmed,
        Err(_) => LayerAttestationStatus::Unconfirmed,
    }
}

/// D-17: dispatch a live `crates/nono` probe keyed by `LayerId`, exhaustive
/// over every `LayerId` variant (no wildcard arm — T-117-06 mirror) so a new
/// variant forces this dispatch to be updated explicitly.
///
/// Only `RestrictedToken`, `MandatoryIntegrityLabel`, `AppContainerProfile`,
/// and `JobObjectContainment` have a live probe today (RESEARCH §C); every
/// other `LayerId` is grouped into the defensive fallback arm below, which
/// is unreachable in practice — `classify_row` only calls this function when
/// `entry.probe == ProbeKind::LiveTokenOrJobQuery`, and none of the other
/// nine IDs' registry rows declare that probe kind (they use `ConfiguredOnly`,
/// `ConfirmedByEnforcingComponentReport`, or `NotApplicable` directly,
/// without ever reaching this function). The fallback exists solely so a
/// future registry/dispatch drift fails secure (`Unconfirmed`) instead of
/// panicking or silently mis-classifying.
fn classify_live_probe(
    id: layer_registry::LayerId,
    input: &AttestationInput,
) -> LayerAttestationStatus {
    use layer_registry::LayerId;

    let process = input.child_process;
    match id {
        // WR-01: presence of *some* restricting SID is not the claim. The
        // claim is that THIS launch's synthetic per-session SID is the
        // restricting SID, which is what makes the WRITE_RESTRICTED
        // double-check mean anything for this session.
        LayerId::RestrictedToken => {
            match (probe_restricted_sids(process), input.expected_session_sid) {
                (Ok(sids), Some(expected)) => {
                    if sids.iter().any(|sid| sid.eq_ignore_ascii_case(expected)) {
                        LayerAttestationStatus::Confirmed
                    } else {
                        LayerAttestationStatus::Unconfirmed
                    }
                }
                // No expected value to compare against, or the probe failed:
                // fail closed.
                (Ok(_), None) | (Err(_), _) => LayerAttestationStatus::Unconfirmed,
            }
        }
        // CR-02: probed against the supervisor's OWN containment job, not
        // the vacuous "in ANY job" query a null handle would ask.
        LayerId::JobObjectContainment => {
            classify_probe_outcome(probe_in_job(process, input.containment_job))
        }
        LayerId::AppContainerProfile => classify_probe_outcome(probe_app_container_sid(process)),
        // Phase 117 review CR-01: `MandatoryIntegrityLabel` no longer
        // dispatches here. It used to call `probe_integrity_level` on the
        // child token — the wrong kernel object for a row that describes an
        // ACE on filesystem paths, and a call that succeeds for every
        // Windows token, so its deny branch was unreachable. The row is now
        // `ProbeKind::ConfiguredOnly` (see `layer_registry.rs`) and never
        // reaches this dispatch; it is grouped into the defensive
        // fail-secure fallback below alongside the other non-live-probed
        // IDs, so a future registry/dispatch drift lands on `Unconfirmed`.
        LayerId::MandatoryIntegrityLabel
        | LayerId::DaclSessionSidGrant
        | LayerId::DaclPackageSidGrant
        | LayerId::DaclAncestorTraverse
        | LayerId::DaclAncestorReadAttrs
        | LayerId::WfpEgressFilters
        | LayerId::FirewallRulesEgress
        | LayerId::MinifilterAbsence
        | LayerId::BrokerAuthenticodeTrustGate
        | LayerId::InterpreterCoverageGate
        | LayerId::AgentKeyInjection => {
            // Defensive fallback (D-19 fail-secure): no live probe is
            // defined for these IDs today; reached only on a
            // registry/dispatch drift.
            LayerAttestationStatus::Unconfirmed
        }
    }
}

/// D-18 classification of one registry row against `input`'s
/// (entry_path, token_arm) configuration. `NotApplicable` when no matching
/// `ArmExpectancy` cell is found OR the matching cell has `expected: false`
/// — both mean "not this function's concern" (a registry row can omit a
/// cell rather than spell out every `expected: false` combination).
///
/// **Blocker-1 verification:** `AppContainerProfile`'s expectancy has no
/// `EntryPath::DirectCli` cell at all (Plan 01), so for any `DirectCli`
/// input this always falls through to the `NotApplicable` early return
/// below without ever reaching the `match entry.probe` dispatch — no probe
/// function is called.
/// Phase 117 review CR-14/NR-02: a row's classification plus whether the
/// layer was only PARTIALLY established.
///
/// `LayerAttestationStatus` (the `crates/nono` vocabulary, deliberately
/// unchanged here — ADR-86 keeps that crate policy-free) has no value between
/// "established, not independently observable" and "unconfirmed". A layer
/// whose apply covered some but not all of its contracted targets is neither:
/// aborting would be wrong (it IS partly in effect), and folding it into the
/// full baseline is the "reported enforcing while partially inert" claim this
/// phase exists to eliminate. This CLI-side flag carries that third fact into
/// [`decide_from_entries`], where it routes to
/// [`AttestationDecision::ProceedDowngraded`] and the D-27 operator channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RowVerdict {
    status: LayerAttestationStatus,
    partially_established: bool,
}

impl RowVerdict {
    fn plain(status: LayerAttestationStatus) -> Self {
        Self {
            status,
            partially_established: false,
        }
    }

    /// Map a caller-reported [`layer_registry::LayerApplication`] onto a
    /// verdict. Shared by the `ConfiguredOnly` and
    /// `ConfirmedByEnforcingComponentReport` arms so the two cannot drift.
    fn from_application(
        application: layer_registry::LayerApplication,
        confirmed_status: LayerAttestationStatus,
    ) -> Self {
        match application {
            layer_registry::LayerApplication::Applied => Self::plain(confirmed_status),
            // CR-14: partially established. Never `Unconfirmed` (that would
            // abort a launch whose layer IS partly in effect), never silently
            // the full baseline.
            layer_registry::LayerApplication::PartiallyApplied => Self {
                status: confirmed_status,
                partially_established: true,
            },
            layer_registry::LayerApplication::NotApplied => {
                Self::plain(LayerAttestationStatus::Unconfirmed)
            }
            layer_registry::LayerApplication::NotApplicable => {
                Self::plain(LayerAttestationStatus::NotApplicable)
            }
        }
    }
}

fn classify_row(
    entry: &layer_registry::LayerRegistryEntry,
    input: &AttestationInput,
) -> RowVerdict {
    let expected = entry
        .expectancy
        .iter()
        .find(|arm| {
            arm.entry_path == input.entry_path && token_arm_matches(input.token_arm, arm.token_arm)
        })
        .map(|arm| arm.expected)
        .unwrap_or(false);

    if !expected {
        return RowVerdict::plain(LayerAttestationStatus::NotApplicable);
    }

    match entry.probe {
        layer_registry::ProbeKind::LiveTokenOrJobQuery => {
            RowVerdict::plain(classify_live_probe(entry.id, input))
        }
        layer_registry::ProbeKind::ConfirmedByEnforcingComponentReport => {
            // CR-04: a row whose enforcing component was not part of this
            // launch's composition at all (the WFP backend was not the one
            // selected) is NOT applicable — it is not degraded, and it must
            // not abort the launch.
            match input.applied.status(entry.id) {
                layer_registry::LayerApplication::NotApplicable => {
                    RowVerdict::plain(LayerAttestationStatus::NotApplicable)
                }
                // Open Question 1's resolution: a report FROM the enforcing
                // component (already fail-closed pre-spawn), never re-probed
                // here — this function never calls any of the four
                // `crates/nono` probe functions for this row.
                //
                // NR-04: `applied` and `wfp_preconfirmed` are now supplied
                // independently by the caller (the real
                // `assert_wfp_activation_installed_filters` /`netsh` results),
                // so "backend selected but enforcement not confirmed" is a
                // representable production state, not a test-only input.
                application => {
                    // WR-08: `wfp_preconfirmed` is a WFP-SPECIFIC fact, and
                    // this arm used to read it for ANY row carrying this
                    // probe kind, keyed on nothing but the probe kind. Today
                    // only `WfpEgressFilters` uses it, so the coupling was
                    // invisible — but the probe kind's own doc invites a
                    // second user ("a report *from* the enforcing component
                    // itself"), and that row would have been confirmed or
                    // denied by evidence about a different mechanism
                    // entirely. That is the same wrong-object defect RF-01
                    // removed from `MandatoryIntegrityLabel`, latent one row
                    // away.
                    //
                    // The evidence is now keyed by `LayerId`. A future row
                    // with this probe kind and no evidence channel fails
                    // CLOSED (`Unconfirmed`) rather than inheriting WFP's
                    // answer — and `exactly_one_row_is_confirmed_by_enforcing_component_report`
                    // makes adding one a build failure, so the fail-closed
                    // branch is a backstop, not the intended path.
                    let component_confirmed = match entry.id {
                        layer_registry::LayerId::WfpEgressFilters => input.wfp_preconfirmed,
                        layer_registry::LayerId::AgentKeyInjection => input.agent_key_confirmed,
                        _ => false,
                    };
                    if component_confirmed {
                        RowVerdict::from_application(application, LayerAttestationStatus::Confirmed)
                    } else {
                        RowVerdict::plain(LayerAttestationStatus::Unconfirmed)
                    }
                }
            }
        }
        layer_registry::ProbeKind::ConfiguredOnly => {
            // CR-09: "the apply-time Result already happened before this
            // function runs" is only true for a layer the caller actually
            // applied. CR-14: and only for a layer whose apply actually took
            // effect — the caller reports coverage, not object existence.
            //
            // `Applied` maps to "established, not independently observable"
            // (never `Confirmed` — there IS no independent observation for
            // these rows by design); `PartiallyApplied` maps to the same
            // status but flags the verdict so the claim is downgraded;
            // `NotApplied` is the negative the whole contract exists to
            // catch.
            RowVerdict::from_application(
                input.applied.status(entry.id),
                LayerAttestationStatus::EstablishedNotIndependentlyObservable,
            )
        }
        layer_registry::ProbeKind::NotApplicable => {
            RowVerdict::plain(LayerAttestationStatus::NotApplicable)
        }
    }
}

/// D-25/D-13/D-14/D-06/D-07/D-26 outcome application, factored out of
/// [`attest_and_decide`] so the policy logic is unit-testable against
/// synthetic registry rows without a live `ProcessHandle` or the
/// Windows-populated registry.
fn decide_from_entries(
    entries: &[layer_registry::LayerRegistryEntry],
    input: &AttestationInput,
    required_names: &HashSet<String>,
) -> AttestationDecision {
    let mut downgraded: Vec<layer_registry::LayerId> = Vec::new();

    for entry in entries {
        let verdict = classify_row(entry, input);
        let status = verdict.status;

        // WR-29 (Phase 117-40): `tightened` is computed BEFORE any
        // status-based short-circuit. It used to be read after, so a row that
        // classified `NotApplicable` hit the `continue` below and the D-26
        // tighten set was never consulted for it at all.
        let layer_name = format!("{:?}", entry.id);
        let tightened = required_names.contains(&layer_name);

        // A genuinely Confirmed, fully-established row satisfies the contract
        // — including a tightened one. Tightening raises the bar for layers
        // that fall short; it can never turn a success into a failure, so this
        // arm deliberately short-circuits regardless of `tightened`.
        if status == LayerAttestationStatus::Confirmed && !verdict.partially_established {
            continue;
        }

        if status == LayerAttestationStatus::NotApplicable {
            // WR-29: this is the fail-open D-37 opened. Before Plan 117-28, an
            // ancestor walk that stopped at the first non-owned directory
            // classified `PartiallyApplied` -> `EstablishedNotIndependentlyObservable`
            // -> reached the tighten check -> aborted when tightened. D-37
            // widened the `NotApplicable` arm, and `NotApplicable` short-circuited
            // here before `tightened` was ever read — so an operator (or an
            // `HKLM\...\RequiredLayers` fleet policy, once RF-13's enforcement
            // wiring lands) who explicitly REQUIRED the layer got a silent
            // Proceed. The SPEC's RF-16 paragraph was false for this case.
            //
            // Latent today only because `apply_startup_attestation_gate`
            // hardcodes empty override/machine lists; it goes live the moment
            // that wiring lands. CLAUDE.md's fail-secure rule is
            // non-negotiable, so this is treated as fail-open regardless of
            // the finding's Warning severity.
            if tightened {
                return AttestationDecision::Abort {
                    layer: entry.id,
                    status,
                };
            }
            continue;
        }

        match &entry.outcome {
            layer_registry::ContractOutcome::Abort => {
                if tightened || status == LayerAttestationStatus::Unconfirmed {
                    return AttestationDecision::Abort {
                        layer: entry.id,
                        status,
                    };
                }
                // status == EstablishedNotIndependentlyObservable, not
                // tightened. CR-09: this is the EXPECTED baseline for a
                // layer the caller reported as FULLY applied — the apply ran
                // and succeeded fail-closed, and no independent
                // re-observation exists by design. It is therefore NOT a
                // downgrade. Before that fix every such row was pushed into
                // `downgraded`, which made `Proceed` unreachable and fired
                // the non-silenceable D-27 banner on every Windows session
                // forever — destroying exactly the signal it exists to
                // carry. A row the caller did NOT apply classifies
                // `Unconfirmed` and aborts on the branch above.
                //
                // CR-14/NR-02: a row the caller applied only PARTIALLY is
                // neither. It proceeds — the layer is genuinely in effect on
                // some of its targets — but the operator-visible claim is
                // downgraded. This is the production path that makes
                // `ProceedDowngraded` (and with it the D-27 banner, the
                // dedup marker and the `LayerAttestationDowngraded` audit
                // event) reachable in a shipped build.
                if verdict.partially_established {
                    downgraded.push(entry.id);
                }
            }
            layer_registry::ContractOutcome::DegradeWithVisibleClaim
            | layer_registry::ContractOutcome::FailOpenDefect { .. } => {
                if tightened {
                    return AttestationDecision::Abort {
                        layer: entry.id,
                        status,
                    };
                }
                // D-14: a deferred FailOpenDefect fix still downgrades the
                // runtime claim — never silently folded into Confirmed just
                // because the fix is deferred.
                downgraded.push(entry.id);
            }
            layer_registry::ContractOutcome::FailOpen { .. } => {
                if tightened {
                    return AttestationDecision::Abort {
                        layer: entry.id,
                        status,
                    };
                }
                // D-06: hardening-only; absence never widens the claim —
                // not added to `downgraded`.
            }
            layer_registry::ContractOutcome::SubstituteEquivalentMechanism { alternate } => {
                // D-07: the equivalence claim is confirmed per session, not
                // asserted once. Look up the alternate's own registry row
                // (within this same `entries` slice, so tests can supply
                // both rows together) and re-classify it.
                let alt_confirmed = entries
                    .iter()
                    .find(|e| e.name == *alternate)
                    .map(|alt_entry| {
                        let alt = classify_row(alt_entry, input);
                        alt.status == LayerAttestationStatus::Confirmed
                            && !alt.partially_established
                    })
                    .unwrap_or(false);
                if alt_confirmed && !tightened {
                    continue;
                }
                // D-07: an unconfirmed substitute (or a D-26-tightened
                // requirement on the primary) falls through to abort — the
                // conservative fail-secure default when neither the primary
                // mechanism nor its named alternate is confirmed.
                return AttestationDecision::Abort {
                    layer: entry.id,
                    status,
                };
            }
        }
    }

    if downgraded.is_empty() {
        AttestationDecision::Proceed
    } else {
        AttestationDecision::ProceedDowngraded { downgraded }
    }
}

/// Phase 118 Plan 03 (RCPT-01/D-01): a full 14-row census of `entries`
/// against `input`, built as a SEPARATE pure pass alongside
/// [`decide_from_entries`] — never inside it (Research Finding 1, Pitfall
/// 4). Every row is pushed unconditionally, every iteration: unlike
/// `decide_from_entries`, this loop contains **no `return` statement**, so a
/// row that would have made the decision function abort on the spot is
/// still recorded here, and every row after it is still probed. This is
/// what makes a `Refused` receipt (D-02) the highest-value record there is —
/// it names the failed layer AND the state of the other twelve.
///
/// Each row's [`RowVerdict`] is computed by calling [`classify_row`] fresh,
/// exactly as `decide_from_entries` does — never reused/cached from a prior
/// pass — so the census reflects a live probe per row, not stale
/// decision-loop state (T-118-08).
pub(crate) fn census_from_entries(
    entries: &[layer_registry::LayerRegistryEntry],
    input: &AttestationInput,
) -> Vec<nono::LayerReceiptRow> {
    let mut census = Vec::with_capacity(entries.len());
    for entry in entries {
        let verdict = classify_row(entry, input);
        census.push(nono::LayerReceiptRow {
            id: entry.id,
            status: verdict.status,
        });
    }
    census
}

/// Phase 118 Plan 03 (D-12 corrective, see `crates/nono/src/receipt.rs`'s
/// struct doc): maps the CLI-local `WindowsTokenArm` (`launch.rs`, untouched
/// by this plan — Plan 118-07 owns unifying it with core) onto the
/// content-free core [`nono::TokenArm`] enum `EnforcementReceipt::token_arm`
/// now carries. Exhaustive match, no wildcard arm, mirroring
/// `assert_all_layer_ids_covered`'s drift-guard style: a future
/// `WindowsTokenArm` variant added without a corresponding arm here fails to
/// compile rather than silently mapping to the wrong core variant.
fn token_arm_to_receipt(arm: WindowsTokenArm) -> nono::TokenArm {
    match arm {
        WindowsTokenArm::Null => nono::TokenArm::Null,
        WindowsTokenArm::WriteRestricted => nono::TokenArm::WriteRestricted,
        WindowsTokenArm::LowIlPrimary => nono::TokenArm::LowIlPrimary,
        WindowsTokenArm::BrokerLaunch => nono::TokenArm::BrokerLaunch,
        WindowsTokenArm::BrokerLaunchNoPty => nono::TokenArm::BrokerLaunchNoPty,
    }
}

/// Phase 118 Plan 03 (RCPT-01): assembles a [`nono::EnforcementReceipt`]
/// from a [`census_from_entries`] result plus the terminal facts of one
/// session's launch. `layer_registry::EntryPath` is `nono::EntryPath`
/// itself (re-exported, Task 1 of this plan) so `entry_path` needs no
/// conversion; `token_arm` is mapped via [`token_arm_to_receipt`].
///
/// Not wired into [`apply_startup_attestation_gate`] by this plan — that
/// wiring, alongside the untouched `decide_from_entries` call, is Plan
/// 118-07's job (after the sink exists in Plan 118-05).
pub(crate) fn build_enforcement_receipt(
    census: Vec<nono::LayerReceiptRow>,
    session_id: String,
    pid: u32,
    entry_path: layer_registry::EntryPath,
    token_arm: Option<WindowsTokenArm>,
    outcome: nono::SessionOutcome,
) -> nono::EnforcementReceipt {
    nono::EnforcementReceipt {
        schema_version: nono::RECEIPT_SCHEMA_VERSION,
        session_id,
        pid,
        entry_path,
        token_arm: token_arm.map(token_arm_to_receipt),
        outcome,
        layers: census,
    }
}

/// The single CLI-side attestation decision function (CINT-02). See the
/// module doc for D-02/Open Question 1/Blocker-1 and the two documented
/// deviations from the plan's literal text.
///
/// # Errors
///
/// Returns `Err(NonoError::LayerAttestationFailed)` when
/// `required_layers_override` or `machine_required_layers` names a string
/// that does not match any `LayerId` `Debug`-format name — fail-closed
/// rejection of an unrecognized required-layer name, per the validation
/// responsibility `RequiredLayersPolicy`'s doc comment
/// (`crates/nono/src/machine_policy.rs`) assigns to this module. Never
/// returns `Err` for any other reason — an unconfirmed or missing layer is
/// represented as `Ok(AttestationDecision::Abort { .. })`, not an `Err`, so
/// callers can uniformly match on the decision without a second error path.
pub(crate) fn attest_and_decide(input: AttestationInput) -> nono::Result<AttestationDecision> {
    let known_names: HashSet<String> = layer_registry::ALL
        .iter()
        .map(|id| format!("{id:?}"))
        .collect();

    let mut required_names: HashSet<String> = HashSet::new();
    for name in input
        .required_layers_override
        .iter()
        .chain(input.machine_required_layers.iter())
    {
        if !known_names.contains(name) {
            return Err(NonoError::LayerAttestationFailed {
                layer: name.clone(),
                reason: "unrecognized required-layer name in machine policy or CLI flag \
                         (fail-closed; must match a LayerId Debug-format name)"
                    .to_string(),
            });
        }
        required_names.insert(name.clone());
    }

    Ok(decide_from_entries(
        layer_registry::all_entries(),
        &input,
        &required_names,
    ))
}

/// Task 2 / Blocker-1 resolution: filters `entries` to the rows expected at
/// `(EntryPath::Broker, expected: true)` with `outcome: ContractOutcome::Abort`,
/// joining their `Debug`-format `LayerId` names with commas — the exact
/// [`BROKER_REQUIRED_LAYERS_ENV_VAR`] wire-contract value. This is the ONLY
/// code path through which a `(EntryPath::Broker, ...)` row's expectancy
/// reaches a decision; [`attest_and_decide`] never dispatches on
/// `EntryPath::Broker` itself (see [`AttestationInput::entry_path`]'s doc
/// comment), so this helper is what makes those rows genuinely attested
/// rather than merely unclaimed. Plan 10 calls this to build the env var
/// value it sets when spawning `nono-shell-broker.exe`; Plan 11 (inside
/// `nono-shell-broker`, a separate binary with no access to
/// [`layer_registry`]) reads the resulting env var and treats every named
/// layer as must-be-`Confirmed`-or-terminate.
///
/// A row expected at `EntryPath::Broker` with a non-`Abort` outcome is
/// deliberately excluded here (Item-1, `layer_registry.rs`'s
/// `broker_expected_rows_are_abort_only` test enforces that no such row
/// exists in the registry today) — that combination would otherwise go
/// completely unattested on the broker arm.
/// # Phase 117 review CR-03.1 — arm scoping
///
/// `spawn_arm` is the `WindowsTokenArm` nono-cli selected for THIS launch
/// (`BrokerLaunch` for the PTY shape, `BrokerLaunchNoPty` for the
/// AppContainer shape). A `(EntryPath::Broker, token_arm: None)` cell means
/// "applies to every broker spawn shape"; a `(EntryPath::Broker,
/// Some(arm))` cell applies only to that shape. Without this, the wire
/// contract demanded `AppContainerProfile` on the PTY shape, where the
/// broker creates no AppContainer at all — an unsatisfiable requirement the
/// broker used to paper over by ignoring it.
/// Phase 118 Plan 06 (D-27): the single place that decides whether a
/// registry row is the broker's own must-be-`Confirmed`-or-terminate
/// responsibility ([`BrokerRole::Required`]) or not the broker's business at
/// all ([`BrokerRole::NotApplicableOnBroker`]) for a given spawn arm.
/// [`required_layers_for_broker`] and [`required_not_applicable_for_broker`]
/// both call this and only this — neither re-derives the classification
/// independently, so the two wire-contract producer functions cannot drift
/// apart from each other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BrokerRole {
    /// Broker-expected (any matching arm cell) AND `ContractOutcome::Abort`
    /// — the broker must itself confirm this row `Confirmed` or terminate
    /// its suspended grandchild.
    Required,
    /// Everything else: no Broker expectancy cell at all for this spawn arm,
    /// OR a Broker expectancy cell whose row is not `ContractOutcome::Abort`
    /// (e.g. `MinifilterAbsence`'s `ContractOutcome::FailOpen` — D-21:
    /// structural absence classifies `NotApplicable`, never `Unconfirmed`,
    /// so it belongs on the not-applicable channel even though it has an
    /// `expected: true` `(Broker, None)` cell).
    NotApplicableOnBroker,
}

fn broker_role(
    entry: &layer_registry::LayerRegistryEntry,
    spawn_arm: WindowsTokenArm,
) -> BrokerRole {
    let broker_expected = entry.expectancy.iter().any(|arm| {
        arm.entry_path == layer_registry::EntryPath::Broker
            && arm.expected
            && match arm.token_arm {
                None => true,
                Some(name) => format!("{spawn_arm:?}") == name,
            }
    });
    if broker_expected && entry.outcome == layer_registry::ContractOutcome::Abort {
        BrokerRole::Required
    } else {
        BrokerRole::NotApplicableOnBroker
    }
}

pub(crate) fn required_layers_for_broker(
    entries: &[layer_registry::LayerRegistryEntry],
    spawn_arm: WindowsTokenArm,
) -> String {
    entries
        .iter()
        .filter(|entry| broker_role(entry, spawn_arm) == BrokerRole::Required)
        .map(|entry| format!("{:?}", entry.id))
        .collect::<Vec<_>>()
        .join(",")
}

/// D-27's sibling producer: the wire-contract channel naming every row
/// [`required_layers_for_broker`] does NOT select, for the SAME
/// `(entries, spawn_arm)` pair — the `(EntryPath::Broker, ...)`
/// `NotApplicable` rows a full 14-row broker census needs, without giving
/// the broker a third, hardcoded copy of registry knowledge (D-27
/// explicitly rejected that shape as a drift-prone duplicate of
/// `layer_registry.rs`). Sent over [`BROKER_NOT_APPLICABLE_LAYERS_ENV_VAR`].
///
/// Returns `LayerId`s directly (not a joined `String`) so callers — and this
/// module's own partition test — can reason about the set without
/// re-parsing a comma-joined value; the env-var call site joins it.
pub(crate) fn required_not_applicable_for_broker(
    entries: &[layer_registry::LayerRegistryEntry],
    spawn_arm: WindowsTokenArm,
) -> Vec<layer_registry::LayerId> {
    entries
        .iter()
        .filter(|entry| broker_role(entry, spawn_arm) == BrokerRole::NotApplicableOnBroker)
        .map(|entry| entry.id)
        .collect()
}

// ── Tests ─────────────────────────────────────────────────────────────────

#[cfg(test)]
fn dummy_process() -> ProcessHandle {
    std::ptr::null_mut()
}

/// CR-02: the synthetic-registry policy tests never exercise a live probe
/// (their rows are `ConfiguredOnly`/`ConfirmedByEnforcingComponentReport`),
/// so a null job handle is correct here — and if a future edit accidentally
/// routes one of them through `probe_in_job`, the null handle now fails
/// CLOSED (`Unconfirmed`) rather than silently confirming.
#[cfg(test)]
fn dummy_job() -> JobHandle {
    std::ptr::null_mut()
}

#[cfg(test)]
mod tests {
    use super::*;
    use layer_registry::{
        ArmExpectancy, ContractOutcome, EntryPath, LayerId, LayerRegistryEntry, ProbeKind,
    };

    // ---- classify_probe_outcome (pure, platform-neutral D-18 classification) ----

    #[test]
    fn positive_bool_confirms() {
        let result: nono::Result<bool> = Ok(true);
        assert_eq!(
            classify_probe_outcome(result),
            LayerAttestationStatus::Confirmed
        );
    }

    #[test]
    fn negative_bool_is_unconfirmed() {
        let result: nono::Result<bool> = Ok(false);
        assert_eq!(
            classify_probe_outcome(result),
            LayerAttestationStatus::Unconfirmed
        );
    }

    #[test]
    fn err_is_unconfirmed() {
        let result: nono::Result<bool> = Err(NonoError::LayerAttestationFailed {
            layer: "Test".to_string(),
            reason: "synthetic".to_string(),
        });
        assert_eq!(
            classify_probe_outcome(result),
            LayerAttestationStatus::Unconfirmed
        );
    }

    #[test]
    fn positive_option_confirms() {
        let result: nono::Result<Option<String>> = Ok(Some("S-1-15-2-1".to_string()));
        assert_eq!(
            classify_probe_outcome(result),
            LayerAttestationStatus::Confirmed
        );
    }

    #[test]
    fn negative_option_is_unconfirmed() {
        let result: nono::Result<Option<String>> = Ok(None);
        assert_eq!(
            classify_probe_outcome(result),
            LayerAttestationStatus::Unconfirmed
        );
    }

    #[test]
    fn positive_vec_confirms() {
        let result: nono::Result<Vec<String>> = Ok(vec!["S-1-5-12".to_string()]);
        assert_eq!(
            classify_probe_outcome(result),
            LayerAttestationStatus::Confirmed
        );
    }

    #[test]
    fn empty_vec_is_unconfirmed() {
        let result: nono::Result<Vec<String>> = Ok(Vec::new());
        assert_eq!(
            classify_probe_outcome(result),
            LayerAttestationStatus::Unconfirmed
        );
    }

    // ---- token_arm_matches ----

    #[test]
    fn token_arm_matches_none_none() {
        assert!(token_arm_matches(None, None));
    }

    #[test]
    fn token_arm_matches_debug_format() {
        assert!(token_arm_matches(
            Some(WindowsTokenArm::WriteRestricted),
            Some("WriteRestricted")
        ));
    }

    #[test]
    fn token_arm_mismatched_option_shape_is_false() {
        assert!(!token_arm_matches(Some(WindowsTokenArm::Null), None));
        assert!(!token_arm_matches(None, Some("Null")));
    }

    // ---- decide_from_entries policy application (synthetic registry rows) ----

    const NULL_ARM_EXPECTANCY: [ArmExpectancy; 1] = [ArmExpectancy {
        entry_path: EntryPath::DirectCli,
        token_arm: Some("Null"),
        expected: true,
    }];

    fn null_arm_input(applied: layer_registry::AppliedLayers) -> AttestationInput<'static> {
        AttestationInput {
            child_process: dummy_process(),
            containment_job: dummy_job(),
            entry_path: EntryPath::DirectCli,
            token_arm: Some(WindowsTokenArm::Null),
            wfp_preconfirmed: false,
            agent_key_confirmed: false,
            applied,
            expected_session_sid: None,
            required_layers_override: &[],
            machine_required_layers: &[],
        }
    }

    /// Phase 117 review CR-09, half 1: a `ConfiguredOnly` row the caller
    /// REPORTED AS APPLIED is the expected baseline, so the decision is
    /// `Proceed` — not a permanent downgrade.
    ///
    /// Before this fix every `ConfiguredOnly` row was pushed into
    /// `downgraded` unconditionally, so `Proceed` was unreachable on every
    /// production path and the non-silenceable D-27 banner printed on every
    /// Windows session forever.
    #[test]
    fn applied_configured_only_row_proceeds_without_a_downgrade() {
        const ENTRIES: [LayerRegistryEntry; 1] = [LayerRegistryEntry {
            id: LayerId::MandatoryIntegrityLabel,
            name: "synthetic-configured-only-abort",
            call_sites: &[],
            expectancy: &NULL_ARM_EXPECTANCY,
            outcome: ContractOutcome::Abort,
            probe: ProbeKind::ConfiguredOnly,
        }];
        let applied = layer_registry::AppliedLayers {
            mandatory_integrity_label: layer_registry::LayerApplication::Applied,
            ..Default::default()
        };
        let input = null_arm_input(applied);
        assert_eq!(
            decide_from_entries(&ENTRIES, &input, &HashSet::new()),
            AttestationDecision::Proceed
        );
    }

    /// Phase 117 review CR-09, half 2 — THE non-vacuity proof: the SAME row,
    /// on the SAME arm, with the caller reporting it as NOT applied, aborts.
    ///
    /// The pre-fix classifier returned
    /// `EstablishedNotIndependentlyObservable` for this row unconditionally,
    /// so this deny was structurally unreachable no matter what the
    /// supervisor had (or had not) done.
    #[test]
    fn unapplied_configured_only_row_aborts() {
        const ENTRIES: [LayerRegistryEntry; 1] = [LayerRegistryEntry {
            id: LayerId::MandatoryIntegrityLabel,
            name: "synthetic-configured-only-abort",
            call_sites: &[],
            expectancy: &NULL_ARM_EXPECTANCY,
            outcome: ContractOutcome::Abort,
            probe: ProbeKind::ConfiguredOnly,
        }];
        // mandatory_integrity_label: NotApplied (the fail-secure default).
        let input = null_arm_input(layer_registry::AppliedLayers::default());
        assert_eq!(
            decide_from_entries(&ENTRIES, &input, &HashSet::new()),
            AttestationDecision::Abort {
                layer: LayerId::MandatoryIntegrityLabel,
                status: LayerAttestationStatus::Unconfirmed,
            }
        );
    }

    /// Phase 117 review CR-14 / NR-02 — the third outcome, and the ONLY
    /// production source of `AttestationDecision::ProceedDowngraded`.
    ///
    /// After the CR-09 fix, `downgraded` was pushed to from exactly two
    /// arms (`DegradeWithVisibleClaim`, `FailOpenDefect`) that no registry
    /// row uses, and the one `FailOpen` row is deliberately excluded — so
    /// `ProceedDowngraded` was unreachable in a shipped build and the whole
    /// D-27 channel (banner, dedup marker, `LayerAttestationDowngraded`
    /// audit event) was dead code. Iteration 1's defect was "the signal
    /// always fires"; the fix inverted it to "the signal never fires".
    ///
    /// A layer the supervisor established on SOME but not all of its
    /// contracted targets is the honest middle state, and it is reachable
    /// from a real launch: `labels_guard` reports `PartiallyApplied` whenever
    /// a compiled-policy path already carried a mandatory label somebody else
    /// wrote (see `coverage_distinguishes_full_partial_and_zero_ace_launches`).
    #[test]
    fn partially_applied_configured_only_row_proceeds_downgraded() {
        const ENTRIES: [LayerRegistryEntry; 1] = [LayerRegistryEntry {
            id: LayerId::MandatoryIntegrityLabel,
            name: "synthetic-configured-only-abort",
            call_sites: &[],
            expectancy: &NULL_ARM_EXPECTANCY,
            outcome: ContractOutcome::Abort,
            probe: ProbeKind::ConfiguredOnly,
        }];
        let input = null_arm_input(layer_registry::AppliedLayers {
            mandatory_integrity_label: layer_registry::LayerApplication::PartiallyApplied,
            ..Default::default()
        });
        assert_eq!(
            decide_from_entries(&ENTRIES, &input, &HashSet::new()),
            AttestationDecision::ProceedDowngraded {
                downgraded: vec![LayerId::MandatoryIntegrityLabel],
            },
            "a partially established layer must downgrade the visible claim, not silently \
             pass as the full baseline (CR-14) and not abort (the layer IS partly in effect)"
        );

        // Same row, same arm, D-26-tightened: an explicit "must be
        // Confirmed" requirement can never be satisfied by a partially
        // established layer, so tightening still aborts.
        let mut required = HashSet::new();
        required.insert(format!("{:?}", LayerId::MandatoryIntegrityLabel));
        assert_eq!(
            decide_from_entries(&ENTRIES, &input, &required),
            AttestationDecision::Abort {
                layer: LayerId::MandatoryIntegrityLabel,
                status: LayerAttestationStatus::EstablishedNotIndependentlyObservable,
            }
        );
    }

    /// Phase 117 review NR-02, discovery-style companion: the D-27 channel
    /// must be reachable through the REAL registry, not only through a
    /// synthetic row. Scans `all_entries()` for any row that a caller-supplied
    /// `PartiallyApplied` (or a `DegradeWithVisibleClaim`/`FailOpenDefect`
    /// outcome) can route into `downgraded`. Names no `LayerId`.
    #[test]
    fn some_production_row_can_still_produce_a_downgrade() {
        let downgradable = layer_registry::all_entries().iter().any(|e| {
            matches!(
                e.outcome,
                ContractOutcome::DegradeWithVisibleClaim | ContractOutcome::FailOpenDefect { .. }
            ) || (matches!(e.probe, ProbeKind::ConfiguredOnly)
                && e.expectancy.iter().any(|arm| arm.expected))
        });
        assert!(
            downgradable,
            "no registry row can ever reach ProceedDowngraded — the D-27 banner, dedup \
             marker and LayerAttestationDowngraded audit event would be dead code"
        );
    }

    /// Phase 117 review CR-04: a network row whose backend was NOT the one
    /// this launch selected is `NotApplicable` — not applicable, not
    /// degraded, and never a reason to refuse the launch.
    ///
    /// Before this fix `WfpEgressFilters` was `expected: true`
    /// unconditionally at `(DirectCli, BrokerLaunchNoPty)` and derived its
    /// status solely from `wfp_preconfirmed`, so every launch that chose the
    /// `FirewallRules` backend (or requested no network restriction) was
    /// refused with `LayerAttestationFailed { layer: "WfpEgressFilters" }`.
    #[test]
    fn network_row_for_an_unselected_backend_is_not_applicable() {
        const ENTRIES: [LayerRegistryEntry; 1] = [LayerRegistryEntry {
            id: LayerId::WfpEgressFilters,
            name: "synthetic-wfp",
            call_sites: &[],
            expectancy: &NULL_ARM_EXPECTANCY,
            outcome: ContractOutcome::Abort,
            probe: ProbeKind::ConfirmedByEnforcingComponentReport,
        }];
        // wfp_egress_filters: None — a different backend was selected.
        let not_selected = null_arm_input(layer_registry::AppliedLayers::default());
        assert_eq!(
            classify_row(&ENTRIES[0], &not_selected).status,
            LayerAttestationStatus::NotApplicable
        );
        assert_eq!(
            decide_from_entries(&ENTRIES, &not_selected, &HashSet::new()),
            AttestationDecision::Proceed
        );

        // ...but when WFP *was* the selected backend and its pre-spawn IPC
        // report did NOT confirm, the row still aborts.
        let mut selected = null_arm_input(layer_registry::AppliedLayers {
            wfp_egress_filters: Some(false),
            ..Default::default()
        });
        selected.wfp_preconfirmed = false;
        assert_eq!(
            decide_from_entries(&ENTRIES, &selected, &HashSet::new()),
            AttestationDecision::Abort {
                layer: LayerId::WfpEgressFilters,
                status: LayerAttestationStatus::Unconfirmed,
            }
        );
    }

    #[test]
    fn tightened_required_layer_aborts_even_when_default_outcome_is_fail_open() {
        const ENTRIES: [LayerRegistryEntry; 1] = [LayerRegistryEntry {
            id: LayerId::MandatoryIntegrityLabel,
            name: "synthetic-fail-open",
            call_sites: &[],
            expectancy: &NULL_ARM_EXPECTANCY,
            outcome: ContractOutcome::FailOpen {
                justification: "test fixture",
            },
            probe: ProbeKind::ConfiguredOnly,
        }];
        let input = null_arm_input(layer_registry::AppliedLayers {
            mandatory_integrity_label: layer_registry::LayerApplication::Applied,
            ..Default::default()
        });
        let mut required = HashSet::new();
        required.insert(format!("{:?}", LayerId::MandatoryIntegrityLabel));
        assert_eq!(
            decide_from_entries(&ENTRIES, &input, &required),
            AttestationDecision::Abort {
                layer: LayerId::MandatoryIntegrityLabel,
                status: LayerAttestationStatus::EstablishedNotIndependentlyObservable,
            }
        );
    }

    /// WR-29 (Phase 117-40): a D-26-tightened row that classifies
    /// `NotApplicable` must ABORT.
    ///
    /// Before this fix `decide_from_entries` short-circuited on
    /// `NotApplicable` with a bare `continue` BEFORE it ever consulted
    /// `required_names`, so an operator (or an `HKLM\...\RequiredLayers` fleet
    /// policy) that explicitly REQUIRED the layer got a silent `Proceed`.
    /// D-37 widened the `NotApplicable` arm, which is what made this
    /// reachable: the same walk previously classified `PartiallyApplied` and
    /// did reach the tighten check.
    #[test]
    fn tightened_not_applicable_row_aborts() {
        const ENTRIES: [LayerRegistryEntry; 1] = [LayerRegistryEntry {
            id: LayerId::MandatoryIntegrityLabel,
            name: "synthetic-not-applicable",
            call_sites: &[],
            expectancy: &NULL_ARM_EXPECTANCY,
            outcome: ContractOutcome::FailOpen {
                justification: "test fixture",
            },
            probe: ProbeKind::ConfiguredOnly,
        }];
        let input = null_arm_input(layer_registry::AppliedLayers {
            mandatory_integrity_label: layer_registry::LayerApplication::NotApplicable,
            ..Default::default()
        });

        let mut required = HashSet::new();
        required.insert(format!("{:?}", LayerId::MandatoryIntegrityLabel));
        assert_eq!(
            decide_from_entries(&ENTRIES, &input, &required),
            AttestationDecision::Abort {
                layer: LayerId::MandatoryIntegrityLabel,
                status: LayerAttestationStatus::NotApplicable,
            },
            "WR-29: a tightened requirement on a NotApplicable row must abort — the tighten set \
             must be consulted before the NotApplicable short-circuit"
        );

        // Discriminating sibling: the SAME row, untightened, is completely
        // unaffected. Without this, the assertion above is satisfiable by
        // simply aborting on every NotApplicable row, which would break every
        // launch whose policy does not exercise a given layer.
        let untightened = HashSet::new();
        assert_eq!(
            decide_from_entries(&ENTRIES, &input, &untightened),
            AttestationDecision::Proceed,
            "an UNtightened NotApplicable row must still Proceed, with no downgrade"
        );
    }

    /// WR-29 companion: tightening must never turn a genuine success into a
    /// failure. A tightened row that is fully `Applied` proceeds.
    ///
    /// This pins the arm that a naive restructuring breaks: moving the
    /// `tightened` check ahead of the `Confirmed && !partially_established`
    /// short-circuit makes a tightened, fully-confirmed row fall into the
    /// per-outcome `match`, where `ContractOutcome::Abort`'s `if tightened`
    /// branch would abort it.
    #[test]
    fn tightened_fully_applied_row_still_proceeds() {
        const ENTRIES: [LayerRegistryEntry; 1] = [LayerRegistryEntry {
            id: LayerId::WfpEgressFilters,
            name: "synthetic-abort-outcome",
            call_sites: &[],
            expectancy: &NULL_ARM_EXPECTANCY,
            outcome: ContractOutcome::Abort,
            // Only this probe kind yields a genuine `Confirmed` status;
            // `ConfiguredOnly` yields `EstablishedNotIndependentlyObservable`,
            // which a tightened requirement is DESIGNED to abort (the operator
            // asked for independent observability that does not exist).
            probe: ProbeKind::ConfirmedByEnforcingComponentReport,
        }];
        let mut input = null_arm_input(layer_registry::AppliedLayers {
            wfp_egress_filters: Some(true),
            ..Default::default()
        });
        input.wfp_preconfirmed = true;

        let mut required = HashSet::new();
        required.insert(format!("{:?}", LayerId::WfpEgressFilters));
        assert_eq!(
            decide_from_entries(&ENTRIES, &input, &required),
            AttestationDecision::Proceed,
            "a tightened row that IS fully established must proceed — tightening raises the bar \
             for layers that fall short, it cannot make success into failure"
        );
    }

    #[test]
    fn untightened_fail_open_row_never_downgrades() {
        const ENTRIES: [LayerRegistryEntry; 1] = [LayerRegistryEntry {
            id: LayerId::MandatoryIntegrityLabel,
            name: "synthetic-fail-open",
            call_sites: &[],
            expectancy: &NULL_ARM_EXPECTANCY,
            outcome: ContractOutcome::FailOpen {
                justification: "test fixture",
            },
            probe: ProbeKind::ConfiguredOnly,
        }];
        // D-06: hardening-only, and NOT applied — its absence must still
        // never widen (or downgrade) the claim.
        let input = null_arm_input(layer_registry::AppliedLayers::default());
        assert_eq!(
            decide_from_entries(&ENTRIES, &input, &HashSet::new()),
            AttestationDecision::Proceed
        );
    }

    #[test]
    fn substitute_equivalent_mechanism_falls_through_to_abort_when_alternate_unconfirmed() {
        const ENTRIES: [LayerRegistryEntry; 2] = [
            LayerRegistryEntry {
                id: LayerId::MandatoryIntegrityLabel,
                name: "primary",
                call_sites: &[],
                expectancy: &NULL_ARM_EXPECTANCY,
                outcome: ContractOutcome::SubstituteEquivalentMechanism {
                    alternate: "alternate-mechanism",
                },
                probe: ProbeKind::ConfiguredOnly,
            },
            LayerRegistryEntry {
                id: LayerId::DaclPackageSidGrant,
                name: "alternate-mechanism",
                call_sites: &[],
                expectancy: &NULL_ARM_EXPECTANCY,
                outcome: ContractOutcome::Abort,
                probe: ProbeKind::ConfiguredOnly,
            },
        ];
        // The primary was applied (so it reaches the substitute logic with
        // `Established`), the alternate was not (so it cannot be Confirmed).
        let input = null_arm_input(layer_registry::AppliedLayers {
            mandatory_integrity_label: layer_registry::LayerApplication::Applied,
            ..Default::default()
        });
        assert_eq!(
            decide_from_entries(&ENTRIES, &input, &HashSet::new()),
            AttestationDecision::Abort {
                layer: LayerId::MandatoryIntegrityLabel,
                status: LayerAttestationStatus::EstablishedNotIndependentlyObservable,
            }
        );
    }

    #[test]
    fn substitute_equivalent_mechanism_proceeds_when_alternate_confirmed() {
        // The alternate uses `ConfirmedByEnforcingComponentReport` (driven
        // by `wfp_preconfirmed` once its backend is the selected one) rather
        // than a live-probed LayerId, so the "alternate confirmed" branch is
        // exercised deterministically without depending on real OS probe
        // behavior against `dummy_process()`'s null handle.
        const ENTRIES: [LayerRegistryEntry; 2] = [
            LayerRegistryEntry {
                id: LayerId::MandatoryIntegrityLabel,
                name: "primary",
                call_sites: &[],
                expectancy: &NULL_ARM_EXPECTANCY,
                outcome: ContractOutcome::SubstituteEquivalentMechanism {
                    alternate: "alternate-mechanism",
                },
                probe: ProbeKind::ConfiguredOnly,
            },
            LayerRegistryEntry {
                id: LayerId::WfpEgressFilters,
                name: "alternate-mechanism",
                call_sites: &[],
                expectancy: &NULL_ARM_EXPECTANCY,
                outcome: ContractOutcome::Abort,
                probe: ProbeKind::ConfirmedByEnforcingComponentReport,
            },
        ];
        let mut input = null_arm_input(layer_registry::AppliedLayers {
            mandatory_integrity_label: layer_registry::LayerApplication::Applied,
            wfp_egress_filters: Some(true),
            ..Default::default()
        });
        input.wfp_preconfirmed = true;
        assert_eq!(
            decide_from_entries(&ENTRIES, &input, &HashSet::new()),
            AttestationDecision::Proceed
        );
    }

    // ---- attest_and_decide: fail-closed unrecognized-name validation ----

    #[test]
    fn attest_and_decide_rejects_unrecognized_required_layer_name_from_cli_flag() {
        let overrides = vec!["NotARealLayer".to_string()];
        let input = AttestationInput {
            child_process: dummy_process(),
            containment_job: dummy_job(),
            entry_path: layer_registry::EntryPath::DirectCli,
            token_arm: Some(WindowsTokenArm::Null),
            wfp_preconfirmed: false,
            agent_key_confirmed: false,
            applied: layer_registry::AppliedLayers::default(),
            expected_session_sid: None,
            required_layers_override: &overrides,
            machine_required_layers: &[],
        };
        let result = attest_and_decide(input);
        match result {
            Err(NonoError::LayerAttestationFailed { layer, .. }) => {
                assert_eq!(layer, "NotARealLayer");
            }
            other => panic!("expected Err(LayerAttestationFailed), got {other:?}"),
        }
    }

    #[test]
    fn attest_and_decide_rejects_unrecognized_required_layer_name_from_machine_policy() {
        let machine_required = vec!["AlsoNotReal".to_string()];
        let input = AttestationInput {
            child_process: dummy_process(),
            containment_job: dummy_job(),
            entry_path: layer_registry::EntryPath::DirectCli,
            token_arm: Some(WindowsTokenArm::Null),
            wfp_preconfirmed: false,
            agent_key_confirmed: false,
            applied: layer_registry::AppliedLayers::default(),
            expected_session_sid: None,
            required_layers_override: &[],
            machine_required_layers: &machine_required,
        };
        let result = attest_and_decide(input);
        assert!(matches!(
            result,
            Err(NonoError::LayerAttestationFailed { .. })
        ));
    }

    #[test]
    fn attest_and_decide_accepts_known_layer_names() {
        let overrides = vec![format!("{:?}", LayerId::RestrictedToken)];
        let input = AttestationInput {
            child_process: dummy_process(),
            containment_job: dummy_job(),
            entry_path: layer_registry::EntryPath::DirectCli,
            token_arm: Some(WindowsTokenArm::Null),
            wfp_preconfirmed: false,
            agent_key_confirmed: false,
            applied: layer_registry::AppliedLayers::default(),
            expected_session_sid: None,
            required_layers_override: &overrides,
            machine_required_layers: &[],
        };
        // A known name must not be rejected as unrecognized — the launch
        // may still resolve to Abort (RestrictedToken is tightened and, on
        // a null process handle, unconfirmed), but that is a decision, not
        // a validation Err.
        let result = attest_and_decide(input);
        assert!(result.is_ok());
    }

    // ---- census_from_entries (Phase 118 Plan 03, Task 1) ----

    /// Builds an `AttestationInput` against the REAL `layer_registry::all_entries()`
    /// registry, on the `(DirectCli, WriteRestricted)` arm, with a null
    /// `child_process`/`containment_job` — a setup that makes
    /// `decide_from_entries`'s very FIRST row (`LayerId::RestrictedToken`,
    /// `ProbeKind::LiveTokenOrJobQuery`, `ContractOutcome::Abort`) classify
    /// `Unconfirmed` and abort immediately, since `probe_restricted_sids` on
    /// a null process handle fails closed.
    fn abort_on_first_row_input() -> AttestationInput<'static> {
        AttestationInput {
            child_process: dummy_process(),
            containment_job: dummy_job(),
            entry_path: EntryPath::DirectCli,
            token_arm: Some(WindowsTokenArm::WriteRestricted),
            wfp_preconfirmed: false,
            agent_key_confirmed: false,
            applied: layer_registry::AppliedLayers::default(),
            expected_session_sid: None,
            required_layers_override: &[],
            machine_required_layers: &[],
        }
    }

    /// Test 1 (Task 1 `<behavior>`): `census_from_entries` returns all 13
    /// rows even for an input that makes `decide_from_entries` abort on the
    /// very first row — proving the census does NOT stop at the first
    /// failure the way the decision function does.
    #[test]
    fn census_from_entries_returns_all_14_rows_even_when_the_first_row_would_abort() {
        let input = abort_on_first_row_input();
        let census = census_from_entries(layer_registry::all_entries(), &input);
        assert_eq!(
            census.len(),
            14,
            "census_from_entries must return a full 14-row census regardless of any single \
             row's failure (D-01), even though decide_from_entries aborts on the first row \
             for this exact input"
        );
    }

    /// Test 2 (Task 1 `<behavior>`) — the perturbation proof that census and
    /// decision are a SEPARATE pass, not a refactor of one another
    /// (Pitfall 4): for the IDENTICAL input, `decide_from_entries` still
    /// aborts at the same layer/status while `census_from_entries` still
    /// returns all 13 rows.
    #[test]
    fn decide_from_entries_still_aborts_while_census_from_entries_stays_complete() {
        let input = abort_on_first_row_input();
        let entries = layer_registry::all_entries();

        let decision = decide_from_entries(entries, &input, &HashSet::new());
        assert_eq!(
            decision,
            AttestationDecision::Abort {
                layer: LayerId::RestrictedToken,
                status: LayerAttestationStatus::Unconfirmed,
            },
            "decide_from_entries's pre-existing early-return behavior must be byte-identical \
             after this plan (D-01/Finding 1) — this is not a refactor of the decision function"
        );

        let census = census_from_entries(entries, &input);
        assert_eq!(
            census.len(),
            14,
            "census_from_entries must stay a full 14-row census for the SAME input that made \
             decide_from_entries abort at the first row"
        );
    }

    /// Test 3 (Task 1 `<behavior>`): every row's `status` in the census
    /// matches what `classify_row` independently computes for that row in
    /// isolation — no stale/cached values, a fresh probe per row.
    #[test]
    fn every_census_row_matches_an_independent_classify_row_call() {
        let input = abort_on_first_row_input();
        let entries = layer_registry::all_entries();
        let census = census_from_entries(entries, &input);

        assert_eq!(census.len(), entries.len());
        for (row, entry) in census.iter().zip(entries.iter()) {
            assert_eq!(
                row.id, entry.id,
                "census row order must match the registry's own order"
            );
            let independent = classify_row(entry, &input);
            assert_eq!(
                row.status, independent.status,
                "census row for {:?} must match a freshly, independently computed classify_row \
                 result — not a stale or cached value (T-118-08)",
                entry.id
            );
        }
    }

    /// Census-completeness cross-check against the SAME synthetic single-row
    /// fixtures `decide_from_entries`'s own tests use, so the "no early
    /// return" property is proven on a minimal fixture too, not only the
    /// full production registry.
    #[test]
    fn census_from_entries_never_returns_early_on_a_synthetic_single_row_abort() {
        const ENTRIES: [LayerRegistryEntry; 1] = [LayerRegistryEntry {
            id: LayerId::MandatoryIntegrityLabel,
            name: "synthetic-configured-only-abort",
            call_sites: &[],
            expectancy: &NULL_ARM_EXPECTANCY,
            outcome: ContractOutcome::Abort,
            probe: ProbeKind::ConfiguredOnly,
        }];
        let input = null_arm_input(layer_registry::AppliedLayers::default());
        let census = census_from_entries(&ENTRIES, &input);
        assert_eq!(census.len(), 1);
        assert_eq!(census[0].id, LayerId::MandatoryIntegrityLabel);
        assert_eq!(census[0].status, LayerAttestationStatus::Unconfirmed);
    }

    // ---- build_enforcement_receipt / token_arm_to_receipt (Task 1) ----

    #[test]
    fn token_arm_to_receipt_maps_every_windows_token_arm_variant() {
        assert_eq!(
            token_arm_to_receipt(WindowsTokenArm::Null),
            nono::TokenArm::Null
        );
        assert_eq!(
            token_arm_to_receipt(WindowsTokenArm::WriteRestricted),
            nono::TokenArm::WriteRestricted
        );
        assert_eq!(
            token_arm_to_receipt(WindowsTokenArm::LowIlPrimary),
            nono::TokenArm::LowIlPrimary
        );
        assert_eq!(
            token_arm_to_receipt(WindowsTokenArm::BrokerLaunch),
            nono::TokenArm::BrokerLaunch
        );
        assert_eq!(
            token_arm_to_receipt(WindowsTokenArm::BrokerLaunchNoPty),
            nono::TokenArm::BrokerLaunchNoPty
        );
    }

    #[test]
    fn build_enforcement_receipt_assembles_a_full_receipt_from_a_census() {
        let input = abort_on_first_row_input();
        let entries = layer_registry::all_entries();
        let census = census_from_entries(entries, &input);
        let receipt = build_enforcement_receipt(
            census,
            "20260816-000003-4".to_string(),
            4545,
            input.entry_path,
            input.token_arm,
            nono::SessionOutcome::Refused,
        );
        assert_eq!(receipt.schema_version, nono::RECEIPT_SCHEMA_VERSION);
        assert_eq!(receipt.schema_version, 2);
        assert_eq!(receipt.session_id, "20260816-000003-4");
        assert_eq!(receipt.pid, 4545);
        assert_eq!(receipt.entry_path, nono::EntryPath::DirectCli);
        assert_eq!(receipt.token_arm, Some(nono::TokenArm::WriteRestricted));
        assert_eq!(receipt.outcome, nono::SessionOutcome::Refused);
        assert_eq!(receipt.layers.len(), 14);
    }

    // ---- AgentKeyInjection census row (Phase 126.1 Plan 03, REQ-END-18) ----

    fn agent_key_status(input: &AttestationInput) -> LayerAttestationStatus {
        census_from_entries(layer_registry::all_entries(), input)
            .into_iter()
            .find(|row| row.id == LayerId::AgentKeyInjection)
            .map(|row| row.status)
            .expect("census always contains the AgentKeyInjection row")
    }

    fn agent_key_entry_only() -> &'static [LayerRegistryEntry] {
        let entry = layer_registry::all_entries()
            .iter()
            .find(|e| e.id == LayerId::AgentKeyInjection)
            .expect("AgentKeyInjection has a registry row");
        std::slice::from_ref(entry)
    }

    #[test]
    fn agent_key_injection_non_agent_session_is_not_applicable() {
        let input = null_arm_input(layer_registry::AppliedLayers::default());
        assert_eq!(
            agent_key_status(&input),
            LayerAttestationStatus::NotApplicable
        );
    }

    #[test]
    fn agent_key_injection_valid_key_is_confirmed() {
        let mut input = null_arm_input(layer_registry::AppliedLayers {
            agent_key_injection: Some(true),
            ..Default::default()
        });
        input.agent_key_confirmed = true;
        assert_eq!(agent_key_status(&input), LayerAttestationStatus::Confirmed);
    }

    #[test]
    fn agent_key_injection_mint_failure_is_unconfirmed_and_aborts() {
        let input = null_arm_input(layer_registry::AppliedLayers {
            agent_key_injection: Some(false),
            ..Default::default()
        });
        assert_eq!(
            agent_key_status(&input),
            LayerAttestationStatus::Unconfirmed
        );
        // Every other row satisfied: the decision over the agent row alone
        // must be an Abort naming AgentKeyInjection.
        assert_eq!(
            decide_from_entries(agent_key_entry_only(), &input, &HashSet::new()),
            AttestationDecision::Abort {
                layer: LayerId::AgentKeyInjection,
                status: LayerAttestationStatus::Unconfirmed,
            }
        );
    }

    #[test]
    fn agent_key_injection_missing_evidence_is_unconfirmed() {
        // Reported applied, but the enforcing component never confirmed.
        let input = null_arm_input(layer_registry::AppliedLayers {
            agent_key_injection: Some(true),
            ..Default::default()
        });
        assert_eq!(
            agent_key_status(&input),
            LayerAttestationStatus::Unconfirmed
        );
    }

    #[test]
    fn agent_key_injection_not_confirmed_by_wfp_preconfirmed() {
        let mut input = null_arm_input(layer_registry::AppliedLayers {
            agent_key_injection: Some(true),
            ..Default::default()
        });
        input.wfp_preconfirmed = true;
        assert_eq!(
            agent_key_status(&input),
            LayerAttestationStatus::Unconfirmed,
            "wfp_preconfirmed must never confirm the agent key row (WR-08)"
        );
    }

    #[test]
    fn agent_key_injection_evidence_does_not_confirm_wfp() {
        let mut input = null_arm_input(layer_registry::AppliedLayers {
            wfp_egress_filters: Some(true),
            ..Default::default()
        });
        input.agent_key_confirmed = true;
        let status = census_from_entries(layer_registry::all_entries(), &input)
            .into_iter()
            .find(|row| row.id == LayerId::WfpEgressFilters)
            .map(|row| row.status)
            .expect("WFP row present");
        assert_eq!(status, LayerAttestationStatus::Unconfirmed);
    }

    #[test]
    fn agent_key_injection_receipt_is_schema_2_with_14_rows() {
        let input = null_arm_input(layer_registry::AppliedLayers::default());
        let census = census_from_entries(layer_registry::all_entries(), &input);
        let receipt = build_enforcement_receipt(
            census,
            "20261022-000000-1".to_string(),
            1,
            input.entry_path,
            input.token_arm,
            nono::SessionOutcome::Ran,
        );
        assert_eq!(receipt.schema_version, nono::RECEIPT_SCHEMA_VERSION);
        assert_eq!(receipt.schema_version, 2);
        assert_eq!(receipt.layers.len(), 14);
    }

    // ---- Sentinel round-trip (Phase 118 Plan 03, Task 2 — D-14 half 2) ----

    /// Positive proof: a sentinel string seeded into
    /// `AttestationInput::expected_session_sid` — the closest thing to a
    /// caller-supplied, potentially path-shaped string that flows into the
    /// census/receipt assembly pipeline (this plan's `<interfaces>` block) —
    /// never appears in the serialized `EnforcementReceipt`. Contains the
    /// literal substring "SENTINEL" in its own source, proving this is a
    /// real seeded-value test, not a vacuous pass.
    #[test]
    fn sentinel_seeded_session_sid_never_leaks_into_the_serialized_receipt() {
        const SENTINEL: &str = "C:\\Users\\SENTINEL-TOKEN-7f3a\\secret-project";
        let mut input = abort_on_first_row_input();
        input.expected_session_sid = Some(SENTINEL);

        let entries = layer_registry::all_entries();
        let census = census_from_entries(entries, &input);
        let receipt = build_enforcement_receipt(
            census,
            "20260816-000004-5".to_string(),
            4646,
            input.entry_path,
            input.token_arm,
            nono::SessionOutcome::Refused,
        );

        let json = serde_json::to_string(&receipt).expect("receipt must serialize");
        assert!(
            !json.contains("SENTINEL-TOKEN-7f3a"),
            "the sentinel substring seeded into expected_session_sid must never appear in the \
             serialized EnforcementReceipt (D-05/D-14) — found in: {json}"
        );
        assert!(
            !json.contains("secret-project"),
            "the sentinel's path-shaped substring must never appear in the serialized \
             EnforcementReceipt — found in: {json}"
        );
    }

    // Test 2 (negative control, per this task's <behavior> and VALIDATION.md
    // — "demonstrated in review, not committed"): a temporary
    // `raw_session_sid: String` field was added to `EnforcementReceipt`
    // (crates/nono/src/receipt.rs), populated verbatim from
    // `input.expected_session_sid.unwrap_or_default()` inside
    // `build_enforcement_receipt` above, and this same test file was
    // re-run. `sentinel_seeded_session_sid_never_leaks_into_the_serialized_receipt`
    // FAILED as expected (`json.contains("SENTINEL-TOKEN-7f3a")` was true),
    // proving the test can fail and is not vacuous. Both the temporary field
    // and its population line were then reverted in full — no trace remains
    // in this diff. See this plan's SUMMARY.md for the full transcript.
}

/// Behavior tests exercised against the real, Windows-populated registry
/// (`layer_registry::all_entries()`). Kept in a separate module (mirroring
/// `layer_registry.rs`'s own `#[cfg(all(test, target_os = "windows"))] mod
/// tests` convention) even though this whole file only compiles on Windows
/// today (D-11: the module tree is included only via
/// `#[cfg(target_os = "windows")] #[path = "exec_strategy_windows/mod.rs"]`
/// in `main.rs`), so these tests keep working unchanged if that inclusion
/// ever changes.
#[cfg(all(test, target_os = "windows"))]
mod registry_tests {
    use super::*;
    use layer_registry::{EntryPath, LayerId};

    /// Behavior 1 (117-08 Task 1): a row not expected for the current
    /// (entry_path, token_arm) classifies `NotApplicable` without probing.
    /// `RestrictedToken` is expected ONLY at `(DirectCli, WriteRestricted)`.
    #[test]
    fn not_expected_for_arm_classifies_not_applicable() {
        let entries = layer_registry::all_entries();
        let restricted_token = entries
            .iter()
            .find(|e| e.id == LayerId::RestrictedToken)
            .expect("RestrictedToken row must exist");
        let input = AttestationInput {
            child_process: dummy_process(),
            containment_job: dummy_job(),
            entry_path: EntryPath::DirectCli,
            token_arm: Some(WindowsTokenArm::Null),
            wfp_preconfirmed: false,
            agent_key_confirmed: false,
            applied: layer_registry::AppliedLayers::default(),
            expected_session_sid: None,
            required_layers_override: &[],
            machine_required_layers: &[],
        };
        assert_eq!(
            classify_row(restricted_token, &input).status,
            LayerAttestationStatus::NotApplicable
        );
    }

    /// Behavior 2 (Blocker-1 verification): `AppContainerProfile` is always
    /// `NotApplicable` at `EntryPath::DirectCli`, for every `WindowsTokenArm`.
    #[test]
    fn app_container_profile_is_never_expected_at_direct_cli() {
        let entries = layer_registry::all_entries();
        let app_container = entries
            .iter()
            .find(|e| e.id == LayerId::AppContainerProfile)
            .expect("AppContainerProfile row must exist");
        for arm in [
            WindowsTokenArm::Null,
            WindowsTokenArm::WriteRestricted,
            WindowsTokenArm::LowIlPrimary,
            WindowsTokenArm::BrokerLaunch,
            WindowsTokenArm::BrokerLaunchNoPty,
        ] {
            let input = AttestationInput {
                child_process: dummy_process(),
                containment_job: dummy_job(),
                entry_path: EntryPath::DirectCli,
                token_arm: Some(arm),
                wfp_preconfirmed: false,
                agent_key_confirmed: false,
                applied: layer_registry::AppliedLayers::default(),
                expected_session_sid: None,
                required_layers_override: &[],
                machine_required_layers: &[],
            };
            assert_eq!(
                classify_row(app_container, &input).status,
                LayerAttestationStatus::NotApplicable,
                "AppContainerProfile must be NotApplicable at (DirectCli, {arm:?})"
            );
        }
    }

    /// Phase 117 review WR-01 non-vacuity: `RestrictedToken` must confirm
    /// only when THIS launch's synthetic per-session SID is among the
    /// child token's restricting SIDs.
    ///
    /// Before WR-01 the classifier accepted ANY non-empty restricting-SID
    /// list, so a token restricted by an unrelated SID — not the one the
    /// session's WRITE_RESTRICTED double-check is built on — attested
    /// identically to the correct one.
    #[test]
    fn restricted_token_requires_this_launch_own_session_sid() {
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let entries = layer_registry::all_entries();
        let row = entries
            .iter()
            .find(|e| e.id == LayerId::RestrictedToken)
            .expect("RestrictedToken row must exist");
        // SAFETY: GetCurrentProcess returns an always-valid pseudo-handle.
        let unrestricted: ProcessHandle = unsafe { GetCurrentProcess() };
        let mut input = AttestationInput {
            child_process: unrestricted,
            containment_job: dummy_job(),
            entry_path: EntryPath::DirectCli,
            token_arm: Some(WindowsTokenArm::WriteRestricted),
            wfp_preconfirmed: false,
            agent_key_confirmed: false,
            applied: layer_registry::AppliedLayers::default(),
            expected_session_sid: Some("S-1-5-117-1-2-3-4"),
            required_layers_override: &[],
            machine_required_layers: &[],
        };
        assert_eq!(
            classify_row(row, &input).status,
            LayerAttestationStatus::Unconfirmed,
            "the test runner's own unrestricted token does not carry this launch's session \
             SID and must not confirm RestrictedToken"
        );
        // No expected value at all is also fail-closed.
        input.expected_session_sid = None;
        assert_eq!(
            classify_row(row, &input).status,
            LayerAttestationStatus::Unconfirmed
        );
    }

    /// Phase 117 review CR-01 non-vacuity guard: `MandatoryIntegrityLabel`
    /// must not be able to reach `Confirmed` from a live token query against
    /// an ordinary, unconfined Medium-IL process.
    ///
    /// Before CR-01 this row was `ProbeKind::LiveTokenOrJobQuery` dispatching
    /// to `probe_integrity_level`, which succeeds for EVERY Windows token
    /// (every process has a mandatory label, Medium by default) and whose
    /// classifier discarded the RID — so the test runner's own fully
    /// unconfined process classified `Confirmed`. Asserting the row is NOT
    /// `Confirmed` here fails immediately if that dispatch is ever restored.
    #[test]
    fn mandatory_integrity_label_cannot_confirm_from_an_unconfined_medium_il_token() {
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let entries = layer_registry::all_entries();
        let row = entries
            .iter()
            .find(|e| e.id == LayerId::MandatoryIntegrityLabel)
            .expect("MandatoryIntegrityLabel row must exist");
        // SAFETY: GetCurrentProcess returns an always-valid pseudo-handle for
        // this fully unconfined, Medium-IL test-runner process.
        let unconfined: ProcessHandle = unsafe { GetCurrentProcess() };
        let input = AttestationInput {
            child_process: unconfined,
            containment_job: dummy_job(),
            entry_path: EntryPath::DirectCli,
            token_arm: Some(WindowsTokenArm::Null),
            wfp_preconfirmed: false,
            agent_key_confirmed: false,
            applied: layer_registry::AppliedLayers::default(),
            expected_session_sid: None,
            required_layers_override: &[],
            machine_required_layers: &[],
        };
        assert_ne!(
            classify_row(row, &input).status,
            LayerAttestationStatus::Confirmed,
            "an unconfined Medium-IL process must never confirm MandatoryIntegrityLabel — \
             the pre-CR-01 token-integrity-level probe did exactly that"
        );
    }

    /// Behavior 4: `WfpEgressFilters` (`ConfirmedByEnforcingComponentReport`)
    /// classifies from `wfp_preconfirmed` alone, never re-probing.
    #[test]
    fn wfp_egress_filters_classifies_from_preconfirmed_flag() {
        let entries = layer_registry::all_entries();
        let wfp = entries
            .iter()
            .find(|e| e.id == LayerId::WfpEgressFilters)
            .expect("WfpEgressFilters row must exist");
        // WfpEgressFilters is expected at (DirectCli, BrokerLaunchNoPty) and
        // (Daemon, None) per PACKAGE_SID_SCOPED_EXPECTANCY.
        let confirmed_input = AttestationInput {
            child_process: dummy_process(),
            containment_job: dummy_job(),
            entry_path: EntryPath::Daemon,
            token_arm: None,
            wfp_preconfirmed: true,
            agent_key_confirmed: false,
            // CR-04: the WFP backend must be the one this launch selected,
            // else the row is NotApplicable rather than Confirmed.
            applied: layer_registry::AppliedLayers {
                wfp_egress_filters: Some(true),
                ..Default::default()
            },
            expected_session_sid: None,
            required_layers_override: &[],
            machine_required_layers: &[],
        };
        assert_eq!(
            classify_row(wfp, &confirmed_input).status,
            LayerAttestationStatus::Confirmed
        );

        let unconfirmed_input = AttestationInput {
            child_process: dummy_process(),
            containment_job: dummy_job(),
            entry_path: EntryPath::Daemon,
            token_arm: None,
            wfp_preconfirmed: false,
            agent_key_confirmed: false,
            applied: layer_registry::AppliedLayers {
                wfp_egress_filters: Some(false),
                ..Default::default()
            },
            expected_session_sid: None,
            required_layers_override: &[],
            machine_required_layers: &[],
        };
        assert_eq!(
            classify_row(wfp, &unconfirmed_input).status,
            LayerAttestationStatus::Unconfirmed
        );
    }

    /// Behavior 5: `MinifilterAbsence` (`ProbeKind::NotApplicable`) is
    /// always `NotApplicable`, regardless of arm.
    #[test]
    fn minifilter_absence_always_not_applicable() {
        let entries = layer_registry::all_entries();
        let minifilter = entries
            .iter()
            .find(|e| e.id == LayerId::MinifilterAbsence)
            .expect("MinifilterAbsence row must exist");
        for (entry_path, token_arm) in [
            (EntryPath::DirectCli, Some(WindowsTokenArm::Null)),
            (EntryPath::Broker, None),
            (EntryPath::Daemon, None),
        ] {
            let input = AttestationInput {
                child_process: dummy_process(),
                containment_job: dummy_job(),
                entry_path,
                token_arm,
                wfp_preconfirmed: false,
                agent_key_confirmed: false,
                applied: layer_registry::AppliedLayers::default(),
                expected_session_sid: None,
                required_layers_override: &[],
                machine_required_layers: &[],
            };
            assert_eq!(
                classify_row(minifilter, &input).status,
                LayerAttestationStatus::NotApplicable
            );
        }
    }
}

/// Task 2 broker wire-contract tests, against the real registry.
#[cfg(all(test, target_os = "windows"))]
mod broker_wire_contract_tests {
    use super::*;

    /// Discovery-based (D-32): recomputes the expected set from the registry
    /// rather than naming rows, for BOTH broker spawn shapes.
    #[test]
    fn required_layers_for_broker_includes_only_broker_expected_abort_rows_for_the_arm() {
        let entries = layer_registry::all_entries();
        for spawn_arm in [
            WindowsTokenArm::BrokerLaunch,
            WindowsTokenArm::BrokerLaunchNoPty,
        ] {
            let value = required_layers_for_broker(entries, spawn_arm);
            let got: HashSet<String> = value
                .split(',')
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();

            let expected: HashSet<String> = entries
                .iter()
                .filter(|entry| {
                    entry.outcome == layer_registry::ContractOutcome::Abort
                        && entry.expectancy.iter().any(|arm| {
                            arm.entry_path == layer_registry::EntryPath::Broker
                                && arm.expected
                                && match arm.token_arm {
                                    None => true,
                                    Some(name) => format!("{spawn_arm:?}") == name,
                                }
                        })
                })
                .map(|entry| format!("{:?}", entry.id))
                .collect();

            assert_eq!(got, expected, "mismatch for {spawn_arm:?}");
            assert!(
                !expected.is_empty(),
                "expected at least one Broker-expected Abort row for {spawn_arm:?}"
            );
        }
    }

    /// Phase 117 review CR-03.1: the PTY broker shape creates no
    /// AppContainer, so the wire contract must NOT demand one there. The
    /// pre-fix code sent `AppContainerProfile` on both shapes, an
    /// unsatisfiable requirement on the PTY arm.
    #[test]
    fn pty_broker_arm_is_not_asked_to_attest_app_container_profile() {
        let entries = layer_registry::all_entries();
        let pty = required_layers_for_broker(entries, WindowsTokenArm::BrokerLaunch);
        assert!(
            !pty.split(',').any(|s| s == "AppContainerProfile"),
            "the PTY broker arm has no AppContainer; requiring it is unsatisfiable: {pty:?}"
        );
        assert!(
            pty.split(',').any(|s| s == "MandatoryIntegrityLabel"),
            "the PTY broker arm still applies a Low-IL mandatory label and must attest it: \
             {pty:?}"
        );
        let no_pty = required_layers_for_broker(entries, WindowsTokenArm::BrokerLaunchNoPty);
        assert!(
            no_pty.split(',').any(|s| s == "AppContainerProfile"),
            "the no-PTY broker arm DOES create an AppContainer and must attest it: {no_pty:?}"
        );
    }

    /// WR-12: every name the wire contract can emit must be one the broker
    /// binary is actually able to attest. `nono-shell-broker`'s
    /// `BROKER_ATTESTABLE_LAYERS` is duplicated here by necessity (separate
    /// binary, no shared lib target) — this test is what keeps the two in
    /// step, and it fails the build if a new Broker-expected Abort row is
    /// added without teaching the broker to probe it.
    #[test]
    fn every_emitted_broker_required_layer_is_attestable_by_the_broker() {
        // Mirror of `nono-shell-broker/src/main.rs`'s BROKER_ATTESTABLE_LAYERS.
        const BROKER_ATTESTABLE_LAYERS: &[&str] =
            &["AppContainerProfile", "MandatoryIntegrityLabel"];
        let entries = layer_registry::all_entries();
        for spawn_arm in [
            WindowsTokenArm::BrokerLaunch,
            WindowsTokenArm::BrokerLaunchNoPty,
        ] {
            for name in required_layers_for_broker(entries, spawn_arm)
                .split(',')
                .filter(|s| !s.is_empty())
            {
                assert!(
                    BROKER_ATTESTABLE_LAYERS.contains(&name),
                    "{name} is emitted on the {spawn_arm:?} wire contract but \
                     nono-shell-broker cannot attest it — the broker fails closed on \
                     unrecognized names, so this would refuse every launch on that arm"
                );
            }
        }
    }

    #[test]
    fn required_layers_for_broker_never_includes_non_broker_only_rows() {
        let entries = layer_registry::all_entries();
        let value = required_layers_for_broker(entries, WindowsTokenArm::BrokerLaunchNoPty);
        for entry in entries {
            let is_broker_expected = entry.expectancy.iter().any(|arm| {
                matches!(
                    arm,
                    layer_registry::ArmExpectancy {
                        entry_path: layer_registry::EntryPath::Broker,
                        expected: true,
                        ..
                    }
                )
            });
            if !is_broker_expected {
                let name = format!("{:?}", entry.id);
                assert!(
                    !value.split(',').any(|s| s == name),
                    "{name} is not Broker-expected but appeared in required_layers_for_broker output"
                );
            }
        }
    }

    /// Task 1 Test 1 (Phase 118 Plan 06, D-27): concrete count check against
    /// the "broker knows 2 of 13" framing this plan closes — on the
    /// `BrokerLaunchNoPty` arm (the AppContainer shape, where BOTH Broker-
    /// expected `Abort` rows apply), `required_not_applicable_for_broker`
    /// must return exactly the 11 `LayerId`s `required_layers_for_broker`
    /// does not, and the two sets must be disjoint.
    #[test]
    fn required_not_applicable_for_broker_returns_the_12_row_complement_for_the_nopty_arm() {
        let entries = layer_registry::all_entries();
        let spawn_arm = WindowsTokenArm::BrokerLaunchNoPty;

        let required: HashSet<String> = required_layers_for_broker(entries, spawn_arm)
            .split(',')
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        assert_eq!(
            required.len(),
            2,
            "expected exactly 2 required rows on the NoPty arm (AppContainerProfile, \
             MandatoryIntegrityLabel), got {required:?}"
        );

        let not_applicable = required_not_applicable_for_broker(entries, spawn_arm);
        assert_eq!(
            not_applicable.len(),
            12,
            "expected exactly 12 not-applicable rows on the NoPty arm (14 total - 2 required), \
             got {not_applicable:?}"
        );

        let not_applicable_names: HashSet<String> =
            not_applicable.iter().map(|id| format!("{id:?}")).collect();
        assert!(
            required.is_disjoint(&not_applicable_names),
            "a row appeared on BOTH channels: {:?}",
            required
                .intersection(&not_applicable_names)
                .collect::<Vec<_>>()
        );
    }

    /// Task 1 Test 2 (Phase 118 Plan 06, D-27 perturbation proof): a real
    /// set-equality/partition check, not an arithmetic `12 + 2 == 14`
    /// count — the latter would still pass if a row were double-counted on
    /// one channel while a DIFFERENT row silently fell off both. Runs for
    /// BOTH broker spawn shapes, since `AppContainerProfile`'s
    /// classification genuinely differs between them (CR-03.1).
    #[test]
    fn broker_wire_contract_partitions_all_14_layer_ids_with_zero_overlap_or_gap() {
        let entries = layer_registry::all_entries();
        let all_names: HashSet<String> = layer_registry::ALL
            .iter()
            .map(|id| format!("{id:?}"))
            .collect();
        assert_eq!(
            all_names.len(),
            layer_registry::ALL.len(),
            "LayerId Debug-format names must be unique for this set-based check to be valid"
        );

        for spawn_arm in [
            WindowsTokenArm::BrokerLaunch,
            WindowsTokenArm::BrokerLaunchNoPty,
        ] {
            let required: HashSet<String> = required_layers_for_broker(entries, spawn_arm)
                .split(',')
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
            let not_applicable: HashSet<String> =
                required_not_applicable_for_broker(entries, spawn_arm)
                    .iter()
                    .map(|id| format!("{id:?}"))
                    .collect();

            let overlap: Vec<&String> = required.intersection(&not_applicable).collect();
            assert!(
                overlap.is_empty(),
                "row(s) {overlap:?} classified as BOTH required and not-applicable for \
                 {spawn_arm:?} — a row can never be the broker's responsibility on both \
                 channels at once"
            );

            let union: HashSet<String> = required.union(&not_applicable).cloned().collect();
            assert_eq!(
                union, all_names,
                "union of required+not_applicable != layer_registry::ALL for {spawn_arm:?} \
                 (a row fell through both wire-contract producer functions, or an extra \
                 unrecognized name leaked in)"
            );
        }
    }
}

/// Phase 117-12 (D-24): measures `attest_and_decide()`'s real wall-clock
/// cost for a representative launch, replacing the SPEC's `TBD` latency
/// placeholder for the direct `nono run` (`EntryPath::DirectCli`) gate
/// point. Uses a REAL process handle (`GetCurrentProcess()`, a pseudo-handle
/// always valid within this process) rather than `dummy_process()`'s null
/// handle — `dummy_process()` short-circuits every live probe on an
/// invalid-handle `Err` without ever reaching the real
/// `GetTokenInformation`/`IsProcessInJob` Win32 calls, which would measure
/// error-path cost, not the real probe cost D-24 asks for.
#[cfg(all(test, target_os = "windows"))]
mod latency_measurement {
    use super::*;
    use layer_registry::EntryPath;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    /// D-24: "state the measured number rather than asserting 'negligible'."
    /// This test does not assert a specific micro-timing bound (real Win32
    /// call latency varies host-to-host and is not itself a security
    /// property) — it exists to PRODUCE a real number for the SPEC's
    /// Latency budget table via its own eprintln output, captured by this
    /// plan's execution and hand-transcribed into
    /// `proj/SPEC-windows-fail-direction-contract.md`. It still asserts a
    /// generous upper bound (`< 250ms`) as a basic sanity/regression guard —
    /// the project's stated constraint is "zero startup latency," so a
    /// measurement in the hundreds-of-milliseconds range would itself be a
    /// finding worth a follow-up, not a passing baseline to silently accept.
    #[test]
    fn attest_and_decide_direct_cli_write_restricted_write_restricted_latency() {
        // SAFETY: GetCurrentProcess takes no arguments and always returns a
        // valid pseudo-handle for the calling process; safe to call
        // unconditionally.
        let real_process: ProcessHandle = unsafe { GetCurrentProcess() };
        // CR-02: a REAL job handle, so the measurement covers the real
        // `IsProcessInJob(process, job)` call rather than the null-job
        // fail-closed early return.
        let real_job: JobHandle = unsafe {
            // SAFETY: null security attributes + null name creates an
            // unnamed job object owned by this process.
            windows_sys::Win32::System::JobObjects::CreateJobObjectW(
                std::ptr::null(),
                std::ptr::null(),
            )
        };
        assert!(!real_job.is_null(), "CreateJobObjectW failed in test setup");
        let input = AttestationInput {
            child_process: real_process,
            containment_job: real_job,
            entry_path: EntryPath::DirectCli,
            token_arm: Some(WindowsTokenArm::WriteRestricted),
            wfp_preconfirmed: false,
            agent_key_confirmed: false,
            applied: layer_registry::AppliedLayers::default(),
            expected_session_sid: None,
            required_layers_override: &[],
            machine_required_layers: &[],
        };
        let start = std::time::Instant::now();
        let _ = attest_and_decide(input);
        let elapsed = start.elapsed();
        unsafe {
            // SAFETY: `real_job` is the live handle created above and is not
            // referenced after this point.
            windows_sys::Win32::Foundation::CloseHandle(real_job);
        }
        eprintln!(
            "D-24 measured attest_and_decide cost (EntryPath::DirectCli, \
             WindowsTokenArm::WriteRestricted, real GetCurrentProcess() handle): {elapsed:?}"
        );
        assert!(
            elapsed < std::time::Duration::from_millis(250),
            "attest_and_decide took {elapsed:?}, exceeding the generous 250ms sanity bound — \
             the project's D-24 constraint is zero startup latency, so this is worth \
             investigating rather than silently accepting"
        );
    }
}
