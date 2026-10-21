---
phase: 126-path-semantics-adaptations
plan: 09
subsystem: nono-cli agent daemon client
tags: [d-21, argv, fail-closed, structural-test]
requires: [126-05, 126-08]
provides: [client-side non-UTF-8 argv refusal, launch_agent mint-binding structural rows]
key-files:
  modified:
    - crates/nono-cli/src/cli.rs
    - crates/nono-cli/src/agent_cli.rs
    - crates/nono-cli/src/capability_ext.rs
requirements: [WPATH-02, WPATH-03]
duration: short
completed: 2026-10-21
---

# Phase 126 Plan 09: Daemon argv refusal and launch_agent structural rows Summary

`nono agent launch` now refuses non-Unicode arguments (D-21) before any I/O, and the launch-path class test pins that the daemon's `launch_agent(` receives the `build_daemon_capability_set` mint.

## What changed
- `AgentLaunchArgs.cmd` is `Vec<OsString>` (cli.rs).
- New platform-independent `build_launch_payload` (agent_cli.rs) converts with `into_string()`; failure returns a `NonoError` naming `cmd[index]` and the UTF-8 limit. It runs before the Windows/non-Windows split, so no request is built or sent. Wire protocol unchanged.
- `launch_paths_route_through_deny_check` gains rows: exactly one `let caps = build_daemon_capability_set(` in control_loop.rs, before the `launch_agent(` call; the call's argument block must contain `caps,`; no bare `CapabilitySet::new()/default()` in control_loop. The existing caller-count and `ValidatedCaps` signature rows from 126-08 remain.

## Evidence
- RED / perturbation 1: with `to_string_lossy` substituted for `into_string`, `launch_payload_refuses_non_unicode_argv` FAILED (14 passed, 1 failed). Restored from backup; 15/15 pass.
- Perturbation 2: renamed the `caps,` argument in control_loop's `launch_agent(` call; class test FAILED ("launch_agent must receive the minted `caps` binding"). Restored from backup; green.
- Selectors: `agent_cli::` 15 tests pass on Windows, 14 on `cross test` (linux-gnu, includes the unix non-UTF-8 case); class test 1 pass.
- fmt check, workspace clippy `--all-targets`, nono-agentd clippy, cross linux-gnu clippy, cargo-zigbuild apple-darwin clippy: all exit 0.

## Deviations
None of substance. Note: the plan's "RED against a stub" was realized as the lossy-conversion perturbation of the finished function (same assertion failure). A sed line-number slip while adding a test import was caught and corrected before commit.

## Commit
- see `git log` for `feat(126-09)` (code); this SUMMARY committed separately.

## Self-Check: PASSED
