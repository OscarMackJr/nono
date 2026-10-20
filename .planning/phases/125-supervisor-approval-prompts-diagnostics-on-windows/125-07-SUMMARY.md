---
phase: 125-supervisor-approval-prompts-diagnostics-on-windows
plan: 07
requirements: [APPR-03]
key-files:
  modified:
    - crates/nono-cli/src/terminal_prompt.rs
    - crates/nono-cli/src/exec_strategy_windows/supervisor.rs
---

# Phase 125 Plan 07: prompt and child-output arbitration Summary

A bounded Windows `OutputGate` plus a process-serialized `PromptSession` now hold the supervisor's child-output echo during an approval prompt, and the console stdin pump is a polling pump that parks (with an acknowledged handshake) while a prompt reads; a pump that will not park denies the request.

## Commits
- 9b791de9 test(125): add red tests for prompt and child-output arbitration
- 83f20976 feat(125): serialize consent prompts and hold child output during them
- 38edf856 fix(125): hold windows child output during prompts and stop the stdin pump eating answers

## What changed
- `terminal_prompt.rs` (all new items `#[cfg(windows)]`, no `allow(dead_code)`): `OutputGate` (`MAX_HELD` = 64 KiB, overflow counted and announced with a pointer to the session log, written under the gate lock so a session cannot begin mid-write), `PromptSession` (poison-tolerant `PROMPT_LOCK`, fresh-line newline, parked handshake with 500 ms timeout via a Condvar, no sleeps), `PumpToken` registry, `run_consent_prompt_in_session` (session created before the console so it drops last: console restore, then held output released). Windows `read_consent_line` uses it; Unix `read_consent_line` and generic `run_consent_prompt` are unchanged.
- `supervisor.rs`: `start_logging` keeps the session-log write first and routes the console echo through `global_gate().write_child_output`; `pump_step` + `console_stdin_pump` (WaitForSingleObject 50 ms, PeekConsoleInputW for a key-down CR, read only when a full line is queued, park otherwise); a piped stdin keeps the old blocking pump. Residual D-14c documented in the pump doc comment.

## RED list (failing on assertion against stubs)
- terminal_prompt::tests: output_gate_holds_during_prompt_and_flushes_after, output_gate_is_bounded_and_announces_drop, output_gate_starts_prompt_on_fresh_line, prompts_do_not_interleave (interleaved log, 5 blocks vs 2), pump_handshake_times_out_and_denies, session_drop_restores_console_before_releasing_held_output
- exec_strategy::supervisor::tests: pump_parks_during_prompt (PollRead vs Park), start_logging_has_no_raw_console_write (raw `stdout.write_all` present, no `write_child_output`)
- Cannot be RED (characterizations that hold on the stubs by construction): output_gate_passes_through_when_inactive; header_written_inside_session (the event order is fixed by `run_consent_prompt_in_session`, which is orchestration only; its value is pinning D-38 against regression).

## Boundedness and non-blocking proof
output_gate_is_bounded_and_announces_drop writes MAX_HELD-5 + 20 bytes (keeps the first 64 KiB exactly, counts 15) and then 1 MiB from a second thread while the session is held; that thread joins while the prompt is still live (echo never blocks on the prompt), and the flush equals head + announcement with total dropped 15 + 1 MiB.

## Test results
- `terminal_prompt::tests::` + `exec_strategy::supervisor::tests::` (host): 19 passed, 0 failed (17 terminal_prompt, 2 supervisor).
- Full `cargo test -p nono-sandbox-cli --bin nono` (Windows): 2073 passed, 9 failed, 2 ignored. Failures equal the baseline exactly: audit_session x1; config x6; exec_strategy::labels_guard::tests::non_owned_path_with_a_foreign_label_is_exempt_not_a_coverage_gap; profile_cmd::tests::test_init_allowed_when_pack_has_same_short_name. (The plan's "labels_guard x1" name as in plan 06.)
- `-p nono-sandbox --lib` not run: core library untouched.
- `cross test -p nono-sandbox-cli --bin nono --target x86_64-unknown-linux-gnu -- terminal_prompt::tests::`: 11 passed, 0 failed (Windows-only gate tests are absent there by design).

## Gates
- `cargo fmt --all -- --check`: clean. Host `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used`: clean.
- `cross clippy --workspace --all-targets --target x86_64-unknown-linux-gnu`: only the 3 baseline errors in tests/boundary_pointer_banner.rs (nono_bin, combined_output, POINTER_TEXT never used).
- `cargo-zigbuild clippy ... x86_64-apple-darwin` (SDKROOT unset): same 3 baseline errors only.
- `docker ps` afterwards: only the buildx buildkitd container, no orphaned cross test container.
- `grep allow(dead_code) terminal_prompt.rs`: nothing. Every `unsafe` added in supervisor.rs has an inline `// SAFETY:` comment immediately above it (checked by reading: stdin_is_console x2, console_stdin_pump x5, the File::from_raw_handle in the console branch).

## Deviations
- Task 2 asked for both cross clippy gates plus cross test after the Task 2 commit, and a linux-gnu re-run after Task 3. They were run ONCE on the final tree (after Task 3) instead, to avoid two 40-minute cross links; `terminal_prompt.rs` did not change between the Task 2 commit and the final tree, and all of its new code is `#[cfg(windows)]`, so the gate result is the same for both commits.
- [Rule 1] The first implementation pass mangled `\r\n` / `b'\n'` escapes through a shell/python quoting slip; caught immediately by the fresh-line and bounded-flush tests before commit (no committed defect).
- supervisor.rs is a CRLF working-tree file (`.gitattributes eol=lf`); edits preserved CRLF.

## Assumptions and residuals (unverified, live)
- A3 (two pending console reads: the prompt's CONIN$ read racing the pump's std stdin read): not exercised; the design avoids it by never reading while parked.
- The pump only forwards when a complete line (key-down CR) is visible in the first 512 queued records. A line whose CR sits behind more than 512 non-consumed records would not be forwarded until the queue shrinks (documented limitation, fail-quiet for the shell, never a grant).
- D-14c shared-console residual (BrokerLaunch and direct arms): the child can still read the console during a prompt; the input flush removes only queued type-ahead; no deny-on-shared-console mode (T-125-07-04 accepted).

## HUMAN-UAT items created (125-HUMAN-UAT.md)
1. Live conhost and Windows Terminal: during a NoPty `nono shell` / interactive pipe run, trigger an approval prompt while the child is printing output; confirm the prompt text is intact, held output appears after it, and the answer is not forwarded to the child.
2. Type-ahead: type `y` + Enter before the prompt appears; confirm it is discarded and never grants.
3. NoPty `nono shell` prompt with the pump parked: confirm the prompt reads the answer on the first try (no eaten line) and the shell resumes accepting input afterwards.
4. Shared-console residual: on a BrokerLaunch/direct run, type during the prompt and record whether keystrokes reach the child (expected: may reach it; documented, accepted).
5. Hold-and-flush overflow: with a child emitting more than 64 KiB during a long prompt, confirm the "[nono] N bytes of child output were not shown during the prompt; see the session log" line.

## Self-Check: PASSED
Commits 9b791de9, 83f20976, 38edf856 exist; files modified as listed; STATE.md and ROADMAP.md untouched.
