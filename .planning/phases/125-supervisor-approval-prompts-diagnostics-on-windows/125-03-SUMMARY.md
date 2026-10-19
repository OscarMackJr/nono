---
phase: 125-supervisor-approval-prompts-diagnostics-on-windows
plan: 03
subsystem: consent-prompts
tags: [terminal-prompt, type-ahead, explicit-yes, profile-save, promote, learn, rollback]
requires: [125-01]
provides:
  - consent_prompts_route_through_helper whole-tree scan (stdin(), read_line(, tty device paths, [Y/n] banned outside reverse-checked allowlists)
  - read_text_line (no-delay guarded text entry for non-consent input such as profile names)
  - write_best_effort_line (Unix informational tty write, never reads)
  - explicit-yes confirm / confirm_typed_word / promote_confirm with no default-yes form
affects: [125-07 Windows prompt pump, 125-08 Unix PTY, 125-10 perturbation evidence]
key-files:
  modified:
    - crates/nono-cli/src/terminal_prompt.rs
    - crates/nono-cli/src/output.rs
    - crates/nono-cli/src/rollback_ui.rs
    - crates/nono-cli/src/learn_runtime.rs
    - crates/nono-cli/src/profile_save_runtime.rs
    - crates/nono-cli/src/profile_cmd.rs
    - crates/nono-cli/src/exec_strategy.rs
key-decisions:
  - "D-36 premise was wrong: profile_cmd.rs IS compiled on Windows (main.rs:86 has no cfg gate; only profile_save_runtime is cfg(not(windows))). The Windows promote_confirm branch was REPLACED by the shared guarded reader on every platform instead of deleted, so promote consent on Windows is now guarded too"
  - "terminal_prompts_available (profile-save offer) now requires consent_prompt_available() instead of stdin||stderr||/dev/tty-openable; this is narrower, not wider, so D-37 (no widening) holds"
  - "learn_runtime NonoError import cfg-gated to windows/macos: after Task 2 it was unused on Linux and broke the linux cross clippy gate (caught here, folded into the Task 3 commit)"
requirements-completed: []
completed: 2026-10-19
---

# Phase 125 Plan 03: Every consent prompt through the guarded reader Summary

Every consent-granting prompt in the CLI (cwd-share, rollback review, learn Continue and profile write, profile-save confirm and typed word, promote) now reads only through `terminal_prompt`, accepts only an explicit `y`/`yes`, and denies when the console cannot be armed. A tree-walking scan enforces the class.

## Commits

- 6d696e21 `test(125): add red whole-tree scan for consent prompt readers`
- 6191cdba `fix(125): route cwd-share, rollback and learn prompts through the guarded reader`
- d65c691f `fix(125): explicit-yes consent everywhere, remove fail-open prompt guard`

## RED list

- Task 1: `terminal_prompt::tests::consent_prompts_route_through_helper` RED on the pre-change tree, naming output.rs, rollback_ui.rs, learn_runtime.rs, profile_save_runtime.rs and profile_cmd.rs.
- Task 3: `profile_save_runtime::tests::confirm_empty_input_is_denied`, `confirm_typed_word_empty_input_is_denied`, `confirm_read_failure_denies_by_error` use the new injectable reader seam (`confirm_with` / `confirm_typed_word_with`), which did not exist pre-change. They could not be shown RED on assertion separately (pre-change they do not compile). The behaviour they pin, empty input denies, was a real change: old `confirm(.., true)` returned `true` on Enter.

## Test results

- Windows `cargo test -p nono-sandbox-cli --bin nono`: 2043 passed, 10 failed, 2 ignored. Nine are the known baseline (audit_session x1, config x6, labels_guard x1, profile_cmd x1). The tenth, `dynamic_tokens::tests::git_read_toplevel_returns_worktree_root_in_linked_worktree`, passes in isolation (1 passed) and is a parallel-run flake, not a regression.
- `consent_prompts_route_through_helper` green in the full Windows run; the allowlists gained no entries.
- Linux container `cross test --bin nono profile_save_runtime::tests::`: 17 passed (3 new confirm tests included).
- Linux container `cross test --bin nono test_configure_startup_prompt_termios`: 1 passed.
- Greps: `default_yes`, `PromptTerminalGuard` none in crates/nono-cli/src; `[Y/n]` only inside the scan's own test strings in terminal_prompt.rs.
- `cargo fmt --all -- --check` clean; host `cargo clippy --workspace --all-targets -D warnings -D clippy::unwrap_used` clean.

## Gates

First linux run (pre-fix) had one extra error: `unused import: NonoError` at `crates/nono-cli/src/learn_runtime.rs:15` (from 6191cdba). Fixed; rerun tails:

Linux `cross clippy -p nono-sandbox-cli --all-targets --target x86_64-unknown-linux-gnu -- -D warnings -D clippy::unwrap_used` (first run was `--workspace`; only nono-cli changed since):
```
error: function `nono_bin` is never used
  --> crates/nono-cli/tests/boundary_pointer_banner.rs:38:4
error: function `combined_output` is never used
  --> crates/nono-cli/tests/boundary_pointer_banner.rs:43:4
error: constant `POINTER_TEXT` is never used
  --> crates/nono-cli/tests/boundary_pointer_banner.rs:49:7
error: could not compile `nono-sandbox-cli` (test "boundary_pointer_banner") due to 3 previous errors
```

macOS `cargo-zigbuild clippy -p nono-sandbox-cli --all-targets --target x86_64-apple-darwin` (SDKROOT unset): same 3 documented errors only, in `crates\nono-cli\tests\boundary_pointer_banner.rs`.

## Deviations

- D-36 (see key-decisions): branch replaced, not deleted, because profile_cmd is compiled on Windows.
- The executor stalled once (stream watchdog) and the session was paused mid-Task 3; the orchestrator finished Task 3 inline after reviewing the on-disk diff.

## Operator-review items

- **D-09 / D-24:** `Update existing user profile '<name>' with denied paths?` flipped from `[Y/n]` to `[y/N]`; the `default_yes` parameter is deleted from `confirm` and `promote_confirm`, so a default-yes consent prompt can no longer be written. Pressing Enter now declines everywhere. **Operator decision 2026-10-19: APPROVED** (Oscar Mack Jr).
- **D-37:** prompt gates are NOT widened. output.rs CWD-share and rollback review keep `stdin().is_terminal()` AND-ed with `consent_prompt_available()`; the profile-save offer gate is narrower than before.
