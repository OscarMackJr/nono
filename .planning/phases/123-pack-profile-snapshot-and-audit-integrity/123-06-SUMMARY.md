---
phase: 123-pack-profile-snapshot-and-audit-integrity
plan: 06
subsystem: audit
tags: [exit-code, audit-finalization, supervised-runtime, INTEG-04]
requires: []
provides:
  - "FINALIZATION_FAILURE_EXIT_CODE (74) and shared finalize_reporting_exit_code wrapper"
  - "preserve_child_exit_after_profile_save (#1804 exit-code half)"
affects: [exec_strategy, exec_strategy_windows, output, docs/cli/features/audit.mdx]
key-files:
  modified:
    - crates/nono-cli/src/supervised_runtime.rs
    - crates/nono-cli/src/output.rs
    - crates/nono-cli/src/exec_strategy.rs
    - crates/nono-cli/src/exec_strategy_windows/mod.rs
    - docs/cli/features/audit.mdx
decisions:
  - "D-08: exit 74 (EX_IOERR) for finalization failure"
  - "D-09: replaces reported code only when child exited 0; stderr line never gated on --silent"
metrics:
  completed: 2026-10-17
---

# Phase 123 Plan 06: Finalization failure exit code Summary

A failed audit finalization now exits 74 when the child exited 0, keeps the child's own non-zero code otherwise, and always prints a "session unrecorded" line to stderr (not gated on `--silent`). Unix and Windows share one wrapper.

## Commits
- b1fa789b test(123): add red tests for finalization failure exit code
- 869028c6 fix(123): report a distinct exit code when audit finalization fails

## RED list (before Task 2)
7 of 14 `supervised_runtime::tests::` failed on assertion: mapper, child-zero, child-three, silent-line, both real-wrapper poisoned-recorder tests, and `no_raw_finalize_call_outside_wrapper`. (`poisoned_recorder_makes_real_finalize_fail` and the success test passed by construction.) After Task 2: 14/14 pass (the 14 count includes the 5 pre-existing PTY tests, 9 new; plus the Unix-only `profile_save_failure_preserves_child_exit_code`, which is cfg-gated off on this Windows host and was NOT run here).

## Changes
- `supervised_runtime.rs`: constant, pure mapper, `finalize_with_reported_exit` (injectable writer), `finalize_reporting_exit_code` (+ `_to` inner for tests), `preserve_child_exit_after_profile_save` (cfg not-windows).
- `output.rs`: `format_session_finalization_failure`, `print_session_finalization_failure(w, ..)`, `print_profile_save_failure(w, ..)`. These take a writer rather than printing to stderr directly, so they are assertable; no `silent` parameter exists.
- Both call sites replaced `finalize_supervised_exit(..)?` with the wrapper. On Unix the diagnostics footer keeps the child's code; only the value returned uses the reported code. Post-finalize work still runs.
- `audit.mdx`: new "Exit codes" section (audit.mdx is not gitignored; plain `git add` worked).

## Verification
- `cargo test -p nono-sandbox-cli --bin nono supervised_runtime::tests::`: 14 passed (Windows host).
- `cargo fmt --all -- --check`: clean. `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` (Windows host): clean.
- `cross clippy --workspace --target x86_64-unknown-linux-gnu -- -D warnings -D clippy::unwrap_used`: exit 0.
- `cargo-zigbuild clippy --workspace --target x86_64-apple-darwin -- ...` (SDKROOT unset): exit 0.
- Limitation: the cross gates were run WITHOUT `--all-targets` (per the plan command), so Unix-side test code (including the Unix-only #1804 test) was not compiled or executed on a Unix target. Not proven on Unix: the #1804 test passing at runtime.

## Deviations
- Test module got `#[allow(clippy::unwrap_used)]` (permitted for test modules by project convention).
- Print helpers take `&mut dyn Write` instead of writing to stderr directly; the public wrapper passes stderr. Needed to assert the line without capturing the process stderr.
- On Unix, a profile-save failure returns the reported (post-finalization) code, which equals the child's code unless finalization also failed.
- Plan item "apply upstream 'Profile save error' wording": N/A, no existing fork text to adapt; a new message was added.

## Deferred
- #1804 tty-probe half deferred: needs `terminal_prompt::consent_prompt_available`, absent in the fork.
- Perturbation proofs deferred to plan 16 per D-01.

## Known Stubs
None.

## Self-Check: PASSED
Commits b1fa789b and 869028c6 exist; modified files present. This self-check is not security evidence; the poisoned-recorder tests exercise one finalization failure mode (recorder lock) only, not disk-full or metadata/attestation write failures.
