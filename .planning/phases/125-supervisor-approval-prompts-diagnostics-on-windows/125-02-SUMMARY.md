---
phase: 125-supervisor-approval-prompts-diagnostics-on-windows
plan: 02
subsystem: diagnostics
tags: [grant-suggestions, sensitive-roots, shell-safe-hostname, windows, query_ext]
requires: []
provides:
  - is_over_broad_parent guard at the shared suggested_flag_parts site
  - cross-platform profile_save_target_overlaps_protected_root (normalized both sides)
  - is_shell_safe_hostname + allow_domain_suggestion (host and URL path gated)
  - core is_filesystem_root + least-privilege launch-coverage hints
  - suggestion_sites_are_guarded tree-wide enumeration scan
affects: [125-09 unix formatter / profile-save consumers]
key-files:
  modified:
    - crates/nono-cli/src/query_ext.rs
    - crates/nono-cli/src/protected_paths.rs
    - crates/nono/src/sandbox/windows.rs
    - crates/nono/src/diagnostic/codes.rs
key-decisions:
  - "Unsafe URL path in --allow-domain https://host{path} yields NO suggestion (D-34), not the bare-host fallback the task text allowed, because the bare form grants more than asked"
  - "Widening still goes to the IMMEDIATE parent (existing behaviour); 'nearest existing parent' was not introduced"
requirements-completed: [APPR-04]
duration: ~4h wall (52 min of it one cross-container link)
completed: 2026-10-19
---

# Phase 125 Plan 02: Over-broad grant suggestions Summary

Denial guidance no longer proposes a drive root, UNC share root, home, `C:\Users`, AppData or a protected nono root: a missing target falls back to the exact path with the `-file` flag, and every `--allow-domain` suggestion is shell-safe.

## Commits

- 7355f76a `test(125): add red tests for over-broad grant suggestions`
- 743de3a4 `fix(125): never suggest over-broad parent grants or unsafe domains`
- 73224196 `fix(125): launch coverage hints grant read, never a drive root`

## RED list (Task 1, pre-change fork)

Failing on assertion: suggested_flag_drive_root (got `C:\`), suggested_flag_home_child (got home), suggested_flag_users_parent (got `C:\Users`), guard_unc_share_root, guard_appdata_roots, guard_case_insensitive_components, guard_protected_root_parent_and_child, guard_unresolved_roots_fail_closed_to_exact, guard_verbatim_prefix_normalized_both_sides, shell_safe_hostname_rejects_metacharacters, allow_domain_suggestion_omitted_for_unsafe, query_network_unsafe_host_yields_no_suggestion (got `--allow-domain a;b`), suggestion_sites_are_guarded (named the two core `--allow {}` lines in windows.rs plus missing guard tokens), protected_paths overlap_includes_parent_of_protected_root / overlap_normalizes_verbatim_both_sides, windows is_filesystem_root_classifies / launch_hint_root_parent_suggests_read_file / launch_hint_non_root_suggests_read_not_allow.

ALREADY SAFE exception (green by design): `diagnostic::codes::tests::grant_path_remediation_is_exact_denial_path` (core GrantPath echoes the exact denial path). Green-by-design/not RED: guard_nested_project_dir_still_widens, shell_safe_hostname_accepts_strict_alphabet, guard_filesystem_root_unix (Unix only).

## Test results

- `query_ext::tests::` Windows: 42 passed (incl. suggestion_sites_are_guarded). Linux container: 39 passed.
- `protected_paths::tests::overlap`: 2 passed Windows, 2 passed Linux container.
- `cargo test -p nono-sandbox --lib`: 959 passed, 0 failed. `sandbox::windows::tests::`: 93 passed (3 new).
- `cargo test -p nono-sandbox-cli --bin nono`: 2040 passed, 9 failed, 2 ignored. The 9 are exactly the known baseline (audit_session x1, config x6, labels_guard x1, profile_cmd x1).

## Perturbation proofs (each reverted, tree clean after)

- is_filesystem_root_path forced false: guard_unc_share_root FAILED. (suggested_flag_drive_root stays green because `C:\` is also an ancestor of the home root; the two checks overlap by design.)
- covers_root branch disabled: guard_appdata_roots, guard_case_insensitive_components FAILED.
- profile_save_target_overlaps_protected_root forced false: guard_protected_root_parent_and_child, guard_verbatim_prefix_normalized_both_sides, both protected_paths overlap tests FAILED.
- is_shell_safe_hostname forced true: allow_domain_suggestion_omitted_for_unsafe, query_network_unsafe_host_yields_no_suggestion, shell_safe_hostname_rejects_metacharacters FAILED.
- host gate removed from allow_domain_suggestion: three tests plus suggestion_sites_are_guarded (guard token gone) FAILED.
- launch_coverage_hint root check removed (core): launch_hint_root_parent_suggests_read_file FAILED.

## Gates

- `cargo fmt --all --check`: clean.
- `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` (Windows): clean.
- `cross clippy ... --target x86_64-unknown-linux-gnu`: only the 3 accepted dead-code errors in `crates/nono-cli/tests/boundary_pointer_banner.rs` (nono_bin, combined_output, POINTER_TEXT).
- `cargo-zigbuild clippy ... --target x86_64-apple-darwin` (SDKROOT unset): same 3 errors only.
- `cross test -p nono-sandbox-cli --bin nono query_ext::tests::` and `protected_paths::tests::overlap`: passed (39 and 2). The first run took 52 minutes, almost all of it a single `ld` link of the 350 MB debug test binary in the container. No containers of mine remain.

## Deviations from Plan

1. **[Rule 3 - Blocking] `assert_split_is_correct` cannot run on every file.** It also demands a skipped `#[cfg(test)]` region, which files without tests lack, and `scan_production` reports an unterminated block comment for `dynamic_tokens.rs`. The scan test instead checks the three over/under-claim properties itself and, for any file that does not split cleanly, falls back to scanning every non-comment line (this can only add candidate sites, which then fail as unlisted). `cfg_test_regions.rs` is excluded from the walk (it holds block-comment delimiters in string literals and formats no flags).
2. **`suggested_flag_parts_with` takes `requested: AccessMode`** (the plan signature omitted it) and returns `(&'static str, PathBuf)`.
3. **No separate `is_sensitive_root` function.** The production set is built by `production_sensitive_roots()` and consumed by `suggested_flag_parts`; a standalone wrapper would have had no caller (dead code).
4. **D-34 strictness:** unsafe URL path gives no suggestion (task text offered a bare-host fallback; rejected as wider than requested).
5. The guard compares by whole-component ancestry: a parent equal to, or containing, a home / AppData / extra root is over-broad (this is what covers `C:\Users`).
6. The `suggestion_sites_are_guarded` allowlist records one site that is NOT guarded here: `diagnostic/formatter.rs` `nono run --read {parent}` (parent of a resolved binary, Unix-only). It is allowlisted as "plan 09 owns the Unix formatter consumer rule". Plan 09 should either guard it or keep the justification honest.

## Operator-review note (D-27)

The core library error strings in `crates/nono/src/sandbox/windows.rs` `validate_launch_paths` changed: `--allow <parent>` became `--read <parent>` (coverage checks Read only), or `--read-file <exe>` when the parent is a filesystem root. The `<executable directory>` / `<interpreter directory>` placeholder fallbacks are gone. The existing interpreter test (`msg.contains("--allow") || msg.contains("allow")`) was tightened to require `` `--read `` and no `--allow`. Rendering stays CLI-side; the library change is message text plus a policy-free structural `is_filesystem_root`.

**Operator decision 2026-10-19: APPROVED** (Oscar Mack Jr). The D-27 hint wording stands.

## Known Stubs

None.

## Threat Flags

None. Threats T-125-02-01..06 are mitigated and covered by the tests above.

## Self-Check: PASSED

Files verified present; commits 7355f76a, 743de3a4, 73224196 present in `git log`; STATE.md and ROADMAP.md untouched.
