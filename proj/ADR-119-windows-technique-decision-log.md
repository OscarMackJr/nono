# ADR-119: Windows State-of-the-Art Technique Decision Log

**Status: Accepted**
**Phase:** 119 — Security-Model Boundary Statement + State-of-the-Art Decision Log
**Date:** 2026-09-08
**Authors:** Phase 119 execution

---

## Context

`.planning/NONO_WINDOWS_DESIGN_REVIEW_FUTURE_PHASE_v0.1.md` §4, "Techniques From The State Of
The Art Worth Evaluating," names six Windows isolation techniques the fork does not use today
and states the review's own test for what this document must do:

> "None of these is a 1.0 requirement. The value of the review is a written 'considered,
> deferred, because —' for each, so the 1.0 security model is a set of decisions rather than a
> set of omissions."

The six techniques, verbatim from §4: Windows Sandbox / Windows Server Containers (HCS);
Restricted User Mode / Protected Process Light (PPL); Windows Filtering Platform (WFP) ALE
layers beyond connect-time; Event Tracing for Windows (ETW) as an enforcement-adjacent signal;
AppContainer capability profiles as positive grants; WDAC (Windows Defender Application Control)
for exec gating.

This document rules each one in or out, with reasoning grounded in this tree's actual current
state (not memory, not aspiration) and a named condition that would reopen the ruling. A ruling
that cannot distinguish "considered and rejected" from "nobody thought about this" is exactly the
failure this document exists to prevent (Phase 119's own T-119-02 threat: a written ruling that
overstates the fork's current coverage is itself a security-claim spoofing risk).

**Correction to CONTEXT's own scouting note:** `119-CONTEXT.md`'s `<canonical_refs>` section
flagged `.planning/NONO_WINDOWS_DESIGN_REVIEW_FUTURE_PHASE_v0.1.md` as "currently UNTRACKED in
git" at context-gathering time. That is no longer accurate: `git log --oneline -- .planning/NONO_WINDOWS_DESIGN_REVIEW_FUTURE_PHASE_v0.1.md`
shows it was committed at `c81f60f4` ("docs: start milestone v3.7 Composite Integrity +
Tool-Sandbox Disposition"), re-verified during this plan's execution (2026-09-08). It is tracked
and citable on any machine with this branch checked out.

The PPL ruling below (§2) cites a live measurement obtained during this phase's own execution
(Plan 119-02), recorded in full at
`.planning/phases/119-security-model-boundary-statement/119-D08-PPL-PROBE-RESULT.md` §9. That
file's §9 is the only section this ADR cites — §§1-8 document a blocker (`GetLastError=203`,
`nono-shell-broker`'s `CreateProcessW(AppContainer)` failing for every confined child on this
host) that was root-caused and fixed (`497fc687`,
`.planning/debug/resolved/broker-appcontainer-spawn-203.md`) before the measurement in §9 could
be taken. §8 formally withdraws an earlier, broader "host-level defect" conclusion that §1-8 drew
before the environment-variable root cause was found; that withdrawal is historical record, not a
claim this ADR relies on.

---

## 1. Windows Sandbox / Windows Server Containers (HCS)

**Verdict: Ruled OUT.**

**Reasoning.** A repo-wide grep for `Windows Sandbox`, `HCS`, `HostComputeService`, and `Server
Container` across `crates/` returns zero hits — the fork has never begun building on the Host
Compute Service surface. §4 frames HCS as "a stronger boundary than integrity levels for the
highest-sensitivity tool runs" and explicitly scopes the question to whether "a 'strong
isolation' tier belongs in the model for untrusted tools," not whether HCS is superior to the
fork's existing model in the abstract. The fork's existing per-run AppContainer + WFP + Job
Object composition (`crates/nono/src/sandbox/windows.rs`,
`crates/nono-cli/src/exec_strategy_windows/`) already delivers kernel-enforced process,
filesystem, and network isolation for every confined launch, at a cost the project's own
constraints treat as non-negotiable: "Zero startup latency must be maintained for the Windows
backend" (`CLAUDE.md`, Project → Constraints). HCS-class isolation (a full VM or
Windows-Server-Container host stack) is heavyweight by construction — §4's own word — and no
workload in this tree today needs isolation stronger than what AppContainer + WFP already
provides; nono confines pre-selected tool invocations (compilers, package managers, agent CLIs),
not arbitrary untrusted native code where a kernel-exploit-class escape from AppContainer would
be the live threat HCS specifically defends against.

**Reversal trigger: a workload requiring isolation stronger than AppContainer + WFP + Job Object
can express is identified.** If a future confined workload needs to run genuinely untrusted
native code where an AppContainer/Low-IL escape (not merely a filesystem or network policy gap)
is the live threat — for example, executing binaries from an unverified supply chain rather than
a locally-installed, user-selected tool — that is a different threat class than anything the
fork's per-run token model defends against, and HCS's stronger, heavier boundary would need to be
re-evaluated against the zero-startup-latency constraint on its own merits.

---

## 2. PPL / Restricted User Mode (supervisor self-protection)

**Verdict: Ruled OUT for now, on measured (not reasoned) evidence — with a named, unmeasured gap.**

**What was measured, and how.** §4 frames this technique specifically: "Not for sandboxing the
target, but for protecting *nono's own supervisor* from the process it contains — a contained
process that can tamper with its supervisor is a containment escape." Before this phase, no code
in the tree gave the supervisor any explicit self-protection — a repo-wide grep for
`PROCESS_VM_WRITE`, `SetThreadContext`, `ProcessProtectionLevelInformation`, and
`PROTECTION_LEVEL` returns zero hits, and every existing `OpenProcess` call site in the tree
requests only read-oriented access, with one unrelated exception
(`crates/nono-cli/src/hook_runtime_windows.rs:492`, a hook-runtime self-check, not supervisor
hardening). Asserting from Windows Mandatory Integrity Control (MIC) theory that a Low-IL child
"cannot" open a Medium-IL supervisor for write access would be exactly the honesty gap this phase
exists to prevent — so Plan 119-02 built a probe binary and ran it as a confined child under the
`WindowsTokenArm::BrokerLaunchNoPty` arm (a per-run AppContainer/lowbox child, Low integrity,
spawned by `nono-shell-broker.exe` at Medium integrity, itself spawned by the Medium-IL `nono.exe`
supervisor) and recorded what actually came back.

**The measured result (`119-D08-PPL-PROBE-RESULT.md` §9.2, quoted verbatim):**

```
Supervisor PID     : 8492 (UNVERIFIED - parent pid from this process's own snapshot entry; the process is not visible in the snapshot, so its image name and integrity RID could NOT be read)

  PROCESS_VM_WRITE             : DENIED (OpenProcess(PROCESS_VM_WRITE) on supervisor pid 8492 (win32 status 5, 0x00000005))
  PROCESS_TERMINATE            : DENIED (OpenProcess(PROCESS_TERMINATE) on supervisor pid 8492 (win32 status 5, 0x00000005))
  OpenThread(SET_CONTEXT)      : NOT ATTEMPTED (no thread owned by the supervisor pid was found in the TH32CS_SNAPTHREAD snapshot - OpenThread was NEVER CALLED, so this is a discovery failure, not a measured denial)
```

Win32 status `5` is `ERROR_ACCESS_DENIED` in both denied cases. The confined child was spawned
under the `BrokerLaunchNoPty` arm (`crates/nono-cli/src/exec_strategy_windows/launch.rs:1394-1437`,
`select_windows_token_arm`), confirmed both by the code path's deterministic selection for the
`nono-ts-default` profile (`windows_low_il_broker: true`,
`crates/nono-cli/data/policy.json:997-1014`) and by the transcript's own
`broker: AppContainer profile registered` / `token/AppContainer setup complete app_container=true`
lines, which per `crates/nono-shell-broker/src/main.rs:84-88` only appear on that arm.

**What this ruling MAY claim, per `119-D08-PPL-PROBE-RESULT.md` §9.4:** as measured fact, a
confined AppContainer child under `BrokerLaunchNoPty` was denied both `PROCESS_VM_WRITE` and
`PROCESS_TERMINATE` handles to its immediate supervisor, `win32 status 5` in both cases, and it
could not enumerate the process list at all (its own `CreateToolhelp32Snapshot` view contained
effectively only itself — it could read its own `th32ParentProcessID`, 8492, but that PID never
appeared as its own snapshot entry, so the parent's image name and integrity RID could not be
confirmed).

**What this ruling MUST NOT claim:** that thread-context hijack is blocked.
`OpenThread(THREAD_SET_CONTEXT)` was **never called** — no thread owned by the supervisor PID was
discoverable in the confined child's process-thread snapshot, so the access attempt itself never
happened. This is a discovery failure, not a measured denial, and treating it as "all three
denied" would be the exact over-claim `119-D08-PPL-PROBE-RESULT.md` §9.3 records the probe's
first version making and then correcting (`AccessOutcome::NotAttempted` was added specifically so
this distinction could not be lost again).

**Scope limits carried forward from §9.4, verbatim in substance:**
- `THREAD_SET_CONTEXT` is unmeasured on this arm — a gap, not a denial.
- The target process's integrity level was never confirmed by this probe (the confined child
  could not read it); the target is the direct parent structurally (`nono-shell-broker.exe`), but
  that identity is inferred, not observed from inside the confined process.
- `PROCESS_QUERY_INFORMATION`-class READ access was never probed at all — this ruling speaks only
  to write-oriented access (`PROCESS_VM_WRITE`, `PROCESS_TERMINATE`).
- Single host, single run — no second Windows machine was available this session, so
  host-generality is inference, not measurement (per D-12's blast-radius discipline).

**Reasoning for "ruled out for now."** The fork ships no explicit PPL request, no
`SetProcessMitigationPolicy` hardening, and no restricted self-DACL for the supervisor process.
The only barrier measured is Windows' own implicit MIC `NO_WRITE_UP` policy on process objects,
which the fork did not build and has not itself asserted anywhere in code. The two write-oriented
access attempts that were measured were both denied — a real, positive result, not a null result
— and it was obtained specifically to avoid asserting the MIC model from theory. Given that
result, adding explicit PPL protection on top of an already-denying implicit boundary is not
justified today; the marginal security gain of an explicit PPL request over the measured
`NO_WRITE_UP` denial is unclear without evidence that today's implicit boundary is insufficient,
and the unmeasured `THREAD_SET_CONTEXT` gap is a discovery-tooling limitation (no thread was
enumerable), not evidence that thread-context hijack currently succeeds.

**Reversal trigger: any future probe run in which a confined child obtains a write-capable handle
to its supervisor, OR a successful `OpenThread(THREAD_SET_CONTEXT)` (which would close the
unmeasured gap in either direction).** (`119-D08-PPL-PROBE-RESULT.md` §9.4's own stated trigger.)
Either outcome reopens this ruling toward implementing real PPL/self-protection — a successful
write-capable open would mean the measured barrier does not hold as broadly as observed here, and
a successful `OpenThread(THREAD_SET_CONTEXT)` would answer the one access class this probe could
not attempt, in the direction that matters most (hijack succeeding).

---

## 3. WFP ALE layers beyond connect-time

**Verdict: Ruled OUT for this milestone.**

**Reasoning.** §4 frames this as: WFP "can filter at more than the connection layer; if egress
policy ever needs to react to more than destination, the mechanism is already present and worth
knowing the limits of." The fork's coverage today is broader than "connect-time-only" already
undersells: `crates/nono-cli/src/bin/nono-wfp-service.rs` registers filters at both
`FWPM_LAYER_ALE_AUTH_CONNECT_V4`/`V6` (outbound connection admission, `:1164`, `:1169`) **and**
`FWPM_LAYER_ALE_AUTH_RECV_ACCEPT_V4`/`V6` (inbound connection admission, `:1174`, `:1179`) — both
connect-time and accept-time admission decisions are already kernel-filtered. What is genuinely
absent is mid-flow re-evaluation: layers like `FWPM_LAYER_STREAM*` or
`FWPM_LAYER_ALE_FLOW_ESTABLISHED*`, which could inspect or re-decide on an already-admitted
connection as traffic flows through it — a repo-wide grep for either finds zero references.

Connect-and-accept-time admission already covers the load-bearing egress-control property this
project's threat model asks WFP to enforce: whether a given destination/port is reachable at all
for a confined process. Mid-flow re-evaluation would add cost (stateful per-flow filter
callbacks, additional kernel-mode complexity in `nono-wfp-service`) for a narrow gain: it would
only matter for a threat where an already-admitted connection changes behavior mid-flow in a way
that connect-time destination/port policy cannot express — and the fork's proxy layer already
makes its content-blindness/content-visibility decisions per-connection at the application layer
(D-09 of `119-CONTEXT.md`), not by asking WFP to inspect stream content, which WFP's ALE layers
were never designed to do regardless.

**Reversal trigger: a future threat model requires policy that reacts to in-flight connection
behavior after admission (not just destination/port at connect time).** If a concrete case
emerges where a connection must be re-evaluated or torn down based on something only observable
mid-flow (for example, a data-volume cap enforced at the kernel level, or a signal from an
external control plane arriving after a connection is already established), connect/accept-time
filtering cannot express that and the `FWPM_LAYER_STREAM*`/`FWPM_LAYER_ALE_FLOW_ESTABLISHED*`
layers would need to be built.

---

## 4. ETW as an enforcement-adjacent escape-attempt signal

**Verdict: Ruled OUT for the general form described in §4; a narrower instance already ships and
stands separately from this ruling.**

**Reasoning.** §4 frames the general form: "ETW-based detection of sandbox-escape attempts
(process injection, token manipulation) is a defense-in-depth layer that complements rather than
replaces the primary controls." That general form — pattern-matching across arbitrary ETW
providers (process, kernel, network telemetry) for escape-attempt signatures — does not exist in
this tree and is ruled out for this milestone: it would be new detection-engine surface (event
correlation, signature/heuristic maintenance) disproportionate to a "defense-in-depth" layer
sitting behind controls (AppContainer, WFP, restricted tokens) that already deny the underlying
actions structurally, not just report on them.

A narrower, already-shipped instance is a separate, standing fact this ruling does not reverse or
diminish: `tracing-etw = "0.2"` is wired via `crates/nono-cli/src/telemetry/windows.rs` (Phase 84)
into `SecurityEventLayer`, which dual-emits denial events through both ETW TraceLogging
(`:280-304`) and the classic Windows Application Event Log — but this is a fixed set of
security-event types tied to the fork's own denial decisions, not general escape-attempt-pattern
detection over arbitrary providers. There is also a still-open, previously-measured readability
question this ruling inherits rather than resolves: a prior session (recorded in `STATE.md`,
2026-08-16, not re-run during this phase) found via `wevtutil gl Application` that both
`INTERACTIVE` and `WRITE RESTRICTED` SIDs carry read+write access to the Application Event Log
channel, with no mandatory-label section restricting a lower-privilege reader. That means the
assumption that a confined (lower-privilege) process cannot read the very denial events emitted
about it is **not cleared** — tracked as `MANUAL_SECURITY_ASSUMPTIONS["etw-applog-child-readability"]`
in `crates/nono-cli/tests/layer_registry_meta_test.rs:260`, cross-referenced into
`proj/SPEC-windows-fail-direction-contract.md`. This ADR does not re-verify that SDDL finding
live; it is carried forward as an open item, not re-measured.

**Reversal trigger: a live incident or concrete threat model shows a specific need to detect
process injection or token manipulation attempts (the two example techniques §4 names) that the
existing fixed-set `SecurityEventLayer` denial events do not already surface.** Building a general
escape-attempt-pattern detector is proportionate only once there is a named gap the primary
controls' own denial events cannot already answer — today no such gap has been identified in
production use.

---

## 5. AppContainer capability profiles as positive grants

**Verdict: Ruled OUT.**

**Reasoning.** §4 frames this as: AppContainer's "capability model can also express positive
network/device grants declaratively, which may simplify some policy the proxy currently carries."
The fork deliberately does not use this shape. `crates/nono/src/sandbox/windows.rs` builds and
derives package SIDs for AppContainer construction but never constructs a populated
`SECURITY_CAPABILITIES` array — a grep for `CapabilityCount`, `Capabilities:`,
`SECURITY_CAPABILITIES{`, `INTERNET_CLIENT`, and `SidAndAttributes` across that file returns zero
hits. The actual shape shipped, in `crates/nono-shell-broker/src/main.rs:1337-1343`, is an
explicitly **empty**-capability lowbox descriptor —
`SECURITY_CAPABILITIES { AppContainerSid, Capabilities: null, CapabilityCount: 0 }` — paired with
WFP filtering keyed on the derived package SID for network policy. This is deny-everything by
AppContainer, then allow-by-exception via WFP per-package-SID rule, not grant-specific
capabilities at spawn time.

This shape was recently exercised end-to-end by an unrelated defect and its fix
(`.planning/debug/resolved/broker-appcontainer-spawn-203.md`): the confined-child spawn path was
broken for every read-only/no-grant launch (`GetLastError=203`,
`ERROR_ENVVAR_NOT_FOUND`, because the child's environment block had no `LOCALAPPDATA` entry),
fixed in `497fc687` by exporting a synthetic, per-launch, un-squattable `LOCALAPPDATA` sentinel
value into the child's environment — a fix confined entirely to environment-variable
construction. It made **no** change to the empty-capability `SECURITY_CAPABILITIES` shape at
`main.rs:1337-1343`; `CapabilityCount: 0` is unchanged before and after. This is corroborating,
not decision-driving, evidence that the deny-everything-by-AppContainer-capability model is
intact, deliberately maintained code, not an accidental omission that atrophied.

The reason to keep this model rather than switch to positive OS-level capability grants
(`INTERNET_CLIENT` etc.): those capabilities are coarse, all-or-nothing network permissions at the
AppContainer level, while WFP filtering keyed on the derived package SID already gives the fork
host- and port-level granularity that AppContainer capabilities cannot express on their own — a
positive-capability grant would still need WFP behind it for anything finer than "networking
allowed at all," so adopting it would add a second, coarser gate in front of the mechanism that
already does the real work, not replace it. As with WDAC below, this is adjacent to, but distinct
from, ADR-65's minifilter verdict: `.planning/architecture/adr-65-minifilter-go-no-go.md` §6
states the fork should "lean **No-go / Conditional-go** for a *near-term* production-driver
milestone" on a different mechanism (a kernel minifilter for per-file read policy); this ruling
does not revisit or presuppose changing that verdict, and cites it only because both rulings share
the same underlying judgment — that the existing WFP + AppContainer/Low-IL composition already
covers the load-bearing case at a lower cost than the alternative mechanism under evaluation.

**Reversal trigger: the proxy's declarative network policy surface grows complex enough that
per-capability AppContainer grants would simplify it more than they cost in lost WFP granularity.**
If a future policy shape needs coarse, declarative network/device capability toggles (for example,
a device-access capability with no WFP equivalent at all) rather than host/port-level rules, the
capability-array shape would need re-evaluation on its own merits rather than being dismissed as
strictly inferior to WFP.

---

## 6. WDAC (Windows Defender Application Control) for exec gating

**Verdict: Ruled OUT.**

**Reasoning.** §4 frames this as "a policy-driven, OS-native exec-allowlist that could complement
the restricted-token launch preflight, and is fleet-manageable via the same MDM path as the
drivers." A repo-wide grep for `WDAC`, `CodeIntegrity`, `AppLocker`, and `WLDP` across `crates/`
returns zero hits — nothing has been built toward this. WDAC governs a different question than
the fork's model does: which binaries are permitted to execute at all (image-load-time,
policy-driven, fleet-managed), whereas nono's threat model governs what an already-selected,
already-launched process may do once running (filesystem, network, process access). nono confines
a tool invocation the operator or agent has already chosen to run; it does not curate which
binaries may exist or execute on the host, and that is a deliberate scope boundary, not an
oversight — introducing WDAC would mean nono starts making binary-provenance/execution-policy
decisions it has never claimed to make.

WDAC enforcement (beyond audit mode) also requires the same class of cost §4 itself notes it
shares with the drivers: fleet-manageable policy via MDM, WHQL/EV-signed policy catalogs for
enforced mode, and ongoing policy-authoring/maintenance burden as the tool inventory changes — a
posture that fits a managed-endpoint fleet agent, not a per-run CLI supervisor with no fleet
policy engine today. This is the same class of tradeoff `.planning/architecture/adr-65-minifilter-go-no-go.md`
§6 already weighed for a different OS-native, fleet/cert-heavy mechanism (a production kernel
minifilter), concluding to "lean **No-go / Conditional-go** for a *near-term*
production-driver milestone" because the existing WFP + AppContainer/Low-IL model already
delivers kernel-enforced isolation at far lower recurring cost. This ruling does not revisit or
presuppose changing that verdict; it is cited because the underlying judgment — new OS-native,
cert-and-fleet-heavy enforcement machinery is not justified while the existing composition already
covers the load-bearing threat — applies with the same shape here, on an unrelated mechanism.

**Reversal trigger: nono's threat model expands to include binary-provenance/execution
authorization (i.e., deciding which binaries may run at all, not just what a running process may
access).** If a future requirement asks nono to gate exec by binary identity or publisher (not
merely confine an already-selected binary's runtime access), WDAC becomes the directly relevant
OS-native mechanism, and this ruling should be reopened alongside a decision about whether nono
takes on fleet-policy management at all.

---

## Reversal Triggers + Re-Test Point

This decision log is not permanent by assumption — each ruling is reversible on a named,
individually checkable condition. If any of the following becomes true, the corresponding
section's ruling should be re-opened rather than silently assumed to still hold:

- **A workload requiring isolation stronger than AppContainer + WFP + Job Object is identified
  (HCS, §1).** If a confined workload's threat model shifts from "policy violation by a
  known-selected tool" to "kernel-exploit-class escape from a genuinely untrusted binary," the
  zero-startup-latency constraint that currently rules HCS out would need to be weighed directly
  against that new threat class, not assumed to still dominate.

- **A future probe measures a successful write-capable supervisor open, or a successful
  `OpenThread(THREAD_SET_CONTEXT)` (PPL, §2).** Either result — a write-capable handle obtained by
  a confined child, or the one currently-unmeasured access class (thread-context hijack)
  succeeding — directly contradicts or completes the measured evidence this ruling stands on, and
  moves the fork from "the implicit MIC boundary was measured to hold, with one named gap" to "the
  boundary does not fully hold" or "the gap is now measured and closed."

- **A threat model requires reacting to in-flight connection behavior, not just destination/port
  at connect time (WFP ALE, §3).** Connect/accept-time admission cannot express any policy that
  depends on what a connection does after being admitted; a concrete need for that (e.g. a
  data-volume kill-switch, an external revocation signal) would require building the currently-absent
  `FWPM_LAYER_STREAM*`/`FWPM_LAYER_ALE_FLOW_ESTABLISHED*` coverage this ruling declines today.

- **A live incident or concrete threat model names process-injection or token-manipulation
  detection as a gap the existing fixed-set `SecurityEventLayer` denial events do not cover (ETW,
  §4).** Today's ETW usage answers "what did nono deny," not "is something attempting to escape
  right now" — a demonstrated need for the latter, not a hypothetical one, is what would justify
  building general escape-attempt-pattern detection.

- **The proxy's network policy surface needs coarse, declarative capability toggles WFP cannot
  express (AppContainer capabilities, §5).** WFP's host/port granularity is strictly finer than
  AppContainer's capability toggles for every case examined so far; a future policy shape (e.g. a
  device-access capability with no WFP equivalent) would be the first case where the coarser
  mechanism offers something the finer one cannot, and would justify revisiting.

- **nono's threat model expands to binary-provenance/execution authorization (WDAC, §6).** The
  fork has never claimed to decide which binaries may execute, only what an already-selected,
  running one may access. A requirement to gate exec by binary identity or publisher is a scope
  expansion this ruling explicitly does not anticipate, and reopening it also means deciding
  whether nono takes on the fleet-policy-management posture WDAC enforcement mode requires.

Six triggers for six techniques is the floor `.planning/phases/119-security-model-boundary-statement/119-CONTEXT.md`'s
D-07 sets, not a target to stop at once reached — an unexamined trigger list is itself a hazard in
a different shape than an omitted decision: a list nobody re-reads at the next relevant juncture
decays into exactly the same "nobody thought about this" state a missing ruling would have been,
just with more words attached to it. Re-check this list, section by section, whenever a Windows
security-model phase is next opened.

---

## Consequences

1. **Six real design choices are now recorded as decisions, not omissions.** A future engineer or
   auditor reading this document can distinguish "considered and rejected, with reasoning and a
   reopening condition" from "nobody evaluated this" for every one of §4's six techniques — the
   literal test §4 itself set.

2. **The PPL ruling is the one ruling in this document backed by a live measurement rather than
   only source-code grounding, and it names its own gap rather than rounding it away.** Any future
   document (the `docs/cli/internals/security-boundary.mdx` page this ADR feeds, per Plan 119-06)
   that summarizes this ruling must preserve the distinction between "measured DENIED" and
   "unmeasured, never attempted" — collapsing that distinction anywhere downstream would
   reintroduce the exact over-claim `119-D08-PPL-PROBE-RESULT.md` §9.3 already caught and fixed
   once.

3. **No new enforcement surface is added by this document.** All six rulings are prose decisions;
   per D-14 of `119-CONTEXT.md`, only the falsifiable claims elsewhere in Phase 119 (the BOUND-01
   payload-touching discovery test, the BOUND-02 `MinifilterAbsence` anchor) get code-level pins.
   A ruling here can be reversed by a future decision, not falsified by a future test run.

4. **The AppContainer-capabilities ruling (§5) and the WDAC ruling (§6) both explicitly decline to
   revisit ADR-65's standing minifilter verdict, while citing its reasoning shape.** Both rulings
   independently reach "the existing WFP + AppContainer/Low-IL composition already covers the
   load-bearing case at lower cost than the alternative mechanism," the same judgment
   `.planning/architecture/adr-65-minifilter-go-no-go.md` §6 reached for a minifilter. That
   consistency is a fact about this fork's Windows security posture worth naming plainly: three
   independent evaluations (minifilter, AppContainer positive capabilities, WDAC), across two
   different phases, converge on the same "existing composition suffices, new OS-native machinery
   is not justified yet" conclusion.

5. **The recently-fixed `GetLastError=203` broker defect corroborates, but does not itself decide,
   the AppContainer-capabilities ruling.** The fix touched only environment-variable construction,
   not the `SECURITY_CAPABILITIES` shape — it is cited in §5 as evidence the deny-everything model
   is actively maintained, not as the basis for the ruling itself.

6. **This document, plus `docs/cli/internals/security-boundary.mdx`'s summary table (Plan
   119-06), together satisfy BOUND-03.** The reasoning lives here, in `proj/`, per D-06 of
   `119-CONTEXT.md`; the reader-facing page stays a short pointer to this document, per D-05.

---

## References

- `.planning/NONO_WINDOWS_DESIGN_REVIEW_FUTURE_PHASE_v0.1.md` §4 — the verbatim source of the six
  techniques ruled on above, and the "considered, deferred, because —" framing this document
  satisfies. Confirmed tracked at `c81f60f4`, correcting `119-CONTEXT.md`'s stale
  "currently untracked" note.
- `.planning/phases/119-security-model-boundary-statement/119-D08-PPL-PROBE-RESULT.md` §9 — the
  authoritative, measured PPL/supervisor-posture result cited in full in §2 above. §§1-8 are
  superseded historical record and are not cited as evidence anywhere in this document.
- `.planning/debug/resolved/broker-appcontainer-spawn-203.md` — the `GetLastError=203` defect and
  its fix (`497fc687`), cited in §5 as corroborating (not decision-driving) evidence.
- `.planning/architecture/adr-65-minifilter-go-no-go.md` §6 — the literal "lean No-go /
  Conditional-go for a near-term production-driver milestone" verdict, quoted in §5 and §6, not
  revisited or presupposed changed by this document.
- `crates/nono/src/sandbox/windows.rs` — AppContainer/package-SID construction (§5), zero hits for
  a populated `SECURITY_CAPABILITIES` array.
- `crates/nono-shell-broker/src/main.rs:1337-1343`, `:84-88` — the empty-capability lowbox
  descriptor (§5) and the `BrokerLaunchNoPty`-only log-line signature used to confirm arm
  selection in the PPL probe transcript (§2).
- `crates/nono-cli/src/exec_strategy_windows/launch.rs:1394-1437` (`select_windows_token_arm`) —
  the arm-selection cascade confirming `BrokerLaunchNoPty` for the PPL probe (§2).
- `crates/nono-cli/data/policy.json:997-1014` — the `nono-ts-default` profile's
  `windows_low_il_broker: true` field that selects the `BrokerLaunchNoPty` arm.
- `crates/nono-cli/src/hook_runtime_windows.rs:492` — the one non-supervisor `OpenProcess` call
  site in the tree (§2), unrelated to supervisor self-protection.
- `crates/nono-cli/src/bin/nono-wfp-service.rs:1164-1179` — the four `FWPM_LAYER_ALE_*` filter
  registrations (§3), confirming connect- and accept-time coverage already shipped.
- `crates/nono-cli/src/telemetry/windows.rs:280-304` — the `SecurityEventLayer` dual-emit (ETW
  TraceLogging + Application Event Log) implementation (§4).
- `crates/nono-cli/tests/layer_registry_meta_test.rs:260` — the
  `MANUAL_SECURITY_ASSUMPTIONS["etw-applog-child-readability"]` open item (§4).
- `proj/SPEC-windows-fail-direction-contract.md` — cross-referenced from the ETW readability
  assumption (§4).
- `crates/nono-cli/src/exec_strategy_windows/layer_registry.rs:1009-1021` (justification string at
  `:1018`) and `crates/nono-cli/src/agent_daemon/launch.rs:3833-3854` — the `MinifilterAbsence`
  registry row and its `NotApplicable`-never-`Unconfirmed` assertion, the standing BOUND-02 anchor
  this document's §5/§6 ADR-65 citations are adjacent to but do not duplicate.
- `crates/nono/src/receipt.rs:74,115`, `crates/nono/src/attestation.rs:117` — core-side ADR-65
  citations confirming the minifilter-absence claim is anchored in code, not only in this ADR.
- `CLAUDE.md` — Project → Constraints, "Zero startup latency must be maintained for the Windows
  backend," cited in §1's reasoning against HCS.
- `proj/ADR-116-tool-sandbox-disposition.md` — the section skeleton, reversal-trigger wording
  pattern, and per-ruling verdict+reasoning+trigger shape this document follows.
- `.planning/phases/119-security-model-boundary-statement/119-CONTEXT.md` — D-05 through D-08
  (decision-log shape, ADR placement, the "measured not reasoned" PPL instruction) this document
  satisfies.
- `.planning/phases/119-security-model-boundary-statement/119-RESEARCH.md` — the per-technique
  current-fork-state grounding table this document's six sections cite and extend.
