---
phase: 124-unix-tier-security-parity
plan: 07
subsystem: verification-perturbation
tags: [perturbation, mutation-evidence, seccomp, seatbelt, dynamic-tokens, UNIXP-01, UNIXP-02, UNIXP-03]
requires: ["124-01", "124-02", "124-03", "124-04", "124-05", "124-06"]
provides:
  - 124-PERTURBATION-EVIDENCE.md (protocol, UNIXP-01/02/03 host tables, UNIXP-03 container tables, residuals)
  - 5 suite-gap tests in 4 separate commits
affects: [124-08 (HUMAN-UAT list: macOS-only rows are compile-only here)]
tech-stack:
  added: []
  patterns: ["one scratch sed edit per row, git checkout restore, clean-tree preflight asserted by the runner", "gap test committed separately then the mutation re-applied and shown red"]
key-files:
  created:
    - .planning/phases/124-unix-tier-security-parity/124-PERTURBATION-EVIDENCE.md
  modified:
    - crates/nono-cli/src/dynamic_tokens.rs
    - crates/nono-cli/src/policy.rs
    - crates/nono/src/sandbox/seatbelt_rules.rs
key-decisions:
  - "Survivors are closed with a gap test and a re-run, or justified as equivalent mutants, never tweaked until they die"
  - "Plan-prescribed targets that stayed green under the plan's own mutation are recorded as such (rows 25, 26, 33), not rewritten"
requirements-completed: [UNIXP-01, UNIXP-02, UNIXP-03]
duration: ~11h wall (about 8h of it cold and warm cross rebuilds)
completed: 2026-10-18
---

# Phase 124 Plan 07: Perturbation Evidence Summary

Every new Phase 124 test that this plan listed now has a recorded mutation that turned it red on an assertion, or an honest SURVIVED / equivalent / compile-only label. Four coverage gaps were found and closed with five new tests; no product code changed.

## Counts

- Table rows in `124-PERTURBATION-EVIDENCE.md`: about 75 (UNIXP-01 host 14, UNIXP-02 host 18 plus the 17a re-run, UNIXP-03 host 12, UNIXP-03 container 13 lib and 15 bin), plus the gap, protocol and residual tables.
- Host rows (Windows): `cargo test -p nono-sandbox --lib` and `-p nono-sandbox-cli --bin nono`. Container rows: `cross test ... --target x86_64-unknown-linux-gnu` (lib 11 tests, bin 80/81 tests). Every selector ran N >= 1.
- Every row compiled, was run, then restored with `git checkout -- <file>`; the runner refused to start a row on a dirty tree, and `git diff --quiet -- crates/` was true after every row and at the end.

## Survivors and gaps

| Row | Outcome |
|---|---|
| 3a | `is_deny_leaf` `is_file` variant survived on Windows (differs only for sockets); killed on the container by `emit_macos_deny_unix_socket_leaf_uses_path_network_rule` (row 3a-cross) |
| 17a | GAP: removing the blanket `GIT_` prefix scrub left every test green. Closed by `git_spawn_scrubs_unlisted_git_variables` (49ab9876), then shown red |
| 17b | EQUIVALENT: the explicit `SCRUBBED_GIT_VARS` list is fully covered by the prefix loop; 17c (both removed) is red |
| 18 / 18c | EQUIVALENT: relative PATH entries are rejected by three independent layers; the old relative test used directories with no `git` so it could not see any of them. Closed by `git_spawn_refuses_relative_entry_that_reaches_a_git_binary` (70fccb97); row 18d (all three layers removed) is red |
| 20d | GAP (lib and CLI): a string `starts_with` in the keychain directory-cover branch survived. Closed by two string-prefix-directory tests (b0db06e0), shown red |
| 35 | GAP: `symlink_origin_hop_is_writable` only covered a link outside the root pointing in. Closed by `symlink_inside_writable_root_pointing_outside_is_writable` (8cdc9b7a, unix-only), shown red on the container |

## Deviations from the plan's prescribed targets (recorded, not hidden)

- Rows 25 and 26 (x32 bit, native audit arch): the plan expected `arch_guard_x32_bit_gets_mismatch_action` / `arch_guard_native_syscalls_unchanged` red. Only `arch_guard_aarch64_constants_are_pinned` went red, because the other tests read the same constants as the builders. The pin test is the sole oracle.
- Row 33: the plan expected `dynamic_token_snapshot_independent_of_list_order` red; the variant that was run (only the first token list consulted) killed `dynamic_token_toplevel_parent_in_write_list_hides_config_origin` instead and left the expected test green. The prescribed empty-`HookWriteScope` edit was not run.
- Row 22: the plan said four CLI call sites; `capability_ext.rs` has six, and the test requires >= 6.
- Row 6b (a bin-side run of the lib classifier mutation) is meaningless because the classifier is `pub(crate)` to the lib; it is noted in the evidence and not counted.
- Row 35 as first run (canonicalize-first) did not turn the symlink test red; that is the gap above. The lexical variant (35b) does.

## Open residuals

- The capability_ext-level tests `dynamic_token_snapshot_independent_of_list_order`, `dynamic_token_hooks_path_dropped_when_origin_writable` and `dynamic_token_hooks_path_kept_when_origin_not_writable` have no container mutation that kills them; the same properties are killed at the unit level by host rows 11 to 14b.
- Row 26b's signature-change variant was not run (the stray-`SYS_seccomp` variant was).
- macOS-only tests (generate_profile text tests, the two `socket_access_run` integration tests, `test_apply_deny_overrides_reopens_explicit_unix_socket`, `cli_file_grant_sites_register_atomic_write_rule`, keychain and migrated escaper tests) are compile-only here and are NOT proven. They belong in 124-HUMAN-UAT.md (plan 08).
- The three fork-based seccomp tests that self-skip were not used as targets.

## Verification

- Final restored-tree runs: host `dynamic_tokens::tests::` 58/0, `policy::tests::` 140/0, lib `sandbox::seatbelt_rules::` 14/0; container lib `arch_guard` 5, `seccomp_syscall_only` 1, `tcp_only_baseline` 4, `static_network_baseline` 1; container bin `proxy_only` 8, `proxy_port_lists` 2, `proxy_fallback` 4, `dynamic_token` 67, `symlink` 25, `emit_macos_deny_unix_socket_leaf` 1, `deny_leaf_rule_mirrors` 1; all passed, 0 failed.
- `cargo fmt --all -- --check` clean before each gap-test commit. Cross clippy was not re-run: the only code changes are test-module additions (one `cfg(unix)`), compiled and run by the container test builds.
- STATE.md and ROADMAP.md were not touched; no gsd-sdk state writer was run. Nothing pushed; `.planning/NONO_AGENT_RUNTIME_CHARTER_v0.1.md` left untracked. No background builds remain.

## Commits

| Commit | Description |
|---|---|
| 49ab9876 | test: GIT_ prefix scrub gap (row 17a) |
| 70fccb97 | test: relative PATH entry reaching git gap (row 18) |
| b0db06e0 | test: keychain string-prefix directory gap (row 20d) |
| f408dfae | docs: host perturbation evidence (Task 1) |
| 8cdc9b7a | test: symlink inside writable root pointing outside gap (row 35) |
| f43dbdd9 | docs: container perturbation evidence (Task 2) |

## Deviations from Plan

Beyond the target deviations above: [Rule 2 - test coverage] five gap tests were added within the plan's stated gap-closure allowance (test modules only). No auth gates. No stubs.

## Self-Check: PASSED

Evidence file and all six commits verified present; `git diff --quiet -- crates/` true; `git status --short` shows only the untracked charter file.
