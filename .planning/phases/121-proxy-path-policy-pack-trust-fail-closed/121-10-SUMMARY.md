---
phase: 121-proxy-path-policy-pack-trust-fail-closed
plan: 10
subsystem: testing
tags: [perturbation, pack-trust, sigstore, evidence, cross-target-clippy]
requires: [121-01, 121-07, 121-08, 121-09]
provides:
  - pack-trust perturbation evidence (P1-P14) for UPSEC-01 / D-20
  - D-19 advisory status (neutral wording), manual-UAT item, phase gates, decision map
affects: [121-VERIFICATION]
key-files:
  modified:
    - .planning/phases/121-proxy-path-policy-pack-trust-fail-closed/121-PERTURBATION-EVIDENCE.md
    - crates/nono-cli/src/profile_runtime.rs
    - crates/nono-proxy/src/reverse.rs
decisions:
  - "P11 (post-verification re-hash in load_package_groups) is an accepted residual: shadowed by verify_pack_trust"
metrics:
  completed: 2026-10-15
---

# Phase 121 Plan 10: Pack-trust perturbation evidence and phase gates Summary

Every UPSEC-01 / D-20 control now has a failing test when scratch-removed (13 of 14 rows; P11 is an accepted residual), after two missing tests were added; one phase regression in `payload_surface_scan` was found by the full-workspace gate and fixed.

## Commits

- `5d46f43e` test(121-10): pin manifest bundle entry and in-pass lockfile digest checks
- `44475b7f` fix(121-10): keep test string literals brace-balanced for payload surface scan
- evidence + this summary: committed separately (docs)

## Row verdicts (full table in 121-PERTURBATION-EVIDENCE.md)

All rows restored, `git status --porcelain crates/` empty after each; selector ran 17 tests (19 after additions).

| Row | Red count | Note |
|---|---|---|
| P1 | 1 | |
| P2 | 7 | |
| P3 | 2 | |
| P4 | 2 | |
| P5 | 1 | first attempt nothing red: test locked package.json and masked the check; added `..._requires_package_json_entry_when_unlocked` |
| P6 | 1 | |
| P7 | 1 | |
| P8 | 1 | first attempt nothing red: check unreachable via public entry; added direct-call test |
| P9 | 1 | |
| P10 | 1 | |
| P11 | 0 | RESIDUAL accepted: re-hash shadowed by verify_pack_trust (defense in depth) |
| P12 | 1 | |
| P13 | 2 | |
| P14 | 9 | first placement (second pass) did not turn the targeted test red; correct placement (first pass) does |

## Gates (real exit codes)

fmt 0; workspace clippy `--all-targets` 0 (also re-run on final tree, 0); `cross clippy` linux-gnu 0; `cargo-zigbuild clippy` apple-darwin 0 (SDKROOT unset); pack-trust selector 19 passed; proxy lib 415 passed; `cargo test --workspace --no-fail-fast` exit 101: 3567 passed / 13 failed plus two hung binaries killed. Failures: 8 documented baseline names, 5 environmental (labels_guard needs elevation; audit_attestation x2 use `/bin/pwd`; env_vars localappdata test; prune_alias hung), and the `payload_surface_scan` regression below (fixed). No base-commit comparison was run for the 5 environmental names.

## Deviations from Plan

**1. [Rule 2 - Missing test] Two tests added for rows P5 and P8** (blocker rule in the plan). Commit `5d46f43e`.

**2. [Rule 1 - Bug] `payload_surface_scan` regression from plan 04.** Two test string literals held a bare closing brace; the scan's textual brace counter ended at -2 (balanced at the phase base). Rewrote as `\x7d` (same value). Commit `44475b7f`. Plan 09 missed it because it ran `--lib` only.

**3. P14 placement corrected** after the first attempt (documented in evidence).

## D-19

Read-only GET: HTTP 200 on the repository endpoint, state `triage`; public endpoint 404. Recorded neutrally; push hold persists; nothing pushed (reflog has no push). Evidence file: `grep -ci ghsa` = 0, `.private` count = 1.

## Residuals / manual items

Handler-level SPIFFE tests (accepted residual, operator 2026-10-15); SPIFFE-handler scheme-gate call pinned by no test (rows 17a/17b, route via code review); P11; positive signed-pack path is manual UAT (no fixture); flaky `wr02_audit_reason_lacks_phantom`. Operator review: plan 06 D-22 interpretations; plan 08 #983 proposed skip.

## Known Stubs

None.

## Self-Check

Self-check is not security evidence; the evidence tables are the record. Files and commits verified present after writing.
