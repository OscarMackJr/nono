---
phase: 119-security-model-boundary-statement
plan: 03
subsystem: windows-shell-broker
tags: [windows, conpty, broker, low-integrity, supervisor, interactive-shell]

requires:
  - phase: 118-per-session-enforcement-receipts
    provides: "broker-receipt-not-written.md's carried residual item 2 (the
      unresolved nono shell render defect this plan closes)"
provides:
  - "Root cause + live fix for the nono shell interactive-render defect
    carried from the Phase 118 close-out"
  - "Regression test (windows_shell_broker_launch_delivers_keystrokes_to_confined_child)
    perturbation-proved against the pre-fix code"
affects: [119-06-boundary-page, windows-shell, exec_strategy_windows]

tech-stack:
  added: []
  patterns:
    - "Console-inheritance-only interactivity for WindowsTokenArm::BrokerLaunch
      (no ConPTY attach at the grandchild) is the sole live mechanism; a
      supervisor-side relay thread must never also read the same shared
      console"

key-files:
  created:
    - .planning/phases/119-security-model-boundary-statement/119-D10-SHELL-DEFECT-DIAGNOSIS.md
    - .planning/phases/119-security-model-boundary-statement/deferred-items.md
    - crates/nono-cli/tests/windows_shell_interactive.rs
  modified:
    - crates/nono-cli/src/exec_strategy_windows/supervisor.rs
    - crates/nono-cli/tests/common/mod.rs

key-decisions:
  - "Branch decision: FIX, not RECORD -- the defect is a fork-controlled
    missing-pump/handle-inheritance bug (a supervisor-side thread competing
    with the confined child for the shared real console), not an OS-level
    refusal, per D-10's own branch rule."
  - "Host-generality stated as an inference from code analysis (the mechanism
    is a deterministic code path, not host-state-dependent), explicitly
    flagged as UNCONFIRMED by a second-host measurement, per D-12."
  - "The plan's files_modified frontmatter (main.rs, launch.rs,
    pty_proxy_windows.rs, supervised_runtime.rs) did not include the file the
    fix actually needed (exec_strategy_windows/supervisor.rs) -- the plan's
    own <interfaces> block, unlike its frontmatter, had already anticipated
    this file as a candidate. Fixed there per Task 2's own instruction to
    follow wherever Task 1's investigation led, not the candidate list."

patterns-established:
  - "Windows interactive-shell relay code must not read the real console
    concurrently with a console-inheriting child; verify with a piped-stdio
    integration test that proves both the child's output round-trips AND the
    process does not hang"

requirements-completed: []  # BOUND-01 deliberately NOT flipped — see "Decisions Made"

duration: ~2h
completed: 2026-09-08
---

# Phase 119 Plan 03: nono shell Interactive-Render Defect Root Cause + Fix Summary

**Root-caused and fixed the carried `nono shell` Windows hang: the supervisor's own ConPTY relay
thread was stealing every keystroke from the shared real console before the confined grandchild
(which inherits that same console directly, not the ConPTY) could read it — removing the thread
lets the grandchild receive input normally, live-verified and regression-tested.**

## Performance

- **Duration:** ~2h
- **Tasks:** 2 completed
- **Files modified:** 5 (2 created docs, 1 created test, 2 modified source/test)

## Accomplishments

- Live-reproduced the carried defect at current HEAD (not trusted from stale evidence), confirming
  it still reproduces exactly as the Phase 118 close-out described.
- Named the precise root cause: `WindowsSupervisorRuntime::start_interactive_terminal_io`'s
  stdin-forwarding thread read this supervisor's own real console stdin and forwarded it into an
  orphaned ConPTY pipe, racing the confined grandchild (which inherits and needs the SAME real
  console directly, per the Phase 31 broker-console-inheritance design) for every keyboard event
  and winning almost every time.
- Established blast radius per D-12 as two separate findings: workload-generality CONFIRMED live
  (a minimal `cmd.exe` target, not engine-specific); host-generality explicitly flagged
  UNCONFIRMED (no second Windows machine this session), with the reasoning for why it is expected
  to be universal (a deterministic code-path race, not host state) stated as an inference, not a
  measurement.
- Stated the relationship to the adjacent 119-02 `GetLastError=203` finding explicitly:
  independent — different `WindowsTokenArm` (BrokerLaunch vs BrokerLaunchNoPty), different failure
  point (post-spawn I/O race vs. pre-spawn `CreateProcessW` environment failure).
- Executed the FIX branch: removed the harmful stdin-relay thread and two provably-dead companion
  threads (output relay, resize poller), keeping only the correct `SetConsoleCtrlHandler`
  registration. Zero change to token-arm selection, PTY allocation, or handle-passing plumbing to
  the broker.
- Added and perturbation-proved a regression test: reverted to pre-fix code, confirmed the test
  FAILS with the exact hang; restored the fix, confirmed the test PASSES (repeatably).

## Task Commits

1. **Task 1: Root-cause the defect and establish blast radius** - `040a01eb` (docs)
2. **Task 2: Execute the branch (FIX)** - `53512cd8` (fix)

## Files Created/Modified

- `.planning/phases/119-security-model-boundary-statement/119-D10-SHELL-DEFECT-DIAGNOSIS.md` -
  root cause, blast radius, branch decision, live verification transcript, full gate results.
- `.planning/phases/119-security-model-boundary-statement/deferred-items.md` - logs an unrelated
  pre-existing test-isolation bug discovered during verification (out of scope, not fixed).
- `crates/nono-cli/src/exec_strategy_windows/supervisor.rs` - removed the stdin-theft/output/
  resize threads from `start_interactive_terminal_io`; kept the ctrl-handler; added a detailed
  root-cause comment citing this diagnosis.
- `crates/nono-cli/tests/windows_shell_interactive.rs` - new integration test exercising
  `nono shell --shell cmd.exe` end-to-end with piped stdio; `#[ignore]`d per this suite's existing
  convention for live-console-dependent tests, run explicitly with `--ignored` during this plan.
- `crates/nono-cli/tests/common/mod.rs` - one-line doc comment update (a second file now calls
  `take_ownership_for_current_user`).

## Decisions Made

- **Branch decision: FIX** (Section 5/6 of the diagnosis artifact) — the defect is an in-process,
  fork-controlled missing-pump bug (D-10's own example category), not an OS-level refusal. This is
  distinct from, and does not reopen, the historical `STATUS_DLL_INIT_FAILED`/`0xC0000142` finding
  (`.planning/debug/resolved/nono-shell-status-dll-init-failed.md`), which remains the reason the
  grandchild is deliberately NOT attached to the ConPTY via `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE`.
- **Fixed in `exec_strategy_windows/supervisor.rs`, not the plan frontmatter's candidate files** —
  the plan's `<interfaces>` block had already named this file as a candidate for "the actual
  read/write relay loop"; the frontmatter `files_modified` list simply hadn't been updated to
  match. Task 1's investigation is what determines the fix location per Task 2's own instructions.
- **Host-generality reported as an unconfirmed inference, not a confirmed universal claim** — per
  D-12's explicit mandate to avoid the framing error that hid the macOS `setpgid` defect for
  months. The mechanism (a deterministic thread race) gives no reason to expect host-specificity,
  but that is reasoning from code, not a second-host measurement.
- **`requirements.mark-complete BOUND-01` deliberately NOT run.** The plan's own frontmatter lists
  `requirements: [BOUND-01]`, but `119-CONTEXT.md` explicitly frames the carried `nono shell`
  defect as "NOT a BOUND requirement", and this plan's branch decision was FIX (not RECORD) — so it
  produces no boundary-page content for BOUND-01's actual deliverable (the payload-blindness
  statement on `docs/cli/internals/security-boundary.mdx`, which is Plan 119-06's job). Flipping
  BOUND-01 to Complete here would misrepresent it as done before the boundary page exists — the
  same split-requirement caution already established for CORE-02/PROF-03 in this project's history.
  `REQUIREMENTS.md`'s BOUND-01 row stays `Pending`, to be closed by Plan 119-06.

## Deviations from Plan

### Auto-fixed Issues

**1. [Rule 3 - Blocking/scope-correction] Fix landed in a file the frontmatter didn't list**
- **Found during:** Task 1 (root-cause investigation)
- **Issue:** The plan's `files_modified` frontmatter listed
  `crates/nono-shell-broker/src/main.rs`, `crates/nono-cli/src/exec_strategy_windows/launch.rs`,
  `crates/nono-cli/src/pty_proxy_windows.rs`, and `crates/nono-cli/src/supervised_runtime.rs` as
  candidates, but none of them needed a change — the actual defect lived in
  `crates/nono-cli/src/exec_strategy_windows/supervisor.rs`, which the plan's own `<interfaces>`
  block (but not its frontmatter) had already anticipated as a candidate.
- **Fix:** Implemented the fix in `supervisor.rs` per Task 2's explicit instruction ("do not touch
  files Task 1 did not implicate" — Task 1 implicated this file, with named line numbers).
- **Files modified:** `crates/nono-cli/src/exec_strategy_windows/supervisor.rs`
- **Verification:** Live before/after repro, perturbation-proved regression test, full gate suite
  (see diagnosis artifact §7-8).
- **Committed in:** `53512cd8`

### Out-of-scope discoveries (logged, not fixed)

- **Pre-existing test-isolation bug**: `profile_cmd::tests::test_init_allowed_when_pack_has_same_short_name`
  writes to the real `%APPDATA%\nono\profiles\my-agent.json` (not a tempdir) and races other
  parallel tests for that path; a lost race poisons a shared `env lock` `Mutex`, cascading failures
  into 6 unrelated `config::tests::*` and 1 `audit_session` test. Verified unrelated to this plan's
  change (isolated re-runs of each test pass). Logged to `deferred-items.md`, not fixed here (files
  outside this plan's scope).

## Known Stubs

None.

## Threat Flags

None. This plan's change removes a Windows-supervisor-side background thread and adds no new
network endpoint, auth path, file-access pattern, or schema change at a trust boundary. The
`threat_model` block's own disposition (accept-or-mitigate, DoS-of-the-feature-itself, not a
security bypass) is satisfied by the FIX branch with a regression test, per the plan's own
mitigation-plan wording.

## Self-Check: PASSED

- `.planning/phases/119-security-model-boundary-statement/119-D10-SHELL-DEFECT-DIAGNOSIS.md` — FOUND
- `.planning/phases/119-security-model-boundary-statement/deferred-items.md` — FOUND
- `crates/nono-cli/tests/windows_shell_interactive.rs` — FOUND
- `crates/nono-cli/src/exec_strategy_windows/supervisor.rs` diff — FOUND (149 lines changed)
- Commit `040a01eb` — FOUND in `git log`
- Commit `53512cd8` — FOUND in `git log`
- `cargo build --workspace` — clean
- `cargo clippy --workspace --all-targets --all-features -- -D warnings -D clippy::unwrap_used` — clean
- `cargo fmt --all -- --check` — clean
- `cargo test -p nono-sandbox-cli --test windows_shell_interactive -- --ignored` — 1 passed, 0 failed
- `cargo test -p nono-sandbox-cli --bin nono` — 1738 passed / 9 failed (all 9 verified pre-existing
  and unrelated; see `deferred-items.md`)
