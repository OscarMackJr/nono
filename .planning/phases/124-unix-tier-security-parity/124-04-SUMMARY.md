---
phase: 124-unix-tier-security-parity
plan: 04
subsystem: cli-dynamic-tokens
tags: [git, dynamic-tokens, GHSA-7cwr, UNIXP-02, worktree, spawn-hardening]
requires: [124-03]
provides:
  - dynamic_tokens::git::git_command (the single git Command constructor)
  - dynamic_tokens::git::resolve_git_binary (absolute, non-agent-writable PATH entries, which::which_in)
  - dynamic_tokens::git::validate_git_redirect (+ validate_toplevel_ancestry)
  - dynamic_tokens::test_seam::GitGlobalGuard (test-only fixture-global-config seam)
affects: [124-07 (perturbation proofs)]
key-files:
  modified:
    - crates/nono-cli/src/dynamic_tokens.rs
    - crates/nono-cli/src/capability_ext.rs
key-decisions:
  - "ADAPTED: upstream #1780 resolve_git_dir / verify_worktree_backlink are NOT ported; a post-resolution check on rev-parse output replaces them"
  - "Backlink is compared to the LEXICAL <canonical toplevel>/.git, so a planted .git symlink cannot vouch for itself"
  - "A drop is a TokenOutcome.dropped entry (token git:common-dir / git:worktree / git:toplevel-parent); plan-03 expand_dynamic_tokens warns, omits from grants, keeps in denies"
requirements-completed: [UNIXP-02]
completed: 2026-10-18
---

# Phase 124 Plan 04: Git spawn hardening and worktree redirect check Summary

Every git the supervisor spawns for `@git:*` tokens now comes from one constructor that resolves an absolute git over non-agent-writable absolute PATH entries and removes all `GIT_*` variables before any seam `.env()`. `@git:common-dir`, `@git:worktree` and `@git:toplevel-parent` are validated against the canonical workdir and dropped (warn; omitted from grants, kept in denies) when they leave the workdir's own repository. Verified on the Windows host and in the linux-gnu container; macOS compiled and clippy-checked only.

## Commits

| Task | Commit | Description |
|------|--------|-------------|
| 1 (RED) | d4891c4b | stubs, scope threaded through readers, 12 new tests |
| 2 | 67eab4b5 | implementation, readers wired, test seam, cross gates |

## RED list (host, before implementation)

- `git_spawn`: 5 run, 5 FAILED on assertion (resolves_absolute_binary, ignores_relative_path_entries, skips_agent_writable_path_dir, scrubs_git_environment, has_single_construction_site).
- `post_resolution_check`: 5 run, 3 FAILED (rejects_gitdir_pointer_outside_workdir, rejects_toplevel_outside_workdir_ancestry, rejects_forged_worktrees_entry_without_backlink); the 2 accept cases passed at RED by design (the stub accepts), they guard against over-dropping.
- `real_git_`: 2 run, 1 FAILED (`real_git_planted_gitdir_pointer_is_dropped`); `real_git_linked_worktree_is_kept` passed at RED by design.
- Container preflight: plan 03's Cross.toml pre-build (git 2.39.5) still applied in the container run below; the real-git tests ran there (not NOT-RUN).

## GREEN evidence

- Host: `git_spawn` 5/0, `post_resolution_check` 5/0, `real_git_` 2/0, `dynamic_tokens` 56/0, `capability_ext::tests::` 49/0.
- Host full `--bin nono`: 1998 passed / 9 failed / 2 ignored. 1986 + 12 new = 1998; the 9 are exactly the documented Windows baseline.
- Container, `cross test -p nono-sandbox-cli --bin nono dynamic_token --target x86_64-unknown-linux-gnu`: 64 passed / 0 failed (>= 50; includes the cfg(unix) symlink test, both `real_git_` tests, and the capability_ext dynamic_token tests).
- Source scan: `awk '/^#\[cfg\(test\)\]/{exit} {print}' dynamic_tokens.rs | grep -c "Command::new("` prints 1.
- `cargo fmt --all -- --check` clean.
- Cross clippy, `--workspace --all-targets --keep-going`, SDKROOT unset: both `cross clippy ... x86_64-unknown-linux-gnu` and `cargo-zigbuild clippy ... x86_64-apple-darwin` exit 101 with only the 3 documented `boundary_pointer_banner.rs` dead-code errors (`nono_bin` :38, `combined_output` :43, `POINTER_TEXT` :49). Tail of each: `error: could not compile nono-sandbox-cli (test "boundary_pointer_banner") due to 3 previous errors`.

## Deviations from Plan

1. **[Rule 3 - Blocking] `capability_ext.rs` also modified.** `git_command` scrubs `GIT_CONFIG_GLOBAL`, so the plan-03 fixtures that pointed git at a fixture config through the process env (`with_git_global`, `dt_build`) would silently read the real `~/.gitconfig`. Added a `#[cfg(test)]` `test_seam::GitGlobalGuard` (static slot, applied after the scrub as the existing seam) and moved both helpers to it. No production behaviour depends on it.
2. **[Rule 1 - Bug, pre-existing] `@git:common-dir` outside a repo ran git in the process cwd.** `read_common_dir` did `run_common_dir(git_toplevel(workdir))`; a `None` toplevel meant "process cwd". Reproduced as `git_read_common_dir_returns_empty_outside_git_repo` returning `../../.git`. Now a non-repo workdir yields an empty result.
3. **Strict `Path::canonicalize` instead of `nono::try_canonicalize`** in `validate_git_redirect`: `try_canonicalize` never fails (ancestor walk), which would defeat the plan's "failure is Err, fail closed".
4. Extra scrubbed name `GIT_CEILING_DIRECTORIES` in a fixed list on top of the `GIT_` prefix scrub (the prefix scrub is case-insensitive for Windows env semantics).
5. The `test_seam` module sits just before `mod tests` so the plan's awk source-scan (first column-0 `#[cfg(test)]`) still sees the whole production text.

## Behaviour changes worth knowing

- A user's own `GIT_CONFIG_GLOBAL` (or any `GIT_*`) is no longer honoured when nono computes `@git:*` grants; git reads its default config locations. Intended (T-124-04-02).
- If no absolute, non-agent-writable PATH entry holds git, `@git:*` tokens expand to nothing with a warn (fewer grants, never an unsafe spawn).
- Git submodules and `--separate-git-dir` repos have a common dir that is neither under `<toplevel>/.git` nor backlinked, so `@git:common-dir`/`@git:worktree` are dropped for them (fail closed).
- Residual (T-124-04-06, accepted): an attacker who plants a pointer to a repo they themselves own AND forges a genuine-looking `worktrees/*/gitdir` backlink to the workdir's `.git` is indistinguishable from a real linked worktree; the granted path is then one the agent could already write. TOCTOU after the check is also accepted.

## Known Stubs

None. The Task 1 stubs were all replaced.

## Threat Flags

None new.

## Not verified here

- Perturbation proofs (bare `Command::new` reintroduced, scrub removed, redirect check bypassed, relative PATH entry accepted) were NOT run; plan 07 owns them. The source scan and unit tests are structural guards, not mutation evidence.
- macOS: compiled and clippy-checked only (cargo-zigbuild); nothing ran on macOS.
- The Windows host exercises the readers only through tests; production use is Unix.
- Self-Check below is not security evidence.

## Self-Check: PASSED

Commits d4891c4b and 67eab4b5 present in `git log`; dynamic_tokens.rs and capability_ext.rs modified as described; STATE.md and ROADMAP.md untouched; `.planning/NONO_AGENT_RUNTIME_CHARTER_v0.1.md` left untracked; nothing pushed; no background builds left running.
