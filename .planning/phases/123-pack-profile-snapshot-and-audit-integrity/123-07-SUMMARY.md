---
phase: 123-pack-profile-snapshot-and-audit-integrity
plan: 07
subsystem: windows-supervisor-audit
tags: [audit-before-act, windows, capability-dispatcher, INTEG-04]
requirements: [INTEG-04]
key-files:
  modified:
    - crates/nono-cli/src/exec_strategy_windows/supervisor.rs
decisions:
  - "D-07: approved decisions are appended with a strict helper before any broker call; append failure (error or poisoned lock) flips to Denied"
  - "OQ-1: two ledger events for a flipped request (pre-act Approved, compensating Denied)"
  - "OQ-2: Unix capability-decision recording NOT built; Phase 125 follow-up to be recorded in the plan 17 disposition doc"
metrics:
  completed: 2026-10-17
---

# Phase 123 Plan 07: Audit-before-act on the Windows capability dispatcher

An approved capability request on Windows is now recorded in the ledger before any handle is brokered, and is denied if that record cannot be written.

## What changed

`handle_windows_supervisor_message` is now a thin wrapper over `handle_windows_supervisor_message_inner`, which takes an injectable `strict_append` closure. The wrapper builds the production closure from `audit_recorder`. `None` recorder returns Ok (no audit requested, unchanged zero-overhead path). A poisoned lock or a failed write returns Err.

In the inner dispatcher, after `request_capability` and before the broker block, an approved decision is appended via `strict_append`. On Err the decision becomes `Denied { "audit record could not be written: ..." }`, the broker block is skipped, and a `tracing::error!` plus a stderr line (request id and kind only, never the token) are emitted. If the broker then fails, a compensating Denied event is appended (reject_stage `AfterPrompt` for Pipe/Socket, none otherwise); a failed compensating append is logged loudly. Broker success writes nothing more. The tail best-effort emit is skipped when the strict event already covers the request. Pre-backend deny sites and plain denials keep best-effort `emit_to_ledger`. `audit_log` still gets one entry per request.

## Commits
- 346f1578 test(123): RED tests (plus a behavior-neutral seam refactor so the injected-failure test compiles)
- 43403478 fix(123): implementation plus pinned-test updates

## Tests
- `capability_handler_tests::` count: 41 before, 48 after (+7 new tests: the plan's behavior list contains seven named tests; two match the `audit_write_failure` selector). 48 passed, 0 failed.
- RED list before the fix (5 failed by assertion, not compile error): `audit_write_failure_denies_before_brokering`, `audit_write_failure_denies_every_handle_kind`, `strict_append_error_denies_before_brokering`, `approved_event_is_recorded_before_broker`, `compensating_denied_carries_after_prompt_for_pipe_and_socket`. `broker_success_adds_no_second_event` and `denials_still_best_effort` passed pre-change by design (regression guards).
- Class coverage: poisoned-lock and injected-append-failure tests run over all six HandleKinds (File, Event, Mutex, Pipe, Socket, JobObject).
- Ordering check: first `strict_append(` call at supervisor.rs line 2243; first broker call (`handle_event_request(` dispatch) at line 2285, `open_windows_supervisor_path` dispatch just before it (~2275).
- Gate: `cargo fmt --all -- --check` OK; `cargo clippy -p nono-sandbox-cli --all-targets -- -D warnings -D clippy::unwrap_used` clean (added a `StrictAppendFn` type alias for type_complexity). I did not run the full `--workspace --all-targets` clippy or the Linux/macOS cross gates: the change is entirely inside a Windows-only file and has no Unix cfg branches.

## Deviations
- [Rule 3] Task 1 also introduced the inner-dispatcher seam (parameter unused at that commit) so the injected-append test could compile while staying RED by assertion.
- Pinned tests: of the nine listed, only `wr01_pipe_rejects_after_prompt_on_readwrite_default_profile` and `wr01_socket_privileged_port_rejects_after_prompt_empirical` needed changes in practice (they read the last ledger line); I tightened them to assert exactly two lines, Approved first with no reject_stage. The `dispatcher_flips_*` tests run with `None` recorder and the 5-entry test's requests all succeeded in the broker, so they remained valid unchanged; the two-event contract for flipped requests is asserted by the new tests over all six kinds. I did not rewrite those tests further.

## Not proven
- Tests are unit-level against real kernel objects but no live supervised run was done. The perturbation proof (non-strict emit, emit-after-broker) is deferred to plan 16 per the plan.
- Unix capability-decision recording remains absent (OQ-2); the Phase 125 follow-up note belongs in the plan 17 disposition document, not written here.

## Known Stubs
None.

## Self-Check: PASSED
Commits 346f1578 and 43403478 exist; supervisor.rs contains "audit record could not be written" in non-test code.
