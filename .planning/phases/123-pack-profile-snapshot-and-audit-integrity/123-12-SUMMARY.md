---
phase: 123-pack-profile-snapshot-and-audit-integrity
plan: 12
subsystem: hooks
tags: [hooks, windows, path-expansion, integ-06]
requires: ["123-11"]
provides: ["expand_hook_script_path", "expand_hook_script_with_home"]
affects: [crates/nono-cli/src/profile/mod.rs, crates/nono-cli/src/hook_runtime.rs, crates/nono-cli/src/hook_runtime_windows.rs]
key-files:
  modified:
    - crates/nono-cli/src/profile/mod.rs
    - crates/nono-cli/src/hook_runtime.rs
    - crates/nono-cli/src/hook_runtime_windows.rs
requirements-completed: [INTEG-06]
completed: 2026-10-17
---

# Phase 123 Plan 12: Portable hook script variables Summary

Session-hook script paths accept a leading `$WORKDIR` or `$HOME` on every platform, expanded before validation at all four hook call sites; Windows `$HOME` comes from the known folder, not HOME/USERPROFILE.

## Commits
- e7ff0fdf test(123): red tests (stub passes script through)
- 3aa5dde5 feat(123): portable workdir and home variables for session hook scripts

## What changed
- `profile/mod.rs`: `expand_hook_script_with_home` (pure, leading-component, separator/end boundary so `$HOMEevil` is literal; `$HOME` with no home is fatal naming the script), `hook_home_dir` (Windows: `dirs::home_dir()`, `config::nono_home_dir()` only under `cfg(test)`; Unix: unchanged `validated_home()`), `expand_hook_script_path`. `expand_vars` untouched.
- Both runtimes: `execute_before_hook` / `execute_after_hook` expand then validate.
- Tests: 5 in `profile::...::hook_script_expansion` (token boundary, `%VAR%` literal, env-injected home, unresolvable home, expansion) and 2 in `hook_runtime_windows::tests` (source-scan class test, `%USERPROFILE%` fails closed naming script).

## Required records
1. `grep -rn NONO_TEST_HOME crates/nono-cli/tests`: only `auto_pull_e2e_linux.rs` (lines 15, 223, 276, 336, 431, 459, 460, 528), `keyless_verify.rs` (24, 407), `setup_trust_root.rs` (3, 21, 53). All are pack-store/config/trust-root paths; none runs a hook. Choice (a) taken: override honoured for hooks under `cfg(test)` only.
2. Assumption A6 held: with HOME/USERPROFILE set to a fake dir and NONO_TEST_HOME unset, the expansion did not start with the fake dir (`dirs::home_dir()` uses the known folder on Windows). No SHGetKnownFolderPath switch needed.
3. Gates: `cargo fmt --check` OK; `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` OK (Windows host); `cross clippy --workspace --keep-going --target x86_64-unknown-linux-gnu` and `cargo-zigbuild clippy --workspace --target x86_64-apple-darwin` (SDKROOT unset) both finished clean. These were run WITHOUT `--all-targets`, so the known boundary_pointer_banner.rs dead-code issue was not exercised. Tests: 8 `hook_script` matches and 10 `hook_runtime_windows::tests::` pass.
4. Real-binary Windows hook tests and UAT must supply the hook script by ABSOLUTE path, not `$HOME`, because production builds ignore `NONO_TEST_HOME`.

## Deviations
- Tests live in a nested `hook_script_expansion` module inside `platform_overrides_tests` (end of file), so their path is `profile::platform_overrides_tests::hook_script_expansion::*`; the `profile::tests::hook_script` selector in the plan matches by substring only via `hook_script`.
- RED: `hook_script_token_boundary` and the `%VAR%` test passed against the pass-through stub (literal pass-through is also the correct result); the other three profile tests and the call-site test failed as intended.

## Limits of evidence
- The Unix `$HOME`/`$WORKDIR` path was only compiled (cross clippy), not executed; Unix hook tests were not run on this host. The call-site class test is a line-based source scan, not a perturbation proof (plan 17 owns that). `..` components in an expanded path are left to the existing canonicalize/validate steps.

## Self-Check: PASSED (files and commit e7ff0fdf exist; self-check is not security evidence)
