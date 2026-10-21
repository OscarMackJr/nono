---
phase: 126-path-semantics-adaptations
plan: 05
subsystem: path-semantics
tags: [windows, deny-within-allow, typestate, manifest, security, F-1]
requires: [126-02, 126-03, 126-04]
provides:
  - "validated_caps::ValidatedCaps typestate; sole constructor enforce_deny_within_allow"
  - "PreparedSandbox.caps and LaunchPlan.caps are ValidatedCaps"
  - "--config manifest branch honours filesystem.deny on every platform (F-1 fixed)"
  - "launch_paths_route_through_deny_check class test with a named-exemption table plan 09 extends"
affects: [126-08 (daemon #[path]-include of validated_caps.rs + deny_model.rs), 126-09, 126-10]
key-files:
  created:
    - crates/nono-cli/src/validated_caps.rs
  modified:
    - crates/nono-cli/src/main.rs
    - crates/nono-cli/src/sandbox_prepare.rs
    - crates/nono-cli/src/launch_runtime.rs
    - crates/nono-cli/src/execution_runtime.rs
    - crates/nono-cli/src/proxy_runtime.rs
    - crates/nono-cli/src/capability_ext.rs
    - crates/nono-cli/tests/deny_overlap_run.rs
decisions:
  - "Typestate minted at the last grant-adding site of each branch; finalize_caps keeps its early (non-minting) check"
  - "No DerefMut: the three post-mint mutators (trust verified-file grants, set_extensions_enabled, start_proxy_runtime) use ValidatedCaps::revalidate_in_place, which re-runs the check and leaves self unchanged on refusal"
  - "apply_unlink_overrides moved before the mint (it only adds macOS platform rules)"
  - "into_inner() from the plan was dropped: no consumer, and dead code is forbidden by CLAUDE.md"
metrics:
  tasks: 3
  completed: 2026-10-21
---

# Phase 126 Plan 05: Validated-caps typestate and manifest deny Summary

`LaunchPlan` can no longer carry caps that skipped the deny-within-allow check, and `nono run --config` finally honours `filesystem.deny` (RESEARCH F-1: it was silently dropped on every platform).

## Commits
- e4ce9e86 feat: `ValidatedCaps` + `enforce_deny_within_allow` (new `validated_caps.rs`, lean: std, nono, `crate::deny_model` only; tests use std/nono/tempfile)
- 99bd037e feat: mint at final grant site on both branches, manifest deny via `policy::add_deny_entry`, `revalidate_in_place` at post-mint mutators, D-22 regression test
- 79bfeac5 test: pattern-enumerating class test, `--config` end-to-end refusal

## What changed
- `ValidatedCaps { caps, deny }` private fields; `Deref<Target=CapabilitySet>`; `deny()`, `revalidate_with(self, f)`, `revalidate_in_place(&mut self, f)`. `grep -c "ValidatedCaps {"` = 4, of which exactly one is a construction (`Ok(ValidatedCaps { caps, deny })` inside `enforce_deny_within_allow`; the rest are struct/impl headers). No `DerefMut`, no `new`. `revalidate_with` builds via `enforce_deny_within_allow`.
- Manifest branch: `try_from(&manifest)` ignores `fs.deny`; each entry now goes through `add_deny_entry` into a `DenySet`, then `enforce_deny_within_allow` mints before `PreparedSandbox` is built; `deny_paths` is populated (no more `Vec::new()`). On macOS this also gives Seatbelt the deny rules.
- CLI branch: bare `validate_deny_overlaps` after CWD/pack grants replaced by the mint; `deny_paths` read back from the typestate.
- Windows/Linux behaviour change worth knowing: trust-verified instruction files (read grants, System source) are now re-checked against denies; a verified file under a denied path now refuses the launch instead of being silently granted.
- `command_runtime.rs` needed no edit (it moves `prepared.caps` into `LaunchPlan`; both `LaunchPlan {` sites type-check unchanged). `why_runtime.rs`, `query_ext.rs`, `config/mod.rs`, `policy.rs`, `sandbox_state.rs`, `capability.rs` untouched (`git diff --stat f250df13..HEAD` verified).

## Launch-path enumeration (class, by pattern)
Production sites found by grepping the whole `src/` tree (pinned in `launch_paths_route_through_deny_check`):
- `LaunchPlan {` constructors: `launch_runtime.rs` x1 (run), `command_runtime.rs` x2 (shell, wrap). `execution_runtime.rs` only destructures. Every construction takes `caps: prepared.caps`.
- `prepare_sandbox` / `_with_context` callers: `command_runtime.rs` x5 (run dry-run, shell dry-run, shell, wrap dry-run, wrap), `launch_runtime.rs` x1, `sandbox_prepare.rs` x1 (delegation).
- Mint sites: exactly 2 in `sandbox_prepare.rs` (manifest, CLI) + the definition.
- `Sandbox::apply` sites: `execution_runtime.rs` x2, `exec_strategy.rs` x2 (both receive caps from the plan).
- Named exemptions: `why_runtime.rs` (query only; asserted to build no plan/apply), `claude_code_hook.rs` (spawns a separate `nono run --profile ...` process on both the PowerShell and sh wrappers; asserted to prepare/apply nothing).
- **Not named by the plan: the daemon.** `agent_daemon/control_loop.rs` calls `launch::launch_agent(...)` (defined `agent_daemon/launch.rs`); it does NOT construct a `LaunchPlan` and does NOT use `PreparedSandbox`/`ValidatedCaps`. It is pinned in the table as `EXEMPT_DAEMON` (1 caller) so a new site fails the test. Plan 08 owns routing it through `ValidatedCaps` (the lean `validated_caps.rs`/`deny_model.rs` are ready for the `#[path]` include); plan 09 extends the row. Also noted: `profile/builtin.rs:819` calls `from_profile` in tests only.

## TDD / RED and perturbation evidence (D-00)
- `validated_caps`: enforce stubbed to skip the check -> 3 of 4 tests RED; restored -> 4 green.
- Manifest tests (`manifest_grant_with_overlapping_deny_refuses_where_unenforceable`, `manifest_deny_is_recorded_in_deny_paths`): RED on the unchanged branch (written first; the first failed on "must refuse", the second on the empty `deny_paths`). Perturbation after the fix: `add_deny_entry` loop removed -> both RED.
- `exact_file_grant_equal_to_deny_refuses_through_finalize_caps`: this is a regression guard for plan 04's source-aware `remove_exact_file_caps_for_paths`, so it is green on the pre-plan-05 code (plan 04 already fixed the production behaviour). Perturbation `cap.source.is_user_intent()` clause deleted from `remove_exact_file_caps_for_paths` -> RED; restored.
- Class test perturbations: (a) first mint replaced with a non-minting helper -> RED (`mint sites` left `{sandbox_prepare:1}` vs `{:2}`); (b) a stray `LaunchPlan {` production literal in `launch_runtime.rs` -> RED (`launch_runtime.rs: 2` vs 1). The plan's variant (a) "compile error" also holds without the helper: a bare `CapabilitySet` no longer type-checks into `PreparedSandbox`/`LaunchPlan`.
- End-to-end `run_config_manifest_with_overlapping_deny_fails_closed`: RED when the `add_deny_entry` loop is stubbed (child launched, secret reachable), green otherwise. The test bounds the run at 60s and kills the child, so a regression fails instead of hanging (126-03 lesson).

## Gates
- `cargo fmt --all -- --check` clean; `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used` clean; `cargo clippy -p nono-sandbox-cli --bin nono-agentd --all-targets ...` clean.
- Cross: `cross clippy --workspace --target x86_64-unknown-linux-gnu ...` exit 0; `cargo-zigbuild clippy --workspace --target x86_64-apple-darwin ...` (SDKROOT unset) exit 0. `cross test --target x86_64-unknown-linux-gnu` of the new tests (validated_caps x4, manifest x2, exact-file, class test): 8 passed.
- Windows `--bin nono`: 2180 passed, 9 failed, 2 ignored; the 9 are exactly the known baseline (audit_session x1, config::tests x6, labels_guard x1, profile_cmd short_name x1).
- `deny_overlap_run`: 3 passed (profile dir deny, glob root, new manifest case). `validated_caps.rs` has LF endings (0 CR).

## Deviations from Plan
1. [Rule 1/3] `into_inner()` dropped (unused -> `dead_code` under `-D warnings`; dead code is forbidden). Added a `#[cfg(test)] validated_for_test` helper in `validated_caps.rs` for the 8 test fixtures that build `PreparedSandbox` with an empty cap set; it is cfg(test) only and not a production constructor.
2. [Rule 3] `proxy_runtime.rs` (not in the plan's file list) edited only at 6 test fixtures; `main.rs` also at 2 test fixtures.
3. [Rule 3] Class test walks `src/` at runtime instead of `include_str!` of six fixed files, so a new site in any file is caught. The shared scanner mis-splits files that contain `/*` inside string literals (e.g. `proxy_runtime.rs`, `dynamic_tokens.rs`, `cfg_test_regions.rs`); those fall back to raw lines (conservative: extra hits fail the table). Consequence: the `PreparedSandbox {` construction count is checked on `sandbox_prepare.rs` only.
4. [Process slip, no lasting effect] While reverting a perturbation I ran `git checkout -- sandbox_prepare.rs`, which also discarded that file's uncommitted edits; I re-applied them from the same scripts and re-ran everything. Later perturbations used file backups.
5. Ordering: the typestate module (Task 1) commits before the consumers (Task 2), as planned; `sandbox_prepare.rs` unlink-override reorder is a behaviour-neutral move (macOS-only rules, check is a no-op there).

## Known Stubs
None.

## Threat Flags
None beyond the plan's register. T-126-05-01..03 mitigated; T-126-05-04/05 accepted and asserted by the class test. Residual: `revalidate_in_place(start_proxy_runtime)` may have started the proxy before a refusal; the error aborts the launch immediately, so nothing is exec'd.

## Self-Check: PASSED
Files exist: validated_caps.rs, this SUMMARY. Commits e4ce9e86, 99bd037e, 79bfeac5 present. STATE.md / ROADMAP.md untouched; untracked `.planning/NONO_AGENT_RUNTIME_CHARTER_v0.1.md` and `specs/` not staged.
