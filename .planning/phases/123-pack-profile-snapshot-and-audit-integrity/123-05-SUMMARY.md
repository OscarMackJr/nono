---
phase: 123-pack-profile-snapshot-and-audit-integrity
plan: 05
subsystem: nono-cli session accounting
tags: [integ-02, dir-size, fail-closed, links]
requires: [123-01, 123-02]
provides: [state_paths::DirSize, state_paths::calculate_dir_size, SessionInfo.disk_size_unreadable]
affects: [rollback_runtime (bridged; plan 10 owns retention), audit/rollback listings]
key-files:
  modified:
    - crates/nono-cli/src/state_paths.rs
    - crates/nono-cli/src/audit_session.rs
    - crates/nono-cli/src/rollback_session.rs
    - crates/nono-cli/src/rollback_commands.rs
    - crates/nono-cli/src/audit_commands.rs
    - crates/nono-cli/src/rollback_runtime.rs
decisions:
  - "Missing walk root (NotFound at depth 0) counts as empty; every other walk/metadata error counts as unreadable"
  - "Links (is_link_or_reparse) count 0 bytes and directory links are skipped via skip_current_dir"
metrics:
  completed: 2026-10-17
  tasks: 3
---

# Phase 123 Plan 05: counted-unreadable dir size Summary

One shared `state_paths::calculate_dir_size` returning `DirSize { bytes, unreadable }` replaces two private swallow-all-errors copies; it never follows links, terminates on link cycles, and the unreadable count is surfaced in listings and JSON.

## Commits
- 8ae3109e test(123): add red tests for counted-unreadable dir size
- 3e35c52f fix(123): count unreadable entries and never follow links in session dir size
- 650e0884 test(123): add red tests for unreadable size labels
- 24ff2f32 feat(123): surface unreadable entry counts in session listings

## RED list (Task 1, against zero-returning stub, Windows host)
FAILED on assertion: `dir_size_sums_regular_files`, `dir_size_counts_unreadable_via_injected_metadata_error`, `dir_size_does_not_follow_link_or_cycle`.
Honest caveat: `dir_size_ignores_file_link_target` PASSED against the stub (expects 0 bytes, stub returns 0), so it was vacuous-green pre-change and only guards regression. `dir_size_counts_unreadable_directory` is cfg(unix) and was not run on this host. Task 3: `size_label_marks_unreadable` RED (stub returned empty string), green after impl.

## Results
- state_paths dir_size tests: 5 defined, 4 run on Windows, all pass (7 state_paths tests pass total). rollback_session 11, rollback_runtime 6, rollback_commands 20, audit_commands 5 pass.
- `audit_session::tests::discover_sessions_does_not_warn_when_legacy_audit_root_is_empty` FAILS: audit_session is on the known pre-existing Windows baseline failure list; not investigated, not verified against phase-base in this plan.
- `cargo fmt --all -- --check` OK; `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` on Windows host clean (after Task 3 consumes the new field).
- Cross-target: `cross clippy ... x86_64-unknown-linux-gnu` and `cargo-zigbuild clippy ... x86_64-apple-darwin` (--all-targets --keep-going) both report ONLY the known pre-existing 3 dead-code errors in `crates/nono-cli/tests/boundary_pointer_banner.rs`; no errors from this plan's code, including the cfg(unix) test twin.

## Not proven
- The cfg(unix) chmod-000 test has only been compiled/clippy'd for Unix, never executed.
- JSON key `disk_size_unreadable` in the three JSON builders and the cleanup labels have no behavioral test (inline in command fns); verified by grep and compile only.
- Perturbation (restore `filter_map(ok)`) is deferred to plan 15 as specified.
- Retention (`rollback_runtime`) deliberately ignores the unreadable count via a `.bytes` bridge; plan 10 owns that fail-closed change. Until then auto-prune still uses a possibly low total.

## Deviations from Plan
- [Rule 3] Task 2 commit also touched `audit_commands.rs`/`rollback_commands.rs` (one-line `disk_size_unreadable` literal additions) because the binary would not compile otherwise. Task 2 commit leaves clippy dead-field error on `disk_size_unreadable` until Task 3 (the intermediate commit is not clippy-clean).
- Task 3 additionally labelled the "freed" totals in cleanup output.
- During Task 3 I accidentally deleted `use super::*;` in rollback_commands tests; caught on compile and restored before the commit.
- No JSON-key test written (see Not proven); the planned second Task 3 behavior was not implemented as a test.

## Known Stubs
None.

## Self-Check: PASSED (files and the four commits exist; this is not security evidence)
