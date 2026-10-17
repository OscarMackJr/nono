---
phase: 123-pack-profile-snapshot-and-audit-integrity
plan: 02
subsystem: undo/snapshot
tags: [integ-03, symlink, junction, reparse-point, snapshot, security]
requires: []
provides:
  - "nono::undo::link (is_link_or_reparse, read_link_entry, open_regular_nofollow, cfg(test) fixtures)"
  - "LinkEntry, LinkDiff, SnapshotManifest.links (serde default)"
  - "SnapshotManager::compute_link_diff"
affects: [plan 09 (CLI preflight and restore summary reuse the helper), plan 15 (perturbation proofs)]
key-files:
  created:
    - crates/nono/src/undo/link.rs
  modified:
    - crates/nono/src/undo/mod.rs
    - crates/nono/src/undo/types.rs
    - crates/nono/src/undo/snapshot.rs
    - crates/nono/src/undo/object_store.rs
decisions:
  - "Links stay out of the content Merkle root (OQ-3 default); existing roots are stable"
  - "Restore never recreates deleted links; compute_link_diff reports them"
  - "A tracked root that became a link is never unlinked by restore"
metrics:
  tasks: 3
  completed: 2026-10-17
---

# Phase 123 Plan 02: Snapshot link and reparse-point containment Summary

The snapshot walk no longer reads or descends through symlinks, junctions or any `FILE_ATTRIBUTE_REPARSE_POINT` entry. Links are recorded in `SnapshotManifest.links`, session-created links are unlinked on restore, and session-deleted links are reported by `compute_link_diff`.

## Commits

- `6ab9c587` test: link helper, types, fixtures, 11 RED tests
- `a5ec41c0` fix: single link-aware walk plus read-through sites
- `93b26f47` test: RED tests for restore semantics and link diff (with a stub)
- `74a69ac8` feat: manifest links, restore unlink, compute_link_diff

## What was built

- `walk_tracked` in snapshot.rs is the one traversal used by `walk_and_store`, `walk_current` and `collect_atomic_temp_files` (and so `cleanup_new_atomic_temp_files`). The root is vetted with `symlink_metadata` before `WalkDir::new` (walkdir follows a root link). Entries are classified from `DirEntry::metadata()` (lstat-class). Links are recorded, their subtree pruned with `skip_current_dir`, no per-link warning (debug trace only).
- `WalkDir::new` count in snapshot.rs: 1 code site (a second grep hit is a doc comment); `symlink_metadata` root vets preceding it: 1 (shared by all three walks).
- No `path.is_file()` remains in the walk; remaining `.is_file()` hits are `Metadata::is_file()` on lstat metadata.
- `restore_to` unlinks session-created links after `validate_restore_target` (`remove_file`, falling back to `remove_dir`, never `remove_dir_all`, never a tracked root). No `ChangeType` variant added (grep for `ChangeType::` + Link in types.rs prints 0).
- `validate_restore_target` now uses `is_link_or_reparse` instead of `is_symlink()`.

### Converted read-through sites

| Site | Anchor | Change |
|------|--------|--------|
| `ObjectStore::store_file` | object_store.rs ~L53 | `open_regular_nofollow` replaces `File::open` |
| `ObjectStore::clone_or_write_object` | object_store.rs ~L265-292 | `symlink_metadata` link guard before `clone_or_copy`; fallback read via `open_regular_nofollow`; existing post-clone hash check catches a swap |
| `file_state_from_metadata` | snapshot.rs ~L1031 | `open_regular_nofollow`, metadata taken from the same handle |
| `hash_and_store_file` | snapshot.rs ~L805-812 | `symlink_metadata` + link refusal replaces `fs::metadata` |

`ObjectStore::retrieve`/`retrieve_to`/`verify` read the store's own objects (not walked paths) and were left unchanged.

## RED list (verified failing by assertion on the pre-change fork, fixtures asserted real before walker assertions)

Task 1 (11 RED): `object_store::store_file_refuses_a_link`, `snapshot::walk_does_not_read_through_file_symlink_{baseline,current,atomic_temp}`, `junction_inside_root_not_traversed_{baseline,current}`, `junction_as_tracked_root_is_skipped_{baseline,current,atomic_temp}`, `manifest_records_link_entry`, `merkle_root_ignores_links`.
Task 3 (3 RED): `restore_unlinks_session_created_link`, `compute_link_diff_reports_link_removed_by_session`, `compute_link_diff_reports_link_added_by_session`.

GREEN-from-the-start (honest accounting): `link::tests::reparse_attribute_without_symlink_tag_is_a_link`, `read_link_entry_records_target_or_marker`, `open_regular_nofollow_*` (new helper, no prior behaviour), `old_manifest_without_links_deserializes` (serde default), `restore_does_not_follow_link_when_unlinking` (pre-existing `validate_restore_target` already refused a symlinked parent; kept as a guard), `restore_never_unlinks_a_tracked_root_that_became_a_link` (guard for the new unlink loop). The `junction_inside_root_not_traversed_*` tests were RED only via their `manifest.links` / link-recorded assertions: on this host walkdir already did not descend a junction (matches the plan's finding), so the "no outside file in manifest.files" half is not a RED signal. The perturbation proof (one revert per walk site) is plan 15's job; I did not run it.

## Verification

- `cargo test -p nono-sandbox --lib undo::` : 85 passed, 0 failed (Windows host).
- `cargo fmt --all -- --check` clean; `cargo clippy -p nono-sandbox --all-targets -- -D warnings -D clippy::unwrap_used` clean (Windows).
- Cross-target (cfg(unix) code in link.rs, fixtures): `cross clippy --workspace --target x86_64-unknown-linux-gnu --keep-going -- -D warnings -D clippy::unwrap_used` exit 0; `cargo-zigbuild clippy --workspace --target x86_64-apple-darwin -- ...` (SDKROOT unset) exit 0; additionally `cross clippy -p nono-sandbox --all-targets --target x86_64-unknown-linux-gnu` exit 0 so the Unix test fixtures compile and lint. These are compile/lint gates only: the Unix `O_NOFOLLOW`/ELOOP path and Unix link tests were NOT executed in this plan.
- Workspace-wide `cargo test` and the CLI test suite were not run (only the undo module); no other crate constructs `SnapshotManifest`.

## Deviations from Plan

- Added a stub `compute_link_diff` and the `LinkDiff` type in the Task 3 RED commit so the RED tests fail by assertion rather than by compile error.
- Added extra tests beyond the listed names (`compute_link_diff_reports_link_added_by_session`, `restore_never_unlinks_a_tracked_root_that_became_a_link`, `open_regular_nofollow_does_not_open_dir_link_as_file`).
- [Rule 2] Restore skips unlinking a tracked root that became a link (otherwise `validate_restore_target` returns Ok for `tracked == path` and the user's root would be removed).

## Accepted residuals / not proven

- Leaf-only no-follow: an intermediate directory swapped for a link between walk and open is not covered by `open_regular_nofollow` (documented in the helper; T-123-02-07 accepted). `clone_or_copy` takes paths, so a link swapped in between the guard and the copy is only caught by the post-copy hash comparison.
- Non-symlink reparse tags (cloud placeholder, dedup) are covered only by the pure `is_reparse_attributes` unit test; no live placeholder could be created on this host.
- Self-check below is a file/commit existence check, not security evidence.

## Known Stubs

None.

## Threat Flags

None beyond the plan's threat model.

## Self-Check: PASSED

link.rs present; commits 6ab9c587, a5ec41c0, 93b26f47, 74a69ac8 present in git log; STATE.md/ROADMAP.md untouched.
