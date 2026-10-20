---
phase: 125-supervisor-approval-prompts-diagnostics-on-windows
verified: 2026-10-20T21:30:00Z
re_verified: 2026-10-20T21:10:00Z
status: human_needed
score: 6/6 must-haves verified
overrides_applied: 0
re_verification:
  previous_status: gaps_found
  previous_score: 5/6
  gaps_closed:
    - "Grant suggestions never propose %USERPROFILE%, home, or drive roots (SC3 / APPR-04): the core Windows launch-coverage hint now always names the exact file (a7b11b97)"
  gaps_remaining: []
  regressions: []
human_verification:
  - test: "HUMAN-UAT rows 1-11 in 125-HUMAN-UAT.md (all OUTSTANDING)"
    expected: "As written per row: live type-ahead discard on conhost/Windows Terminal/Unix tty, shared-console residual, NoPty pump, Unix prompt visual, macOS runtime, socket_access_run.rs with python, CR-03 child console injection (row 9), CONOUT$ visibility, non-ASCII prompt rendering (row 11)"
    why_human: "Need a live console, a real tty, a macOS host, or a confined child probing WriteConsoleInputW. None of these can be checked by grep or by unit tests on this host"
---

# Phase 125: Supervisor Approval, Prompts, Diagnostics on Windows Verification Report

**Phase Goal:** Capability-approval prompts are robust against accidental confirmation and lost output, and denial guidance never steers users to over-broad grants.
**Verified:** 2026-10-20T21:30:00Z (HEAD 12a25fe1)
**Re-verified:** 2026-10-20 after gap closure (HEAD a7b11b97)
**Status:** human_needed
**Re-verification:** Yes. The initial run was gaps_found at 5/6, with SC3 failing on the core Windows launch hint. The gap is now closed and nothing regressed.

## Re-verification: SC3 / APPR-04 after a7b11b97

I read the code myself and did not rely on the fixer's report.

**Fix**
- `crates/nono/src/sandbox/windows.rs:413-415`: `launch_coverage_hint` is now only `format!("--read-file {}", path.display())`. It no longer branches on the parent.
- Both callers, the program check (2626) and the interpreter check (2643), use it unchanged.
- `is_filesystem_root` and its test are gone, and nothing else referenced them.

**No widening left on any Windows launch or coverage path**
- I grepped the production part of `windows.rs`, plus `nono-cli/src/exec_strategy_windows`, the `*windows*.rs` CLI files, `nono/src/sandbox` and `nono-shell-broker/src`, for grant-flag literals followed by a value.
- The only production hit is line 414. Every other hit is a test assertion.
- The `.parent()` call at line 470 computes an AppData root for policy. It is not a hint.
- The execution-directory refusal text is static and carries no path.

**The class test would catch a reintroduced `--read {}`**
- `flag_site_violations` (`query_ext.rs:3308`) flags every scanned production line where `formats_grant_flag` matches. Rule 3 matches `--read {`.
- A matched line is accepted only if it contains an allowlisted marker for its file.
- The only `windows.rs` entry left is `--read-file {}` (guard: None, exact-path echo, `query_ext.rs:3128-3131`). The line `format!("--read {}", parent.display())` does not contain that substring, so it would be reported as an "unlisted grant-flag suggestion site".
- The reverse check also fails if the `--read-file {}` entry stops matching a real site.

**Residual (informational, not a gap)**
The allowlist is text-based. A future `format!("--read-file {}", parent.display())` would match the exact-echo marker and be accepted. That residual is covered at behaviour level by:
- `launch_hint_never_widens_to_home_or_appdata_parent`, which puts the exe directly in `C:\Users\<probe>`, `...\AppData\Roaming` and `...\AppData\Local`, as both program and interpreter. It asserts the exact `--read-file <exe>` and no `--read <parent>`.
- `launch_hint_non_root_suggests_read_file_not_parent`.

**Tests run here**

| Command | Result |
|---|---|
| `cargo test -p nono-sandbox --lib -- launch_hint validate_launch_paths` | 9 run, 9 passed, including the new home/AppData test, the renamed `..._read_file_not_parent`, and `validate_launch_paths_refuses_uncovered_interpreter` |
| `cargo test -p nono-sandbox-cli --bin nono -- grant_sites_route_through_choke_point grant_flag_detector` | 2 run, 2 passed |

**Evidence I did not re-run**
- The RED run before the fix, recorded in the commit message and reported by the orchestrator: "Add coverage with `--read C:\Users\nono-hint-probe-user`".
- The orchestrator's gates: full lib 963/0, `--bin nono` 2106 passed with the 9 baseline failures, and cross and zig clippy with only the 3 `boundary_pointer_banner` errors.

## Goal Achievement

### Observable Truths

| # | Truth | Status | Evidence |
|---|-------|--------|----------|
| 1 | Keystrokes queued before a prompt is armed cannot confirm it, with a Windows console-mode guard (SC1, APPR-01) | VERIFIED (code). Live behaviour is a human item | `terminal_prompt.rs:45-57` `run_consent_prompt`: arm, notice, delay, `discard_pending_input`, one prompt write, read; every step uses `?`, so it fails closed. `WindowsConsole::arm` uses `SetConsoleMode(guarded_mode)` and records `saved` only after it succeeds. `discard_pending_input` calls `FlushConsoleInputBuffer` on CONIN$ opened read+write. `Drop` restores the mode. `terminal_approval.rs:44,55,65` reads only through `read_consent_line` and `is_affirmative_response`, and Enter declines. `queued_yes_before_arm_is_discarded` ran and passed |
| 2 | Approval ids are unique under concurrency (SC2, APPR-02) | VERIFIED | `nono/src/supervisor/aipc_sdk.rs:329` makes a 128-bit `getrandom` id. `exec_strategy.rs:4478` combines a timestamp with an atomic counter. `request_ids.rs:30` `check_and_record` is shared by Unix (`exec_strategy.rs:3921`) and Windows (`exec_strategy_windows/supervisor.rs:2116`, after the token check). It is fail-closed at 4096 (operator-accepted). `request_ids_unique_under_concurrency` ran and passed |
| 3 | Grant suggestions never propose %USERPROFILE%, home, or drive roots (SC3, APPR-04) | VERIFIED (re-verification) | The CLI surfaces go through the choke point (truth 6). The core Windows launch hint now always names the exact file (`windows.rs:413-415`). See the re-verification section |
| 4 | PTY/ConPTY output is handed off around the prompt, so neither prompt nor child output is lost (APPR-03) | VERIFIED (code). Live behaviour is a human item | Windows: `start_logging` writes through `global_gate().write_child_output` (`supervisor.rs:858`). The stdin pumps register a `PumpToken`, park on `prompt_active`, and confirm with `ack_parked`. `OutputGate` is bounded at 64 KiB. Unix: `request_approval_with_relay_paused` (`exec_strategy.rs:3890`) is used by both loops and by the seccomp path (`supervisor_linux.rs:621`) |
| 5 | Denial rendering stays CLI-side per ADR-86 D-02 and uses diagnostic_code()/remediation() (APPR-04 second clause) | VERIFIED | `diagnostic/mod.rs:10-16`: the formatter is `cfg(not(windows))`, and no Windows footer was added (DEFER is recorded). The core changes are policy-free. `main.rs:320` uses `e.remediation()` |
| 6 | Every CLI grant-writing surface goes through the one query_ext choke point: learn.rs, learn_windows.rs, why_runtime.rs, formatter, profile-save. Checked for placement, predicate width, and class coverage across the Unix and Windows mirrors | VERIFIED | Details below |

**Score:** 6/6 truths verified

### Choke-point audit (requested focus)

**Placement**
- `query_path_avoiding` (`query_ext.rs:207`) calls `decide_grant(canonical)` and emits only `decision.flag_string()`.
- `why_runtime.rs:334` routes Windows `nono why` through `query_path_avoiding` with the deny paths that are not enforced (WR-02).
- `learn.rs:1653` classifies the raw accesses BEFORE `minimize_learned_entries`, then checks the merged set again (1669).
- `learn_windows.rs:713` sends ETW paths through `grantable_targets`.
- The six learn sets are private. Their only writer is `grant_set_mut`, which is reached only from `record_observed`.
- Formatter sites all use `decide_grant`/`decide_existing_grant`/`remediation_grant_decision`.
- `profile_save_runtime.rs:632` keys the map by the decision's canonical target.
- `--allow-cwd` is emitted only after a sensitive-root cwd check.

**Predicate width**
- The choke point refuses a directory equal to or CONTAINING a filesystem, home, AppData or extra root, plus protected overlap in both directions.
- Unresolved `..`, a dangling symlink leaf (b0c14ee6, identical to the round3-wip patch), unresolved roots, and an empty path are all refused.
- Comparison is by component, lower-cased on Windows, with the verbatim prefix stripped. A UNC path is never canonicalized.
- The core launch hint, which sits outside the choke point because the library is policy-free, now has no widening at all.

**Class coverage**
- `grant_sites_route_through_choke_point` scans `nono-cli/src`, `nono/src`, `nono-proxy/src`, `nono-shell-broker/src` and `bindings/c/src`. It ran and passed, together with its permanent synthetic perturbation tests.

**Perturbation evidence sufficiency (round 3)**
RED-before-fix logs plus permanent synthetic detector tests are acceptable evidence. Two weaker spots:
- WR-04's RED exists only in the pre-reboot record.
- D-26 ProtectedState/Unresolvable are covered only through the pure helper.

Both are informational. The code was read and matches the claim.

### Required Artifacts

| Artifact | Expected | Status | Details |
|----------|----------|--------|---------|
| `crates/nono-cli/src/terminal_prompt.rs` | Guarded consent helper, Windows console, OutputGate, PromptSession | VERIFIED | Wired from terminal_approval, output.rs, rollback_ui, learn/profile runtimes |
| `crates/nono-cli/src/query_ext.rs` | Grant choke point, refusal reasons, class test | VERIFIED | See audit |
| `crates/nono-cli/src/request_ids.rs` | Shared replay cache | VERIFIED | Used by both dispatchers |
| `crates/nono-cli/src/learn.rs`, `learn_windows.rs` | Choke-point-only learn sets, NOT GRANTED section, `not_granted` JSON | VERIFIED | |
| `crates/nono-cli/src/why_runtime.rs` | Deny-aware why, error propagation | VERIFIED | |
| `crates/nono/src/sandbox/windows.rs` | Least-privilege launch hint (D-27, gap closure) | VERIFIED | Always `--read-file <exe>` (a7b11b97) |

### Key Link Verification

| From | To | Via | Status |
|------|----|-----|--------|
| terminal_approval.rs | terminal_prompt::read_consent_line | direct call | WIRED |
| Windows supervisor start_logging | OutputGate | `write_child_output` | WIRED |
| Windows stdin pumps | PromptSession park handshake | `register_input_pump`/`ack_parked` | WIRED |
| Unix/Windows dispatchers | request_ids::check_and_record | direct call | WIRED |
| why_runtime | query_path_avoiding | direct call with deny_paths | WIRED |
| learn.rs / learn_windows.rs | classify_observed_accesses / grantable_targets -> record_observed | direct call | WIRED |
| core launch hint | (no choke point needed) | exact-path echo only | SAFE BY CONSTRUCTION |

### Behavioral Spot-Checks

| Behavior | Command | Result | Status |
|----------|---------|--------|--------|
| Full CLI bin suite (Windows, initial run at 12a25fe1) | `cargo test -p nono-sandbox-cli --bin nono` | 2106 passed, 9 failed, 2 ignored. The 9 failures are exactly the accepted baseline | PASS (baseline) |
| Class and consent tests | `cargo test -p nono-sandbox-cli --bin nono -- grant_sites_route_through_choke_point learn_sink_check grant_flag_detector unenforced_deny_inside queued_yes_before_arm` | 5 run, 5 passed | PASS |
| Launch hint (re-verification at a7b11b97) | `cargo test -p nono-sandbox --lib -- launch_hint validate_launch_paths` | 9 run, 9 passed | PASS |
| Class test (re-verification) | `cargo test -p nono-sandbox-cli --bin nono -- grant_sites_route_through_choke_point grant_flag_detector` | 2 run, 2 passed | PASS |
| Format | `cargo fmt --all -- --check` (initial run) | exit 0 | PASS |

Not run by the verifier: cross/zig clippy and `cross test`. Those are cited from 125-REVIEW-FIX-3.md and the orchestrator's a7b11b97 gates, and match the accepted baselines.

### Probe Execution

None declared for this phase. Skipped.

### Requirements Coverage

| Requirement | Description | Status | Evidence |
|-------------|-------------|--------|----------|
| APPR-01 | Type-ahead cannot confirm; Windows console-mode guard | SATISFIED (live check pending) | Truth 1 |
| APPR-02 | Unique approval ids | SATISFIED | Truth 2 |
| APPR-03 | Output hand-off around the prompt | SATISFIED (live check pending) | Truth 4 |
| APPR-04 | No over-broad grant suggestions; ADR-86 D-02 | SATISFIED | Truths 3, 5, 6 |

No orphaned requirements: REQUIREMENTS.md maps only APPR-01..04 to Phase 125.

### Anti-Patterns Found

| File | Line | Pattern | Severity | Impact |
|------|------|---------|----------|--------|
| crates/nono/src/sandbox/windows.rs | 2626, 2643 | Local still named `parent_hint` though it now holds the exact file | Info | Cosmetic |
| crates/nono-cli/src/query_ext.rs | 3128-3131 | Text marker `--read-file {}` cannot tell `path` from `parent` | Info | Covered by the behaviour test `launch_hint_never_widens_to_home_or_appdata_parent` |
| crates/nono-cli/src/learn.rs | 433-454 | Learned profile auto-adds `bypass_protection` for sensitive paths | Info | Pre-existing (e168dd6b, Phase 36), outside this phase |
| .planning/phases/125-.../round3-wip-WR04.patch | n/a | Stale WIP patch, identical to committed b0c14ee6 | Info | Can be deleted. Left untracked |

There are no unreferenced TBD/FIXME/XXX debt markers in the files reviewed.

### Human Verification Required

All 11 rows in `125-HUMAN-UAT.md` are OUTSTANDING and stay human items. That includes row 9 (CR-03 child-to-prompt console injection on shared-console arms) and row 11 (non-ASCII consent prompt on a live console). Row 9 matters most: if a confined child can call `WriteConsoleInputW("y\r")` after the flush, SC1's intent is defeated on the BrokerLaunch/direct arms. That cannot be decided from code.

### Gaps Summary

There are no remaining gaps.

The one initial gap was a predicate-width failure in the core Windows launch-coverage hint: `--read <home/AppData parent>`. It is closed by a7b11b97. The hint now always names the exact file. The class-test allowlist no longer accepts a parent-form `--read {}` in `windows.rs`, and a behaviour test pins home, Roaming and Local parents for both the program and the interpreter.

The phase is waiting only on the live-host checks in HUMAN-UAT.

---

_Verified: 2026-10-20T21:30:00Z; re-verified 2026-10-20 after a7b11b97_
_Verifier: Claude (gsd-verifier)_
