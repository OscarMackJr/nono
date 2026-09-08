---
phase: 119-security-model-boundary-statement
plan: 05
subsystem: security-docs
tags: [windows, ppl, appcontainer, wfp, etw, wdac, hcs, adr, security-boundary]

# Dependency graph
requires:
  - phase: 119-02
    provides: "The live PPL/supervisor-posture probe measurement (119-D08-PPL-PROBE-RESULT.md §9), obtained after the GLE=203 broker-spawn blocker was fixed"
provides:
  - "proj/ADR-119-windows-technique-decision-log.md — six Windows isolation techniques (HCS, PPL, WFP ALE beyond connect-time, ETW, AppContainer capability grants, WDAC) each ruled in or out, with reasoning grounded in current code and a named reversal trigger"
affects: [119-06, "any future Windows security-model phase revisiting these six techniques"]

# Tech tracking
tech-stack:
  added: []
  patterns:
    - "ADR-116 shape reused: Context / per-item ruling / Reversal Triggers / Consequences / References"
    - "Measured-not-reasoned evidence citation: a live probe transcript quoted verbatim rather than asserted from a security model's theory"

key-files:
  created: [proj/ADR-119-windows-technique-decision-log.md]
  modified: []

key-decisions:
  - "PPL ruling: ruled out FOR NOW on measured evidence (PROCESS_VM_WRITE and PROCESS_TERMINATE both DENIED, win32 status 5), explicitly NOT claiming THREAD_SET_CONTEXT is blocked because it was never attempted (no thread was discoverable) — the probe's own §9.4 boundary on what may and may not be claimed"
  - "ADR-65's literal §6 verdict quoted inline in the AppContainer-capabilities and WDAC rulings, without relocating ADR-65 or presupposing its verdict changes"
  - "The recently-fixed GetLastError=203 broker defect is cited as corroborating (not decision-driving) evidence for the AppContainer-capabilities ruling — the fix touched only environment-variable construction, not the empty-capability SECURITY_CAPABILITIES shape"
  - "Corrected a stale note in 119-CONTEXT.md: the §4 source file (.planning/NONO_WINDOWS_DESIGN_REVIEW_FUTURE_PHASE_v0.1.md) is tracked in git (commit c81f60f4), not untracked as CONTEXT's canonical_refs section stated at context-gathering time"

requirements-completed: [BOUND-03]

# Metrics
duration: ~20min
completed: 2026-09-08
---

# Phase 119 Plan 05: Windows Technique Decision Log Summary

**Wrote `proj/ADR-119-windows-technique-decision-log.md` ruling all six §4 state-of-the-art Windows isolation techniques in or out, with the PPL ruling grounded in Plan 119-02's live probe measurement (two DENIED write-oriented opens, one unattempted thread-context call named explicitly as unmeasured rather than rounded into a broader claim).**

## Performance

- **Duration:** ~20 min
- **Completed:** 2026-09-08T17:43:22Z
- **Tasks:** 1
- **Files modified:** 1 (created)

## Accomplishments
- All six §4 techniques (HCS, PPL/Restricted User Mode, WFP ALE beyond connect-time, ETW, AppContainer capability profiles as positive grants, WDAC) carry a written verdict, reasoning grounded in current code, and a named reversal trigger.
- The PPL ruling quotes `119-D08-PPL-PROBE-RESULT.md` §9's `GetLastError()`/win32-status values verbatim, names the `BrokerLaunchNoPty` arm and supervisor PID, and carries all four §9.4 scope limits (THREAD_SET_CONTEXT unmeasured; target integrity level unverified; read-access class never probed; single host/single run).
- ADR-65's literal §6 verdict ("lean No-go / Conditional-go for a near-term production-driver milestone") is quoted inline in two rulings (AppContainer capabilities, WDAC) without relocating ADR-65 or presupposing its verdict changes, per D-02/D-06.
- Corrected a stale "currently untracked" note inherited from `119-CONTEXT.md` about the §4 source file — verified tracked at commit `c81f60f4` and recorded the correction in the ADR's Context section rather than silently propagating outdated planning-time information.

## Task Commits

Each task was committed atomically:

1. **Task 1: Write the six rulings, reversal triggers, and consequences** - `dea5f78a` (docs)

**Plan metadata:** (this commit)

## Files Created/Modified
- `proj/ADR-119-windows-technique-decision-log.md` - Six per-technique rulings (verdict + reasoning + reversal trigger), a Reversal Triggers + Re-Test Point section (6 named conditions), a Consequences section (6 numbered implications), and a References section citing every file/line used

## Decisions Made
- **PPL ruled OUT for now, not permanently, on measured (not reasoned) evidence.** The probe measured two write-oriented `OpenProcess` denials (`PROCESS_VM_WRITE`, `PROCESS_TERMINATE`, both `win32 status 5`/`ERROR_ACCESS_DENIED`) but the third access class (`OpenThread(THREAD_SET_CONTEXT)`) was never attempted because no thread was discoverable in the confined child's process/thread snapshot — the ADR states this as an unmeasured gap, not a denial, per `119-D08-PPL-PROBE-RESULT.md` §9.4's explicit MAY/MUST NOT boundary.
- **AppContainer-capabilities and WDAC rulings both independently converge with ADR-65's minifilter verdict** on the same underlying judgment (existing WFP + AppContainer/Low-IL composition already covers the load-bearing case at lower cost than the OS-native alternative under evaluation) — named explicitly in Consequences item 4 as a cross-ruling consistency worth recording, not treated as reopening or presupposing a change to ADR-65's own verdict.
- **The `GetLastError=203` broker-spawn fix is corroborating evidence only.** Cited in the AppContainer-capabilities ruling to show the empty-capability `SECURITY_CAPABILITIES{ CapabilityCount: 0 }` shape is actively maintained code (the fix touched only environment-variable construction around it), not as the basis for the ruling itself.

## Deviations from Plan

None - plan executed exactly as written. One factual correction was made within the ADR itself (the §4 source file's git-tracked status, verified live rather than trusted from `119-CONTEXT.md`'s scouting note) — this is documentation accuracy, not a deviation from the plan's instructions, and the plan's own `<read_first>` anticipated this exact possibility ("if this file is genuinely absent... note that in the ADR's References section rather than inventing §4's wording from memory"). The file was present, so the correction is the inverse case: noting it is tracked when a stale note said otherwise.

## Issues Encountered
- `proj/` is a gitignored-but-tracked directory (`.gitignore:16`), the same pattern already documented for `docs/cli/development/` in project memory. `git add proj/ADR-119-windows-technique-decision-log.md` silently staged nothing; `git add -f` was required. Recorded here so a future executor checks `git status --short` before assuming a plain `git add` succeeded on any `proj/`-scoped file.

## User Setup Required
None - no external service configuration required.

## Next Phase Readiness
- `proj/ADR-119-windows-technique-decision-log.md` is ready for Plan 119-06 to link from `docs/cli/internals/security-boundary.mdx`'s compact summary table (per D-05).
- No blockers. The PPL ruling's named reversal trigger (a future probe obtaining a write-capable supervisor handle, or a successful `OpenThread(THREAD_SET_CONTEXT)`) is the one condition future Windows security-model work should check before treating this ADR as still current.

---
*Phase: 119-security-model-boundary-statement*
*Completed: 2026-09-08*

## Self-Check: PASSED

- FOUND: `proj/ADR-119-windows-technique-decision-log.md`
- FOUND: `.planning/phases/119-security-model-boundary-statement/119-05-SUMMARY.md`
- FOUND commit: `dea5f78a` (ADR-119 content)
- FOUND commit: `a70c10ba` (this summary)
