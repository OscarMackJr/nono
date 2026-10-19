---
phase: 124-unix-tier-security-parity
fixed_at: 2026-10-19T00:00:00Z
review_path: .planning/phases/124-unix-tier-security-parity/124-REVIEW.md
iteration: 1
findings_in_scope: 4
fixed: 3
skipped: 1
status: partial
---

# Phase 124: Code Review Fix Report

**Fixed at:** 2026-10-19
**Source review:** .planning/phases/124-unix-tier-security-parity/124-REVIEW.md
**Iteration:** 1

**Summary:**
- Findings in scope: 4 (CR-01, WR-01, WR-02, WR-03; IN-01 and IN-02 were out of scope)
- Fixed: 3 (CR-01, WR-01, WR-03)
- Deferred: 1 (WR-02, operator decision, conflicts with D-17)

All code changes are in `crates/nono-cli/src/dynamic_tokens.rs`.

**How each fix was verified:**
- **Regression tests with perturbation.** Each new test was shown to fail on an assertion when the fix was mutated, and to pass again after the revert (details per finding).
- **Linux container.** The `dynamic_token` selector runs on git 2.39.5 (Cross.toml image). See "Cross-target verification".
- **Cross-target clippy.** Both gates were run with `--workspace --all-targets --keep-going`. Each reported only the three accepted dead-code errors in `boundary_pointer_banner.rs`.
- **Format.** `cargo fmt --all -- --check` was clean before each commit.

## Fixed Issues

### CR-01: Config-line injection defeats the agent-writable-origin gate

**Files modified:** `crates/nono-cli/src/dynamic_tokens.rs`
**Commits:** 7e69b6be, e91d7d86 (follow-up: replaced `chunks_exact(3)` to satisfy the cross clippy const-size lint, no behaviour change)
**Status:** fixed: requires human verification (parser and trust-boundary logic)
**Applied fix:** The class of defect was a line-oriented parser reading text that can contain attacker-chosen newlines. `git config` is now run with `-z` and the output is parsed as NUL-delimited records (`scope NUL origin NUL key [LF value] NUL`). Values are never split on LF or TAB. The layout was checked on git 2.54 (host) and 2.39.5 (container), including a key with no value (no LF) and an empty value (LF then NUL). Any malformed record (unterminated final record, partial triple, unknown scope token, empty origin or key) ends parsing and everything after it is discarded, so no grant is derived from it. A warning is logged. Because `-z` does not quote origin paths, `unquote_origin_path` was deleted instead of kept.

Residual: a malformed tail also discards any deny-list entries after it. Git emits well-formed `-z` output, so this only matters if the stream is corrupted.

Tests added:
- `z_parser_keeps_multiline_value_as_one_entry`: a value containing LF and TAB that imitates a trusted entry stays one whole value and yields no grant.
- `z_parser_fails_closed_on_malformed_streams`: four malformed shapes; the good prefix is kept, the tail yields nothing.
- `z_parser_valueless_key_and_empty_value_yield_no_grant`.
- `real_git_forged_scope_line_in_value_yields_no_grant`: a real repo, with the forged value set via `git config`. A positive control (the genuine global `hooksPath` is still granted) keeps the test from passing vacuously.

The existing line-format fixtures were kept through a `#[cfg(test)]` helper (`lines_to_z`) that re-encodes them as `-z` records.

Perturbation (each: compile OK, fails on assertion, revert restores green):
- Dropping `-z` from the git args: 8 tests fail, including `real_git_forged_scope_line_in_value_yields_no_grant`.
- `split_once('\n')` changed to `rsplit_once('\n')` in the record parser: `z_parser_keeps_multiline_value_as_one_entry` fails.
- Unterminated-record check relaxed (keep a non-empty final piece): `z_parser_fails_closed_on_malformed_streams` fails.

### WR-01: `@git:toplevel` is not validated against `core.worktree` redirection

**Files modified:** `crates/nono-cli/src/dynamic_tokens.rs`
**Commit:** eadfe722
**Status:** fixed: requires human verification (trust-boundary change)
**Applied fix:** `read_toplevel` now returns a `TokenOutcome` and applies `validate_toplevel_ancestry` against the effective workdir, the same check `@git:toplevel-parent` uses. A failing value is withheld from grants and kept in deny lists through the existing `redirect_drop("git:toplevel", ...)` policy. The now-unused `plain` adapter in `dispatch_token` was removed, and the three existing `read_toplevel_in` tests read `.values`.

Test: `real_git_core_worktree_redirect_of_toplevel_is_dropped` (real repo with `core.worktree` pointing outside the workdir; asserts the victim path is not granted and one drop is reported).

Perturbation: replacing the validation match arm with an unconditional push makes that test fail on its assertion; the revert restores green.

### WR-03: `unquote_origin_path` does not decode octal escapes

**Files modified:** `crates/nono-cli/src/dynamic_tokens.rs`
**Commit:** 7e69b6be (same commit as CR-01)
**Status:** fixed
**Applied fix:** Covered by CR-01. `-z` output is unquoted, so the quoting code was removed rather than extended.

Test: `real_git_non_ascii_origin_path_is_resolved` (config under a directory with non-ASCII characters; the origin is recorded verbatim and its value is granted). It returns early if the host filesystem cannot create such a name.

Perturbation: this test is covered by the same "drop `-z`" mutation as CR-01, which makes it fail. There is no separate mutation that restores only the old unquoting bug, because that code no longer exists.

## Skipped Issues

### WR-02: Foreign-arch syscalls bypass the openat supervisor

**File:** `crates/nono/src/sandbox/linux.rs` (`build_seccomp_openat_notify_filter`)
**Status:** deferred: operator decision (conflicts with D-17)
**Reason:** D-17 is a locked decision that makes the openat-notify filter ALLOW on an architecture mismatch or the x32 bit. The review notes the gap predates this phase. No code was changed.
**Residual (stated plainly):** a 32-bit (i386) or x32 process can issue `openat` without reaching the supervisor's `SECCOMP_RET_USER_NOTIF` path. Landlock still enforces the filesystem allow-list on those calls, but supervisor-side decisions (instruction-file trust interception and capability-elevation approvals) are not made for them. The review suggests either a kill/errno mismatch action when a trust interceptor is active, or documenting that trust interception is not enforced for compat-ABI processes. Either needs an operator decision on D-17.

### IN-01, IN-02

**Status:** skipped: out of scope for this pass (fix_scope was critical and warning findings only).

## Cross-target verification

- **linux-gnu clippy:** `cross clippy --workspace --all-targets --keep-going --target x86_64-unknown-linux-gnu -- -D warnings -D clippy::unwrap_used` reports only the three accepted `boundary_pointer_banner.rs` dead-code errors on the final tree. The first run caught the `chunks_exact` lint, fixed in e91d7d86.
- **apple-darwin clippy:** `cargo-zigbuild clippy --workspace --all-targets --keep-going --target x86_64-apple-darwin -- ...` (SDKROOT unset) reports only the same three errors on the final tree.
- **Host tests:** `cargo test -p nono-sandbox-cli --bin nono dynamic_tokens` passes 64/64 on the Windows host (git 2.54).
- **Container tests:** see the note below.

- **Container tests (git 2.39.5):** `cross test -p nono-sandbox-cli --bin nono dynamic_token --target x86_64-unknown-linux-gnu` passes 73/73 on the final tree, run from the main checkout. A first run from the temporary fix worktree failed 8 tests, all of them tests that run `git config --list` from the process cwd: the container mounts the worktree, whose `.git` file points at a gitdir outside the mount, so git exits with "not a git repository". That is a harness artifact, not a code defect.

---

_Fixed: 2026-10-19_
_Fixer: Claude (gsd-code-fixer)_
_Iteration: 1_
