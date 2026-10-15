# Quick 261015-fxe — Operator request (verbatim scope) + orchestrator scoping

## Scope of THIS quick task

Deliverable 1 ONLY: write `proj/SPEC-windows-verification-wave-1.md`, then STOP for operator review.
No test code, no harnesses, no fault injection, no host changes, no RESULTS file, and no contract edits in this task.
Deliverables 2–6 become a milestone after the operator approves the spec.

## Orchestrator scoping notes (from prior evaluation, 2026-10-15)

- Per-SID WFP enforcement is daemon-path only (`nono agent launch`), NOT direct `nono run` (memory: wfp_confined_egress_and_daemon_gate). The WFP-01 dark gate needs admin, a fresh service and a NON-elevated daemon. The spec must state the launch path for every case.
- Phase 119 (119-02): `BrokerLaunchNoPty`'s confined child never spawns on this host. `nono-shell-broker.exe` `CreateProcessW(AppContainer)` fails with GLE=203 (`119-D08-PPL-PROBE-RESULT.md`). Low-IL-arm cases may therefore be not-locally-reachable. The spec must plan for that honestly.
- Disclosure hygiene: an upstream push hold is active. The #2125 summary must describe only the fork's measured behavior. It must make no reference to unpublished advisories and no claims about upstream exposure.
- No surrogate-spawn test matrix exists yet in `proj/` or the phases. Workstream 3 creates it in the spec.
- Three milestones are already open (v3.5 paused, v3.7 at Phase 120, v3.8 at Phase 121). The spec should propose a phase split for a follow-on milestone, but must NOT edit ROADMAP, REQUIREMENTS or STATE.

## Operator request (verbatim)

# Task: Four Windows enforcement verification workstreams for the nono fork

## Context
You are working in the OscarMackJr/nono repository, a Windows-native fork of nolabs-ai/nono (an AI-agent sandbox). The Windows backend uses:
- a per-run AppContainer (package SID) as the primary confinement;
- a WRITE_RESTRICTED restricted token and a Low-IL primary-token arm as fallbacks (the Low-IL arm is used for the interactive ConPTY shell and gets AppID-based WFP filtering, not package-SID filtering);
- an elevated Windows service, `nono-wfp-service`, that adds and removes per-session WFP filters at ALE_AUTH_CONNECT keyed on the package SID (`ALE_USER_ID`), with an exact-port loopback permit to `nono-proxy`;
- a fail-direction contract, startup self-attestation, and per-session enforcement receipts.

Key files (read these first, and confirm the current paths, since they may have moved):
- `proj/SPEC-windows-fail-direction-contract.md`
- `crates/nono/src/receipt.rs`
- `crates/nono-cli/src/bin/nono-wfp-service.rs`

These workstreams follow external findings posted on nolabs-ai/nono#2125 by another tester, who measured srt-win (anthropics/sandbox-runtime) on Windows 11 build 26200:
1. With one address family's WFP block filter deleted, srt-win's status still read "installed", its readiness probe (127.0.0.1 only) passed, and a re-install was a no-op. Uninstall also left an empty `%ProgramData%` directory behind.
2. A write-deny ACE for an AppContainer package SID on a folder was ignored: the container still wrote (12 of 12). `AccessCheck` with a lowbox token agreed (deny plus allow for the same package SID evaluates to write allowed).
3. Not measured by anyone: egress made by system components on the confined process's behalf (BITS as LocalSystem, SMB/WebDAV redirectors, out-of-process COM). ALE filters match the token that makes the connect, so SID-keyed filters may not catch it.
4. A 7,200 s soak with Bitdefender running showed the fence holding (120 of 120 probes refused, one observation). Our firm runs CrowdStrike Falcon, which has not been tested.

Do not assume the fork behaves like srt-win. Establish how it actually behaves by reading the code and measuring.

## Working rules
- **Spec first.** Before writing any test code, write `proj/SPEC-windows-verification-wave-1.md` containing: scope, a hypothesis for each case, method, pass/fail criteria, the fail direction expected under the contract, and known limits. Record each design decision as a short decision entry (decision, alternatives, rationale). Then stop and summarize the spec for my review before implementing. Do not proceed past this checkpoint without my approval.
- **Fail secure is the success criterion.** A test passes when nono refuses, repairs, or blocks. A run that proceeds with any enforcement layer missing is a failure, even if no traffic escaped.
- **Report like a measurement, not a claim.** Every result states n of n, the build number (`ver` plus UBR), the fork commit SHA, elevation state, and what was not tested. Never extrapolate to other builds, other tokens, or the Low-IL arm unless you measured them.
- **Keep CI and real-machine tests separate.** GitHub-hosted `windows-latest` runners are elevated, so ownership and mandatory-label behavior differs from a standard developer account. Tag each test as `ci-elevated`, `dev-standard-user`, or `manual-hardware`. Do not mark a case verified from CI alone if it depends on token type.
- **Don't weaken production code to make tests possible.** Fault injection belongs in test harnesses or behind a test-only feature flag that is compiled out of release builds. Say which you chose and why.
- **No destructive changes to the host outside test-tagged state.** Only delete WFP filters that carry the service's own provider or sublayer tag. Clean up after every run, and verify the cleanup.

## Workstream 1: V4/V6 half-set fault injection
Goal: prove that a partially present filter set is never reported or treated as protected.
- Read how the service adds filters and how attestation and receipts verify them. Answer these questions and report the code locations: Are the V4 and V6 permit/block filters always added as an atomic set (in one transaction)? Does attestation check each filter individually, or only the API return codes? Does the readiness probe test both 127.0.0.1 and ::1?
- Test matrix, with at least 3 passes per state:
  - delete the V4 block filter; delete the V6 block filter; delete both permits; delete one permit;
  - for each, inject the fault (a) before session start and (b) mid-session;
  - for each, observe: what attestation reports, whether a new run refuses, whether the startup sweep repairs or flags it, what the receipt records, and whether a loopback listener on the opened family (other than the proxy port) is reachable from the confined child.
- Also test: uninstall/purge residue (filters, service registration, directories, registry keys, ACL grants), over at least 5 cycles; and a run started after reboot before the service is running. That run must refuse.
- If you find a gap, write it up as a finding with a proposed fix and a test that fails before the fix. Do not land the fix without my approval.

## Workstream 2: Audit of deny ACEs on package SIDs
Goal: confirm that no confinement in the fork depends on a deny ACE for an AppContainer package SID or capability SID.
- Search the codebase for every place that builds a DACL or ACE for a package or capability SID: any SetEntriesInAcl, AddAccessDeniedAce(Ex), EXPLICIT_ACCESS with DENY_ACCESS, or SDDL "D;" strings. List each one with its purpose.
- For each deny found: reproduce the external finding against our own code. Run an AppContainer child with a write-deny entry inside an allowed tree, and also call AccessCheck with a lowbox token. Record whether the write succeeds (n of n).
- Repeat the same probe for the WRITE_RESTRICTED arm and the Low-IL arm. Do not assume NO_WRITE_UP behaves the same way, and do not assume it behaves differently.
- Output: a table with the columns location | intended effect | measured effect per arm | action. For any deny that doesn't hold, propose a restructure that expresses the confinement as the absence of an allow, and update the fail-direction contract's layer registry to match.

## Workstream 3: Service-mediated egress in the surrogate-spawn matrix
Goal: measure whether egress made by system components on the confined child's behalf escapes the package-SID WFP fence.
- First locate the existing surrogate-spawn test matrix. If it doesn't exist yet, create it in the spec.
- Add these cases. Run each from the AppContainer arm and the Low-IL arm separately, with at least 3 passes, against a target that is otherwise blocked by policy:
  1. UNC open `\\<host>\<share>\file` (SMB redirector);
  2. WebDAV open `\\<host>@SSL\path`;
  3. BITS job creation and transfer (BitsAdmin or the BITS COM API);
  4. an out-of-process COM server that performs HTTP (choose an available in-box one, and document which);
  5. schtasks creation, and a task performing an outbound connect;
  6. the existing cases: PROC_THREAD_ATTRIBUTE_PARENT_PROCESS reparenting, and COM RunAs "Interactive User".
- For each case, record: did the call fail before any network activity (for example, a capability or access check denied it)? If not, did a connection leave the host? Confirm with a capture or WFP net events at the target, not only from the child's view. Which token or process did WFP attribute the connect to?
- Use only lab targets that you control. Do not connect to external hosts.

## Workstream 4: CrowdStrike Falcon firewall soak (manual hardware)
Goal: confirm the fence and the service's per-session filters coexist with Falcon firewall management.
- This needs a machine with the firm's Falcon sensor and firewall policy, and coordination with the security team. Do not change Falcon policy, disable the sensor, or attempt to work around it. If you don't have such a machine, produce only the harness and the runbook, and say so.
- Harness: a script that starts a nono session and probes egress from the confined child once per minute for 7,200 s, with direct connect to a lab target on V4 and V6, and the proxy path. It logs each probe result plus the per-minute presence of each of our WFP filters (enumerated by provider tag). It also captures whether Falcon's own WFP state changes during the window.
- Also include: a Falcon policy refresh during a session, if the security team can trigger one, and a session started immediately after a Falcon sensor update or restart.
- Pass criteria: every probe refused except the proxy path, our filters present for the whole window, and no attestation discrepancy. Report as "n of n probes, one observation", with the sensor version, the policy name/ID (if it is shareable), and the build.

## Deliverables
1. `proj/SPEC-windows-verification-wave-1.md` (spec plus decision entries). Checkpoint for my approval here.
2. Test code and harnesses, each tagged by environment.
3. `proj/RESULTS-windows-verification-wave-1.md`: a claims table in the form claim | method | n of n | build | commit | limits | status (verified / refuted / not measured).
4. A findings list, with a proposed fix and a failing test for each gap. No fixes are merged without approval.
5. Proposed updates to `SPEC-windows-fail-direction-contract.md` (layer registry and discrepancy ledger) reflecting anything learned.
6. A short summary written so I can post the measured results on nolabs-ai/nono#2125. Include only measured results, with their limits.
