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

## INTEG-02

Task 2. Sources: `crates/nono-cli/src/state_paths.rs`, `rollback_runtime.rs`, `audit_commands.rs`, `rollback_commands.rs`. Selectors: `cargo test -p nono-sandbox-cli --bin nono state_paths::tests::dir_size` (4 tests, 5 after the Windows gap test), `rollback_runtime::tests::` (9 tests, 10 after the boundary gap test), `audit_commands::tests::` (15), `rollback_commands::tests::` (21).

| # | Scratch edit (symbol) | Red tests | Restore |
|---|---|---|---|
| 1 | `calculate_dir_size_with`: walk-error branch no longer increments `unreadable` (the `filter_map(ok)` behaviour). First run (4 tests): 0 red = SUITE GAP (the only walk-error test is `cfg(unix)`). After the Windows gap test (5 tests): | 5 run, 1 red: state_paths::tests::dir_size_counts_unreadable_directory_windows | restored |
| 2 | `calculate_dir_size_with`: metadata-closure error branch no longer increments `unreadable` | 4 run, 1 red: state_paths::tests::dir_size_counts_unreadable_via_injected_metadata_error | restored |
| 3 | `calculate_dir_size_with`: `is_link_or_reparse` skip replaced by `if false` (run with `--test-threads=1`, bounded by `timeout 200`; it terminated normally) | 4 run, 0 red: SURVIVED. On this host walkdir (follow_links false) already treats symlinks and junctions as links and does not descend, and a link's lstat `is_file()` is false, so the explicit skip only matters for a reparse point that is neither (cloud placeholder, dedup), which cannot be created on this host and cannot be forged as a `Metadata` for the injected closure. Left open, recorded as a residual | restored |
| 4 | `saturating_add` replaced by a wrapping add | arithmetic: reviewed, no test (not testable by a small fixture; a fake row would prove nothing) | n/a |
| 5 | `plan_size_pruning`: `total.unreadable` ignored | 9 run, 1 red: rollback_runtime::tests::auto_prune_skips_size_pruning_when_size_unknown | restored |
| 5b | `plan_size_pruning`: `total.bytes <= max_bytes` made `<`. First run (9 tests): 0 red = SUITE GAP. After gap test (10 tests): | 10 run, 1 red: rollback_runtime::tests::auto_prune_limit_is_inclusive | restored |
| 5c | `plan_size_pruning`: loop stop `current <= max_bytes` made `<`. First run (9 tests): 0 red = SUITE GAP. After gap test (10 tests): | 10 run, 1 red: rollback_runtime::tests::auto_prune_limit_is_inclusive | restored |
| 6 | `plan_size_pruning`: per-candidate `unreadable` ignored (total only) | 9 run, 1 red: rollback_runtime::tests::auto_prune_never_selects_a_session_with_unreadable_entries_to_satisfy_size | restored |
| 6b | `plan_size_pruning`: candidate fold returns 0 (same intent, different edit) | 9 run, 1 red: rollback_runtime::tests::auto_prune_never_selects_a_session_with_unreadable_entries_to_satisfy_size | restored |
| 7 | `select_by_max_total_size`: `unreadable > 0` guard replaced by `if false` | 15 run, 1 red: audit_commands::tests::max_total_size_refuses_on_unknown_size | restored |
| 8 | `max_total_size_split_at`: `cumulative > budget_bytes` made `>=` | 15 run, 1 red: audit_commands::tests::max_total_size_split_at_counts_sessions_already_kept_by_other_filters | restored |
| 9 | `format_size_with_unreadable`: label dropped (returns plain `format_bytes`) | 21 run, 1 red: rollback_commands::tests::size_label_marks_unreadable | restored |

Final restored-tree counts: `rollback_runtime::tests::auto_prune` 4 tests passed, `state_paths::tests::dir_size` 5 passed.

## INTEG-03

Tasks 3 and 3b. Selectors: `cargo test -p nono-sandbox --lib undo::` (85 tests before the gap tests, 87 after the second gap commit, 88 after the third) and `cargo test -p nono-sandbox-cli --bin nono rollback_preflight::tests::` (11 tests, 13 after the preflight gap commit) or the `rollback_` filter (69 tests) for the restore-site rows. Sources: `crates/nono/src/undo/{snapshot,link,object_store}.rs`, `crates/nono-cli/src/{rollback_preflight,rollback_commands,rollback_ui}.rs`.

Structure finding (changes the plan's row list): the plan assumed four separate walk sites with three separate root vets. In the shipped code `walk_tracked` is the ONE traversal behind `walk_and_store`, `walk_current` and `collect_atomic_temp_files` (cleanup goes through the last), so there is one root vet and one per-entry link branch, plus three per-site visitor type tests. Rows below follow the real structure. Because enforcement is layered (visitor type test, then `hash_and_store_file` / `open_regular_nofollow`, then the object-store copy guard), a single-layer edit often survives; those are recorded as SURVIVED single-layer and followed by a paired edit that removes the downstream layers and does turn the site's own test red.

Layer legend: "N3" = three downstream layers disabled together: the `open_regular_nofollow` Windows `FILE_FLAG_OPEN_REPARSE_POINT` flag removed (link.rs), the `clone_or_write_object` link guard set to `if false` (object_store.rs), and the `hash_and_store_file` lstat link refusal set to `if false` (snapshot.rs). "N1" = the flag removal only.

| # | Scratch edit (symbol) | Red tests | Restore |
|---|---|---|---|
| 1 | `walk_and_store` visitor: `is_link \|\| !meta.is_file()` reverted to `!path.is_file()` (link-following) | 85 run, 0 red: SURVIVED single-layer. `hash_and_store_file` -> `store_file` -> `open_regular_nofollow` still refuses the link | restored |
| 1b | row 1 plus N3 | 85 run, 6 red: link::tests::open_regular_nofollow_refuses_link_on_handle and object_store::tests::store_file_refuses_a_link (both from N3 alone, row 9d), plus the site's own snapshot::tests::walk_does_not_read_through_file_symlink_baseline, compute_link_diff_reports_link_removed_by_session, merkle_root_ignores_links, walk_does_not_read_through_file_symlink_current | restored |
| 2 | `walk_current` visitor: same revert to `!path.is_file()` | 85 run, 0 red: SURVIVED single-layer (`file_state_from_metadata` -> `open_regular_nofollow` refuses) | restored |
| 2b | row 2 plus N1 | 85 run, 3 red: link::tests::open_regular_nofollow_refuses_link_on_handle (N1 alone, row 9a), plus the site's own snapshot::tests::walk_does_not_read_through_file_symlink_current and restore_unlinks_session_created_link | restored |
| 3 | `collect_atomic_temp_files` visitor: `!is_link && meta.is_file()` reverted to `path.is_file()` (no downstream layer on this site) | 85 run, 1 red: snapshot::tests::walk_does_not_read_through_file_symlink_atomic_temp | restored |
| 4 | `walk_tracked` ROOT vet (one shared site for all three walks): `fs::symlink_metadata(tracked)` reverted to the link-following `fs::metadata(tracked)` | 85 run, 3 red: snapshot::tests::junction_as_tracked_root_is_skipped_baseline, junction_as_tracked_root_is_skipped_current, junction_as_tracked_root_is_skipped_atomic_temp (one test per walk, all three red from the single edit; per-site root edits are impossible because the vet is shared) | restored |
| 5 | `walk_tracked` root `is_link_or_reparse(&root_meta)` branch only, set to `if false` | 85 run, 0 red: SURVIVED, equivalent here: the next arm `!root_meta.is_dir()` also routes a symlink/junction root to the not-walked path because lstat `is_dir()` is false for a link. Differs only for a reparse directory that reports `is_dir()`, not creatable on this host | restored |
| 6 | `walk_tracked` ENTRY link branch (`is_link_or_reparse(&meta)` before `Not following link`) set to `if false` | 85 run, 7 red: compute_link_diff_reports_link_added_by_session, compute_link_diff_reports_link_removed_by_session, junction_inside_root_not_traversed_current, junction_inside_root_not_traversed_baseline, merkle_root_ignores_links, manifest_records_link_entry, restore_unlinks_session_created_link | restored |
| 7 | `is_reparse_attributes`: always false | 85 run, 1 red: link::tests::reparse_attribute_without_symlink_tag_is_a_link | restored |
| 8 | `is_link_or_reparse`: `is_symlink()` arm dropped | 85 run, 0 red: SURVIVED on this host and NOT LOCALLY REACHABLE: on Windows a symlink also carries the reparse attribute bit so the attribute arm alone still reports it; observable only on Unix where `attributes()` is 0. Needs a Unix host | restored |
| 9a | `open_regular_nofollow`: Windows `FILE_FLAG_OPEN_REPARSE_POINT` flag removed (N1 alone) | 85 run, 1 red: link::tests::open_regular_nofollow_refuses_link_on_handle. The plan expected `store_file_refuses_a_link` red; it is NOT, because `clone_or_write_object` has its own link guard | restored |
| 9b | `clone_or_write_object`: link guard (`is_link_or_reparse(&source_meta)`) set to `if false`, alone | 85 run, 0 red: SURVIVED single-layer (the no-follow open refuses first) | restored |
| 9c | rows 9a and 9b together | 85 run, 2 red: link::tests::open_regular_nofollow_refuses_link_on_handle, object_store::tests::store_file_refuses_a_link | restored |
| 9d | N3 alone (flag + object-store guard + `hash_and_store_file` lstat refusal) | 85 run, 2 red: link::tests::open_regular_nofollow_refuses_link_on_handle, object_store::tests::store_file_refuses_a_link (baseline for row 1b) | restored |
| 10 | `file_state_from_metadata`: `open_regular_nofollow` reverted to `fs::File::open`. First run (85 tests): 0 red = SUITE GAP (the walks never hand it a link). After gap test (87 tests): | 87 run, 1 red: snapshot::tests::file_state_from_metadata_refuses_a_link | restored |
| 11a | `walk_tracked`: root link no longer pushed to `links`. First run (85 tests): 0 red = SUITE GAP. After gap test (87 tests): | 87 run, 1 red: snapshot::tests::tracked_root_link_is_recorded_in_manifest_links | restored |
| 11b | `walk_tracked`: entry link no longer pushed to `links` | 85 run, 7 red (same set as row 6, led by manifest_records_link_entry) | restored |
| 12 | `restore_to`: the unlink of a session-created link skipped (`result` forced Ok) | 87 run, 1 red: snapshot::tests::restore_unlinks_session_created_link | restored |
| 12b | `restore_to`: tracked-root-became-a-link guard set to `if false` | 87 run, 1 red: snapshot::tests::restore_never_unlinks_a_tracked_root_that_became_a_link | restored |
| 13 | `compute_link_diff`: returns an empty `LinkDiff` | 87 run, 2 red: snapshot::tests::compute_link_diff_reports_link_removed_by_session, compute_link_diff_reports_link_added_by_session | restored |
| 14 | `create_baseline`: link entries added to the Merkle input | 87 run, 1 red: snapshot::tests::merkle_root_ignores_links | restored |
| 14x | `validate_restore_target`: parent-directory link refusal (`Refusing to restore through symlinked directory`) set to `if false` | 87 run, 1 red: snapshot::tests::restore_does_not_follow_link_when_unlinking | restored |
| 14y | `validate_restore_target`: tracked-root link refusal (`Refusing to restore through symlinked tracked path`) set to `if false`. First run (87 tests): 0 red = SUITE GAP. After gap test (88 tests): | 88 run, 1 red: snapshot::tests::restore_target_refuses_a_tracked_root_swapped_for_a_link | restored |
| 15 | preflight `regular_files` ROOT vet (`!is_link_or_reparse(&m)`) forced true. First run (11 tests): 0 red = SUITE GAP (`tracked_root_link_counts_zero` returns early from phase 1 and never reaches the phase 2 vet). After gap test (13 tests): | 13 run, 1 red: rollback_preflight::tests::phase2_count_skips_link_root_among_tracked_roots | restored |
| 15b | rows 15 and 16 together | 13 run, 1 red: rollback_preflight::tests::phase2_count_skips_link_root_among_tracked_roots | restored |
| 16 | preflight `regular_files` per-entry `filter_entry(!entry_is_link(e))` dropped | 13 run, 0 red: SURVIVED, equivalent for creatable fixtures: walkdir with `follow_links(false)` does not descend symlinks/junctions and `file_type().is_file()` is false for them, so the filter matters only for non-symlink reparse points (not creatable here) | restored |
| 17 | `detect_heavy_dirs` ROOT vet reverted to link-following `fs::metadata`. First run (11 tests): 0 red = SUITE GAP. After gap test (13 tests): | 13 run, 1 red: rollback_preflight::tests::heavy_dirs_ignores_link_root | restored |
| 17b | `detect_heavy_dirs` root: only the `!is_link_or_reparse(&meta)` conjunct dropped (still `symlink_metadata`) | 13 run, 0 red: SURVIVED, equivalent (lstat `is_dir()` is already false for a link) | restored |
| 18 | `detect_heavy_dirs` candidate test reverted to link-following `std::fs::metadata(entry.path())` | 11 run, 1 red: rollback_preflight::tests::heavy_dirs_ignores_linked_child | restored |
| 18b | `detect_heavy_dirs` candidate: only the `!is_link_or_reparse(&meta)` conjunct dropped | 11 run, 0 red: SURVIVED, equivalent (same reason as 17b) | restored |
| 19 | `count_files` (behind `exceeds_file_threshold`): walk reverted to `WalkDir::new(path).follow_links(true)` | 11 run, 1 red: rollback_preflight::tests::file_threshold_ignores_links | restored |
| 20 | `preflight_count_matches_snapshot_manifest` (mirror agreement) | No single preflight edit above turned it red (it stayed green under rows 15-19); it is a cross-check, not the detector for any one site. Recorded honestly; not separately perturbed | n/a |
| 21a | restore site `rollback_commands.rs`: `compute_link_diff` call replaced by `Default::default()` | `rollback_` filter, 69 run, 1 red: rollback_commands::tests::restore_sites_report_links | restored |
| 21b | restore site `rollback_ui.rs`: `compute_link_diff` call replaced by `Default::default()` | 69 run, 1 red: rollback_commands::tests::restore_sites_report_links | restored |

Final restored-tree counts: `cargo test -p nono-sandbox --lib undo::` 88 passed (>= 40); `cargo test -p nono-sandbox-cli --bin nono rollback_preflight::tests::` 13 passed (>= 11).

## Suite gaps found and closed (blocker rule)

- Row 12a (`remove_external_artifacts` relative-path half): 0 red initially. Closed in commit 1e5eb177 (alone) with `remove_external_artifact_rejects_relative_path`, then the row was redone and turned red.
- Row 18 (`run_outdated` lockfile key grammar): no test existed and the function hit the network, so there was no seam. Closed in commit 25e11a4e (alone) by extracting `outdated_pack_ref` and adding `outdated_pack_ref_rejects_unsafe_lockfile_keys`; the row was then perturbed on the extracted function and turned red.

- Row 1 (dir size walk-error branch): 0 red initially. Closed in commit 57b757d3 (alone) with `dir_size_counts_unreadable_directory_windows` (icacls deny of list access; the test prints and returns early only if the ACL cannot be applied or is not effective, and ran for real here: no skip message appeared).
- Rows 5b/5c (retention boundary `<=`): 0 red initially. Closed in commit 7f85f448 (alone) with `auto_prune_limit_is_inclusive`.
- INTEG-03 rows 10 and 11a (`file_state_from_metadata` link refusal; root link recorded in `manifest.links`): 0 red initially. Closed in commit 1251c2ba (alone) with `file_state_from_metadata_refuses_a_link` and `tracked_root_link_is_recorded_in_manifest_links`.
- INTEG-03 row 14y (`validate_restore_target` tracked-root link refusal): 0 red initially. Closed in commit 4dc6c7c5 (alone) with `restore_target_refuses_a_tracked_root_swapped_for_a_link`.
- INTEG-03 rows 15 and 17 (preflight root vets): 0 red initially (`tracked_root_link_counts_zero` exits in phase 1 and never exercises the phase 2 root vet; nothing passed a link root to `detect_heavy_dirs` alone). Closed in commit 94809f4e (alone) with `phase2_count_skips_link_root_among_tracked_roots` and `heavy_dirs_ignores_link_root`.

## Residuals (SURVIVED, not closed)

- Row 14b-ii and 15a: single-layer survivals where a second fail-closed layer (strict `parse_package_ref`, the pack-store scan) masks the swallowed/raw-joined path. The combined edit (15a2) and the scan-layer edit (15f) are red.
- Row 16a: equivalent mutant (order unobservable).
- Row 20: the install-time `final_root` / profile-link target join is not unit-reachable (needs a registry download). The containment proof there is exercised through `package_install_dir` by rows 7/8 but the call site itself has no behavioural test.
- INTEG-02 row 3: the `is_link_or_reparse` skip in the dir-size walk is unobservable on this host (see row). INTEG-02 wiring of `enforce_rollback_limits` (Unknown branch deletes nothing and prints one line) and `cmd_cleanup` (size selection skipped on Unknown, dry-run marker, JSON key) has no behavioural test, only the pure planners are perturbed; not perturbed here because no test could go red.
- INTEG-03 layered enforcement: rows 1, 2, 9b and 16 survive as single edits because a second layer enforces the same rule. The paired rows (1b, 2b, 9c, 15b) prove each site's own test goes red once the downstream layer is neutralised. The visitor-level type tests in `walk_and_store` / `walk_current` are therefore defense-in-depth with no single-edit detector.
- INTEG-03 rows 5, 16, 17b, 18b: equivalent mutants for every link kind this host can create (symlink, junction); they differ only for a non-symlink reparse point (cloud placeholder, dedup), which cannot be fixtured. Only the pure `is_reparse_attributes` unit test covers that class.
- INTEG-03 row 8 (`is_link_or_reparse` `is_symlink()` arm) needs a Unix host and was not run. All `cfg(unix)` tests (O_NOFOLLOW/ELOOP path, chmod-000 dir size) were not executed locally.
- Restore-site rows 21a/21b are proven only through the source-scan test `restore_sites_report_links` (structure, not runtime behaviour), as noted in the plan 09 summary.

## End state

`git status --porcelain crates/` printed nothing after the last row (empty) and `git diff --quiet -- crates/` is clean. No perturbation was committed; the only commits under `crates/` in this plan are the seven gap-test commits listed above (1e5eb177, 25e11a4e, 57b757d3, 7f85f448, 1251c2ba, 4dc6c7c5, 94809f4e), each committed alone.

## INTEG-04

Plan 123-16 Tasks 1 and 1b (appended; the sections above are plan 15's). Selectors: `cargo test -p nono-sandbox-cli --bin nono supervised_runtime::tests::` (14 tests), `... capability_handler_tests::` (48 tests, not 41: plan 07 added 7), `... audit_commands::tests::` (15 tests). Same protocol as above: clean `crates/` before each row, one scratch edit, `git checkout -- <file>`, status re-checked empty. Sources: `crates/nono-cli/src/{supervised_runtime,output,exec_strategy,audit_commands}.rs`, `exec_strategy_windows/{mod,supervisor}.rs`.

Naming note: the plan calls the strict emit `emit_to_ledger_strict`; in the shipped code it is the `strict_append` closure built in `handle_windows_supervisor_message` and injected into `handle_windows_supervisor_message_inner`. Rows are written against those symbols.

### Exit code (plan 06)

| # | Scratch edit (symbol) | Red tests | Restore |
|---|---|---|---|
| 1 | `FINALIZATION_FAILURE_EXIT_CODE` 74 -> 1 | 14 run, 3 red: finalization_failure_downgrades_only_a_clean_exit, finalization_failure_child_zero_returns_74_and_prints_line, real_wrapper_child_zero_with_poisoned_recorder_returns_74 | restored |
| 2 | `exit_code_after_finalization_failure` always returns 74 | 14 run, 3 red: finalization_failure_downgrades_only_a_clean_exit, finalization_failure_child_three_returns_3_and_prints_line, real_wrapper_child_three_with_poisoned_recorder_returns_3_and_prints_line | restored |
| 3 | mapper always returns the child code (child 0 stays 0, never 74) | 14 run, 3 red: finalization_failure_downgrades_only_a_clean_exit, finalization_failure_child_zero_returns_74_and_prints_line, real_wrapper_child_zero_with_poisoned_recorder_returns_74 | restored |
| 4 | `format_session_finalization_failure`: "session unrecorded" dropped | 14 run, 5 red: finalization_line_is_printed_even_when_silent, finalization_failure_child_zero_returns_74_and_prints_line, finalization_failure_child_three_returns_3_and_prints_line, real_wrapper_child_zero_with_poisoned_recorder_returns_74, real_wrapper_child_three_with_poisoned_recorder_returns_3_and_prints_line | restored |
| 5 | `finalize_reporting_exit_code_to`: writer swapped for a sink when `ctx.silent` (gate added at the wrapper) | 14 run, 2 red: real_wrapper_child_zero_with_poisoned_recorder_returns_74, real_wrapper_child_three_with_poisoned_recorder_returns_3_and_prints_line. The helper-level `finalization_line_is_printed_even_when_silent` stays green (it tests the print helper, not the wrapper); only the real-wrapper tests catch a wrapper-level silent gate | restored |
| 6 | `finalize_with_reported_exit`: Err swallowed, child code returned, NO line printed | 14 run, 4 red: finalization_failure_child_zero_returns_74_and_prints_line, finalization_failure_child_three_returns_3_and_prints_line, real_wrapper_child_three_with_poisoned_recorder_returns_3_and_prints_line, real_wrapper_child_zero_with_poisoned_recorder_returns_74 | restored |
| 7 | Unix call site `exec_strategy.rs`: wrapper replaced by raw `rollback_runtime::finalize_supervised_exit(..)` (file is cfg(unix), not compiled here; the guard is a source scan) | 14 run, 1 red: no_raw_finalize_call_outside_wrapper | restored |
| 8 | Windows call site `exec_strategy_windows/mod.rs`: wrapper replaced by raw `finalize_supervised_exit(..)` with `r?` (mutated build COMPILED) | 14 run, 1 red: no_raw_finalize_call_outside_wrapper | restored |
| 9 | `preserve_child_exit_after_profile_save`: returns 1 on Err | 14 run, 0 red: NOT LOCALLY REACHABLE. The function and its test `profile_save_failure_preserves_child_exit_code` are `cfg(not(target_os = "windows"))`; neither is compiled on this host. Needs a Unix host | restored |

### Audit-before-act (plan 07)

| # | Scratch edit (symbol) | Red tests | Restore |
|---|---|---|---|
| 10 | production `strict_append` closure: poisoned-lock arm returns Ok (fail-open) | 48 run, 2 red: audit_write_failure_denies_before_brokering, audit_write_failure_denies_every_handle_kind | restored |
| 11 | dispatcher inner: `strict_append(..)` Err swallowed (`.or(Ok(()))`) at the approve site | 48 run, 3 red: audit_write_failure_denies_before_brokering, audit_write_failure_denies_every_handle_kind, strict_append_error_denies_before_brokering | restored |
| 11b | production closure: `record_capability_decision_with_reject_stage(..).map_err(..)` replaced by `.or(Ok(()))` (swallow a REAL append error, keep the poison Err) | 48 run, 0 red: SURVIVED. The seam test injects its own closure and bypasses the production closure; the poisoned-lock tests hit the other arm. A real recorder with a failing write through the wrapper is not exercised. Residual, see below | restored |
| 12 | strict emit moved AFTER the broker block (pre-act append disabled, late append of the final decision added) | 48 run, 7 red: approved_event_is_recorded_before_broker, compensating_denied_carries_after_prompt_for_pipe_and_socket, audit_write_failure_denies_before_brokering, audit_write_failure_denies_every_handle_kind, strict_append_error_denies_before_brokering, wr01_pipe_rejects_after_prompt_on_readwrite_default_profile, wr01_socket_privileged_port_rejects_after_prompt_empirical | restored |
| 13-Pipe | strict emit skipped for `HandleKind::Pipe` only | 48 run, 5 red: audit_write_failure_denies_every_handle_kind, strict_append_error_denies_before_brokering, audit_integrity_records_5_handle_kinds_in_ledger, wr01_pipe_rejects_after_prompt_on_readwrite_default_profile, compensating_denied_carries_after_prompt_for_pipe_and_socket | restored |
| 13-JobObject | strict emit skipped for `HandleKind::JobObject` only | 48 run, 4 red: audit_write_failure_denies_every_handle_kind, strict_append_error_denies_before_brokering, audit_integrity_records_5_handle_kinds_in_ledger, compensating_denied_carries_after_prompt_for_pipe_and_socket | restored |
| 13-File | strict emit skipped for `HandleKind::File` only | 48 run, 5 red: audit_write_failure_denies_every_handle_kind, audit_write_failure_denies_before_brokering, approved_event_is_recorded_before_broker, strict_append_error_denies_before_brokering, compensating_denied_carries_after_prompt_for_pipe_and_socket | restored |
| 14 | compensating Denied append deleted | 48 run, 4 red: compensating_denied_carries_after_prompt_for_pipe_and_socket, approved_event_is_recorded_before_broker, wr01_pipe_rejects_after_prompt_on_readwrite_default_profile, wr01_socket_privileged_port_rejects_after_prompt_empirical | restored |
| 15 | compensating event always `Some(AfterPrompt)` | 48 run, 1 red: compensating_denied_carries_after_prompt_for_pipe_and_socket | restored |
| 16 | success path appends a second event | 48 run, 3 red: broker_success_adds_no_second_event, audit_integrity_records_5_handle_kinds_in_ledger, recorder_emits_one_capability_decision_per_dispatched_request | restored |
| 17 | denials made strict (append Err returns Err) | 48 run, 5 red: denials_still_best_effort, audit_write_failure_denies_before_brokering, audit_write_failure_denies_every_handle_kind, recorder_does_not_abort_dispatcher_on_lock_poison, strict_append_error_denies_before_brokering. `denials_still_best_effort` is the dedicated detector | restored |
| 18a | `dedupe_capability_decisions_by_request_id`: first-wins (`entry().or_insert`) | `audit_commands::tests::` 15 run, 1 red: capability_decisions_deduped_by_request_id_last_wins | restored |
| 18b | same function: no dedupe (every event kept) | 15 run, 2 red: capability_decisions_deduped_by_request_id_last_wins, capability_decisions_json_adds_deduped_count | restored |

Restored-tree counts after the last INTEG-04 row: `supervised_runtime::tests::` 14 passed (>= 8), `capability_handler_tests::` 48 passed (>= 20). `git diff --quiet -- crates/` clean.

## INTEG-05

Plan 123-16 Tasks 2 and 2b. Selector: `cargo test -p nono-sandbox --lib audit::tests::` (18 tests on the restored tree). Sources: `crates/nono/src/audit.rs`, `crates/nono/src/undo/types.rs` (`NetworkAuditEvent`), `crates/nono/src/scrub.rs` (`ScrubPolicyDiff`). Same protocol as above. "Labels" are the vector-table row labels printed by the failing `audit_event_payload_golden_vectors` run (`<variant>/minimal` or `<variant>/populated`). Renames are `#[serde(rename = "zz_...")]` on one field.

### Rows 1-8: one rename per payload variant (each names a different variant)

| # | Scratch edit (symbol) | Red tests (labels) | Restore |
|---|---|---|---|
| 1 | `SessionStarted.started` renamed | 18 run, 1 red: audit_event_payload_golden_vectors (session_started/minimal, session_started/populated) | restored |
| 2 | `SessionEnded.exit_code` renamed | 18 run, 1 red: audit_event_payload_golden_vectors (session_ended/minimal, session_ended/populated) | restored |
| 3 | `CapabilityDecision.reject_stage` key renamed | 18 run, 1 red: audit_event_payload_golden_vectors (capability_decision/populated only; the minimal row omits the key, so only the populated row pins it) | restored |
| 4 | `UrlOpen.success` renamed | 18 run, 1 red: audit_event_payload_golden_vectors (url_open/minimal, url_open/populated) | restored |
| 5 | `NetworkAuditEvent.route_id` (optional) renamed | 18 run, 1 red: audit_event_payload_golden_vectors (network/populated only) | restored |
| 6 | `SandboxRuntimeAuditEvent.tool_sandbox_active` renamed | 18 run, 1 red: audit_event_payload_golden_vectors (sandbox_runtime/minimal, sandbox_runtime/populated) | restored |
| 7 | `CommandPolicyAuditEvent.caller_pid` (optional) renamed | 18 run, 1 red: audit_event_payload_golden_vectors (command_policy/populated only) | restored |
| 8 | `PolicyOverrideApplied.expires_at` renamed | 18 run, 2 red: audit_event_payload_golden_vectors (policy_override_applied/minimal, policy_override_applied/populated), policy_override_applied_serializes_with_type_tag | restored |

### Plan 14 scrub-pattern routing

| # | Scratch edit (symbol) | Red tests (labels) | Restore |
|---|---|---|---|
| 2c | `ScrubPolicyDiff.added_env_vars` renamed (plan 14 routes scrub patterns into this field) | 18 run, 1 red: audit_event_payload_golden_vectors (session_started/populated) | restored |

Scope of that pin: the vector fixes the WIRE KEY `added_env_vars` and its value shape. The vector's `ScrubPolicyDiff` is a hand-built literal, so it does not prove that plan 14's scrub patterns are actually routed into the field; that derivation is covered by plan 14's own config/scrub tests, which this plan did not perturb.

### Rows 9-16 (nested types, compile guard, recorder state)

| # | Scratch edit (symbol) | Red tests (labels) | Restore |
|---|---|---|---|
| 9 | `RejectStage`: `rename_all` kebab-case -> snake_case | 18 run, 1 red: audit_event_payload_golden_vectors (capability_decision/populated) | restored |
| 10 | new `Option<String>` field WITHOUT `skip_serializing_if` added to `UrlOpen` (3 constructor sites patched to `None` so the build compiles) | 18 run, 1 red: audit_event_payload_golden_vectors (url_open/minimal, url_open/populated). The always-present `null` key shows in the MINIMAL row (and the populated row too, since both serialize the key); the minimal vector is the one that cannot be dodged by populating | restored |
| 11 | new `Option<String>` field WITH `skip_serializing_if` added to `PolicyOverrideApplied`, every constructor site (5) set to `None` | 18 run, 0 red: SURVIVED. A skipped `None` leaves the wire shape unchanged, so no vector can see it; the field is only visible when some vector gives it a value. This is the reason the compiler-forced constructor edit in the populated row matters | restored |
| 11b | same field as row 11, but the populated vector's constructor sets `Some("x")` (what a reviewer writing a real vector for a new field would do, here without updating the expected JSON) | 18 run, 1 red: audit_event_payload_golden_vectors (policy_override_applied/populated only; the minimal row stays green). Justifies the two-vector design: rows 10 and 11b show a no-skip field is caught by BOTH rows (minimal sufficient), a skipped field only by the populated row, and only when the populated vector exercises it | restored |
| 12 | a 9th variant `ZzNinth { zz: String }` added to `AuditEventPayload` with no vector | COMPILE ERROR (test build), no test ran: `error[E0004]: non-exhaustive patterns: &audit::AuditEventPayload::ZzNinth { .. } not covered` at crates\nono\src\audit.rs:2140:15 (`match p` in `payload_tag`); `error: could not compile nono-sandbox (lib test) due to 1 previous error`. The non-test lib build compiled. | restored |
| 13 | `VARIANT_COUNT` 8 -> 9 | 18 run, 1 red: every_payload_variant_has_a_vector | restored |
| 14a | `append_event`: `next_sequence` advanced BEFORE the write | 18 run, 3 red: append_failure_returns_err_and_leaves_state_unchanged, verifier_round_trips_all_current_audit_event_payload_variants, verifier_rejects_alpha_records_missing_event_json. The green-by-design characterization test now has a recorded bite | restored |
| 14b | `append_event`: `previous_chain` advanced before the write | 18 run, 1 red: append_failure_returns_err_and_leaves_state_unchanged | restored |
| 14c | `append_event`: `leaf_hashes.push` before the write | 18 run, 3 red: recorder_produces_integrity_summary, append_failure_returns_err_and_leaves_state_unchanged, verifier_round_trips_all_current_audit_event_payload_variants | restored |
| 15 | skipped by plan (a wrong `leaf` hash is a vector edit, not a code perturbation) | n/a | n/a |
| 16 | `CapabilityDecision.reject_stage`: `#[serde(skip_deserializing)]` | 18 run, 1 red: audit_event_payload_golden_vectors (capability_decision/populated; the round-trip comparison inside the vector test) | restored |

Restored-tree count: `cargo test -p nono-sandbox --lib audit::tests::` 18 passed (>= 17). `git diff --quiet -- crates/` clean.

## Residuals added by plan 16

- INTEG-04 row 9: `preserve_child_exit_after_profile_save` and its test are `cfg(not(target_os = "windows"))`; not perturbable on this host.
- INTEG-04 row 7: the Unix call site is cfg(unix) and not compiled here; its guard (`no_raw_finalize_call_outside_wrapper`) is a source-text scan, proven red on the text, not on a Unix build.
- INTEG-04 row 11b: SURVIVED. The production `strict_append` closure's `map_err` on a REAL recorder write failure is not exercised through `handle_windows_supervisor_message`; the seam test injects its own closure and the poisoned-lock tests use the other arm. Not closed here (a gap test would need a failing-write recorder constructible outside the `audit` module, whose fields are private).
- INTEG-05 row 11: SURVIVED as an expected limit (a never-populated skipped field is invisible to any wire vector); 11b shows the populated vector catches it once a vector sets it.
- INTEG-05 row 2c: pins the wire key only, not the plan 14 routing logic.
- Vectors have only been executed on Windows; the 100 ns timestamp and forward-slash paths are meant to make them portable but are unproven on Linux/macOS.

## End state (plan 16)

`git status --porcelain crates/` printed nothing after the last row and `git diff --quiet -- crates/` is clean. No source file was committed by plan 16; no suite-gap test was needed (no plan-16 row turned 0 red except the documented SURVIVED/not-reachable rows above, none of which a unit test in-module can close).

## INTEG-06

Plan 123-17 Tasks 1, 1b and 1c (appended). Same protocol as above: clean `crates/` before each row (the runner aborts on a dirty tree), one scratch edit, `git checkout -- <file>`, `git status --porcelain crates/` re-checked empty. "compiled" means the mutated Windows-host test build compiled; a row whose edit sits in a `cfg(unix)` file (exec_strategy.rs, hook_runtime.rs) is a TEXT-level edit that the Windows build never compiles, caught by a source-scan test (labelled below). Host: Windows. `run N` is the libtest test count of the selector.

Selectors used (each ran >= 1 test):
- core: `cargo test -p nono-sandbox --lib env_glob::tests::` (7), `scrub::tests::` (13)
- env filters: `cargo test -p nono-sandbox-cli --bin nono env_sanitization::tests::` (46, then 47 after the class test), `env_filter_tests` (10), `parse_env_filter_pattern` (8)
- profile: `cargo test -p nono-sandbox-cli --bin nono -- extends_ draft_` (44, then 46 after the two roots gap tests); credentials `-- env_credentials_child oauth2_client_assertion custom_credential_keyring schema_` (58); hooks `-- hook_script hook_runtime_windows::tests::` (16); redaction `-- redaction` (14, then 15, 16)

Structure note: in the fork `extends_target_within_roots` has ONE `roots.iter().any(starts_with)` check over a roots list built from three sources (user profiles dir, pack store, the extending profile's own canonical dir minus drafts), not three separate branches. Row 10 is therefore written against the three root sources plus the whole check.

### #1692 / #1917 core (plan 04)

| # | Scratch edit (symbol) | Red tests | Restore |
|---|---|---|---|
| 1 | `env_var_glob_matches`: `*` honoured only as the LAST pattern character (prefix-only behaviour) | 7 run, 4 red: many_wildcards_long_name_terminates, multiple_wildcards_respect_order, non_ascii_does_not_panic, trailing_leading_and_exact | restored |
| 2 | `env_var_glob_matches`: case fold `to_ascii_lowercase` removed | 7 run, 1 red: case_insensitive_only_when_requested | restored |
| 3 | `validate_env_var_glob`: empty-pattern arm disabled (`if false`) | 7 run, 1 red: validate_rejects_malformed_naming_pattern | restored |
| 4 | `ScrubPolicy::is_sensitive_env_var`: pattern arm replaced by `false` | 13 run, 1 red: scrub_policy_env_var_patterns_redact_matching_names | restored |
| 5 | `diff_from_secure_default`: `added.extend(patterns)` removed | 13 run, 2 red: scrub_policy_diff_wire_shape_unchanged, scrub_policy_env_var_patterns_appear_in_added_env_vars | restored |
| 6 | `add_env_var_pattern`: `validate_env_var_glob(..)?` removed | 13 run, 1 red: scrub_policy_rejects_malformed_pattern | restored |

### #1692 CLI env filters (plan 13)

| # | Scratch edit (symbol) | Red tests | Restore |
|---|---|---|---|
| 7 | `matches_env_var_patterns`: `case_insensitive` argument ignored (matcher called with `false`) | 46 run, 2 red: case_insensitive_allow_is_exact_case_when_flag_false, case_insensitive_deny_blocks_differently_cased_name | restored |
| 8a | `exec_strategy_windows/launch.rs` `build_child_env` deny site: `cfg!(windows)` -> `false`. First run (`env_sanitization::tests::`, 46 tests): 0 red = SUITE GAP (no test drove `build_child_env` with a differently-cased pattern). Gap tests added in d7dedb0e (alone). After: | `env_filter_tests`, 10 run, 1 red: test_windows_deny_pattern_matches_case_insensitively | restored |
| 8b | same file, allow site: `cfg!(windows)` -> `false`. Same SUITE GAP, same fix. After: | 10 run, 1 red: test_windows_allow_pattern_matches_case_insensitively | restored |
| 8c-f | `exec_strategy.rs` (cfg(unix), NOT compiled on this host), four sites, one row each: `execute_direct` deny, `execute_direct` allow, supervised-path deny, supervised-path allow, each `cfg!(windows)` -> `true` (which would make Unix matching case-insensitive). First run: no test could see them = SUITE GAP. Closed in 8980f72f (alone) with the source-scan class test `every_env_filter_call_site_passes_cfg_windows`, which requires every production caller in exec_strategy.rs and launch.rs to pass `cfg!(windows)` and counts exactly six. After: | 47 run, 1 red per site: every_env_filter_call_site_passes_cfg_windows (all four). TEXT-level proof only: the mutated Unix file was not compiled and no Unix build executed these rows. A baseline `cross test ... env_sanitization::tests:: --target x86_64-unknown-linux-gnu` ran 44 passed on the unperturbed tree (the runner works) but no row was run under cross | restored (each) |
| 8g | `profile_runtime.rs` validation sites: the plan expected `cfg!(windows)` call sites there. There are none: profile validation (`validate_env_var_patterns`) takes no case flag. N/A as specified; the validation call is covered by rows 26b/26c | n/a | n/a |
| 9 | `parse_env_filter_pattern`: empty check removed AND validator result discarded (`.ok()`) | 8 run, 2 red: parse_env_filter_pattern_rejects_empty, parse_env_filter_pattern_rejects_whitespace_and_equals | restored |
| 9b | `parse_env_filter_pattern`: the explicit empty check removed ONLY | 8 run, 0 red: SURVIVED single-layer. `validate_env_var_glob` rejects the empty string too, so the explicit check is a redundant layer (row 9 removes both) | restored |

### #1536 / #1571 / #1702 extends and drafts (plan 08)

| # | Scratch edit (symbol) | Red tests | Restore |
|---|---|---|---|
| 10a | `extends_target_within_roots`: user-profiles-dir root dropped. First run (44 tests): 0 red = SUITE GAP (every existing fixture also had the user dir as its own dir). Gap test `extends_roots_include_user_profiles_dir_without_own_dir` added in bc5eeaab (alone). After: | 46 run, 1 red: extends_roots_include_user_profiles_dir_without_own_dir | restored |
| 10b | same function: pack-store root dropped | 44 run, 1 red: user_profile_extends_resolves_siblings_from_own_canonical_dir | restored |
| 10c | same function: own-directory root dropped (`if false &&`) | 44 run, 4 red: platform_overrides_on_base_survive_extends_resolution, extends_junction_parent_in_root_resolves, test_extends_resolves_sibling_in_same_directory, test_extends_same_name_still_resolves_other_siblings | restored |
| 10d | same function: whole containment check forced true (`true \|\| ..`) | 44 run, 3 red: extends_error_names_entry_and_profile, extends_referent_outside_roots_is_fatal, extends_sibling_file_link_outside_roots_is_fatal | restored |
| 11 | same function: canonicalization skipped (lexical candidate compared) | 44 run, 4 red: extends_error_names_entry_and_profile, extends_referent_outside_roots_is_fatal, extends_sibling_file_link_outside_roots_is_fatal, user_profile_extends_resolves_siblings_from_own_canonical_dir | restored |
| 12 | same function: draft-dir filter on the own-dir root removed. First run (44 tests): 0 red = SUITE GAP (the sibling-context test is stopped earlier by a separate layer). Gap test `extends_roots_never_include_a_draft_own_dir` in bc5eeaab. After: | 46 run, 1 red: extends_roots_never_include_a_draft_own_dir | restored |
| 13 | `is_under_user_profile_draft_dir`: component `starts_with` replaced by a string-prefix comparison (the first attempt failed to compile on a type-inference error and was redone as a compiling edit) | 46 run, 1 red: draft_dir_prefix_sibling_is_not_under_draft_dir | restored |

### #1533 / #1607 / #1931 credentials (plan 11)

| # | Scratch edit (symbol) | Red tests | Restore |
|---|---|---|---|
| 14 | `merge_profiles`: destination-override `.filter(..)` removed | 58 run, 1 red: env_credentials_child_overrides_base_by_destination_env_var | restored |
| 15 | `validate_oauth2_auth`: assertion vs client_id/client_secret exclusion forced off | 58 run, 2 red: oauth2_client_assertion_and_client_id_mutually_exclusive, oauth2_client_assertion_and_client_secret_mutually_exclusive | restored |
| 16 | `validate_credential_key`: keyring branch disabled (`false &&`) | 58 run, 4 red: custom_credential_keyring_uri_malformed_rejected_naming_credential, custom_credential_keyring_uri_requires_env_var, custom_credential_keyring_uri_valid_accepted, custom_credential_keyring_uri_with_env_var_accepted | restored |
| 17 | custom-credential validation: keyring removed from the env_var-required condition | 58 run, 1 red: custom_credential_keyring_uri_requires_env_var | restored |
| 18 | `data/nono-profile.schema.json`: OAuth2Config property `client_assertion` renamed (removed from the schema) | 58 run, 2 red: schema_covers_custom_credential_fields, test_schema_validates_oauth2_client_assertion | restored |

### #1749 hooks (plan 12)

| # | Scratch edit (symbol) | Red tests | Restore |
|---|---|---|---|
| 19 | `expand_hook_script_with_home`: a leading `%USERPROFILE%` also expanded | 16 run, 2 red: percent_var_script_fails_closed_naming_script, hook_script_percent_var_stays_literal_and_fails_closed | restored |
| 20 | `strip_leading_var`: token-boundary arm (`Some(_) => None`) changed to `Some(rest)` | 16 run, 1 red: hook_script_token_boundary | restored |
| 21 | `hook_home_dir` (Windows, the arm compiled in test builds): `config::nono_home_dir()` replaced by the `USERPROFILE` env var. NOTE: the `cfg(not(test))` production arm (`dirs::home_dir()`) is not compiled in a test build and cannot be perturbed by a unit test; this row covers the test-build arm only | 16 run, 1 red: hook_script_home_is_not_taken_from_env_home | restored |
| 22a | `hook_runtime_windows::execute_before_hook`: expansion bypassed (`hook.script.clone()`) | 16 run, 1 red: hook_call_sites_expand_before_validating | restored |
| 22b | `hook_runtime_windows::execute_after_hook`: same | 16 run, 1 red: hook_call_sites_expand_before_validating | restored |
| 22c | `hook_runtime.rs` (cfg(unix)) `execute_before_hook`: same; TEXT-level, not compiled here | 16 run, 1 red: hook_call_sites_expand_before_validating | restored |
| 22d | `hook_runtime.rs` (cfg(unix)) `execute_after_hook`: same; TEXT-level, not compiled here | 16 run, 1 red: hook_call_sites_expand_before_validating | restored |

### #1917 redaction wiring (plan 14)

| # | Scratch edit (symbol) | Red tests | Restore |
|---|---|---|---|
| 23 | `RedactionSettings::to_scrub_policy`: `extra_env_vars` loop made empty (`.take(0)`) | 14 run, 2 red: redaction_extra_env_vars_become_scrub_patterns, redaction_extra_env_vars_malformed_is_fatal | restored |
| 24 | `merge_profiles`: child redaction extras dropped | 14 run, 1 red: redaction_extra_env_vars_merge_unions_and_dedups | restored |
| 25 | `prepare_run_launch_plan`: `apply_profile_redaction(.., None)` instead of the prepared profile. First run (14 tests): 0 red = SUITE GAP (the existing test calls `apply_profile_redaction` directly, never the launch wiring). Gap test `profile_redaction_is_wired_at_every_policy_construction_site` (source-scan class test) in 0cdb0bb2 (alone). After: | 15 run, 1 red: profile_redaction_is_wired_at_every_policy_construction_site | restored |
| 25b | `apply_profile_redaction`: the pattern loop removed | 14 run, 1 red: profile_redaction_patterns_reach_run_policy | restored |
| 25c | `command_runtime.rs`: each of the four `load_redaction_policy_for_profile(prepared.loaded_profile.as_ref())` sites replaced by `(None)`, one row per site (0-3) | 15 run, 1 red per site: profile_redaction_is_wired_at_every_policy_construction_site | restored (each) |
| 26 | `validate_profile_redaction` call in `parse_profile_bytes` removed | 15 run, 1 red: redaction_extra_env_vars_malformed_fatal_at_load | restored |
| 26a | same call in `parse_profile_file` removed. First run: 0 red = SUITE GAP (only the bytes loader was tested). Gap test `redaction_extra_env_vars_malformed_fatal_at_file_load` in 5622fb98 (alone). After: | 16 run, 1 red: redaction_extra_env_vars_malformed_fatal_at_file_load | restored |
| 26-body | `validate_profile_redaction` body: validator call removed | 15 run, 1 red: redaction_extra_env_vars_malformed_fatal_at_load | restored |
| 26b | `profile_runtime.rs` prepare path: `validate_profile_env_patterns(profile)?` removed. First run (30 tests): 0 red = SUITE GAP (the helper was tested, its call was not). Gap test `prepare_validates_profile_env_patterns_fatally` (source scan) in 6f89a6e8 (alone). After: | 31 run, 1 red: prepare_validates_profile_env_patterns_fatally | restored |
| 26c | same call turned into `let _ = ..` (error swallowed) | 31 run, 1 red: prepare_validates_profile_env_patterns_fatally | restored |

### Suite gaps found and closed (INTEG-06)

All closed by a test-only commit made alone before the row was redone: d7dedb0e (Windows `build_child_env` case folding), 8980f72f (Unix env filter call sites, source scan), bc5eeaab (extends user-dir root and draft own-dir), 0cdb0bb2 (redaction launch wiring, source scan), 5622fb98 (file-backed redaction validation), 6f89a6e8 (profile env pattern prepare wiring, source scan).

### Residuals (INTEG-06)

- Row 9b SURVIVED: the explicit empty check in `parse_env_filter_pattern` is a redundant layer behind `validate_env_var_glob`; only the combined edit (row 9) is red.
- Rows 8c-f, 22c, 22d: edits in `cfg(unix)` files that this host does not compile; the proof is a source-scan test going red on the TEXT. They show the guard bites, not that the mutated Unix build compiles or behaves differently. Unix runtime behaviour (exact-case env matching, Unix `$HOME` expansion) was compile-checked by cross clippy only.
- Rows 25, 25c, 26b and 26c are source scans: they pin the wiring structure, not runtime behaviour.
- Row 21 covers the test-build arm of `hook_home_dir`; the production arm `dirs::home_dir()` is unreachable from a unit test.
- Not perturbed here: plan 10 (#1819 audit cleanup) and plan 06 (#1804 exit-code preservation, covered by INTEG-04 rows 1-9) are outside the 26-row INTEG-06 list; the #1692 hostname characterization test (`net_filter::tests::hostname_midlabel_and_multi_wildcard_globs_stay_fatal`) is green-by-design.
- Env credential destination matching (row 14) is exact-string and case-sensitive; Windows env names are case-insensitive, so `foo` and `FOO` would not collide. Recorded as a residual in the dispositions.

## End state (plan 17, INTEG-06)

`git diff --quiet -- crates/` is clean and `git status --porcelain crates/` printed nothing after the last row. No perturbation was committed. The only commits under `crates/` in plan 17 are the six gap-test commits listed above, each committed alone.

## Phase gate

Plan 123-17 Task 3, run on the Windows dev host with `SDKROOT` unset and nothing editing `crates/` while a gate ran. `make` is not installed; cargo directly. Phase base for baseline comparison: 44058685 (the parent of the first Phase 123 code commit).

| Gate | Command | Exit | Result |
|---|---|---|---|
| fmt | `cargo fmt --all -- --check` | 0 | clean |
| workspace clippy | `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` | 0 | clean |
| linux-gnu clippy | `cross clippy --workspace --all-targets --keep-going --target x86_64-unknown-linux-gnu -- -D warnings -D clippy::unwrap_used` (Docker 29.7.2) | 101 | ONLY the 3 pre-existing dead-code errors in `crates/nono-cli/tests/boundary_pointer_banner.rs` (`nono_bin`, `combined_output`, `POINTER_TEXT`, from Phase 119 plan 04). A first run also flagged 2 Unix test-build errors in `profile/mod.rs` (`hook_script_expansion`: unused `EnvVarGuard` import, unused `env_lock`), which were this phase's (plan 12) and are fixed in fd581899; the re-run shows none |
| linux-gnu clippy, no `--all-targets` | `cross clippy --workspace --target x86_64-unknown-linux-gnu -- -D warnings -D clippy::unwrap_used` | 0 | clean |
| apple-darwin clippy | `cargo-zigbuild clippy --workspace --all-targets --keep-going --target x86_64-apple-darwin -- -D warnings -D clippy::unwrap_used` | 101 | same 3 pre-existing `boundary_pointer_banner.rs` errors only |
| apple-darwin clippy, no `--all-targets` | `cargo-zigbuild clippy --workspace --target x86_64-apple-darwin -- -D warnings -D clippy::unwrap_used` | 0 | clean |
| build | `cargo build --workspace --all-targets` | 0 | no exhaustive match broke in nono-ffi: `git diff 44058685..HEAD -- crates/nono/src/error.rs` is empty (no `NonoError` variant) and the only `ChangeType` mention in `undo/types.rs` is a doc comment (no variant added) |

Cross-target status: both gates ran locally, no PARTIAL. The `--all-targets` runs are not exit-0 solely because of the pre-existing `boundary_pointer_banner.rs` dead code (not this phase's code); every other crate and target compiled and linted clean under both Unix targets. Unix test code was compiled and linted, never executed.

### Tests

| Command | Exit | Result |
|---|---|---|
| `cargo test -p nono-sandbox --lib` | 0 | 937 passed |
| `cargo test -p nono-sandbox --tests` | 0 | lib 937 passed; `capability_manifest_schema` 40, `manifest_types` 18, `sigstore_golden` 5 passed |
| `cargo test -p nono-sandbox-proxy` | 0 | all suites passed (476, 4, 6 and a 0-test doc-test suite) |
| `cargo test -p nono-sandbox-cli --bin nono` | 101 | 1941 passed, 9 failed, 2 ignored |
| `cross test -p nono-sandbox-cli --bin nono env_sanitization::tests:: --target x86_64-unknown-linux-gnu` | 0 | 44 passed (before the class test was added; Linux execution of the env filter unit tests) |

The 9 failures in `--bin nono` are the documented Windows baseline: `audit_session::tests::discover_sessions_does_not_warn_when_legacy_audit_root_is_empty`, `config::tests::{nono_home_dir_falls_through_when_unset, nono_home_dir_rejects_non_absolute_override, nono_home_dir_returns_override_when_set, test_validated_home_falls_back_to_userprofile, test_validated_home_ignores_non_absolute_home_when_userprofile_exists, user_state_dir_uses_localappdata_on_windows}`, `exec_strategy::labels_guard::tests::non_owned_path_with_a_foreign_label_is_exempt_not_a_coverage_gap`, `profile_cmd::tests::test_init_allowed_when_pack_has_same_short_name`. Compared against the phase-base commit 44058685 in a scratch worktree (since removed): the same 9 tests, run by name there, fail identically (9 failed, 0 passed of the 9 selected), so there are NO new failures. (The 10th baseline failure plan 08 recorded, an output-latency test, did not fail in this run.)

### Integration sweep

`cargo test -p nono-sandbox-cli --test '*' --no-fail-fast`, backgrounded with a hard 1500 s timeout. It did NOT complete: exit 124 (timeout) while inside the `env_vars` binary, where the `windows_run_*` live-run tests stall (supervised runs need a real console and the broker trust gate; this is the documented host behaviour). 12 of the integration binaries had reported results by then. Failures seen: `audit_attestation` (2 tests; the message is `/bin/pwd: cannot find binary path`, a Unix-only command on a Windows host) and nine `windows_run_*` tests in `env_vars`. These were attributed from the failure text and the known host limitation; they were NOT re-run at the phase base. A plain `cargo test -p nono-sandbox-cli --tests` stops at the first failing binary (`--bin nono`, baseline failures above), so it never reaches the integration binaries without `--no-fail-fast`.

### Selector re-run for the validation map (each ran >= 1 test, all green on the final tree)

package::tests:: 13; package_cmd::tests:: 14; state_paths::tests::dir_size 5; rollback_runtime::tests::auto_prune 4; audit_commands::tests::max_total_size 7; undo::snapshot::tests:: 42 (core lib); rollback_preflight::tests 13; supervised_runtime::tests::finalization 5; capability_handler_tests:: 48; audit_event_payload_golden_vectors 1; env_glob::tests:: 7; scrub::tests:: 13; env_sanitization::tests:: 47; profile::tests::extends_ 7; profile::tests::redaction_ 5; hook_script 8; launch_runtime::redaction_tests 2; config::user::tests::redaction 2.

## End state (phase 123)

`git status --porcelain crates/` printed nothing after the last gate and `git diff --quiet -- crates/` is clean. No perturbation was committed. Plan 17 commits under `crates/`: the six gap-test commits listed in the INTEG-06 section (d7dedb0e, 8980f72f, bc5eeaab, 0cdb0bb2, 5622fb98, 6f89a6e8) and one fix, fd581899 (gated the Windows-only helpers in the hook expansion test module so Unix test builds are lint-clean, and repaired a fake-home literal that held a stray newline instead of a backslash-n; row 21 was re-run afterwards and stays red: `21-redo`, 16 run, 1 red: hook_script_home_is_not_taken_from_env_home).
