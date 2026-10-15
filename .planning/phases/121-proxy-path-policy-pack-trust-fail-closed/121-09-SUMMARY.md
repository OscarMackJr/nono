---
phase: 121-proxy-path-policy-pack-trust-fail-closed
plan: 09
subsystem: nono-proxy
tags: [perturbation, evidence, regression-suite]
requires: [121-02, 121-03, 121-04, 121-05, 121-06]
provides: [proxy-side perturbation evidence]
affects: [121-10]
key-files:
  created:
    - .planning/phases/121-proxy-path-policy-pack-trust-fail-closed/121-PERTURBATION-EVIDENCE.md
  modified: []
decisions:
  - "Rows 12b, 13b, 17a, 17b are RESIDUAL, accepted by operator 2026-10-15 (no SpiffeJwtSource test seam); covered structurally only"
metrics:
  tasks: 2
  files: 1
  completed: 2026-10-15
---

# Phase 121 Plan 09: Proxy perturbation evidence Summary

Scratch-reverted every shipped proxy fix and new control one at a time (28 rows); 24 turn at least one behavior test red, 2 turn only structural tests red, and 2 turn nothing red. All are recorded with red test names and restore proof in `121-PERTURBATION-EVIDENCE.md`.

## Results

- Rows 1-10 (config.rs path normalization, ambiguity, fragment, empty-segment + `..`, above-root, `*` stops at `/` per evaluator): all red at corpus level plus targeted tests.
- Rows 11, 11b, 12a, 13a (forward-path gate at site 1 and the two SPIFFE helpers): behavior red.
- Rows 14, 15, 16, 23 (loopback-only http gates, zero-accept ordering): behavior red.
- Rows 18a/18b/19a/19b (redaction, Debug redaction), 20, 21 (WR-03), 22a/22b (oauth2 body not echoed): red.
- RESIDUAL (operator-accepted, no test seam added): 12b and 13b (handler call deletion) go red only on `spiffe_handlers_call_their_gate_before_check_host_and_mint` and `wr01_structural_all_upstream_parses_are_gated`; 17a and 17b (`http_scheme_gate` at the SPIFFE handlers) turn nothing red, not even structurally.

## Deviations from Plan

None to code. No suite gap was closed with a new test (the only un-red rows are the operator-accepted residuals). Plan 04's SUMMARY already documented the handler-level infeasibility.

## Notes

- route.rs and oauth2.rs are CRLF files; the scratch edits were applied with matching line endings.
- One transient linker failure (`link.exe` 1104) on the first attempt of row 7; re-run unchanged.
- End state: `git status --porcelain crates/` empty; `cargo test -p nono-sandbox-proxy --lib` 415 passed, 0 failed; `config::endpoint_regression` 15 passed.
- No `ghsa` or exploit narrative in the evidence file; advisory-id test-name prefixes elided.

## Self-Check: PASSED

Evidence file exists; crates/ tree clean; full lib suite green.
