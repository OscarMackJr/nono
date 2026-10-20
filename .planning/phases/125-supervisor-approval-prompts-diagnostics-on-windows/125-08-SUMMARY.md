---
phase: 125-supervisor-approval-prompts-diagnostics-on-windows
plan: 08
requirements: [APPR-03]
key-files:
  modified:
    - crates/nono-cli/src/pty_proxy.rs
    - crates/nono-cli/src/startup_prompt.rs
    - crates/nono-cli/src/exec_strategy.rs
    - crates/nono-cli/src/exec_strategy/supervisor_linux.rs
    - crates/nono-cli/tests/socket_access_run.rs
---

# Phase 125 Plan 08: unix prompt relay pause/resume Summary

Every Unix capability approval (both `handle_supervisor_message` sites and the seccomp file approval) now goes through one `request_approval_with_relay_paused` wrapper that drains pending child output, releases the terminal, asks the backend, and always resumes (including on Err); the startup prompt is paired with `resume_terminal_after_prompt`.

## Commits
- 4ff2eb6d test(125): add red tests for unix prompt relay pause and resume
- 20123a21 fix(125): drain relay output and restore the terminal around unix prompts
- 08d1058f fix(125): pause the pty relay around every unix capability approval

## What changed
- `pty_proxy.rs`: `relay_ready_master_output_once` (zero-timeout poll, one chunk, `let _ =` on the `#[must_use]` bool with a comment); drain-first `pause_terminal_for_prompt` (re-checks the terminal client after draining, newline when cursor col > 0 outside the alt screen); `resume_terminal_after_prompt` (no-op without a terminal client, re-enters raw mode, `reenter_screen_for_resume`, one more drain). The dangling doc link now resolves.
- `exec_strategy.rs`: `PromptRelay` trait (test seam), `request_approval_via_relay` (pause, backend, resume always) and `request_approval_with_relay_paused`; `handle_supervisor_message` takes `pty`; both loops pass `pty.as_deref_mut()`; stale loop doc corrected.
- `supervisor_linux.rs`: `SeccompNotificationState {rate_limiter, denials, trust_interceptor, pty}`; approval routed through the wrapper. File rate limiter unchanged.
- `socket_access_run.rs`: the `UnixDatagram` hunk (import and allow-test listener) ported; `NONO_NO_SAVE_PROMPT` was already present.

## A6 finding
`set_terminal_raw()` returns `Option<Termios>`; `restore_terminal()` sets `saved_termios = None`. Resume therefore does `saved_termios = set_terminal_raw()` when it is none.

## RED list (cross linux-gnu, each selector >= 1 test, failing on assertion)
- relay_ready_master_output_once_forwards_pending_output, ..._processes_one_chunk
- pause_drains_pending_output_before_leaving_relay
- approval_pauses_relay (got ["backend"]), approvals_route_through_relay_wrapper
- resume_terminal_after_prompt_reports_resumed_with_terminal_client (RED within the `resume_terminal` selector)
- Cannot be RED (characterizations): resume_terminal_after_prompt_is_noop_without_terminal_client (stub returns false), approval_without_relay_still_asks_backend, relay_ready_master_output_once_does_not_block_when_idle (bounded 10 s channel wait; proves no blocking on an idle master).

## Test results
- cross `pty_proxy::tests::`: 48 passed, 0 failed. cross `exec_strategy::tests::approval`: 3 passed, 0 failed.
- Windows full `cargo test -p nono-sandbox-cli --bin nono`: 2073 passed, 9 failed, 2 ignored; the 9 equal the baseline (audit_session x1, config x6, labels_guard x1, profile_cmd x1). It ran before the final one-line clippy fix, which touches Unix-only code and whitespace formatting only.

## Gates
- `cross clippy --workspace --all-targets --target x86_64-unknown-linux-gnu`: only the 3 baseline errors in tests/boundary_pointer_banner.rs (nono_bin, combined_output, POINTER_TEXT never used). A first run also showed `needless_option_as_deref` at the last `pty.as_deref_mut()` use; fixed (moved `pty`) and re-run clean.
- `cargo-zigbuild clippy ... x86_64-apple-darwin` (SDKROOT unset): the same 3 baseline errors only.
- Host workspace clippy: clean (run before the fix; the fix is cfg-unix code). `cargo fmt --all -- --check`: clean. `docker ps` afterwards: only buildx.

## Deviations
- The 08-Task-2 and 08-Task-3 gates were run on the working tree after Task 3 edits (one set of cross links) rather than per commit; the pty tests were run separately at the Task 2 tree (48 passed).
- Test seam: `PromptRelay` trait added so the wrapper's ordering is testable without a real PTY (the plan's wrapper signature is preserved as a thin delegate).
- The `exec_strategy.rs` working tree was CRLF; `cargo fmt` normalised it. No content effect.

## Known residuals / DEFER
- D-28: `prepare_parent_output_area` slice DEFER (depends on unabsorbed upstream f782ddcd); stale partial-line artifacts after a Unix prompt remain possible.
- `socket_access_run.rs` skips in the container (no python); it is not cited as proof. macOS PTY tests are compile-only (zigbuild clippy).
- `grep prepare_parent_output_area pty_proxy.rs` prints only comment text.

## HUMAN-UAT items
1. Linux real tty with `--capability-elevation`: trigger a seccomp approval while the child prints; confirm prompt is intact, prior output appears before it, raw mode is restored and typing works afterwards.
2. Same on macOS (Seatbelt supervised, socket-path approvals).
3. Visual check for a stale partial line left after the prompt (D-28 residual).
4. Startup-timeout notice on a real tty: terminal returns to raw relay mode afterwards.

## Self-Check: PASSED
Commits 4ff2eb6d, 20123a21, 08d1058f exist; STATE.md and ROADMAP.md untouched; charter file not staged.
