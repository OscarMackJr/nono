---
phase: 119-security-model-boundary-statement
plan: 02
subsystem: infra
tags: [windows, appcontainer, mic, sandbox, ppl, security-boundary, broker]

# Dependency graph
requires:
  - phase: 119-security-model-boundary-statement (plan 01)
    provides: D-15 payload-surface discovery scan machinery (unrelated subsystem; no direct dependency, same phase/wave)
provides:
  - "crates/nono-cli/examples/ppl_supervisor_probe.rs — standalone, Windows-gated, non-elevated probe binary for measuring whether a confined child can open its supervisor for PROCESS_VM_WRITE/PROCESS_TERMINATE/SetThreadContext"
  - ".planning/phases/119-security-model-boundary-statement/119-D08-PPL-PROBE-RESULT.md — the D-08 evidence record ADR-119/Plan 119-05 must cite for the PPL/Restricted-User-Mode ruling"
  - "A confirmed, reproducible finding: on this host, `WindowsTokenArm::BrokerLaunchNoPty`'s confined-child spawn is BROKEN (nono-shell-broker's CreateProcessW(AppContainer) fails with GetLastError=203/ERROR_ENVVAR_NOT_FOUND, deterministic, probe-independent)"
affects: [119-05 (ADR-119 PPL ruling — must cite this plan's evidence, not assume MIC theory), any future broker/AppContainer-spawn debug session]

# Tech tracking
tech-stack:
  added: []
  patterns: ["Live-measure-don't-assume for security claims (D-08's mandate)", "Control-test isolation: reproduce a suspected host defect with a trivial unrelated binary before blaming the purpose-built artifact"]

key-files:
  created:
    - crates/nono-cli/examples/ppl_supervisor_probe.rs
    - .planning/phases/119-security-model-boundary-statement/119-D08-PPL-PROBE-RESULT.md
  modified:
    - crates/nono-cli/Cargo.toml

key-decisions:
  - "Task 2 could not obtain the PROCESS_VM_WRITE/PROCESS_TERMINATE/OpenThread measurement D-08 asked for — nono-shell-broker's AppContainer CreateProcessW fails deterministically on this host (GetLastError=203) before any confined child exists. Per D-11's evidence-based framing, this is recorded as the finding itself (with full diagnostic evidence) rather than fabricated or deferred to CI."
  - "Corrected a stale doc comment on WindowsTokenArm::BrokerLaunchNoPty (launch.rs:1363-1375): it still describes the superseded Phase 51 'plain Low-IL primary token' design; the Phase 62-12/62-13 redesign made this arm AppContainer-lowbox-based. Documented in the D-08 result file for the next reader (not fixed in-line — out of this plan's stated file scope, and doc-only)."

requirements-completed: []  # BOUND-03 NOT marked complete — this plan supplies one of six inputs (the PPL measurement) to ADR-119 (Plan 119-05), which is where BOUND-03's "six rulings, written" requirement is actually satisfied. Marking it here would be premature.

# Metrics
duration: ~55min (Task 2 only, this session; Task 1 was committed in a prior session)
completed: 2026-09-08
---

# Phase 119 Plan 02: PPL/Supervisor-Posture Probe Summary

**Built a live Windows probe for the PPL/MIC supervisor-tamper question, then discovered — and root-caused with a control test — that the very sandbox arm it needed to run under (`BrokerLaunchNoPty`) cannot spawn a confined child on this host at all.**

## Performance

- **Duration:** Task 1 (prior session, not timed here) + Task 2 ~55 min (2026-09-08T01:29Z–02:22Z), most of it consumed by an unrelated host-slowness characteristic in the write-mode ancestor-DACL walk (~5 min per ancestor-ownership check)
- **Started (this session):** 2026-09-08T01:29:20Z
- **Completed:** 2026-09-08T02:21:49Z
- **Tasks:** 2/2 (Task 1 completed in a prior session, commit `debd03c1`; Task 2 completed this session)
- **Files modified:** 3 total across both tasks (`Cargo.toml`, the probe `.rs`, the result `.md`)

## Accomplishments

- **Task 1 (prior session, commit `debd03c1`):** Added the `Win32_System_Diagnostics_ToolHelp` windows-sys feature and wrote `crates/nono-cli/examples/ppl_supervisor_probe.rs` — a standalone, Windows-gated, non-elevated probe that walks its own process ancestry via `CreateToolhelp32Snapshot` to find the first Medium-or-higher-integrity ancestor, then attempts `OpenProcess(PROCESS_VM_WRITE)`, `OpenProcess(PROCESS_TERMINATE)`, and `OpenThread(THREAD_SET_CONTEXT)` against it, recording every `GetLastError()` verbatim (success or failure). Verified to build and print its report header unsandboxed. It had never been run under nono before this session.
- **Task 2 (this session):** Ran the probe live under `nono-ts-default` (the profile that deterministically selects `WindowsTokenArm::BrokerLaunchNoPty` per the arm-selection cascade). The confined child **never started** — `nono-shell-broker.exe`'s own `CreateProcessW` (with `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES`, the per-run AppContainer/lowbox spawn) fails with `GetLastError=203` (`ERROR_ENVVAR_NOT_FOUND`). Confirmed this is **not** specific to the probe binary via a control test (`cmd.exe /c echo`, no probe involved) that reproduces the identical failure in ~260ms. Traced the arm-selection code path to confirm `BrokerLaunchNoPty` really is what gets selected, and in doing so found that the arm's own doc comment is stale — it describes the pre-Phase-62 "plain Low-IL primary token" design, while the shipped code has spawned an AppContainer lowbox on this path since Phase 62-12/62-13. Checked and ruled out the simplest alternative explanations (AppXSvc stopped, AppLocker blocking, AppContainer subsystem unusable on this profile) before concluding, per D-11, that this is a genuine host-level broker defect and recording it as the finding.

## Task Commits

1. **Task 1: Build the probe binary** — `debd03c1` (feat) — *prior session*
2. **Task 2: Run the probe live under BrokerLaunchNoPty and record the transcript** — `54b487a1` (docs)

**Plan metadata:** (this commit, below)

## Files Created/Modified

- `crates/nono-cli/Cargo.toml` — added `Win32_System_Diagnostics_ToolHelp` windows-sys feature (Task 1, prior session)
- `crates/nono-cli/examples/ppl_supervisor_probe.rs` — the probe binary (Task 1, prior session)
- `.planning/phases/119-security-model-boundary-statement/119-D08-PPL-PROBE-RESULT.md` — full verbatim transcripts of all 5 live attempts, arm-selection evidence, root-cause diagnosis, and the honest plain-English finding (Task 2, this session)

## Decisions Made

- **The measurement could not be completed, and that is the honest, plan-sanctioned outcome (D-11).** Rather than reasoning from Mandatory Integrity Control theory to fill the gap — exactly what D-08 exists to forbid — the result file records precisely which API call fails, its exact return code, and the diagnostic steps taken to rule out probe-specific causes.
- **Did not fix the underlying broker defect.** This plan's scope is measurement, not repair; the `CreateProcessW(AppContainer)` `GetLastError=203` failure is out of scope for a `files_modified` list that does not include `nono-shell-broker/src/main.rs`, and root-causing a Win32 lowbox spawn failure to the line is a substantially larger investigation than this plan budgeted. Recorded as a suggested follow-up in the result file instead (§7).
- **Did not correct the stale `WindowsTokenArm::BrokerLaunchNoPty` doc comment in-line.** It is a real inaccuracy (found while establishing arm-selection evidence), but fixing it would touch `crates/nono-cli/src/exec_strategy_windows/launch.rs`, which is outside this plan's declared `files_modified`. Documented in the result file (§3, §7) instead so the next plan that touches that file can fix it with full context.
- **Did NOT mark `BOUND-03` complete.** This plan supplies one of six technique-ruling inputs (the PPL/Restricted-User-Mode measurement) that `proj/ADR-119` (Plan 119-05) will actually rule on. BOUND-03's "six rulings, written" requirement is satisfied there, not here — matching the project's established split-requirement pattern (e.g. Phase 110's PROF-03, Phase 111's CORE-02).

## Deviations from Plan

### Auto-fixed Issues

**1. [Rule 3 - Blocking] The plan's literal invocation and its documented `--allow` fallback both failed on filesystem-coverage gates the plan's own `<interfaces>` block did not anticipate**
- **Found during:** Task 2, first two invocation attempts
- **Issue:** The plan's exact command (no extra flags) failed on `nono`'s "executable path not covered" fail-closed check, because non-interactive runs skip the CWD-sharing prompt that `nono-ts-default`'s `workdir: {"access": "readwrite"}` relies on. The documented remediation the error message itself suggested (`--allow <examples-dir>`) then failed a *second*, distinct gate: the process's own current directory (the repo root) was not covered by any user-intent rule once one existed.
- **Fix:** Diagnosed both gates by reading `crates/nono/src/sandbox/windows.rs::validate_launch_paths` directly (not guessing), then used `--read <dir>` combined with setting the process CWD to that same directory — satisfying both the executable-coverage and execution-directory-coverage checks with a read-only (faster) grant.
- **Files modified:** None (invocation-only; no source change)
- **Verification:** The corrected invocation passed both filesystem-coverage gates and reached the broker spawn attempt (which then failed for the separate, host-level reason documented in the D-08 result file).
- **Committed in:** `54b487a1` (documented in the result file's §1, Attempts 1–4, rather than a separate fix commit, since no source changed)

**2. [Rule 3 - Blocking] `--workspace` (read+write) triggered an extremely slow, unrelated host-level ancestor-ownership-check path (~5 min per ancestor level, ~16+ min before being switched off)**
- **Found during:** Task 2, third invocation attempt
- **Issue:** Granting read+write access via `--workspace` invoked write-mode DACL/ancestor-traversal machinery (`ancestor-traverse guard`, `ancestor-RA guard` in `crates/nono/src/sandbox/windows.rs`) that took on the order of 5 minutes per ancestor directory to resolve ownership on this host — a pre-existing host characteristic, not a defect introduced or discovered by this plan.
- **Fix:** Switched to `--read` (read-only grant, sufficient since the probe only needs to execute, not write) with the CWD set directly to the granted directory, which reached the broker spawn attempt in under a second instead of tens of minutes.
- **Files modified:** None (invocation-only)
- **Verification:** The `--read` invocation reached the same failure point as the (killed) `--workspace` attempt, confirming the switch did not change what was being measured, only how fast the harness got there.
- **Committed in:** `54b487a1` (documented in the result file's §1–2, Attempt 3 vs. Attempt 4)

---

**Total deviations:** 2 auto-fixed (both Rule 3 — blocking harness issues in reaching the measurement, neither touching production code)
**Impact on plan:** Both deviations were invocation-only diagnosis, consistent with the plan's own instruction ("a wrong profile name or a missing session SID is a harness bug, not a finding about supervisor posture — diagnose before concluding"). Neither altered scope; both are documented in `119-D08-PPL-PROBE-RESULT.md` itself as part of the measurement's own provenance.

## Issues Encountered

- **The core issue — `nono-shell-broker`'s `CreateProcessW(AppContainer)` fails with `GetLastError=203`** — is documented exhaustively in `119-D08-PPL-PROBE-RESULT.md` rather than repeated here. It is the central finding of this plan, not a side issue: the plan's stated goal (measure the PPL/MIC supervisor-tamper question) could not be met, and the honest documentation of why is this plan's actual deliverable per D-11.
- The Bash tool used to drive PowerShell intermittently threw a transient Git-Bash mount-table error (`fatal error - add_item ... errno 1`) unrelated to nono; retrying the identical command always succeeded. Not a nono defect; not otherwise recorded.

## User Setup Required

None — no external service configuration required.

## Next Phase Readiness

- **Plan 119-05 (ADR-119) has a hard prerequisite gap**, not a green input: it cannot cite a live PPL/MIC measurement from this host for the `BrokerLaunchNoPty` arm, because none exists. It must either (a) treat SC4's supervisor-posture question as unresolved and name the broker defect as the blocking reason, or (b) obtain the measurement on a different host before ruling, per D-12's blast-radius discipline (is this host-specific or universal?).
- **A real, unscoped defect now exists in the `BrokerLaunchNoPty` spawn path** on this host (`nono-shell-broker`'s `CreateProcessW(AppContainer)` → `GetLastError=203`) that blocks every profile with `windows_low_il_broker: true` from spawning any confined child at all via a plain `nono run`. This is a functional regression risk beyond phase 119's own scope and is flagged in the result file's §7 as a suggested follow-up, not actioned here (out of this plan's declared file scope).
- `119-03` and `119-04` (both Wave 1, `depends_on: []`) are unblocked and can proceed independently of this plan's outcome.

---
*Phase: 119-security-model-boundary-statement*
*Completed: 2026-09-08*

## Self-Check: PASSED

- FOUND: `crates/nono-cli/examples/ppl_supervisor_probe.rs`
- FOUND: `.planning/phases/119-security-model-boundary-statement/119-D08-PPL-PROBE-RESULT.md`
- FOUND: `.planning/phases/119-security-model-boundary-statement/119-02-SUMMARY.md`
- FOUND commit: `debd03c1` (Task 1)
- FOUND commit: `54b487a1` (Task 2)
