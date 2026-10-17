# Phase 123 Perturbation Evidence

Plan 123-15 creates this file (INTEG-01, INTEG-02, INTEG-03). Plans 16 and 17 append their sections.

## Protocol

- Preflight: `git status --porcelain crates/` printed nothing before every row (the runner aborts on a dirty tree).
- One scratch edit in one file per row, located by symbol. Tests run, red names captured with the `running N tests` count, then `git checkout -- <that file>`, then `git status --porcelain crates/` re-checked.
- Every row ends "restored": the post-restore status was empty. No perturbation was committed.
- A row counts only when the mutated build compiled and the named test failed on assertion. Rows that turned 0 tests red are recorded as SURVIVED with the reason; none were tweaked until they died.
- Test names containing an advisory-id prefix are written here as `<pfx>_...` (public-repo rule).
- Selector for INTEG-01 rows: `cargo test -p nono-sandbox-cli --bin nono <filter>` with filter `package` (40 tests before the gap tests, 41 after the relative-path gap test) or `pack` (78 tests, 79 after the second gap test) unless a row states another filter. One pre-existing Windows baseline failure (`profile_cmd::tests::test_init_allowed_when_pack_has_same_short_name`) appears in every `pack`-filter run and is shown as "(+baseline)", never counted as a red for a row.
- Host: Windows. Unix-only (`cfg(unix)`) tests were not executed anywhere in this file.

## INTEG-01

Tasks 1 and 1b. Sources: `crates/nono-cli/src/package.rs`, `package_cmd.rs`, `command_runtime.rs`, `policy.rs`, `profile_runtime.rs`, `profile/mod.rs`, `profile_cmd.rs`.

| # | Scratch edit (symbol) | Red tests | Restore |
|---|---|---|---|
| 1 | `validate_component_structure`: `.`/`..` arm condition set to `false` (only) | 40 run, 1 red: package::tests::profile_link_path_for_removal_is_lenient. Note: the strict grammar still rejects `.`/`..` via the leading-dot arm, so only the removal grammar (which has no leading-dot rule) depends on this arm; that is the test that catches it | restored |
| 2 | `validate_package_component`: leading-dot arm (`starts_with('.')`) disabled (only) | 40 run, 2 red: package::tests::rejects_traversal_and_windows_unsafe_components, package_cmd::tests::staging_dir_rejects_unsafe_namespace | restored |
| 3 | `validate_package_component`: trailing dot/space arm disabled (only) | 40 run, 1 red: package::tests::rejects_traversal_and_windows_unsafe_components | restored |
| 4 | `validate_package_component`: reserved-device-name arm disabled (only) | 40 run, 1 red: package::tests::rejects_traversal_and_windows_unsafe_components | restored |
| 5 | `validate_component_structure`: empty-string arm disabled (only) | 40 run, 2 red: package::tests::rejects_traversal_and_windows_unsafe_components, package::tests::profile_link_path_for_removal_is_lenient | restored |
| 6 | `validate_package_component`: `lockfile.json` arm disabled (only) | 40 run, 1 red: package::tests::rejects_traversal_and_windows_unsafe_components | restored |
| 7 | `contained_install_dir`: two-`Component::Normal` structural proof replaced by bare `dir.starts_with(store)` (grammar still rejects) | 40 run, 1 red: package::tests::install_dir_containment_is_structural | restored |
| 8 | `contained_install_dir`: canonical-root comparison disabled (only) | 40 run, 1 red: package::tests::install_dir_inside_linked_store_root | restored |
| 9 | `run_update`: `PackageRef` rebuilt as a struct literal from the lockfile key (no `parse_package_ref`) | 40 run, 1 red: package_cmd::tests::update_rejects_traversal_lockfile_key | restored |
| 10 | `staging_dir_for`: early `return` of the raw `store/.staging/<ns>` join (no grammar, no structural proof) | 40 run, 1 red: package_cmd::tests::staging_dir_rejects_unsafe_namespace | restored |
| 11a | `run_remove`: strict parse forced (`Err(strict_err) => return Err(strict_err)` ahead of the removal-grammar fallback) | 40 run, 1 red: package_cmd::tests::remove_invalid_named_pack_still_works | restored |
| 11b | `run_remove`: `package_install_dir_for_removal` swapped for the strict `package_install_dir` | 40 run, 1 red: package_cmd::tests::remove_invalid_named_pack_still_works | restored |
| 12 | `remove_external_artifacts`: whole guard (`!is_absolute() \|\| any ParentDir`) replaced by `false` | 40 run, 1 red: package_cmd::tests::remove_external_artifact_rejects_parent_dir_path | restored |
| 12b | `remove_external_artifacts`: ParentDir half only replaced by `false` | 40 run, 1 red: package_cmd::tests::remove_external_artifact_rejects_parent_dir_path | restored |
| 12a | `remove_external_artifacts`: `!path.is_absolute()` half only disabled. First run (40 tests): 0 red = SUITE GAP. After gap test (41 tests): | 41 run, 1 red: package_cmd::tests::remove_external_artifact_rejects_relative_path | restored |
| 13 | `profile_link_path`: `is_valid_profile_name` check disabled | 40 run, 1 red: package::tests::profile_link_path_rejects_traversal_name | restored |
| 14a | `package_groups_path`: `package_install_dir` bypassed with a raw store join | `pack_groups` filter, 2 run, 1 red: policy::tests::pack_groups_load_rejects_invalid_lockfile_key | restored |
| 14b-i | `profile_runtime::verify_profile_packs`: `package_install_dir` error swallowed (`.unwrap_or_default()` in place of the wrapping `?`) | `verify_profile_packs` filter, 5 run, 1 red: profile_runtime::tests::verify_profile_packs_rejects_traversal_pack_ref_naming_pack_and_rule | restored |
| 14b-ii | `profile/mod.rs::resolve_store_pack_session_hooks`: `package_install_dir` error swallowed (`.unwrap_or_default()`) | `load_invalid_named_pack` filter, 1 run, 0 red: SURVIVED. Reason: the strict `parse_package_ref(pack_key)?` on the line above fails closed first, and the pack-store scan (`enumerate_store_packs` / `find_pack_store_profile`) fails closed before this function is reached; `load_invalid_named_pack_fails_closed` is killed by row 15f instead. Redundant layers, not a missing guard; recorded as defense-in-depth | restored |
| 15a | `find_pack_store_profile` direct branch: `package_install_dir` replaced by a raw store join (strict `parse_package_ref(name)?` kept) | `pack` filter, 78 run, 0 red (+baseline): SURVIVED single-layer. Masked by the strict parse on the previous line | restored |
| 15a2 | `find_pack_store_profile` direct branch: strict parse swapped for `parse_package_ref_for_removal` AND raw store join (contiguous edit, both layers) | 78 run, 3 red (+baseline): profile::tests::find_pack_store_profile_rejects_traversal_ref, profile::tests::invalid_pack_with_corrupt_manifest_warns_and_explicit_ref_errors, profile::tests::requesting_invalid_pack_profile_errors_naming_pack_and_rule | restored |
| 15b | `find_pack_store_profile` scan branch: matching invalid-named pack no longer errors (skipped) | 78 run, 2 red (+baseline): profile::tests::requesting_invalid_pack_profile_errors_naming_pack_and_rule, profile_cmd::tests::reserved_name_check_propagates_pack_store_error | restored |
| 15c | `list_pack_store_profiles`: the `tracing::warn!` for the invalid pack dropped (eprintln kept) | 78 run, 1 red (+baseline): profile::tests::list_pack_store_profiles_warns_naming_invalid_pack_without_failing | restored |
| 15d | `find_pack_store_profile` scan branch: the `tracing::debug!` skip trace dropped | 78 run, 1 red (+baseline): profile::tests::scan_branch_skips_unrelated_invalid_pack_with_debug_trace | restored |
| 15e | `find_pack_store_profile` scan branch: the unreadable-manifest warn for an invalid pack dropped | 78 run, 1 red (+baseline): profile::tests::invalid_pack_with_corrupt_manifest_warns_and_explicit_ref_errors | restored |
| 15f | `enumerate_store_packs`: invalid-but-structurally-safe pack dirs dropped from the result (class-wide) | 78 run, 7 red (+baseline): pack_update_hint::tests::invalid_named_pack_logs_warn_and_returns_no_hint, profile::tests::{invalid_pack_with_corrupt_manifest_warns_and_explicit_ref_errors, list_pack_store_profiles_warns_naming_invalid_pack_without_failing, load_invalid_named_pack_fails_closed, requesting_invalid_pack_profile_errors_naming_pack_and_rule, scan_branch_skips_unrelated_invalid_pack_with_debug_trace}, profile_cmd::tests::reserved_name_check_propagates_pack_store_error | restored |
| 15g | scope: scan branch fails on ANY invalid pack with a profile artifact (`install_as != name` filter widened) | 78 run, 3 red (+baseline): profile::tests::builtin_profile_resolves_with_unrelated_invalid_pack_present, profile::tests::other_valid_pack_profile_resolves_with_unrelated_invalid_pack_present, profile::tests::scan_branch_skips_unrelated_invalid_pack_with_debug_trace | restored |
| 15h | `profile_cmd` reserved-name check: `find_pack_store_profile(name)?` error swallowed (`.ok().flatten()`) | 78 run, 1 red (+baseline): profile_cmd::tests::reserved_name_check_propagates_pack_store_error | restored |
| 15i | `list_pack_store_profiles`: an invalid pack aborts the whole listing (`return Vec::new()` in place of `continue`) | 78 run, 1 red (+baseline): profile::tests::list_pack_store_profiles_warns_naming_invalid_pack_without_failing. The `pack_update_hint` test stays green (it expects no hint, which an empty listing also yields). | restored |
| 15j | `pack_update_hint.rs` "propagating the Err" | NOT MUTABLE as specified: `list_pack_store_profiles` returns a plain `Vec`, so there is no `Err` for the hint code to propagate. The hint consumer is covered through row 15f, which turns `invalid_named_pack_logs_warn_and_returns_no_hint` red | n/a |
| 16a | `run_remove`: `remove_external_artifacts` moved ahead of the "not installed" fatal check | `pack` filter, 78 run, 0 red (+baseline): SURVIVED as an EQUIVALENT mutant. With the lockfile entry present (so there is something to remove) no fatal check remains between the lockfile read and the artifact removal, so the order is not observable; with no lockfile entry there is nothing to remove | restored |
| 16b | `run_remove`: install-dir teardown (`remove_dir_all`) moved ahead of the fatal `read_lockfile()?` | 78 run, 2 red (+baseline): package_cmd::tests::remove_failure_before_teardown_leaves_install_untouched, package_cmd::tests::remove_valid_pack_with_underscore_and_dot_works | restored |
| 17 | `profile_link_path_for_removal`: strict `validate_package_component` in place of the structural validator | 78 run, 1 red (+baseline): package::tests::profile_link_path_for_removal_is_lenient. (`remove_valid_pack_with_underscore_and_dot_works` stayed green under this edit; I did not investigate why, so the plan's expectation that it also turns red is NOT met) | restored |
| 18 | `outdated_pack_ref` (extracted from `run_outdated`): strict parse replaced by `split_once('/')` struct literal. First run on the pre-extraction code had no test (no seam); gap closed first (commit 25e11a4e) | 79 run, 1 red (+baseline): package_cmd::tests::outdated_pack_ref_rejects_unsafe_lockfile_keys | restored |
| 19 | `command_runtime::packs_all_installed`: `package_install_dir` error swallowed (`.unwrap_or_default()`) | `pack_path` filter, 2 run, 1 red: command_runtime::pack_path_tests::traversal_pack_ref_is_an_error_not_a_silent_false | restored |
| 20 | `package_cmd` install: `final_root` raw store join in place of `package_install_dir` | 79 run, 0 red (+baseline): SURVIVED. The install path runs only after a registry download, which no unit test can reach, and the ref was already strictly parsed at the top of `run_pull`. Not closed in this plan: see residuals | restored |

Final restored-tree counts: `package::tests::` 13 passed, `package_cmd::tests::` 14 passed.

## Suite gaps found and closed (blocker rule)

- Row 12a (`remove_external_artifacts` relative-path half): 0 red initially. Closed in commit 1e5eb177 (alone) with `remove_external_artifact_rejects_relative_path`, then the row was redone and turned red.
- Row 18 (`run_outdated` lockfile key grammar): no test existed and the function hit the network, so there was no seam. Closed in commit 25e11a4e (alone) by extracting `outdated_pack_ref` and adding `outdated_pack_ref_rejects_unsafe_lockfile_keys`; the row was then perturbed on the extracted function and turned red.

## Residuals (SURVIVED, not closed)

- Row 14b-ii and 15a: single-layer survivals where a second fail-closed layer (strict `parse_package_ref`, the pack-store scan) masks the swallowed/raw-joined path. The combined edit (15a2) and the scan-layer edit (15f) are red.
- Row 16a: equivalent mutant (order unobservable).
- Row 20: the install-time `final_root` / profile-link target join is not unit-reachable (needs a registry download). The containment proof there is exercised through `package_install_dir` by rows 7/8 but the call site itself has no behavioural test.
