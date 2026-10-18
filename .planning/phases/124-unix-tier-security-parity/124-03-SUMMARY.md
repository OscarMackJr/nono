---
phase: 124-unix-tier-security-parity
plan: 03
subsystem: cli-dynamic-tokens
tags: [git-config, dynamic-tokens, write-scope, HookWriteScope, GHSA-222m, UNIXP-02]
requires: [124-01]
provides:
  - hook_integrity::HookWriteScope::from_roots (non-test) and extend (shared agent-writable path classifier)
  - dynamic_tokens::{TokenListKind, DroppedValue, TokenOutcome, resolve_write_scope, is_dynamic_token}
  - origin-gated git::parse_paths_with_drops; expand_dynamic_tokens(entries, workdir, scope, kind)
  - capability_ext::token_write_scope (Unix) and identical-signature non-Unix stub
  - Cross.toml pre-build that puts git 2.39.5 in the linux-gnu test image
affects: [124-04 (common-dir / worktree redirect check, git spawn hardening), 124-07 (perturbation proofs)]
tech-stack:
  added: []
  patterns: ["one writable-origin predicate shared with hook pinning", "snapshot computed once then fixed-point iterated (cap 4, fail closed)", "per-list-kind drop policy (omit for grants, keep for deny)", "closure seam to test the fixed point without real git"]
key-files:
  created: []
  modified:
    - crates/nono-cli/src/hook_integrity.rs
    - crates/nono-cli/src/dynamic_tokens.rs
    - crates/nono-cli/src/capability_ext.rs
    - Cross.toml
key-decisions:
  - "Writable == HookWriteScope::pin_requirement != NotRequired; Undetermined (missing, relative, unresolvable origin) counts as writable. origin_is_agent_writable is the only such check in dynamic_tokens.rs"
  - "A path-valued key whose origin is not a file: origin (e.g. standard input) is withheld too (fail closed); the origin file itself is still recorded in files"
  - "Include/includeIf targets from a writable origin are not followed"
  - "The snapshot is a deliberate superset: it also includes the implied read-write grants of the profile and CLI *-bind unix socket forms"
  - "Quiet expand_entries feeds the snapshot loop so a drop is warned once (at the real expansion), not once per pass"
requirements-completed: [UNIXP-02]
duration: ~6h wall (dominated by cold cross builds and three container image/test cycles)
completed: 2026-10-18
---

# Phase 124 Plan 03: Gate git config tokens on origin writability Summary

`@git:hooks-path`, `@git:config-files` and the include targets they follow are now withheld when the git config file they were read from is writable by the sandboxed agent, using the same `HookWriteScope::pin_requirement` predicate that decides session-hook pinning. The write-root snapshot is computed once before any token is expanded (groups, workdir, literal profile grants, CLI grants, socket-bind grants, and token-derived roots such as `@git:toplevel-parent`) and iterated to a bounded fixed point. Unix behaviour verified in the linux-gnu container with real git; macOS compiled and clippy-checked only; Windows behaviour unchanged (pass-through).

## Commits

| Task | Commit | Description |
|------|--------|-------------|
| 1 (RED) | a5dd6b5b | non-test `from_roots` + `extend`, stubs, fixtures migrated to real files, new RED tests |
| 2 | ce48031a | origin gate, per-kind drop policy, fixed-point `resolve_write_scope` |
| 3 | 3dda2d06 | snapshot threaded through all 8 callers on both cfg arms, container tests, Cross.toml git |

## RED list

Host (Windows), `cargo test -p nono-sandbox-cli --bin nono dynamic_tokens::tests::` before implementation: 34 passed, 10 failed on assertion: `drops_values_from_agent_writable_origin`, `unresolvable_origin_is_dropped`, `writable_origin_does_not_follow_include_targets`, `token_derived_write_grant_hides_origin`, `snapshot_is_order_independent`, `fixed_point_follows_chain_and_stops`, `fixed_point_cap_fails_closed`, `grant_list_omits_value_and_warns`, `write_scope_agrees_with_hook_integrity`, `write_scope_check_has_a_single_predicate_in_production_text`. `keeps_values_from_non_writable_origin` and `deny_list_keeps_value_and_warns` passed at RED by design (the stub keeps everything; they are regression guards for the keep paths).

Container, same selector, stock-plus-git image: 34 passed, 11 failed: the 10 above plus `symlink_origin_hop_is_writable` (cfg(unix), container-only).

Container, `capability_ext::tests::dynamic_token` against the Task 2 tree (callers still on the old empty-scope delegate): 2 passed, 4 failed on assertion: FAILED `dynamic_token_hooks_path_dropped_when_origin_writable`, `dynamic_token_snapshot_independent_of_list_order`, `dynamic_token_toplevel_parent_in_write_list_hides_config_origin`, `dynamic_token_bypass_list_drops_value`; PASSED at RED by design `dynamic_token_hooks_path_kept_when_origin_not_writable` and `dynamic_token_deny_list_keeps_dropped_value` (keep-paths; they guard against over-dropping).

## GREEN evidence

- Host: `dynamic_tokens::tests::` 44 passed / 0 failed (32 pre-existing + 12 new host-runnable); `hook_integrity::` 9 passed; `capability_ext::tests::` 49 passed.
- Host full `--bin nono`: 1986 passed / 9 failed / 2 ignored. The 9 are exactly the documented Windows baseline (audit_session discover_sessions..., six config::tests, labels_guard non_owned_path..., profile_cmd test_init_allowed_...). 1974 + 12 new = 1986; no regression.
- Container (`cross test -p nono-sandbox-cli --bin nono dynamic_token --target x86_64-unknown-linux-gnu`): 52 passed, 0 failed = 45 dynamic_tokens (incl. the unix symlink test) + 6 new `capability_ext::tests::dynamic_token_*` + the pre-existing `test_from_profile_filesystem_allow_expands_git_dynamic_token`. This run was made before the final one-line `#[cfg(test)]` on the `parse_paths_from_stdout` test wrapper (see Deviations); both clippy gates and the host suite ran after it.
- `cargo fmt --all -- --check` clean before each commit. Host `cargo clippy -p nono-sandbox-cli --bin nono --tests -- -D warnings -D clippy::unwrap_used` clean (not a substitute for the Unix gates).

### Cross-target clippy (`--workspace --all-targets --keep-going`, SDKROOT unset), final run

- `cross clippy ... --target x86_64-unknown-linux-gnu -- -D warnings -D clippy::unwrap_used`: exit 101; only errors are the 3 documented `boundary_pointer_banner.rs` dead-code errors (`nono_bin`, `combined_output`, `POINTER_TEXT`). Tail: `error: could not compile nono-sandbox-cli (test "boundary_pointer_banner") due to 3 previous errors`.
- `cargo-zigbuild clippy ... --target x86_64-apple-darwin -- ...`: identical, same 3 errors only.
- A first run of both gates caught one real defect of mine (`parse_paths_from_stdout` dead in non-test builds); fixed by gating it `#[cfg(test)]` and re-running.

## Container git (Cross.toml)

The pinned cross image (`ghcr.io/cross-rs/x86_64-unknown-linux-gnu:0.2.5@sha256:9e5b39c0...c9ae3f`, Ubuntu 16.04) ships git 2.7.4. Git was present, so the plan's "git absent" branch did not apply, but 2.7.4 has no `--show-origin`/`--show-scope` (the code needs >= 2.26): every real-git `@git:*` assertion would have run against an empty config, a vacuous pass for the very gate this plan adds. Added a `[target.x86_64-unknown-linux-gnu] pre-build` that apt-installs `zlib1g-dev`, downloads `git-2.39.5.tar.gz` from mirrors.edge.kernel.org, verifies SHA-256 `ca0ec03fb2696f552f37135a56a0242fa062bd350cb243dc4a15c86f1cafbc99` (equal to kernel.org's published `sha256sums.asc`), builds into `/usr/local`, then sets `safe.directory '*'` system-wide. The download uses `curl -k` because the image's CA bundle rejects the mirror's certificate (verified: plain curl fails with a certificate error, also after `ca-certificates` update); the pinned hash is the integrity control. The `safe.directory` step was needed because git >= 2.35 rejected the bind-mounted `/project` ("dubious ownership") and failed the pre-existing `@git:common-dir` worktree test (first container run: 51 passed / 1 failed; after: 52 / 0). The Cross.toml header comment documents all of this.

## Deviations from Plan

1. **[Rule 3 - Blocking] container git too old** - see above; Cross.toml gained a pre-build (the plan's contingency, in a different trigger).
2. **[Rule 1 - Bug, found by my own tests] fixtures under `/tmp` are agent-writable on Linux.** The `system_write_linux` group grants `/tmp` write, so a config file in a default `tempdir()` is (correctly) writable and every value is dropped. The capability_ext fixtures use `tempfile::TempDir::new_in(current_dir())` (same idiom as the existing worktree test). This is also a real behaviour consequence, see below.
3. **[Rule 3] `from_capabilities` now builds on `from_roots`** (same roots, same order). Needed because a non-test `from_roots` with no production caller is a dead-code error under `-D warnings`.
4. **[Rule 3] `parse_paths_from_stdout` is `#[cfg(test)]`**: production uses `parse_paths_with_drops`; the wrapper exists for the migrated tests (the first clippy run flagged it).
5. `TokenOutcome`/`DroppedValue` are `pub(crate)` (plan said `pub(super)`) because they appear in `pub(crate)` signatures.
6. Snapshot sources went beyond the plan's list to stay class-complete: the profile `unix_socket_bind`/`_dir_bind`/`_subtree_bind` and the matching CLI `--allow-unix-socket*-bind` flags add read-write fs grants (the bind path and its parent), so they are snapshot roots. `add_allow_readwrite`/`add_allow_write` are both literal roots and token lists, per the plan.
7. The "warns" half of D-12d is asserted on the message formatter (`drop_warning`, naming token, value, origin, reason), not by capturing a `tracing` event. The `tracing::warn!` call sites are exercised by the grant/deny tests but their emission is not asserted.

## Behaviour changes worth knowing

- On Linux, a git config reachable under `/tmp` (group write grant) or under the workdir, `$HOME` grants, etc. now has its `hooksPath`/`excludesFile`/`attributesFile`/`commit.template`/include targets withheld from `@git:*` tokens. A user whose global gitconfig is itself under a write grant will see warnings and lose those grants. This is the requested semantics (UNIXP-02), not drift.
- The unix `@git:` snapshot is a superset by design: extra roots only withhold more.

## Known Stubs

None. (`TokenOutcome`/`DroppedValue`/`resolve_write_scope` stubs from Task 1 were all replaced; no `#[allow(dead_code)]` added.)

## Threat Flags

None new. Mitigations in the threat register: T-01 (origin gate) and T-04 (undetermined = writable, symlink hop) covered by unit tests with real files and, for the symlink hop, the container test; T-02/T-03 (token-derived roots, list order) by `token_derived_write_grant_hides_origin`, `snapshot_is_order_independent`, and the container tests including `toplevel-parent` with real git and five list/CLI orderings; T-05 (deny keeps) by `deny_list_keeps_dropped_value` (passes at RED and GREEN, so it is a guard rather than a discovery); T-06 (loop cap) by `fixed_point_cap_fails_closed`; T-07 (silent drop) by the warn text test.

## Not verified here

- Perturbation proofs (mutating the gate, the cap, the Deny/Grant split, the snapshot placement) were NOT run; plan 07 owns them. The single-predicate source-scan and the agreement table are structural guards, not mutation evidence.
- macOS: compiled and clippy-checked only (cargo-zigbuild); nothing ran on a macOS host.
- The real-git container tests depend on the Cross.toml git; they were only run against git 2.39.5, never the stock 2.7.4.
- This SUMMARY's Self-Check is not security evidence.

## Self-Check: PASSED

Files present: hook_integrity.rs, dynamic_tokens.rs, capability_ext.rs, Cross.toml modified in commits a5dd6b5b, ce48031a, 3dda2d06 (all found in `git log`); this SUMMARY present; STATE.md and ROADMAP.md untouched; `.planning/NONO_AGENT_RUNTIME_CHARTER_v0.1.md` left untracked; nothing pushed.
