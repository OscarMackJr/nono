---
phase: 123-pack-profile-snapshot-and-audit-integrity
plan: 01
subsystem: nono-cli package store (pack install/remove/update/resolve)
tags: [security, path-traversal, windows, containment, INTEG-01]
requires: []
provides:
  - "strict pack-name grammar (D-04) shared by every platform"
  - "contained_install_dir choke point (D-05): structural two-Normal proof + canonical Path::starts_with"
  - "lenient removal variants (D-06): package_install_dir_for_removal, parse_package_ref_for_removal, profile_link_path_for_removal"
  - "find_pack_store_profile now returns Result<Option<..>> (plan 08 depends on this signature)"
  - "crate::test_links cfg(test) helpers: make_dir_link, make_file_link, assert_is_link, with_pack_env, capture_logs, write_test_pack (plans 05 and 09 reuse)"
affects: [package.rs, package_cmd.rs, profile/mod.rs, profile_cmd.rs, command_runtime.rs, profile_runtime.rs, policy.rs]
tech-stack:
  added: []
  patterns: ["plan by caller CLASS: one choke point, one test per caller class", "fixtures that panic instead of skip and assert the link is real"]
key-files:
  created: [crates/nono-cli/src/test_links.rs]
  modified:
    - crates/nono-cli/src/package.rs
    - crates/nono-cli/src/package_cmd.rs
    - crates/nono-cli/src/profile/mod.rs
    - crates/nono-cli/src/profile_cmd.rs
    - crates/nono-cli/src/command_runtime.rs
    - crates/nono-cli/src/profile_runtime.rs
    - crates/nono-cli/src/policy.rs
    - crates/nono-cli/src/main.rs
key-decisions:
  - "D-06 scoped failure: an invalid-named installed pack errors only when it would supply the requested profile (explicit ns/pack ref, or manifest install_as match); otherwise the scan skips it with a debug trace, and list_pack_store_profiles warns (tracing + stderr) without failing"
  - "Removal always uses the structural-only grammar + the same containment proof; strict parse is tried first and a warn names the pack and the violated rule when the fallback is used"
  - "pack_update_hint.rs needed no code change: it reaches invalid packs through list_pack_store_profiles (now warns, never aborts) and load_profile_extends (now warns and returns None on a pack-store Err)"
requirements-completed: [INTEG-01]
duration: ~3h
completed: 2026-10-17
---

# Phase 123 Plan 01: Pack name grammar and install-dir containment (INTEG-01) Summary

`nono pull ../..` and every traversal form is rejected, and every install, remove, update, staging and profile-resolve path now reaches the filesystem through one containment choke point (`contained_install_dir`), including when the store root is itself a junction or symlink.

## Commits

| Task | Commit | Message |
|------|--------|---------|
| 1 (RED) | 0588e3af | test(123): add red tests for pack name grammar and install dir containment |
| 2 (GREEN) | 056be8f9 | fix(123): reject traversal and windows-unsafe pack names and prove install dir containment |
| 3 (RED) | 1bc5bcec | test(123): add red tests for pack path caller classes |
| 3 (GREEN) | 747e1490 | fix(123): route all pack path callers through the containment choke point |

## What was built

- **Grammar (D-04)** in `package.rs::validate_package_component`: rejects empty, `.`/`..`, leading `.`, trailing `.` or space, separators, drive-qualified/absolute forms, Windows reserved device names by stem (`nul.txt` rejected, `console`/`com10`/`nullable` accepted), and the store-reserved `lockfile.json`; charset unchanged. Identical on every platform.
- **Choke point (D-05)** `contained_install_dir`: `strip_prefix(store)` remainder must be exactly two `Component::Normal`, then `nono::try_canonicalize(dir).starts_with(try_canonicalize(store))` (component comparison). `package_install_dir` (strict grammar + proof), `package_groups_path` (inherits), `package_install_dir_for_removal` (structural grammar + same proof).
- **Callers routed**: `run_update` (lockfile key now parsed by `parse_package_ref`, must round-trip to the same key, fails closed naming key and rule before any network call); `run_outdated` (same parse, unsafe key warned and skipped, no registry call); `.staging` join extracted to `staging_dir_for` (strict namespace + structural proof); `run_remove` (all fatal resolution first, teardown after; strict parse falling back to removal parse with a warn; profile link via `profile_link_path_for_removal`, never fatal); `remove_external_artifacts` refuses relative or `..` `installed_path` with a warn; `profile_link_path` (install, `install_as`) now requires `is_valid_profile_name`; `command_runtime` raw split extracted to `packs_all_installed` (Err instead of the old silent `unwrap_or(false)`); `profile_runtime::verify_profile_packs` and `policy::load_package_groups` wrap the choke-point error naming the pack ref.
- **Pack-store resolution (class member found by symbol)**: `find_pack_store_profile` -> `Result<Option<(PathBuf, String)>>`; shared `enumerate_store_packs` (skips `.staging`/`lockfile.json`, classifies valid / invalid-but-structurally-safe / unsafe) and `read_pack_manifest`. All callers updated by symbol: `profile/mod.rs` `load_profile_extends` (metadata preview: warn, treat as unresolved), `load_profile_with_context` (`?`), `load_base_profile_raw` (`?`), `profile_cmd.rs` reserved-name check (`?`, fail closed); `list_pack_store_profiles` and `pack_update_hint.rs` (no code change, see decisions). Invalid-named pack with a missing/unreadable/corrupt manifest logs a warn naming the pack and the read error; an explicit `ns/pack` ref to it still errors.

## RED lists (D-01)

Run against the tree before the corresponding fix, recorded from actual runs.

**Task 1 (against the old charset-only grammar), failed on assertion:** `package::tests::rejects_traversal_and_windows_unsafe_components`, `install_dir_containment_is_structural`, `install_dir_inside_linked_store_root` (the escaping-namespace-link half; the valid linked-store half already passed), `profile_link_path_rejects_traversal_name`, `profile_link_path_for_removal_is_lenient`.

**Task 3 (against the Task 2 tree plus compile stubs), 15 failed:** `package_cmd::tests::{update_rejects_traversal_lockfile_key, staging_dir_rejects_unsafe_namespace, remove_invalid_named_pack_still_works, remove_valid_pack_with_underscore_and_dot_works, remove_external_artifact_rejects_parent_dir_path}`, `profile::tests::{find_pack_store_profile_rejects_traversal_ref, invalid_pack_with_corrupt_manifest_warns_and_explicit_ref_errors, list_pack_store_profiles_warns_naming_invalid_pack_without_failing, requesting_invalid_pack_profile_errors_naming_pack_and_rule, scan_branch_skips_unrelated_invalid_pack_with_debug_trace}`, `profile_cmd::tests::reserved_name_check_propagates_pack_store_error`, `pack_update_hint::tests::invalid_named_pack_logs_warn_and_returns_no_hint`, `policy::tests::pack_groups_load_rejects_invalid_lockfile_key`, `profile_runtime::tests::verify_profile_packs_rejects_traversal_pack_ref_naming_pack_and_rule`, `command_runtime::pack_path_tests::traversal_pack_ref_is_an_error_not_a_silent_false`. All 15 now pass.

**Honest caveat on D-01:** these tests passed before their fix and are regression guards, not RED proofs: `remove_failure_before_teardown_leaves_install_untouched` (the old code already read the lockfile first), `builtin_profile_resolves_with_unrelated_invalid_pack_present`, `find_pack_store_profile_finds_valid_pack_by_install_as`, `other_valid_pack_profile_resolves_with_unrelated_invalid_pack_present`, `load_invalid_named_pack_fails_closed` (already failed closed via `resolve_store_pack_session_hooks` -> strict `parse_package_ref` once Task 2 landed), `command_runtime::pack_path_tests::missing_valid_pack_is_false_and_present_pack_is_true`. Also, `remove_invalid_named_pack_still_works` is RED only relative to the Task 2 tree (on the true pre-change fork `.hidden` was a valid name). The perturbation proof is plan 15's job; I did not run one.

## Verification

- `cargo test -p nono-sandbox-cli --bin nono` on the targeted selectors: 40 passed, 0 failed (each selector confirmed to run >= 1 test; `package::tests::` runs 13).
- Full `--bin nono` sweep: 1843 passed, 10 failed, 2 ignored. The 10 failures are in files I did not touch and are Windows-host baseline: `audit_session::...legacy_audit_root_is_empty`, six `config::tests::*` HOME/USERPROFILE/LOCALAPPDATA tests, `exec_strategy::labels_guard::...foreign_label_is_exempt`, `output::tests::attestation_downgrade_banner_...latency`, and `profile_cmd::tests::test_init_allowed_when_pack_has_same_short_name`. I did not re-run them at the phase-base commit; I judged the last one pre-existing from its failure text (it sets only `XDG_CONFIG_HOME` on Windows and collides with an existing `my-agent.json` in the real `%APPDATA%\nono\profiles`, which does not touch the code I changed). That is a judgment from reading the failure, not a base-commit comparison.
- `cargo fmt --all -- --check`: clean.
- `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` (Windows host): clean.
- Cross-target (the new tests contain `cfg(windows)` / `cfg(not(windows))` twins; Docker engine was running, 29.7.2):
  - `cross clippy --workspace --target x86_64-unknown-linux-gnu -- -D warnings -D clippy::unwrap_used`: exit 0.
  - `cross clippy --workspace --all-targets --keep-going --target x86_64-unknown-linux-gnu ...` and `cargo-zigbuild clippy --workspace --all-targets --keep-going --target x86_64-apple-darwin ...` (SDKROOT unset): the only error on both is pre-existing and not mine, `crates/nono-cli/tests/boundary_pointer_banner.rs` (last touched by 09368027, `test(119-04)`): three `never used` dead-code errors (`nono_bin`, `combined_output`, `POINTER_TEXT`). Without `--keep-going` that error aborts the other jobs, so `--keep-going` was used to get my cfg(test) code compiled and linted on the Unix targets; no other diagnostic appeared. The canonical non-`--all-targets` apple-darwin form was not run separately. I have not executed any of the Unix twin tests (symlink path) on Linux or macOS, only compiled and linted them.

## Deviations from Plan

- **[Rule 3] Test helpers placed in `test_links.rs`** (`with_pack_env`, `capture_logs`, `write_test_pack`), beyond the planned `make_dir_link`/`make_file_link`/`assert_is_link`, because six modules needed the same env-lock, log-capture and pack-fixture code. `main.rs` change is the one-line `mod test_links;`.
- **`pack_update_hint.rs` not modified** although listed in the plan's files: the required behavior (warn, no hint, no abort) falls out of `list_pack_store_profiles` and `load_profile_extends`, and the test passes against it.
- **`run_outdated` fix added** (a second `PackageRef` struct literal built from a lockfile key, same class as `run_update`); it warns and skips rather than aborting, because it is a read-only status report. This differs from `run_update`, which fails closed.
- **Strict `profile_link_path` rejected valid packs on removal** (`a_b.c`): the exact trap the plan predicted; handled by the separate lenient `profile_link_path_for_removal` plus `link_points_into_package_store` (extracted from `is_profile_symlink_into_package_store`).
- Known behavior change: install-time `install_as` containing `_` or `.` is now rejected by `profile_link_path` (profile names are `[A-Za-z0-9-]` everywhere else). That install site is `#[cfg(unix)]`; not exercised on this host.

## Known limits (what was not proven)

- The containment proof uses `try_canonicalize` on a path whose leaf may not exist yet (install), so a not-yet-created leaf is validated through its deepest existing ancestor; TOCTOU between check and use remains, as with every path check in this codebase.
- A pack directory that is itself a link pointing outside the store fails closed on removal too (cannot be removed through `nono remove`); I judged that acceptable and did not add a link-unlink special case.
- A full lockfile with a single bad key aborts `run_update` for all packs (fail closed) rather than updating the rest.
- Executor self-check is not security evidence; independent review/perturbation is plan 15.

## Known Stubs

None.

## Threat Flags

None. No new endpoint, auth path or schema; this plan only narrows existing filesystem reach.

## Self-Check: PASSED

- test_links.rs, 123-01-SUMMARY.md present; commits 0588e3af, 056be8f9, 1bc5bcec, 747e1490 present in `git log`.
- STATE.md and ROADMAP.md untouched; `.planning/NONO_AGENT_RUNTIME_CHARTER_v0.1.md` left untracked.
