---
phase: 123-pack-profile-snapshot-and-audit-integrity
verified: 2026-10-17T00:00:00Z
status: human_needed
score: 3/3 roadmap success criteria verified; 6/6 requirements delivered (with accepted deferrals)
overrides_applied: 0
gaps: []
human_verification:
  - test: "WR-04 decision: $WORKDIR-anchored hook scripts are agent-writable and run unsandboxed (user/project profiles)"
    expected: "Operator picks: pin a sha256 on workdir-anchored hooks (fixer's recommendation), drop the form, or restrict to before-hooks plus pinning"
    why_human: "Open security finding (skipped by the fixer); each option changes the D-15 contract"
  - test: "Windows redaction gap: profile and user redaction extras are ignored for Windows session metadata"
    expected: "Operator accepts the gap or schedules a Windows SupervisorConfig change. No ROADMAP phase currently owns it"
    why_human: "Scope and risk decision. Under-redaction is limited to user-added extras; secure defaults still apply"
  - test: "Run the Unix-cfg rows on a Unix host: profile_save_failure_preserves_child_exit_code, the chmod-000 case of restore_never_deletes_files_the_baseline_could_not_read, and the CR-01 / WR-07 restore paths"
    expected: "Pass on Linux and macOS"
    why_human: "Only source scans and cross clippy (compile-level) have been run; nothing was executed on Unix"
  - test: "Hand-verify the control-flow fixes the fixer flagged: CR-01 (restore ordering), WR-02 (staged finalization), WR-06 (pack verification for link-backed bases), WR-07 (manifest.unreadable restore semantics)"
    expected: "Real pulled pack with an extends link verifies end to end. A restore with an unreadable entry reports PartialRestore and deletes nothing under it"
    why_human: "The fixer marks these 'requires human verification'. The full CLI suite does not exercise the WR-06 path end to end"
---

# Phase 123: Pack, Profile, Snapshot, and Audit Integrity - Verification

**Goal:** Path-shaped and parse-shaped inputs fail closed, and audit/approval ordering guarantees hold.
**Re-verification:** No (initial). **Status: human_needed.** No requirement is undelivered.

## Roadmap success criteria

| # | Criterion | Status | Evidence (read in the code) |
|---|-----------|--------|-----------------------------|
| 1 | `nono pull ../..` rejected, install dir proven inside the store | VERIFIED | `package.rs`: `validate_package_component` (alphanumeric, `-`, `_`, `.` only; no leading `.`, no trailing `.` or space; reserved device names). `package_install_dir` calls it on both components and then `contained_install_dir`. That proves exactly two `Normal` components and canonical `Path::starts_with` under the canonical store. WR-01 adds `require_exact_dir_entry` to the removal path. |
| 2 | Dir-size errors surfaced, not under-counted. Snapshot walk never leaves the root via a link or junction | VERIFIED | `state_paths.rs`: `DirSize` counts unreadable entries, and plan 10 refuses size-based deletion on an unknown size. `undo/snapshot.rs` `walk_tracked` uses `WalkDir.follow_links(false)`, `is_link_or_reparse` on the root and every entry, and `skip_current_dir` on reparse directories. WR-07 records unreadable paths in `manifest.unreadable`, and restore refuses to delete under them. |
| 3 | Failed ledger append gives a distinct non-zero exit. Golden vectors fail on any `AuditEventPayload` shape change, including fork variants | VERIFIED | `supervised_runtime.rs`: `FINALIZATION_FAILURE_EXIT_CODE = 74`, applied only when the child exited 0. `exec_strategy_windows/supervisor.rs`: `strict_append` is invoked before the broker call, and an Err flips the decision to Denied. `audit.rs`: `audit_event_payload_golden_vectors` and `every_payload_variant_has_a_vector` include `PolicyOverrideApplied`. WR-03 latches the recorder after the first failed write. |

## Requirements

| ID | Status | Note |
|----|--------|------|
| INTEG-01 | SATISFIED | See criterion 1. |
| INTEG-02 | SATISFIED | `DirSize` plus the consumers. |
| INTEG-03 | SATISFIED | `link.rs` plus `walk_tracked`. Non-symlink reparse placeholders are covered by an attribute unit test only. |
| INTEG-04 | SATISFIED on Windows. Unix recording is an accepted deferral | The fork has no Unix capability-decision recorder. This is routed to Phase 125 (Operator OQ-2), and Phase 125 declares a dependency on Phase 123 audit ordering. |
| INTEG-05 | SATISFIED | INTEG-05 in REQUIREMENTS.md is the golden-vector requirement (#1603), not redaction. The caller's "INTEG-05 redaction" gap is really INTEG-06 / #1917, see below. |
| INTEG-06 | SATISFIED (14 PRs dispositioned per symbol in `123-INTEG06-DISPOSITIONS.md`) | Absorbed, adapted, already-present, or skipped, each with a reason. |

## Known gaps classification

| Gap | Classification |
|-----|----------------|
| Windows ignores profile and user redaction extras (`ScrubPolicy::secure_default()`, no `redaction_policy` in the Windows `SupervisorConfig`; confirmed at `exec_strategy_windows/mod.rs:1221-1236`) | Does NOT defeat INTEG-05, which is golden vectors. It is a partial delivery of #1917 under INTEG-06 on Windows: the secure defaults still redact, and only user-added extras are missed. It is unowned by any later phase, so it needs an operator accept or a scheduled fix (WARNING, human decision). |
| INTEG-04 row 11b: a swallowed `strict_append` error is not caught by any test | Accepted. I read the production closure and it propagates `Err` through `.map_err`. This is a test-coverage hole, not a behaviour hole. |
| WR-04: `$WORKDIR` hook scripts are agent-writable and run unsandboxed | OPEN SECURITY FINDING, not an accepted deferral. It is not an INTEG requirement failure, but it is a decision the operator must make before the milestone ships. |
| `--max-total-size` is a union with the other cleanup limits | Accepted. A deliberate divergence, documented. |
| Env credential destination matching is case-sensitive | Accepted residual, documented. Windows env names are case-insensitive, so low-severity under-merge. |
| INTEG-06 hand-offs: Phase 125 OQ-2, #1804 tty-probe half, #1692 hostname half | Accepted, with a recorded reason and owner. |
| Unix-cfg rows never executed on Unix | Accepted for now, but listed under human verification. Cross clippy (linux-gnu and apple-darwin) is recorded as clean; that covers compilation only. |
| Integration sweep timed out on `windows_run_*`. `audit_attestation` failed twice with `/bin/pwd` | Host limitation. Not re-run; not counted as evidence either way. |

## Review-fix commits (96d9dc0f..037d2595)

I read the production code for WR-01, WR-02, WR-03, WR-05 and WR-07. CR-01 and WR-06 were checked only through the tests and the library suite, not by tracing the source.

| Fix | Status |
|-----|--------|
| CR-01 | Fixed. The regression test `restore_recreates_a_tracked_file_the_session_replaced_with_a_link` passes in the library suite. |
| WR-01 | Fixed. Code present at `package.rs` `contained_install_dir_for_removal`. |
| WR-02 | Fixed. Staged `FinalizeStage` labels are present in `supervised_runtime.rs`. |
| WR-03 | Fixed. The recorder latch is in `audit.rs`. |
| WR-05 | Fixed. |
| WR-06 | Fixed, but needs a human end-to-end check. |
| WR-07 | Fixed. `walk_tracked` takes an `unreadable` vec. |
| WR-04 | Skipped. Open, see human verification. |

## Regression gate (run by me, Windows host)

- `cargo test -p nono-sandbox --lib`: 941 passed, 0 failed.
- `cargo test -p nono-sandbox-cli --bin nono`: 1949 passed, 9 failed, 2 ignored (it ran well over 1 test).
- All 9 failures are in the stated baseline. They are `audit_session::...legacy_audit_root_is_empty`, six `config::tests::*` (`nono_home_dir_falls_through_when_unset`, `nono_home_dir_rejects_non_absolute_override`, `nono_home_dir_returns_override_when_set`, `test_validated_home_falls_back_to_userprofile`, `test_validated_home_ignores_non_absolute_home_when_userprofile_exists`, `user_state_dir_uses_localappdata_on_windows`), `labels_guard::...foreign_label...` (needs SeRestorePrivilege) and `profile_cmd::...same_short_name`.
- There are no regressions. The two broker tests did not fail on this run.

## Anti-patterns

I did not run a full debt-marker scan; the claim above rests on the checks listed in this file. The one cosmetic issue is recorded in the dispositions: a run of literal spaces inside the `client_assertion` error message. The same artifact is visible in the `eprintln!` and `tracing::error!` strings at `supervisor.rs` around line 2250, which contain long space runs from line continuations. This is cosmetic only (WR-02 notes IN-01).

## Gaps summary

No requirement is undelivered. Status is human_needed because of the WR-04 operator decision, the Windows redaction acceptance, Unix execution of cfg-gated tests, and the fixer-flagged control-flow changes.

_Verifier: Claude (gsd-verifier)_
