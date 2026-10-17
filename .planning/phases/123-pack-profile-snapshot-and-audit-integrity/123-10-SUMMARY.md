---
phase: 123-pack-profile-snapshot-and-audit-integrity
plan: 10
subsystem: nono-cli retention
tags: [integ-02, integ-06, retention, fail-closed, audit-cleanup]
requires: [123-05, 123-07]
provides: [rollback_runtime::plan_size_pruning, audit cleanup --max-total-size, capability decision dedupe]
key-files:
  modified:
    - crates/nono-cli/src/rollback_runtime.rs
    - crates/nono-cli/src/audit_commands.rs
    - crates/nono-cli/src/cli.rs
decisions:
  - "--max-total-size is u64 megabytes (same as upstream 1819); garbage/negative rejected by clap"
  - "Size selection is unioned with --keep/--older-than and computed over the sessions the other filters leave behind"
  - "Capability decisions without a request_id are never collapsed"
metrics:
  completed: 2026-10-17
  tasks: 2
---

# Phase 123 Plan 10: unknown-size retention and audit cleanup --max-total-size Summary

Size-based deletion now refuses to act on an under-counted size at both decision sites, `nono audit cleanup` gains `--max-total-size <MB>`, and capability decisions are counted once per request_id.

## Commits
- c53e513c test(123): add red tests for unknown-size retention and audit cleanup max total size
- 14e94b42 fix(123): never prune by an unknown size and add audit cleanup max total size

## What changed
- `rollback_runtime::plan_size_pruning` (pure): `Unknown{unreadable}` when the total or any non-alive candidate has unreadable entries, else `NotNeeded`/`Prune(indices oldest-first)`, saturating math. `enforce_rollback_limits` keeps the count-based branch unchanged, replaces the plan-05 `.bytes` bridge with the planner, and on Unknown deletes nothing, `tracing::warn!`s and prints one stderr line with the count.
- `audit_commands`: `max_total_size_split_at` ported with its 4 upstream tests (+1 saturation test); `select_by_max_total_size` returns `Unknown` if any session has unreadable entries. In `cmd_cleanup` only the size-based selection is skipped on Unknown (message printed); other filters still run and exit is Ok. Guard accepts the flag; dry-run marks size-selected sessions.
- Plan 07 consumer: `dedupe_capability_decisions_by_request_id` (last event wins, order preserved) feeds the human counter line; JSON keeps raw `capability_decisions` and adds `capability_decisions_deduped_count`.

## Verification
- RED (against stubs): 11 of 20 selected tests failed on assertion. Honest caveats: `max_total_size_split_at_removes_everything_when_already_kept_exceeds_budget` and `..._saturates_...` passed against the zero-returning stub (vacuous green pre-change); the two cli parse tests passed because the flag field was added with the stubs (the field is trivially its own implementation).
- GREEN: 26 tests pass across `rollback_runtime::tests`, `audit_commands::tests::`, `cli::parser_tests::audit_cleanup` (each selector ran >= 1 test). `cargo fmt --all -- --check` clean; `cargo clippy -p nono-sandbox-cli --all-targets -- -D warnings -D clippy::unwrap_used` clean on the Windows host.
- No cfg-gated Unix code touched, so the cross-target clippy runs were not repeated.

## Not proven
- `enforce_rollback_limits` and `cmd_cleanup` wiring (Unknown branch behavior end to end, stderr text, dry-run marker, JSON key in `print_show_json`) have no behavioral test; only the pure functions are tested. Perturbation (ignore the unreadable count) deferred to plan 15.
- When the lower-bound total is under the limit but unreadable > 0, the planner reports Unknown (warns each launch while the unreadable entry persists); intentional fail-closed choice.
- Cleanup selection semantics (union with the other filters; size budget over the remainder) differ from upstream's intersection-style narrowing; a deliberate adaptation to the fork's union style per plan.

## Deviations from Plan
- The CLI parse tests live in `cli::parser_tests` (the module's real name), not `cli::tests`.
- No docs page updated.

## Known Stubs
None.

## Self-Check: PASSED (files and commits exist; not security evidence)
