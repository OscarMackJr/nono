---
phase: 123-pack-profile-snapshot-and-audit-integrity
fixed_at: 2026-10-17T00:00:00Z
review_path: .planning/phases/123-pack-profile-snapshot-and-audit-integrity/123-REVIEW.md
iteration: 1
findings_in_scope: 8
fixed: 8
skipped: 0
status: all_fixed
---

# Phase 123: Code Review Fix Report

**Fixed at:** 2026-10-17
**Source review:** .planning/phases/123-pack-profile-snapshot-and-audit-integrity/123-REVIEW.md
**Iteration:** 1

**Summary:**
- Findings in scope: 8 (CR-01, WR-01 to WR-07; fix_scope `critical_warning`)
- Fixed: 8 (WR-04 in a second pass, after the operator chose "pin a hash, fail closed")
- Skipped: 0

**How each fix was verified:**
- **Regression test and perturbation.** Each fix has a regression test. I reverted the fix's logic, confirmed the test failed on an assertion (not a compile error or setup panic), then restored the fix.
- **Per-commit gates.** Before every commit: `cargo fmt --all --check` and `cargo clippy --workspace -- -D warnings -D clippy::unwrap_used`, both clean on the Windows host.
- **Cross-target clippy.** apple-darwin (`cargo-zigbuild clippy --workspace`, plus `-p nono-sandbox --all-targets`, SDKROOT unset) is clean on the final tree. The linux-gnu (`cross clippy`) result is in the "Cross-target verification" section at the end. Both gates ran once against the final tree, not once per commit.
- **Full suites.** The full `nono-sandbox --lib` suite passes (941 tests). The full `nono-sandbox-cli --bin nono` suite, run after WR-06, had 1947 passing and 11 failing, and no failure comes from these fixes:
  - 8 are documented baseline failures: `audit_session::...legacy_audit_root_is_empty`, the 6 `config::tests::*` tests, and `profile_cmd::...same_short_name`.
  - 2 are broker tests that need a release `nono-shell-broker.exe`, which this worktree's redirected target dir lacks.
  - 1 is `labels_guard::...foreign_label...`, which needs `SeRestorePrivilege`; the host is non-elevated.

## Fixed Issues

### CR-01: Rollback deletes a file that the session replaced with a link (data loss)

**Files modified:** `crates/nono/src/undo/snapshot.rs`
**Commit:** 96d9dc0f
**Status:** fixed: requires human verification (logic/ordering change)
**Applied fix:** Moved the "unlink session-created links" step in `restore_to` ahead of the file-restore loop, with a `symlink_metadata` + `is_link_or_reparse` re-check immediately before removal. Regression test `restore_recreates_a_tracked_file_the_session_replaced_with_a_link` (file symlink + directory junction). Perturbation: with the old ordering the test fails on the `is missing after restore` assertion.

### WR-01: On Windows, the removal grammar lets `nono remove ns/name.` delete a different pack

**Files modified:** `crates/nono-cli/src/package.rs`
**Commit:** c5fa7a91
**Status:** fixed
**Applied fix:** `package_install_dir_for_removal` now goes through `contained_install_dir_for_removal`, which, whenever the target exists, requires the namespace and name to each match a directory entry byte-for-byte (`read_dir`, fail closed on listing errors). This covers trailing dot/space, 8.3 short names and case-folded aliases, not only the trailing-dot case the review named. Tests `removal_dir_requires_exact_on_disk_name` and `removal_dir_refuses_win32_trailing_dot_or_space_alias` (Windows). Perturbation: dropping the exact-entry check fails both on their alias assertions.

### WR-02: The finalize wrapper reports every rollback or snapshot failure as "audit finalization failed, session unrecorded"

**Files modified:** `crates/nono-cli/src/rollback_runtime.rs`, `crates/nono-cli/src/supervised_runtime.rs`, `crates/nono-cli/src/output.rs`, `docs/cli/features/audit.mdx`
**Commit:** 083f5810
**Status:** fixed: requires human verification (control-flow change in finalization)
**Applied fix:** `finalize_supervised_exit` now returns staged failures (`FinalizeStage::{Audit, RollbackSnapshot, RollbackMetadata}`), and each one prints its own label. A failed final rollback snapshot no longer returns early: the audit-only path still writes `session.json`, with `rollback_status: FailedWarningOnly`. The exit-code rule is unchanged (child 0 maps to 74 for every stage). I kept 74 for rollback failures because that is the more restrictive choice; the review would have mapped only audit failures to 74. The docs now describe 74 as "ran, but not fully finalized". The run of literal spaces in this line (IN-01 at this site) is gone. Tests: `rollback_snapshot_failure_is_not_reported_as_audit_failure` and `rollback_snapshot_failure_still_writes_audit_session_record`. Perturbation: restoring the old early-return-as-Audit behavior fails both tests on their label and session.json assertions.

### WR-03: The session continues after a strict-append failure, but a partially written ledger line corrupts every later record

**Files modified:** `crates/nono/src/audit.rs`
**Commit:** 8f0d3e40
**Status:** fixed
**Applied fix:** Took the review's first option: `AuditRecorder` now has a `write_failure` latch, set by the first failed write and never cleared, and every later `append_event` returns `Err`. The production `strict_append` closure propagates that error, so every later approved request is denied for the rest of the session, and `record_session_ended` fails so finalization reports the session as unrecorded (exit 74). The record and its newline are now written from one buffer. I did not add truncation via `set_len`: on Windows, Rust's `append(true)` handle lacks `FILE_WRITE_DATA`, so the truncate would silently fail there. A partial tail line is still rejected by `audit verify` (fail closed). Tests: `append_failure_latches_and_refuses_later_appends` and `appended_records_are_newline_terminated`. Perturbation: disabling the latch fails the first test on its `must be refused, got: Ok(())` assertion.

### WR-04: `$WORKDIR`-anchored hook scripts sit in an agent-writable directory and run unsandboxed

**Files modified:** `crates/nono-cli/src/hook_integrity.rs` (new), `crates/nono-cli/src/hook_runtime.rs`, `crates/nono-cli/src/hook_runtime_windows.rs`, `crates/nono-cli/src/execution_runtime.rs`, `crates/nono-cli/src/sandbox_prepare.rs`, `crates/nono-cli/src/main.rs`, `crates/nono-cli/src/profile/mod.rs`, `crates/nono-cli/src/policy.rs`, `crates/nono-cli/src/profile_runtime.rs`, `crates/nono-cli/data/nono-profile.schema.json`, `docs/cli/features/profiles-groups.mdx`
**Commit:** dd610fa1
**Status:** fixed: requires human verification (new fail-closed policy; breaks unpinned `$WORKDIR` hooks)
**Applied fix:** The operator chose "pin a hash, fail closed".
1. **New field.** `SessionHook` gains an optional `sha256`: the script digest as 64 lowercase hex characters. It is also in the profile schema (`pattern ^[0-9a-f]{64}$`).
2. **Pin required in writable locations.** `HookWriteScope` is built from the canonical session workdir plus every `Write`/`ReadWrite` grant (`resolved` and `original`, canonicalized). If a hook's script resolves under one of these roots, it must be pinned. The check runs at three points, and each fails closed with an error that names `session_hooks.<kind>` and gives the pin recipe:
   - profile preparation (`finalize_prepared_sandbox`);
   - launch (`execute_sandboxed`, before the sandbox is applied);
   - again before each execution.

   How containment is decided:
   - Paths are compared component by component on canonical paths, using `Path::starts_with` on Unix. On Windows the comparison is case-insensitive and treats `\\?\C:` and `C:` as the same prefix.
   - Every directory entry on the resolution path is checked, following each symlink hop, so a symlink inside a writable directory cannot redirect an unpinned hook.
   - If the location cannot be resolved, it is treated as writable.
3. **Run only the verified bytes.** Before every before-hook and after-hook run, a pinned script is read once (64 MiB cap) and hashed. Those bytes are then written with `create_new` (0700 on Unix) to `~/.nono/sessions/<id>/hook-<kind>-<random><ext>`, and that copy is what runs.
   - That directory is itself checked against the write scope.
   - The copy keeps the original extension, so Windows interpreter dispatch is unchanged. The working directory is also unchanged.
   - The copy is deleted on drop.
   - On a mismatch, the hook does not run. A `tracing::error!` and the returned error both carry the expected and actual digests.
   - Because `$0` is now the copy, the configured path is exported as `NONO_HOOK_SCRIPT`.
4. **Pins enforced everywhere; packs unchanged.** A pin is enforced wherever it is present. Pack hooks keep the locked-artifact check in `verify_profile_packs`, and they are not exempt from the writable-location rule.

**Tests:**
- `hook_integrity::tests::`
  - `missing_pin_under_workdir_is_rejected`
  - `missing_pin_under_write_grant_is_rejected`
  - `wrong_digest_is_refused`
  - `correct_digest_runs_verified_copy_that_ignores_later_swap`
  - `hook_outside_writable_paths_works_without_pin`
  - `read_only_grant_does_not_require_pin`
  - `unresolvable_hook_path_is_treated_as_writable`
  - `malformed_pin_is_rejected`
  - `sha256_hex_matches_known_vector`
  - `symlink_in_writable_dir_requires_pin` (Unix)
- `hook_runtime_windows::tests::` and `hook_runtime::tests::` (the same three tests on each platform):
  - `test_wr04_pinned_workdir_before_hook_runs`
  - `test_wr04_unpinned_workdir_hook_refused_at_execution`
  - `test_wr04_wrong_digest_after_hook_refused`

The Unix tests ran green in the linux-gnu `cross test` container: 29/29 hook tests passed.

**Perturbation** (Windows host; each perturbation failed on an assertion, then the code was restored):
- P1. Missing-pin check returns `Ok`. Fails: `missing_pin_under_workdir_is_rejected`, `missing_pin_under_write_grant_is_rejected`, `test_wr04_unpinned_workdir_hook_refused_at_execution`.
- P2. Digest comparison disabled. Fails: `wrong_digest_is_refused`, `test_wr04_wrong_digest_after_hook_refused`.
- P3. Correct digest rejected. Fails: `correct_digest_runs_verified_copy_that_ignores_later_swap`, `test_wr04_pinned_workdir_before_hook_runs`.
- P4. Hash-then-reopen (the pinned hook runs the original path). Fails: `correct_digest_runs_verified_copy_that_ignores_later_swap`, on `assert_ne` "must not execute the agent-writable original path".
- P5. Every location treated as writable. Fails: `hook_outside_writable_paths_works_without_pin`, `read_only_grant_does_not_require_pin`, and both pinned-run tests.

`symlink_in_writable_dir_requires_pin` was not perturbed.

**Behavior change:** profiles that use an unpinned `$WORKDIR/...` hook, or any unpinned hook inside a write grant, now fail at preparation.

**Residual gaps:**
- Write access that the supervisor grants mid-session (runtime capability expansion) is not added to the scope.
- On Windows, Low-IL-writable locations outside the capability set (such as `LocalLow`) are not modeled.

### WR-05: The audit summary dedupes on a `request_id` the child controls, so it can hide an Approved decision

**Files modified:** `crates/nono-cli/src/audit_commands.rs`, `crates/nono-cli/src/exec_strategy_windows/supervisor.rs`
**Commit:** 33aa71af
**Status:** fixed
**Applied fix:** The dedupe now drops an event only when it is an Approved event immediately followed, for the same `request_id`, by a Denied event whose reason starts with `COMPENSATING_DENIED_REASON_PREFIX` (`"broker failed:"`). The supervisor's compensating Denied is now built from that same constant, so the two cannot drift. Replays, non-adjacent pairs and repeated Approved events are all kept. Test: `capability_decisions_replayed_request_id_is_not_collapsed`; the existing tests' Denied fixtures now carry the real compensating reason. Perturbation: restoring the last-wins body fails the new test on `replayed request collapsed`.

### WR-06: The `extends` name grammar admits `..` and backslash segments on Windows, and the allowed roots include the whole pack store

**Files modified:** `crates/nono-cli/src/profile/mod.rs`
**Commit:** b8a114ca
**Status:** fixed: requires human verification (adds pack verification to link-backed bases)
**Applied fix:** Both halves of the review's fix:
1. A registry-ref `extends` name now goes through `parse_package_ref` (strict namespace and name) plus `validate_package_component` on any `@version`.
2. A sibling or user-profile base whose canonical path lies inside the pack store now goes through `attach_pack_store_provenance`. That fails closed when the owning pack's name is invalid (D-06), sets hook provenance, and injects the pack key.

Behavior change: `nono pull` user-profile links (#1571) now always carry their pack key, so `verify_profile_packs` checks the lockfile entry and trust bundle for them. This is correct for pulled packs, but the full CLI suite does not exercise it end to end. Tests:
- `extends_registry_ref_with_backslash_traversal_is_rejected` (Windows)
- `extends_registry_ref_with_unsafe_version_is_rejected`
- `sibling_base_linked_into_pack_store_gets_pack_checks`

Perturbation: removing both checks fails all three tests. Before the fix, the backslash traversal really did resolve the `.hidden` pack's profile (`Ok("resolved")`).

### WR-07: The rewritten walker still silently drops unreadable entries, and restore deletes what the baseline missed

**Files modified:** `crates/nono/src/undo/snapshot.rs`, `crates/nono/src/undo/types.rs`
**Commit:** 037d2595
**Status:** fixed: requires human verification (new manifest field, restore semantics)
**Applied fix:** `walk_tracked` now records every path it cannot read, each with a `tracing::warn!`:
- an unreadable tracked root;
- walk errors (`err.path()`, or the whole root when the error has no path);
- entry metadata errors (the subtree is not descended);
- files that `walk_and_store` cannot store.

`SnapshotManifest` gains `unreadable: Vec<PathBuf>`. It uses `serde(default)` and is omitted when empty, so old manifests and Merkle roots are unchanged. `restore_to` refuses to delete anything at or below a recorded path (component-wise `Path::starts_with`) and reports it as a `PartialRestore` failure. `compute_restore_diff` no longer previews those deletions.

Test: `restore_never_deletes_files_the_baseline_could_not_read`. It uses `icacls /deny (RD)` on Windows and `chmod 000` on Unix, asserts the precondition, and restores access with an RAII guard. Perturbation: disabling the guard in the preview, or in restore only, fails the test on the preview assertion or on the `restore deleted a file the baseline could not read` assertion. On a Unix host that runs tests as root, the precondition assertion fails loudly rather than skipping.

## Cross-target verification

Both gates ran against the final tree, at commit `037d2595`:

- **linux-gnu:** `cross clippy --workspace --target x86_64-unknown-linux-gnu -- -D warnings -D clippy::unwrap_used` finished with exit 0 and no warnings.
- **apple-darwin:** `cargo-zigbuild clippy --workspace --target x86_64-apple-darwin -- -D warnings -D clippy::unwrap_used` finished with exit 0, SDKROOT unset. `cargo-zigbuild clippy -p nono-sandbox --all-targets --target x86_64-apple-darwin` also finished clean; it covers the `cfg(unix)` branch of the new WR-07 test helper.
- **Not covered:** the gates were not repeated for each intermediate commit, and linux-gnu ran without `--all-targets`.
- **WR-04 (commit `dd610fa1`):**
  - Windows host: `cargo fmt --all --check` and `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` are clean.
  - linux-gnu: `cross clippy --workspace --all-targets` reports only the 3 known dead-code errors in `crates/nono-cli/tests/boundary_pointer_banner.rs`. Because that build stops at those errors, I also ran two further linux-gnu checks, and both exit 0: `cross clippy -p nono-sandbox-cli --bin nono --profile test` (it covers the bin's unit-test code, including the new Unix tests) and `cross clippy --workspace`.
  - apple-darwin: `cargo-zigbuild clippy --workspace` exits 0 with SDKROOT unset.
  - Full `nono-sandbox-cli --bin nono` suite on Windows: 1961 passed, 9 failed. All 9 failures are documented baseline failures: audit_session, the 6 config::tests, labels_guard, and profile_cmd same_short_name.

---

_Fixed: 2026-10-17_
_Fixer: Claude (gsd-code-fixer)_
_Iteration: 1_
