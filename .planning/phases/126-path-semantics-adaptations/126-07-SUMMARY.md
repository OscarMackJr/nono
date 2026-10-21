---
phase: 126-path-semantics-adaptations
plan: 07
subsystem: windows-exec-env
tags: [windows, env, pwd, cwd, wpath-02]
requires: [126-05, 126-06]
provides:
  - child_env::finalize_child_cwd_env (std-only, shareable with plan 08 daemon)
  - build_child_env_from (injectable inherited-env seam, vars_os)
affects: [exec_strategy_windows/launch.rs, sandbox_prepare.rs, package_cmd.rs, main.rs]
key-files:
  created: [crates/nono-cli/src/child_env.rs]
  modified:
    - crates/nono-cli/src/main.rs
    - crates/nono-cli/src/exec_strategy_windows/launch.rs
    - crates/nono-cli/src/sandbox_prepare.rs
    - crates/nono-cli/src/package_cmd.rs
decisions:
  - "child_env mod is cfg(windows)-gated in main.rs to avoid dead_code on Unix; plan 08 must #[path]-include it in nono-agentd."
  - "D-16 disposition: ALREADY SAFE (measured); no production change to copy_path."
metrics:
  tasks: 3
  completed: 2026-10-21
---

# Phase 126 Plan 07: Child PWD/cwd env, PWD-immune CWD grant, copy_path ACE guard

One finalizer now governs `PWD` and hidden `=X:` vars for the direct, supervised and broker child env; `PWD` can no longer steer the CWD grant on Windows; non-Unicode env no longer panics.

## Commits
- 909b75ff feat(126-07): finalize child pwd and drive cwd env, drop non-unicode env fail-closed
- 8fcf8afc fix(126-07): ignore pwd when selecting the cwd grant on windows
- 5a4224e8 test(126-07): guard copy_path against carrying explicit source aces

## Task 1 (D-15, F-3)
`finalize_child_cwd_env` rewrites PWD only when present (case-insensitive), strips every `=X:`, sets only the workdir drive `=X:` (upper-cased; none for UNC; `\\?\` disk prefix stripped), idempotent. `build_child_env` now delegates to `build_child_env_from(vars_os, config)`; non-Unicode key or value pairs are dropped (debug log, no panic). Broker arms clone the finalized pairs. 7 `child_env::` tests + 3 `build_child_env_*` tests; existing `test_windows_deny_*` pass unmodified.

Perturbations (each turned the matching tests RED, then restored byte-identical from backup):
- disable `=X:` strip: 5 failures (incl. launch-level test)
- disable PWD rewrite: 5 failures
- keep non-Unicode value lossily (stand-in for reverting to vars(), since the seam bypasses the process env): `build_child_env_drops_non_unicode_pairs_without_panic` RED
The pre-change fork had no finalizer (equivalent to both of the first two perturbations at once).

## Task 2 (F-4)
`resolved_workdir` skips the `PWD` preference on Windows and falls to `current_dir()`; Unix unchanged. Test `resolved_workdir_ignores_lying_pwd_on_windows` (existing-dir PWD and `/c/x`; EnvVarGuard + lock_env) plus a `cfg(unix)` honour-PWD test. Perturbation (restore PWD preference) -> RED. Cross clippy (linux-gnu via cross, apple-darwin via cargo-zigbuild, workspace) both exit 0.

## Task 3 (D-16)
Disposition: **ALREADY SAFE**. Measured on host: source given `BUILTIN\Guests:(R)` via icacls; destination ACL listed only inherited entries (CodexSandboxUsers, SYSTEM, Administrators, OMack, ...) and no Guests entry. Read-only and hidden attributes survive; overwriting a read-only destination currently fails and keeps old content (pinned by test). 3 `copy_path` tests. Perturbation (grant Guests on dest after copy) turned the ACE test RED. No production change.

## Deviations from Plan
None of substance. Notes:
- `mod child_env;` is `#[cfg(target_os = "windows")]` (only consumer is Windows launch.rs).
- `cross clippy --all-targets` for the bin hits a pre-existing, unrelated dead-code error in `tests/boundary_pointer_banner.rs` (untouched by this plan); the required workspace gate (without --all-targets) is green on both cross targets.

## Verification
- `cargo fmt --all --check` clean; `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` clean on Windows; `-p nono-sandbox-cli --bin nono-agentd` clean.
- `--bin nono`: 2206 passed, 9 failed = the known baseline set (audit_session, config::tests x5, labels_guard, profile_cmd short_name). No new failures.

## For plan 08 / plan 10
- Daemon should include/mirror `child_env.rs` and call `finalize_child_cwd_env` on its env pairs.
- Plan 10 ledger: #1564 ADAPTED; #1807 (D-16) ALREADY SAFE with guard test.

## Known Stubs
None.

## Self-Check: PASSED
Files and commits 909b75ff, 8fcf8afc, 5a4224e8 verified present.
