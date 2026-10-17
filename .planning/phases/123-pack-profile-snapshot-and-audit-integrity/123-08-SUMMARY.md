---
phase: 123-pack-profile-snapshot-and-audit-integrity
plan: 08
subsystem: nono-cli profile loader (extends resolution)
tags: [security, symlink, junction, containment, INTEG-06, INTEG-03]
requires: ["123-01"]
provides:
  - "extends_target_within_roots: allowed-roots containment for every file-backed extends source"
  - "canonical own-directory sibling context (load_from_file, ResolvedBase::Sibling)"
  - "is_under_user_profile_draft_dir: draft exclusion by Path::starts_with"
affects: [crates/nono-cli/src/profile/mod.rs]
key-files:
  modified: [crates/nono-cli/src/profile/mod.rs]
key-decisions:
  - "Allowed roots = canonical user profiles dir, canonical pack store, extending profile's canonical dir (minus drafts); roots that do not exist are skipped (narrows only)"
  - "Top-level explicit --profile / user profile is canonicalized but NOT root-checked (OQ-5); only extends targets are"
  - "Dangling or redirecting links are detected with symlink_metadata and are fatal (no fall back to the next source)"
  - "is_under_user_profile_draft_dir fails closed (true) if the draft dir cannot be resolved"
requirements-completed: [INTEG-06, INTEG-03]
completed: 2026-10-17
---

# Phase 123 Plan 08: profile extends containment Summary

Every file-backed `extends` target (sibling, user profile, pack-store profile) is now canonicalized and must lie under the user profiles dir, the pack store, or the extending profile's own canonical directory, otherwise resolution fails with a `ProfileInheritance` error naming the entry, the requesting profile and the roots. Drafts are inert as bases.

## Commits

| Task | Commit | Message |
|------|--------|---------|
| 1 (RED) | cb528fcd | test(123): add red tests for profile extends containment |
| 2 (GREEN) | 785f66ab | fix(123): confine profile extends resolution to allowed roots |
| 3 (GREEN) | c4994573 | fix(123): exclude profile drafts from extends sibling context |

## RED list (D-01), from the actual run before Task 2

Failed on assertion: `extends_referent_outside_roots_is_fatal`, `extends_sibling_file_link_outside_roots_is_fatal`, `extends_error_names_entry_and_profile`, `extends_pack_store_symlink_profile_allowed`, `user_profile_extends_resolves_siblings_from_own_canonical_dir`, `draft_extends_not_used_as_sibling_context` (6 of 7). Characterization only (passed pre-change): `extends_junction_parent_in_root_resolves`. Note `extends_pack_store_symlink_profile_allowed` and the #1571 test were RED because the old code lost canonical sibling context, not because of containment. `draft_dir_prefix_sibling_is_not_under_draft_dir` was added in Task 3 (does not compile pre-change by design: the helper did not exist).

Link fixtures were real: Windows file symlinks and `mklink /J` junctions were created on this host and `assert_is_link` passed (no skip).

## Test counts

`profile::tests::` : 221 before (pre-existing) -> 229 after (+8: 7 from Task 1, 1 from Task 3), all pass. Selectors confirmed to run tests: `extends_` and `user_profile_extends_` inside the module run, `draft_` runs 3. Full `--bin nono`: 1872 passed, 10 failed, 2 ignored; the 10 are the known Windows baseline (audit_session, 6 config::tests, labels_guard, output latency, profile_cmd same_short_name).

## Verification

- `cargo fmt --all -- --check` clean; `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` clean (Windows host).
- Cross-target: `cross clippy ... --target x86_64-unknown-linux-gnu --all-targets --keep-going` and `cargo-zigbuild clippy ... --target x86_64-apple-darwin --all-targets --keep-going` (SDKROOT unset) each report only the known pre-existing 3 dead-code errors in `crates/nono-cli/tests/boundary_pointer_banner.rs`. These were run once after Task 3, not after each commit. I only compiled and linted the Unix symlink twins; I did not execute them on Linux or macOS.

## Deviations from Plan

- **[Rule 3]** Plan names `package::profiles_dir()`; the real symbol is `profile::user_profile_dir()`, used instead.
- Task 2 and Task 3 clippy cross-gate was run once at the end, not per commit.
- Top-level `load_from_file` now returns `ProfileRead` if canonicalization of the profile path fails (previously the later read failed with the same error class).

## Known limits (not proven)

- TOCTOU between canonicalize and read remains (accepted, T-123-08-05); the canonical path is the one read.
- A user-profile link into any pack store location is accepted (store is a root); I did not restrict to the specific pack's directory.
- A pack-store profile (`Global`) keeps clearing sibling context for its nested extends (unchanged behavior), so nested bases there resolve via user/store/built-in only.
- `.jsonc` user-profile entries are covered by the same path but have no dedicated test.
- Executor self-check is not security evidence; perturbation proof is plan 17.

## Known Stubs

None.

## Threat Flags

None. This only narrows existing filesystem reach.

## Self-Check: PASSED

- Commits cb528fcd, 785f66ab, c4994573 present; `grep "sibling_path.is_file()"` empty; "outside allowed roots" present.
- STATE.md and ROADMAP.md untouched; the untracked charter file was not committed.
