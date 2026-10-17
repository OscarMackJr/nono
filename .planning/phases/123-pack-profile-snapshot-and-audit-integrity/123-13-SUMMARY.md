---
phase: 123-pack-profile-snapshot-and-audit-integrity
plan: 13
subsystem: cli-env-filter
tags: [env-glob, env-allow, env-deny, INTEG-06, "#1692"]
requires: [123-04]
provides:
  - env allow/deny matching and validation via nono::env_glob at every caller
  - fatal malformed env patterns at profile prepare time
requirements-completed: [INTEG-06]
completed: 2026-10-17
---

# Phase 123 Plan 13: env var multi-wildcard filters Summary

Env allow/deny lists now accept `*` at any position (several per pattern) through the shared `nono::env_glob` matcher and validator; Windows matches names case-insensitively, Unix stays exact. The hostname half of #1692 stays declined.

## Commits
- c35c627e test: red tests (RED list below) plus `case_insensitive` parameter stubs and the hostname characterization test
- c1083b58 feat: matcher/validator delegation, profile-load fatality, old-grammar tests rewritten

## Caller class (read_first grep, every site)
- cli.rs: `parse_env_filter_pattern` (def :139) and the four `value_parser` sites (--env-allow/--env-deny on run and a second command, ~2170/2185/2695/2710)
- exec_strategy/env_sanitization.rs: `matches_env_var_patterns`, `is_env_var_allowed`, `is_env_var_denied`, `validate_env_var_patterns`
- exec_strategy.rs: 590/599 (execute_direct) and 808/815 (supervised/fork path), plus the `validate_env_var_patterns` re-export (:49)
- exec_strategy_windows/launch.rs: 832/837 (build_child_env); mod.rs :77/:79 are only imports
- profile_runtime.rs: the two `validate_env_var_patterns` sites (~1190/1204)
- layer_registry.rs:88 is a comment only
All production call sites of `is_env_var_allowed/denied` pass `cfg!(windows)`. The acceptance grep (`grep -rnE "is_env_var_(allowed|denied)\(" ... | grep -v "cfg!(windows)|fn is_env_var|assert|#[test]|use "`) printed nothing.

## RED list (Task 1, failing on assertion against the stubs)
- env_sanitization::tests::multi_wildcard_allows_infix_and_leading
- env_sanitization::tests::case_insensitive_deny_blocks_differently_cased_name
- env_sanitization::tests::case_insensitive_allow_is_exact_case_when_flag_false
- cli parse_env_filter_pattern_accepts_infix_and_leading_wildcards, _rejects_whitespace_and_equals
- malformed_pattern_is_fatal and the hostname test were green at RED. The hostname test (`net_filter::tests::hostname_midlabel_and_multi_wildcard_globs_stay_fatal`) is a characterization test, green by design: for the plan 17 disposition table the #1692 hostname half is SKIP (declined per D-14/D-03).

## Behavior changes
- `validate_env_var_patterns` / `parse_env_filter_pattern` reject empty, `=`, NUL, whitespace (error names the pattern and, for profiles, the field); trailing-only rejection removed.
- Old-grammar tests rewritten, not deleted: `test_env_var_allowed_mid_star_matches`, `test_validate_accepts_mid_star`, `test_validate_accepts_leading_star_with_suffix`, `test_validate_deny_vars_field_name_in_error` (now whitespace), cli `_middle_wildcard_now_accepted` / `_leading_wildcard_now_accepted`, and the two clap malformed-at-parse tests now use `BAD=PATTERN*` / `BAD NAME`.
- Clap help text for the four flags updated from "trailing-prefix" to any-position glob.

## Deviations
**[Rule 2 - fatal at profile load]** profile_runtime previously only `eprintln!("Warning: ...")` on a malformed `allow_vars`/`deny_vars` entry, so D-02 ("fatal at profile load time") was not met by delegation alone. Added `validate_profile_env_patterns` (returns `NonoError::ProfileParse`), called next to `validate_port_ranges` before `PreparedProfile` is built, removed the warning-only calls, and added test `malformed_env_patterns_are_fatal_at_profile_prepare`. This is a behavior change: a profile with a bad pattern that previously warned now fails to load.

## Verification
- `env_sanitization::tests::` 46 passed (4 new tests added; the pre-plan count was not captured, so the 'more tests than before' criterion is evidenced only by the 4 additions and 0 deletions); `parse_env_filter_pattern` 8 passed (>= 5); `profile_runtime::tests::` 30 passed; `env_` selector 113 passed. Each ran >= 1 test.
- `cargo fmt --all -- --check` clean; `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` clean (Windows host).
- Cross: `cross clippy --workspace --target x86_64-unknown-linux-gnu --keep-going -- -D warnings -D clippy::unwrap_used` exit 0; `cargo-zigbuild clippy --workspace --target x86_64-apple-darwin -- -D warnings -D clippy::unwrap_used` (SDKROOT unset) exit 0. Both were run WITHOUT `--all-targets`, so the known pre-existing boundary_pointer_banner dead-code errors were not exercised, and Unix test code was not clippy-checked.

## Honest limits
- Classification rule mirrored by construction (one shared matcher; Unix execute_direct, supervised path and Windows build_child_env all call the same two functions with `cfg!(windows)`), but I did not add a cross-mirror test that runs the Windows launch path; the case-insensitive Windows behavior is proven only at the function level on this Windows host, and Unix-exact (flag false) is proven by unit test, not on a Unix runner.
- Deny-wins precedence was not changed (deny is still checked before allow at every site); existing `test_env_var_denied_overrides_allowed` is a weak function-level check. No perturbation proof of the finished matcher was done (plan 17).
- Windows-only differences: `cfg!(windows)` is compile-time, so a Windows-built binary is always case-insensitive for both allow and deny; the allow side on Windows is therefore wider by case only, which matches OS semantics.
- Run-time of the 36-binary sweep and full `--bin nono` suite not executed; only the selectors above.

## Known Stubs
None.

## Self-Check: PASSED (limited)
Both commits exist in git log; files edited exist; tests re-run green. This is not security evidence.
