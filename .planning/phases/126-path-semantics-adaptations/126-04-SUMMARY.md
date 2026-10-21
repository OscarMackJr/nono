---
phase: 126-path-semantics-adaptations
plan: 04
subsystem: path-semantics
tags: [windows, deny-matching, class-rule, security]
requires: [126-01, 126-03]
provides:
  - "Source-aware remove_exact_file_caps_for_paths (D-22) on paths_eq"
  - "query_ext pub(crate) helpers path_is_overridden, cap_covers_path, grant_target_overlaps_deny"
  - "Windows built-in profile sweep + deny-matching class agreement test + source scan"
affects: [126-05, 126-10]
key-files:
  modified:
    - crates/nono/src/capability.rs
    - crates/nono-cli/src/why_runtime.rs
    - crates/nono-cli/src/query_ext.rs
    - crates/nono-cli/src/config/mod.rs
    - crates/nono-cli/src/policy.rs
decisions:
  - "query_ext comparisons were extracted into three small pub(crate) helpers so the class test can call each site"
  - "Sweep uses the finalized built-in Profile (security.groups already merged and excluded), the same group list a launch resolves"
  - "No policy.json change: sweep found 0 Windows conflicts across all built-in profiles"
metrics:
  tasks: 2
  completed: 2026-10-21
---

# Phase 126 Plan 04: Remaining deny-matching sites and Windows built-in proof Summary

Every remaining deny-matching site now compares through `nono::paths_start_with` / `paths_eq`, exact removal keeps explicit user grants (D-22), and a per-profile sweep proves no built-in profile trips the Windows deny-within-allow refusal.

## Commits
- cda652b1 fix: migrate sites, source-aware `remove_exact_file_caps_for_paths`, corrected why_runtime comments
- 4752fd5d test: Windows sweep, non-vacuity fixture, class agreement test, source scan (+ `matching_deny_path` made `pub(crate)`)

## What changed
- `CapabilitySet::remove_exact_file_caps_for_paths`: drops only non-user-intent (Group/System) exact matches, compares via `crate::paths_eq`; User/Profile caps equal to a deny are retained so 126-03's check refuses them. Existing unix test updated to a Group-sourced cap (a User cap is now retained by design).
- `why_runtime::matching_deny_path`, `query_ext` (bypass, cap cover, unenforced-deny overlap), `config::check_sensitive_path`: raw `==`/`starts_with` replaced. `FILESYSTEM_DENY_ENFORCED` unchanged (`cfg!(target_os = "macos")`); stale comments corrected (overlaps refuse at preparation on Linux and Windows).
- Class grep of `crates/` for remaining raw deny compares found no further production sites (only tests and unrelated string `starts_with("deny")`). No site outside the plan's list needed migration; `deny_model.rs`/`policy.rs` were already migrated in 126-03.

## Tests and RED / perturbation evidence (D-00)
- RED recorded before the fix: `test_remove_exact_file_caps_retains_user_intent`, `test_remove_exact_file_caps_windows_spelling` (capability), `test_check_sensitive_path_windows_spelling` (config) all failed on the unmigrated sites.
- Ordering deviation: why_runtime and query_ext were migrated before their tests were written, so RED was shown by perturbation: `matching_deny_path` back to `Path::starts_with` -> `matching_deny_path_windows_spelling_case_variant` RED; bypass compare back to `==`/`starts_with` -> `deny_sites_windows_spelling_case_and_verbatim` RED. Restored.
- Class test perturbations: `check_sensitive_path` reverted to `Path::starts_with` -> `deny_matching_sites_agree_on_windows_spellings` RED (missed spelling 'upper'). `capability.rs` stripped of both helpers -> source scan RED and class test RED. `grant_overlaps_deny` switched to `Path::starts_with` -> `deny_allow_conflicts_detects_case_variant_on_windows` RED (non-vacuity of the sweep). All restored; `git status` clean afterwards.
- Class test spelling set: exact, upper, lower, mixed separators, verbatim, no-prefix, and 8.3 (generated on this host). Both directions (spelled deny vs canonical query, canonical deny vs spelled query) plus a sibling negative per site. 8.3 aliases are canonicalized at the boundary for lexical sites, as production does; `matching_deny_path` receives the raw alias.
- `test_all_groups_no_deny_within_allow_overlap` (Linux) is untouched; the diff to policy.rs is a single pure insertion hunk.

## D-02 result (carry-forward T-126-03-07)
`test_all_groups_no_deny_within_allow_overlap_windows` sweeps every built-in profile (asserts >= 19, sweeps `list_builtin()`) through the real finalizer, using windows-applicable groups, profile filesystem allows (dir/file), `policy.add_allow_*`, `add_deny_access`, and `bypass_protection` lifting. Result: 0 conflicts. `crates/nono-cli/data/policy.json` has no diff. Residual: the sweep is a static data proof; it does not launch real profiles on a host, and glob denies are reduced to their literal root.

## Gates
- `cargo fmt --all -- --check` clean; `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` clean.
- `cross clippy --workspace --target x86_64-unknown-linux-gnu ...` exit 0; `cargo-zigbuild clippy --workspace --target x86_64-apple-darwin ...` (SDKROOT unset) exit 0. `cross test --target x86_64-unknown-linux-gnu`: capability remove_exact tests, scan test and the Linux overlap test pass.
- Windows `--bin nono`: 2172 passed, 9 failed, 2 ignored; the 9 are exactly the known baseline (audit_session, config::tests x6, labels_guard, profile_cmd short_name), same names as before this plan. `nono-sandbox` capability lib tests: 101 passed.

## Deviations
1. [Rule 3] Extracted three `query_ext` helpers (private inline closures were not callable from the class test); behavior-preserving.
2. Ordering of RED vs fix for why_runtime/query_ext (see above).
3. The plan's "8.3 form via canonicalization" is implemented as described: lexical sites see the canonicalized alias.

## Known Stubs
None.

## Threat Flags
None.

## Self-Check: PASSED
Commits cda652b1, 4752fd5d present; edited files exist; STATE.md / ROADMAP.md untouched.
