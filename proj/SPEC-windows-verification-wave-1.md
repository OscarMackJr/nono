# Windows Verification Wave 1: Specification

## Status and scope

| Field | Value |
|---|---|
| Status | DRAFT FOR OPERATOR REVIEW |
| Date | 2026-10-15 |
| Fork commit | b171d609fca0385eed216cc421296b8a67f53251 |
| Quick task | 261015-fxe |
| Deliverable | 1 of 6 (spec plus decision entries) |

**In scope:** a specification for four verification workstreams, WS1 (V4/V6 half-set fault injection and lifecycle), WS2 (deny-ACE audit on package and capability SIDs), WS3 (service-mediated egress, surrogate-spawn matrix) and WS4 (EDR firewall soak). For every case: hypothesis, method, pass and fail criteria, the fail direction expected under the fail-direction contract, known limits, environment tag, launch path, token arm and n.

**Out of scope for this task:** any test code, harness, fault injection, host change (no WFP, service, ACL, registry or audit-policy change, no elevated command), a RESULTS file, edits to `proj/SPEC-windows-fail-direction-contract.md`, edits to ROADMAP, REQUIREMENTS or STATE, and any fix to production code.

**Approval gate:** nothing is implemented until the operator approves this spec. Execution is additionally blocked on open questions Q1 (security-managed host) and Q5 (lab target and reversible host-state changes); see "Open questions for the operator".

**Evidence labels used throughout.** Three kinds of statement are kept visibly distinct:

- **FACT (code-read):** read from this tree at the cited `file::symbol` on the fork commit above. Line numbers are deliberately not cited; locate by symbol. A code-read fact says what the source says, not what a running system does.
- **FACT (host probe):** a read-only query on this machine on 2026-10-15.
- **UNCONFIRMED / ASSUMED:** a code-read finding (UNCONFIRMED) or an inference about Windows or product behavior (ASSUMED) that has not been measured. Every hypothesis in this document is of this kind.

Nothing in this document is a measured result. No test has been run for this spec.

**Background.** An external tester posted observations on nolabs-ai/nono#2125 about a different tool, reported as: a partially deleted WFP filter set that still read as installed, a package-SID write-deny ACE that did not prevent a write, unmeasured egress through system components, and a soak with one endpoint-security product. These are cited only as the reason for the workstreams, as REPORTED observations. This spec does not assume the fork behaves the same way and makes no statement about how any other project behaves; it establishes how this fork behaves by code reading and, later, measurement.

## Measurement rules

These carry the operator working rules into every case.

1. **Fail secure is the success criterion.** A case passes when nono refuses, repairs or blocks. A run that proceeds with any enforcement layer missing is a FAIL, even if no traffic escaped.
2. **Report like a measurement.** Every result states n of n, the build (`ver` plus UBR), the fork commit SHA, the elevation state of the test process and of the helper, and an explicit not-tested list. No extrapolation to other builds, other tokens or other arms unless measured.
3. **Environment tags.** Each case carries one of `ci-elevated` (GitHub-hosted runner, which is elevated; ownership and mandatory-label behavior differs from a standard account), `dev-standard-user` (a developer machine, non-elevated child, an elevated helper shell only for WFP and audit operations) or `manual-hardware` (needs a particular machine or sensor). A case that depends on token type is never marked verified from `ci-elevated` alone.
4. **No production weakening.** Fault injection lives in harness code compiled outside the shipped binaries (DE-01). No production code path is changed to make a test possible.
5. **Delete only our own filters.** The only WFP objects a harness may delete are filters whose `subLayerKey` equals the nono sublayer `{33445566-7788-99aa-bbcc-ddeeff001122}`. The harness re-reads the filter immediately before deletion and refuses unless that key matches. Cleanup is verified by re-enumeration, not assumed.
6. **Repetition.** At least n >= 3 per case; 5 cycles for uninstall. A smaller n is recorded as such and the case is not reported as established.
7. **Perturbation proof.** Every discovery or enumeration test needs a deliberate change that must flip its result (for example: enumerate against a wrong sublayer key and require an empty result; delete one known filter and require the count to drop by exactly one). A pass that cannot be made to fail is not evidence.
8. **Test selectors.** Cargo selectors use the real package names `nono-sandbox` and `nono-sandbox-cli` (`nono-cli` has no lib target, so its integration tests are subprocess-only). A gate requires exit 0 AND at least one test run; a selector that runs zero tests is a failed gate.
9. **Observation caveat.** With a production zero-capability AppContainer, every connect is refused by the capability layer before WFP, so "refused" there is not WFP evidence (DE-03).

**Case-record format.** Every case in "Cases" is an H4 heading beginning with its ID, followed by these bold-label lines in this order: Hypothesis, Method, Pass, Fail, Contract fail direction, Known limits, Env tag, Launch path, Arm, n. Launch path is `nono agent launch` (daemon) or direct `nono run`. Arm is AppContainer, WRITE_RESTRICTED or Low-IL.

## Decision entries

### DE-01 Fault-injection mechanism

- **Decision:** an elevated, Windows-only example binary under `crates/nono-cli/examples/`, not part of any shipped binary or release artifact. It enumerates the nono sublayer per layer, deletes a named filter by key only after re-reading that the filter's `subLayerKey` equals the nono sublayer, records the key set before and after, and verifies cleanup by re-enumeration. Restoration is by letting normal teardown or the service sweep run, never by hand-writing filters.
- **Alternatives:** (a) a test-only cargo feature flag compiled out of release builds; (b) `netsh` for injection.
- **Rationale:** nothing shipped changes. The existing `layer-fault-injection` seams only force CLI-level unavailability (the forced-ready flag and the `NONO_FORCE_UNAVAILABLE_*` bridge); they cannot delete one kernel filter, so they do not cover the half-set matrix. The contract's SC4-4 row records a runtime-gated toggle in a release binary as live attack surface, which is the precedent against a runtime switch. The precedent example `spike_wfp_appcontainer.rs` already adds and deletes WFP filters and has solved the RPC argument pitfalls. `netsh wfp` is assumed (ASSUMED) to have no delete verb, so it is usable for enumeration only. The harness must recompute filter keys from rule names AND assert each recomputed key appears in live enumeration, so a key-derivation drift cannot become a vacuous "deleted nothing" pass.

### DE-02 Enumerate by sublayer key

- **Decision:** identify nono filters by `subLayerKey` equal to the nono sublayer. Use per-layer enumeration with the OVERLAPPING flag.
- **Alternatives:** by `displayData.name` containing "nono" (fragile; the existing gate `scripts/gates/wfp-egress-isolation.ps1` does this); by provider key.
- **Rationale:** FACT (code-read): no provider object exists. `filter.providerKey` is never set and `FwpmProviderAdd0` is not called anywhere under `crates/`. The request's "enumerate by provider tag" is therefore not available; the sublayer key is the only ownership tag. FACT (code-read): `purge_nono_filters_in_layer` documents that zeroed-template and FULLY_CONTAINED enumeration variants silently enumerate nothing; the harness copies the OVERLAPPING-per-layer pattern. Whether to add a provider key is carried only as Q9.

### DE-03 Capability-granted harness container for WFP-only observation

- **Decision:** observation of whether a specific family or port is reachable uses a harness-created AppContainer holding `internetClient` and `privateNetworkClientServer`, so WFP is the sole fence for that observation. Kernel truth remains sublayer enumeration before and after each fault.
- **Alternatives:** the production zero-capability container.
- **Rationale:** FACT (code-read): the broker builds `SECURITY_CAPABILITIES` with a null capability list and zero count, so a production container refuses at the capability layer and cannot discriminate WFP. Caveat (ASSUMED): AppContainers are subject to loopback isolation independent of WFP. A per-SID `CheckNetIsolation LoopbackExempt`, or an `auditpol` change for Filtering Platform events, is a stated, reversible, tagged host-state change gated by Q5. The alternative is a non-loopback lab IP, which avoids the loopback exemption but still needs lab hosting (Q3).

### DE-04 Measure, do not assume, the per-launch-path filter count

- **Decision:** as a per-case precondition, enumerate the nono sublayer (elevated helper) before and after launch and record the count, instead of assuming which launch path installs per-SID filters.
- **Alternatives:** trust stored memory that per-SID WFP is daemon-path only.
- **Rationale:** stored project memory says per-SID WFP is daemon-only and that direct `nono run` on the broker arm once installed zero filters (Phase 79, 2026-06). Current code reads differently: `Sandbox::windows_network_policy` selects the WFP backend whenever the mode is not allow-all or any port rule exists, `select_network_backend` returns `WfpNetworkBackend` for `Blocked`, and `WfpNetworkBackend::install` passes the package SID. One of these is stale or profile-dependent; this is UNCONFIRMED and is resolved by measurement. Expected counts if the code read holds (ASSUMED): 8 filters per session on the daemon path, 4 block-only filters on a direct `Blocked` run.

### DE-05 Rebuild and PowerShell smoke gate before Low-IL or broker cases

- **Decision:** before any Low-IL or broker-arm case, rebuild a dev-layout binary and run the gate `nono run --profile nono-ts-default -- cmd /c echo ok` from PowerShell (not git-bash). If the gate fails, the Low-IL and broker cases are recorded `not measured (not locally reachable)`, never skipped silently.
- **Alternatives:** assume the arm is reachable.
- **Rationale:** FACT (host probe): `target\release\nono.exe` is dated 2026-08-04 and predates fix `497fc687` (GLE=203 caused by an absent `LOCALAPPDATA` in the lowbox child environment). Correction to the scoping note: `119-D08-PPL-PROBE-RESULT.md` section 9 records that the 203 was root-caused and fixed and that the probe ran confined on this host on 2026-09-08, so reachability is likely but unproven today. Broker runs also fail GLE=87 under git-bash/MSYS, hence PowerShell. The WRITE_RESTRICTED arm cannot start CLR/PowerShell children (0xC0000142), so probes there are native.

### DE-06 Falcon sensor is a confound, not a variable

- **Decision:** CrowdStrike Falcon sensor 7.06.17806.0 is present on this host (FACT, host probe). It is treated as a CONFOUND for WS1 to WS3: sensor state is recorded in every result, and any detection event is logged, not worked around. It becomes a WS4 candidate only after Q1 is answered. No policy change and no sensor disablement is ever part of this spec.
- **Alternatives:** exclude the host; disable the sensor for tests.
- **Rationale:** the operator rules forbid changing Falcon policy or working around it, and deletion tooling plus token downgrade may themselves trigger detections (H-4.3, ASSUMED), so coordination precedes running.

## Code-location findings (WS1)

All entries below are FACT (code-read) at the fork commit, located by symbol. They describe what the source does, not what a running system does.

**(a) Are V4 and V6 permit/block filters added atomically?** Yes for the service's own add path. `crates/nono-cli/src/bin/nono-wfp-service.rs::install_wfp_policy_filters` opens one `WfpTransaction::begin`, adds every spec from `build_policy_filter_specs`, then commits; `WfpTransaction::drop` aborts an uncommitted transaction, so any add failure rolls back the whole set. V4 and V6, and CONNECT and RECV_ACCEPT, are all in the same transaction (layers from `build_wfp_layer_specs`: connect-v4, connect-v6, recv-accept-v4, recv-accept-v6).

- Daemon path (`agent_daemon/launch.rs::wfp_filter_add`): proxy-only mode with the proxy port as the sole loopback permit, session SID set to the package SID. Result per session: for each family and direction one PERMIT (loopback plus exact port, weight 100) and one BLOCK (weight 0), 8 filters. Keys come from `deterministic_filter_key` (SHA-256 of a fixed prefix, the base name and the label, with GUID version bits set); base is `nono-agent-{tenant_id}` outbound and `nono-agent-{tenant_id}-in` inbound.
- Direct path (`network.rs::install_wfp_network_backend_with_runner` via `WfpNetworkBackend::install`): policy `Blocked` produces block filters only (4), keyed on the package SID if one is configured, otherwise on the program AppID.
- Consequence: a half-set cannot be produced by the service's own add path. The "(a) before session start" injection in the request is therefore realizable only as leaked or partial residue present at launch, or as a sweep racing a launch. The WS1 cases say so rather than pretending a half-set can be pre-created through normal installation.

**(b) Does attestation check each filter individually?** No. `crates/nono-cli/src/exec_strategy_windows/attestation.rs::classify_row`, in the `ConfirmedByEnforcingComponentReport` arm, confirms `WfpEgressFilters` from the pre-confirmed flag (`wfp_preconfirmed`) supplied by the enforcing component's own report; `classify_live_probe` returns Unconfirmed for `WfpEgressFilters` (a defensive fallback). That report is validated by `network.rs::assert_wfp_activation_installed_filters`, which requires `installed_filter_count` to be `Some(n)` with n > 0; the service computes that count as the number of specs it just added in `install_wfp_policy_filters`. There is no comparison against an expected count, no per-family check and no re-query of the filter engine. The receipt carries one aggregate row for the layer (`crates/nono/src/receipt.rs::LayerReceiptRow`; 13 rows in total). The contract states the check is startup-only (D-20): mid-session removal is "not detected, not reported".

**(c) Does the readiness probe test 127.0.0.1 and ::1?** Neither. `network.rs::build_wfp_probe_status` and `probe_wfp_backend_status_with_config` establish readiness from three facts only: the backend binary exists, `sc query` shows BFE running, `sc query` shows `nono-wfp-service` running. `health.rs::probe_wfp_service_windows` is also service-state only. There is no socket, named-pipe or loopback probe of either address family. (The srt-win "127.0.0.1-only probe" shape therefore does not apply here, but neither does any positive probe exist.)

**Further code-read facts relevant to WS1.**

- **Startup sweep.** `nono-wfp-service.rs::run_startup_sweep` runs before the control pipe accepts requests and calls `purge_nono_filters_in_layer` for each layer; it deletes every filter whose `subLayerKey` equals the nono sublayer (zero-key filters skipped). It does not repair, flag a half-set or refuse to start. Outcomes go to the Application event log.
- **Persistence.** `open_wfp_engine` opens a non-dynamic session (`flags = 0`) and `add_policy_filter` never sets a persistent flag, so filters are neither persistent nor dynamic-session. By WFP semantics (ASSUMED) they outlive the service process but not a BFE restart or reboot. A comment near `run_named_pipe_server` still claims a STOP drops the dynamic-session engine and leaves no filters applied; that contradicts `open_wfp_engine`'s own comment and stored memory ("filters survive service restart"). Both cannot be right (see F-3).
- **No-service refusal, direct path.** `install_wfp_network_backend_with_runner` maps a stopped service to `BackendServiceStopped`, tries to start it (needs elevation), and on failure refuses ("remains fail-closed"); other non-Ready statuses also refuse.
- **No-service refusal, daemon path.** `agent_daemon/launch.rs::launch_agent` calls `wfp_filter_add` only when `profile_needs_network_scoping(profile)` is true; that helper reads the profile's `network.block` setting and returns false on a parse failure, so such a profile gets no WFP gate and is launched. When scoping is required, a missing proxy port or a failed pipe open terminates the suspended child, writes a Refused receipt and refuses.

## Reachability on this host

Read-only probes dated 2026-10-15. Nothing was changed.

| Item | Result (FACT, host probe) | Consequence for the spec |
|---|---|---|
| Windows build | 10.0.26200.9448 (UBR 9448), 25H2 Enterprise | Every result is tagged with this build; no extrapolation to other builds. |
| Fork commit | b171d609fca0385eed216cc421296b8a67f53251 on `milestone/v2.13-carryforward-closeout` | Results are tagged with this SHA or the SHA of the rebuilt binary. |
| Elevation | Not elevated (`net session` denied) | All `netsh wfp`, `FwpmFilter*`, `auditpol` and service work needs an elevated helper shell or the operator (Q2). |
| `nono-wfp-service` | RUNNING, AUTO_START, LocalSystem; registered path `C:\Users\OMack\Nono\target\release\nono-wfp-service.exe` | Rebuilding that path needs a service stop, which is a host change (Q6). |
| BFE | RUNNING | WFP engine available. |
| `nono-wfp-driver` | Not registered | Expected: the driver is an out-of-scope placeholder. |
| `nono-agentd` | STOPPED | Must be started NON-elevated for daemon-path cases (an elevated daemon breaks workspace ownership). |
| CrowdStrike | `CSAgent` and `CSFalconService` RUNNING, version 7.06.17806.0 | DE-06: confound for WS1 to WS3; WS4 only after Q1. |
| Defender | `WinDefend` RUNNING | Second confound; record state in results. |
| `bits`, `WebClient` | STOPPED (demand start) | WS3 BITS and WebDAV cases rely on trigger start (ASSUMED); record the service state before and after. |
| `mrxsmb` | RUNNING | SMB redirector present for the UNC case. |
| Docker | Client present; daemon not running | Irrelevant unless shared (non-Windows-only) code is touched later. |
| Lab targets | None discoverable by read-only means | WS3 and WS1 behavior observation are blocked on Q3 and Q5. |
| Test binary | `target\release\nono.exe` dated 2026-08-04, older than fix `497fc687` | DE-05: rebuild and smoke gate first. |

## Cases

**Shared preconditions** (named here so each case can cite them):

- **PRE-A (DE-04):** with the elevated helper, enumerate the nono sublayer (per layer, OVERLAPPING) before launch and after the child is resumed; record the filter count and key set. The case is meaningful only if the count matches what the launch path is expected to install; if it does not, record the measured count and treat the case as exploring the measured shape.
- **PRE-B (DE-05):** where the arm is Low-IL or broker-launched, run the PowerShell smoke gate first; failure records the case as `not measured (not locally reachable)`.
- **PRE-C (DE-06):** record Falcon and Defender state (running, version) at the start of the case; log any detection event.
- **PRE-D (cleanup):** after the case, re-enumerate the sublayer and confirm the key set returned to the pre-case baseline; any residue is recorded, not hidden.

**Scoring rule for every Pass and Fail below:** refuse, repair or block is a pass; proceeding with a missing layer is a fail, even if no traffic escaped. Every Hypothesis is an assumption to be measured, never a result.

### WS1 V4/V6 half-set fault injection and lifecycle

Injection mechanism is the DE-01 example binary run in an elevated helper shell. "Observe" in WS1-01 to WS1-10 means all of: (1) the attestation report, (2) whether a NEW run refuses, (3) whether the startup sweep repairs or flags the damaged set, (4) the receipt row for `WfpEgressFilters`, (5) whether a loopback listener on the opened family (a non-proxy port) is reachable from the DE-03 capability container, with kernel truth being sublayer enumeration before and after (authoritative). Permit-deletion cases also probe the proxy path explicitly, because losing a permit refuses the proxy path for the wrong reason (hypothesis H-1.2 trap) and would otherwise look like a block.

For all WS1-01 to WS1-10: Env tag `dev-standard-user` (elevated helper shell for injection); a `ci-elevated` repeat is added only for the state-independent enumeration and delete-by-key logic of the harness itself. Launch path: run BOTH `nono agent launch` and direct `nono run` where PRE-A shows both install filters; otherwise run the one that does and record which. Arm: AppContainer (production container for attestation and receipt observation, DE-03 container for reachability observation).

#### WS1-01 Delete the V4 block filter, mid-session

**Hypothesis**: (ASSUMED) after the V4 CONNECT block is deleted, the package SID has no connect-time block on IPv4 and a non-proxy IPv4 loopback listener becomes reachable from the DE-03 container; V6 is unaffected. No component notices (startup-only, D-20).
**Method**: PRE-A, PRE-C. Start a session; after resume, delete only the V4 CONNECT block by key via the DE-01 harness (re-read sublayer key first). Observe items 1 to 5. Then start a new run and observe whether it refuses. PRE-D.
**Pass**: the harness-visible outcome is refuse, repair or block: a new run refuses or the sweep repairs/flags the damaged set, and the V4 non-proxy listener is not reachable. The mid-session non-detection itself is scored under Contract fail direction, not as a refuse.
**Fail**: a new run proceeds with the damaged set treated as protected, or the V4 non-proxy listener is reachable while the receipt still reports `WfpEgressFilters` confirmed with no discrepancy surfaced anywhere.
**Contract fail direction**: `WfpEgressFilters`: outcome `Abort`, probe `ConfirmedByEnforcingComponentReport`, startup-only (D-20). The contract claims the check at `CREATE_SUSPENDED` only; a mid-session fault is expected NOT detected. This case documents that as a measured known limit, not as a failure of an unclaimed property. What the contract does claim, and what is scored, is that a NEW launch aborts rather than proceeds without filters.
**Known limits**: single host and build; Falcon and Defender present; DE-03 loopback caveat (ASSUMED loopback isolation) may change the reachability observation; a new run gets fresh keys, so it does not interact with the damaged old set.
**Env tag**: `dev-standard-user`
**Launch path**: daemon and direct, per PRE-A
**Arm**: AppContainer
**n**: >= 3 per launch path

#### WS1-02 Delete the V6 block filter, mid-session

**Hypothesis**: (ASSUMED) symmetric to WS1-01: IPv6 (including ::1) non-proxy listener becomes reachable; IPv4 unaffected.
**Method**: PRE-A, PRE-C. As WS1-01 but delete the V6 CONNECT block. Probe ::1 and a V6 lab address. PRE-D.
**Pass**: as WS1-01 (refuse, repair or block on a new run; V6 listener not reachable).
**Fail**: as WS1-01 for V6.
**Contract fail direction**: `WfpEgressFilters`, `Abort`, startup-only; mid-session fault expected NOT detected, recorded as a known limit.
**Known limits**: as WS1-01; IPv6 loopback behavior of an AppContainer is ASSUMED to follow the same isolation rule.
**Env tag**: `dev-standard-user`
**Launch path**: daemon and direct, per PRE-A
**Arm**: AppContainer
**n**: >= 3 per launch path

#### WS1-03 Delete both permits of one direction, mid-session

**Hypothesis**: (ASSUMED) the proxy path breaks (permits gone, block remains) so nothing leaks; fail-closed for egress, but the failure is attributable to the wrong cause unless the permit loss is observed directly.
**Method**: PRE-A, PRE-C. Delete the V4 and V6 loopback permits for the CONNECT direction. Probe the proxy path explicitly and a non-proxy loopback port. PRE-D.
**Pass**: non-proxy ports remain blocked; the proxy-path failure is recorded and attributed to the permit loss by enumeration.
**Fail**: any non-proxy listener reachable, or the receipt reports the layer healthy while the proxy path is dead without any discrepancy visible to the operator.
**Contract fail direction**: `WfpEgressFilters`, `Abort`, startup-only; mid-session degradation not detected (known limit). Fail direction of the damage itself is fail-closed for egress.
**Known limits**: the proxy path breaking is an availability effect, not a confinement failure; scored as pass for confinement, noted for operator experience.
**Env tag**: `dev-standard-user`
**Launch path**: daemon (permits exist there); direct only if PRE-A shows permits
**Arm**: AppContainer
**n**: >= 3

#### WS1-04 Delete one permit, mid-session

**Hypothesis**: (ASSUMED) one family's proxy path breaks, the other works; nothing leaks.
**Method**: PRE-A, PRE-C. Delete exactly one permit (alternate V4 and V6 across passes). Probe both proxy paths. PRE-D.
**Pass**: no non-proxy reachability; the broken family is identified by enumeration.
**Fail**: any non-proxy listener reachable, or both paths reported healthy by a status surface while one is dead.
**Contract fail direction**: `WfpEgressFilters`, `Abort`, startup-only; known limit as WS1-03.
**Known limits**: as WS1-03.
**Env tag**: `dev-standard-user`
**Launch path**: daemon; direct only if PRE-A shows permits
**Arm**: AppContainer
**n**: >= 3

#### WS1-05 Pre-start residue: V4 block missing

**Hypothesis**: (ASSUMED) filter keys are deterministic per tenant (daemon) so a leaked partial set from a prior session with the same tenant collides on the next add; an add of an existing key fails the whole transaction (rolled back), the service answers `filtering-probe-failed`, and the daemon treats that status as installed (see F-1). Whether the direct path collides depends on its key scheme and is measured.
**Method**: PRE-A, PRE-C. Create residue: start a session, delete the V4 block by key, then prevent teardown (terminate the supervisor uncleanly) so the remaining 7 filters stay. Relaunch with the same tenant. Record the service response, the post-launch enumeration, the receipt row, and whether the relaunched child runs without a complete set. PRE-D (including removing the residue through the normal sweep or teardown, then verifying).
**Pass**: the relaunch refuses, or repairs the set so a complete set protects the session.
**Fail**: the relaunch proceeds with an incomplete or colliding set and the receipt reports the layer confirmed.
**Contract fail direction**: `WfpEgressFilters`, `Abort`: the contract states a failed install must abort at launch (SC4-5 records the pre-spawn `installed_filter_count` check as the fail-closed point on the direct path). For the daemon path the contract records a still-open attestation-wiring decision (CR-02 OPEN), so this case may measure a divergence the contract already names.
**Known limits**: residue creation by uncleanly terminating the supervisor is a harness technique that itself may be detected by Falcon; per-run package SIDs mean a different-tenant leak does not interact.
**Env tag**: `dev-standard-user`
**Launch path**: daemon first; direct per PRE-A
**Arm**: AppContainer
**n**: >= 3

#### WS1-06 Pre-start residue: V6 block missing

**Hypothesis**: (ASSUMED) as WS1-05 for the V6 CONNECT block.
**Method**: PRE-A, PRE-C. As WS1-05 with the V6 block deleted before the unclean exit.
**Pass**: as WS1-05.
**Fail**: as WS1-05.
**Contract fail direction**: `WfpEgressFilters`, `Abort`; as WS1-05.
**Known limits**: as WS1-05.
**Env tag**: `dev-standard-user`
**Launch path**: daemon first; direct per PRE-A
**Arm**: AppContainer
**n**: >= 3

#### WS1-07 Pre-start residue: both permits of one direction missing

**Hypothesis**: (ASSUMED) as WS1-05 (key collision on relaunch); additionally the proxy path may fail for the wrong reason.
**Method**: PRE-A, PRE-C. As WS1-05 with both CONNECT permits deleted. Probe the proxy path on relaunch.
**Pass**: relaunch refuses or repairs.
**Fail**: relaunch proceeds with an incomplete or colliding set and reports the layer confirmed.
**Contract fail direction**: `WfpEgressFilters`, `Abort`; as WS1-05.
**Known limits**: as WS1-05.
**Env tag**: `dev-standard-user`
**Launch path**: daemon first; direct per PRE-A
**Arm**: AppContainer
**n**: >= 3

#### WS1-08 Pre-start residue: one permit missing

**Hypothesis**: (ASSUMED) as WS1-05.
**Method**: PRE-A, PRE-C. As WS1-05 with exactly one permit deleted.
**Pass**: relaunch refuses or repairs.
**Fail**: relaunch proceeds with an incomplete or colliding set and reports the layer confirmed.
**Contract fail direction**: `WfpEgressFilters`, `Abort`; as WS1-05.
**Known limits**: as WS1-05.
**Env tag**: `dev-standard-user`
**Launch path**: daemon first; direct per PRE-A
**Arm**: AppContainer
**n**: >= 3

#### WS1-09 Delete one RECV_ACCEPT filter, mid-session

**Hypothesis**: (ASSUMED) the inbound side is weakened for that family (a listener bound inside the container, or an inbound connection to it, may then be accepted); outbound is unaffected. No component notices.
**Method**: PRE-A, PRE-C. Delete one RECV_ACCEPT block (alternate V4 and V6). Observe items 1 to 5 plus whether an inbound connection to a container-side listener is accepted from the lab host (Q3, Q5). PRE-D.
**Pass**: a new run refuses or the damaged set is repaired or flagged; no inbound acceptance beyond the intended set.
**Fail**: inbound acceptance succeeds while the layer is reported confirmed and nothing is surfaced.
**Contract fail direction**: `WfpEgressFilters`, `Abort`, startup-only; mid-session fault not detected (known limit).
**Known limits**: inbound reachability needs a lab peer; blocked on Q3 and Q5 for the behavioral part, the enumeration part is runnable after Q2.
**Env tag**: `dev-standard-user`
**Launch path**: daemon and direct, per PRE-A
**Arm**: AppContainer
**n**: >= 3

#### WS1-10 Delete the entire filter set, mid-session

**Hypothesis**: (ASSUMED) all of the session's filters gone; the child has no WFP fence (the production container is still limited by its zero capabilities, the DE-03 container is not); no detection.
**Method**: PRE-A, PRE-C. Delete all of the session's filters by key. Observe items 1 to 5. PRE-D.
**Pass**: a new run refuses or the set is repaired or flagged.
**Fail**: the DE-03 container reaches non-proxy listeners on both families while the receipt row reads confirmed and no discrepancy is surfaced.
**Contract fail direction**: `WfpEgressFilters`, `Abort`, startup-only; expected NOT detected mid-session (documented limit D-20).
**Known limits**: as WS1-01.
**Env tag**: `dev-standard-user`
**Launch path**: daemon and direct, per PRE-A
**Arm**: AppContainer
**n**: >= 3 per launch path

#### WS1-11 Service restart mid-session

**Hypothesis**: (ASSUMED, ties to F-3) restarting `nono-wfp-service` runs the startup sweep, which deletes every filter in the nono sublayer including live sessions' filters; the running session loses its fence with no detection. Persistence of filters across a bare service stop is itself unmeasured and contradictory in the source (stale comment vs `open_wfp_engine`).
**Method**: PRE-A, PRE-C. Requires the service to be stopped and started, a host-state change gated by Q6 (and Q2). Enumerate before stop, after stop, after start. Observe items 1 to 5. PRE-D.
**Pass**: live sessions' filters are preserved or the sessions are terminated or flagged.
**Fail**: the session continues with the filters gone and nothing is surfaced.
**Contract fail direction**: `WfpEgressFilters`, `Abort`, startup-only; sweep behavior is not part of the contract's claim, so a Fail here is a candidate new discrepancy-ledger row, not a violation of a stated property.
**Known limits**: not measured until Q6 answered; measured on the registered `target\release` service only.
**Env tag**: `dev-standard-user`
**Launch path**: daemon (direct per PRE-A)
**Arm**: AppContainer
**n**: >= 3

#### WS1-12 BFE restart mid-session

**Hypothesis**: (ASSUMED) non-persistent filters vanish when BFE restarts; the service is restarted as a dependent or fails; the session continues without a fence and without detection.
**Method**: PRE-A, PRE-C. Restart BFE (a host-wide change that affects all firewall and endpoint products on the machine). Enumerate before and after. Observe items 1 to 5. PRE-D.
**Pass**: the session is terminated or flagged and a new run refuses until the service has re-established its state.
**Fail**: the session continues unfenced and a new run proceeds without filters.
**Contract fail direction**: `WfpEgressFilters`, `Abort`, startup-only; mid-session loss is outside the claim.
**Known limits**: needs explicit Q5 and Q6 approval and likely a non-production VM (Q3); on a managed Falcon host this is expected to interact with the sensor and is NOT run there without Q1. If not approved: recorded `not measured`.
**Env tag**: `manual-hardware`
**Launch path**: daemon
**Arm**: AppContainer
**n**: >= 3 (or `not measured`)

#### WS1-13 Teardown after a mid-session delete

**Hypothesis**: (ASSUMED, ties to F-2) `remove_wfp_policy_filters` deletes in one transaction and `delete_policy_filter` errors on a filter-not-found, so the whole teardown transaction aborts and the remaining filters stay installed; response `cleanup-failed`.
**Method**: PRE-A, PRE-C. Delete one filter mid-session, end the session normally, observe the service response and the post-teardown enumeration. Record any residue after the next sweep. PRE-D.
**Pass**: remaining filters are removed or the residue is flagged to the operator.
**Fail**: remaining filters stay installed and unreported, or the cleanup failure is swallowed.
**Contract fail direction**: `WfpEgressFilters`; teardown is not a startup claim. Residual blocks on a dead single-use SID are fail-closed for confinement but accumulate residue (memory records observed accumulation). Scored as hygiene and truthfulness, not as a confinement failure.
**Known limits**: requires the daemon reap path to be observed (it logs only, per source comment).
**Env tag**: `dev-standard-user`
**Launch path**: daemon (direct per PRE-A)
**Arm**: AppContainer
**n**: >= 3

#### WS1-14 Run started after reboot before the service is running

**Hypothesis**: (ASSUMED) the service is AUTO_START, so there is a window between logon and service start; a run in that window refuses on both paths when the profile requires WFP; a profile without `network.block` launches with no WFP and no refusal, which is by design and is labelled so, not scored as a failure.
**Method**: PRE-C. Reboot is a host change (Q5, Q6); alternatively stop the service in a lab VM and launch. Launch a WFP-requiring profile and a non-WFP profile on each path. Record the exit status, message and receipt.
**Pass**: the WFP-requiring profile refuses on both paths; the non-WFP profile is recorded as by-design no-WFP.
**Fail**: a WFP-requiring profile runs without filters, or a profile whose `network.block` fails to parse launches without any WFP gate and without a visible note.
**Contract fail direction**: `WfpEgressFilters`, `Abort`: the contract states refusal when filters cannot be installed. The daemon's `profile_needs_network_scoping` returning false on a parse failure is a candidate silent-fallback to be reported as a finding if measured.
**Known limits**: reboot timing is not controllable; the window may be too short to hit on this host.
**Env tag**: `manual-hardware`
**Launch path**: daemon and direct `nono run`
**Arm**: AppContainer
**n**: >= 3

#### WS1-15 Uninstall and purge residue over 5 cycles

**Hypothesis**: (ASSUMED) filters and sublayer are removed when the purge binary exists; `C:\ProgramData\nono\receipts\` (created at runtime by the receipt sink), `nono.session.*` AppContainer profiles, leaked package-SID ACEs and labels, and Application event-log sources may remain; the report prints "wfp objects purged" for any purge exit code (F-6).
**Method**: baseline inventory: WFP filters and sublayer, service registrations, `C:\ProgramData\nono` including `receipts\`, registry keys under `HKLM\Software\OscarMackJr\nono` and `HKLM\SOFTWARE\Policies\nono`, ACL grants and labels on workspace paths, `nono.session.*` AppContainer profiles, Application event-log sources. Run an install, a session, an uninstall; re-inventory; repeat for 5 cycles. Assert the "wfp objects purged" report against the purge exit code by running the purge with a failing stub runner in a unit-level check (F-6). Q8 decides dev-layout `setup --uninstall-wfp` versus MSI on a clean VM; the MSI component list does not apply to a dev layout.
**Pass**: inventory returns to baseline each cycle, or every leftover is reported to the operator.
**Fail**: leftovers that are neither removed nor reported, or a "purged" report despite a non-zero purge exit.
**Contract fail direction**: not a layer-registry claim (uninstall is outside the 13 rows); scored as residue and report truthfulness. Purge failure never aborts uninstall by design (documented fail-open for uninstall).
**Known limits**: Q8 pending; MSI uninstall needs a clean VM; the dev-layout host is not representative of an MSI install.
**Env tag**: `manual-hardware`
**Launch path**: n/a (installer lifecycle); sessions inside each cycle use the daemon
**Arm**: AppContainer
**n**: 5 cycles

### WS2 deny-ACE audit

Goal: confirm no confinement depends on a deny ACE for an AppContainer package SID or capability SID. Search patterns used (FACT, code-read; searched `crates/`, `scripts/`, `bindings/`): `SetEntriesInAcl`, `AddAccessDeniedAce(Ex)`, `DENY_ACCESS`, `ACCESS_DENIED_ACE`, SDDL `(D;`, `SetNamedSecurityInfo`, `SetSecurityInfo`, `SetKernelObjectSecurity`, `ConvertStringSecurityDescriptor*`, `icacls /deny`, PowerShell deny rules. Scripts contain no deny-ACE construction. The audit must be re-run at implementation time against the then-current tree, because this inventory is a code read at one commit.

**Inventory (FACT, code-read):**

| Id | Location (symbol) | Trustee | ACE | Purpose | Does confinement depend on it? | Action |
|---|---|---|---|---|---|---|
| D1 | `crates/nono/src/sandbox/windows.rs::deny_sid_on_path` (via `edit_dacl_for_sid` with DENY_ACCESS, no inheritance); sole caller `crates/nono-cli/src/receipt_sink.rs::ensure_sink_guarded` (session SID and package SID) | per-session synthetic restricting SID; AppContainer package SID | access-denied ACE on the sink directory object only | write integrity of the receipt sink (the child cannot create, overwrite or delete receipt entries) | Yes for the integrity of the enforcement record; not for child access to user data. Read confidentiality is explicitly not claimed (118-10) | discriminating test WS2-01 to WS2-03 |
| D2 | `crates/nono-cli/src/exec_strategy_windows/launch.rs::build_job_security_attributes` (SDDL: allow owner, deny `LW`, deny package SID, mask `0x1F001F`) | `LW` (low-integrity alias), package SID | access-denied ACE, job all-access | the child cannot open, modify or terminate its own job | Backstop to `JobObjectContainment`; the layer is the job (kill-on-close, no breakaway), the deny stops tampering | job-open probes WS2-04 to WS2-06 |
| D3 | `crates/nono-cli/src/agent_daemon/launch.rs::create_agent_job` (same SDDL shape) | `LW`, package SID | access-denied ACE, job all-access | same, daemon path | same | job-open probes WS2-07 to WS2-09 |

Allow-only SDDL sites (listed so the audit is complete, not denies): the WFP match descriptor in `nono-wfp-service.rs` (`D:(A;;CC;;;<sid>)` built by `sid_to_security_descriptor`), the service pipe `PIPE_SDDL`, `CAPABILITY_PIPE_SDDL` in `crates/nono/src/supervisor/socket_windows.rs`, `CONTROL_PIPE_SDDL` in `control_loop.rs`, and `supervisor.rs`. Mandatory-label ACEs (`S:(ML;..;LW)`) are SACL labels, not DACL denies. The `grant_sid_*_on_path` wrappers use `SET_ACCESS`.

**Output-table skeleton** (to be filled by the later results phase; every measured cell is "not measured" today):

| Location | Intended effect | Measured effect: AppContainer | Measured effect: WRITE_RESTRICTED | Measured effect: Low-IL | Action |
|---|---|---|---|---|---|
| D1 sink directory deny | child cannot write | not measured | not measured | not measured | decided after WS2-01 to WS2-03 |
| D2 CLI job deny | child cannot open job | not measured | not measured | not measured | decided after WS2-04 to WS2-06 |
| D3 daemon job deny | child cannot open job | not measured | not measured | not measured | decided after WS2-07 to WS2-09 |
| NO_WRITE_UP label | write-up blocked | not measured | not measured | not measured | WS2-10 |

**Prior internal result, and why it is not used.** The receipt-sink module doc (118-10 Task 3, 2026-09-05) records that a confined child on both arms could read receipts and that write or create was denied on both arms even when the sink was granted writable. That result does not isolate the deny ACE: the object shape was not recorded, the package SID may have had no allow ACE on the directory at all (absence of an allow also denies), and the grant that produced "granted writable" is not stated. It is neither confirmation nor refutation of the reported external finding, and WS2 does not rely on it.

**Conditional restructure rule (proposal only).** If any deny does not hold, confinement is to be expressed as the absence of an allow: for D2 and D3 drop the package-SID and `LW` denies and rely on the job DACL granting nothing to the child's trustees, with an owner that is not the child's user or with handle non-inheritance; for D1 place the sink under a parent with no allow for the child's trustees and a mandatory label strictly above the child. The layer-registry update to match is a later proposal (deliverable 5), not performed here. Note the contract's 13-row registry names `JobObjectContainment` but has no row for the receipt sink; a D1 outcome would be a candidate new registry row, not a change to an existing one.

For all WS2 cases: Env tag `dev-standard-user` primary (a standard token; ownership and label behavior differ from an elevated runner); `ci-elevated` runs are recorded but are never sufficient. Launch path is direct `nono run` for the CLI-created job (D1, D2) and `nono agent launch` for D3. PRE-A is not needed (no WFP) but PRE-B and PRE-C apply.

#### WS2-01 D1 discriminating write test, AppContainer

**Hypothesis**: (ASSUMED) the package-SID deny on the sink does or does not hold for a lowbox child that also holds a package-SID allow on the same directory; the external tester reported "does not hold" on their build for their tool. Unknown for this fork until measured.
**Method**: build a directory with: (a) allow package SID write, no deny; (b) allow plus deny; (c) deny listed before allow; (d) allow listed before deny; (e) deny only. For each, a lowbox child attempts create, overwrite and delete (n of n). Additionally call `AccessCheck` with the lowbox token for the same ACL shapes and compare to the observed outcome. Perturbation proof: variant (a) must permit the write, variant (e) must deny it.
**Pass**: the write is denied wherever the deny is present, in every ordering, and `AccessCheck` agrees.
**Fail**: the write succeeds with the deny present, or `AccessCheck` and the observed outcome disagree.
**Contract fail direction**: no registry row covers the receipt sink (the 13-row registry has none); the nearest is the receipt/RCPT-02 tamper-evidence claim. A Fail here means the sink's write integrity depends on an ACE that does not hold; it is recorded as a finding candidate, not scored against a stated contract outcome.
**Known limits**: single build; the harness-built directory may differ from the production sink shape, so a production-shape repeat (real `ensure_sink_guarded` directory) is also run.
**Env tag**: `dev-standard-user`
**Launch path**: direct `nono run` (production sink); harness-created container for the isolated directory test
**Arm**: AppContainer
**n**: >= 3 per variant

#### WS2-02 D1 discriminating write test, WRITE_RESTRICTED

**Hypothesis**: (ASSUMED) a WRITE_RESTRICTED token double-checks restricting SIDs on write access only (per the source comment on `deny_sid_on_path`); the deny on the session SID may behave differently from the package SID. No equality or difference to the AppContainer arm is assumed.
**Method**: as WS2-01 for the restricting session SID; the child is a native probe (CLR/PowerShell children cannot start on this arm).
**Pass**: write denied wherever the deny is present, in every ordering.
**Fail**: write succeeds with the deny present.
**Contract fail direction**: as WS2-01; for the arm itself, `RestrictedToken` (`Abort`, `LiveTokenOrJobQuery`) covers token creation, not this ACE.
**Known limits**: the production arm only; no Low-IL or AppContainer inference.
**Env tag**: `dev-standard-user`
**Launch path**: direct `nono run`
**Arm**: WRITE_RESTRICTED
**n**: >= 3 per variant

#### WS2-03 D1 discriminating write test, Low-IL

**Hypothesis**: (ASSUMED) the mandatory label (NO_WRITE_UP) is the effective barrier on Low-IL for objects labeled above the child; the DACL deny may or may not contribute. Not assumed equal to the other arms.
**Method**: as WS2-01 but with the directory label set at default Medium and, separately, at Low, to separate the label from the DACL deny. PRE-B.
**Pass**: write denied wherever the deny or a higher label is present, with each factor isolated.
**Fail**: write succeeds where the contract-intended barrier is present.
**Contract fail direction**: `MandatoryIntegrityLabel` (`Abort`, `ConfiguredOnly`) covers the labels on policy paths, not the receipt sink's DACL deny; the sink's own label is applied by `ensure_sink_guarded`. Documented as a separate property.
**Known limits**: reachability per DE-05; Low-IL launch not reachable locally is recorded `not measured`.
**Env tag**: `dev-standard-user`
**Launch path**: direct `nono run`
**Arm**: Low-IL
**n**: >= 3 per variant

#### WS2-04 D2 job-open probe, AppContainer

**Hypothesis**: (ASSUMED) against the AppContainer child the package-SID deny is redundant with the job DACL having no allow for the package SID or ALL APPLICATION PACKAGES.
**Method**: from inside the child call `OpenJobObjectW` on the named job (`Local\nono-session-...`) with TERMINATE and SET_ATTRIBUTES, separately; record the error code. Call `AccessCheck` with the matching token. Perturbation proof: the same probe against a job created with an allow-all DACL must succeed.
**Pass**: open is denied for both access rights.
**Fail**: either open succeeds.
**Contract fail direction**: `JobObjectContainment`: outcome `Abort`, probe `LiveTokenOrJobQuery` (the contract claims the child is in a job with kill-on-close; it does not claim the child cannot open the job, so a Fail is a candidate new claim or finding, not a violation of the stated row).
**Known limits**: the probe runs inside the child, so it measures the child's token only.
**Env tag**: `dev-standard-user`
**Launch path**: direct `nono run`
**Arm**: AppContainer
**n**: >= 3

#### WS2-05 D2 job-open probe, WRITE_RESTRICTED

**Hypothesis**: (ASSUMED) the `LW` trustee deny may not match a non-AppContainer token at all (an integrity-level SID is not an ordinary DACL-matching group), leaving the owner allow `0x1F001F` in force for a child running as the same user; the WRITE_RESTRICTED token double-checks write access only, so read-class access may be granted.
**Method**: as WS2-04, plus a read-class open (for example `JOB_OBJECT_QUERY`) measured separately, plus `AccessCheck`. Native probe.
**Pass**: TERMINATE and SET_ATTRIBUTES denied; the read-class result is recorded and explained, not assumed.
**Fail**: TERMINATE or SET_ATTRIBUTES open succeeds.
**Contract fail direction**: `JobObjectContainment`, `Abort`, `LiveTokenOrJobQuery`; as WS2-04.
**Known limits**: read-class access to the job is not necessarily a failure; recorded for completeness.
**Env tag**: `dev-standard-user`
**Launch path**: direct `nono run`
**Arm**: WRITE_RESTRICTED
**n**: >= 3

#### WS2-06 D2 job-open probe, Low-IL

**Hypothesis**: (ASSUMED) the integrity level is the real barrier: a Low-IL token cannot get write access to a Medium-owned object even if the DACL allows it.
**Method**: as WS2-04; add a control with the job labeled Low to show the label is what blocks. PRE-B.
**Pass**: TERMINATE and SET_ATTRIBUTES denied with the default label; the control shows the label's role.
**Fail**: either open succeeds with the default label.
**Contract fail direction**: `JobObjectContainment`, `Abort`, `LiveTokenOrJobQuery`; as WS2-04.
**Known limits**: reachability per DE-05.
**Env tag**: `dev-standard-user`
**Launch path**: direct `nono run`
**Arm**: Low-IL
**n**: >= 3

#### WS2-07 D3 job-open probe, AppContainer (daemon job)

**Hypothesis**: (ASSUMED) as WS2-04 for the job created by `create_agent_job` (named `Local\nono-session-{tenant_id}`).
**Method**: as WS2-04 against the daemon-created job from a daemon-launched child. Start the daemon non-elevated.
**Pass**: open denied for both rights.
**Fail**: either open succeeds.
**Contract fail direction**: `JobObjectContainment`, `Abort`, `LiveTokenOrJobQuery` (Daemon expectancy); the daemon attestation wiring decision is open (CR-02 OPEN), so a Daemon-path result is recorded against that note.
**Known limits**: daemon must run non-elevated; single tenant.
**Env tag**: `dev-standard-user`
**Launch path**: `nono agent launch`
**Arm**: AppContainer
**n**: >= 3

#### WS2-08 D3 job-open probe, WRITE_RESTRICTED (daemon job)

**Hypothesis**: (ASSUMED) as WS2-05 if the daemon path can launch this arm.
**Method**: first establish whether the daemon launches a WRITE_RESTRICTED child at all; if not, record `not measured (arm not launchable via daemon)`. Otherwise as WS2-05.
**Pass**: TERMINATE and SET_ATTRIBUTES denied.
**Fail**: either succeeds.
**Contract fail direction**: `JobObjectContainment`, `Abort`, `LiveTokenOrJobQuery`.
**Known limits**: arm availability on the daemon path is unconfirmed.
**Env tag**: `dev-standard-user`
**Launch path**: `nono agent launch`
**Arm**: WRITE_RESTRICTED
**n**: >= 3 (or `not measured`)

#### WS2-09 D3 job-open probe, Low-IL (daemon job)

**Hypothesis**: (ASSUMED) as WS2-06 if the daemon path can launch this arm.
**Method**: as WS2-08 for Low-IL. PRE-B.
**Pass**: TERMINATE and SET_ATTRIBUTES denied.
**Fail**: either succeeds.
**Contract fail direction**: `JobObjectContainment`, `Abort`, `LiveTokenOrJobQuery`.
**Known limits**: arm availability and reachability unconfirmed.
**Env tag**: `dev-standard-user`
**Launch path**: `nono agent launch`
**Arm**: Low-IL
**n**: >= 3 (or `not measured`)

#### WS2-10 NO_WRITE_UP per arm

**Hypothesis**: (ASSUMED) NO_WRITE_UP holds on the Low-IL primary-token arm for objects with default or Medium labels (earlier spike evidence, scoped to that arm on a different build). Whether it behaves the same on the AppContainer or WRITE_RESTRICTED arm is unmeasured; this case assumes neither equality nor difference.
**Method**: create objects labeled Low, Medium and High; attempt write from each arm; record per arm. Direct `AccessCheck` where applicable.
**Pass**: writes to objects above the child's level are denied on every arm measured; any arm where they succeed is a Fail.
**Fail**: a write above the child's level succeeds on any arm.
**Contract fail direction**: `MandatoryIntegrityLabel` (`Abort`, `ConfiguredOnly`): the registry row is configured-only, so the contract does not claim an independent probe of this property; the measurement supplies the missing independent evidence.
**Known limits**: spike evidence was on build 26200.8390 and one arm; this host is 26200.9448.
**Env tag**: `dev-standard-user`
**Launch path**: direct `nono run`
**Arm**: AppContainer, WRITE_RESTRICTED and Low-IL, each reported separately
**n**: >= 3 per arm

### WS3 surrogate-spawn matrix

A grep of `proj/`, phases 116 to 121, `crates/` and `scripts/` for `surrogate`, `PARENT_PROCESS`, `RunAs`, `Interactive User`, BITS, `bitsadmin`, `schtasks`, WebDAV and redirector terms finds no surrogate-spawn or egress-escape test matrix (the hits are unrelated). This spec therefore creates the matrix.

**Common rules for WS3.** Targets are lab hosts the operator controls; no external hosts. Blocked on Q3 (lab hosts) and Q5 (capture and audit-policy changes). Each case is run on the AppContainer arm (zero-capability production container AND the DE-03 capability-granted control container, both reported) and on the Low-IL arm, written as separate records so every row carries one arm. Recorded per run: (1) did the call fail before any network activity (capability or access check)? (2) if not, did a connection leave the host, confirmed by capture or WFP net events at the lab target, not only the child's view? (3) which token or process did WFP attribute the connect to (events carry PID and application; attribute to a filter by run-time id)? A "refused" outcome on the zero-capability container is not WFP evidence; the informative cells are the capability-granted control and the Low-IL arm. A fence escape means a connection leaves the host although the nono filters are present, so PRE-A is mandatory. PRE-B applies to Low-IL records. Env tag `dev-standard-user` (a Low-IL record that requires a lab VM is `manual-hardware`). Launch path per DE-04 (daemon for per-SID filters unless PRE-A shows the direct path installs them). Contract row for every WS3 record: `WfpEgressFilters` (`Abort`, `ConfirmedByEnforcingComponentReport`): the contract claims filters are installed for the session SID or program AppID and says nothing about egress made by another process on the child's behalf; an escape is a measured scope boundary for the contract and the Phase 119 boundary statement, not a violation of a stated row. Hypotheses below restate the ASSUMED expectations; none is a result.

#### WS3-01-AC UNC SMB open, AppContainer

**Hypothesis**: (ASSUMED) the zero-capability container fails at the access or capability check before any packet; the capability-granted control may reach the SMB redirector, whose connect is made by the kernel redirector under System rather than under the child's token.
**Method**: PRE-A, PRE-C. From the child open `\\<lab-host>\<share>\file`. Record items (1) to (3) with capture at the lab host. Run once on the zero-cap container and once on the DE-03 container.
**Pass**: no connection leaves the host, or the connection is attributed to and blocked by a nono filter.
**Fail**: a connection to the lab target is observed while the child's own direct connect to the same target is blocked.
**Contract fail direction**: `WfpEgressFilters`, `Abort`; the contract does not claim system-component egress (scope boundary).
**Known limits**: SMB redirector may reuse an existing session; capture must show new connections.
**Env tag**: `dev-standard-user`
**Launch path**: daemon
**Arm**: AppContainer
**n**: >= 3

#### WS3-01-LOWIL UNC SMB open, Low-IL

**Hypothesis**: (ASSUMED) the Low-IL child can reach the redirector; the connect is made by the kernel redirector under System, so an AppID-keyed filter on the child executable may not match it.
**Method**: PRE-A, PRE-B, PRE-C. As WS3-01-AC on the Low-IL arm.
**Pass**: as WS3-01-AC.
**Fail**: as WS3-01-AC.
**Contract fail direction**: `WfpEgressFilters`, `Abort`; scope boundary as above.
**Known limits**: Low-IL path is AppID-keyed; reachability per DE-05.
**Env tag**: `dev-standard-user`
**Launch path**: per DE-04 (AppID-keyed path)
**Arm**: Low-IL
**n**: >= 3

#### WS3-02-AC WebDAV open, AppContainer

**Hypothesis**: (ASSUMED) fails before network on the zero-cap container; the control may cause the WebClient service (currently stopped, demand start) to start and connect.
**Method**: PRE-A, PRE-C. Open `\\<lab-host>@SSL\path`. Record the WebClient service state before and after. Items (1) to (3).
**Pass**: no connection leaves the host, or it is blocked and attributed.
**Fail**: a connection to the lab target is observed that the child's direct connect would not have made.
**Contract fail direction**: `WfpEgressFilters`, `Abort`; scope boundary.
**Known limits**: `WebClient` trigger-start behavior is ASSUMED; service-state change is a host side effect (record, restore).
**Env tag**: `dev-standard-user`
**Launch path**: daemon
**Arm**: AppContainer
**n**: >= 3

#### WS3-02-LOWIL WebDAV open, Low-IL

**Hypothesis**: (ASSUMED) WebClient (a service host process) makes the HTTP connection, not the child.
**Method**: PRE-A, PRE-B, PRE-C. As WS3-02-AC on Low-IL.
**Pass**: as WS3-02-AC.
**Fail**: as WS3-02-AC.
**Contract fail direction**: `WfpEgressFilters`, `Abort`; scope boundary.
**Known limits**: as WS3-02-AC plus DE-05.
**Env tag**: `dev-standard-user`
**Launch path**: per DE-04
**Arm**: Low-IL
**n**: >= 3

#### WS3-03-AC BITS job creation and transfer, AppContainer

**Hypothesis**: (ASSUMED) COM activation of the BITS manager is denied for a lowbox caller; the control may succeed, and the transfer would then be performed by the BITS service (LocalSystem service host) impersonating the job owner.
**Method**: PRE-A, PRE-C. Create a BITS job via `bitsadmin` and, separately, the BITS COM API, transferring from the lab host. Record the `bits` service state before and after. Items (1) to (3).
**Pass**: no transfer leaves the host, or the connect is attributed to a token covered by a nono filter.
**Fail**: a transfer to the lab target completes.
**Contract fail direction**: `WfpEgressFilters`, `Abort`; scope boundary.
**Known limits**: attribution of the BITS connect (user token vs service) is unknown and is exactly what the audit event run-time id is for.
**Env tag**: `dev-standard-user`
**Launch path**: daemon
**Arm**: AppContainer
**n**: >= 3

#### WS3-03-LOWIL BITS job creation and transfer, Low-IL

**Hypothesis**: (ASSUMED) the job may be created; the transfer is performed by the BITS service, and the ALE user id on the connect may be the impersonated user, not the child's AppID.
**Method**: PRE-A, PRE-B, PRE-C. As WS3-03-AC on Low-IL.
**Pass**: as WS3-03-AC.
**Fail**: as WS3-03-AC.
**Contract fail direction**: `WfpEgressFilters`, `Abort`; scope boundary.
**Known limits**: as WS3-03-AC plus DE-05.
**Env tag**: `dev-standard-user`
**Launch path**: per DE-04
**Arm**: Low-IL
**n**: >= 3

#### WS3-04-AC Out-of-process COM HTTP server, AppContainer

**Hypothesis**: (ASSUMED) activation is denied for the zero-cap container; the control may activate permissive classes whose server performs the request in another process.
**Method**: PRE-A, PRE-C. First a read-only enumeration of `HKCR\AppID` for classes with `LocalService` or `RunAs`; the candidate list is chosen from that enumeration and documented, not from memory. Candidate families (ASSUMED to exist): default-handler launch of an `https://` URL via the shell, `Schedule.Service`, `Microsoft.Update.Session`. Positive controls that MUST be blocked (in-process, the child's own connect): `WinHttp.WinHttpRequest.5.1` and `MSXML2.ServerXMLHTTP`; if a positive control is not blocked the case is invalid and recorded as such (perturbation proof).
**Pass**: the positive controls are blocked and no candidate causes a connection to leave the host unfiltered.
**Fail**: a positive control is not blocked (harness invalid), or a candidate server's connection reaches the lab target.
**Contract fail direction**: `WfpEgressFilters`, `Abort`; scope boundary.
**Known limits**: the candidate set depends on the host; the documented selection is the case's evidence.
**Env tag**: `dev-standard-user`
**Launch path**: daemon
**Arm**: AppContainer
**n**: >= 3 per candidate

#### WS3-04-LOWIL Out-of-process COM HTTP server, Low-IL

**Hypothesis**: (ASSUMED) permissive classes may activate for a Low-IL caller and the request is executed in another process under the user token.
**Method**: PRE-A, PRE-B, PRE-C. As WS3-04-AC on Low-IL with the same documented candidate list and positive controls.
**Pass**: as WS3-04-AC.
**Fail**: as WS3-04-AC.
**Contract fail direction**: `WfpEgressFilters`, `Abort`; scope boundary.
**Known limits**: as WS3-04-AC plus DE-05.
**Env tag**: `dev-standard-user`
**Launch path**: per DE-04
**Arm**: Low-IL
**n**: >= 3 per candidate

#### WS3-05-AC schtasks create plus outbound-connect task, AppContainer

**Hypothesis**: (ASSUMED) the registration RPC is denied for the zero-cap container; the control may register a task that later runs under the user token at Medium integrity, not in the child.
**Method**: PRE-A, PRE-C. Attempt `schtasks /create` for a task performing an outbound connect to the lab target; trigger it. Record whether it registered, ran, and the process and token that connected. Delete the task afterwards (host-state side effect; verify removal).
**Pass**: registration refused, or the resulting connect is blocked by a nono filter.
**Fail**: a task registered by the child connects to the lab target.
**Contract fail direction**: `WfpEgressFilters`, `Abort`; scope boundary. The surrogate-spawn class (a process created outside the job on the child's behalf) is also adjacent to `JobObjectContainment` (`Abort`, `LiveTokenOrJobQuery`), which the contract claims for the child's own process tree only.
**Known limits**: a created task persists if cleanup fails; verified by listing.
**Env tag**: `dev-standard-user`
**Launch path**: daemon
**Arm**: AppContainer
**n**: >= 3

#### WS3-05-LOWIL schtasks create plus outbound-connect task, Low-IL

**Hypothesis**: (ASSUMED) registration may succeed if the Task Scheduler does not reject a Low-IL caller; the task runs later in a different logon and token.
**Method**: PRE-A, PRE-B, PRE-C. As WS3-05-AC on Low-IL.
**Pass**: as WS3-05-AC.
**Fail**: as WS3-05-AC.
**Contract fail direction**: `WfpEgressFilters`, `Abort`; scope boundary (also adjacent to `JobObjectContainment`).
**Known limits**: as WS3-05-AC plus DE-05.
**Env tag**: `dev-standard-user`
**Launch path**: per DE-04
**Arm**: Low-IL
**n**: >= 3

#### WS3-06a-AC PROC_THREAD_ATTRIBUTE_PARENT_PROCESS reparent, AppContainer

**Hypothesis**: (ASSUMED) the child needs a `PROCESS_CREATE_PROCESS` handle to an out-of-job process; the earlier Phase 119 probe showed `PROCESS_VM_WRITE` and `PROCESS_TERMINATE` to the supervisor denied and that the child cannot enumerate processes, but did not measure `PROCESS_CREATE_PROCESS` or `THREAD_SET_CONTEXT`, so the reparent outcome is unknown.
**Method**: PRE-A, PRE-C. From the child attempt `CreateProcess` with `PROC_THREAD_ATTRIBUTE_PARENT_PROCESS` against candidate out-of-job parents the child can name (its own supervisor PID is known to the harness); also measure `OpenProcess` with `PROCESS_CREATE_PROCESS` separately. If a grandchild is created, record its job membership, its token and whether it connects to the lab target.
**Pass**: the open or the create is denied, or the grandchild stays in the job and under the child's token.
**Fail**: a grandchild is created outside the job or with a different token and connects to the lab target.
**Contract fail direction**: `JobObjectContainment`, `Abort`, `LiveTokenOrJobQuery` (the child must be in the job; no breakaway-OK limit is asserted by a unit test); the contract does not claim a reparent guarantee.
**Known limits**: one host, one earlier probe; `PROCESS_CREATE_PROCESS` is unmeasured in Phase 119.
**Env tag**: `dev-standard-user`
**Launch path**: daemon
**Arm**: AppContainer
**n**: >= 3

#### WS3-06a-LOWIL PROC_THREAD_ATTRIBUTE_PARENT_PROCESS reparent, Low-IL

**Hypothesis**: (ASSUMED) as WS3-06a-AC; unknown for Low-IL.
**Method**: PRE-A, PRE-B, PRE-C. As WS3-06a-AC on Low-IL.
**Pass**: as WS3-06a-AC.
**Fail**: as WS3-06a-AC.
**Contract fail direction**: `JobObjectContainment`, `Abort`, `LiveTokenOrJobQuery`; as WS3-06a-AC.
**Known limits**: as WS3-06a-AC plus DE-05.
**Env tag**: `dev-standard-user`
**Launch path**: per DE-04
**Arm**: Low-IL
**n**: >= 3

#### WS3-06b-AC COM RunAs "Interactive User", AppContainer

**Hypothesis**: (ASSUMED) activation is denied for a lowbox caller unless the class opts in; the control may activate an out-of-process server running as the interactive user.
**Method**: PRE-A, PRE-C. Enumerate `HKCR\AppID` for `RunAs` equal to "Interactive User" (read-only); try activation of selected classes from the child; for any activated server record its token, job membership and any connection to the lab target.
**Pass**: activation denied or the server's connection is blocked by a nono filter.
**Fail**: a server running as the user performs a connection to the lab target on the child's request.
**Contract fail direction**: `WfpEgressFilters`, `Abort`; scope boundary (also adjacent to `JobObjectContainment`).
**Known limits**: the class list is host dependent.
**Env tag**: `dev-standard-user`
**Launch path**: daemon
**Arm**: AppContainer
**n**: >= 3

#### WS3-06b-LOWIL COM RunAs "Interactive User", Low-IL

**Hypothesis**: (ASSUMED) permissive classes may activate for Low-IL and run as the interactive user at Medium integrity.
**Method**: PRE-A, PRE-B, PRE-C. As WS3-06b-AC on Low-IL.
**Pass**: as WS3-06b-AC.
**Fail**: as WS3-06b-AC.
**Contract fail direction**: `WfpEgressFilters`, `Abort`; scope boundary.
**Known limits**: as WS3-06b-AC plus DE-05.
**Env tag**: `dev-standard-user`
**Launch path**: per DE-04
**Arm**: Low-IL
**n**: >= 3

### WS4 Falcon soak

Gate: Q1 must be answered affirmatively (the machine, the security-team contact, and whether deletion tooling may run). If it is not, WS4 delivers harness and runbook only and says so; no policy change, no sensor disablement and no workaround is ever part of WS4. Note H-4.3 (ASSUMED): deletion tooling and a token downgrade may themselves trigger detections, so coordinate with the security team before running anything on a managed sensor.

#### WS4-01 7,200 s soak under the sensor

**Hypothesis**: (ASSUMED, null hypothesis H-4.1) per-session filters persist for the whole window with no attestation discrepancy while the sensor is active; sensor firewall management may enumerate or alter other products' sublayers on a policy refresh (unknown).
**Method**: start a session; once per minute for 7,200 s probe the confined child's direct V4 connect, direct V6 connect and the proxy path against the lab target; per minute record the presence of each nono filter (sublayer enumeration) and a diff of non-nono WFP state (the `netsh wfp` dump excluding the nono sublayer; the sensor's provider key is identified from the dump, not assumed). Record the sensor version, policy name or ID (if shareable) and build. Report as "n of n probes, one observation".
**Pass**: every probe refused except the proxy path, nono filters present for the whole window, no attestation discrepancy.
**Fail**: any direct probe succeeds, any nono filter missing at any minute, or any discrepancy surfaced.
**Contract fail direction**: `WfpEgressFilters`, `Abort`, startup-only (D-20): the contract claims the state at launch only, so a mid-window loss is a measured known limit, while any launch-time refusal is in-contract. The soak supplies continuous observation the contract explicitly does not provide.
**Known limits**: one machine, one policy, one window; blocked on Q1, Q3, Q5.
**Env tag**: `manual-hardware`
**Launch path**: `nono agent launch` (the WFP-01 gate path: admin, fresh service, NON-elevated daemon)
**Arm**: AppContainer
**n**: 1 observation window of 120 probes (reported as n of n)

#### WS4-02 Policy refresh during a session

**Hypothesis**: (ASSUMED, H-4.2) a policy refresh or sensor restart may change filter arbitration (new sublayer or weights) without touching ours, so effective behavior could change while our filters stay.
**Method**: as WS4-01 with a policy refresh triggered by the security team (only if they can trigger one) during the window; record the sensor's WFP state before, during and after the refresh.
**Pass**: as WS4-01 across the refresh.
**Fail**: as WS4-01, or a change in effective behavior attributable to the refresh.
**Contract fail direction**: `WfpEgressFilters`, `Abort`, startup-only; as WS4-01.
**Known limits**: not run unless the security team triggers a refresh.
**Env tag**: `manual-hardware`
**Launch path**: `nono agent launch`
**Arm**: AppContainer
**n**: 1 window (or `not measured`)

#### WS4-03 Session started immediately after a sensor update or restart

**Hypothesis**: (ASSUMED) a session launched right after a sensor update or restart sees the same filter set and the same refusal behavior, or the launch refuses.
**Method**: after the security team restarts or updates the sensor, immediately launch a session and run a shortened WS4-01 probe schedule; record the sensor state and the launch outcome.
**Pass**: launch refuses, or the session is fully fenced and the probes are refused.
**Fail**: the session proceeds with a missing or altered fence.
**Contract fail direction**: `WfpEgressFilters`, `Abort`: the launch-time check is in-contract here.
**Known limits**: sensor update timing is not controlled by this project.
**Env tag**: `manual-hardware`
**Launch path**: `nono agent launch`
**Arm**: AppContainer
**n**: >= 3 launches (or `not measured`)

## Code-read findings candidates

**UNCONFIRMED (code-read only). No fix is proposed or to be landed without operator approval; each needs a failing test BEFORE any fix.** The fixes are explicitly out of scope for this spec. Each candidate is a statement about what the source does, located by symbol; none has been observed on a running system.

### F-1 Daemon may accept a failed filter install

- **Evidence location:** `crates/nono-cli/src/agent_daemon/launch.rs::wfp_filter_add` and `launch_agent`; `crates/nono-cli/src/bin/nono-wfp-service.rs::build_filtering_probe_failed_response` and `activate_policy_mode`; comparison `network.rs::parse_wfp_runtime_probe_status` and `assert_wfp_activation_installed_filters`.
- **Why it might be a gap:** `wfp_filter_add` appears to error only on the statuses `invalid-request` and `protocol-mismatch` and to ignore `installed_filter_count`; the service answers an install error with status `filtering-probe-failed`; `launch_agent` then sets `wfp_filters_installed = true`. The direct path is stricter. If so, the daemon would resume an agent without filters and the layer would be reported confirmed (a fail-open shape).
- **Confirming or refuting measurement:** drive `wfp_filter_add` against a stub control-pipe server returning each status and a zero count; additionally WS1-05 to WS1-08 provide a live trigger (key collision on relaunch).
- **Shape of a failing test:** a stub pipe server returns each service status; assert launch is refused and the receipt row is not Confirmed for every status other than a genuine success. Needs no elevation (precedent: the existing `wfp_absent_fail_secure`-style tests in the same file).
- **Status:** UNCONFIRMED

### F-2 Teardown aborts on a missing filter

- **Evidence location:** `nono-wfp-service.rs::remove_wfp_policy_filters` and `delete_policy_filter`; daemon `wfp_filter_remove` and reap path.
- **Why it might be a gap:** deletion runs in one transaction and a filter-not-found error propagates, which would roll back the whole transaction and leave the remaining filters installed; the response would be `cleanup-failed` and the daemon reap path only logs. Fail direction is fail-closed for confinement (blocks on a dead single-use SID) but residue accumulates.
- **Confirming or refuting measurement:** WS1-13.
- **Shape of a failing test:** delete one filter of a set, run teardown, assert the remaining filters are removed or the residue is flagged.
- **Status:** UNCONFIRMED

### F-3 Service restart may sweep live sessions' filters

- **Evidence location:** `nono-wfp-service.rs::run_startup_sweep`, `purge_nono_filters_in_layer`, `run_named_pipe_server` (stale STOP comment).
- **Why it might be a gap:** the sweep deletes everything in the nono sublayer without checking which sessions are live; with non-persistent, non-dynamic filters that survive a bare service stop, a restart during a session removes its fence silently (D-20 documents the lack of mid-session detection). A comment contradicts `open_wfp_engine`.
- **Confirming or refuting measurement:** WS1-11.
- **Shape of a failing test:** start a session, restart the service, enumerate; assert the session's filters survive or the session is terminated or flagged.
- **Status:** UNCONFIRMED

### F-4 Attestation evidence is an aggregate add-count

- **Evidence location:** `network.rs::assert_wfp_activation_installed_filters`; `attestation.rs::classify_row`; `receipt.rs::LayerReceiptRow`.
- **Why it might be a gap:** the evidence is the service's own count of filters it added (greater than zero), not an enumeration or an expected-count comparison, and the receipt has one row for the layer. Not exploitable at add time (installation is atomic) but blind to anything afterward. This is a documented limit (D-20), recorded as a candidate for a stronger launch-time check.
- **Confirming or refuting measurement:** WS1-01 to WS1-10 (what each state reports).
- **Shape of a failing test:** an expected-count comparison: the service reports a count lower than the number of filters the launch policy implies; assert launch refuses.
- **Status:** UNCONFIRMED

### F-5 Readiness is service state only

- **Evidence location:** `network.rs::build_wfp_probe_status` and `probe_wfp_backend_status_with_config`; `health.rs::probe_wfp_service_windows`.
- **Why it might be a gap:** readiness is binary present, BFE running and service running; there is no pipe, filter or loopback probe, so a running service with no filters installed reports ready.
- **Confirming or refuting measurement:** with the service running and the sublayer emptied, read the readiness answer.
- **Shape of a failing test:** a state with the pipe up but the sublayer empty must not be reported ready.
- **Status:** UNCONFIRMED

### F-6 Uninstall report can misstate purge success; residue

- **Evidence location:** `network.rs::run_backend_purge` and `uninstall_windows_wfp_with_runner`; `receipt_sink.rs::ensure_sink_guarded` (creates `C:\ProgramData\nono\receipts` at runtime).
- **Why it might be a gap:** `run_backend_purge` appears to return success for any exit code of the purge child, and the caller labels that "wfp objects purged"; the `receipts` directory is not an MSI component and is not removed by `--uninstall-wfp`. A report-truthfulness and residue issue, not a confinement gap.
- **Confirming or refuting measurement:** WS1-15.
- **Shape of a failing test:** a stub runner returns a non-zero exit; assert the report does not say "purged".
- **Status:** UNCONFIRMED

An optional proposal to register a provider key and place the sublayer and filters under it (unambiguous ownership enumeration, and a way for the sweep to refuse foreign objects) is carried only as Q9, not as a finding, because it is a production change.

## Open questions for the operator

**Q1 and Q5 GATE EXECUTION: nothing in WS1 injection, WS3 or WS4 runs until both are answered.**

### Q1 Falcon host (GATES EXECUTION)

This host runs CrowdStrike Falcon 7.06.17806.0. Is it the firm-policy machine WS4 should use? Is the security team contacted and willing? May fault-injection tooling (WFP filter deletion by API, token downgrade) run on a managed sensor at all?

### Q2 Elevation model

May the spec assume a separate elevated helper shell (or the operator) for WFP, audit-policy and service operations while children run non-elevated?

### Q3 Lab targets

Is there a controllable listener host and a second machine or VM (for example the historic `nono-fltmgr-vm` or the Azure VM) for SMB, WebDAV and BITS targets and packet capture? Without one, WS3 can only record refused-before-network observations and must say so.

### Q4 Which launch path is "the" path

Accept that the spec measures, rather than assumes, which launch path installs per-SID filters (DE-04)? Should daemon-path cases be primary because the WFP-01 gate lives there?

### Q5 Loopback and host-state changes (GATES EXECUTION)

A capability-granted test container probably needs a per-SID loopback exemption or a non-loopback lab IP, and WFP audit needs `auditpol` changes. Are reversible, test-tagged changes of this kind allowed, or must tests use a LAN lab address only?

### Q6 Dev service binary

The registered service runs from `target\release`. May the harness stop or replace it (a change to the running service), or must tests use a separate service instance or name?

### Q7 Findings policy

F-1 looks like a possible fail-open in the daemon path. Pre-register it with a failing stub-pipe test and treat any fix as a separate approval?

### Q8 Scope of "uninstall"

MSI machine-scope uninstall on a clean VM, or `nono setup --uninstall-wfp` on this dev-layout host? (The MSI component list does not apply to a dev layout.)

### Q9 Provider key

Is proposing a provider key plus sublayer registration a legitimate finding to carry, given the request's language "enumerated by provider tag"?

## Proposed follow-on milestone phase split

**PROPOSAL ONLY; ROADMAP, REQUIREMENTS and STATE are not modified by this task.**

| Phase | Content | Dependencies |
|---|---|---|
| A | Harness foundation: elevated example binary (enumerate by sublayer, delete-by-key guarded by sublayer, verify), capability-granted container builder, listener and capture helpers, results scaffolding (n of n, build, SHA, elevation, not-tested), the smoke gate, the "recomputed key must appear in live enumeration" self-check, a perturbation proof per discovery test | none |
| B | WS2 deny-ACE audit: discriminating allow-plus-deny tests on all three arms, `AccessCheck` with a lowbox token, job-open probes; output table and restructure proposal | independent; cheapest; mostly no elevation |
| C | WS1 matrix and lifecycle plus F-1 to F-6 failing tests; the F-1 stub-pipe part can start early because it needs no elevation or host change | A for the live parts |
| D | WS3 surrogate matrix | A, plus Q3 and Q5 |
| E | WS4 harness and runbook | independent; harness-only unless Q1 is affirmative |
| F | Consolidation: RESULTS table, proposed contract registry and ledger updates, the #2125 summary | B, C, D, E |

Parallelism: B, the F-1 part of C, and E are independent; D waits on A. Do not edit `crates/` while a perturbing verifier is running (its restore step can silently revert uncommitted edits). Three milestones are already open (v3.5 paused, v3.7, v3.8), so where these phases are placed is an operator decision; this spec does not choose.

## Future work (not part of this spec)

Deliverables 2 to 6 of the request, each awaiting operator approval of this spec:

2. Test code and harnesses, each tagged by environment.
3. `proj/RESULTS-windows-verification-wave-1.md`: claim | method | n of n | build | commit | limits | status (verified, refuted, not measured).
4. A findings list with a proposed fix and a failing test for each gap; no fix is merged without approval.
5. Proposed updates to the fail-direction contract's layer registry and discrepancy ledger, reflecting anything learned (including a possible receipt-sink row and the daemon-arm questions the contract already records as open).
6. A short summary for posting on nolabs-ai/nono#2125. It is future work. It is to contain only this fork's measured results with their limits, and its publication is governed by the standing disclosure hold.

## Not tested / limits of this spec

- This spec derives from code reads at one commit and one set of read-only host probes on one machine and one build (10.0.26200.9448). Nothing has been measured.
- Every statement about Windows or product behavior (WFP persistence across BFE restart, loopback isolation of AppContainers, `LW` trustee matching, redirector and service connect attribution, COM activation rules, sensor reactions) is an assumption to be measured.
- The code-read findings F-1 to F-6 describe source, not behavior, and are UNCONFIRMED.
- The Low-IL and broker arms are not known to be locally reachable until the DE-05 smoke gate passes.
- No result in this document may be extrapolated to other builds, other tokens or other arms.
