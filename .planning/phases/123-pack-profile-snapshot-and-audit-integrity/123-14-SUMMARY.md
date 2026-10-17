---
phase: 123-pack-profile-snapshot-and-audit-integrity
plan: 14
subsystem: cli-redaction
tags: [redaction, scrub, profile, INTEG-06]
requires: [123-04, 123-11, 123-12]
provides:
  - "[redaction].extra_env_vars in user config"
  - "diagnostics.redaction.extra_env_vars in profiles (schema + merge)"
  - launch_runtime::apply_profile_redaction / load_redaction_policy_for_profile
key-files:
  modified:
    - crates/nono-cli/src/config/user.rs
    - crates/nono-cli/src/profile/mod.rs
    - crates/nono-cli/data/nono-profile.schema.json
    - crates/nono-cli/src/launch_runtime.rs
    - crates/nono-cli/src/command_runtime.rs
requirements-completed: [INTEG-06]
completed: 2026-10-17
---

# Phase 123 Plan 14: env var redaction patterns Summary

User config and profiles can now add env-var-name glob patterns to the run's `ScrubPolicy`. They flow through plan 04's `add_env_var_pattern` and appear in the existing `ScrubPolicyDiff.added_env_vars` (wire shape unchanged; audit golden vectors green). No `RedactionConfig` type exists.

## Commits
- 684e4b3b test: red tests (5 of 6 selectors failed on assertion; the 6th, `redaction_rejects_unknown_keys`, passes pre-change by construction since deny_unknown_fields was already in place for the stub struct, so it is a regression guard only)
- feat commit: implementation (see git log)

## What changed
- user.rs: `RedactionSettings.extra_env_vars`; `to_scrub_policy` errors (`ConfigParse`, naming the pattern) on malformed input; `allow_unredacted_defaults` also calls `remove_env_var`, still only under `unsafe_redaction_overrides`.
- profile/mod.rs: `DiagnosticsRedaction { extra_env_vars }` (deny_unknown_fields); `validate_profile_redaction` fatal at both `parse_profile_file` and `parse_profile_bytes`; merge uses `dedup_append` (union, base order first).
- Schema: `diagnostics.redaction.extra_env_vars` array of strings, `additionalProperties:false`.
- Profiles can only ADD; there is no profile path to remove defaults.

## ScrubPolicy construction sites (class coverage)
Profile extras applied (prepared profile in scope):
- launch_runtime.rs `prepare_run_launch_plan` (after `prepare_sandbox_with_context`)
- command_runtime.rs: `run_sandbox` dry-run, `run_shell` dry-run and launch, `run_wrap` dry-run
Not applied, with reason:
- `LaunchPlan` default (`ExecutionFlags::defaults`): placeholder, overwritten by every real path.
- exec_strategy.rs 2133/2232 and supervisor_linux.rs 1627: fallbacks used only when no `SupervisorConfig` is supplied; real runs carry the plan's policy.
- exec_strategy.rs tests, audit_*/output.rs/supervised_runtime.rs tests: test fixtures.
- KNOWN GAP: `exec_strategy_windows/mod.rs:1223` finalizes session metadata with `secure_default()` because the Windows `SupervisorConfig` carries no `redaction_policy` (Phase 40 D-40-E6). This predates the plan and also ignores existing user-config extras (flags/headers/keys), so Windows session metadata does not honor ANY custom redaction. Not fixed here (needs a struct change in the Windows carve-out); recommend a follow-up.
- `run_wrap` real launch does not take a redaction policy (no ExecutionFlags redaction use there).

## OQ-6 / upstream hunks
Only fork-existing files touched. Upstream #1917 hunks in top-level src/tool-sandbox have no fork counterpart: not applicable.

## Verification
- config::user redaction tests (incl. 2 new), profile:: (383 passed, 5 new + schema), launch_runtime::redaction_tests, audit_event_payload_golden_vectors all pass; each selector ran >= 1 test.
- `cargo fmt --all -- --check` clean; `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` clean (Windows host).
- No cfg-gated Unix code touched; cross-target clippy not run (not claimed).
- `grep RedactionConfig` in crates: nothing.

## Deviations
None of substance. Test uses literal `"[REDACTED]"` because core's `REDACTED` const is private. Perturbation proof deferred to plan 17 per D-01; RED stub run is the only mutation evidence here.

## Self-Check
Files edited exist; commits present in git log; tests re-run green. (Not security evidence.)
