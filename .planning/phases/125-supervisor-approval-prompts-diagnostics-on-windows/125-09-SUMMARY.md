---
phase: 125-supervisor-approval-prompts-diagnostics-on-windows
plan: 09
subsystem: diagnostics
tags: [formatter, profile-save, seccomp, network-denial-throttle, unix]
requires: [125-02, 125-03, 125-05, 125-08]
provides:
  - "#1816 evidence-gated Unix grant help; bare 'Next steps:' header dropped"
  - "D-26 narrow-the-existing-broad-grant message (no flag for sensitive-root targets)"
  - "#1941 protected-root refusal in profile-save add_patch_grant + formatter protected-state notices"
  - "#2047 Linux slice: NetworkDenialThrottle; allowed network calls never denied by load"
affects: []
key-files:
  modified:
    - crates/nono-cli/src/diagnostic/formatter.rs
    - crates/nono-cli/src/query_ext.rs
    - crates/nono-cli/src/profile_save_runtime.rs
    - crates/nono-cli/src/exec_strategy/supervisor_linux.rs
    - crates/nono-cli/src/exec_strategy.rs
requirements-completed: [APPR-04]
completed: 2026-10-19
---

# Phase 125 Plan 09: Unix diagnostics and seccomp Summary

Unix grant guidance now obeys the same over-broad-grant rule as `nono why`, profile-save refuses grants over protected nono state, and network seccomp rate limiting no longer denies allowed calls.

## Commits

- 75ecce56 `test(125): add red tests for unix grant help guarding`
- d52f1b27 `fix(125): unix grant help obeys the over-broad grant rule`
- 25b38e8d `test(125): add red tests for protected-root profile grants`
- 7ef066d8 `fix(125): profile-save refuses grants over protected nono state`
- 4be9885e `test(125): add red tests for network denial throttle`
- 792ef29d `fix(125): rate limiting no longer denies allowed network calls`

## RED (cross, linux-gnu; 11 failed on assertion)

formatter: grant_help_requires_observed_path_evidence, network_grant_help_only_with_network_evidence, no_bare_next_steps_header, existing_broad_grant_prints_narrow_message, unresolved_binary_dir_hint_is_not_a_root_grant. query_ext: existing_target_sensitive_root_returns_none. profile_save: protected_root_inside_is_refused, protected_root_contained_by_target_is_refused. supervisor_linux: allowed_network_call_never_denied_under_load, denial_audit_is_throttled_not_the_denial, suppressed_summary_flushed_at_exit.

Green by design (not RED): existing_narrow_grant_still_upgrades, protected_root_valid_denial_is_still_added, add_patch_grant_missing_home_child_uses_exact_path (plan 02 already guards the missing-child case). The RED scaffolds kept old behaviour (pre-policy gate moved into `evaluate_network_sockaddrs`; existing-target fn returned Some always).

## GREEN

`cross test -p nono-sandbox-cli --bin nono -- diagnostic::formatter::tests:: query_ext::tests:: profile_save_runtime::tests:: supervisor_linux::`: 206 passed, 0 failed (two earlier GREEN runs found two bad tests of mine and one real gap, below).

Host `cargo test -p nono-sandbox-cli --bin nono`: 2073 passed, 9 failed, 2 ignored; the 9 are exactly the baseline (audit_session x1, config x6, labels_guard x1, profile_cmd x1). `query_ext::tests::suggestion_sites_are_guarded` passes on host. `cargo test -p nono-sandbox --lib` not run (core untouched).

## Gates (final tree)

- `cargo fmt --all -- --check`: clean. Host workspace clippy: EXIT=0.
- `cross clippy ... x86_64-unknown-linux-gnu` and `cargo-zigbuild clippy ... x86_64-apple-darwin`: only the 3 accepted dead-code errors in `boundary_pointer_banner.rs` (nono_bin, combined_output, POINTER_TEXT).
- `docker ps`: only the buildkit container; no orphaned cross container.

## #1941 hunks

Ported: `add_patch_grant` (new `protected_roots` param, returns `PatchGrantOutcome`; refusal returned and surfaced by `note_protected_refusal`, never silent), `build_run_profile_patch` (`ProtectedRoots::from_defaults()?`, fail closed), formatter `is_path_suggestion_protected` / `is_diagnostic_protected_root_blocked`, protected-state notice at both `Try:` sites, `[protected nono state]` label + summary line, fix-flags skip, primary-protected suppression of grant help. Uses the plan-02 primitive only (no `overlapping_protected_root`). Skipped (no fork symbol): `extract_denial_items` / `render_denial_selector` (#1852 SKIP), `expand_vars` target expansion, `profile-authoring-guide.md` text.

## #2047 (Linux slice, ADAPTED)

Pre-policy `try_acquire` removed; `NetworkDenialThrottle::new(10, 5)` (the old defaults) with `admit()` / `take_suppressed()` gates only denial bookkeeping; suppressed summary flushed when budget returns and at every exit via a `run_supervisor_loop` wrapper over `run_supervisor_loop_inner` (WR-15 sentinels kept in the inner fn). Seccomp FILE `RateLimiter` untouched. DEFER (recorded): `NetworkDenialAuditConfig`, profile schema field, `--network-denial-audit-*` flags. Behavior note: with the pre-policy gate gone, a flood of allowed notifications is no longer rate limited; this is the intended #2047 trade (enforcement is never throttled).

## Deviations from Plan

1. **[Rule 1] D-26 gap found by GREEN test:** the core diagnostic remediation carries the covering grant root, so `suggested_flag_for_remediation` returned None and printed nothing. Added `narrow_broad_grant_message` at the remediation `Try:` site too.
2. **D-20 formatter host tests dropped:** the fork formatter prints no host lines (#1992 DEFER), so `format_network_grant_help` takes no host; the host gate stays in `query_ext::allow_domain_suggestion` (plan 02). Registered the sites in `SUGGESTION_SITES`; the `nono run --read` site is now guarded by `is_over_broad_grant_target` (falls back to `--read-file` on the binary).
3. My first versions of `no_bare_next_steps_header` and the narrow-message tests were wrong (RunDiscovery legitimately yields a step; nonexistent paths bypass the cap path) and were corrected before the fix commits.
4. Existing formatter tests updated to the #1816 evidence rule (as upstream did).
5. Windows: formatter, profile_save_runtime and supervisor_linux are not compiled on Windows; their tests ran only under cross.

## Known Stubs

None.

## Self-Check: PASSED

Six commits present in `git log`; STATE.md and ROADMAP.md untouched; charter file not staged.
