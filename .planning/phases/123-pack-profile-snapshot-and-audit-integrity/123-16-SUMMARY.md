---
phase: 123-pack-profile-snapshot-and-audit-integrity
plan: 16
subsystem: audit
tags: [perturbation, integ-04, integ-05, evidence]
requires: [03, 06, 07, 10, 15]
provides:
  - "INTEG-04 and INTEG-05 perturbation evidence appended to 123-PERTURBATION-EVIDENCE.md"
key-files:
  modified:
    - .planning/phases/123-pack-profile-snapshot-and-audit-integrity/123-PERTURBATION-EVIDENCE.md
metrics:
  completed: 2026-10-17
---

# Phase 123 Plan 16: Perturbation proofs for INTEG-04 and INTEG-05 Summary

Every exit-code, audit-before-act and wire-shape guard in INTEG-04/05 was shown to turn at least one test red when its guard was removed, except three recorded survivors/unreachable rows; no source was committed.

## Results

- INTEG-04 exit code (rows 1-8): all red on assertion (mapper, constant, message, wrapper silent gate, swallowed error, both finalize call sites). Row 9 (`preserve_child_exit_after_profile_save`) is cfg(not windows): not locally reachable.
- INTEG-04 dispatcher (rows 10-18): all red, including every HandleKind (Pipe, JobObject, File skip rows), emit-after-broker (7 red), compensating event removed / always AfterPrompt, second success event, strict denials, and dedupe first-wins/none. The two plan-07 green-by-design guards (`broker_success_adds_no_second_event`, `denials_still_best_effort`) now have recorded bites.
- INTEG-05: one rename in each of the 8 variants turns `audit_event_payload_golden_vectors` red with a distinct variant label; `RejectStage` rename_all, a no-skip new field, VARIANT_COUNT, round-trip (`skip_deserializing`), and the plan-03 append-failure test (state advanced before the write, 3 variants of the edit) all red. A 9th variant is a compile error E0004 in `payload_tag` (text recorded). Plan 14's `added_env_vars` key is pinned by the populated session_started vector (wire key only, not the routing).

## Survivors / not reachable (honest)

- INTEG-04 row 11b: swallowing a REAL append error in the production `strict_append` closure survives (seam test injects its own closure; poisoned-lock tests hit the other arm). Not closed: recorder fields are private outside `audit`.
- INTEG-05 row 11: a never-populated skipped field is invisible to any vector (expected); row 11b shows the populated vector catches it once it sets a value.
- INTEG-04 row 9 and the Unix call site (row 7, text scan only) need a Unix host.

## Deviations

- Plan named `emit_to_ledger_strict`; the real symbol is the `strict_append` closure / inner dispatcher parameter. Rows were written against those.
- Row 3 of INTEG-04 interpreted as "mapper always returns the child code".
- Extra rows added: 11b (INTEG-04), 2c, 11b, 14b, 14c (INTEG-05).
- No gap tests were needed or committed; no commits touched `crates/`.

## Commits

- 65f88e18 docs(123): record integ-04 perturbation evidence
- 83d25b99 docs(123): record integ-05 perturbation evidence
- this SUMMARY

## Verification

`supervised_runtime::tests::` 14 passed, `capability_handler_tests::` 48 passed, `audit_commands::tests::` 15, `audit::tests::` 18 passed on the restored tree; `git diff --quiet -- crates/` clean. STATE.md / ROADMAP.md untouched.

## Self-Check: PASSED (not security evidence)
