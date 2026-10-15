---
phase: quick-261015-fxe
plan: 01
type: execute
wave: 1
depends_on: []
files_modified:
  - proj/SPEC-windows-verification-wave-1.md
autonomous: true
requirements: []
must_haves:
  truths:
    - "The operator can review one spec that fixes scope, per-case hypotheses, methods, pass/fail criteria, contract fail direction, limits, env tag, launch path, arm and n for WS1-WS4 before any test code exists"
    - "Fail-secure scoring is explicit: refuse/repair/block = pass; proceeding with a missing layer = fail even if no traffic escaped"
    - "Every code-read finding (F-1..F-6) is labelled UNCONFIRMED with a refuting/confirming measurement and the shape of a failing test, and carries no fix"
    - "Gating open questions Q1 (Falcon host) and Q5 (lab target) are visible and the spec states execution is blocked on them"
    - "The spec contains no unpublished advisory ids and no claims about upstream exposure"
  artifacts:
    - path: "proj/SPEC-windows-verification-wave-1.md"
      provides: "Deliverable 1: verification spec plus decision entries"
      contains: "## Open questions for the operator"
  key_links:
    - from: "proj/SPEC-windows-verification-wave-1.md"
      to: "proj/SPEC-windows-fail-direction-contract.md"
      via: "each case cites a layer-registry row by LayerId name"
      pattern: "WfpEgressFilters|JobObjectContainment"
---

<objective>
Write `proj/SPEC-windows-verification-wave-1.md` (operator deliverable 1 only), then STOP for operator review.

Purpose: operator's "Spec first" rule. Nothing is implemented until the operator approves.
Output: the single spec file, committed with DCO. DOCUMENTATION ONLY: no test code, no harness, no host change, no edits to the fail-direction contract, ROADMAP, REQUIREMENTS or STATE, and no RESULTS file.
</objective>

<execution_context>
@$HOME/.claude/get-shit-done/workflows/execute-plan.md
@$HOME/.claude/get-shit-done/templates/summary.md
</execution_context>

<context>
@CLAUDE.md
@.planning/quick/261015-fxe-windows-verification-wave-1-spec/261015-fxe-REQUEST.md
@.planning/quick/261015-fxe-windows-verification-wave-1-spec/261015-fxe-RESEARCH.md
@proj/SPEC-windows-fail-direction-contract.md
</context>

<tasks>

<task type="auto">
  <name>Task 1: Read the contract in full; write spec front matter, rules, decision entries, WS1 code-location findings, reachability</name>
  <files>proj/SPEC-windows-verification-wave-1.md</files>
  <read_first>
    - proj/SPEC-windows-fail-direction-contract.md (read ALL of it, including lines 202-401 which research skipped; extract the layer registry LayerId names, the outcome per layer (Abort/Repair/etc.), the Startup-only claim D-20, the discrepancy ledger)
    - .planning/quick/261015-fxe-windows-verification-wave-1-spec/261015-fxe-RESEARCH.md (evidence base; line numbers there are as of b171d609, re-locate by symbol)
    - .planning/quick/261015-fxe-windows-verification-wave-1-spec/261015-fxe-REQUEST.md
  </read_first>
  <action>
    Read the whole contract before writing any registry citation. Then Write (create) `proj/SPEC-windows-verification-wave-1.md` with these sections in order, as H2 headings (exact text, they are grep-checked):

    1. `## Status and scope` - header block: status DRAFT FOR OPERATOR REVIEW, date 2026-10-15, fork commit b171d609fca0385eed216cc421296b8a67f53251, quick task 261015-fxe. In-scope: WS1-WS4 spec only. Out of scope: any test code, harness, fault injection, host change, RESULTS file, contract edits, fixes. State that approval is required before implementation. Background: cite the external tester's reported observations on nolabs-ai/nono#2125 as the reason for the workstreams, as REPORTED observations only; do not claim anything about how any other project or upstream behaves.
    2. `## Measurement rules` - carry the operator working rules verbatim in substance: fail secure is the success criterion (refuse/repair/block = PASS; proceeding with any enforcement layer missing = FAIL even if no traffic escaped); every result states n of n, `ver` plus UBR, fork SHA, elevation state, not-tested list; no extrapolation to other builds/tokens/arms; environment tags `ci-elevated` / `dev-standard-user` / `manual-hardware` with the rule that token-type-dependent cases are never marked verified from CI alone; no production weakening; delete only filters whose `subLayerKey` equals the nono sublayer `{33445566-7788-99aa-bbcc-ddeeff001122}`, re-read before delete, verify cleanup by re-enumeration; n >= 3 minimum per case (5 cycles for uninstall); every discovery/enumeration test needs a perturbation proof (a deliberate change that must flip the result) so a vacuous pass is impossible; cargo test selectors use real package names (`nono-sandbox`, `nono-sandbox-cli`) and a gate requires exit 0 AND >= 1 test run. Also define the case-record format used in section 4: fields Hypothesis, Method, Pass, Fail, Contract fail direction (layer registry row by LayerId name, with the contract's outcome), Known limits, Env tag, Launch path (`nono agent launch` daemon | direct `nono run`), Arm (AppContainer | WRITE_RESTRICTED | Low-IL), n.
    3. `## Decision entries` - one entry each (Decision / Alternatives / Rationale), IDs DE-01..DE-06, per D-citation style not required (no CONTEXT.md):
       - DE-01 fault-injection mechanism: example-only elevated binary under `crates/nono-cli/examples/` (chosen) vs test-only cargo feature flag compiled out of release vs `netsh` (no delete verb, assumed). Rationale: nothing shipped changes; existing `layer-fault-injection` seams only force CLI-level unavailability and cannot delete a single kernel filter; contract SC4-4 is the precedent against a runtime toggle in a release binary; precedent example `spike_wfp_appcontainer.rs`. Harness must recompute filter keys AND assert each appears in live enumeration.
       - DE-02 enumerate by sublayer key (no provider key exists; `FwpmProviderAdd0` is never called). Alternative: by `displayData.name` containing "nono" (fragile, existing gate does this). Use OVERLAPPING-per-layer enumeration (zeroed-template / FULLY_CONTAINED silently enumerate nothing).
       - DE-03 harness-created AppContainer holding `internetClient` + `privateNetworkClientServer` so WFP is the sole fence in WS3 (and WS1 behavior observation), vs production zero-capability container (refuses at the capability layer so cannot discriminate WFP). Note loopback-isolation caveat and that any `CheckNetIsolation LoopbackExempt` or `auditpol` change is a stated, reversible, tagged host-state change gated by Q5; alternative is a non-loopback lab IP.
       - DE-04 measure the per-launch-path filter count (elevated sublayer enumeration before/after launch) as a per-case precondition instead of assuming daemon-only; record that stored memory says daemon-only while current code reads as if direct `Blocked` installs SID filters.
       - DE-05 rebuild plus PowerShell smoke gate before any Low-IL or broker case: `target\release\nono.exe` (2026-08-04) predates fix `497fc687` (GLE=203, absent LOCALAPPDATA); gate = `nono run --profile nono-ts-default -- cmd /c echo ok` from PowerShell (not git-bash, GLE=87 under MSYS); if the gate fails, Low-IL/broker cases are recorded `not measured (not locally reachable)`, never skipped silently. Correct the scoping note: 119-D08 section 9 says the 203 was fixed and the probe ran confined on 2026-09-08; reachability is likely-but-unproven.
       - DE-06 Falcon sensor 7.06.17806.0 on this host: treated as a CONFOUND for WS1-3 (record sensor state in every result; any detection event is logged, not worked around) and as a WS4 candidate only after Q1 is answered; no policy changes, no disabling the sensor.
    4. (heading placed after the case sections of Task 2; leave a placeholder comment only if needed, do not leave TODO text in the final file).
    5. `## Code-location findings (WS1)` - answers with file:symbol, tagged code-read: (a) atomic? YES: `nono-wfp-service.rs::install_wfp_policy_filters` single `WfpTransaction::begin`..`commit`, `WfpTransaction::drop` aborts; V4+V6, CONNECT+RECV_ACCEPT in one transaction; 8 filters per session on the daemon path (list per-family/direction PERMIT w100 + BLOCK w0, deterministic key scheme `deterministic_filter_key`); direct path `Blocked` = block filters only (4), SID- or AppID-keyed. Consequence: a half-set cannot be produced by the service's own add path, so "(a) before session start" injection is realizable only as leaked/partial residue at launch or a sweep racing a launch; say so. (b) per-filter attestation? NO: `attestation.rs::classify_row` `ConfirmedByEnforcingComponentReport` arm confirms `WfpEgressFilters` from `wfp_preconfirmed`; `assert_wfp_activation_installed_filters` needs `installed_filter_count` Some(n>0), where the service computes `specs.len()` of what it just added; `classify_live_probe` returns Unconfirmed for `WfpEgressFilters`; receipt is one aggregate row (`receipt.rs` `LayerReceiptRow`, 13 rows); startup-only per contract D-20. (c) ::1 probe? NO loopback probe of either family: `network.rs::build_wfp_probe_status` / `probe_wfp_backend_status_with_config` = binary exists + `sc query` BFE + service RUNNING; `health.rs::probe_wfp_service_windows` same. Also: startup sweep `run_startup_sweep` / `purge_nono_filters_in_layer` deletes everything in the sublayer, does not repair/flag/refuse; filters non-persistent and non-dynamic-session (`open_wfp_engine` flags=0); stale STOP comment near `run_named_pipe_server`. Also the no-service refusal paths (direct: `install_wfp_network_backend_with_runner` BackendServiceStopped -> refuse; daemon: `launch.rs::launch_agent` refuses only when `profile_needs_network_scoping`, which returns false on parse failure).
    6. `## Reachability on this host` - a table (Item | Result) reproducing research host facts: build 10.0.26200.9448 (UBR 9448), commit, NOT elevated (net session denied) so all netsh wfp/FwpmFilter/auditpol work needs an elevated helper shell or the operator, `nono-wfp-service` RUNNING AUTO_START LocalSystem with path `C:\Users\OMack\Nono\target\release\nono-wfp-service.exe` (rebuilding needs service stop = host change, Q6), BFE running, `nono-wfp-driver` not registered (expected placeholder), `nono-agentd` STOPPED (start NON-elevated), CrowdStrike CSAgent/CSFalconService RUNNING 7.06.17806.0, Defender running, `bits` and `WebClient` STOPPED, `mrxsmb` RUNNING, Docker daemon not running (irrelevant unless shared code touched), no lab targets discoverable, stale `target\release\nono.exe`. Add a right-hand column "Consequence for the spec". Mark host facts as read-only probes dated 2026-10-15.

    Do NOT put fenced code blocks in the plan's own text; inside the spec, keep tables and prose (short inline code identifiers are fine). Do not write the string "GHSA-" anywhere. No fixes. Commit is done in Task 3, not here.
  </action>
  <verify>
    <automated>test -f proj/SPEC-windows-verification-wave-1.md && for h in "## Status and scope" "## Measurement rules" "## Decision entries" "## Code-location findings (WS1)" "## Reachability on this host"; do grep -qF "$h" proj/SPEC-windows-verification-wave-1.md || { echo "MISSING $h"; exit 1; }; done; for d in DE-01 DE-02 DE-03 DE-04 DE-05 DE-06; do grep -q "$d" proj/SPEC-windows-verification-wave-1.md || { echo "MISSING $d"; exit 1; }; done; [ "$(grep -c 'GHSA-' proj/SPEC-windows-verification-wave-1.md)" = "0" ]</automated>
  </verify>
  <done>File exists with the five sections, six decision entries, WS1 code-location answers with file:symbol, and the reachability table; zero GHSA- strings.</done>
</task>

<task type="auto">
  <name>Task 2: Append per-case sections for WS1-WS4</name>
  <files>proj/SPEC-windows-verification-wave-1.md</files>
  <read_first>
    - proj/SPEC-windows-verification-wave-1.md (as written by Task 1)
    - proj/SPEC-windows-fail-direction-contract.md (layer registry names and outcomes, already read in Task 1; use Grep for a specific LayerId rather than re-reading)
    - .planning/quick/261015-fxe-windows-verification-wave-1-spec/261015-fxe-RESEARCH.md (sections "Hypotheses per case", WS2 inventory D1-D3, WS3 table)
  </read_first>
  <action>
    Insert after `## Reachability on this host` (use Edit; do not rewrite earlier sections) a `## Cases` H2, with H3 workstream groups and one H4 per case. EVERY case is an H4 heading beginning with its ID (`#### WS1-01 ...`) followed by exactly these bold-label lines: **Hypothesis**, **Method**, **Pass**, **Fail**, **Contract fail direction** (name the layer registry row by LayerId, e.g. `WfpEgressFilters`, `JobObjectContainment`, and the contract's stated outcome and whether the contract claims this scenario; where the contract claims startup-only, say a mid-session fault is expected NOT detected and the case documents that as a measured known limit rather than a failure of an unclaimed property), **Known limits**, **Env tag**, **Launch path**, **Arm**, **n**. Every Pass/Fail uses the fail-secure rule: refuse/repair/block = pass; proceeding with a missing layer = fail even if no traffic escaped. Hypotheses are labelled assumptions to be measured, never results. Every case's Method begins with the DE-04 precondition (measure sublayer filter count before/after launch) and DE-05 smoke gate where an arm other than AppContainer-via-daemon is used.

    WS1 cases (state x injection time; at least n=3 per state; Env tag `dev-standard-user` with elevated helper shell for injection; add a `ci-elevated` repeat only for state-independent enumeration logic; Launch path stated per case, run BOTH `nono agent launch` and direct `nono run` where the precondition shows both install filters, otherwise record the one that does; Arm AppContainer (production container for attestation/receipt observation, DE-03 capability container for reachability observation)):
    - WS1-01 delete V4 block, mid-session; WS1-02 delete V6 block, mid-session; WS1-03 delete both permits (one direction), mid-session; WS1-04 delete one permit, mid-session; WS1-05..WS1-08 the same four states injected as pre-start residue (leaked/partial set present at launch, the only realizable "before session start" form; state this); WS1-09 delete one RECV_ACCEPT filter mid-session; WS1-10 delete the entire set mid-session; WS1-11 service restart mid-session (F-3); WS1-12 BFE restart mid-session (host change; needs Q5/Q6 approval, else not measured); WS1-13 teardown after a mid-session delete (F-2: response `cleanup-failed`, remaining filters present); WS1-14 run started after reboot before the service is running must refuse (cover both launch paths; label a profile without `network.block` as a by-design no-WFP launch, not scored as failure); WS1-15 uninstall/purge residue over 5 cycles (filters, sublayer, service registrations, ProgramData dirs including `receipts\`, registry keys, ACL grants/labels, `nono.session.*` AppContainer profiles, Application event-log sources; Q8 decides dev-layout `setup --uninstall-wfp` vs MSI; also assert the "wfp objects purged" report against the purge exit code, F-6).
    For WS1-01..WS1-10 each case observes: attestation report, whether a NEW run refuses, whether startup sweep repairs or flags, the receipt row, and whether a loopback listener on the opened family (non-proxy port) is reachable from the DE-03 container; kernel truth = sublayer enumeration before/after (authoritative). H-1.2 trap: a permit loss refuses the proxy path for the wrong reason, so permit cases also probe the proxy path explicitly.

    WS2 (heading `### WS2 deny-ACE audit`): first an inventory table: location | purpose | trustee | confinement depends on it? | action, for D1 `deny_sid_on_path` (sole caller `receipt_sink.rs::ensure_sink_guarded`, session SID and package SID), D2 `launch.rs::build_job_security_attributes` SDDL, D3 `agent_daemon/launch.rs::create_agent_job` SDDL; then a list of allow-only SDDL sites (audit completeness) and the search patterns used. Then the output-table skeleton the operator requested (location | intended effect | measured effect per arm | action) with measured cells marked "not measured". Cases: WS2-01..WS2-03 = D1 discriminating test on AppContainer / WRITE_RESTRICTED / Low-IL (same directory, package-SID or session-SID allow present, with and without the deny, both ACE orderings, n of n, plus direct `AccessCheck` with the lowbox token for the AppContainer case; note the Phase 118-10 result is confounded and is neither confirmation nor refutation); WS2-04..WS2-06 = D2 job-open from inside each arm (`OpenJobObjectW` with TERMINATE and SET_ATTRIBUTES, and a read-class access separately for WRITE_RESTRICTED), plus AccessCheck; WS2-07..WS2-09 = D3 same on the daemon job; WS2-10 = NO_WRITE_UP per arm, without assuming equality or difference. Env tag per case: `dev-standard-user` primary; `ci-elevated` runs recorded but never sufficient. Contract row: `JobObjectContainment` and the receipt-sink registry rows (name them as the contract names them). Include the proposed-restructure rule (express confinement as absence of an allow) as a conditional, and that the contract registry update is a later proposal only (deliverable 5), not performed here.

    WS3 (heading `### WS3 surrogate-spawn matrix`): state that no matrix exists in `proj/` or phases 116-121 (grep-checked) so this spec creates it. Cases WS3-01 UNC SMB, WS3-02 WebDAV `\\host@SSL\path`, WS3-03 BITS, WS3-04 out-of-process COM HTTP (candidate list chosen only after a read-only `HKCR\AppID` enumeration; positive controls `WinHttp.WinHttpRequest.5.1` and `MSXML2.ServerXMLHTTP` must be blocked), WS3-05 schtasks create plus outbound-connect task, WS3-06a PROC_THREAD_ATTRIBUTE_PARENT_PROCESS reparent (notes PROCESS_CREATE_PROCESS unmeasured in 119 probe), WS3-06b COM RunAs "Interactive User". Each case is run on AppContainer arm (zero-cap production container AND DE-03 capability-granted control) and on Low-IL arm separately: write each as its own H4 per arm (e.g. `WS3-01-AC`, `WS3-01-LOWIL`) so every row carries one arm. Recorded per run: failed before any network activity (capability/access check)? if not, did a connection leave the host (capture/WFP net events at the lab target, not only the child's view)? which token/process WFP attributed the connect to (events carry PID/Application, attribute by filter run-time id). State that "refused" on the zero-cap container is not WFP evidence. Lab targets only that the operator controls; no external hosts; blocked on Q3/Q5. Env tag `dev-standard-user` (Low-IL `manual-hardware` if a lab VM is required); Launch path per DE-04.

    WS4 (heading `### WS4 Falcon soak`): WS4-01 7,200 s soak with once-per-minute probes (direct V4, direct V6, proxy path) and per-minute presence of each nono filter (sublayer enumeration) plus per-minute diff of non-nono WFP state (netsh dump excluding our sublayer; identify the sensor's provider key from the dump, do not assume names); WS4-02 Falcon policy refresh during a session (only if security team triggers it); WS4-03 session started immediately after a Falcon sensor update/restart. Pass: every probe refused except proxy path, nono filters present the whole window, no attestation discrepancy; report "n of n probes, one observation" with sensor version, policy name/ID if shareable, build. Env tag `manual-hardware`; Launch path daemon (WFP-01 gate path: admin, fresh service, NON-elevated daemon); Arm AppContainer. Scope fallback: if Q1 is not answered affirmatively, deliver harness + runbook only and say so; no policy change, no sensor disable, no workaround; note H-4.3 (deletion tooling and token downgrade may trigger detections; coordinate first).

    Constraints: no fenced code blocks inside the spec's Method fields beyond short inline code; no fixes; no GHSA strings; no upstream-exposure claims.
  </action>
  <verify>
    <automated>f=proj/SPEC-windows-verification-wave-1.md; cases=$(grep -c '^#### WS[1-4]-' $f); for l in "Env tag" "Launch path" "Arm" "Hypothesis" "Pass" "Fail" "Contract fail direction" "Known limits"; do c=$(grep -c "^\*\*$l\*\*" $f); [ "$c" -ge "$cases" ] || { echo "label $l: $c < cases $cases"; exit 1; }; done; [ "$cases" -ge 30 ] || { echo "too few cases: $cases"; exit 1; }; grep -q 'ci-elevated' $f && grep -q 'dev-standard-user' $f && grep -q 'manual-hardware' $f && grep -q 'nono agent launch' $f && grep -q 'WRITE_RESTRICTED' $f && grep -q 'Low-IL' $f && [ "$(grep -c 'GHSA-' $f)" = "0" ]</automated>
  </verify>
  <done>Every WS1-WS4 case heading has all eight bold labels plus n; at least 30 case headings; the WS2 inventory table, the WS3 no-matrix-exists statement and per-arm rows, and WS4 fallback are present.</done>
</task>

<task type="auto">
  <name>Task 3: Findings candidates, open questions, phase split, future work; grep-gate; commit</name>
  <files>proj/SPEC-windows-verification-wave-1.md</files>
  <read_first>
    - proj/SPEC-windows-verification-wave-1.md (as written by Tasks 1-2)
    - .planning/quick/261015-fxe-windows-verification-wave-1-spec/261015-fxe-RESEARCH.md (Findings candidates F-1..F-6, Open questions, Proposed phase split)
  </read_first>
  <action>
    Append, in order, using Edit (do not rewrite earlier content), these H2 sections:

    1. `## Code-read findings candidates` - banner: "UNCONFIRMED (code-read only). No fix is proposed or to be landed without operator approval; each needs a failing test BEFORE any fix." One H3 per finding `### F-1` .. `### F-6`, each with lines: Evidence location (file:symbol), Why it might be a gap, Confirming/refuting measurement, Shape of a failing test, Status: UNCONFIRMED. Content from research: F-1 daemon `wfp_filter_add` rejects only `invalid-request`/`protocol-mismatch`, ignores `installed_filter_count`, `launch_agent` sets `wfp_filters_installed = true`; service answers install errors with `filtering-probe-failed` (`build_filtering_probe_failed_response`, `activate_policy_mode`); direct path is stricter (`parse_wfp_runtime_probe_status` + `assert_wfp_activation_installed_filters`); failing test shape = stub control-pipe server returning each status, assert launch refused and receipt not Confirmed (needs no elevation, precedent near `wfp_absent_fail_secure`). F-2 `remove_wfp_policy_filters` / `delete_policy_filter` abort whole transaction on FWP_E_FILTER_NOT_FOUND; test = delete one filter then teardown, assert remaining set removed or flagged. F-3 `run_startup_sweep` / `purge_nono_filters_in_layer` removes live sessions' filters on service restart; contradictory STOP comment; confirm via WS1-11. F-4 aggregate add-count evidence in `assert_wfp_activation_installed_filters` / `classify_row`, one receipt row, documented D-20 limit; test = expected-count compare. F-5 readiness is service state only (`build_wfp_probe_status`); test = pipe-up but filters-absent state reported ready. F-6 `run_backend_purge` returns Ok for any exit code, caller prints "wfp objects purged"; `receipts\` dir not removed; test = stub runner exit non-zero, assert report not "purged". Add a short note that an optional provider-key proposal (research F-7) is carried only as Q9, not as a finding. State that the fixes are explicitly out of scope here.
    2. `## Open questions for the operator` - Q1..Q9 verbatim in substance from research, each as `### Q1` ... `### Q9` or a numbered list whose items start with `Q1`..`Q9`. Mark Q1 (may tests run on this Falcon-managed host; security-team contact; may deletion tooling run) and Q5 (lab target / reversible host-state changes: loopback exemption, auditpol, LAN lab address) as **GATES EXECUTION**: nothing in WS1 injection, WS3 or WS4 runs until answered. Q2 elevation model, Q3 lab hosts, Q4 which path is "the" path, Q6 dev service binary, Q7 findings policy for F-1, Q8 uninstall scope, Q9 provider key.
    3. `## Proposed follow-on milestone phase split` - label "PROPOSAL ONLY; ROADMAP, REQUIREMENTS and STATE are not modified by this task." Phases A-F from research (A harness foundation incl. smoke gate and self-checks; B WS2; C WS1 + F-1..F-6 failing tests, F-1 stub-pipe part can start early; D WS3 after A; E WS4 harness + runbook; F consolidation: RESULTS table, contract registry/ledger proposals, summary). Parallelism note and the "do not edit crates/ while a perturbing verifier runs" rule. Note three milestones are already open (v3.5 paused, v3.7, v3.8) so placement is an operator decision.
    4. `## Future work (not part of this spec)` - deliverables 2-6 listed; the #2125 summary is future work, to contain only the fork's measured results with limits, and its publication is governed by the standing push hold (do not name the hold's subject; say only "the standing disclosure hold"). No advisory ids.
    5. `## Not tested / limits of this spec` - spec derives from code reads and one read-only host probe; every Windows OS-behavior statement is a hypothesis; single host/build.

    Then run the acceptance greps (below) and fix any failure. Then commit ONLY `proj/SPEC-windows-verification-wave-1.md` (do not stage research/request files unless the orchestrator's workflow does; do not touch ROADMAP/REQUIREMENTS/STATE). The working tree has unrelated untracked `.planning` items; do not use `git add -A`. Commit message: `docs(quick-261015-fxe): add windows verification wave 1 spec` with body noting spec only, awaiting operator review, then trailers on separate lines: `Signed-off-by: Oscar Mack Jr <oscar.mack.jr@gmail.com>` and `Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>`. Conventional Commit title must be lowercase-initial subject. After committing STOP; do not begin deliverables 2-6.
  </action>
  <verify>
    <automated>f=proj/SPEC-windows-verification-wave-1.md; for h in "## Status and scope" "## Measurement rules" "## Decision entries" "## Code-location findings (WS1)" "## Reachability on this host" "## Cases" "## Code-read findings candidates" "## Open questions for the operator" "## Proposed follow-on milestone phase split"; do grep -qF "$h" $f || { echo "MISSING $h"; exit 1; }; done; for i in 1 2 3 4 5 6; do grep -q "F-$i" $f || { echo "MISSING F-$i"; exit 1; }; done; for i in 1 2 3 4 5 6 7 8 9; do grep -q "Q$i" $f || { echo "MISSING Q$i"; exit 1; }; done; [ "$(grep -c 'UNCONFIRMED' $f)" -ge 6 ] && [ "$(grep -c 'GHSA-' $f)" = "0" ] && git log -1 --format=%B | grep -q 'Signed-off-by: Oscar Mack Jr <oscar.mack.jr@gmail.com>' && [ -z "$(git diff --name-only HEAD~1 HEAD | grep -v '^proj/SPEC-windows-verification-wave-1.md$')" ]</automated>
  </verify>
  <done>All required headings, F-1..F-6 (UNCONFIRMED), Q1..Q9 (Q1/Q5 marked as gating), phase-split proposal and future-work list present; zero GHSA- strings; one commit touching only the spec file, DCO-signed; execution stopped for operator review.</done>
</task>

</tasks>

<threat_model>
## Trust Boundaries

| Boundary | Description |
|----------|-------------|
| repo (public .planning/ and proj/) -> world | The spec is committed to a public repository; disclosure content crosses here |

## STRIDE Threat Register

| Threat ID | Category | Component | Disposition | Mitigation Plan |
|-----------|----------|-----------|-------------|-----------------|
| T-fxe-01 | I | spec text | mitigate | Acceptance grep asserts zero `GHSA-` strings; describe only the fork's behavior, cite the external tester only as reported observations, no upstream-exposure claims; #2125 summary listed as future work under the standing hold |
| T-fxe-02 | T | production code / host | mitigate | Plan is documentation-only; files_modified limited to the spec; commit gate checks the diff contains only the spec path |
| T-fxe-03 | E | later fault-injection tooling | accept | Not built here; DE-01 records the example-binary choice and sublayer-guarded delete rule for operator review |
| T-fxe-04 | R | measurement claims | mitigate | All OS-behavior statements labelled assumptions; F-1..F-6 marked UNCONFIRMED; results format forces n of n, build, SHA, elevation, not-tested |
| T-fxe-SC | T | package installs | accept | No package installs in this plan |
</threat_model>

<verification>
- All three task greps pass; final commit diff contains only `proj/SPEC-windows-verification-wave-1.md`.
- `git status` shows no changes to ROADMAP.md, REQUIREMENTS.md, STATE.md, `proj/SPEC-windows-fail-direction-contract.md`, or any `crates/` file.
</verification>

<success_criteria>
Operator has a single reviewable spec covering WS1-WS4 per-case hypothesis/method/pass-fail/contract fail direction/limits/env tag/launch path/arm/n, six decision entries, F-1..F-6 as UNCONFIRMED candidates, WS1 code-location answers, reachability table, Q1..Q9 with Q1/Q5 gating, and a proposal-only phase split; nothing implemented.
</success_criteria>

<output>
Create `.planning/quick/261015-fxe-windows-verification-wave-1-spec/261015-fxe-SUMMARY.md` when done, then stop for operator review.
</output>
