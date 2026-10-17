---
phase: 123-pack-profile-snapshot-and-audit-integrity
plan: 09
subsystem: cli/rollback
tags: [integ-03, symlink, junction, preflight, restore]
requires: [123-02]
provides:
  - "link-aware rollback preflight (regular_files / count_files shared walk)"
  - "format_link_restore_summary / print_link_restore_summary at both restore sites"
key-files:
  modified:
    - crates/nono-cli/src/rollback_preflight.rs
    - crates/nono-cli/src/rollback_ui.rs
    - crates/nono-cli/src/rollback_commands.rs
requirements: [INTEG-03]
metrics:
  tasks: 2
  completed: 2026-10-17
---

# Phase 123 Plan 09: Preflight link rule and restore link summary

The CLI rollback preflight now applies the snapshot walker's link rule (`nono::undo::is_link_or_reparse`), and both restore call sites report links the session removed in one aggregate line.

## Commits

- `9145cef0` test: 6 RED tests
- `e896a568` fix: preflight conversion plus restore summary

## What was built

- `regular_files(root, exclusion)` is the single preflight walk: root vetted with `symlink_metadata` (missing or link root yields nothing, never reaches `WalkDir::new`; a regular-file root yields itself, matching the snapshot), `filter_entry` prunes any entry whose lstat-class metadata is a link/reparse (fail closed if metadata is unreadable), only `file_type().is_file()` is yielded. Used by `run_preflight` phase 2 and by the new `count_files` (factored out of `exceeds_file_threshold`, which is now a thin wrapper).
- `detect_heavy_dirs`: root must be a plain directory by `symlink_metadata`; candidates use `DirEntry::metadata()` and are skipped when link/reparse or not a dir.
- The three greps (`entry.path().is_file()`, `tracked.is_file()`, `path.is_dir()`) print nothing in the file.
- Restore: `compute_link_diff` runs before `restore_to` and `print_link_restore_summary` after, at `rollback_commands.rs` and `rollback_ui.rs`. One stderr line ("N link(s) removed during the session were not restored ..."); per-path detail at debug level only.

## RED list (verified failing by assertion before Task 2)

`heavy_dirs_ignores_linked_child`, `file_threshold_ignores_links`, `tracked_root_link_counts_zero`, `preflight_count_matches_snapshot_manifest`, `rollback_ui::tests::format_link_restore_summary`, `rollback_commands::tests::restore_sites_report_links`. All 6 went green after Task 2; `rollback_preflight::tests::` runs 11, the 3 selectors run 13 together.

Fixtures: every preflight fixture contains a real `node_modules` dir with 3 files so the heavy-name sentinel fires and the file-count path runs; `tracked_root_link_counts_zero` asserts `probe_file_count > 0` on the non-link control, and the agreement test asserts `needs_warning()`. Links are created with plan 01 helpers that panic on failure and `assert_is_link` (Windows junction/file symlink were real on this host). The dir link targets an outside dir with 4 files, so a followed link would change the count from 3.

## Mirror agreement

`preflight_count_matches_snapshot_manifest` builds one tree (3 regular files, a file link, a dir link) and asserts `run_preflight` count == `create_baseline().files.len()` == 3. The rule is exercised by the same tree on both sides, not merely per site. `file_threshold_ignores_links` also adds a cycle link back to the root and asserts termination with count 3.

## Verification

- `cargo test -p nono-sandbox-cli --bin nono -- rollback_preflight::tests:: rollback_ui::tests:: rollback_commands::tests::restore_sites`: 13 passed.
- `cargo fmt --all -- --check` clean; `cargo clippy -p nono-sandbox-cli --all-targets -- -D warnings -D clippy::unwrap_used` clean (Windows).
- Cross-target (the Unix `test_links` twins compile): `cross clippy --workspace --all-targets --keep-going --target x86_64-unknown-linux-gnu` and `cargo-zigbuild clippy ... --target x86_64-apple-darwin` (SDKROOT unset) each report only the known pre-existing 3 dead-code errors in `tests/boundary_pointer_banner.rs`; nothing from this plan. Compile/lint only: no Unix test was executed.

## Deviations

- Added `count_files` (a refactor of `exceeds_file_threshold`) so the 10,000-file threshold walk is testable without creating 10k files. The RED commit contained it with the old follow-the-link logic.
- A regular-file tracked root now counts 1 in phase 2 (previously skipped) to match the snapshot; only reachable if heavy dirs were found, which a file root cannot produce, so it is effectively unobservable.
- `restore_sites_report_links` strips each file at its first `#[cfg(test)]` and checks ordering of k-th `compute_link_diff` < k-th `.restore_to(` < k-th `print_link_restore_summary(&`. It is a source scan, so it checks structure, not runtime behavior; no test runs a real restore and inspects the printed line.

## Not proven

- No perturbation proof (plan 15). The test for `detect_heavy_dirs` link-root and `Direct` link candidate relies on the Windows junction; the Unix symlink path was not executed.
- `exceeds_file_threshold` itself (as opposed to `count_files`) is not directly asserted against links.
- Self-check below is existence only, not security evidence.

## Known Stubs

None.

## Self-Check: PASSED

Commits 9145cef0 and e896a568 in git log; the three modified files exist; STATE.md/ROADMAP.md untouched.
