---
phase: 122-network-filter-credential-route-hardening
plan: 02
subsystem: capability, wfp-service
tags: [NETH-04, port-range, wfp, fail-secure]
requires: ["122-01"]
provides: ["inverted/zero-end localhost port ranges rejected on every platform; WFP emitter refuses ill-formed ranges and the install fails"]
key-files:
  modified: [crates/nono/src/capability.rs, crates/nono-cli/src/bin/nono-wfp-service.rs]
  created: [.planning/phases/122-network-filter-credential-route-hardening/122-PERTURBATION-EVIDENCE.md]
metrics:
  completed: 2026-10-16
---

# Phase 122 Plan 02: NETH-04 port-range hardening Summary

`allow_localhost_port_range` and `add_localhost_port_range` now reject `end == 0` ("ending at 0") and `end < start` ("inverted") with distinct `ConfigParse` messages on every platform (`start == end` stays valid). The WFP service independently refuses ill-formed ranges via `validate_wfp_port_range`; `build_policy_filter_specs` returns `Result<Vec<_>, String>` and `install_wfp_policy_filters` propagates with `?`, so the uncommitted transaction is dropped and nothing is installed. The T-110-16 "trust the already-validated tuple" comment was rewritten.

## Commits

| Task | Commit | Note |
| ---- | ------ | ---- |
| 1 RED tests + evidence file | 88e25742 | 2 capability tests and 3 WFP tests red on pre-change logic |
| 2 Implementation | 3b1d6d78 | all green |
| 3a Gap-closing structural tests | 79bcb1f6 | see deviations |
| 3b Evidence rows | docs commit following this summary | |

## Gates

- `cargo test -p nono-sandbox --lib capability::tests::test_localhost_port_range`: 6 passed.
- `cargo test -p nono-sandbox-cli --bin nono-wfp-service port_range`: 8 passed (Windows host).
- `cargo test -p nono-sandbox --lib`: 872 passed.
- `cargo fmt --all -- --check`: ok. `cargo build --workspace --all-targets`: ok.
- `cross clippy` x86_64-unknown-linux-gnu: exit 0. `cargo-zigbuild clippy` x86_64-apple-darwin: exit 0.
- Perturbation rows 1, 2, 3, 3b, 4a, 4b, 5 each red then restored; `git status --porcelain crates/` empty at the end.

## Deviations from Plan

**1. [Rule 2 - suite gap] Rows 4b and 5 turned nothing red.** The FWP_RANGE0 arm validator call and the `?` propagation in `install_wfp_policy_filters` need a live WFP engine to exercise. Per the 121 blocker rule I added two structural source-scan tests (`port_range_emitter_arm_calls_validator_before_building_range`, `port_range_install_propagates_refusal_with_question_mark`), committed alone (79bcb1f6), then redid both rows (red). Residual: structural, not behavioural.

**2. Pure non-cfg validator not extracted.** The whole `windows_impl` module is Windows-only, so `validate_wfp_port_range` is Windows-cfg and Linux/macOS cannot cover the emitter tests; the library checks are covered on all platforms.

**3. Process slip, self-corrected.** One scripted edit in Task 2 mangled the WFP file (empty-slice replace); I restored both files with `git checkout -- <file>` before any commit and redid the edit. No bad state was committed.

## Known Stubs

None.

## Self-Check: PASSED
