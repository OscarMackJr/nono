---
phase: 126-path-semantics-adaptations
plan: 02
subsystem: path-semantics
tags: [windows, glob, deny-model, profile-validation, security]
requires: [126-01]
provides:
  - "crates/nono-cli/src/deny_model.rs: DenySet, GlobDenyRoot (matches/matches_with), split_literal_prefix, compile_remainder, relative_after (lean, daemon-includable)"
  - "policy::add_deny_entry + bounded glob expansion (GLOB_DENY_MAX_ENTRIES=200000, GLOB_DENY_MAX_DEPTH=64)"
  - "profile::validate_profile_path_patterns (D-09, D-18) wired in finalize_profile, parse_profile_bytes, parse_profile_file"
  - "PreparedCaps.glob_roots"
affects: [126-03 and later plans importing DenySet]
key-files:
  created:
    - crates/nono-cli/src/deny_model.rs
  modified:
    - crates/nono-cli/src/profile/mod.rs
    - crates/nono-cli/src/policy.rs
    - crates/nono-cli/src/main.rs
    - crates/nono-cli/src/capability_ext.rs
    - crates/nono-cli/src/sandbox_prepare.rs
    - crates/nono-cli/src/profile_cmd.rs
decisions:
  - "Glob matching is done on the wildcard remainder relative to the canonical root (component-wise root strip via nono::paths_start_with), so Windows verbatim/case/separator differences in the prefix never affect matching; matches() also accepts the original (pre-canonical) prefix spelling"
  - "Walk depth is bounded by the remainder's component count when there is no '**', so a fixed-depth pattern never walks deeper than needed; '**' walks to the depth cap and refuses beyond it"
  - "Expansion self-check: every walked match must satisfy GlobDenyRoot::matches_with, otherwise refuse (walk and matcher cannot silently diverge)"
metrics:
  tasks: 3
  completed: 2026-10-20
---

# Phase 126 Plan 02: Deny model and glob grammar Summary

Unsafe Windows path syntax and allow-side globs now fail at profile load; a `*` in a deny entry is a real launch-time glob (expanded matches plus a distinct literal-prefix glob root) held in one `DenySet` type.

## Commits
- b64de435: load-time path pattern gate (D-09, D-18)
- 31781de6: DenySet, glob grammar, bounded expansion, add_deny_entry (D-10/11/12/22)
- 5c40a274: PreparedCaps carries glob roots, profile deny loop routed through add_deny_entry

## TDD evidence
Task 1 RED (assertion-level, no-op gate): 8 of 12 `profile::tests::path_pattern_` failed (ADS, drive-relative, device, ShortName, allow-side globs x2, metachar, add_deny_access). GREEN 12/12; `profile::` 401 passed. Perturbation: allow-side branch disabled -> 2 RED (`rejects_allow_side_globs`, `..._in_every_allow_field`); ShortName branch disabled -> `rejects_short_name_on_windows` RED. Both restored.

Task 2 RED (glob branch stubbed to literal): 13 of 16 `policy::tests::glob_deny_` failed. GREEN: 18 `glob_deny_` pass (+7 `deny_model::`). Perturbations: `literal_separator(false)` -> `glob_deny_root_star_does_not_cross_separator` RED plus 2 `deny_model` tests RED; `case_insensitive(false)` -> `glob_deny_windows_matching_is_case_insensitive` + 1 `deny_model` test RED; read_dir error branch changed to skip -> `glob_deny_io_error_refuses` RED. All restored.

Task 3 RED (loop pointed back at `add_deny_access_rules`): `test_prepared_caps_glob_deny_entry_yields_matches_and_root` RED by assertion; GREEN after restore.

Note: the separator perturbation did not turn the expansion-walk test RED because the depth bound (remainder component count) keeps the walk from reaching deeper entries; the cross-separator property is therefore asserted on the root matcher (`glob_deny_root_star_does_not_cross_separator`), which is the path plan 03 uses.

## Gates
- `cargo fmt --all -- --check` clean.
- `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` clean (host); `cargo clippy -p nono-sandbox-cli --bin nono-agentd --all-targets ...` clean.
- `cross clippy --workspace --target x86_64-unknown-linux-gnu -- -D warnings -D clippy::unwrap_used` exit 0.
- `cargo-zigbuild clippy --workspace --target x86_64-apple-darwin ...` (SDKROOT unset) exit 0.
- Full `--bin nono` run: 2143 passed, 9 failed (the known 9-test Windows baseline: audit_session, config::tests x5, labels_guard, profile_cmd short_name); none touch this plan.
- `grep -rn "struct DenySet" crates/` = 1 (deny_model.rs); no `use crate::` in deny_model.rs; sandbox_state.rs, launch_runtime.rs, why_runtime.rs untouched.
- Linux-only test code (`cfg(unix)` symlink test) was not executed under cross test; the Linux branch of `add_deny_entry` (the `warn!`) is compile/lint-verified by the cross gate only.

## Deviations from Plan

**1. [Rule 3 - Blocking] PreparedCaps keeps `deny_paths: Vec<PathBuf>` and gains `glob_roots`, instead of holding a `DenySet`.** The plan forbids editing launch_runtime.rs and why_runtime.rs, which move `prepared.deny_paths` as a field; an accessor cannot satisfy field access. The literal view is unchanged and the roots ride alongside; plan 03 can rebuild a DenySet from the two.

**2. [Rule 3 - Blocking] profile_cmd.rs edited (one line).** `resolved_groups.deny_paths` became `resolved_groups.deny.paths()` because `ResolvedGroups` now holds the DenySet. Not in the plan's file list.

**3. [Rule 1 - Bug, found by tests] Windows verbatim handling.** `\\?\` canonical roots reject `/` (os error 123), so the root prefix is rebuilt with native separators on Windows; the `?` metacharacter rejection strips a leading verbatim prefix (both at profile load and in the glob prefix check), otherwise every canonical Windows path would be refused.

**4. `#[allow(dead_code)]` on four DenySet/GlobDenyRoot items** (`is_empty`, `retain_paths`, `retain_glob_roots`, `GlobDenyRoot::matches`), each annotated "consumed by plan 126-03". The plan mandates these APIs for plan 03, and the bin build would otherwise fail `-D warnings`. These must be removed (or become used) in plan 03. `glob_roots()` is used now (finalize_caps debug log, PreparedCaps).

**5. Added a walk/matcher consistency self-check and an injectable `read_dir` seam (`ReadDirFn`)** so the I/O-error refusal is testable deterministically.

## Known Stubs
None. Glob roots are carried (`PreparedCaps.glob_roots`, debug-logged) but not yet checked by `validate_deny_overlaps`; that is plan 03's scope by design.

## Threat Flags
None beyond the plan's threat model.

## Self-Check: PASSED
Files exist: deny_model.rs, this SUMMARY. Commits b64de435, 31781de6, 5c40a274 present in git log.
