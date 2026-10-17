---
phase: 123-pack-profile-snapshot-and-audit-integrity
plan: 04
subsystem: core-lib
tags: [env-glob, scrub, redaction, INTEG-06]
requires: []
provides:
  - nono::env_glob::env_var_glob_matches / validate_env_var_glob
  - ScrubPolicy::add_env_var_pattern (patterns reported via ScrubPolicyDiff.added_env_vars)
affects: [123-13, 123-14 (CLI wiring)]
tech-stack:
  added: []
  patterns: [iterative two-pointer wildcard matcher]
key-files:
  created: [crates/nono/src/env_glob.rs]
  modified: [crates/nono/src/scrub.rs, crates/nono/src/lib.rs]
key-decisions:
  - "Scrub patterns match ASCII case-insensitively on all platforms (not cfg!(windows) as the plan said)"
requirements-completed: [INTEG-06]
duration: ~20min
completed: 2026-10-17
---

# Phase 123 Plan 04: env glob matcher and scrub env-var patterns Summary

Shared linear `*`-glob matcher for env var names in the core, plus `ScrubPolicy` pattern support that reports through the existing `added_env_vars` field (no wire change).

## Commits
- 7b9cb52f test: red env_glob tests (6 of 7 failed on assertion against stubs)
- 2aa42aed feat: env_glob matcher and validator
- (scrub RED) test: red scrub env var pattern tests (4 of 13 failed on assertion)
- c43e3d5e feat: scrub policy env var patterns

## Verification
- `cargo test -p nono-sandbox --lib env_glob::tests::` 7 passed; `scrub::tests::` 13 passed; `audit::tests::` 18 passed.
- `cargo fmt --all -- --check` clean; `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` clean (Windows host).
- audit.rs untouched; no `RedactionConfig`.
- No cfg branches added, so cross-target clippy was not run (not claimed).

## Deviations from Plan
**[Rule 1 - consistency] Scrub patterns always case-insensitive.** Plan said `cfg!(windows)`. The existing exact-name set is lowercase-normalized and matched with `eq_ignore_ascii_case` on every platform, and diff output lists lowercase-normalized entries; storing patterns lowercased and matching exact-case on Unix would have failed to redact `MYAPP_X_SECRET`. Always-insensitive only widens redaction (the safe direction). The `env_glob` primitive itself stays exact-case unless the caller asks, so CLI allow/deny lists (plans 13/14) are unaffected.

Also: a heredoc-written NUL byte briefly landed in env_glob.rs (`'\0'` literal); fixed before the GREEN commit, and the tested file contains the `'\0'` escape.

## Known limits (honest scope)
- Perturbation proof is the RED-stub run only; I did not mutate the finished matcher to show each test fails.
- Pattern text in the diff is trimmed and lowercased (so the audit record shows `myapp_*_secret`).
- CLI wiring not done (plans 13/14).

## Self-Check: PASSED
Files and commits above exist (verified via git log; tests re-run green).
