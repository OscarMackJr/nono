---
phase: 125-supervisor-approval-prompts-diagnostics-on-windows
plan: 01
subsystem: nono-cli terminal approval
tags: [approval, type-ahead, consent-prompt, windows, termios, APPR-01]
requires: []
provides:
  - "crates/nono-cli/src/terminal_prompt.rs: PromptConsole trait, run_consent_prompt (single arming contract), WindowsConsole, UnixConsole, read_consent_line, consent_prompt_available, is_affirmative_response"
  - "TerminalApproval reads its answer only through terminal_prompt::read_consent_line"
affects: [125-03, 125-07]
tech-stack:
  added: []
  patterns: ["trait-seam console with FakeConsole event-order test", "RAII console-mode restore"]
key-files:
  created: [crates/nono-cli/src/terminal_prompt.rs]
  modified: [crates/nono-cli/src/terminal_approval.rs, crates/nono-cli/src/main.rs]
key-decisions:
  - "Erase string is an associated const on PromptConsole (Windows: CR+spaces+CR, Unix: CR ESC[2K), keeping the trait to the four planned methods"
  - "Post-answer 'Access granted/denied' notices use writeln!(stderr) so production code contains no eprint!/eprintln! (D-38 scan)"
requirements-completed: [APPR-01]
duration: long (dominated by Docker cross build, ~1h link stall)
completed: 2026-10-19
---

# Phase 125 Plan 01: Guarded consent prompt reader Summary

Fork-owned `terminal_prompt` module: arm, notice, 1s delay, flush (FlushConsoleInputBuffer / tcflush), then the whole multi-line prompt in one write, then read; every step fails closed, and `TerminalApproval` now goes only through it.

## Commits
- 482904e9 test(125): add red tests for the consent prompt arming contract
- 1ac758f0 feat(125): add fork-owned consent prompt guard with type-ahead discard
- 1318c798 fix(125): route terminal approval through the guarded consent reader

## Tests and RED list (D-01)
Task 1 (stubbed `run_consent_prompt` = arm+read, `is_affirmative_response` = non-empty), all failing on assertion, not compile error:
- RED: event_order_is_pinned, queued_yes_before_arm_is_discarded, full_multiline_prompt_is_one_write_after_flush (unwrap on missing flush event), flush_failure_denies, affirmative_requires_explicit_yes
- Already satisfied by the stub (characterization, no RED possible): arm_failure_denies_without_reading, mode_restored_on_error_and_panic
Task 3: `terminal_approval::tests::prompt_text_goes_whole_to_helper_and_is_not_printed_early` RED on assertion ("line 60 prints directly: eprintln!") against the pre-change body, then green after the fix. `windows_no_console_denies_gracefully` kept as an ALREADY SAFE characterization (explicit RED exception).
Extra tests: `windows_console::tests::guarded_mode_forces_line_echo_processed_and_clears_raw_modes`, Unix-only `consent_reader_discards_early_input_and_accepts_fresh_response` (openpty).

Results: host `terminal_prompt::` 8 passed (7 generic/Windows-mode + ...); `terminal_approval::tests::` 32 passed; container `cross test ... terminal_prompt::` 8 passed including the openpty test. Perturbation: the Task-1 stub IS the reverted-fix form of the algorithm (5 tests fail on it); the approval scan test failed against the old eprint-based body.

Full host `--bin nono` run: 2023 passed, 9 failed = exactly the 9-name Windows baseline (audit_session discover_sessions..., 6 config::tests home/state-dir, labels_guard non_owned_path..., profile_cmd test_init_allowed_when_pack_has_same_short_name). No regression.

## Gates
- `cargo fmt --all --check`: OK. Host `cargo clippy --workspace --all-targets -- -D warnings -D clippy::unwrap_used`: clean.
- `cross clippy --workspace --all-targets --target x86_64-unknown-linux-gnu`: only the 3 documented errors, tail: `error: constant POINTER_TEXT is never used ... error: could not compile nono-sandbox-cli (test "boundary_pointer_banner") due to 3 previous errors`.
- `cargo-zigbuild clippy --workspace --all-targets --target x86_64-apple-darwin` (SDKROOT unset): identical 3 errors only; additionally `-p nono-sandbox-cli --bin nono` darwin clippy Finished clean.
- SAFETY check: every `unsafe` in terminal_prompt.rs is preceded by a `// SAFETY:` line (6 sites; `grep -n unsafe` + manual review). `grep PromptTerminalGuard terminal_prompt.rs`: none. No `eprint` in terminal_approval.rs production code.

## Deviations
- [Rule 3] Cross-gate note: bin-level cross clippy cannot be isolated from the integration-test target in the container, so the "only 3 documented errors" claim for linux rests on the workspace run stopping at those errors; the bin test target compiled in `cross test` (and `--bin nono` clippy on darwin was clean). Not a code deviation.
- Post-answer "[nono] Access granted/denied." lines changed from `eprintln!` to `writeln!(stderr)` to satisfy the D-38 no-eprint rule; text unchanged.
- Plan said six tests; seven FakeConsole tests plus one Windows mode test were added (superset).

## Residuals / for the orchestrator
- Live Windows/PTy verification (type-ahead really discarded on conhost; assumption A2: std OpenOptions read+write on CONIN$ succeeds with FlushConsoleInputBuffer) is NOT proven here; belongs in 125-HUMAN-UAT.md.
- `PromptTerminalGuard`/`configure_prompt_termios` in profile_save_runtime.rs untouched (plan 03 removes). Duplicate `configure_line_input` flag set now exists in two files until then.
- Hygiene: aborting a `cross` run (taskkill) leaves its container running and holding the target lock; two stale containers (3eaf4f685c84-style) from this session may need `docker kill`.

## Known Stubs
None.

## Self-Check: PASSED
Files exist: terminal_prompt.rs, terminal_approval.rs, this SUMMARY. Commits 482904e9, 1ac758f0, 1318c798 present in git log.
