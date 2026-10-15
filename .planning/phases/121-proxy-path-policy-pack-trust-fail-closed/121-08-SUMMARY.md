---
phase: 121-proxy-path-policy-pack-trust-fail-closed
plan: 08
subsystem: planning-audit
tags: [upst13, disposition, uncovered-window, UPSEC-03]
requires: []
provides:
  - 12-row Uncovered-Window disposition table (121-UPST13-DISPOSITION.md)
affects: [phase-122-NETH-05, phase-125-APPR-03]
key-files:
  created:
    - .planning/phases/121-proxy-path-policy-pack-trust-fail-closed/121-UPST13-DISPOSITION.md
decisions:
  - "#983 recorded as PROPOSED SKIP (fork-preserve), awaiting operator confirmation"
requirements-completed: [UPSEC-03]
metrics:
  tasks: 1
  files: 1
  completed: 2026-10-15
---

# Phase 121 Plan 08: Uncovered-Window Disposition Summary

Symbol-level disposition table for the 12 Uncovered-Window upstream commits, each checked by per-identifier grep of the fork.

## Dispositions

- ABSENT: #1538 DEFER (operator); #1497, #1428, #1392 -> NETH-05 (Phase 122); #1254 -> APPR-03 (Phase 125); #1525 SKIP on Windows (fork-native analog `read_capability_decisions_from_ledger`).
- PRESENT (no action): #1127, #1225, #1243, #1207, #1210.
- PARTIAL: #983 PROPOSED SKIP (fork-preserve), awaiting operator confirmation (pool infrastructure only; no tls_intercept).

## Re-checks

#1127 and #1210 were PARTIAL in the earlier review and are overturned to PRESENT (all added fns, tests, and the pidfd_getfd / pass-through-before-rate-limiter mechanism found). #983 PARTIAL confirmed. Minor findings: #1225 test renamed in fork; #1243 one intercept-specific test not carried.

## Evidence limits

Evidence is fixed-string grep of identifiers added by each commit plus `git show`. No code was built or run; test bodies (notably `socket_access_run.rs`) were not diffed. Self-check is not independent evidence.

## Deviations

None. Plan executed as written; no code touched. Doc contains no advisory identifiers or `.private` paths (grep counts 0); no existing file edited; STATE.md/ROADMAP.md untouched per orchestrator instruction.

## Commits

- ca3a361c: disposition table
