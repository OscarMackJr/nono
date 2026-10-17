---
phase: 123-pack-profile-snapshot-and-audit-integrity
plan: 15
subsystem: testing
tags: [perturbation, integ-01, integ-02, integ-03, pack-containment, snapshot-links, retention]
requires: [123-01, 123-02, 123-05, 123-09, 123-10]
provides:
  - "123-PERTURBATION-EVIDENCE.md with INTEG-01/02/03 perturbation tables"
  - "Seven gap tests closing suite gaps found by the perturbation rows"
affects: [123-16, 123-17]
key-files:
  created:
    - .planning/phases/123-pack-profile-snapshot-and-audit-integrity/123-PERTURBATION-EVIDENCE.md
  modified:
    - crates/nono-cli/src/package_cmd.rs
    - crates/nono-cli/src/state_paths.rs
    - crates/nono-cli/src/rollback_runtime.rs
    - crates/nono-cli/src/rollback_preflight.rs
    - crates/nono/src/undo/snapshot.rs
metrics:
  completed: 2026-10-17
---

# Phase 123 Plan 15: Perturbation Proofs for INTEG-01/02/03 Summary

About 100 single-edit perturbation runs across pack containment, counted dir size and size retention, and snapshot/preflight link rules. Each guard was seen to go red for the right reason or recorded as SURVIVED with a reason. Seven suite gaps were found and closed with tests committed alone. `crates/` is clean.

## Commits

| Commit | Message |
|--------|---------|
| 1e5eb177 | test(123): close perturbation gap for remove_external_artifacts relative path |
| 25e11a4e | test(123): close perturbation gap for run_outdated lockfile key grammar (extracts `outdated_pack_ref`) |
| bb1999bf | docs(123): record integ-01 perturbation evidence |
| 57b757d3 | test(123): close perturbation gap for dir size walk error branch |
| 7f85f448 | test(123): close perturbation gap for size pruning boundary |
| b728e05d | docs(123): record integ-02 perturbation evidence |
| 1251c2ba | test(123): close perturbation gaps for link root record and file state link refusal |
| 4dc6c7c5 | test(123): close perturbation gap for restore through swapped tracked root link |
| 94809f4e | test(123): close perturbation gaps for preflight link root handling |
| faeb193f | docs(123): record integ-03 perturbation evidence |

## Suite gaps found and closed (blocker rule)

1. `remove_external_artifacts` relative-path half of the guard: `remove_external_artifact_rejects_relative_path`.
2. `run_outdated` had no seam and no test: extracted `outdated_pack_ref`, added `outdated_pack_ref_rejects_unsafe_lockfile_keys`.
3. Dir-size walk-error branch had only a `cfg(unix)` test: Windows twin `dir_size_counts_unreadable_directory_windows` (icacls deny).
4. Size-pruning `<=` boundary (two sites): `auto_prune_limit_is_inclusive`.
5. `file_state_from_metadata` link refusal and root-link-recorded-in-manifest: `file_state_from_metadata_refuses_a_link`, `tracked_root_link_is_recorded_in_manifest_links`.
6. `validate_restore_target` tracked-root link refusal: `restore_target_refuses_a_tracked_root_swapped_for_a_link`.
7. Preflight root vets (`regular_files` phase 2, `detect_heavy_dirs`): `phase2_count_skips_link_root_among_tracked_roots`, `heavy_dirs_ignores_link_root`.

Each gap row was redone after its test and turned red.

## Findings that differ from the plan or earlier summaries

- The plan's "four walk sites and three root vets" are really ONE shared traversal (`walk_tracked`) with one root vet and one entry branch plus three per-site visitor type tests. Rows follow the real code.
- Enforcement is layered, so several single edits SURVIVE: visitor `is_file` revert in `walk_and_store`/`walk_current`, the object-store copy guard, `find_pack_store_profile`'s raw join behind the strict parse, `resolve_store_pack_session_hooks` swallow behind the strict parse. Paired edits (rows 1b, 2b, 9c, 15a2) show each site's own test goes red once the downstream layer is gone. These visitor-level checks are defense-in-depth with no single-edit detector.
- Plan expectation not met: `store_file_refuses_a_link` does not go red when only the no-follow flag is removed (the copy guard catches it); `remove_valid_pack_with_underscore_and_dot_works` does not go red under the strict removal-link validator (row 17), cause not investigated.
- Equivalent or unreachable survivors: `remove_external_artifacts` ordering (16a), dir-size `is_link_or_reparse` skip (needs a non-symlink reparse point), root/entry link branches whose neighbours also reject symlinks/junctions, `is_link_or_reparse` `is_symlink()` arm (Unix-only, NOT locally reachable), install-time `final_root` raw join (needs a registry download).
- `pack_update_hint.rs` "propagating the Err" is not mutable as specified (`list_pack_store_profiles` returns a plain `Vec`); covered through the class-wide `enumerate_store_packs` row.

## Verification

- Final restored counts: `package::tests::` 13, `package_cmd::tests::` 14, `rollback_runtime::tests::auto_prune` 4, `state_paths::tests::dir_size` 5, `nono-sandbox --lib undo::` 88 (>= 40), `rollback_preflight::tests::` 13 (>= 11); all green.
- `cargo fmt --all -- --check` clean; `cargo clippy -p nono-sandbox -p nono-sandbox-cli --all-targets -- -D warnings -D clippy::unwrap_used` clean (Windows host).
- `git status --porcelain crates/` empty and `git diff --quiet -- crates/` clean after the last row; no perturbation was committed.
- Cross-target clippy was not run: the added test code contains no new Unix cfg branches (only `cfg(windows)` for the icacls test). Unix-only tests were not executed.
- Baseline Windows failure `profile_cmd::tests::test_init_allowed_when_pack_has_same_short_name` shows in every `pack`-filter run and was never counted as a red.

## Deviations from Plan

- [Rule 3] Extracted `outdated_pack_ref` from `run_outdated` (small refactor, behaviour identical) so the grammar skip is testable without a registry call.
- Rows were re-shaped to the real code structure (see findings); extra rows added (boundary, paired layers, per-branch).

## Known Stubs

None.

## Threat Flags

None.

## Self-Check: PASSED

Evidence file and all ten commits present in `git log`; `crates/` clean; STATE.md and ROADMAP.md untouched.
