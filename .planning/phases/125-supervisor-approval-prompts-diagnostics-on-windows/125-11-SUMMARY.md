---
phase: 125-supervisor-approval-prompts-diagnostics-on-windows
plan: 11
subsystem: verification
tags: [dispositions, human-uat, phase-gates, validation]
requires: [125-10]
requirements-completed: [APPR-01, APPR-02, APPR-03, APPR-04]
completed: 2026-10-20
---

# Phase 125 Plan 11: Dispositions, UAT list and phase gates Summary

Phase 125 is closed on paper: every in-scope upstream change has a symbol-level disposition, every live check is listed OUTSTANDING, VALIDATION is signed off, and the gates are recorded (workspace integration sweep PARTIAL, see below).

## Artifacts

- `125-APPR-DISPOSITIONS.md`: 21 rows (19 PR/commit rows incl. #1863 split into 3, #2033 split into 3, plus D-27 core-lib, Windows arbitration, replay-cache cap), Follow-ups, Operator review, Phase gates. Counts: ABSORB 5 (#1254, #1554, #1556, #1638, replay cap; #1992 and #1816 are ABSORB with DEFER slices), ADAPTED 8, ALREADY SAFE 1 (#2033 id), ALREADY PRESENT 1 (orphan reaping), SKIP 2 (#1852, lexical-why), DEFER 1 whole PR (#1677) plus DEFER slices in #1527, #2047, #1992, #1816.
- `125-HUMAN-UAT.md`: 8 items, all OUTSTANDING; push hold stated.
- `125-VALIDATION.md`: map filled (9 rows), boxes ticked, `nyquist_compliant` and `wave_0_complete` true, status approved. Live-console and macOS rows labelled HUMAN-UAT / compile-only.

## Gates (no `crates/` change since 7933ac2e)

| Gate | Result |
|------|--------|
| `cargo test --workspace --all-targets --no-fail-fast` (host, run today) | PARTIAL: lib/bin and early targets completed; sweep stalled >45 min in `tests/env_vars.rs` (`windows_run_*`), killed. Completed targets: nono-sandbox --lib 963 passed; `--bin nono` 2077 passed, 9 failed, 2 ignored; all others ok. Remaining integration targets not run |
| `--bin nono` failures | exactly the 9-name baseline (audit_session x1, config x6, labels_guard x1, profile_cmd x1) |
| `cargo fmt --all -- --check` | exit 0 (run today) |
| host clippy, `cross clippy` linux-gnu, `cargo-zigbuild clippy` apple-darwin | NOT re-run; cited from plan 10 final tree (tree unchanged): host clean, both cross gates only the 3 `boundary_pointer_banner.rs` dead-code errors |
| cross tests (container) | NOT re-run; cited from plans 01-10 per-plan results |
| `git status --porcelain crates/`; `git diff --stat abe3bb7f..HEAD -- bindings/c` | both empty |

## Operator review items (APPROVED 2026-10-19: D-09/D-24, D-25, D-26, D-27 only)

D-09/D-24 (`[y/N]`, `default_yes` removed), D-25 (Windows single-cap; Phase 126 WPATH), D-26 (narrow-broad-grant message), D-27 (core error string `--read` / `--read-file`). Informational, not operator-approved: D-21/D-25 Windows asymmetry (deny matching case/verbatim-prefix-sensitive vs refused read+write union); D-12c (hygiene).

## Carry-forwards

Phase 126 WPATH-03 and Windows union; 125-10 open item (formatter-local fallback `suggested_flag_for_hint` / `format_grant_help` network term survived perturbation, unobserved); 125-07 pump note (512-record limit; A3 unverified); #2047 config surface DEFER; #1677/FUT-12; #1527 `prepare_parent_output_area` DEFER.

## Deviations

- Workspace sweep not completed (known stall); recorded PARTIAL rather than hidden. Cross gates cited, not re-run, per orchestrator instruction.
- STATE.md, ROADMAP.md, REQUIREMENTS.md untouched; no gsd-sdk writer run.

## Self-Check: PASSED
