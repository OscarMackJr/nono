---
phase: 125-supervisor-approval-prompts-diagnostics-on-windows
verified: 2026-10-20T21:30:00Z
status: gaps_found
score: 5/6 must-haves verified
overrides_applied: 0
gaps:
  - truth: "Grant suggestions never propose %USERPROFILE%, home, or drive roots (ROADMAP SC3 / APPR-04)"
    status: failed
    reason: >
      The Windows launch-coverage hint in the core library only refuses a FILESYSTEM root parent.
      For an uncovered executable or interpreter that sits directly in the home directory,
      C:\Users, %APPDATA% or %LOCALAPPDATA%, it suggests `--read <that directory>`. That is a
      home or app-data root grant, shown to the user in the launch-refusal error on every live
      Windows `nono run`. The class test allowlists this site with the guard token
      `is_filesystem_root(`, which is narrower than the class rule (home, C:\Users, AppData,
      protected roots). The allowlist reason ("least-privilege read of a non-root parent") is
      false for those parents. Placement is right; the predicate is too narrow.
    artifacts:
      - path: "crates/nono/src/sandbox/windows.rs"
        issue: "launch_coverage_hint (lines 440-447) emits `--read {parent}` whenever the parent is not a drive/UNC root; callers at lines 2658 and 2675 put it in the UnsupportedPlatform error text"
      - path: "crates/nono-cli/src/query_ext.rs"
        issue: "SUGGESTION_SITES allowlist entry for nono/src/sandbox/windows.rs `--read {}` (around line 3189) accepts the site based on is_filesystem_root alone"
      - path: "crates/nono/src/sandbox/windows.rs"
        issue: "launch_hint_non_root_suggests_read_not_allow (line 4801) only uses a %TEMP% tempdir parent; no test puts the executable directly in home or AppData"
    missing:
      - "Make the hint policy-free AND class-safe: always suggest `--read-file <exe>` (least privilege; needs no knowledge of home), or have the CLI replace the hint through the query_ext choke point before printing"
      - "Add a test with the executable directly under a home-like and an AppData-like parent, asserting the hint is never `--read <parent>` for them"
      - "Correct the class-test allowlist entry so its guard token proves the class rule, not only the filesystem-root rule"
human_verification:
  - test: "HUMAN-UAT rows 1-11 in 125-HUMAN-UAT.md (all OUTSTANDING)"
    expected: "As written per row: live type-ahead discard on conhost/Windows Terminal/Unix tty, shared-console residual, NoPty pump, Unix prompt visual, macOS runtime, socket_access_run.rs with python, CR-03 child console injection, CONOUT$ visibility, non-ASCII prompt rendering"
    why_human: "Need a live console, a real tty, a macOS host, or a confined child probing WriteConsoleInputW. None of these can be checked by grep or by unit tests on this host"
---

# Phase 125: Supervisor Approval, Prompts, Diagnostics on Windows Verification Report

**Phase Goal:** Capability-approval prompts are robust against accidental confirmation and lost output, and denial guidance never steers users to over-broad grants.
**Verified:** 2026-10-20T21:30:00Z (HEAD 12a25fe1)
**Status:** gaps_found
**Re-verification:** No, initial verification

## Goal Achievement

### Observable Truths

| # | Truth | Status | Evidence |
|---|-------|--------|----------|
| 1 | Keystrokes queued before a prompt is armed cannot confirm it, with a Windows console-mode guard (SC1, APPR-01) | VERIFIED (code). Live behaviour is a human item | `terminal_prompt.rs:45-57` `run_consent_prompt`: arm, notice, delay, `discard_pending_input`, one prompt write, read; every step uses `?`, so it fails closed. `WindowsConsole::arm` (576-591) uses `SetConsoleMode(guarded_mode)` and records `saved` only after it succeeds. `discard_pending_input` (601-608) calls `FlushConsoleInputBuffer` on CONIN$ opened read+write. `Drop` restores the mode. `terminal_approval.rs:44,55,65` reads only through `read_consent_line` and `is_affirmative_response`, and Enter declines. Test `queued_yes_before_arm_is_discarded` ran and passed |
| 2 | Approval ids are unique under concurrency (SC2, APPR-02) | VERIFIED | `nono/src/supervisor/aipc_sdk.rs:329` makes a 128-bit `getrandom` id. `exec_strategy.rs:4478` combines a timestamp with an atomic counter. `request_ids.rs:30` `check_and_record` is shared by Unix (`exec_strategy.rs:3921`) and Windows (`exec_strategy_windows/supervisor.rs:2116`, after the token check). It is fail-closed at 4096 (operator-accepted). `request_ids_unique_under_concurrency` ran and passed |
| 3 | Grant suggestions never propose %USERPROFILE%, home, or drive roots (SC3, APPR-04) | FAILED (BLOCKER) | The CLI surfaces hold (truth 6). The core Windows launch hint `nono/src/sandbox/windows.rs:440-447` gives `--read C:\Users\<me>` for an uncovered `C:\Users\<me>\tool.exe`, and `--read %APPDATA%` for an exe directly in Roaming. `is_filesystem_root` returns false for `Prefix, RootDir, Normal` paths, so only drive and UNC roots are refused. Reached from `exec_strategy_windows/mod.rs:523` through `Sandbox::validate_windows_launch_paths`. See Gaps |
| 4 | PTY/ConPTY output is handed off around the prompt, so neither prompt nor child output is lost (APPR-03) | VERIFIED (code). Live behaviour is a human item | Windows: `start_logging` writes through `global_gate().write_child_output` (`supervisor.rs:858`). The stdin pumps register a `PumpToken`, park on `prompt_active`, and confirm with `ack_parked` (1092, 2620-2626, 2733-2740). `OutputGate` is bounded at 64 KiB. Unix: `request_approval_with_relay_paused` (`exec_strategy.rs:3890`) is used by both loops and by the seccomp path (`supervisor_linux.rs:621`), with `pause_terminal_for_prompt`/`resume_terminal_after_prompt` in `pty_proxy.rs:818,854` |
| 5 | Denial rendering stays CLI-side per ADR-86 D-02 and uses diagnostic_code()/remediation() (APPR-04 second clause) | VERIFIED | `diagnostic/mod.rs:10-16`: the formatter is `cfg(not(windows))`, and no Windows footer was added (DEFER is recorded). The core changes are policy-free (`is_filesystem_root`, `scan_covering`). `main.rs:320` uses `e.remediation()` |
| 6 | Every CLI grant-writing surface goes through the one query_ext choke point: learn.rs, learn_windows.rs, why_runtime.rs, formatter, profile-save. Checked for placement, predicate width, and class coverage across the Unix and Windows mirrors | VERIFIED | Details below |

**Score:** 5/6 truths verified

### Choke-point audit (requested focus)

**Placement**
- `query_path_avoiding` (`query_ext.rs:207`) calls `decide_grant(canonical)` and emits only `decision.flag_string()`.
- `why_runtime.rs:334` routes Windows `nono why` through `query_path_avoiding` with the deny paths that are not enforced. A deny rule that the target contains, or that contains the target, suppresses the flag (WR-02).
- `learn.rs:1653` classifies the raw accesses BEFORE `minimize_learned_entries`, then checks the merged set again (1669).
- `learn_windows.rs:713` sends ETW paths through `grantable_targets`. `is_file` comes from `path.is_file()`, so a missing path becomes a non-widened directory entry of the exact path.
- The six learn sets are private (`learn.rs:44-55`). Their only writer is `grant_set_mut`, which is reached only from `record_observed`.
- Formatter sites (1026/1032, 1565, 2116, 2172, 2238, 2255) all use `decide_grant`/`decide_existing_grant`/`remediation_grant_decision`.
- `profile_save_runtime.rs:632` keys the map by the decision's canonical target.
- `formatter.rs:828` emits `--allow-cwd` only after `observed_hint_points_to_ungranted_cwd`, which refuses a sensitive-root cwd.

**Predicate width**
- `check_target`/`is_sensitive_root_dir` (`query_ext.rs:1148-1169, 1292-1324`) refuse a directory equal to or CONTAINING a filesystem, home, AppData or extra root, plus protected overlap in both directions.
- Unresolved `..`, a dangling symlink leaf (`is_unresolved_symlink`, committed in b0c14ee6 and identical to the round3-wip patch), unresolved roots, and an empty path are all refused.
- A UNC path is never canonicalized, so the check cannot trigger an SMB connection.
- Comparison is by component, lower-cased on Windows, with the verbatim prefix stripped. String `starts_with` is never used.
- File targets are not root-checked, by design. A file is never a root grant.

**Class coverage**
- `grant_sites_route_through_choke_point` scans `nono-cli/src`, `nono/src`, `nono-proxy/src`, `nono-shell-broker/src` and `bindings/c/src`. It checks a flag-shape detector, per-site choke-point tokens, a learn sink rule, a ban on bypassing private primitives, and profile-save ordering.
- It ran and passed, together with its permanent synthetic perturbation tests (`learn_sink_check_rejects_raw_set_writes`, `grant_flag_detector_sees_every_formatting_shape`).
- The one class hole is an allowlist entry: core `sandbox/windows.rs`, which is outside the choke point because the library is policy-free. Its guard proves only the filesystem-root rule (truth 3).

**Perturbation evidence sufficiency (round 3)**
RED-before-fix logs plus permanent synthetic detector tests are acceptable evidence for the class tests. The synthetic cases re-run on every build, which is stronger than a one-off edit-and-restore. Two weaker spots:
- WR-04's RED exists only in the pre-reboot record.
- D-26 ProtectedState/Unresolvable are covered only through the pure helper.

Both are informational, not gaps. The code for each was read and matches the claim.

### Required Artifacts

| Artifact | Expected | Status | Details |
|----------|----------|--------|---------|
| `crates/nono-cli/src/terminal_prompt.rs` | Guarded consent helper, Windows console, OutputGate, PromptSession | VERIFIED | Substantive (1792 lines). Wired from terminal_approval, output.rs, rollback_ui, learn/profile runtimes |
| `crates/nono-cli/src/query_ext.rs` | Grant choke point, refusal reasons, class test | VERIFIED | See audit |
| `crates/nono-cli/src/request_ids.rs` | Shared replay cache | VERIFIED | Used by both dispatchers |
| `crates/nono-cli/src/learn.rs`, `learn_windows.rs` | Choke-point-only learn sets, NOT GRANTED section, `not_granted` JSON | VERIFIED | `learn.rs:105-136, 218-231, 328-341` |
| `crates/nono-cli/src/why_runtime.rs` | Deny-aware why, error propagation (#1554/#1556/#1751) | VERIFIED | `path_verdict` 307-370 |
| `crates/nono/src/sandbox/windows.rs` | D-27 least-privilege launch hint | PARTIAL | Drive root fixed. Home/AppData parent not covered (gap) |

### Key Link Verification

| From | To | Via | Status |
|------|----|-----|--------|
| terminal_approval.rs | terminal_prompt::read_consent_line | direct call | WIRED |
| Windows supervisor start_logging | OutputGate | `write_child_output` | WIRED |
| Windows stdin pumps | PromptSession park handshake | `register_input_pump`/`ack_parked` | WIRED |
| Unix/Windows dispatchers | request_ids::check_and_record | direct call | WIRED |
| why_runtime | query_path_avoiding | direct call with deny_paths | WIRED |
| learn.rs / learn_windows.rs | classify_observed_accesses / grantable_targets -> record_observed | direct call | WIRED |
| core launch hint | query_ext choke point | none (policy-free core) | NOT_WIRED: the class rule is not applied (gap) |

### Behavioral Spot-Checks

| Behavior | Command | Result | Status |
|----------|---------|--------|--------|
| Full CLI bin suite (Windows) | `cargo test -p nono-sandbox-cli --bin nono` | 2106 passed, 9 failed, 2 ignored. The 9 failures are exactly the accepted baseline names | PASS (baseline) |
| Class and consent tests | `cargo test -p nono-sandbox-cli --bin nono -- grant_sites_route_through_choke_point learn_sink_check grant_flag_detector unenforced_deny_inside queued_yes_before_arm` | 5 run, 5 passed | PASS |
| Core hint and id tests | `cargo test -p nono-sandbox --lib -- launch_hint request_ids_unique` | 3 run, 3 passed (fixtures use %TEMP%, not home) | PASS |
| Format | `cargo fmt --all -- --check` | exit 0 | PASS |

Not re-run here: cross/zig clippy and `cross test`. Those are cited from 125-REVIEW-FIX-3.md and match the accepted baselines.

### Probe Execution

None declared for this phase. Skipped.

### Requirements Coverage

| Requirement | Description | Status | Evidence |
|-------------|-------------|--------|----------|
| APPR-01 | Type-ahead cannot confirm; Windows console-mode guard | SATISFIED (live check pending) | Truth 1 |
| APPR-02 | Unique approval ids | SATISFIED | Truth 2 |
| APPR-03 | Output hand-off around the prompt | SATISFIED (live check pending) | Truth 4 |
| APPR-04 | No over-broad grant suggestions; ADR-86 D-02 | BLOCKED (partial) | Truth 3 fails on the core Windows launch hint. Truths 5 and 6 hold |

No orphaned requirements: REQUIREMENTS.md maps only APPR-01..04 to Phase 125.

### Anti-Patterns Found

| File | Line | Pattern | Severity | Impact |
|------|------|---------|----------|--------|
| crates/nono/src/sandbox/windows.rs | 440-447 | Hint predicate narrower than the class rule | BLOCKER | SC3 violated for executables directly in home/AppData |
| crates/nono-cli/src/learn.rs | 433-454 | Learned profile auto-adds `bypass_protection` for sensitive paths | Info | Pre-existing (e168dd6b, Phase 36). Not introduced here, but worth a later look |
| .planning/phases/125-.../round3-wip-WR04.patch | n/a | Stale WIP patch, identical to committed b0c14ee6 | Info | Can be deleted. Left untracked |

There are no unreferenced TBD/FIXME/XXX debt markers in the files reviewed.

### Human Verification Required

All 11 rows in `125-HUMAN-UAT.md` are OUTSTANDING and stay human items. That includes row 9 (CR-03 child-to-prompt console injection on shared-console arms) and row 11 (non-ASCII consent prompt on a live console). Row 9 matters most: if a confined child can call `WriteConsoleInputW("y\r")` after the flush, SC1's intent is defeated on the BrokerLaunch/direct arms. That cannot be decided from code.

### Gaps Summary

There is one gap, and it is a predicate-width failure, not a placement failure. Every CLI grant surface is correctly behind the choke point, and the class test passes. The core Windows launch-coverage hint sits outside the choke point because the library is policy-free. D-27 widened its rule only to filesystem roots, so a home or AppData parent still produces `--read <home>` in a user-visible error.

The fix is small and stays policy-free: always suggest `--read-file <exe>`. Then correct the class-test allowlist guard and add a home-parent test.

Phase 126 (WPATH) does not cover this. If the operator considers D-27's scope a deliberate acceptance, record an override:

```yaml
overrides:
  - must_have: "Grant suggestions never propose %USERPROFILE%, home, or drive roots"
    reason: "Core launch hint is policy-free (D-27); home/AppData parent case accepted until <phase>"
    accepted_by: "Oscar Mack Jr"
    accepted_at: "<ISO timestamp>"
```

---

_Verified: 2026-10-20T21:30:00Z_
_Verifier: Claude (gsd-verifier)_
