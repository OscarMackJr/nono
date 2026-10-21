---
phase: 126-path-semantics-adaptations
plan: 08
subsystem: agent-daemon
tags: [windows, nono-agentd, deny-within-allow, validated-caps, child-env]
requires: [126-05, 126-06, 126-07]
provides:
  - daemon policy-group deny resolver (agent_daemon/deny_groups.rs)
  - build_daemon_capability_set returns ValidatedCaps; launch_agent requires it
  - explicit lpEnvironment / lpCurrentDirectory for the daemon AppContainer child
  - child_env::encode_environment_block (single block encoder for all Windows launch paths)
affects: [126-09, 126-10]
key-files:
  created:
    - crates/nono-cli/src/agent_daemon/deny_groups.rs
  modified:
    - crates/nono-cli/src/agent_daemon/mod.rs
    - crates/nono-cli/src/agent_daemon/launch.rs
    - crates/nono-cli/src/bin/nono-agentd.rs
    - crates/nono-cli/src/child_env.rs
    - crates/nono-cli/src/exec_strategy_windows/launch.rs
    - crates/nono-cli/src/main.rs
    - crates/nono-cli/src/policy.rs
    - crates/nono-cli/src/capability_ext.rs
decisions:
  - "Daemon deny resolution is fatal on any failure (unknown profile/group, glob entry, non-absolute HOME) - never an empty list"
  - "exclude_groups and bypass_protection are deliberately not honoured by the daemon resolver: ignoring them only adds denies (fail-secure)"
  - "Env block dedupe keeps LAST occurrence (existing behaviour, byte-identical); the plan text said 'first wins' but the instruction to stay byte-identical governs"
metrics:
  tasks: 2
  commits: [69d2757a, fc8fa6d9]
  completed: 2026-10-21
---

# Phase 126 Plan 08: Daemon deny check and explicit child env Summary

`nono agent launch` now runs the shared deny-within-allow check (daemon resolves the engine profile's policy-group denies and mints `ValidatedCaps`), and the AppContainer agent child starts with an explicit environment block and cwd produced by the same `finalize_child_cwd_env` as the direct launch path.

## Task 1 (69d2757a): daemon deny resolution and ValidatedCaps

- `agent_daemon/deny_groups.rs`: `resolve_group_denies(policy, profile)` merges `profiles.default.security.groups`, each profile on the `extends` chain (`security.groups`, `filesystem.deny`, `policy.add_deny_access`), platform None/"windows" only, with `~`/`$HOME`/`$TMPDIR` expansion (absolute-HOME validated), the CLI's canonical and parent-resolved extra forms, and the Windows path-syntax check. Any glob metacharacter, unknown profile/group, extends cycle, or missing section is an `Err`.
- `build_daemon_capability_set` builds a `DenySet` from it and returns `enforce_deny_within_allow(deny, caps)` after the workspace grant; the failure path in `handle_launch` already removed the workspace and returned the `error:` string. `launch_agent` takes `ValidatedCaps`.
- `deny_model.rs` and `validated_caps.rs` are `#[path]`-included into `nono-agentd`. A scoped `#[allow(dead_code)]` sits on those two include sites only (shared whole files; the daemon uses just the mint path and `DenySet::from_parts`).
- `child_env.rs` was included in Task 2 instead of Task 1 (it would be dead code until Task 2 uses it).

Tests: `policy::tests::daemon_deny_resolver_matches_policy_resolver_for_every_builtin_profile` (daemon file compiled into the `nono` test binary via `#[cfg(all(test, windows))]` `#[path]` include; compares the full deny set to the CLI resolver for every built-in profile), `build_daemon_capability_set_refuses_engine_in_profile_root`, `build_daemon_capability_set_mints_validated_caps_with_denies`, plus resolver unit tests.

Perturbation proofs:
- Drop the explicit default-profile group merge only: equivalence test stays GREEN. Honest finding: every built-in profile `extends` default, so the merge is redundant by design; the test is not sensitive to it alone.
- Drop default merge AND the chain's group collection: equivalence test RED.
- Drop profile-level `filesystem.deny`/`add_deny_access`: equivalence test GREEN (no built-in profile has such entries), but the resolver unit test `merges_default_groups_child_groups_and_profile_level_denies` goes RED.
- Daemon passes an empty deny set (skips the check): both `build_daemon_capability_set_*` tests RED.

## Task 2 (fc8fa6d9): explicit env and cwd

- `child_env::encode_environment_block` is the single encoder; `build_windows_environment_block` delegates to it (existing env_filter tests pass unmodified).
- `spawn_appcontainer_process_suspended` gained a `workspace` parameter; it builds pairs from `vars_os()` (non-Unicode key/value dropped, fail closed), calls `finalize_child_cwd_env`, encodes the block, and passes `lpEnvironment` and `lpCurrentDirectory` (the per-tenant workspace).
- Class test `policy::tests::child_env_rule_applies_on_every_windows_launch_path` (production halves via `scan_production` + `assert_split_is_correct`; parses the real `CreateProcessW` argument list so comment text cannot satisfy it).
- Perturbations: removing the daemon `finalize_child_cwd_env` call RED; reinstating a NULL `lpEnvironment` RED.
- A live test confirms `CreateProcessW` (parent side) accepts the explicit env and a workspace cwd the container has not yet been granted.

## Verification

- `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used`, `-p nono-sandbox-cli --bin nono-agentd --all-targets` clippy, `cargo fmt --all -- --check`: clean.
- Cross gates (workspace, no `--all-targets`): `cross clippy ... x86_64-unknown-linux-gnu` exit 0; `cargo-zigbuild clippy ... x86_64-apple-darwin` (SDKROOT unset) exit 0.
- `--bin nono-agentd`: 170 passed, 0 failed. `--bin nono`: 2215 passed, 9 failed = the known Windows baseline (audit_session 1, config::tests 6, labels_guard 1, profile_cmd 1); `launch_paths_route_through_deny_check` was failing after Task 1 and fixed (below).

## Deviations from Plan

1. **[Rule 3] Structural class test row.** The new daemon mint site in `agent_daemon/mod.rs` changed the `mint sites` table in `capability_ext.rs::launch_paths_route_through_deny_check`. I added `("agent_daemon/mod.rs", 1)` and an assertion that `launch_agent` takes `ValidatedCaps`. Plan 09 still owns extending the `EXEMPT_DAEMON` launch_agent-callers row; it is unchanged.
2. **[Rule 3] child_env include moved to Task 2** (dead-code under `-D warnings` otherwise).
3. Dedupe semantic is last-wins (existing, byte-identical), not the plan's "first wins".
4. A scoped `#[allow(dead_code)]` exists on the `deny_model`/`validated_caps` include sites in `bin/nono-agentd.rs` (justified in a comment there).

## Known limits / HUMAN-UAT candidates (for plan 10)

- Live `nono agent launch` through a real daemon was NOT attempted (needs admin plus a non-elevated daemon): (a) an engine exe sitting directly in the user profile root must be refused with the conflict named; (b) the agent child must start with the workspace cwd after the DACL grant (step 6.6) and see `PWD`/`=C:` pointing at it. Verify from PowerShell, not git-bash.
- The daemon env is still the whole daemon environment (T-126-08-05, accepted; sanitization is an operator call outside this phase). The wire protocol is unchanged (D-21 is plan 09).

## Threat Flags

None beyond the plan's register.

## Self-Check: PASSED

Files verified present: deny_groups.rs, this SUMMARY; commits 69d2757a and fc8fa6d9 exist. STATE.md and ROADMAP.md untouched.
