---
phase: 126-path-semantics-adaptations
plan: 01
subsystem: path-semantics
tags: [windows, path, reparse, security]
requires: []
provides:
  - nono::paths_start_with / nono::paths_eq (single Windows-aware component compare)
  - nono::windows_path_syntax_violation + WindowsPathViolation (D-09)
  - nono::collect_link_hops, classify_reparse_tag, ReparseKind, MAX_SYMLINK_HOPS (D-13/D-17)
affects: [126-02 and later plans consuming the primitives]
key-files:
  modified:
    - crates/nono/src/path.rs
    - crates/nono/src/lib.rs
    - crates/nono/src/sandbox/windows.rs
    - crates/nono-cli/src/protected_paths.rs
decisions:
  - "Compare uses OsStr::eq_ignore_ascii_case (no lossy UTF-8 conversion); no windows-sys feature added (D-22)"
  - "collect_link_hops uses a restart-walk design so relative targets and '..' re-resolve correctly; hop cap errors rather than truncates"
metrics:
  tasks: 2
  completed: 2026-10-20
---

# Phase 126 Plan 01: Core path-equivalence primitive Summary

One core implementation of Windows-aware path comparison (ASCII fold, verbatim and UNC-verbatim strip, component-wise), a pure cross-platform D-09 syntax predicate, and a fail-closed link-hop collector with the D-17 reparse-tag classifier.

## Commits
- be59faf4: compare helper + syntax predicate; windows.rs helpers delegate; protected_paths.rs copies (`path_starts_with`, `paths_equal`, their `#[allow(dead_code)]`) deleted
- db86b146: link-hop collector + classifier

## TDD evidence
RED (assertion-level, stub with pre-change semantics): Task 1 stub run: 8 failed / 7 passed (case variant, verbatim, UNC verbatim, eq spellings, all four syntax_violation tests failed by assertion). Task 2 stub run: 8 failed (classify follow/fail-closed, all link_hops chain/missing-tail/cap x2/cycle/unreadable) by assertion.
GREEN: `path::` 25 passed; windows.rs `windows_paths_start_with_case_insensitive_matches_drive_case` unmodified and passing; `protected_paths::` 9 passed; `undo::link` 4 passed.

Perturbation proofs (sequential, restored after each):
- ASCII fold replaced by exact equality: 4 compare tests RED.
- Verbatim/UNC-verbatim strip disabled: paths_eq_spellings, paths_start_with_unc_verbatim, paths_start_with_verbatim_prefix RED.
- Hop cap `>=` to `>`: link_hops_cap_rejects_41 RED.
- read_link error branch replaced by unwrap_or_default: link_hops_unreadable_surrogate_fails_closed RED.

## Gates
- `cargo fmt --all -- --check` clean; `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` clean (host).
- `cross clippy --workspace --target x86_64-unknown-linux-gnu ...` exit 0 (both tasks).
- `cargo-zigbuild clippy --workspace --target x86_64-apple-darwin ...` (SDKROOT unset) exit 0 (both tasks).
- `cross test -p nono-sandbox --lib path::` 25 passed (Linux symlink chains, case-sensitive off-Windows).
- `Win32_Globalization` not present; `git diff crates/nono/src/error.rs` empty (no new NonoError variant); `is_link_or_reparse` not referenced in path.rs.

## Deviations from Plan
None of substance. The unreadable-surrogate branch is tested through a private `collect_link_hops_with` that takes an injectable `read_link`, since a real unreadable surrogate cannot be built portably. The reparse-attribute-only (non-`is_symlink`) case contributes no hop by construction and has no live fixture (cannot be created without a cloud/dedup filter driver).

## Known Stubs
None.

## Self-Check: PASSED
