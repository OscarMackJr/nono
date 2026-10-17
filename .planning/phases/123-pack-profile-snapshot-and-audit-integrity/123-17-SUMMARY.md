---
phase: 123-pack-profile-snapshot-and-audit-integrity
plan: 17
subsystem: verification-closeout
tags: [perturbation, dispositions, validation, INTEG-06]
requires: ["04", "08", "11", "12", "13", "14", "16"]
provides:
  - "INTEG-06 perturbation evidence (rows 1-26, plus sub-rows) appended to 123-PERTURBATION-EVIDENCE.md"
  - "123-INTEG06-DISPOSITIONS.md: all 14 INTEG-06 PRs plus the 6 delivered in INTEG-01..05, symbol-level evidence, 14 follow-ups"
  - "Phase gate record (fmt, clippy, both cross clippy gates, tests, baseline comparison) and 123-VALIDATION.md sign-off"
key-files:
  created:
    - .planning/phases/123-pack-profile-snapshot-and-audit-integrity/123-INTEG06-DISPOSITIONS.md
  modified:
    - .planning/phases/123-pack-profile-snapshot-and-audit-integrity/123-PERTURBATION-EVIDENCE.md
    - .planning/phases/123-pack-profile-snapshot-and-audit-integrity/123-VALIDATION.md
    - crates/nono-cli/src/profile/mod.rs
    - crates/nono-cli/src/profile_runtime.rs
    - crates/nono-cli/src/launch_runtime.rs
    - crates/nono-cli/src/exec_strategy/env_sanitization.rs
    - crates/nono-cli/src/exec_strategy_windows/launch.rs
requirements-completed: [INTEG-06]
completed: 2026-10-17
---

# Phase 123 Plan 17: INTEG-06 perturbation proofs, dispositions and phase gates Summary

Every absorbed INTEG-06 behaviour now has a recorded red-then-restored perturbation row, six suite gaps found by those rows were closed with test-only commits, the 14-PR batch (plus the 6 delivered under INTEG-01..05) is dispositioned with symbol-level evidence re-run on the day of writing, and the phase gates are recorded with the pre-existing and host-limited failures kept visible.

## Commits

| Commit | Message |
|--------|---------|
| d7dedb0e | test(123): close perturbation gap for windows build_child_env case folding |
| 8980f72f | test(123): close perturbation gap for unix env filter call sites |
| bc5eeaab | test(123): close perturbation gap for extends allowed roots |
| 0cdb0bb2 | test(123): close perturbation gap for profile redaction wiring |
| 5622fb98 | test(123): close perturbation gap for file-backed profile redaction validation |
| 6f89a6e8 | test(123): close perturbation gap for profile env pattern prepare wiring |
| 47c01baa | docs(123): record integ-06 perturbation evidence |
| da5e481e | docs(123): record integ-06 dispositions |
| fd581899 | fix(123): gate windows-only hook test helpers and repair the fake home literal |
| 53897e29 | docs(123): record phase gates and validation sign-off |

## Results

- **Perturbation rows:** about 60 recorded rows across core env_glob/scrub (1-6), CLI env filters (7-9b), extends and drafts (10a-13), credentials (14-18), hooks (19-22d), and redaction wiring (23-26c). Each shows the selector's test count (always >= 1), the red test names and "restored". `git diff --quiet -- crates/` was clean after every row and before every commit; no perturbed source was committed.
- **Suite gaps (blocker rule), each closed by a test-only commit made alone before the row was redone:** Windows `build_child_env` case folding (8a/8b), Unix env filter call sites via a source-scan class test (8c-f), extends user-dir root and draft own-dir (10a, 12), redaction launch wiring (25), file-backed redaction validation (26a), profile env pattern prepare wiring (26b).
- **Dispositions:** 20 rows in `123-INTEG06-DISPOSITIONS.md` (14 INTEG-06 + 6 delivered elsewhere); each of the 14 PR numbers is present (checked individually: counts 1-2 each); required strings present ("## Follow-ups", "Windows variable-form decision", "Phase 125", "T-36.5-01", "D-03"); no Evidence cell is a bare file name. #1692 env ABSORB / hostname SKIP (D-14/D-03), #1703 SKIP (T-36.5-01 kept, `verify_base_hash` shown), #1508 ALREADY SAFE (0 grep matches), #1801 ALREADY PRESENT (three `.with_writer` paths).
- **Gates (details in the evidence file `## Phase gate`):** fmt clean; workspace clippy clean; BOTH cross clippy gates ran locally. With `--all-targets` they report only the 3 pre-existing dead-code errors in `crates/nono-cli/tests/boundary_pointer_banner.rs` (Phase 119 plan 04); without `--all-targets` both exit 0. `cargo build --workspace --all-targets` exit 0; no `NonoError` or `ChangeType` variant added. Tests: `nono-sandbox --lib` 937 passed; `--tests` and `nono-sandbox-proxy` green; `--bin nono` 1941 passed / 9 failed, and all 9 fail identically at the phase base (44058685) in a scratch worktree, so no new failures.

## Deviations from Plan

### Auto-fixed Issues

**1. [Rule 1 - Bug] Unix test-build lint errors and a malformed test literal in plan 12's test module**
- **Found during:** Task 3 (first `cross clippy --all-targets` run)
- **Issue:** `profile/mod.rs` `hook_script_expansion` declared `use crate::test_env::EnvVarGuard` and `fn env_lock` unconditionally though only the Windows test uses them: two `-D warnings` errors in the Linux test build (invisible to Windows-host clippy). Also the fake-home literal in `hook_script_home_is_not_taken_from_env_home` contained a stray newline instead of a backslash-n.
- **Fix:** gated both helpers with `#[cfg(target_os = "windows")]`; repaired the literal; re-ran row 21 afterwards (still red).
- **Commit:** fd581899

**2. [Rule 2 - Missing coverage] Six suite gaps** found by the perturbations (listed above). The Unix env-filter, redaction-wiring and profile-prepare tests are source-scan class tests because the production functions cannot be driven without a full sandbox launch or a Unix build; they pin structure, not runtime behaviour.

**3. Plan row 8 mismatch:** the plan expected `cfg!(windows)` call sites in `profile_runtime.rs` validation; there are none (validation takes no case flag). Recorded as N/A (8g), and the validation call is covered by rows 26b/26c.

**4. Plan row 10 mismatch:** `extends_target_within_roots` has one containment check over a roots list, not three branches; rows are written against the three root sources plus the whole check.

## Known Stubs

None.

## Honest limits and open items

- **Not locally executed:** all `cfg(unix)` tests. Rows 8c-f and 22c/22d edit `cfg(unix)` files that the Windows host does not compile; they are proven red on TEXT by source-scan tests, not on a Unix build. Only a baseline `cross test` of `env_sanitization::tests::` (44 passed) ran on Linux.
- **Integration sweep did not complete:** `cargo test -p nono-sandbox-cli --test '*' --no-fail-fast` hit the hard 1500 s timeout (exit 124) inside the `env_vars` binary, where the `windows_run_*` live-run tests stall (host/console limitation). 12 binaries reported; failures seen were `audit_attestation` (2, "/bin/pwd: cannot find binary path") and nine `windows_run_*` tests, attributed by message and not re-run at the phase base.
- **Survivors recorded, not closed:** 9b (redundant empty-pattern check), and carried from plans 15/16: INTEG-04 row 11b (a real append error swallowed in the production `strict_append` closure turns 0 tests red; needs a recorder with injectable write failure outside the `audit` module), INTEG-01 rows 14b-ii/15a/16a/20 and row 17 (`remove_valid_pack_with_underscore_and_dot_works` stayed green, uninvestigated), several INTEG-03 layered-defense single-edit survivors.
- **Follow-ups captured in the dispositions doc:** Phase 125 Unix capability-decision recording (OQ-2); #1804 tty-probe half; profile model/schema drift outside the credential sections; Windows session metadata built with `ScrubPolicy::secure_default()` (`exec_strategy_windows/mod.rs:1223`, no `redaction_policy` on the Windows `SupervisorConfig`) so custom redaction extras are ignored on Windows (a known gap, not covered); #1819 `--max-total-size` unions with `--keep`/`--older-than` where upstream intersects (deliberate divergence); case-sensitive env credential destination matching; a cosmetic whitespace run in the client_assertion exclusion error message; the pre-existing `boundary_pointer_banner.rs` dead-code errors.
- **Row 21** covers the test-build arm of `hook_home_dir` only; the production `dirs::home_dir()` arm is unreachable from a unit test.
- STATE.md and ROADMAP.md were not touched; the untracked charter file was not committed.

## Self-Check: PASSED

- Created/modified files exist: `123-INTEG06-DISPOSITIONS.md`, `123-PERTURBATION-EVIDENCE.md` (contains "## INTEG-06", "## Phase gate", "## End state"), `123-VALIDATION.md` (`nyquist_compliant: true`, `wave_0_complete: true`).
- Commits d7dedb0e, 8980f72f, bc5eeaab, 0cdb0bb2, 5622fb98, 6f89a6e8, 47c01baa, da5e481e, fd581899, 53897e29 verified present in `git log`.
- `git diff --quiet -- crates/` clean. This self-check is not security evidence; the evidence is the perturbation rows.
